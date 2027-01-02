//! The UI reads and changes the global settings through these commands. A key outside the list
//! or a value of the wrong type is refused while the arguments are read, before the settings see
//! it. The store carries every change to the webviews.

use std::sync::{Arc, Mutex, PoisonError};

use streamline_audio::device_watch::DeviceWatch;
use streamline_broadcast::audio::{self, AudioEngine};
use streamline_core::settings::{AudioHost, SettingKey, SettingValue, Settings, SettingsError};
use streamline_core::toasts::Toasts;
use tauri::State;

use crate::audio_buffer::AudioBuffer;

/// The value of `key`, or its default. `null` for `secrets.fileFallback` until the user answered.
#[tauri::command]
pub async fn settings_get(
    settings: State<'_, Arc<Settings>>,
    key: SettingKey,
) -> Result<Option<SettingValue>, SettingsError> {
    let settings = Arc::clone(&settings);
    blocking(move || settings.get(key)).await
}

/// Stores the value and publishes it to the store. A value outside the key's range is refused,
/// and so is `secrets.fileFallback`, which only `secret_choose_fallback` changes. A new
/// `audio.host` lists the devices of that host and reopens the output on it once it is stored, and a
/// new `audio.clock` paces the engine at once. A new `audio.bufferFrames` can ask the user first, see
/// `AudioBuffer`.
#[tauri::command]
pub async fn settings_set(
    settings: State<'_, Arc<Settings>>,
    audio_engine: State<'_, Option<Arc<AudioEngine>>>,
    device_watch: State<'_, Arc<DeviceWatch>>,
    toasts: State<'_, Arc<Toasts>>,
    audio_buffer: State<'_, AudioBuffer>,
    key: SettingKey,
    value: SettingValue,
) -> Result<(), SettingsError> {
    if key == SettingKey::AudioBufferFrames {
        return audio_buffer.pick(value).await;
    }
    let settings = Arc::clone(&settings);
    let audio_engine = audio_engine.inner().clone();
    let device_watch = Arc::clone(&device_watch);
    let toasts = Arc::clone(&toasts);
    blocking(move || match key {
        SettingKey::AudioHost => change_audio_host(&settings, value, |host| {
            device_watch.set_host(host);
            audio::change_host(audio_engine.as_deref(), &toasts, host);
        }),
        SettingKey::AudioClock => {
            settings.set(key, value)?;
            audio_engine.map_or(Ok(()), |audio_engine| {
                audio_engine.outputs().pick_clock(&settings, &device_watch)
            })
        }
        _ => settings.set(key, value),
    })
    .await
}

/// Held from storing a new `audio.host` until the outputs know about it. Two quick picks would
/// otherwise reach them in another order than they were stored.
static AUDIO_HOST_CHANGE: Mutex<()> = Mutex::new(());

fn change_audio_host(
    settings: &Settings,
    value: SettingValue,
    move_output: impl FnOnce(AudioHost),
) -> Result<(), SettingsError> {
    let _change = AUDIO_HOST_CHANGE
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    settings.set(SettingKey::AudioHost, value)?;
    move_output(settings.audio_host()?);
    Ok(())
}

/// The values `audio.host` can take here. Only Linux has more than one host to pick from.
#[tauri::command]
pub async fn audio_hosts() -> Vec<AudioHost> {
    if cfg!(target_os = "linux") {
        AudioHost::ALL.to_vec()
    } else {
        vec![AudioHost::Auto]
    }
}

/// The database reads wait for the reader connection, and a change waits for the DB writer.
pub(crate) async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .expect("the settings work does not panic")
}

#[cfg(test)]
mod tests {
    use std::sync::{Mutex, mpsc};
    use std::thread;
    use std::time::Duration;

    use serde_json::{Value, json};
    use streamline_audio::backend::Backend;
    use streamline_broadcast::audio::RunningEngine;
    use streamline_broadcast::clock;
    use streamline_broadcast::test_host::null_engine;
    use streamline_core::dialogs::Dialogs;
    use streamline_core::onair::OnAir;
    use streamline_core::settings::AudioHost;
    use streamline_core::store::{Store, StoreMessage};
    use streamline_core::toasts::{self, Toasts};
    use streamline_db::Writer;
    use tauri::ipc::{CallbackFn, InvokeBody};
    use tauri::test::{INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder, mock_context};
    use tauri::webview::InvokeRequest;
    use tauri::{Manager, WebviewWindow, WebviewWindowBuilder};
    use tempfile::TempDir;

    use super::*;
    use crate::ipc::WEBVIEW_ORIGIN;

    fn open_settings(dir: &TempDir) -> Arc<Settings> {
        let path = dir.path().join("streamline.db");
        Arc::new(
            Settings::open(
                Arc::new(Store::new(1)),
                Arc::new(Writer::spawn(streamline_db::open(&path).unwrap())),
                streamline_db::open(&path).unwrap(),
            )
            .unwrap(),
        )
    }

    /// The engine runs until the test drops it.
    fn main_window(dir: &TempDir) -> (WebviewWindow<MockRuntime>, RunningEngine) {
        let store = Arc::new(Store::new(1));
        let toasts = Arc::new(Toasts::new(Arc::clone(&store)));
        let audio_engine = null_engine(&store, &toasts);
        let window = window_with(dir, Some(Arc::clone(&audio_engine)), toasts);
        (window, audio_engine)
    }

    fn window_with(
        dir: &TempDir,
        audio_engine: Option<Arc<AudioEngine>>,
        toasts: Arc<Toasts>,
    ) -> WebviewWindow<MockRuntime> {
        let settings = open_settings(dir);
        let store = Arc::new(Store::new(1));
        let audio_buffer = AudioBuffer::new(
            Arc::clone(&settings),
            audio_engine.clone(),
            Arc::new(OnAir::new(Arc::clone(&store))),
            Arc::new(Dialogs::new(store)),
        );
        let app = mock_builder()
            .manage(settings)
            .manage(audio_buffer)
            .manage(audio_engine)
            .manage(Arc::new(DeviceWatch::start(
                Backend::Null,
                AudioHost::Auto,
                Arc::new(Store::new(1)),
                Arc::default(),
                || None,
            )))
            .manage(toasts)
            .invoke_handler(crate::ipc::builder::<MockRuntime>().invoke_handler())
            .build(mock_context(tauri::test::noop_assets()))
            .expect("mock app builds");
        WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .expect("mock webview builds")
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

    #[test]
    fn the_webview_reads_the_defaults_and_its_own_changes() {
        let dir = tempfile::tempdir().unwrap();
        let (window, _audio_engine) = main_window(&dir);

        let clock = invoke(&window, "settings_get", json!({"key": "audio.clock"}));
        let answer = invoke(
            &window,
            "settings_get",
            json!({"key": "secrets.fileFallback"}),
        );
        let set = invoke(
            &window,
            "settings_set",
            json!({"key": "audio.bufferFrames", "value": 128}),
        );
        let frames = invoke(
            &window,
            "settings_get",
            json!({"key": "audio.bufferFrames"}),
        );

        assert_eq!(clock, json!("auto"));
        assert_eq!(answer, Value::Null);
        assert_eq!(set, Value::Null);
        assert_eq!(frames, json!(128));
    }

    #[test]
    fn only_linux_offers_a_choice_of_audio_hosts() {
        let dir = tempfile::tempdir().unwrap();
        let (window, _audio_engine) = main_window(&dir);

        let hosts = invoke(&window, "audio_hosts", json!({}));

        if cfg!(target_os = "linux") {
            assert_eq!(hosts, json!(["auto", "pipewire", "pulseaudio", "alsa"]));
        } else {
            assert_eq!(hosts, json!(["auto"]));
        }
    }

    #[test]
    fn the_webview_picks_an_audio_host_and_reads_it_back() {
        let dir = tempfile::tempdir().unwrap();
        let (window, _audio_engine) = main_window(&dir);

        let default = invoke(&window, "settings_get", json!({"key": "audio.host"}));
        let set = invoke(
            &window,
            "settings_set",
            json!({"key": "audio.host", "value": "pulseaudio"}),
        );
        let unknown = invoke(
            &window,
            "settings_set",
            json!({"key": "audio.host", "value": "jack"}),
        );
        let host = invoke(&window, "settings_get", json!({"key": "audio.host"}));

        assert_eq!(default, json!("auto"));
        assert_eq!(set, Value::Null);
        assert_eq!(unknown["kind"], "invalid");
        assert_eq!(host, json!("pulseaudio"));
        let audio_engine = window.state::<Option<Arc<AudioEngine>>>();
        assert_eq!(
            audio_engine.as_ref().unwrap().outputs().host(),
            AudioHost::PulseAudio
        );
    }

    #[test]
    fn a_clock_that_the_webview_picks_is_stored_and_reaches_the_engine_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::new(1));
        let toasts = Arc::new(Toasts::new(Arc::clone(&store)));
        let audio_engine = null_engine(&store, &toasts);
        let window = window_with(&dir, Some(Arc::clone(&audio_engine)), toasts);

        let set = invoke(
            &window,
            "settings_set",
            json!({"key": "audio.clock", "value": "host:interface"}),
        );
        let stored = invoke(&window, "settings_get", json!({"key": "audio.clock"}));

        assert_eq!(set, Value::Null);
        assert_eq!(stored, json!("host:interface"));
        let offered = state_of(&store, clock::INTERFACE);
        // Other tests in this process have devices open too.
        let mut devices = offered["devices"].as_array().unwrap().iter();
        assert!(devices.any(|device| device["id"] == "host:interface"));
    }

    #[test]
    fn a_clock_picked_while_the_app_runs_without_an_engine_is_stored() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::new(1));
        let window = window_with(&dir, None, Arc::new(Toasts::new(Arc::clone(&store))));

        let set = invoke(
            &window,
            "settings_set",
            json!({"key": "audio.clock", "value": "timer"}),
        );
        let stored = invoke(&window, "settings_get", json!({"key": "audio.clock"}));

        assert_eq!(set, Value::Null);
        assert_eq!(stored, json!("timer"));
    }

    #[test]
    fn a_host_picked_while_the_app_runs_without_an_engine_is_stored_and_a_toast_says_when_it_applies()
     {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::new(1));
        let window = window_with(&dir, None, Arc::new(Toasts::new(Arc::clone(&store))));

        let set = invoke(
            &window,
            "settings_set",
            json!({"key": "audio.host", "value": "alsa"}),
        );
        let host = invoke(&window, "settings_get", json!({"key": "audio.host"}));

        assert_eq!(set, Value::Null);
        assert_eq!(host, json!("alsa"));
        assert_eq!(
            open_toasts(&store)[0]["messageKey"],
            "audio_host_next_start"
        );
    }

    fn open_toasts(store: &Store) -> Value {
        state_of(store, toasts::INTERFACE)["open"].clone()
    }

    fn state_of(store: &Store, interface: &str) -> Value {
        let messages = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(store.subscribe(1).messages());
        let Some(StoreMessage::Snapshot { entries, .. }) = messages.into_iter().next() else {
            panic!("expected a snapshot");
        };
        entries
            .into_iter()
            .find(|entry| entry.interface == interface)
            .map(|entry| Value::Object(entry.state))
            .unwrap_or_default()
    }

    #[test]
    fn two_quick_host_picks_move_the_output_in_the_order_they_were_stored() {
        let dir = tempfile::tempdir().unwrap();
        let settings = open_settings(&dir);
        let moves = Arc::new(Mutex::new(Vec::new()));
        let (first_moving, first_is_moving) = mpsc::channel();

        let first = thread::spawn({
            let settings = Arc::clone(&settings);
            let moves = Arc::clone(&moves);
            move || {
                change_audio_host(&settings, text("pulseaudio"), |host| {
                    first_moving.send(()).unwrap();
                    thread::sleep(Duration::from_millis(200));
                    moves.lock().unwrap().push(host);
                })
            }
        });
        first_is_moving.recv().unwrap();
        change_audio_host(&settings, text("alsa"), |host| {
            moves.lock().unwrap().push(host);
        })
        .unwrap();
        first.join().unwrap().unwrap();

        assert_eq!(settings.audio_host().unwrap(), AudioHost::Alsa);
        assert_eq!(
            *moves.lock().unwrap(),
            [AudioHost::PulseAudio, AudioHost::Alsa]
        );
    }

    fn text(value: &str) -> SettingValue {
        SettingValue::Text(value.to_owned())
    }

    #[test]
    fn the_webview_gets_a_typed_error_for_a_value_outside_the_range() {
        let dir = tempfile::tempdir().unwrap();
        let (window, _audio_engine) = main_window(&dir);

        let too_small = invoke(
            &window,
            "settings_set",
            json!({"key": "audio.bufferFrames", "value": 16}),
        );
        let wrong_type = invoke(
            &window,
            "settings_set",
            json!({"key": "updates.autoCheck", "value": "yes"}),
        );
        let fallback = invoke(
            &window,
            "settings_set",
            json!({"key": "secrets.fileFallback", "value": true}),
        );
        let fractional = invoke(
            &window,
            "settings_set",
            json!({"key": "audio.bufferFrames", "value": 2.5}),
        );
        let too_big = invoke(
            &window,
            "settings_set",
            json!({"key": "audio.bufferFrames", "value": 3_000_000_000_i64}),
        );

        assert_eq!(too_small["kind"], "invalid");
        assert_eq!(wrong_type["kind"], "invalid");
        assert_eq!(fractional["kind"], "invalid");
        assert_eq!(too_big["kind"], "invalid");
        assert_eq!(
            fallback,
            json!({"kind": "readOnly", "message": "secrets.fileFallback"})
        );
    }

    #[test]
    fn the_webview_cannot_name_a_key_outside_the_list_or_send_a_value_that_is_no_setting() {
        let dir = tempfile::tempdir().unwrap();
        let (window, _audio_engine) = main_window(&dir);

        for (command, args) in [
            ("settings_get", json!({"key": "firstRunComplete"})),
            (
                "settings_set",
                json!({"key": "firstRunComplete", "value": "1"}),
            ),
            (
                "settings_set",
                json!({"key": "audio.bufferFrames", "value": null}),
            ),
            (
                "settings_set",
                json!({"key": "audio.clock", "value": ["timer"]}),
            ),
        ] {
            let reply = invoke(&window, command, args.clone());
            assert!(reply.is_string(), "{command} {args}: {reply}");
        }
        assert_eq!(
            invoke(
                &window,
                "settings_get",
                json!({"key": "audio.bufferFrames"})
            ),
            json!(256)
        );
    }
}
