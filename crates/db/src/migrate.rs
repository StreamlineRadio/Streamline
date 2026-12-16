use std::path::{Path, PathBuf};

use refinery::{Runner, SchemaVersion};
use rusqlite::{Connection, MAIN_DB, backup::Progress};

use crate::Error;

mod embedded {
    refinery::embed_migrations!("migrations");
}

/// Brings the database up to the latest schema.
///
/// When an existing database has pending migrations, it is first copied to
/// `<db file>.v<current version>.bak`, and that path is returned. A new or in-memory
/// database gets no backup. A database whose path is not valid UTF-8 can't be backed up,
/// so migrating it is refused.
///
/// Foreign keys are off while the migrations run, so rebuilding a parent table keeps its
/// children, and they are checked afterwards. The connection's setting is restored.
pub fn migrate(conn: &mut Connection) -> Result<Option<PathBuf>, Error> {
    run(conn, embedded::migrations::runner())
}

/// Copies the main database to `destination` with SQLite's online backup, so writes
/// still in the WAL are included.
pub fn backup(conn: &Connection, destination: &Path) -> Result<(), Error> {
    conn.backup(MAIN_DB, destination, None::<fn(Progress)>)?;
    Ok(())
}

fn run(conn: &mut Connection, runner: Runner) -> Result<Option<PathBuf>, Error> {
    let foreign_keys: bool = conn.pragma_query_value(None, "foreign_keys", |row| row.get(0))?;
    // SQLite ignores this pragma inside a transaction, so it has to be off before the run starts.
    // Otherwise dropping a parent table to rebuild it cascade-deletes its child rows.
    conn.pragma_update(None, "foreign_keys", false)?;
    let outcome = backup_and_migrate(conn, runner);
    conn.pragma_update(None, "foreign_keys", foreign_keys)?;
    outcome
}

fn backup_and_migrate(conn: &mut Connection, runner: Runner) -> Result<Option<PathBuf>, Error> {
    // One transaction for all pending migrations: a failure leaves the database as backed up.
    let runner = runner.set_grouped(true);
    let backup_path = match current_version(conn, &runner)? {
        Some(current)
            if runner
                .get_migrations()
                .iter()
                .any(|m| m.version() > current) =>
        {
            backup_before_migrating(conn, current)?
        }
        _ => None,
    };
    let report = runner.run(conn)?;
    if !report.applied_migrations().is_empty() {
        let violations = count_foreign_key_violations(conn)?;
        if violations > 0 {
            return Err(Error::ForeignKeyViolations(violations));
        }
    }
    Ok(backup_path)
}

fn count_foreign_key_violations(conn: &Connection) -> Result<usize, Error> {
    let mut statement = conn.prepare("PRAGMA foreign_key_check")?;
    let mut rows = statement.query([])?;
    let mut violations = 0;
    while rows.next()?.is_some() {
        violations += 1;
    }
    Ok(violations)
}

fn current_version(conn: &mut Connection, runner: &Runner) -> Result<Option<SchemaVersion>, Error> {
    if !conn.table_exists(Some(MAIN_DB), c"refinery_schema_history")? {
        return Ok(None);
    }
    Ok(runner
        .get_last_applied_migration(conn)?
        .map(|migration| migration.version()))
}

fn backup_before_migrating(
    conn: &Connection,
    current: SchemaVersion,
) -> Result<Option<PathBuf>, Error> {
    let db_path = match conn.path() {
        Some("") => return Ok(None),
        Some(db_path) => db_path,
        None => return Err(Error::BackupPathNotUtf8),
    };
    let backup_path = PathBuf::from(format!("{db_path}.v{current}.bak"));
    backup(conn, &backup_path)?;
    Ok(Some(backup_path))
}

#[cfg(test)]
mod tests {
    use refinery::Migration;
    use tempfile::TempDir;

    use super::*;

    fn runner(migrations: &[(&str, &str)]) -> Runner {
        let migrations: Vec<Migration> = migrations
            .iter()
            .map(|(name, sql)| Migration::unapplied(name, sql).unwrap())
            .collect();
        Runner::new(&migrations)
    }

    fn temp_db() -> (TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().canonicalize().unwrap().join("streamline.db");
        (dir, path)
    }

    fn table_exists(conn: &Connection, table: &str) -> bool {
        conn.table_exists(Some("main"), table).unwrap()
    }

    fn schema_version(conn: &Connection) -> i32 {
        conn.query_row(
            "SELECT MAX(version) FROM refinery_schema_history",
            [],
            |row| row.get(0),
        )
        .unwrap()
    }

    const V1: (&str, &str) = (
        "V1__tracks",
        "CREATE TABLE tracks (title TEXT); INSERT INTO tracks VALUES ('kept');",
    );
    const V2: (&str, &str) = ("V2__drop_tracks", "DROP TABLE tracks;");
    const PARENTS_AND_CHILDREN: (&str, &str) = (
        "V1__parents_and_children",
        "CREATE TABLE parents (id INTEGER PRIMARY KEY, name TEXT);
         CREATE TABLE children (
             id INTEGER PRIMARY KEY,
             parent_id INTEGER REFERENCES parents (id) ON DELETE CASCADE
         );
         INSERT INTO parents VALUES (1, 'parent');
         INSERT INTO children VALUES (1, 1);",
    );
    const REBUILD_PARENTS: (&str, &str) = (
        "V2__rebuild_parents",
        "CREATE TABLE parents_new (id INTEGER PRIMARY KEY, name TEXT NOT NULL DEFAULT '');
         INSERT INTO parents_new SELECT id, name FROM parents;
         DROP TABLE parents;
         ALTER TABLE parents_new RENAME TO parents;",
    );
    const ORPHAN_CHILDREN: (&str, &str) = ("V2__orphan_children", "DELETE FROM parents;");

    const SCHEMA: (&str, &str) = ("V1__schema", include_str!("../migrations/V1__schema.sql"));
    const ANALYSIS: (&str, &str) = (
        "V2__analysis",
        include_str!("../migrations/V2__analysis.sql"),
    );
    const FOLDERS: (&str, &str) = ("V4__folders", include_str!("../migrations/V4__folders.sql"));
    // V3 belongs to another branch. This stands in for it.
    const STAND_IN_V3: (&str, &str) = (
        "V3__stand_in",
        "ALTER TABLE encoder_configs ADD COLUMN stand_in TEXT;",
    );

    fn versions(conn: &Connection) -> Vec<i32> {
        conn.prepare("SELECT version FROM refinery_schema_history ORDER BY version")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    fn foreign_keys_on(conn: &Connection) -> bool {
        conn.pragma_query_value(None, "foreign_keys", |row| row.get(0))
            .unwrap()
    }

    #[test]
    fn a_new_db_gets_every_migration_without_a_backup() {
        let (dir, path) = temp_db();
        let mut conn = Connection::open(&path).unwrap();

        let backup_path = run(&mut conn, runner(&[V1, V2])).unwrap();

        assert_eq!(backup_path, None);
        assert_eq!(schema_version(&conn), 2);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn migrating_an_up_to_date_db_changes_nothing() {
        let (_dir, path) = temp_db();
        let mut conn = Connection::open(&path).unwrap();
        run(&mut conn, runner(&[V1])).unwrap();

        let backup_path = run(&mut conn, runner(&[V1])).unwrap();

        assert_eq!(backup_path, None);
        assert_eq!(schema_version(&conn), 1);
    }

    #[test]
    fn new_migrations_back_up_the_db_first() {
        let (_dir, path) = temp_db();
        let mut conn = Connection::open(&path).unwrap();
        run(&mut conn, runner(&[V1])).unwrap();

        let backup_path = run(&mut conn, runner(&[V1, V2])).unwrap().unwrap();

        assert_eq!(
            backup_path,
            Path::new(&format!("{}.v1.bak", path.display()))
        );
        assert!(!table_exists(&conn, "tracks"));
        let backup = Connection::open(&backup_path).unwrap();
        let title: String = backup
            .query_row("SELECT title FROM tracks", [], |row| row.get(0))
            .unwrap();
        assert_eq!(title, "kept");
        assert_eq!(schema_version(&backup), 1);
    }

    #[test]
    fn a_failing_migration_rolls_back_the_whole_run() {
        let (_dir, path) = temp_db();
        let mut conn = Connection::open(&path).unwrap();
        run(&mut conn, runner(&[V1])).unwrap();

        let result = run(&mut conn, runner(&[V1, V2, ("V3__broken", "NOT SQL;")]));

        assert!(matches!(result, Err(Error::Migration(_))));
        assert!(table_exists(&conn, "tracks"));
        assert_eq!(schema_version(&conn), 1);
    }

    #[test]
    fn a_db_from_a_newer_app_is_refused() {
        let (_dir, path) = temp_db();
        let mut conn = Connection::open(&path).unwrap();
        run(&mut conn, runner(&[V1, V2])).unwrap();

        let result = run(&mut conn, runner(&[V1]));

        assert!(matches!(result, Err(Error::Migration(_))));
    }

    #[test]
    fn an_edited_migration_is_refused() {
        let (_dir, path) = temp_db();
        let mut conn = Connection::open(&path).unwrap();
        run(&mut conn, runner(&[V1])).unwrap();

        let result = run(
            &mut conn,
            runner(&[("V1__tracks", "CREATE TABLE tracks (name TEXT);")]),
        );

        assert!(matches!(result, Err(Error::Migration(_))));
    }

    #[test]
    fn backup_includes_writes_still_in_the_wal() {
        let (dir, path) = temp_db();
        let conn = crate::open(&path).unwrap();
        conn.execute_batch("CREATE TABLE tracks (title TEXT); INSERT INTO tracks VALUES ('wal');")
            .unwrap();
        let backup_path = dir.path().join("copy.db");

        backup(&conn, &backup_path).unwrap();

        let copy = Connection::open(&backup_path).unwrap();
        let title: String = copy
            .query_row("SELECT title FROM tracks", [], |row| row.get(0))
            .unwrap();
        assert_eq!(title, "wal");
    }

    #[test]
    fn rebuilding_a_parent_table_keeps_its_child_rows() {
        let (_dir, path) = temp_db();
        let mut conn = Connection::open(&path).unwrap();
        conn.pragma_update(None, "foreign_keys", true).unwrap();
        run(&mut conn, runner(&[PARENTS_AND_CHILDREN])).unwrap();

        run(&mut conn, runner(&[PARENTS_AND_CHILDREN, REBUILD_PARENTS])).unwrap();

        let children: i64 = conn
            .query_row("SELECT COUNT(*) FROM children", [], |row| row.get(0))
            .unwrap();
        assert_eq!(children, 1);
    }

    #[test]
    fn a_migration_that_orphans_rows_is_reported() {
        let (_dir, path) = temp_db();
        let mut conn = Connection::open(&path).unwrap();
        run(&mut conn, runner(&[PARENTS_AND_CHILDREN])).unwrap();

        let result = run(&mut conn, runner(&[PARENTS_AND_CHILDREN, ORPHAN_CHILDREN]));

        assert!(matches!(result, Err(Error::ForeignKeyViolations(1))));
    }

    #[test]
    fn foreign_keys_are_back_on_after_a_run_that_succeeds_or_fails() {
        let (_dir, path) = temp_db();
        let mut conn = Connection::open(&path).unwrap();
        conn.pragma_update(None, "foreign_keys", true).unwrap();

        run(&mut conn, runner(&[PARENTS_AND_CHILDREN])).unwrap();
        assert!(foreign_keys_on(&conn));

        run(
            &mut conn,
            runner(&[PARENTS_AND_CHILDREN, ("V2__broken", "NOT SQL;")]),
        )
        .unwrap_err();
        assert!(foreign_keys_on(&conn));
    }

    // APFS refuses non-UTF-8 file names, so such a path can't exist on macOS.
    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn a_non_utf8_db_path_is_refused_instead_of_skipping_the_backup() {
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(OsStr::from_bytes(b"streamline-\xff.db"));
        let mut conn = Connection::open(&path).unwrap();
        run(&mut conn, runner(&[V1])).unwrap();

        let result = run(&mut conn, runner(&[V1, V2]));

        assert!(matches!(result, Err(Error::BackupPathNotUtf8)));
        assert!(table_exists(&conn, "tracks"));
        assert_eq!(schema_version(&conn), 1);
    }

    #[test]
    fn v4_runs_on_a_db_that_has_songs_and_library_folders() {
        let (_dir, path) = temp_db();
        let mut conn = Connection::open(&path).unwrap();
        conn.pragma_update(None, "foreign_keys", true).unwrap();
        run(&mut conn, runner(&[SCHEMA, ANALYSIS])).unwrap();
        conn.execute_batch(
            "INSERT INTO songs (id, path, file_size, file_mtime, added_at, play_count)
             VALUES ('a', '/music/a.mp3', 1, 1, 0, 7);
             INSERT INTO library_folders (path, added_at) VALUES ('/music', 0);",
        )
        .unwrap();

        let backup_path = run(&mut conn, runner(&[SCHEMA, ANALYSIS, FOLDERS])).unwrap();

        assert!(backup_path.is_some());
        let play_count: i64 = conn
            .query_row("SELECT play_count FROM songs WHERE id = 'a'", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(play_count, 7);
        assert!(!table_exists(&conn, "library_folders"));
        let folders: i64 = conn
            .query_row("SELECT COUNT(*) FROM folders", [], |row| row.get(0))
            .unwrap();
        assert_eq!(folders, 1);
    }

    #[test]
    fn v4_runs_without_a_v3() {
        let (_dir, path) = temp_db();
        let mut conn = Connection::open(&path).unwrap();

        run(&mut conn, runner(&[SCHEMA, ANALYSIS, FOLDERS])).unwrap();

        assert_eq!(versions(&conn), [1, 2, 4]);
        assert!(table_exists(&conn, "folder_entries"));
    }

    #[test]
    fn v4_runs_after_a_v3() {
        let (_dir, path) = temp_db();
        let mut conn = Connection::open(&path).unwrap();
        run(&mut conn, runner(&[SCHEMA, ANALYSIS, STAND_IN_V3])).unwrap();

        run(&mut conn, runner(&[SCHEMA, ANALYSIS, STAND_IN_V3, FOLDERS])).unwrap();

        assert_eq!(versions(&conn), [1, 2, 3, 4]);
    }

    #[test]
    fn a_db_that_has_v4_refuses_a_v3_that_shows_up_later() {
        let (_dir, path) = temp_db();
        let mut conn = Connection::open(&path).unwrap();
        run(&mut conn, runner(&[SCHEMA, ANALYSIS, FOLDERS])).unwrap();

        let result = run(&mut conn, runner(&[SCHEMA, ANALYSIS, STAND_IN_V3, FOLDERS]));

        assert!(matches!(result, Err(Error::Migration(_))));
    }
}
