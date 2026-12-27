use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use jsonlscan::{Aggregate, AggregateQuery, Expr, Value};
use rayon::prelude::*;

use super::raw::Prefilter;
use super::{MESSAGES, every_file, title};
use crate::Error;
use crate::text::{repair_json, timestamp};

/// What a transcript is about, without its messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionInfo {
    pub path: PathBuf,
    pub title: Option<String>,
    /// The working directory it was started in.
    pub cwd: Option<String>,
    /// The times of the first and last message.
    pub started_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
    /// User and assistant lines, what was rewound included.
    pub message_count: u64,
}

/// The fields of a message line that the ends of a transcript are read for.
struct Line {
    timestamp: Option<String>,
    cwd: Option<String>,
}

/// The sessions in `paths` that have messages, the last active first.
///
/// Only the ends of a transcript are read, but for those returned: their messages are counted.
///
/// # Errors
/// If counting fails. Transcripts that can't be read are left out.
pub fn session_infos(
    paths: &[PathBuf],
    cwd: Option<&str>,
    limit: Option<usize>,
) -> Result<Vec<SessionInfo>, Error> {
    let mut infos: Vec<SessionInfo> = paths
        .par_iter()
        .filter_map(|path| ends(path).ok()?)
        .filter(|info| cwd.is_none_or(|cwd| info.cwd.as_deref().unwrap_or_default() == cwd))
        .collect();
    infos.sort_by_key(|info| std::cmp::Reverse(info.updated_at));
    infos.truncate(limit.unwrap_or(usize::MAX));
    if infos.is_empty() {
        return Ok(infos);
    }
    let mut query = AggregateQuery {
        filter: Some(Expr::field("type").is_in(MESSAGES)),
        ..AggregateQuery::default()
    };
    query.group_by.insert("file".into(), Expr::File);
    query
        .aggregate
        .insert("messages".into(), Aggregate::count());
    let counted: Vec<PathBuf> = infos.iter().map(|info| info.path.clone()).collect();
    let mut counts = std::collections::HashMap::new();
    for row in jsonlscan::aggregate(&counted, &query, &every_file())?.rows {
        if let [Value::String(file), count] = row.as_slice() {
            counts.insert(file.clone(), super::number(count));
        }
    }
    for info in &mut infos {
        info.message_count = counts
            .get(&*info.path.to_string_lossy())
            .copied()
            .unwrap_or(0);
    }
    Ok(infos)
}

/// `paths` by the time of their first message, the last started first. Transcripts without
/// messages are left out.
#[must_use]
pub fn by_start(paths: &[PathBuf]) -> Vec<(PathBuf, Option<Timestamp>)> {
    let mut starts: Vec<(PathBuf, Option<Timestamp>)> = paths
        .par_iter()
        .filter_map(|path| {
            let first =
                first_line(&mut BufReader::new(File::open(path).ok()?), |_| true).ok()??;
            Some((path.clone(), first.timestamp.as_deref().and_then(timestamp)))
        })
        .collect();
    let now = Timestamp::now();
    starts.sort_by_key(|(_, start)| std::cmp::Reverse(start.unwrap_or(now)));
    starts
}

/// The info of a transcript without the count, None if it has no message.
fn ends(path: &Path) -> std::io::Result<Option<SessionInfo>> {
    let mut file = File::open(path)?;
    let mut head = Vec::new();
    file.by_ref()
        .take(title::REACH as u64)
        .read_to_end(&mut head)?;

    file.rewind()?;
    let mut reader = BufReader::with_capacity(1 << 16, &file);
    let Some(first) = first_line(&mut reader, |line| line.timestamp.is_some())? else {
        return Ok(None);
    };
    let cwd = match first.cwd {
        Some(cwd) => Some(cwd),
        None => {
            reader.rewind()?;
            first_line(&mut reader, |line| line.cwd.is_some())?.and_then(|line| line.cwd)
        }
    };
    let started_at = first.timestamp.as_deref().and_then(timestamp);

    let size = file.seek(SeekFrom::End(0))?;
    let mut tail = Vec::new();
    file.seek(SeekFrom::Start(size.saturating_sub(title::REACH as u64)))?;
    file.by_ref()
        .take(title::REACH as u64)
        .read_to_end(&mut tail)?;
    let last = last_time(&mut file, size)?;
    Ok(Some(SessionInfo {
        path: path.to_owned(),
        title: title::title(
            &String::from_utf8_lossy(&head),
            &String::from_utf8_lossy(&tail),
        ),
        cwd,
        started_at,
        updated_at: last.as_deref().and_then(timestamp).or(started_at),
        message_count: 0,
    }))
}

fn message_line(line: &[u8], prefilter: &Prefilter) -> Option<Line> {
    if !prefilter.passes(line) {
        return None;
    }
    let read = |line: &[u8]| -> Option<Line> {
        let entry: super::Entry<'_> = sonic_rs::from_slice(line).ok()?;
        let wanted = entry.is("user") || entry.is("assistant");
        wanted.then(|| Line {
            timestamp: entry.timestamp.map(std::borrow::Cow::into_owned),
            cwd: entry.cwd.map(std::borrow::Cow::into_owned),
        })
    };
    read(line).or_else(|| read(repair_json(line)?.as_bytes()))
}

fn first_line(
    reader: &mut impl BufRead,
    wanted: impl Fn(&Line) -> bool,
) -> std::io::Result<Option<Line>> {
    let prefilter = Prefilter::new(&MESSAGES);
    let mut buffer = Vec::new();
    loop {
        buffer.clear();
        if reader.read_until(b'\n', &mut buffer)? == 0 {
            return Ok(None);
        }
        if let Some(line) = message_line(buffer.trim_ascii(), &prefilter).filter(&wanted) {
            return Ok(Some(line));
        }
    }
}

/// The time of the last message, read from the end of a file.
fn last_time(file: &mut File, size: u64) -> std::io::Result<Option<String>> {
    const STEP: u64 = 1 << 16;
    let prefilter = Prefilter::new(&MESSAGES);
    let mut position = size;
    // The start of the line that is being put together, its last piece first
    let mut pieces: Vec<Vec<u8>> = Vec::new();
    while position > 0 {
        let step = STEP.min(position);
        position -= step;
        file.seek(SeekFrom::Start(position))?;
        let mut chunk = Vec::new();
        file.by_ref().take(step).read_to_end(&mut chunk)?;
        while let Some(at) = memchr::memrchr(b'\n', &chunk) {
            pieces.push(chunk.split_off(at + 1));
            chunk.truncate(at);
            if let Some(time) = joined_time(&mut pieces, &prefilter) {
                return Ok(Some(time));
            }
        }
        pieces.push(chunk);
    }
    Ok(joined_time(&mut pieces, &prefilter))
}

fn joined_time(pieces: &mut Vec<Vec<u8>>, prefilter: &Prefilter) -> Option<String> {
    let line: Vec<u8> = pieces.drain(..).rev().flatten().collect();
    message_line(line.trim_ascii(), prefilter)?.timestamp
}
