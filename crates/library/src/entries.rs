//! The lists: adding, moving and removing entries at a spot, pages with search, and "Sort all"
//! with its shuffle and undo.

use std::collections::HashSet;
use std::sync::Arc;

use streamline_db::folder_entries::{self, Entry, MovedEntry, SortDirection, SortField, Sorted};
use streamline_db::folders::{self, ALL_MEDIA};
use streamline_db::song_search::{self, SearchPage, SearchQuery};
use streamline_db::songs::{self, Song};
use streamline_db::{Connection, Error, pending_imports};

use crate::song_undo::{LeftSongs, Reordered, SongUndo};
use crate::{Changed, Library, MAX_SEARCH_TERM_CHARS, MAX_SEARCH_TERMS, SortUndo, UndoChange};

/// Where entries land in a list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Spot {
    /// A line in the list as it is before the change, from 0 (the top) to the number of entries
    /// (the bottom).
    Line(i64),
    /// Below the last entry, however long the list is by then.
    Bottom,
    /// Above the entry with this id, or at the bottom when that isn't in the list any more.
    Before(i64),
}

impl Spot {
    pub(crate) fn position(self, conn: &Connection, folder_id: &str) -> Result<i64, Error> {
        let found = match self {
            Self::Line(position) => Some(position),
            Self::Bottom => None,
            Self::Before(entry_id) => folder_entries::entries_of(conn, folder_id, &[entry_id])?
                .pop()
                .map(|entry| entry.position),
        };
        found.map_or_else(|| folder_entries::count(conn, folder_id), Ok)
    }
}

/// What a change does with the entries it takes to a list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transfer {
    /// They leave the list they are in.
    Move,
    /// Their items go into the list too, and the entries stay. The list may then hold an item
    /// more than once.
    Add,
}

impl Transfer {
    /// Whether the entries stay. Out of All media a move adds, since the items stay in the library.
    fn adds(self, from: &str, to: &str) -> bool {
        self == Self::Add || (from == ALL_MEDIA && from != to)
    }
}

impl Library {
    /// Adds an entry for each song at `position` of the list, in the order given, and returns
    /// their ids. `position` is a line in the list, from 0 (the top) to the number of entries
    /// (the bottom). A folder may hold an item more than once. All media refuses an item it
    /// holds with [`Error::AlreadyInLibrary`], and another folder refuses one that is not in
    /// the library with [`Error::NotInLibrary`].
    pub fn add_entries(
        &self,
        folder_id: &str,
        position: i64,
        song_ids: &[String],
    ) -> Result<Vec<i64>, Error> {
        let (folder_id, song_ids) = (folder_id.to_owned(), song_ids.to_vec());
        self.change(move |conn| {
            existing_list(conn, &folder_id)?;
            if folder_id != ALL_MEDIA
                && folder_entries::are_in_library(conn, &song_ids)?.contains(&false)
            {
                return Err(Error::NotInLibrary);
            }
            let entry_ids = folder_entries::insert(conn, &folder_id, position, &song_ids)?;
            let lists = changed_if(!entry_ids.is_empty(), [folder_id]);
            Ok(Changed::lists(entry_ids, lists))
        })
    }

    /// Moves entries to `position` of a list, as [`Library::transfer_entries`] does with
    /// [`Transfer::Move`].
    pub fn move_entries(
        &self,
        from_folder_id: &str,
        entry_ids: &[i64],
        to_folder_id: &str,
        position: i64,
    ) -> Result<Vec<i64>, Error> {
        let moved = self.transfer_entries(
            from_folder_id,
            entry_ids,
            to_folder_id,
            Spot::Line(position),
            Transfer::Move,
        )?;
        Ok(moved.into_iter().map(|entry| entry.after).collect())
    }

    /// Moves entries to a spot of a list, or adds their items there, and returns each with its id
    /// in the new place, in the order they keep among themselves. Inside one list a move keeps
    /// the ids. To another list a move removes them and inserts their items, in one transaction,
    /// so they get new ids. Out of All media a move adds, since the items stay in the library.
    /// An id that is not an entry of `from_folder_id` is skipped.
    ///
    /// [`Library::undo_songs`] undoes it. This replaces the change that could be undone before,
    /// unless every entry stays in its place.
    pub fn transfer_entries(
        &self,
        from_folder_id: &str,
        entry_ids: &[i64],
        to_folder_id: &str,
        spot: Spot,
        transfer: Transfer,
    ) -> Result<Vec<MovedEntry>, Error> {
        self.transfer(
            from_folder_id,
            entry_ids,
            to_folder_id,
            spot,
            transfer,
            None,
        )
    }

    /// Moves entries to `position` of their list, as [`Library::move_entries`] does, for a press of
    /// the keys that move songs. The moves of one `key_row` that come right after each other are one
    /// change for [`Library::undo_songs`].
    pub fn move_by_keys(
        &self,
        folder_id: &str,
        entry_ids: &[i64],
        position: i64,
        key_row: &str,
    ) -> Result<Vec<MovedEntry>, Error> {
        self.transfer(
            folder_id,
            entry_ids,
            folder_id,
            Spot::Line(position),
            Transfer::Move,
            Some(key_row.to_owned()),
        )
    }

    fn transfer(
        &self,
        from_folder_id: &str,
        entry_ids: &[i64],
        to_folder_id: &str,
        spot: Spot,
        transfer: Transfer,
        key_row: Option<String>,
    ) -> Result<Vec<MovedEntry>, Error> {
        let (from, to) = (from_folder_id.to_owned(), to_folder_id.to_owned());
        let entry_ids = entry_ids.to_vec();
        self.change(move |conn| {
            let entries = folder_entries::entries_of(conn, &from, &entry_ids)?;
            let undo = if transfer.adds(&from, &to) {
                SongUndo::Add
            } else if from == to {
                SongUndo::Order(Reordered {
                    folder_id: from.clone(),
                    before: folder_entries::order(conn, &from)?,
                    moved: entries.iter().map(|entry| entry.id).collect(),
                    key_row,
                })
            } else {
                SongUndo::Move(LeftSongs {
                    folder_id: from.clone(),
                    before: folder_entries::order(conn, &from)?,
                    entries: folder_entries::leaving(conn, &from, &entry_ids)?,
                })
            };
            let (moved, lists) = transfer_to(conn, &from, &entries, &to, spot, transfer)?;
            if lists.is_empty() {
                return Ok(Changed::lists(moved, lists));
            }
            let new_ids: Vec<i64> = moved.iter().map(|entry| entry.after).collect();
            undo.watch(conn, &new_ids)?;
            Ok(Changed {
                undo: UndoChange::SetSongs(undo),
                ..Changed::lists(moved, lists)
            })
        })
    }

    /// Removes entries from a list, and returns how many were removed. The items stay in the
    /// library, except when the list is All media: then this removes them from the library, as
    /// [`Library::remove_from_library`] does. An id that is not an entry of the list is skipped.
    ///
    /// [`Library::undo_songs`] undoes a removal from a folder, which replaces the change that could be
    /// undone before. A removal from the library has no undo.
    pub fn remove_entries(&self, folder_id: &str, entry_ids: &[i64]) -> Result<usize, Error> {
        let (folder_id, entry_ids) = (folder_id.to_owned(), entry_ids.to_vec());
        self.change(move |conn| {
            if folder_id == ALL_MEDIA {
                let song_ids = folder_entries::song_ids_of(conn, ALL_MEDIA, &entry_ids)?;
                let lists = folder_entries::remove_songs(conn, &song_ids)?;
                return Ok(Changed::lists(song_ids.len(), lists));
            }
            let left = LeftSongs {
                before: folder_entries::order(conn, &folder_id)?,
                entries: folder_entries::leaving(conn, &folder_id, &entry_ids)?,
                folder_id: folder_id.clone(),
            };
            let removed = folder_entries::remove(conn, &folder_id, &entry_ids)?;
            if removed == 0 {
                return Ok(Changed::lists(0, Vec::new()));
            }
            let undo = SongUndo::Remove(left);
            undo.watch(conn, &[])?;
            Ok(Changed {
                undo: UndoChange::SetSongs(undo),
                ..Changed::lists(removed, vec![folder_id])
            })
        })
    }

    /// Removes the items from the library: all their entries, in every list. Their rows stay,
    /// so they come back with their play counts when they are added again. Files stay on disk.
    pub fn remove_from_library(&self, song_ids: &[String]) -> Result<(), Error> {
        let song_ids = song_ids.to_vec();
        self.change(move |conn| {
            let lists = folder_entries::remove_songs(conn, &song_ids)?;
            Ok(Changed::lists((), lists))
        })
    }

    /// Removes the items of these entries of the list from the library, as
    /// [`Library::remove_from_library`] does. An id that is not an entry of the list is skipped.
    pub fn remove_items_from_library(
        &self,
        folder_id: &str,
        entry_ids: &[i64],
    ) -> Result<(), Error> {
        let (folder_id, entry_ids) = (folder_id.to_owned(), entry_ids.to_vec());
        self.change(move |conn| {
            let song_ids = folder_entries::song_ids_of(conn, &folder_id, &entry_ids)?;
            let lists = folder_entries::remove_songs(conn, &song_ids)?;
            Ok(Changed::lists((), lists))
        })
    }

    /// The items of these entries of the list, once each, in the order of the list. An id that is
    /// not an entry of the list is skipped.
    pub fn items_of_entries(&self, folder_id: &str, entry_ids: &[i64]) -> Result<Vec<Song>, Error> {
        let reader = self.reader();
        let mut song_ids = folder_entries::song_ids_of(&reader, folder_id, entry_ids)?;
        let mut seen = HashSet::new();
        song_ids.retain(|song_id| seen.insert(song_id.clone()));
        songs::get_many(&reader, &song_ids)
    }

    /// The song of each of these entries of the list, in the order of the list. An id that is not an
    /// entry of the list is skipped.
    pub fn song_ids_of_entries(
        &self,
        folder_id: &str,
        entry_ids: &[i64],
    ) -> Result<Vec<String>, Error> {
        folder_entries::song_ids_of(&self.reader(), folder_id, entry_ids)
    }

    /// The items of the library with these ids, in the order of the ids. An id that is not an
    /// item of the library is skipped.
    pub fn items(&self, song_ids: &[String]) -> Result<Vec<Song>, Error> {
        songs::get_many(&self.reader(), song_ids)
    }

    /// [`read_page`] on the library's read connection.
    pub fn page(&self, query: &SearchQuery) -> Result<SearchPage, Error> {
        read_page(&self.reader(), query)
    }

    /// The ids of the entries that [`Library::page`] finds for `text` and `only_marked`, from the
    /// `offset`th on and at most `limit` of them, in the order of the list. A page holds 200 items at most, and
    /// this has no such cut: it is how the webview selects a whole list.
    pub fn entry_ids(
        &self,
        folder_id: &str,
        text: &str,
        only_marked: bool,
        offset: u32,
        limit: u32,
    ) -> Result<Vec<i64>, Error> {
        song_search::entry_ids(
            &self.reader(),
            folder_id,
            &cut_search_text(text),
            only_marked,
            offset,
            limit,
        )
    }

    /// "Sort all": sorts every entry of the list in one write, as
    /// [`folder_entries::sort`] does, and keeps the order it had for [`Library::undo_sort`].
    /// Imports into this list lose their spot, so the rest of their items go to the bottom.
    pub fn sort(
        &self,
        folder_id: &str,
        field: SortField,
        direction: SortDirection,
    ) -> Result<(), Error> {
        self.reorder(folder_id, move |conn, folder_id| {
            folder_entries::sort(conn, folder_id, field, direction)
        })
    }

    /// "Shuffle": puts every entry of the list in a random order in one write, as
    /// [`folder_entries::shuffle`] does. It counts as a sort: [`Library::undo_sort`] brings the
    /// old order back, and imports into this list lose their spot.
    pub fn shuffle(&self, folder_id: &str) -> Result<(), Error> {
        self.reorder(folder_id, |conn, folder_id| {
            folder_entries::shuffle(conn, folder_id, &mut rand::rng())
        })
    }

    fn reorder(
        &self,
        folder_id: &str,
        order: impl FnOnce(&Connection, &str) -> Result<Sorted, Error> + Send + 'static,
    ) -> Result<(), Error> {
        let folder_id = folder_id.to_owned();
        self.change(move |conn| {
            existing_list(conn, &folder_id)?;
            let sorted = Arc::new(order(conn, &folder_id)?);
            pending_imports::clear_spots(conn, &folder_id)?;
            Ok(Changed {
                undo: UndoChange::Set(SortUndo {
                    folder_id: folder_id.clone(),
                    sorted,
                }),
                ..Changed::lists((), vec![folder_id])
            })
        })
    }

    /// Puts the list back in the order it had before the last sort. Only the last sorted list
    /// can be undone, and only until it changes again: otherwise this is refused with
    /// [`Error::NothingToUndo`].
    pub fn undo_sort(&self, folder_id: &str) -> Result<(), Error> {
        let sorted = match &self.shared.changes().sort_undo {
            Some(undo) if undo.folder_id == folder_id => Arc::clone(&undo.sorted),
            _ => return Err(Error::NothingToUndo),
        };
        let folder_id = folder_id.to_owned();
        let restored = self.change(move |conn| {
            let restored =
                folder_entries::restore_order(conn, &folder_id, &sorted.after, &sorted.before)?;
            Ok(Changed {
                undo: UndoChange::Clear(sorted),
                ..Changed::lists(restored, changed_if(restored, [folder_id]))
            })
        })?;
        if !restored {
            return Err(Error::NothingToUndo);
        }
        Ok(())
    }
}

/// A page of a list, as [`song_search::search`] finds it: All media for the whole library. Any
/// connection but the writer's does, so it works while the writer is busy.
///
/// Text past [`MAX_SEARCH_TERMS`] terms of [`MAX_SEARCH_TERM_CHARS`] characters is left out.
pub fn read_page(conn: &Connection, query: &SearchQuery) -> Result<SearchPage, Error> {
    let query = SearchQuery {
        text: cut_search_text(&query.text),
        ..query.clone()
    };
    song_search::search(conn, &query)
}

/// The text with the terms past [`MAX_SEARCH_TERMS`] left out, and each term cut to
/// [`MAX_SEARCH_TERM_CHARS`] characters.
fn cut_search_text(text: &str) -> String {
    text.split_whitespace()
        .take(MAX_SEARCH_TERMS)
        .map(|term| term.chars().take(MAX_SEARCH_TERM_CHARS).collect::<String>())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Does what [`Library::transfer_entries`] says, for these entries of `from`. Returns each with its id
/// in the new place, and the lists that changed: none when every entry stays in its place.
pub(crate) fn transfer_to(
    conn: &Connection,
    from: &str,
    entries: &[Entry],
    to: &str,
    spot: Spot,
    transfer: Transfer,
) -> Result<(Vec<MovedEntry>, Vec<String>), Error> {
    existing_list(conn, from)?;
    existing_list(conn, to)?;
    let position = spot.position(conn, to)?;
    let entry_ids: Vec<i64> = entries.iter().map(|entry| entry.id).collect();
    let (new_ids, lists) = if transfer.adds(from, to) {
        let song_ids: Vec<&String> = entries.iter().map(|entry| &entry.song_id).collect();
        let added = folder_entries::insert(conn, to, position, &song_ids)?;
        (added, vec![to.to_owned()])
    } else if from == to {
        let moved = folder_entries::move_to(conn, from, &entry_ids, position)?;
        // When these keep their places, so do the others.
        let stayed = folder_entries::entries_of(conn, from, &entry_ids)? == entries;
        (moved, changed_if(!stayed, [from.to_owned()]))
    } else {
        let moved = folder_entries::move_to_folder(conn, from, &entry_ids, to, position)?;
        (moved, vec![from.to_owned(), to.to_owned()])
    };
    let lists = changed_if(!new_ids.is_empty(), lists);
    let moved = entry_ids
        .into_iter()
        .zip(new_ids)
        .map(|(before, after)| MovedEntry { before, after })
        .collect();
    Ok((moved, lists))
}

pub(crate) fn existing_list(conn: &Connection, folder_id: &str) -> Result<(), Error> {
    folders::get(conn, folder_id)?.ok_or(Error::FolderNotFound)?;
    Ok(())
}

pub(crate) fn changed_if(changed: bool, lists: impl IntoIterator<Item = String>) -> Vec<String> {
    if changed {
        lists.into_iter().collect()
    } else {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use streamline_db::folder_entries::{MovedEntry, SortDirection, SortField};
    use streamline_db::folders::ALL_MEDIA;
    use streamline_db::song_search::{PAGE_SIZE, SearchPage, SearchQuery};
    use streamline_db::{Error, folder_entries, pending_imports, songs};

    use crate::testing::{TestLibrary, wait};
    use crate::{MAX_SEARCH_TERMS, Spot, Transfer};

    fn assert_no_gaps(test: &TestLibrary, folder_id: &str) {
        let positions: Vec<i64> = folder_entries::list(&test.reader, folder_id, 0, u32::MAX)
            .unwrap()
            .into_iter()
            .map(|entry| entry.position)
            .collect();
        let expected: Vec<i64> = (0..positions.len() as i64).collect();
        assert_eq!(positions, expected, "{folder_id} has gaps");
    }

    fn query(folder_id: &str, text: &str) -> SearchQuery {
        SearchQuery {
            folder_id: folder_id.to_owned(),
            text: text.to_owned(),
            offset: 0,
            limit: PAGE_SIZE,
            only_marked: false,
        }
    }

    fn page_paths(page: &SearchPage) -> Vec<&str> {
        page.items
            .iter()
            .map(|item| item.song.path.as_str())
            .collect()
    }

    /// a.mp3 to e.mp3 in All media, and in Pop in that order.
    fn pop_with_five(test: &TestLibrary) -> (String, Vec<String>, Vec<i64>) {
        let songs =
            test.add_to_library(&["/m/a.mp3", "/m/b.mp3", "/m/c.mp3", "/m/d.mp3", "/m/e.mp3"]);
        let pop = test.library.create_folder(None, "Pop").unwrap();
        let entry_ids = test.library.add_entries(&pop, 0, &songs).unwrap();
        (pop, songs, entry_ids)
    }

    #[test]
    fn the_items_of_entries_come_once_each_and_ids_of_other_lists_are_skipped() {
        let test = TestLibrary::new();
        let (pop, songs, entry_ids) = pop_with_five(&test);
        let twice = test.library.add_entries(&pop, 5, &songs[3..4]).unwrap();
        let all_media = test.entry_ids_of(ALL_MEDIA);

        let found = test
            .library
            .items_of_entries(&pop, &[entry_ids[3], entry_ids[1], twice[0], all_media[0]])
            .unwrap();

        let paths: Vec<&str> = found.iter().map(|song| song.path.as_str()).collect();
        assert_eq!(paths, ["/m/b.mp3", "/m/d.mp3"]);
    }

    #[test]
    fn the_items_with_ids_are_those_of_the_library() {
        let test = TestLibrary::new();
        let songs = test.add_to_library(&["/m/a.mp3", "/m/b.mp3"]);
        test.library.remove_from_library(&songs[1..]).unwrap();

        let found = test
            .library
            .items(&[songs[1].clone(), songs[0].clone(), "nope".to_owned()])
            .unwrap();

        let paths: Vec<&str> = found.iter().map(|song| song.path.as_str()).collect();
        assert_eq!(paths, ["/m/a.mp3"]);
    }

    #[test]
    fn entries_are_added_at_the_top_the_middle_and_the_bottom_without_gaps() {
        let test = TestLibrary::new();
        let songs = test.add_to_library(&["/m/a.mp3", "/m/b.mp3", "/m/c.mp3", "/m/d.mp3"]);
        let pop = test.library.create_folder(None, "Pop").unwrap();

        test.library.add_entries(&pop, 0, &songs[0..1]).unwrap();
        test.library.add_entries(&pop, 0, &songs[1..2]).unwrap();
        test.library.add_entries(&pop, 1, &songs[2..3]).unwrap();
        let added = test.library.add_entries(&pop, 3, &songs[3..4]).unwrap();

        assert_eq!(
            test.paths_of(&pop),
            ["/m/b.mp3", "/m/c.mp3", "/m/a.mp3", "/m/d.mp3"]
        );
        assert_eq!(added, test.entry_ids_of(&pop)[3..]);
        assert_no_gaps(&test, &pop);
    }

    #[test]
    fn an_item_can_be_in_a_folder_twice_but_all_media_refuses_one_it_holds() {
        let test = TestLibrary::new();
        let (pop, songs, _) = pop_with_five(&test);

        test.library.add_entries(&pop, 5, &songs[0..1]).unwrap();
        let refused = test.library.add_entries(ALL_MEDIA, 0, &songs[0..1]);

        assert!(matches!(refused, Err(Error::AlreadyInLibrary)));
        assert_eq!(test.paths_of(&pop).len(), 6);
        assert_eq!(test.paths_of(ALL_MEDIA).len(), 5);
    }

    #[test]
    fn an_item_that_is_not_in_the_library_is_not_added_to_a_folder() {
        let test = TestLibrary::new();
        let (pop, songs, _) = pop_with_five(&test);
        test.library.remove_from_library(&songs[0..1]).unwrap();

        let refused = test.library.add_entries(&pop, 0, &songs[0..2]);

        assert!(matches!(refused, Err(Error::NotInLibrary)));
        assert_eq!(test.paths_of(&pop).len(), 4);
    }

    #[test]
    fn entries_of_a_folder_that_is_not_there_are_refused() {
        let test = TestLibrary::new();
        let (pop, songs, entry_ids) = pop_with_five(&test);

        assert!(matches!(
            test.library.add_entries("nope", 0, &songs),
            Err(Error::FolderNotFound)
        ));
        assert!(matches!(
            test.library.move_entries(&pop, &entry_ids, "nope", 0),
            Err(Error::FolderNotFound)
        ));
        assert!(matches!(
            test.library
                .sort("nope", SortField::Title, SortDirection::Ascending),
            Err(Error::FolderNotFound)
        ));
        assert!(matches!(
            test.library.shuffle("nope"),
            Err(Error::FolderNotFound)
        ));
    }

    #[test]
    fn moving_inside_a_list_keeps_the_ids_and_leaves_no_gaps() {
        let test = TestLibrary::new();
        let (pop, _, ids) = pop_with_five(&test);

        let moved = test
            .library
            .move_entries(&pop, &[ids[4], ids[1]], &pop, 1)
            .unwrap();

        assert_eq!(moved, [ids[1], ids[4]]);
        assert_eq!(
            test.entry_ids_of(&pop),
            [ids[0], ids[1], ids[4], ids[2], ids[3]]
        );
        assert_no_gaps(&test, &pop);
        let to_the_bottom = test.library.move_entries(&pop, &[ids[0]], &pop, 5).unwrap();
        assert_eq!(to_the_bottom, [ids[0]]);
        assert_eq!(
            test.entry_ids_of(&pop),
            [ids[1], ids[4], ids[2], ids[3], ids[0]]
        );
    }

    #[test]
    fn moving_to_another_folder_removes_and_inserts_at_the_spot() {
        let test = TestLibrary::new();
        let (pop, songs, ids) = pop_with_five(&test);
        let rock = test.library.create_folder(None, "Rock").unwrap();
        test.library.add_entries(&rock, 0, &songs[0..2]).unwrap();

        let moved = test
            .library
            .move_entries(&pop, &[ids[4], ids[2]], &rock, 1)
            .unwrap();

        assert_eq!(test.paths_of(&pop), ["/m/a.mp3", "/m/b.mp3", "/m/d.mp3"]);
        assert_eq!(
            test.paths_of(&rock),
            ["/m/a.mp3", "/m/c.mp3", "/m/e.mp3", "/m/b.mp3"]
        );
        assert_eq!(moved, test.entry_ids_of(&rock)[1..3]);
        assert_no_gaps(&test, &pop);
        assert_no_gaps(&test, &rock);
        assert_eq!(test.paths_of(ALL_MEDIA).len(), 5);
    }

    #[test]
    fn a_refused_move_to_another_folder_changes_neither_folder() {
        let test = TestLibrary::new();
        let (pop, _, ids) = pop_with_five(&test);
        let rock = test.library.create_folder(None, "Rock").unwrap();

        let outside = test.library.move_entries(&pop, &ids[0..1], &rock, 1);
        let into_all_media = test.library.move_entries(&pop, &ids[0..1], ALL_MEDIA, 0);

        assert!(matches!(
            outside,
            Err(Error::PositionOutOfRange {
                position: 1,
                length: 0
            })
        ));
        assert!(matches!(into_all_media, Err(Error::AlreadyInLibrary)));
        assert_eq!(test.entry_ids_of(&pop), ids);
        assert!(test.paths_of(&rock).is_empty());
        assert_eq!(test.paths_of(ALL_MEDIA).len(), 5);
    }

    #[test]
    fn moving_out_of_all_media_adds_to_the_folder_and_keeps_all_media() {
        let test = TestLibrary::new();
        let test_songs = test.add_to_library(&["/m/a.mp3", "/m/b.mp3"]);
        let all_media = test.entry_ids_of(ALL_MEDIA);
        let pop = test.library.create_folder(None, "Pop").unwrap();

        let moved = test
            .library
            .move_entries(ALL_MEDIA, &all_media, &pop, 0)
            .unwrap();

        assert_eq!(test.paths_of(&pop), ["/m/a.mp3", "/m/b.mp3"]);
        assert_eq!(moved, test.entry_ids_of(&pop));
        assert_eq!(test.entry_ids_of(ALL_MEDIA), all_media);
        assert_eq!(test_songs.len(), 2);
    }

    #[test]
    fn adding_to_another_list_keeps_the_entries_and_can_put_an_item_in_twice() {
        let test = TestLibrary::new();
        let (pop, songs, ids) = pop_with_five(&test);
        let rock = test.library.create_folder(None, "Rock").unwrap();
        test.library.add_entries(&rock, 0, &songs[0..2]).unwrap();

        let added = test
            .library
            .transfer_entries(&pop, &[ids[4], ids[0]], &rock, Spot::Line(1), Transfer::Add)
            .unwrap();
        let at_bottom = test
            .library
            .transfer_entries(&pop, &ids[1..2], &rock, Spot::Bottom, Transfer::Add)
            .unwrap();

        assert_eq!(test.entry_ids_of(&pop), ids);
        assert_eq!(
            test.paths_of(&rock),
            ["/m/a.mp3", "/m/a.mp3", "/m/e.mp3", "/m/b.mp3", "/m/b.mp3"]
        );
        let rock_ids = test.entry_ids_of(&rock);
        let now = |before, after| MovedEntry { before, after };
        assert_eq!(added, [now(ids[0], rock_ids[1]), now(ids[4], rock_ids[2])]);
        assert_eq!(at_bottom, [now(ids[1], rock_ids[4])]);
        assert_no_gaps(&test, &rock);
    }

    #[test]
    fn entries_go_above_another_one_or_to_the_bottom_once_that_is_gone() {
        let test = TestLibrary::new();
        let (pop, songs, ids) = pop_with_five(&test);
        let rock = test.library.create_folder(None, "Rock").unwrap();
        let rock_ids = test.library.add_entries(&rock, 0, &songs[0..2]).unwrap();
        let transfer = |entry_ids: &[i64], to: &str, before| {
            test.library
                .transfer_entries(&pop, entry_ids, to, Spot::Before(before), Transfer::Move)
                .unwrap()
        };

        let moved = transfer(&[ids[4], 9_999, ids[2]], &rock, rock_ids[1]);
        assert_eq!(
            test.paths_of(&rock),
            ["/m/a.mp3", "/m/c.mp3", "/m/e.mp3", "/m/b.mp3"]
        );
        let now = test.entry_ids_of(&rock);
        let pairs: Vec<_> = moved.iter().map(|it| (it.before, it.after)).collect();
        assert_eq!(pairs, [(ids[2], now[1]), (ids[4], now[2])]);

        let within = transfer(&[ids[3]], &pop, ids[0]);
        assert_eq!((within[0].before, within[0].after), (ids[3], ids[3]));
        assert_eq!(test.entry_ids_of(&pop), [ids[3], ids[0], ids[1]]);
        // The entry has to be in the list that they go to.
        for not_there in [rock_ids[0], ids[4], 9_999] {
            transfer(&ids[3..4], &pop, ids[0]);
            transfer(&ids[3..4], &pop, not_there);
            assert_eq!(test.entry_ids_of(&pop), [ids[0], ids[1], ids[3]]);
        }
        assert_no_gaps(&test, &pop);
        assert_no_gaps(&test, &rock);
    }

    #[test]
    fn a_move_to_the_bottom_goes_below_the_last_entry_of_that_list() {
        let test = TestLibrary::new();
        let (pop, songs, ids) = pop_with_five(&test);
        let rock = test.library.create_folder(None, "Rock").unwrap();
        test.library.add_entries(&rock, 0, &songs[0..1]).unwrap();

        test.library
            .transfer_entries(&pop, &ids[0..2], &pop, Spot::Bottom, Transfer::Move)
            .unwrap();
        test.library
            .transfer_entries(&pop, &ids[2..3], &rock, Spot::Bottom, Transfer::Move)
            .unwrap();
        let all_media = test.entry_ids_of(ALL_MEDIA);
        test.library
            .transfer_entries(
                ALL_MEDIA,
                &all_media[4..],
                &rock,
                Spot::Bottom,
                Transfer::Move,
            )
            .unwrap();

        assert_eq!(
            test.paths_of(&pop),
            ["/m/d.mp3", "/m/e.mp3", "/m/a.mp3", "/m/b.mp3"]
        );
        assert_eq!(test.paths_of(&rock), ["/m/a.mp3", "/m/c.mp3", "/m/e.mp3"]);
        assert_eq!(test.entry_ids_of(ALL_MEDIA), all_media);
        assert_no_gaps(&test, &pop);
        assert_no_gaps(&test, &rock);
    }

    #[test]
    fn the_items_of_entries_of_a_folder_are_removed_from_the_library() {
        let test = TestLibrary::new();
        let (pop, _, ids) = pop_with_five(&test);
        let rock = test.library.create_folder(None, "Rock").unwrap();
        test.library
            .transfer_entries(&pop, &ids[0..2], &rock, Spot::Bottom, Transfer::Add)
            .unwrap();

        test.library
            .remove_items_from_library(&pop, &[ids[1], ids[3], 9_999])
            .unwrap();

        assert_eq!(test.paths_of(&pop), ["/m/a.mp3", "/m/c.mp3", "/m/e.mp3"]);
        assert_eq!(test.paths_of(&rock), ["/m/a.mp3"]);
        assert_eq!(
            test.paths_of(ALL_MEDIA),
            ["/m/a.mp3", "/m/c.mp3", "/m/e.mp3"]
        );
    }

    #[test]
    fn removing_from_a_folder_leaves_no_gaps_and_keeps_the_item_in_the_library() {
        let test = TestLibrary::new();
        let (pop, _, ids) = pop_with_five(&test);

        let removed = test
            .library
            .remove_entries(&pop, &[ids[0], ids[2], 9_999])
            .unwrap();

        assert_eq!(removed, 2);
        assert_eq!(test.paths_of(&pop), ["/m/b.mp3", "/m/d.mp3", "/m/e.mp3"]);
        assert_no_gaps(&test, &pop);
        assert_eq!(test.paths_of(ALL_MEDIA).len(), 5);
    }

    #[test]
    fn removing_from_all_media_removes_from_the_library() {
        let test = TestLibrary::new();
        let (pop, _, _) = pop_with_five(&test);
        let all_media = test.entry_ids_of(ALL_MEDIA);

        let removed = test
            .library
            .remove_entries(ALL_MEDIA, &all_media[1..3])
            .unwrap();

        assert_eq!(removed, 2);
        assert_eq!(
            test.paths_of(ALL_MEDIA),
            ["/m/a.mp3", "/m/d.mp3", "/m/e.mp3"]
        );
        assert_eq!(test.paths_of(&pop), ["/m/a.mp3", "/m/d.mp3", "/m/e.mp3"]);
        assert_no_gaps(&test, ALL_MEDIA);
        assert_no_gaps(&test, &pop);
    }

    #[test]
    fn removing_from_the_library_keeps_the_row_and_its_play_count() {
        let test = TestLibrary::new();
        let (pop, songs, _) = pop_with_five(&test);
        let played = songs[1].clone();
        test.write(move |conn| {
            conn.execute("UPDATE songs SET play_count = 7 WHERE id = ?1", [played])?;
            Ok(())
        });

        test.library.remove_from_library(&songs[1..2]).unwrap();

        assert_eq!(test.paths_of(ALL_MEDIA).len(), 4);
        assert_eq!(test.paths_of(&pop).len(), 4);
        let song = songs::get(&test.reader, &songs[1]).unwrap().unwrap();
        assert_eq!(song.play_count, 7);
        assert_eq!(test.song_count(), 5);

        test.library
            .add_entries(ALL_MEDIA, 0, &songs[1..2])
            .unwrap();

        let page = test.library.page(&query(ALL_MEDIA, "b.mp3")).unwrap();
        assert_eq!(page.items[0].song.play_count, 7);
        assert_eq!(page.items[0].position, 0);
    }

    #[test]
    fn search_in_one_list_and_in_the_whole_library_keeps_the_order_of_the_list() {
        let test = TestLibrary::new();
        let (pop, _, ids) = pop_with_five(&test);
        test.library.move_entries(&pop, &[ids[3]], &pop, 0).unwrap();
        test.library
            .move_entries(ALL_MEDIA, &test.entry_ids_of(ALL_MEDIA)[1..2], ALL_MEDIA, 5)
            .unwrap();

        let in_pop = test.library.page(&query(&pop, "mp3")).unwrap();
        let in_library = test.library.page(&query(ALL_MEDIA, "mp3")).unwrap();

        assert_eq!(
            page_paths(&in_pop),
            ["/m/d.mp3", "/m/a.mp3", "/m/b.mp3", "/m/c.mp3", "/m/e.mp3"]
        );
        assert_eq!(
            page_paths(&in_library),
            ["/m/a.mp3", "/m/c.mp3", "/m/d.mp3", "/m/e.mp3", "/m/b.mp3"]
        );
    }

    #[test]
    fn the_entry_ids_of_a_range_follow_the_list_and_the_search() {
        let test = TestLibrary::new();
        let (pop, _, ids) = pop_with_five(&test);
        test.library.move_entries(&pop, &[ids[3]], &pop, 0).unwrap();
        let in_order = test.entry_ids_of(&pop);

        let all = test.library.entry_ids(&pop, "", false, 0, 100).unwrap();
        let middle = test.library.entry_ids(&pop, "", false, 1, 3).unwrap();
        let found = test
            .library
            .entry_ids(&pop, "mp3 d", false, 0, 100)
            .unwrap();

        assert_eq!(all, in_order);
        assert_eq!(middle, in_order[1..4]);
        assert_eq!(found, in_order[..1]);
    }

    #[test]
    fn search_text_that_is_too_long_is_cut_for_the_entry_ids_too() {
        let test = TestLibrary::new();
        test.add_to_library(&["/m/song.mp3"]);
        let found = |text: String| {
            test.library
                .entry_ids(ALL_MEDIA, &text, false, 0, 10)
                .unwrap()
                .len()
        };

        assert_eq!(found("song ".repeat(2_000)), 1);
        assert_eq!(found("x".repeat(100_000)), 0);
        assert_eq!(
            found(format!("{} nothing", "song ".repeat(MAX_SEARCH_TERMS))),
            1
        );
    }

    #[test]
    fn a_page_reads_while_the_writer_is_busy() {
        let test = TestLibrary::new();
        test.add_to_library(&["/m/a.mp3"]);
        let stalled = test.stall_writer();

        let page = test.library.page(&query(ALL_MEDIA, "")).unwrap();

        assert_eq!(page_paths(&page), ["/m/a.mp3"]);
        drop(stalled);
    }

    #[test]
    fn search_text_that_is_too_long_is_cut_instead_of_refused() {
        let test = TestLibrary::new();
        test.add_to_library(&["/m/song.mp3"]);
        let total = |text: String| test.library.page(&query(ALL_MEDIA, &text)).unwrap().total;

        assert_eq!(total("song ".repeat(2_000)), 1);
        assert_eq!(total("x".repeat(100_000)), 0);
        // The terms past the limit are left out.
        assert_eq!(
            total(format!("{} nothing", "song ".repeat(MAX_SEARCH_TERMS))),
            1
        );
    }

    #[test]
    fn a_sort_orders_the_whole_list_and_undo_brings_the_order_back() {
        let test = TestLibrary::new();
        let (pop, _, ids) = pop_with_five(&test);
        test.library.move_entries(&pop, &[ids[0]], &pop, 5).unwrap();
        let before = test.entry_ids_of(&pop);

        test.library
            .sort(&pop, SortField::Title, SortDirection::Descending)
            .unwrap();

        assert_eq!(
            test.paths_of(&pop),
            ["/m/e.mp3", "/m/d.mp3", "/m/c.mp3", "/m/b.mp3", "/m/a.mp3"]
        );
        assert_eq!(test.library_state()["undoSortFolderId"], json!(pop));
        test.library.undo_sort(&pop).unwrap();
        assert_eq!(test.entry_ids_of(&pop), before);
        assert_eq!(test.library_state()["undoSortFolderId"], Value::Null);
        assert!(matches!(
            test.library.undo_sort(&pop),
            Err(Error::NothingToUndo)
        ));
    }

    #[test]
    fn a_shuffle_keeps_every_entry_and_undo_brings_the_order_back() {
        let test = TestLibrary::new();
        let (pop, _, ids) = pop_with_five(&test);
        test.library.move_entries(&pop, &[ids[0]], &pop, 5).unwrap();
        let before = test.entry_ids_of(&pop);

        test.library.shuffle(&pop).unwrap();

        let mut after = test.entry_ids_of(&pop);
        after.sort_unstable();
        assert_eq!(after, ids);
        assert_eq!(test.library_state()["undoSortFolderId"], json!(pop));
        test.library.undo_sort(&pop).unwrap();
        assert_eq!(test.entry_ids_of(&pop), before);
        assert_eq!(test.library_state()["undoSortFolderId"], Value::Null);
        assert!(matches!(
            test.library.undo_sort(&pop),
            Err(Error::NothingToUndo)
        ));
    }

    #[test]
    fn a_shuffle_can_be_shuffled_again_and_undone_back_to_the_order_before_the_last() {
        let test = TestLibrary::new();
        let (pop, _, _) = pop_with_five(&test);
        test.library.shuffle(&pop).unwrap();
        let first = test.entry_ids_of(&pop);

        test.library.shuffle(&pop).unwrap();

        test.library.undo_sort(&pop).unwrap();
        assert_eq!(test.entry_ids_of(&pop), first);
    }

    #[test]
    fn undo_is_gone_after_another_change_to_a_shuffled_list() {
        let test = TestLibrary::new();
        let (pop, _, ids) = pop_with_five(&test);
        test.library.shuffle(&pop).unwrap();

        test.library.remove_entries(&pop, &ids[0..1]).unwrap();

        assert_eq!(test.library_state()["undoSortFolderId"], Value::Null);
        assert!(matches!(
            test.library.undo_sort(&pop),
            Err(Error::NothingToUndo)
        ));
    }

    #[test]
    fn a_shuffle_clears_the_spot_of_an_import_into_that_list() {
        let test = TestLibrary::new();
        let (pop, _, ids) = pop_with_five(&test);
        let spot = ids[2];
        let pop_import = {
            let pop = pop.clone();
            let (sender, receiver) = std::sync::mpsc::channel();
            wait(
                test.writer
                    .write(move |conn| {
                        let import = pending_imports::create(conn, &pop, false, Some(spot), &[])?;
                        sender.send(import).unwrap();
                        Ok(())
                    })
                    .unwrap(),
            )
            .unwrap();
            receiver.recv().unwrap()
        };

        test.library.shuffle(&pop).unwrap();

        let import = pending_imports::get(&test.reader, pop_import)
            .unwrap()
            .unwrap();
        assert_eq!(import.before_entry_id, None);
    }

    #[test]
    fn there_is_nothing_to_undo_without_a_sort_of_that_list() {
        let test = TestLibrary::new();
        let (pop, _, _) = pop_with_five(&test);
        test.library
            .sort(&pop, SortField::Title, SortDirection::Descending)
            .unwrap();

        assert!(matches!(
            test.library.undo_sort(ALL_MEDIA),
            Err(Error::NothingToUndo)
        ));
        test.library.undo_sort(&pop).unwrap();
    }

    #[test]
    fn undo_is_gone_after_another_change_to_that_list() {
        // A change gets the library, Pop, the songs and Pop's entry ids.
        type Change = fn(&TestLibrary, &str, &[String], &[i64]);
        let changes: [Change; 5] = [
            |test, pop, songs, _| {
                test.library.add_entries(pop, 0, &songs[0..1]).unwrap();
            },
            |test, pop, _, ids| {
                test.library.move_entries(pop, &ids[0..1], pop, 0).unwrap();
            },
            |test, pop, _, ids| {
                test.library.remove_entries(pop, &ids[0..1]).unwrap();
            },
            |test, _, songs, _| {
                test.library.remove_from_library(&songs[0..1]).unwrap();
            },
            |test, pop, _, _| {
                test.library.delete_folder(pop).unwrap();
            },
        ];
        for (index, change) in changes.iter().enumerate() {
            let test = TestLibrary::new();
            let (pop, songs, ids) = pop_with_five(&test);
            test.library
                .sort(&pop, SortField::Title, SortDirection::Descending)
                .unwrap();

            change(&test, &pop, &songs, &ids);

            assert_eq!(
                test.library_state()["undoSortFolderId"],
                Value::Null,
                "change {index}"
            );
            assert!(
                matches!(test.library.undo_sort(&pop), Err(Error::NothingToUndo)),
                "change {index}"
            );
        }
    }

    #[test]
    fn undo_stays_after_a_change_to_another_list_or_a_rename() {
        let test = TestLibrary::new();
        let (pop, songs, _) = pop_with_five(&test);
        let rock = test.library.create_folder(None, "Rock").unwrap();
        test.library
            .sort(&pop, SortField::Title, SortDirection::Descending)
            .unwrap();

        test.library.add_entries(&rock, 0, &songs).unwrap();
        test.library
            .rename_folder(&pop, "Pop hits", crate::OnNameClash::Refuse)
            .unwrap();

        assert_eq!(test.library_state()["undoSortFolderId"], json!(pop));
        test.library.undo_sort(&pop).unwrap();
        assert_eq!(test.paths_of(&pop)[0], "/m/a.mp3");
    }

    #[test]
    fn only_the_last_sorted_list_can_be_undone() {
        let test = TestLibrary::new();
        let (pop, songs, _) = pop_with_five(&test);
        let rock = test.library.create_folder(None, "Rock").unwrap();
        test.library.add_entries(&rock, 0, &songs).unwrap();
        test.library
            .sort(&pop, SortField::Title, SortDirection::Descending)
            .unwrap();

        test.library
            .sort(&rock, SortField::Title, SortDirection::Descending)
            .unwrap();

        assert!(matches!(
            test.library.undo_sort(&pop),
            Err(Error::NothingToUndo)
        ));
        assert_eq!(test.library_state()["undoSortFolderId"], json!(rock));
        test.library.undo_sort(&rock).unwrap();
    }

    #[test]
    fn a_sort_clears_the_spot_of_an_import_into_that_list_only() {
        let test = TestLibrary::new();
        let (pop, songs, ids) = pop_with_five(&test);
        let rock = test.library.create_folder(None, "Rock").unwrap();
        let rock_ids = test.library.add_entries(&rock, 0, &songs).unwrap();
        let (pop_spot, rock_spot) = (ids[2], rock_ids[2]);
        let (pop_import, rock_import) = {
            let (pop, rock) = (pop.clone(), rock.clone());
            let (sender, receiver) = std::sync::mpsc::channel();
            wait(
                test.writer
                    .write(move |conn| {
                        let pop_import =
                            pending_imports::create(conn, &pop, false, Some(pop_spot), &[])?;
                        let rock_import =
                            pending_imports::create(conn, &rock, false, Some(rock_spot), &[])?;
                        sender.send((pop_import, rock_import)).unwrap();
                        Ok(())
                    })
                    .unwrap(),
            )
            .unwrap();
            receiver.recv().unwrap()
        };

        test.library
            .sort(&pop, SortField::Title, SortDirection::Descending)
            .unwrap();

        let spot = |import_id| {
            pending_imports::get(&test.reader, import_id)
                .unwrap()
                .unwrap()
                .before_entry_id
        };
        assert_eq!(spot(pop_import), None);
        assert_eq!(spot(rock_import), Some(rock_spot));
    }

    #[test]
    fn every_change_to_a_list_counts_in_the_revision() {
        let test = TestLibrary::new();
        let (pop, songs, ids) = pop_with_five(&test);
        let revision = || test.library_state()["revision"].as_u64().unwrap();
        let start = revision();

        test.library.add_entries(&pop, 0, &songs[0..1]).unwrap();
        test.library
            .move_entries(&pop, &ids[0..1], &pop, 0)
            .unwrap();
        test.library.remove_entries(&pop, &ids[0..1]).unwrap();
        test.library
            .sort(&pop, SortField::Title, SortDirection::Ascending)
            .unwrap();
        test.library.undo_sort(&pop).unwrap();
        test.library.remove_from_library(&songs[0..1]).unwrap();

        assert_eq!(revision(), start + 6);
    }

    #[test]
    fn a_full_writer_queue_refuses_list_changes_with_a_typed_error() {
        let test = TestLibrary::new();
        let (pop, songs, ids) = pop_with_five(&test);
        test.library
            .sort(&pop, SortField::Title, SortDirection::Descending)
            .unwrap();
        let full = test.fill_writer_queue();
        let library = &test.library;

        assert!(matches!(
            library.add_entries(&pop, 0, &songs),
            Err(Error::WriterFull)
        ));
        assert!(matches!(
            library.move_entries(&pop, &ids, &pop, 0),
            Err(Error::WriterFull)
        ));
        assert!(matches!(
            library.remove_entries(&pop, &ids),
            Err(Error::WriterFull)
        ));
        assert!(matches!(
            library.remove_from_library(&songs),
            Err(Error::WriterFull)
        ));
        assert!(matches!(
            library.sort(&pop, SortField::Title, SortDirection::Ascending),
            Err(Error::WriterFull)
        ));
        assert!(matches!(library.shuffle(&pop), Err(Error::WriterFull)));
        assert!(matches!(library.undo_sort(&pop), Err(Error::WriterFull)));
        full.release();
        library.undo_sort(&pop).unwrap();
        assert_eq!(test.entry_ids_of(&pop), ids);
    }
}
