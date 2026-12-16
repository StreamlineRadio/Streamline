//! Schema v1, ported from the Electron `schema.spec.ts`.

use rusqlite::Connection;
use tempfile::TempDir;

use crate::{migrate, open, song_id};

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
        "library_folders",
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
