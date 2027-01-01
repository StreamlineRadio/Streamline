//! The `songs` table: every item that was ever added. An item is in the library while it has an
//! entry in `all-media`. One without entries was removed, and keeps its play count.

use std::path::{MAIN_SEPARATOR, Path};

use rusqlite::{Connection, OptionalExtension, Row, named_params};
use sha2::{Digest, Sha256};

use crate::{Error, folder_entries};

/// The version of the app, which all of its crates share.
const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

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
    /// The song id the cached peaks were made for, once the analysis pass has run. `None` again
    /// when the file changed: the cache drops the files of the old id.
    pub peaks_key: Option<String>,
    pub analyzed_at: Option<i64>,
    /// The song id of the file that the analysis pass could not decode to its end, see
    /// [`Song::damage`]. A file that changed has a new id, so it gets another pass. `None` again
    /// when a pass can decode all of the file.
    pub analysis_failed_key: Option<String>,
    /// The version of the app that could not decode it. Another version may read more kinds of
    /// files, so it gives the song one pass of its own.
    pub analysis_failed_version: Option<String>,
    /// The song id that the thumbnails of the cover in the cache go by. The analysis pass fills it,
    /// like [`Song::peaks_key`]. `None` when the file has no cover that can be used.
    pub artwork_key: Option<String>,
}

/// What is wrong with the file of a song.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Damage {
    NothingPlays,
    /// It plays, and stops before the end of the song.
    StopsEarly,
}

impl Song {
    /// The analysis pass of this version of the app has not run on the file as it is now: no
    /// version has analysed it, or another one found it damaged.
    pub fn needs_analysis(&self) -> bool {
        if self.damage().is_some() {
            self.analysis_failed_version.as_deref() != Some(APP_VERSION)
        } else {
            self.analyzed_at.is_none() || !self.has_peaks()
        }
    }

    fn has_peaks(&self) -> bool {
        self.peaks_key.as_deref() == Some(self.id.as_str())
    }

    /// What the analysis pass of some version of the app found wrong with the file as it is now. A
    /// file that plays in part has peaks of that part, and one that doesn't play has none. A song
    /// that is missing keeps this for when it is back.
    pub fn damage(&self) -> Option<Damage> {
        let is_damaged = self.analysis_failed_key.as_deref() == Some(self.id.as_str());
        is_damaged.then(|| {
            if self.has_peaks() {
                Damage::StopsEarly
            } else {
                Damage::NothingPlays
            }
        })
    }

    /// The file as it is now is damaged, so a deck can't play the song, or not to its end. False
    /// while the file is missing: then that is all there is to say about it.
    pub fn is_unplayable(&self) -> bool {
        !self.missing && self.damage().is_some()
    }

    /// The file is damaged, and a deck plays only a part of the song. Such a song
    /// [is unplayable](Song::is_unplayable) too.
    pub fn stops_early(&self) -> bool {
        !self.missing && self.damage() == Some(Damage::StopsEarly)
    }
}

/// The condition, in SQL, of a song that has a mark in the lists: its file is missing, or a deck
/// can't play it, or not to its end. It is `missing || is_unplayable()` of [`Song`].
pub(crate) const HAS_MARK: &str = "(songs.missing OR songs.analysis_failed_key = songs.id)";

/// What the analysis pass found out about a song's file.
#[derive(Debug, Clone, PartialEq)]
pub struct SongAnalysis {
    /// How long the song is. It takes the place of what was read when the song was added.
    pub duration_sec: Option<f64>,
    /// `None` for a song that is silent or too short to measure.
    pub loudness_lufs: Option<f64>,
    /// `None` for a song of digital silence.
    pub true_peak_dbtp: Option<f64>,
    /// Where the audio starts, after the silence before it. In milliseconds, like `cue_out_ms`.
    pub cue_in_ms: i64,
    /// Where the audio ends, before the silence after it.
    pub cue_out_ms: i64,
    /// The cache has thumbnails of its cover.
    pub has_cover_art: bool,
    /// The file is damaged, and the song stops before its end.
    pub stops_early: bool,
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
/// and tag fields and `missing`, and keeps `added_at`, `last_played_at` and `play_count`. With a
/// new id the song forgets what the cache had of it, and that it was damaged.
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
             missing = excluded.missing,
             peaks_key = CASE WHEN id = excluded.id THEN peaks_key END,
             artwork_key = CASE WHEN id = excluded.id THEN artwork_key END,
             analysis_failed_key = CASE WHEN id = excluded.id THEN analysis_failed_key END",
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

/// Records what the analysis pass found out about the song with this id. The peaks and the cover
/// are keyed by that id. Returns false when no song has the id any more, because its file changed
/// after the pass started: the result is for a file that no longer exists.
pub fn set_analysis(
    conn: &Connection,
    id: &str,
    analysis: &SongAnalysis,
    analyzed_at: i64,
) -> Result<bool, Error> {
    let updated = conn.execute(
        "UPDATE songs SET
             duration_sec = :duration_sec,
             peaks_key = id, loudness_lufs = :loudness_lufs, true_peak_dbtp = :true_peak_dbtp,
             cue_in_ms = :cue_in_ms, cue_out_ms = :cue_out_ms,
             artwork_key = CASE WHEN :has_cover_art THEN id END, analyzed_at = :analyzed_at,
             analysis_failed_key = CASE WHEN :stops_early THEN id END,
             analysis_failed_version = CASE WHEN :stops_early THEN :version END
         WHERE id = :id",
        named_params! {
            ":id": id,
            ":duration_sec": analysis.duration_sec,
            ":loudness_lufs": analysis.loudness_lufs,
            ":true_peak_dbtp": analysis.true_peak_dbtp,
            ":cue_in_ms": analysis.cue_in_ms,
            ":cue_out_ms": analysis.cue_out_ms,
            ":has_cover_art": analysis.has_cover_art,
            ":analyzed_at": analyzed_at,
            ":stops_early": analysis.stops_early,
            ":version": APP_VERSION,
        },
    )?;
    Ok(updated > 0)
}

/// What the analysis pass found out about the song with this id. `None` when it has not analysed
/// the file as it is now. Until it has, the song's cue points are 0 and its duration.
pub fn get_analysis(conn: &Connection, id: &str) -> Result<Option<SongAnalysis>, Error> {
    Ok(conn
        .query_row(
            "SELECT duration_sec, loudness_lufs, true_peak_dbtp, cue_in_ms, cue_out_ms,
                 artwork_key IS id AS has_cover_art, analysis_failed_key IS id AS stops_early
             FROM songs WHERE id = ?1 AND peaks_key = id",
            [id],
            |row| {
                Ok(SongAnalysis {
                    duration_sec: row.get("duration_sec")?,
                    loudness_lufs: row.get("loudness_lufs")?,
                    true_peak_dbtp: row.get("true_peak_dbtp")?,
                    cue_in_ms: row.get("cue_in_ms")?,
                    cue_out_ms: row.get("cue_out_ms")?,
                    has_cover_art: row.get("has_cover_art")?,
                    stops_early: row.get("stops_early")?,
                })
            },
        )
        .optional()?)
}

/// Records that this version of the app can't decode the file of the song with this id, also when
/// another version could decode a part of it. Returns false when no song has the id any more,
/// because its file changed after the pass started.
pub fn set_analysis_failed(conn: &Connection, id: &str) -> Result<bool, Error> {
    let updated = conn.execute(
        "UPDATE songs SET analysis_failed_key = id, analysis_failed_version = ?2, peaks_key = NULL
         WHERE id = ?1",
        [id, APP_VERSION],
    )?;
    Ok(updated > 0)
}

/// Records what the last check found: the song's file can't be opened (`missing`), or it can.
/// Returns false when no song has the id any more, because its file changed after the check
/// started: the result is for a file that no longer exists.
pub fn set_missing(conn: &Connection, id: &str, missing: bool) -> Result<bool, Error> {
    let updated = conn.execute(
        "UPDATE songs SET missing = ?2 WHERE id = ?1",
        rusqlite::params![id, missing],
    )?;
    Ok(updated > 0)
}

/// The songs of the library with these ids, in the order of the ids. An id nobody has, or of a
/// song that is not in the library, is skipped.
pub fn get_many(conn: &Connection, ids: &[String]) -> Result<Vec<Song>, Error> {
    let mut statement = conn.prepare(&format!(
        "SELECT * FROM songs WHERE id = ?1 AND {IN_LIBRARY}"
    ))?;
    let mut found = Vec::with_capacity(ids.len());
    for id in ids {
        found.extend(statement.query_row([id], from_row).optional()?);
    }
    Ok(found)
}

/// The song of the library with exactly this path, if any.
pub fn library_at(conn: &Connection, path: &str) -> Result<Option<Song>, Error> {
    Ok(conn
        .query_row(
            &format!("SELECT * FROM songs WHERE path = ?1 AND {IN_LIBRARY}"),
            [path],
            from_row,
        )
        .optional()?)
}

/// The next `limit` songs of the library after this path, in path order: those with an entry in
/// `all-media`. `None` starts at the first.
pub fn library_after(
    conn: &Connection,
    after: Option<&str>,
    limit: u32,
) -> Result<Vec<Song>, Error> {
    Ok(conn
        .prepare(&format!(
            "SELECT songs.* FROM songs WHERE path > ?1 AND {IN_LIBRARY} ORDER BY path LIMIT ?2"
        ))?
        .query_map(rusqlite::params![after.unwrap_or(""), limit], from_row)?
        .collect::<Result<_, _>>()?)
}

/// The next `limit` songs of the library after this path that need an analysis, in path order, as
/// [`Song::needs_analysis`] says. Songs whose file is missing are left out.
pub fn library_to_analyze(
    conn: &Connection,
    after: Option<&str>,
    limit: u32,
) -> Result<Vec<Song>, Error> {
    Ok(conn
        .prepare_cached(&format!(
            "SELECT songs.* FROM songs
             WHERE path > ?1 AND NOT missing
                 AND CASE WHEN analysis_failed_key IS id THEN analysis_failed_version IS NOT ?3
                     ELSE analyzed_at IS NULL OR peaks_key IS NOT id END
                 AND {IN_LIBRARY}
             ORDER BY path LIMIT ?2"
        ))?
        .query_map(
            rusqlite::params![after.unwrap_or(""), limit, APP_VERSION],
            from_row,
        )?
        .collect::<Result<_, _>>()?)
}

/// What the cache has of a song of the library.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CachedParts {
    pub peaks: bool,
    pub cover_art: bool,
}

/// Calls `each` with the id of every song of the library, and what the cache has of it.
pub fn for_each_cached(
    conn: &Connection,
    mut each: impl FnMut(String, CachedParts),
) -> Result<(), Error> {
    let mut statement = conn.prepare(&format!(
        "SELECT id, peaks_key IS id, artwork_key IS id FROM songs WHERE {IN_LIBRARY}"
    ))?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let parts = CachedParts {
            peaks: row.get(1)?,
            cover_art: row.get(2)?,
        };
        each(row.get(0)?, parts);
    }
    Ok(())
}

pub fn is_in_library(conn: &Connection, id: &str) -> Result<bool, Error> {
    Ok(conn
        .prepare_cached(&format!(
            "SELECT EXISTS (SELECT 1 FROM songs WHERE id = ?1 AND {IN_LIBRARY})"
        ))?
        .query_row([id], |row| row.get(0))?)
}

/// Forgets that the cache has the peaks and the cover of this song, so it needs an analysis again.
/// With its peaks goes that it stops early. A song that doesn't play at all has none, and stays
/// marked.
pub fn forget_cached(conn: &Connection, id: &str) -> Result<(), Error> {
    conn.execute(
        "UPDATE songs SET peaks_key = NULL, artwork_key = NULL,
             analysis_failed_key = CASE WHEN peaks_key IS NOT id THEN analysis_failed_key END
         WHERE id = ?1",
        [id],
    )?;
    Ok(())
}

/// The songs of the library whose file is directly in this folder on disk, in path order.
pub fn library_in_directory(conn: &Connection, directory: &str) -> Result<Vec<Song>, Error> {
    let mut found = library_with_prefix(conn, directory)?;
    found.retain(|song| Path::new(&song.path).parent() == Some(Path::new(directory)));
    Ok(found)
}

/// The songs of the library whose file is `root` or under it, in path order. `root` is matched
/// by whole folder names: `/music/pop` holds `/music/pop/a.mp3`, not `/music/pop2/a.mp3`.
pub fn library_under(conn: &Connection, root: &str) -> Result<Vec<Song>, Error> {
    let mut found: Vec<Song> = conn
        .prepare(&format!(
            "SELECT songs.* FROM songs WHERE path = ?1 AND {IN_LIBRARY}"
        ))?
        .query_map([root], from_row)?
        .collect::<Result<_, _>>()?;
    found.extend(library_with_prefix(conn, root)?);
    found.retain(|song| Path::new(&song.path).starts_with(root));
    Ok(found)
}

/// The songs of the library with a path that continues `folder` after a separator. Whether they
/// are in it, or deeper, is left to the caller. A range on the path index, not a pattern, so the
/// characters `LIKE` treats as wildcards need no care.
fn library_with_prefix(conn: &Connection, folder: &str) -> Result<Vec<Song>, Error> {
    let mut prefix = folder.to_owned();
    if !prefix.ends_with(MAIN_SEPARATOR) {
        prefix.push(MAIN_SEPARATOR);
    }
    // The separator is ASCII, so the next character ends the range.
    let mut end = prefix.clone();
    end.pop();
    end.push(char::from(MAIN_SEPARATOR as u8 + 1));
    Ok(conn
        .prepare(&format!(
            "SELECT songs.* FROM songs WHERE path >= ?1 AND path < ?2 AND {IN_LIBRARY}
             ORDER BY path"
        ))?
        .query_map([prefix, end], from_row)?
        .collect::<Result<_, _>>()?)
}

/// The song has an entry in `all-media`.
const IN_LIBRARY: &str = "EXISTS (
    SELECT 1 FROM folder_entries WHERE song_id = songs.id AND folder_id = 'all-media'
)";

/// What [`set_file`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileSet {
    /// No song has the id any more.
    UnknownSong,
    Set,
    /// A song was at the new path already, and the two became one.
    Merged,
}

/// Points a song at the file it has now: another path, or the same path with another size or
/// modification time. `file` is the song as that file is: its new id, path, file fields, tags,
/// and `missing`. The play count, dates and entries stay, so the item keeps its places and the
/// entries follow the new id.
///
/// If another song is at the new path, the two become one, because a path holds one song. The
/// merged song has the new file, the play counts added up, the later `last_played_at` and the
/// earlier `added_at`. It has the entries of both. All media holds a song once, so it keeps the
/// place the first song had there, and the other song's entry in All media goes. Run it inside
/// a transaction, as the writer does.
pub fn set_file(conn: &Connection, song_id: &str, file: &Song) -> Result<FileSet, Error> {
    let Some(song) = get(conn, song_id)? else {
        return Ok(FileSet::UnknownSong);
    };
    let Some(other) = get_by_path(conn, &file.path)?.filter(|other| other.id != song.id) else {
        write_file(conn, &song.id, file, &song)?;
        return Ok(FileSet::Set);
    };
    folder_entries::give_entries(conn, &song.id, &other.id)?;
    conn.execute("DELETE FROM songs WHERE id = ?1", [&song.id])?;
    let merged = Song {
        play_count: song.play_count + other.play_count,
        last_played_at: song.last_played_at.max(other.last_played_at),
        added_at: song.added_at.min(other.added_at),
        ..other
    };
    write_file(conn, &merged.id, file, &merged)?;
    Ok(FileSet::Merged)
}

/// Sets the file and tag fields of the song with id `id` to those of `file`, and its dates and
/// play count to those of `history`. With a new id the song forgets what the cache had of it, and
/// that it was damaged.
fn write_file(conn: &Connection, id: &str, file: &Song, history: &Song) -> Result<(), Error> {
    conn.execute(
        "UPDATE songs SET
             id = :new_id, path = :path, file_size = :file_size, file_mtime = :file_mtime,
             title = :title, artist = :artist, album = :album, duration_sec = :duration_sec,
             sample_rate = :sample_rate, channels = :channels, bitrate_kbps = :bitrate_kbps,
             codec = :codec, added_at = :added_at, last_played_at = :last_played_at,
             play_count = :play_count, missing = :missing,
             peaks_key = CASE WHEN id = :new_id THEN peaks_key END,
             artwork_key = CASE WHEN id = :new_id THEN artwork_key END,
             analysis_failed_key = CASE WHEN id = :new_id THEN analysis_failed_key END
         WHERE id = :id",
        named_params! {
            ":id": id,
            ":new_id": file.id,
            ":path": file.path,
            ":file_size": file.file_size,
            ":file_mtime": file.file_mtime,
            ":title": file.title,
            ":artist": file.artist,
            ":album": file.album,
            ":duration_sec": file.duration_sec,
            ":sample_rate": file.sample_rate,
            ":channels": file.channels,
            ":bitrate_kbps": file.bitrate_kbps,
            ":codec": file.codec,
            ":added_at": history.added_at,
            ":last_played_at": history.last_played_at,
            ":play_count": history.play_count,
            ":missing": file.missing,
        },
    )?;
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
        analysis_failed_key: row.get("analysis_failed_key")?,
        analysis_failed_version: row.get("analysis_failed_version")?,
        artwork_key: row.get("artwork_key")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::folders::{self, ALL_MEDIA, Folder};
    use crate::{folder_entries, test_db};
    use std::path::MAIN_SEPARATOR_STR;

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
            analysis_failed_key: None,
            analysis_failed_version: None,
            artwork_key: None,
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

        assert!(set_missing(&conn, &original.id, true).unwrap());
        assert!(get(&conn, &original.id).unwrap().unwrap().missing);

        upsert(&conn, &original).unwrap();
        assert!(!get(&conn, &original.id).unwrap().unwrap().missing);
    }

    #[test]
    fn a_song_is_marked_missing_and_back_by_its_id() {
        let (_dir, conn) = test_db();
        let original = song("/music/a.mp3", 1024, 1);
        upsert(&conn, &original).unwrap();

        assert!(set_missing(&conn, &original.id, true).unwrap());
        assert!(get(&conn, &original.id).unwrap().unwrap().missing);
        assert!(set_missing(&conn, &original.id, false).unwrap());
        assert!(!get(&conn, &original.id).unwrap().unwrap().missing);
        assert!(!set_missing(&conn, "unknown", true).unwrap());
    }

    fn library(conn: &Connection, paths: &[&str]) {
        let song_ids: Vec<String> = paths
            .iter()
            .map(|path| {
                upsert(conn, &song(path, 1, 1)).unwrap();
                song_id(path, 1, 1)
            })
            .collect();
        let length = folder_entries::count(conn, ALL_MEDIA).unwrap();
        folder_entries::insert(conn, ALL_MEDIA, length, &song_ids).unwrap();
    }

    fn paths(songs: &[Song]) -> Vec<&str> {
        songs.iter().map(|song| song.path.as_str()).collect()
    }

    /// The path as this system writes it: the folder lookups split on its separator.
    fn native(path: &str) -> String {
        path.replace('/', MAIN_SEPARATOR_STR)
    }

    #[test]
    fn get_many_returns_the_library_songs_with_these_ids_in_that_order() {
        let (_dir, conn) = test_db();
        library(&conn, &["/music/a.mp3", "/music/b.mp3", "/music/c.mp3"]);
        upsert(&conn, &song("/music/never-added.mp3", 1, 1)).unwrap();
        let id = |name: &str| song_id(&format!("/music/{name}.mp3"), 1, 1);
        folder_entries::remove_songs(&conn, &[id("b")]).unwrap();

        let found = get_many(
            &conn,
            &[
                id("c"),
                "unknown".to_owned(),
                id("b"),
                id("never-added"),
                id("a"),
            ],
        )
        .unwrap();

        assert_eq!(paths(&found), ["/music/c.mp3", "/music/a.mp3"]);
        assert_eq!(get_many(&conn, &[]).unwrap(), []);
    }

    #[test]
    fn library_at_finds_only_the_song_of_the_library_with_exactly_that_path() {
        let (_dir, conn) = test_db();
        for path in ["/m/pop/a.mp3", "/m/pop/removed.mp3"] {
            upsert(&conn, &song(path, 1, 1)).unwrap();
        }
        let in_library = song_id("/m/pop/a.mp3", 1, 1);
        folder_entries::insert(&conn, ALL_MEDIA, 0, &[&in_library]).unwrap();

        let id_at = |path| library_at(&conn, path).unwrap().map(|song| song.id);

        assert_eq!(id_at("/m/pop/a.mp3"), Some(in_library));
        for path in ["/m/pop/removed.mp3", "/m/pop", "/m/pop/a", ""] {
            assert_eq!(id_at(path), None, "{path}");
        }
    }

    #[test]
    fn the_library_is_listed_in_path_order_in_pages_that_leave_out_removed_songs() {
        let (_dir, conn) = test_db();
        library(&conn, &["/m/c.mp3", "/m/a.mp3", "/m/d.mp3", "/m/b.mp3"]);
        upsert(&conn, &song("/m/never-added.mp3", 1, 1)).unwrap();
        folder_entries::remove_songs(&conn, &[song_id("/m/d.mp3", 1, 1)]).unwrap();

        let first = library_after(&conn, None, 2).unwrap();
        let second = library_after(&conn, Some("/m/b.mp3"), 2).unwrap();
        let last = library_after(&conn, Some("/m/c.mp3"), 2).unwrap();

        assert_eq!(paths(&first), ["/m/a.mp3", "/m/b.mp3"]);
        assert_eq!(paths(&second), ["/m/c.mp3"]);
        assert_eq!(last, []);
    }

    #[test]
    fn the_songs_to_analyse_are_those_of_the_library_that_say_they_need_it() {
        let (_dir, conn) = test_db();
        let id = |name: &str| song_id(&format!("/m/{name}.mp3"), 1, 1);
        library(
            &conn,
            &[
                "/m/changed.mp3",
                "/m/done.mp3",
                "/m/failed-before-the-update.mp3",
                "/m/failed.mp3",
                "/m/forgotten.mp3",
                "/m/missing.mp3",
                "/m/new.mp3",
                "/m/removed.mp3",
                "/m/stops-early-before-the-update.mp3",
                "/m/stops-early.mp3",
            ],
        );
        upsert(&conn, &song("/m/never-added.mp3", 1, 1)).unwrap();
        for name in ["changed", "done", "forgotten"] {
            set_analysis(&conn, &id(name), &ANALYSIS, 5_000).unwrap();
        }
        set_file(&conn, &id("changed"), &song("/m/changed.mp3", 1, 2)).unwrap();
        forget_cached(&conn, &id("forgotten")).unwrap();
        set_analysis_failed(&conn, &id("failed")).unwrap();
        fail_in_another_version(&conn, &id("failed-before-the-update"));
        set_analysis(&conn, &id("stops-early-before-the-update"), &OF_A_PART, 1).unwrap();
        as_if_in_another_version(&conn, &id("stops-early-before-the-update"));
        set_analysis(&conn, &id("stops-early"), &OF_A_PART, 1).unwrap();
        set_missing(&conn, &id("missing"), true).unwrap();
        folder_entries::remove_songs(&conn, &[id("removed")]).unwrap();

        let first = library_to_analyze(&conn, None, 2).unwrap();
        let second = library_to_analyze(&conn, Some("/m/forgotten.mp3"), 2).unwrap();

        assert_eq!(
            paths(&first),
            ["/m/changed.mp3", "/m/failed-before-the-update.mp3"]
        );
        assert_eq!(
            paths(&second),
            ["/m/new.mp3", "/m/stops-early-before-the-update.mp3"]
        );
        let needing: Vec<Song> = library_after(&conn, None, 100)
            .unwrap()
            .into_iter()
            .filter(|song| song.needs_analysis() && !song.missing)
            .collect();
        assert_eq!(library_to_analyze(&conn, None, 100).unwrap(), needing);
    }

    #[test]
    fn what_the_cache_has_is_known_until_it_is_forgotten() {
        let (_dir, conn) = test_db();
        library(
            &conn,
            &["/m/a.mp3", "/m/b.mp3", "/m/c.mp3", "/m/removed.mp3"],
        );
        let id = |name: &str| song_id(&format!("/m/{name}.mp3"), 1, 1);
        let without_cover = SongAnalysis {
            has_cover_art: false,
            ..ANALYSIS
        };
        set_analysis(&conn, &id("a"), &ANALYSIS, 5_000).unwrap();
        set_analysis(&conn, &id("b"), &without_cover, 5_000).unwrap();
        folder_entries::remove_songs(&conn, &[id("removed")]).unwrap();
        let cached = || {
            let mut songs = Vec::new();
            for_each_cached(&conn, |id, parts| {
                songs.push((id, parts.peaks, parts.cover_art));
            })
            .unwrap();
            songs.sort();
            songs
        };
        let expected = |a: (bool, bool)| {
            let mut songs = vec![
                (id("a"), a.0, a.1),
                (id("b"), true, false),
                (id("c"), false, false),
            ];
            songs.sort();
            songs
        };
        assert_eq!(cached(), expected((true, true)));

        forget_cached(&conn, &id("a")).unwrap();

        assert_eq!(cached(), expected((false, false)));
        assert!(get(&conn, &id("a")).unwrap().unwrap().needs_analysis());
        assert_eq!(get_analysis(&conn, &id("a")).unwrap(), None);
        assert!(is_in_library(&conn, &id("a")).unwrap());
        assert!(!is_in_library(&conn, &id("removed")).unwrap());
        assert!(!is_in_library(&conn, "unknown").unwrap());
    }

    #[test]
    fn the_library_songs_directly_in_a_folder_on_disk_are_listed() {
        let (_dir, conn) = test_db();
        library(
            &conn,
            &[
                &native("/m/pop/a.mp3"),
                &native("/m/pop/b.mp3"),
                &native("/m/pop/live/c.mp3"),
                &native("/m/pop2/d.mp3"),
                &native("/m/pop.mp3"),
                &native("/m/rock/e.mp3"),
            ],
        );
        upsert(&conn, &song(&native("/m/pop/never-added.mp3"), 1, 1)).unwrap();

        let found = library_in_directory(&conn, &native("/m/pop")).unwrap();

        assert_eq!(
            paths(&found),
            [native("/m/pop/a.mp3"), native("/m/pop/b.mp3")]
        );
    }

    #[test]
    fn the_library_songs_under_a_root_are_listed_by_whole_folder_names() {
        let (_dir, conn) = test_db();
        library(
            &conn,
            &[
                &native("/m/pop/a.mp3"),
                &native("/m/pop/live/b.mp3"),
                &native("/m/pop2/c.mp3"),
                &native("/m/pop.mp3"),
                &native("/m/pop/%/d.mp3"),
            ],
        );

        let under = library_under(&conn, &native("/m/pop")).unwrap();
        let everything = library_under(&conn, &native("/")).unwrap();
        let one_file = library_under(&conn, &native("/m/pop.mp3")).unwrap();

        assert_eq!(
            paths(&under),
            [
                native("/m/pop/%/d.mp3"),
                native("/m/pop/a.mp3"),
                native("/m/pop/live/b.mp3")
            ]
        );
        assert_eq!(everything.len(), 5);
        assert_eq!(paths(&one_file), [native("/m/pop.mp3")]);
    }

    fn entry_song_ids(conn: &Connection, folder_id: &str) -> Vec<String> {
        conn.prepare("SELECT song_id FROM folder_entries WHERE folder_id = ?1 ORDER BY position")
            .unwrap()
            .query_map([folder_id], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    fn add_folder(conn: &Connection, id: &str) {
        folders::create(
            conn,
            &Folder {
                id: id.to_owned(),
                parent_id: None,
                name: id.to_owned(),
                created_at: 0,
            },
        )
        .unwrap();
    }

    #[test]
    fn a_song_whose_file_moved_keeps_its_places_and_its_play_count() {
        let (_dir, conn) = test_db();
        library(&conn, &["/old/a.mp3", "/old/b.mp3"]);
        add_folder(&conn, "pop");
        let moved = song_id("/old/a.mp3", 1, 1);
        let entries = folder_entries::insert(&conn, "pop", 0, &[moved.as_str()]).unwrap();
        conn.execute("UPDATE songs SET play_count = 4, added_at = 7", [])
            .unwrap();
        let new_file = Song {
            title: Some("New tags".to_owned()),
            ..song("/new/a.mp3", 5, 6)
        };

        let outcome = set_file(&conn, &moved, &new_file).unwrap();

        assert_eq!(outcome, FileSet::Set);
        assert_eq!(get(&conn, &moved).unwrap(), None);
        let found = get(&conn, &new_file.id).unwrap().unwrap();
        assert_eq!(found.path, "/new/a.mp3");
        assert_eq!((found.file_size, found.file_mtime), (5, 6));
        assert_eq!(found.title.as_deref(), Some("New tags"));
        assert_eq!((found.play_count, found.added_at), (4, 7));
        assert_eq!(
            entry_song_ids(&conn, ALL_MEDIA),
            [new_file.id.as_str(), &song_id("/old/b.mp3", 1, 1)]
        );
        assert_eq!(entry_song_ids(&conn, "pop"), [new_file.id.as_str()]);
        let kept = folder_entries::list(&conn, "pop", 0, 10).unwrap();
        assert_eq!(kept[0].id, entries[0]);
    }

    #[test]
    fn a_file_that_comes_back_is_no_longer_missing() {
        let (_dir, conn) = test_db();
        library(&conn, &["/m/a.mp3"]);
        let id = song_id("/m/a.mp3", 1, 1);
        set_missing(&conn, &id, true).unwrap();

        set_file(&conn, &id, &song("/m/a.mp3", 2, 2)).unwrap();

        assert!(
            !get(&conn, &song_id("/m/a.mp3", 2, 2))
                .unwrap()
                .unwrap()
                .missing
        );
    }

    #[test]
    fn setting_the_file_of_a_song_that_is_gone_does_nothing() {
        let (_dir, conn) = test_db();

        let outcome = set_file(&conn, "unknown", &song("/m/a.mp3", 1, 1)).unwrap();

        assert_eq!(outcome, FileSet::UnknownSong);
        assert_eq!(get_by_path(&conn, "/m/a.mp3").unwrap(), None);
    }

    #[test]
    fn two_songs_that_end_up_at_one_file_become_one_with_all_places_and_added_up_play_counts() {
        let (_dir, conn) = test_db();
        library(&conn, &["/old/a.mp3", "/m/x.mp3", "/new/a.mp3", "/m/y.mp3"]);
        add_folder(&conn, "pop");
        add_folder(&conn, "rock");
        let old = song_id("/old/a.mp3", 1, 1);
        let new = song_id("/new/a.mp3", 1, 1);
        folder_entries::insert(&conn, "pop", 0, &[old.as_str(), new.as_str()]).unwrap();
        folder_entries::insert(&conn, "rock", 0, &[new.as_str()]).unwrap();
        conn.execute(
            "UPDATE songs SET play_count = 3, last_played_at = 50, added_at = 20
             WHERE id = ?1",
            [&old],
        )
        .unwrap();
        conn.execute(
            "UPDATE songs SET play_count = 4, last_played_at = 90, added_at = 10
             WHERE id = ?1",
            [&new],
        )
        .unwrap();
        let file = Song {
            title: Some("Fresh".to_owned()),
            ..song("/new/a.mp3", 9, 9)
        };

        let outcome = set_file(&conn, &old, &file).unwrap();

        assert_eq!(outcome, FileSet::Merged);
        assert_eq!(get(&conn, &old).unwrap(), None);
        assert_eq!(get(&conn, &new).unwrap(), None);
        let merged = get(&conn, &file.id).unwrap().unwrap();
        assert_eq!(merged.path, "/new/a.mp3");
        assert_eq!(merged.title.as_deref(), Some("Fresh"));
        assert_eq!(
            (merged.play_count, merged.last_played_at, merged.added_at),
            (7, Some(90), 10)
        );
        // The merged item keeps the place the moved one had in All media.
        let merged_id = merged.id.as_str();
        assert_eq!(
            entry_song_ids(&conn, ALL_MEDIA),
            [
                merged_id,
                &song_id("/m/x.mp3", 1, 1),
                &song_id("/m/y.mp3", 1, 1)
            ]
        );
        assert_eq!(entry_song_ids(&conn, "pop"), [merged_id, merged_id]);
        assert_eq!(entry_song_ids(&conn, "rock"), [merged_id]);
        let positions: Vec<i64> = folder_entries::list(&conn, ALL_MEDIA, 0, 10)
            .unwrap()
            .iter()
            .map(|entry| entry.position)
            .collect();
        assert_eq!(positions, [0, 1, 2]);
    }

    #[test]
    fn a_song_merges_with_a_removed_song_at_the_new_file_and_adds_up_its_play_count() {
        let (_dir, conn) = test_db();
        library(&conn, &["/old/a.mp3", "/new/a.mp3"]);
        let old = song_id("/old/a.mp3", 1, 1);
        let removed = song_id("/new/a.mp3", 1, 1);
        folder_entries::remove_songs(&conn, &[removed.as_str()]).unwrap();
        conn.execute("UPDATE songs SET play_count = 2", []).unwrap();

        let outcome = set_file(&conn, &old, &song("/new/a.mp3", 1, 1)).unwrap();

        assert_eq!(outcome, FileSet::Merged);
        let merged = get(&conn, &removed).unwrap().unwrap();
        assert_eq!(merged.play_count, 4);
        assert_eq!(entry_song_ids(&conn, ALL_MEDIA), [removed.as_str()]);
        assert_eq!(get_by_path(&conn, "/old/a.mp3").unwrap(), None);
    }

    const ANALYSIS: SongAnalysis = SongAnalysis {
        duration_sec: Some(182.25),
        loudness_lufs: Some(-13.25),
        true_peak_dbtp: Some(0.5),
        cue_in_ms: 480,
        cue_out_ms: 181_020,
        has_cover_art: true,
        stops_early: false,
    };

    const OF_A_PART: SongAnalysis = SongAnalysis {
        stops_early: true,
        ..ANALYSIS
    };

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

        assert!(set_analysis(&conn, &original.id, &ANALYSIS, 5_000).unwrap());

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

    type Change = fn(&Connection, &Song, &Song) -> Result<(), Error>;
    const CHANGES: [Change; 2] = [
        |conn, _, file| upsert(conn, file),
        |conn, song, file| set_file(conn, &song.id, file).map(drop),
    ];

    /// The cache can have lost the files of the old id by then.
    #[test]
    fn a_file_that_is_put_back_after_a_change_needs_analysis_again() {
        for change in CHANGES {
            let (_dir, conn) = test_db();
            let original = song("/music/a.mp3", 1024, 1);
            upsert(&conn, &original).unwrap();
            set_analysis(&conn, &original.id, &ANALYSIS, 5_000).unwrap();
            let changed = song("/music/a.mp3", 1024, 2);

            change(&conn, &original, &changed).unwrap();
            set_analysis_failed(&conn, &changed.id).unwrap();
            change(&conn, &changed, &original).unwrap();

            let put_back = get(&conn, &original.id).unwrap().unwrap();
            assert!(put_back.needs_analysis());
            assert_eq!(put_back.artwork_key, None);
        }
    }

    #[test]
    fn a_file_with_the_same_id_keeps_its_analysis() {
        for change in CHANGES {
            let (_dir, conn) = test_db();
            let original = song("/music/a.mp3", 1024, 1);
            upsert(&conn, &original).unwrap();
            set_analysis(&conn, &original.id, &ANALYSIS, 5_000).unwrap();

            change(&conn, &original, &original).unwrap();

            let kept = get(&conn, &original.id).unwrap().unwrap();
            assert!(!kept.needs_analysis());
            assert_eq!(kept.artwork_key, Some(original.id));
        }
    }

    #[test]
    fn what_the_analysis_measured_is_kept_with_the_song() {
        let (_dir, conn) = test_db();
        let silent = SongAnalysis {
            duration_sec: Some(3.0),
            loudness_lufs: None,
            true_peak_dbtp: None,
            cue_in_ms: 0,
            cue_out_ms: 3_000,
            has_cover_art: false,
            stops_early: false,
        };
        for (path, analysis) in [("/music/a.mp3", ANALYSIS), ("/music/silent.mp3", silent)] {
            let song = song(path, 1024, 1);
            upsert(&conn, &song).unwrap();
            assert_eq!(get_analysis(&conn, &song.id).unwrap(), None);

            set_analysis(&conn, &song.id, &analysis, 5_000).unwrap();

            assert_eq!(get_analysis(&conn, &song.id).unwrap(), Some(analysis));
        }
    }

    #[test]
    fn the_duration_that_the_analysis_measured_is_that_of_the_song() {
        let (_dir, conn) = test_db();
        for (path, read) in [("/music/a.aac", None), ("/music/b.mp3", Some(80.5))] {
            let song = Song {
                duration_sec: read,
                ..song(path, 1024, 1)
            };
            upsert(&conn, &song).unwrap();

            set_analysis(&conn, &song.id, &ANALYSIS, 5_000).unwrap();

            let duration = get(&conn, &song.id).unwrap().unwrap().duration_sec;
            assert_eq!(duration, ANALYSIS.duration_sec, "{path}");
        }
    }

    #[test]
    fn the_artwork_key_is_the_song_id_when_the_cache_has_a_cover_of_the_file_as_it_is_now() {
        let (_dir, conn) = test_db();
        let artwork_key = |id: &str| get(&conn, id).unwrap().unwrap().artwork_key;
        let original = song("/music/a.mp3", 1024, 1);
        upsert(&conn, &original).unwrap();
        assert_eq!(artwork_key(&original.id), None);

        set_analysis(&conn, &original.id, &ANALYSIS, 5_000).unwrap();
        assert_eq!(artwork_key(&original.id), Some(original.id.clone()));

        // The file changes, and the new one has no cover.
        let changed = song("/music/a.mp3", 1024, 2);
        upsert(&conn, &changed).unwrap();
        assert_ne!(artwork_key(&changed.id), Some(changed.id.clone()));
        let without_cover = SongAnalysis {
            has_cover_art: false,
            ..ANALYSIS
        };
        set_analysis(&conn, &changed.id, &without_cover, 6_000).unwrap();
        assert_eq!(artwork_key(&changed.id), None);
    }

    #[test]
    fn the_analysis_of_a_file_is_not_that_of_the_file_after_a_change() {
        let (_dir, conn) = test_db();
        let original = song("/music/a.mp3", 1024, 1);
        upsert(&conn, &original).unwrap();
        set_analysis(&conn, &original.id, &ANALYSIS, 5_000).unwrap();

        let changed = song("/music/a.mp3", 1024, 2);
        upsert(&conn, &changed).unwrap();

        assert_eq!(get_analysis(&conn, &original.id).unwrap(), None);
        assert_eq!(get_analysis(&conn, &changed.id).unwrap(), None);
    }

    #[test]
    fn an_analysis_of_a_song_that_has_changed_since_is_dropped() {
        let (_dir, conn) = test_db();
        let original = song("/music/a.mp3", 1024, 1);
        upsert(&conn, &original).unwrap();
        let changed = song("/music/a.mp3", 1024, 2);
        upsert(&conn, &changed).unwrap();

        assert!(!set_analysis(&conn, &original.id, &ANALYSIS, 5_000).unwrap());

        assert!(get(&conn, &changed.id).unwrap().unwrap().needs_analysis());
    }

    #[test]
    fn needs_analysis_goes_by_the_failed_key_of_the_file_as_it_is_now() {
        let new = song("/music/a.mp3", 1024, 1);
        let failed = Song {
            analysis_failed_key: Some(new.id.clone()),
            analysis_failed_version: Some(APP_VERSION.to_owned()),
            ..new.clone()
        };
        let failed_before_a_change = Song {
            analysis_failed_key: Some(song_id("/music/a.mp3", 1024, 0)),
            ..failed.clone()
        };

        assert!(!failed.needs_analysis());
        assert!(failed_before_a_change.needs_analysis());
    }

    #[test]
    fn a_song_that_failed_to_decode_needs_no_analysis_until_its_file_changes() {
        let (_dir, conn) = test_db();
        let original = song("/music/a.mp3", 1024, 1);
        upsert(&conn, &original).unwrap();

        assert!(set_analysis_failed(&conn, &original.id).unwrap());

        let failed = get(&conn, &original.id).unwrap().unwrap();
        assert_eq!(
            failed.analysis_failed_key.as_deref(),
            Some(original.id.as_str())
        );
        assert!(!failed.needs_analysis());

        for changed in [song("/music/a.mp3", 2048, 1), song("/music/a.mp3", 2048, 2)] {
            upsert(&conn, &changed).unwrap();
            assert!(get(&conn, &changed.id).unwrap().unwrap().needs_analysis());
        }
    }

    #[test]
    fn the_failed_mark_survives_reopening_and_a_check_of_the_unchanged_file() {
        let (dir, conn) = test_db();
        let original = song("/music/a.mp3", 1024, 1);
        upsert(&conn, &original).unwrap();
        set_analysis_failed(&conn, &original.id).unwrap();
        drop(conn);

        let conn = crate::open(&dir.path().join("streamline.db")).unwrap();
        upsert(&conn, &original).unwrap();

        assert!(!get(&conn, &original.id).unwrap().unwrap().needs_analysis());
    }

    /// As if the version of the app before this one found out that it can't decode the song.
    fn fail_in_another_version(conn: &Connection, id: &str) {
        set_analysis_failed(conn, id).unwrap();
        as_if_in_another_version(conn, id);
    }

    fn as_if_in_another_version(conn: &Connection, id: &str) {
        conn.execute(
            "UPDATE songs SET analysis_failed_version = '0.0.0' WHERE id = ?1",
            [id],
        )
        .unwrap();
    }

    #[test]
    fn a_song_that_failed_to_decode_is_analysed_once_more_by_another_version_of_the_app() {
        let (_dir, conn) = test_db();
        let song = song("/music/a.mp3", 1024, 1);
        upsert(&conn, &song).unwrap();
        let stored = || get(&conn, &song.id).unwrap().unwrap();

        fail_in_another_version(&conn, &song.id);

        // It keeps the mark until this version knows better.
        assert!(stored().needs_analysis() && stored().is_unplayable());
        set_analysis_failed(&conn, &song.id).unwrap();
        assert!(!stored().needs_analysis() && stored().is_unplayable());

        fail_in_another_version(&conn, &song.id);
        set_analysis(&conn, &song.id, &ANALYSIS, 5_000).unwrap();
        assert!(!stored().needs_analysis() && !stored().is_unplayable());
    }

    #[test]
    fn a_song_is_unplayable_once_its_file_failed_to_decode_and_until_the_file_changes() {
        for change in CHANGES {
            let (_dir, conn) = test_db();
            let damaged = song("/music/a.mp3", 1024, 1);
            let repaired = song("/music/a.mp3", 1024, 2);
            let is_unplayable =
                |song: &Song| get(&conn, &song.id).unwrap().unwrap().is_unplayable();
            upsert(&conn, &damaged).unwrap();
            assert!(!is_unplayable(&damaged), "it was not analysed yet");

            set_analysis_failed(&conn, &damaged.id).unwrap();
            assert!(is_unplayable(&damaged));

            change(&conn, &damaged, &repaired).unwrap();
            assert!(!is_unplayable(&repaired), "nobody looked at the new file");
            set_analysis_failed(&conn, &repaired.id).unwrap();
            assert!(is_unplayable(&repaired), "the new file is damaged too");
        }
    }

    #[test]
    fn a_song_of_which_a_part_plays_is_unplayable_and_stops_early() {
        let (_dir, conn) = test_db();
        let song = song("/music/a.mp3", 1024, 1);
        upsert(&conn, &song).unwrap();
        let marks = || {
            let stored = get(&conn, &song.id).unwrap().unwrap();
            assert!(!stored.needs_analysis());
            (stored.is_unplayable(), stored.stops_early())
        };

        set_analysis(&conn, &song.id, &OF_A_PART, 5_000).unwrap();
        assert_eq!(marks(), (true, true));
        assert_eq!(get_analysis(&conn, &song.id).unwrap(), Some(OF_A_PART));

        set_analysis_failed(&conn, &song.id).unwrap();
        assert_eq!(marks(), (true, false), "nothing of it plays any more");
        assert_eq!(get_analysis(&conn, &song.id).unwrap(), None);

        set_analysis(&conn, &song.id, &OF_A_PART, 5_000).unwrap();
        set_analysis(&conn, &song.id, &ANALYSIS, 5_000).unwrap();
        assert_eq!(marks(), (false, false));

        set_analysis(&conn, &song.id, &OF_A_PART, 5_000).unwrap();
        set_missing(&conn, &song.id, true).unwrap();
        assert_eq!(marks(), (false, false), "its file is missing");
    }

    #[test]
    fn a_song_that_stops_early_is_analysed_once_more_by_another_version_of_the_app() {
        let (_dir, conn) = test_db();
        let song = song("/music/a.mp3", 1024, 1);
        upsert(&conn, &song).unwrap();
        set_analysis(&conn, &song.id, &OF_A_PART, 5_000).unwrap();

        as_if_in_another_version(&conn, &song.id);

        let stored = get(&conn, &song.id).unwrap().unwrap();
        assert!(stored.needs_analysis() && stored.stops_early());
    }

    /// Without its peaks it would look like a song that doesn't play at all.
    #[test]
    fn a_song_that_stops_early_loses_the_mark_with_its_peaks_and_needs_analysis() {
        let (_dir, conn) = test_db();
        let song = song("/music/a.mp3", 1024, 1);
        upsert(&conn, &song).unwrap();
        set_analysis(&conn, &song.id, &OF_A_PART, 5_000).unwrap();

        forget_cached(&conn, &song.id).unwrap();

        let stored = get(&conn, &song.id).unwrap().unwrap();
        assert!(stored.needs_analysis() && !stored.is_unplayable());
        set_analysis_failed(&conn, &song.id).unwrap();
        forget_cached(&conn, &song.id).unwrap();
        let stored = get(&conn, &song.id).unwrap().unwrap();
        assert!(!stored.needs_analysis() && stored.is_unplayable());
    }

    #[test]
    fn a_song_that_stops_early_is_looked_at_again_when_its_file_is_put_back_after_a_change() {
        for change in CHANGES {
            let (_dir, conn) = test_db();
            let damaged = song("/music/a.mp3", 1024, 1);
            let other = song("/music/a.mp3", 1024, 2);
            upsert(&conn, &damaged).unwrap();
            set_analysis(&conn, &damaged.id, &OF_A_PART, 5_000).unwrap();

            change(&conn, &damaged, &other).unwrap();
            change(&conn, &other, &damaged).unwrap();

            let put_back = get(&conn, &damaged.id).unwrap().unwrap();
            assert!(put_back.needs_analysis() && !put_back.is_unplayable());
        }
    }

    #[test]
    fn a_missing_song_is_not_unplayable_until_its_file_is_back() {
        let (_dir, conn) = test_db();
        let song = song("/music/a.mp3", 1024, 1);
        upsert(&conn, &song).unwrap();
        set_analysis_failed(&conn, &song.id).unwrap();

        for missing in [true, false] {
            set_missing(&conn, &song.id, missing).unwrap();

            let stored = get(&conn, &song.id).unwrap().unwrap();
            assert_eq!(stored.is_unplayable(), !missing);
        }
    }

    #[test]
    fn a_failed_mark_for_a_song_that_has_changed_since_is_dropped() {
        let (_dir, conn) = test_db();
        let original = song("/music/a.mp3", 1024, 1);
        upsert(&conn, &original).unwrap();
        let changed = song("/music/a.mp3", 1024, 2);
        upsert(&conn, &changed).unwrap();

        assert!(!set_analysis_failed(&conn, &original.id).unwrap());

        let row = get(&conn, &changed.id).unwrap().unwrap();
        assert_eq!(row.analysis_failed_key, None);
        assert!(row.needs_analysis());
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
