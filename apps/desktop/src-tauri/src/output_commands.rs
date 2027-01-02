//! The commands of the Local Output windows: they pick a device and set the volume and the delay of one
//! window. The settings of the window keep all three. The devices are in the store, see `DeviceWatch`.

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
            let value = device_id.as_str().into();
            layouts.keep_setting(&window_id, OutputSettings::DEVICE_ID, value);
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
    // It waits for nothing. On blocking threads the steps of a slider could overtake each other.
    audio_engine
        .outputs()
        .set_volume(&window_id, volume, |volume| {
            layouts.keep_setting(&window_id, OutputSettings::VOLUME, volume.into());
        })
}

/// How many milliseconds later this window plays than it did without a delay. Nothing else gets later.
#[tauri::command]
pub async fn output_set_delay(
    audio_engine: State<'_, Option<Arc<AudioEngine>>>,
    layouts: State<'_, Layouts>,
    window_id: String,
    delay_ms: u32,
) -> Result<(), OutputError> {
    let audio_engine = engine(&audio_engine)?;
    audio_engine.outputs().set_delay(&window_id, delay_ms, || {
        layouts.keep_setting(&window_id, OutputSettings::DELAY_MS, delay_ms.into());
    })
}

/// Plays this window with another delay until `output_set_delay`, or until this gets `null`. Nothing
/// keeps it.
#[tauri::command]
pub async fn output_try_delay(
    audio_engine: State<'_, Option<Arc<AudioEngine>>>,
    window_id: String,
    delay_ms: Option<u32>,
) -> Result<(), OutputError> {
    let audio_engine = engine(&audio_engine)?;
    audio_engine.outputs().try_delay(&window_id, delay_ms)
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
    use std::pin::pin;
    #[cfg(debug_assertions)]
    use std::sync::mpsc;
    use std::task::{Context, Poll, Waker};
    #[cfg(debug_assertions)]
    use std::thread;
    use std::time::Duration;

    use serde_json::{Value, json};
    use streamline_audio::backend::Backend;
    use streamline_audio::device_list::list_devices;
    use streamline_broadcast::audio::RunningEngine;
    use streamline_broadcast::local_output::INTERFACE;
    #[cfg(debug_assertions)]
    use streamline_broadcast::test_devices::TestDevices;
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
    use tauri::{Manager, WebviewWindow, WebviewWindowBuilder};
    use tempfile::TempDir;
    use tokio::runtime::Runtime;

    use super::*;
    use crate::ipc::WEBVIEW_ORIGIN;
    use crate::module_switches::output_layout;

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
            let layout = layouts.active().as_ref().map(output_layout);
            audio_engine.outputs().follow(layout, true);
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
            let layout = output_layout(&self.layouts.active().expect("a layout"));
            let kept = layout
                .windows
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
            ("output_set_delay", json!({"windowId": "a", "delayMs": 5})),
            ("output_try_delay", json!({"windowId": "a", "delayMs": 5})),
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
    fn a_delay_is_kept_with_the_other_settings_of_its_window_and_one_to_try_out_is_not() {
        let app = null_engine_app();
        let [first, second] = &app.outputs;
        let quieter = json!({"windowId": second, "volume": 0.5});
        assert_eq!(app.invoke("output_set_volume", quieter), Value::Null);

        for (command, delay_ms) in [
            ("output_try_delay", json!(45)),
            ("output_set_delay", json!(20)),
            ("output_try_delay", json!(30)),
            ("output_try_delay", Value::Null),
        ] {
            let args = json!({"windowId": second, "delayMs": delay_ms});
            assert_eq!(app.invoke(command, args), Value::Null, "{command}");
        }

        assert_eq!(app.state(first)["delayMs"], 0);
        assert_eq!(app.state(second)["delayMs"], 20);
        assert_eq!(app.kept(), [(None, 1.0), (None, 0.5)]);
        let layout = output_layout(&app.layouts.active().expect("a layout"));
        let delays = layout.windows.iter().map(|it| it.settings.delay_ms);
        assert_eq!(delays.collect::<Vec<_>>(), [0, 20]);

        // A switch takes the windows away. The settings bring the delay back.
        let outputs = app._audio_engine.as_ref().expect("it runs").outputs();
        outputs.follow(None, true);
        assert_eq!(app.state(second), Value::Null);
        outputs.follow(Some(layout), true);
        assert_eq!(app.state(second)["delayMs"], 20);

        let too_long = json!({"windowId": second, "delayMs": 501});
        for command in ["output_set_delay", "output_try_delay"] {
            let refused = app.invoke(command, too_long.clone());
            assert_eq!(refused["kind"], "invalid", "{refused}");
        }
        assert_eq!(app.state(second)["delayMs"], 20);
    }

    /// The window doesn't wait for the answer before it sends the next step.
    #[test]
    fn a_volume_is_set_before_the_next_one_can_come() {
        let app = null_engine_app();
        let window_id = app.outputs[0].clone();
        let (audio_engine, layouts) = (app.window.state(), app.window.state());

        let set = pin!(output_set_volume(audio_engine, layouts, window_id, 0.5));
        let answer = set.poll(&mut Context::from_waker(Waker::noop()));

        assert!(matches!(answer, Poll::Ready(Ok(()))));
        assert_eq!(app.kept(), [(None, 0.5), (None, 1.0)]);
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

    #[test]
    #[cfg(debug_assertions)]
    fn picks_volumes_and_follows_at_the_same_time_all_end_and_what_plays_is_kept() {
        type Work = Box<dyn Fn(&App, usize) + Send>;
        const ROUNDS: usize = 100;
        let devices = TestDevices::new(&["speakers", "headphones"]);
        // A command that hangs keeps the app, so that a test that fails doesn't wait to close it.
        let app = Arc::new(app_with(|store, toasts| {
            Some(devices.engine(store, toasts))
        }));
        let first = app.outputs[0].clone();
        let device_ids = ["speakers", "headphones"].map(|name| devices.id(name));
        let (done, all_done) = mpsc::channel();
        let run = |work: Work| {
            let (app, done) = (Arc::clone(&app), done.clone());
            thread::spawn(move || {
                for round in 0..ROUNDS {
                    work(&app, round);
                }
                done.send(()).unwrap();
            });
        };

        for turn in 0..2 {
            let (window_id, device_ids) = (first.clone(), device_ids.clone());
            run(Box::new(move |app, round| {
                let device_id = &device_ids[(round + turn) % 2];
                let pick = json!({"windowId": window_id, "deviceId": device_id});
                assert_eq!(app.invoke("output_select", pick), Value::Null);
            }));
            let window_id = first.clone();
            run(Box::new(move |app, round| {
                let volume = (2 * round + turn) as f64 / (4 * ROUNDS) as f64;
                let volume = json!({"windowId": window_id, "volume": volume});
                assert_eq!(app.invoke("output_set_volume", volume), Value::Null);
            }));
        }
        run(Box::new(|app, _round| {
            let layout = app.layouts.active().as_ref().map(output_layout);
            let audio_engine = app._audio_engine.as_ref().expect("it runs");
            audio_engine.outputs().follow(layout, true);
        }));

        for _ in 0..5 {
            let done = all_done.recv_timeout(Duration::from_secs(20));
            done.expect("a command waits for another one");
        }
        let plays = app.state(&first);
        let [(device_id, volume), _] = app.kept();
        assert_eq!(plays["status"], "open");
        assert_eq!(plays["deviceId"], json!(device_id));
        assert_eq!(plays["volume"], json!(volume));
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
                Arc::default(),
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
