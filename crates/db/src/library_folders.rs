//! The `library_folders` table: the folders the library scans.

use rusqlite::{Connection, params};

use crate::Error;

/// Adds a folder. Adding a folder that is already there changes nothing. `added_at` is in
/// milliseconds.
pub fn add(conn: &Connection, path: &str, added_at: i64) -> Result<(), Error> {
    conn.execute(
        "INSERT INTO library_folders (path, added_at) VALUES (?1, ?2) ON CONFLICT DO NOTHING",
        params![path, added_at],
    )?;
    Ok(())
}

/// The folder paths, in the order they were added.
pub fn list(conn: &Connection) -> Result<Vec<String>, Error> {
    let mut statement = conn.prepare("SELECT path FROM library_folders ORDER BY rowid")?;
    let paths = statement
        .query_map([], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    Ok(paths)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_db;

    #[test]
    fn list_returns_the_folders_in_the_order_they_were_added() {
        let (_dir, conn) = test_db();

        add(&conn, "/music/b", 1).unwrap();
        add(&conn, "/music/a", 2).unwrap();

        assert_eq!(list(&conn).unwrap(), ["/music/b", "/music/a"]);
    }

    #[test]
    fn adding_a_folder_twice_keeps_one() {
        let (_dir, conn) = test_db();

        add(&conn, "/music", 1).unwrap();
        add(&conn, "/music", 2).unwrap();

        assert_eq!(list(&conn).unwrap(), ["/music"]);
    }
}
