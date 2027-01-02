//! Claude Code's transcripts: `~/.claude/projects/<project>/<session>.jsonl`.
//!
//! A transcript is a chain of lines (`parentUuid`): one for a prompt, one per content block of
//! an answer (they share `message.id` and its usage), one per tool result. Claude Code only
//! appends: what was rewound or compacted stays in the file, and the links tell what is part
//! of the conversation.

mod convert;
mod info;
mod raw;
mod thread;
mod title;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use jiff::Timestamp;
use jsonlscan::{Expr, Options, SelectQuery, Value};
use rayon::prelude::*;

pub(crate) use info::info;
pub use info::{SessionInfo, by_start, session_infos};

use crate::model::{Hours, Matcher};
use crate::text::{lines, modified, timestamp};
use crate::{Batch, Error, Message, MessageFilter, ReadError, Session, Usage, UsageRow};
use raw::{Entry, parse};
use thread::View;

/// What tells a conversation: system lines mark compactions and withdrawn messages.
const CONVERSATION: [&str; 3] = ["user", "assistant", "system"];
const MESSAGES: [&str; 2] = ["user", "assistant"];
/// Every line that has a place in the chain.
const CHAIN: [&str; 6] = [
    "user",
    "assistant",
    "system",
    "attachment",
    "progress",
    "saved_hook_context",
];

/// Read a session: the conversation as it is now.
///
/// # Errors
/// If the file can't be read. Broken lines are counted in [`Session::skipped`].
pub fn read(path: &Path) -> Result<Session, Error> {
    let everything = MessageFilter::default();
    read_matching(path, &everything.matcher(), true, View::Current).map(Option::unwrap_or_default)
}

/// The whole conversation for `sessions`, including what came before compactions.
pub(crate) fn read_whole(
    path: &Path,
    mentions: Option<&MessageFilter>,
) -> Result<Option<Session>, Error> {
    let everything = MessageFilter::default();
    let matcher = mentions.unwrap_or(&everything).matcher();
    read_matching(path, &matcher, mentions.is_none(), View::Whole)
}

/// How many messages [`read_whole`] gives, without converting them.
pub(crate) fn count_whole(path: &Path) -> Result<u64, Error> {
    let data = raw::read(path)?;
    let lines = lines(&data);
    let mut repaired = Vec::new();
    let (entries, _) = parse(&lines, &CONVERSATION, &mut repaired);
    Ok(thread::conversation(&entries, &lines, View::Whole).len() as u64)
}

/// Read a session with its matching messages. None if there are none, unless `empty`.
fn read_matching(
    path: &Path,
    matcher: &Matcher<'_>,
    empty: bool,
    view: View,
) -> Result<Option<Session>, Error> {
    let data = raw::read(path)?;
    let lines = lines(&data);
    let mut repaired = Vec::new();
    let (entries, skipped) = parse(&lines, &CONVERSATION, &mut repaired);
    let tools = raw::tool_names(&entries);
    let all = || entries.iter().filter(|e| e.is_message());

    let mut usage = Usage::default();
    // Each block of a response repeats its usage so far: the last one counts
    let mut responses: HashMap<&str, Usage> = HashMap::new();
    for entry in all().filter(|e| e.is("assistant")) {
        match entry.response_id() {
            Some(id) => _ = responses.insert(id, convert::usage(entry)),
            None => usage += convert::usage(entry),
        }
    }
    responses
        .into_values()
        .for_each(|response| usage += response);

    let time = |entry: &Entry<'_>| entry.timestamp.as_deref().and_then(timestamp);
    let conversation = thread::conversation(&entries, &lines, view);
    // Before anything is converted: that decodes images, for one
    if !matcher.session(conversation.iter().map(|entry| convert::text(entry))) {
        return Ok(None);
    }
    let messages: Vec<Message> = conversation
        .into_par_iter()
        .with_min_len(32)
        .filter_map(|entry| {
            let (role, time, text) = (convert::role(entry), time(entry), convert::text(entry));
            matcher
                .message(role, time, &text)
                .then(|| convert::message(entry, &tools, time, text.into_owned()))
        })
        .collect();
    if messages.is_empty() && !empty {
        return Ok(None);
    }
    Ok(Some(Session {
        key: path.to_string_lossy().into_owned(),
        title: title::title(&head(&data), &tail(&data)),
        started_at: all().find_map(time),
        updated_at: all().rev().find_map(time),
        messages,
        usage,
        skipped,
    }))
}

fn head(data: &[u8]) -> std::borrow::Cow<'_, str> {
    String::from_utf8_lossy(&data[..data.len().min(title::REACH)])
}

fn tail(data: &[u8]) -> std::borrow::Cow<'_, str> {
    String::from_utf8_lossy(&data[data.len().saturating_sub(title::REACH)..])
}

/// Read several sessions in parallel, those without a (matching) message left out.
#[must_use]
pub fn read_many(paths: &[PathBuf], filter: &MessageFilter) -> Batch {
    let matcher = filter.matcher();
    let read: Vec<_> = paths
        .par_iter()
        .with_max_len(1)
        .map(|path| match (filter.since, modified(path)) {
            // Nothing was written since
            (Some(since), Some(modified)) if modified < since => Ok(None),
            _ => read_matching(path, &matcher, false, View::Current)
                .map_err(|error| ReadError::of(path, &error)),
        })
        .collect();
    let mut batch = Batch::default();
    for result in read {
        match result {
            Ok(session) => batch.sessions.extend(session),
            Err(error) => batch.errors.push(error),
        }
    }
    batch
}

/// A message by its ID, with the transcript it is in.
///
/// # Errors
/// If the search fails. Transcripts that can't be read are passed over.
pub fn find_message(paths: &[PathBuf], id: &str) -> Result<Option<(PathBuf, Message)>, Error> {
    for path in with_id(paths, id)? {
        let Ok(data) = raw::read(&path) else { continue };
        let mut repaired = Vec::new();
        let (entries, _) = parse(&lines(&data), &MESSAGES, &mut repaired);
        if let Some(entry) = entries.iter().find(|e| e.is_message() && e.id() == id) {
            let message = convert::whole(entry, &raw::tool_names(&entries));
            return Ok(Some((path, message)));
        }
    }
    Ok(None)
}

/// The transcripts that can have a message with this ID.
fn with_id(paths: &[PathBuf], id: &str) -> Result<Vec<PathBuf>, Error> {
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || b"-_.:".contains(&byte);
    if id.bytes().all(plain) {
        containing(paths, id)
    } else {
        Ok(paths.to_owned()) // JSON can have it with escapes
    }
}

/// The transcripts with `text` in a line as it is stored (with JSON's escapes, that is), in the
/// order given.
///
/// # Errors
/// If the search fails.
pub fn containing(paths: &[PathBuf], text: &str) -> Result<Vec<PathBuf>, Error> {
    // A line never has a raw line break in it. Without paths, jsonlscan has nothing to list.
    if paths.is_empty() || text.is_empty() || text.contains('\n') {
        return Ok(Vec::new());
    }
    let found = jsonlscan::search(paths, text.as_bytes(), &every_file())?;
    Ok(found.files.into_iter().map(PathBuf::from).collect())
}

fn every_file() -> Options {
    Options {
        extensions: Vec::new(),
        ..Options::default()
    }
}

/// The message `id` and those it follows, the oldest first, each with its transcript.
///
/// A chain can span transcripts: the first message of a fork follows one of its source. They
/// are looked up in `paths`; `start` is read first, if given.
///
/// # Errors
/// If the search fails. Transcripts that can't be read are passed over.
pub fn ancestry(
    paths: &[PathBuf],
    id: &str,
    start: Option<&Path>,
) -> Result<Vec<(PathBuf, Message)>, Error> {
    let mut chains = Chains::default();
    if let Some(path) = start {
        chains.add(path);
    }
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    let mut current = Some(id.to_owned());
    while let Some(id) = current
        .take()
        .filter(|id| !id.is_empty() && !seen.contains(id))
    {
        if !chains.places.contains_key(&id) {
            for path in with_id(paths, &id)? {
                chains.add(&path);
                if chains.places.contains_key(&id) {
                    break;
                }
            }
        }
        let Some(&(file, link)) = chains.places.get(&id) else {
            break;
        };
        found.push((file, link));
        current.clone_from(&chains.files[file].links[link].parent);
        seen.insert(id);
    }
    let message = |(file, link): (usize, usize)| {
        let file = &chains.files[file];
        Some((file.path.clone(), file.message(link)?))
    };
    Ok(found.into_iter().rev().filter_map(message).collect())
}

/// Transcripts read to follow links, with the place (file, link) of each line's ID.
#[derive(Default)]
struct Chains {
    files: Vec<ChainFile>,
    places: HashMap<String, (usize, usize)>,
    read: HashSet<PathBuf>,
}

struct ChainFile {
    path: PathBuf,
    data: Vec<u8>,
    links: Vec<Link>,
    tools: IndexMap<String, String>,
}

struct Link {
    parent: Option<String>,
    line: std::ops::Range<usize>,
}

impl Chains {
    fn add(&mut self, path: &Path) {
        if !self.read.insert(path.to_owned()) {
            return;
        }
        let Ok(data) = raw::read(path) else { return };
        let mut links = Vec::new();
        let mut places = HashMap::new();
        let tools = {
            let lines = lines(&data);
            let mut repaired = Vec::new();
            let (entries, _) = raw::parse_at(&lines, &CHAIN, &mut repaired);
            for (at, entry) in entries.iter().filter(|(_, e)| e.uuid.is_some()) {
                let start = lines[*at].as_ptr().addr() - data.as_ptr().addr();
                places.insert(entry.id().to_owned(), (self.files.len(), links.len()));
                links.push(Link {
                    parent: entry.parent().map(str::to_owned),
                    line: start..start + lines[*at].len(),
                });
            }
            raw::tool_names(entries.iter().map(|(_, e)| e))
                .into_iter()
                .map(|(id, name)| (id.to_owned(), name.to_owned()))
                .collect()
        };
        for (id, place) in places {
            self.places.entry(id).or_insert(place);
        }
        self.files.push(ChainFile {
            path: path.to_owned(),
            data,
            links,
            tools,
        });
    }
}

impl ChainFile {
    /// The message in a link's line, if it is one.
    fn message(&self, link: usize) -> Option<Message> {
        let mut repaired = Vec::new();
        let line = &self.data[self.links[link].line.clone()];
        let (entries, _) = parse(&[line], &MESSAGES, &mut repaired);
        let entry = entries.first().filter(|e| e.is_message())?;
        let tools = self
            .tools
            .iter()
            .map(|(id, name)| (id.as_str(), name.as_str()))
            .collect();
        Some(convert::whole(entry, &tools))
    }
}

/// The tokens used since a time, by hour and model. A response counts once, with the usage
/// and in the hour of its last block.
///
/// # Errors
/// If the scan fails.
pub fn usage(paths: &[PathBuf], since: Timestamp) -> Result<Vec<UsageRow>, Error> {
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    // Rules out most lines; a time can be of another zone, up to a day apart
    let earliest = since
        .checked_sub(jiff::SignedDuration::from_hours(48))
        .unwrap_or(Timestamp::MIN)
        .strftime("%Y-%m-%d")
        .to_string();
    let time = Expr::field("timestamp");
    let tokens = |name: &str| Expr::field(&format!("message.usage.{name}"));
    let query = SelectQuery {
        filter: Some(
            Expr::field("type")
                .eq("assistant")
                .and(Expr::field("message.type").eq("message"))
                .and(time.clone().slice(0, Some(10)).gte(earliest)),
        ),
        select: [
            ("file", Expr::File),
            ("id", Expr::field("message.id")),
            ("model", Expr::field("message.model")),
            ("time", time),
            ("input", tokens("input_tokens")),
            ("output", tokens("output_tokens")),
            ("read", tokens("cache_read_input_tokens")),
            ("write", tokens("cache_creation_input_tokens")),
        ]
        .into_iter()
        .map(|(name, expr)| (name.to_owned(), expr))
        .collect(),
    };
    let mut hours = Hours::default();
    let mut add = |[_, _, model, time, input, output, read, write]: [Value; 8]| {
        let Some(time) = string(time)
            .and_then(|time| timestamp(&time))
            .filter(|time| *time >= since)
        else {
            return;
        };
        let usage = Usage {
            input: number(&input),
            output: number(&output),
            cache_read: number(&read),
            cache_write: number(&write),
        };
        hours.add(time, string(model), usage);
    };
    // Bounds what is in memory; files are independent, so the result is the same
    for paths in paths.chunks(64) {
        let table = jsonlscan::scan(paths, &query, &every_file())?;
        let mut responses: IndexMap<(String, String), [Value; 8]> = IndexMap::new();
        for row in table.rows {
            let Ok(row) = <[Value; 8]>::try_from(row) else {
                continue;
            };
            match (&row[0], &row[1]) {
                (Value::String(file), Value::String(id)) if !id.is_empty() => {
                    responses.insert((file.clone(), id.clone()), row);
                }
                _ => add(row),
            }
        }
        responses.into_values().for_each(&mut add);
    }
    Ok(hours.rows())
}

fn string(value: Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text),
        _ => None,
    }
}

/// A count; zero if it is something else.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn number(value: &Value) -> u64 {
    let json = value.to_json();
    json.as_u64()
        .or_else(|| json.as_f64().map(|n| n as u64))
        .unwrap_or(0)
}
