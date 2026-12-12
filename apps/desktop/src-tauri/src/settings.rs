//! The UI reads and changes the global settings through these commands. A key outside the list
//! or a value of the wrong type is refused while the arguments are read, before the settings see
//! it. The store carries every change to the webviews.

use std::sync::Arc;

use streamline_core::settings::{SettingKey, SettingValue, Settings, SettingsError};
use tauri::State;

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
/// and so is `secrets.fileFallback`, which only `secret_choose_fallback` changes.
#[tauri::command]
pub async fn settings_set(
    settings: State<'_, Arc<Settings>>,
    key: SettingKey,
    value: SettingValue,
) -> Result<(), SettingsError> {
    let settings = Arc::clone(&settings);
    blocking(move || settings.set(key, value)).await
}

/// The database reads wait for the reader connection, and a change waits for the DB writer.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .expect("the settings work does not panic")
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use streamline_core::store::Store;
    use streamline_db::Writer;
    use tauri::ipc::{CallbackFn, InvokeBody};
    use tauri::test::{INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder, mock_context};
    use tauri::webview::InvokeRequest;
    use tauri::{WebviewWindow, WebviewWindowBuilder};
    use tempfile::TempDir;

    use super::*;
    use crate::ipc::WEBVIEW_ORIGIN;

    fn main_window(dir: &TempDir) -> WebviewWindow<MockRuntime> {
        let path = dir.path().join("streamline.db");
        let settings = Arc::new(
            Settings::open(
                Arc::new(Store::new(1)),
                Arc::new(Writer::spawn(streamline_db::open(&path).unwrap())),
                streamline_db::open(&path).unwrap(),
            )
            .unwrap(),
        );
        let app = mock_builder()
            .manage(settings)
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
        let window = main_window(&dir);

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
    fn the_webview_gets_a_typed_error_for_a_value_outside_the_range() {
        let dir = tempfile::tempdir().unwrap();
        let window = main_window(&dir);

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
        let window = main_window(&dir);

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
