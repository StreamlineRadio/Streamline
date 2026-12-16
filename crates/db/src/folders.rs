//! The `folders` table: the virtual folder tree.

use rusqlite::{Connection, OptionalExtension, Row, named_params};

use crate::Error;

/// The id of the fixed folder that holds every item in the library.
pub const ALL_MEDIA: &str = "all-media";

/// A row of the `folders` table. `created_at` is in milliseconds. A folder with no parent is
/// at the top level.
#[derive(Debug, Clone, PartialEq)]
pub struct Folder {
    pub id: String,
    pub parent_id: Option<String>,
    pub name: String,
    pub created_at: i64,
}

/// The lower-case form of a name, which sibling names are compared by. SQLite only lower-cases
/// ASCII, so this is made here.
pub fn name_key(name: &str) -> String {
    name.to_lowercase()
}

/// Inserts a folder. A name that a sibling has already, ignoring capitals, is refused with
/// [`Error::FolderNameTaken`]. [`ALL_MEDIA`] holds no folders.
pub fn create(conn: &Connection, folder: &Folder) -> Result<(), Error> {
    if folder.parent_id.as_deref() == Some(ALL_MEDIA) {
        return Err(Error::AllMediaFixed);
    }
    conn.execute(
        "INSERT INTO folders (id, parent_id, name, name_key, created_at)
         VALUES (:id, :parent_id, :name, :name_key, :created_at)",
        named_params! {
            ":id": folder.id,
            ":parent_id": folder.parent_id,
            ":name": folder.name,
            ":name_key": name_key(&folder.name),
            ":created_at": folder.created_at,
        },
    )
    .map_err(name_taken)?;
    Ok(())
}

/// Renames a folder. A name that a sibling has already, ignoring capitals, is refused with
/// [`Error::FolderNameTaken`]. [`ALL_MEDIA`] can't be renamed. Returns false when there is no
/// folder with this id.
pub fn rename(conn: &Connection, id: &str, name: &str) -> Result<bool, Error> {
    if id == ALL_MEDIA {
        return Err(Error::AllMediaFixed);
    }
    let renamed = conn
        .execute(
            "UPDATE folders SET name = ?2, name_key = ?3 WHERE id = ?1",
            rusqlite::params![id, name, name_key(name)],
        )
        .map_err(name_taken)?;
    Ok(renamed > 0)
}

/// Moves a folder to another parent, or to the top level for `None`. A name that a folder
/// there has already, ignoring capitals, is refused with [`Error::FolderNameTaken`], and a
/// folder can't go into itself or its own subfolders ([`Error::FolderIntoItself`]).
/// [`ALL_MEDIA`] can't be moved and holds no folders. Returns false when there is no folder
/// with this id.
pub fn move_to(conn: &Connection, id: &str, parent_id: Option<&str>) -> Result<bool, Error> {
    if id == ALL_MEDIA || parent_id == Some(ALL_MEDIA) {
        return Err(Error::AllMediaFixed);
    }
    if let Some(parent_id) = parent_id {
        // The new parent and the folders above it: the folder must not be one of them.
        let inside_itself: bool = conn.query_row(
            "WITH RECURSIVE ancestors (id) AS (
                 SELECT ?2
                 UNION ALL
                 SELECT folders.parent_id FROM folders JOIN ancestors ON folders.id = ancestors.id
                 WHERE folders.parent_id IS NOT NULL
             )
             SELECT EXISTS (SELECT 1 FROM ancestors WHERE id = ?1)",
            rusqlite::params![id, parent_id],
            |row| row.get(0),
        )?;
        if inside_itself {
            return Err(Error::FolderIntoItself);
        }
    }
    let moved = conn
        .execute(
            "UPDATE folders SET parent_id = ?2 WHERE id = ?1",
            rusqlite::params![id, parent_id],
        )
        .map_err(name_taken)?;
    Ok(moved > 0)
}

/// Deletes a folder with its subfolders and all their entries. The songs stay. [`ALL_MEDIA`]
/// can't be deleted. Returns false when there is no folder with this id.
pub fn delete(conn: &Connection, id: &str) -> Result<bool, Error> {
    if id == ALL_MEDIA {
        return Err(Error::AllMediaFixed);
    }
    let deleted = conn.execute("DELETE FROM folders WHERE id = ?1", [id])?;
    Ok(deleted > 0)
}

/// The folder with this id, if any.
pub fn get(conn: &Connection, id: &str) -> Result<Option<Folder>, Error> {
    Ok(conn
        .query_row("SELECT * FROM folders WHERE id = ?1", [id], from_row)
        .optional()?)
}

/// The folder in `parent_id` (the top level for `None`) whose name equals `name` ignoring
/// capitals.
pub fn find_child(
    conn: &Connection,
    parent_id: Option<&str>,
    name: &str,
) -> Result<Option<Folder>, Error> {
    Ok(conn
        .query_row(
            "SELECT * FROM folders WHERE ifnull(parent_id, '') = ifnull(?1, '') AND name_key = ?2",
            rusqlite::params![parent_id, name_key(name)],
            from_row,
        )
        .optional()?)
}

/// Every folder of the tree, which is every folder but [`ALL_MEDIA`], ordered by name.
pub fn list(conn: &Connection) -> Result<Vec<Folder>, Error> {
    let mut statement =
        conn.prepare("SELECT * FROM folders WHERE id != ?1 ORDER BY name_key, id")?;
    let folders = statement
        .query_map([ALL_MEDIA], from_row)?
        .collect::<Result<_, _>>()?;
    Ok(folders)
}

fn name_taken(err: rusqlite::Error) -> Error {
    match err {
        rusqlite::Error::SqliteFailure(failure, _)
            if failure.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE =>
        {
            Error::FolderNameTaken
        }
        err => err.into(),
    }
}

fn from_row(row: &Row<'_>) -> rusqlite::Result<Folder> {
    Ok(Folder {
        id: row.get("id")?,
        parent_id: row.get("parent_id")?,
        name: row.get("name")?,
        created_at: row.get("created_at")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_db;

    fn folder(id: &str, parent_id: Option<&str>, name: &str) -> Folder {
        Folder {
            id: id.to_string(),
            parent_id: parent_id.map(str::to_string),
            name: name.to_string(),
            created_at: 1_000,
        }
    }

    fn create_all(conn: &Connection, folders: &[Folder]) {
        for folder in folders {
            create(conn, folder).unwrap();
        }
    }

    fn ids(folders: Vec<Folder>) -> Vec<String> {
        folders.into_iter().map(|folder| folder.id).collect()
    }

    #[test]
    fn a_created_folder_is_read_back() {
        let (_dir, conn) = test_db();
        let pop = folder("pop", None, "Pop");
        let live = folder("live", Some("pop"), "Live");

        create_all(&conn, &[pop.clone(), live.clone()]);

        assert_eq!(get(&conn, "pop").unwrap(), Some(pop));
        assert_eq!(get(&conn, "live").unwrap(), Some(live));
        assert_eq!(get(&conn, "nope").unwrap(), None);
    }

    #[test]
    fn the_tree_lists_every_folder_but_all_media_ordered_by_name() {
        let (_dir, conn) = test_db();
        assert_eq!(list(&conn).unwrap(), []);

        create_all(
            &conn,
            &[folder("b", None, "B"), folder("a", Some("b"), "A")],
        );

        assert_eq!(ids(list(&conn).unwrap()), ["a", "b"]);
        assert!(get(&conn, ALL_MEDIA).unwrap().is_some());
    }

    #[test]
    fn a_name_clashes_with_a_sibling_ignoring_capitals_also_at_the_top_level() {
        let (_dir, conn) = test_db();
        create_all(
            &conn,
            &[
                folder("pop", None, "Pop"),
                folder("live", Some("pop"), "Live"),
            ],
        );

        let top = create(&conn, &folder("pop-2", None, "pOP"));
        let below = create(&conn, &folder("live-2", Some("pop"), "LIVE"));

        assert!(matches!(top, Err(Error::FolderNameTaken)));
        assert!(matches!(below, Err(Error::FolderNameTaken)));
    }

    #[test]
    fn capitals_outside_ascii_clash_too() {
        let (_dir, conn) = test_db();
        create_all(&conn, &[folder("a", None, "\u{c9}lectro")]);

        let clash = create(&conn, &folder("b", None, "\u{e9}lectro"));

        assert!(matches!(clash, Err(Error::FolderNameTaken)));
    }

    #[test]
    fn the_same_name_works_under_different_parents_and_at_another_level() {
        let (_dir, conn) = test_db();

        create_all(
            &conn,
            &[
                folder("pop", None, "Pop"),
                folder("rock", None, "Rock"),
                folder("pop-live", Some("pop"), "Live"),
                folder("rock-live", Some("rock"), "Live"),
                folder("inner-pop", Some("pop"), "Pop"),
            ],
        );
    }

    #[test]
    fn a_top_level_folder_cannot_be_called_all_media() {
        let (_dir, conn) = test_db();

        let clash = create(&conn, &folder("mine", None, "All Media"));

        assert!(matches!(clash, Err(Error::FolderNameTaken)));
    }

    #[test]
    fn a_duplicate_id_is_not_reported_as_a_taken_name() {
        let (_dir, conn) = test_db();
        create_all(&conn, &[folder("pop", None, "Pop")]);

        let duplicate = create(&conn, &folder("pop", None, "Rock"));

        assert!(matches!(duplicate, Err(Error::Sqlite(_))));
    }

    #[test]
    fn a_folder_needs_an_existing_parent() {
        let (_dir, conn) = test_db();

        let orphan = create(&conn, &folder("live", Some("nope"), "Live"));

        assert!(matches!(orphan, Err(Error::Sqlite(_))));
    }

    #[test]
    fn all_media_holds_no_folders() {
        let (_dir, conn) = test_db();

        let inside = create(&conn, &folder("mine", Some(ALL_MEDIA), "Mine"));

        assert!(matches!(inside, Err(Error::AllMediaFixed)));
        assert_eq!(list(&conn).unwrap(), []);
    }

    #[test]
    fn renaming_changes_the_name_and_may_only_change_its_capitals() {
        let (_dir, conn) = test_db();
        create_all(&conn, &[folder("pop", None, "Pop")]);

        assert!(rename(&conn, "pop", "POP").unwrap());
        assert_eq!(get(&conn, "pop").unwrap().unwrap().name, "POP");
        assert!(rename(&conn, "pop", "Rock").unwrap());
        assert_eq!(get(&conn, "pop").unwrap().unwrap().name, "Rock");
        assert!(!rename(&conn, "nope", "Rock").unwrap());
    }

    #[test]
    fn renaming_to_a_name_a_sibling_has_is_refused_and_changes_nothing() {
        let (_dir, conn) = test_db();
        create_all(
            &conn,
            &[folder("pop", None, "Pop"), folder("rock", None, "Rock")],
        );

        let clash = rename(&conn, "rock", "pop");

        assert!(matches!(clash, Err(Error::FolderNameTaken)));
        assert_eq!(get(&conn, "rock").unwrap().unwrap().name, "Rock");
    }

    #[test]
    fn all_media_cannot_be_renamed_moved_or_deleted() {
        let (_dir, conn) = test_db();
        create_all(&conn, &[folder("pop", None, "Pop")]);
        let before = get(&conn, ALL_MEDIA).unwrap();

        assert!(matches!(
            rename(&conn, ALL_MEDIA, "Everything"),
            Err(Error::AllMediaFixed)
        ));
        assert!(matches!(
            move_to(&conn, ALL_MEDIA, Some("pop")),
            Err(Error::AllMediaFixed)
        ));
        assert!(matches!(
            delete(&conn, ALL_MEDIA),
            Err(Error::AllMediaFixed)
        ));
        assert_eq!(get(&conn, ALL_MEDIA).unwrap(), before);
    }

    #[test]
    fn a_folder_moves_to_another_parent_and_to_the_top_level() {
        let (_dir, conn) = test_db();
        create_all(
            &conn,
            &[
                folder("pop", None, "Pop"),
                folder("rock", None, "Rock"),
                folder("live", Some("pop"), "Live"),
            ],
        );

        assert!(move_to(&conn, "live", Some("rock")).unwrap());
        assert_eq!(
            get(&conn, "live").unwrap().unwrap().parent_id.as_deref(),
            Some("rock")
        );
        assert!(move_to(&conn, "live", None).unwrap());
        assert_eq!(get(&conn, "live").unwrap().unwrap().parent_id, None);
        assert!(!move_to(&conn, "nope", None).unwrap());
    }

    #[test]
    fn moving_to_a_place_with_the_same_name_is_refused_and_changes_nothing() {
        let (_dir, conn) = test_db();
        create_all(
            &conn,
            &[
                folder("pop", None, "Pop"),
                folder("live", None, "Live"),
                folder("pop-live", Some("pop"), "live"),
            ],
        );

        let clash = move_to(&conn, "pop-live", None);

        assert!(matches!(clash, Err(Error::FolderNameTaken)));
        assert_eq!(
            get(&conn, "pop-live")
                .unwrap()
                .unwrap()
                .parent_id
                .as_deref(),
            Some("pop")
        );
    }

    #[test]
    fn a_folder_cannot_go_into_itself_or_its_own_subfolders() {
        let (_dir, conn) = test_db();
        create_all(
            &conn,
            &[
                folder("a", None, "A"),
                folder("b", Some("a"), "B"),
                folder("c", Some("b"), "C"),
            ],
        );

        for target in ["a", "b", "c"] {
            assert!(
                matches!(
                    move_to(&conn, "a", Some(target)),
                    Err(Error::FolderIntoItself)
                ),
                "a into {target}"
            );
        }
        assert!(matches!(
            move_to(&conn, "b", Some("c")),
            Err(Error::FolderIntoItself)
        ));
        assert_eq!(get(&conn, "a").unwrap().unwrap().parent_id, None);
        assert!(move_to(&conn, "c", Some("a")).unwrap());
    }

    #[test]
    fn find_child_ignores_capitals_and_looks_in_one_parent() {
        let (_dir, conn) = test_db();
        create_all(
            &conn,
            &[
                folder("pop", None, "Pop"),
                folder("live", Some("pop"), "Live"),
            ],
        );

        assert_eq!(find_child(&conn, None, "POP").unwrap().unwrap().id, "pop");
        assert_eq!(
            find_child(&conn, Some("pop"), "live").unwrap().unwrap().id,
            "live"
        );
        assert_eq!(find_child(&conn, None, "live").unwrap(), None);
        assert_eq!(find_child(&conn, Some("pop"), "pop").unwrap(), None);
        assert_eq!(
            find_child(&conn, None, "all media").unwrap().unwrap().id,
            ALL_MEDIA
        );
    }

    #[test]
    fn deleting_a_folder_removes_a_deep_subtree() {
        let (_dir, conn) = test_db();
        create_all(
            &conn,
            &[folder("keep", None, "Keep"), folder("d0", None, "d0")],
        );
        for depth in 1..=500 {
            let parent = format!("d{}", depth - 1);
            create(
                &conn,
                &folder(&format!("d{depth}"), Some(&parent), &format!("d{depth}")),
            )
            .unwrap();
        }

        assert!(delete(&conn, "d0").unwrap());

        assert_eq!(ids(list(&conn).unwrap()), ["keep"]);
        assert!(!delete(&conn, "d0").unwrap());
    }
}
