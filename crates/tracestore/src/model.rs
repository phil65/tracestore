use indexmap::IndexMap;
use jiff::Timestamp;
use serde::Serialize;

use crate::ReadError;
use crate::json::is_zero;
use crate::text::Mentions;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    User,
    Assistant,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Assistant => "assistant",
        }
    }
}

/// Who wrote a message. All three can have the role [`Role::User`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Author {
    Person,
    Agent,
    Program,
}

impl Author {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Person => "person",
            Self::Agent => "agent",
            Self::Program => "program",
        }
    }
}

/// Token counts. `input` leaves out what was read from or written to the prompt cache.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}

impl std::ops::AddAssign for Usage {
    fn add_assign(&mut self, other: Self) {
        self.input = self.input.saturating_add(other.input);
        self.output = self.output.saturating_add(other.output);
        self.cache_read = self.cache_read.saturating_add(other.cache_read);
        self.cache_write = self.cache_write.saturating_add(other.cache_write);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UrlKind {
    Image,
    Audio,
    Video,
    Document,
}

/// Something in a prompt or a tool's result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Content {
    Text(String),
    /// A file, decoded.
    Binary {
        media_type: String,
        data: Vec<u8>,
    },
    /// Also the path of a file, as the agent stored it.
    Url {
        kind: UrlKind,
        url: String,
        /// If the agent stored it.
        media_type: Option<String>,
    },
    /// A file the provider has, of which only the ID is stored.
    FileRef {
        id: String,
        name: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    Text(String),
    Thinking {
        text: String,
        signature: Option<String>,
    },
    /// `args` is JSON as the agent stored it.
    ToolCall {
        id: String,
        name: String,
        args: String,
    },
    ToolResult {
        call_id: String,
        name: String,
        content: Vec<Content>,
        is_error: bool,
    },
    /// A prompt, or a piece of one, that isn't only text.
    Content(Vec<Content>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Message {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    pub role: Role,
    /// None if the agent didn't say who wrote it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<Author>,
    /// None if the stored one can't be read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<Timestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
    #[serde(skip_serializing_if = "is_zero")]
    pub usage: Usage,
    /// The message as text, for display.
    pub text: String,
    pub parts: Vec<Part>,
}

/// A conversation with its messages, the oldest first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Session {
    /// The transcript's path, or the ID in a database.
    pub key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<Timestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<Timestamp>,
    pub messages: Vec<Message>,
    /// Of the whole session, what was rewound included.
    pub usage: Usage,
    /// Lines or messages that couldn't be read.
    pub skipped: usize,
}

/// Several sessions, in the order they were asked for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Batch {
    pub sessions: Vec<Session>,
    pub errors: Vec<ReadError>,
}

/// Which messages to return. Sessions without any left are left out.
#[derive(Debug, Clone, Default)]
pub struct MessageFilter {
    /// Only sessions with a message that has this text, in any case (all their messages).
    pub mentions: Option<String>,
    /// Only messages with exactly this in their text.
    pub contains: Option<String>,
    pub role: Option<Role>,
    /// Messages without a readable time count as written now.
    pub since: Option<Timestamp>,
    pub until: Option<Timestamp>,
}

/// A [`MessageFilter`] ready to use on many messages.
pub(crate) struct Matcher<'f> {
    filter: &'f MessageFilter,
    mentions: Option<Mentions>,
    contains: Option<memchr::memmem::Finder<'f>>,
    now: Timestamp,
}

impl MessageFilter {
    pub(crate) fn is_empty(&self) -> bool {
        self.mentions.is_none()
            && self.contains.is_none()
            && self.role.is_none()
            && self.since.is_none()
            && self.until.is_none()
    }

    pub(crate) fn matcher(&self) -> Matcher<'_> {
        Matcher {
            filter: self,
            mentions: self.mentions.as_deref().map(Mentions::new),
            contains: self.contains.as_deref().map(memchr::memmem::Finder::new),
            now: Timestamp::now(),
        }
    }
}

impl Matcher<'_> {
    /// Whether a session is wanted, by the texts of its messages.
    pub(crate) fn session<T: AsRef<str>>(&self, mut texts: impl Iterator<Item = T>) -> bool {
        let Some(mentions) = &self.mentions else {
            return true;
        };
        texts.any(|text| mentions.in_text(text.as_ref()))
    }

    pub(crate) fn message(&self, role: Role, time: Option<Timestamp>, text: &str) -> bool {
        let time = time.unwrap_or(self.now);
        self.filter.role.is_none_or(|wanted| role == wanted)
            && self.filter.since.is_none_or(|since| time >= since)
            && self.filter.until.is_none_or(|until| time <= until)
            && self
                .contains
                .as_ref()
                .is_none_or(|f| f.find(text.as_bytes()).is_some())
    }

    /// The session with its matching messages, None if there are none.
    pub(crate) fn apply(&self, mut session: Session) -> Option<Session> {
        if !self.session(session.messages.iter().map(|m| &m.text)) {
            return None;
        }
        session
            .messages
            .retain(|m| self.message(m.role, m.timestamp, &m.text));
        (!session.messages.is_empty()).then_some(session)
    }
}

/// Responses of one model in one hour.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageRow {
    /// `2026-12-24T08`, in UTC.
    pub hour: String,
    pub model: Option<String>,
    pub responses: u64,
    pub usage: Usage,
}

/// Usage put together by hour and model.
#[derive(Default)]
pub(crate) struct Hours(IndexMap<(String, Option<String>), (u64, Usage)>);

impl Hours {
    pub(crate) fn add(&mut self, time: Timestamp, model: Option<String>, usage: Usage) {
        let hour = time.strftime("%Y-%m-%dT%H").to_string();
        let row = self.0.entry((hour, model)).or_default();
        row.0 += 1;
        row.1 += usage;
    }

    pub(crate) fn rows(self) -> Vec<UsageRow> {
        self.0
            .into_iter()
            .map(|((hour, model), (responses, usage))| UsageRow {
                hour,
                model,
                responses,
                usage,
            })
            .collect()
    }
}
