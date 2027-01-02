//! OpenCode's sessions: `~/.local/share/opencode/opencode.db`, a SQLite database with a row per
//! message (`session_message`, in OpenCode 2; the tables of version 1 aren't read).
//!
//! What is read is the session as OpenCode shows it: also what is from before a compaction, but
//! not what was reverted, nor the texts OpenCode adds for the model. The database is opened
//! read-only, as the live one it is: OpenCode may be writing.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use rayon::prelude::*;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OptionalExtension, Row};
use serde::Deserialize;
use sonic_rs::LazyValue;

use crate::de::{count, flag, object, objects, text};
use crate::model::Hours;
use crate::sqlite::{bytes, lossy, open};
use crate::text::{decode_base64, repair_json, url_content};
use crate::{
    Author, Batch, Content, Error, Message, MessageFilter, Part, ReadError, Role, Session, UrlKind,
    Usage, UsageRow,
};

/// A session's row, without its messages.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionInfo {
    pub id: String,
    pub title: Option<String>,
    /// The working directory.
    pub cwd: Option<String>,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
    pub archived_at: Option<Timestamp>,
    /// The session whose subagent it is.
    pub parent_id: Option<String>,
    /// The session it started as a copy of.
    pub forked_from: Option<String>,
    /// The last one used, as `provider:model`.
    pub model: Option<String>,
    /// Without what a fork has from its source.
    pub usage: Usage,
    /// In US dollars, as OpenCode calculated it.
    pub cost: f64,
}

type Str<'a> = Option<Cow<'a, str>>;

/// The `data` of a message, of any type.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Data<'a> {
    // user, compaction
    #[serde(borrow, deserialize_with = "text")]
    text: Str<'a>,
    #[serde(borrow, deserialize_with = "objects")]
    files: Vec<File<'a>>,
    #[serde(borrow, deserialize_with = "text")]
    summary: Str<'a>,
    /// Of a compaction.
    #[serde(borrow, deserialize_with = "text")]
    status: Str<'a>,

    // assistant
    #[serde(borrow, deserialize_with = "object")]
    model: Option<Model<'a>>,
    #[serde(borrow, deserialize_with = "objects")]
    content: Vec<Block<'a>>,
    #[serde(borrow, deserialize_with = "text")]
    finish: Str<'a>,
    #[serde(borrow, deserialize_with = "object")]
    error: Option<Failure<'a>>,
    #[serde(deserialize_with = "object")]
    tokens: Option<Tokens>,

    // shell, skill
    #[serde(borrow, deserialize_with = "text")]
    command: Str<'a>,
    #[serde(borrow, deserialize_with = "object")]
    output: Option<ShellOutput<'a>>,
    #[serde(deserialize_with = "object")]
    metadata: Option<Metadata>,
    #[serde(borrow, deserialize_with = "text")]
    name: Str<'a>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Model<'a> {
    #[serde(borrow, deserialize_with = "text")]
    id: Str<'a>,
    #[serde(borrow, rename = "providerID", deserialize_with = "text")]
    provider: Str<'a>,
}

impl Model<'_> {
    fn name(&self) -> Option<String> {
        Some(format!(
            "{}:{}",
            self.provider.as_deref()?,
            self.id.as_deref()?
        ))
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Tokens {
    #[serde(deserialize_with = "count")]
    input: u64,
    #[serde(deserialize_with = "count")]
    output: u64,
    #[serde(deserialize_with = "count")]
    reasoning: u64,
    #[serde(deserialize_with = "object")]
    cache: Option<Cache>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Cache {
    #[serde(deserialize_with = "count")]
    read: u64,
    #[serde(deserialize_with = "count")]
    write: u64,
}

impl From<&Tokens> for Usage {
    fn from(raw: &Tokens) -> Self {
        let cache = raw.cache.as_ref();
        Self {
            input: raw.input,
            output: raw.output.saturating_add(raw.reasoning),
            cache_read: cache.map_or(0, |cache| cache.read),
            cache_write: cache.map_or(0, |cache| cache.write),
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Failure<'a> {
    #[serde(borrow, deserialize_with = "text")]
    message: Str<'a>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ShellOutput<'a> {
    #[serde(borrow, deserialize_with = "text")]
    output: Str<'a>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Metadata {
    #[serde(deserialize_with = "flag")]
    background: bool,
}

/// An attached file, or one a tool returned: inline, or in the blob store.
#[derive(Default, Deserialize)]
#[serde(default)]
struct File<'a> {
    #[serde(borrow, deserialize_with = "text")]
    data: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    uri: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    mime: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    name: Str<'a>,
}

/// A piece of an answer.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Block<'a> {
    #[serde(borrow, rename = "type", deserialize_with = "text")]
    kind: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    text: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    id: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    name: Str<'a>,
    #[serde(borrow, deserialize_with = "object")]
    state: Option<ToolState<'a>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ToolState<'a> {
    #[serde(borrow, deserialize_with = "text")]
    status: Str<'a>,
    /// An object; the text of one that isn't finished while it is streamed.
    #[serde(borrow)]
    input: Option<LazyValue<'a>>,
    #[serde(borrow, deserialize_with = "objects")]
    content: Vec<ToolContent<'a>>,
    #[serde(borrow, deserialize_with = "object")]
    error: Option<Failure<'a>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ToolContent<'a> {
    #[serde(borrow, deserialize_with = "text")]
    text: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    uri: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    mime: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    name: Str<'a>,
}

/// Where the bytes of a file are that is only named by their hash (`media:<hash>`).
struct Blobs {
    folder: PathBuf,
    /// Those that older versions put into the database.
    stored: HashMap<String, Vec<u8>>,
}

const MEDIA: &str = "media:";

impl Blobs {
    fn content(&self, uri: &str, mime: &str, name: Option<&str>) -> Option<Content> {
        let Some(hash) = uri.strip_prefix(MEDIA) else {
            return url_content(uri, url_kind(mime), Some(mime));
        };
        let data = is_hash(hash)
            .then(|| std::fs::read(self.folder.join(hash)).ok())
            .flatten()
            .or_else(|| self.stored.get(hash).cloned());
        Some(match data {
            Some(data) => Content::Binary {
                media_type: mime.to_owned(),
                data,
            },
            // As OpenCode shows it
            None => Content::Text(match name {
                Some(name) => format!("[media unavailable: {name} ({mime})]"),
                None => format!("[media unavailable: {mime}]"),
            }),
        })
    }
}

fn is_hash(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn url_kind(mime: &str) -> UrlKind {
    if mime.starts_with("image/") {
        UrlKind::Image
    } else {
        UrlKind::Document
    }
}

/// The hashes that `data` names.
fn hashes(data: &[u8]) -> impl Iterator<Item = &str> {
    memchr::memmem::find_iter(data, MEDIA).filter_map(|at| {
        let start = at + MEDIA.len();
        let hash = std::str::from_utf8(data.get(start..start + 64)?).ok()?;
        is_hash(hash).then_some(hash)
    })
}

/// The sessions, the last updated first. None if there is no database.
///
/// # Errors
/// If the database can't be read.
pub fn sessions(
    db: &Path,
    since: Option<Timestamp>,
    limit: Option<usize>,
) -> Result<Vec<SessionInfo>, Error> {
    let Some(connection) = open(db)? else {
        return Ok(Vec::new());
    };
    let read = || -> rusqlite::Result<Vec<SessionInfo>> {
        let mut statement = connection.prepare(
            "SELECT id, title, directory, parent_id, fork_session_id, model, time_created, \
             time_updated, time_archived, tokens_input, tokens_output, tokens_reasoning, \
             tokens_cache_read, tokens_cache_write, cost \
             FROM session_v2 WHERE time_updated >= ? ORDER BY time_updated DESC, id DESC LIMIT ?",
        )?;
        let since = since.map_or(i64::MIN, Timestamp::as_millisecond);
        let limit = limit.map_or(-1, |limit| i64::try_from(limit).unwrap_or(-1));
        let rows = statement.query_map([since, limit], |row| {
            let text = |index| -> rusqlite::Result<Option<String>> {
                Ok(bytes(row.get_ref(index)?).map(lossy))
            };
            let tokens = |index| -> rusqlite::Result<u64> {
                Ok(integer(row, index)?
                    .and_then(|n| n.try_into().ok())
                    .unwrap_or(0))
            };
            let model = text(5)?;
            let model = model
                .as_deref()
                .and_then(|json| sonic_rs::from_str::<Model<'_>>(json).ok());
            Ok(SessionInfo {
                id: text(0)?.unwrap_or_default(),
                title: text(1)?.filter(|title| !title.is_empty()),
                cwd: text(2)?,
                parent_id: text(3)?,
                forked_from: text(4)?,
                model: model.and_then(|model| model.name()),
                created_at: time(row, 6)?,
                updated_at: time(row, 7)?,
                archived_at: time(row, 8)?,
                usage: Usage {
                    input: tokens(9)?,
                    output: tokens(10)?.saturating_add(tokens(11)?),
                    cache_read: tokens(12)?,
                    cache_write: tokens(13)?,
                },
                cost: number(row, 14)?,
            })
        })?;
        rows.collect()
    };
    read().map_err(|source| failed(db, source))
}

/// A column's number, None if it holds something else.
fn integer(row: &Row<'_>, index: usize) -> rusqlite::Result<Option<i64>> {
    Ok(row.get_ref(index)?.as_i64().ok())
}

/// A column's number, 0 if it holds something else.
fn number(row: &Row<'_>, index: usize) -> rusqlite::Result<f64> {
    Ok(match row.get_ref(index)? {
        ValueRef::Real(number) => number,
        #[allow(clippy::cast_precision_loss)]
        ValueRef::Integer(number) => number as f64,
        _ => 0.0,
    })
}

/// A column's time, in milliseconds.
fn time(row: &Row<'_>, index: usize) -> rusqlite::Result<Option<Timestamp>> {
    Ok(integer(row, index)?.and_then(|ms| Timestamp::from_millisecond(ms).ok()))
}

fn failed(db: &Path, source: rusqlite::Error) -> Error {
    Error::Sqlite {
        path: db.to_owned(),
        source,
    }
}

/// Read a session. None if there is none with this ID.
///
/// # Errors
/// If the database can't be read. Broken messages are counted in [`Session::skipped`].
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

/// Bounds how many sessions are in memory at once before they are converted.
const SESSIONS_AT_ONCE: usize = 64;

/// Read several sessions; with a filter, only those with a matching message. Unknown IDs are
/// left out.
///
/// # Errors
/// If the database can't be read.
pub fn read_many<S: AsRef<str> + Sync>(
    db: &Path,
    ids: &[S],
    filter: &MessageFilter,
) -> Result<Batch, Error> {
    let mut batch = Batch::default();
    let Some(mut connection) = open(db)? else {
        return Ok(batch);
    };
    // A database that isn't OpenCode's is one error, not one for each session
    connection
        .prepare("SELECT 1 FROM session_v2")
        .map_err(|source| failed(db, source))?;
    let unfiltered = filter.is_empty();
    let matcher = filter.matcher();
    for ids in ids.chunks(SESSIONS_AT_ONCE) {
        let mut loaded = Vec::with_capacity(ids.len());
        for id in ids {
            // One session that can't be read doesn't hide the others
            match load(&mut connection, id.as_ref()) {
                Ok(stored) => loaded.extend(stored),
                Err(source) => batch.errors.push(ReadError {
                    session: id.as_ref().to_owned(),
                    message: source.to_string(),
                }),
            }
        }
        let blobs = blobs(db, &connection, &loaded).map_err(|source| failed(db, source))?;
        let sessions: Vec<Option<Session>> = loaded
            .into_par_iter()
            .with_max_len(1)
            .map(|stored| {
                let session = stored.convert(&blobs);
                if unfiltered {
                    Some(session)
                } else {
                    matcher.apply(session)
                }
            })
            .collect();
        batch.sessions.extend(sessions.into_iter().flatten());
    }
    Ok(batch)
}

/// A message by its ID, with its session's.
///
/// # Errors
/// If the database can't be read.
pub fn find_message(db: &Path, id: &str) -> Result<Option<(String, Message)>, Error> {
    let Some(connection) = open(db)? else {
        return Ok(None);
    };
    let session = connection
        .query_row(
            "SELECT session_id FROM session_message WHERE id = ?",
            [id],
            |row| Ok(bytes(row.get_ref(0)?).map(lossy).unwrap_or_default()),
        )
        .optional()
        .map_err(|source| failed(db, source))?;
    let Some(session) = session else {
        return Ok(None);
    };
    let messages = read(db, &session)?.unwrap_or_default().messages;
    let message = messages.into_iter().find(|message| message.id == id);
    Ok(message.map(|message| (session, message)))
}

/// The rows of a session.
struct Stored {
    id: String,
    title: Option<String>,
    created_at: Option<Timestamp>,
    updated_at: Option<Timestamp>,
    usage: Usage,
    messages: Vec<StoredMessage>,
}

struct StoredMessage {
    id: String,
    kind: String,
    created_at: Option<Timestamp>,
    data: Vec<u8>,
    /// Newer versions store the pieces of an answer on their own: type and data.
    parts: Vec<(String, Vec<u8>)>,
}

fn has_table(connection: &Connection, name: &str) -> rusqlite::Result<bool> {
    connection
        .prepare_cached("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?")?
        .exists([name])
}

/// The rows of a session, all as of the same moment. None if there is none with this ID.
fn load(connection: &mut Connection, id: &str) -> rusqlite::Result<Option<Stored>> {
    let transaction = connection.transaction()?;
    let session = transaction
        .prepare_cached(
            "SELECT title, time_created, time_updated, revert, tokens_input, tokens_output, \
             tokens_reasoning, tokens_cache_read, tokens_cache_write FROM session_v2 WHERE id = ?",
        )?
        .query_row([id], |row| {
            let tokens = |index| -> rusqlite::Result<u64> {
                Ok(integer(row, index)?
                    .and_then(|n| n.try_into().ok())
                    .unwrap_or(0))
            };
            let stored = Stored {
                id: id.to_owned(),
                title: bytes(row.get_ref(0)?)
                    .map(lossy)
                    .filter(|title| !title.is_empty()),
                created_at: time(row, 1)?,
                updated_at: time(row, 2)?,
                usage: Usage {
                    input: tokens(4)?,
                    output: tokens(5)?.saturating_add(tokens(6)?),
                    cache_read: tokens(7)?,
                    cache_write: tokens(8)?,
                },
                messages: Vec::new(),
            };
            Ok((stored, bytes(row.get_ref(3)?).map(<[u8]>::to_vec)))
        })
        .optional()?;
    let Some((mut stored, revert)) = session else {
        return Ok(None);
    };
    // Where the session was taken back to: what follows is only deleted with the next prompt
    let end = match revert.as_deref().and_then(reverted) {
        Some(message) => transaction
            .prepare_cached("SELECT seq FROM session_message WHERE session_id = ? AND id = ?")?
            .query_row([id, &message], |row| integer(row, 0))
            .optional()?
            .flatten(),
        None => None,
    };
    stored.messages = transaction
        .prepare_cached(
            "SELECT id, type, time_created, data FROM session_message \
             WHERE session_id = ? AND seq < ? ORDER BY seq",
        )?
        .query_map((id, end.unwrap_or(i64::MAX)), |row| {
            Ok(StoredMessage {
                id: bytes(row.get_ref(0)?).map(lossy).unwrap_or_default(),
                kind: bytes(row.get_ref(1)?).map(lossy).unwrap_or_default(),
                created_at: time(row, 2)?,
                data: bytes(row.get_ref(3)?).unwrap_or_default().to_vec(),
                parts: Vec::new(),
            })
        })?
        .collect::<Result<_, _>>()?;
    if has_table(&transaction, "session_part")? {
        let mut parts: HashMap<String, Vec<(String, Vec<u8>)>> = HashMap::new();
        let mut statement = transaction.prepare_cached(
            "SELECT message_id, type, data FROM session_part WHERE session_id = ? \
             ORDER BY message_id, ordinal",
        )?;
        let mut rows = statement.query([id])?;
        while let Some(row) = rows.next()? {
            let message = bytes(row.get_ref(0)?).map(lossy).unwrap_or_default();
            let kind = bytes(row.get_ref(1)?).map(lossy).unwrap_or_default();
            let data = bytes(row.get_ref(2)?).unwrap_or_default().to_vec();
            parts.entry(message).or_default().push((kind, data));
        }
        for message in &mut stored.messages {
            message.parts = parts.remove(&message.id).unwrap_or_default();
        }
    }
    Ok(Some(stored))
}

fn reverted(json: &[u8]) -> Option<String> {
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Revert<'a> {
        #[serde(borrow, rename = "messageID", deserialize_with = "text")]
        message: Str<'a>,
    }
    let revert: Revert<'_> = sonic_rs::from_slice(json).ok()?;
    revert.message.map(Cow::into_owned)
}

/// What is needed to look up the files that the sessions name.
fn blobs(db: &Path, connection: &Connection, sessions: &[Stored]) -> rusqlite::Result<Blobs> {
    let folder = db.parent().unwrap_or(Path::new("")).join("blobs");
    let mut stored = HashMap::new();
    let wanted: HashSet<&str> = sessions
        .iter()
        .flat_map(|session| &session.messages)
        .flat_map(|message| {
            let parts = message.parts.iter().map(|(_, data)| data);
            parts.chain([&message.data]).flat_map(|data| hashes(data))
        })
        .collect();
    if !wanted.is_empty() && has_table(connection, "blob")? {
        let mut statement = connection.prepare_cached("SELECT data FROM blob WHERE hash = ?")?;
        for hash in wanted {
            if folder.join(hash).exists() {
                continue;
            }
            let data = statement
                .query_row([hash], |row| Ok(bytes(row.get_ref(0)?).map(<[u8]>::to_vec)))
                .optional()?;
            stored.extend(data.flatten().map(|data| (hash.to_owned(), data)));
        }
    }
    Ok(Blobs { folder, stored })
}

impl Stored {
    fn convert(self, blobs: &Blobs) -> Session {
        let mut messages = Vec::new();
        let mut skipped = 0;
        for stored in &self.messages {
            if let Ok(data) = sonic_rs::from_slice::<Data<'_>>(&stored.data) {
                messages.extend(stored.message(&data, blobs, &mut skipped));
            } else if let Some(fixed) = repair_json(&stored.data)
                && let Ok(data) = sonic_rs::from_str::<Data<'_>>(&fixed)
            {
                messages.extend(stored.message(&data, blobs, &mut skipped));
            } else {
                skipped += 1;
            }
        }
        Session {
            key: self.id,
            title: self.title,
            started_at: self.created_at,
            updated_at: self.updated_at,
            messages,
            usage: self.usage,
            skipped,
        }
    }
}

impl StoredMessage {
    fn message(&self, data: &Data<'_>, blobs: &Blobs, skipped: &mut usize) -> Option<Message> {
        let filled = |text: &Str<'_>| text.as_deref().filter(|t| !t.is_empty()).map(str::to_owned);
        let user = |text: String, parts: Vec<Part>| Message {
            id: self.id.clone(),
            parent_id: None,
            role: Role::User,
            author: (self.kind == "compaction").then_some(Author::Program),
            timestamp: self.created_at,
            model: None,
            stop_reason: None,
            usage: Usage::default(),
            text,
            parts,
        };
        let said = |text: String| Some(user(text.clone(), vec![Part::Text(text)]));
        match self.kind.as_str() {
            "user" => {
                let mut shown: Vec<String> = filled(&data.text).into_iter().collect();
                let mut contents: Vec<Content> = shown.iter().cloned().map(Content::Text).collect();
                for file in &data.files {
                    if let Some(content) = file.content(blobs) {
                        shown.push(match &file.name {
                            Some(name) => format!("[{name}]"),
                            None => "[file]".to_owned(),
                        });
                        contents.push(content);
                    }
                }
                let parts = match contents.as_slice() {
                    [] => return None,
                    [Content::Text(text)] => vec![Part::Text(text.clone())],
                    _ => vec![Part::Content(contents)],
                };
                Some(user(shown.join("\n"), parts))
            }
            "assistant" => Some(self.answer(data, blobs, skipped)),
            // What the user ran themselves. In the background, its end is reported on its own
            "shell" if !data.metadata.as_ref().is_some_and(|m| m.background) => {
                let output = data
                    .output
                    .as_ref()
                    .and_then(|output| filled(&output.output));
                let command = data.command.as_deref().unwrap_or_default();
                said(match output {
                    Some(output) => format!("$ {command}\n{output}"),
                    None => format!("$ {command}"),
                })
            }
            "skill" => said(format!("/{}", filled(&data.name)?)),
            // One the provider made has only its own items
            "compaction" if data.status.as_deref() == Some("completed") => {
                said(filled(&data.summary)?)
            }
            _ => None,
        }
    }

    fn answer(&self, data: &Data<'_>, blobs: &Blobs, skipped: &mut usize) -> Message {
        let mut answer = Answer::default();
        for (kind, json) in &self.parts {
            if let Ok(block) = sonic_rs::from_slice::<Block<'_>>(json) {
                answer.add(kind, &block, blobs);
            } else if let Some(fixed) = repair_json(json)
                && let Ok(block) = sonic_rs::from_str::<Block<'_>>(&fixed)
            {
                answer.add(kind, &block, blobs);
            } else {
                *skipped += 1;
            }
        }
        for block in &data.content {
            answer.add(block.kind.as_deref().unwrap_or_default(), block, blobs);
        }
        Message {
            id: self.id.clone(),
            parent_id: None,
            role: Role::Assistant,
            author: Some(Author::Agent),
            timestamp: self.created_at,
            model: data.model.as_ref().and_then(Model::name),
            stop_reason: match (&data.finish, &data.error) {
                (Some(finish), _) => Some(finish.to_string()),
                (None, Some(_)) => Some("error".to_owned()),
                (None, None) => None,
            },
            usage: data.tokens.as_ref().map(Usage::from).unwrap_or_default(),
            text: answer.shown.join("\n"),
            parts: answer.parts,
        }
    }
}

#[derive(Default)]
struct Answer {
    shown: Vec<String>,
    parts: Vec<Part>,
}

impl Answer {
    fn add(&mut self, kind: &str, block: &Block<'_>, blobs: &Blobs) {
        let text = block.text.as_deref().unwrap_or_default();
        match kind {
            "text" if !text.is_empty() => {
                self.shown.push(text.to_owned());
                self.parts.push(Part::Text(text.to_owned()));
            }
            "reasoning" if !text.is_empty() => {
                self.shown.push(format!("<thinking>\n{text}\n</thinking>"));
                self.parts.push(Part::Thinking {
                    text: text.to_owned(),
                    signature: None,
                });
            }
            "tool" => self.tool(block, blobs),
            _ => {}
        }
    }

    fn tool(&mut self, block: &Block<'_>, blobs: &Blobs) {
        let id = block.id.as_deref().unwrap_or_default();
        let name = block.name.as_deref().unwrap_or_default();
        let Some(state) = &block.state else { return };
        self.parts.push(Part::ToolCall {
            id: id.to_owned(),
            name: name.to_owned(),
            args: match state.input.as_ref().map(LazyValue::as_raw_str) {
                Some(raw) if raw.starts_with('{') => raw.to_owned(),
                _ => "{}".to_owned(),
            },
        });
        let is_error = state.status.as_deref() == Some("error");
        if !is_error && state.status.as_deref() != Some("completed") {
            return; // Still running
        }
        let mut content: Vec<Content> = state
            .content
            .iter()
            .filter_map(|item| match (&item.text, &item.uri) {
                (Some(text), _) => Some(Content::Text(text.to_string())),
                (None, Some(uri)) => {
                    let mime = item.mime.as_deref().unwrap_or_default();
                    blobs.content(uri, mime, item.name.as_deref())
                }
                (None, None) => None,
            })
            .collect();
        if content.is_empty() {
            let message = state
                .error
                .as_ref()
                .and_then(|error| error.message.as_ref());
            content.extend(message.map(|message| Content::Text(message.to_string())));
        }
        self.parts.push(Part::ToolResult {
            call_id: id.to_owned(),
            name: name.to_owned(),
            content,
            is_error,
        });
    }
}

impl File<'_> {
    fn content(&self, blobs: &Blobs) -> Option<Content> {
        let mime = self.mime.as_deref().unwrap_or("application/octet-stream");
        match (&self.data, &self.uri) {
            (Some(data), _) => Some(Content::Binary {
                media_type: mime.to_owned(),
                data: decode_base64(data)?,
            }),
            (None, Some(uri)) => blobs.content(uri, mime, self.name.as_deref()),
            (None, None) => None,
        }
    }
}

/// The tokens used since a time, by hour and model. What a fork has from its source counts
/// only there.
///
/// # Errors
/// If the database can't be read. Broken messages are left out.
pub fn usage(db: &Path, since: Timestamp) -> Result<Vec<UsageRow>, Error> {
    let Some(connection) = open(db)? else {
        return Ok(Vec::new());
    };
    let read = || -> rusqlite::Result<Vec<UsageRow>> {
        // The copies in a fork keep their times, from before it was made
        let mut statement = connection.prepare(
            "SELECT m.time_created, m.data FROM session_message m \
             JOIN session_v2 s ON s.id = m.session_id \
             WHERE m.type IN ('assistant', 'compaction') AND m.time_created >= ? \
             AND (s.fork_session_id IS NULL OR m.time_created >= s.time_created) \
             ORDER BY m.time_created, m.id",
        )?;
        let mut hours = Hours::default();
        let mut rows = statement.query([since.as_millisecond()])?;
        while let Some(row) = rows.next()? {
            let (Some(time), Some(json)) = (time(row, 0)?, bytes(row.get_ref(1)?)) else {
                continue;
            };
            let mut add = |json: &[u8]| -> Option<()> {
                let data: Totals<'_> = sonic_rs::from_slice(json).ok()?;
                let model = data.model.as_ref().and_then(Model::name);
                if let Some(tokens) = &data.tokens {
                    hours.add(time, model, tokens.into());
                }
                Some(())
            };
            if add(json).is_none()
                && let Some(fixed) = repair_json(json)
            {
                add(fixed.as_bytes());
            }
        }
        Ok(hours.rows())
    };
    read().map_err(|source| failed(db, source))
}

/// A message without its content.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Totals<'a> {
    #[serde(borrow, deserialize_with = "object")]
    model: Option<Model<'a>>,
    #[serde(deserialize_with = "object")]
    tokens: Option<Tokens>,
}
