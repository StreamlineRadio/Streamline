//! The encoders the user saved, in the `encoder_configs` table. The webview only lists and saves
//! MP3 to Icecast for now; an AAC stream or a recording that is in the table can be started. A
//! config never holds the password. Its server can change here without the password going along:
//! that stays with the server it was saved for (see `streamline_core::secrets`).

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};
use specta::Type;
use streamline_broadcast::encoders::recording::RecordingConfig;
use streamline_broadcast::encoders::{
    EncoderError, EncoderFieldError, Encoders, StreamConfig, StreamFormat, encoder_config,
    encoder_field, failed, invalid_fields, password_ref,
};
use streamline_core::secrets::Secrets;
use streamline_db::encoder_configs::{self, EncoderConfig};
use streamline_db::{Connection, Writer};
use tauri::State;

use crate::encoder_commands::blocking;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SavedEncoder {
    pub name: String,
    #[serde(flatten)]
    pub config: StreamConfig,
}

/// What a saved encoder runs with.
#[derive(Debug, PartialEq)]
pub enum RunConfig {
    Stream(StreamConfig),
    Recording(RecordingConfig),
}

/// The saved encoders, in the order they were first saved.
#[tauri::command]
pub async fn encoder_list(
    configs: State<'_, Arc<EncoderConfigs>>,
) -> Result<Vec<SavedEncoder>, EncoderError> {
    let configs = Arc::clone(&configs);
    blocking(move || configs.list()).await
}

/// Checks the encoder like `encoder_start` does, and that it has a name, then saves it in place
/// of the one with the same id. A running encoder isn't touched: the webview starts it again.
///
/// This is also where a yes of the user is used: when `secret_use_for_server` held a yes to use the
/// stored password of this encoder for the server it is saved with, the password moves to that
/// server now. Any save that goes through uses that yes up. A save that is refused or fails keeps
/// it, and changes nothing. A save that turns TLS on keeps the stored password to TLS: turning it
/// off again asks.
#[tauri::command]
pub async fn encoder_save(
    secrets: State<'_, Arc<Secrets>>,
    encoders: State<'_, Arc<Encoders>>,
    encoder: SavedEncoder,
) -> Result<(), EncoderError> {
    let secrets = Arc::clone(&secrets);
    let encoders = Arc::clone(&encoders);
    blocking(move || {
        let (encoder_id, name) = (encoder.config.encoder_id.clone(), encoder.name.clone());
        save(&secrets, encoder)?;
        encoders.rename(&encoder_id, &name);
        Ok(())
    })
    .await
}

fn save(secrets: &Secrets, encoder: SavedEncoder) -> Result<(), EncoderError> {
    let mut fields = Vec::new();
    if encoder.name.trim().is_empty() {
        fields.push(encoder_field("name", EncoderFieldError::MissingName));
    }
    fields.extend(invalid_fields(&encoder.config));
    if !fields.is_empty() {
        return Err(EncoderError::Invalid { fields });
    }
    let secret_ref = password_ref(&encoder.config.encoder_id);
    let server = encoder.config.server();
    let row = encoder_config(&encoder.config, encoder.name);
    secrets
        .move_at_save(&secret_ref, &server, move |conn| {
            encoder_configs::save(conn, &row)
        })
        .map_err(failed)?;
    Ok(())
}

/// Stops the encoder, then removes its password, its config and its status. An id that isn't
/// saved is left alone.
#[tauri::command]
pub async fn encoder_delete(
    configs: State<'_, Arc<EncoderConfigs>>,
    encoders: State<'_, Arc<Encoders>>,
    secrets: State<'_, Arc<Secrets>>,
    encoder_id: String,
) -> Result<(), EncoderError> {
    let configs = Arc::clone(&configs);
    let encoders = Arc::clone(&encoders);
    let secrets = Arc::clone(&secrets);
    blocking(move || {
        encoders.stop(&encoder_id);
        if configs.has_password_ref(&encoder_id)? {
            secrets.delete(&password_ref(&encoder_id)).map_err(failed)?;
        }
        configs.delete(&encoder_id)?;
        encoders.forget(&encoder_id);
        Ok(())
    })
    .await
}

pub struct EncoderConfigs {
    db_writer: Arc<Writer>,
    db: Mutex<Connection>,
}

impl EncoderConfigs {
    pub fn new(db_writer: Arc<Writer>, db: Connection) -> Self {
        Self {
            db_writer,
            db: Mutex::new(db),
        }
    }

    fn list(&self) -> Result<Vec<SavedEncoder>, EncoderError> {
        let rows = encoder_configs::list(&self.db()).map_err(failed)?;
        Ok(rows.into_iter().filter_map(saved_encoder).collect())
    }

    /// The config of the encoder that is saved under this id.
    pub fn get(&self, encoder_id: &str) -> Result<RunConfig, EncoderError> {
        let row = encoder_configs::get(&self.db(), encoder_id).map_err(failed)?;
        row.and_then(run_config)
            .ok_or_else(|| failed("no encoder is saved under this id"))
    }

    fn has_password_ref(&self, encoder_id: &str) -> Result<bool, EncoderError> {
        let row = encoder_configs::get(&self.db(), encoder_id).map_err(failed)?;
        Ok(row.is_some_and(|row| row.password_ref.is_some()))
    }

    fn delete(&self, encoder_id: &str) -> Result<(), EncoderError> {
        let encoder_id = encoder_id.to_owned();
        self.write(move |conn| encoder_configs::delete(conn, &encoder_id))
    }

    fn write(
        &self,
        write: impl FnOnce(&Connection) -> Result<(), streamline_db::Error> + Send + 'static,
    ) -> Result<(), EncoderError> {
        let committed = self.db_writer.write(write).map_err(failed)?;
        committed
            .blocking_recv()
            .map_err(|_| failed(streamline_db::Error::WriterStopped))?
            .map_err(failed)
    }

    fn db(&self) -> MutexGuard<'_, Connection> {
        self.db.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// None for a row that the encoders can't run yet.
fn run_config(row: EncoderConfig) -> Option<RunConfig> {
    if row.kind == "file" {
        return RecordingConfig::from_row(row).map(RunConfig::Recording);
    }
    stream_encoder(row)
        .map(|SavedEncoder { name, config }| RunConfig::Stream(StreamConfig { name, ..config }))
}

/// None for a row that isn't MP3 to Icecast: the webview has no dialog for one yet.
fn saved_encoder(row: EncoderConfig) -> Option<SavedEncoder> {
    stream_encoder(row).filter(|encoder| encoder.config.format == StreamFormat::Mp3)
}

/// None for a row that isn't a stream to Icecast in a format that the encoders can stream.
fn stream_encoder(row: EncoderConfig) -> Option<SavedEncoder> {
    if row.kind != "icecast" {
        return None;
    }
    Some(SavedEncoder {
        name: row.name,
        config: StreamConfig {
            encoder_id: row.id,
            name: String::new(),
            format: StreamFormat::parse(&row.format)?,
            bitrate_kbps: row.bitrate_kbps,
            sample_rate: row.sample_rate,
            channels: row.channels,
            host: row.host?,
            port: row.port?,
            tls: row.tls,
            mount: row.mount?,
            username: row.username,
            public_listing: row.public_listing,
            stream_name: row.stream_name,
            description: row.description,
            genre: row.genre,
            url: row.url,
        },
    })
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;

    use serde_json::{Value, json};
    use streamline_broadcast::test_host::{Host, config, host, status};
    use tauri::ipc::{CallbackFn, InvokeBody};
    use tauri::test::{INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder, mock_context};
    use tauri::webview::InvokeRequest;

    use super::*;

    fn configs(host: &Host) -> EncoderConfigs {
        EncoderConfigs::new(
            Arc::clone(&host.db_writer),
            streamline_db::open(&host.db_path).unwrap(),
        )
    }

    fn saved(name: &str, config: StreamConfig) -> SavedEncoder {
        SavedEncoder {
            name: name.to_owned(),
            config,
        }
    }

    #[test]
    fn a_saved_encoder_is_listed_with_every_field() {
        let host = host();
        let configs = configs(&host);
        let encoder = saved(
            "Main stream",
            StreamConfig {
                tls: true,
                username: Some("dj".to_owned()),
                public_listing: true,
                description: Some("Live".to_owned()),
                genre: Some("Jazz".to_owned()),
                url: Some("https://radio.example".to_owned()),
                ..config(8000, "/live")
            },
        );

        save(&host.secrets, encoder.clone()).unwrap();

        assert_eq!(configs.list(), Ok(vec![encoder]));
    }

    #[test]
    fn saving_the_same_id_again_replaces_the_encoder() {
        let host = host();
        let configs = configs(&host);
        save(&host.secrets, saved("Old", config(8000, "/live"))).unwrap();
        save(
            &host.secrets,
            saved(
                "Other",
                StreamConfig {
                    encoder_id: "other".to_owned(),
                    ..config(8000, "/other")
                },
            ),
        )
        .unwrap();

        save(&host.secrets, saved("New", config(8010, "/new"))).unwrap();

        let names: Vec<_> = configs
            .list()
            .unwrap()
            .into_iter()
            .map(|encoder| (encoder.name, encoder.config.mount))
            .collect();
        assert_eq!(
            names,
            [
                ("New".to_owned(), "/new".to_owned()),
                ("Other".to_owned(), "/other".to_owned())
            ]
        );
    }

    #[test]
    fn saving_checks_the_name_and_every_field_and_stores_nothing_when_one_is_wrong() {
        let host = host();
        let configs = configs(&host);

        let refused = save(
            &host.secrets,
            saved(
                " ",
                StreamConfig {
                    bitrate_kbps: 33,
                    ..config(8000, "live")
                },
            ),
        );

        assert_eq!(
            serde_json::to_value(refused.unwrap_err()).unwrap(),
            json!({"kind": "invalid", "fields": [
                {"field": "name", "error": {"kind": "missingName"}},
                {"field": "bitrateKbps", "error": {"kind": "unsupportedBitrate", "value": 33}},
                {"field": "mount", "error": {"kind": "invalidMount"}}
            ]})
        );
        assert_eq!(configs.list(), Ok(Vec::new()));
    }

    #[test]
    fn the_list_leaves_out_configs_that_are_not_mp3_to_icecast() {
        let host = host();
        let configs = configs(&host);
        save(&host.secrets, saved("Main", config(8000, "/live"))).unwrap();
        let recording = EncoderConfig {
            id: "recording".to_owned(),
            kind: "file".to_owned(),
            path_template: Some("/recordings/{date}.mp3".to_owned()),
            ..encoder_config(&config(8000, "/live"), "Recording".to_owned())
        };
        configs
            .write(move |conn| encoder_configs::save(conn, &recording))
            .unwrap();

        let aac = EncoderConfig {
            id: "aac".to_owned(),
            format: "aac".to_owned(),
            ..encoder_config(&config(8000, "/live"), "AAC".to_owned())
        };
        configs
            .write(move |conn| encoder_configs::save(conn, &aac))
            .unwrap();

        let ids: Vec<_> = configs
            .list()
            .unwrap()
            .into_iter()
            .map(|encoder| encoder.config.encoder_id)
            .collect();

        assert_eq!(ids, ["main"]);
        // It runs all the same.
        let Ok(RunConfig::Stream(aac)) = configs.get("aac") else {
            panic!("the encoder has no config to run with");
        };
        assert_eq!(aac.format, StreamFormat::Aac);
    }

    #[test]
    fn the_webview_saves_lists_and_deletes_an_encoder_with_its_password_and_status() {
        let host = host();
        let silent_server = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = silent_server.local_addr().unwrap().port();
        host.store_password(port, "hackme");
        let app = mock_builder()
            .manage(Arc::new(configs(&host)))
            .manage(Arc::clone(&host.encoders))
            .manage(Arc::clone(&host.secrets))
            .invoke_handler(crate::ipc::builder::<MockRuntime>().invoke_handler())
            .build(mock_context(tauri::test::noop_assets()))
            .expect("mock app builds");
        let window = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .expect("mock webview builds");
        let invoke = |command: &str, args: Value| {
            get_ipc_response(
                &window,
                InvokeRequest {
                    cmd: command.into(),
                    callback: CallbackFn(0),
                    error: CallbackFn(1),
                    url: crate::ipc::WEBVIEW_ORIGIN.parse().unwrap(),
                    body: InvokeBody::Json(args),
                    headers: Default::default(),
                    invoke_key: INVOKE_KEY.to_string(),
                },
            )
            .map(|body| body.deserialize::<Value>().unwrap())
        };
        let encoder = json!({
            "name": "Main stream",
            "encoderId": "main",
            "bitrateKbps": 128,
            "sampleRate": 44100,
            "channels": 2,
            "host": "127.0.0.1",
            "port": port,
            "tls": true,
            "mount": "/live",
            "username": null,
            "publicListing": false,
            "streamName": null,
            "description": null,
            "genre": null,
            "url": null
        });

        let saved = invoke("encoder_save", json!({ "encoder": encoder }));
        let listed = invoke("encoder_list", json!({}));
        host.start(config(port, "/live")).unwrap();
        let deleted = invoke("encoder_delete", json!({ "encoderId": "main" }));

        assert_eq!(saved, Ok(Value::Null));
        assert_eq!(listed, Ok(json!([encoder])));
        assert_eq!(deleted, Ok(Value::Null));
        assert_eq!(invoke("encoder_list", json!({})), Ok(json!([])));
        assert!(!host.encoders.is_running("main"));
        assert!(!host.has_password(port));
        assert_eq!(status(&host.store, "main"), Value::Null);
    }
}
