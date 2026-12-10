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
/// database gets no backup.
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
    runner.run(conn)?;
    Ok(backup_path)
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
    let Some(db_path) = conn.path().filter(|path| !path.is_empty()) else {
        return Ok(None);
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
        let path = dir.path().join("streamline.db");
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
}
