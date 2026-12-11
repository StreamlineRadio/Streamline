//! The `layouts` table: saved window layouts. At most one is active.

use rusqlite::{Connection, OptionalExtension, Row, named_params};

use crate::Error;

/// A row of the `layouts` table. Timestamps are in milliseconds.
#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    pub id: String,
    pub name: String,
    pub is_active: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Every layout, in the order they were first saved.
pub fn list(conn: &Connection) -> Result<Vec<Layout>, Error> {
    let mut statement = conn.prepare("SELECT * FROM layouts ORDER BY rowid")?;
    let layouts = statement
        .query_map([], from_row)?
        .collect::<Result<_, _>>()?;
    Ok(layouts)
}

/// The layout with this id, if any.
pub fn get(conn: &Connection, id: &str) -> Result<Option<Layout>, Error> {
    Ok(conn
        .query_row("SELECT * FROM layouts WHERE id = ?1", [id], from_row)
        .optional()?)
}

/// Inserts or updates a layout. An update keeps the stored `created_at`. Saving an active
/// layout makes every other layout inactive. Run it inside a transaction, as the writer
/// does, so both steps land together.
pub fn save(conn: &Connection, layout: &Layout) -> Result<(), Error> {
    if layout.is_active {
        conn.execute(
            "UPDATE layouts SET is_active = 0 WHERE is_active = 1 AND id != ?1",
            [&layout.id],
        )?;
    }
    conn.execute(
        "INSERT INTO layouts (id, name, is_active, created_at, updated_at)
         VALUES (:id, :name, :is_active, :created_at, :updated_at)
         ON CONFLICT (id) DO UPDATE SET
             name = excluded.name,
             is_active = excluded.is_active,
             updated_at = excluded.updated_at",
        named_params! {
            ":id": layout.id,
            ":name": layout.name,
            ":is_active": layout.is_active,
            ":created_at": layout.created_at,
            ":updated_at": layout.updated_at,
        },
    )?;
    Ok(())
}

fn from_row(row: &Row<'_>) -> rusqlite::Result<Layout> {
    Ok(Layout {
        id: row.get("id")?,
        name: row.get("name")?,
        is_active: row.get("is_active")?,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_db;

    fn layout(id: &str, is_active: bool) -> Layout {
        Layout {
            id: id.to_string(),
            name: format!("Layout {id}"),
            is_active,
            created_at: 1,
            updated_at: 2,
        }
    }

    #[test]
    fn save_then_get_returns_the_layout() {
        let (_dir, conn) = test_db();
        let main = layout("main", true);

        save(&conn, &main).unwrap();

        assert_eq!(get(&conn, "main").unwrap(), Some(main));
        assert_eq!(get(&conn, "other").unwrap(), None);
    }

    #[test]
    fn list_returns_the_layouts_in_the_order_they_were_created() {
        let (_dir, conn) = test_db();
        save(&conn, &layout("b", false)).unwrap();
        save(&conn, &layout("a", false)).unwrap();

        let ids: Vec<String> = list(&conn).unwrap().into_iter().map(|l| l.id).collect();

        assert_eq!(ids, ["b", "a"]);
    }

    #[test]
    fn saving_an_existing_layout_updates_it_but_keeps_created_at() {
        let (_dir, conn) = test_db();
        save(&conn, &layout("main", false)).unwrap();

        let renamed = Layout {
            name: "Evening".to_string(),
            is_active: true,
            created_at: 99,
            updated_at: 5,
            ..layout("main", false)
        };
        save(&conn, &renamed).unwrap();

        let stored = get(&conn, "main").unwrap().unwrap();
        assert_eq!(stored.name, "Evening");
        assert!(stored.is_active);
        assert_eq!((stored.created_at, stored.updated_at), (1, 5));
    }

    #[test]
    fn saving_an_active_layout_deactivates_the_others() {
        let (_dir, conn) = test_db();
        save(&conn, &layout("first", true)).unwrap();

        save(&conn, &layout("second", true)).unwrap();

        assert!(!get(&conn, "first").unwrap().unwrap().is_active);
        assert!(get(&conn, "second").unwrap().unwrap().is_active);
    }
}
