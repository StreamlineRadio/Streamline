//! The undo of an add of files by the user: what it brought leaves the lists again, in small writes,
//! so that others get their turn at the writer. What the add made is in [`undoable_adds`].

use std::collections::BTreeSet;

use streamline_db::{Error, folders, pending_imports, undoable_adds};

use crate::files::until_written;
use crate::{Changed, Changes, Library, UndoChange, UndoneSongs};

/// How many entries of the add one write takes out. With more, other writes wait longer for their turn.
/// With fewer, the songs below them in a long list move up more often.
const ENTRIES_PER_WRITE: usize = 5_000;
const FOLDERS_PER_WRITE: usize = 1_000;

/// The last add of the user, as long as it is the change that Undo is for.
#[derive(Clone)]
pub(crate) struct AddUndo {
    pub import_id: i64,
    /// The folders that were there already and that went to the line of the drop, from the top one
    /// down, each with the folders that were above it.
    moved_folders: Vec<(String, Vec<String>)>,
}

impl AddUndo {
    pub fn new(import_id: i64) -> Self {
        Self::with_moved_folders(import_id, Vec::new())
    }

    pub fn with_moved_folders(import_id: i64, moved_folders: Vec<(String, Vec<String>)>) -> Self {
        Self {
            import_id,
            moved_folders,
        }
    }
}

impl Library {
    /// [`Library::undo_songs`] for an add of the user.
    pub(crate) fn undo_add(
        &self,
        changes: &mut Changes,
        undo: &AddUndo,
    ) -> Result<UndoneSongs, Error> {
        let import_id = undo.import_id;
        let was_running = self.shared.change_in(changes, move |conn| {
            undoable_adds::forget_ended(conn, import_id)?;
            Ok(Changed::lists(
                pending_imports::delete(conn, import_id)?,
                Vec::new(),
            ))
        })?;
        self.leave_queue(import_id);

        let mut left_folder_ids = BTreeSet::new();
        let mut before_id = i64::MAX;
        while let Some(taken) = until_written(|| {
            self.shared.change_in(changes, move |conn| {
                let taken = undoable_adds::take_out(conn, import_id, before_id, ENTRIES_PER_WRITE)?;
                let lists = taken.as_ref().map(|taken| taken.lists.clone());
                Ok(Changed::lists(taken, lists.unwrap_or_default()))
            })
        })? {
            before_id = taken.first_id;
            left_folder_ids.extend(taken.lists);
        }

        let mut deleted_folders = 0;
        loop {
            let deleted = until_written(|| {
                self.shared.change_in(changes, move |conn| {
                    let deleted =
                        undoable_adds::delete_empty_folders(conn, import_id, FOLDERS_PER_WRITE)?;
                    if deleted == 0 {
                        return Ok(Changed::lists(0, Vec::new()));
                    }
                    Changed::tree(conn, deleted, Vec::new())
                })
            })?;
            deleted_folders += deleted;
            if deleted < FOLDERS_PER_WRITE {
                break;
            }
        }

        let (staying_songs, staying_folders) = until_written(|| {
            let undo = undo.clone();
            self.shared.change_in(changes, move |conn| {
                let staying = (
                    undoable_adds::songs_left(conn, import_id)?,
                    undoable_adds::folders_left(conn, import_id)?,
                );
                undoable_adds::forget(conn, import_id)?;
                for (folder_id, above) in &undo.moved_folders {
                    folders::place_below(conn, folder_id, above)?;
                }
                let changed = if undo.moved_folders.is_empty() {
                    Changed::lists(staying, Vec::new())
                } else {
                    Changed::tree(conn, staying, Vec::new())?
                };
                Ok(Changed {
                    undo: UndoChange::ClearAdd,
                    ..changed
                })
            })
        })?;
        let has_undone = was_running
            || !left_folder_ids.is_empty()
            || deleted_folders > 0
            || !undo.moved_folders.is_empty();
        if !has_undone && staying_songs == 0 && staying_folders.is_empty() {
            return Err(Error::NothingToUndo);
        }
        Ok(UndoneSongs {
            missing: 0,
            left_folder_ids: left_folder_ids.into_iter().collect(),
            staying_songs,
            staying_folders,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex, mpsc};
    use std::thread;

    use rusqlite::hooks::{Action, AuthAction, AuthContext, Authorization};
    use serde_json::{Value, json};
    use streamline_core::store::Subscription;
    use streamline_db::folders::{self, ALL_MEDIA};
    use streamline_db::{Error, pending_imports};

    use super::ENTRIES_PER_WRITE;
    use crate::OnNameClash::{Merge, Refuse};
    use crate::testing::TestLibrary;
    use crate::{
        FolderChoice, FolderLine, ImportRequest, PickedPath, SortDirection, SortField, Spot,
        Transfer, UndoneSongs,
    };

    /// The files of an add that takes more than 10 batches.
    const MANY_FILES: usize = 2_100;
    /// The files of an add that takes more than one write to undo.
    const TOO_MANY_FOR_ONE_WRITE: usize = ENTRIES_PER_WRITE + 100;
    /// One batch of an add.
    const ONE_BATCH: u64 = 200;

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

    /// Undoes the add, which leaves nothing behind that it made.
    fn undo_all(test: &TestLibrary) -> UndoneSongs {
        assert_eq!(undoable(test), json!("import"));
        let undone = test.library.undo_songs().unwrap();
        assert_eq!((undone.missing, undone.staying_songs), (0, 0));
        assert_eq!(undone.staying_folders, Vec::<String>::new());
        assert_nothing_to_undo(test);
        undone
    }

    fn create_files(test: &TestLibrary, names: &[&str]) -> Vec<String> {
        names
            .iter()
            .map(|name| test.create(name, b"audio"))
            .collect()
    }

    fn import(test: &TestLibrary, target_folder_id: &str, names: &[&str]) {
        test.import(test.request(target_folder_id, names));
    }

    fn import_by_module(test: &TestLibrary, target_folder_id: &str, names: &[&str]) {
        test.import(test.request_by_module(target_folder_id, names));
    }

    /// Adds the folders on disk with their subfolders as folders.
    fn import_folders(test: &TestLibrary, target_folder_id: &str, names: &[&str]) {
        test.import(ImportRequest {
            keep_subfolders: true,
            ..test.request(target_folder_id, names)
        });
    }

    /// Each folder of the tree as the names from the top down to it, in the order of the tree.
    fn tree(test: &TestLibrary) -> Vec<String> {
        fn names(folders: &Value, above: &str) -> Vec<String> {
            let mut all = Vec::new();
            for folder in folders.as_array().unwrap() {
                let name = format!("{above}{}", folder["name"].as_str().unwrap());
                all.push(name.clone());
                all.extend(names(&folder["children"], &format!("{name}/")));
            }
            all
        }
        names(&test.library_state()["folders"], "")
    }

    fn folder_id(test: &TestLibrary, path: &str) -> String {
        path.split('/')
            .fold(None, |parent_id: Option<String>, name| {
                let folder = folders::find_child(&test.reader, parent_id.as_deref(), name).unwrap();
                Some(folder.unwrap().id)
            })
            .unwrap()
    }

    fn create_folder(test: &TestLibrary, parent_id: Option<&str>, name: &str) -> String {
        test.library.create_folder(parent_id, name).unwrap()
    }

    #[test]
    fn songs_that_were_added_to_all_media_leave_the_library_again_once() {
        let test = TestLibrary::new();
        let files = create_files(&test, &["a.mp3", "b.mp3", "c.mp3"]);
        import(&test, ALL_MEDIA, &["b.mp3"]);
        test.library
            .sort(ALL_MEDIA, SortField::Title, SortDirection::Ascending)
            .unwrap();
        let before = test.entry_ids_of(ALL_MEDIA);

        import(&test, ALL_MEDIA, &[""]);
        assert_eq!(test.entry_ids_of(ALL_MEDIA).len(), 3);
        assert_eq!(test.library_state()["undoSortFolderId"], Value::Null);
        let undone = undo_all(&test);

        assert_eq!(undone.left_folder_ids, [ALL_MEDIA]);
        assert_eq!(test.entry_ids_of(ALL_MEDIA), before);
        assert_eq!(test.paths_of(ALL_MEDIA), files[1..2]);
        for file in &files {
            assert_eq!(fs::read(file).unwrap(), b"audio");
        }
        // The rows stay, with the play counts, as after a removal by hand.
        assert_eq!(test.song_count(), 3);
    }

    #[test]
    fn a_folder_loses_what_the_add_put_there_and_keeps_the_rest_in_its_place() {
        let test = TestLibrary::new();
        create_files(&test, &["a.mp3", "b.mp3", "c.mp3", "d.mp3"]);
        import(&test, ALL_MEDIA, &["a.mp3", "b.mp3"]);
        let pop = create_folder(&test, None, "Pop");
        let all = test.entry_ids_of(ALL_MEDIA);
        test.library.move_entries(ALL_MEDIA, &all, &pop, 0).unwrap();
        let [a, b] = test.entry_ids_of(&pop)[..] else {
            panic!("Pop has two songs");
        };
        test.library.remove_entries(&pop, &[a]).unwrap();
        test.library
            .transfer_entries(&pop, &[b], &pop, Spot::Bottom, Transfer::Add)
            .unwrap();
        let before = test.entry_ids_of(&pop);

        // Between the two times that Pop has b. Of these, a and b were in the library.
        test.import(ImportRequest {
            before_entry_id: Some(before[1]),
            ..test.request(&pop, &[""])
        });
        assert_eq!(
            test.paths_of(&pop),
            ["b.mp3", "a.mp3", "c.mp3", "d.mp3", "b.mp3"].map(|name| test.path(name))
        );
        let undone = undo_all(&test);

        let mut lists = [ALL_MEDIA.to_owned(), pop.clone()];
        lists.sort();
        assert_eq!(undone.left_folder_ids, lists);
        assert_eq!(test.entry_ids_of(&pop), before);
        assert_eq!(test.entry_ids_of(ALL_MEDIA), all);
    }

    #[test]
    fn an_add_that_brings_nothing_leaves_the_undo_alone() {
        let test = TestLibrary::new();
        create_files(&test, &["a.mp3", "b.mp3", "notes.txt"]);
        import(&test, ALL_MEDIA, &["a.mp3", "b.mp3"]);
        // Also the undo of an add of the same files.
        import(&test, ALL_MEDIA, &["a.mp3", "b.mp3", "notes.txt"]);
        undo_all(&test);
        assert_eq!(test.paths_of(ALL_MEDIA), Vec::<String>::new());

        import(&test, ALL_MEDIA, &["a.mp3", "b.mp3"]);
        let all = test.entry_ids_of(ALL_MEDIA);
        test.library
            .move_entries(ALL_MEDIA, &all[..1], ALL_MEDIA, 2)
            .unwrap();
        import(&test, ALL_MEDIA, &["a.mp3", "notes.txt"]);

        assert_eq!(undoable(&test), json!("order"));
        test.library.undo_songs().unwrap();
        assert_eq!(test.entry_ids_of(ALL_MEDIA), all);
    }

    #[test]
    fn the_folders_that_the_add_made_go_and_the_others_stay() {
        let test = TestLibrary::new();
        create_files(
            &test,
            &[
                "Show/a.mp3",
                "Show/Live/b.mp3",
                "Show/Live/2026/c.mp3",
                "Show/Old/d.mp3",
            ],
        );
        let show = create_folder(&test, None, "Show");
        let live = create_folder(&test, Some(&show), "Live");
        let songs = test.add_to_library(&["/m/x.mp3"]);
        test.library.add_entries(&live, 0, &songs).unwrap();
        let before = tree(&test);

        let choice = Some(FolderChoice::Merge);
        test.import(ImportRequest {
            keep_subfolders: true,
            paths: vec![PickedPath {
                path: test.path("Show"),
                choice,
            }],
            ..test.request(ALL_MEDIA, &[])
        });
        assert_eq!(
            tree(&test),
            ["Show", "Show/Live", "Show/Live/2026", "Show/Old"]
        );
        undo_all(&test);

        assert_eq!(tree(&test), before);
        assert_eq!(test.paths_of(&show), Vec::<String>::new());
        assert_eq!(test.paths_of(&live), ["/m/x.mp3"]);
        assert_eq!(test.paths_of(ALL_MEDIA), ["/m/x.mp3"]);
    }

    #[test]
    fn a_made_folder_that_has_something_else_in_it_now_stays_and_is_named() {
        let test = TestLibrary::new();
        create_files(
            &test,
            &[
                "Show/a.mp3",
                "Show/Live/b.mp3",
                "Show/Old/c.mp3",
                "Jingles/d.mp3",
                "News/e.mp3",
                "x.mp3",
            ],
        );
        import_folders(&test, ALL_MEDIA, &["Show", "Jingles", "News"]);
        import_by_module(&test, &folder_id(&test, "Show/Live"), &["x.mp3"]);
        create_folder(&test, Some(&folder_id(&test, "Jingles")), "Mine");
        let news = folder_id(&test, "News");
        test.library.rename_folder(&news, "Today", Refuse).unwrap();
        assert_eq!(undoable(&test), json!("import"));

        let undone = test.library.undo_songs().unwrap();

        assert_eq!(undone.staying_folders, ["Jingles", "Show", "Live"]);
        assert_eq!(undone.staying_songs, 0);
        assert_eq!(
            tree(&test),
            ["Jingles", "Jingles/Mine", "Show", "Show/Live"]
        );
        let x = [test.path("x.mp3")];
        assert_eq!(test.paths_of(&folder_id(&test, "Show/Live")), x);
        assert_eq!(test.paths_of(ALL_MEDIA), x);
        assert_nothing_to_undo(&test);
    }

    /// Drops the folders on disk between the folders of the tree, above `before_folder_id`.
    fn drop_folders(
        test: &TestLibrary,
        names: &[&str],
        choice: Option<FolderChoice>,
        before_folder_id: Option<&String>,
    ) -> ImportRequest {
        ImportRequest {
            as_folders: true,
            folder_line: Some(FolderLine {
                before_folder_id: before_folder_id.cloned(),
            }),
            paths: names
                .iter()
                .map(|name| PickedPath {
                    path: test.path(name),
                    choice: choice.clone(),
                })
                .collect(),
            ..test.request(ALL_MEDIA, &[])
        }
    }

    #[test]
    fn a_dropped_folder_goes_also_when_there_is_no_song_in_it() {
        let test = TestLibrary::new();
        create_files(&test, &["Empty/notes.txt"]);
        create_folder(&test, None, "Pop");

        test.import(drop_folders(&test, &["Empty"], None, None));
        assert_eq!(tree(&test), ["Pop", "Empty"]);
        undo_all(&test);

        assert_eq!(tree(&test), ["Pop"]);
    }

    #[test]
    fn a_dropped_folder_can_be_undone_while_the_add_waits_which_ends_it() {
        let test = TestLibrary::new();
        create_files(&test, &["Rock/a.mp3", "after.mp3"]);
        let busy = test.read_gate.deck_busy();
        test.library
            .import(drop_folders(&test, &["Rock"], None, None))
            .unwrap();
        assert_eq!(tree(&test), ["Rock"]);

        undo_all(&test);
        drop(busy);
        // Adds run one at a time, so the one that was undone is over after this.
        import(&test, ALL_MEDIA, &["after.mp3"]);

        assert_eq!(tree(&test), Vec::<String>::new());
        assert_eq!(test.paths_of(ALL_MEDIA), [test.path("after.mp3")]);
        assert_eq!(pending_imports::list(&test.reader).unwrap(), []);
    }

    #[test]
    fn folders_that_went_to_the_line_of_the_drop_go_back_to_their_places() {
        for with_a_song in [true, false] {
            let test = TestLibrary::new();
            create_files(&test, &["Rock/notes.txt", "Pop/notes.txt"]);
            if with_a_song {
                create_files(&test, &["Rock/a.mp3"]);
            }
            let ids = ["Jazz", "Pop", "Soul", "Rock", "Zouk"]
                .map(|name| create_folder(&test, None, name));
            let before = tree(&test);

            test.import(drop_folders(
                &test,
                &["Rock", "Pop"],
                Some(FolderChoice::Merge),
                Some(&ids[0]),
            ));
            assert_eq!(tree(&test), ["Rock", "Pop", "Jazz", "Soul", "Zouk"]);
            undo_all(&test);

            assert_eq!(tree(&test), before);
            assert_eq!(test.paths_of(ALL_MEDIA), Vec::<String>::new());
        }
    }

    #[test]
    fn a_dropped_folder_that_changes_nothing_leaves_the_undo_alone() {
        let test = TestLibrary::new();
        create_files(&test, &["Rock/a.mp3"]);
        let request = || drop_folders(&test, &["Rock"], Some(FolderChoice::Merge), None);
        test.import(request());
        test.library.sort_folders(None).unwrap();

        test.import(request());

        assert_eq!(undoable(&test), Value::Null);
        assert_eq!(test.library_state()["undoFolders"], json!("sort"));
    }

    /// An add of the user that is on its way, and that reads nothing more until `busy` is dropped.
    struct RunningAdd {
        test: TestLibrary,
        import_id: i64,
        subscription: Subscription,
        busy: streamline_media::DeckBusy,
    }

    fn running_add() -> RunningAdd {
        let test = TestLibrary::new();
        for number in 0..MANY_FILES {
            test.create(&format!("many/{number:04}.mp3"), b"audio");
        }
        let subscription = test.subscribe();
        let request = test.request(ALL_MEDIA, &["many"]);
        let import_id = test.library.import(request).unwrap();
        test.wait_for_imports(&subscription, |imports| {
            imports
                .first()
                .is_some_and(|progress| progress["done"].as_u64() >= Some(ONE_BATCH))
        });
        let busy = test.read_gate.deck_busy();
        assert_eq!(undoable(&test), json!("import"));
        RunningAdd {
            test,
            import_id,
            subscription,
            busy,
        }
    }

    impl RunningAdd {
        /// Lets every add finish.
        fn finish(self) -> TestLibrary {
            drop(self.busy);
            self.test
                .wait_for_imports(&self.subscription, |imports| imports.is_empty());
            self.test.write(|_| Ok(()));
            self.test
        }
    }

    #[test]
    fn undo_ends_an_add_that_runs_and_takes_out_what_it_added() {
        let add = running_add();

        undo_all(&add.test);

        let state = add.test.library_state();
        assert_eq!(state["imports"], json!([]));
        assert_eq!(add.test.paths_of(ALL_MEDIA), Vec::<String>::new());
        drop(add.busy);
        // Adds run one at a time, so the one that was undone is over after this.
        create_files(&add.test, &["after.mp3"]);
        import(&add.test, ALL_MEDIA, &["after.mp3"]);
        assert_eq!(
            add.test.paths_of(ALL_MEDIA),
            [add.test.path("after.mp3")],
            "nothing came in after the undo"
        );
        assert_eq!(pending_imports::list(&add.test.reader).unwrap(), []);
    }

    #[test]
    fn a_stopped_add_loses_what_it_added_until_then() {
        let add = running_add();
        add.test.library.stop_import(add.import_id).unwrap();
        assert!(!add.test.paths_of(ALL_MEDIA).is_empty());

        undo_all(&add.test);

        assert_eq!(add.test.paths_of(ALL_MEDIA), Vec::<String>::new());
    }

    #[test]
    fn undo_of_an_add_that_failed_also_forgets_the_rest_of_it() {
        let test = TestLibrary::new();
        for number in 0..=ONE_BATCH {
            test.create(&format!("{number:04}.mp3"), b"audio");
        }
        let reads = AtomicUsize::new(0);
        // The look-up of the songs of the second batch fails.
        test.library
            .shared
            .reader()
            .authorizer(Some(move |context: AuthContext<'_>| match context.action {
                AuthAction::Read {
                    table_name: "songs",
                    column_name: "file_mtime",
                } if reads.fetch_add(1, Ordering::SeqCst) == 1 => Authorization::Deny,
                _ => Authorization::Allow,
            }))
            .unwrap();
        let subscription = test.subscribe();
        test.library.import(test.request(ALL_MEDIA, &[""])).unwrap();
        test.wait_for_imports(&subscription, |imports| {
            imports
                .first()
                .is_some_and(|progress| progress["state"] == "failed")
        });
        assert_eq!(test.paths_of(ALL_MEDIA).len(), ONE_BATCH as usize);

        undo_all(&test);

        assert_eq!(test.paths_of(ALL_MEDIA), Vec::<String>::new());
        assert_eq!(test.library_state()["imports"], json!([]));
        assert_eq!(pending_imports::list(&test.reader).unwrap(), []);
    }

    #[test]
    fn a_change_while_the_add_runs_keeps_the_undo_when_more_songs_come() {
        let add = running_add();
        let first = add.test.entry_ids_of(ALL_MEDIA)[0];
        add.test
            .library
            .move_entries(ALL_MEDIA, &[first], ALL_MEDIA, 2)
            .unwrap();

        let test = add.finish();

        assert_eq!(test.paths_of(ALL_MEDIA).len(), MANY_FILES);
        assert_eq!(undoable(&test), json!("order"));
        test.library.undo_songs().unwrap();
        assert_eq!(test.entry_ids_of(ALL_MEDIA)[0], first);
        assert_nothing_to_undo(&test);
    }

    #[test]
    fn the_next_add_has_the_undo_once_it_brings_something() {
        let add = running_add();
        create_files(&add.test, &["next.mp3"]);
        add.test
            .library
            .import(add.test.request(ALL_MEDIA, &["next.mp3"]))
            .unwrap();

        let test = add.finish();
        assert_eq!(test.paths_of(ALL_MEDIA).len(), MANY_FILES + 1);
        undo_all(&test);

        assert_eq!(test.paths_of(ALL_MEDIA).len(), MANY_FILES);
    }

    #[test]
    fn undo_of_the_add_that_runs_leaves_the_one_that_waits() {
        let add = running_add();
        create_files(&add.test, &["next.mp3"]);
        add.test
            .library
            .import(add.test.request(ALL_MEDIA, &["next.mp3"]))
            .unwrap();
        assert_eq!(undoable(&add.test), json!("import"));

        add.test.library.undo_songs().unwrap();
        let test = add.finish();

        assert_eq!(test.paths_of(ALL_MEDIA), [test.path("next.mp3")]);
        undo_all(&test);
        assert_eq!(test.paths_of(ALL_MEDIA), Vec::<String>::new());
    }

    /// Holds up the next add after its first batch, until the sender is dropped.
    struct HeldAdd {
        first_batch_queued: mpsc::Receiver<()>,
        _release: mpsc::Sender<()>,
    }

    fn hold_after_first_batch(test: &TestLibrary) -> HeldAdd {
        let (queued, first_batch_queued) = mpsc::channel();
        let (release, wait_for_release) = mpsc::channel::<()>();
        let looked_up = AtomicUsize::new(0);
        test.library
            .shared
            .reader()
            .authorizer(Some(move |context: AuthContext<'_>| {
                if matches!(
                    context.action,
                    AuthAction::Read {
                        table_name: "songs",
                        column_name: "file_mtime",
                    }
                ) && looked_up.fetch_add(1, Ordering::SeqCst) == 1
                {
                    queued.send(()).unwrap();
                    let _ = wait_for_release.recv();
                }
                Authorization::Allow
            }))
            .unwrap();
        HeldAdd {
            first_batch_queued,
            _release: release,
        }
    }

    #[test]
    fn songs_that_an_add_of_the_user_found_there_stay_while_it_still_runs() {
        let test = TestLibrary::new();
        let batch: Vec<String> = (0..ONE_BATCH)
            .map(|number| test.create(&format!("a/{number:04}.mp3"), b"audio"))
            .collect();
        let others = create_files(&test, &["b.mp3", "c.mp3"]);
        import(&test, ALL_MEDIA, &["a", "c.mp3"]);
        // This one is over and brought nothing, so it doesn't count.
        import(&test, ALL_MEDIA, &["c.mp3"]);
        let held = hold_after_first_batch(&test);
        let subscription = test.subscribe();
        test.library
            .import(test.request(ALL_MEDIA, &["a", "b.mp3"]))
            .unwrap();
        held.first_batch_queued.recv().unwrap();
        test.write(|_| Ok(()));
        assert_eq!(undoable(&test), json!("import"));

        let undone = test.library.undo_songs().unwrap();

        assert_eq!(undone.staying_songs, ONE_BATCH as usize);
        assert_eq!(test.paths_of(ALL_MEDIA), batch);
        assert_nothing_to_undo(&test);
        drop(held);
        test.wait_until_imports_done(&subscription);
        assert_eq!(
            test.paths_of(ALL_MEDIA),
            [&batch[..], &others[..1]].concat()
        );
        undo_all(&test);
        assert_eq!(test.paths_of(ALL_MEDIA), batch);
    }

    #[test]
    fn songs_that_an_add_found_there_stay_when_it_ends_just_before_the_undo() {
        let test = TestLibrary::new();
        let files = create_files(&test, &["a.mp3", "b.mp3"]);
        import(&test, ALL_MEDIA, &["a.mp3"]);
        let busy = test.read_gate.deck_busy();
        let subscription = test.subscribe();
        test.library
            .import(test.request(ALL_MEDIA, &["a.mp3", "b.mp3"]))
            .unwrap();
        // The undo has its turn before the library counts what the add wrote.
        let mut changes = test.library.shared.changes();
        drop(busy);
        while !pending_imports::list(&test.reader).unwrap().is_empty() {
            thread::yield_now();
        }

        let undo = changes.add_undo.clone().unwrap();
        let undone = test.library.undo_add(&mut changes, &undo).unwrap();

        drop(changes);
        test.wait_until_imports_done(&subscription);
        assert_eq!(undone.staying_songs, 1);
        assert_eq!(test.paths_of(ALL_MEDIA), files);
        undo_all(&test);
        assert_eq!(test.paths_of(ALL_MEDIA), files[..1]);
    }

    #[test]
    fn an_add_that_begins_while_a_large_undo_runs_has_all_its_songs_after_it() {
        let test = TestLibrary::new();
        for number in 0..TOO_MANY_FOR_ONE_WRITE {
            test.create(&format!("many/{number:04}.mp3"), b"audio");
        }
        import(&test, ALL_MEDIA, &["many"]);
        let busy = test.read_gate.deck_busy();
        let subscription = test.subscribe();
        test.library
            .import(test.request(ALL_MEDIA, &["many"]))
            .unwrap();

        thread::scope(|scope| {
            scope.spawn(|| test.library.undo_songs().unwrap());
            while test.library.shared.changes.try_lock().is_ok() {
                thread::yield_now();
            }
            drop(busy);
        });
        test.wait_until_imports_done(&subscription);

        assert_eq!(test.paths_of(ALL_MEDIA).len(), TOO_MANY_FOR_ONE_WRITE);
    }

    #[test]
    fn an_add_of_a_module_is_never_offered_and_leaves_the_undo_alone() {
        let test = TestLibrary::new();
        create_files(&test, &["a.mp3", "b.mp3", "c.mp3"]);
        import_by_module(&test, ALL_MEDIA, &["a.mp3"]);
        assert_nothing_to_undo(&test);

        import(&test, ALL_MEDIA, &["b.mp3"]);
        import_by_module(&test, ALL_MEDIA, &["c.mp3"]);
        undo_all(&test);

        let of_the_module = ["a.mp3", "c.mp3"].map(|name| test.path(name));
        assert_eq!(test.paths_of(ALL_MEDIA), of_the_module);
    }

    #[test]
    fn songs_that_a_module_added_too_stay_and_are_counted() {
        let test = TestLibrary::new();
        create_files(&test, &["a.mp3", "b.mp3", "c.mp3", "d.mp3", "e.mp3"]);
        let [pop, rock] = ["Pop", "Rock"].map(|name| create_folder(&test, None, name));
        import_by_module(&test, ALL_MEDIA, &["a.mp3"]);
        import(&test, &pop, &[""]);
        // To the list of the user, to the library, and to another folder.
        import_by_module(&test, &pop, &["b.mp3"]);
        import_by_module(&test, ALL_MEDIA, &["c.mp3"]);
        import_by_module(&test, &rock, &["d.mp3"]);
        assert_eq!(undoable(&test), json!("import"));

        let undone = test.library.undo_songs().unwrap();

        assert_eq!(undone.staying_songs, 3);
        assert_eq!(undone.staying_folders, Vec::<String>::new());
        let paths =
            |names: &[&str]| -> Vec<String> { names.iter().map(|name| test.path(name)).collect() };
        assert_eq!(test.paths_of(&pop), paths(&["b.mp3"]));
        assert_eq!(test.paths_of(&rock), paths(&["d.mp3"]));
        let mut in_library = test.paths_of(ALL_MEDIA);
        in_library.sort();
        assert_eq!(in_library, paths(&["a.mp3", "b.mp3", "c.mp3", "d.mp3"]));
        assert_nothing_to_undo(&test);
    }

    #[test]
    fn an_add_of_a_module_that_made_way_goes_on_after_the_undo() {
        let test = TestLibrary::new();
        for number in 0..MANY_FILES {
            test.create(&format!("module/{number:04}.mp3"), b"audio");
        }
        create_files(&test, &["own.mp3"]);
        let subscription = test.subscribe();
        test.library
            .import(test.request_by_module(ALL_MEDIA, &["module"]))
            .unwrap();
        test.wait_for_imports(&subscription, |imports| {
            imports
                .first()
                .is_some_and(|progress| progress["done"].as_u64() >= Some(ONE_BATCH))
        });
        // The last one is a file that the module is still to add.
        let names = ["own.mp3", "module/2099.mp3"];
        test.library
            .import(test.request(ALL_MEDIA, &names))
            .unwrap();
        test.wait_for_imports(&subscription, |imports| imports.is_empty());

        let undone = test.library.undo_songs().unwrap();

        let added = test.paths_of(ALL_MEDIA);
        assert_eq!(undone.staying_songs, 1);
        assert_eq!(added.len(), MANY_FILES);
        assert!(!added.contains(&test.path("own.mp3")));
    }

    #[test]
    fn a_folder_that_another_add_goes_into_stays() {
        let test = TestLibrary::new();
        create_files(&test, &["Show/a.mp3", "x.mp3"]);
        import_folders(&test, ALL_MEDIA, &["Show"]);
        let show = folder_id(&test, "Show");
        let busy = test.read_gate.deck_busy();
        let subscription = test.subscribe();
        test.library
            .import(test.request_by_module(&show, &["x.mp3"]))
            .unwrap();

        let undone = test.library.undo_songs().unwrap();
        assert_eq!(undone.staying_folders, ["Show"]);
        drop(busy);
        test.wait_until_imports_done(&subscription);

        assert_eq!(test.paths_of(&show), [test.path("x.mp3")]);
    }

    #[test]
    fn songs_that_left_since_are_no_problem() {
        let test = TestLibrary::new();
        create_files(&test, &["a.mp3", "b.mp3"]);
        import(&test, ALL_MEDIA, &["a.mp3", "b.mp3"]);
        let all = test.entry_ids_of(ALL_MEDIA);

        test.library.remove_entries(ALL_MEDIA, &all[..1]).unwrap();
        undo_all(&test);
        assert_eq!(test.paths_of(ALL_MEDIA), Vec::<String>::new());

        import(&test, ALL_MEDIA, &["a.mp3", "b.mp3"]);
        let all = test.entry_ids_of(ALL_MEDIA);
        test.library.remove_entries(ALL_MEDIA, &all).unwrap();
        // Added again by a module, so it isn't the add of the user that brought it.
        import_by_module(&test, ALL_MEDIA, &["b.mp3"]);
        assert_eq!(undoable(&test), json!("import"));
        assert!(matches!(
            test.library.undo_songs(),
            Err(Error::NothingToUndo)
        ));
        assert_eq!(undoable(&test), Value::Null);
        assert_eq!(test.paths_of(ALL_MEDIA), [test.path("b.mp3")]);
    }

    #[test]
    fn a_missing_song_that_came_back_with_the_add_stays_in_the_library() {
        let test = TestLibrary::new();
        let files = create_files(&test, &["a.mp3", "b.mp3"]);
        import(&test, ALL_MEDIA, &["a.mp3"]);
        let before = test.entry_ids_of(ALL_MEDIA);
        let song_id = test.song(&files[0]).unwrap().id;
        test.write(move |conn| streamline_db::songs::set_missing(conn, &song_id, true).map(drop));
        // It comes back with other audio in it, so it is another song id too.
        test.create("a.mp3", b"other audio");

        import(&test, ALL_MEDIA, &["a.mp3", "b.mp3"]);
        undo_all(&test);

        assert_eq!(test.entry_ids_of(ALL_MEDIA), before);
        assert!(!test.song(&files[0]).unwrap().missing);
    }

    #[test]
    fn a_song_whose_file_changed_since_leaves_too() {
        let test = TestLibrary::new();
        create_files(&test, &["a.mp3"]);
        import(&test, ALL_MEDIA, &["a.mp3"]);
        test.create("a.mp3", b"other audio");
        // This finds the song there, with its new file.
        import(&test, ALL_MEDIA, &["a.mp3"]);

        undo_all(&test);

        assert_eq!(test.paths_of(ALL_MEDIA), Vec::<String>::new());
    }

    #[test]
    fn a_song_that_was_there_before_stays_when_an_added_one_was_located_at_its_file() {
        let test = TestLibrary::new();
        create_files(&test, &["a.mp3", "new/b.mp3"]);
        import(&test, ALL_MEDIA, &["a.mp3"]);
        import(&test, ALL_MEDIA, &["new"]);
        let b = test.song(&test.path("new/b.mp3")).unwrap().id;
        fs::remove_file(test.path("new/b.mp3")).unwrap();

        test.library.locate(&b, &test.path("a.mp3")).unwrap();
        assert_eq!(test.paths_of(ALL_MEDIA), [test.path("a.mp3")]);
        assert!(matches!(
            test.library.undo_songs(),
            Err(Error::NothingToUndo)
        ));

        assert_eq!(test.paths_of(ALL_MEDIA), [test.path("a.mp3")]);
    }

    #[test]
    fn a_song_that_a_module_added_too_stays_when_another_one_was_located_at_its_file() {
        let test = TestLibrary::new();
        create_files(&test, &["a.mp3", "b.mp3"]);
        import(&test, ALL_MEDIA, &["a.mp3", "b.mp3"]);
        import_by_module(&test, ALL_MEDIA, &["b.mp3"]);
        let a = test.song(&test.path("a.mp3")).unwrap().id;
        fs::remove_file(test.path("a.mp3")).unwrap();

        test.library.locate(&a, &test.path("b.mp3")).unwrap();
        assert_eq!(test.paths_of(ALL_MEDIA), [test.path("b.mp3")]);
        let undone = test.library.undo_songs().unwrap();

        assert_eq!(undone.staying_songs, 1);
        assert_eq!(test.paths_of(ALL_MEDIA), [test.path("b.mp3")]);
    }

    #[test]
    fn songs_leave_the_folder_that_theirs_merged_into() {
        let test = TestLibrary::new();
        create_files(&test, &["Show/a.mp3", "Show/Live/b.mp3", "Later/c.mp3"]);
        let songs = test.add_to_library(&["/m/x.mp3"]);
        let old = create_folder(&test, None, "Old");
        test.library.add_entries(&old, 0, &songs).unwrap();
        import_folders(&test, ALL_MEDIA, &["Show", "Later"]);

        // A folder that the add made into one that was there, and then into another one that it made.
        let show = folder_id(&test, "Show");
        test.library.rename_folder(&show, "Old", Merge).unwrap();
        assert_eq!(tree(&test), ["Old", "Old/Live", "Later"]);
        assert_eq!(undoable(&test), json!("import"));
        undo_all(&test);

        assert_eq!(tree(&test), ["Old"]);
        assert_eq!(test.paths_of(&old), ["/m/x.mp3"]);
        assert_eq!(test.paths_of(ALL_MEDIA), ["/m/x.mp3"]);

        import_folders(&test, ALL_MEDIA, &["Show", "Later"]);
        let show = folder_id(&test, "Show");
        test.library.rename_folder(&show, "Later", Merge).unwrap();
        assert_eq!(tree(&test), ["Old", "Later", "Later/Live"]);
        undo_all(&test);

        assert_eq!(tree(&test), ["Old"]);
    }

    #[test]
    fn a_song_that_a_module_added_too_stays_in_the_folder_that_theirs_merged_into() {
        let test = TestLibrary::new();
        create_files(&test, &["Show/a.mp3", "Show/b.mp3"]);
        let old = create_folder(&test, None, "Old");
        import_folders(&test, ALL_MEDIA, &["Show"]);
        let show = folder_id(&test, "Show");
        import_by_module(&test, &show, &["Show/a.mp3"]);

        test.library.rename_folder(&show, "Old", Merge).unwrap();
        let undone = test.library.undo_songs().unwrap();

        assert_eq!(undone.staying_songs, 1);
        assert_eq!(test.paths_of(&old), [test.path("Show/a.mp3")]);
    }

    #[test]
    fn a_folder_of_the_user_that_merged_into_a_made_one_stays() {
        let test = TestLibrary::new();
        create_files(&test, &["Show/a.mp3", "Later/b.mp3"]);
        import_folders(&test, ALL_MEDIA, &["Show"]);
        import_folders(&test, ALL_MEDIA, &["Later"]);

        // The add before this one made it.
        let show = folder_id(&test, "Show");
        test.library.rename_folder(&show, "Later", Merge).unwrap();
        undo_all(&test);

        assert_eq!(tree(&test), ["Later"]);
        assert_eq!(
            test.paths_of(&folder_id(&test, "Later")),
            [test.path("Show/a.mp3")]
        );
        assert_eq!(test.paths_of(ALL_MEDIA), [test.path("Show/a.mp3")]);

        create_folder(&test, None, "Empty");
        import_folders(&test, ALL_MEDIA, &["Show"]);
        let empty = folder_id(&test, "Empty");
        test.library.rename_folder(&empty, "Show", Merge).unwrap();
        undo_all(&test);

        assert_eq!(tree(&test), ["Later", "Show"]);
    }

    #[test]
    fn songs_stay_out_of_a_folder_that_the_user_deleted_since() {
        let test = TestLibrary::new();
        create_files(&test, &["Show/a.mp3", "Show/Live/b.mp3"]);
        import_folders(&test, ALL_MEDIA, &["Show"]);
        test.library
            .delete_folder(&folder_id(&test, "Show"))
            .unwrap();
        assert_eq!(test.paths_of(ALL_MEDIA).len(), 2);

        undo_all(&test);

        assert_eq!(test.paths_of(ALL_MEDIA), Vec::<String>::new());
    }

    #[test]
    fn a_start_has_no_undo_also_not_for_an_add_that_goes_on() {
        let mut test = TestLibrary::new();
        create_files(&test, &["a.mp3"]);
        import(&test, ALL_MEDIA, &["a.mp3"]);
        assert_eq!(undoable(&test), json!("import"));
        test.restart();
        assert_nothing_to_undo(&test);

        let RunningAdd {
            mut test,
            subscription,
            busy,
            ..
        } = running_add();
        test.pool.shutdown();
        drop((busy, subscription));
        test.restart();
        let before = test.paths_of(ALL_MEDIA).len();
        assert!(before < MANY_FILES);
        test.continue_imports();

        assert_eq!(test.paths_of(ALL_MEDIA).len(), MANY_FILES);
        assert_nothing_to_undo(&test);
    }

    #[test]
    fn a_large_add_leaves_in_more_than_one_write() {
        let removed = Arc::new(Mutex::new(Vec::new()));
        let test = TestLibrary::with_writer_connection({
            let removed = Arc::clone(&removed);
            move |conn| {
                let deleted = Arc::new(AtomicUsize::new(0));
                let counted = Arc::clone(&deleted);
                conn.update_hook(Some(move |action: Action, _: &str, table: &str, _: i64| {
                    if action == Action::SQLITE_DELETE && table == "folder_entries" {
                        counted.fetch_add(1, Ordering::SeqCst);
                    }
                }))
                .unwrap();
                conn.commit_hook(Some(move || {
                    let in_this_write = deleted.swap(0, Ordering::SeqCst);
                    if in_this_write > 0 {
                        removed.lock().unwrap().push(in_this_write);
                    }
                    false
                }))
                .unwrap();
            }
        });
        for number in 0..TOO_MANY_FOR_ONE_WRITE {
            test.create(&format!("many/{number:04}.mp3"), b"audio");
        }
        let songs = test.add_to_library(&["/m/x.mp3", "/m/y.mp3"]);
        let pop = create_folder(&test, None, "Pop");
        let pop_ids = test.library.add_entries(&pop, 0, &songs).unwrap();
        test.import(ImportRequest {
            before_entry_id: Some(pop_ids[1]),
            ..test.request(&pop, &["many"])
        });
        assert_eq!(test.entry_ids_of(&pop).len(), TOO_MANY_FOR_ONE_WRITE + 2);

        undo_all(&test);

        assert_eq!(test.paths_of(ALL_MEDIA), ["/m/x.mp3", "/m/y.mp3"]);
        assert_eq!(test.entry_ids_of(&pop), pop_ids);
        let removed = removed.lock().unwrap();
        assert_eq!(removed.iter().sum::<usize>(), 2 * TOO_MANY_FOR_ONE_WRITE);
        assert!(removed.len() > 1);
        // A song that leaves takes its entry in the folder along.
        assert!(
            removed
                .iter()
                .all(|entries| *entries <= 2 * ENTRIES_PER_WRITE)
        );
    }

    #[test]
    fn a_full_writer_queue_leaves_the_undo_for_later() {
        let add = running_add();
        let before = add.test.paths_of(ALL_MEDIA);
        let full = add.test.fill_writer_queue();

        assert!(matches!(
            add.test.library.undo_songs(),
            Err(Error::WriterFull)
        ));
        full.release();

        // Batches that were in the queue already can have come in since.
        assert!(add.test.paths_of(ALL_MEDIA).starts_with(&before));
        assert_eq!(add.test.library_state()["imports"][0]["state"], "adding");
        undo_all(&add.test);
        assert_eq!(add.test.paths_of(ALL_MEDIA), Vec::<String>::new());
    }

    #[test]
    fn an_undo_that_fails_halfway_can_be_done_again() {
        let fails = Arc::new(AtomicBool::new(false));
        let deletes = AtomicUsize::new(0);
        let test = TestLibrary::with_writer_connection({
            let fails = Arc::clone(&fails);
            move |conn| {
                conn.authorizer(Some(move |context: AuthContext<'_>| match context.action {
                    // Each write makes these statements anew for the library and for the folder, so
                    // the first write gets through.
                    AuthAction::Delete {
                        table_name: "folder_entries",
                    } if fails.load(Ordering::SeqCst)
                        && deletes.fetch_add(1, Ordering::SeqCst) > 1 =>
                    {
                        Authorization::Deny
                    }
                    _ => Authorization::Allow,
                }))
                .unwrap();
            }
        });
        for number in 0..TOO_MANY_FOR_ONE_WRITE {
            test.create(&format!("many/{number:04}.mp3"), b"audio");
        }
        let pop = create_folder(&test, None, "Pop");
        import(&test, &pop, &["many"]);
        fails.store(true, Ordering::SeqCst);

        assert!(test.library.undo_songs().is_err());

        let left = test.paths_of(ALL_MEDIA);
        assert!(
            !left.is_empty() && left.len() < TOO_MANY_FOR_ONE_WRITE,
            "{}",
            left.len()
        );
        fails.store(false, Ordering::SeqCst);
        undo_all(&test);
        assert_eq!(test.paths_of(ALL_MEDIA), Vec::<String>::new());
        assert!(Path::new(&test.path("many/0000.mp3")).exists());
    }
}
