//! The `module_instances` table: the module windows of each layout.

use rusqlite::{Connection, OptionalExtension, Row, named_params};
use serde::{Deserialize, Serialize};
use specta::Type;
use specta_typescript::Number;

use crate::Error;

/// A module window in a layout. The layout is the key it is listed and replaced by. Positions
/// and sizes are in pixels. It is also the shape the webview and layout exports use.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ModuleInstance {
    pub id: String,
    pub module_id: String,
    /// The title the user or an imported layout gave the window, or the letter of a deck. The
    /// window shows it after the name of its module, in the language of the app. Empty when it
    /// has none: the window then shows that name only.
    pub title: String,
    #[specta(type = Number)]
    pub x: f64,
    #[specta(type = Number)]
    pub y: f64,
    #[specta(type = Number)]
    pub width: f64,
    #[specta(type = Number)]
    pub height: f64,
    pub z_index: i32,
    pub minimized: bool,
    pub settings_json: String,
}

/// The instances of a layout, in the order they were saved.
pub fn list(conn: &Connection, layout_id: &str) -> Result<Vec<ModuleInstance>, Error> {
    let mut statement =
        conn.prepare("SELECT * FROM module_instances WHERE layout_id = ?1 ORDER BY rowid")?;
    let instances = statement
        .query_map([layout_id], from_row)?
        .collect::<Result<_, _>>()?;
    Ok(instances)
}

/// The layout that owns the instance with this id, if any.
pub fn layout_of(conn: &Connection, instance_id: &str) -> Result<Option<String>, Error> {
    Ok(conn
        .query_row(
            "SELECT layout_id FROM module_instances WHERE id = ?1",
            [instance_id],
            |row| row.get(0),
        )
        .optional()?)
}

/// The module of an instance, in whatever layout that is.
pub fn module_of(conn: &Connection, instance_id: &str) -> Result<Option<String>, Error> {
    Ok(conn
        .query_row(
            "SELECT module_id FROM module_instances WHERE id = ?1",
            [instance_id],
            |row| row.get(0),
        )
        .optional()?)
}

/// Every instance of a module with its layout. Those of one layout come after each other, in the order
/// they were saved.
pub fn of_module(
    conn: &Connection,
    module_id: &str,
) -> Result<Vec<(String, ModuleInstance)>, Error> {
    let mut statement = conn
        .prepare("SELECT * FROM module_instances WHERE module_id = ?1 ORDER BY layout_id, rowid")?;
    let instances = statement
        .query_map([module_id], |row| {
            Ok((row.get("layout_id")?, from_row(row)?))
        })?
        .collect::<Result<_, _>>()?;
    Ok(instances)
}

/// Replaces every instance of a layout with `instances`. Run it inside a transaction, as
/// the writer does, so readers never see the layout half replaced.
pub fn replace(
    conn: &Connection,
    layout_id: &str,
    instances: &[ModuleInstance],
) -> Result<(), Error> {
    conn.execute(
        "DELETE FROM module_instances WHERE layout_id = ?1",
        [layout_id],
    )?;
    let mut insert = conn.prepare(
        "INSERT INTO module_instances
             (id, layout_id, module_id, title, x, y, width, height, z_index, minimized, settings_json)
         VALUES
             (:id, :layout_id, :module_id, :title, :x, :y, :width, :height, :z_index, :minimized,
              :settings_json)",
    )?;
    for instance in instances {
        insert.execute(named_params! {
            ":id": instance.id,
            ":layout_id": layout_id,
            ":module_id": instance.module_id,
            ":title": instance.title,
            ":x": instance.x,
            ":y": instance.y,
            ":width": instance.width,
            ":height": instance.height,
            ":z_index": instance.z_index,
            ":minimized": instance.minimized,
            ":settings_json": instance.settings_json,
        })?;
    }
    Ok(())
}

/// Takes the settings off every window of the module, in all layouts.
pub fn forget_settings(conn: &Connection, module_id: &str) -> Result<(), Error> {
    conn.execute(
        "UPDATE module_instances SET settings_json = '{}' WHERE module_id = ?1",
        [module_id],
    )?;
    Ok(())
}

fn from_row(row: &Row<'_>) -> rusqlite::Result<ModuleInstance> {
    // SQLite stores any integer, and a value outside the i32 range must not fail the read.
    let z_index: i64 = row.get("z_index")?;
    Ok(ModuleInstance {
        id: row.get("id")?,
        module_id: row.get("module_id")?,
        title: row.get("title")?,
        x: row.get("x")?,
        y: row.get("y")?,
        width: row.get("width")?,
        height: row.get("height")?,
        z_index: z_index.clamp(i32::MIN.into(), i32::MAX.into()) as i32,
        minimized: row.get("minimized")?,
        settings_json: row.get("settings_json")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layouts::{self, Layout};
    use crate::test_db;

    fn save_layout(conn: &Connection, id: &str) {
        layouts::save(
            conn,
            &Layout {
                id: id.to_string(),
                name: id.to_string(),
                is_active: false,
                created_at: 0,
                updated_at: 0,
            },
        )
        .unwrap();
    }

    fn instance(id: &str, module_id: &str) -> ModuleInstance {
        ModuleInstance {
            id: id.to_string(),
            module_id: module_id.to_string(),
            title: format!("{module_id} window"),
            x: 10.5,
            y: 20.0,
            width: 640.0,
            height: 480.0,
            z_index: 3,
            minimized: true,
            settings_json: r#"{"gain":1}"#.to_string(),
        }
    }

    #[test]
    fn the_settings_of_a_module_are_forgotten_in_every_layout_and_its_windows_stay() {
        let (_dir, conn) = test_db();
        for layout in ["main", "other"] {
            save_layout(&conn, layout);
            let instances = [
                instance(&format!("{layout}-1"), "com.alice.jingles"),
                instance(&format!("{layout}-2"), "streamline.deck"),
            ];
            replace(&conn, layout, &instances).unwrap();
        }

        forget_settings(&conn, "com.alice.jingles").unwrap();

        for layout in ["main", "other"] {
            let deck = instance(&format!("{layout}-2"), "streamline.deck");
            let forgotten = ModuleInstance {
                settings_json: "{}".to_owned(),
                ..instance(&format!("{layout}-1"), "com.alice.jingles")
            };
            assert_eq!(list(&conn, layout).unwrap(), [forgotten, deck]);
        }
    }

    #[test]
    fn replace_then_list_returns_the_instances_in_order() {
        let (_dir, conn) = test_db();
        save_layout(&conn, "main");
        let instances = [instance("deck-b", "deck"), instance("deck-a", "deck")];

        replace(&conn, "main", &instances).unwrap();

        assert_eq!(list(&conn, "main").unwrap(), instances);
    }

    #[test]
    fn replace_drops_the_old_instances_of_that_layout_only() {
        let (_dir, conn) = test_db();
        save_layout(&conn, "main");
        save_layout(&conn, "other");
        replace(&conn, "main", &[instance("deck-a", "deck")]).unwrap();
        replace(&conn, "other", &[instance("library", "library")]).unwrap();

        replace(&conn, "main", &[instance("encoder", "encoder")]).unwrap();

        assert_eq!(
            list(&conn, "main").unwrap(),
            [instance("encoder", "encoder")]
        );
        assert_eq!(
            list(&conn, "other").unwrap(),
            [instance("library", "library")]
        );
    }

    #[test]
    fn an_instance_is_found_with_its_layout_and_its_module() {
        let (_dir, conn) = test_db();
        save_layout(&conn, "main");
        replace(&conn, "main", &[instance("deck-a", "deck")]).unwrap();

        assert_eq!(layout_of(&conn, "deck-a").unwrap().as_deref(), Some("main"));
        assert_eq!(layout_of(&conn, "deck-b").unwrap(), None);
        assert_eq!(module_of(&conn, "deck-a").unwrap().as_deref(), Some("deck"));
        assert_eq!(module_of(&conn, "deck-b").unwrap(), None);
    }

    #[test]
    fn the_instances_of_a_module_come_from_every_layout() {
        let (_dir, conn) = test_db();
        for (layout_id, instance_id) in [("main", "deck-a"), ("other", "deck-b")] {
            save_layout(&conn, layout_id);
            let library = instance(&format!("library-{layout_id}"), "library");
            replace(&conn, layout_id, &[instance(instance_id, "deck"), library]).unwrap();
        }

        assert_eq!(
            of_module(&conn, "deck").unwrap(),
            [("main", "deck-a"), ("other", "deck-b")]
                .map(|(layout_id, id)| (layout_id.to_owned(), instance(id, "deck")))
        );
        assert_eq!(of_module(&conn, "encoder").unwrap(), []);
    }

    #[test]
    fn a_stored_z_index_outside_the_i32_range_reads_as_the_nearest_limit() {
        let (_dir, conn) = test_db();
        save_layout(&conn, "main");
        replace(
            &conn,
            "main",
            &[instance("high", "deck"), instance("low", "deck")],
        )
        .unwrap();
        conn.execute(
            "UPDATE module_instances SET z_index = 5000000000 WHERE id = 'high'",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE module_instances SET z_index = -5000000000 WHERE id = 'low'",
            [],
        )
        .unwrap();

        let z_indexes: Vec<i32> = list(&conn, "main")
            .unwrap()
            .into_iter()
            .map(|instance| instance.z_index)
            .collect();

        assert_eq!(z_indexes, [i32::MAX, i32::MIN]);
    }

    #[test]
    fn a_layout_without_instances_lists_none() {
        let (_dir, conn) = test_db();
        save_layout(&conn, "main");

        assert_eq!(list(&conn, "main").unwrap(), []);
    }
}
