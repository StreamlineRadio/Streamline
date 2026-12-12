//! The `module_instances` table: the module windows of each layout.

use rusqlite::{Connection, Row, named_params};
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

fn from_row(row: &Row<'_>) -> rusqlite::Result<ModuleInstance> {
    Ok(ModuleInstance {
        id: row.get("id")?,
        module_id: row.get("module_id")?,
        title: row.get("title")?,
        x: row.get("x")?,
        y: row.get("y")?,
        width: row.get("width")?,
        height: row.get("height")?,
        z_index: row.get("z_index")?,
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
    fn a_layout_without_instances_lists_none() {
        let (_dir, conn) = test_db();
        save_layout(&conn, "main");

        assert_eq!(list(&conn, "main").unwrap(), []);
    }
}
