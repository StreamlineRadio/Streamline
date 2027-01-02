//! The `graph_nodes`, `graph_edges` and `graph_manual_ports` tables: the routing of each layout.
//! The nodes are texts here. What they mean is up to the host.

use rusqlite::types::{FromSql, FromSqlError, FromSqlResult, ToSql, ToSqlOutput, ValueRef};
use rusqlite::{Connection, Row, params};
use serde::{Deserialize, Serialize};
use specta::Type;

use crate::Error;

/// The rows of one layout, each list in the order it was saved in.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Routing {
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    pub manual_ports: Vec<Port>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub id: String,
    pub kind: String,
    /// A JSON object.
    pub params: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Port {
    pub node: String,
    pub port: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Edge {
    pub from: Port,
    pub to: Port,
    pub origin: Origin,
    pub target_kind: TargetKind,
}

/// Who made a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum Origin {
    /// The app, which makes its own ones again at every change of the layout.
    Auto,
    /// The user. It stays until the user takes it away.
    Manual,
}

/// What a connection goes into.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum TargetKind {
    /// The node does something with the sound.
    Input,
    /// The node only listens.
    Sidechain,
}

impl ToSql for Origin {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(match self {
            Origin::Auto => "auto",
            Origin::Manual => "manual",
        }
        .into())
    }
}

impl FromSql for Origin {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        match value.as_str()? {
            "auto" => Ok(Origin::Auto),
            "manual" => Ok(Origin::Manual),
            _ => Err(FromSqlError::InvalidType),
        }
    }
}

impl ToSql for TargetKind {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(match self {
            TargetKind::Input => "input",
            TargetKind::Sidechain => "sidechain",
        }
        .into())
    }
}

impl FromSql for TargetKind {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        match value.as_str()? {
            "input" => Ok(TargetKind::Input),
            "sidechain" => Ok(TargetKind::Sidechain),
            _ => Err(FromSqlError::InvalidType),
        }
    }
}

/// The routing of a layout. It is empty for a layout that was saved before there was one.
pub fn get(conn: &Connection, layout_id: &str) -> Result<Routing, Error> {
    fn rows<T>(
        conn: &Connection,
        table: &str,
        layout_id: &str,
        from_row: fn(&Row<'_>) -> rusqlite::Result<T>,
    ) -> rusqlite::Result<Vec<T>> {
        conn.prepare(&format!(
            "SELECT * FROM {table} WHERE layout_id = ?1 ORDER BY rowid"
        ))?
        .query_map([layout_id], from_row)?
        .collect()
    }
    Ok(Routing {
        nodes: rows(conn, "graph_nodes", layout_id, |row| {
            Ok(Node {
                id: row.get("id")?,
                kind: row.get("kind")?,
                params: row.get("params")?,
            })
        })?,
        edges: rows(conn, "graph_edges", layout_id, |row| {
            Ok(Edge {
                from: Port {
                    node: row.get("from_node")?,
                    port: row.get("from_port")?,
                },
                to: Port {
                    node: row.get("to_node")?,
                    port: row.get("to_port")?,
                },
                origin: row.get("origin")?,
                target_kind: row.get("target_kind")?,
            })
        })?,
        manual_ports: rows(conn, "graph_manual_ports", layout_id, |row| {
            Ok(Port {
                node: row.get("node")?,
                port: row.get("port")?,
            })
        })?,
    })
}

/// Replaces the routing of a layout. Run it inside a transaction, as the writer does, so readers
/// never see it half replaced.
pub fn replace(conn: &Connection, layout_id: &str, routing: &Routing) -> Result<(), Error> {
    for table in ["graph_nodes", "graph_edges", "graph_manual_ports"] {
        conn.execute(
            &format!("DELETE FROM {table} WHERE layout_id = ?1"),
            [layout_id],
        )?;
    }
    for node in &routing.nodes {
        conn.prepare_cached(
            "INSERT INTO graph_nodes (layout_id, id, kind, params) VALUES (?1, ?2, ?3, ?4)",
        )?
        .execute(params![layout_id, node.id, node.kind, node.params])?;
    }
    for edge in &routing.edges {
        conn.prepare_cached(
            "INSERT INTO graph_edges
                 (layout_id, from_node, from_port, to_node, to_port, origin, target_kind)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?
        .execute(params![
            layout_id,
            edge.from.node,
            edge.from.port,
            edge.to.node,
            edge.to.port,
            edge.origin,
            edge.target_kind,
        ])?;
    }
    for port in &routing.manual_ports {
        conn.prepare_cached(
            "INSERT INTO graph_manual_ports (layout_id, node, port) VALUES (?1, ?2, ?3)",
        )?
        .execute(params![layout_id, port.node, port.port])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layouts::{self, Layout};
    use crate::module_instances;
    use crate::test_db;

    fn save_layout(conn: &Connection, id: &str) {
        let layout = Layout {
            id: id.to_owned(),
            name: id.to_owned(),
            is_active: false,
            created_at: 0,
            updated_at: 0,
        };
        layouts::save(conn, &layout).unwrap();
    }

    fn port(node: &str, port: &str) -> Port {
        Port {
            node: node.to_owned(),
            port: port.to_owned(),
        }
    }

    /// A deck through a gain into a ducker that listens to a microphone.
    fn routing() -> Routing {
        let edge = |from: &str, to: Port, origin, target_kind| Edge {
            from: port(from, "out"),
            to,
            origin,
            target_kind,
        };
        Routing {
            nodes: vec![
                Node {
                    id: "node:quiet".to_owned(),
                    kind: "gain".to_owned(),
                    params: r#"{"gainDb":-6.0}"#.to_owned(),
                },
                Node {
                    id: "bus:cue".to_owned(),
                    kind: "bus".to_owned(),
                    params: "{}".to_owned(),
                },
            ],
            edges: vec![
                edge(
                    "node:quiet",
                    port("node:duck", "in"),
                    Origin::Auto,
                    TargetKind::Input,
                ),
                edge(
                    "com.alice.mic",
                    port("node:duck", "sidechain"),
                    Origin::Manual,
                    TargetKind::Sidechain,
                ),
            ],
            manual_ports: vec![port("com.alice.mic", "out"), port("deck-a", "out")],
        }
    }

    #[test]
    fn a_routing_reads_back_as_it_was_saved_in_the_same_order() {
        let (_dir, conn) = test_db();
        save_layout(&conn, "main");

        replace(&conn, "main", &routing()).unwrap();

        assert_eq!(get(&conn, "main").unwrap(), routing());
    }

    #[test]
    fn a_layout_from_before_has_an_empty_one() {
        let (_dir, conn) = test_db();
        save_layout(&conn, "main");

        assert_eq!(get(&conn, "main").unwrap(), Routing::default());
    }

    #[test]
    fn a_new_routing_replaces_all_of_the_old_one_and_leaves_the_other_layouts_alone() {
        let (_dir, conn) = test_db();
        for id in ["main", "other"] {
            save_layout(&conn, id);
            replace(&conn, id, &routing()).unwrap();
        }
        let next = Routing {
            manual_ports: vec![port("deck-b", "out")],
            ..Routing::default()
        };

        replace(&conn, "main", &next).unwrap();

        assert_eq!(get(&conn, "main").unwrap(), next);
        assert_eq!(get(&conn, "other").unwrap(), routing());
    }

    #[test]
    fn it_goes_with_its_layout_and_stays_when_the_windows_are_saved_again() {
        let (_dir, conn) = test_db();
        save_layout(&conn, "main");
        replace(&conn, "main", &routing()).unwrap();

        module_instances::replace(&conn, "main", &[]).unwrap();
        assert_eq!(get(&conn, "main").unwrap(), routing());

        conn.execute("DELETE FROM layouts WHERE id = 'main'", [])
            .unwrap();
        assert_eq!(get(&conn, "main").unwrap(), Routing::default());
    }

    #[test]
    fn an_edge_can_only_be_of_a_kind_that_there_is() {
        let (_dir, conn) = test_db();
        save_layout(&conn, "main");

        for (origin, target_kind) in [("hint", "input"), ("auto", "output")] {
            let refused = conn.execute(
                "INSERT INTO graph_edges VALUES ('main', 'a', 'out', 'b', 'in', ?1, ?2)",
                [origin, target_kind],
            );
            assert!(refused.is_err(), "{origin} {target_kind}");
        }
    }
}
