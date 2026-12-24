//! The `folders` table: the virtual folder tree.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::iter::Peekable;
use std::str::Chars;

use icu_normalizer::properties::CanonicalCombiningClassMapBorrowed;
use icu_normalizer::{ComposingNormalizerBorrowed, DecomposingNormalizerBorrowed};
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

/// The form of a name that sibling names are compared by: composed (NFC), so that a name typed
/// on one system and the same name read from a disk that stores it decomposed clash, and then
/// lower-cased. SQLite only lower-cases ASCII, so this is made here.
pub fn name_key(name: &str) -> String {
    ComposingNormalizerBorrowed::new_nfc()
        .normalize(name)
        .to_lowercase()
}

/// Inserts a folder. A name that a sibling has already, ignoring capitals, is refused with
/// [`Error::FolderNameTaken`]. [`ALL_MEDIA`] holds no folders.
pub fn create(conn: &Connection, folder: &Folder) -> Result<(), Error> {
    if folder.parent_id.as_deref() == Some(ALL_MEDIA) {
        return Err(Error::AllMediaFixed);
    }
    conn.execute(
        &format!(
            "INSERT INTO folders (id, parent_id, name, name_key, created_at, position)
             VALUES (:id, :parent_id, :name, :name_key, :created_at, {AFTER_LAST})"
        ),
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

/// Moves a folder to another parent, or to the top level for `None`, where it goes to the bottom;
/// within its own parent it keeps its place. A name that a folder there has already, ignoring
/// capitals, is refused with [`Error::FolderNameTaken`], and a folder can't go into itself or its
/// own subfolders ([`Error::FolderIntoItself`]). [`ALL_MEDIA`] can't be moved and holds no
/// folders. Returns false when there is no folder with this id.
pub fn move_to(conn: &Connection, id: &str, parent_id: Option<&str>) -> Result<bool, Error> {
    refuse_into_itself(conn, id, parent_id)?;
    let moved = conn
        .execute(
            &format!(
                "UPDATE folders SET parent_id = :parent_id, position = {KEEP_OR_AFTER_LAST}
                 WHERE id = :id"
            ),
            named_params! { ":id": id, ":parent_id": parent_id },
        )
        .map_err(name_taken)?;
    Ok(moved > 0)
}

/// Moves a folder as [`move_to`] does, and gives it `name` in the same change, so the name only
/// has to be free in the new parent.
pub fn move_with_name(
    conn: &Connection,
    id: &str,
    parent_id: Option<&str>,
    name: &str,
) -> Result<bool, Error> {
    refuse_into_itself(conn, id, parent_id)?;
    let moved = conn
        .execute(
            &format!(
                "UPDATE folders SET parent_id = :parent_id, name = :name, name_key = :name_key,
                     position = {KEEP_OR_AFTER_LAST}
                 WHERE id = :id"
            ),
            named_params! {
                ":id": id,
                ":parent_id": parent_id,
                ":name": name,
                ":name_key": name_key(name),
            },
        )
        .map_err(name_taken)?;
    Ok(moved > 0)
}

fn refuse_into_itself(conn: &Connection, id: &str, parent_id: Option<&str>) -> Result<(), Error> {
    if id == ALL_MEDIA || parent_id == Some(ALL_MEDIA) {
        return Err(Error::AllMediaFixed);
    }
    let Some(parent_id) = parent_id else {
        return Ok(());
    };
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
    Ok(())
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

/// The position that goes after the last folder of the level `:parent_id`.
const AFTER_LAST: &str = "(SELECT ifnull(max(siblings.position) + 1, 0) FROM folders AS siblings
     WHERE ifnull(siblings.parent_id, '') = ifnull(:parent_id, '') AND siblings.id != 'all-media')";

/// The position a folder has after it moves to `:parent_id`: the same within its own parent, else
/// after the last folder there.
const KEEP_OR_AFTER_LAST: &str = "CASE WHEN ifnull(parent_id, '') = ifnull(:parent_id, '')
     THEN position ELSE (SELECT ifnull(max(siblings.position) + 1, 0) FROM folders AS siblings
     WHERE ifnull(siblings.parent_id, '') = ifnull(:parent_id, '') AND siblings.id != 'all-media')
     END";

/// Every folder of the tree, which is every folder but [`ALL_MEDIA`], in the order of the tree:
/// each folder is followed by its subfolders, and the folders of each level come in the order the
/// user gave them. A folder with the position of another comes after it if its id is higher.
pub fn list(conn: &Connection) -> Result<Vec<Folder>, Error> {
    let mut statement =
        conn.prepare("SELECT * FROM folders WHERE id != ?1 ORDER BY position, id")?;
    let mut children: HashMap<Option<String>, Vec<Folder>> = HashMap::new();
    for folder in statement.query_map([ALL_MEDIA], from_row)? {
        let folder = folder?;
        children
            .entry(folder.parent_id.clone())
            .or_default()
            .push(folder);
    }
    // Last in, first out: a folder goes out and its subfolders come on top of what is left.
    let mut stack: Vec<Folder> = children.remove(&None).into_iter().flatten().rev().collect();
    let mut listed = Vec::new();
    while let Some(folder) = stack.pop() {
        if let Some(subfolders) = children.remove(&Some(folder.id.clone())) {
            stack.extend(subfolders.into_iter().rev());
        }
        listed.push(folder);
    }
    Ok(listed)
}

/// Moves a folder to a line of a level: into `parent_id` (the top level for `None`), above the
/// folder `before_id` there, or at the bottom for `None`. A `before_id` that is not in that level
/// means the bottom too, and the folder itself means that it stays where it is. The folders of
/// the level keep their order. A name that a folder in another parent has already is refused with
/// [`Error::FolderNameTaken`], and a folder can't go into itself or its own subfolders
/// ([`Error::FolderIntoItself`]). [`ALL_MEDIA`] can't be placed and holds no folders. Returns
/// false when there is no folder with this id.
pub fn place(
    conn: &Connection,
    id: &str,
    parent_id: Option<&str>,
    before_id: Option<&str>,
) -> Result<bool, Error> {
    place_as(conn, id, parent_id, before_id, None)
}

/// Places a folder as [`place`] does, and gives it `name` in the same change, so the name only has
/// to be free in the new parent.
pub fn place_with_name(
    conn: &Connection,
    id: &str,
    parent_id: Option<&str>,
    before_id: Option<&str>,
    name: &str,
) -> Result<bool, Error> {
    place_as(conn, id, parent_id, before_id, Some(name))
}

fn place_as(
    conn: &Connection,
    id: &str,
    parent_id: Option<&str>,
    before_id: Option<&str>,
    name: Option<&str>,
) -> Result<bool, Error> {
    refuse_into_itself(conn, id, parent_id)?;
    let Some(folder) = get(conn, id)? else {
        return Ok(false);
    };
    if name.is_some() || folder.parent_id.as_deref() != parent_id {
        match name {
            Some(name) => move_with_name(conn, id, parent_id, name)?,
            None => move_to(conn, id, parent_id)?,
        };
    }
    if before_id == Some(id) {
        return Ok(true);
    }
    let mut order = level_ids(conn, parent_id)?;
    order.retain(|sibling| sibling != id);
    let line = before_id
        .and_then(|before_id| order.iter().position(|sibling| sibling == before_id))
        .unwrap_or(order.len());
    order.insert(line, id.to_owned());
    write_order(conn, &order)?;
    Ok(true)
}

/// Puts a folder below the last of the folders `above` that its level still has, or at the top of
/// the level when it has none of them. The other folders keep their order.
pub fn place_below(conn: &Connection, id: &str, above: &[String]) -> Result<(), Error> {
    let Some(folder) = get(conn, id)? else {
        return Ok(());
    };
    let mut order = level_ids(conn, folder.parent_id.as_deref())?;
    order.retain(|sibling| sibling != id);
    let line = above
        .iter()
        .rev()
        .find_map(|above_id| order.iter().position(|sibling| sibling == above_id))
        .map_or(0, |index| index + 1);
    order.insert(line, id.to_owned());
    write_order(conn, &order)
}

/// The folders directly in `parent_id` (the top level for `None`) in the order the tree lists
/// them, without [`ALL_MEDIA`].
pub fn level_ids(conn: &Connection, parent_id: Option<&str>) -> Result<Vec<String>, Error> {
    Ok(conn
        .prepare(
            "SELECT id FROM folders
             WHERE ifnull(parent_id, '') = ifnull(?1, '') AND id != 'all-media'
             ORDER BY position, id",
        )?
        .query_map([parent_id], |row| row.get(0))?
        .collect::<Result<_, _>>()?)
}

/// Gives the folders the positions 0, 1, 2 and on, in this order.
fn write_order(conn: &Connection, order: &[String]) -> Result<(), Error> {
    let mut statement =
        conn.prepare("UPDATE folders SET position = ?2 WHERE id = ?1 AND position != ?2")?;
    for (position, id) in order.iter().enumerate() {
        statement.execute(rusqlite::params![id, position as i64])?;
    }
    Ok(())
}

/// The folder ids of a level, as they were listed before and as they are after a sort.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SortedFolders {
    pub before: Vec<String>,
    pub after: Vec<String>,
}

/// Sorts the folders directly in `parent_id` (the top level for `None`) in [`NameSortKey`] order,
/// and returns the order before and after. Folders deeper in the tree keep their order.
pub fn sort_by_name(conn: &Connection, parent_id: Option<&str>) -> Result<SortedFolders, Error> {
    let before = level_ids(conn, parent_id)?;
    let mut keyed: Vec<(NameSortKey, String)> = conn
        .prepare(
            "SELECT name, id FROM folders
             WHERE ifnull(parent_id, '') = ifnull(?1, '') AND id != 'all-media'",
        )?
        .query_map([parent_id], |row| {
            Ok((NameSortKey::new(&row.get::<_, String>(0)?), row.get(1)?))
        })?
        .collect::<Result<_, _>>()?;
    keyed.sort();
    let after: Vec<String> = keyed.into_iter().map(|(_, id)| id).collect();
    write_order(conn, &after)?;
    Ok(SortedFolders { before, after })
}

/// Puts the folders of a level back in the order `before`, if they are still in the order `sorted`
/// that a sort left them in. Returns false and changes nothing once the level changed.
pub fn restore_order(
    conn: &Connection,
    parent_id: Option<&str>,
    sorted: &[String],
    before: &[String],
) -> Result<bool, Error> {
    if level_ids(conn, parent_id)? != sorted {
        return Ok(false);
    }
    write_order(conn, before)?;
    Ok(true)
}

/// The order names are listed in: folder names, and the text fields "Sort all" sorts by. It
/// ignores capitals, takes the numbers in a name by value, so "Hour 2" comes before "Hour 10",
/// and puts an accented letter with its base letter, just after it: "Electro", "Électro",
/// "Zouk". A letter that has no accent mark to drop sorts as the letters it is written as,
/// just after them too: ø as o, ł as l, đ as d, ı as i, ß as ss, æ as ae, œ as oe and þ as th.
/// This is the only place that order is made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NameSortKey {
    /// The name without its accents, in lower case, with the letters above written out.
    base: String,
    /// [`name_key`]: breaks a tie between names that only differ in their accents.
    key: String,
}

impl NameSortKey {
    pub fn new(name: &str) -> Self {
        let combining_classes = CanonicalCombiningClassMapBorrowed::new();
        let without_accents: String = DecomposingNormalizerBorrowed::new_nfd()
            .normalize(name)
            .chars()
            .filter(|character| combining_classes.get_u8(*character) == 0)
            .collect();
        // The whole string, not each letter, so a Σ that ends a word becomes ς as in name_key.
        let mut base = String::with_capacity(name.len());
        for character in without_accents.to_lowercase().chars() {
            match character {
                'ø' => base.push('o'),
                'ł' => base.push('l'),
                'đ' => base.push('d'),
                'ı' => base.push('i'),
                'ß' => base.push_str("ss"),
                'æ' => base.push_str("ae"),
                'œ' => base.push_str("oe"),
                'þ' => base.push_str("th"),
                other => base.push(other),
            }
        }
        Self {
            base,
            key: name_key(name),
        }
    }
}

impl Ord for NameSortKey {
    fn cmp(&self, other: &Self) -> Ordering {
        natural_cmp(&self.base, &other.base)
            .then_with(|| natural_cmp(&self.key, &other.key))
            .then_with(|| self.key.cmp(&other.key))
    }
}

impl PartialOrd for NameSortKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Compares text, with each run of ASCII digits taken as a number of any size.
fn natural_cmp(left: &str, right: &str) -> Ordering {
    let mut left = left.chars().peekable();
    let mut right = right.chars().peekable();
    loop {
        match (left.peek().copied(), right.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(left_char), Some(right_char))
                if left_char.is_ascii_digit() && right_char.is_ascii_digit() =>
            {
                let left_number = take_number(&mut left);
                let right_number = take_number(&mut right);
                let order = left_number
                    .len()
                    .cmp(&right_number.len())
                    .then_with(|| left_number.cmp(&right_number));
                if order != Ordering::Equal {
                    return order;
                }
            }
            (Some(left_char), Some(right_char)) => {
                if left_char != right_char {
                    return left_char.cmp(&right_char);
                }
                left.next();
                right.next();
            }
        }
    }
}

/// Takes the digits at the front, without the zeros that lead them.
fn take_number(characters: &mut Peekable<Chars<'_>>) -> String {
    let mut number = String::new();
    while let Some(digit) = characters.next_if(char::is_ascii_digit) {
        if digit != '0' || !number.is_empty() {
            number.push(digit);
        }
    }
    number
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
    fn the_tree_lists_every_folder_but_all_media() {
        let (_dir, conn) = test_db();
        assert_eq!(list(&conn).unwrap(), []);

        create_all(
            &conn,
            &[folder("b", None, "B"), folder("a", Some("b"), "A")],
        );

        assert_eq!(ids(list(&conn).unwrap()), ["b", "a"]);
        assert!(get(&conn, ALL_MEDIA).unwrap().is_some());
    }

    #[test]
    fn sorting_by_name_takes_the_numbers_in_a_name_by_value() {
        let (_dir, conn) = test_db();
        let names = [
            "Hour 10", "hour 2", "Hour", "Hour 1", "Hour 02", "Hour 100", "Hour 9", "Jingles",
            "Hour 1 b", "Hour 1 a",
        ];
        for (index, name) in names.iter().enumerate() {
            create(&conn, &folder(&format!("f{index}"), None, name)).unwrap();
        }

        sort_by_name(&conn, None).unwrap();

        let listed: Vec<String> = list(&conn)
            .unwrap()
            .into_iter()
            .map(|folder| folder.name)
            .collect();

        assert_eq!(
            listed,
            [
                "Hour", "Hour 1", "Hour 1 a", "Hour 1 b", "Hour 02", "hour 2", "Hour 9", "Hour 10",
                "Hour 100", "Jingles"
            ]
        );
    }

    #[test]
    fn an_accented_letter_sorts_with_its_base_letter_and_just_after_it() {
        let (_dir, conn) = test_db();
        let names = [
            "Zouk",
            "\u{c9}lectro",
            "Electro",
            "Eclair",
            "\u{e9}t\u{e9}",
            "Ete",
        ];
        for (index, name) in names.iter().enumerate() {
            create(&conn, &folder(&format!("f{index}"), None, name)).unwrap();
        }

        sort_by_name(&conn, None).unwrap();

        let listed: Vec<String> = list(&conn)
            .unwrap()
            .into_iter()
            .map(|folder| folder.name)
            .collect();

        assert_eq!(
            listed,
            [
                "Eclair",
                "Electro",
                "\u{c9}lectro",
                "Ete",
                "\u{e9}t\u{e9}",
                "Zouk"
            ]
        );
    }

    #[test]
    fn a_letter_without_an_accent_mark_sorts_as_the_letters_it_is_written_as() {
        let (_dir, conn) = test_db();
        let names = [
            "Sigur",
            "R\u{f8}yksopp",
            "Royksopp",
            "Rozen",
            "Royal",
            "Stra\u{df}e",
            "Strasse",
            "Strato",
            "\u{c6}on",
            "Aeon",
            "Afro",
            "Adam",
            "\u{141}odz",
            "Lodz",
            "\u{152}uvre",
            "Oeuvre",
            "\u{110}ura",
            "Dura",
            "\u{de}orn",
            "Thorn",
            "K\u{131}l\u{131}\u{e7}",
            "Kilic",
            "Kim",
            "\u{f0}orn",
            "Zulu",
        ];
        for (index, name) in names.iter().enumerate() {
            create(&conn, &folder(&format!("f{index}"), None, name)).unwrap();
        }

        sort_by_name(&conn, None).unwrap();

        let listed: Vec<String> = list(&conn)
            .unwrap()
            .into_iter()
            .map(|folder| folder.name)
            .collect();

        assert_eq!(
            listed,
            [
                "Adam",
                "Aeon",
                "\u{c6}on",
                "Afro",
                "Dura",
                "\u{110}ura",
                "Kilic",
                "K\u{131}l\u{131}\u{e7}",
                "Kim",
                "Lodz",
                "\u{141}odz",
                "Oeuvre",
                "\u{152}uvre",
                "Royal",
                "Royksopp",
                "R\u{f8}yksopp",
                "Rozen",
                "Sigur",
                "Strasse",
                "Stra\u{df}e",
                "Strato",
                "Thorn",
                "\u{de}orn",
                "Zulu",
                "\u{f0}orn",
            ]
        );
    }

    #[test]
    fn a_capital_sigma_at_the_end_of_a_word_sorts_as_the_final_sigma() {
        let (_dir, conn) = test_db();
        create(
            &conn,
            &folder("f0", None, "\u{3bf}\u{3b4}\u{3bf}\u{3c2} \u{3b2}"),
        )
        .unwrap();
        create(
            &conn,
            &folder("f1", None, "\u{39f}\u{394}\u{39f}\u{3a3} \u{391}"),
        )
        .unwrap();

        sort_by_name(&conn, None).unwrap();

        let listed: Vec<String> = list(&conn)
            .unwrap()
            .into_iter()
            .map(|folder| folder.name)
            .collect();

        assert_eq!(
            listed,
            [
                "\u{39f}\u{394}\u{39f}\u{3a3} \u{391}",
                "\u{3bf}\u{3b4}\u{3bf}\u{3c2} \u{3b2}"
            ]
        );
    }

    #[test]
    fn a_decomposed_accent_sorts_as_the_composed_one() {
        assert_eq!(
            NameSortKey::new("E\u{301}lectro").cmp(&NameSortKey::new("\u{c9}lectro")),
            Ordering::Equal
        );
        assert_eq!(
            NameSortKey::new("E\u{301}lectro").cmp(&NameSortKey::new("Electro")),
            Ordering::Greater
        );
        assert_eq!(
            NameSortKey::new("E\u{301}lectro").cmp(&NameSortKey::new("Elf")),
            Ordering::Less
        );
    }

    #[test]
    fn a_number_of_any_size_is_compared_by_value() {
        let (_dir, conn) = test_db();
        let big = "9".repeat(40);
        let bigger = format!("1{}", "0".repeat(40));
        create(&conn, &folder("big", None, &format!("Show {bigger}"))).unwrap();
        create(&conn, &folder("small", None, &format!("Show {big}"))).unwrap();
        create(&conn, &folder("none", None, "Show")).unwrap();

        sort_by_name(&conn, None).unwrap();

        assert_eq!(ids(list(&conn).unwrap()), ["none", "small", "big"]);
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
    fn a_decomposed_name_clashes_with_the_composed_one() {
        let (_dir, conn) = test_db();
        let composed = "\u{c9}lectro";
        let decomposed = "E\u{301}lectro";
        create(&conn, &folder("a", None, composed)).unwrap();
        create(&conn, &folder("b", None, "Rock")).unwrap();

        let created = create(&conn, &folder("c", None, decomposed));
        let renamed = rename(&conn, "b", &decomposed.to_lowercase());

        assert!(matches!(created, Err(Error::FolderNameTaken)));
        assert!(matches!(renamed, Err(Error::FolderNameTaken)));
        assert_eq!(
            find_child(&conn, None, decomposed).unwrap().unwrap().id,
            "a"
        );
        assert_eq!(name_key(decomposed), name_key(composed));
        assert_eq!(get(&conn, "a").unwrap().unwrap().name, composed);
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
    fn a_folder_moves_with_a_new_name_that_only_has_to_be_free_in_the_new_parent() {
        let (_dir, conn) = test_db();
        create_all(
            &conn,
            &[
                folder("pop", None, "Pop"),
                folder("live", None, "Live"),
                folder("pop-live", Some("pop"), "live"),
                folder("pop-live-1", Some("pop"), "Live (1)"),
                folder("top-live-2", None, "Live (2)"),
            ],
        );

        assert!(move_with_name(&conn, "pop-live", None, "Live (1)").unwrap());
        let moved = get(&conn, "pop-live").unwrap().unwrap();
        assert_eq!((moved.parent_id, moved.name.as_str()), (None, "Live (1)"));
        assert!(matches!(
            move_with_name(&conn, "pop-live-1", None, "live (2)"),
            Err(Error::FolderNameTaken)
        ));
        assert!(matches!(
            move_with_name(&conn, "pop", Some("pop"), "Other"),
            Err(Error::FolderIntoItself)
        ));
        assert_eq!(
            get(&conn, "pop-live-1")
                .unwrap()
                .unwrap()
                .parent_id
                .as_deref(),
            Some("pop")
        );
        assert!(!move_with_name(&conn, "nope", None, "Nope").unwrap());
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
    /// The ids of the folders in `parent_id`, in the order of the tree.
    fn level(conn: &Connection, parent_id: Option<&str>) -> Vec<String> {
        ids(list(conn)
            .unwrap()
            .into_iter()
            .filter(|folder| folder.parent_id.as_deref() == parent_id)
            .collect())
    }

    fn create_top(conn: &Connection, names: &[&str]) {
        for name in names {
            create(conn, &folder(&name.to_lowercase(), None, name)).unwrap();
        }
    }

    #[test]
    fn a_new_folder_goes_to_the_bottom_of_its_level_whatever_its_name() {
        let (_dir, conn) = test_db();

        create_top(&conn, &["Rock", "Pop", "Jazz"]);
        create_all(
            &conn,
            &[
                folder("zz", Some("pop"), "Zz"),
                folder("aa", Some("pop"), "Aa"),
            ],
        );
        create_top(&conn, &["Blues"]);

        assert_eq!(level(&conn, None), ["rock", "pop", "jazz", "blues"]);
        assert_eq!(level(&conn, Some("pop")), ["zz", "aa"]);
    }

    #[test]
    fn the_order_of_a_level_survives_closing_the_database() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("streamline.db");
        let conn = crate::open(&path).unwrap();
        create_top(&conn, &["Rock", "Pop", "Jazz"]);
        place(&conn, "jazz", None, Some("rock")).unwrap();
        drop(conn);

        let conn = crate::open(&path).unwrap();

        assert_eq!(level(&conn, None), ["jazz", "rock", "pop"]);
    }

    #[test]
    fn a_folder_placed_at_a_line_lands_there_and_the_others_keep_their_order() {
        let (_dir, conn) = test_db();
        create_top(&conn, &["A", "B", "C", "D", "E"]);

        assert!(place(&conn, "d", None, Some("b")).unwrap());
        assert_eq!(level(&conn, None), ["a", "d", "b", "c", "e"]);
        assert!(place(&conn, "a", None, Some("e")).unwrap());
        assert_eq!(level(&conn, None), ["d", "b", "c", "a", "e"]);
        assert!(place(&conn, "d", None, None).unwrap());
        assert_eq!(level(&conn, None), ["b", "c", "a", "e", "d"]);
        assert!(place(&conn, "d", None, Some("b")).unwrap());
        assert_eq!(level(&conn, None), ["d", "b", "c", "a", "e"]);
        assert!(!place(&conn, "nope", None, None).unwrap());
    }

    #[test]
    fn a_folder_placed_above_itself_or_above_the_one_after_it_stays_where_it_is() {
        let (_dir, conn) = test_db();
        create_top(&conn, &["A", "B", "C"]);

        assert!(place(&conn, "b", None, Some("b")).unwrap());
        assert!(place(&conn, "b", None, Some("c")).unwrap());

        assert_eq!(level(&conn, None), ["a", "b", "c"]);
    }

    #[test]
    fn a_folder_placed_in_another_parent_lands_at_the_line_there() {
        let (_dir, conn) = test_db();
        create_top(&conn, &["Pop", "Rock", "Jazz"]);
        create_all(
            &conn,
            &[
                folder("p1", Some("pop"), "P1"),
                folder("p2", Some("pop"), "P2"),
            ],
        );

        assert!(place(&conn, "jazz", Some("pop"), Some("p2")).unwrap());
        assert!(place(&conn, "rock", Some("pop"), None).unwrap());

        assert_eq!(level(&conn, Some("pop")), ["p1", "jazz", "p2", "rock"]);
        assert_eq!(level(&conn, None), ["pop"]);
        assert!(place(&conn, "p1", None, Some("pop")).unwrap());
        assert_eq!(level(&conn, None), ["p1", "pop"]);
    }

    #[test]
    fn a_line_at_a_folder_of_another_level_means_the_bottom() {
        let (_dir, conn) = test_db();
        create_top(&conn, &["Pop", "Rock", "Jazz"]);
        create_all(&conn, &[folder("p1", Some("pop"), "P1")]);

        place(&conn, "pop", None, Some("p1")).unwrap();
        assert_eq!(level(&conn, None), ["rock", "jazz", "pop"]);
        place(&conn, "rock", None, Some("gone")).unwrap();
        assert_eq!(level(&conn, None), ["jazz", "pop", "rock"]);
        place(&conn, "jazz", None, Some(ALL_MEDIA)).unwrap();
        assert_eq!(level(&conn, None), ["pop", "rock", "jazz"]);
    }

    #[test]
    fn a_folder_placed_with_a_name_a_folder_there_has_is_refused_and_nothing_moves() {
        let (_dir, conn) = test_db();
        create_top(&conn, &["Pop", "Live", "Rock"]);
        create_all(&conn, &[folder("pop-live", Some("pop"), "live")]);

        let clash = place(&conn, "pop-live", None, Some("rock"));

        assert!(matches!(clash, Err(Error::FolderNameTaken)));
        assert_eq!(level(&conn, None), ["pop", "live", "rock"]);
        assert_eq!(level(&conn, Some("pop")), ["pop-live"]);
        assert!(place_with_name(&conn, "pop-live", None, Some("rock"), "Live (1)").unwrap());
        assert_eq!(level(&conn, None), ["pop", "live", "pop-live", "rock"]);
        assert_eq!(get(&conn, "pop-live").unwrap().unwrap().name, "Live (1)");
    }

    #[test]
    fn a_folder_cannot_be_placed_in_itself_or_its_own_subfolders_and_all_media_is_fixed() {
        let (_dir, conn) = test_db();
        create_all(
            &conn,
            &[
                folder("a", None, "A"),
                folder("b", Some("a"), "B"),
                folder("c", Some("b"), "C"),
                folder("x", None, "X"),
            ],
        );

        for parent in ["a", "b", "c"] {
            assert!(
                matches!(
                    place(&conn, "a", Some(parent), None),
                    Err(Error::FolderIntoItself)
                ),
                "a into {parent}"
            );
        }
        assert!(matches!(
            place(&conn, "x", Some(ALL_MEDIA), None),
            Err(Error::AllMediaFixed)
        ));
        assert!(matches!(
            place(&conn, ALL_MEDIA, None, Some("x")),
            Err(Error::AllMediaFixed)
        ));
        assert_eq!(level(&conn, None), ["a", "x"]);
        assert_eq!(level(&conn, Some("a")), ["b"]);
    }

    #[test]
    fn moving_to_another_parent_goes_to_the_bottom_and_moving_within_one_keeps_the_place() {
        let (_dir, conn) = test_db();
        create_top(&conn, &["Pop", "Rock"]);
        create_all(
            &conn,
            &[
                folder("z", Some("pop"), "Z"),
                folder("a", Some("pop"), "A"),
                folder("r", Some("rock"), "R"),
            ],
        );

        assert!(move_to(&conn, "r", Some("pop")).unwrap());
        assert!(move_to(&conn, "z", Some("pop")).unwrap());
        assert!(move_with_name(&conn, "a", Some("pop"), "A2").unwrap());
        assert!(move_to(&conn, "pop", None).unwrap());

        assert_eq!(level(&conn, Some("pop")), ["z", "a", "r"]);
        assert_eq!(level(&conn, None), ["pop", "rock"]);
        assert!(move_to(&conn, "a", None).unwrap());
        assert_eq!(level(&conn, None), ["pop", "rock", "a"]);
    }

    #[test]
    fn sorting_a_level_by_name_orders_only_that_level_and_returns_the_order_before_and_after() {
        let (_dir, conn) = test_db();
        create_top(&conn, &["Hour 10", "hour 2", "Zouk", "Electro"]);
        create_all(
            &conn,
            &[
                folder("sb", Some("zouk"), "B"),
                folder("sa", Some("zouk"), "A"),
            ],
        );

        let sorted = sort_by_name(&conn, None).unwrap();

        assert_eq!(sorted.before, ["hour 10", "hour 2", "zouk", "electro"]);
        assert_eq!(sorted.after, ["electro", "hour 2", "hour 10", "zouk"]);
        assert_eq!(level(&conn, None), sorted.after);
        assert_eq!(level(&conn, Some("zouk")), ["sb", "sa"]);
        let sorted = sort_by_name(&conn, Some("zouk")).unwrap();
        assert_eq!(sorted.after, ["sa", "sb"]);
        assert_eq!(level(&conn, None), ["electro", "hour 2", "hour 10", "zouk"]);
    }

    #[test]
    fn a_sorted_level_goes_back_while_it_has_not_changed_since() {
        let (_dir, conn) = test_db();
        create_top(&conn, &["C", "A", "B"]);
        let sorted = sort_by_name(&conn, None).unwrap();

        assert!(restore_order(&conn, None, &sorted.after, &sorted.before).unwrap());

        assert_eq!(level(&conn, None), ["c", "a", "b"]);
        let sorted = sort_by_name(&conn, None).unwrap();
        place(&conn, "c", None, Some("a")).unwrap();
        assert!(!restore_order(&conn, None, &sorted.after, &sorted.before).unwrap());
        assert_eq!(level(&conn, None), ["c", "a", "b"]);
    }

    #[test]
    fn the_tree_lists_each_folder_with_its_subfolders_below_it_in_the_order_of_each_level() {
        let (_dir, conn) = test_db();
        create_top(&conn, &["Rock", "Pop", "Jazz"]);
        create_all(
            &conn,
            &[
                folder("p2", Some("pop"), "P2"),
                folder("p1", Some("pop"), "P1"),
                folder("p2x", Some("p2"), "P2x"),
            ],
        );
        place(&conn, "jazz", None, Some("rock")).unwrap();

        assert_eq!(
            ids(list(&conn).unwrap()),
            ["jazz", "rock", "pop", "p2", "p2x", "p1"]
        );
    }

    #[test]
    fn folders_with_the_same_position_are_listed_by_id() {
        let (_dir, conn) = test_db();
        create_top(&conn, &["B", "A"]);
        conn.execute("UPDATE folders SET position = 0", []).unwrap();

        assert_eq!(level(&conn, None), ["a", "b"]);
    }
}
