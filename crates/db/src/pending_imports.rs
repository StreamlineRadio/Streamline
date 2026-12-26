//! The `pending_imports` tables: files and folders that are still being added, so that adding
//! can go on after a quit.
//!
//! One pending import is one add by the user or a module: the paths they picked, and the folder and
//! spot they land at. Imports wait in the order they were created, those of the user first.

use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::Error;
use crate::folder_entries::MovedEntry;

/// What the user chose for a picked folder whose name a folder in the target already has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolderChoice {
    /// Make a new folder with this name, such as `Pop (1)`.
    Name(String),
    /// Add to the folder that is already there.
    Merge,
}

/// A file or folder the user picked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickedPath {
    pub path: String,
    /// `None` when the question was not asked: the path is a file, or its name is free.
    pub choice: Option<FolderChoice>,
}

/// A row of the `pending_imports` table with its picked paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingImport {
    pub id: i64,
    /// The folder the items land in. Deleting it deletes the import.
    pub target_folder_id: String,
    /// A module asked for it, and not the user.
    pub by_module: bool,
    /// The checkbox "Keep the subfolders as folders".
    pub keep_subfolders: bool,
    /// The last file path that was added.
    pub done_through: Option<String>,
    /// The entry below the line, which the items land above. Empty once that entry is gone.
    pub before_entry_id: Option<i64>,
    /// The last entry this import added, which the items land after. Empty once that entry is
    /// gone.
    pub last_entry_id: Option<i64>,
    /// In the order they are added.
    pub paths: Vec<PickedPath>,
}

/// What became of a folder on disk that the import made a folder for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportedFolder {
    Folder(String),
    /// The user deleted the folder meanwhile.
    Gone,
}

/// Saves a new import, with nothing added yet, and returns its id. `before_entry_id` is the
/// entry below the line the user dropped at, or `None` for the bottom. Run it inside a
/// transaction, as the writer does, so the import and its paths land together.
pub fn create(
    conn: &Connection,
    target_folder_id: &str,
    keep_subfolders: bool,
    before_entry_id: Option<i64>,
    paths: &[PickedPath],
) -> Result<i64, Error> {
    conn.execute(
        "INSERT INTO pending_imports (target_folder_id, keep_subfolders, before_entry_id)
         VALUES (?1, ?2, ?3)",
        params![target_folder_id, keep_subfolders, before_entry_id],
    )?;
    let id = conn.last_insert_rowid();
    let mut insert = conn.prepare(
        "INSERT INTO pending_import_paths (import_id, path, folder_name, merge)
         VALUES (?1, ?2, ?3, ?4)",
    )?;
    for picked in paths {
        let (folder_name, merge) = match &picked.choice {
            Some(FolderChoice::Name(name)) => (Some(name.as_str()), false),
            Some(FolderChoice::Merge) => (None, true),
            None => (None, false),
        };
        insert.execute(params![id, picked.path, folder_name, merge])?;
    }
    Ok(id)
}

/// Saves that a module asked for the import. [`create`] saves it as one of the user.
pub fn mark_by_module(conn: &Connection, id: i64) -> Result<(), Error> {
    conn.execute(
        "UPDATE pending_imports SET by_module = 1 WHERE id = ?1",
        [id],
    )?;
    Ok(())
}

/// The import with this id, if any.
pub fn get(conn: &Connection, id: i64) -> Result<Option<PendingImport>, Error> {
    let import = conn
        .query_row(
            "SELECT * FROM pending_imports WHERE id = ?1",
            [id],
            from_row,
        )
        .optional()?;
    import.map(|import| with_paths(conn, import)).transpose()
}

/// Every import in the order they wait: those of the user first, and then the oldest first.
pub fn list(conn: &Connection) -> Result<Vec<PendingImport>, Error> {
    let imports: Vec<PendingImport> = conn
        .prepare("SELECT * FROM pending_imports ORDER BY by_module, id")?
        .query_map([], from_row)?
        .collect::<Result<_, _>>()?;
    imports
        .into_iter()
        .map(|import| with_paths(conn, import))
        .collect()
}

/// Saves how far the import has come: the last file path that was added, and the last entry
/// it added. `None` for the entry keeps the one saved, for a step that added no entry.
/// Returns false when the import is gone.
pub fn save_progress(
    conn: &Connection,
    id: i64,
    done_through: &str,
    last_entry_id: Option<i64>,
) -> Result<bool, Error> {
    let saved = conn.execute(
        "UPDATE pending_imports
         SET done_through = ?2, last_entry_id = COALESCE(?3, last_entry_id)
         WHERE id = ?1",
        params![id, done_through, last_entry_id],
    )?;
    Ok(saved > 0)
}

/// Forgets the import, once it is done or stopped, with its paths and folders. Returns false
/// when the import is gone.
pub fn delete(conn: &Connection, id: i64) -> Result<bool, Error> {
    let deleted = conn.execute("DELETE FROM pending_imports WHERE id = ?1", [id])?;
    Ok(deleted > 0)
}

/// Empties the spot of every import into this folder, so that the rest of it goes to the
/// bottom. Returns how many imports there are.
pub fn clear_spots(conn: &Connection, target_folder_id: &str) -> Result<usize, Error> {
    Ok(conn.execute(
        "UPDATE pending_imports SET before_entry_id = NULL, last_entry_id = NULL
         WHERE target_folder_id = ?1",
        [target_folder_id],
    )?)
}

/// Where the next items of the import go in its target list: after the last entry it added,
/// else above the entry below the line, else at the bottom. An entry that is not in the target
/// list counts as gone.
pub fn spot_position(conn: &Connection, import: &PendingImport) -> Result<i64, Error> {
    let position_of = |entry_id: Option<i64>| -> Result<Option<i64>, Error> {
        let Some(entry_id) = entry_id else {
            return Ok(None);
        };
        Ok(conn
            .query_row(
                "SELECT position FROM folder_entries WHERE id = ?1 AND folder_id = ?2",
                params![entry_id, import.target_folder_id],
                |row| row.get(0),
            )
            .optional()?)
    };
    if let Some(position) = position_of(import.last_entry_id)? {
        return Ok(position + 1);
    }
    if let Some(position) = position_of(import.before_entry_id)? {
        return Ok(position);
    }
    crate::folder_entries::count(conn, &import.target_folder_id)
}

/// Where an import into a folder goes on in its list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportSpot {
    pub(crate) import_id: i64,
    before_entry_id: Option<i64>,
    last_entry_id: Option<i64>,
}

/// The spots of the imports into this folder.
pub fn spots(conn: &Connection, target_folder_id: &str) -> Result<Vec<ImportSpot>, Error> {
    let spots = conn
        .prepare(
            "SELECT id, before_entry_id, last_entry_id FROM pending_imports
             WHERE target_folder_id = ?1",
        )?
        .query_map([target_folder_id], |row| {
            Ok(ImportSpot {
                import_id: row.get("id")?,
                before_entry_id: row.get("before_entry_id")?,
                last_entry_id: row.get("last_entry_id")?,
            })
        })?
        .collect::<Result<_, _>>()?;
    Ok(spots)
}

/// The imports that went on in another folder when theirs merged into it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FollowedImports {
    /// The imports into the folder, with the spots they had there.
    pub(crate) target_of: Vec<ImportSpot>,
    /// The folders on disk that had become the folder, each with its import.
    pub(crate) made_from: Vec<(i64, String)>,
}

/// Points the imports into `from_folder_id`, and the folders on disk that became it, at
/// `to_folder_id`, for a merge that is about to delete `from_folder_id`. `spots` are its [`spots`]
/// from before its entries moved, and each goes along with its entry in `moved`. Returns what it
/// pointed there, for [`follow_back`].
pub fn follow_merge(
    conn: &Connection,
    from_folder_id: &str,
    to_folder_id: &str,
    spots: Vec<ImportSpot>,
    moved: &[MovedEntry],
) -> Result<FollowedImports, Error> {
    let moved_to = |entry_id: Option<i64>| {
        let entry = moved.iter().find(|entry| Some(entry.before) == entry_id)?;
        Some(entry.after)
    };
    for spot in &spots {
        conn.execute(
            "UPDATE pending_imports
             SET target_folder_id = ?2, before_entry_id = ?3, last_entry_id = ?4 WHERE id = ?1",
            params![
                spot.import_id,
                to_folder_id,
                moved_to(spot.before_entry_id),
                moved_to(spot.last_entry_id)
            ],
        )?;
    }
    let made_from = conn
        .prepare(
            "UPDATE pending_import_folders SET folder_id = ?2 WHERE folder_id = ?1
             RETURNING import_id, disk_path",
        )?
        .query_map(params![from_folder_id, to_folder_id], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?
        .collect::<Result<_, _>>()?;
    Ok(FollowedImports {
        target_of: spots,
        made_from,
    })
}

/// Points what [`follow_merge`] took along back at `folder_id`, once that has its entries back, for a
/// merge that is undone. An import that is gone is skipped, and so is an entry of a spot.
pub fn follow_back(
    conn: &Connection,
    imports: &FollowedImports,
    folder_id: &str,
) -> Result<(), Error> {
    for spot in &imports.target_of {
        conn.execute(
            "UPDATE pending_imports SET target_folder_id = ?2,
                 before_entry_id = (SELECT id FROM folder_entries WHERE id = ?3),
                 last_entry_id = (SELECT id FROM folder_entries WHERE id = ?4)
             WHERE id = ?1",
            params![
                spot.import_id,
                folder_id,
                spot.before_entry_id,
                spot.last_entry_id
            ],
        )?;
    }
    for (import_id, disk_path) in &imports.made_from {
        conn.execute(
            "UPDATE pending_import_folders SET folder_id = ?3
             WHERE import_id = ?1 AND disk_path = ?2",
            params![import_id, disk_path, folder_id],
        )?;
    }
    Ok(())
}

/// Saves that the folder on disk became this folder. A folder on disk becomes one folder per
/// import.
pub fn set_imported_folder(
    conn: &Connection,
    import_id: i64,
    disk_path: &str,
    folder_id: &str,
) -> Result<(), Error> {
    conn.execute(
        "INSERT INTO pending_import_folders (import_id, disk_path, folder_id) VALUES (?1, ?2, ?3)",
        params![import_id, disk_path, folder_id],
    )?;
    Ok(())
}

/// What became of the folder on disk, or `None` when the import has not made a folder for it.
pub fn imported_folder(
    conn: &Connection,
    import_id: i64,
    disk_path: &str,
) -> Result<Option<ImportedFolder>, Error> {
    let folder_id: Option<Option<String>> = conn
        .query_row(
            "SELECT folder_id FROM pending_import_folders WHERE import_id = ?1 AND disk_path = ?2",
            params![import_id, disk_path],
            |row| row.get(0),
        )
        .optional()?;
    Ok(folder_id.map(|folder_id| match folder_id {
        Some(folder_id) => ImportedFolder::Folder(folder_id),
        None => ImportedFolder::Gone,
    }))
}

fn from_row(row: &Row<'_>) -> rusqlite::Result<PendingImport> {
    Ok(PendingImport {
        id: row.get("id")?,
        target_folder_id: row.get("target_folder_id")?,
        by_module: row.get("by_module")?,
        keep_subfolders: row.get("keep_subfolders")?,
        done_through: row.get("done_through")?,
        before_entry_id: row.get("before_entry_id")?,
        last_entry_id: row.get("last_entry_id")?,
        paths: Vec::new(),
    })
}

fn with_paths(conn: &Connection, mut import: PendingImport) -> Result<PendingImport, Error> {
    import.paths = conn
        .prepare(
            "SELECT path, folder_name, merge FROM pending_import_paths
             WHERE import_id = ?1 ORDER BY id",
        )?
        .query_map([import.id], |row| {
            let folder_name: Option<String> = row.get("folder_name")?;
            let merge: bool = row.get("merge")?;
            let choice = match (folder_name, merge) {
                (Some(name), _) => Some(FolderChoice::Name(name)),
                (None, true) => Some(FolderChoice::Merge),
                (None, false) => None,
            };
            Ok(PickedPath {
                path: row.get("path")?,
                choice,
            })
        })?
        .collect::<Result<_, _>>()?;
    Ok(import)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::folders::{self, ALL_MEDIA, Folder};
    use crate::{folder_entries, test_db};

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

    fn add_entries(conn: &Connection, folder_id: &str, count: usize) -> Vec<i64> {
        let song_ids: Vec<String> = (0..count)
            .map(|index| format!("{folder_id}-{index}"))
            .collect();
        for song_id in &song_ids {
            conn.execute(
                "INSERT INTO songs (id, path, file_size, file_mtime, added_at)
                 VALUES (?1, '/music/' || ?1 || '.mp3', 1, 1, 0)",
                [song_id],
            )
            .unwrap();
        }
        folder_entries::insert(conn, folder_id, 0, &song_ids).unwrap()
    }

    fn picked(path: &str, choice: Option<FolderChoice>) -> PickedPath {
        PickedPath {
            path: path.to_string(),
            choice,
        }
    }

    fn spot(conn: &Connection, id: i64) -> (Option<i64>, Option<i64>) {
        let import = get(conn, id).unwrap().unwrap();
        (import.before_entry_id, import.last_entry_id)
    }

    #[test]
    fn an_import_is_read_back_with_its_paths_in_order() {
        let (_dir, conn) = test_db();
        add_folder(&conn, "pop");
        let entries = add_entries(&conn, "pop", 1);
        let paths = [
            picked("/music/b", Some(FolderChoice::Name("b (1)".to_string()))),
            picked("/music/a.mp3", None),
            picked("/music/c", Some(FolderChoice::Merge)),
        ];

        let id = create(&conn, "pop", true, Some(entries[0]), &paths).unwrap();

        assert_eq!(
            get(&conn, id).unwrap(),
            Some(PendingImport {
                id,
                target_folder_id: "pop".to_string(),
                by_module: false,
                keep_subfolders: true,
                done_through: None,
                before_entry_id: Some(entries[0]),
                last_entry_id: None,
                paths: paths.to_vec(),
            })
        );
        assert_eq!(get(&conn, id + 1).unwrap(), None);
    }

    #[test]
    fn imports_of_the_user_are_listed_before_those_of_modules_and_both_oldest_first() {
        let (_dir, conn) = test_db();
        assert_eq!(list(&conn).unwrap(), []);

        let [first, second, third, fourth] =
            [(); 4].map(|()| create(&conn, ALL_MEDIA, false, None, &[]).unwrap());
        for id in [first, third] {
            mark_by_module(&conn, id).unwrap();
        }

        let listed: Vec<(i64, bool)> = list(&conn)
            .unwrap()
            .iter()
            .map(|import| (import.id, import.by_module))
            .collect();
        assert_eq!(
            listed,
            [
                (second, false),
                (fourth, false),
                (first, true),
                (third, true)
            ]
        );
    }

    #[test]
    fn an_import_needs_an_existing_target_and_spot() {
        let (_dir, conn) = test_db();
        let paths = [picked("/a", None)];

        assert!(matches!(
            create(&conn, "nope", false, None, &paths),
            Err(Error::Sqlite(_))
        ));
        assert!(matches!(
            create(&conn, ALL_MEDIA, false, Some(9_999), &paths),
            Err(Error::Sqlite(_))
        ));
        assert_eq!(list(&conn).unwrap(), []);
    }

    #[test]
    fn progress_is_saved_and_a_step_without_an_entry_keeps_the_last_one() {
        let (_dir, conn) = test_db();
        let entries = add_entries(&conn, ALL_MEDIA, 2);
        let id = create(&conn, ALL_MEDIA, false, None, &[picked("/a", None)]).unwrap();

        assert!(save_progress(&conn, id, "/a/1.mp3", Some(entries[0])).unwrap());
        let import = get(&conn, id).unwrap().unwrap();
        assert_eq!(import.done_through.as_deref(), Some("/a/1.mp3"));
        assert_eq!(import.last_entry_id, Some(entries[0]));

        assert!(save_progress(&conn, id, "/a/2.mp3", None).unwrap());
        let import = get(&conn, id).unwrap().unwrap();
        assert_eq!(import.done_through.as_deref(), Some("/a/2.mp3"));
        assert_eq!(import.last_entry_id, Some(entries[0]));

        assert!(save_progress(&conn, id, "/a/3.mp3", Some(entries[1])).unwrap());
        assert_eq!(
            get(&conn, id).unwrap().unwrap().last_entry_id,
            Some(entries[1])
        );
        assert!(!save_progress(&conn, id + 1, "/a/1.mp3", None).unwrap());
    }

    #[test]
    fn deleting_an_import_removes_its_paths_and_folders() {
        let (_dir, conn) = test_db();
        add_folder(&conn, "made");
        let id = create(&conn, ALL_MEDIA, true, None, &[picked("/a", None)]).unwrap();
        set_imported_folder(&conn, id, "/a", "made").unwrap();

        assert!(delete(&conn, id).unwrap());

        assert_eq!(get(&conn, id).unwrap(), None);
        assert_eq!(imported_folder(&conn, id, "/a").unwrap(), None);
        let paths: i64 = conn
            .query_row("SELECT COUNT(*) FROM pending_import_paths", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(paths, 0);
        assert!(!delete(&conn, id).unwrap());
    }

    #[test]
    fn deleting_the_target_folder_deletes_the_import() {
        let (_dir, conn) = test_db();
        add_folder(&conn, "pop");
        create(&conn, "pop", false, None, &[picked("/a", None)]).unwrap();
        let kept = create(&conn, ALL_MEDIA, false, None, &[picked("/b", None)]).unwrap();

        folders::delete(&conn, "pop").unwrap();

        let ids: Vec<i64> = list(&conn)
            .unwrap()
            .iter()
            .map(|import| import.id)
            .collect();
        assert_eq!(ids, [kept]);
    }

    #[test]
    fn each_part_of_the_spot_becomes_empty_when_its_entry_is_removed() {
        let (_dir, conn) = test_db();
        let entries = add_entries(&conn, ALL_MEDIA, 4);
        let id = create(
            &conn,
            ALL_MEDIA,
            false,
            Some(entries[3]),
            &[picked("/a", None)],
        )
        .unwrap();
        save_progress(&conn, id, "/a/1.mp3", Some(entries[1])).unwrap();
        assert_eq!(spot(&conn, id), (Some(entries[3]), Some(entries[1])));

        folder_entries::remove(&conn, ALL_MEDIA, &[entries[3], entries[0]]).unwrap();
        assert_eq!(spot(&conn, id), (None, Some(entries[1])));

        folder_entries::remove(&conn, ALL_MEDIA, &[entries[1]]).unwrap();
        assert_eq!(spot(&conn, id), (None, None));
    }

    #[test]
    fn the_spot_becomes_empty_when_the_song_leaves_the_library() {
        let (_dir, conn) = test_db();
        add_folder(&conn, "pop");
        let entries = add_entries(&conn, "pop", 2);
        let id = create(&conn, "pop", false, Some(entries[0]), &[picked("/a", None)]).unwrap();

        folder_entries::remove_songs(&conn, &["pop-1"]).unwrap();
        assert_eq!(spot(&conn, id), (Some(entries[0]), None));

        folder_entries::remove_songs(&conn, &["pop-0"]).unwrap();
        assert_eq!(spot(&conn, id), (None, None));
    }

    #[test]
    fn clearing_the_spots_of_a_folder_leaves_the_progress_and_other_folders_alone() {
        let (_dir, conn) = test_db();
        add_folder(&conn, "pop");
        let all = add_entries(&conn, ALL_MEDIA, 1);
        let pop = add_entries(&conn, "pop", 2);
        let into_pop = create(&conn, "pop", false, Some(pop[0]), &[picked("/a", None)]).unwrap();
        save_progress(&conn, into_pop, "/a/1.mp3", Some(pop[1])).unwrap();
        let into_all =
            create(&conn, ALL_MEDIA, false, Some(all[0]), &[picked("/b", None)]).unwrap();

        assert_eq!(clear_spots(&conn, "pop").unwrap(), 1);

        assert_eq!(spot(&conn, into_pop), (None, None));
        assert_eq!(
            get(&conn, into_pop)
                .unwrap()
                .unwrap()
                .done_through
                .as_deref(),
            Some("/a/1.mp3")
        );
        assert_eq!(spot(&conn, into_all), (Some(all[0]), None));
        assert_eq!(clear_spots(&conn, "nope").unwrap(), 0);
    }

    #[test]
    fn the_next_items_go_after_the_last_added_entry_else_above_the_line_else_at_the_bottom() {
        let (_dir, conn) = test_db();
        add_folder(&conn, "pop");
        let entries = add_entries(&conn, "pop", 4);
        let other = add_entries(&conn, ALL_MEDIA, 1);
        let id = create(&conn, "pop", false, Some(entries[1]), &[picked("/a", None)]).unwrap();
        let position =
            |conn: &Connection| spot_position(conn, &get(conn, id).unwrap().unwrap()).unwrap();
        assert_eq!(position(&conn), 1);

        save_progress(&conn, id, "/a/1.mp3", Some(entries[2])).unwrap();
        assert_eq!(position(&conn), 3);

        folder_entries::move_to(&conn, "pop", &[entries[2]], 0).unwrap();
        assert_eq!(position(&conn), 1);

        save_progress(&conn, id, "/a/2.mp3", Some(other[0])).unwrap();
        assert_eq!(position(&conn), 2, "an entry of another list is no spot");

        folder_entries::remove(&conn, "pop", &[entries[1]]).unwrap();
        assert_eq!(position(&conn), 3);
    }

    #[test]
    fn a_folder_the_import_made_is_remembered_and_then_remembered_as_gone() {
        let (_dir, conn) = test_db();
        add_folder(&conn, "made");
        let id = create(&conn, ALL_MEDIA, true, None, &[picked("/a", None)]).unwrap();
        assert_eq!(imported_folder(&conn, id, "/a").unwrap(), None);

        set_imported_folder(&conn, id, "/a", "made").unwrap();
        assert_eq!(
            imported_folder(&conn, id, "/a").unwrap(),
            Some(ImportedFolder::Folder("made".to_string()))
        );
        assert_eq!(imported_folder(&conn, id, "/a/sub").unwrap(), None);

        folders::delete(&conn, "made").unwrap();
        assert_eq!(
            imported_folder(&conn, id, "/a").unwrap(),
            Some(ImportedFolder::Gone)
        );
        assert!(get(&conn, id).unwrap().is_some());
    }

    #[test]
    fn imports_and_their_folders_follow_a_merge_and_others_stay() {
        let (_dir, conn) = test_db();
        for id in ["old", "merged", "other"] {
            add_folder(&conn, id);
        }
        let into_old = create(&conn, "old", true, None, &[]).unwrap();
        let into_other = create(&conn, "other", true, None, &[]).unwrap();
        set_imported_folder(&conn, into_other, "/disk/old", "old").unwrap();
        set_imported_folder(&conn, into_other, "/disk/other", "other").unwrap();

        let spots = spots(&conn, "old").unwrap();
        follow_merge(&conn, "old", "merged", spots, &[]).unwrap();
        crate::folders::delete(&conn, "old").unwrap();

        assert_eq!(
            get(&conn, into_old).unwrap().unwrap().target_folder_id,
            "merged"
        );
        assert_eq!(
            get(&conn, into_other).unwrap().unwrap().target_folder_id,
            "other"
        );
        assert_eq!(
            imported_folder(&conn, into_other, "/disk/old").unwrap(),
            Some(ImportedFolder::Folder("merged".to_string()))
        );
        assert_eq!(
            imported_folder(&conn, into_other, "/disk/other").unwrap(),
            Some(ImportedFolder::Folder("other".to_string()))
        );
    }

    #[test]
    fn a_folder_on_disk_becomes_one_folder_for_an_import() {
        let (_dir, conn) = test_db();
        add_folder(&conn, "made");
        add_folder(&conn, "other");
        let id = create(&conn, ALL_MEDIA, true, None, &[picked("/a", None)]).unwrap();
        set_imported_folder(&conn, id, "/a", "made").unwrap();

        let twice = set_imported_folder(&conn, id, "/a", "other");

        assert!(matches!(twice, Err(Error::Sqlite(_))));
        assert_eq!(
            imported_folder(&conn, id, "/a").unwrap(),
            Some(ImportedFolder::Folder("made".to_string()))
        );
    }

    #[test]
    fn a_folder_that_is_not_there_cannot_be_the_result() {
        let (_dir, conn) = test_db();
        let id = create(&conn, ALL_MEDIA, true, None, &[picked("/a", None)]).unwrap();

        let refused = set_imported_folder(&conn, id, "/a", "nope");

        assert!(matches!(refused, Err(Error::Sqlite(_))));
        assert_eq!(imported_folder(&conn, id, "/a").unwrap(), None);
    }
}
