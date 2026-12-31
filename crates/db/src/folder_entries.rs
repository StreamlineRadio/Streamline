//! The `folder_entries` table: the items in each folder, in the user's order.
//!
//! An entry refers to a song, so a song can be in many folders, and in a folder more than
//! once, except in `all-media` ([`ALL_MEDIA`](crate::folders::ALL_MEDIA)), which holds each
//! song once. A song is in the library when it has an entry in `all-media`. Positions run from
//! 0 without gaps, so a page of a list is a range lookup. Every function that writes keeps
//! them that way, so run them inside a transaction, as the writer does.

use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ffi::OsStr;
use std::path::Path;

use rand::Rng;
use rand::seq::SliceRandom;
use rusqlite::types::FromSql;
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::Error;
use crate::folders::NameSortKey;
use crate::merged_adds;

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
/// [`Error::PositionOutOfRange`]. `all-media` refuses a song that it already holds with
/// [`Error::AlreadyInLibrary`].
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
        insert
            .execute(params![
                folder_id,
                song_id.as_ref(),
                position + index as i64
            ])
            .map_err(already_in_library)?;
        ids.push(conn.last_insert_rowid());
    }
    Ok(ids)
}

/// Whether each of the songs has an entry in `all-media`.
pub fn are_in_library(conn: &Connection, song_ids: &[impl AsRef<str>]) -> Result<Vec<bool>, Error> {
    let mut in_library = conn.prepare(
        "SELECT EXISTS (
             SELECT 1 FROM folder_entries WHERE song_id = ?1 AND folder_id = 'all-media'
         )",
    )?;
    song_ids
        .iter()
        .map(|song_id| Ok(in_library.query_row([song_id.as_ref()], |row| row.get(0))?))
        .collect()
}

/// Moves the entries with these ids to `position` of the same folder, and returns the ids of
/// the entries that moved, in their new order. `position` is a line in the list as it is before
/// the move, from 0 (the top) to the number of entries (the bottom). The moved entries keep
/// their order among themselves, whatever the order of `entry_ids`, and the others keep theirs.
/// The entries keep their ids. An id that is not an entry of this folder is skipped. A position
/// outside the list is refused with [`Error::PositionOutOfRange`]. To move entries to another
/// folder, use [`move_to_folder`].
pub fn move_to(
    conn: &Connection,
    folder_id: &str,
    entry_ids: &[i64],
    position: i64,
) -> Result<Vec<i64>, Error> {
    let length = count(conn, folder_id)?;
    if position < 0 || position > length {
        return Err(Error::PositionOutOfRange { position, length });
    }
    let entry_ids_json = ids_json(entry_ids);
    let moved: Vec<(i64, i64)> = conn
        .prepare(ENTRIES_IN_ORDER)?
        .query_map(params![folder_id, entry_ids_json], |row| {
            Ok((row.get("id")?, row.get("position")?))
        })?
        .collect::<Result<_, _>>()?;
    let (Some((_, first)), Some((_, last))) = (moved.first().copied(), moved.last().copied())
    else {
        return Ok(Vec::new());
    };
    // Only the entries between the moved ones and the line change place.
    let top = position.min(first);
    let bottom = (position - 1).max(last);
    let moved_count = moved.len() as i64;
    if last - first + 1 == moved_count {
        // A block, such as one entry: it shifts to the line, and the entries it passes shift
        // the other way by its size.
        let (block_shift, others_shift) = if position < first {
            (position - first, moved_count)
        } else {
            (position.max(last + 1) - 1 - last, -moved_count)
        };
        conn.execute(
            "UPDATE folder_entries
             SET position = position + CASE WHEN position BETWEEN ?2 AND ?3 THEN ?4 ELSE ?5 END
             WHERE folder_id = ?1 AND position BETWEEN ?6 AND ?7",
            params![
                folder_id,
                first,
                last,
                block_shift,
                others_shift,
                top,
                bottom
            ],
        )?;
    } else {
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
    Ok(moved.into_iter().map(|(entry_id, _)| entry_id).collect())
}

/// The entries of folder `?1` whose ids are in the JSON list `?2`, in the order of the folder.
/// The unary plus keeps SQLite from scanning the whole folder: it looks the ids up instead.
const ENTRIES_IN_ORDER: &str = "SELECT id, song_id, position FROM folder_entries
     WHERE id IN (SELECT value FROM json_each(?2)) AND +folder_id = ?1
     ORDER BY position";

/// The entries of the folder with these ids, in the order of the folder. An id that is not an entry
/// of this folder is skipped.
pub fn entries_of(
    conn: &Connection,
    folder_id: &str,
    entry_ids: &[i64],
) -> Result<Vec<Entry>, Error> {
    let entries = conn
        .prepare(ENTRIES_IN_ORDER)?
        .query_map(params![folder_id, ids_json(entry_ids)], from_row)?
        .collect::<Result<_, _>>()?;
    Ok(entries)
}

/// The entries of these songs in every folder, also in `all-media`.
pub fn entries_of_songs(conn: &Connection, song_ids: &[String]) -> Result<Vec<Entry>, Error> {
    let mut entries_of = conn.prepare("SELECT * FROM folder_entries WHERE song_id = ?1")?;
    let mut entries = Vec::new();
    for song_id in song_ids {
        for entry in entries_of.query_map([song_id], from_row)? {
            entries.push(entry?);
        }
    }
    Ok(entries)
}

/// The songs of the folder's entries with these ids, in the order of the folder. An id that is
/// not an entry of this folder is skipped.
pub fn song_ids_of(
    conn: &Connection,
    folder_id: &str,
    entry_ids: &[i64],
) -> Result<Vec<String>, Error> {
    let song_ids = conn
        .prepare(ENTRIES_IN_ORDER)?
        .query_map(params![folder_id, ids_json(entry_ids)], |row| {
            row.get("song_id")
        })?
        .collect::<Result<_, _>>()?;
    Ok(song_ids)
}

/// Moves the entries with these ids from `from_folder_id` to `position` of another folder, and
/// returns their new ids. They keep their order among themselves, whatever the order of
/// `entry_ids`. `position` is from 0 to the number of entries in the other folder. An id that is
/// not an entry of `from_folder_id` is skipped. A position outside the other folder is refused
/// with [`Error::PositionOutOfRange`]. Run it inside a transaction, as the writer does, so the
/// entries never end up in neither or both.
pub fn move_to_folder(
    conn: &Connection,
    from_folder_id: &str,
    entry_ids: &[i64],
    to_folder_id: &str,
    position: i64,
) -> Result<Vec<i64>, Error> {
    let length = count(conn, to_folder_id)?;
    if position < 0 || position > length {
        return Err(Error::PositionOutOfRange { position, length });
    }
    let song_ids = song_ids_of(conn, from_folder_id, entry_ids)?;
    remove(conn, from_folder_id, entry_ids)?;
    insert(conn, to_folder_id, position, &song_ids)
}

/// An entry that [`move_to_folder`] moved, with the id it had and the one it has since.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MovedEntry {
    pub before: i64,
    pub after: i64,
}

/// Takes entries that [`move_to_folder`] moved to `from_folder_id` back to `to_folder_id`, which is
/// empty, in the order given. Each gets the id it had back, so "Date added to this list" sorts them
/// as it did. One that an add wanted in `from_folder_id` too stays there as well. Returns how many
/// `from_folder_id` doesn't have any more, which don't come back.
pub fn move_back(
    conn: &Connection,
    from_folder_id: &str,
    moved: &[MovedEntry],
    to_folder_id: &str,
) -> Result<usize, Error> {
    let entry_ids: Vec<i64> = moved.iter().map(|entry| entry.after).collect();
    let song_ids: HashMap<i64, String> = conn
        .prepare(ENTRIES_IN_ORDER)?
        .query_map(params![from_folder_id, ids_json(&entry_ids)], |row| {
            Ok((row.get("id")?, row.get("song_id")?))
        })?
        .collect::<Result<_, _>>()?;
    take_back(conn, from_folder_id, &entry_ids)?;
    let mut insert = conn.prepare(
        "INSERT INTO folder_entries (id, folder_id, song_id, position) VALUES (?1, ?2, ?3, ?4)",
    )?;
    let still_there = moved
        .iter()
        .filter_map(|entry| Some((entry.before, song_ids.get(&entry.after)?)));
    for (position, (entry_id, song_id)) in still_there.enumerate() {
        insert.execute(params![entry_id, to_folder_id, song_id, position as i64])?;
    }
    Ok(moved.len() - song_ids.len())
}

/// Takes entries that came into the folder out of it again, and returns how many it took out. One
/// that an add wanted in the folder too since then stays.
pub fn take_back(conn: &Connection, folder_id: &str, entry_ids: &[i64]) -> Result<usize, Error> {
    let wanted = merged_adds::wanted_in(conn, folder_id)?;
    let leaving: Vec<i64> = entry_ids
        .iter()
        .copied()
        .filter(|entry_id| !wanted.contains(entry_id))
        .collect();
    remove(conn, folder_id, &leaving)
}

/// An entry that leaves its folder, with what [`put_back`] needs to make it again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeavingEntry {
    pub id: i64,
    pub song_id: String,
    /// The entry of the song in `all-media`. It tells which song it is once the file changed on disk
    /// or was located, which gives the song another id.
    pub library_entry_id: i64,
}

/// The entries of folder `?1` with the ids in the JSON list `?2`, each with the entry of its song in
/// `all-media`. The unary pluses make SQLite look both up, instead of reading whole folders for each.
const LEAVING: &str = "SELECT entry.id, entry.song_id, library.id AS library_entry_id
     FROM folder_entries AS entry JOIN folder_entries AS library ON library.song_id = entry.song_id
     WHERE entry.id IN (SELECT value FROM json_each(?2)) AND +entry.folder_id = ?1
         AND +library.folder_id = 'all-media'
     ORDER BY entry.position";

/// The entries of the folder with these ids, in the order of the folder, for before they leave it.
/// An id that is not an entry of this folder is skipped.
pub fn leaving(
    conn: &Connection,
    folder_id: &str,
    entry_ids: &[i64],
) -> Result<Vec<LeavingEntry>, Error> {
    let entries = conn
        .prepare(LEAVING)?
        .query_map(params![folder_id, ids_json(entry_ids)], |row| {
            Ok(LeavingEntry {
                id: row.get("id")?,
                song_id: row.get("song_id")?,
                library_entry_id: row.get("library_entry_id")?,
            })
        })?
        .collect::<Result<_, _>>()?;
    Ok(entries)
}

/// The song that a [`LeavingEntry`] with library entry `?1` and song `?2` is now, if the library has
/// it. The unary plus makes SQLite look both up, instead of reading all of `all-media`.
const SONG_NOW: &str = "SELECT song_id FROM folder_entries
     WHERE (id = ?1 OR song_id = ?2) AND +folder_id = 'all-media'
     ORDER BY id = ?1 DESC LIMIT 1";

fn song_now(conn: &Connection, entry: &LeavingEntry) -> Result<Option<String>, Error> {
    let song_id = conn
        .prepare_cached(SONG_NOW)?
        .query_row(params![entry.library_entry_id, entry.song_id], |row| {
            row.get(0)
        })
        .optional()?;
    Ok(song_id)
}

/// Makes entries that left the folder again, each with the id it had and at its place in `before`,
/// as [`restore_places`] does. When the song got another entry in the folder since, from an add or a
/// merge, this one replaces it. An entry from a module stays, and this one doesn't come back next to
/// it. Returns how many can't come back, as their song is not in the library any more.
pub fn put_back(
    conn: &Connection,
    folder_id: &str,
    entries: &[LeavingEntry],
    before: &[i64],
) -> Result<usize, Error> {
    let mut since = merged_adds::made_or_came_in(conn, folder_id)?;
    let mut by_modules = merged_adds::made_by_modules(conn, folder_id)?;
    let mut coming_back = Vec::with_capacity(entries.len());
    let mut replaced = Vec::new();
    let mut missing = 0;
    for entry in entries {
        let Some(song_id) = song_now(conn, entry)? else {
            missing += 1;
            continue;
        };
        if by_modules.get_mut(&song_id).and_then(Vec::pop).is_none() {
            replaced.extend(since.get_mut(&song_id).and_then(Vec::pop));
            coming_back.push((entry.id, song_id));
        }
    }
    remove(conn, folder_id, &replaced)?;
    let bottom = count(conn, folder_id)?;
    let mut insert = conn.prepare(
        "INSERT INTO folder_entries (id, folder_id, song_id, position) VALUES (?1, ?2, ?3, ?4)",
    )?;
    for (index, (entry_id, song_id)) in coming_back.iter().enumerate() {
        insert.execute(params![entry_id, folder_id, song_id, bottom + index as i64])?;
    }
    let back = coming_back.iter().map(|(entry_id, _)| *entry_id).collect();
    restore_places(conn, folder_id, &back, before)?;
    Ok(missing)
}

/// Whether modules made an entry in the folder for each of these since they left it, so that
/// [`put_back`] has nothing to do.
pub fn are_put_back_by_modules(
    conn: &Connection,
    folder_id: &str,
    entries: &[LeavingEntry],
) -> Result<bool, Error> {
    // A module adds 1000 at a time, and looking up all the songs of a large folder takes long.
    if merged_adds::count_by_modules(conn)? < entries.len() {
        return Ok(false);
    }
    let mut by_modules = merged_adds::made_by_modules(conn, folder_id)?;
    for entry in entries {
        let made = song_now(conn, entry)?
            .and_then(|song_id| by_modules.get_mut(&song_id).and_then(Vec::pop));
        if made.is_none() {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Puts entries back at their places in `before`, the order the folder had. Each goes below the
/// nearest entry above it there that the folder still has, or to the top without one, and the other
/// entries keep the order they have now. Returns how many of the entries the folder doesn't have any
/// more.
pub fn restore_places(
    conn: &Connection,
    folder_id: &str,
    entry_ids: &HashSet<i64>,
    before: &[i64],
) -> Result<usize, Error> {
    let current = order(conn, folder_id)?;
    let there: HashSet<i64> = current.iter().copied().collect();
    let mut placed: HashSet<i64> = HashSet::with_capacity(entry_ids.len());
    let mut placed_below: HashMap<Option<i64>, Vec<i64>> = HashMap::new();
    let mut above = None;
    for entry_id in before.iter().filter(|entry_id| there.contains(entry_id)) {
        if entry_ids.contains(entry_id) {
            placed.insert(*entry_id);
            placed_below.entry(above).or_default().push(*entry_id);
        } else {
            above = Some(*entry_id);
        }
    }
    let mut restored = placed_below.remove(&None).unwrap_or_default();
    for entry_id in current {
        if !placed.contains(&entry_id) {
            restored.push(entry_id);
            restored.extend(placed_below.remove(&Some(entry_id)).unwrap_or_default());
        }
    }
    set_order(conn, folder_id, &restored)?;
    Ok(entry_ids.len() - placed.len())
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

/// Removes the songs from the library: all their entries, in every folder. Returns the folders
/// that had an entry, in id order. The `songs` rows stay, with their play counts.
pub fn remove_songs(conn: &Connection, song_ids: &[impl AsRef<str>]) -> Result<Vec<String>, Error> {
    let mut folders_of =
        conn.prepare("SELECT DISTINCT folder_id FROM folder_entries WHERE song_id = ?1")?;
    let mut delete = conn.prepare("DELETE FROM folder_entries WHERE song_id = ?1")?;
    let mut changed_folders = BTreeSet::new();
    for song_id in song_ids {
        for folder_id in folders_of.query_map([song_id.as_ref()], |row| row.get::<_, String>(0))? {
            changed_folders.insert(folder_id?);
        }
        delete.execute([song_id.as_ref()])?;
    }
    for folder_id in &changed_folders {
        renumber(conn, folder_id)?;
    }
    Ok(changed_folders.into_iter().collect())
}

/// The folders that have an entry of one of the songs, in id order.
pub fn folders_holding(
    conn: &Connection,
    song_ids: &[impl AsRef<str>],
) -> Result<Vec<String>, Error> {
    let mut folders_of =
        conn.prepare("SELECT DISTINCT folder_id FROM folder_entries WHERE song_id = ?1")?;
    let mut folder_ids = BTreeSet::new();
    for song_id in song_ids {
        for folder_id in folders_of.query_map([song_id.as_ref()], |row| row.get::<_, String>(0))? {
            folder_ids.insert(folder_id?);
        }
    }
    Ok(folder_ids.into_iter().collect())
}

/// Gives every entry of song `from` to song `into`, which keeps their ids and places. All media
/// holds a song once, so when both have an entry there, `into`'s goes and `from`'s stays where
/// it is. Run it inside a transaction, as the writer does.
pub fn give_entries(conn: &Connection, from: &str, into: &str) -> Result<(), Error> {
    let removed = conn.execute(
        "DELETE FROM folder_entries WHERE song_id = ?2 AND folder_id = 'all-media'
         AND EXISTS (
             SELECT 1 FROM folder_entries WHERE song_id = ?1 AND folder_id = 'all-media'
         )",
        [from, into],
    )?;
    if removed > 0 {
        renumber(conn, "all-media")?;
    }
    conn.execute(
        "UPDATE folder_entries SET song_id = ?2 WHERE song_id = ?1",
        [from, into],
    )?;
    Ok(())
}

/// What "Sort all" sorts a list by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortField {
    Title,
    Artist,
    Album,
    Length,
    /// The last part of the path.
    FileName,
    /// When the song first came into the library. A song that was removed and added again
    /// keeps its first date.
    DateAddedToLibrary,
    /// When the entry came into this list. An entry moved here from another list counts from
    /// the move.
    DateAddedToList,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortDirection {
    Ascending,
    Descending,
}

/// The entry ids of a sorted or shuffled list, in their order before and after.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sorted {
    pub before: Vec<i64>,
    pub after: Vec<i64>,
}

/// Sorts every entry of the folder, and returns the order before and after. Text is compared in
/// [`NameSortKey`] order. Entries without a value come last in both directions: text that is
/// empty or only spaces, or no length. Entries with equal values keep their order, and every
/// entry keeps its id.
pub fn sort(
    conn: &Connection,
    folder_id: &str,
    field: SortField,
    direction: SortDirection,
) -> Result<Sorted, Error> {
    let text = |text: Option<String>| {
        text.filter(|text| !text.trim().is_empty())
            .map(|text| NameSortKey::new(&text))
    };
    let (before, after) = match field {
        SortField::Title => {
            sorted_ids(conn, folder_id, "title", text, NameSortKey::cmp, direction)?
        }
        SortField::Artist => {
            sorted_ids(conn, folder_id, "artist", text, NameSortKey::cmp, direction)?
        }
        SortField::Album => {
            sorted_ids(conn, folder_id, "album", text, NameSortKey::cmp, direction)?
        }
        SortField::FileName => sorted_ids(
            conn,
            folder_id,
            "path",
            |path: String| Some(NameSortKey::new(file_name(&path))),
            NameSortKey::cmp,
            direction,
        )?,
        SortField::Length => sorted_ids(
            conn,
            folder_id,
            "duration_sec",
            |length: Option<f64>| length,
            f64::total_cmp,
            direction,
        )?,
        SortField::DateAddedToLibrary => sorted_ids(
            conn,
            folder_id,
            "added_at",
            |added_at: i64| Some(added_at),
            i64::cmp,
            direction,
        )?,
        // Entry ids are never used again, so they count up in the order entries came in.
        SortField::DateAddedToList => sorted_ids(
            conn,
            folder_id,
            "folder_entries.id",
            |entry_id: i64| Some(entry_id),
            i64::cmp,
            direction,
        )?,
    };
    set_order(conn, folder_id, &after)?;
    Ok(Sorted { before, after })
}

/// Puts every entry of the folder in a random order that `rng` gives, and returns the order
/// before and after. Every entry keeps its id.
pub fn shuffle(conn: &Connection, folder_id: &str, rng: &mut impl Rng) -> Result<Sorted, Error> {
    let before = order(conn, folder_id)?;
    let mut after = before.clone();
    after.shuffle(rng);
    set_order(conn, folder_id, &after)?;
    Ok(Sorted { before, after })
}

/// Puts the folder's entries back in the order `before`, if they are still in the order
/// `sorted` that a sort or shuffle left them in. Returns false and changes nothing once the list
/// changed.
pub fn restore_order(
    conn: &Connection,
    folder_id: &str,
    sorted: &[i64],
    before: &[i64],
) -> Result<bool, Error> {
    if order(conn, folder_id)? != sorted {
        return Ok(false);
    }
    set_order(conn, folder_id, before)?;
    Ok(true)
}

/// The ids of the folder's entries, in order.
pub fn order(conn: &Connection, folder_id: &str) -> Result<Vec<i64>, Error> {
    Ok(conn
        .prepare("SELECT id FROM folder_entries WHERE folder_id = ?1 ORDER BY position")?
        .query_map([folder_id], |row| row.get(0))?
        .collect::<Result<_, _>>()?)
}

/// The entry ids of the folder in their current order, and sorted by the values that `key`
/// makes of `column`.
fn sorted_ids<V: FromSql, K>(
    conn: &Connection,
    folder_id: &str,
    column: &str,
    key: impl Fn(V) -> Option<K>,
    compare: impl Fn(&K, &K) -> Ordering,
    direction: SortDirection,
) -> Result<(Vec<i64>, Vec<i64>), Error> {
    let mut keyed: Vec<(i64, Option<K>)> = conn
        .prepare(&format!(
            "SELECT folder_entries.id, {column}
             FROM folder_entries JOIN songs ON songs.id = folder_entries.song_id
             WHERE folder_entries.folder_id = ?1
             ORDER BY folder_entries.position"
        ))?
        .query_map([folder_id], |row| Ok((row.get(0)?, key(row.get(1)?))))?
        .collect::<Result<_, _>>()?;
    let before = keyed.iter().map(|(entry_id, _)| *entry_id).collect();
    keyed.sort_by(|(_, left), (_, right)| match (left, right) {
        (Some(left), Some(right)) => match direction {
            SortDirection::Ascending => compare(left, right),
            SortDirection::Descending => compare(right, left),
        },
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    });
    let after = keyed.into_iter().map(|(entry_id, _)| entry_id).collect();
    Ok((before, after))
}

fn file_name(path: &str) -> &str {
    Path::new(path)
        .file_name()
        .and_then(OsStr::to_str)
        .unwrap_or(path)
}

/// Gives the entries with these ids, which are all the folder's entries, the positions 0 up in
/// this order. Only writes the entries that move.
fn set_order(conn: &Connection, folder_id: &str, entry_ids: &[i64]) -> Result<(), Error> {
    conn.execute(SET_ORDER, params![folder_id, ids_json(entry_ids)])?;
    Ok(())
}

/// Gives the entries of folder `?1` with the ids in the JSON list `?2` their place in that list
/// as their position. The unary plus makes SQLite look each id up, instead of reading the whole
/// list for each entry of the folder.
const SET_ORDER: &str = "UPDATE folder_entries SET position = wanted.key
     FROM json_each(?2) AS wanted
     WHERE folder_entries.id = wanted.value AND +folder_entries.folder_id = ?1
         AND folder_entries.position != wanted.key";

fn ids_json(ids: &[i64]) -> String {
    format!(
        "[{}]",
        ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",")
    )
}

fn already_in_library(err: rusqlite::Error) -> Error {
    match err {
        rusqlite::Error::SqliteFailure(failure, _)
            if failure.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE =>
        {
            Error::AlreadyInLibrary
        }
        err => err.into(),
    }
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
        assert!(matches!(double, Err(Error::AlreadyInLibrary)));
        assert_no_gaps(&conn, "pop");
    }

    #[test]
    fn songs_of_entries_come_in_the_order_of_the_list_without_other_folders_entries() {
        let (_dir, conn) = test_db();
        add_songs(&conn, &["a", "b", "c"]);
        add_folder(&conn, "pop");
        let all = insert(&conn, ALL_MEDIA, 0, &["a", "b", "c"]).unwrap();
        let pop = insert(&conn, "pop", 0, &["c", "a", "c"]).unwrap();

        assert_eq!(
            song_ids_of(&conn, "pop", &[pop[2], all[1], pop[1], 9_999, pop[1]]).unwrap(),
            ["a", "c"]
        );
        assert_eq!(
            song_ids_of(&conn, ALL_MEDIA, &[all[2], all[0]]).unwrap(),
            ["a", "c"]
        );
        assert_eq!(
            song_ids_of(&conn, ALL_MEDIA, &[]).unwrap(),
            Vec::<String>::new()
        );
    }

    #[test]
    fn removing_songs_that_are_in_no_folder_changes_no_folder() {
        let (_dir, conn) = test_db();
        add_song(&conn, "a");

        assert_eq!(
            remove_songs(&conn, &["a", "nope"]).unwrap(),
            Vec::<String>::new()
        );
    }

    #[test]
    fn songs_are_in_the_library_while_they_have_an_entry_in_all_media() {
        let (_dir, conn) = test_db();
        add_songs(&conn, &["a", "b"]);
        add_folder(&conn, "pop");
        insert(&conn, ALL_MEDIA, 0, &["a"]).unwrap();
        insert(&conn, "pop", 0, &["b"]).unwrap();

        assert_eq!(
            are_in_library(&conn, &["a", "b", "nope", "a"]).unwrap(),
            [true, false, false, true]
        );
    }

    fn pop_and_rock(conn: &Connection) -> (Vec<i64>, Vec<i64>) {
        add_songs(conn, &["a", "b", "c", "d", "x", "y", "z"]);
        add_folder(conn, "pop");
        add_folder(conn, "rock");
        let pop = insert(conn, "pop", 0, &["a", "b", "c", "d"]).unwrap();
        let rock = insert(conn, "rock", 0, &["x", "y", "z"]).unwrap();
        (pop, rock)
    }

    #[test]
    fn entries_move_to_the_top_the_middle_and_the_bottom_of_another_folder() {
        let cases: [(i64, &[&str]); 3] = [
            (0, &["b", "d", "x", "y", "z"]),
            (2, &["x", "y", "b", "d", "z"]),
            (3, &["x", "y", "z", "b", "d"]),
        ];
        for (position, expected) in cases {
            let (_dir, conn) = test_db();
            let (pop, _) = pop_and_rock(&conn);

            let moved = move_to_folder(&conn, "pop", &[pop[3], pop[1]], "rock", position).unwrap();

            assert_eq!(songs_of(&conn, "rock"), expected, "to {position}");
            assert_eq!(songs_of(&conn, "pop"), ["a", "c"], "to {position}");
            let rock_ids = entry_ids_of(&conn, "rock");
            let start = position as usize;
            assert_eq!(moved, rock_ids[start..start + 2], "to {position}");
            for folder_id in ["pop", "rock"] {
                assert_no_gaps(&conn, folder_id);
            }
        }
    }

    #[test]
    fn entries_moved_to_another_folder_get_new_ids_and_skip_ids_of_other_folders() {
        let (_dir, conn) = test_db();
        let (pop, rock) = pop_and_rock(&conn);

        let moved =
            move_to_folder(&conn, "pop", &[pop[0], rock[0], 9_999, pop[0]], "rock", 0).unwrap();

        assert_eq!(moved.len(), 1);
        assert!(!pop.contains(&moved[0]) && !rock.contains(&moved[0]));
        assert_eq!(songs_of(&conn, "rock"), ["a", "x", "y", "z"]);
        assert_eq!(songs_of(&conn, "pop"), ["b", "c", "d"]);
        assert_eq!(move_to_folder(&conn, "pop", &[], "rock", 0).unwrap(), []);
    }

    #[test]
    fn a_move_to_a_position_outside_the_other_folder_is_refused_and_changes_nothing() {
        let (_dir, conn) = test_db();
        let (pop, _) = pop_and_rock(&conn);

        let refused = move_to_folder(&conn, "pop", &[pop[0]], "rock", 4);

        assert!(matches!(
            refused,
            Err(Error::PositionOutOfRange {
                position: 4,
                length: 3
            })
        ));
        assert_eq!(songs_of(&conn, "pop"), ["a", "b", "c", "d"]);
        assert_eq!(songs_of(&conn, "rock"), ["x", "y", "z"]);
    }

    fn add_tagged_song(
        conn: &Connection,
        id: &str,
        text: Option<&str>,
        duration_sec: Option<f64>,
        added_at: i64,
    ) {
        conn.execute(
            "INSERT INTO songs (id, path, file_size, file_mtime, title, artist, album, duration_sec,
                 added_at)
             VALUES (?1, '/music/' || ifnull(?2, 'none') || '/' || ifnull(?2, '') || '.mp3', 1, 1,
                 ?2, ?2, ?2, ?3, ?4)",
            rusqlite::params![id, text, duration_sec, added_at],
        )
        .unwrap();
    }

    /// Songs `a` to `e` in All media, with the same text in their title, artist, album and file
    /// name. `d` and `e` have no text and no length.
    fn songs_to_sort(conn: &Connection) {
        add_tagged_song(conn, "a", Some("Hour 10"), Some(30.0), 3);
        add_tagged_song(conn, "b", Some("\u{c9}lectro"), Some(10.5), 1);
        add_tagged_song(conn, "c", Some("hour 2"), Some(10.0), 2);
        add_tagged_song(conn, "d", None, None, 5);
        add_tagged_song(conn, "e", Some(" "), None, 4);
        add_tagged_song(conn, "f", Some("Electro"), Some(20.0), 0);
        insert(conn, ALL_MEDIA, 0, &["d", "a", "e", "b", "c", "f"]).unwrap();
    }

    #[test]
    fn each_sort_works_in_both_directions_with_empty_values_last() {
        use SortDirection::{Ascending, Descending};
        use SortField::{Album, Artist, DateAddedToLibrary, FileName, Length, Title};
        let text_ascending = ["f", "b", "c", "a", "d", "e"];
        let text_descending = ["a", "c", "b", "f", "d", "e"];
        let cases: [(SortField, SortDirection, [&str; 6]); 12] = [
            (Title, Ascending, text_ascending),
            (Title, Descending, text_descending),
            (Artist, Ascending, text_ascending),
            (Artist, Descending, text_descending),
            (Album, Ascending, text_ascending),
            (Album, Descending, text_descending),
            // The file names of d and e are ".mp3" and " .mp3": they are not empty.
            (FileName, Ascending, ["e", "d", "f", "b", "c", "a"]),
            (FileName, Descending, ["a", "c", "b", "f", "d", "e"]),
            (Length, Ascending, ["c", "b", "f", "a", "d", "e"]),
            (Length, Descending, ["a", "f", "b", "c", "d", "e"]),
            (
                DateAddedToLibrary,
                Ascending,
                ["f", "b", "c", "a", "e", "d"],
            ),
            (
                DateAddedToLibrary,
                Descending,
                ["d", "e", "a", "c", "b", "f"],
            ),
        ];
        for (field, direction, expected) in cases {
            let (_dir, conn) = test_db();
            songs_to_sort(&conn);

            sort(&conn, ALL_MEDIA, field, direction).unwrap();

            assert_eq!(
                songs_of(&conn, ALL_MEDIA),
                expected,
                "{field:?} {direction:?}"
            );
            assert_no_gaps(&conn, ALL_MEDIA);
        }
    }

    #[test]
    fn date_added_to_this_list_sorts_by_when_each_entry_came_into_the_list() {
        let (_dir, conn) = test_db();
        add_songs(&conn, &["a", "b", "c", "d"]);
        add_folder(&conn, "pop");
        // Added to the library d first, to Pop a first.
        conn.execute("UPDATE songs SET added_at = 10 - rowid", [])
            .unwrap();
        let first = insert(&conn, "pop", 0, &["a", "b"]).unwrap();
        insert(&conn, "pop", 0, &["c"]).unwrap();
        insert(&conn, "pop", 1, &["d"]).unwrap();
        move_to(&conn, "pop", &first, 0).unwrap();
        assert_eq!(songs_of(&conn, "pop"), ["a", "b", "c", "d"]);

        sort(
            &conn,
            "pop",
            SortField::DateAddedToList,
            SortDirection::Descending,
        )
        .unwrap();
        assert_eq!(songs_of(&conn, "pop"), ["d", "c", "b", "a"]);
        sort(
            &conn,
            "pop",
            SortField::DateAddedToList,
            SortDirection::Ascending,
        )
        .unwrap();
        assert_eq!(songs_of(&conn, "pop"), ["a", "b", "c", "d"]);
        sort(
            &conn,
            "pop",
            SortField::DateAddedToLibrary,
            SortDirection::Ascending,
        )
        .unwrap();
        assert_eq!(songs_of(&conn, "pop"), ["d", "c", "b", "a"]);
    }

    #[test]
    fn a_sort_keeps_the_order_of_equal_values_and_the_entry_ids() {
        let (_dir, conn) = test_db();
        add_songs(&conn, &["a", "b", "c", "d"]);
        add_folder(&conn, "pop");
        let ids = insert(&conn, "pop", 0, &["c", "a", "b", "a", "d"]).unwrap();
        conn.execute("UPDATE songs SET title = 'Same' WHERE id IN ('c', 'b')", [])
            .unwrap();
        conn.execute(
            "UPDATE songs SET title = 'Other' WHERE id IN ('a', 'd')",
            [],
        )
        .unwrap();

        for _ in 0..2 {
            sort(&conn, "pop", SortField::Title, SortDirection::Ascending).unwrap();
            assert_eq!(
                entry_ids_of(&conn, "pop"),
                [ids[1], ids[3], ids[4], ids[0], ids[2]]
            );
        }
        sort(&conn, "pop", SortField::Title, SortDirection::Descending).unwrap();
        assert_eq!(
            entry_ids_of(&conn, "pop"),
            [ids[0], ids[2], ids[1], ids[3], ids[4]]
        );
    }

    #[test]
    fn a_sort_returns_the_order_before_and_after_and_leaves_other_folders_alone() {
        let (_dir, conn) = test_db();
        let (pop, rock) = pop_and_rock(&conn);

        let sorted = sort(&conn, "pop", SortField::FileName, SortDirection::Descending).unwrap();

        assert_eq!(sorted.before, pop);
        assert_eq!(sorted.after, entry_ids_of(&conn, "pop"));
        assert_eq!(sorted.after, [pop[3], pop[2], pop[1], pop[0]]);
        assert_eq!(entry_ids_of(&conn, "rock"), rock);
    }

    fn ten_songs_in_pop(conn: &Connection) -> Vec<i64> {
        add_folder(conn, "pop");
        let names: Vec<String> = (0..10).map(|number| format!("song{number}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        add_songs(conn, &names);
        insert(conn, "pop", 0, &names).unwrap()
    }

    #[test]
    fn a_shuffle_puts_the_entries_in_the_order_the_random_source_gives() {
        use rand::SeedableRng;
        use rand::rngs::StdRng;
        use rand::seq::SliceRandom;
        let (_dir, conn) = test_db();
        let before = ten_songs_in_pop(&conn);
        let mut expected = before.clone();
        expected.shuffle(&mut StdRng::seed_from_u64(7));
        assert_ne!(expected, before, "this seed must move the entries");

        let shuffled = shuffle(&conn, "pop", &mut StdRng::seed_from_u64(7)).unwrap();

        assert_eq!(shuffled.before, before);
        assert_eq!(shuffled.after, expected);
        assert_eq!(entry_ids_of(&conn, "pop"), expected);
    }

    #[test]
    fn a_shuffle_keeps_every_entry_with_its_id_and_the_positions_run_from_0_without_gaps() {
        let (_dir, conn) = test_db();
        let (pop, rock) = pop_and_rock(&conn);

        let shuffled = shuffle(&conn, "pop", &mut rand::rng()).unwrap();

        let mut after = entry_ids_of(&conn, "pop");
        assert_eq!(shuffled.after, after);
        after.sort_unstable();
        assert_eq!(after, pop);
        assert_no_gaps(&conn, "pop");
        assert_eq!(entry_ids_of(&conn, "rock"), rock);
        let songs: BTreeSet<_> = songs_of(&conn, "pop").into_iter().collect();
        assert_eq!(
            songs,
            BTreeSet::from(["a", "b", "c", "d"].map(String::from))
        );
    }

    #[test]
    fn shuffling_again_gives_another_order() {
        let (_dir, conn) = test_db();
        ten_songs_in_pop(&conn);
        let mut orders = BTreeSet::new();

        for _ in 0..5 {
            shuffle(&conn, "pop", &mut rand::rng()).unwrap();
            orders.insert(entry_ids_of(&conn, "pop"));
        }

        assert!(
            orders.len() > 1,
            "five shuffles of ten entries gave one order"
        );
    }

    #[test]
    fn a_shuffle_of_an_empty_list_changes_nothing() {
        let (_dir, conn) = test_db();
        add_folder(&conn, "pop");

        let shuffled = shuffle(&conn, "pop", &mut rand::rng()).unwrap();

        assert_eq!(
            shuffled,
            Sorted {
                before: vec![],
                after: vec![]
            }
        );
    }

    #[test]
    fn restoring_an_order_puts_the_entries_back_after_a_shuffle() {
        let (_dir, conn) = test_db();
        let before = ten_songs_in_pop(&conn);
        let shuffled = shuffle(&conn, "pop", &mut rand::rng()).unwrap();

        assert!(restore_order(&conn, "pop", &shuffled.after, &shuffled.before).unwrap());

        assert_eq!(entry_ids_of(&conn, "pop"), before);
        assert_no_gaps(&conn, "pop");
    }

    fn plan_of(conn: &Connection, query: &str, params: impl rusqlite::Params) -> Vec<String> {
        conn.prepare(&format!("EXPLAIN QUERY PLAN {query}"))
            .unwrap()
            .query_map(params, |row| row.get(3))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    #[test]
    fn setting_the_order_looks_each_entry_up_by_its_id() {
        let (_dir, conn) = test_db();

        let plan = plan_of(&conn, SET_ORDER, params![ALL_MEDIA, "[1, 2]"]);

        assert_eq!(plan.len(), 2, "{plan:?}");
        assert!(plan[0].starts_with("SCAN wanted"), "{plan:?}");
        assert!(
            plan[1].starts_with("SEARCH folder_entries USING INTEGER PRIMARY KEY"),
            "{plan:?}"
        );
    }

    #[test]
    fn entries_that_leave_or_come_back_are_looked_up_and_no_list_is_read_for_each() {
        let (_dir, conn) = test_db();

        for plan in [
            plan_of(&conn, LEAVING, params!["pop", "[1, 2]"]),
            plan_of(&conn, SONG_NOW, params![1, "a"]),
        ] {
            assert!(
                !plan.iter().any(|step| step.contains("folder_id=?")
                    || step.starts_with("SCAN entry")
                    || step.starts_with("SCAN library")
                    || step.starts_with("SCAN folder_entries")),
                "{plan:?}"
            );
        }
    }

    #[test]
    fn restoring_an_order_puts_the_entries_back_while_the_list_is_as_the_sort_left_it() {
        let (_dir, conn) = test_db();
        let (pop, _) = pop_and_rock(&conn);
        let sorted = sort(&conn, "pop", SortField::FileName, SortDirection::Descending).unwrap();

        assert!(restore_order(&conn, "pop", &sorted.after, &sorted.before).unwrap());

        assert_eq!(entry_ids_of(&conn, "pop"), pop);
        assert_no_gaps(&conn, "pop");
    }

    #[test]
    fn an_order_is_not_restored_once_the_list_changed() {
        let changes: [fn(&Connection, &[i64]); 3] = [
            |conn, ids| {
                move_to(conn, "pop", &[ids[0]], 4).unwrap();
            },
            |conn, ids| {
                remove(conn, "pop", &[ids[0]]).unwrap();
            },
            |conn, _| {
                insert(conn, "pop", 0, &["x"]).unwrap();
            },
        ];
        for change in changes {
            let (_dir, conn) = test_db();
            let (pop, _) = pop_and_rock(&conn);
            let sorted =
                sort(&conn, "pop", SortField::FileName, SortDirection::Descending).unwrap();
            change(&conn, &sorted.after);
            let changed = entry_ids_of(&conn, "pop");

            assert!(!restore_order(&conn, "pop", &sorted.after, &sorted.before).unwrap());

            assert_eq!(entry_ids_of(&conn, "pop"), changed);
            assert_ne!(changed, pop);
        }
    }

    #[test]
    fn an_order_is_only_restored_in_its_own_list() {
        let (_dir, conn) = test_db();
        let (_, rock) = pop_and_rock(&conn);
        let sorted = sort(&conn, "pop", SortField::FileName, SortDirection::Descending).unwrap();

        assert!(!restore_order(&conn, "rock", &sorted.after, &sorted.before).unwrap());

        assert_eq!(entry_ids_of(&conn, "rock"), rock);
    }

    #[test]
    fn entries_go_back_to_their_places_around_what_came_and_went_since() {
        let (_dir, conn) = test_db();
        let (pop, _) = pop_and_rock(&conn);
        let before = order(&conn, "pop").unwrap();
        let moved = HashSet::from([pop[0], pop[2]]);
        move_to(&conn, "pop", &[pop[0], pop[2]], 4).unwrap();
        assert_eq!(songs_of(&conn, "pop"), ["b", "d", "a", "c"]);

        assert_eq!(restore_places(&conn, "pop", &moved, &before).unwrap(), 0);
        assert_eq!(order(&conn, "pop").unwrap(), before);

        move_to(&conn, "pop", &[pop[0], pop[2]], 4).unwrap();
        insert(&conn, "pop", 1, &["x"]).unwrap();
        remove(&conn, "pop", &[pop[1], pop[2]]).unwrap();
        assert_eq!(songs_of(&conn, "pop"), ["x", "d", "a"]);

        assert_eq!(restore_places(&conn, "pop", &moved, &before).unwrap(), 1);
        assert_eq!(songs_of(&conn, "pop"), ["a", "x", "d"]);
        assert_no_gaps(&conn, "pop");
    }

    #[test]
    fn entries_that_left_come_back_with_their_ids_when_their_song_is_still_in_the_library() {
        let (_dir, conn) = test_db();
        let (pop, _) = pop_and_rock(&conn);
        insert(&conn, ALL_MEDIA, 0, &["d", "c", "b", "a"]).unwrap();
        let entries = leaving(&conn, "pop", &[pop[2], pop[0], pop[1], 999]).unwrap();
        let ids: Vec<i64> = entries.iter().map(|entry| entry.id).collect();
        assert_eq!(ids, pop[..3]);
        remove(&conn, "pop", &ids).unwrap();

        // The file of a changed on disk, and b left the library.
        conn.execute("UPDATE songs SET id = 'a2' WHERE id = 'a'", [])
            .unwrap();
        remove_songs(&conn, &["b"]).unwrap();
        // c left it too, and came back.
        remove_songs(&conn, &["c"]).unwrap();
        insert(&conn, ALL_MEDIA, 0, &["c"]).unwrap();

        assert_eq!(put_back(&conn, "pop", &entries, &pop).unwrap(), 1);

        assert_eq!(songs_of(&conn, "pop"), ["a2", "c", "d"]);
        assert_eq!(order(&conn, "pop").unwrap(), [pop[0], pop[2], pop[3]]);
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

            let moved_in_order = move_to(&conn, ALL_MEDIA, &moved_ids, position).unwrap();

            assert_eq!(moved_in_order, moved_ids, "{moved:?} to {position}");
            assert_eq!(
                songs_of(&conn, ALL_MEDIA),
                expected,
                "{moved:?} to {position}"
            );
            assert_no_gaps(&conn, ALL_MEDIA);
        }
    }

    // Entries next to each other move with one shift, and the others are ranked.
    #[test]
    fn a_block_and_scattered_entries_move_up_and_down_without_gaps() {
        let cases: [(&[usize], i64, &[&str]); 10] = [
            (&[1, 2], 0, &["b", "c", "a", "d", "e"]),
            (&[3, 4], 1, &["a", "d", "e", "b", "c"]),
            (&[0, 1], 5, &["c", "d", "e", "a", "b"]),
            (&[1, 2], 4, &["a", "d", "b", "c", "e"]),
            (&[1, 2, 3], 1, &["a", "b", "c", "d", "e"]),
            (&[1, 2, 3], 4, &["a", "b", "c", "d", "e"]),
            (&[2, 3], 2, &["a", "b", "c", "d", "e"]),
            (&[0, 2], 5, &["b", "d", "e", "a", "c"]),
            (&[2, 4], 0, &["c", "e", "a", "b", "d"]),
            (&[0, 3, 4], 2, &["b", "a", "d", "e", "c"]),
        ];
        for (moved, position, expected) in cases {
            let (_dir, conn) = test_db();
            let ids = five_songs(&conn);
            let moved_ids: Vec<i64> = moved.iter().rev().map(|index| ids[*index]).collect();

            let in_order = move_to(&conn, ALL_MEDIA, &moved_ids, position).unwrap();

            let order: Vec<i64> = moved.iter().map(|index| ids[*index]).collect();
            assert_eq!(in_order, order, "{moved:?} to {position}");
            assert_eq!(
                songs_of(&conn, ALL_MEDIA),
                expected,
                "{moved:?} to {position}"
            );
            assert_no_gaps(&conn, ALL_MEDIA);
        }
    }

    #[test]
    fn a_block_move_only_touches_the_entries_between_the_old_and_the_new_place() {
        let (_dir, conn) = test_db();
        let ids = five_songs(&conn);
        conn.execute(
            "UPDATE folder_entries SET position = position + 100 WHERE id = ?1",
            [ids[4]],
        )
        .unwrap();

        move_to(&conn, ALL_MEDIA, &[ids[2], ids[3]], 1).unwrap();

        let after: Vec<i64> = ids.iter().map(|id| position_of(&conn, *id)).collect();
        assert_eq!(after, [0, 3, 1, 2, 104]);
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

        let moved = move_to(&conn, ALL_MEDIA, &[ids[3], ids[1], ids[3]], 0).unwrap();

        assert_eq!(moved, [ids[1], ids[3]]);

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

        assert_eq!(moved, [pop[2]]);
        assert_eq!(songs_of(&conn, "pop"), ["c", "a", "b"]);
        assert_eq!(songs_of(&conn, ALL_MEDIA), ["a", "b", "c", "d", "e"]);
        assert_eq!(move_to(&conn, "pop", &[], 1).unwrap(), []);
        assert_eq!(move_to(&conn, "pop", &[9_999], 1).unwrap(), []);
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

        let changed_folders = remove_songs(&conn, &["b"]).unwrap();

        assert_eq!(changed_folders, [ALL_MEDIA, "pop", "rock"]);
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
    fn the_folders_holding_songs_are_listed_once_in_id_order() {
        let (_dir, conn) = test_db();
        add_songs(&conn, &["a", "b", "c"]);
        add_folder(&conn, "rock");
        add_folder(&conn, "pop");
        add_folder(&conn, "empty");
        insert(&conn, ALL_MEDIA, 0, &["a", "b", "c"]).unwrap();
        insert(&conn, "rock", 0, &["a", "a"]).unwrap();
        insert(&conn, "pop", 0, &["b"]).unwrap();

        assert_eq!(
            folders_holding(&conn, &["a", "b"]).unwrap(),
            ["all-media", "pop", "rock"]
        );
        assert_eq!(
            folders_holding(&conn, &["c", "unknown"]).unwrap(),
            ["all-media"]
        );
        assert_eq!(
            folders_holding(&conn, &[] as &[&str]).unwrap(),
            Vec::<String>::new()
        );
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
            analysis_failed_key: None,
            analysis_failed_version: None,
            artwork_key: None,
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
        assert_eq!(move_to(&conn, ALL_MEDIA, &moved, 0).unwrap().len(), 2);
        let last_song = expected.pop().unwrap();
        let middle_song = expected.remove(60_000);
        expected.splice(0..0, [middle_song, last_song]);
        assert_eq!(songs_of(&conn, ALL_MEDIA), expected);
        assert_no_gaps(&conn, ALL_MEDIA);

        let entries = list(&conn, ALL_MEDIA, 0, 2).unwrap();
        let moved = [entries[0].id, entries[1].id];
        assert_eq!(move_to(&conn, ALL_MEDIA, &moved, 50_000).unwrap().len(), 2);
        let first_songs: Vec<String> = expected.drain(..2).collect();
        expected.splice(49_998..49_998, first_songs);
        assert_eq!(songs_of(&conn, ALL_MEDIA), expected);
        assert_no_gaps(&conn, ALL_MEDIA);
    }
}
