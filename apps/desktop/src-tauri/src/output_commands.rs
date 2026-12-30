//! The commands of the Local Output windows: they pick a device and set the volume of one window. The
//! settings of the window keep both. The devices are in the store, see `DeviceWatch`.

use std::sync::Arc;

use streamline_broadcast::audio::AudioEngine;
use streamline_broadcast::local_output::OutputError;
use streamline_broadcast::outputs::OutputSettings;
use streamline_core::layouts::Layouts;
use tauri::State;

/// Plays a Local Output window on the device with this id, from the devices in the store. The next
/// start opens it again. When it doesn't open, the window plays on where it did.
#[tauri::command]
pub async fn output_select(
    audio_engine: State<'_, Option<Arc<AudioEngine>>>,
    layouts: State<'_, Layouts>,
    window_id: String,
    device_id: String,
) -> Result<(), OutputError> {
    let audio_engine = engine(&audio_engine)?;
    let layouts = layouts.inner().clone();
    blocking(move || {
        audio_engine.outputs().pick(&window_id, &device_id, || {
            layouts.change_settings(&window_id, |settings| {
                settings.insert(
                    OutputSettings::DEVICE_ID.to_owned(),
                    device_id.clone().into(),
                );
            });
        })
    })
    .await
}

/// Linear gain, from 0 to 1, for what this window plays. The encoders don't get it.
#[tauri::command]
pub async fn output_set_volume(
    audio_engine: State<'_, Option<Arc<AudioEngine>>>,
    layouts: State<'_, Layouts>,
    window_id: String,
    volume: f64,
) -> Result<(), OutputError> {
    let audio_engine = engine(&audio_engine)?;
    let outputs = audio_engine.outputs();
    outputs.set_volume(&window_id, volume)?;
    layouts.change_settings(&window_id, |settings| {
        // Of two changes at the same time, the one that plays is the one that is kept.
        if let Some(volume) = outputs.volume(&window_id) {
            settings.insert(OutputSettings::VOLUME.to_owned(), volume.into());
        }
    });
    Ok(())
}

fn engine(
    audio_engine: &State<'_, Option<Arc<AudioEngine>>>,
) -> Result<Arc<AudioEngine>, OutputError> {
    audio_engine.inner().clone().ok_or(OutputError::NoEngine)
}

/// Opening a device waits on the audio host.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .expect("the output work does not panic")
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::{Value, json};
    use streamline_audio::backend::Backend;
    use streamline_audio::device_list::list_devices;
    use streamline_broadcast::audio::RunningEngine;
    use streamline_broadcast::local_output::INTERFACE;
    use streamline_broadcast::outputs::OutputWindow;
    use streamline_broadcast::test_host::{null_engine, snapshot_entry};
    use streamline_core::health::Health;
    use streamline_core::layouts::{LOCAL_OUTPUT_MODULE_ID, WindowPlace};
    use streamline_core::settings::AudioHost;
    use streamline_core::store::Store;
    use streamline_core::toasts::Toasts;
    use streamline_db::Writer;
    use tauri::ipc::{CallbackFn, InvokeBody};
    use tauri::test::{INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder, mock_context};
    use tauri::webview::InvokeRequest;
    use tauri::{WebviewWindow, WebviewWindowBuilder};
    use tempfile::TempDir;
    use tokio::runtime::Runtime;

    use super::*;
    use crate::ipc::WEBVIEW_ORIGIN;

    /// With two Local Output windows.
    struct App {
        _audio_engine: Option<RunningEngine>,
        _dir: TempDir,
        _runtime: Runtime,
        store: Arc<Store>,
        layouts: Layouts,
        window: WebviewWindow<MockRuntime>,
        outputs: [String; 2],
    }

    fn app_with(
        audio_engine: impl FnOnce(&Arc<Store>, &Arc<Toasts>) -> Option<RunningEngine>,
    ) -> App {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("streamline.db");
        let runtime = Runtime::new().unwrap();
        let layouts = Layouts::open(
            Arc::new(Writer::spawn(streamline_db::open(&path).unwrap())),
            streamline_db::open(&path).unwrap(),
            runtime.handle().clone(),
            Duration::from_secs(3600),
        )
        .unwrap();
        let place = WindowPlace {
            x: 0.0,
            y: 0.0,
            width: 480.0,
            height: 168.0,
        };
        let outputs = [(); 2].map(|()| {
            layouts
                .add_instance(LOCAL_OUTPUT_MODULE_ID, place, "Main")
                .id
        });
        let store = Arc::new(Store::new(1));
        let toasts = Arc::new(Toasts::new(Arc::clone(&store)));
        let audio_engine = audio_engine(&store, &toasts);
        if let Some(audio_engine) = &audio_engine {
            audio_engine.outputs().follow(output_windows(&layouts));
        }
        let app = mock_builder()
            .manage(audio_engine.as_deref().cloned())
            .manage(layouts.clone())
            .invoke_handler(crate::ipc::builder::<MockRuntime>().invoke_handler())
            .build(mock_context(tauri::test::noop_assets()))
            .expect("mock app builds");
        let window = WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .expect("mock webview builds");
        App {
            _audio_engine: audio_engine,
            _dir: dir,
            _runtime: runtime,
            store,
            layouts,
            window,
            outputs,
        }
    }

    fn output_windows(layouts: &Layouts) -> Vec<OutputWindow> {
        crate::module_switches::output_windows(layouts.active().as_ref())
    }

    fn null_engine_app() -> App {
        app_with(|store, toasts| Some(null_engine(store, toasts)))
    }

    impl App {
        /// The reply as the webview gets it, success or error.
        fn invoke(&self, command: &str, args: Value) -> Value {
            let reply = get_ipc_response(
                &self.window,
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

        fn state(&self, window_id: &str) -> Value {
            snapshot_entry(&self.store, window_id, INTERFACE)
        }

        /// What the layout keeps of the windows.
        fn kept(&self) -> [(Option<String>, f32); 2] {
            let windows = output_windows(&self.layouts);
            let kept = windows
                .into_iter()
                .map(|window| (window.settings.device_id, window.settings.volume));
            kept.collect::<Vec<_>>().try_into().expect("two windows")
        }
    }

    #[test]
    fn a_device_that_does_not_open_is_not_kept() {
        let app = null_engine_app();
        let [first, _] = &app.outputs;

        let picked = app.invoke(
            "output_select",
            json!({"windowId": first, "deviceId": "pipewire:headphones"}),
        );

        assert_eq!(
            picked,
            json!({"kind": "failed", "message": "the null backend has no output devices"})
        );
        assert_eq!(app.state(first)["status"], "none");
        assert_eq!(app.kept(), [(None, 1.0), (None, 1.0)]);
    }

    #[test]
    fn without_an_engine_every_command_says_so() {
        let app = app_with(|_, _| None);

        for (command, args) in [
            (
                "output_select",
                json!({"windowId": "a", "deviceId": "pipewire:headphones"}),
            ),
            ("output_set_volume", json!({"windowId": "a", "volume": 0.5})),
        ] {
            assert_eq!(
                app.invoke(command, args),
                json!({"kind": "noEngine"}),
                "{command}"
            );
        }
    }

    #[test]
    fn a_volume_is_of_one_window_and_its_settings_keep_it() {
        let app = null_engine_app();
        let [first, second] = &app.outputs;

        let set = app.invoke(
            "output_set_volume",
            json!({"windowId": second, "volume": 0.5}),
        );

        assert_eq!(set, Value::Null);
        assert_eq!(app.state(first)["volume"], 1.0);
        assert_eq!(app.state(second)["volume"], 0.5);
        assert_eq!(app.kept(), [(None, 1.0), (None, 0.5)]);
    }

    #[test]
    fn a_volume_outside_0_to_1_or_of_no_window_is_refused_and_changes_nothing() {
        let app = null_engine_app();
        let [first, _] = &app.outputs;

        for (window_id, volume) in [(first.as_str(), -0.1), (first, 1.5), ("gone", 0.5)] {
            let refused = app.invoke(
                "output_set_volume",
                json!({"windowId": window_id, "volume": volume}),
            );
            assert_eq!(refused["kind"], "invalid", "{refused}");
        }
        assert_eq!(app.state(first)["volume"], 1.0);
        assert_eq!(app.kept(), [(None, 1.0), (None, 1.0)]);
    }

    /// Opens the default device of the host, at a volume of 0.
    #[test]
    #[ignore = "needs an audio device: run with --ignored"]
    fn real_device_a_picked_device_plays_and_its_window_keeps_it() {
        let app = app_with(|store, toasts| {
            streamline_broadcast::audio::start(
                Ok(Backend::Device),
                AudioHost::Auto,
                store,
                toasts,
                &Health::new(Arc::clone(store)),
            )
        });
        let [first, second] = &app.outputs;
        for window_id in [first, second] {
            let silent = json!({"windowId": window_id, "volume": 0.0});
            assert_eq!(app.invoke("output_set_volume", silent), Value::Null);
        }
        let default = list_devices(Backend::Device, AudioHost::Auto)
            .unwrap()
            .outputs
            .into_iter()
            .find(|device| device.is_default)
            .expect("a default device");

        let picked = app.invoke(
            "output_select",
            json!({"windowId": second, "deviceId": default.id}),
        );

        assert_eq!(picked, Value::Null);
        assert_eq!(app.state(second)["status"], "open");
        assert_eq!(app.state(second)["deviceId"], default.id);
        assert_eq!(app.state(second)["deviceName"], default.name);
        assert_eq!(app.kept(), [(None, 0.0), (Some(default.id), 0.0)]);
    }
}
