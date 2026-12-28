//! Antigravity's conversations: those of the desktop app (`~/.gemini/antigravity`) and of the
//! `agy` CLI (`~/.gemini/antigravity-cli`).
//!
//! Each of these folders has an index, `conversation_summaries.db`, and a transcript for each
//! conversation, `brain/<id>/.system_generated/logs/transcript.jsonl`, with a line for each
//! step. `transcript_full.jsonl` next to it is the same with nothing shortened. The protobuf
//! files in `conversations/` aren't read: their schema isn't public. Old conversations have
//! only these: they are listed, but there is nothing to read.

mod index;
mod transcript;

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use rayon::prelude::*;

pub use index::{ConversationInfo, Listing};
pub use transcript::Scan;

use crate::model::Hours;
use crate::text::modified;
use crate::{Batch, Error, Message, MessageFilter, ReadError, Session, UsageRow};

/// The conversations in these folders, the last updated first. Each is listed once, although
/// the app's index has the CLI's conversations, too. One that no index has, but that has a
/// transcript (run with the SDK), is listed as well.
///
/// An index that can't be read is in [`Listing::errors`]; the transcripts are listed anyway.
#[must_use]
pub fn conversations(roots: &[PathBuf]) -> Listing {
    index::list(roots, None)
}

/// A conversation by its ID. None if there is none.
#[must_use]
pub fn conversation(roots: &[PathBuf], id: &str) -> Option<ConversationInfo> {
    index::list(roots, Some(id)).conversations.pop()
}

/// Read a transcript.
///
/// # Errors
/// If the file can't be read. Broken lines are counted in [`Session::skipped`].
pub fn read(path: &Path) -> Result<Session, Error> {
    transcript::read(path)
}

/// The time of the first step.
pub(crate) fn started_at(path: &Path) -> Option<Timestamp> {
    let mut line = Vec::new();
    let file = std::fs::File::open(path).ok()?;
    BufReader::new(file).read_until(b'\n', &mut line).ok()?;
    transcript::time_of(&line)
}

/// Read several transcripts in parallel; with a filter, only those with a matching message.
#[must_use]
pub fn read_many(paths: &[PathBuf], filter: &MessageFilter) -> Batch {
    let matcher = filter.matcher();
    let read: Vec<_> = paths
        .par_iter()
        .with_max_len(1)
        .map(|path| match (filter.since, modified(path)) {
            // Nothing was written since
            (Some(since), Some(modified)) if modified < since => Ok(None),
            _ => transcript::read(path)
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

/// A message by its ID, `<conversation ID>:<step>`, with its conversation's ID.
///
/// # Errors
/// If the conversation's transcript can't be read.
pub fn find_message(roots: &[PathBuf], id: &str) -> Result<Option<(String, Message)>, Error> {
    let Some((conversation, _)) = id.rsplit_once(':') else {
        return Ok(None);
    };
    let info = self::conversation(roots, conversation);
    let Some(path) = info.and_then(|info| info.transcript) else {
        return Ok(None);
    };
    let messages = transcript::read(&path)?.messages;
    let message = messages.into_iter().find(|message| message.id == id);
    Ok(message.map(|message| (conversation.to_owned(), message)))
}

/// What a pass over each transcript tells, without converting it. Those that can't be read
/// or have no step are None.
#[must_use]
pub fn scan(paths: &[PathBuf]) -> Vec<Option<Scan>> {
    paths
        .par_iter()
        .with_max_len(1)
        .map(|path| transcript::scan(path).ok().flatten())
        .collect()
}

/// The tokens used since a time, by hour and model. What a compaction used has no model.
/// Files that can't be read are left out.
#[must_use]
pub fn usage(paths: &[PathBuf], since: Timestamp) -> Vec<UsageRow> {
    let read: Vec<_> = paths
        .par_iter()
        .with_max_len(1)
        .map(|path| match modified(path) {
            Some(modified) if modified < since => Vec::new(),
            _ => transcript::used(path, since).unwrap_or_default(),
        })
        .collect();
    let mut hours = Hours::default();
    for (time, model, usage) in read.into_iter().flatten() {
        hours.add(time, model, usage);
    }
    hours.rows()
}
