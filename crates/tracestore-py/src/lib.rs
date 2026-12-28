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
    AgentSession, AgentUsage, Batch, CodexThread, ConversationInfo, Found, Message,
    OpenCodeSession, Outputs, Session, SessionInfo, Store, ThreadInfo, ThreadUsage, TranscriptScan,
    UsageRow,
};

fn raise(error: Error) -> PyErr {
    match &error {
        Error::Io { source, .. } if source.kind() == std::io::ErrorKind::NotFound => {
            PyFileNotFoundError::new_err(error.to_string())
        }
        _ => PyOSError::new_err(error.to_string()),
    }
}

fn role(name: Option<&str>) -> PyResult<Option<Role>> {
    match name {
        None => Ok(None),
        Some("user") => Ok(Some(Role::User)),
        Some("assistant") => Ok(Some(Role::Assistant)),
        Some(other) => {
            let message = format!("role must be 'user' or 'assistant', not {other:?}");
            Err(PyValueError::new_err(message))
        }
    }
}

fn filter(
    mentions: Option<String>,
    contains: Option<String>,
    role: Option<&str>,
    since: Option<Timestamp>,
    until: Option<Timestamp>,
) -> PyResult<MessageFilter> {
    Ok(MessageFilter {
        mentions,
        contains,
        role: self::role(role)?,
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
    use super::sessions;
    #[pymodule_export]
    use super::types::{
        AgentSession, AgentUsage, Batch, Binary, CodexThread, Content, ConversationInfo, FileRef,
        Found, Match, Message, OpenCodeSession, Outputs, Session, SessionInfo, Store, Text,
        Thinking, ThreadInfo, ThreadUsage, ToolCall, ToolResult, TranscriptScan, Url, Usage,
        UsageRow,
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
mod sessions {
    use std::time::Duration;

    use super::*;
    use tracestore::sessions as core;

    /// The arguments of `find`, from a dict that has them all.
    #[derive(FromPyObject)]
    #[pyo3(from_item_all)]
    struct Filter {
        ids: Vec<String>,
        folder: Option<PathBuf>,
        since: Option<Timestamp>,
        until: Option<Timestamp>,
        text: Option<String>,
        role: Option<String>,
        tools: bool,
        subagents: bool,
        offset: usize,
        limit: Option<usize>,
        timeout: Option<f64>,
    }

    impl Filter {
        fn inner(self, count: bool) -> PyResult<core::Filter> {
            let timeout = self.timeout.map(Duration::try_from_secs_f64).transpose();
            Ok(core::Filter {
                ids: self.ids,
                folder: self.folder,
                since: self.since,
                until: self.until,
                text: self.text,
                role: role(self.role.as_deref())?,
                tools: self.tools,
                subagents: self.subagents,
                offset: self.offset,
                limit: self.limit,
                count,
                timeout: timeout.map_err(|error| PyValueError::new_err(error.to_string()))?,
                cancel: None,
            })
        }
    }

    fn inner(stores: Vec<PyRef<'_, Store>>) -> PyResult<Vec<tracestore::Store>> {
        stores.iter().map(|store| store.inner()).collect()
    }

    #[pyfunction]
    fn stores(py: Python<'_>) -> Vec<Store> {
        let stores = py.detach(tracestore::stores);
        stores.into_iter().map(Store::from).collect()
    }

    #[pyfunction]
    fn find(
        py: Python<'_>,
        stores: Vec<PyRef<'_, Store>>,
        filter: Filter,
        count: bool,
    ) -> PyResult<Found> {
        let (stores, filter) = (inner(stores)?, filter.inner(count)?);
        let found = py.detach(|| core::find(&stores, &filter));
        Found::new(py, found, AgentSession::new)
    }

    #[pyfunction]
    fn query(
        py: Python<'_>,
        stores: Vec<PyRef<'_, Store>>,
        jq: &str,
        filter: Filter,
        outputs: usize,
        size: usize,
    ) -> PyResult<Found> {
        let (stores, filter) = (inner(stores)?, filter.inner(true)?);
        let limits = tracestore::Limits {
            outputs,
            bytes: size,
        };
        let found = py.detach(|| {
            let jq = tracestore::Jq::new(jq)?;
            Ok(core::query(&stores, &jq, &filter, &limits))
        });
        let failed = |error: tracestore::JqError| PyValueError::new_err(error.to_string());
        Found::new(py, found.map_err(failed)?, Outputs::new)
    }

    #[pyfunction]
    fn read(py: Python<'_>, session: PyRef<'_, AgentSession>) -> PyResult<Session> {
        let session = session.inner()?;
        let read = py.detach(|| core::read(&session)).map_err(raise)?;
        Session::new(py, read)
    }

    #[pyfunction]
    fn replay<'py>(
        py: Python<'py>,
        session: PyRef<'_, AgentSession>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let session = session.inner()?;
        let text = py.detach(|| {
            let updates = tracestore::acp::replay(&session, core::read(&session).map_err(raise)?);
            serde_json::to_string(&updates)
                .map_err(|error| PyValueError::new_err(error.to_string()))
        });
        json::to_python(py, &text?)
    }

    #[pyfunction]
    fn usage(py: Python<'_>, stores: Vec<PyRef<'_, Store>>, since: Timestamp) -> PyResult<Found> {
        let stores = inner(stores)?;
        let found = py.detach(|| core::usage(&stores, since));
        Found::new(py, found, |_, row| Ok(AgentUsage::from(row)))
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
