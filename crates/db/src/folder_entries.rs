//! The `folder_entries` table: the items in each folder, in the user's order.
//!
//! An entry refers to a song, so a song can be in many folders, and in a folder more than
//! once, except in `all-media` ([`ALL_MEDIA`](crate::folders::ALL_MEDIA)), which holds each
//! song once. A song is in the library when it has an entry in `all-media`. Positions run from
//! 0 without gaps, so a page of a list is a range lookup. Every function that writes keeps
//! them that way, so run them inside a transaction, as the writer does.

use std::collections::BTreeSet;

use rusqlite::{Connection, Row, params};

use crate::Error;

/// A row of the `folder_entries` table. The id is never used again after the entry is gone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub id: i64,
    pub song_id: String,
    pub position: i64,
}

/// How many entries the folder has.
pub fn count(conn: &Connection, folder_id: &str) -> Result<i64, Error> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM folder_entries WHERE folder_id = ?1",
        [folder_id],
        |row| row.get(0),
    )?)
}

/// The entries at positions `offset` up to `offset + limit` of the folder, in order. A page
/// past the end is shorter or empty.
pub fn list(
    conn: &Connection,
    folder_id: &str,
    offset: u32,
    limit: u32,
) -> Result<Vec<Entry>, Error> {
    let entries = conn
        .prepare(
            "SELECT * FROM folder_entries
             WHERE folder_id = ?1 AND position >= ?2 AND position < ?2 + ?3
             ORDER BY position",
        )?
        .query_map(params![folder_id, offset, limit], from_row)?
        .collect::<Result<_, _>>()?;
    Ok(entries)
}

/// Adds an entry for each song at `position` of the folder, in the order given, and returns
/// their ids. The entries from `position` on move down. `position` is from 0 to the number of
/// entries, which is the bottom; any other position is refused with
/// [`Error::PositionOutOfRange`]. `all-media` refuses a song that it already holds.
pub fn insert(
    conn: &Connection,
    folder_id: &str,
    position: i64,
    song_ids: &[impl AsRef<str>],
) -> Result<Vec<i64>, Error> {
    let length = count(conn, folder_id)?;
    if position < 0 || position > length {
        return Err(Error::PositionOutOfRange { position, length });
    }
    if song_ids.is_empty() {
        return Ok(Vec::new());
    }
    conn.execute(
        "UPDATE folder_entries SET position = position + ?3
         WHERE folder_id = ?1 AND position >= ?2",
        params![folder_id, position, song_ids.len() as i64],
    )?;
    let mut insert = conn
        .prepare("INSERT INTO folder_entries (folder_id, song_id, position) VALUES (?1, ?2, ?3)")?;
    let mut ids = Vec::with_capacity(song_ids.len());
    for (index, song_id) in song_ids.iter().enumerate() {
        insert.execute(params![
            folder_id,
            song_id.as_ref(),
            position + index as i64
        ])?;
        ids.push(conn.last_insert_rowid());
    }
    Ok(ids)
}

/// Moves the entries with these ids to `position` of the same folder, and returns how many
/// were moved. `position` is a line in the list as it is before the move, from 0 (the top) to
/// the number of entries (the bottom). The moved entries keep their order among themselves,
/// whatever the order of `entry_ids`, and the others keep theirs. The entries keep their ids.
/// An id that is not an entry of this folder is skipped. A position outside the list is
/// refused with [`Error::PositionOutOfRange`]. To move entries to another folder, remove them
/// and insert their songs there.
pub fn move_to(
    conn: &Connection,
    folder_id: &str,
    entry_ids: &[i64],
    position: i64,
) -> Result<usize, Error> {
    let length = count(conn, folder_id)?;
    if position < 0 || position > length {
        return Err(Error::PositionOutOfRange { position, length });
    }
    let entry_ids_json = format!(
        "[{}]",
        entry_ids
            .iter()
            .map(i64::to_string)
            .collect::<Vec<_>>()
            .join(",")
    );
    // The unary plus keeps SQLite from scanning the whole folder: it looks the ids up instead.
    let (moved, first, last): (i64, Option<i64>, Option<i64>) = conn.query_row(
        "SELECT COUNT(*), MIN(position), MAX(position) FROM folder_entries
         WHERE id IN (SELECT value FROM json_each(?2)) AND +folder_id = ?1",
        params![folder_id, entry_ids_json],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    if let (Some(first), Some(last)) = (first, last) {
        // Only the entries between the moved ones and the line change place.
        let top = position.min(first);
        let bottom = (position - 1).max(last);
        // The moved entries sort between the entries above the line and those below it.
        conn.execute(
            "UPDATE folder_entries SET position = ranked.new_position
             FROM (
                 SELECT id, ROW_NUMBER() OVER (
                     ORDER BY
                         CASE WHEN id IN (SELECT value FROM json_each(?2)) THEN ?3 - 0.5
                              ELSE position END,
                         position
                 ) - 1 + ?4 AS new_position
                 FROM folder_entries
                 WHERE folder_id = ?1 AND position BETWEEN ?4 AND ?5
             ) AS ranked
             WHERE folder_entries.id = ranked.id AND folder_entries.position != ranked.new_position",
            params![folder_id, entry_ids_json, position, top, bottom],
        )?;
    }
    Ok(moved as usize)
}

/// Removes the entries with these ids from the folder, and returns how many were removed. An
/// id that is not an entry of this folder is skipped. The songs stay, and so do their entries
/// in other folders: use [`remove_songs`] to take a song out of the library.
pub fn remove(conn: &Connection, folder_id: &str, entry_ids: &[i64]) -> Result<usize, Error> {
    let mut delete = conn.prepare("DELETE FROM folder_entries WHERE id = ?1 AND folder_id = ?2")?;
    let mut removed = 0;
    for entry_id in entry_ids {
        removed += delete.execute(params![entry_id, folder_id])?;
    }
    if removed > 0 {
        renumber(conn, folder_id)?;
    }
    Ok(removed)
}

/// Removes the songs from the library: all their entries, in every folder. Returns how many
/// entries were removed. The `songs` rows stay, with their play counts.
pub fn remove_songs(conn: &Connection, song_ids: &[impl AsRef<str>]) -> Result<usize, Error> {
    let mut folders_of =
        conn.prepare("SELECT DISTINCT folder_id FROM folder_entries WHERE song_id = ?1")?;
    let mut delete = conn.prepare("DELETE FROM folder_entries WHERE song_id = ?1")?;
    let mut changed_folders = BTreeSet::new();
    let mut removed = 0;
    for song_id in song_ids {
        for folder_id in folders_of.query_map([song_id.as_ref()], |row| row.get::<_, String>(0))? {
            changed_folders.insert(folder_id?);
        }
        removed += delete.execute([song_id.as_ref()])?;
    }
    for folder_id in changed_folders {
        renumber(conn, &folder_id)?;
    }
    Ok(removed)
}

/// Closes the gaps in the folder's positions, and only writes the entries that move.
fn renumber(conn: &Connection, folder_id: &str) -> Result<(), Error> {
    conn.execute(
        "UPDATE folder_entries SET position = ranked.new_position
         FROM (
             SELECT id, ROW_NUMBER() OVER (ORDER BY position) - 1 AS new_position
             FROM folder_entries WHERE folder_id = ?1
         ) AS ranked
         WHERE folder_entries.id = ranked.id AND folder_entries.position != ranked.new_position",
        [folder_id],
    )?;
    Ok(())
}

fn from_row(row: &Row<'_>) -> rusqlite::Result<Entry> {
    Ok(Entry {
        id: row.get("id")?,
        song_id: row.get("song_id")?,
        position: row.get("position")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::folders::{self, ALL_MEDIA, Folder};
    use crate::songs::{self, Song, song_id};
    use crate::{Writer, open, test_db};

    fn add_song(conn: &Connection, id: &str) {
        conn.execute(
            "INSERT INTO songs (id, path, file_size, file_mtime, added_at)
             VALUES (?1, '/music/' || ?1 || '.mp3', 1, 1, 0)",
            [id],
        )
        .unwrap();
    }

    fn add_songs(conn: &Connection, ids: &[&str]) {
        for id in ids {
            add_song(conn, id);
        }
    }

    fn add_folder(conn: &Connection, id: &str) {
        folders::create(
            conn,
            &Folder {
                id: id.to_string(),
                parent_id: None,
                name: id.to_string(),
                created_at: 0,
            },
        )
        .unwrap();
    }

    fn songs_of(conn: &Connection, folder_id: &str) -> Vec<String> {
        conn.prepare("SELECT song_id FROM folder_entries WHERE folder_id = ?1 ORDER BY position")
            .unwrap()
            .query_map([folder_id], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    fn assert_no_gaps(conn: &Connection, folder_id: &str) {
        let (count, lowest, highest, distinct): (i64, Option<i64>, Option<i64>, i64) = conn
            .query_row(
                "SELECT COUNT(*), MIN(position), MAX(position), COUNT(DISTINCT position)
                 FROM folder_entries WHERE folder_id = ?1",
                [folder_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
        assert_eq!(distinct, count, "{folder_id} has the same position twice");
        if count > 0 {
            assert_eq!(lowest, Some(0), "{folder_id} does not start at 0");
            assert_eq!(highest, Some(count - 1), "{folder_id} has a gap");
        }
    }

    #[test]
    fn songs_are_added_at_the_bottom_the_middle_and_the_top_without_gaps() {
        let (_dir, conn) = test_db();
        add_songs(&conn, &["a", "b", "c", "d", "e", "f"]);

        insert(&conn, ALL_MEDIA, 0, &["a", "b"]).unwrap();
        assert_eq!(songs_of(&conn, ALL_MEDIA), ["a", "b"]);
        insert(&conn, ALL_MEDIA, 1, &["c"]).unwrap();
        assert_eq!(songs_of(&conn, ALL_MEDIA), ["a", "c", "b"]);
        insert(&conn, ALL_MEDIA, 0, &["d", "e"]).unwrap();
        assert_eq!(songs_of(&conn, ALL_MEDIA), ["d", "e", "a", "c", "b"]);
        insert(&conn, ALL_MEDIA, 5, &["f"]).unwrap();

        assert_eq!(songs_of(&conn, ALL_MEDIA), ["d", "e", "a", "c", "b", "f"]);
        assert_no_gaps(&conn, ALL_MEDIA);
    }

    #[test]
    fn insert_returns_the_new_entry_ids_in_order() {
        let (_dir, conn) = test_db();
        add_songs(&conn, &["a", "b", "c"]);
        insert(&conn, ALL_MEDIA, 0, &["c"]).unwrap();

        let ids = insert(&conn, ALL_MEDIA, 0, &["a", "b"]).unwrap();

        let entries = list(&conn, ALL_MEDIA, 0, 10).unwrap();
        assert_eq!(
            entries
                .iter()
                .map(|entry| entry.id)
                .take(2)
                .collect::<Vec<_>>(),
            ids
        );
        assert_eq!(ids.len(), 2);
        assert!(ids[0] < ids[1]);
    }

    #[test]
    fn inserting_nothing_changes_nothing() {
        let (_dir, conn) = test_db();

        assert_eq!(insert(&conn, ALL_MEDIA, 0, &[] as &[&str]).unwrap(), []);
        assert_eq!(count(&conn, ALL_MEDIA).unwrap(), 0);
    }

    #[test]
    fn a_position_outside_the_list_is_refused_and_changes_nothing() {
        let (_dir, conn) = test_db();
        add_songs(&conn, &["a", "b"]);
        insert(&conn, ALL_MEDIA, 0, &["a"]).unwrap();

        for position in [-1, 2, 100] {
            let refused = insert(&conn, ALL_MEDIA, position, &["b"]);
            assert!(
                matches!(
                    refused,
                    Err(Error::PositionOutOfRange {
                        position: refused_position,
                        length: 1
                    }) if refused_position == position
                ),
                "position {position}"
            );
        }
        assert_eq!(songs_of(&conn, ALL_MEDIA), ["a"]);
    }

    #[test]
    fn a_song_can_be_in_a_folder_more_than_once_but_in_all_media_only_once() {
        let (_dir, conn) = test_db();
        add_songs(&conn, &["a", "b"]);
        add_folder(&conn, "pop");

        insert(&conn, "pop", 0, &["a", "b", "a"]).unwrap();
        insert(&conn, "pop", 1, &["a"]).unwrap();
        insert(&conn, ALL_MEDIA, 0, &["a"]).unwrap();
        let double = insert(&conn, ALL_MEDIA, 1, &["b", "a"]);

        assert_eq!(songs_of(&conn, "pop"), ["a", "a", "b", "a"]);
        assert!(matches!(double, Err(Error::Sqlite(_))));
        assert_no_gaps(&conn, "pop");
    }

    #[test]
    fn a_refused_insert_leaves_the_folder_as_it_was_when_the_writer_runs_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("streamline.db");
        let writer = Writer::spawn(open(&path).unwrap());
        let reader = open(&path).unwrap();
        writer
            .write(|conn| {
                add_songs(conn, &["a", "b", "c"]);
                insert(conn, ALL_MEDIA, 0, &["a", "b"])?;
                Ok(())
            })
            .unwrap()
            .blocking_recv()
            .unwrap()
            .unwrap();

        let result = writer
            .write(|conn| insert(conn, ALL_MEDIA, 0, &["c", "a"]).map(drop))
            .unwrap()
            .blocking_recv()
            .unwrap();

        assert!(result.is_err());
        assert_eq!(songs_of(&reader, ALL_MEDIA), ["a", "b"]);
        assert_no_gaps(&reader, ALL_MEDIA);
    }

    fn entry_ids_of(conn: &Connection, folder_id: &str) -> Vec<i64> {
        list(conn, folder_id, 0, 1_000_000)
            .unwrap()
            .into_iter()
            .map(|entry| entry.id)
            .collect()
    }

    fn position_of(conn: &Connection, entry_id: i64) -> i64 {
        conn.query_row(
            "SELECT position FROM folder_entries WHERE id = ?1",
            [entry_id],
            |row| row.get(0),
        )
        .unwrap()
    }

    fn five_songs(conn: &Connection) -> Vec<i64> {
        add_songs(conn, &["a", "b", "c", "d", "e"]);
        insert(conn, ALL_MEDIA, 0, &["a", "b", "c", "d", "e"]).unwrap()
    }

    #[test]
    fn entries_move_to_the_top_the_middle_and_the_bottom_without_gaps() {
        let cases: [(&[usize], i64, &[&str]); 8] = [
            (&[4], 0, &["e", "a", "b", "c", "d"]),
            (&[0], 3, &["b", "c", "a", "d", "e"]),
            (&[0], 5, &["b", "c", "d", "e", "a"]),
            (&[3], 1, &["a", "d", "b", "c", "e"]),
            (&[1, 3], 0, &["b", "d", "a", "c", "e"]),
            (&[1, 3], 5, &["a", "c", "e", "b", "d"]),
            (&[0, 4], 2, &["b", "a", "e", "c", "d"]),
            (&[0, 1, 2, 3, 4], 2, &["a", "b", "c", "d", "e"]),
        ];
        for (moved, position, expected) in cases {
            let (_dir, conn) = test_db();
            let ids = five_songs(&conn);
            let moved_ids: Vec<i64> = moved.iter().map(|index| ids[*index]).collect();

            let count = move_to(&conn, ALL_MEDIA, &moved_ids, position).unwrap();

            assert_eq!(count, moved.len(), "{moved:?} to {position}");
            assert_eq!(
                songs_of(&conn, ALL_MEDIA),
                expected,
                "{moved:?} to {position}"
            );
            assert_no_gaps(&conn, ALL_MEDIA);
        }
    }

    #[test]
    fn a_small_move_only_touches_the_entries_between_the_old_and_the_new_place() {
        let (_dir, conn) = test_db();
        let ids = five_songs(&conn);
        conn.execute(
            "UPDATE folder_entries SET position = position + 100 WHERE id IN (?1, ?2)",
            [ids[0], ids[4]],
        )
        .unwrap();
        let before: Vec<i64> = ids.iter().map(|id| position_of(&conn, *id)).collect();

        move_to(&conn, ALL_MEDIA, &[ids[1]], 3).unwrap();

        let after: Vec<i64> = ids.iter().map(|id| position_of(&conn, *id)).collect();
        assert_eq!(after, [before[0], 2, 1, before[3], before[4]]);
    }

    #[test]
    fn a_move_next_to_the_entry_changes_nothing() {
        let (_dir, conn) = test_db();
        let ids = five_songs(&conn);

        for position in [2, 3] {
            move_to(&conn, ALL_MEDIA, &[ids[2]], position).unwrap();

            assert_eq!(songs_of(&conn, ALL_MEDIA), ["a", "b", "c", "d", "e"]);
        }
    }

    #[test]
    fn moved_entries_keep_their_ids_and_their_order_among_themselves() {
        let (_dir, conn) = test_db();
        let ids = five_songs(&conn);

        move_to(&conn, ALL_MEDIA, &[ids[3], ids[1], ids[3]], 0).unwrap();

        assert_eq!(songs_of(&conn, ALL_MEDIA), ["b", "d", "a", "c", "e"]);
        assert_eq!(
            entry_ids_of(&conn, ALL_MEDIA),
            [ids[1], ids[3], ids[0], ids[2], ids[4]]
        );
    }

    #[test]
    fn moving_skips_entries_of_other_folders_and_unknown_ids_and_leaves_other_folders_alone() {
        let (_dir, conn) = test_db();
        let all = five_songs(&conn);
        add_folder(&conn, "pop");
        let pop = insert(&conn, "pop", 0, &["a", "b", "c"]).unwrap();

        let moved = move_to(&conn, "pop", &[pop[2], all[0], 9_999], 0).unwrap();

        assert_eq!(moved, 1);
        assert_eq!(songs_of(&conn, "pop"), ["c", "a", "b"]);
        assert_eq!(songs_of(&conn, ALL_MEDIA), ["a", "b", "c", "d", "e"]);
        assert_eq!(move_to(&conn, "pop", &[], 1).unwrap(), 0);
        assert_eq!(move_to(&conn, "pop", &[9_999], 1).unwrap(), 0);
        assert_eq!(songs_of(&conn, "pop"), ["c", "a", "b"]);
        assert_no_gaps(&conn, "pop");
    }

    #[test]
    fn a_move_to_a_position_outside_the_list_is_refused_and_changes_nothing() {
        let (_dir, conn) = test_db();
        let ids = five_songs(&conn);

        for position in [-1, 6, 100] {
            let refused = move_to(&conn, ALL_MEDIA, &[ids[0]], position);
            assert!(
                matches!(
                    refused,
                    Err(Error::PositionOutOfRange {
                        position: refused_position,
                        length: 5
                    }) if refused_position == position
                ),
                "position {position}"
            );
        }
        assert_eq!(songs_of(&conn, ALL_MEDIA), ["a", "b", "c", "d", "e"]);
    }

    #[test]
    fn a_song_that_is_in_a_folder_twice_moves_one_entry() {
        let (_dir, conn) = test_db();
        add_songs(&conn, &["a", "b"]);
        add_folder(&conn, "pop");
        let ids = insert(&conn, "pop", 0, &["a", "b", "a"]).unwrap();

        move_to(&conn, "pop", &[ids[2]], 0).unwrap();

        assert_eq!(songs_of(&conn, "pop"), ["a", "a", "b"]);
        assert_eq!(entry_ids_of(&conn, "pop"), [ids[2], ids[0], ids[1]]);
    }

    #[test]
    fn a_folder_that_is_not_there_is_refused() {
        let (_dir, conn) = test_db();
        add_song(&conn, "a");

        let refused = insert(&conn, "nope", 0, &["a"]);

        assert!(matches!(refused, Err(Error::Sqlite(_))));
    }

    #[test]
    fn removing_entries_leaves_no_gaps_and_keeps_the_songs() {
        let (_dir, conn) = test_db();
        add_songs(&conn, &["a", "b", "c", "d", "e"]);
        let ids = insert(&conn, ALL_MEDIA, 0, &["a", "b", "c", "d", "e"]).unwrap();

        let removed = remove(&conn, ALL_MEDIA, &[ids[0], ids[2], ids[4]]).unwrap();

        assert_eq!(removed, 3);
        assert_eq!(songs_of(&conn, ALL_MEDIA), ["b", "d"]);
        assert_no_gaps(&conn, ALL_MEDIA);
        let songs: i64 = conn
            .query_row("SELECT COUNT(*) FROM songs", [], |row| row.get(0))
            .unwrap();
        assert_eq!(songs, 5);
    }

    #[test]
    fn removing_skips_entries_of_other_folders_and_unknown_ids() {
        let (_dir, conn) = test_db();
        add_songs(&conn, &["a", "b"]);
        add_folder(&conn, "pop");
        let all = insert(&conn, ALL_MEDIA, 0, &["a", "b"]).unwrap();
        let pop = insert(&conn, "pop", 0, &["a", "b"]).unwrap();

        let removed = remove(&conn, "pop", &[all[0], pop[1], 9_999]).unwrap();

        assert_eq!(removed, 1);
        assert_eq!(songs_of(&conn, "pop"), ["a"]);
        assert_eq!(songs_of(&conn, ALL_MEDIA), ["a", "b"]);
        assert_eq!(remove(&conn, "pop", &[]).unwrap(), 0);
    }

    #[test]
    fn removing_songs_from_the_library_removes_every_entry_but_keeps_the_song_and_its_plays() {
        let (_dir, conn) = test_db();
        add_songs(&conn, &["a", "b", "c"]);
        conn.execute("UPDATE songs SET play_count = 4 WHERE id = 'b'", [])
            .unwrap();
        add_folder(&conn, "pop");
        add_folder(&conn, "rock");
        insert(&conn, ALL_MEDIA, 0, &["a", "b", "c"]).unwrap();
        insert(&conn, "pop", 0, &["b", "a", "b"]).unwrap();
        insert(&conn, "rock", 0, &["c", "b"]).unwrap();

        let removed = remove_songs(&conn, &["b"]).unwrap();

        assert_eq!(removed, 4);
        assert_eq!(songs_of(&conn, ALL_MEDIA), ["a", "c"]);
        assert_eq!(songs_of(&conn, "pop"), ["a"]);
        assert_eq!(songs_of(&conn, "rock"), ["c"]);
        for folder_id in [ALL_MEDIA, "pop", "rock"] {
            assert_no_gaps(&conn, folder_id);
        }
        let play_count: i64 = conn
            .query_row("SELECT play_count FROM songs WHERE id = 'b'", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(play_count, 4);
    }

    #[test]
    fn a_removed_song_is_back_in_the_library_with_its_plays_when_it_is_added_again() {
        let (_dir, conn) = test_db();
        add_song(&conn, "a");
        conn.execute("UPDATE songs SET play_count = 4", []).unwrap();
        insert(&conn, ALL_MEDIA, 0, &["a"]).unwrap();
        remove_songs(&conn, &["a"]).unwrap();

        insert(&conn, ALL_MEDIA, 0, &["a"]).unwrap();

        assert_eq!(songs_of(&conn, ALL_MEDIA), ["a"]);
        let play_count: i64 = conn
            .query_row("SELECT play_count FROM songs", [], |row| row.get(0))
            .unwrap();
        assert_eq!(play_count, 4);
    }

    #[test]
    fn pages_follow_each_other_without_overlap() {
        let (_dir, conn) = test_db();
        let names: Vec<String> = (0..10).map(|number| format!("s{number}")).collect();
        for name in &names {
            add_song(&conn, name);
        }
        insert(&conn, ALL_MEDIA, 0, &names).unwrap();

        let pages: Vec<Vec<String>> = (0..4)
            .map(|page| {
                list(&conn, ALL_MEDIA, page * 3, 3)
                    .unwrap()
                    .into_iter()
                    .map(|entry| entry.song_id)
                    .collect()
            })
            .collect();

        assert_eq!(pages.concat(), names);
        assert_eq!(pages[3], ["s9"]);
        assert_eq!(list(&conn, ALL_MEDIA, 10, 3).unwrap(), []);
        assert_eq!(list(&conn, ALL_MEDIA, 0, 0).unwrap(), []);
        let positions: Vec<i64> = list(&conn, ALL_MEDIA, 4, 3)
            .unwrap()
            .iter()
            .map(|entry| entry.position)
            .collect();
        assert_eq!(positions, [4, 5, 6]);
        assert_eq!(count(&conn, ALL_MEDIA).unwrap(), 10);
    }

    #[test]
    fn a_song_whose_file_changed_keeps_its_entries_and_their_places() {
        let (_dir, conn) = test_db();
        let original = Song {
            id: song_id("/music/b.mp3", 1, 1),
            path: "/music/b.mp3".to_string(),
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
            added_at: 0,
            last_played_at: None,
            play_count: 3,
            missing: false,
            peaks_key: None,
            analyzed_at: None,
        };
        songs::upsert(&conn, &original).unwrap();
        add_song(&conn, "a");
        add_folder(&conn, "pop");
        let all = insert(&conn, ALL_MEDIA, 0, &["a", original.id.as_str()]).unwrap();
        let pop = insert(&conn, "pop", 0, &[original.id.as_str(), "a"]).unwrap();
        let changed = Song {
            id: song_id("/music/b.mp3", 2, 2),
            file_size: 2,
            file_mtime: 2,
            ..original.clone()
        };

        songs::upsert(&conn, &changed).unwrap();

        assert_eq!(songs_of(&conn, ALL_MEDIA), ["a", changed.id.as_str()]);
        assert_eq!(songs_of(&conn, "pop"), [changed.id.as_str(), "a"]);
        let ids: Vec<i64> = [ALL_MEDIA, "pop"]
            .iter()
            .flat_map(|folder_id| list(&conn, folder_id, 0, 10).unwrap())
            .map(|entry| entry.id)
            .collect();
        assert_eq!(ids, [all, pop].concat());
    }

    // A list of 100,000 items: the size the library has to handle.
    #[test]
    fn positions_stay_without_gaps_in_a_list_of_100_000_items() {
        const SIZE: i64 = 100_000;
        let (_dir, conn) = test_db();
        conn.execute_batch(&format!(
            "WITH RECURSIVE numbers (number) AS (
                 SELECT 0 UNION ALL SELECT number + 1 FROM numbers WHERE number < {})
             INSERT INTO songs (id, path, file_size, file_mtime, added_at)
             SELECT 's' || number, '/music/' || number || '.mp3', 1, 1, 0 FROM numbers;
             INSERT INTO folder_entries (folder_id, song_id, position)
             SELECT 'all-media', id, CAST(substr(id, 2) AS INTEGER) FROM songs
             WHERE CAST(substr(id, 2) AS INTEGER) < {SIZE};",
            SIZE + 599
        ))
        .unwrap();
        let mut expected: Vec<String> = (0..SIZE).map(|number| format!("s{number}")).collect();
        assert_eq!(count(&conn, ALL_MEDIA).unwrap(), SIZE);

        let at_the_top: Vec<String> = (SIZE..SIZE + 200).map(|n| format!("s{n}")).collect();
        insert(&conn, ALL_MEDIA, 0, &at_the_top).unwrap();
        expected.splice(0..0, at_the_top);
        assert_eq!(songs_of(&conn, ALL_MEDIA), expected);
        assert_no_gaps(&conn, ALL_MEDIA);

        let in_the_middle: Vec<String> =
            (SIZE + 200..SIZE + 400).map(|n| format!("s{n}")).collect();
        insert(&conn, ALL_MEDIA, 50_000, &in_the_middle).unwrap();
        expected.splice(50_000..50_000, in_the_middle);
        assert_eq!(songs_of(&conn, ALL_MEDIA), expected);
        assert_no_gaps(&conn, ALL_MEDIA);

        let at_the_bottom: Vec<String> =
            (SIZE + 400..SIZE + 600).map(|n| format!("s{n}")).collect();
        let length = count(&conn, ALL_MEDIA).unwrap();
        insert(&conn, ALL_MEDIA, length, &at_the_bottom).unwrap();
        expected.extend(at_the_bottom);
        assert_eq!(songs_of(&conn, ALL_MEDIA), expected);
        assert_no_gaps(&conn, ALL_MEDIA);

        let entries = list(&conn, ALL_MEDIA, 0, 200_000).unwrap();
        let top_and_bottom_and_middle: Vec<i64> = [0, 49_999, 50_300, 100_599]
            .iter()
            .map(|index| entries[*index].id)
            .collect();
        let removed = remove(&conn, ALL_MEDIA, &top_and_bottom_and_middle).unwrap();
        for index in [100_599, 50_300, 49_999, 0] {
            expected.remove(index);
        }
        assert_eq!(removed, 4);
        assert_eq!(songs_of(&conn, ALL_MEDIA), expected);
        assert_no_gaps(&conn, ALL_MEDIA);

        let gone = ["s0", "s70000", "s99999", "s100150"];
        remove_songs(&conn, &gone).unwrap();
        expected.retain(|id| !gone.contains(&id.as_str()));
        assert_eq!(songs_of(&conn, ALL_MEDIA), expected);
        assert_no_gaps(&conn, ALL_MEDIA);

        let entries = list(&conn, ALL_MEDIA, 0, 200_000).unwrap();
        let moved = [entries[60_000].id, entries[entries.len() - 1].id];
        assert_eq!(move_to(&conn, ALL_MEDIA, &moved, 0).unwrap(), 2);
        let last_song = expected.pop().unwrap();
        let middle_song = expected.remove(60_000);
        expected.splice(0..0, [middle_song, last_song]);
        assert_eq!(songs_of(&conn, ALL_MEDIA), expected);
        assert_no_gaps(&conn, ALL_MEDIA);

        let entries = list(&conn, ALL_MEDIA, 0, 2).unwrap();
        let moved = [entries[0].id, entries[1].id];
        assert_eq!(move_to(&conn, ALL_MEDIA, &moved, 50_000).unwrap(), 2);
        let first_songs: Vec<String> = expected.drain(..2).collect();
        expected.splice(49_998..49_998, first_songs);
        assert_eq!(songs_of(&conn, ALL_MEDIA), expected);
        assert_no_gaps(&conn, ALL_MEDIA);
    }
}
