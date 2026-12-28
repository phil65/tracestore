//! Codex' threads: `~/.codex/sessions/<year>/<month>/<day>/rollout-<time>-<thread ID>.jsonl`.
//!
//! A rollout has the items the model got and wrote, and events about them. It is only ever
//! appended to: turns that were taken back stay in it. What is read is the thread as Codex
//! shows it: all turns, also those from before a compaction, without what was taken back and
//! without the instructions and notices that Codex sends in the user's name. A turn is a
//! prompt and an answer with all its tool calls and results, in order.

mod context;
mod files;
mod raw;
mod thread;

use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use rayon::prelude::*;

pub use files::rollouts;
pub(crate) use files::{Homes, can_have, thread_id};

use crate::model::{Hours, Matcher};
use crate::text::{modified, timestamp, title};
use crate::{Batch, Error, Message, MessageFilter, ReadError, Session, UsageRow};
use raw::Kind;

/// What a thread is about, without its messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadInfo {
    pub id: String,
    pub path: PathBuf,
    /// Its name, else the first prompt; shortened for display.
    pub title: Option<String>,
    /// The working directory it was started in.
    pub cwd: Option<String>,
    pub started_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
    /// The thread whose subagent it is.
    pub parent_id: Option<String>,
    /// The thread it continues a copy of.
    pub forked_from: Option<String>,
}

/// Read a thread: the conversation as it is now.
///
/// A fork has the turns of its source up to there, if that one's file is still around.
///
/// # Errors
/// If the file can't be read. Broken lines are counted in [`Session::skipped`].
pub fn read(path: &Path) -> Result<Session, Error> {
    read_with(path, &Homes::default())
}

/// Read a thread; what is looked up for it stays in `homes`.
pub(crate) fn read_with(path: &Path, homes: &Homes) -> Result<Session, Error> {
    thread::read(path, homes)
}

/// Read several threads in parallel, those without a (matching) message left out.
#[must_use]
pub fn read_many(paths: &[PathBuf], filter: &MessageFilter) -> Batch {
    let homes = Homes::default();
    let matcher: Matcher<'_> = filter.matcher();
    let read: Vec<_> = paths
        .par_iter()
        .with_max_len(1)
        .map(|path| match (filter.since, modified(path)) {
            // Nothing was written since
            (Some(since), Some(modified)) if modified < since => Ok(None),
            _ => thread::read(path, &homes)
                .map(|session| matcher.apply(session))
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

/// A message by its ID, with the rollout it is in. IDs of turns without one of Codex' are only
/// unique in their thread: the first match in `paths` counts.
#[must_use]
pub fn find_message(paths: &[PathBuf], id: &str) -> Option<(PathBuf, Message)> {
    let homes = Homes::default();
    paths.par_iter().with_max_len(1).find_map_first(|path| {
        let session = thread::read(path, &homes).ok()?;
        let message = session.messages.into_iter().find(|m| m.id == id)?;
        Some((path.clone(), message))
    })
}

/// The threads of these rollouts that have a prompt, the last active first.
///
/// Only the ends of a file are read. Those that can't be are left out.
#[must_use]
pub fn thread_infos(paths: &[PathBuf], cwd: Option<&str>, limit: Option<usize>) -> Vec<ThreadInfo> {
    let homes = Homes::default();
    let mut infos: Vec<ThreadInfo> = paths
        .par_iter()
        .filter_map(|path| info(path, cwd, &homes).ok()?)
        .collect();
    infos.sort_by_key(|info| std::cmp::Reverse(info.updated_at));
    infos.truncate(limit.unwrap_or(usize::MAX));
    infos
}

/// The info of a thread, None if it has no prompt or was started elsewhere than in `cwd`.
pub(crate) fn info(
    path: &Path,
    cwd: Option<&str>,
    homes: &Homes,
) -> Result<Option<ThreadInfo>, Error> {
    let failed = |source| Error::Io {
        path: path.to_owned(),
        source,
    };
    if !files::is_packed(path)
        && let Ok(file) = std::fs::File::open(path)
    {
        let size = file.metadata().map_err(failed)?.len();
        return info_of(path, cwd, homes, file, size).map_err(failed);
    }
    // Packed, maybe since it was listed
    let data = files::read(path)?;
    let size = data.len() as u64;
    info_of(path, cwd, homes, std::io::Cursor::new(data), size).map_err(failed)
}

fn info_of(
    path: &Path,
    cwd: Option<&str>,
    homes: &Homes,
    mut file: impl Read + Seek,
    size: u64,
) -> std::io::Result<Option<ThreadInfo>> {
    let mut info: Option<ThreadInfo> = None;
    let mut based = false;
    let mut start = 0;
    let mut prompt = None;
    let mut reader = BufReader::with_capacity(1 << 16, &mut file);
    let mut buffer = Vec::new();
    while prompt.is_none() {
        buffer.clear();
        if reader.read_until(b'\n', &mut buffer)? == 0 {
            break;
        }
        let Ok(Some(line)) = raw::line(0, buffer.trim_ascii()) else {
            continue;
        };
        let payload = &line.payload;
        let owned = |text: &Option<std::borrow::Cow<'_, str>>| text.as_deref().map(str::to_owned);
        match line.kind {
            Kind::Meta if info.is_none() => {
                if cwd.is_some_and(|cwd| payload.cwd.as_deref() != Some(cwd)) {
                    return Ok(None);
                }
                // A fork can go on without a prompt of its own
                based = payload.history_base.is_some();
                start = payload.subagent_history_start_ordinal.unwrap_or(0);
                let started = payload.timestamp.as_ref().or(line.timestamp.as_ref());
                info = Some(ThreadInfo {
                    id: files::thread_id(path)
                        .map(str::to_owned)
                        .or_else(|| owned(&payload.id))
                        .unwrap_or_default(),
                    path: path.to_owned(),
                    title: None,
                    cwd: owned(&payload.cwd),
                    started_at: started.and_then(|time| timestamp(time)),
                    updated_at: None,
                    parent_id: owned(&payload.parent_thread_id),
                    forked_from: owned(&payload.forked_from_id),
                });
            }
            // A subagent's thread can start with its parent's lines
            Kind::Item if line.ordinal.is_none_or(|at| at >= start) => {
                if let Some(blocks) = context::prompt(payload) {
                    let texts: Vec<&str> = blocks
                        .iter()
                        .map(|block| block.text.as_deref().unwrap_or("[image]"))
                        .collect();
                    prompt = title(&texts.join("\n"));
                }
            }
            _ => {}
        }
    }
    let Some(mut info) = info.filter(|_| based || prompt.is_some()) else {
        return Ok(None);
    };
    info.title = homes.of(path).name(&info.id).and_then(title).or(prompt);
    info.updated_at = last_time(&mut file, size)?.or(info.started_at);
    Ok(Some(info))
}

/// The time of the last whole line that has one.
fn last_time(file: &mut (impl Read + Seek), size: u64) -> std::io::Result<Option<Timestamp>> {
    let mut reach = 1 << 16;
    loop {
        let start = size.saturating_sub(reach);
        file.seek(SeekFrom::Start(start))?;
        let mut tail = Vec::new();
        file.by_ref().take(reach).read_to_end(&mut tail)?;
        let mut lines = tail.split(|byte| *byte == b'\n');
        if start > 0 {
            lines.next(); // Its beginning is missing
        }
        let time = |line: &[u8]| {
            let time: sonic_rs::LazyValue<'_> = sonic_rs::get(line, ["timestamp"]).ok()?;
            timestamp(time.as_raw_str().trim_matches('"'))
        };
        let found = lines.rev().find_map(time);
        if found.is_some() || start == 0 {
            return Ok(found);
        }
        reach *= 4;
    }
}

/// The tokens used since a time, by hour and model. What a fork has from its source counts
/// only there; what was taken back was used, too. Files that can't be read are left out.
#[must_use]
pub fn usage(paths: &[PathBuf], since: Timestamp) -> Vec<UsageRow> {
    const WANTED: [&str; 4] = [
        "\"token_usage_record\"",
        "\"token_count\"",
        "\"turn_context\"",
        "\"session_meta\"",
    ];
    let finders = WANTED.map(memchr::memmem::Finder::new);
    let read = |path: &PathBuf| -> Result<Vec<_>, Error> {
        if modified(path).is_some_and(|modified| modified < since) {
            return Ok(Vec::new());
        }
        let data = files::read(path)?;
        let mut lines = crate::text::lines(&data);
        lines.retain(|line| {
            // The type comes first: what is in a tool's output doesn't matter
            let start = &line[..line.len().min(200)];
            finders.iter().any(|finder| finder.find(start).is_some())
        });
        let mut repaired = Vec::new();
        let (lines, _) = raw::parse(&lines, &mut repaired);
        let meta = lines.first().filter(|line| line.kind == Kind::Meta);
        // A subagent's thread can start with its parent's lines
        let start = meta
            .and_then(|meta| meta.payload.subagent_history_start_ordinal)
            .unwrap_or(0);
        let mut tokens = thread::Tokens::new(meta);
        let mut model: Option<String> = None;
        let mut used = Vec::new();
        for line in &lines {
            let named = line.payload.model.as_deref().map(str::to_owned);
            if line.kind == Kind::TurnContext {
                model = named.or(model);
                continue;
            }
            let time = line.timestamp.as_deref().and_then(timestamp);
            if let Some(usage) = tokens.usage(line, time)
                && line.ordinal.is_none_or(|at| at >= start)
                && let Some(time) = time.filter(|time| *time >= since)
            {
                used.push((time, named.or_else(|| model.clone()), usage));
            }
        }
        Ok(used)
    };
    let homes = Homes::default();
    let mut paths: Vec<PathBuf> = paths
        .iter()
        .flat_map(|path| homes.of(path).of_thread(path))
        .collect();
    paths.sort_unstable();
    paths.dedup();
    let read: Vec<_> = paths
        .par_iter()
        .with_max_len(1)
        .map(|path| read(path).unwrap_or_default())
        .collect();
    let mut hours = Hours::default();
    for (time, model, usage) in read.into_iter().flatten() {
        hours.add(time, model, usage);
    }
    hours.rows()
}
