//! What adds did with a folder that others merged into since that merge, for its undo. Also with a
//! folder that songs were moved or added to: those are entries that came into it as well. And which
//! entries they and modules made in a folder that songs left, as those songs may come back to it.
//!
//! The tables are temporary ones of the writer's connection. They change in the transactions of the
//! merge or move, the batches of the adds and the undo, and they are gone after a restart, as the
//! undo is.

use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, params};

use crate::Error;
use crate::folder_entries::MovedEntry;
use crate::pending_imports::FollowedImports;

pub(crate) const TABLES: &str = "
    CREATE TEMP TABLE merged_entries (
        -- An entry that came into its folder with the merge or move.
        id INTEGER PRIMARY KEY,
        -- An add into that folder found its file there already, as this entry.
        wanted INTEGER NOT NULL DEFAULT 0
    );
    CREATE TEMP TABLE followed_adds (
        import_id INTEGER NOT NULL,
        -- The folder on disk that had become the folder that merged, or NULL for an add into it.
        disk_path TEXT,
        -- The add brought something for the folder that merged.
        has_added INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY (import_id, disk_path)
    );
    CREATE TEMP TABLE left_folder (
        -- The folder that songs left, when the undo puts songs back.
        folder_id TEXT NOT NULL
    );
    CREATE TEMP TABLE made_entries (
        -- An entry that an add or a module made in that folder.
        id INTEGER PRIMARY KEY,
        by_module INTEGER NOT NULL
    );";

/// Forgets the merge or the change of songs that was watched, for the next one.
pub fn forget(conn: &Connection) -> Result<(), Error> {
    conn.execute_batch(
        "DELETE FROM merged_entries; DELETE FROM followed_adds;
         DELETE FROM left_folder; DELETE FROM made_entries;",
    )?;
    Ok(())
}

/// Watches what adds do with a folder that merged from now on: its entries, and the adds that went
/// on in the folder it merged into. The folders that merged inside it are watched next to it.
pub fn watch(
    conn: &Connection,
    entries: &[MovedEntry],
    imports: &FollowedImports,
) -> Result<(), Error> {
    watch_entries(conn, entries.iter().map(|entry| entry.after))?;
    let mut insert_add =
        conn.prepare("INSERT INTO followed_adds (import_id, disk_path) VALUES (?1, ?2)")?;
    for spot in &imports.target_of {
        insert_add.execute(params![spot.import_id, None::<&str>])?;
    }
    for (import_id, disk_path) in &imports.made_from {
        insert_add.execute(params![import_id, disk_path])?;
    }
    Ok(())
}

/// Watches what adds do from now on with the entries `came_in`, which songs got in the list they were
/// moved or added to, and with the folder that songs left. It forgets what was watched.
pub fn watch_songs(
    conn: &Connection,
    came_in: &[i64],
    left_folder_id: Option<&str>,
) -> Result<(), Error> {
    forget(conn)?;
    watch_entries(conn, came_in.iter().copied())?;
    if let Some(folder_id) = left_folder_id {
        conn.execute(
            "INSERT INTO left_folder (folder_id) VALUES (?1)",
            [folder_id],
        )?;
    }
    Ok(())
}

/// The entries that came into a list and are still there, with that list. A merge takes them all to
/// one other list. `None` when they are all gone.
pub fn came_in(conn: &Connection) -> Result<Option<(String, Vec<i64>)>, Error> {
    let mut entries = conn.prepare(
        "SELECT id, entry.folder_id FROM merged_entries JOIN folder_entries AS entry USING (id)",
    )?;
    let mut rows = entries.query([])?;
    let mut found: Option<(String, Vec<i64>)> = None;
    while let Some(row) = rows.next()? {
        let entry_id = row.get("id")?;
        match &mut found {
            Some((_, entry_ids)) => entry_ids.push(entry_id),
            None => found = Some((row.get("folder_id")?, vec![entry_id])),
        }
    }
    Ok(found)
}

/// Whether one of these entries came into a list, also when it is gone by now.
pub fn any_came_in(conn: &Connection, entry_ids: &[i64]) -> Result<bool, Error> {
    let mut came_in = conn.prepare("SELECT 1 FROM merged_entries WHERE id = ?1")?;
    for entry_id in entry_ids {
        if came_in.exists([entry_id])? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Goes on with the entries that a merge gave other ids.
pub fn follow_merge(conn: &Connection, moved: &[MovedEntry]) -> Result<(), Error> {
    let mut follow = conn.prepare("UPDATE merged_entries SET id = ?2 WHERE id = ?1")?;
    for entry in moved {
        follow.execute([entry.before, entry.after])?;
    }
    Ok(())
}

fn watch_entries(conn: &Connection, entry_ids: impl Iterator<Item = i64>) -> Result<(), Error> {
    let mut insert_entry = conn.prepare("INSERT INTO merged_entries (id) VALUES (?1)")?;
    for entry_id in entry_ids {
        insert_entry.execute([entry_id])?;
    }
    Ok(())
}

/// Notes a file of an add, before it lands in the list `folder_id` or stays out because the list
/// has it. `disk_path` is the folder on disk that became this list, or `None` for the target.
pub fn note_song(
    conn: &Connection,
    import_id: i64,
    disk_path: Option<&str>,
    folder_id: &str,
    song_id: &str,
) -> Result<(), Error> {
    let is_followed: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM followed_adds WHERE import_id = ?1 AND disk_path IS ?2)",
        params![import_id, disk_path],
        |row| row.get(0),
    )?;
    if !is_followed {
        conn.execute(
            "UPDATE merged_entries SET wanted = 1 WHERE id IN (
                 SELECT id FROM folder_entries WHERE folder_id = ?1 AND song_id = ?2
             )",
            [folder_id, song_id],
        )?;
        return Ok(());
    }
    let came_with_the_merge: bool = conn.query_row(
        "SELECT EXISTS (
             SELECT 1 FROM folder_entries JOIN merged_entries USING (id)
             WHERE folder_id = ?1 AND song_id = ?2
         )",
        [folder_id, song_id],
        |row| row.get(0),
    )?;
    if !came_with_the_merge {
        note_addition(conn, import_id, disk_path)?;
    }
    Ok(())
}

/// Notes the entries that an add or a module made in the list, when that is the folder that songs left.
pub fn note_entries(
    conn: &Connection,
    folder_id: &str,
    entry_ids: &[i64],
    by_module: bool,
) -> Result<(), Error> {
    let is_left_folder: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM left_folder WHERE folder_id = ?1)",
        [folder_id],
        |row| row.get(0),
    )?;
    if is_left_folder {
        let mut insert =
            conn.prepare("INSERT INTO made_entries (id, by_module) VALUES (?1, ?2)")?;
        for entry_id in entry_ids {
            insert.execute(params![entry_id, by_module])?;
        }
    }
    Ok(())
}

/// The entries that adds made in the folder since songs left it, by song. Also the ones that came
/// into it with those songs, when the folder they moved to merged into this one.
pub(crate) fn made_or_came_in(
    conn: &Connection,
    folder_id: &str,
) -> Result<HashMap<String, Vec<i64>>, Error> {
    by_song(
        conn,
        folder_id,
        "SELECT id FROM made_entries WHERE NOT by_module UNION ALL SELECT id FROM merged_entries",
    )
}

/// The entries that modules made in the folder since songs left it, by song.
pub(crate) fn made_by_modules(
    conn: &Connection,
    folder_id: &str,
) -> Result<HashMap<String, Vec<i64>>, Error> {
    by_song(
        conn,
        folder_id,
        "SELECT id FROM made_entries WHERE by_module",
    )
}

/// How many entries modules made in the folder since songs left it, also the ones that are gone.
pub(crate) fn count_by_modules(conn: &Connection) -> Result<usize, Error> {
    let made: i64 = conn.query_row(
        "SELECT COUNT(*) FROM made_entries WHERE by_module",
        [],
        |row| row.get(0),
    )?;
    Ok(made as usize)
}

/// The entries of the folder that `entry_ids` selects, by song. The unary plus makes SQLite look those
/// up, instead of reading the whole folder.
fn by_song(
    conn: &Connection,
    folder_id: &str,
    entry_ids: &str,
) -> Result<HashMap<String, Vec<i64>>, Error> {
    let mut there = conn.prepare(&format!(
        "SELECT entry.id, entry.song_id FROM folder_entries AS entry
         WHERE +entry.folder_id = ?1 AND entry.id IN ({entry_ids})"
    ))?;
    let mut rows = there.query([folder_id])?;
    let mut entries: HashMap<String, Vec<i64>> = HashMap::new();
    while let Some(row) = rows.next()? {
        entries
            .entry(row.get("song_id")?)
            .or_default()
            .push(row.get("id")?);
    }
    Ok(entries)
}

/// Notes that the add brings something new for the folder that `disk_path` became, or for its target
/// for `None`: a song, or a folder in it.
pub fn note_addition(
    conn: &Connection,
    import_id: i64,
    disk_path: Option<&str>,
) -> Result<(), Error> {
    conn.execute(
        "UPDATE followed_adds SET has_added = 1 WHERE import_id = ?1 AND disk_path IS ?2",
        params![import_id, disk_path],
    )?;
    Ok(())
}

/// Whether an add brought something for a folder that merged, which went to the other one.
pub fn any_added(conn: &Connection) -> Result<bool, Error> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM followed_adds WHERE has_added)",
        [],
        |row| row.get(0),
    )?)
}

/// The entries that came into the folder with the merge or move and that it keeps after the undo:
/// one for each song that an add found there and that the folder has no entry of its own for.
pub(crate) fn wanted_in(conn: &Connection, folder_id: &str) -> Result<HashSet<i64>, Error> {
    let entry_ids = conn
        .prepare(
            "SELECT MIN(entry.id) FROM folder_entries AS entry JOIN merged_entries USING (id)
             WHERE entry.folder_id = ?1 AND wanted AND NOT EXISTS (
                 SELECT 1 FROM folder_entries AS own
                 WHERE own.folder_id = ?1 AND own.song_id = entry.song_id
                 AND own.id NOT IN (SELECT id FROM merged_entries)
             )
             GROUP BY entry.song_id",
        )?
        .query_map([folder_id], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    Ok(entry_ids)
}
