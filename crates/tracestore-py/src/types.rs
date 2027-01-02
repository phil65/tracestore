//! The classes of the package: frozen, with the same fields as the Rust types.

use std::path::PathBuf;

use jiff::Timestamp;
use pyo3::PyClass;
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::pyclass_init::PyClassInitializer;
use pyo3::types::{PyBytes, PyList, PyString};
use tracestore::{UrlKind, antigravity, claude, codex, opencode, sessions, zed};

use crate::json;

/// `__match_args__` and `__repr__` from the fields, next to other methods of a class.
macro_rules! described {
    ($($class:ident($($field:ident),+) $({ $($method:tt)+ })?;)*) => { $(
        #[pymethods]
        impl $class {
            #[classattr]
            fn __match_args__() -> ($(described!(@ $field),)+) { ($(stringify!($field),)+) }

            $($($method)+)?

            fn __repr__(slf: &Bound<'_, Self>) -> PyResult<String> {
                let fields = [$(stringify!($field)),+];
                let shown = fields.iter().map(|field| {
                    Ok(format!("{field}={}", slf.getattr(*field)?.repr()?))
                });
                let shown = shown.collect::<PyResult<Vec<_>>>()?.join(", ");
                Ok(format!("{}({shown})", stringify!($class)))
            }
        }
    )* };
    (@ $field:ident) => { &'static str };
}

#[pyclass(frozen, get_all, module = "tracestore")]
pub struct Text {
    text: Py<PyString>,
}

#[pyclass(frozen, get_all, module = "tracestore")]
pub struct Thinking {
    text: Py<PyString>,
    signature: Option<Py<PyString>>,
}

#[pyclass(frozen, get_all, module = "tracestore")]
pub struct ToolCall {
    id: Py<PyString>,
    name: Py<PyString>,
    args: Py<PyAny>,
}

#[pyclass(frozen, get_all, module = "tracestore")]
pub struct ToolResult {
    call_id: Py<PyString>,
    name: Py<PyString>,
    content: Py<PyList>,
    is_error: bool,
}

#[pyclass(frozen, get_all, module = "tracestore")]
pub struct Content {
    items: Py<PyList>,
}

#[pyclass(frozen, get_all, module = "tracestore")]
pub struct Binary {
    media_type: Py<PyString>,
    data: Py<PyBytes>,
}

#[pyclass(frozen, get_all, module = "tracestore")]
pub struct Url {
    kind: &'static str,
    url: Py<PyString>,
    media_type: Option<Py<PyString>>,
}

#[pyclass(frozen, get_all, module = "tracestore")]
pub struct FileRef {
    id: Py<PyString>,
    name: Option<Py<PyString>>,
}

#[pyclass(frozen, get_all, eq, from_py_object, module = "tracestore")]
#[derive(Clone, Copy, PartialEq)]
pub struct Usage {
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write: u64,
}

#[pyclass(frozen, get_all, module = "tracestore")]
pub struct Message {
    id: Py<PyString>,
    parent_id: Option<Py<PyString>>,
    role: &'static str,
    author: Option<&'static str>,
    timestamp: Option<Timestamp>,
    model: Option<Py<PyString>>,
    stop_reason: Option<Py<PyString>>,
    usage: Usage,
    text: Py<PyString>,
    parts: Py<PyList>,
}

#[pyclass(frozen, get_all, module = "tracestore")]
pub struct Session {
    key: Py<PyString>,
    title: Option<Py<PyString>>,
    started_at: Option<Timestamp>,
    updated_at: Option<Timestamp>,
    messages: Py<PyList>,
    usage: Usage,
    skipped: usize,
}

#[pyclass(frozen, get_all, module = "tracestore")]
pub struct Batch {
    sessions: Py<PyList>,
    errors: Vec<(String, String)>,
}

#[pyclass(frozen, get_all, module = "tracestore")]
pub struct SessionInfo {
    path: PathBuf,
    title: Option<String>,
    cwd: Option<String>,
    started_at: Option<Timestamp>,
    updated_at: Option<Timestamp>,
    message_count: u64,
}

#[pyclass(frozen, get_all, module = "tracestore")]
pub struct ThreadInfo {
    id: String,
    title: String,
    created_at: Option<Timestamp>,
    updated_at: Option<Timestamp>,
    parent_id: Option<String>,
}

#[pyclass(frozen, get_all, module = "tracestore")]
pub struct UsageRow {
    hour: String,
    model: Option<String>,
    responses: u64,
    usage: Usage,
}

#[pyclass(frozen, get_all, module = "tracestore")]
pub struct CodexThread {
    id: String,
    path: PathBuf,
    title: Option<String>,
    cwd: Option<String>,
    started_at: Option<Timestamp>,
    updated_at: Option<Timestamp>,
    parent_id: Option<String>,
    forked_from: Option<String>,
}

#[pyclass(frozen, get_all, module = "tracestore")]
pub struct OpenCodeSession {
    id: String,
    title: Option<String>,
    cwd: Option<String>,
    created_at: Option<Timestamp>,
    updated_at: Option<Timestamp>,
    archived_at: Option<Timestamp>,
    parent_id: Option<String>,
    forked_from: Option<String>,
    model: Option<String>,
    usage: Usage,
    cost: f64,
}

#[pyclass(frozen, get_all, module = "tracestore")]
pub struct ConversationInfo {
    id: String,
    title: Option<String>,
    folders: Vec<String>,
    updated_at: Option<Timestamp>,
    parent_id: Option<String>,
    is_subagent: bool,
    subagent: Option<String>,
    steps: u64,
    transcript: Option<PathBuf>,
    short_transcript: Option<PathBuf>,
}

#[pyclass(frozen, get_all, module = "tracestore")]
pub struct TranscriptScan {
    steps: u64,
    messages: u64,
    started_at: Option<Timestamp>,
    updated_at: Option<Timestamp>,
}

#[pyclass(frozen, get_all, module = "tracestore")]
pub struct ThreadUsage {
    id: String,
    updated_at: Option<Timestamp>,
    model: Option<String>,
    message_count: u64,
    usage: Usage,
}

/// A place with sessions of an agent.
#[pyclass(frozen, get_all, module = "tracestore")]
pub struct Store {
    agent: &'static str,
    path: PathBuf,
}

#[pyclass(frozen, get_all, module = "tracestore")]
pub struct AgentSession {
    agent: &'static str,
    id: String,
    path: Option<PathBuf>,
    title: Option<String>,
    cwd: Option<String>,
    started_at: Option<Timestamp>,
    updated_at: Option<Timestamp>,
    parent_id: Option<String>,
    is_subagent: bool,
    message_count: Option<u64>,
    matches: Py<PyList>,
}

#[pyclass(frozen, get_all, module = "tracestore")]
pub struct Match {
    message_id: String,
    role: &'static str,
    timestamp: Option<Timestamp>,
    excerpt: String,
}

#[pyclass(frozen, get_all, module = "tracestore")]
pub struct Found {
    results: Py<PyList>,
    errors: Vec<(&'static str, String, String)>,
    stopped: Option<&'static str>,
}

#[pyclass(frozen, get_all, module = "tracestore")]
pub struct Outputs {
    session: Py<AgentSession>,
    values: Py<PyList>,
}

#[pyclass(frozen, get_all, module = "tracestore")]
pub struct AgentUsage {
    agent: &'static str,
    hour: String,
    model: Option<String>,
    responses: u64,
    usage: Usage,
}

described! {
    Store(agent, path) {
        /// The others have none: this is for sessions in other places than the agents' own.
        #[new]
        fn new(agent: &str, path: PathBuf) -> PyResult<Self> {
            let agent = named(agent)?.as_str();
            Ok(Self { agent, path })
        }
    };
    AgentSession(agent, id, path, title, cwd, started_at, updated_at, parent_id, is_subagent, message_count, matches);
    Match(message_id, role, timestamp, excerpt);
    Found(results, errors, stopped);
    Outputs(session, values);
    AgentUsage(agent, hour, model, responses, usage);
    Text(text);
    Thinking(text, signature);
    ToolCall(id, name, args);
    ToolResult(call_id, name, content, is_error);
    Content(items);
    Binary(media_type, data);
    Url(kind, url, media_type);
    FileRef(id, name);
    Usage(input, output, cache_read, cache_write);
    Message(id, parent_id, role, author, timestamp, model, stop_reason, usage, text, parts);
    Session(key, title, started_at, updated_at, messages, usage, skipped);
    Batch(sessions, errors);
    SessionInfo(path, title, cwd, started_at, updated_at, message_count);
    CodexThread(id, path, title, cwd, started_at, updated_at, parent_id, forked_from);
    OpenCodeSession(id, title, cwd, created_at, updated_at, archived_at, parent_id, forked_from, model, usage, cost);
    ThreadInfo(id, title, created_at, updated_at, parent_id);
    ConversationInfo(id, title, folders, updated_at, parent_id, is_subagent, subagent, steps, transcript, short_transcript);
    TranscriptScan(steps, messages, started_at, updated_at);
    UsageRow(hour, model, responses, usage);
    ThreadUsage(id, updated_at, model, message_count, usage);
}

impl From<tracestore::Usage> for Usage {
    fn from(usage: tracestore::Usage) -> Self {
        let tracestore::Usage {
            input,
            output,
            cache_read,
            cache_write,
        } = usage;
        Self {
            input,
            output,
            cache_read,
            cache_write,
        }
    }
}

fn text(py: Python<'_>, text: &str) -> Py<PyString> {
    PyString::new(py, text).unbind()
}

fn some_text(py: Python<'_>, value: Option<&String>) -> Option<Py<PyString>> {
    value.map(|value| text(py, value))
}

fn contents(py: Python<'_>, items: Vec<tracestore::Content>) -> PyResult<Py<PyList>> {
    let list = PyList::empty(py);
    for item in items {
        use tracestore::Content as Item;
        match item {
            Item::Text(value) => list.append(PyString::new(py, &value))?,
            Item::Binary { media_type, data } => list.append(Binary {
                media_type: text(py, &media_type),
                data: PyBytes::new(py, &data).unbind(),
            })?,
            Item::Url {
                kind,
                url,
                media_type,
            } => {
                let kind = match kind {
                    UrlKind::Image => "image",
                    UrlKind::Audio => "audio",
                    UrlKind::Video => "video",
                    UrlKind::Document => "document",
                };
                list.append(Url {
                    kind,
                    url: text(py, &url),
                    media_type: some_text(py, media_type.as_ref()),
                })?;
            }
            Item::FileRef { id, name } => {
                list.append(FileRef {
                    id: text(py, &id),
                    name: some_text(py, name.as_ref()),
                })?;
            }
        }
    }
    Ok(list.unbind())
}

impl Message {
    pub fn new(py: Python<'_>, message: tracestore::Message) -> PyResult<Self> {
        let parts = PyList::empty(py);
        for part in message.parts {
            use tracestore::Part;
            match part {
                Part::Text(value) => parts.append(Text {
                    text: text(py, &value),
                })?,
                Part::Thinking {
                    text: value,
                    signature,
                } => parts.append(Thinking {
                    text: text(py, &value),
                    signature: some_text(py, signature.as_ref()),
                })?,
                Part::ToolCall { id, name, args } => parts.append(ToolCall {
                    id: text(py, &id),
                    name: text(py, &name),
                    args: json::to_python(py, &args)?.unbind(),
                })?,
                Part::ToolResult {
                    call_id,
                    name,
                    content,
                    is_error,
                } => {
                    parts.append(ToolResult {
                        call_id: text(py, &call_id),
                        name: text(py, &name),
                        content: contents(py, content)?,
                        is_error,
                    })?;
                }
                Part::Content(items) => parts.append(Content {
                    items: contents(py, items)?,
                })?,
            }
        }
        Ok(Self {
            id: text(py, &message.id),
            parent_id: some_text(py, message.parent_id.as_ref()),
            role: message.role.as_str(),
            author: message.author.map(tracestore::Author::as_str),
            timestamp: message.timestamp,
            model: some_text(py, message.model.as_ref()),
            stop_reason: some_text(py, message.stop_reason.as_ref()),
            usage: message.usage.into(),
            text: text(py, &message.text),
            parts: parts.unbind(),
        })
    }
}

impl Session {
    pub fn new(py: Python<'_>, session: tracestore::Session) -> PyResult<Self> {
        let messages = PyList::empty(py);
        for message in session.messages {
            messages.append(Message::new(py, message)?)?;
        }
        Ok(Self {
            key: text(py, &session.key),
            title: some_text(py, session.title.as_ref()),
            started_at: session.started_at,
            updated_at: session.updated_at,
            messages: messages.unbind(),
            usage: session.usage.into(),
            skipped: session.skipped,
        })
    }
}

impl Batch {
    pub fn new(py: Python<'_>, batch: tracestore::Batch) -> PyResult<Self> {
        let sessions = PyList::empty(py);
        for session in batch.sessions {
            sessions.append(Session::new(py, session)?)?;
        }
        let errors = batch
            .errors
            .into_iter()
            .map(|e| (e.session, e.message))
            .collect();
        Ok(Self {
            sessions: sessions.unbind(),
            errors,
        })
    }
}

impl From<claude::SessionInfo> for SessionInfo {
    fn from(info: claude::SessionInfo) -> Self {
        Self {
            path: info.path,
            title: info.title,
            cwd: info.cwd,
            started_at: info.started_at,
            updated_at: info.updated_at,
            message_count: info.message_count,
        }
    }
}

impl From<tracestore::UsageRow> for UsageRow {
    fn from(row: tracestore::UsageRow) -> Self {
        Self {
            hour: row.hour,
            model: row.model,
            responses: row.responses,
            usage: row.usage.into(),
        }
    }
}

impl From<zed::ThreadInfo> for ThreadInfo {
    fn from(info: zed::ThreadInfo) -> Self {
        Self {
            id: info.id,
            title: info.title,
            created_at: info.created_at,
            updated_at: info.updated_at,
            parent_id: info.parent_id,
        }
    }
}

impl From<zed::ThreadUsage> for ThreadUsage {
    fn from(row: zed::ThreadUsage) -> Self {
        Self {
            id: row.id,
            updated_at: row.updated_at,
            model: row.model,
            message_count: row.message_count,
            usage: row.usage.into(),
        }
    }
}

impl From<codex::ThreadInfo> for CodexThread {
    fn from(info: codex::ThreadInfo) -> Self {
        Self {
            id: info.id,
            path: info.path,
            title: info.title,
            cwd: info.cwd,
            started_at: info.started_at,
            updated_at: info.updated_at,
            parent_id: info.parent_id,
            forked_from: info.forked_from,
        }
    }
}

impl From<opencode::SessionInfo> for OpenCodeSession {
    fn from(info: opencode::SessionInfo) -> Self {
        Self {
            id: info.id,
            title: info.title,
            cwd: info.cwd,
            created_at: info.created_at,
            updated_at: info.updated_at,
            archived_at: info.archived_at,
            parent_id: info.parent_id,
            forked_from: info.forked_from,
            model: info.model,
            usage: info.usage.into(),
            cost: info.cost,
        }
    }
}

impl From<antigravity::ConversationInfo> for ConversationInfo {
    fn from(info: antigravity::ConversationInfo) -> Self {
        Self {
            id: info.id,
            title: info.title,
            folders: info.folders,
            updated_at: info.updated_at,
            parent_id: info.parent_id,
            is_subagent: info.is_subagent,
            subagent: info.subagent,
            steps: info.steps,
            transcript: info.transcript,
            short_transcript: info.short_transcript,
        }
    }
}

impl From<antigravity::Scan> for TranscriptScan {
    fn from(scan: antigravity::Scan) -> Self {
        Self {
            steps: scan.steps,
            messages: scan.messages,
            started_at: scan.started_at,
            updated_at: scan.updated_at,
        }
    }
}

/// An agent by its name.
fn named(name: &str) -> PyResult<tracestore::Agent> {
    name.parse()
        .map_err(|error: tracestore::UnknownAgent| PyValueError::new_err(error.to_string()))
}

impl From<tracestore::Store> for Store {
    fn from(store: tracestore::Store) -> Self {
        Self {
            agent: store.agent.as_str(),
            path: store.path,
        }
    }
}

impl Store {
    pub fn inner(&self) -> PyResult<tracestore::Store> {
        Ok(tracestore::Store {
            agent: named(self.agent)?,
            path: self.path.clone(),
        })
    }
}

impl AgentSession {
    pub fn new(py: Python<'_>, session: sessions::AgentSession) -> PyResult<Self> {
        let matches = PyList::empty(py);
        for found in session.matches {
            matches.append(Match {
                message_id: found.message_id,
                role: found.role.as_str(),
                timestamp: found.timestamp,
                excerpt: found.excerpt,
            })?;
        }
        Ok(Self {
            agent: session.agent.as_str(),
            id: session.id,
            path: session.path,
            title: session.title,
            cwd: session.cwd,
            started_at: session.started_at,
            updated_at: session.updated_at,
            parent_id: session.parent_id,
            is_subagent: session.is_subagent,
            message_count: session.message_count,
            matches: matches.unbind(),
        })
    }

    /// What is needed to read it.
    pub fn inner(&self) -> PyResult<sessions::AgentSession> {
        Ok(sessions::AgentSession {
            agent: named(self.agent)?,
            id: self.id.clone(),
            path: self.path.clone(),
            title: self.title.clone(),
            cwd: self.cwd.clone(),
            started_at: self.started_at,
            updated_at: self.updated_at,
            parent_id: self.parent_id.clone(),
            is_subagent: self.is_subagent,
            message_count: self.message_count,
            matches: Vec::new(),
        })
    }
}

impl Found {
    pub fn new<'py, T, C: PyClass + Into<PyClassInitializer<C>>>(
        py: Python<'py>,
        found: sessions::Found<T>,
        mut convert: impl FnMut(Python<'py>, T) -> PyResult<C>,
    ) -> PyResult<Self> {
        let results = PyList::empty(py);
        for result in found.results {
            results.append(Py::new(py, convert(py, result)?)?)?;
        }
        let errors = found.errors.into_iter();
        Ok(Self {
            results: results.unbind(),
            errors: errors
                .map(|error| (error.agent.as_str(), error.place, error.message))
                .collect(),
            stopped: found.stopped.map(sessions::Stopped::as_str),
        })
    }
}

impl Outputs {
    pub fn new(py: Python<'_>, outputs: sessions::Outputs) -> PyResult<Self> {
        let values = PyList::empty(py);
        for value in outputs.values {
            values.append(json::to_python(py, value.get())?)?;
        }
        Ok(Self {
            session: Py::new(py, AgentSession::new(py, outputs.session)?)?,
            values: values.unbind(),
        })
    }
}

impl From<sessions::AgentUsage> for AgentUsage {
    fn from(row: sessions::AgentUsage) -> Self {
        Self {
            agent: row.agent.as_str(),
            hour: row.hour,
            model: row.model,
            responses: row.responses,
            usage: row.usage.into(),
        }
    }
}
