//! The commands of the Local Output: they list the devices, pick one and set the volume.

use std::sync::Arc;

use streamline_broadcast::audio::AudioEngine;
use streamline_broadcast::local_output::{self, OutputDeviceView, OutputError};
use streamline_core::settings::Settings;
use tauri::State;

/// The output devices of the audio host in use. The null backend has none. Call it again to
/// refresh: the host tells nobody when a device comes or goes.
#[tauri::command]
pub async fn output_devices(
    audio_engine: State<'_, Option<Arc<AudioEngine>>>,
) -> Result<Vec<OutputDeviceView>, OutputError> {
    let audio_engine = engine(&audio_engine)?;
    blocking(move || local_output::list_devices(&audio_engine)).await
}

/// Plays the output on the device with this id, from `output_devices`, and makes it the clock.
/// The next start opens it again. When it doesn't open, the output stays as it was.
#[tauri::command]
pub async fn output_select(
    audio_engine: State<'_, Option<Arc<AudioEngine>>>,
    settings: State<'_, Arc<Settings>>,
    device_id: String,
) -> Result<(), OutputError> {
    let audio_engine = engine(&audio_engine)?;
    let settings = Arc::clone(&settings);
    blocking(move || local_output::pick_device(&audio_engine, &settings, &device_id)).await
}

/// Linear gain, from 0 to 1. Only the device gets it: the encoders don't.
#[tauri::command]
pub async fn output_set_volume(
    audio_engine: State<'_, Option<Arc<AudioEngine>>>,
    volume: f64,
) -> Result<(), OutputError> {
    let audio_engine = engine(&audio_engine)?;
    local_output::set_volume(&audio_engine, volume)
}

fn engine(
    audio_engine: &State<'_, Option<Arc<AudioEngine>>>,
) -> Result<Arc<AudioEngine>, OutputError> {
    audio_engine.inner().clone().ok_or(OutputError::NoEngine)
}

/// Listing and opening devices wait on the audio host.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .expect("the output work does not panic")
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use streamline_audio::backend::Backend;
    use streamline_broadcast::audio::RunningEngine;
    use streamline_broadcast::local_output::{INSTANCE, INTERFACE};
    use streamline_broadcast::test_host::{null_engine, snapshot_entry};
    use streamline_core::health::Health;
    use streamline_core::settings::AudioHost;
    use streamline_core::store::Store;
    use streamline_core::toasts::Toasts;
    use streamline_db::Writer;
    use tauri::ipc::{CallbackFn, InvokeBody};
    use tauri::test::{INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder, mock_context};
    use tauri::webview::InvokeRequest;
    use tauri::{WebviewWindow, WebviewWindowBuilder};
    use tempfile::TempDir;

    use super::*;
    use crate::ipc::WEBVIEW_ORIGIN;

    struct App {
        _audio_engine: Option<RunningEngine>,
        _dir: TempDir,
        store: Arc<Store>,
        settings: Arc<Settings>,
        window: WebviewWindow<MockRuntime>,
    }

    fn app_with(
        audio_engine: impl FnOnce(&Arc<Store>, &Arc<Toasts>) -> Option<RunningEngine>,
    ) -> App {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("streamline.db");
        let store = Arc::new(Store::new(1));
        let toasts = Arc::new(Toasts::new(Arc::clone(&store)));
        let settings = Arc::new(
            Settings::open(
                Arc::clone(&store),
                Arc::new(Writer::spawn(streamline_db::open(&path).unwrap())),
                streamline_db::open(&path).unwrap(),
            )
            .unwrap(),
        );
        let audio_engine = audio_engine(&store, &toasts);
        let app = mock_builder()
            .manage(audio_engine.as_deref().cloned())
            .manage(Arc::clone(&settings))
            .invoke_handler(crate::ipc::builder::<MockRuntime>().invoke_handler())
            .build(mock_context(tauri::test::noop_assets()))
            .expect("mock app builds");
        let window = WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .expect("mock webview builds");
        App {
            _audio_engine: audio_engine,
            _dir: dir,
            store,
            settings,
            window,
        }
    }

    fn null_engine_app() -> App {
        app_with(|store, toasts| Some(null_engine(store, toasts)))
    }

    /// The reply as the webview gets it, success or error.
    fn invoke(window: &WebviewWindow<MockRuntime>, command: &str, args: Value) -> Value {
        let reply = get_ipc_response(
            window,
            InvokeRequest {
                cmd: command.into(),
                callback: CallbackFn(0),
                error: CallbackFn(1),
                url: WEBVIEW_ORIGIN.parse().expect("valid url"),
                body: InvokeBody::Json(args),
                headers: Default::default(),
                invoke_key: INVOKE_KEY.to_string(),
            },
        );
        match reply {
            Ok(body) => body.deserialize().expect("a JSON reply"),
            Err(err) => err,
        }
    }

    impl App {
        fn state(&self) -> Value {
            snapshot_entry(&self.store, INSTANCE, INTERFACE)
        }
    }

    #[test]
    fn the_null_backend_lists_no_devices_and_opens_none() {
        let app = null_engine_app();

        let devices = invoke(&app.window, "output_devices", json!({}));
        let picked = invoke(
            &app.window,
            "output_select",
            json!({"deviceId": "pipewire:headphones"}),
        );

        assert_eq!(devices, json!([]));
        assert_eq!(
            picked,
            json!({"kind": "failed", "message": "the null backend has no output devices"})
        );
        assert_eq!(app.state()["status"], "none");
        assert_eq!(app.settings.audio_output_device().unwrap(), None);
    }

    #[test]
    fn without_an_engine_every_command_says_so() {
        let app = app_with(|_, _| None);

        for (command, args) in [
            ("output_devices", json!({})),
            ("output_select", json!({"deviceId": "pipewire:headphones"})),
            ("output_set_volume", json!({"volume": 0.5})),
        ] {
            assert_eq!(
                invoke(&app.window, command, args),
                json!({"kind": "noEngine"}),
                "{command}"
            );
        }
    }

    #[test]
    fn a_device_id_that_is_empty_or_too_long_is_refused_before_the_host_is_asked() {
        let app = null_engine_app();

        for device_id in [String::new(), "x".repeat(257)] {
            let refused = invoke(&app.window, "output_select", json!({"deviceId": device_id}));
            assert_eq!(refused["kind"], "invalid", "{refused}");
        }
    }

    #[test]
    fn the_webview_sets_the_volume_and_the_store_shows_it() {
        let app = null_engine_app();

        let set = invoke(&app.window, "output_set_volume", json!({"volume": 0.5}));

        assert_eq!(set, Value::Null);
        assert_eq!(app.state()["volume"], 0.5);
    }

    #[test]
    fn a_volume_outside_0_to_1_is_refused_and_changes_nothing() {
        let app = null_engine_app();

        for volume in [json!(-0.1), json!(1.5)] {
            let refused = invoke(&app.window, "output_set_volume", json!({"volume": volume}));
            assert_eq!(refused["kind"], "invalid", "{refused}");
        }
        assert_eq!(app.state()["volume"], 1.0);
    }

    /// Opens the default device of the host, at a volume of 0.
    #[test]
    #[ignore = "needs an audio device: run with --ignored"]
    fn real_device_a_picked_device_plays_and_is_stored_for_the_next_start() {
        let app = app_with(|store, toasts| {
            streamline_broadcast::audio::start(
                Ok(Backend::Device),
                AudioHost::Auto,
                None,
                store,
                toasts,
                &Health::new(Arc::clone(store)),
            )
        });
        assert_eq!(
            invoke(&app.window, "output_set_volume", json!({"volume": 0.0})),
            Value::Null
        );
        let devices = invoke(&app.window, "output_devices", json!({}));
        let default = devices
            .as_array()
            .unwrap()
            .iter()
            .find(|device| device["isDefault"] == true)
            .expect("a default device")
            .clone();

        let picked = invoke(
            &app.window,
            "output_select",
            json!({"deviceId": default["id"]}),
        );

        assert_eq!(picked, Value::Null);
        assert_eq!(app.state()["status"], "open");
        assert_eq!(app.state()["deviceId"], default["id"]);
        assert_eq!(app.state()["deviceName"], default["name"]);
        assert_eq!(
            app.settings.audio_output_device().unwrap().as_deref(),
            default["id"].as_str()
        );
    }
}
