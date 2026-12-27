//! Zed's agent threads: `~/.local/share/zed/threads/threads.db`, a SQLite database with a
//! JSON document per thread (zstd-compressed).
//!
//! The database is opened read-only, as the live one it is: Zed may be writing.

use std::borrow::Cow;
use std::fmt;
use std::path::Path;

use indexmap::IndexMap;
use jiff::Timestamp;
use rayon::prelude::*;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde::Deserialize;
use serde::de::{Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use sonic_rs::LazyValue;

use crate::de::{Maybe, count, flag, object, objects, skip, text};
use crate::text::{decode_base64, image_type, repair_json, timestamp};
use crate::{Batch, Content, Error, Message, MessageFilter, Part, ReadError, Role, Session, Usage};

/// What Zed sends before a compaction's summary (`CompactionInfo::to_request`).
pub const COMPACTION_PREAMBLE: &str =
    "The previous conversation was compacted. Use this summary as context:\n\n";

/// A thread's row, without its document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadInfo {
    pub id: String,
    pub title: String,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
    pub parent_id: Option<String>,
}

/// What a thread used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadUsage {
    pub id: String,
    pub updated_at: Option<Timestamp>,
    /// `provider:model`
    pub model: Option<String>,
    pub message_count: u64,
    pub usage: Usage,
}

type Str<'a> = Option<Cow<'a, str>>;

#[derive(Default, Deserialize)]
#[serde(default)]
struct Thread<'a> {
    #[serde(borrow, deserialize_with = "text")]
    title: Str<'a>,
    /// The title in versions before 0.3.0.
    #[serde(borrow, deserialize_with = "text")]
    summary: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    updated_at: Str<'a>,
    #[serde(borrow, deserialize_with = "object")]
    model: Option<Model<'a>>,
    #[serde(deserialize_with = "object")]
    cumulative_token_usage: Option<TokenUsage>,
    /// The one field that must be as expected: a thread in a new format is an error, not empty.
    #[serde(borrow)]
    messages: Vec<Maybe<RawMessage<'a>>>,
}

/// A thread without its messages.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Totals<'a> {
    #[serde(borrow, deserialize_with = "object")]
    model: Option<Model<'a>>,
    #[serde(deserialize_with = "object")]
    cumulative_token_usage: Option<TokenUsage>,
    messages: Vec<IgnoredAny>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Model<'a> {
    #[serde(borrow, deserialize_with = "text")]
    provider: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    model: Str<'a>,
}

impl Model<'_> {
    fn name(&self) -> Option<String> {
        Some(format!(
            "{}:{}",
            self.provider.as_deref()?,
            self.model.as_deref()?
        ))
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct TokenUsage {
    #[serde(deserialize_with = "count")]
    input_tokens: u64,
    #[serde(deserialize_with = "count")]
    output_tokens: u64,
    #[serde(deserialize_with = "count")]
    cache_creation_input_tokens: u64,
    #[serde(deserialize_with = "count")]
    cache_read_input_tokens: u64,
}

/// A message: nested under its kind, or flat (`role`) in the first version.
#[derive(Default, Deserialize)]
#[serde(default)]
struct RawMessage<'a> {
    #[serde(borrow, rename = "User", deserialize_with = "object")]
    user: Option<User<'a>>,
    #[serde(borrow, rename = "Agent", deserialize_with = "object")]
    agent: Option<Agent<'a>>,
    #[serde(borrow, rename = "Compaction", deserialize_with = "object")]
    compaction: Option<Compaction<'a>>,

    id: Option<LazyValue<'a>>,
    #[serde(borrow, deserialize_with = "text")]
    role: Str<'a>,
    #[serde(borrow, deserialize_with = "objects")]
    segments: Vec<Segment<'a>>,
    #[serde(borrow, deserialize_with = "objects")]
    tool_uses: Vec<ToolUse<'a>>,
    #[serde(borrow, deserialize_with = "objects")]
    tool_results: Vec<ToolResult<'a>>,
    #[serde(borrow, deserialize_with = "text")]
    context: Str<'a>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Segment<'a> {
    #[serde(borrow, rename = "type", deserialize_with = "text")]
    kind: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    text: Str<'a>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct User<'a> {
    #[serde(borrow, deserialize_with = "text")]
    id: Str<'a>,
    #[serde(borrow, deserialize_with = "objects")]
    content: Vec<Block<'a>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Agent<'a> {
    #[serde(borrow, deserialize_with = "objects")]
    content: Vec<Block<'a>>,
    #[serde(borrow, deserialize_with = "object")]
    tool_results: Option<IndexMap<Cow<'a, str>, Maybe<ToolResult<'a>>>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Compaction<'a> {
    #[serde(borrow, rename = "Summary", deserialize_with = "text")]
    summary: Str<'a>,
}

/// A piece of a message: one of the fields is set.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Block<'a> {
    #[serde(borrow, rename = "Text", alias = "text", deserialize_with = "text")]
    text: Str<'a>,
    #[serde(borrow, rename = "Image", deserialize_with = "object")]
    image: Option<Image<'a>>,
    #[serde(borrow, rename = "Mention", deserialize_with = "object")]
    mention: Option<Mention<'a>>,
    #[serde(borrow, rename = "Thinking", deserialize_with = "object")]
    thinking: Option<Thinking<'a>>,
    #[serde(borrow, rename = "RedactedThinking", deserialize_with = "text")]
    redacted: Str<'a>,
    #[serde(borrow, rename = "ToolUse", deserialize_with = "object")]
    tool_use: Option<ToolUse<'a>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Image<'a> {
    #[serde(borrow, deserialize_with = "text")]
    source: Str<'a>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Thinking<'a> {
    #[serde(borrow, deserialize_with = "text")]
    text: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    signature: Str<'a>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Mention<'a> {
    #[serde(borrow)]
    uri: Option<Uri<'a>>,
    #[serde(borrow, deserialize_with = "text")]
    content: Str<'a>,
}

/// What is mentioned: `{"File": {...}}`, or only the kind.
struct Uri<'a> {
    kind: Cow<'a, str>,
    target: Target<'a>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Target<'a> {
    #[serde(borrow, deserialize_with = "text")]
    abs_path: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    file_path: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    base_ref: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    name: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    url: Str<'a>,
}

impl<'de: 'a, 'a> Deserialize<'de> for Uri<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Kind;
        impl<'de> Visitor<'de> for Kind {
            type Value = Uri<'de>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a mention's URI")
            }
            fn visit_str<E>(self, kind: &str) -> Result<Self::Value, E> {
                Ok(Uri {
                    kind: Cow::Owned(kind.to_owned()),
                    target: Target::default(),
                })
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut uri = Uri {
                    kind: Cow::Borrowed(""),
                    target: Target::default(),
                };
                while let Some((kind, Maybe(target))) =
                    map.next_entry::<Cow<'de, str>, Maybe<Target<'de>>>()?
                {
                    uri = Uri {
                        kind,
                        target: target.unwrap_or_default(),
                    };
                }
                Ok(uri)
            }
            skip!(Uri { kind: Cow::Borrowed(""), target: Target::default() }; scalar seq);
        }
        deserializer.deserialize_any(Kind)
    }
}

impl Mention<'_> {
    fn formatted(&self) -> String {
        let content = self.content.as_deref().unwrap_or_default();
        let Some(Uri { kind, target }) = &self.uri else {
            return content.to_owned();
        };
        let path = target.abs_path.as_deref().unwrap_or_default();
        let name = target.name.as_deref().unwrap_or_default();
        let label = match kind.as_ref() {
            "File" | "Directory" | "Selection" => format!("{kind}: {path}"),
            "Symbol" => format!("Symbol: {name} in {path}"),
            "Fetch" => format!("Fetched: {}", target.url.as_deref().unwrap_or_default()),
            "Thread" | "TextThread" | "Rule" => format!("{kind}: {name}"),
            "Diagnostics" => "Diagnostics".to_owned(),
            "TerminalSelection" => "Terminal Selection".to_owned(),
            "GitDiff" => format!(
                "Git Diff: {}",
                target.base_ref.as_deref().unwrap_or_default()
            ),
            "MergeConflict" => {
                format!(
                    "Merge Conflict: {}",
                    target.file_path.as_deref().unwrap_or_default()
                )
            }
            "PastedImage" => "Pasted Image".to_owned(),
            _ => return content.to_owned(),
        };
        format!("[{label}]\n{content}")
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ToolUse<'a> {
    #[serde(borrow, deserialize_with = "text")]
    id: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    name: Str<'a>,
    #[serde(borrow)]
    input: Option<LazyValue<'a>>,
}

impl ToolUse<'_> {
    fn part(&self) -> Part {
        Part::ToolCall {
            id: self.id.as_deref().unwrap_or_default().to_owned(),
            name: self.name.as_deref().unwrap_or_default().to_owned(),
            args: match self.input.as_ref().map(LazyValue::as_raw_str) {
                Some(raw) if raw.starts_with('{') => raw.to_owned(),
                _ => "{}".to_owned(),
            },
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ToolResult<'a> {
    #[serde(borrow, deserialize_with = "text")]
    tool_use_id: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    tool_name: Str<'a>,
    #[serde(deserialize_with = "flag")]
    is_error: bool,
    /// What the model saw.
    #[serde(borrow)]
    content: Items<'a>,
    /// The tool's raw output.
    #[serde(borrow)]
    output: Items<'a>,
}

/// One item or a list of them, each a string, `{"Text": ...}` or `{"Image": ...}`.
#[derive(Default)]
struct Items<'a>(Vec<Block<'a>>);

struct Item<'a>(Option<Block<'a>>);

struct ItemVisitor;

impl<'de> Visitor<'de> for ItemVisitor {
    type Value = Option<Block<'de>>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a tool's output")
    }
    fn visit_borrowed_str<E>(self, v: &'de str) -> Result<Self::Value, E> {
        Ok(Some(Block {
            text: Some(Cow::Borrowed(v)),
            ..Block::default()
        }))
    }
    fn visit_str<E>(self, v: &str) -> Result<Self::Value, E> {
        Ok(Some(Block {
            text: Some(Cow::Owned(v.to_owned())),
            ..Block::default()
        }))
    }
    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
        Block::deserialize(serde::de::value::MapAccessDeserializer::new(map)).map(Some)
    }
    skip!(None; scalar seq);
}

impl<'de: 'a, 'a> Deserialize<'de> for Item<'a> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(ItemVisitor).map(Item)
    }
}

impl<'de: 'a, 'a> Deserialize<'de> for Items<'a> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct OneOrMany;
        impl<'de> Visitor<'de> for OneOrMany {
            type Value = Items<'de>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a tool's output")
            }
            fn visit_borrowed_str<E: serde::de::Error>(
                self,
                v: &'de str,
            ) -> Result<Self::Value, E> {
                ItemVisitor.visit_borrowed_str(v).map(Items::from)
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                ItemVisitor.visit_str(v).map(Items::from)
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                ItemVisitor.visit_map(map).map(Items::from)
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut items = Vec::new();
                while let Some(Item(item)) = seq.next_element()? {
                    items.extend(item);
                }
                Ok(Items(items))
            }
            skip!(Items::default(); scalar);
        }
        d.deserialize_any(OneOrMany)
    }
}

impl<'a> From<Option<Block<'a>>> for Items<'a> {
    fn from(item: Option<Block<'a>>) -> Self {
        Self(item.into_iter().collect())
    }
}

impl ToolResult<'_> {
    fn part(&self, call_id: &str, name: &str) -> Part {
        let mut said: String = self
            .content
            .0
            .iter()
            .filter_map(|i| i.text.as_deref())
            .collect();
        if said.is_empty() {
            // The raw output only if the model's has no text
            said = match self.output.0.as_slice() {
                [output] => output.text.as_deref().unwrap_or_default().to_owned(),
                _ => String::new(),
            };
        }
        let text = (!said.is_empty()).then_some(Content::Text(said));
        let images = self
            .content
            .0
            .iter()
            .filter_map(|item| item.image.as_ref()?.content());
        Part::ToolResult {
            call_id: call_id.to_owned(),
            name: name.to_owned(),
            content: text.into_iter().chain(images).collect(),
            is_error: self.is_error,
        }
    }
}

impl Image<'_> {
    fn content(&self) -> Option<Content> {
        let data = decode_base64(self.source.as_deref()?)?;
        Some(Content::Binary {
            media_type: image_type(&data).to_owned(),
            data,
        })
    }
}

/// The threads, the last updated first. None if there is no database.
///
/// # Errors
/// If the database can't be read.
pub fn threads(
    db: &Path,
    since: Option<Timestamp>,
    limit: Option<usize>,
) -> Result<Vec<ThreadInfo>, Error> {
    let Some(connection) = open(db)? else {
        return Ok(Vec::new());
    };
    let read = || -> rusqlite::Result<Vec<ThreadInfo>> {
        // Added over time: an older database has them only once Zed opened it
        let mut columns = connection.prepare("SELECT name FROM pragma_table_info('threads')")?;
        let columns: Vec<String> = columns
            .query_map([], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        let column = |name: &'static str| {
            if columns.iter().any(|column| column == name) {
                name
            } else {
                "NULL"
            }
        };
        let mut statement = connection.prepare(&format!(
            "SELECT id, summary, updated_at, {}, {} FROM threads ORDER BY updated_at DESC",
            column("created_at"),
            column("parent_id"),
        ))?;
        let rows = statement.query_map([], |row| {
            let text = |index| row.get_ref(index).map(|value| bytes(value).map(lossy));
            let time = |index| text(index).map(|text| text.as_deref().and_then(timestamp));
            Ok(ThreadInfo {
                id: text(0)?.unwrap_or_default(),
                title: text(1)?.unwrap_or_default(),
                updated_at: time(2)?,
                created_at: time(3)?,
                parent_id: text(4)?,
            })
        })?;
        rows.filter(|row| match (row, since) {
            (Ok(info), Some(since)) => info.updated_at.is_none_or(|updated| updated >= since),
            _ => true,
        })
        .take(limit.unwrap_or(usize::MAX))
        .collect()
    };
    read().map_err(|source| Error::Sqlite {
        path: db.to_owned(),
        source,
    })
}

/// Read a thread. None if there is none with this ID.
///
/// # Errors
/// If the database or the thread's document can't be read.
pub fn read(db: &Path, id: &str) -> Result<Option<Session>, Error> {
    let mut batch = read_many(db, &[id], &MessageFilter::default())?;
    if let Some(error) = batch.errors.pop() {
        let source = std::io::Error::new(std::io::ErrorKind::InvalidData, error.message);
        return Err(Error::Io {
            path: db.to_owned(),
            source,
        });
    }
    Ok(batch.sessions.pop())
}

/// Read several threads; with a filter, only those with a matching message. Unknown IDs are
/// left out.
///
/// # Errors
/// If the database can't be read. Broken documents are among the batch's errors.
pub fn read_many<S: AsRef<str> + Sync>(
    db: &Path,
    ids: &[S],
    filter: &MessageFilter,
) -> Result<Batch, Error> {
    let unfiltered = filter.mentions.is_none()
        && filter.contains.is_none()
        && filter.role.is_none()
        && filter.since.is_none()
        && filter.until.is_none();
    let matcher = filter.matcher();
    let mut batch = Batch::default();
    each_document(
        db,
        ids,
        |id, document| {
            let session = session(id, document)?;
            Ok(if unfiltered {
                Some(session)
            } else {
                matcher.apply(session)
            })
        },
        |id, result| match result {
            Ok(session) => batch.sessions.extend(session),
            Err(message) => batch.errors.push(ReadError {
                session: id,
                message,
            }),
        },
    )?;
    Ok(batch)
}

/// What the threads used that were updated since a time (all without one).
///
/// # Errors
/// If the database can't be read. Broken documents are left out.
pub fn usage(db: &Path, since: Option<Timestamp>) -> Result<Vec<ThreadUsage>, Error> {
    let infos = threads(db, since, None)?;
    let ids: Vec<&str> = infos.iter().map(|info| info.id.as_str()).collect();
    let mut found = IndexMap::new();
    each_document(
        db,
        &ids,
        |_, document| {
            let read = |json: &[u8]| {
                let totals: Totals<'_> = sonic_rs::from_slice(json).ok()?;
                let model = totals.model.as_ref().and_then(Model::name);
                let usage = totals
                    .cumulative_token_usage
                    .as_ref()
                    .map(Usage::from)
                    .unwrap_or_default();
                Some((model, totals.messages.len() as u64, usage))
            };
            read(document)
                .or_else(|| read(repair_json(document)?.as_bytes()))
                .ok_or_else(broken)
        },
        |id, result| {
            if let Ok(totals) = result {
                found.insert(id, totals);
            }
        },
    )?;
    Ok(infos
        .into_iter()
        .filter_map(|info| {
            let (model, message_count, usage) = found.swap_remove(&info.id)?;
            Some(ThreadUsage {
                id: info.id,
                updated_at: info.updated_at,
                model,
                message_count,
                usage,
            })
        })
        .collect())
}

/// A message by its ID, with its thread's. Only `thread` is searched if given.
///
/// # Errors
/// If the database can't be read. Broken documents are passed over.
pub fn find_message(
    db: &Path,
    id: &str,
    thread: Option<&str>,
) -> Result<Option<(String, Message)>, Error> {
    let ids: Vec<String> = match thread {
        Some(thread) => vec![thread.to_owned()],
        None => threads(db, None, None)?
            .into_iter()
            .map(|info| info.id)
            .collect(),
    };
    for ids in ids.chunks(DOCUMENTS_AT_ONCE) {
        let mut found = None;
        each_document(
            db,
            ids,
            |thread, document| {
                Ok(session(thread, document)?
                    .messages
                    .into_iter()
                    .find(|m| m.id == id))
            },
            |thread, result| {
                if let Ok(Some(message)) = result
                    && found.is_none()
                {
                    found = Some((thread, message));
                }
            },
        )?;
        if found.is_some() {
            return Ok(found);
        }
    }
    Ok(None)
}

fn open(db: &Path) -> Result<Option<Connection>, Error> {
    // An error if it can't be told, in a directory without access, say
    let exists = db.try_exists().map_err(|source| Error::Io {
        path: db.to_owned(),
        source,
    })?;
    if !exists {
        return Ok(None);
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let connect = || {
        let connection = Connection::open_with_flags(db, flags)?;
        connection.busy_timeout(std::time::Duration::from_secs(5))?;
        Ok(connection)
    };
    connect().map(Some).map_err(|source| Error::Sqlite {
        path: db.to_owned(),
        source,
    })
}

/// Bounds how many documents are in memory at once.
const DOCUMENTS_AT_ONCE: usize = 64;

/// Run `read` on the documents of threads in parallel, and `done` on each result in order.
fn each_document<S: AsRef<str> + Sync, T: Send>(
    db: &Path,
    ids: &[S],
    read: impl Fn(&str, &[u8]) -> Result<T, String> + Sync,
    mut done: impl FnMut(String, Result<T, String>),
) -> Result<(), Error> {
    let Some(connection) = open(db)? else {
        return Ok(());
    };
    let failed = |source| Error::Sqlite {
        path: db.to_owned(),
        source,
    };
    let mut statement = connection
        .prepare("SELECT data_type, data FROM threads WHERE id = ?")
        .map_err(failed)?;
    for ids in ids.chunks(DOCUMENTS_AT_ONCE) {
        let mut documents: Vec<(&str, bool, Vec<u8>)> = Vec::with_capacity(ids.len());
        for id in ids {
            let row = statement
                .query_row([id.as_ref()], |row| {
                    let packed = bytes(row.get_ref(0)?) == Some(b"zstd");
                    Ok((packed, bytes(row.get_ref(1)?).unwrap_or_default().to_vec()))
                })
                .optional()
                .map_err(failed)?;
            documents.extend(row.map(|(packed, data)| (id.as_ref(), packed, data)));
        }
        let results: Vec<_> = documents
            .into_par_iter()
            .with_max_len(1)
            .map(|(id, packed, data)| {
                let result = if packed {
                    zstd::stream::decode_all(data.as_slice())
                        .map_err(|error| error.to_string())
                        .and_then(|document| read(id, &document))
                } else {
                    read(id, &data)
                };
                (id.to_owned(), result)
            })
            .collect();
        for (id, result) in results {
            done(id, result);
        }
    }
    Ok(())
}

/// A column's text or blob: SQLite doesn't hold a column to its type, and one odd row must
/// not hide the others.
fn bytes(value: ValueRef<'_>) -> Option<&[u8]> {
    match value {
        ValueRef::Text(bytes) | ValueRef::Blob(bytes) => Some(bytes),
        _ => None,
    }
}

fn lossy(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn broken() -> String {
    "not a thread's JSON document".to_owned()
}

fn session(id: &str, document: &[u8]) -> Result<Session, String> {
    match sonic_rs::from_slice::<Thread<'_>>(document) {
        Ok(thread) => Ok(convert(id, &thread)),
        Err(error) => {
            let fixed = repair_json(document).ok_or_else(|| error.to_string())?;
            let thread = sonic_rs::from_str(&fixed).map_err(|error| error.to_string())?;
            Ok(convert(id, &thread))
        }
    }
}

fn convert(id: &str, thread: &Thread<'_>) -> Session {
    let updated_at = thread.updated_at.as_deref().and_then(timestamp);
    let model = thread.model.as_ref().and_then(Model::name);
    let mut messages = Vec::with_capacity(thread.messages.len());
    let mut skipped = 0;
    let mut tools: IndexMap<&str, &str> = IndexMap::new();
    let message = |id: String, role: Role, text: String, parts: Vec<Part>| Message {
        id,
        parent_id: None,
        role,
        timestamp: updated_at,
        model: model.clone().filter(|_| role == Role::Assistant),
        stop_reason: None,
        usage: Usage::default(),
        text,
        parts,
    };
    for (at, Maybe(raw)) in thread.messages.iter().enumerate() {
        let Some(raw) = raw else { continue }; // "Resume"
        let numbered = || format!("{id}_{at}");
        if let Some(role) = &raw.role {
            for call in &raw.tool_uses {
                if let (Some(id), Some(name)) = (&call.id, &call.name) {
                    tools.insert(id, name);
                }
            }
            let number = raw.id.as_ref().map_or("", |id| id.as_raw_str());
            let id = format!("{id}_{number}");
            let role = if role == "user" {
                Role::User
            } else {
                Role::Assistant
            };
            if let Some((text, parts)) = flat(raw, role, &tools) {
                messages.push(message(id, role, text, parts));
            }
        } else if let Some(user) = &raw.user {
            let (text, content) = prompt(&user.content);
            let id = user.id.as_deref().filter(|id| !id.is_empty());
            let id = id.map_or_else(numbered, str::to_owned);
            messages.push(message(id, Role::User, text, vec![Part::Content(content)]));
        } else if let Some(agent) = &raw.agent {
            let (text, mut parts) = answer(&agent.content);
            for (call_id, result) in agent.tool_results.iter().flatten() {
                if let Maybe(Some(result)) = result {
                    let name = result.tool_name.as_deref().unwrap_or_default();
                    parts.push(result.part(call_id, name));
                }
            }
            messages.push(message(numbered(), Role::Assistant, text, parts));
        } else if let Some(compaction) = &raw.compaction {
            // One the provider made has only its own items: nothing to send
            if let Some(summary) = &compaction.summary {
                let text = format!("{COMPACTION_PREAMBLE}{summary}");
                messages.push(message(
                    numbered(),
                    Role::User,
                    text.clone(),
                    vec![Part::Text(text)],
                ));
            }
        } else {
            skipped += 1;
        }
    }
    Session {
        key: id.to_owned(),
        title: thread
            .title
            .as_ref()
            .or(thread.summary.as_ref())
            .map(|title| title.to_string()),
        started_at: None,
        updated_at,
        messages,
        usage: thread
            .cumulative_token_usage
            .as_ref()
            .map(Usage::from)
            .unwrap_or_default(),
        skipped,
    }
}

impl From<&TokenUsage> for Usage {
    fn from(raw: &TokenUsage) -> Self {
        Self {
            input: raw.input_tokens,
            output: raw.output_tokens,
            cache_read: raw.cache_read_input_tokens,
            cache_write: raw.cache_creation_input_tokens,
        }
    }
}

/// The text and parts of a message in the first format, None if there is nothing in it.
fn flat(
    raw: &RawMessage<'_>,
    role: Role,
    tools: &IndexMap<&str, &str>,
) -> Option<(String, Vec<Part>)> {
    let texts: Vec<&str> = raw
        .segments
        .iter()
        .filter(|segment| segment.kind.as_deref() == Some("text"))
        .filter_map(|segment| segment.text.as_deref())
        .collect();
    let mut text = texts.join("\n");
    let results = raw.tool_results.iter().map(|result| {
        let id = result.tool_use_id.as_deref().unwrap_or_default();
        result.part(id, tools.get(id).copied().unwrap_or("unknown"))
    });
    if role == Role::User {
        if text.is_empty() {
            text = raw.context.as_deref().unwrap_or_default().to_owned(); // As Zed upgrades it
        }
        let said = (!text.is_empty()).then(|| Part::Text(text.clone()));
        let parts: Vec<Part> = results.chain(said).collect();
        return (!parts.is_empty()).then_some((text, parts));
    }
    let said = (!text.is_empty()).then_some(Part::Text(text));
    let calls = raw.tool_uses.iter().map(ToolUse::part);
    let parts = said.into_iter().chain(calls).chain(results).collect();
    let names = raw.tool_uses.iter().map(|call| tool_label(call));
    let shown: Vec<String> = texts.into_iter().map(str::to_owned).chain(names).collect();
    Some((shown.join("\n"), parts))
}

fn tool_label(call: &ToolUse<'_>) -> String {
    format!("[Tool: {}]", call.name.as_deref().unwrap_or_default())
}

fn prompt(blocks: &[Block<'_>]) -> (String, Vec<Content>) {
    let mut shown = Vec::new();
    let mut contents = Vec::new();
    for block in blocks {
        if let Some(text) = &block.text {
            shown.push(text.to_string());
            contents.push(Content::Text(text.to_string()));
        } else if let Some(image) = block.image.as_ref().and_then(Image::content) {
            shown.push("[image]".to_owned());
            contents.push(image);
        } else if let Some(mention) = &block.mention {
            let text = mention.formatted();
            shown.push(text.clone());
            contents.push(Content::Text(text));
        }
    }
    (shown.join("\n"), contents)
}

fn answer(blocks: &[Block<'_>]) -> (String, Vec<Part>) {
    let mut shown = Vec::new();
    let mut parts = Vec::new();
    for block in blocks {
        if let Some(text) = &block.text {
            shown.push(text.to_string());
            parts.push(Part::Text(text.to_string()));
        } else if let Some(thinking) = &block.thinking {
            let text = thinking.text.as_deref().unwrap_or_default();
            shown.push(format!("<thinking>\n{text}\n</thinking>"));
            parts.push(Part::Thinking {
                text: text.to_owned(),
                signature: thinking.signature.as_deref().map(str::to_owned),
            });
        } else if block.redacted.is_some() {
            shown.push("<redacted_thinking/>".to_owned());
        } else if let Some(call) = &block.tool_use {
            shown.push(tool_label(call));
            parts.push(call.part());
        }
    }
    (shown.join("\n"), parts)
}
