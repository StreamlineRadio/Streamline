use std::path::{Path, PathBuf};

use refinery::{Runner, SchemaVersion};
use rusqlite::{Connection, MAIN_DB, backup::Progress};

use crate::Error;
use crate::folders::NameSortKey;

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

/// Like [`migrate`], but stops at `version`.
#[cfg(any(test, feature = "test-hooks"))]
pub(crate) fn migrate_up_to(conn: &mut Connection, version: i32) -> Result<Option<PathBuf>, Error> {
    run(
        conn,
        embedded::migrations::runner().set_target(refinery::Target::Version(version)),
    )
}

/// Copies the main database to `destination` with SQLite's online backup, so writes
/// still in the WAL are included.
pub fn backup(conn: &Connection, destination: &Path) -> Result<(), Error> {
    conn.backup(MAIN_DB, destination, None::<fn(Progress)>)?;
    Ok(())
}

fn run(conn: &mut Connection, runner: Runner) -> Result<Option<PathBuf>, Error> {
    // The order folder names are listed in, for the migration that numbers the folders.
    conn.create_collation("folder_name", |left, right| {
        NameSortKey::new(left).cmp(&NameSortKey::new(right))
    })?;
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
    const ENCODER_TLS: (&str, &str) = (
        "V3__encoder_tls",
        include_str!("../migrations/V3__encoder_tls.sql"),
    );
    const FOLDER_ORDER: (&str, &str) = (
        "V5__folder_order",
        include_str!("../migrations/V5__folder_order.sql"),
    );
    const MODULE_IDS: (&str, &str) = (
        "V6__module_ids",
        include_str!("../migrations/V6__module_ids.sql"),
    );
    const BEFORE_V6: [(&str, &str); 5] = [SCHEMA, ANALYSIS, ENCODER_TLS, FOLDERS, FOLDER_ORDER];
    const WITH_V6: [(&str, &str); 6] = [
        SCHEMA,
        ANALYSIS,
        ENCODER_TLS,
        FOLDERS,
        FOLDER_ORDER,
        MODULE_IDS,
    ];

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
    fn a_migration_that_arrives_after_a_later_one_is_refused() {
        const V3: (&str, &str) = ("V3__later", "CREATE TABLE later (title TEXT);");
        let (_dir, path) = temp_db();
        let mut conn = Connection::open(&path).unwrap();
        run(&mut conn, runner(&[V1, V3])).unwrap();

        let result = run(&mut conn, runner(&[V1, V2, V3]));

        assert!(matches!(result, Err(Error::Migration(_))));
        assert_eq!(versions(&conn), [1, 3]);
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
        run(&mut conn, runner(&[SCHEMA, ANALYSIS, ENCODER_TLS])).unwrap();

        run(&mut conn, runner(&[SCHEMA, ANALYSIS, ENCODER_TLS, FOLDERS])).unwrap();

        assert_eq!(versions(&conn), [1, 2, 3, 4]);
    }

    #[test]
    fn a_db_that_has_v4_refuses_a_v3_that_shows_up_later() {
        let (_dir, path) = temp_db();
        let mut conn = Connection::open(&path).unwrap();
        run(&mut conn, runner(&[SCHEMA, ANALYSIS, FOLDERS])).unwrap();

        let result = run(&mut conn, runner(&[SCHEMA, ANALYSIS, ENCODER_TLS, FOLDERS]));

        assert!(matches!(result, Err(Error::Migration(_))));
    }

    fn insert_folder(conn: &Connection, id: &str, parent_id: Option<&str>, name: &str) {
        conn.execute(
            "INSERT INTO folders (id, parent_id, name, name_key, created_at)
             VALUES (?1, ?2, ?3, ?4, 0)",
            rusqlite::params![id, parent_id, name, crate::folders::name_key(name)],
        )
        .unwrap();
    }

    /// The ids of the folders in `parent_id` by position, then id.
    fn level(conn: &Connection, parent_id: Option<&str>) -> Vec<String> {
        conn.prepare(
            "SELECT id FROM folders
             WHERE ifnull(parent_id, '') = ifnull(?1, '') AND id != 'all-media'
             ORDER BY position, id",
        )
        .unwrap()
        .query_map([parent_id], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
    }

    #[test]
    fn v5_puts_the_folders_of_an_existing_library_in_name_order_per_level() {
        let (_dir, path) = temp_db();
        let mut conn = Connection::open(&path).unwrap();
        conn.pragma_update(None, "foreign_keys", true).unwrap();
        run(&mut conn, runner(&[SCHEMA, ANALYSIS, FOLDERS])).unwrap();
        for (id, parent_id, name) in [
            ("hour-10", None, "Hour 10"),
            ("zouk", None, "Zouk"),
            ("hour-2", None, "hour 2"),
            ("electro-accent", None, "\u{c9}lectro"),
            ("electro", None, "Electro"),
            ("sub-b", Some("zouk"), "B"),
            ("sub-a", Some("zouk"), "A"),
            ("sub-c", Some("hour-2"), "C"),
        ] {
            insert_folder(&conn, id, parent_id, name);
        }

        run(
            &mut conn,
            runner(&[SCHEMA, ANALYSIS, FOLDERS, FOLDER_ORDER]),
        )
        .unwrap();

        assert_eq!(
            level(&conn, None),
            ["electro", "electro-accent", "hour-2", "hour-10", "zouk"]
        );
        assert_eq!(level(&conn, Some("zouk")), ["sub-a", "sub-b"]);
        assert_eq!(level(&conn, Some("hour-2")), ["sub-c"]);
        let positions: Vec<i64> = conn
            .prepare("SELECT position FROM folders WHERE parent_id IS NULL AND id != 'all-media' ORDER BY position")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(positions, [0, 1, 2, 3, 4]);
    }

    #[test]
    fn v5_runs_on_a_db_without_folders_but_all_media() {
        let (_dir, path) = temp_db();
        let mut conn = Connection::open(&path).unwrap();

        run(
            &mut conn,
            runner(&[SCHEMA, ANALYSIS, FOLDERS, FOLDER_ORDER]),
        )
        .unwrap();

        assert_eq!(versions(&conn), [1, 2, 4, 5]);
        assert_eq!(level(&conn, None), Vec::<String>::new());
    }

    fn insert_window(
        conn: &Connection,
        id: &str,
        layout_id: &str,
        module_id: &str,
        settings: &str,
    ) {
        conn.execute(
            "INSERT INTO module_instances (id, layout_id, module_id, title, settings_json)
             VALUES (?1, ?2, ?3, ?1, ?4)",
            [id, layout_id, module_id, settings],
        )
        .unwrap();
    }

    fn module_ids(conn: &Connection) -> Vec<(String, String)> {
        conn.prepare("SELECT id, module_id FROM module_instances ORDER BY id")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    fn settings(conn: &Connection) -> Vec<(String, String)> {
        conn.prepare("SELECT key, value FROM settings ORDER BY key")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    fn pairs(rows: &[(&str, &str)]) -> Vec<(String, String)> {
        rows.iter()
            .map(|(first, second)| (first.to_string(), second.to_string()))
            .collect()
    }

    /// What the app before V6 saved: windows of the four built-in modules and of one it doesn't
    /// know, and the texts "deck" and "library" in places that are no module id.
    fn a_db_from_before_v6(path: &Path) -> Connection {
        let mut conn = Connection::open(path).unwrap();
        conn.pragma_update(None, "foreign_keys", true).unwrap();
        run(&mut conn, runner(&BEFORE_V6)).unwrap();
        conn.execute_batch(
            "INSERT INTO layouts (id, name, is_active, created_at, updated_at)
                 VALUES ('main', 'Main', 1, 1, 1), ('deck', 'deck', 0, 1, 1), ('library', 'library', 0, 1, 1);
             INSERT INTO folders (id, parent_id, name, name_key, created_at)
                 VALUES ('deck', NULL, 'deck', 'deck', 0), ('library', NULL, 'library', 'library', 0);",
        )
        .unwrap();
        for (id, layout_id, module_id, settings) in [
            ("deck-a", "main", "deck", r#"{"tips":false}"#),
            (
                "library-a",
                "main",
                "library",
                r#"{"compact":true,"folderId":"library"}"#,
            ),
            ("output-a", "main", "streamline.local-output", "{}"),
            ("encoders-a", "main", "streamline.encoders", "{}"),
            ("plugin-a", "main", "acme.thing", r#"{"deck":"deck"}"#),
            ("acme-deck", "main", "acme.deck", "{}"),
            ("deck", "deck", "deck", r#"{"linkedDeckIds":["deck"]}"#),
            ("library", "library", "library", "{}"),
        ] {
            insert_window(&conn, id, layout_id, module_id, settings);
        }
        for (key, value) in [
            ("layouts.firstRun", "1"),
            ("library.askBeforeRemovingFromFolder", "false"),
            ("windowDefaults.deck", r#"{"tips":false}"#),
            ("windowDefaults.library", r#"{"compact":false}"#),
            (
                "windowDefaults.streamline.encoders",
                r#"{"showMeters":false}"#,
            ),
            ("windowDefaults.acme.thing", r#"{"deck":"deck"}"#),
            ("windowDefaults.acme.deck", "{}"),
        ] {
            conn.execute(
                "INSERT INTO settings (key, value) VALUES (?1, ?2)",
                [key, value],
            )
            .unwrap();
        }
        conn
    }

    #[test]
    fn v6_gives_the_deck_and_library_windows_their_new_module_ids_and_nothing_else_changes() {
        let (_dir, path) = temp_db();
        let mut conn = a_db_from_before_v6(&path);
        let windows_before = module_ids(&conn);
        assert_eq!(windows_before.len(), 8);

        let backup_path = run(&mut conn, runner(&WITH_V6)).unwrap();

        assert!(backup_path.is_some());
        assert_eq!(versions(&conn), [1, 2, 3, 4, 5, 6]);
        assert_eq!(
            module_ids(&conn),
            pairs(&[
                ("acme-deck", "acme.deck"),
                ("deck", "streamline.deck"),
                ("deck-a", "streamline.deck"),
                ("encoders-a", "streamline.encoders"),
                ("library", "streamline.library"),
                ("library-a", "streamline.library"),
                ("output-a", "streamline.local-output"),
                ("plugin-a", "acme.thing"),
            ])
        );
        let layout_names: Vec<String> = conn
            .prepare("SELECT name FROM layouts ORDER BY id")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(layout_names, ["deck", "library", "Main"]);
        let folder_names: Vec<String> = conn
            .prepare("SELECT name FROM folders WHERE id != 'all-media' ORDER BY id")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(folder_names, ["deck", "library"]);
        let texts: Vec<(String, String, String)> = conn
            .prepare("SELECT id, title, settings_json FROM module_instances ORDER BY id")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(
            texts[0],
            ("acme-deck".into(), "acme-deck".into(), "{}".into())
        );
        assert_eq!(
            texts[1],
            (
                "deck".into(),
                "deck".into(),
                r#"{"linkedDeckIds":["deck"]}"#.into()
            )
        );
        assert_eq!(
            texts[5],
            (
                "library-a".into(),
                "library-a".into(),
                r#"{"compact":true,"folderId":"library"}"#.into()
            )
        );
        assert_eq!(
            texts[7],
            (
                "plugin-a".into(),
                "plugin-a".into(),
                r#"{"deck":"deck"}"#.into()
            )
        );
    }

    #[test]
    fn v6_moves_the_window_defaults_of_deck_and_library_to_the_new_module_ids() {
        let (_dir, path) = temp_db();
        let mut conn = a_db_from_before_v6(&path);

        run(&mut conn, runner(&WITH_V6)).unwrap();

        assert_eq!(
            settings(&conn),
            pairs(&[
                ("layouts.firstRun", "1"),
                ("library.askBeforeRemovingFromFolder", "false"),
                ("windowDefaults.acme.deck", "{}"),
                ("windowDefaults.acme.thing", r#"{"deck":"deck"}"#),
                ("windowDefaults.streamline.deck", r#"{"tips":false}"#),
                (
                    "windowDefaults.streamline.encoders",
                    r#"{"showMeters":false}"#
                ),
                ("windowDefaults.streamline.library", r#"{"compact":false}"#),
            ])
        );
    }

    #[test]
    fn v6_runs_on_a_db_without_windows_or_defaults() {
        let (_dir, path) = temp_db();
        let mut conn = Connection::open(&path).unwrap();
        run(&mut conn, runner(&BEFORE_V6)).unwrap();

        run(&mut conn, runner(&WITH_V6)).unwrap();

        assert_eq!(versions(&conn), [1, 2, 3, 4, 5, 6]);
        assert_eq!(module_ids(&conn), pairs(&[]));
        assert_eq!(settings(&conn), pairs(&[]));
    }
}
