//! The undo of the last change to what is in a list: songs that were moved, added to a folder or
//! removed from one.

use std::collections::HashSet;
use std::sync::Arc;

use streamline_db::folder_entries::{self, Entry, LeavingEntry};
use streamline_db::{Connection, Error, folders, merged_adds};

use crate::entries::existing_list;
use crate::folders::is_inside;
use crate::user_undo::Touched;
use crate::{Changed, Library, UndoChange};

/// The last change to what is in a list, as long as it is the one that Undo is for. Which entries
/// came into a list with it is in [`merged_adds`], as those get other ids when their folder merges.
pub(crate) enum SongUndo {
    /// Songs got another place in their list.
    Order(Reordered),
    /// Songs went to another list.
    Move(LeftSongs),
    /// Songs were removed from a folder.
    Remove(LeftSongs),
    /// Songs were added to a folder.
    Add,
}

pub(crate) struct Reordered {
    pub folder_id: String,
    /// The order of the list before the change.
    pub before: Vec<i64>,
    pub moved: HashSet<i64>,
    /// The row of key presses that moved them, for [`Library::move_by_keys`].
    pub key_row: Option<String>,
}

/// Songs that left a list, with where they were.
pub(crate) struct LeftSongs {
    pub folder_id: String,
    /// The order of the list before the change.
    pub before: Vec<i64>,
    pub entries: Vec<LeavingEntry>,
}

/// What [`Library::undo_songs`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoneSongs {
    /// How many songs can't go back, as they are not in the library any more.
    pub missing: usize,
    /// The list that songs were taken out of: the one they had moved to, or were added to.
    pub left_folder_id: Option<String>,
}

impl SongUndo {
    /// What the store says can be undone.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Order(_) => "order",
            Self::Move(_) => "move",
            Self::Remove(_) => "remove",
            Self::Add => "add",
        }
    }

    /// Watches what other changes do with the songs, for the undo. `came_in` are the entries that they
    /// got in another list.
    pub fn watch(&self, conn: &Connection, came_in: &[i64]) -> Result<(), Error> {
        match self {
            Self::Order(_) => Ok(()),
            Self::Move(left) | Self::Remove(left) => {
                merged_adds::watch_songs(conn, came_in, Some(&left.folder_id))
            }
            Self::Add => merged_adds::watch_songs(conn, came_in, None),
        }
    }

    /// Whether it is about something that a module moves or takes: one of its songs, or the folder that
    /// they go back to.
    pub fn is_about(&self, conn: &Connection, touched: &Touched<'_>) -> Result<bool, Error> {
        match touched {
            Touched::Nothing | Touched::MovedFolder(_) => Ok(false),
            Touched::DeletedFolder(deleted) => {
                let now_in = match self {
                    Self::Move(_) | Self::Add => merged_adds::came_in(conn)?,
                    Self::Order(_) | Self::Remove(_) => None,
                };
                for folder_id in self
                    .back_to()
                    .into_iter()
                    .chain(now_in.iter().map(|it| &it.0))
                {
                    if folder_id == deleted
                        || (folders::get(conn, folder_id)?.is_some()
                            && is_inside(conn, folder_id, deleted)?)
                    {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            Touched::Entries(entry_ids) => self.has_any(conn, entry_ids),
            Touched::Songs(song_ids) => {
                let entries = folder_entries::entries_of_songs(conn, song_ids)?;
                let entry_ids: Vec<i64> = entries.iter().map(|entry| entry.id).collect();
                Ok(self.has_any(conn, &entry_ids)?
                    || self.left().is_some_and(|left| left.needs_any(&entries)))
            }
        }
    }

    /// Whether modules put back all that it brings back. Songs that moved still have to leave the list
    /// that they went to.
    pub fn is_done(&self, conn: &Connection) -> Result<bool, Error> {
        match self {
            Self::Remove(left) => {
                folder_entries::are_put_back_by_modules(conn, &left.folder_id, &left.entries)
            }
            Self::Order(_) | Self::Move(_) | Self::Add => Ok(false),
        }
    }

    /// Whether one of the entries is a song that it takes back from where it is now.
    fn has_any(&self, conn: &Connection, entry_ids: &[i64]) -> Result<bool, Error> {
        match self {
            Self::Order(moved) => Ok(entry_ids.iter().any(|id| moved.moved.contains(id))),
            Self::Move(_) | Self::Add => merged_adds::any_came_in(conn, entry_ids),
            Self::Remove(_) => Ok(false),
        }
    }

    fn left(&self) -> Option<&LeftSongs> {
        match self {
            Self::Move(left) | Self::Remove(left) => Some(left),
            Self::Order(_) | Self::Add => None,
        }
    }

    /// The folder that the songs go back to.
    fn back_to(&self) -> Option<&String> {
        match self {
            Self::Order(moved) => Some(&moved.folder_id),
            _ => self.left().map(|left| &left.folder_id),
        }
    }

    /// Refuses before it writes anything. Returns the lists that it changed too.
    fn undo(&self, conn: &Connection) -> Result<(UndoneSongs, Vec<String>), Error> {
        let (missing, back_in, left_folder_id) = match self {
            Self::Order(moved) => {
                let folder_id = &moved.folder_id;
                existing_list(conn, folder_id)?;
                let missing =
                    folder_entries::restore_places(conn, folder_id, &moved.moved, &moved.before)?;
                (missing, Some(folder_id), None)
            }
            Self::Move(left) => {
                existing_list(conn, &left.folder_id)?;
                let left_folder_id = take_out_again(conn)?;
                (left.put_back(conn)?, Some(&left.folder_id), left_folder_id)
            }
            Self::Remove(left) => {
                existing_list(conn, &left.folder_id)?;
                (left.put_back(conn)?, Some(&left.folder_id), None)
            }
            Self::Add => {
                let left_folder_id = take_out_again(conn)?.ok_or(Error::NothingToUndo)?;
                (0, None, Some(left_folder_id))
            }
        };
        let lists = back_in
            .into_iter()
            .chain(&left_folder_id)
            .cloned()
            .collect();
        let undone = UndoneSongs {
            missing,
            left_folder_id,
        };
        Ok((undone, lists))
    }

    /// This change together with the one before it, when they are of one row of key presses. Else
    /// this change alone.
    pub fn going_on_from(mut self, last: Option<&Self>) -> Self {
        if let (Self::Order(moved), Some(Self::Order(last))) = (&mut self, last)
            && moved.key_row.is_some()
            && moved.key_row == last.key_row
            && moved.folder_id == last.folder_id
        {
            moved.before.clone_from(&last.before);
            moved.moved.extend(&last.moved);
        }
        self
    }
}

/// Takes the songs that came into a list out of it again. Returns the list they were in now, or `None`
/// when none of them left it.
fn take_out_again(conn: &Connection) -> Result<Option<String>, Error> {
    let Some((folder_id, entry_ids)) = merged_adds::came_in(conn)? else {
        return Ok(None);
    };
    let taken = folder_entries::take_back(conn, &folder_id, &entry_ids)?;
    Ok((taken > 0).then_some(folder_id))
}

impl LeftSongs {
    fn put_back(&self, conn: &Connection) -> Result<usize, Error> {
        folder_entries::put_back(conn, &self.folder_id, &self.entries, &self.before)
    }

    /// Whether it puts back the song of one of these entries, which are all the entries of their songs.
    fn needs_any(&self, entries: &[Entry]) -> bool {
        let entry_ids: HashSet<i64> = entries.iter().map(|entry| entry.id).collect();
        let song_ids: HashSet<&String> = entries.iter().map(|entry| &entry.song_id).collect();
        self.entries.iter().any(|left| {
            entry_ids.contains(&left.library_entry_id) || song_ids.contains(&left.song_id)
        })
    }
}

impl Library {
    /// Undoes the last change to what is in a list. Songs that were moved in it or removed from it go
    /// back to their places, around what came and went since. Songs that were moved to another list
    /// go back too, and songs that were added to one leave it again. A song that a module put back stays
    /// where that put it.
    ///
    /// This is refused with [`Error::NothingToUndo`] without such a change, or when none of the added
    /// songs are there any more, and with [`Error::FolderNotFound`] when the list the songs were in is
    /// gone. The songs then stay where they are.
    pub fn undo_songs(&self) -> Result<UndoneSongs, Error> {
        let mut changes = self.shared.changes();
        let undo = Arc::clone(changes.song_undo.as_ref().ok_or(Error::NothingToUndo)?);
        self.shared.change_in(&mut changes, move |conn| {
            let (undone, lists) = match undo.undo(conn) {
                Ok((undone, lists)) => (Ok(undone), lists),
                // Trying again would not help: what is gone doesn't come back.
                Err(refused @ (Error::NothingToUndo | Error::FolderNotFound)) => {
                    (Err(refused), Vec::new())
                }
                Err(err) => return Err(err),
            };
            Ok(Changed {
                undo: UndoChange::ClearSongs,
                ..Changed::lists(undone, lists)
            })
        })?
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use streamline_db::Error;
    use streamline_db::folders::ALL_MEDIA;

    use crate::OnNameClash::{Merge, Refuse};
    use crate::testing::TestLibrary;
    use crate::{SortDirection, SortField, Spot, Transfer};

    /// a.mp3 to f.mp3 in All media, a to e in Pop, and e and f in Rock.
    struct Lists {
        songs: Vec<String>,
        pop: String,
        rock: String,
        pop_ids: Vec<i64>,
        rock_ids: Vec<i64>,
    }

    fn lists(test: &TestLibrary) -> Lists {
        let songs = test.add_to_library(&[
            "/m/a.mp3", "/m/b.mp3", "/m/c.mp3", "/m/d.mp3", "/m/e.mp3", "/m/f.mp3",
        ]);
        let pop = test.library.create_folder(None, "Pop").unwrap();
        let rock = test.library.create_folder(None, "Rock").unwrap();
        let pop_ids = test.library.add_entries(&pop, 0, &songs[..5]).unwrap();
        let rock_ids = test.library.add_entries(&rock, 0, &songs[4..]).unwrap();
        Lists {
            songs,
            pop,
            rock,
            pop_ids,
            rock_ids,
        }
    }

    impl Lists {
        /// The entry ids of All media, Pop and Rock.
        fn everything(&self, test: &TestLibrary) -> [Vec<i64>; 3] {
            [ALL_MEDIA, &self.pop, &self.rock].map(|folder_id| test.entry_ids_of(folder_id))
        }

        /// Sends the entries of Pop to the line of Rock.
        fn to_rock(&self, test: &TestLibrary, indexes: &[usize], line: i64, transfer: Transfer) {
            let entry_ids = self.pop_entries(indexes);
            test.library
                .transfer_entries(
                    &self.pop,
                    &entry_ids,
                    &self.rock,
                    Spot::Line(line),
                    transfer,
                )
                .unwrap();
        }

        fn pop_entries(&self, indexes: &[usize]) -> Vec<i64> {
            indexes.iter().map(|index| self.pop_ids[*index]).collect()
        }

        /// Moves entries of Pop to its line with the keys.
        fn press(&self, test: &TestLibrary, indexes: &[usize], line: i64, key_row: &str) {
            let entry_ids = self.pop_entries(indexes);
            test.library
                .move_by_keys(&self.pop, &entry_ids, line, key_row)
                .unwrap();
        }
    }

    fn undoable(test: &TestLibrary) -> Value {
        test.library_state()["undoSongs"].clone()
    }

    fn assert_nothing_to_undo(test: &TestLibrary) {
        assert_eq!(undoable(test), Value::Null);
        assert!(matches!(
            test.library.undo_songs(),
            Err(Error::NothingToUndo)
        ));
    }

    #[test]
    fn songs_that_moved_in_their_list_go_back_to_their_places_once() {
        let test = TestLibrary::new();
        let lists = lists(&test);
        let before = lists.everything(&test);
        assert_nothing_to_undo(&test);

        for (indexes, line) in [
            (&[0][..], 5),
            (&[4], 0),
            (&[1, 2], 4),
            (&[4, 0, 2], 2),
            (&[0, 1, 3], 5),
        ] {
            let entry_ids = lists.pop_entries(indexes);
            test.library
                .move_entries(&lists.pop, &entry_ids, &lists.pop, line)
                .unwrap();
            assert_ne!(lists.everything(&test), before, "{indexes:?}");
            assert_eq!(undoable(&test), json!("order"));

            assert_eq!(test.library.undo_songs().unwrap().missing, 0);

            assert_eq!(lists.everything(&test), before, "{indexes:?}");
            assert_nothing_to_undo(&test);
        }
    }

    #[test]
    fn songs_that_moved_in_all_media_go_back() {
        let test = TestLibrary::new();
        let lists = lists(&test);
        let before = lists.everything(&test);

        test.library
            .move_entries(ALL_MEDIA, &before[0][1..3], ALL_MEDIA, 6)
            .unwrap();
        assert_eq!(undoable(&test), json!("order"));
        test.library.undo_songs().unwrap();

        assert_eq!(lists.everything(&test), before);
    }

    #[test]
    fn a_move_that_leaves_every_song_in_its_place_keeps_the_undo_of_the_change_before() {
        let test = TestLibrary::new();
        let lists = lists(&test);
        let before = lists.everything(&test);
        lists.to_rock(&test, &[0], 0, Transfer::Move);

        for line in [1, 2, 3] {
            let entry_ids = lists.pop_entries(&[2, 3]);
            test.library
                .move_entries(&lists.pop, &entry_ids, &lists.pop, line)
                .unwrap();
            assert_eq!(undoable(&test), json!("move"), "line {line}");
        }
        test.library.undo_songs().unwrap();

        assert_eq!(lists.everything(&test), before);
    }

    #[test]
    fn songs_that_moved_to_another_folder_go_back_to_their_places() {
        let test = TestLibrary::new();
        let lists = lists(&test);
        let before = lists.everything(&test);

        for (indexes, line) in [(&[1][..], 0), (&[3, 0], 1), (&[0, 1, 2, 3, 4], 2)] {
            lists.to_rock(&test, indexes, line, Transfer::Move);
            assert_eq!(undoable(&test), json!("move"));

            assert_eq!(test.library.undo_songs().unwrap().missing, 0);

            assert_eq!(lists.everything(&test), before, "{indexes:?}");
            assert_nothing_to_undo(&test);
        }
    }

    #[test]
    fn songs_that_were_added_to_a_folder_leave_it_again() {
        let test = TestLibrary::new();
        let lists = lists(&test);
        let before = lists.everything(&test);

        lists.to_rock(&test, &[0, 4], 1, Transfer::Add);
        assert_eq!(undoable(&test), json!("add"));
        assert_eq!(test.library.undo_songs().unwrap().missing, 0);
        assert_eq!(lists.everything(&test), before);
        assert_nothing_to_undo(&test);

        // Into the folder they are in, and out of All media, where a move leaves them.
        test.library
            .transfer_entries(
                &lists.pop,
                &lists.pop_ids[..2],
                &lists.pop,
                Spot::Bottom,
                Transfer::Add,
            )
            .unwrap();
        assert_eq!(test.entry_ids_of(&lists.pop).len(), 7);
        test.library.undo_songs().unwrap();
        assert_eq!(lists.everything(&test), before);
        test.library
            .move_entries(ALL_MEDIA, &before[0], &lists.pop, 2)
            .unwrap();
        assert_eq!(undoable(&test), json!("add"));
        test.library.undo_songs().unwrap();
        assert_eq!(lists.everything(&test), before);
    }

    #[test]
    fn songs_that_were_removed_from_a_folder_come_back_to_their_places() {
        let test = TestLibrary::new();
        let lists = lists(&test);
        let before = lists.everything(&test);

        for indexes in [&[4][..], &[2, 0, 3], &[0, 1, 2, 3, 4]] {
            let entry_ids = lists.pop_entries(indexes);
            test.library.remove_entries(&lists.pop, &entry_ids).unwrap();
            assert_eq!(undoable(&test), json!("remove"));

            assert_eq!(test.library.undo_songs().unwrap().missing, 0);

            assert_eq!(lists.everything(&test), before, "{indexes:?}");
            assert_nothing_to_undo(&test);
        }
    }

    #[test]
    fn a_change_of_no_songs_leaves_the_undo_alone() {
        let test = TestLibrary::new();
        let lists = lists(&test);
        lists.to_rock(&test, &[0], 0, Transfer::Move);
        let gone = [lists.pop_ids[0]];

        test.library
            .move_entries(&lists.pop, &gone, &lists.pop, 0)
            .unwrap();
        test.library
            .move_entries(&lists.pop, &gone, &lists.rock, 0)
            .unwrap();
        test.library.remove_entries(&lists.pop, &gone).unwrap();

        assert_eq!(undoable(&test), json!("move"));
        test.library.undo_songs().unwrap();
        assert_eq!(test.entry_ids_of(&lists.pop), lists.pop_ids);
    }

    #[test]
    fn a_row_of_key_presses_is_one_change() {
        let test = TestLibrary::new();
        let lists = lists(&test);
        let before = lists.everything(&test);

        // b and d go down one place, each with a move of its own. Then b goes on, and up again.
        lists.press(&test, &[1], 3, "row 1");
        lists.press(&test, &[3], 5, "row 1");
        lists.press(&test, &[1], 4, "row 1");
        lists.press(&test, &[1], 2, "row 1");
        assert_ne!(lists.everything(&test), before);
        assert_eq!(undoable(&test), json!("order"));
        test.library.undo_songs().unwrap();

        assert_eq!(lists.everything(&test), before);
        assert_nothing_to_undo(&test);
    }

    #[test]
    fn a_row_of_key_presses_starts_again_after_another_change() {
        let test = TestLibrary::new();
        let lists = lists(&test);

        lists.press(&test, &[0], 2, "row 1");
        let after_the_first_row = test.entry_ids_of(&lists.pop);
        lists.press(&test, &[4], 0, "row 2");
        test.library.undo_songs().unwrap();
        assert_eq!(test.entry_ids_of(&lists.pop), after_the_first_row);

        lists.press(&test, &[0], 0, "row 1");
        let entry_ids = lists.pop_entries(&[0]);
        test.library
            .move_entries(&lists.pop, &entry_ids, &lists.pop, 5)
            .unwrap();
        let after_the_drag = test.entry_ids_of(&lists.pop);
        lists.press(&test, &[0], 3, "row 1");
        test.library.undo_songs().unwrap();
        assert_eq!(test.entry_ids_of(&lists.pop), after_the_drag);
        assert_nothing_to_undo(&test);
    }

    #[test]
    fn there_is_one_undo_for_the_last_change_of_songs_or_folders() {
        let test = TestLibrary::new();
        let lists = lists(&test);
        let state = |field: &str| test.library_state()[field].clone();
        let sort = || {
            test.library
                .sort(ALL_MEDIA, SortField::Title, SortDirection::Descending)
                .unwrap();
        };
        let move_songs = || lists.to_rock(&test, &[0, 1, 2, 3, 4], 0, Transfer::Add);

        sort();
        move_songs();
        assert_eq!(state("undoSortFolderId"), Value::Null);
        assert_eq!(undoable(&test), json!("add"));

        test.library.sort_folders(None).unwrap();
        assert_eq!(undoable(&test), Value::Null);
        assert_eq!(state("undoFolders"), json!("sort"));

        move_songs();
        assert_eq!(state("undoFolders"), Value::Null);
        assert_eq!(undoable(&test), json!("add"));

        sort();
        assert_nothing_to_undo(&test);
        assert_eq!(state("undoSortFolderId"), json!(ALL_MEDIA));

        // Only the last of two.
        move_songs();
        let after_the_first = test.entry_ids_of(&lists.rock);
        move_songs();
        test.library.undo_songs().unwrap();
        assert_eq!(test.entry_ids_of(&lists.rock), after_the_first);
        assert_nothing_to_undo(&test);
    }

    #[test]
    fn removing_songs_from_the_library_has_no_undo_and_leaves_the_one_before() {
        let test = TestLibrary::new();
        let lists = lists(&test);
        let all_media = test.entry_ids_of(ALL_MEDIA);

        test.library
            .remove_entries(ALL_MEDIA, &all_media[5..])
            .unwrap();
        assert_nothing_to_undo(&test);

        lists.to_rock(&test, &[0, 1], 0, Transfer::Move);
        test.library
            .remove_items_from_library(&lists.pop, &lists.pop_ids[2..3])
            .unwrap();
        assert_eq!(undoable(&test), json!("move"));
        assert_eq!(test.library.undo_songs().unwrap().missing, 0);

        assert_eq!(
            test.paths_of(&lists.pop),
            ["/m/a.mp3", "/m/b.mp3", "/m/d.mp3", "/m/e.mp3"]
        );
    }

    #[test]
    fn songs_that_left_the_library_since_stay_away_and_are_counted() {
        let changes: [fn(&TestLibrary, &Lists); 3] = [
            |test, lists| {
                let entry_ids = lists.pop_entries(&[0, 1, 2]);
                test.library
                    .move_entries(&lists.pop, &entry_ids, &lists.pop, 5)
                    .unwrap();
            },
            |test, lists| lists.to_rock(test, &[0, 1, 2], 1, Transfer::Move),
            |test, lists| {
                let entry_ids = lists.pop_entries(&[0, 1, 2]);
                test.library.remove_entries(&lists.pop, &entry_ids).unwrap();
            },
        ];
        for (index, change) in changes.iter().enumerate() {
            let test = TestLibrary::new();
            let lists = lists(&test);
            change(&test, &lists);
            test.library
                .remove_from_library(&lists.songs[1..2])
                .unwrap();

            assert_eq!(
                test.library.undo_songs().unwrap().missing,
                1,
                "change {index}"
            );

            assert_eq!(
                test.paths_of(&lists.pop),
                ["/m/a.mp3", "/m/c.mp3", "/m/d.mp3", "/m/e.mp3"],
                "change {index}"
            );
            assert_eq!(test.entry_ids_of(&lists.rock), lists.rock_ids);
            assert_nothing_to_undo(&test);
        }
    }

    #[test]
    fn songs_go_back_around_what_came_and_went_since() {
        let test = TestLibrary::new();
        let lists = lists(&test);
        lists.to_rock(&test, &[1, 3], 1, Transfer::Move);

        test.library
            .add_entries(&lists.pop, 0, &lists.songs[5..])
            .unwrap();
        test.library
            .add_entries(&lists.rock, 4, &lists.songs[..1])
            .unwrap();
        test.library
            .remove_from_library(&lists.songs[2..3])
            .unwrap();
        assert_eq!(test.library.undo_songs().unwrap().missing, 0);

        // d was below c, which is gone, so it goes below what was above that.
        assert_eq!(
            test.paths_of(&lists.pop),
            ["/m/f.mp3", "/m/a.mp3", "/m/b.mp3", "/m/d.mp3", "/m/e.mp3"]
        );
        assert_eq!(
            test.paths_of(&lists.rock),
            ["/m/e.mp3", "/m/f.mp3", "/m/a.mp3"]
        );
    }

    #[test]
    fn songs_whose_folder_is_gone_stay_where_they_are() {
        let test = TestLibrary::new();
        let lists = lists(&test);
        lists.to_rock(&test, &[0, 1], 0, Transfer::Move);
        test.library.delete_folder(&lists.pop).unwrap();
        let rock = test.entry_ids_of(&lists.rock);

        assert!(matches!(
            test.library.undo_songs(),
            Err(Error::FolderNotFound)
        ));

        assert_eq!(test.entry_ids_of(&lists.rock), rock);
        assert_eq!(rock.len(), 4);
        // The folder never comes back, so there is nothing to try again.
        assert_nothing_to_undo(&test);
    }

    #[test]
    fn songs_go_back_when_the_folder_they_moved_to_is_gone() {
        let test = TestLibrary::new();
        let lists = lists(&test);
        lists.to_rock(&test, &[0, 3], 0, Transfer::Move);
        test.library.delete_folder(&lists.rock).unwrap();

        assert_eq!(test.library.undo_songs().unwrap().missing, 0);

        assert_eq!(test.entry_ids_of(&lists.pop), lists.pop_ids);
    }

    #[test]
    fn there_is_nothing_to_undo_when_every_added_song_is_gone() {
        let test = TestLibrary::new();
        let lists = lists(&test);
        lists.to_rock(&test, &[0, 3], 0, Transfer::Add);
        test.library.delete_folder(&lists.rock).unwrap();

        assert!(matches!(
            test.library.undo_songs(),
            Err(Error::NothingToUndo)
        ));

        assert_nothing_to_undo(&test);
        assert_eq!(test.entry_ids_of(&lists.pop), lists.pop_ids);
    }

    /// The files a.mp3 and b.mp3 on disk, which From has in this order, and the empty folder To.
    fn from_and_to(test: &TestLibrary) -> [String; 2] {
        test.create("a.mp3", b"a");
        test.create("b.mp3", b"b");
        test.import_music();
        let folders = ["From", "To"].map(|name| test.library.create_folder(None, name).unwrap());
        test.library
            .move_entries(ALL_MEDIA, &test.entry_ids_of(ALL_MEDIA), &folders[0], 0)
            .unwrap();
        folders
    }

    #[test]
    fn a_song_that_moved_or_was_added_stays_where_files_from_disk_wanted_it_too() {
        for transfer in [Transfer::Move, Transfer::Add] {
            let test = TestLibrary::new();
            let [from, to] = from_and_to(&test);
            let entry_ids = test.entry_ids_of(&from);
            test.library
                .transfer_entries(&from, &entry_ids, &to, Spot::Bottom, transfer)
                .unwrap();

            let progress = test.import(test.request(&to, &["a.mp3"]));
            assert_eq!(progress["alreadyThere"], 1);
            // A change of no songs, which leaves the undo alone with all it knows.
            for transfer in [Transfer::Move, Transfer::Add] {
                test.library
                    .transfer_entries(&from, &[-1], &to, Spot::Bottom, transfer)
                    .unwrap();
            }
            test.library.remove_entries(&from, &[-1]).unwrap();
            assert_eq!(test.library.undo_songs().unwrap().missing, 0);

            assert_eq!(test.entry_ids_of(&from), entry_ids);
            assert_eq!(test.paths_of(&to), [test.path("a.mp3")]);
        }
    }

    #[test]
    fn a_song_that_files_from_disk_put_back_since_comes_back_once() {
        for is_moved in [false, true] {
            // A file, and the folder it is in.
            for picked in ["a.mp3", ""] {
                let test = TestLibrary::new();
                let [from, to] = from_and_to(&test);
                let before = test.entry_ids_of(&from);
                if is_moved {
                    test.library
                        .move_entries(&from, &before[..1], &to, 0)
                        .unwrap();
                } else {
                    test.library.remove_entries(&from, &before[..1]).unwrap();
                }
                test.import(test.request(&from, &[picked]));
                assert_eq!(
                    test.paths_of(&from),
                    ["b.mp3", "a.mp3"].map(|name| test.path(name))
                );

                assert_eq!(test.library.undo_songs().unwrap().missing, 0);

                assert_eq!(test.entry_ids_of(&from), before);
                assert_eq!(test.paths_of(&to), Vec::<String>::new());
            }
        }
    }

    #[test]
    fn a_song_that_the_user_put_in_a_folder_twice_comes_back_twice() {
        let test = TestLibrary::new();
        let [from, _] = from_and_to(&test);
        let a = test.entry_ids_of(&from)[0];
        test.library
            .transfer_entries(&from, &[a], &from, Spot::Bottom, Transfer::Add)
            .unwrap();
        let before = test.entry_ids_of(&from);
        assert_eq!(before.len(), 3);

        // The other one is still there, so the add from disk makes no entry.
        test.library.remove_entries(&from, &before[..1]).unwrap();
        test.import(test.request(&from, &["a.mp3"]));
        test.library.undo_songs().unwrap();
        assert_eq!(test.entry_ids_of(&from), before);

        // With both gone the add makes one, which takes the place of one of the two.
        test.library
            .remove_entries(&from, &[before[0], before[2]])
            .unwrap();
        test.import(test.request(&from, &["a.mp3"]));
        assert_eq!(test.entry_ids_of(&from).len(), 2);
        test.library.undo_songs().unwrap();
        assert_eq!(test.entry_ids_of(&from), before);
    }

    #[test]
    fn songs_leave_the_folder_that_theirs_merged_into_by_a_rename() {
        for transfer in [Transfer::Move, Transfer::Add] {
            let test = TestLibrary::new();
            let lists = lists(&test);
            lists.to_rock(&test, &[0], 0, transfer);
            let other = test.library.create_folder(None, "Other").unwrap();
            test.library
                .rename_folder(&lists.rock, "Other", Merge)
                .unwrap();
            assert_eq!(test.paths_of(&other), ["/m/a.mp3", "/m/e.mp3", "/m/f.mp3"]);

            let undone = test.library.undo_songs().unwrap();

            assert_eq!(undone.missing, 0);
            assert_eq!(undone.left_folder_id.as_ref(), Some(&other));
            assert_eq!(test.entry_ids_of(&lists.pop), lists.pop_ids);
            assert_eq!(test.paths_of(&other), ["/m/e.mp3", "/m/f.mp3"]);
        }
    }

    #[test]
    fn songs_leave_the_folder_that_theirs_merged_into_along_with_the_folder_around_it() {
        let test = TestLibrary::new();
        let lists = lists(&test);
        let folder = |parent_id: Option<&str>, name: &str| {
            test.library.create_folder(parent_id, name).unwrap()
        };
        let (old, new) = (folder(None, "Old"), folder(None, "New"));
        let (old_live, new_live) = (folder(Some(&old), "Live"), folder(Some(&new), "Live"));
        test.library
            .move_entries(&lists.pop, &lists.pop_ids[..2], &old_live, 0)
            .unwrap();
        test.library.rename_folder(&old, "New", Merge).unwrap();
        assert_eq!(test.paths_of(&new_live).len(), 2);

        test.library.undo_songs().unwrap();

        assert_eq!(test.entry_ids_of(&lists.pop), lists.pop_ids);
        assert_eq!(test.paths_of(&new_live), Vec::<String>::new());
    }

    #[test]
    fn a_song_that_files_from_disk_wanted_stays_in_the_folder_that_theirs_merged_into() {
        for wanted_before_the_merge in [true, false] {
            let test = TestLibrary::new();
            let [from, to] = from_and_to(&test);
            let entry_ids = test.entry_ids_of(&from);
            test.library
                .move_entries(&from, &entry_ids, &to, 0)
                .unwrap();
            let other = test.library.create_folder(None, "Other").unwrap();
            if wanted_before_the_merge {
                test.import(test.request(&to, &["a.mp3"]));
            }
            test.library.rename_folder(&to, "Other", Merge).unwrap();
            if !wanted_before_the_merge {
                test.import(test.request(&other, &["a.mp3"]));
            }

            test.library.undo_songs().unwrap();

            assert_eq!(test.entry_ids_of(&from), entry_ids);
            assert_eq!(test.paths_of(&other), [test.path("a.mp3")]);
        }
    }

    #[test]
    fn a_song_comes_back_once_when_the_folder_it_moved_to_merged_into_its_own() {
        for is_wanted in [false, true] {
            let test = TestLibrary::new();
            let [from, to] = from_and_to(&test);
            let before = test.entry_ids_of(&from);
            test.library
                .move_entries(&from, &before[..1], &to, 0)
                .unwrap();
            test.library.rename_folder(&to, "From", Merge).unwrap();
            if is_wanted {
                let progress = test.import(test.request(&from, &["a.mp3"]));
                assert_eq!(progress["alreadyThere"], 1);
            }

            test.library.undo_songs().unwrap();

            assert_eq!(test.entry_ids_of(&from), before, "{is_wanted}");
        }
    }

    #[test]
    fn a_renamed_folder_does_not_get_in_the_way() {
        let test = TestLibrary::new();
        let lists = lists(&test);
        let before = lists.everything(&test);
        lists.to_rock(&test, &[0, 3], 0, Transfer::Move);
        test.library
            .rename_folder(&lists.pop, "Pop hits", Refuse)
            .unwrap();

        test.library.undo_songs().unwrap();

        assert_eq!(lists.everything(&test), before);
    }

    #[test]
    fn a_full_writer_queue_leaves_the_undo_for_later() {
        let test = TestLibrary::new();
        let lists = lists(&test);
        let before = lists.everything(&test);
        lists.to_rock(&test, &[0], 0, Transfer::Move);
        let full = test.fill_writer_queue();

        assert!(matches!(test.library.undo_songs(), Err(Error::WriterFull)));
        full.release();
        assert_eq!(undoable(&test), json!("move"));
        test.library.undo_songs().unwrap();

        assert_eq!(lists.everything(&test), before);
    }

    #[test]
    fn a_start_has_nothing_to_undo() {
        let mut test = TestLibrary::new();
        let lists = lists(&test);
        lists.to_rock(&test, &[0], 0, Transfer::Move);

        test.restart();

        assert_nothing_to_undo(&test);
        assert_eq!(test.entry_ids_of(&lists.rock).len(), 3);
    }
}
