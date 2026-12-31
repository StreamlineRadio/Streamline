//! Folder changes: create, rename, move, delete, and merging folders whose names clash.

use std::collections::HashSet;
use std::sync::Arc;

use streamline_db::folder_entries::{self, MovedEntry};
use streamline_db::folders::{self, ALL_MEDIA, Folder};
use streamline_db::{Connection, Error, merged_adds, pending_imports};
use uuid::Uuid;

use crate::folder_undo::{
    FolderMove, FolderUndo, MergedFolder, MergedSubfolder, MoveOutcome, folders_above,
};
use crate::{Changed, Library, UndoChange, now_millis};

/// A line between the folders of a level, which a folder is dropped at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderLine {
    /// The folder below the line. `None` is the line below the last folder, and so is a folder that
    /// is not in the level any more.
    pub before_folder_id: Option<String>,
}

/// What a rename or move does when a folder there already has the name, ignoring capitals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnNameClash {
    /// Refuse with [`Error::FolderNameTaken`].
    Refuse,
    /// Merge the folder into the one that is already there: its items go to the bottom of that
    /// folder, its subfolders merge the same way or move along, and it goes. Only a move can be
    /// undone.
    Merge,
    /// Give the folder the first free numbered name there, such as `Pop (1)`.
    Number,
}

/// A name that a folder in a parent has already, ignoring capitals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NameClash {
    /// The name of the folder that is there.
    pub name: String,
    /// The first free numbered name, such as `Pop (1)`.
    pub new_name: String,
    /// False when the folder that is there is All media, which is never merged into.
    pub can_merge: bool,
}

impl Library {
    /// Creates a folder in `parent_id`, or at the top level for `None`, and returns its id. The
    /// name is saved without spaces at its ends. A name a folder there has already, ignoring
    /// capitals, is refused with [`Error::FolderNameTaken`].
    pub fn create_folder(&self, parent_id: Option<&str>, name: &str) -> Result<String, Error> {
        let folder = new_folder(parent_id, name)?;
        self.change(move |conn| {
            create(conn, &folder)?;
            Changed::tree(conn, folder.id, Vec::new())
        })
    }

    /// Renames a folder, and returns the id of the folder that holds its items now: its own, or
    /// that of the folder it merged into. The name is saved without spaces at its ends.
    pub fn rename_folder(
        &self,
        folder_id: &str,
        name: &str,
        on_clash: OnNameClash,
    ) -> Result<String, Error> {
        let (folder_id, name) = (folder_id.to_owned(), trimmed_name(name)?);
        self.change(move |conn| {
            let folder = folder_to_rename(conn, &folder_id)?;
            if folder.name == name {
                return Ok(Changed::lists(folder_id, Vec::new()));
            }
            match folders::rename(conn, &folder_id, &name) {
                Ok(_) => Changed::tree(conn, folder_id, Vec::new()),
                Err(err) if is_clash(&err) && on_clash == OnNameClash::Number => {
                    let parent_id = folder.parent_id.as_deref();
                    let numbered = free_name(conn, parent_id, &name, &mut HashSet::new())?;
                    folders::rename(conn, &folder_id, &numbered)?;
                    Changed::tree(conn, folder_id, Vec::new())
                }
                Err(err) => {
                    let parent_id = folder.parent_id.as_deref();
                    let clash = clash_error(conn, parent_id, &name, err);
                    let target = merge_target(conn, &folder, parent_id, &name, clash, on_clash)?;
                    let merged = merge(conn, folder, &target.id)?;
                    Changed::tree(conn, target.id, merged.lists())
                }
            }
        })
    }

    /// Moves a folder into `parent_id`, or to the top level for `None`, and returns the id of
    /// the folder that holds its items now: its own, or that of the folder it merged into. It
    /// lands at the `line` of that level, or at the bottom without one; the other folders keep
    /// their order. A folder that merges takes the one that is there along to the line, and
    /// without a line that one keeps its place. A folder can't go into itself or its own
    /// subfolders ([`Error::FolderIntoItself`]).
    ///
    /// [`Library::undo_folders`] undoes it. This replaces the change that could be undone before.
    pub fn move_folder(
        &self,
        folder_id: &str,
        parent_id: Option<&str>,
        line: Option<FolderLine>,
        on_clash: OnNameClash,
    ) -> Result<String, Error> {
        let (folder_id, parent_id) = (folder_id.to_owned(), parent_id.map(str::to_owned));
        self.change(move |conn| {
            let parent_id = parent_id.as_deref();
            let folder = folder_to_move(conn, &folder_id, parent_id)?;
            let above = folders_above(conn, &folder)?;
            let before_id = line
                .as_ref()
                .and_then(|line| line.before_folder_id.as_deref());
            let (kept_id, outcome) = match folders::place(conn, &folder_id, parent_id, before_id) {
                Ok(_) => {
                    let name = folder.name.clone();
                    (folder_id, MoveOutcome::Moved { name })
                }
                Err(err) if is_clash(&err) && on_clash == OnNameClash::Number => {
                    let name = free_name(conn, parent_id, &folder.name, &mut HashSet::new())?;
                    folders::place_with_name(conn, &folder_id, parent_id, before_id, &name)?;
                    (folder_id, MoveOutcome::Moved { name })
                }
                Err(err) => {
                    let name = &folder.name;
                    let clash = clash_error(conn, parent_id, name, err);
                    let target = merge_target(conn, &folder, parent_id, name, clash, on_clash)?;
                    let merged = merge(conn, folder.clone(), &target.id)?;
                    merged_adds::forget(conn)?;
                    merged.watch(conn)?;
                    let target_above = match line {
                        Some(_) => {
                            let above = folders_above(conn, &target)?;
                            folders::place(conn, &target.id, parent_id, before_id)?;
                            Some(above)
                        }
                        None => None,
                    };
                    let outcome = MoveOutcome::Merged {
                        merged: Box::new(merged),
                        target_above,
                    };
                    (target.id, outcome)
                }
            };
            let moved = FolderMove {
                folder,
                above,
                outcome,
            };
            let lists = moved.lists();
            Ok(Changed {
                undo: UndoChange::SetFolders(Arc::new(FolderUndo::Move(moved))),
                ..Changed::tree(conn, kept_id, lists)?
            })
        })
    }

    /// "Sort folders by name" and "Sort subfolders by name": sorts the folders directly in
    /// `parent_id`, or at the top level for `None`, and keeps the order they had for
    /// [`Library::undo_folders`]. The folders deeper in the tree keep their order. This
    /// replaces the change that could be undone before.
    pub fn sort_folders(&self, parent_id: Option<&str>) -> Result<(), Error> {
        let parent_id = parent_id.map(str::to_owned);
        self.change(move |conn| {
            if parent_id.as_deref() == Some(ALL_MEDIA) {
                return Err(Error::AllMediaFixed);
            }
            if let Some(parent_id) = &parent_id {
                existing(conn, parent_id)?;
            }
            let sorted = folders::sort_by_name(conn, parent_id.as_deref())?;
            Ok(Changed {
                undo: UndoChange::SetFolders(Arc::new(FolderUndo::Sort { parent_id, sorted })),
                ..Changed::tree(conn, (), Vec::new())?
            })
        })
    }

    /// Deletes a folder with its subfolders and all their entries. The items stay in the
    /// library, and their files stay on disk.
    pub fn delete_folder(&self, folder_id: &str) -> Result<(), Error> {
        let folder_id = folder_id.to_owned();
        self.change(move |conn| {
            if !folders::delete(conn, &folder_id)? {
                return Err(Error::FolderNotFound);
            }
            Changed::tree(conn, (), Vec::new())
        })
    }

    /// What a create, rename or move of a folder to `name` in `parent_id` (the top level for
    /// `None`) runs into, if a folder there has that name already. It reads on the library's
    /// read connection.
    pub fn name_clash(
        &self,
        parent_id: Option<&str>,
        name: &str,
    ) -> Result<Option<NameClash>, Error> {
        let name = trimmed_name(name)?;
        let reader = self.reader();
        let Some(there) = folders::find_child(&reader, parent_id, &name)? else {
            return Ok(None);
        };
        Ok(Some(NameClash {
            new_name: free_name(&reader, parent_id, &name, &mut HashSet::new())?,
            can_merge: there.id != ALL_MEDIA,
            name: there.name,
        }))
    }

    /// The folder with this id, if there is one.
    pub fn folder(&self, folder_id: &str) -> Result<Option<Folder>, Error> {
        folders::get(&self.reader(), folder_id)
    }
}

pub(crate) fn trimmed_name(name: &str) -> Result<String, Error> {
    match name.trim() {
        "" => Err(Error::FolderNameEmpty),
        name => Ok(name.to_owned()),
    }
}

pub(crate) fn new_folder(parent_id: Option<&str>, name: &str) -> Result<Folder, Error> {
    Ok(Folder {
        id: Uuid::new_v4().to_string(),
        parent_id: parent_id.map(str::to_owned),
        name: trimmed_name(name)?,
        created_at: now_millis(),
    })
}

pub(crate) fn create(conn: &Connection, folder: &Folder) -> Result<(), Error> {
    if let Some(parent_id) = &folder.parent_id {
        existing(conn, parent_id)?;
    }
    folders::create(conn, folder)
        .map_err(|err| clash_error(conn, folder.parent_id.as_deref(), &folder.name, err))
}

/// The folder as it is before it gets another name, when it is there and isn't All media.
pub(crate) fn folder_to_rename(conn: &Connection, folder_id: &str) -> Result<Folder, Error> {
    if folder_id == ALL_MEDIA {
        return Err(Error::AllMediaFixed);
    }
    existing(conn, folder_id)
}

/// The folder as it is before a move into `parent_id`, when both are there and neither is All media.
pub(crate) fn folder_to_move(
    conn: &Connection,
    folder_id: &str,
    parent_id: Option<&str>,
) -> Result<Folder, Error> {
    if folder_id == ALL_MEDIA || parent_id == Some(ALL_MEDIA) {
        return Err(Error::AllMediaFixed);
    }
    let folder = existing(conn, folder_id)?;
    if let Some(parent_id) = parent_id {
        existing(conn, parent_id)?;
    }
    Ok(folder)
}

fn existing(conn: &Connection, folder_id: &str) -> Result<Folder, Error> {
    folders::get(conn, folder_id)?.ok_or(Error::FolderNotFound)
}

fn is_clash(err: &Error) -> bool {
    matches!(err, Error::FolderNameTaken)
}

/// The first of `base (1)`, `base (2)` and on that no folder in `parent_id` has and that is
/// not in `taken`, which gets its key.
pub(crate) fn free_name(
    conn: &Connection,
    parent_id: Option<&str>,
    base: &str,
    taken: &mut HashSet<String>,
) -> Result<String, Error> {
    let mut number = 1;
    loop {
        let name = format!("{base} ({number})");
        let key = folders::name_key(&name);
        if !taken.contains(&key) && folders::find_child(conn, parent_id, &name)?.is_none() {
            taken.insert(key);
            return Ok(name);
        }
        number += 1;
    }
}

/// A taken name that is All media's says so, because All media is never offered to merge into.
pub(crate) fn clash_error(
    conn: &Connection,
    parent_id: Option<&str>,
    name: &str,
    err: Error,
) -> Error {
    if !matches!(err, Error::FolderNameTaken) {
        return err;
    }
    match folders::find_child(conn, parent_id, name) {
        Ok(Some(sibling)) if sibling.id == ALL_MEDIA => Error::FolderNameOfAllMedia,
        Ok(_) => err,
        Err(err) => err,
    }
}

/// The folder in `parent_id` that has `name`, which `folder` merges into when the change was refused
/// because of that clash and a merge was chosen.
fn merge_target(
    conn: &Connection,
    folder: &Folder,
    parent_id: Option<&str>,
    name: &str,
    clash: Error,
    on_clash: OnNameClash,
) -> Result<Folder, Error> {
    if !matches!(clash, Error::FolderNameTaken) || on_clash == OnNameClash::Refuse {
        return Err(clash);
    }
    let target = folders::find_child(conn, parent_id, name)?.ok_or(clash)?;
    if is_inside(conn, &folder.id, &target.id)? {
        return Err(Error::MergeIntoOuterFolder);
    }
    Ok(target)
}

/// Whether `folder_id` is somewhere below `outer_id`.
pub(crate) fn is_inside(conn: &Connection, folder_id: &str, outer_id: &str) -> Result<bool, Error> {
    let mut parent_id = existing(conn, folder_id)?.parent_id;
    while let Some(id) = parent_id {
        if id == outer_id {
            return Ok(true);
        }
        parent_id = existing(conn, &id)?.parent_id;
    }
    Ok(false)
}

/// Puts the items of `source` at the bottom of `target_id`, merges each subfolder into the
/// subfolder of the target with its name or moves it there, and deletes `source`. Imports into
/// `source` go on in `target_id`. Returns what it did, for the undo. The two folders must not be
/// inside each other.
fn merge(conn: &Connection, source: Folder, target_id: &str) -> Result<MergedFolder, Error> {
    let source_id = source.id.as_str();
    let spots = pending_imports::spots(conn, source_id)?;
    let entry_ids: Vec<i64> = folder_entries::list(conn, source_id, 0, u32::MAX)?
        .into_iter()
        .map(|entry| entry.id)
        .collect();
    let bottom = folder_entries::count(conn, target_id)?;
    let new_ids = folder_entries::move_to_folder(conn, source_id, &entry_ids, target_id, bottom)?;
    let entries: Vec<MovedEntry> = entry_ids
        .into_iter()
        .zip(new_ids)
        .map(|(before, after)| MovedEntry { before, after })
        .collect();
    merged_adds::follow_merge(conn, &entries)?;
    let mut subfolders = Vec::new();
    for subfolder_id in folders::level_ids(conn, Some(source_id))? {
        let subfolder = existing(conn, &subfolder_id)?;
        subfolders.push(
            match folders::find_child(conn, Some(target_id), &subfolder.name)? {
                Some(twin) => MergedSubfolder::Merged(merge(conn, subfolder, &twin.id)?),
                None => {
                    folders::move_to(conn, &subfolder_id, Some(target_id))?;
                    MergedSubfolder::Moved(subfolder_id)
                }
            },
        );
    }
    let imports = pending_imports::follow_merge(conn, source_id, target_id, spots, &entries)?;
    folders::delete(conn, source_id)?;
    Ok(MergedFolder {
        folder: source,
        target_id: target_id.to_owned(),
        entries,
        subfolders,
        imports,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use serde_json::{Value, json};
    use streamline_db::Error;
    use streamline_db::folders::{self, ALL_MEDIA, Folder};
    use streamline_db::pending_imports::{self, ImportedFolder};

    use super::OnNameClash::{Merge, Number, Refuse};
    use super::{FolderLine, NameClash};
    use crate::testing::TestLibrary;
    use crate::{SortDirection, SortField};

    /// The line above the folder.
    fn above(folder_id: &str) -> Option<FolderLine> {
        Some(FolderLine {
            before_folder_id: Some(folder_id.to_owned()),
        })
    }

    fn folder(test: &TestLibrary, folder_id: &str) -> Option<Folder> {
        folders::get(&test.reader, folder_id).unwrap()
    }

    /// Each folder of the tree as its parent and name.
    fn tree(test: &TestLibrary) -> BTreeSet<(Option<String>, String)> {
        folders::list(&test.reader)
            .unwrap()
            .into_iter()
            .map(|folder| (folder.parent_id, folder.name))
            .collect()
    }

    fn folders<const N: usize>(
        parents_and_names: [(Option<&String>, &str); N],
    ) -> BTreeSet<(Option<String>, String)> {
        parents_and_names
            .into_iter()
            .map(|(parent_id, name)| (parent_id.cloned(), name.to_owned()))
            .collect()
    }

    #[test]
    fn a_folder_is_created_renamed_moved_and_deleted() {
        let test = TestLibrary::new();
        let pop = test.library.create_folder(None, "Pop").unwrap();
        let rock = test.library.create_folder(None, "Rock").unwrap();
        let live = test.library.create_folder(Some(&pop), "Live").unwrap();
        assert_eq!(
            folder(&test, &live).unwrap().parent_id.as_deref(),
            Some(pop.as_str())
        );

        assert_eq!(
            test.library
                .rename_folder(&live, "On stage", Refuse)
                .unwrap(),
            live
        );
        assert_eq!(folder(&test, &live).unwrap().name, "On stage");
        assert_eq!(
            test.library
                .move_folder(&live, Some(&rock), None, Refuse)
                .unwrap(),
            live
        );
        assert_eq!(
            folder(&test, &live).unwrap().parent_id.as_deref(),
            Some(rock.as_str())
        );
        assert_eq!(
            test.library.move_folder(&live, None, None, Refuse).unwrap(),
            live
        );
        assert_eq!(folder(&test, &live).unwrap().parent_id, None);
        test.library.delete_folder(&pop).unwrap();

        assert_eq!(folder(&test, &pop), None);
        assert_eq!(tree(&test), folders([(None, "On stage"), (None, "Rock")]));
    }

    #[test]
    fn a_folder_needs_a_name() {
        let test = TestLibrary::new();
        let pop = test.library.create_folder(None, "Pop").unwrap();

        for name in ["", "  \t"] {
            assert!(matches!(
                test.library.create_folder(None, name),
                Err(Error::FolderNameEmpty)
            ));
            assert!(matches!(
                test.library.rename_folder(&pop, name, Merge),
                Err(Error::FolderNameEmpty)
            ));
        }
        assert_eq!(tree(&test), folders([(None, "Pop")]));
    }

    #[test]
    fn a_name_is_saved_without_spaces_at_its_ends_and_clashes_without_them() {
        let test = TestLibrary::new();
        let pop = test.library.create_folder(None, " Pop\t").unwrap();
        let rock = test.library.create_folder(None, "Rock").unwrap();

        assert!(matches!(
            test.library.create_folder(None, "Pop "),
            Err(Error::FolderNameTaken)
        ));
        assert!(matches!(
            test.library.rename_folder(&rock, "  pop", Refuse),
            Err(Error::FolderNameTaken)
        ));
        assert!(matches!(
            test.library.create_folder(None, "All media "),
            Err(Error::FolderNameOfAllMedia)
        ));
        test.library
            .rename_folder(&rock, " Hard  rock ", Refuse)
            .unwrap();
        assert_eq!(tree(&test), folders([(None, "Pop"), (None, "Hard  rock")]));
        assert_eq!(folder(&test, &pop).unwrap().name, "Pop");
    }

    #[test]
    fn a_folder_that_is_not_there_is_refused() {
        let test = TestLibrary::new();
        let pop = test.library.create_folder(None, "Pop").unwrap();

        assert!(matches!(
            test.library.create_folder(Some("nope"), "Live"),
            Err(Error::FolderNotFound)
        ));
        assert!(matches!(
            test.library.rename_folder("nope", "Live", Refuse),
            Err(Error::FolderNotFound)
        ));
        assert!(matches!(
            test.library.move_folder("nope", None, None, Refuse),
            Err(Error::FolderNotFound)
        ));
        assert!(matches!(
            test.library.move_folder(&pop, Some("nope"), None, Refuse),
            Err(Error::FolderNotFound)
        ));
        assert!(matches!(
            test.library.delete_folder("nope"),
            Err(Error::FolderNotFound)
        ));
    }

    #[test]
    fn a_name_that_a_folder_there_has_is_refused_ignoring_capitals() {
        let test = TestLibrary::new();
        let pop = test.library.create_folder(None, "Pop").unwrap();
        let rock = test.library.create_folder(None, "Rock").unwrap();
        let live = test.library.create_folder(Some(&pop), "rock").unwrap();

        assert!(matches!(
            test.library.create_folder(None, "POP"),
            Err(Error::FolderNameTaken)
        ));
        assert!(matches!(
            test.library.rename_folder(&rock, "pop", Refuse),
            Err(Error::FolderNameTaken)
        ));
        assert!(matches!(
            test.library.move_folder(&live, None, None, Refuse),
            Err(Error::FolderNameTaken)
        ));
        assert_eq!(
            tree(&test),
            folders([(None, "Pop"), (None, "Rock"), (Some(&pop), "rock")])
        );
        assert_eq!(
            test.library.rename_folder(&pop, "POP", Refuse).unwrap(),
            pop
        );
        assert_eq!(folder(&test, &pop).unwrap().name, "POP");
    }

    #[test]
    fn a_folder_cannot_go_into_itself_or_its_own_subfolders_even_to_merge() {
        let test = TestLibrary::new();
        let a = test.library.create_folder(None, "A").unwrap();
        let b = test.library.create_folder(Some(&a), "B").unwrap();
        let inner_a = test.library.create_folder(Some(&b), "A").unwrap();

        for target in [&a, &b, &inner_a] {
            for on_clash in [Refuse, Merge] {
                assert!(matches!(
                    test.library.move_folder(&a, Some(target), None, on_clash),
                    Err(Error::FolderIntoItself)
                ));
            }
        }
        assert_eq!(folder(&test, &a).unwrap().parent_id, None);
    }

    #[test]
    fn all_media_cannot_be_changed_as_a_folder() {
        let test = TestLibrary::new();
        let pop = test.library.create_folder(None, "Pop").unwrap();
        let before = folder(&test, ALL_MEDIA);

        assert!(matches!(
            test.library.rename_folder(ALL_MEDIA, "Everything", Refuse),
            Err(Error::AllMediaFixed)
        ));
        assert!(matches!(
            test.library.move_folder(ALL_MEDIA, Some(&pop), None, Merge),
            Err(Error::AllMediaFixed)
        ));
        assert!(matches!(
            test.library.delete_folder(ALL_MEDIA),
            Err(Error::AllMediaFixed)
        ));
        assert!(matches!(
            test.library.create_folder(Some(ALL_MEDIA), "Mine"),
            Err(Error::AllMediaFixed)
        ));
        assert!(matches!(
            test.library.move_folder(&pop, Some(ALL_MEDIA), None, Merge),
            Err(Error::AllMediaFixed)
        ));
        assert_eq!(folder(&test, ALL_MEDIA), before);
        assert_eq!(tree(&test), folders([(None, "Pop")]));
    }

    #[test]
    fn a_top_level_folder_is_never_called_all_media_and_never_merges_into_it() {
        let test = TestLibrary::new();
        let songs = test.add_to_library(&["/m/a.mp3"]);
        let pop = test.library.create_folder(None, "Pop").unwrap();
        let inner = test.library.create_folder(Some(&pop), "All Media").unwrap();
        test.library.add_entries(&inner, 0, &songs).unwrap();

        assert!(matches!(
            test.library.create_folder(None, "all media"),
            Err(Error::FolderNameOfAllMedia)
        ));
        assert!(matches!(
            test.library.rename_folder(&pop, "ALL MEDIA", Merge),
            Err(Error::FolderNameOfAllMedia)
        ));
        assert!(matches!(
            test.library.move_folder(&inner, None, None, Merge),
            Err(Error::FolderNameOfAllMedia)
        ));
        assert_eq!(
            tree(&test),
            folders([(None, "Pop"), (Some(&pop), "All Media")])
        );
        assert_eq!(test.paths_of(&inner), ["/m/a.mp3"]);
        assert_eq!(test.paths_of(ALL_MEDIA), ["/m/a.mp3"]);
    }

    #[test]
    fn deleting_a_folder_removes_its_subtree_and_entries_and_keeps_the_items() {
        let test = TestLibrary::new();
        let songs = test.add_to_library(&["/m/a.mp3", "/m/b.mp3"]);
        let pop = test.library.create_folder(None, "Pop").unwrap();
        let live = test.library.create_folder(Some(&pop), "Live").unwrap();
        let rock = test.library.create_folder(None, "Rock").unwrap();
        test.library.add_entries(&pop, 0, &songs).unwrap();
        test.library.add_entries(&live, 0, &songs[..1]).unwrap();
        test.library.add_entries(&rock, 0, &songs[1..]).unwrap();

        test.library.delete_folder(&pop).unwrap();

        assert_eq!(tree(&test), folders([(None, "Rock")]));
        assert!(test.paths_of(&pop).is_empty());
        assert!(test.paths_of(&live).is_empty());
        assert_eq!(test.paths_of(&rock), ["/m/b.mp3"]);
        assert_eq!(test.paths_of(ALL_MEDIA), ["/m/a.mp3", "/m/b.mp3"]);
        assert_eq!(test.song_count(), 2);
    }

    /// Show/{Jingles/{Morning}, Ads}, with a.mp3 and b.mp3 in Show, c.mp3 in Jingles and d.mp3
    /// in Morning, and the same names under Old: Old/show/{jingles/{Evening}, News}, with
    /// e.mp3 and a.mp3 in show and f.mp3 in jingles.
    struct Shows {
        show: String,
        jingles: String,
        morning: String,
        ads: String,
        old: String,
        old_show: String,
        old_jingles: String,
        evening: String,
        news: String,
    }

    fn shows(test: &TestLibrary) -> Shows {
        let songs = test.add_to_library(&[
            "/m/a.mp3", "/m/b.mp3", "/m/c.mp3", "/m/d.mp3", "/m/e.mp3", "/m/f.mp3",
        ]);
        let library = &test.library;
        let show = library.create_folder(None, "Show").unwrap();
        let jingles = library.create_folder(Some(&show), "Jingles").unwrap();
        let morning = library.create_folder(Some(&jingles), "Morning").unwrap();
        let ads = library.create_folder(Some(&show), "Ads").unwrap();
        let old = library.create_folder(None, "Old").unwrap();
        let old_show = library.create_folder(Some(&old), "show").unwrap();
        let old_jingles = library.create_folder(Some(&old_show), "jingles").unwrap();
        let evening = library
            .create_folder(Some(&old_jingles), "Evening")
            .unwrap();
        let news = library.create_folder(Some(&old_show), "News").unwrap();
        library.add_entries(&show, 0, &songs[0..2]).unwrap();
        library.add_entries(&jingles, 0, &songs[2..3]).unwrap();
        library.add_entries(&morning, 0, &songs[3..4]).unwrap();
        library
            .add_entries(&old_show, 0, &[songs[4].clone(), songs[0].clone()])
            .unwrap();
        library.add_entries(&old_jingles, 0, &songs[5..6]).unwrap();
        Shows {
            show,
            jingles,
            morning,
            ads,
            old,
            old_show,
            old_jingles,
            evening,
            news,
        }
    }

    fn assert_merged(test: &TestLibrary, shows: &Shows) {
        assert_eq!(folder(test, &shows.old_show), None);
        assert_eq!(folder(test, &shows.old_jingles), None);
        assert_eq!(
            tree(test),
            folders([
                (None, "Old"),
                (None, "Show"),
                (Some(&shows.show), "Ads"),
                (Some(&shows.jingles), "Evening"),
                (Some(&shows.show), "Jingles"),
                (Some(&shows.jingles), "Morning"),
                (Some(&shows.show), "News"),
            ])
        );
        assert_eq!(
            test.paths_of(&shows.show),
            ["/m/a.mp3", "/m/b.mp3", "/m/e.mp3", "/m/a.mp3"]
        );
        assert_eq!(test.paths_of(&shows.jingles), ["/m/c.mp3", "/m/f.mp3"]);
        assert_eq!(test.paths_of(&shows.morning), ["/m/d.mp3"]);
        assert_eq!(folder(test, &shows.evening).unwrap().name, "Evening");
        assert_eq!(folder(test, &shows.news).unwrap().name, "News");
        assert!(test.paths_of(&shows.ads).is_empty());
        assert_eq!(test.paths_of(ALL_MEDIA).len(), 6);
    }

    #[test]
    fn moving_with_a_merge_keeps_all_items_merges_subfolders_and_leaves_one_folder() {
        let test = TestLibrary::new();
        let shows = shows(&test);

        let merged_into = test
            .library
            .move_folder(&shows.old_show, None, None, Merge)
            .unwrap();

        assert_eq!(merged_into, shows.show);
        assert_merged(&test, &shows);
        assert_eq!(folder(&test, &shows.old).unwrap().name, "Old");
    }

    #[test]
    fn an_import_into_a_merged_folder_goes_on_in_the_folder_it_merged_into() {
        let test = TestLibrary::new();
        let shows = shows(&test);
        let (sender, receiver) = std::sync::mpsc::channel();
        let (old_show, old_jingles) = (shows.old_show.clone(), shows.old_jingles.clone());
        test.write(move |conn| {
            let import_id = pending_imports::create(conn, &old_show, true, None, &[])?;
            pending_imports::set_imported_folder(conn, import_id, "/disk/show", &old_show)?;
            pending_imports::set_imported_folder(conn, import_id, "/disk/jingles", &old_jingles)?;
            sender.send(import_id).unwrap();
            Ok(())
        });
        let import_id = receiver.recv().unwrap();

        test.library
            .move_folder(&shows.old_show, None, None, Merge)
            .unwrap();

        let import = pending_imports::get(&test.reader, import_id)
            .unwrap()
            .unwrap();
        assert_eq!(import.target_folder_id, shows.show);
        let imported = |disk_path| {
            pending_imports::imported_folder(&test.reader, import_id, disk_path)
                .unwrap()
                .unwrap()
        };
        assert_eq!(
            imported("/disk/show"),
            ImportedFolder::Folder(shows.show.clone())
        );
        assert_eq!(
            imported("/disk/jingles"),
            ImportedFolder::Folder(shows.jingles.clone())
        );
    }

    #[test]
    fn renaming_with_a_merge_merges_into_the_sibling_with_that_name() {
        let test = TestLibrary::new();
        let shows = shows(&test);
        let library = &test.library;
        library
            .rename_folder(&shows.old_show, "Earlier", Refuse)
            .unwrap();
        library
            .move_folder(&shows.old_show, None, None, Refuse)
            .unwrap();
        let refused = library.rename_folder(&shows.old_show, "SHOW", Refuse);

        let merged_into = library
            .rename_folder(&shows.old_show, "SHOW", Merge)
            .unwrap();

        assert!(matches!(refused, Err(Error::FolderNameTaken)));
        assert_eq!(merged_into, shows.show);
        assert_merged(&test, &shows);
    }

    #[test]
    fn a_rename_or_move_without_a_clash_does_not_merge() {
        let test = TestLibrary::new();
        let pop = test.library.create_folder(None, "Pop").unwrap();
        let rock = test.library.create_folder(None, "Rock").unwrap();

        assert_eq!(test.library.rename_folder(&pop, "pop", Merge).unwrap(), pop);
        assert_eq!(
            test.library.move_folder(&pop, None, None, Merge).unwrap(),
            pop
        );
        assert_eq!(
            test.library
                .move_folder(&pop, Some(&rock), None, Merge)
                .unwrap(),
            pop
        );
        assert_eq!(tree(&test), folders([(None, "Rock"), (Some(&rock), "pop")]));
    }

    #[test]
    fn a_folder_is_not_merged_into_a_folder_it_is_in() {
        let test = TestLibrary::new();
        let songs = test.add_to_library(&["/m/a.mp3"]);
        let music = test.library.create_folder(None, "Music").unwrap();
        let pop = test.library.create_folder(Some(&music), "Pop").unwrap();
        let inner = test.library.create_folder(Some(&pop), "Music").unwrap();
        test.library.add_entries(&inner, 0, &songs).unwrap();

        let refused = test.library.move_folder(&inner, None, None, Merge);

        assert!(matches!(refused, Err(Error::MergeIntoOuterFolder)));
        assert_eq!(folder(&test, &inner).unwrap().parent_id, Some(pop));
        assert_eq!(test.paths_of(&inner), ["/m/a.mp3"]);
        assert!(test.paths_of(&music).is_empty());
    }

    #[test]
    fn a_rename_or_move_to_a_taken_name_can_take_the_first_free_numbered_name() {
        let test = TestLibrary::new();
        let pop = test.library.create_folder(None, "Pop").unwrap();
        test.library.create_folder(None, "Pop (1)").unwrap();
        let rock = test.library.create_folder(None, "Rock").unwrap();
        test.library.create_folder(None, "Live").unwrap();
        let live = test.library.create_folder(Some(&pop), "Live").unwrap();
        test.library.create_folder(Some(&pop), "Live (1)").unwrap();
        let jazz = test.library.create_folder(None, "Jazz").unwrap();

        let renamed = test.library.rename_folder(&rock, " pop ", Number).unwrap();
        let moved = test.library.move_folder(&live, None, None, Number).unwrap();
        let not_all_media = test.library.rename_folder(&jazz, "all media", Number);

        assert_eq!(renamed, rock);
        assert_eq!(folder(&test, &rock).unwrap().name, "pop (2)");
        assert_eq!(moved, live);
        let live = folder(&test, &live).unwrap();
        assert_eq!((live.parent_id, live.name.as_str()), (None, "Live (1)"));
        assert_eq!(not_all_media.unwrap(), jazz);
        assert_eq!(folder(&test, &jazz).unwrap().name, "all media (1)");
        assert_eq!(
            test.library.rename_folder(&jazz, "Jazz", Number).unwrap(),
            jazz
        );
        assert_eq!(folder(&test, &jazz).unwrap().name, "Jazz");
    }

    #[test]
    fn a_name_clash_names_the_folder_there_and_the_first_free_numbered_name() {
        let test = TestLibrary::new();
        let pop = test.library.create_folder(None, "Pop").unwrap();
        test.library.create_folder(None, "pop (1)").unwrap();
        test.library.create_folder(Some(&pop), "Live").unwrap();

        assert_eq!(
            test.library.name_clash(None, " POP ").unwrap(),
            Some(NameClash {
                name: "Pop".to_owned(),
                new_name: "POP (2)".to_owned(),
                can_merge: true,
            })
        );
        assert_eq!(
            test.library.name_clash(Some(&pop), "live").unwrap(),
            Some(NameClash {
                name: "Live".to_owned(),
                new_name: "live (1)".to_owned(),
                can_merge: true,
            })
        );
        assert_eq!(
            test.library.name_clash(None, "All Media").unwrap(),
            Some(NameClash {
                name: "All media".to_owned(),
                new_name: "All Media (1)".to_owned(),
                can_merge: false,
            })
        );
        assert_eq!(test.library.name_clash(None, "Live").unwrap(), None);
        assert_eq!(test.library.name_clash(Some(&pop), "Pop").unwrap(), None);
    }

    #[test]
    fn a_folder_is_read_by_its_id() {
        let test = TestLibrary::new();
        let pop = test.library.create_folder(None, "Pop").unwrap();
        let live = test.library.create_folder(Some(&pop), "Live").unwrap();

        let found = test.library.folder(&live).unwrap().unwrap();

        assert_eq!(
            (found.parent_id, found.name),
            (Some(pop), "Live".to_owned())
        );
        assert_eq!(test.library.folder("nope").unwrap(), None);
    }

    #[test]
    fn a_full_writer_queue_refuses_folder_changes_with_a_typed_error() {
        let test = TestLibrary::new();
        let pop = test.library.create_folder(None, "Pop").unwrap();
        let full = test.fill_writer_queue();

        assert!(matches!(
            test.library.create_folder(None, "Rock"),
            Err(Error::WriterFull)
        ));
        assert!(matches!(
            test.library.rename_folder(&pop, "Rock", Refuse),
            Err(Error::WriterFull)
        ));
        assert!(matches!(
            test.library.move_folder(&pop, None, None, Merge),
            Err(Error::WriterFull)
        ));
        assert!(matches!(
            test.library.delete_folder(&pop),
            Err(Error::WriterFull)
        ));
        full.release();
        assert_eq!(tree(&test), folders([(None, "Pop")]));
    }
    /// The names of the folders directly in `parent_id`, in the order of the tree.
    fn level(test: &TestLibrary, parent_id: Option<&str>) -> Vec<String> {
        folders::list(&test.reader)
            .unwrap()
            .into_iter()
            .filter(|folder| folder.parent_id.as_deref() == parent_id)
            .map(|folder| folder.name)
            .collect()
    }

    /// The names of the top level as the published tree lists them.
    fn published_top_level(test: &TestLibrary) -> Vec<String> {
        test.library_state()["folders"]
            .as_array()
            .unwrap()
            .iter()
            .map(|node| node["name"].as_str().unwrap().to_owned())
            .collect()
    }

    fn make(test: &TestLibrary, parent_id: Option<&str>, names: &[&str]) -> Vec<String> {
        names
            .iter()
            .map(|name| test.library.create_folder(parent_id, name).unwrap())
            .collect()
    }

    #[test]
    fn a_new_folder_goes_to_the_bottom_of_its_level_and_the_tree_publishes_that_order() {
        let test = TestLibrary::new();

        let pop = make(&test, None, &["Rock", "Pop"]).pop().unwrap();
        make(&test, Some(&pop), &["Zz", "Aa"]);
        make(&test, None, &["Jazz"]);

        assert_eq!(level(&test, None), ["Rock", "Pop", "Jazz"]);
        assert_eq!(level(&test, Some(&pop)), ["Zz", "Aa"]);
        assert_eq!(published_top_level(&test), ["Rock", "Pop", "Jazz"]);
    }

    #[test]
    fn a_folder_moves_to_a_line_of_its_level_and_of_another_parent() {
        let test = TestLibrary::new();
        let ids = make(&test, None, &["A", "B", "C", "D"]);
        let inner = make(&test, Some(&ids[0]), &["X", "Y"]);

        assert_eq!(
            test.library
                .move_folder(&ids[3], None, above(&ids[1]), Refuse)
                .unwrap(),
            ids[3]
        );
        assert_eq!(level(&test, None), ["A", "D", "B", "C"]);
        test.library
            .move_folder(&ids[2], Some(&ids[0]), above(&inner[1]), Refuse)
            .unwrap();
        assert_eq!(level(&test, Some(&ids[0])), ["X", "C", "Y"]);
        assert_eq!(published_top_level(&test), ["A", "D", "B"]);
        test.library
            .move_folder(&inner[0], None, above(&ids[0]), Refuse)
            .unwrap();
        assert_eq!(level(&test, None), ["X", "A", "D", "B"]);
    }

    #[test]
    fn a_folder_cannot_go_to_a_line_inside_itself() {
        let test = TestLibrary::new();
        let a = test.library.create_folder(None, "A").unwrap();
        let b = test.library.create_folder(Some(&a), "B").unwrap();
        let c = test.library.create_folder(Some(&b), "C").unwrap();

        for parent in [&a, &b, &c] {
            assert!(matches!(
                test.library.move_folder(&a, Some(parent), None, Refuse),
                Err(Error::FolderIntoItself)
            ));
        }
        assert!(matches!(
            test.library.move_folder(&a, Some(&b), above(&c), Refuse),
            Err(Error::FolderIntoItself)
        ));
        assert_eq!(level(&test, None), ["A"]);
    }

    #[test]
    fn a_folder_at_a_line_of_another_parent_asks_about_a_clash_as_a_move_does() {
        let test = TestLibrary::new();
        let ids = make(&test, None, &["Pop", "Rock", "Live"]);
        let inner = make(&test, Some(&ids[0]), &["One", "live", "Two"]);

        assert!(matches!(
            test.library
                .move_folder(&inner[1], None, above(&ids[1]), Refuse),
            Err(Error::FolderNameTaken)
        ));
        assert_eq!(level(&test, Some(&ids[0])), ["One", "live", "Two"]);
        assert_eq!(
            test.library
                .move_folder(&inner[1], None, above(&ids[1]), Number)
                .unwrap(),
            inner[1]
        );
        assert_eq!(level(&test, None), ["Pop", "live (1)", "Rock", "Live"]);
        assert_eq!(
            test.library
                .move_folder(&inner[0], None, above(&ids[1]), Merge)
                .unwrap(),
            inner[0]
        );
        assert_eq!(
            level(&test, None),
            ["Pop", "live (1)", "One", "Rock", "Live"]
        );
        let clash = make(&test, Some(&ids[0]), &["Rock"]).pop().unwrap();
        assert_eq!(
            test.library
                .move_folder(&clash, None, above(&ids[0]), Merge)
                .unwrap(),
            ids[1]
        );
        assert_eq!(
            level(&test, None),
            ["Rock", "Pop", "live (1)", "One", "Live"]
        );
    }

    #[test]
    fn the_folder_that_one_merges_into_moves_to_the_line_and_stays_without_a_line() {
        let test = TestLibrary::new();
        let ids = make(&test, None, &["Pop", "Rock", "Live", "Old"]);
        let merge_at = |line| {
            let old_live = make(&test, Some(&ids[3]), &["live"]).pop().unwrap();
            let kept = test
                .library
                .move_folder(&old_live, None, line, Merge)
                .unwrap();
            assert_eq!(kept, ids[2]);
            level(&test, None)
        };

        assert_eq!(merge_at(None), ["Pop", "Rock", "Live", "Old"]);
        assert_eq!(merge_at(above(&ids[0])), ["Live", "Pop", "Rock", "Old"]);
        assert_eq!(merge_at(above(&ids[2])), ["Live", "Pop", "Rock", "Old"]);
        assert_eq!(
            merge_at(Some(FolderLine {
                before_folder_id: None
            })),
            ["Pop", "Rock", "Old", "Live"]
        );
        assert_eq!(published_top_level(&test), ["Pop", "Rock", "Old", "Live"]);
    }

    #[test]
    fn sorting_the_top_level_by_name_leaves_the_subfolders_alone_and_publishes_the_order() {
        let test = TestLibrary::new();
        let ids = make(&test, None, &["Hour 10", "hour 2", "Zouk", "Electro"]);
        make(&test, Some(&ids[2]), &["B", "A"]);

        test.library.sort_folders(None).unwrap();

        assert_eq!(level(&test, None), ["Electro", "hour 2", "Hour 10", "Zouk"]);
        assert_eq!(level(&test, Some(&ids[2])), ["B", "A"]);
        assert_eq!(
            published_top_level(&test),
            ["Electro", "hour 2", "Hour 10", "Zouk"]
        );
        test.library.sort_folders(Some(&ids[2])).unwrap();
        assert_eq!(level(&test, Some(&ids[2])), ["A", "B"]);
        assert_eq!(level(&test, None), ["Electro", "hour 2", "Hour 10", "Zouk"]);
    }

    #[test]
    fn sorting_a_folder_that_is_not_there_or_all_media_is_refused() {
        let test = TestLibrary::new();
        make(&test, None, &["B", "A"]);

        assert!(matches!(
            test.library.sort_folders(Some("nope")),
            Err(Error::FolderNotFound)
        ));
        assert!(matches!(
            test.library.sort_folders(Some(ALL_MEDIA)),
            Err(Error::AllMediaFixed)
        ));
        assert_eq!(level(&test, None), ["B", "A"]);
    }

    #[test]
    fn undo_puts_the_order_before_the_sort_back_and_the_store_says_when_it_can() {
        let test = TestLibrary::new();
        make(&test, None, &["C", "A", "B"]);
        assert_eq!(test.library_state()["undoFolders"], Value::Null);

        test.library.sort_folders(None).unwrap();

        assert_eq!(test.library_state()["undoFolders"], json!("sort"));
        test.library.undo_folders().unwrap();
        assert_eq!(level(&test, None), ["C", "A", "B"]);
        assert_eq!(published_top_level(&test), ["C", "A", "B"]);
        assert_eq!(test.library_state()["undoFolders"], Value::Null);
        assert!(matches!(
            test.library.undo_folders(),
            Err(Error::NothingToUndo)
        ));
    }

    #[test]
    fn undo_of_a_sort_that_changed_nothing_still_goes_away() {
        let test = TestLibrary::new();
        make(&test, None, &["A", "B"]);
        test.library.sort_folders(None).unwrap();

        test.library.undo_folders().unwrap();

        assert_eq!(test.library_state()["undoFolders"], Value::Null);
        assert_eq!(level(&test, None), ["A", "B"]);
    }

    #[test]
    fn undo_stays_while_other_levels_change_and_goes_when_the_sorted_level_changes() {
        let test = TestLibrary::new();
        let ids = make(&test, None, &["C", "A", "B"]);
        test.library.sort_folders(None).unwrap();

        make(&test, Some(&ids[0]), &["Inner"]);
        test.library.rename_folder(&ids[1], "A2", Refuse).unwrap();
        assert_eq!(test.library_state()["undoFolders"], json!("sort"));
        test.library.rename_folder(&ids[2], "a2", Merge).unwrap();

        assert_eq!(test.library_state()["undoFolders"], Value::Null);
        assert!(matches!(
            test.library.undo_folders(),
            Err(Error::NothingToUndo)
        ));
        assert_eq!(level(&test, None), ["A2", "C"]);
    }

    #[test]
    fn a_new_or_a_deleted_folder_in_the_sorted_level_takes_the_undo_away() {
        let test = TestLibrary::new();
        let ids = make(&test, None, &["C", "A"]);
        test.library.sort_folders(None).unwrap();
        make(&test, None, &["New"]);
        assert_eq!(test.library_state()["undoFolders"], Value::Null);

        test.library.sort_folders(None).unwrap();
        test.library.delete_folder(&ids[0]).unwrap();

        assert_eq!(test.library_state()["undoFolders"], Value::Null);
    }

    #[test]
    fn undo_of_a_sort_of_subfolders_goes_when_their_folder_goes() {
        let test = TestLibrary::new();
        let pop = test.library.create_folder(None, "Pop").unwrap();
        make(&test, Some(&pop), &["B", "A"]);
        test.library.sort_folders(Some(&pop)).unwrap();
        assert_eq!(test.library_state()["undoFolders"], json!("sort"));

        test.library.delete_folder(&pop).unwrap();

        assert_eq!(test.library_state()["undoFolders"], Value::Null);
    }

    #[test]
    fn the_last_sort_is_the_one_that_can_be_undone_whether_of_songs_or_of_folders() {
        let test = TestLibrary::new();
        make(&test, None, &["C", "A"]);
        let songs = test.add_to_library(&["/m/b.mp3", "/m/a.mp3"]);
        assert_eq!(songs.len(), 2);

        test.library
            .sort(ALL_MEDIA, SortField::Title, SortDirection::Ascending)
            .unwrap();
        assert_eq!(test.library_state()["undoSortFolderId"], json!(ALL_MEDIA));
        test.library.sort_folders(None).unwrap();
        assert_eq!(test.library_state()["undoSortFolderId"], Value::Null);
        assert_eq!(test.library_state()["undoFolders"], json!("sort"));
        test.library
            .sort(ALL_MEDIA, SortField::Title, SortDirection::Descending)
            .unwrap();

        assert_eq!(test.library_state()["undoSortFolderId"], json!(ALL_MEDIA));
        assert_eq!(test.library_state()["undoFolders"], Value::Null);
        assert!(matches!(
            test.library.undo_folders(),
            Err(Error::NothingToUndo)
        ));
    }

    #[test]
    fn a_merge_that_moves_subfolders_puts_them_at_the_bottom_of_the_folder_it_merges_into() {
        let test = TestLibrary::new();
        let ids = make(&test, None, &["Pop", "Old"]);
        make(&test, Some(&ids[0]), &["One", "Two"]);
        make(&test, Some(&ids[1]), &["Zero"]);
        let rename = test.library.rename_folder(&ids[1], "pop", Merge).unwrap();

        assert_eq!(rename, ids[0]);
        assert_eq!(level(&test, Some(&ids[0])), ["One", "Two", "Zero"]);
    }
}
