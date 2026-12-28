//! The sessions of all agents at once, in one form.
//!
//! [`find`] lists them or looks for a text in them, [`read`] reads one, [`usage`] counts
//! tokens. They work on the [`Store`]s given: [`crate::stores`] has the agents' own. A store
//! or session that can't be read is an error next to what the others have.
//!
//! What can rule out a session without reading it comes first, and the sessions are read from
//! the last active one on, only until the limit is reached.

mod list;
mod ordered;
#[cfg(feature = "jq")]
mod query;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use jiff::Timestamp;
use rayon::prelude::*;
use serde::Serialize;

use crate::json;
use crate::text::{Mentions, RawText, modified};
use crate::{
    Agent, Content, Error, Message, MessageFilter, Part, Role, Session, Store, Usage, UsageRow,
    antigravity, claude, codex, opencode, zed,
};
use list::Item;
pub(crate) use ordered::Stop;
use ordered::ordered;
#[cfg(feature = "jq")]
pub use query::{Outputs, query};

/// A session of any agent, without its messages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AgentSession {
    pub agent: Agent,
    /// As the agent itself calls it: what it takes to resume the session.
    pub id: String,
    /// The transcript, or the database. None if the agent left nothing that can be read.
    #[serde(serialize_with = "json::path", skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The folder it was started in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<Timestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<Timestamp>,
    /// The session whose subagent it is, if the agent stored that.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    pub is_subagent: bool,
    /// How many messages [`read`] gives. None if they weren't counted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_count: Option<u64>,
    /// The first messages with the text looked for, at most [`MATCHES`].
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub matches: Vec<Match>,
}

/// A message with the text looked for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Match {
    pub message_id: String,
    pub role: Role,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<Timestamp>,
    /// What is around the text, on one line.
    pub excerpt: String,
}

/// How many matches of a session are returned.
pub const MATCHES: usize = 5;

/// Which sessions to return.
#[derive(Debug, Clone)]
pub struct Filter {
    /// Only these, subagents among them.
    pub ids: Vec<String>,
    /// Only sessions started in this folder or one in it.
    pub folder: Option<PathBuf>,
    /// Only sessions that were active in this time; with a text, that have it in a message
    /// of this time.
    pub since: Option<Timestamp>,
    pub until: Option<Timestamp>,
    /// Only sessions with this text, in any case: in what was said and thought, or in the
    /// title.
    pub text: Option<String>,
    /// Look for the text in the messages of this one only.
    pub role: Option<Role>,
    /// Look for the text in the names, arguments and results of tools, too.
    pub tools: bool,
    /// Also the sessions of subagents.
    pub subagents: bool,
    /// Leave out this many of the sessions found.
    pub offset: usize,
    /// At most this many after those.
    pub limit: Option<usize>,
    /// Count the messages, which reads the sessions that are returned.
    pub count: bool,
    /// Stop after this time, with what was found until then.
    pub timeout: Option<Duration>,
    /// Stop as soon as this is true.
    pub cancel: Option<Arc<AtomicBool>>,
}

impl Default for Filter {
    fn default() -> Self {
        Self {
            ids: Vec::new(),
            folder: None,
            since: None,
            until: None,
            text: None,
            role: None,
            tools: false,
            subagents: false,
            offset: 0,
            limit: None,
            count: true,
            timeout: None,
            cancel: None,
        }
    }
}

/// What was found, the last active session first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Found<T = AgentSession> {
    pub results: Vec<T>,
    /// What couldn't be read.
    pub errors: Vec<StoreError>,
    /// Why there can be more. None if everything was looked at.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stopped: Option<Stopped>,
}

impl<T> Default for Found<T> {
    fn default() -> Self {
        Self {
            results: Vec::new(),
            errors: Vec::new(),
            stopped: None,
        }
    }
}

/// Why not everything was looked at. What was found is everything up to there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stopped {
    /// The number of sessions was reached.
    Limit,
    /// The outputs of a query reached their number or size.
    Size,
    Timeout,
    Cancelled,
}

impl Stopped {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Limit => "limit",
            Self::Size => "size",
            Self::Timeout => "timeout",
            Self::Cancelled => "cancelled",
        }
    }
}

/// A store or a session that couldn't be read; the others are unaffected.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StoreError {
    pub agent: Agent,
    /// The file or folder, or the ID of a session.
    pub place: String,
    pub message: String,
}

/// The sessions in `stores` that the filter lets through, the last active first.
#[must_use]
pub fn find(stores: &[Store], filter: &Filter) -> Found {
    let stop = Stop::new(filter.timeout, filter.cancel.clone());
    let mut found = Found::default();
    let picked = Picked::new(stores, filter, &stop, &mut found);
    let look = |item: &Item| {
        let Some(search) = &picked.search else {
            return Ok(Some(picked.reader.counted(&item.session)?));
        };
        Ok(match search.look(&picked.reader, &item.session)? {
            Some((session, matches)) => Some(counted(&item.session, &session, matches)),
            // There can be nothing to read
            None => search.in_title(&item.session).then(|| item.session.clone()),
        })
    };
    if picked.search.is_none() && !filter.count {
        let sessions = picked.items.into_iter().map(|item| item.session);
        found.results.extend(sessions);
        return found;
    }
    picked.each(&stop, &mut found, look, |session, found| {
        found.results.push(session);
        None
    });
    found
}

/// A session of the list with what reading it told.
fn counted(listed: &AgentSession, session: &Session, matches: Vec<Match>) -> AgentSession {
    AgentSession {
        message_count: Some(session.messages.len() as u64),
        matches,
        ..listed.clone()
    }
}

/// Read a session.
///
/// # Errors
/// If it can't be read, or isn't there any more.
pub fn read(session: &AgentSession) -> Result<Session, Error> {
    let read = Reader::default().load(session, None)?;
    read.ok_or_else(|| Error::Io {
        path: session.path.clone().unwrap_or_default(),
        source: std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("no {} session {} to read", session.agent, session.id),
        ),
    })
}

/// The sessions to work on, before their text is looked at.
pub(crate) struct Picked<'f> {
    pub items: Vec<Item>,
    pub search: Option<Search<'f>>,
    reader: Reader,
    /// Of the sessions with the text.
    offset: usize,
    limit: usize,
}

impl<'f> Picked<'f> {
    pub(crate) fn new<T>(
        stores: &[Store],
        filter: &'f Filter,
        stop: &Stop,
        found: &mut Found<T>,
    ) -> Self {
        let listing = list::list(stores, filter, stop);
        found.errors = listing.errors;
        found.stopped = stop.reason();
        let mut picked = Self {
            items: listing.items,
            search: Search::new(filter),
            reader: Reader::default(),
            offset: filter.offset,
            limit: filter.limit.unwrap_or(usize::MAX),
        };
        if found.stopped.is_some() {
            // The list has gaps: nothing can be said about what comes first
            picked.items.clear();
        } else if picked.search.is_none() {
            picked.items.drain(..picked.offset.min(picked.items.len()));
            if picked.items.len() > picked.limit {
                picked.items.truncate(picked.limit);
                found.stopped = Some(Stopped::Limit);
            }
            (picked.offset, picked.limit) = (0, usize::MAX);
        } else if picked.limit == 0 && !picked.items.is_empty() {
            picked.items.clear();
            found.stopped = Some(Stopped::Limit);
        }
        picked
    }

    /// A session, with its matches if there is a text to look for. None if it hasn't the text.
    #[cfg(feature = "jq")]
    pub(crate) fn read(
        &self,
        session: &AgentSession,
    ) -> Result<Option<(Session, Vec<Match>)>, Error> {
        match &self.search {
            Some(search) => search.look(&self.reader, session),
            None => Ok(self.reader.load(session, None)?.map(|it| (it, Vec::new()))),
        }
    }

    /// Work on the sessions that can have the text, in order as far as `keep` can tell. It gets what `work` returned
    /// for those on the page.
    pub(crate) fn each<T: Send, R: Send>(
        &self,
        stop: &Stop,
        found: &mut Found<T>,
        work: impl Fn(&Item) -> Result<Option<R>, Error> + Sync,
        mut keep: impl FnMut(R, &mut Found<T>) -> Option<Stopped> + Send,
    ) {
        let (mut seen, mut hits) = (0, 0);
        let take = |result: Result<Option<R>, Error>| {
            let session = &self.items[seen].session;
            seen += 1;
            match result {
                Ok(Some(result)) => {
                    hits += 1;
                    if hits <= self.offset {
                        return None;
                    }
                    let last = hits - self.offset == self.limit && seen < self.items.len();
                    keep(result, found).or(last.then_some(Stopped::Limit))
                }
                Ok(None) => None,
                Err(error) => {
                    found.errors.push(StoreError {
                        agent: session.agent,
                        place: session.id.clone(),
                        message: error.to_string(),
                    });
                    None
                }
            }
        };
        let check = |item: &Item| {
            let search = self.search.as_ref()?;
            (!search.can_be_in(&self.reader, &item.session)).then_some(Ok(None))
        };
        let stopped = ordered(&self.items, stop, |item| item.size, check, work, take);
        found.stopped = stopped.or(found.stopped);
    }
}

/// Reads sessions of all agents.
#[derive(Default)]
pub(crate) struct Reader {
    homes: codex::Homes,
}

impl Reader {
    /// None if there is nothing to read, or no message has the text of `mentions`.
    fn load(
        &self,
        session: &AgentSession,
        mentions: Option<&MessageFilter>,
    ) -> Result<Option<Session>, Error> {
        let Some(path) = session.path.as_deref() else {
            return Ok(None);
        };
        match session.agent {
            Agent::Antigravity => antigravity::read(path).map(Some),
            // It can tell before it converts anything
            Agent::Claude => match mentions {
                Some(filter) => claude::read_matching(path, &filter.matcher(), false),
                None => claude::read(path).map(Some),
            },
            Agent::Codex => codex::read_with(path, &self.homes).map(Some),
            Agent::OpenCode => opencode::read(path, &session.id),
            Agent::Zed => zed::read(path, &session.id),
        }
    }

    /// The session as listed, with the number of its messages.
    fn counted(&self, session: &AgentSession) -> Result<AgentSession, Error> {
        if let (Agent::Claude, Some(path)) = (session.agent, &session.path) {
            return Ok(AgentSession {
                message_count: Some(claude::count(path)?),
                ..session.clone()
            });
        }
        let read = self.load(session, None)?;
        Ok(match read {
            Some(read) => counted(session, &read, Vec::new()),
            None => session.clone(),
        })
    }

    /// Whether a message of the session can have the text.
    fn can_have(&self, session: &AgentSession, text: &RawText) -> bool {
        let Some(path) = session.path.as_deref() else {
            return false;
        };
        let found = match session.agent {
            Agent::Antigravity | Agent::Claude => {
                std::fs::File::open(path).and_then(|file| text.is_in(file, None))
            }
            Agent::Codex => codex::can_have(path, text),
            Agent::OpenCode | Agent::Zed => return true,
        };
        // Reading it tells what is wrong
        found.unwrap_or(true)
    }
}

/// Looks for a text in sessions.
pub(crate) struct Search<'f> {
    filter: &'f Filter,
    mentions: Mentions,
    raw: Option<RawText>,
    messages: MessageFilter,
}

impl<'f> Search<'f> {
    /// None if there is no text to look for.
    fn new(filter: &'f Filter) -> Option<Self> {
        let text = filter.text.as_deref().filter(|text| !text.is_empty())?;
        Some(Self {
            filter,
            mentions: Mentions::new(text),
            raw: RawText::new(text),
            messages: MessageFilter {
                mentions: Some(text.to_owned()),
                ..MessageFilter::default()
            },
        })
    }

    fn in_title(&self, session: &AgentSession) -> bool {
        let title = session.title.as_deref().unwrap_or_default();
        self.filter.role.is_none() && self.mentions.in_text(title)
    }

    /// Whether a look at the raw file leaves the text possible.
    fn can_be_in(&self, reader: &Reader, session: &AgentSession) -> bool {
        let raw = self.raw.as_ref();
        self.in_title(session) || raw.is_none_or(|text| reader.can_have(session, text))
    }

    /// The session with its matches. None if it hasn't the text.
    fn look(
        &self,
        reader: &Reader,
        session: &AgentSession,
    ) -> Result<Option<(Session, Vec<Match>)>, Error> {
        let in_title = self.in_title(session);
        let only_said = !in_title && !self.filter.tools;
        let Some(read) = reader.load(session, only_said.then_some(&self.messages))? else {
            return Ok(None);
        };
        let matches = read.messages.iter().filter_map(|it| self.in_message(it));
        let matches: Vec<Match> = matches.take(MATCHES).collect();
        Ok((in_title || !matches.is_empty()).then_some((read, matches)))
    }

    fn in_message(&self, message: &Message) -> Option<Match> {
        let Filter {
            role, since, until, ..
        } = self.filter;
        let after = |since| message.timestamp.is_none_or(|time| time >= since);
        let before = |until| message.timestamp.is_none_or(|time| time <= until);
        if role.is_some_and(|role| message.role != role)
            || !since.is_none_or(after)
            || !until.is_none_or(before)
        {
            return None;
        }
        let excerpt = self.mentions.excerpt(&message.text).or_else(|| {
            let mut parts = message.parts.iter().filter(|_| self.filter.tools);
            parts.find_map(|part| self.in_tool(part))
        })?;
        Some(Match {
            message_id: message.id.clone(),
            role: message.role,
            timestamp: message.timestamp,
            excerpt,
        })
    }

    fn in_tool(&self, part: &Part) -> Option<String> {
        match part {
            Part::ToolCall { name, args, .. } => {
                self.mentions
                    .excerpt(name)
                    .or_else(|| match serde_json::from_str(args) {
                        Ok(args) => self.in_value(&args),
                        Err(_) => self.mentions.excerpt(args),
                    })
            }
            Part::ToolResult { content, .. } => content.iter().find_map(|item| match item {
                Content::Text(text) => self.mentions.excerpt(text),
                _ => None,
            }),
            _ => None,
        }
    }

    fn in_value(&self, value: &serde_json::Value) -> Option<String> {
        use serde_json::Value;
        match value {
            Value::String(text) => self.mentions.excerpt(text),
            Value::Array(items) => items.iter().find_map(|item| self.in_value(item)),
            Value::Object(fields) => fields.values().find_map(|item| self.in_value(item)),
            _ => None,
        }
    }
}

/// What the responses of a model used in one hour.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AgentUsage {
    pub agent: Agent,
    /// `2026-12-24T08`, in UTC.
    pub hour: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// 0 for Zed: it doesn't tell.
    pub responses: u64,
    pub usage: Usage,
}

/// The tokens used since a time, subagents included, by hour, agent and model. Zed only stores
/// what a thread used in all: that counts in the hour the thread was last updated.
#[must_use]
pub fn usage(stores: &[Store], since: Timestamp) -> Found<AgentUsage> {
    let read: Vec<_> = list::groups(stores)
        .into_par_iter()
        .with_max_len(1)
        .map(|(agent, paths)| (agent, used(agent, &paths, since)))
        .collect();
    let mut found = Found::default();
    let mut sums: BTreeMap<_, (u64, Usage)> = BTreeMap::new();
    for (agent, (rows, failed)) in read {
        for row in rows {
            let sum = sums.entry((row.hour, agent, row.model)).or_default();
            sum.0 += row.responses;
            sum.1 += row.usage;
        }
        found
            .errors
            .extend(failed.into_iter().map(|(path, error)| StoreError {
                agent,
                place: path.to_string_lossy().into_owned(),
                message: error.to_string(),
            }));
    }
    let rows = sums.into_iter();
    found.results = rows
        .map(|((hour, agent, model), (responses, usage))| AgentUsage {
            agent,
            hour,
            model,
            responses,
            usage,
        })
        .collect();
    found
}

/// What the stores of a group used, and what of them couldn't be read.
fn used(
    agent: Agent,
    paths: &[PathBuf],
    since: Timestamp,
) -> (Vec<UsageRow>, Vec<(PathBuf, Error)>) {
    let path = &paths[0];
    let recent = |path: &PathBuf| modified(path).is_none_or(|time| time >= since);
    let mut failed = Vec::new();
    let rows = match agent {
        Agent::Antigravity => {
            let conversations = antigravity::conversations(paths).conversations.into_iter();
            // The short one is enough
            let paths: Vec<PathBuf> = conversations
                .filter_map(|it| it.short_transcript.or(it.transcript))
                .collect();
            Ok(antigravity::usage(&paths, since))
        }
        Agent::Claude => {
            let (transcripts, folders) = list::transcripts(path, true);
            let paths = transcripts.into_iter().map(|transcript| transcript.path);
            failed.extend(folders.into_iter().map(|(path, source)| {
                let error = Error::Io {
                    path: path.clone(),
                    source,
                };
                (path, error)
            }));
            claude::usage(&paths.filter(recent).collect::<Vec<_>>(), since)
        }
        Agent::Codex => codex::rollouts(path, true).map(|paths| codex::usage(&paths, since)),
        Agent::OpenCode => opencode::usage(path, since),
        Agent::Zed => zed::usage(path, Some(since)).map(|threads| {
            let rows = threads.into_iter().filter_map(|thread| {
                Some(UsageRow {
                    hour: thread.updated_at?.strftime("%Y-%m-%dT%H").to_string(),
                    model: thread.model,
                    responses: 0,
                    usage: thread.usage,
                })
            });
            rows.collect()
        }),
    };
    let rows = rows.unwrap_or_else(|error| {
        failed.push((path.clone(), error));
        Vec::new()
    });
    (rows, failed)
}
