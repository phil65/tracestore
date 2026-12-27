//! What the readers of SQLite databases share.

use std::path::Path;

use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags};

use crate::Error;

/// A read-only connection. None if there is no database.
pub(crate) fn open(db: &Path) -> Result<Option<Connection>, Error> {
    // An error if it can't be told, in a directory without access, say
    let exists = db.try_exists().map_err(|source| Error::Io {
        path: db.to_owned(),
        source,
    })?;
    if !exists {
        return Ok(None);
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let connect = || {
        let connection = Connection::open_with_flags(db, flags)?;
        connection.busy_timeout(std::time::Duration::from_secs(5))?;
        Ok(connection)
    };
    connect().map(Some).map_err(|source| Error::Sqlite {
        path: db.to_owned(),
        source,
    })
}

/// A column's text or blob: SQLite doesn't hold a column to its type, and one odd row must
/// not hide the others.
pub(crate) fn bytes(value: ValueRef<'_>) -> Option<&[u8]> {
    match value {
        ValueRef::Text(bytes) | ValueRef::Blob(bytes) => Some(bytes),
        _ => None,
    }
}

pub(crate) fn lossy(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}
