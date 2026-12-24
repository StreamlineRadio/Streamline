//! SQLite persistence: migrations, schema and the single writer.

use std::path::Path;

pub mod encoder_configs;
pub mod folder_entries;
pub mod folders;
pub mod layouts;
pub mod merged_adds;
mod migrate;
pub mod module_instances;
pub mod module_storage;
pub mod pending_imports;
pub mod plugins;
#[cfg(test)]
mod schema_tests;
pub mod secrets;
pub mod settings;
pub mod song_search;
pub mod songs;
mod writer;

pub use migrate::{backup, migrate};
pub use rusqlite::Connection;
pub use songs::song_id;
pub use writer::Writer;

/// Errors from the database layer.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("migration failed: {0}")]
    Migration(#[from] refinery::Error),
    #[error("migrations left {0} rows that break a foreign key")]
    ForeignKeyViolations(usize),
    #[error("cannot back up the database before migrating: its path is not valid UTF-8")]
    BackupPathNotUtf8,
    #[error("the DB writer queue is full")]
    WriterFull,
    #[error("the DB writer has stopped")]
    WriterStopped,
    #[error("the write batch failed: {0}")]
    Batch(String),
    #[error("a folder with that name is already there")]
    FolderNameTaken,
    #[error("a folder cannot go into itself or one of its own subfolders")]
    FolderIntoItself,
    #[error(
        "All media is a fixed list: it cannot be renamed, moved or deleted, and it holds no folders"
    )]
    AllMediaFixed,
    #[error("position {position} is outside a list of {length} items")]
    PositionOutOfRange { position: i64, length: i64 },
    #[error("there is no folder with that id")]
    FolderNotFound,
    #[error("a folder needs a name")]
    FolderNameEmpty,
    #[error("\"All media\" is the name of the fixed list with every item")]
    FolderNameOfAllMedia,
    #[error("a folder cannot be merged into a folder it is in")]
    MergeIntoOuterFolder,
    #[error("the item is already in the library")]
    AlreadyInLibrary,
    #[error("the item is no longer in the library")]
    NotInLibrary,
    #[error("there is no sort to undo: the list was not the last one sorted, or changed since")]
    NothingToUndo,
    #[error("the folder \"{name}\" cannot go back to its old place: {problem:?}")]
    FolderCannotGoBack {
        name: String,
        problem: GoBackProblem,
    },
    #[error("module storage refuses the write: {0}")]
    ModuleStorage(#[from] module_storage::Refusal),
}

/// Why a folder that was moved can't go back to where it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoBackProblem {
    /// The folder is not there any more.
    FolderGone,
    /// The folder it was in is not there any more.
    ParentGone,
    /// Its old place has another folder with its name now.
    NameTaken,
    /// It merged, and the folder it merged into or a subfolder that came from it is gone, moved or
    /// has a name in the way.
    NotAllThere,
    /// It merged while songs were being added to it, and the merged folder got more of them since.
    StillAdding,
}

/// Opens (or creates) the database file with WAL and foreign keys on, and migrates it.
pub fn open(path: &Path) -> Result<Connection, Error> {
    let mut conn = Connection::open(path)?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "foreign_keys", true)?;
    migrate(&mut conn)?;
    conn.execute_batch(merged_adds::TABLES)?;
    Ok(conn)
}

#[cfg(test)]
fn test_db() -> (tempfile::TempDir, Connection) {
    let dir = tempfile::tempdir().unwrap();
    let conn = open(&dir.path().join("streamline.db")).unwrap();
    (dir, conn)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_enables_wal_and_foreign_keys() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open(&dir.path().join("streamline.db")).unwrap();

        let journal_mode: String = conn
            .pragma_query_value(None, "journal_mode", |row| row.get(0))
            .unwrap();
        let foreign_keys: bool = conn
            .pragma_query_value(None, "foreign_keys", |row| row.get(0))
            .unwrap();
        assert_eq!(journal_mode, "wal");
        assert!(foreign_keys);
    }

    #[test]
    fn open_twice_keeps_the_data() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("streamline.db");
        open(&path)
            .unwrap()
            .execute_batch("CREATE TABLE kept (value TEXT); INSERT INTO kept VALUES ('a');")
            .unwrap();

        let conn = open(&path).unwrap();
        let value: String = conn
            .query_row("SELECT value FROM kept", [], |row| row.get(0))
            .unwrap();
        assert_eq!(value, "a");
    }
}
