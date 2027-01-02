//! The encoders the user saved, in the `encoder_configs` table. The webview only lists and saves
//! MP3 to Icecast for now; an AAC stream or a recording that is in the table can be started. A
//! config never holds the password. Its server can change here without the password going along:
//! that stays with the server it was saved for (see `streamline_core::secrets`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};
use specta::Type;
use streamline_broadcast::encoders::recording::RecordingConfig;
use streamline_broadcast::encoders::{
    EncoderError, EncoderFieldError, Encoders, StreamConfig, StreamFormat, encoder_config,
    encoder_field, encoder_input, failed, invalid_fields, password_ref,
};
use streamline_core::layouts::{Layouts, MICROPHONE_MODULE_ID};
use streamline_core::routing::{Endpoint, NodeId, SELF_MONITOR, built_in_ports};
use streamline_core::secrets::Secrets;
use streamline_db::encoder_configs::{self, EncoderConfig};
use streamline_db::{Connection, Writer};
use streamline_plugin_api::PortKind;
use tauri::State;

use crate::decks::Decks;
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
/// of the one with the same id. A running encoder takes its new input at once, and its stream goes on.
/// For anything else the webview starts it again.
///
/// This is also where a yes of the user is used: when `secret_use_for_server` held a yes to use the
/// stored password of this encoder for the server it is saved with, the password moves to that
/// server now. Any save that goes through uses that yes up. A save that is refused or fails keeps
/// it, and changes nothing. A save that turns TLS on keeps the stored password to TLS: turning it
/// off again asks.
#[tauri::command]
pub async fn encoder_save(
    configs: State<'_, Arc<EncoderConfigs>>,
    encoders: State<'_, Arc<Encoders>>,
    secrets: State<'_, Arc<Secrets>>,
    encoder: SavedEncoder,
) -> Result<(), EncoderError> {
    let configs = Arc::clone(&configs);
    let encoders = Arc::clone(&encoders);
    let secrets = Arc::clone(&secrets);
    blocking(move || {
        let encoder_id = encoder.config.encoder_id.clone();
        configs.save(&secrets, encoder)?;
        configs.apply_saved_input(&encoders, &encoder_id);
        Ok(())
    })
    .await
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
        configs.apply_saved_input(&encoders, &encoder_id);
        encoders.forget(&encoder_id);
        Ok(())
    })
    .await
}

pub struct EncoderConfigs {
    db_writer: Arc<Writer>,
    db: Mutex<Connection>,
    layouts: Layouts,
    decks: Option<Arc<Decks>>,
    /// What the layouts keep off the monitor for the encoders. It is held from the moment that an
    /// encoder is read until it runs by that, so what was saved last counts. Only the commands that
    /// start, save or delete an encoder wait for it.
    kept_off_monitor: Mutex<Vec<NodeId>>,
}

impl EncoderConfigs {
    /// The layouts go by what the saved encoders hear from here on. The decks don't follow yet.
    pub fn new(
        db_writer: Arc<Writer>,
        db: Connection,
        layouts: Layouts,
        decks: Option<Arc<Decks>>,
    ) -> Self {
        let configs = Self {
            db_writer,
            db: Mutex::new(db),
            layouts,
            decks,
            kept_off_monitor: Mutex::default(),
        };
        if let Some(inputs) = configs.saved_inputs() {
            let nodes = nodes_of(&inputs);
            configs.layouts.set_encoder_inputs(nodes.clone());
            *lock(&configs.kept_off_monitor) = nodes;
        }
        configs
    }

    /// Runs `start` with what is saved for the encoder now. An input that is saved meanwhile gets there
    /// after it.
    pub fn start<T>(
        &self,
        encoder_id: &str,
        start: impl FnOnce(RunConfig) -> Result<T, EncoderError>,
    ) -> Result<T, EncoderError> {
        let _kept_off = lock(&self.kept_off_monitor);
        start(self.get(encoder_id)?)
    }

    /// Has the encoder hear the input that is saved now, if it runs. The app connects nothing that takes
    /// the monitor to what a saved encoder hears. It blocks like [`Decks::follow`].
    fn apply_saved_input(&self, encoders: &Encoders, encoder_id: &str) {
        let mut kept_off = lock(&self.kept_off_monitor);
        let Some(mut inputs) = self.saved_inputs() else {
            return;
        };
        let nodes = nodes_of(&inputs);
        // The encoder hears its old input until it has the new one.
        self.keep_off_monitor([&kept_off[..], &nodes].concat());
        if let Some(input) = inputs.remove(encoder_id) {
            encoders.set_input(encoder_id, input);
        }
        self.keep_off_monitor(nodes.clone());
        *kept_off = nodes;
    }

    fn keep_off_monitor(&self, nodes: Vec<NodeId>) {
        if self.layouts.set_encoder_inputs(nodes)
            && let Some(decks) = &self.decks
        {
            decks.follow();
        }
    }

    /// By encoder. `None` when they can't be read.
    fn saved_inputs(&self) -> Option<HashMap<String, Endpoint>> {
        let rows = encoder_configs::list(&self.db());
        let rows = rows.inspect_err(|err| tracing::error!(%err, "cannot read the encoders"));
        let inputs = rows.ok()?.into_iter();
        Some(
            inputs
                .map(|row| (row.id.clone(), encoder_input(&row)))
                .collect(),
        )
    }

    fn save(&self, secrets: &Secrets, encoder: SavedEncoder) -> Result<(), EncoderError> {
        let mut fields = Vec::new();
        if encoder.name.trim().is_empty() {
            fields.push(encoder_field("name", EncoderFieldError::MissingName));
        }
        fields.extend(invalid_fields(&encoder.config));
        if let Some(error) = self.window_error(&encoder.config.input)? {
            fields.push(encoder_field("input", error));
        }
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

    /// What is wrong with a port of a window as the input of an encoder. The ports of a plugin aren't
    /// checked, and neither is a window that is gone: the encoder hears the master for those.
    fn window_error(&self, input: &Endpoint) -> Result<Option<EncoderFieldError>, EncoderError> {
        let NodeId::Module(window_id) = &input.node else {
            return Ok(None);
        };
        let module_id = self.layouts.module_of(window_id).map_err(failed)?;
        let module_id = module_id.unwrap_or_default();
        if module_id == MICROPHONE_MODULE_ID && input.port == SELF_MONITOR {
            return Ok(Some(EncoderFieldError::NotForAir));
        }
        let ports = built_in_ports(&module_id);
        let mut outputs = ports.iter().filter(|port| port.kind == PortKind::Output);
        let is_there = ports.is_empty() || outputs.any(|port| port.name == input.port);
        Ok((!is_there).then_some(EncoderFieldError::InvalidInput))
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
        lock(&self.db)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The nodes that may not get the monitor. The master is kept off it anyway.
fn nodes_of(inputs: &HashMap<String, Endpoint>) -> Vec<NodeId> {
    let nodes = inputs.values().map(|input| input.node.clone());
    nodes
        .filter(|node| *node != Endpoint::master().node)
        .collect()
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
        config: StreamConfig {
            input: encoder_input(&row),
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
        name: row.name,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::net::TcpListener;
    use std::path::Path;
    use std::thread;
    use std::time::{Duration, Instant};

    use serde_json::{Value, json};
    use streamline_broadcast::test_host::{Host, config, host, status};
    use streamline_core::autoconnect::{PluginPort, PluginPorts, Plugins};
    use streamline_core::layouts::{
        DECK_MODULE_ID, LOCAL_OUTPUT_MODULE_ID, SAVE_DEBOUNCE, WindowPlace,
    };
    use streamline_core::routing::{OUT, Routing};
    use streamline_plugin_api::Connect;
    use tauri::ipc::{CallbackFn, InvokeBody};
    use tauri::test::{INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder, mock_context};
    use tauri::webview::InvokeRequest;

    use super::*;

    /// The saved encoders of an app without an engine.
    pub(crate) fn saved_encoders(db_writer: &Arc<Writer>, db_path: &Path) -> EncoderConfigs {
        let layouts = Layouts::open(
            Arc::clone(db_writer),
            streamline_db::open(db_path).unwrap(),
            tauri::async_runtime::handle().inner().clone(),
            SAVE_DEBOUNCE,
        );
        let db = streamline_db::open(db_path).unwrap();
        EncoderConfigs::new(Arc::clone(db_writer), db, layouts.unwrap(), None)
    }

    fn configs(host: &Host) -> EncoderConfigs {
        saved_encoders(&host.db_writer, &host.db_path)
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
                input: port("bus:talk", OUT),
                ..config(8000, "/live")
            },
        );

        configs.save(&host.secrets, encoder.clone()).unwrap();

        assert_eq!(configs.list(), Ok(vec![encoder]));
    }

    fn port(node: &str, port: &str) -> Endpoint {
        Endpoint::new(node.parse().unwrap(), port)
    }

    /// The encoder `main`, which hears this port.
    fn hears(input: Endpoint) -> SavedEncoder {
        let stream = config(8000, "/live");
        saved("Main", StreamConfig { input, ..stream })
    }

    const PLACE: WindowPlace = WindowPlace {
        x: 0.0,
        y: 0.0,
        width: 480.0,
        height: 208.0,
    };

    #[test]
    fn an_encoder_runs_with_its_name_and_its_input() {
        let host = host();
        let configs = configs(&host);
        configs
            .save(&host.secrets, hears(port("bus:talk", OUT)))
            .unwrap();

        let Ok(RunConfig::Stream(stream)) = configs.get("main") else {
            panic!("the encoder has no config to run with");
        };
        assert_eq!(stream.name, "Main");
        assert_eq!(stream.input, port("bus:talk", OUT));

        // What can't be read is the master.
        let row = EncoderConfig {
            input: streamline_db::routing::Port {
                node: "bus:Not A Name".to_owned(),
                port: OUT.to_owned(),
            },
            ..encoder_config(&stream, "Main".to_owned())
        };
        configs
            .write(move |conn| encoder_configs::save(conn, &row))
            .unwrap();
        let Ok(RunConfig::Stream(stream)) = configs.get("main") else {
            panic!("the encoder has no config to run with");
        };
        assert_eq!(stream.input, Endpoint::master());
    }

    #[test]
    fn an_encoder_hears_the_outputs_of_a_window_except_the_one_for_the_dj_alone() {
        let host = host();
        let configs = configs(&host);
        let window = |module_id| configs.layouts.add_instance(module_id, PLACE, "Default").id;
        let microphone = window(MICROPHONE_MODULE_ID);
        let deck = window(DECK_MODULE_ID);
        let output = window(LOCAL_OUTPUT_MODULE_ID);
        let plugin = window("com.alice.mixer");

        for (window, name, error) in [
            (microphone.as_str(), OUT, None),
            (&microphone, SELF_MONITOR, Some("notForAir")),
            (&deck, OUT, None),
            (&deck, "wet", Some("invalidInput")),
            (&output, "in", Some("invalidInput")),
            (&plugin, SELF_MONITOR, None),
            ("gone", OUT, None),
        ] {
            let saved = configs.save(&host.secrets, hears(port(window, name)));
            let saved = serde_json::to_value(saved.err()).unwrap();
            let expected = error.map(|kind| {
                json!({"kind": "invalid", "fields": [
                    {"field": "input", "error": {"kind": kind}}
                ]})
            });
            assert_eq!(saved, json!(expected), "{window}#{name}");
        }
    }

    /// A plugin that asks for the monitor.
    #[test]
    fn what_a_saved_encoder_hears_is_kept_off_the_monitor() {
        const LISTENER: &str = "com.alice.listener";
        let host = host();
        let configs = configs(&host);
        let plugin = PluginPorts {
            has_window: true,
            implements: Vec::new(),
            ports: vec![PluginPort {
                name: "in".to_owned(),
                kind: PortKind::Input,
                connect: Some(Connect::All(vec!["host:monitor".parse().unwrap()])),
            }],
        };
        configs.layouts.set_plugins(Arc::new(Plugins {
            read: BTreeMap::from([(LISTENER.to_owned(), plugin)]),
            installed: BTreeSet::from([LISTENER.to_owned()]),
        }));
        let window = configs.layouts.add_instance(LISTENER, PLACE, "Default").id;
        let hears_the_monitor = |configs: &EncoderConfigs| {
            let edges = configs.layouts.active().unwrap().routing.edges;
            edges.iter().any(|edge| edge.to == port(&window, "in"))
        };
        assert!(hears_the_monitor(&configs));

        configs
            .save(&host.secrets, hears(port(&window, OUT)))
            .unwrap();
        configs.apply_saved_input(&host.encoders, "main");
        assert!(!hears_the_monitor(&configs));

        configs
            .save(&host.secrets, hears(Endpoint::master()))
            .unwrap();
        configs.apply_saved_input(&host.encoders, "main");
        assert!(hears_the_monitor(&configs));
    }

    /// Two saves overlap: the second is done before the first one gets to the encoder.
    #[test]
    fn a_running_encoder_hears_what_is_saved_now_whichever_save_gets_to_it_last() {
        let host = host();
        let configs = configs(&host);
        let buses = Routing {
            buses: ["talk", "music"].map(|name| name.parse().unwrap()).to_vec(),
            ..Routing::default()
        };
        let audio_engine = host.audio_engine.as_deref().unwrap();
        audio_engine.set_players(Vec::new(), &buses);
        host.store_password(host.port, "hackme");
        host.start(config(host.port, "/live")).unwrap();
        let input = || status(&host.store, "main")["input"]["node"].clone();
        assert_eq!(input(), "host:master");

        for node in ["bus:music", "bus:talk"] {
            configs.save(&host.secrets, hears(port(node, OUT))).unwrap();
        }

        configs.apply_saved_input(&host.encoders, "main");
        let deadline = Instant::now() + Duration::from_secs(10);
        while input() != "bus:talk" {
            assert!(Instant::now() < deadline, "it hears {}", input());
            thread::sleep(Duration::from_millis(1));
        }
        configs.apply_saved_input(&host.encoders, "main");
        thread::sleep(Duration::from_millis(50));
        assert_eq!(input(), "bus:talk");
        let talk = "bus:talk".parse().unwrap();
        assert_eq!(*lock(&configs.kept_off_monitor), [talk]);
    }

    #[test]
    fn saving_the_same_id_again_replaces_the_encoder() {
        let host = host();
        let configs = configs(&host);
        configs
            .save(&host.secrets, saved("Old", config(8000, "/live")))
            .unwrap();
        configs
            .save(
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

        configs
            .save(&host.secrets, saved("New", config(8010, "/new")))
            .unwrap();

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

        let refused = configs.save(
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
        configs
            .save(&host.secrets, saved("Main", config(8000, "/live")))
            .unwrap();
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
            "input": { "node": "bus:talk", "port": "out" },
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
