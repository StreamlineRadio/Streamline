//! The Undo of the user when a module changes something. What a module does is never what Undo is for,
//! and the last change of the user stays undoable while it still fits: the undo takes back all that
//! it says, or it is gone. So it goes when a module moves or takes something that it is for, and a
//! module that works on anything else leaves it alone.
//!
//! A module can put a song back that the undo would bring back. The undo leaves that one out, so the
//! folder doesn't get it twice, and goes when there is nothing left to do.
//!
//! The undo of a sort goes with any change to what was sorted, whoever makes it. That is in
//! [`Changes::record`].

use std::sync::Arc;

use streamline_db::{Connection, Error};

use crate::folder_undo::FolderUndo;
use crate::song_undo::SongUndo;
use crate::{Changes, UndoChange};

/// The last change of the user, when that isn't a sort of a list. At most one of these is set.
pub(crate) struct UserUndo {
    folders: Option<Arc<FolderUndo>>,
    songs: Option<Arc<SongUndo>>,
}

/// What a module moves or takes.
pub(crate) enum Touched<'a> {
    /// Nothing: songs only come into a list. Note them in [`streamline_db::merged_adds`] first.
    Nothing,
    /// The folder gets another place.
    MovedFolder(&'a str),
    /// The folder goes, with all that is in it. Ask before it does.
    DeletedFolder(&'a str),
    /// The entries get another place in their list, or leave it.
    Entries(&'a [i64]),
    /// The songs leave the library, and all its lists. Ask before they do.
    Songs(&'a [String]),
}

impl UserUndo {
    pub fn of(changes: &Changes) -> Self {
        Self {
            folders: changes.folder_undo.clone(),
            songs: changes.song_undo.clone(),
        }
    }

    /// What the change of a module does to it.
    pub fn after(&self, conn: &Connection, touched: &Touched<'_>) -> Result<UndoChange, Error> {
        if let Some(songs) = &self.songs
            && (songs.is_about(conn, touched)? || songs.is_done(conn)?)
        {
            return Ok(UndoChange::ClearSongs);
        }
        // The folder is no longer where the user moved it to.
        if let Some(FolderUndo::Move(moved)) = self.folders.as_deref()
            && matches!(touched, Touched::MovedFolder(folder_id) if *folder_id == moved.kept_id())
        {
            return Ok(UndoChange::ClearFolders);
        }
        Ok(UndoChange::Keep)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use streamline_db::folders::ALL_MEDIA;
    use streamline_db::{Error, songs};

    use crate::OnNameClash::{Merge, Refuse};
    use crate::testing::TestLibrary;
    use crate::{DeleteMode, SortDirection, SortField, Spot, Transfer};

    /// What the user does with b.mp3 and d.mp3 of Pop, as the store says it.
    const CHANGES: [&str; 4] = ["order", "move", "remove", "add"];

    /// a.mp3 to f.mp3 in All media, a to e in Pop, which is in Show, e and f in Rock, and f in Other.
    struct Lists {
        test: TestLibrary,
        songs: Vec<String>,
        show: String,
        pop: String,
        rock: String,
        other: String,
        pop_ids: Vec<i64>,
        rock_ids: Vec<i64>,
    }

    impl Lists {
        fn new() -> Self {
            let test = TestLibrary::new();
            let songs = test.add_to_library(&[
                "/m/a.mp3", "/m/b.mp3", "/m/c.mp3", "/m/d.mp3", "/m/e.mp3", "/m/f.mp3",
            ]);
            let folder =
                |parent_id, name: &str| test.library.create_folder(parent_id, name).unwrap();
            let show = folder(None, "Show");
            let pop = folder(Some(show.as_str()), "Pop");
            let (rock, other) = (folder(None, "Rock"), folder(None, "Other"));
            let pop_ids = test.library.add_entries(&pop, 0, &songs[..5]).unwrap();
            let rock_ids = test.library.add_entries(&rock, 0, &songs[4..]).unwrap();
            test.library.add_entries(&other, 0, &songs[5..]).unwrap();
            Self {
                test,
                songs,
                show,
                pop,
                rock,
                other,
                pop_ids,
                rock_ids,
            }
        }

        /// The lists after one of [`CHANGES`].
        fn after(change: &str) -> Self {
            let lists = Self::new();
            lists.change(change);
            assert_eq!(lists.undoable(), json!(change));
            lists
        }

        fn change(&self, change: &str) {
            let b_and_d = self.b_and_d();
            let library = &self.test.library;
            let send = |to: &str, line, transfer| {
                library
                    .transfer_entries(&self.pop, &b_and_d, to, Spot::Line(line), transfer)
                    .map(drop)
            };
            match change {
                "order" => send(&self.pop, 0, Transfer::Move),
                "move" => send(&self.rock, 1, Transfer::Move),
                "add" => send(&self.rock, 1, Transfer::Add),
                _ => library.remove_entries(&self.pop, &b_and_d).map(drop),
            }
            .unwrap();
        }

        /// Their entries in Pop, before the change and after its undo.
        fn b_and_d(&self) -> [i64; 2] {
            [self.pop_ids[1], self.pop_ids[3]]
        }

        /// The list that has b and d since the change, and their entries there. None for "remove".
        fn changed(&self, change: &str) -> (&str, Vec<i64>) {
            if change == "order" {
                return (&self.pop, self.b_and_d().to_vec());
            }
            let mut entry_ids = self.test.entry_ids_of(&self.rock);
            entry_ids.retain(|entry_id| !self.rock_ids.contains(entry_id));
            (&self.rock, entry_ids)
        }

        fn everything(&self) -> [Vec<i64>; 4] {
            [ALL_MEDIA, &self.pop, &self.rock, &self.other]
                .map(|folder_id| self.test.entry_ids_of(folder_id))
        }

        /// The first entry of `/m/<name>.mp3` in the list.
        fn entry_of(&self, folder_id: &str, name: &str) -> i64 {
            let path = format!("/m/{name}.mp3");
            let paths = self.test.paths_of(folder_id);
            let place = paths.iter().position(|there| *there == path).unwrap();
            self.test.entry_ids_of(folder_id)[place]
        }

        fn undoable(&self) -> Value {
            self.test.library_state()["undoSongs"].clone()
        }

        fn assert_nothing_to_undo(&self, what: &str) {
            assert_eq!(self.undoable(), Value::Null, "{what}");
            let before = self.everything();
            let undone = self.test.library.undo_songs();
            assert!(matches!(undone, Err(Error::NothingToUndo)), "{what}");
            assert_eq!(self.everything(), before, "{what}");
        }

        fn move_for_module(&self, from: &str, entry_ids: &[i64], to: &str, spot: Spot) {
            self.test
                .library
                .move_entries_for_module(from, entry_ids, to, spot)
                .unwrap();
        }

        fn add_for_module(&self, folder_id: &str, songs: &[String], spot: Spot) -> Vec<i64> {
            let added = self.test.library.add_songs(folder_id, songs, spot);
            added.unwrap().into_iter().flatten().collect()
        }

        fn remove_for_module(&self, folder_id: &str, entry_ids: &[i64]) {
            self.test
                .library
                .remove_entries_for_module(folder_id, entry_ids)
                .unwrap();
        }

        fn delete_for_module(&self, folder_id: &str) {
            self.test
                .library
                .delete_folder_for_module(folder_id)
                .unwrap();
        }
    }

    /// What a module does after this change of the user.
    type ByModule<'a> = (&'a str, &'a dyn Fn(&Lists, &str));

    #[test]
    fn what_a_module_does_with_songs_is_never_what_undo_is_for() {
        let lists = Lists::new();
        let [a, b, c, ..] = lists.pop_ids[..] else {
            panic!("Pop has five songs");
        };
        let library = &lists.test.library;

        lists.move_for_module(&lists.pop, &[a], &lists.pop, Spot::Bottom);
        lists.move_for_module(&lists.pop, &[a], &lists.rock, Spot::Bottom);
        lists.move_for_module(ALL_MEDIA, &lists.everything()[0], &lists.rock, Spot::Bottom);
        lists.remove_for_module(&lists.pop, &[b]);
        lists.assert_nothing_to_undo("the songs");

        // The user can undo something else, which stays too.
        library.sort_folders(None).unwrap();
        lists.move_for_module(&lists.pop, &[c], &lists.pop, Spot::Bottom);
        lists.remove_for_module(&lists.pop, &[c]);
        assert_eq!(lists.test.library_state()["undoFolders"], json!("sort"));
        library
            .sort(&lists.rock, SortField::Title, SortDirection::Descending)
            .unwrap();
        lists.move_for_module(&lists.pop, &lists.pop_ids, &lists.other, Spot::Bottom);
        lists.remove_for_module(&lists.other, &lists.everything()[3]);
        assert_eq!(
            lists.test.library_state()["undoSortFolderId"],
            json!(lists.rock)
        );
    }

    /// It takes back all that it says, and nothing that the module did.
    #[test]
    fn the_undo_of_songs_stays_when_a_module_works_on_others() {
        let by_module: [ByModule<'_>; 13] = [
            (
                "adds songs, also the same ones to other lists",
                &|lists, _| {
                    let others = [0, 2, 4, 5].map(|song| lists.songs[song].clone());
                    for (folder_id, songs) in [
                        (&lists.pop, &others[..]),
                        (&lists.rock, &lists.songs),
                        (&lists.other, &lists.songs),
                    ] {
                        let first = lists.test.entry_ids_of(folder_id)[0];
                        lists.add_for_module(folder_id, songs, Spot::Before(first));
                        lists.add_for_module(folder_id, songs, Spot::Bottom);
                    }
                },
            ),
            ("removes the same songs, which it added", &|lists, _| {
                // Without d, as the undo of a removal goes when both are back.
                for folder_id in [&lists.pop, &lists.rock] {
                    let added = lists.add_for_module(folder_id, &lists.songs[..3], Spot::Bottom);
                    lists.move_for_module(folder_id, &added[1..2], folder_id, Spot::Bottom);
                    lists.remove_for_module(folder_id, &added);
                }
            }),
            ("sorts the others in their list", &|lists, _| {
                for entry_id in [lists.pop_ids[2], lists.pop_ids[0]] {
                    lists.move_for_module(&lists.pop, &[entry_id], &lists.pop, Spot::Bottom);
                }
                let rock = &lists.rock_ids;
                lists.move_for_module(&lists.rock, &rock[..1], &lists.rock, Spot::Bottom);
            }),
            ("moves the others to another list", &|lists, _| {
                let entry_ids = [lists.pop_ids[0], lists.pop_ids[4]];
                lists.move_for_module(&lists.pop, &entry_ids, &lists.rock, Spot::Line(0));
                lists.move_for_module(&lists.rock, &lists.rock_ids, &lists.other, Spot::Bottom);
            }),
            ("removes all the others", &|lists, _| {
                let entry_ids = [0, 2, 4].map(|place| lists.pop_ids[place]);
                lists.remove_for_module(&lists.pop, &entry_ids);
                lists.remove_for_module(&lists.rock, &lists.rock_ids);
            }),
            ("removes the others from the library", &|lists, _| {
                let songs = [0, 2, 4].map(|song| lists.songs[song].clone());
                lists
                    .test
                    .library
                    .remove_from_library_for_module(&songs)
                    .unwrap();
                let f = lists.entry_of(ALL_MEDIA, "f");
                lists.remove_for_module(ALL_MEDIA, &[f]);
            }),
            ("moves all songs in the whole library", &|lists, _| {
                let b_and_d = ["b", "d"].map(|name| lists.entry_of(ALL_MEDIA, name));
                lists.move_for_module(ALL_MEDIA, &b_and_d, ALL_MEDIA, Spot::Line(0));
                lists.move_for_module(ALL_MEDIA, &b_and_d, &lists.other, Spot::Line(0));
            }),
            ("deletes another folder", &|lists, _| {
                lists.delete_for_module(&lists.other);
            }),
            ("changes the folders around them", &|lists, _| {
                let library = &lists.test.library;
                let rename = |folder_id: &str, name: &str| {
                    library.rename_folder_for_module(folder_id, name).unwrap();
                };
                let place = |folder_id: &str, parent_id: Option<&str>| {
                    library
                        .move_folder_for_module(folder_id, parent_id, None)
                        .unwrap();
                };
                rename(&lists.pop, "Pop hits");
                rename(&lists.rock, "Rock hits");
                place(&lists.pop, None);
                place(&lists.rock, Some(&lists.pop));
                library
                    .create_folder_for_module(Some(&lists.pop), "New")
                    .unwrap();
            }),
            ("moves them to where they are", &|lists, change| {
                let (folder_id, entry_ids) = lists.changed(change);
                if let [b, d] = entry_ids[..] {
                    lists.move_for_module(folder_id, &[b], folder_id, Spot::Before(d));
                    lists.move_for_module(folder_id, &[d, b], folder_id, Spot::Before(b));
                }
            }),
            ("names them in a list that they aren't in", &|lists, _| {
                let entry_ids: Vec<i64> = lists.everything().concat();
                lists.move_for_module(&lists.show, &entry_ids, &lists.other, Spot::Bottom);
                lists.remove_for_module(&lists.show, &entry_ids);
                lists.remove_for_module("nope", &entry_ids);
                let library = &lists.test.library;
                library
                    .remove_from_library_for_module(&["nope".to_owned()])
                    .unwrap();
            }),
            ("is refused, also halfway", &|lists, change| {
                let library = &lists.test.library;
                let (folder_id, entry_ids) = lists.changed(change);
                let to = |to: &str, spot| {
                    library.move_entries_for_module(folder_id, &entry_ids, to, spot)
                };
                let refused = to("nope", Spot::Bottom);
                assert!(matches!(refused, Err(Error::FolderNotFound)));
                assert!(to(&lists.other, Spot::Line(99)).is_err());
                if !entry_ids.is_empty() {
                    // They are out of their folder when All media says that it has the songs already.
                    let refused = to(ALL_MEDIA, Spot::Bottom);
                    assert!(matches!(refused, Err(Error::AlreadyInLibrary)));
                }
                for folder_id in ["nope", ALL_MEDIA] {
                    assert!(library.delete_folder_for_module(folder_id).is_err());
                }
            }),
            ("finds the writer full", &|lists, change| {
                let full = lists.test.fill_writer_queue();
                let (folder_id, entry_ids) = lists.changed(change);
                let library = &lists.test.library;
                for refused in [
                    library
                        .move_entries_for_module(folder_id, &entry_ids, &lists.other, Spot::Bottom)
                        .map(drop),
                    library.remove_entries_for_module(&lists.rock, &lists.rock_ids),
                    library.remove_from_library_for_module(&lists.songs),
                    library.delete_folder_for_module(&lists.pop),
                ] {
                    assert!(matches!(refused, Err(Error::WriterFull)));
                }
                full.release();
            }),
        ];
        for change in CHANGES {
            for (what, by_module) in by_module {
                let lists = Lists::after(change);
                let of_the_user = [lists.changed(change).1, lists.b_and_d().to_vec()].concat();
                let others = || {
                    lists.everything().map(|mut entry_ids| {
                        entry_ids.retain(|entry_id| !of_the_user.contains(entry_id));
                        entry_ids
                    })
                };

                by_module(&lists, change);
                assert_eq!(lists.undoable(), json!(change), "a module {what}");
                let before = others();
                let undone = lists.test.library.undo_songs().unwrap();

                assert_eq!(undone.missing, 0, "{change}, a module {what}");
                assert_eq!(others(), before, "{change}, a module {what}");
                let [_, pop, rock, other] = lists.everything();
                let is_of_the_user = |entry_id: &i64| of_the_user.contains(entry_id);
                let mut back: Vec<i64> = pop.into_iter().filter(is_of_the_user).collect();
                back.sort_unstable();
                assert_eq!(back, lists.b_and_d(), "{change}, a module {what}");
                assert!(!rock.iter().chain(&other).any(is_of_the_user), "{what}");
                lists.assert_nothing_to_undo(what);
            }
        }
    }

    #[test]
    fn songs_of_the_user_go_back_around_what_a_module_did_in_their_list() {
        let after = |change: &str| {
            let lists = Lists::after(change);
            let [a, _, c, _, e] = lists.pop_ids[..] else {
                panic!("Pop has five songs");
            };
            lists
                .test
                .library
                .add_songs(&lists.pop, &lists.songs[5..], Spot::Before(c))
                .unwrap();
            lists.move_for_module(&lists.pop, &[e], &lists.pop, Spot::Before(a));
            lists.test.library.undo_songs().unwrap();
            lists.test.paths_of(&lists.pop)
        };

        let expected = ["e", "a", "b", "f", "c", "d"].map(|name| format!("/m/{name}.mp3"));
        for change in ["order", "move", "remove"] {
            assert_eq!(after(change), expected, "{change}");
        }
    }

    #[test]
    fn a_song_that_a_module_put_back_is_left_out_of_the_undo() {
        type PutBack<'a> = (&'a str, &'a dyn Fn(&Lists) -> i64);
        let ways: [PutBack<'_>; 3] = [
            ("adds it", &|lists| {
                let at = Spot::Before(lists.pop_ids[0]);
                lists.add_for_module(&lists.pop, &lists.songs[1..2], at)[0]
            }),
            ("copies it from all media", &|lists| {
                let b = lists.entry_of(ALL_MEDIA, "b");
                lists.move_for_module(ALL_MEDIA, &[b], &lists.pop, Spot::Line(0));
                lists.entry_of(&lists.pop, "b")
            }),
            ("moves another one of it there", &|lists| {
                let other = lists.add_for_module(&lists.other, &lists.songs[1..2], Spot::Bottom);
                lists.move_for_module(&lists.other, &other, &lists.pop, Spot::Line(0));
                lists.entry_of(&lists.pop, "b")
            }),
        ];
        for change in ["remove", "move"] {
            for (what, put_back) in ways {
                let lists = Lists::after(change);
                let what = format!("{change}, a module {what}");
                let b = put_back(&lists);
                assert_eq!(lists.undoable(), json!(change), "{what}");

                assert_eq!(lists.test.library.undo_songs().unwrap().missing, 0);

                let [a, _, c, d, e] = lists.pop_ids[..] else {
                    panic!("Pop has five songs");
                };
                let [_, pop, rock, _] = lists.everything();
                assert_eq!(pop, [b, a, c, d, e], "{what}");
                assert_eq!(rock, lists.rock_ids, "{what}");
                lists.assert_nothing_to_undo(&what);
            }
        }
    }

    #[test]
    fn the_undo_of_a_removal_goes_when_a_module_put_all_songs_back() {
        let lists = Lists::after("remove");
        lists.add_for_module(&lists.pop, &lists.songs[3..4], Spot::Bottom);
        assert_eq!(lists.undoable(), json!("remove"));
        let b = lists.entry_of(ALL_MEDIA, "b");
        lists.move_for_module(ALL_MEDIA, &[b], &lists.pop, Spot::Bottom);
        lists.assert_nothing_to_undo("the songs are back");

        // They are still in the folder that the user moved them to.
        let lists = Lists::after("move");
        lists.add_for_module(&lists.pop, &lists.songs[1..4], Spot::Bottom);
        let before = lists.everything();
        assert_eq!(lists.undoable(), json!("move"));
        lists.test.library.undo_songs().unwrap();
        let after = lists.everything();
        assert_eq!(after[1], before[1]);
        assert_eq!(after[2], lists.rock_ids);
    }

    /// Each song that a module puts back stands for one that the user removed.
    #[test]
    fn a_song_that_a_folder_had_twice_comes_back_as_often_as_it_is_gone() {
        let b_times = |lists: &Lists| {
            let paths = lists.test.paths_of(&lists.pop);
            paths.iter().filter(|path| *path == "/m/b.mp3").count()
        };
        for by_module in [false, true] {
            let lists = Lists::new();
            let b = &lists.songs[1..2];
            let library = &lists.test.library;
            // What modules put back in Pop counts from here on, until the user removes something else.
            library
                .remove_entries(&lists.pop, &lists.pop_ids[4..])
                .unwrap();
            let second = if by_module {
                lists.add_for_module(&lists.pop, b, Spot::Bottom)
            } else {
                library.add_entries(&lists.pop, 0, b).unwrap()
            };

            library.remove_entries(&lists.pop, &second).unwrap();
            lists.add_for_module(&lists.pop, &lists.songs[..1], Spot::Bottom);
            library.undo_songs().unwrap();
            assert_eq!(b_times(&lists), 2);

            // The one that stays was there before the user removed the other.
            let first = lists.pop_ids[1];
            library.remove_entries(&lists.pop, &[first]).unwrap();
            assert_eq!(lists.undoable(), json!("remove"));
            library.undo_songs().unwrap();
            assert_eq!(b_times(&lists), 2);

            library
                .remove_entries(&lists.pop, &[first, second[0]])
                .unwrap();
            lists.add_for_module(&lists.pop, b, Spot::Bottom);
            assert_eq!(lists.undoable(), json!("remove"));
            assert_eq!(library.undo_songs().unwrap().missing, 0);
            assert_eq!(b_times(&lists), 2);
        }
    }

    #[test]
    fn a_song_that_a_module_put_back_does_not_count_as_missing() {
        for change in ["remove", "move"] {
            let lists = Lists::after(change);
            lists.add_for_module(&lists.pop, &lists.songs[1..2], Spot::Line(1));
            // Its file changed on disk, which gives it another id.
            let mut b = lists.test.song("/m/b.mp3").unwrap();
            let old_id = std::mem::replace(&mut b.id, "other id".to_owned());
            lists
                .test
                .write(move |conn| songs::set_file(conn, &old_id, &b).map(drop));
            let d = &lists.songs[3..4];
            lists.test.library.remove_from_library(d).unwrap();

            assert_eq!(lists.test.library.undo_songs().unwrap().missing, 1);

            let expected = ["a", "b", "c", "e"].map(|name| format!("/m/{name}.mp3"));
            assert_eq!(lists.test.paths_of(&lists.pop), expected);
        }
    }

    /// One of the two is enough: there is no half undo.
    #[test]
    fn the_undo_of_songs_goes_when_a_module_moves_or_takes_one_of_them() {
        let moves_it = |lists: &Lists, change: &str, to: &str, spot| {
            let (folder_id, entry_ids) = lists.changed(change);
            lists.move_for_module(folder_id, &entry_ids[1..], to, spot);
        };
        type ToChange<'a> = (&'a str, &'a [&'a str], &'a dyn Fn(&Lists, &str));
        let by_module: [ToChange<'_>; 9] = [
            (
                "gives it another place",
                &["order", "move", "add"],
                &|lists, change| moves_it(lists, change, lists.changed(change).0, Spot::Bottom),
            ),
            (
                "sorts the whole list",
                &["order", "move", "add"],
                &|lists, change| {
                    let folder_id = lists.changed(change).0;
                    for entry_id in lists.test.entry_ids_of(folder_id) {
                        lists.move_for_module(folder_id, &[entry_id], folder_id, Spot::Line(0));
                    }
                },
            ),
            (
                "moves it to another list",
                &["order", "move", "add"],
                &|lists, change| moves_it(lists, change, &lists.other, Spot::Bottom),
            ),
            (
                "removes it from its list",
                &["order", "move", "add"],
                &|lists, change| {
                    let (folder_id, entry_ids) = lists.changed(change);
                    lists.remove_for_module(folder_id, &entry_ids[..1]);
                },
            ),
            ("removes it from the library", &CHANGES, &|lists, _| {
                lists
                    .test
                    .library
                    .remove_from_library_for_module(&lists.songs[3..])
                    .unwrap();
            }),
            ("removes it from all media", &CHANGES, &|lists, _| {
                let entry_ids = ["a", "b"].map(|name| lists.entry_of(ALL_MEDIA, name));
                lists.remove_for_module(ALL_MEDIA, &entry_ids);
            }),
            (
                "deletes the folder that they were in",
                &["order", "move", "remove"],
                &|lists, _| lists.delete_for_module(&lists.pop),
            ),
            (
                "deletes the folder around the one that they were in",
                &["order", "move", "remove"],
                &|lists, _| lists.delete_for_module(&lists.show),
            ),
            (
                "deletes the folder that they went to",
                &["move", "add"],
                &|lists, _| lists.delete_for_module(&lists.rock),
            ),
        ];
        for (what, changes, by_module) in by_module {
            for change in changes {
                let lists = Lists::after(change);
                by_module(&lists, change);
                lists.assert_nothing_to_undo(&format!("{change}, a module {what}"));
            }
        }
    }

    #[test]
    fn added_songs_leave_again_when_a_module_deleted_the_folder_they_were_added_from() {
        let lists = Lists::after("add");
        lists.delete_for_module(&lists.show);

        lists.test.library.undo_songs().unwrap();

        assert_eq!(lists.test.entry_ids_of(&lists.rock), lists.rock_ids);
    }

    #[test]
    fn the_undo_of_songs_goes_when_a_module_deletes_the_file_of_one() {
        let test = TestLibrary::new();
        for name in ["a.mp3", "b.mp3"] {
            test.create(name, b"audio");
        }
        test.import_music();
        let songs = ["a.mp3", "b.mp3"].map(|name| test.song(&test.path(name)).unwrap().id);
        let pop = test.library.create_folder(None, "Pop").unwrap();
        let entry_ids = test.library.add_entries(&pop, 0, &songs).unwrap();
        test.library.remove_entries(&pop, &entry_ids[..1]).unwrap();
        let delete = |song: &String| {
            let song = std::slice::from_ref(song);
            test.library
                .delete_from_device(song, DeleteMode::Permanent, &[], true)
                .unwrap();
        };

        delete(&songs[1]);
        assert_eq!(test.library_state()["undoSongs"], json!("remove"));
        delete(&songs[0]);
        assert_eq!(test.library_state()["undoSongs"], Value::Null);
    }

    /// The user took one of the songs out of the library, and the undo says so. That isn't for the module
    /// to end.
    #[test]
    fn what_the_user_did_to_the_songs_since_does_not_count_for_a_module() {
        for change in CHANGES {
            let lists = Lists::after(change);
            lists
                .test
                .library
                .remove_from_library(&lists.songs[1..2])
                .unwrap();

            lists
                .test
                .library
                .remove_from_library_for_module(&lists.songs[1..3])
                .unwrap();
            lists.delete_for_module(&lists.other);

            assert_eq!(lists.undoable(), json!(change));
            let missing = usize::from(change != "add");
            assert_eq!(lists.test.library.undo_songs().unwrap().missing, missing);
        }
    }

    #[test]
    fn the_undo_of_songs_knows_them_when_a_module_takes_them_out_of_the_folder_theirs_merged_into()
    {
        for change in ["move", "add"] {
            let lists = Lists::after(change);
            let library = &lists.test.library;
            library.rename_folder(&lists.rock, "Other", Merge).unwrap();
            let f = lists.entry_of(&lists.other, "f");
            lists.remove_for_module(&lists.other, &[f]);
            assert_eq!(lists.undoable(), json!(change));

            let b = lists.entry_of(&lists.other, "b");
            lists.remove_for_module(&lists.other, &[b]);

            lists.assert_nothing_to_undo(change);
        }
    }

    /// Its file changed on disk, which gives it another id. Or it left the library and came back, which
    /// gives it another entry in All media.
    #[test]
    fn the_undo_of_songs_knows_a_song_that_got_another_id_when_a_module_takes_it() {
        for change in ["move", "remove"] {
            let lists = Lists::after(change);
            // The undo doesn't need the folder they went to, and only knows their songs then.
            lists.test.library.delete_folder(&lists.rock).unwrap();
            let mut b = lists.test.song("/m/b.mp3").unwrap();
            let old_id = std::mem::replace(&mut b.id, "other id".to_owned());
            lists
                .test
                .write(move |conn| songs::set_file(conn, &old_id, &b).map(drop));

            lists
                .test
                .library
                .remove_from_library_for_module(&["other id".to_owned()])
                .unwrap();
            lists.assert_nothing_to_undo(change);

            let lists = Lists::after(change);
            // The undo doesn't need the folder they went to, and only knows their songs then.
            lists.test.library.delete_folder(&lists.rock).unwrap();
            let b = &lists.songs[1..2];
            lists.test.library.remove_from_library(b).unwrap();
            lists.test.library.add_entries(ALL_MEDIA, 0, b).unwrap();
            assert_eq!(lists.undoable(), json!(change));

            lists
                .test
                .library
                .remove_from_library_for_module(b)
                .unwrap();
            lists.assert_nothing_to_undo(change);
        }
    }

    #[test]
    fn a_row_of_key_presses_goes_on_until_a_module_moves_the_song() {
        let lists = Lists::new();
        let [a, b, c, d, e] = lists.pop_ids[..] else {
            panic!("Pop has five songs");
        };
        let press = |line| {
            lists
                .test
                .library
                .move_by_keys(&lists.pop, &[a], line, "row 1")
                .unwrap();
        };
        let pop = || lists.test.entry_ids_of(&lists.pop);

        press(2);
        lists.move_for_module(&lists.pop, &[e], &lists.pop, Spot::Before(d));
        press(3);
        lists.test.library.undo_songs().unwrap();
        assert_eq!(pop(), [a, b, c, e, d]);

        press(2);
        lists.move_for_module(&lists.pop, &[a], &lists.pop, Spot::Before(d));
        press(5);
        assert_eq!(pop(), [b, c, e, d, a]);
        lists.test.library.undo_songs().unwrap();
        assert_eq!(pop(), [b, c, e, a, d]);
        lists.assert_nothing_to_undo("the first press");
    }

    #[test]
    fn the_undo_of_a_folder_stays_when_a_module_changes_what_is_in_it() {
        let lists = Lists::new();
        let library = &lists.test.library;
        library.move_folder(&lists.pop, None, None, Refuse).unwrap();

        lists.move_for_module(&lists.pop, &lists.pop_ids[..2], &lists.pop, Spot::Bottom);
        lists.remove_for_module(&lists.pop, &lists.pop_ids);
        library
            .remove_from_library_for_module(&lists.songs)
            .unwrap();

        assert_eq!(lists.test.library_state()["undoFolders"], json!("move"));
        library.undo_folders().unwrap();
        let pop = library.folder(&lists.pop).unwrap().unwrap();
        assert_eq!(pop.parent_id, Some(lists.show.clone()));
    }
}
