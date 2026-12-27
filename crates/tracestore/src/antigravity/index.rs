//! Which conversations there are, from the indexes and the folders of transcripts.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use rayon::prelude::*;
use rusqlite::{Connection, Row};

use super::transcript;
use crate::sqlite::{bytes, lossy, open};
use crate::text::{modified, timestamp, title};
use crate::{Error, ReadError};

/// A conversation, without its messages.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConversationInfo {
    pub id: String,
    /// The one Antigravity made, else the start of the first prompt.
    pub title: Option<String>,
    /// The folders it works in, the current directory first.
    pub folders: Vec<String>,
    pub updated_at: Option<Timestamp>,
    /// The conversation whose subagent it is.
    pub parent_id: Option<String>,
    /// Whether it is a subagent's. If no index has it, its parent isn't known.
    pub is_subagent: bool,
    /// The kind of subagent.
    pub subagent: Option<String>,
    pub steps: u64,
    /// The transcript with everything. None if it was never written.
    pub transcript: Option<PathBuf>,
    /// The one with long texts shortened: enough to count, and quicker to read.
    pub short_transcript: Option<PathBuf>,
}

/// The conversations found, and the indexes that couldn't be read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listing {
    pub conversations: Vec<ConversationInfo>,
    pub errors: Vec<ReadError>,
}

const COLUMNS: [&str; 9] = [
    "conversation_id",
    "title",
    "preview",
    "workspace_uris",
    "last_modified_time",
    "parent_conversation_id",
    "nesting_depth",
    "agent_name",
    "step_count",
];

/// The transcripts of a conversation: the full one, the short one.
type Transcripts = (Option<PathBuf>, Option<PathBuf>);

/// Whether an ID is the name of a folder and nothing else.
fn is_name(id: &str) -> bool {
    id.starts_with(|c: char| c.is_ascii_alphanumeric())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn transcripts(root: &Path, id: &str) -> Option<Transcripts> {
    let logs = root
        .join("brain")
        .join(id)
        .join(".system_generated")
        .join("logs");
    let existing = |name| Some(logs.join(name)).filter(|path| path.is_file());
    let short = existing("transcript.jsonl");
    let full = existing("transcript_full.jsonl").or_else(|| short.clone());
    full.is_some().then_some((full, short))
}

/// The conversations, or the one with this ID.
pub(super) fn list(roots: &[PathBuf], only: Option<&str>) -> Listing {
    let mut listing = Listing::default();
    if only.is_some_and(|id| !is_name(id)) {
        return listing;
    }
    let mut files: HashMap<String, Transcripts> = HashMap::new();
    let mut rows: HashMap<String, (bool, ConversationInfo)> = HashMap::new();
    for root in roots {
        let ids = match only {
            Some(id) => vec![id.to_owned()],
            None => names(&root.join("brain")),
        };
        let mut found: HashMap<String, Transcripts> = ids
            .into_par_iter()
            .filter_map(|id| transcripts(root, &id).map(|paths| (id, paths)))
            .collect();
        let index = root.join("conversation_summaries.db");
        match indexed(&index, only) {
            Ok(indexed) => {
                for row in indexed.into_iter().filter(|row| is_name(&row.id)) {
                    // The index next to the transcript knows best, else the last one updated
                    let rank = (found.contains_key(&row.id), row.updated_at);
                    match rows.get(&row.id) {
                        Some((had, known)) if (*had, known.updated_at) >= rank => {}
                        _ => {
                            // The transcript is the one that the row is about
                            if let Some(paths) = found.remove(&row.id) {
                                files.insert(row.id.clone(), paths);
                            }
                            rows.insert(row.id.clone(), (rank.0, row));
                        }
                    }
                }
            }
            Err(error) => listing.errors.push(ReadError::of(&index, &error)),
        }
        for (id, paths) in found {
            files.entry(id).or_insert(paths);
        }
    }
    let unlisted: Vec<ConversationInfo> = files
        .par_iter()
        .filter(|(id, _)| !rows.contains_key(*id))
        .map(|(id, (full, short))| unindexed(id, short.as_ref().or(full.as_ref())))
        .collect();
    let known = rows.into_values().map(|(_, info)| info);
    listing.conversations = known.chain(unlisted).collect();
    for info in &mut listing.conversations {
        if let Some(paths) = files.remove(&info.id) {
            (info.transcript, info.short_transcript) = paths;
        }
    }
    listing.conversations.sort_unstable_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    listing
}

/// The folders in `brain`, those that can be a conversation's.
fn names(brain: &Path) -> Vec<String> {
    let entries = std::fs::read_dir(brain).into_iter().flatten().flatten();
    entries
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| is_name(name))
        .collect()
}

/// A conversation only known by its transcript.
fn unindexed(id: &str, path: Option<&PathBuf>) -> ConversationInfo {
    let start = path.and_then(|path| transcript::start(path).ok());
    let start = start.unwrap_or_default();
    ConversationInfo {
        id: id.to_owned(),
        title: start.prompt.as_deref().and_then(title),
        updated_at: path.and_then(|path| modified(path)),
        is_subagent: start.is_subagent,
        ..ConversationInfo::default()
    }
}

fn indexed(db: &Path, only: Option<&str>) -> Result<Vec<ConversationInfo>, Error> {
    let Some(connection) = open(db)? else {
        return Ok(Vec::new());
    };
    rows(&connection, only).map_err(|source| Error::Sqlite {
        path: db.to_owned(),
        source,
    })
}

fn rows(connection: &Connection, only: Option<&str>) -> rusqlite::Result<Vec<ConversationInfo>> {
    // Not every version has all of them
    let mut statement = connection.prepare("PRAGMA table_info(conversation_summaries)")?;
    let columns = statement
        .query_map([], |row| row.get::<_, String>("name"))?
        .collect::<rusqlite::Result<HashSet<_>>>()?;
    let wanted: Vec<&str> = COLUMNS
        .into_iter()
        .filter(|name| columns.contains(*name))
        .collect();
    if !wanted.contains(&"conversation_id") {
        return Ok(Vec::new());
    }
    let condition = only.map_or("", |_| " WHERE conversation_id = ?");
    let query = format!(
        "SELECT {} FROM conversation_summaries{condition}",
        wanted.join(", ")
    );
    let mut statement = connection.prepare(&query)?;
    let read = |row: &Row<'_>| -> rusqlite::Result<ConversationInfo> {
        let value = |name| {
            let at = wanted.iter().position(|column| *column == name);
            at.map(|at| row.get_ref(at)).transpose()
        };
        let text = |name| -> rusqlite::Result<Option<String>> {
            let text = value(name)?.and_then(bytes).map(lossy);
            Ok(text.filter(|text| !text.is_empty()))
        };
        let number = |name| -> rusqlite::Result<u64> {
            let number = value(name)?.and_then(|value| value.as_i64().ok());
            Ok(number.and_then(|n| n.try_into().ok()).unwrap_or(0))
        };
        let parent_id = text("parent_conversation_id")?;
        let folders = text("workspace_uris")?;
        Ok(ConversationInfo {
            id: text("conversation_id")?.unwrap_or_default(),
            title: match text("title")? {
                Some(title) => Some(title),
                None => text("preview")?.as_deref().and_then(title),
            },
            folders: folders.as_deref().map(folders_of).unwrap_or_default(),
            // An unset time is one in the year 1
            updated_at: text("last_modified_time")?
                .and_then(|text| timestamp(&text))
                .filter(|time| *time > Timestamp::UNIX_EPOCH),
            is_subagent: parent_id.is_some() || number("nesting_depth")? > 0,
            parent_id,
            subagent: text("agent_name")?,
            steps: number("step_count")?,
            transcript: None,
            short_transcript: None,
        })
    };
    let parameters: &[&dyn rusqlite::ToSql] = match &only {
        Some(id) => &[id],
        None => &[],
    };
    statement.query_map(parameters, read)?.collect()
}

/// The folders of a JSON list of `file://` URLs. A folder on another machine isn't one here.
fn folders_of(json: &str) -> Vec<String> {
    let urls: Vec<serde_json::Value> = serde_json::from_str(json).unwrap_or_default();
    urls.iter()
        .filter_map(|url| url.as_str())
        .filter_map(|url| match url.split_once("://") {
            Some(("file", rest)) => {
                let (host, path) = rest.split_at(rest.find('/')?);
                matches!(host, "" | "localhost").then(|| local(&unescape(path)))
            }
            Some(_) => None,
            None => Some(url.to_owned()).filter(|url| !url.is_empty()),
        })
        .collect()
}

/// The path in a URL as the system writes it.
fn local(path: &str) -> String {
    if !cfg!(windows) {
        return path.to_owned();
    }
    let drive = path
        .strip_prefix('/')
        .filter(|rest| rest.as_bytes().get(1) == Some(&b':'));
    drive.unwrap_or(path).replace('/', "\\")
}

/// `%20` and the like as the bytes they stand for.
fn unescape(text: &str) -> String {
    let mut found = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let [first, tail @ ..] = rest {
        let hex = |byte: u8| {
            char::from(byte)
                .to_digit(16)
                .and_then(|n| u8::try_from(n).ok())
        };
        match (first, tail) {
            (b'%', [high, low, after @ ..]) if hex(*high).is_some() && hex(*low).is_some() => {
                let byte = hex(*high).zip(hex(*low)).map(|(high, low)| high * 16 + low);
                found.extend(byte);
                rest = after;
            }
            _ => {
                found.push(*first);
                rest = tail;
            }
        }
    }
    lossy(&found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(not(windows))]
    fn folders_from_urls() {
        let json = r#"["file:///a%20b/%C3%A4%", "vscode-remote://ssh/x", "file://host/x", "/plain", "", 1]"#;
        assert_eq!(folders_of(json), ["/a b/ä%", "/plain"]);
        assert!(folders_of("no json").is_empty());
    }

    #[test]
    fn ids_are_names() {
        assert!(is_name("0a-b_c"));
        for id in ["", "..", "a/b", "a\\b", "-a", ".a", "a.b"] {
            assert!(!is_name(id), "{id}");
        }
    }
}
