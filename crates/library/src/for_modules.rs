//! What a module does with folders and songs, where that differs from what the user does in the
//! Library window. A module has limits and no Undo, and the Undo of the user stays while it fits, see
//! [`crate::user_undo`].

use std::collections::HashMap;

use serde_json::json;
use streamline_db::folder_entries::{self, MovedEntry};
use streamline_db::folders::{self, ALL_MEDIA, Folder};
use streamline_db::{Connection, Error, merged_adds};

use crate::entries::{changed_if, existing_list, transfer_to};
use crate::folders::{
    clash_error, create, folder_to_move, folder_to_rename, new_folder, trimmed_name,
};
use crate::user_undo::{Touched, UserUndo};
use crate::{Changed, Library, Spot, Transfer, folder_json};

/// A module makes no folder in a library that has this many. Every window gets the whole tree with
/// every change of it.
pub const MAX_FOLDERS_FOR_MODULES: usize = 10_000;

/// The most levels that a module puts folders at. The JSON of the tree has two levels for each of
/// them, and serde_json, which the logic of a module reads it with, takes 127.
const MAX_FOLDER_LEVELS_FOR_MODULES: usize = 32;

/// The most bytes that a module makes the JSON of the tree, which every module that follows the library
/// gets whole. The logic of a module has 16 MiB for all of its memory.
const MAX_TREE_BYTES_FOR_MODULES: usize = 1 << 20;

impl Library {
    /// Creates a folder as [`Library::create_folder`] does, within the limits for modules.
    pub fn create_folder_for_module(
        &self,
        parent_id: Option<&str>,
        name: &str,
    ) -> Result<String, Error> {
        let folder = new_folder(parent_id, name)?;
        self.change(move |conn| {
            create(conn, &folder)?;
            let tree = folders::list(conn)?;
            if tree.len() > MAX_FOLDERS_FOR_MODULES {
                return Err(Error::TooManyFolders);
            }
            refuse_too_deep(&tree, &folder.id)?;
            refuse_too_large(&tree)?;
            Ok(Changed::with_tree(folder.id, tree))
        })
    }

    /// Renames a folder as [`Library::rename_folder`] does, within the limits for modules. A name that a
    /// folder there has already is refused. A tree that is too large already can still get shorter
    /// names.
    pub fn rename_folder_for_module(&self, folder_id: &str, name: &str) -> Result<(), Error> {
        let (folder_id, name) = (folder_id.to_owned(), trimmed_name(name)?);
        self.change(move |conn| {
            let old = folder_to_rename(conn, &folder_id)?;
            let renamed = Folder {
                name,
                ..old.clone()
            };
            if renamed == old {
                return Ok(Changed::lists((), Vec::new()));
            }
            let parent_id = old.parent_id.as_deref();
            folders::rename(conn, &folder_id, &renamed.name)
                .map_err(|err| clash_error(conn, parent_id, &renamed.name, err))?;
            let tree = folders::list(conn)?;
            if json_bytes(&renamed) > json_bytes(&old) {
                refuse_too_large(&tree)?;
            }
            Ok(Changed::with_tree((), tree))
        })
    }

    /// Moves a folder into `parent_id`, or to the top level for `None`, as
    /// [`Library::move_folder`] does: above the folder `before_id` there, or to the bottom. It
    /// never merges, and a name that a folder there has already is refused.
    pub fn move_folder_for_module(
        &self,
        folder_id: &str,
        parent_id: Option<&str>,
        before_id: Option<&str>,
    ) -> Result<(), Error> {
        let folder_id = folder_id.to_owned();
        let (parent_id, before_id) = (parent_id.map(str::to_owned), before_id.map(str::to_owned));
        self.change_for_module(move |conn, undo| {
            let parent_id = parent_id.as_deref();
            let folder = folder_to_move(conn, &folder_id, parent_id)?;
            let old_tree = folders::list(conn)?;
            folders::place(conn, &folder_id, parent_id, before_id.as_deref())
                .map_err(|err| clash_error(conn, parent_id, &folder.name, err))?;
            let tree = folders::list(conn)?;
            if tree == old_tree {
                return Ok(Changed::lists((), Vec::new()));
            }
            refuse_too_deep(&tree, &folder_id)?;
            Ok(Changed {
                undo: undo.after(conn, &Touched::MovedFolder(&folder_id))?,
                ..Changed::with_tree((), tree)
            })
        })
    }

    /// Adds an entry for each song at a spot of a folder, in the order given, and returns their ids
    /// in that order. A song that isn't in the library is skipped, and has `None`. All media has
    /// every song already, so it is refused with [`Error::AlreadyInLibrary`].
    pub fn add_songs(
        &self,
        folder_id: &str,
        song_ids: &[String],
        spot: Spot,
    ) -> Result<Vec<Option<i64>>, Error> {
        let (folder_id, song_ids) = (folder_id.to_owned(), song_ids.to_vec());
        self.change_for_module(move |conn, undo| {
            existing_list(conn, &folder_id)?;
            if folder_id == ALL_MEDIA {
                return Err(Error::AlreadyInLibrary);
            }
            let in_library = folder_entries::are_in_library(conn, &song_ids)?;
            let songs: Vec<&String> = song_ids
                .iter()
                .zip(&in_library)
                .filter_map(|(song_id, is_in_library)| is_in_library.then_some(song_id))
                .collect();
            let position = spot.position(conn, &folder_id)?;
            let entry_ids = folder_entries::insert(conn, &folder_id, position, &songs)?;
            merged_adds::note_entries(conn, &folder_id, &entry_ids, true)?;
            let undo = undo.after(conn, &Touched::Nothing)?;
            let lists = changed_if(!entry_ids.is_empty(), [folder_id]);
            let mut entry_ids = entry_ids.into_iter();
            let added = in_library
                .into_iter()
                .map(|is_in_library| is_in_library.then(|| entry_ids.next()).flatten())
                .collect();
            Ok(Changed {
                undo,
                ..Changed::lists(added, lists)
            })
        })
    }

    /// Moves entries as [`Library::transfer_entries`] does with [`Transfer::Move`].
    pub fn move_entries_for_module(
        &self,
        from_folder_id: &str,
        entry_ids: &[i64],
        to_folder_id: &str,
        spot: Spot,
    ) -> Result<Vec<MovedEntry>, Error> {
        let (from, to) = (from_folder_id.to_owned(), to_folder_id.to_owned());
        let entry_ids = entry_ids.to_vec();
        self.change_for_module(move |conn, undo| {
            let entries = folder_entries::entries_of(conn, &from, &entry_ids)?;
            let (moved, lists) = transfer_to(conn, &from, &entries, &to, spot, Transfer::Move)?;
            if from != to {
                let new_ids: Vec<i64> = moved.iter().map(|entry| entry.after).collect();
                merged_adds::note_entries(conn, &to, &new_ids, true)?;
            }
            let entry_ids: Vec<i64> = entries.iter().map(|entry| entry.id).collect();
            // Not when they are in that place already, and not out of All media, where they stay.
            let touched = if lists.contains(&from) {
                Touched::Entries(&entry_ids)
            } else {
                Touched::Nothing
            };
            Ok(Changed {
                undo: undo.after(conn, &touched)?,
                ..Changed::lists(moved, lists)
            })
        })
    }

    /// Removes entries as [`Library::remove_entries`] does.
    pub fn remove_entries_for_module(
        &self,
        folder_id: &str,
        entry_ids: &[i64],
    ) -> Result<(), Error> {
        let (folder_id, entry_ids) = (folder_id.to_owned(), entry_ids.to_vec());
        self.change_for_module(move |conn, undo| {
            if folder_id == ALL_MEDIA {
                let song_ids = folder_entries::song_ids_of(conn, ALL_MEDIA, &entry_ids)?;
                return remove_songs(conn, undo, &song_ids);
            }
            let there: Vec<i64> = folder_entries::entries_of(conn, &folder_id, &entry_ids)?
                .into_iter()
                .map(|entry| entry.id)
                .collect();
            folder_entries::remove(conn, &folder_id, &there)?;
            Ok(Changed {
                undo: undo.after(conn, &Touched::Entries(&there))?,
                ..Changed::lists((), changed_if(!there.is_empty(), [folder_id]))
            })
        })
    }

    /// Removes items from the library as [`Library::remove_from_library`] does.
    pub fn remove_from_library_for_module(&self, song_ids: &[String]) -> Result<(), Error> {
        let song_ids = song_ids.to_vec();
        self.change_for_module(move |conn, undo| remove_songs(conn, undo, &song_ids))
    }

    /// Deletes a folder as [`Library::delete_folder`] does.
    pub fn delete_folder_for_module(&self, folder_id: &str) -> Result<(), Error> {
        let folder_id = folder_id.to_owned();
        self.change_for_module(move |conn, undo| {
            let undo = undo.after(conn, &Touched::DeletedFolder(&folder_id))?;
            if !folders::delete(conn, &folder_id)? {
                return Err(Error::FolderNotFound);
            }
            Ok(Changed {
                undo,
                ..Changed::tree(conn, (), Vec::new())?
            })
        })
    }

    /// As [`Library::change`], for a change that can end the Undo of the user, which it gets. No other
    /// change comes in between.
    fn change_for_module<T: Send + 'static>(
        &self,
        write: impl FnOnce(&Connection, &UserUndo) -> Result<Changed<T>, Error> + Send + 'static,
    ) -> Result<T, Error> {
        let mut changes = self.shared.changes();
        let undo = UserUndo::of(&changes);
        self.shared
            .change_in(&mut changes, move |conn| write(conn, &undo))
    }
}

fn remove_songs(
    conn: &Connection,
    undo: &UserUndo,
    song_ids: &[String],
) -> Result<Changed<()>, Error> {
    let undo = undo.after(conn, &Touched::Songs(song_ids))?;
    let lists = folder_entries::remove_songs(conn, song_ids)?;
    Ok(Changed {
        undo,
        ..Changed::lists((), lists)
    })
}

/// Refuses a tree that is too large for the modules that follow it. A move never makes it larger.
fn refuse_too_large(tree: &[Folder]) -> Result<(), Error> {
    if tree.iter().map(json_bytes).sum::<usize>() > MAX_TREE_BYTES_FOR_MODULES {
        return Err(Error::FolderTreeTooLarge);
    }
    Ok(())
}

/// What a folder takes in the JSON of the tree, with the comma after it.
fn json_bytes(folder: &Folder) -> usize {
    folder_json(folder, json!([])).to_string().len() + 1
}

/// Refuses a folder that is too deep for a module, or that has one in it that is. The tree has each
/// folder after the one that it is in.
fn refuse_too_deep(tree: &[Folder], folder_id: &str) -> Result<(), Error> {
    let mut places: HashMap<&str, (usize, bool)> = HashMap::new();
    for folder in tree {
        let parent = folder.parent_id.as_deref().and_then(|id| places.get(id));
        let (level, is_in_it) =
            parent.map_or((1, false), |(level, is_in_it)| (level + 1, *is_in_it));
        let is_in_it = is_in_it || folder.id == folder_id;
        if is_in_it && level > MAX_FOLDER_LEVELS_FOR_MODULES {
            return Err(Error::FolderTooDeep);
        }
        places.insert(&folder.id, (level, is_in_it));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::Value;
    use streamline_db::folder_entries::{SortDirection, SortField};

    use super::*;
    use crate::FolderLine;
    use crate::OnNameClash::{Merge, Refuse};
    use crate::testing::TestLibrary;

    fn level(test: &TestLibrary, parent_id: Option<&str>) -> Vec<String> {
        folders::list(&test.reader)
            .unwrap()
            .into_iter()
            .filter(|folder| folder.parent_id.as_deref() == parent_id)
            .map(|folder| folder.name)
            .collect()
    }

    fn make(test: &TestLibrary, parent_id: Option<&str>, name: &str) -> String {
        test.library.create_folder(parent_id, name).unwrap()
    }

    /// Folders in each other, from the top down.
    fn nested(test: &TestLibrary, name: &str, levels: usize) -> Vec<String> {
        let mut folder_ids: Vec<String> = Vec::new();
        for _ in 0..levels {
            let parent_id = folder_ids.last().map(String::as_str);
            folder_ids.push(make(test, parent_id, name));
        }
        folder_ids
    }

    fn undoable(test: &TestLibrary) -> Value {
        test.library_state()["undoFolders"].clone()
    }

    #[test]
    fn a_module_makes_and_moves_folders_with_the_rules_of_the_user() {
        let test = TestLibrary::new();
        let show = test.library.create_folder_for_module(None, " Show ");
        let show = show.unwrap();
        let create = |parent_id: Option<&str>, name: &str| {
            test.library.create_folder_for_module(parent_id, name)
        };
        let intro = create(Some(&show), "Intro").unwrap();
        let outro = create(Some(&show), "Outro").unwrap();
        make(&test, None, "intro");
        let place = |folder_id: &str, parent_id: Option<&str>, before_id: Option<&str>| {
            test.library
                .move_folder_for_module(folder_id, parent_id, before_id)
        };

        place(&outro, Some(&show), Some(&intro)).unwrap();
        assert_eq!(level(&test, Some(&show)), ["Outro", "Intro"]);
        place(&outro, None, Some(&show)).unwrap();
        assert_eq!(level(&test, None), ["Outro", "Show", "intro"]);
        // That one isn't in the folder.
        place(&outro, Some(&show), Some(&show)).unwrap();
        assert_eq!(level(&test, Some(&show)), ["Intro", "Outro"]);

        let before = test.library_state();
        assert!(matches!(create(None, "SHOW"), Err(Error::FolderNameTaken)));
        assert!(matches!(
            create(None, "all media"),
            Err(Error::FolderNameOfAllMedia)
        ));
        assert!(matches!(create(None, " "), Err(Error::FolderNameEmpty)));
        assert!(matches!(
            create(Some("nope"), "New"),
            Err(Error::FolderNotFound)
        ));
        assert!(matches!(
            create(Some(ALL_MEDIA), "New"),
            Err(Error::AllMediaFixed)
        ));
        assert!(matches!(
            place(&intro, None, None),
            Err(Error::FolderNameTaken)
        ));
        assert!(matches!(
            place(&show, Some(&intro), None),
            Err(Error::FolderIntoItself)
        ));
        assert!(matches!(
            place(&intro, Some("nope"), None),
            Err(Error::FolderNotFound)
        ));
        assert!(matches!(
            place(ALL_MEDIA, Some(&show), None),
            Err(Error::AllMediaFixed)
        ));
        assert_eq!(test.library_state(), before);
    }

    #[test]
    fn a_module_puts_no_folder_deeper_than_the_limit() {
        let test = TestLibrary::new();
        let deep = nested(&test, "Deep", MAX_FOLDER_LEVELS_FOR_MODULES + 1);
        let two = nested(&test, "Two", 2);
        let last_but_one = &deep[MAX_FOLDER_LEVELS_FOR_MODULES - 2];
        let last = &deep[MAX_FOLDER_LEVELS_FOR_MODULES - 1];
        let before = test.library_state();

        // The folder in it counts too.
        for (folder_id, parent_id) in [(&two[0], last_but_one), (&two[1], last)] {
            let moved = test
                .library
                .move_folder_for_module(folder_id, Some(parent_id), None);
            assert!(matches!(moved, Err(Error::FolderTooDeep)), "{moved:?}");
        }
        let created = test.library.create_folder_for_module(Some(last), "New");
        assert!(matches!(created, Err(Error::FolderTooDeep)), "{created:?}");
        assert_eq!(test.library_state(), before);

        test.library
            .move_folder_for_module(&two[1], Some(last_but_one), None)
            .unwrap();
        test.library
            .create_folder_for_module(Some(last_but_one), "New")
            .unwrap();
        // The user has no such limit.
        make(&test, Some(last), "New");
    }

    #[test]
    fn a_module_makes_no_folder_in_a_library_with_too_many() {
        let test = TestLibrary::new();
        test.write(|conn| {
            conn.execute(
                "WITH RECURSIVE numbers (number) AS (
                     SELECT 2 UNION ALL SELECT number + 1 FROM numbers WHERE number < ?1
                 )
                 INSERT INTO folders (id, name, name_key, created_at, position)
                 SELECT 'f' || number, number, number, 0, number FROM numbers",
                [MAX_FOLDERS_FOR_MODULES as i64],
            )?;
            Ok(())
        });

        test.library.create_folder_for_module(None, "Last").unwrap();
        let refused = test.library.create_folder_for_module(None, "Over");

        assert!(matches!(refused, Err(Error::TooManyFolders)), "{refused:?}");
        assert_eq!(level(&test, None).len(), MAX_FOLDERS_FOR_MODULES);
        test.library
            .move_folder_for_module("f3", Some("f2"), None)
            .unwrap();
        make(&test, None, "Of the user");
    }

    /// `count` folders at the top, named after their number, with this many digits.
    fn seed(test: &TestLibrary, count: i64, digits: i64) {
        test.write(move |conn| {
            conn.execute(
                "WITH RECURSIVE numbers (number) AS (
                     SELECT 1 UNION ALL SELECT number + 1 FROM numbers WHERE number < ?1
                 )
                 INSERT INTO folders (id, name, name_key, created_at, position)
                 SELECT printf('%036d', number), printf('%0*d', ?2, number),
                     printf('%0*d', ?2, number), 0, number FROM numbers",
                [count, digits],
            )?;
            Ok(())
        });
    }

    #[test]
    fn a_module_makes_no_tree_that_is_too_large_to_follow() {
        let test = TestLibrary::new();
        seed(&test, 3_220, 255);
        let create = |name: &str| test.library.create_folder_for_module(None, name);
        let tree_bytes = || test.library_state()["folders"].to_string().len();
        let long = |number: usize| format!("{number:a>255}");

        let made: Vec<String> = (0..6)
            .map(|number| create(&long(number)).unwrap())
            .collect();

        assert!(tree_bytes() <= MAX_TREE_BYTES_FOR_MODULES);
        let before = test.library_state();
        let refused = create(&long(6));
        assert!(
            matches!(refused, Err(Error::FolderTreeTooLarge)),
            "{refused:?}"
        );
        assert_eq!(test.library_state(), before);
        // There is room for a short name, and then not for a longer one.
        let short = create("Short").unwrap();
        let before = test.library_state();
        let refused = test.library.rename_folder_for_module(&short, &long(6));
        assert!(
            matches!(refused, Err(Error::FolderTreeTooLarge)),
            "{refused:?}"
        );
        assert_eq!(test.library_state(), before);
        test.library
            .rename_folder_for_module(&short, "Shorter")
            .unwrap();
        test.library
            .move_folder_for_module(&short, Some(&made[0]), None)
            .unwrap();
        assert!(tree_bytes() <= MAX_TREE_BYTES_FOR_MODULES);
    }

    #[test]
    fn a_module_can_make_a_tree_of_the_user_smaller_that_is_too_large() {
        let test = TestLibrary::new();
        seed(&test, 3_300, 255);
        let folder = |number: usize| format!("{number:036}");
        let rename = |number: usize, name: &str| {
            test.library.rename_folder_for_module(&folder(number), name)
        };

        let created = test.library.create_folder_for_module(None, "New");
        assert!(
            matches!(created, Err(Error::FolderTreeTooLarge)),
            "{created:?}"
        );
        rename(1, "Short").unwrap();
        rename(1, "short").unwrap();
        let renamed = rename(1, "Longer");
        assert!(
            matches!(renamed, Err(Error::FolderTreeTooLarge)),
            "{renamed:?}"
        );
        test.library
            .move_folder_for_module(&folder(2), Some(&folder(1)), None)
            .unwrap();
        make(&test, None, "Of the user");
        for number in 3..100 {
            test.library.delete_folder(&folder(number)).unwrap();
        }
        test.library.create_folder_for_module(None, "New").unwrap();
    }

    #[test]
    fn songs_go_into_a_folder_above_an_entry_and_unknown_ones_are_skipped() {
        let test = TestLibrary::new();
        let songs = test.add_to_library(&["/m/a.mp3", "/m/b.mp3", "/m/c.mp3"]);
        let pop = make(&test, None, "Pop");
        test.library.remove_from_library(&songs[2..]).unwrap();
        let first = test.library.add_songs(&pop, &songs[..1], Spot::Bottom);
        let first = first.unwrap()[0].unwrap();

        let given = [&songs[1], "nope", &songs[2], &songs[0], &songs[1]].map(str::to_owned);
        let added = test
            .library
            .add_songs(&pop, &given, Spot::Before(first))
            .unwrap();

        assert_eq!(
            test.paths_of(&pop),
            ["/m/b.mp3", "/m/a.mp3", "/m/b.mp3", "/m/a.mp3"]
        );
        let now = test.entry_ids_of(&pop);
        assert_eq!(
            added,
            [Some(now[0]), None, None, Some(now[1]), Some(now[2])]
        );

        let before = test.library_state();
        let nothing = test.library.add_songs(&pop, &given[1..3], Spot::Bottom);
        assert_eq!(nothing.unwrap(), [None, None]);
        assert!(matches!(
            test.library.add_songs("nope", &songs, Spot::Bottom),
            Err(Error::FolderNotFound)
        ));
        for song in &songs {
            assert!(matches!(
                test.library
                    .add_songs(ALL_MEDIA, std::slice::from_ref(song), Spot::Bottom),
                Err(Error::AlreadyInLibrary)
            ));
        }
        assert_eq!(test.library_state(), before);
    }

    #[test]
    fn a_change_of_a_module_that_changes_nothing_is_no_change() {
        let test = TestLibrary::new();
        let songs = test.add_to_library(&["/m/b.mp3", "/m/a.mp3", "/m/c.mp3"]);
        let show = make(&test, None, "Show");
        let (first, last) = (make(&test, Some(&show), "First"), make(&test, None, "Last"));
        test.library.add_songs(&show, &songs, Spot::Bottom).unwrap();
        let place = |folder_id: &str, parent_id: Option<&str>, before_id: Option<&str>| {
            test.library
                .move_folder_for_module(folder_id, parent_id, before_id)
                .unwrap();
        };
        let stays = |undo: &str, change: &dyn Fn()| {
            let before = test.library_state();
            assert_ne!(before[undo], Value::Null);
            change();
            assert_eq!(test.library_state(), before);
        };

        test.library
            .move_folder(&last, Some(&show), None, Refuse)
            .unwrap();
        stays("undoFolders", &|| {
            place(&last, Some(&show), None);
            place(&last, Some(&show), Some(&last));
            place(&last, Some(&show), Some("nope"));
            place(&first, Some(&show), Some(&last));
            place(&show, None, None);
            for name in ["Last", " Last "] {
                test.library.rename_folder_for_module(&last, name).unwrap();
                test.library.rename_folder(&last, name, Refuse).unwrap();
            }
        });

        test.library
            .sort(&show, SortField::FileName, SortDirection::Ascending)
            .unwrap();
        let ids = test.entry_ids_of(&show);
        stays("undoSortFolderId", &|| {
            for (entry_ids, spot, expected) in [
                (&ids[..], Spot::Bottom, &ids[..]),
                (&ids[..], Spot::Before(ids[1]), &ids[..]),
                (&ids[..1], Spot::Before(ids[0]), &ids[..1]),
                (&ids[..1], Spot::Before(ids[1]), &ids[..1]),
                (&ids[1..], Spot::Bottom, &ids[1..]),
            ] {
                let moved = test
                    .library
                    .move_entries_for_module(&show, entry_ids, &show, spot)
                    .unwrap();
                let now: Vec<i64> = moved.iter().map(|entry| entry.after).collect();
                assert_eq!(now, expected);
            }
        });
        assert_eq!(test.entry_ids_of(&show), ids);

        // The capitals are a change, and so is a gap that closes.
        let revision = || test.library_state()["revision"].as_u64().unwrap();
        let before = revision();
        test.library
            .rename_folder_for_module(&last, "LAST")
            .unwrap();
        let ends = [ids[0], ids[2]];
        test.library
            .move_entries_for_module(&show, &ends, &show, Spot::Before(ids[1]))
            .unwrap();
        assert_eq!(revision(), before + 2);
        assert_eq!(test.entry_ids_of(&show), [ids[0], ids[2], ids[1]]);
    }

    #[test]
    fn what_a_module_does_is_never_what_undo_is_for() {
        let test = TestLibrary::new();
        let show = make(&test, None, "Show");
        let intro = make(&test, None, "Intro");

        test.library
            .move_folder_for_module(&intro, Some(&show), None)
            .unwrap();

        assert_eq!(undoable(&test), Value::Null);
        assert!(matches!(
            test.library.undo_folders(),
            Err(Error::NothingToUndo)
        ));
    }

    #[test]
    fn the_undo_of_a_move_of_the_user_stays_until_a_module_moves_that_folder() {
        let test = TestLibrary::new();
        let show = make(&test, None, "Show");
        let intro = make(&test, None, "Intro");
        let other = make(&test, None, "Other");
        let move_for_module = |folder_id: &str, parent_id: Option<&str>| {
            test.library
                .move_folder_for_module(folder_id, parent_id, None)
                .unwrap();
        };
        let move_for_user = || {
            test.library
                .move_folder(&intro, Some(&show), None, Refuse)
                .unwrap();
        };

        move_for_user();
        move_for_module(&other, Some(&intro));
        test.library.create_folder_for_module(None, "New").unwrap();
        assert_eq!(undoable(&test), json!("move"));
        test.library.undo_folders().unwrap();
        assert_eq!(level(&test, None), ["Show", "Intro", "New"]);
        assert_eq!(level(&test, Some(&intro)), ["Other"]);

        move_for_user();
        move_for_module(&intro, None);
        assert_eq!(undoable(&test), Value::Null);
        assert!(matches!(
            test.library.undo_folders(),
            Err(Error::NothingToUndo)
        ));
        assert_eq!(level(&test, None), ["Show", "New", "Intro"]);
    }

    /// Without this the undo would put the folder that has the songs at the top of where the module
    /// moved it to.
    #[test]
    fn the_undo_of_a_merge_goes_when_a_module_moves_the_folder_that_has_the_songs_now() {
        let test = TestLibrary::new();
        let pop = make(&test, None, "Pop");
        let show = make(&test, None, "Show");
        make(&test, Some(&show), "First");
        let show_pop = make(&test, Some(&show), "Pop");
        let line = FolderLine {
            before_folder_id: None,
        };
        let kept = test
            .library
            .move_folder(&show_pop, None, Some(line), Merge)
            .unwrap();
        assert_eq!(kept, pop);
        assert_eq!(undoable(&test), json!("move"));

        test.library
            .move_folder_for_module(&pop, Some(&show), None)
            .unwrap();

        assert_eq!(undoable(&test), Value::Null);
        assert_eq!(level(&test, Some(&show)), ["First", "Pop"]);
    }

    #[test]
    fn the_undo_of_a_sort_of_the_user_stays_until_a_module_changes_what_was_sorted() {
        let test = TestLibrary::new();
        let songs = test.add_to_library(&["/m/b.mp3", "/m/a.mp3"]);
        let show = make(&test, None, "Show");
        make(&test, None, "Intro");
        let ids = test.library.add_songs(&show, &songs, Spot::Bottom).unwrap();
        let undo_sort = || test.library_state()["undoSortFolderId"].clone();

        test.library.sort_folders(None).unwrap();
        test.library
            .create_folder_for_module(Some(&show), "Inside")
            .unwrap();
        assert_eq!(undoable(&test), json!("sort"));
        test.library.create_folder_for_module(None, "New").unwrap();
        assert_eq!(undoable(&test), Value::Null);

        test.library
            .sort(&show, SortField::FileName, SortDirection::Ascending)
            .unwrap();
        test.library.create_folder_for_module(None, "More").unwrap();
        assert_eq!(undo_sort(), json!(show));
        let spot = Spot::Before(ids[1].unwrap());
        test.library
            .move_entries_for_module(&show, &[ids[0].unwrap()], &show, spot)
            .unwrap();
        assert_eq!(undo_sort(), Value::Null);
    }
}
