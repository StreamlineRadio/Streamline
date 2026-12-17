//! The `songs` table: every item that was ever added. An item is in the library while it has an
//! entry in `all-media`. One without entries was removed, and keeps its play count.

use rusqlite::{Connection, OptionalExtension, Row, named_params};
use sha2::{Digest, Sha256};

use crate::Error;

/// A row of the `songs` table. Timestamps are in milliseconds.
#[derive(Debug, Clone, PartialEq)]
pub struct Song {
    /// See [`song_id`].
    pub id: String,
    pub path: String,
    pub file_size: i64,
    pub file_mtime: i64,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub duration_sec: Option<f64>,
    pub sample_rate: Option<u32>,
    pub channels: Option<u16>,
    pub bitrate_kbps: Option<u32>,
    pub codec: Option<String>,
    pub added_at: i64,
    pub last_played_at: Option<i64>,
    pub play_count: u32,
    /// The last check could not open the file.
    pub missing: bool,
    /// The song id the cached peaks were made for, once the analysis pass has run. A file that
    /// changed has a new id, so its old key no longer matches.
    pub peaks_key: Option<String>,
    pub analyzed_at: Option<i64>,
}

impl Song {
    /// The analysis pass has not run on the file as it is now.
    pub fn needs_analysis(&self) -> bool {
        self.analyzed_at.is_none() || self.peaks_key.as_deref() != Some(self.id.as_str())
    }
}

/// The `songs` key: the first 32 hex digits of SHA-256 over `path|size|mtime`, so a file
/// that changes on disk gets a new id. `file_mtime` is in milliseconds.
pub fn song_id(path: &str, file_size: i64, file_mtime: i64) -> String {
    let digest = Sha256::digest(format!("{path}|{file_size}|{file_mtime}"));
    digest[..16]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Inserts a song, or updates the song at the same path. An update takes the new id, file
/// and tag fields and `missing`, and keeps `added_at`, `last_played_at` and `play_count`.
pub fn upsert(conn: &Connection, song: &Song) -> Result<(), Error> {
    conn.execute(
        "INSERT INTO songs (
             id, path, file_size, file_mtime, title, artist, album, duration_sec, sample_rate,
             channels, bitrate_kbps, codec, added_at, last_played_at, play_count, missing
         ) VALUES (
             :id, :path, :file_size, :file_mtime, :title, :artist, :album, :duration_sec,
             :sample_rate, :channels, :bitrate_kbps, :codec, :added_at, :last_played_at,
             :play_count, :missing
         )
         ON CONFLICT (path) DO UPDATE SET
             id = excluded.id,
             file_size = excluded.file_size,
             file_mtime = excluded.file_mtime,
             title = excluded.title,
             artist = excluded.artist,
             album = excluded.album,
             duration_sec = excluded.duration_sec,
             sample_rate = excluded.sample_rate,
             channels = excluded.channels,
             bitrate_kbps = excluded.bitrate_kbps,
             codec = excluded.codec,
             missing = excluded.missing",
        named_params! {
            ":id": song.id,
            ":path": song.path,
            ":file_size": song.file_size,
            ":file_mtime": song.file_mtime,
            ":title": song.title,
            ":artist": song.artist,
            ":album": song.album,
            ":duration_sec": song.duration_sec,
            ":sample_rate": song.sample_rate,
            ":channels": song.channels,
            ":bitrate_kbps": song.bitrate_kbps,
            ":codec": song.codec,
            ":added_at": song.added_at,
            ":last_played_at": song.last_played_at,
            ":play_count": song.play_count,
            ":missing": song.missing,
        },
    )?;
    Ok(())
}

/// The song with this id, if any.
pub fn get(conn: &Connection, id: &str) -> Result<Option<Song>, Error> {
    Ok(conn
        .query_row("SELECT * FROM songs WHERE id = ?1", [id], from_row)
        .optional()?)
}

/// The song at this path, if any.
pub fn get_by_path(conn: &Connection, path: &str) -> Result<Option<Song>, Error> {
    Ok(conn
        .query_row("SELECT * FROM songs WHERE path = ?1", [path], from_row)
        .optional()?)
}

/// Records that the analysis pass has run on the song with this id. The peaks are keyed by that
/// id. Returns false when no song has the id any more, because its file changed after the pass
/// started: the result is for a file that no longer exists.
pub fn set_analysis(conn: &Connection, id: &str, analyzed_at: i64) -> Result<bool, Error> {
    let updated = conn.execute(
        "UPDATE songs SET peaks_key = id, analyzed_at = ?2 WHERE id = ?1",
        rusqlite::params![id, analyzed_at],
    )?;
    Ok(updated > 0)
}

/// Marks the song at this path as missing. Songs whose file disappears are kept.
pub fn mark_missing(conn: &Connection, path: &str) -> Result<(), Error> {
    conn.execute("UPDATE songs SET missing = 1 WHERE path = ?1", [path])?;
    Ok(())
}

pub(crate) fn from_row(row: &Row<'_>) -> rusqlite::Result<Song> {
    Ok(Song {
        id: row.get("id")?,
        path: row.get("path")?,
        file_size: row.get("file_size")?,
        file_mtime: row.get("file_mtime")?,
        title: row.get("title")?,
        artist: row.get("artist")?,
        album: row.get("album")?,
        duration_sec: row.get("duration_sec")?,
        sample_rate: row.get("sample_rate")?,
        channels: row.get("channels")?,
        bitrate_kbps: row.get("bitrate_kbps")?,
        codec: row.get("codec")?,
        added_at: row.get("added_at")?,
        last_played_at: row.get("last_played_at")?,
        play_count: row.get("play_count")?,
        missing: row.get("missing")?,
        peaks_key: row.get("peaks_key")?,
        analyzed_at: row.get("analyzed_at")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_db;

    fn song(path: &str, file_size: i64, file_mtime: i64) -> Song {
        Song {
            id: song_id(path, file_size, file_mtime),
            path: path.to_string(),
            file_size,
            file_mtime,
            title: Some("Title".to_string()),
            artist: Some("Artist".to_string()),
            album: Some("Album".to_string()),
            duration_sec: Some(181.5),
            sample_rate: Some(44_100),
            channels: Some(2),
            bitrate_kbps: Some(320),
            codec: Some("MPEG 1 Layer 3".to_string()),
            added_at: 1_000,
            last_played_at: None,
            play_count: 0,
            missing: false,
            peaks_key: None,
            analyzed_at: None,
        }
    }

    #[test]
    fn upsert_then_get_returns_every_field() {
        let (_dir, conn) = test_db();
        let played = Song {
            last_played_at: Some(2_000),
            play_count: 3,
            ..song("/music/a.mp3", 1024, 1)
        };

        upsert(&conn, &played).unwrap();

        assert_eq!(get(&conn, &played.id).unwrap(), Some(played.clone()));
        assert_eq!(get_by_path(&conn, "/music/a.mp3").unwrap(), Some(played));
        assert_eq!(get(&conn, "unknown").unwrap(), None);
        assert_eq!(get_by_path(&conn, "/music/b.mp3").unwrap(), None);
    }

    #[test]
    fn a_song_without_tags_round_trips() {
        let (_dir, conn) = test_db();
        let untagged = Song {
            title: None,
            artist: None,
            album: None,
            duration_sec: None,
            sample_rate: None,
            channels: None,
            bitrate_kbps: None,
            codec: None,
            ..song("/music/a.wav", 1, 1)
        };

        upsert(&conn, &untagged).unwrap();

        assert_eq!(get(&conn, &untagged.id).unwrap(), Some(untagged));
    }

    #[test]
    fn upserting_the_same_song_again_changes_nothing() {
        let (_dir, conn) = test_db();
        let original = song("/music/a.mp3", 1024, 1);
        upsert(&conn, &original).unwrap();

        upsert(&conn, &original).unwrap();

        assert_eq!(get(&conn, &original.id).unwrap(), Some(original));
    }

    #[test]
    fn upserting_a_changed_file_takes_the_new_id_and_keeps_the_play_history() {
        let (_dir, conn) = test_db();
        let original = Song {
            last_played_at: Some(2_000),
            play_count: 3,
            ..song("/music/a.mp3", 1024, 1)
        };
        upsert(&conn, &original).unwrap();
        let changed = Song {
            title: Some("New title".to_string()),
            added_at: 5_000,
            ..song("/music/a.mp3", 2048, 2)
        };

        upsert(&conn, &changed).unwrap();

        assert_eq!(get(&conn, &original.id).unwrap(), None);
        assert_eq!(
            get(&conn, &changed.id).unwrap(),
            Some(Song {
                added_at: 1_000,
                last_played_at: Some(2_000),
                play_count: 3,
                ..changed
            })
        );
    }

    #[test]
    fn a_missing_song_is_kept_and_upsert_brings_it_back() {
        let (_dir, conn) = test_db();
        let original = song("/music/a.mp3", 1024, 1);
        upsert(&conn, &original).unwrap();

        mark_missing(&conn, "/music/a.mp3").unwrap();
        assert!(get(&conn, &original.id).unwrap().unwrap().missing);

        upsert(&conn, &original).unwrap();
        assert!(!get(&conn, &original.id).unwrap().unwrap().missing);
    }

    #[test]
    fn a_new_song_needs_analysis() {
        let (_dir, conn) = test_db();
        let new = song("/music/a.mp3", 1024, 1);
        upsert(&conn, &new).unwrap();

        assert!(get(&conn, &new.id).unwrap().unwrap().needs_analysis());
    }

    #[test]
    fn an_analyzed_song_needs_no_analysis_until_its_file_changes() {
        let (_dir, conn) = test_db();
        let original = song("/music/a.mp3", 1024, 1);
        upsert(&conn, &original).unwrap();

        assert!(set_analysis(&conn, &original.id, 5_000).unwrap());

        let analyzed = get(&conn, &original.id).unwrap().unwrap();
        assert_eq!(analyzed.peaks_key.as_deref(), Some(original.id.as_str()));
        assert_eq!(analyzed.analyzed_at, Some(5_000));
        assert!(!analyzed.needs_analysis());

        upsert(&conn, &original).unwrap();
        assert!(!get(&conn, &original.id).unwrap().unwrap().needs_analysis());

        let changed = song("/music/a.mp3", 1024, 2);
        upsert(&conn, &changed).unwrap();
        assert!(get(&conn, &changed.id).unwrap().unwrap().needs_analysis());
    }

    #[test]
    fn an_analysis_of_a_song_that_has_changed_since_is_dropped() {
        let (_dir, conn) = test_db();
        let original = song("/music/a.mp3", 1024, 1);
        upsert(&conn, &original).unwrap();
        let changed = song("/music/a.mp3", 1024, 2);
        upsert(&conn, &changed).unwrap();

        assert!(!set_analysis(&conn, &original.id, 5_000).unwrap());

        assert!(get(&conn, &changed.id).unwrap().unwrap().needs_analysis());
    }

    #[test]
    fn song_id_hashes_path_size_and_mtime() {
        assert_eq!(
            song_id("/music/a.mp3", 1024, 1_700_000_000_000),
            "d2cb26a4358f79c069d3542f5dfec22b"
        );
    }

    #[test]
    fn song_id_changes_with_path_size_or_mtime() {
        let id = song_id("/a/b.mp3", 1024, 1_700_000_000);
        assert_eq!(id, song_id("/a/b.mp3", 1024, 1_700_000_000));
        assert_ne!(id, song_id("/a/c.mp3", 1024, 1_700_000_000));
        assert_ne!(id, song_id("/a/b.mp3", 1025, 1_700_000_000));
        assert_ne!(id, song_id("/a/b.mp3", 1024, 1_700_000_001));
    }
}
