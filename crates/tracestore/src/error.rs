use std::path::{Path, PathBuf};

/// Why a store couldn't be read.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("{}: {source}", path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{}: {source}", path.display())]
    Sqlite {
        path: PathBuf,
        source: rusqlite::Error,
    },
    #[error(transparent)]
    Scan(#[from] jsonlscan::Error),
}

/// A session of several that couldn't be read; the others are unaffected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadError {
    /// The transcript's path, or the ID in a database.
    pub session: String,
    pub message: String,
}

impl ReadError {
    pub(crate) fn of(path: &Path, error: &Error) -> Self {
        Self {
            session: path.to_string_lossy().into_owned(),
            message: error.to_string(),
        }
    }
}
