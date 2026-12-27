//! Python bindings: the native half of the `tracestore` package.
//!
//! Everything is read with the interpreter detached; only the results that are returned are
//! turned into Python objects.

mod json;
mod types;

use std::path::PathBuf;

use jiff::Timestamp;
use pyo3::exceptions::{PyFileNotFoundError, PyOSError, PyValueError};
use pyo3::prelude::*;
use tracestore::{Error, MessageFilter, Role};

use types::{
    Batch, CodexThread, ConversationInfo, Message, OpenCodeSession, Session, SessionInfo,
    ThreadInfo, ThreadUsage, TranscriptScan, UsageRow,
};

fn raise(error: Error) -> PyErr {
    match &error {
        Error::Io { source, .. } if source.kind() == std::io::ErrorKind::NotFound => {
            PyFileNotFoundError::new_err(error.to_string())
        }
        _ => PyOSError::new_err(error.to_string()),
    }
}

fn filter(
    mentions: Option<String>,
    contains: Option<String>,
    role: Option<&str>,
    since: Option<Timestamp>,
    until: Option<Timestamp>,
) -> PyResult<MessageFilter> {
    let role = match role {
        None => None,
        Some("user") => Some(Role::User),
        Some("assistant") => Some(Role::Assistant),
        Some(other) => {
            let message = format!("role must be 'user' or 'assistant', not {other:?}");
            return Err(PyValueError::new_err(message));
        }
    };
    Ok(MessageFilter {
        mentions,
        contains,
        role,
        since,
        until,
    })
}

#[pymodule(gil_used = false)]
mod _tracestore {
    #[pymodule_export]
    use super::antigravity;
    #[pymodule_export]
    use super::claude;
    #[pymodule_export]
    use super::codex;
    #[pymodule_export]
    use super::opencode;
    #[pymodule_export]
    use super::types::{
        Batch, Binary, CodexThread, Content, ConversationInfo, FileRef, Message, OpenCodeSession,
        Session, SessionInfo, Text, Thinking, ThreadInfo, ThreadUsage, ToolCall, ToolResult,
        TranscriptScan, Url, Usage, UsageRow,
    };
    #[pymodule_export]
    use super::zed;
}

#[pymodule(submodule)]
mod antigravity {
    use super::*;
    use tracestore::antigravity as core;

    /// The conversations, and the indexes that couldn't be read with why.
    #[pyfunction]
    fn conversations(
        py: Python<'_>,
        roots: Vec<PathBuf>,
    ) -> (Vec<ConversationInfo>, Vec<(String, String)>) {
        let listing = py.detach(|| core::conversations(&roots));
        let errors = listing.errors.into_iter();
        (
            listing
                .conversations
                .into_iter()
                .map(ConversationInfo::from)
                .collect(),
            errors.map(|error| (error.session, error.message)).collect(),
        )
    }

    #[pyfunction]
    fn conversation(py: Python<'_>, roots: Vec<PathBuf>, id: &str) -> Option<ConversationInfo> {
        let info = py.detach(|| core::conversation(&roots, id));
        info.map(ConversationInfo::from)
    }

    #[pyfunction]
    fn read(py: Python<'_>, path: PathBuf) -> PyResult<Session> {
        let session = py.detach(|| core::read(&path)).map_err(raise)?;
        Session::new(py, session)
    }

    #[pyfunction]
    #[pyo3(signature = (paths, *, mentions=None, contains=None, role=None, since=None, until=None))]
    fn read_many(
        py: Python<'_>,
        paths: Vec<PathBuf>,
        mentions: Option<String>,
        contains: Option<String>,
        role: Option<&str>,
        since: Option<Timestamp>,
        until: Option<Timestamp>,
    ) -> PyResult<Batch> {
        let filter = filter(mentions, contains, role, since, until)?;
        Batch::new(py, py.detach(|| core::read_many(&paths, &filter)))
    }

    #[pyfunction]
    fn find_message(
        py: Python<'_>,
        roots: Vec<PathBuf>,
        id: &str,
    ) -> PyResult<Option<(String, Message)>> {
        let found = py
            .detach(|| core::find_message(&roots, id))
            .map_err(raise)?;
        found
            .map(|(conversation, message)| Ok((conversation, Message::new(py, message)?)))
            .transpose()
    }

    #[pyfunction]
    fn scan(py: Python<'_>, paths: Vec<PathBuf>) -> Vec<Option<TranscriptScan>> {
        let scans = py.detach(|| core::scan(&paths));
        scans
            .into_iter()
            .map(|scan| scan.map(TranscriptScan::from))
            .collect()
    }

    #[pyfunction]
    fn usage(py: Python<'_>, paths: Vec<PathBuf>, since: Timestamp) -> Vec<UsageRow> {
        let rows = py.detach(|| core::usage(&paths, since));
        rows.into_iter().map(UsageRow::from).collect()
    }
}

#[pymodule(submodule)]
mod claude {
    use super::*;
    use tracestore::claude as core;

    #[pyfunction]
    fn read(py: Python<'_>, path: PathBuf) -> PyResult<Session> {
        let session = py.detach(|| core::read(&path)).map_err(raise)?;
        Session::new(py, session)
    }

    #[pyfunction]
    #[pyo3(signature = (paths, *, mentions=None, contains=None, role=None, since=None, until=None))]
    fn read_many(
        py: Python<'_>,
        paths: Vec<PathBuf>,
        mentions: Option<String>,
        contains: Option<String>,
        role: Option<&str>,
        since: Option<Timestamp>,
        until: Option<Timestamp>,
    ) -> PyResult<Batch> {
        let filter = filter(mentions, contains, role, since, until)?;
        Batch::new(py, py.detach(|| core::read_many(&paths, &filter)))
    }

    #[pyfunction]
    #[pyo3(signature = (paths, *, cwd=None, limit=None))]
    fn session_infos(
        py: Python<'_>,
        paths: Vec<PathBuf>,
        cwd: Option<String>,
        limit: Option<usize>,
    ) -> PyResult<Vec<SessionInfo>> {
        let infos = py.detach(|| core::session_infos(&paths, cwd.as_deref(), limit));
        Ok(infos
            .map_err(raise)?
            .into_iter()
            .map(SessionInfo::from)
            .collect())
    }

    #[pyfunction]
    fn by_start(py: Python<'_>, paths: Vec<PathBuf>) -> Vec<(PathBuf, Option<Timestamp>)> {
        py.detach(|| core::by_start(&paths))
    }

    #[pyfunction]
    fn containing(py: Python<'_>, paths: Vec<PathBuf>, text: &str) -> PyResult<Vec<PathBuf>> {
        py.detach(|| core::containing(&paths, text)).map_err(raise)
    }

    #[pyfunction]
    fn find_message(
        py: Python<'_>,
        paths: Vec<PathBuf>,
        id: &str,
    ) -> PyResult<Option<(PathBuf, Message)>> {
        let found = py
            .detach(|| core::find_message(&paths, id))
            .map_err(raise)?;
        found
            .map(|(path, message)| Ok((path, Message::new(py, message)?)))
            .transpose()
    }

    #[pyfunction]
    #[pyo3(signature = (paths, id, *, start=None))]
    fn ancestry(
        py: Python<'_>,
        paths: Vec<PathBuf>,
        id: &str,
        start: Option<PathBuf>,
    ) -> PyResult<Vec<(PathBuf, Message)>> {
        let found = py
            .detach(|| core::ancestry(&paths, id, start.as_deref()))
            .map_err(raise)?;
        found
            .into_iter()
            .map(|(path, message)| Ok((path, Message::new(py, message)?)))
            .collect()
    }

    #[pyfunction]
    fn usage(py: Python<'_>, paths: Vec<PathBuf>, since: Timestamp) -> PyResult<Vec<UsageRow>> {
        let rows = py.detach(|| core::usage(&paths, since)).map_err(raise)?;
        Ok(rows.into_iter().map(UsageRow::from).collect())
    }
}

#[pymodule(submodule)]
mod codex {
    use super::*;
    use tracestore::codex as core;

    #[pyfunction]
    #[pyo3(signature = (home, *, archived=true))]
    fn rollouts(py: Python<'_>, home: PathBuf, archived: bool) -> PyResult<Vec<PathBuf>> {
        py.detach(|| core::rollouts(&home, archived)).map_err(raise)
    }

    #[pyfunction]
    #[pyo3(signature = (paths, *, cwd=None, limit=None))]
    fn thread_infos(
        py: Python<'_>,
        paths: Vec<PathBuf>,
        cwd: Option<String>,
        limit: Option<usize>,
    ) -> Vec<CodexThread> {
        py.detach(|| core::thread_infos(&paths, cwd.as_deref(), limit))
            .into_iter()
            .map(CodexThread::from)
            .collect()
    }

    #[pyfunction]
    fn read(py: Python<'_>, path: PathBuf) -> PyResult<Session> {
        let session = py.detach(|| core::read(&path)).map_err(raise)?;
        Session::new(py, session)
    }

    #[pyfunction]
    #[pyo3(signature = (paths, *, mentions=None, contains=None, role=None, since=None, until=None))]
    fn read_many(
        py: Python<'_>,
        paths: Vec<PathBuf>,
        mentions: Option<String>,
        contains: Option<String>,
        role: Option<&str>,
        since: Option<Timestamp>,
        until: Option<Timestamp>,
    ) -> PyResult<Batch> {
        let filter = filter(mentions, contains, role, since, until)?;
        Batch::new(py, py.detach(|| core::read_many(&paths, &filter)))
    }

    #[pyfunction]
    fn find_message(
        py: Python<'_>,
        paths: Vec<PathBuf>,
        id: &str,
    ) -> PyResult<Option<(PathBuf, Message)>> {
        py.detach(|| core::find_message(&paths, id))
            .map(|(path, message)| Ok((path, Message::new(py, message)?)))
            .transpose()
    }

    #[pyfunction]
    fn usage(py: Python<'_>, paths: Vec<PathBuf>, since: Timestamp) -> Vec<UsageRow> {
        let rows = py.detach(|| core::usage(&paths, since));
        rows.into_iter().map(UsageRow::from).collect()
    }
}

#[pymodule(submodule)]
mod opencode {
    use super::*;
    use tracestore::opencode as core;

    #[pyfunction]
    #[pyo3(signature = (db, *, since=None, limit=None))]
    fn sessions(
        py: Python<'_>,
        db: PathBuf,
        since: Option<Timestamp>,
        limit: Option<usize>,
    ) -> PyResult<Vec<OpenCodeSession>> {
        let infos = py
            .detach(|| core::sessions(&db, since, limit))
            .map_err(raise)?;
        Ok(infos.into_iter().map(OpenCodeSession::from).collect())
    }

    #[pyfunction]
    fn read(py: Python<'_>, db: PathBuf, id: &str) -> PyResult<Option<Session>> {
        let session = py.detach(|| core::read(&db, id)).map_err(raise)?;
        session.map(|session| Session::new(py, session)).transpose()
    }

    #[pyfunction]
    #[pyo3(signature = (db, ids, *, mentions=None, contains=None, role=None, since=None, until=None))]
    #[allow(clippy::too_many_arguments)]
    fn read_many(
        py: Python<'_>,
        db: PathBuf,
        ids: Vec<String>,
        mentions: Option<String>,
        contains: Option<String>,
        role: Option<&str>,
        since: Option<Timestamp>,
        until: Option<Timestamp>,
    ) -> PyResult<Batch> {
        let filter = filter(mentions, contains, role, since, until)?;
        let batch = py.detach(|| core::read_many(&db, &ids, &filter));
        Batch::new(py, batch.map_err(raise)?)
    }

    #[pyfunction]
    fn find_message(py: Python<'_>, db: PathBuf, id: &str) -> PyResult<Option<(String, Message)>> {
        let found = py.detach(|| core::find_message(&db, id)).map_err(raise)?;
        found
            .map(|(session, message)| Ok((session, Message::new(py, message)?)))
            .transpose()
    }

    #[pyfunction]
    fn usage(py: Python<'_>, db: PathBuf, since: Timestamp) -> PyResult<Vec<UsageRow>> {
        let rows = py.detach(|| core::usage(&db, since)).map_err(raise)?;
        Ok(rows.into_iter().map(UsageRow::from).collect())
    }
}

#[pymodule(submodule)]
mod zed {
    use super::*;
    use tracestore::zed as core;

    #[pyfunction]
    #[pyo3(signature = (db, *, since=None, limit=None))]
    fn threads(
        py: Python<'_>,
        db: PathBuf,
        since: Option<Timestamp>,
        limit: Option<usize>,
    ) -> PyResult<Vec<ThreadInfo>> {
        let infos = py
            .detach(|| core::threads(&db, since, limit))
            .map_err(raise)?;
        Ok(infos.into_iter().map(ThreadInfo::from).collect())
    }

    #[pyfunction]
    fn read(py: Python<'_>, db: PathBuf, id: &str) -> PyResult<Option<Session>> {
        let session = py.detach(|| core::read(&db, id)).map_err(raise)?;
        session.map(|session| Session::new(py, session)).transpose()
    }

    #[pyfunction]
    #[pyo3(signature = (db, ids, *, mentions=None, contains=None, role=None, since=None, until=None))]
    #[allow(clippy::too_many_arguments)]
    fn read_many(
        py: Python<'_>,
        db: PathBuf,
        ids: Vec<String>,
        mentions: Option<String>,
        contains: Option<String>,
        role: Option<&str>,
        since: Option<Timestamp>,
        until: Option<Timestamp>,
    ) -> PyResult<Batch> {
        let filter = filter(mentions, contains, role, since, until)?;
        Batch::new(
            py,
            py.detach(|| core::read_many(&db, &ids, &filter))
                .map_err(raise)?,
        )
    }

    #[pyfunction]
    #[pyo3(signature = (db, id, *, thread=None))]
    fn find_message(
        py: Python<'_>,
        db: PathBuf,
        id: &str,
        thread: Option<&str>,
    ) -> PyResult<Option<(String, Message)>> {
        let found = py
            .detach(|| core::find_message(&db, id, thread))
            .map_err(raise)?;
        found
            .map(|(thread, message)| Ok((thread, Message::new(py, message)?)))
            .transpose()
    }

    #[pyfunction]
    #[pyo3(signature = (db, *, since=None))]
    fn usage(py: Python<'_>, db: PathBuf, since: Option<Timestamp>) -> PyResult<Vec<ThreadUsage>> {
        let rows = py.detach(|| core::usage(&db, since)).map_err(raise)?;
        Ok(rows.into_iter().map(ThreadUsage::from).collect())
    }
}
