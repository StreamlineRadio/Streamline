//! The schema as the migrations leave it. The v1 tests are ported from the Electron
//! `schema.spec.ts`.

use rusqlite::Connection;
use tempfile::TempDir;

use crate::{encoder_configs, migrate, open, open_with, secrets, song_id, songs};

fn test_db() -> (TempDir, Connection) {
    let dir = tempfile::tempdir().unwrap();
    let conn = open(&dir.path().join("streamline.db")).unwrap();
    (dir, conn)
}

fn insert_layout(conn: &Connection, id: &str, is_active: bool) -> rusqlite::Result<usize> {
    conn.execute(
        "INSERT INTO layouts (id, name, is_active, created_at, updated_at) VALUES (?1, 'Test', ?2, 0, 0)",
        rusqlite::params![id, is_active],
    )
}

#[test]
fn v1_creates_the_inc_1_tables() {
    let (_dir, conn) = test_db();

    for table in [
        "songs",
        "layouts",
        "module_instances",
        "encoder_configs",
        "secrets",
        "settings",
    ] {
        assert!(
            conn.table_exists(Some("main"), table).unwrap(),
            "{table} is missing"
        );
    }
}

#[test]
fn v2_adds_the_analysis_columns_to_songs() {
    let (_dir, conn) = test_db();
    conn.execute(
        "INSERT INTO songs (id, path, file_size, file_mtime, added_at) VALUES ('a', '/music/a.mp3', 1, 1, 0)",
        [],
    )
    .unwrap();

    let without_analysis: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM songs
             WHERE peaks_key IS NULL AND loudness_lufs IS NULL AND true_peak_dbtp IS NULL
               AND cue_in_ms IS NULL AND cue_out_ms IS NULL AND analyzed_at IS NULL",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(without_analysis, 1);
}

#[test]
fn v11_leaves_the_songs_of_before_it_to_be_analysed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("streamline.db");
    let before = open_with(&path, |conn| migrate::migrate_up_to(conn, 10)).unwrap();
    before
        .execute(
            "INSERT INTO songs (id, path, file_size, file_mtime, added_at) VALUES ('a', '/music/a.mp3', 1, 1, 0)",
            [],
        )
        .unwrap();
    drop(before);

    let conn = open(&path).unwrap();

    let song = songs::get(&conn, "a").unwrap().unwrap();
    assert_eq!(song.analysis_failed_key, None);
    assert!(song.needs_analysis());
    let columns: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM pragma_table_info('songs') WHERE name = 'analysis_failed_key'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(columns, 1);
}

#[test]
fn v13_leaves_the_songs_of_before_it_without_a_cover() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("streamline.db");
    let before = open_with(&path, |conn| migrate::migrate_up_to(conn, 12)).unwrap();
    before
        .execute(
            "INSERT INTO songs (id, path, file_size, file_mtime, added_at) VALUES ('a', '/music/a.mp3', 1, 1, 0)",
            [],
        )
        .unwrap();
    drop(before);

    let conn = open(&path).unwrap();

    assert_eq!(songs::get(&conn, "a").unwrap().unwrap().artwork_key, None);
}

#[test]
fn v3_adds_the_tls_flag_to_encoder_configs_and_it_starts_off() {
    let (_dir, conn) = test_db();
    conn.execute(
        "INSERT INTO encoder_configs (id, name, type, format) VALUES ('main', 'Main', 'icecast', 'mp3')",
        [],
    )
    .unwrap();

    let tls: bool = conn
        .query_row(
            "SELECT tls FROM encoder_configs WHERE id = 'main'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(!tls);
}

#[test]
fn v16_leaves_the_encoders_of_before_it_on_the_master() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("streamline.db");
    let before = open_with(&path, |conn| migrate::migrate_up_to(conn, 15)).unwrap();
    before
        .execute(
            "INSERT INTO encoder_configs (id, name, type, format) VALUES ('main', 'Main', 'icecast', 'mp3')",
            [],
        )
        .unwrap();
    drop(before);

    let conn = open(&path).unwrap();

    let input = encoder_configs::get(&conn, "main").unwrap().unwrap().input;
    assert_eq!(
        (input.node.as_str(), input.port.as_str()),
        ("host:master", "out")
    );
}

#[test]
fn can_insert_and_retrieve_a_song() {
    let (_dir, conn) = test_db();
    let id = song_id("/music/test.mp3", 1024, 1_700_000_000_000);

    conn.execute(
        "INSERT INTO songs (id, path, file_size, file_mtime, added_at) VALUES (?1, '/music/test.mp3', 1024, 1700000000000, 0)",
        [&id],
    )
    .unwrap();

    let (path, play_count, missing): (String, u32, bool) = conn
        .query_row(
            "SELECT path, play_count, missing FROM songs WHERE id = ?1",
            [&id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(path, "/music/test.mp3");
    assert_eq!(play_count, 0);
    assert!(!missing);
}

#[test]
fn song_paths_are_unique() {
    let (_dir, conn) = test_db();
    let insert = "INSERT INTO songs (id, path, file_size, file_mtime, added_at) VALUES (?1, '/music/a.mp3', 1, 1, 0)";

    conn.execute(insert, ["one"]).unwrap();

    assert!(conn.execute(insert, ["two"]).is_err());
}

#[test]
fn module_instances_default_position_size_z_index_and_settings() {
    let (_dir, conn) = test_db();
    insert_layout(&conn, "layout-1", false).unwrap();

    conn.execute(
        "INSERT INTO module_instances (id, layout_id, module_id) VALUES ('inst-1', 'layout-1', 'deck')",
        [],
    )
    .unwrap();

    let row: (f64, f64, f64, f64, i64, String) = conn
        .query_row(
            "SELECT x, y, width, height, z_index, settings_json FROM module_instances",
            [],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(row, (100.0, 100.0, 400.0, 300.0, 1, "{}".to_string()));
}

#[test]
fn cascades_delete_of_module_instances_when_layout_is_deleted() {
    let (_dir, conn) = test_db();
    insert_layout(&conn, "layout-1", false).unwrap();
    conn.execute(
        "INSERT INTO module_instances (id, layout_id, module_id, title) VALUES ('inst-1', 'layout-1', 'deck', 'Deck A')",
        [],
    )
    .unwrap();

    conn.execute("DELETE FROM layouts WHERE id = 'layout-1'", [])
        .unwrap();

    let instances: i64 = conn
        .query_row("SELECT COUNT(*) FROM module_instances", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(instances, 0);
}

#[test]
fn module_instances_need_an_existing_layout() {
    let (_dir, conn) = test_db();

    let result = conn.execute(
        "INSERT INTO module_instances (id, layout_id, module_id) VALUES ('inst-1', 'nope', 'deck')",
        [],
    );

    assert!(result.is_err());
}

#[test]
fn only_one_layout_is_active() {
    let (_dir, conn) = test_db();
    insert_layout(&conn, "layout-1", true).unwrap();

    assert!(insert_layout(&conn, "layout-2", true).is_err());
    insert_layout(&conn, "layout-3", false).unwrap();
}

#[test]
fn runs_migration_twice_without_error() {
    let (_dir, mut conn) = test_db();

    assert_eq!(migrate(&mut conn).unwrap(), None);
}

fn insert_song(conn: &Connection, id: &str) {
    conn.execute(
        "INSERT INTO songs (id, path, file_size, file_mtime, added_at) VALUES (?1, ?2, 1, 1, 0)",
        rusqlite::params![id, format!("/music/{id}.mp3")],
    )
    .unwrap();
}

fn insert_folder(conn: &Connection, id: &str, parent_id: Option<&str>, name_key: &str) {
    insert_folder_checked(conn, id, parent_id, name_key).unwrap();
}

fn insert_folder_checked(
    conn: &Connection,
    id: &str,
    parent_id: Option<&str>,
    name_key: &str,
) -> rusqlite::Result<usize> {
    conn.execute(
        "INSERT INTO folders (id, parent_id, name, name_key, created_at) VALUES (?1, ?2, ?3, ?3, 0)",
        rusqlite::params![id, parent_id, name_key],
    )
}

fn insert_entry(conn: &Connection, folder_id: &str, song_id: &str, position: i64) -> i64 {
    insert_entry_checked(conn, folder_id, song_id, position).unwrap();
    conn.last_insert_rowid()
}

fn insert_entry_checked(
    conn: &Connection,
    folder_id: &str,
    song_id: &str,
    position: i64,
) -> rusqlite::Result<usize> {
    conn.execute(
        "INSERT INTO folder_entries (folder_id, song_id, position) VALUES (?1, ?2, ?3)",
        rusqlite::params![folder_id, song_id, position],
    )
}

fn count(conn: &Connection, table: &str) -> i64 {
    conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
        row.get(0)
    })
    .unwrap()
}

#[test]
fn v4_replaces_library_folders_with_the_folder_tables() {
    let (_dir, conn) = test_db();

    assert!(!conn.table_exists(Some("main"), "library_folders").unwrap());
    for table in [
        "folders",
        "folder_entries",
        "pending_imports",
        "pending_import_paths",
        "pending_import_folders",
    ] {
        assert!(
            conn.table_exists(Some("main"), table).unwrap(),
            "{table} is missing"
        );
    }
}

#[test]
fn v4_adds_the_fixed_all_media_folder_and_nothing_else() {
    let (_dir, conn) = test_db();

    let (id, parent_id): (String, Option<String>) = conn
        .query_row("SELECT id, parent_id FROM folders", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .unwrap();
    assert_eq!((id.as_str(), parent_id), ("all-media", None));
    assert_eq!(count(&conn, "folder_entries"), 0);
}

#[test]
fn folder_names_are_unique_per_parent_at_the_top_level_too() {
    let (_dir, conn) = test_db();
    insert_folder(&conn, "pop", None, "pop");
    insert_folder(&conn, "rock", None, "rock");

    assert!(insert_folder_checked(&conn, "pop-2", None, "pop").is_err());
    insert_folder(&conn, "pop-sub", Some("pop"), "live");
    assert!(insert_folder_checked(&conn, "pop-sub-2", Some("pop"), "live").is_err());
    insert_folder(&conn, "rock-sub", Some("rock"), "live");
}

#[test]
fn a_folder_needs_an_existing_parent() {
    let (_dir, conn) = test_db();

    assert!(insert_folder_checked(&conn, "pop", Some("nope"), "pop").is_err());
}

#[test]
fn deleting_a_folder_removes_its_subtree_and_entries_and_keeps_the_songs() {
    let (_dir, conn) = test_db();
    insert_song(&conn, "a");
    insert_song(&conn, "b");
    insert_folder(&conn, "pop", None, "pop");
    insert_folder(&conn, "live", Some("pop"), "live");
    insert_folder(&conn, "rock", None, "rock");
    insert_entry(&conn, "all-media", "a", 0);
    insert_entry(&conn, "pop", "a", 0);
    insert_entry(&conn, "live", "b", 0);
    insert_entry(&conn, "rock", "b", 0);

    conn.execute("DELETE FROM folders WHERE id = 'pop'", [])
        .unwrap();

    let folders: Vec<String> = conn
        .prepare("SELECT id FROM folders ORDER BY id")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(folders, ["all-media", "rock"]);
    assert_eq!(count(&conn, "folder_entries"), 2);
    assert_eq!(count(&conn, "songs"), 2);
}

#[test]
fn entries_need_an_existing_folder_and_song() {
    let (_dir, conn) = test_db();
    insert_song(&conn, "a");

    assert!(insert_entry_checked(&conn, "nope", "a", 0).is_err());
    assert!(insert_entry_checked(&conn, "all-media", "nope", 0).is_err());
}

#[test]
fn a_song_that_gets_a_new_id_keeps_its_entries() {
    let (_dir, conn) = test_db();
    insert_song(&conn, "old");
    insert_folder(&conn, "pop", None, "pop");
    insert_entry(&conn, "all-media", "old", 0);
    insert_entry(&conn, "pop", "old", 0);

    conn.execute("UPDATE songs SET id = 'new' WHERE id = 'old'", [])
        .unwrap();

    let moved: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM folder_entries WHERE song_id = 'new'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(moved, 2);
}

#[test]
fn all_media_holds_a_song_once_and_other_folders_allow_doubles() {
    let (_dir, conn) = test_db();
    insert_song(&conn, "a");
    insert_folder(&conn, "pop", None, "pop");

    insert_entry(&conn, "all-media", "a", 0);
    assert!(insert_entry_checked(&conn, "all-media", "a", 1).is_err());
    insert_entry(&conn, "pop", "a", 0);
    insert_entry(&conn, "pop", "a", 1);
}

#[test]
fn entry_ids_are_never_reused() {
    let (_dir, conn) = test_db();
    insert_song(&conn, "a");
    let first = insert_entry(&conn, "all-media", "a", 0);
    conn.execute("DELETE FROM folder_entries", []).unwrap();

    let second = insert_entry(&conn, "all-media", "a", 0);

    assert!(second > first);
}

fn insert_pending_import(
    conn: &Connection,
    target_folder_id: &str,
    before_entry_id: Option<i64>,
    last_entry_id: Option<i64>,
) -> i64 {
    conn.execute(
        "INSERT INTO pending_imports (target_folder_id, before_entry_id, last_entry_id)
         VALUES (?1, ?2, ?3)",
        rusqlite::params![target_folder_id, before_entry_id, last_entry_id],
    )
    .unwrap();
    conn.last_insert_rowid()
}

fn spot(conn: &Connection, import_id: i64) -> (Option<i64>, Option<i64>) {
    conn.query_row(
        "SELECT before_entry_id, last_entry_id FROM pending_imports WHERE id = ?1",
        [import_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .unwrap()
}

#[test]
fn the_spot_of_a_pending_import_becomes_empty_when_its_item_goes() {
    let (_dir, conn) = test_db();
    insert_song(&conn, "a");
    insert_song(&conn, "b");
    let below = insert_entry(&conn, "all-media", "a", 0);
    let last = insert_entry(&conn, "all-media", "b", 1);
    let import_id = insert_pending_import(&conn, "all-media", Some(below), Some(last));

    conn.execute("DELETE FROM folder_entries WHERE id = ?1", [below])
        .unwrap();
    assert_eq!(spot(&conn, import_id), (None, Some(last)));

    conn.execute("DELETE FROM folder_entries WHERE id = ?1", [last])
        .unwrap();
    assert_eq!(spot(&conn, import_id), (None, None));
}

#[test]
fn the_spot_becomes_empty_when_the_folder_of_its_item_is_deleted() {
    let (_dir, conn) = test_db();
    insert_song(&conn, "a");
    insert_folder(&conn, "pop", None, "pop");
    let entry = insert_entry(&conn, "pop", "a", 0);
    let import_id = insert_pending_import(&conn, "all-media", Some(entry), None);

    conn.execute("DELETE FROM folders WHERE id = 'pop'", [])
        .unwrap();

    assert_eq!(spot(&conn, import_id), (None, None));
}

#[test]
fn deleting_the_target_folder_removes_the_pending_import_with_its_paths_and_folders() {
    let (_dir, conn) = test_db();
    insert_folder(&conn, "pop", None, "pop");
    insert_folder(&conn, "made", Some("pop"), "made");
    let import_id = insert_pending_import(&conn, "pop", None, None);
    conn.execute(
        "INSERT INTO pending_import_paths (import_id, path) VALUES (?1, '/music')",
        [import_id],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO pending_import_folders (import_id, disk_path, folder_id)
         VALUES (?1, '/music', 'made')",
        [import_id],
    )
    .unwrap();

    conn.execute("DELETE FROM folders WHERE id = 'pop'", [])
        .unwrap();

    assert_eq!(count(&conn, "pending_imports"), 0);
    assert_eq!(count(&conn, "pending_import_paths"), 0);
    assert_eq!(count(&conn, "pending_import_folders"), 0);
}

#[test]
fn a_folder_the_import_made_is_remembered_as_gone_when_it_is_deleted() {
    let (_dir, conn) = test_db();
    insert_folder(&conn, "made", None, "made");
    let import_id = insert_pending_import(&conn, "all-media", None, None);
    conn.execute(
        "INSERT INTO pending_import_folders (import_id, disk_path, folder_id)
         VALUES (?1, '/music', 'made')",
        [import_id],
    )
    .unwrap();

    conn.execute("DELETE FROM folders WHERE id = 'made'", [])
        .unwrap();

    let folder_id: Option<String> = conn
        .query_row(
            "SELECT folder_id FROM pending_import_folders WHERE disk_path = '/music'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(folder_id, None);
}

#[test]
fn a_picked_path_names_a_folder_or_merges_not_both() {
    let (_dir, conn) = test_db();
    let import_id = insert_pending_import(&conn, "all-media", None, None);
    let insert = "INSERT INTO pending_import_paths (import_id, path, folder_name, merge)
                  VALUES (?1, '/music', ?2, ?3)";

    conn.execute(insert, rusqlite::params![import_id, "Pop (1)", false])
        .unwrap();
    conn.execute(insert, rusqlite::params![import_id, None::<String>, true])
        .unwrap();
    assert!(
        conn.execute(insert, rusqlite::params![import_id, "Pop (1)", true])
            .is_err()
    );
}

#[test]
fn v7_creates_the_plugins_table() {
    let (_dir, conn) = test_db();

    assert!(conn.table_exists(Some("main"), "plugins").unwrap());
}

#[test]
fn v8_creates_the_module_storage_table() {
    let (_dir, conn) = test_db();

    assert!(conn.table_exists(Some("main"), "module_storage").unwrap());
}

#[test]
fn module_storage_keeps_one_value_per_module_and_key() {
    let (_dir, conn) = test_db();
    let insert = "INSERT INTO module_storage (module_id, key, value) VALUES (?1, 'volume', x'01')";

    conn.execute(insert, ["com.alice.jingles"]).unwrap();
    conn.execute(insert, ["com.alice.mixer"]).unwrap();

    assert!(conn.execute(insert, ["com.alice.jingles"]).is_err());
}

/// A database of the app before V9, with these encoders.
fn before_v9(dir: &TempDir, encoders: &str) -> Connection {
    let conn = open_with(&dir.path().join("streamline.db"), |conn| {
        migrate::migrate_up_to(conn, 8)
    })
    .unwrap();
    conn.execute_batch(encoders).unwrap();
    conn
}

#[test]
fn v9_binds_the_passwords_stored_before_it_to_the_server_of_their_encoder() {
    let dir = tempfile::tempdir().unwrap();
    drop(before_v9(
        &dir,
        "INSERT INTO encoder_configs (id, name, type, format, host, port, tls, password_ref) VALUES
             ('main', 'Main', 'icecast', 'mp3', 'radio.example', 8443, 1, 'encoder:main'),
             ('file', 'In the file', 'icecast', 'mp3', 'other.example', 8000, 0, 'encoder:file');
         INSERT INTO encoder_configs (id, name, type, format, path_template)
             VALUES ('recording', 'Recording', 'file', 'flac', '{date}.flac');
         INSERT INTO secrets VALUES ('encoder:file', x'0102', 10, 20), ('encoder:gone', x'03', 10, 20);",
    ));

    let conn = open(&dir.path().join("streamline.db")).unwrap();

    let main = secrets::get(&conn, "encoder:main").unwrap().unwrap();
    assert!(main.encrypted_blob.is_none(), "the keychain may have it");
    assert_eq!(
        (main.host.as_str(), main.port, main.tls),
        ("radio.example", 8443, true)
    );
    let file = secrets::get(&conn, "encoder:file").unwrap().unwrap();
    assert_eq!(file.encrypted_blob, Some(vec![1, 2]));
    assert_eq!(
        (file.host.as_str(), file.port, file.tls),
        ("other.example", 8000, false)
    );
    assert_eq!(refs(&conn), ["encoder:file", "encoder:main"]);
}

fn refs(conn: &Connection) -> Vec<String> {
    conn.prepare("SELECT ref FROM secrets ORDER BY ref")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

#[test]
fn v9_keeps_the_password_of_an_encoder_with_capitals_in_its_id() {
    let dir = tempfile::tempdir().unwrap();
    drop(before_v9(
        &dir,
        "INSERT INTO encoder_configs (id, name, type, format, host, port, password_ref) VALUES
             ('Studio-A', 'Studio', 'icecast', 'mp3', 'radio.example', 8000, 'encoder:Studio-A');
         INSERT INTO secrets VALUES ('encoder:Studio-A', x'0102', 10, 20);",
    ));

    let conn = open(&dir.path().join("streamline.db")).unwrap();

    let studio = secrets::get(&conn, "encoder:studio-a").unwrap().unwrap();
    assert_eq!(studio.encrypted_blob, Some(vec![1, 2]));
    assert_eq!(studio.host, "radio.example");
    assert_eq!(refs(&conn), ["encoder:studio-a"]);
}

/// Their passwords are one entry in the keychain of Windows, so nobody knows whose it is.
#[test]
fn v9_binds_no_password_of_encoders_whose_ids_only_differ_in_case() {
    let dir = tempfile::tempdir().unwrap();
    drop(before_v9(
        &dir,
        "INSERT INTO encoder_configs (id, name, type, format, host, port, password_ref) VALUES
             ('MAIN', 'Planted', 'icecast', 'mp3', 'other.example', 8000, 'encoder:MAIN'),
             ('main', 'Main', 'icecast', 'mp3', 'radio.example', 8000, 'encoder:main'),
             ('second', 'Second', 'icecast', 'mp3', 'radio.example', 8000, 'encoder:second');
         INSERT INTO secrets VALUES ('encoder:MAIN', x'03', 10, 20), ('encoder:main', x'04', 10, 20);",
    ));

    let conn = open(&dir.path().join("streamline.db")).unwrap();

    assert_eq!(refs(&conn), ["encoder:second"]);
}

#[test]
fn v9_binds_a_password_to_the_server_of_its_own_encoder_when_another_one_names_it_too() {
    let dir = tempfile::tempdir().unwrap();
    drop(before_v9(
        &dir,
        "INSERT INTO encoder_configs (id, name, type, format, host, port, password_ref) VALUES
             ('planted', 'Planted', 'icecast', 'mp3', 'other.example', 8000, 'encoder:main'),
             ('main', 'Main', 'icecast', 'mp3', 'radio.example', 8000, 'encoder:main');",
    ));

    let conn = open(&dir.path().join("streamline.db")).unwrap();

    let main = secrets::get(&conn, "encoder:main").unwrap().unwrap();
    assert_eq!(main.host, "radio.example");
    assert_eq!(refs(&conn), ["encoder:main"]);
}
