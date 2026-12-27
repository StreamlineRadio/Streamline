//! The undo of the last change of folders: a sort of a level, or a folder that was moved, also when
//! it merged.

use std::sync::Arc;

use streamline_db::folder_entries::MovedEntry;
use streamline_db::folders::{self, Folder, SortedFolders};
use streamline_db::pending_imports::{self, FollowedImports};
use streamline_db::{Connection, Error, GoBackProblem, folder_entries, merged_adds};

use crate::{Changed, Library, UndoChange};

/// The last change of folders, as long as it is the one that Undo is for.
pub(crate) enum FolderUndo {
    /// The order of the folders directly in `parent_id` (the top level for `None`) before and after
    /// a sort.
    Sort {
        parent_id: Option<String>,
        sorted: SortedFolders,
    },
    Move(FolderMove),
}

impl FolderUndo {
    /// What the store says can be undone.
    pub(crate) fn name(&self) -> &'static str {
        match self {
            Self::Sort { .. } => "sort",
            Self::Move(_) => "move",
        }
    }
}

/// A folder that was moved, with where it was.
pub(crate) struct FolderMove {
    /// The folder as it was before the move.
    pub folder: Folder,
    /// The folders above it in its old level.
    pub above: Vec<String>,
    pub outcome: MoveOutcome,
}

pub(crate) enum MoveOutcome {
    /// The folder has its new place, with this name: its own, or a numbered one.
    Moved { name: String },
    Merged {
        merged: Box<MergedFolder>,
        /// The folders that were above the one it merged into, when that one went to a line.
        target_above: Option<Vec<String>>,
    },
}

/// A folder that merged into another one and went, with what it held.
pub(crate) struct MergedFolder {
    pub folder: Folder,
    pub target_id: String,
    pub entries: Vec<MovedEntry>,
    /// Its subfolders, in their order.
    pub subfolders: Vec<MergedSubfolder>,
    /// The adds into it, which went on in the target.
    pub imports: FollowedImports,
}

pub(crate) enum MergedSubfolder {
    /// It moved to the target as it is.
    Moved(String),
    /// The target had a subfolder with its name.
    Merged(MergedFolder),
}

/// The songs that a folder came back without, as they were removed or moved away since it merged.
#[derive(Debug, PartialEq, Eq)]
pub struct MissingSongs {
    pub folder_name: String,
    pub count: usize,
}

impl Library {
    /// Undoes the last change of folders: puts the folders of the sorted level back in their order,
    /// or the moved folder back in its old parent, place and name. A folder that merged gets its
    /// songs and subfolders back, and the folder it merged into gets its old place back. What came
    /// into that one since stays there. Returns the songs that the folder came back without, if any.
    ///
    /// Without a last change of folders, or once the sorted level changed, this is refused with
    /// [`Error::NothingToUndo`]. A moved folder that something is in the way of stays where it is,
    /// with [`Error::FolderCannotGoBack`].
    pub fn undo_folders(&self) -> Result<Option<MissingSongs>, Error> {
        let mut changes = self.shared.changes();
        let undo = Arc::clone(changes.folder_undo.as_ref().ok_or(Error::NothingToUndo)?);
        self.shared.change_in(&mut changes, move |conn| {
            let (missing_songs, lists) = match &*undo {
                FolderUndo::Sort { parent_id, sorted } => {
                    let parent_id = parent_id.as_deref();
                    if !folders::restore_order(conn, parent_id, &sorted.after, &sorted.before)? {
                        return Err(Error::NothingToUndo);
                    }
                    (None, Vec::new())
                }
                FolderUndo::Move(moved) => (moved.undo(conn)?, moved.lists()),
            };
            Ok(Changed {
                undo: UndoChange::ClearFolders,
                ..Changed::tree(conn, missing_songs, lists)?
            })
        })
    }
}

impl FolderMove {
    /// The folder that has the items since the move: the moved one, or the one it merged into.
    pub fn kept_id(&self) -> &str {
        match &self.outcome {
            MoveOutcome::Moved { .. } => &self.folder.id,
            MoveOutcome::Merged { merged, .. } => &merged.target_id,
        }
    }

    /// The lists that the move changed, and that its undo changes.
    pub fn lists(&self) -> Vec<String> {
        match &self.outcome {
            MoveOutcome::Moved { .. } => Vec::new(),
            MoveOutcome::Merged { merged, .. } => merged.lists(),
        }
    }

    /// Puts the folder back, and returns the songs it came back without, if any. An error leaves the
    /// transaction to roll back, so nothing changes.
    fn undo(&self, conn: &Connection) -> Result<Option<MissingSongs>, Error> {
        let folder_id = &self.folder.id;
        let parent_id = self.folder.parent_id.as_deref();
        let mut name = self.folder.name.clone();
        if let MoveOutcome::Moved { name: moved_name } = &self.outcome {
            let Some(folder) = folders::get(conn, folder_id)? else {
                return Err(cannot_go_back(&name, GoBackProblem::FolderGone));
            };
            if folder.name != *moved_name {
                name = folder.name;
            }
        }
        if let Some(parent_id) = parent_id
            && folders::get(conn, parent_id)?.is_none()
        {
            return Err(cannot_go_back(&name, GoBackProblem::ParentGone));
        }
        if folders::find_child(conn, parent_id, &name)?.is_some_and(|there| there.id != *folder_id)
        {
            return Err(cannot_go_back(&name, GoBackProblem::NameTaken));
        }
        let back_in_parent = match &self.outcome {
            MoveOutcome::Moved { .. } => {
                folders::move_with_name(conn, folder_id, parent_id, &name).map(|_| 0)
            }
            MoveOutcome::Merged { merged, .. } => merged.split(conn),
        };
        let missing = back_in_parent.map_err(|err| match err {
            // The old parent went into the folder, with a folder that merged into it.
            Error::FolderIntoItself => cannot_go_back(&name, GoBackProblem::ParentGone),
            // Two subfolders that would come back got each other's names.
            Error::FolderNameTaken => cannot_go_back(&name, GoBackProblem::NotAllThere),
            // A subfolder that merged too can't split off. The user moved the folder around it.
            Error::FolderCannotGoBack { problem, .. } => cannot_go_back(&name, problem),
            err => err,
        })?;
        folders::place_below(conn, folder_id, &self.above)?;
        if let MoveOutcome::Merged {
            merged,
            target_above,
        } = &self.outcome
        {
            if merged_adds::any_added(conn)? {
                return Err(cannot_go_back(&name, GoBackProblem::StillAdding));
            }
            if let Some(target_above) = target_above {
                folders::place_below(conn, &merged.target_id, target_above)?;
            }
        }
        Ok((missing > 0).then_some(MissingSongs {
            folder_name: name,
            count: missing,
        }))
    }
}

fn cannot_go_back(name: &str, problem: GoBackProblem) -> Error {
    Error::FolderCannotGoBack {
        name: name.to_owned(),
        problem,
    }
}

impl MergedFolder {
    pub fn lists(&self) -> Vec<String> {
        let mut lists = vec![self.folder.id.clone()];
        if !self.entries.is_empty() {
            lists.push(self.target_id.clone());
        }
        for subfolder in &self.subfolders {
            if let MergedSubfolder::Merged(merged) = subfolder {
                lists.extend(merged.lists());
            }
        }
        lists
    }

    /// Watches what adds do with the folder it merged into, for the undo.
    pub fn watch(&self, conn: &Connection) -> Result<(), Error> {
        merged_adds::watch(conn, &self.entries, &self.imports)?;
        for subfolder in &self.subfolders {
            if let MergedSubfolder::Merged(merged) = subfolder {
                merged.watch(conn)?;
            }
        }
        Ok(())
    }

    /// Makes the folder again, with what the folder it merged into got from it and still has. Returns
    /// how many songs that one doesn't have any more, also in the subfolders that merged.
    fn split(&self, conn: &Connection) -> Result<usize, Error> {
        let folder_id = &self.folder.id;
        let refused = |problem| Err(cannot_go_back(&self.folder.name, problem));
        if folders::get(conn, &self.target_id)?.is_none() {
            return refused(GoBackProblem::NotAllThere);
        }
        folders::create(conn, &self.folder)?;
        let mut missing =
            folder_entries::move_back(conn, &self.target_id, &self.entries, folder_id)?;
        // Each goes to the bottom of the folder, so they come back in their order.
        for subfolder in &self.subfolders {
            match subfolder {
                MergedSubfolder::Merged(merged) => missing += merged.split(conn)?,
                MergedSubfolder::Moved(subfolder_id) => {
                    let parent_id =
                        folders::get(conn, subfolder_id)?.and_then(|folder| folder.parent_id);
                    if parent_id.as_ref() != Some(&self.target_id) {
                        return refused(GoBackProblem::NotAllThere);
                    }
                    folders::move_to(conn, subfolder_id, Some(folder_id))?;
                }
            }
        }
        pending_imports::follow_back(conn, &self.imports, folder_id)?;
        Ok(missing)
    }
}

/// The folders above this one in its level.
pub(crate) fn folders_above(conn: &Connection, folder: &Folder) -> Result<Vec<String>, Error> {
    let mut above = folders::level_ids(conn, folder.parent_id.as_deref())?;
    let place = above.iter().position(|id| *id == folder.id);
    above.truncate(place.unwrap_or(0));
    Ok(above)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use streamline_db::folders::{self, ALL_MEDIA, Folder};
    use streamline_db::pending_imports::{self, ImportedFolder};
    use streamline_db::{Error, GoBackProblem};

    use crate::OnNameClash::{Merge, Number, Refuse};
    use crate::testing::TestLibrary;
    use crate::{FolderLine, MissingSongs, SortDirection, SortField, Spot, Transfer};

    /// The line above the folder, or below the last one for `None`.
    fn line(before_folder_id: Option<&String>) -> Option<FolderLine> {
        Some(FolderLine {
            before_folder_id: before_folder_id.cloned(),
        })
    }

    fn make(test: &TestLibrary, parent_id: Option<&str>, name: &str) -> String {
        test.library.create_folder(parent_id, name).unwrap()
    }

    /// Every folder in the order of the tree, with the ids and paths of its entries.
    fn everything(test: &TestLibrary) -> Vec<(Folder, Vec<i64>, Vec<String>)> {
        folders::list(&test.reader)
            .unwrap()
            .into_iter()
            .map(|folder| {
                let (entry_ids, paths) = (test.entry_ids_of(&folder.id), test.paths_of(&folder.id));
                (folder, entry_ids, paths)
            })
            .collect()
    }

    fn level(test: &TestLibrary, parent_id: Option<&str>) -> Vec<String> {
        folders::list(&test.reader)
            .unwrap()
            .into_iter()
            .filter(|folder| folder.parent_id.as_deref() == parent_id)
            .map(|folder| folder.name)
            .collect()
    }

    fn undoable(test: &TestLibrary) -> Value {
        test.library_state()["undoFolders"].clone()
    }

    /// Undo is refused for this reason, changes nothing, and can be tried again.
    fn assert_refused(test: &TestLibrary, name: &str, problem: GoBackProblem) {
        let before = everything(test);
        let refused = test.library.undo_folders();
        assert!(
            matches!(
                &refused,
                Err(Error::FolderCannotGoBack { name: refused_name, problem: refused_problem })
                    if refused_name == name && *refused_problem == problem
            ),
            "{refused:?}"
        );
        assert_eq!(everything(test), before);
        assert_eq!(undoable(test), json!("move"));
    }

    #[test]
    fn a_moved_folder_goes_back_to_its_old_parent_and_place_once() {
        let test = TestLibrary::new();
        let songs = test.add_to_library(&["/m/a.mp3"]);
        let show = make(&test, None, "Show");
        let rock = make(&test, None, "Rock");
        make(&test, Some(&show), "One");
        let two = make(&test, Some(&show), "Two");
        make(&test, Some(&show), "Three");
        make(&test, Some(&two), "Inner");
        test.library.add_entries(&two, 0, &songs).unwrap();
        let before = everything(&test);
        assert_eq!(undoable(&test), Value::Null);

        test.library
            .move_folder(&two, None, line(Some(&rock)), Refuse)
            .unwrap();
        assert_eq!(level(&test, None), ["Show", "Two", "Rock"]);
        assert_eq!(undoable(&test), json!("move"));
        test.library.undo_folders().unwrap();

        assert_eq!(everything(&test), before);
        assert_eq!(undoable(&test), Value::Null);
        assert!(matches!(
            test.library.undo_folders(),
            Err(Error::NothingToUndo)
        ));
        assert_eq!(everything(&test), before);
    }

    #[test]
    fn a_folder_moved_in_its_own_level_or_into_another_folder_goes_back() {
        let test = TestLibrary::new();
        let ids = ["A", "B", "C", "D"].map(|name| make(&test, None, name));
        let before = everything(&test);

        for (parent_id, line) in [
            (None, line(Some(&ids[0]))),
            (None, line(None)),
            (None, None),
            (Some(ids[3].as_str()), None),
        ] {
            test.library
                .move_folder(&ids[1], parent_id, line, Refuse)
                .unwrap();
            assert_ne!(everything(&test), before);
            test.library.undo_folders().unwrap();
            assert_eq!(everything(&test), before);
        }
    }

    #[test]
    fn a_folder_that_got_a_numbered_name_gets_its_own_name_back_unless_the_user_renamed_it() {
        let test = TestLibrary::new();
        make(&test, None, "Live");
        let show = make(&test, None, "Show");
        let live = make(&test, Some(&show), "live");
        let before = everything(&test);

        test.library.move_folder(&live, None, None, Number).unwrap();
        assert_eq!(level(&test, None), ["Live", "Show", "live (1)"]);
        test.library.undo_folders().unwrap();
        assert_eq!(everything(&test), before);

        test.library.move_folder(&live, None, None, Number).unwrap();
        test.library
            .rename_folder(&live, "On stage", Refuse)
            .unwrap();
        test.library.undo_folders().unwrap();
        assert_eq!(level(&test, Some(&show)), ["On stage"]);
    }

    #[test]
    fn a_folder_goes_back_between_the_neighbours_that_are_still_there() {
        let test = TestLibrary::new();
        let ids = ["A", "B", "C", "D"].map(|name| make(&test, None, name));
        let away = |id: &String| {
            test.library
                .move_folder(id, Some(&ids[3]), None, Refuse)
                .unwrap()
        };

        away(&ids[2]);
        make(&test, None, "New");
        test.library.rename_folder(&ids[0], "A2", Refuse).unwrap();
        test.library.delete_folder(&ids[1]).unwrap();
        test.library.undo_folders().unwrap();
        assert_eq!(level(&test, None), ["A2", "C", "D", "New"]);

        away(&ids[2]);
        test.library.delete_folder(&ids[0]).unwrap();
        test.library.undo_folders().unwrap();
        assert_eq!(level(&test, None), ["C", "D", "New"]);
    }

    #[test]
    fn a_moved_folder_that_cannot_go_back_stays_where_it_is_and_says_why() {
        let test = TestLibrary::new();
        let show = make(&test, None, "Show");
        let live = make(&test, Some(&show), "Live");
        test.library.move_folder(&live, None, None, Refuse).unwrap();

        let taken = make(&test, Some(&show), "LIVE");
        assert_refused(&test, "Live", GoBackProblem::NameTaken);
        test.library.delete_folder(&taken).unwrap();
        test.library.undo_folders().unwrap();
        assert_eq!(level(&test, Some(&show)), ["Live"]);

        test.library.move_folder(&live, None, None, Refuse).unwrap();
        test.library.delete_folder(&show).unwrap();
        assert_refused(&test, "Live", GoBackProblem::ParentGone);
        test.library.delete_folder(&live).unwrap();
        assert_refused(&test, "Live", GoBackProblem::FolderGone);
    }

    #[test]
    fn a_folder_whose_old_parent_merged_into_it_cannot_go_back_into_itself() {
        let test = TestLibrary::new();
        let outer = make(&test, None, "Outer");
        let parent = make(&test, Some(&outer), "Parent");
        let live = make(&test, Some(&parent), "Live");
        test.library.move_folder(&live, None, None, Refuse).unwrap();
        test.library.rename_folder(&outer, "Live", Merge).unwrap();
        assert_eq!(level(&test, Some(&live)), ["Parent"]);

        assert_refused(&test, "Live", GoBackProblem::ParentGone);
    }

    /// Show/{Jingles/{Morning}, Ads} with a, b in Show and c in Jingles, and Old/{First,
    /// show/{News, jingles/{Evening}}, Last} with e, a, e in Old/show and f in Old/show/jingles.
    /// Rock is above Show, and Zouk below it.
    struct Shows {
        songs: Vec<String>,
        rock: String,
        show: String,
        jingles: String,
        old: String,
        old_show: String,
        old_jingles: String,
        news: String,
    }

    fn shows(test: &TestLibrary) -> Shows {
        let songs = test.add_to_library(&[
            "/m/a.mp3", "/m/b.mp3", "/m/c.mp3", "/m/d.mp3", "/m/e.mp3", "/m/f.mp3",
        ]);
        let rock = make(test, None, "Rock");
        let show = make(test, None, "Show");
        let jingles = make(test, Some(&show), "Jingles");
        make(test, Some(&jingles), "Morning");
        make(test, Some(&show), "Ads");
        make(test, None, "Zouk");
        let old = make(test, None, "Old");
        make(test, Some(&old), "First");
        let old_show = make(test, Some(&old), "show");
        make(test, Some(&old), "Last");
        let news = make(test, Some(&old_show), "News");
        let old_jingles = make(test, Some(&old_show), "jingles");
        make(test, Some(&old_jingles), "Evening");
        let add = |folder_id: &str, songs: &[String]| {
            test.library.add_entries(folder_id, 0, songs).unwrap();
        };
        add(&show, &songs[0..2]);
        add(&jingles, &songs[2..3]);
        // Not in the order they were added in, which the ids tell.
        add(&old_show, &songs[4..5]);
        add(&old_show, &[songs[4].clone(), songs[0].clone()]);
        add(&old_jingles, &songs[5..6]);
        Shows {
            songs,
            rock,
            show,
            jingles,
            old,
            old_show,
            old_jingles,
            news,
        }
    }

    impl Shows {
        /// Drags Old/show to the line above Rock, where it merges into Show.
        fn merge(&self, test: &TestLibrary) {
            let kept = test
                .library
                .move_folder(&self.old_show, None, line(Some(&self.rock)), Merge)
                .unwrap();
            assert_eq!(kept, self.show);
        }
    }

    #[test]
    fn folders_that_merged_split_again_each_with_its_songs_subfolders_and_place() {
        let test = TestLibrary::new();
        let shows = shows(&test);
        let before = everything(&test);

        shows.merge(&test);
        assert_eq!(level(&test, None), ["Show", "Rock", "Zouk", "Old"]);
        assert_eq!(test.paths_of(&shows.show).len(), 5);
        assert_eq!(level(&test, Some(&shows.show)), ["Jingles", "Ads", "News"]);
        assert_eq!(undoable(&test), json!("move"));
        test.library.undo_folders().unwrap();

        assert_eq!(everything(&test), before);
        assert_eq!(undoable(&test), Value::Null);
        assert_eq!(test.paths_of(ALL_MEDIA).len(), 6);
    }

    #[test]
    fn what_came_into_the_merged_folder_since_stays_there() {
        let test = TestLibrary::new();
        let shows = shows(&test);
        let old_show = test.entry_ids_of(&shows.old_show);
        shows.merge(&test);

        test.library
            .add_entries(&shows.show, 3, &shows.songs[3..4])
            .unwrap();
        make(&test, Some(&shows.show), "New");
        test.library
            .rename_folder(&shows.show, "Shows", Refuse)
            .unwrap();
        let first = test.entry_ids_of(&shows.show)[0];
        test.library.remove_entries(&shows.show, &[first]).unwrap();
        test.library.undo_folders().unwrap();

        assert_eq!(test.paths_of(&shows.show), ["/m/b.mp3", "/m/d.mp3"]);
        assert_eq!(level(&test, Some(&shows.show)), ["Jingles", "Ads", "New"]);
        assert_eq!(level(&test, None), ["Rock", "Shows", "Zouk", "Old"]);
        assert_eq!(test.entry_ids_of(&shows.old_show), old_show);
        assert_eq!(level(&test, Some(&shows.old_show)), ["News", "jingles"]);
        assert_eq!(test.paths_of(&shows.old_jingles), ["/m/f.mp3"]);
        assert_eq!(level(&test, Some(&shows.old)), ["First", "show", "Last"]);
    }

    #[test]
    fn songs_of_the_merged_folder_that_moved_within_it_still_split() {
        let test = TestLibrary::new();
        let shows = shows(&test);
        let before = everything(&test);
        shows.merge(&test);
        let last = *test.entry_ids_of(&shows.show).last().unwrap();

        test.library
            .move_entries(&shows.show, &[last], &shows.show, 0)
            .unwrap();
        test.library.undo_folders().unwrap();

        assert_eq!(everything(&test), before);
    }

    /// Merges, lets `change` change the library, and expects Undo to be refused for `problem`.
    fn assert_no_split_after(problem: GoBackProblem, change: impl FnOnce(&TestLibrary, &Shows)) {
        let test = TestLibrary::new();
        let shows = shows(&test);
        shows.merge(&test);
        change(&test, &shows);
        assert_refused(&test, "show", problem);
    }

    #[test]
    fn a_merge_that_lost_songs_splits_without_them_and_says_how_many() {
        let last = |test: &TestLibrary, folder_id: &str| {
            vec![*test.entry_ids_of(folder_id).last().unwrap()]
        };
        let test = TestLibrary::new();
        let shows = shows(&test);
        let old_show = test.entry_ids_of(&shows.old_show);
        shows.merge(&test);

        let removed = last(&test, &shows.show);
        test.library.remove_entries(&shows.show, &removed).unwrap();
        let moved = last(&test, &shows.jingles);
        test.library
            .transfer_entries(
                &shows.jingles,
                &moved,
                &shows.rock,
                Spot::Bottom,
                Transfer::Move,
            )
            .unwrap();
        let missing = test.library.undo_folders().unwrap();

        assert_eq!(
            missing,
            Some(MissingSongs {
                folder_name: "show".to_owned(),
                count: 2
            })
        );
        assert_eq!(test.entry_ids_of(&shows.old_show), old_show[..2]);
        assert_eq!(test.paths_of(&shows.show), ["/m/a.mp3", "/m/b.mp3"]);
        assert_eq!(test.paths_of(&shows.old_jingles), Vec::<String>::new());
        assert_eq!(test.paths_of(&shows.rock), ["/m/f.mp3"]);
        assert_eq!(level(&test, Some(&shows.old)), ["First", "show", "Last"]);
    }

    #[test]
    fn a_song_that_left_the_library_since_the_merge_stays_away() {
        let test = TestLibrary::new();
        let shows = shows(&test);
        shows.merge(&test);

        test.library
            .remove_from_library(&shows.songs[4..5])
            .unwrap();
        let missing = test.library.undo_folders().unwrap();

        assert_eq!(missing.unwrap().count, 2);
        assert_eq!(test.paths_of(&shows.old_show), ["/m/a.mp3"]);
        assert_eq!(test.paths_of(&shows.show), ["/m/a.mp3", "/m/b.mp3"]);
    }

    #[test]
    fn a_merge_that_lost_a_folder_does_not_split() {
        assert_no_split_after(GoBackProblem::NotAllThere, |test, shows| {
            test.library.delete_folder(&shows.news).unwrap();
        });
        assert_no_split_after(GoBackProblem::NotAllThere, |test, shows| {
            test.library.delete_folder(&shows.jingles).unwrap();
        });
        assert_no_split_after(GoBackProblem::NotAllThere, |test, shows| {
            test.library.delete_folder(&shows.show).unwrap();
        });
        assert_no_split_after(GoBackProblem::NotAllThere, |test, shows| {
            for (folder_id, name) in [(&shows.jingles, "Stings"), (&shows.news, "Jingles")] {
                test.library.rename_folder(folder_id, name, Refuse).unwrap();
            }
        });
        assert_no_split_after(GoBackProblem::ParentGone, |test, shows| {
            test.library.delete_folder(&shows.old).unwrap();
        });
        assert_no_split_after(GoBackProblem::NameTaken, |test, shows| {
            make(test, Some(&shows.old), "Show");
        });
    }

    #[test]
    fn an_empty_folder_does_not_split_off_a_folder_that_is_gone() {
        let test = TestLibrary::new();
        let pop = make(&test, None, "Pop");
        let old = make(&test, None, "Old");
        let old_pop = make(&test, Some(&old), "Pop");
        test.library
            .move_folder(&old_pop, None, None, Merge)
            .unwrap();
        test.library.delete_folder(&pop).unwrap();

        assert_refused(&test, "Pop", GoBackProblem::NotAllThere);
    }

    /// An add into Old/show that waits, and that made Old/show/jingles from /disk/jingles.
    fn add_into_old_show(test: &TestLibrary, shows: &Shows) -> i64 {
        let (old_show, old_jingles) = (shows.old_show.clone(), shows.old_jingles.clone());
        test.write(move |conn| {
            let import_id = pending_imports::create(conn, &old_show, true, None, &[])?;
            pending_imports::set_imported_folder(conn, import_id, "/disk/jingles", &old_jingles)
        });
        pending_imports::list(&test.reader).unwrap()[0].id
    }

    #[test]
    fn an_add_into_the_merged_folder_goes_on_in_the_folder_that_split_off() {
        let test = TestLibrary::new();
        let shows = shows(&test);
        let import_id = add_into_old_show(&test, &shows);

        shows.merge(&test);
        test.library.undo_folders().unwrap();

        let import = pending_imports::get(&test.reader, import_id)
            .unwrap()
            .unwrap();
        assert_eq!(import.target_folder_id, shows.old_show);
        assert_eq!(
            pending_imports::imported_folder(&test.reader, import_id, "/disk/jingles").unwrap(),
            Some(ImportedFolder::Folder(shows.old_jingles))
        );
    }

    #[test]
    fn there_is_one_undo_for_the_last_sort_or_move() {
        let test = TestLibrary::new();
        test.add_to_library(&["/m/b.mp3", "/m/a.mp3"]);
        let b = make(&test, None, "B");
        make(&test, None, "A");

        test.library
            .sort(ALL_MEDIA, SortField::Title, SortDirection::Ascending)
            .unwrap();
        test.library.move_folder(&b, None, None, Refuse).unwrap();
        assert_eq!(test.library_state()["undoSortFolderId"], Value::Null);
        assert_eq!(undoable(&test), json!("move"));

        test.library.sort_folders(None).unwrap();
        assert_eq!(undoable(&test), json!("sort"));

        test.library.move_folder(&b, None, None, Refuse).unwrap();
        assert_eq!(undoable(&test), json!("move"));
        test.library.shuffle(ALL_MEDIA).unwrap();
        assert_eq!(undoable(&test), Value::Null);
        assert_eq!(test.library_state()["undoSortFolderId"], json!(ALL_MEDIA));
    }

    #[test]
    fn a_refused_move_leaves_the_undo_of_the_move_before_it() {
        let test = TestLibrary::new();
        let a = make(&test, None, "A");
        let b = make(&test, None, "B");
        test.library
            .move_folder(&b, None, line(Some(&a)), Refuse)
            .unwrap();

        assert!(test.library.move_folder(&a, Some(&a), None, Merge).is_err());
        assert_eq!(undoable(&test), json!("move"));
        test.library.undo_folders().unwrap();

        assert_eq!(level(&test, None), ["A", "B"]);
    }

    #[test]
    fn a_full_writer_queue_leaves_the_undo_for_later() {
        let test = TestLibrary::new();
        let a = make(&test, None, "A");
        make(&test, None, "B");
        test.library.move_folder(&a, None, None, Refuse).unwrap();
        let full = test.fill_writer_queue();

        assert!(matches!(
            test.library.undo_folders(),
            Err(Error::WriterFull)
        ));
        full.release();
        test.library.undo_folders().unwrap();

        assert_eq!(level(&test, None), ["A", "B"]);
    }

    #[test]
    fn a_start_has_nothing_to_undo_and_keeps_the_folder_where_it_was_moved() {
        let mut test = TestLibrary::new();
        let a = make(&test, None, "A");
        make(&test, None, "B");
        test.library.move_folder(&a, None, None, Refuse).unwrap();

        test.restart();

        assert_eq!(undoable(&test), Value::Null);
        assert_eq!(level(&test, None), ["B", "A"]);
    }
}
