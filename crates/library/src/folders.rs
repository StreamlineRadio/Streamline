//! Folder changes: create, rename, move, delete, and merging folders whose names clash.

use std::collections::HashSet;

use streamline_db::folders::{self, ALL_MEDIA, Folder};
use streamline_db::{Connection, Error, folder_entries, pending_imports};
use uuid::Uuid;

use crate::{Changed, Library, now_millis};

/// What a rename or move does when a folder there already has the name, ignoring capitals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnNameClash {
    /// Refuse with [`Error::FolderNameTaken`].
    Refuse,
    /// Merge the folder into the one that is already there: its items go to the bottom of that
    /// folder, its subfolders merge the same way or move along, and it goes. This can't be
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
        let folder = Folder {
            id: Uuid::new_v4().to_string(),
            parent_id: parent_id.map(str::to_owned),
            name: trimmed_name(name)?,
            created_at: now_millis(),
        };
        self.change(move |conn| {
            if let Some(parent_id) = &folder.parent_id {
                existing(conn, parent_id)?;
            }
            folders::create(conn, &folder)
                .map_err(|err| clash_error(conn, folder.parent_id.as_deref(), &folder.name, err))?;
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
            if folder_id == ALL_MEDIA {
                return Err(Error::AllMediaFixed);
            }
            let folder = existing(conn, &folder_id)?;
            match folders::rename(conn, &folder_id, &name) {
                Ok(_) => Changed::tree(conn, folder_id, Vec::new()),
                Err(err) if is_clash(&err) && on_clash == OnNameClash::Number => {
                    let parent_id = folder.parent_id.as_deref();
                    let numbered = free_name(conn, parent_id, &name, &mut HashSet::new())?;
                    folders::rename(conn, &folder_id, &numbered)?;
                    Changed::tree(conn, folder_id, Vec::new())
                }
                Err(err) => {
                    let clash = clash_error(conn, folder.parent_id.as_deref(), &name, err);
                    merge_on_clash(
                        conn,
                        &folder,
                        folder.parent_id.as_deref(),
                        &name,
                        clash,
                        on_clash,
                    )
                }
            }
        })
    }

    /// Moves a folder into `parent_id`, or to the top level for `None`, and returns the id of
    /// the folder that holds its items now: its own, or that of the folder it merged into. A
    /// folder can't go into itself or its own subfolders ([`Error::FolderIntoItself`]).
    pub fn move_folder(
        &self,
        folder_id: &str,
        parent_id: Option<&str>,
        on_clash: OnNameClash,
    ) -> Result<String, Error> {
        let (folder_id, parent_id) = (folder_id.to_owned(), parent_id.map(str::to_owned));
        self.change(move |conn| {
            if folder_id == ALL_MEDIA || parent_id.as_deref() == Some(ALL_MEDIA) {
                return Err(Error::AllMediaFixed);
            }
            let folder = existing(conn, &folder_id)?;
            if let Some(parent_id) = &parent_id {
                existing(conn, parent_id)?;
            }
            match folders::move_to(conn, &folder_id, parent_id.as_deref()) {
                Ok(_) => Changed::tree(conn, folder_id, Vec::new()),
                Err(err) if is_clash(&err) && on_clash == OnNameClash::Number => {
                    let parent_id = parent_id.as_deref();
                    let numbered = free_name(conn, parent_id, &folder.name, &mut HashSet::new())?;
                    folders::move_with_name(conn, &folder_id, parent_id, &numbered)?;
                    Changed::tree(conn, folder_id, Vec::new())
                }
                Err(err) => {
                    let clash = clash_error(conn, parent_id.as_deref(), &folder.name, err);
                    merge_on_clash(
                        conn,
                        &folder,
                        parent_id.as_deref(),
                        &folder.name,
                        clash,
                        on_clash,
                    )
                }
            }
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
fn clash_error(conn: &Connection, parent_id: Option<&str>, name: &str, err: Error) -> Error {
    if !matches!(err, Error::FolderNameTaken) {
        return err;
    }
    match folders::find_child(conn, parent_id, name) {
        Ok(Some(sibling)) if sibling.id == ALL_MEDIA => Error::FolderNameOfAllMedia,
        Ok(_) => err,
        Err(err) => err,
    }
}

/// Merges `folder` into the folder in `parent_id` that has `name`, when the change was refused
/// because of that clash and a merge was chosen.
fn merge_on_clash(
    conn: &Connection,
    folder: &Folder,
    parent_id: Option<&str>,
    name: &str,
    clash: Error,
    on_clash: OnNameClash,
) -> Result<Changed<String>, Error> {
    if !matches!(clash, Error::FolderNameTaken) || on_clash == OnNameClash::Refuse {
        return Err(clash);
    }
    let target = folders::find_child(conn, parent_id, name)?.ok_or(clash)?;
    if is_inside(conn, &folder.id, &target.id)? {
        return Err(Error::MergeIntoOuterFolder);
    }
    let mut lists = Vec::new();
    merge(conn, &folder.id, &target.id, &mut lists)?;
    Changed::tree(conn, target.id, lists)
}

/// Whether `folder_id` is somewhere below `outer_id`.
fn is_inside(conn: &Connection, folder_id: &str, outer_id: &str) -> Result<bool, Error> {
    let mut parent_id = existing(conn, folder_id)?.parent_id;
    while let Some(id) = parent_id {
        if id == outer_id {
            return Ok(true);
        }
        parent_id = existing(conn, &id)?.parent_id;
    }
    Ok(false)
}

/// Puts the items of `source_id` at the bottom of `target_id`, merges each subfolder into the
/// subfolder of the target with its name or moves it there, and deletes `source_id`. Imports
/// into `source_id` go on in `target_id`. Adds the lists it changed to `lists`. The two folders
/// must not be inside each other.
fn merge(
    conn: &Connection,
    source_id: &str,
    target_id: &str,
    lists: &mut Vec<String>,
) -> Result<(), Error> {
    let entry_ids: Vec<i64> = folder_entries::list(conn, source_id, 0, u32::MAX)?
        .into_iter()
        .map(|entry| entry.id)
        .collect();
    if !entry_ids.is_empty() {
        let bottom = folder_entries::count(conn, target_id)?;
        folder_entries::move_to_folder(conn, source_id, &entry_ids, target_id, bottom)?;
        lists.push(target_id.to_owned());
    }
    let subfolders: Vec<Folder> = folders::list(conn)?
        .into_iter()
        .filter(|folder| folder.parent_id.as_deref() == Some(source_id))
        .collect();
    for subfolder in subfolders {
        match folders::find_child(conn, Some(target_id), &subfolder.name)? {
            Some(twin) => merge(conn, &subfolder.id, &twin.id, lists)?,
            None => {
                folders::move_to(conn, &subfolder.id, Some(target_id))?;
            }
        }
    }
    pending_imports::follow_merge(conn, source_id, target_id)?;
    folders::delete(conn, source_id)?;
    lists.push(source_id.to_owned());
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use streamline_db::Error;
    use streamline_db::folders::{self, ALL_MEDIA, Folder};
    use streamline_db::pending_imports::{self, ImportedFolder};

    use super::NameClash;
    use super::OnNameClash::{Merge, Number, Refuse};
    use crate::testing::TestLibrary;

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
                .move_folder(&live, Some(&rock), Refuse)
                .unwrap(),
            live
        );
        assert_eq!(
            folder(&test, &live).unwrap().parent_id.as_deref(),
            Some(rock.as_str())
        );
        assert_eq!(test.library.move_folder(&live, None, Refuse).unwrap(), live);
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
            test.library.move_folder("nope", None, Refuse),
            Err(Error::FolderNotFound)
        ));
        assert!(matches!(
            test.library.move_folder(&pop, Some("nope"), Refuse),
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
            test.library.move_folder(&live, None, Refuse),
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
                    test.library.move_folder(&a, Some(target), on_clash),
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
            test.library.move_folder(ALL_MEDIA, Some(&pop), Merge),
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
            test.library.move_folder(&pop, Some(ALL_MEDIA), Merge),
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
            test.library.move_folder(&inner, None, Merge),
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
            .move_folder(&shows.old_show, None, Merge)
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
            .move_folder(&shows.old_show, None, Merge)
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
        library.move_folder(&shows.old_show, None, Refuse).unwrap();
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
        assert_eq!(test.library.move_folder(&pop, None, Merge).unwrap(), pop);
        assert_eq!(
            test.library.move_folder(&pop, Some(&rock), Merge).unwrap(),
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

        let refused = test.library.move_folder(&inner, None, Merge);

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
        let moved = test.library.move_folder(&live, None, Number).unwrap();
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
            test.library.move_folder(&pop, None, Merge),
            Err(Error::WriterFull)
        ));
        assert!(matches!(
            test.library.delete_folder(&pop),
            Err(Error::WriterFull)
        ));
        full.release();
        assert_eq!(tree(&test), folders([(None, "Pop")]));
    }
}
