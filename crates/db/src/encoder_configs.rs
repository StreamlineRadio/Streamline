//! The `encoder_configs` table: saved encoder and stream settings.

use rusqlite::{Connection, OptionalExtension, Row, named_params};

use crate::Error;
use crate::routing::Port;

/// A row of the `encoder_configs` table. Network fields are only set for stream outputs,
/// and `path_template` and `rotate_every_minutes` only for file outputs. The password is
/// never stored here, only `password_ref`, the key it is stored under.
#[derive(Debug, Clone, PartialEq)]
pub struct EncoderConfig {
    pub id: String,
    pub name: String,
    /// The `type` column: `icecast`, `shoutcast` or `file`.
    pub kind: String,
    pub format: String,
    pub bitrate_kbps: u32,
    pub sample_rate: u32,
    pub channels: u16,
    /// The output that it hears.
    pub input: Port,
    pub host: Option<String>,
    pub port: Option<u16>,
    /// Whether the server speaks TLS (`https`). Off for the configs saved before the column existed.
    pub tls: bool,
    pub mount: Option<String>,
    pub username: Option<String>,
    pub password_ref: Option<String>,
    pub public_listing: bool,
    pub stream_name: Option<String>,
    pub description: Option<String>,
    pub genre: Option<String>,
    pub url: Option<String>,
    pub path_template: Option<String>,
    pub rotate_every_minutes: Option<u32>,
    pub auto_start: bool,
    /// Milliseconds.
    pub last_started_at: Option<i64>,
}

/// Every encoder config, in the order they were created.
pub fn list(conn: &Connection) -> Result<Vec<EncoderConfig>, Error> {
    let mut statement = conn.prepare("SELECT * FROM encoder_configs ORDER BY rowid")?;
    let configs = statement
        .query_map([], from_row)?
        .collect::<Result<_, _>>()?;
    Ok(configs)
}

/// The encoder config with this id, if any.
pub fn get(conn: &Connection, id: &str) -> Result<Option<EncoderConfig>, Error> {
    Ok(conn
        .query_row(
            "SELECT * FROM encoder_configs WHERE id = ?1",
            [id],
            from_row,
        )
        .optional()?)
}

/// Inserts an encoder config, or replaces every field of the one with the same id.
pub fn save(conn: &Connection, config: &EncoderConfig) -> Result<(), Error> {
    conn.execute(
        "INSERT INTO encoder_configs (
             id, name, type, format, bitrate_kbps, sample_rate, channels, input_node, input_port,
             host, port, tls, mount, username, password_ref, public_listing, stream_name,
             description, genre, url, path_template, rotate_every_minutes, auto_start,
             last_started_at
         ) VALUES (
             :id, :name, :type, :format, :bitrate_kbps, :sample_rate, :channels, :input_node,
             :input_port, :host, :port, :tls, :mount, :username, :password_ref, :public_listing,
             :stream_name, :description, :genre, :url, :path_template, :rotate_every_minutes,
             :auto_start, :last_started_at
         )
         ON CONFLICT (id) DO UPDATE SET
             name = excluded.name,
             type = excluded.type,
             format = excluded.format,
             bitrate_kbps = excluded.bitrate_kbps,
             sample_rate = excluded.sample_rate,
             channels = excluded.channels,
             input_node = excluded.input_node,
             input_port = excluded.input_port,
             host = excluded.host,
             port = excluded.port,
             tls = excluded.tls,
             mount = excluded.mount,
             username = excluded.username,
             password_ref = excluded.password_ref,
             public_listing = excluded.public_listing,
             stream_name = excluded.stream_name,
             description = excluded.description,
             genre = excluded.genre,
             url = excluded.url,
             path_template = excluded.path_template,
             rotate_every_minutes = excluded.rotate_every_minutes,
             auto_start = excluded.auto_start,
             last_started_at = excluded.last_started_at",
        named_params! {
            ":id": config.id,
            ":name": config.name,
            ":type": config.kind,
            ":format": config.format,
            ":bitrate_kbps": config.bitrate_kbps,
            ":sample_rate": config.sample_rate,
            ":channels": config.channels,
            ":input_node": config.input.node,
            ":input_port": config.input.port,
            ":host": config.host,
            ":port": config.port,
            ":tls": config.tls,
            ":mount": config.mount,
            ":username": config.username,
            ":password_ref": config.password_ref,
            ":public_listing": config.public_listing,
            ":stream_name": config.stream_name,
            ":description": config.description,
            ":genre": config.genre,
            ":url": config.url,
            ":path_template": config.path_template,
            ":rotate_every_minutes": config.rotate_every_minutes,
            ":auto_start": config.auto_start,
            ":last_started_at": config.last_started_at,
        },
    )?;
    Ok(())
}

/// Removes the encoder config with this id.
pub fn delete(conn: &Connection, id: &str) -> Result<(), Error> {
    conn.execute("DELETE FROM encoder_configs WHERE id = ?1", [id])?;
    Ok(())
}

fn from_row(row: &Row<'_>) -> rusqlite::Result<EncoderConfig> {
    Ok(EncoderConfig {
        id: row.get("id")?,
        name: row.get("name")?,
        kind: row.get("type")?,
        format: row.get("format")?,
        bitrate_kbps: row.get("bitrate_kbps")?,
        sample_rate: row.get("sample_rate")?,
        channels: row.get("channels")?,
        input: Port {
            node: row.get("input_node")?,
            port: row.get("input_port")?,
        },
        host: row.get("host")?,
        port: row.get("port")?,
        tls: row.get("tls")?,
        mount: row.get("mount")?,
        username: row.get("username")?,
        password_ref: row.get("password_ref")?,
        public_listing: row.get("public_listing")?,
        stream_name: row.get("stream_name")?,
        description: row.get("description")?,
        genre: row.get("genre")?,
        url: row.get("url")?,
        path_template: row.get("path_template")?,
        rotate_every_minutes: row.get("rotate_every_minutes")?,
        auto_start: row.get("auto_start")?,
        last_started_at: row.get("last_started_at")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_db;

    fn icecast(id: &str) -> EncoderConfig {
        EncoderConfig {
            id: id.to_string(),
            name: "Main stream".to_string(),
            kind: "icecast".to_string(),
            format: "mp3".to_string(),
            bitrate_kbps: 192,
            sample_rate: 44_100,
            channels: 2,
            input: Port {
                node: "bus:talk".to_string(),
                port: "out".to_string(),
            },
            host: Some("localhost".to_string()),
            port: Some(8100),
            tls: true,
            mount: Some("/live".to_string()),
            username: Some("source".to_string()),
            password_ref: Some(format!("encoder:{id}")),
            public_listing: true,
            stream_name: Some("Test radio".to_string()),
            description: Some("A test stream".to_string()),
            genre: Some("Various".to_string()),
            url: Some("https://example.com".to_string()),
            path_template: None,
            rotate_every_minutes: None,
            auto_start: true,
            last_started_at: Some(1_700_000_000_000),
        }
    }

    fn file_recording(id: &str) -> EncoderConfig {
        EncoderConfig {
            id: id.to_string(),
            name: "Recording".to_string(),
            kind: "file".to_string(),
            format: "flac".to_string(),
            bitrate_kbps: 128,
            sample_rate: 48_000,
            channels: 2,
            input: Port {
                node: "window-1".to_string(),
                port: "wet".to_string(),
            },
            host: None,
            port: None,
            tls: false,
            mount: None,
            username: None,
            password_ref: None,
            public_listing: false,
            stream_name: None,
            description: None,
            genre: None,
            url: None,
            path_template: Some("{date}/{time}.flac".to_string()),
            rotate_every_minutes: Some(60),
            auto_start: false,
            last_started_at: None,
        }
    }

    #[test]
    fn save_then_get_returns_every_field() {
        let (_dir, conn) = test_db();

        save(&conn, &icecast("main")).unwrap();
        save(&conn, &file_recording("recording")).unwrap();

        assert_eq!(get(&conn, "main").unwrap(), Some(icecast("main")));
        assert_eq!(
            get(&conn, "recording").unwrap(),
            Some(file_recording("recording"))
        );
        assert_eq!(get(&conn, "other").unwrap(), None);
    }

    #[test]
    fn list_returns_the_configs_in_the_order_they_were_created() {
        let (_dir, conn) = test_db();
        save(&conn, &icecast("b")).unwrap();
        save(&conn, &icecast("a")).unwrap();
        save(&conn, &icecast("b")).unwrap();

        let ids: Vec<String> = list(&conn).unwrap().into_iter().map(|c| c.id).collect();

        assert_eq!(ids, ["b", "a"]);
    }

    #[test]
    fn saving_an_existing_config_replaces_its_fields() {
        let (_dir, conn) = test_db();
        save(&conn, &icecast("main")).unwrap();
        let changed = EncoderConfig {
            id: "main".to_string(),
            ..file_recording("main")
        };

        save(&conn, &changed).unwrap();

        assert_eq!(get(&conn, "main").unwrap(), Some(changed));
    }

    #[test]
    fn delete_removes_the_config() {
        let (_dir, conn) = test_db();
        save(&conn, &icecast("main")).unwrap();

        delete(&conn, "main").unwrap();

        assert_eq!(get(&conn, "main").unwrap(), None);
    }
}
