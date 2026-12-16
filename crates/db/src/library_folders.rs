//! The `library_folders` table: the folders the library scans.

use std::path::MAIN_SEPARATOR_STR;

use rusqlite::{Connection, params};

use crate::Error;

/// Adds a folder, with a scan to finish. Of a folder that is already there only the scan is to
/// finish again. `added_at` is in milliseconds.
pub fn add(conn: &Connection, path: &str, added_at: i64) -> Result<(), Error> {
    conn.execute(
        "INSERT INTO library_folders (path, added_at) VALUES (?1, ?2)
         ON CONFLICT (path) DO UPDATE SET scan_finished = 0",
        params![path, added_at],
    )?;
    Ok(())
}

/// Saves whether a scan of the folder got to its end since the last one was asked for.
pub fn set_scan_finished(conn: &Connection, path: &str, is_finished: bool) -> Result<(), Error> {
    conn.execute(
        "UPDATE library_folders SET scan_finished = ?2 WHERE path = ?1",
        params![path, is_finished],
    )?;
    Ok(())
}

/// Forgets a folder and marks its songs missing, so search no longer finds them. The rows stay, with
/// their play counts, and a scan that finds the files again brings them back. Songs that are in
/// another library folder too are left alone. The files themselves are never touched.
pub fn remove(conn: &Connection, path: &str) -> Result<(), Error> {
    conn.execute("DELETE FROM library_folders WHERE path = ?1", [path])?;
    conn.execute(
        "WITH kept (prefix) AS (SELECT rtrim(path, ?2) || ?2 FROM library_folders),
              removed (prefix) AS (SELECT rtrim(?1, ?2) || ?2)
         UPDATE songs SET missing = 1
         WHERE missing = 0
             AND EXISTS (
                 SELECT 1 FROM removed WHERE substr(songs.path, 1, length(prefix)) = prefix
             )
             AND NOT EXISTS (
                 SELECT 1 FROM kept WHERE substr(songs.path, 1, length(prefix)) = prefix
             )",
        [path, MAIN_SEPARATOR_STR],
    )?;
    Ok(())
}

/// The folder paths, in the order they were added.
pub fn list(conn: &Connection) -> Result<Vec<String>, Error> {
    paths(conn, "SELECT path FROM library_folders ORDER BY rowid")
}

/// The paths of the folders whose scan is still to finish, in the order they were added.
pub fn list_unfinished(conn: &Connection) -> Result<Vec<String>, Error> {
    paths(
        conn,
        "SELECT path FROM library_folders WHERE scan_finished = 0 ORDER BY rowid",
    )
}

fn paths(conn: &Connection, query: &str) -> Result<Vec<String>, Error> {
    let mut statement = conn.prepare(query)?;
    let paths = statement
        .query_map([], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    Ok(paths)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::songs::{self, Song};
    use crate::test_db;

    /// `/music/a.mp3` on Linux and macOS, `\music\a.mp3` on Windows.
    fn native(path: &str) -> String {
        path.replace('/', MAIN_SEPARATOR_STR)
    }

    fn add_song(conn: &Connection, path: &str) {
        let path = native(path);
        songs::upsert(
            conn,
            &Song {
                id: songs::song_id(&path, 1, 1),
                path,
                file_size: 1,
                file_mtime: 1,
                title: None,
                artist: None,
                album: None,
                duration_sec: None,
                sample_rate: None,
                channels: None,
                bitrate_kbps: None,
                codec: None,
                added_at: 1,
                last_played_at: None,
                play_count: 3,
                missing: false,
                peaks_key: None,
                analyzed_at: None,
            },
        )
        .unwrap();
    }

    fn is_missing(conn: &Connection, path: &str) -> bool {
        songs::get_by_path(conn, &native(path))
            .unwrap()
            .unwrap()
            .missing
    }

    #[test]
    fn removing_a_folder_keeps_its_songs_but_marks_them_missing() {
        let (_dir, conn) = test_db();
        add(&conn, &native("/music"), 1).unwrap();
        add(&conn, &native("/other"), 2).unwrap();
        for path in ["/music/a.mp3", "/music/rock/b.mp3", "/other/c.mp3"] {
            add_song(&conn, path);
        }

        remove(&conn, &native("/music")).unwrap();

        assert_eq!(list(&conn).unwrap(), [native("/other")]);
        assert!(is_missing(&conn, "/music/a.mp3"));
        assert!(is_missing(&conn, "/music/rock/b.mp3"));
        assert!(!is_missing(&conn, "/other/c.mp3"));
        let song = songs::get_by_path(&conn, &native("/music/a.mp3")).unwrap();
        assert_eq!(song.unwrap().play_count, 3);
    }

    #[test]
    fn songs_that_another_folder_holds_too_stay_when_a_folder_is_removed() {
        let (_dir, conn) = test_db();
        add(&conn, &native("/music"), 1).unwrap();
        add(&conn, &native("/music/rock"), 2).unwrap();
        add_song(&conn, "/music/a.mp3");
        add_song(&conn, "/music/rock/b.mp3");

        remove(&conn, &native("/music/rock")).unwrap();
        assert!(!is_missing(&conn, "/music/rock/b.mp3"));

        add(&conn, &native("/music/rock"), 3).unwrap();
        remove(&conn, &native("/music")).unwrap();
        assert!(is_missing(&conn, "/music/a.mp3"));
        assert!(!is_missing(&conn, "/music/rock/b.mp3"));
    }

    #[test]
    fn a_folder_whose_name_starts_with_the_removed_one_keeps_its_songs() {
        let (_dir, conn) = test_db();
        add(&conn, &native("/music"), 1).unwrap();
        add_song(&conn, "/music/a.mp3");
        add_song(&conn, "/music-old/b.mp3");

        remove(&conn, &native("/music")).unwrap();

        assert!(is_missing(&conn, "/music/a.mp3"));
        assert!(!is_missing(&conn, "/music-old/b.mp3"));
    }

    #[test]
    fn the_root_folder_holds_every_song() {
        let root = native("/");
        let (_dir, conn) = test_db();
        add(&conn, &root, 1).unwrap();
        add_song(&conn, "/music/a.mp3");

        remove(&conn, &root).unwrap();

        assert!(is_missing(&conn, "/music/a.mp3"));
    }

    #[test]
    fn list_returns_the_folders_in_the_order_they_were_added() {
        let (_dir, conn) = test_db();

        add(&conn, "/music/b", 1).unwrap();
        add(&conn, "/music/a", 2).unwrap();

        assert_eq!(list(&conn).unwrap(), ["/music/b", "/music/a"]);
    }

    #[test]
    fn adding_a_folder_twice_keeps_one() {
        let (_dir, conn) = test_db();

        add(&conn, "/music", 1).unwrap();
        add(&conn, "/music", 2).unwrap();

        assert_eq!(list(&conn).unwrap(), ["/music"]);
    }

    #[test]
    fn a_folder_has_a_scan_to_finish_until_one_did_and_again_when_it_is_added_again() {
        let (_dir, conn) = test_db();
        add(&conn, "/music", 1).unwrap();
        add(&conn, "/jingles", 2).unwrap();
        assert_eq!(list_unfinished(&conn).unwrap(), ["/music", "/jingles"]);

        set_scan_finished(&conn, "/music", true).unwrap();
        assert_eq!(list_unfinished(&conn).unwrap(), ["/jingles"]);

        add(&conn, "/music", 3).unwrap();
        assert_eq!(list_unfinished(&conn).unwrap(), ["/music", "/jingles"]);
    }
}
