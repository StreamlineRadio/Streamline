//! The commands that start and stop the encoders.

use std::sync::Arc;

use streamline_broadcast::encoders::{EncoderError, Encoders, EnteredPassword, StreamConfig};
use tauri::{AppHandle, Manager, Runtime, State};

/// Starts the stream of `config`, in place of a running one with the same encoder id. A stream
/// that the server refuses for good (a wrong password, a forbidden source, no such mount) stops
/// its encoder and is gone.
///
/// `entered` is what the user entered for this start. A reconnect and a restart of the running
/// encoder use it again, and it goes when the encoder stops or another password is saved. Without
/// it the stream reads the stored password. When that gives none, the encoder stops and the answer
/// is `noPassword`: ask the user, and start with what they enter.
///
/// Returns whether the encoder started. It did not when it was stopped while the keychain waited
/// on its unlock prompt.
#[tauri::command]
pub async fn encoder_start(
    encoders: State<'_, Arc<Encoders>>,
    config: StreamConfig,
    entered: Option<EnteredPassword>,
) -> Result<bool, EncoderError> {
    encoders.start_and_wait(config, entered).await
}

/// Stops the stream and the encoder. An id that isn't running is left alone.
#[tauri::command]
pub async fn encoder_stop<R: Runtime>(app: AppHandle<R>, encoder_id: String) {
    let encoders = Arc::clone(&app.state::<Arc<Encoders>>());
    blocking(move || encoders.stop(&encoder_id)).await
}

/// Stopping an encoder waits for its thread to flush.
pub(crate) async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .expect("the encoder work does not panic")
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    use serde_json::{Value, json};
    use streamline_broadcast::test_host::{
        HACKME_HEADER, Host, PASSWORD_REF, SOURCE_TIMEOUT, config, fake_icecast, host, host_with,
        null_engine,
    };
    use streamline_core::health::Health;
    use streamline_core::lifecycle::Lifecycle;
    use streamline_core::onair::OnAir;
    use streamline_core::store::Store;
    use streamline_core::toasts::Toasts;
    use tauri::ipc::{CallbackFn, InvokeBody};
    use tauri::test::{INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder, mock_context};
    use tauri::webview::InvokeRequest;

    use super::*;

    const ANSWER_TIMEOUT: Duration = Duration::from_secs(10);

    /// Sends a command as the webview does, to an app with the encoders of `host`.
    fn invoke(host: &Host, command: &str, args: Value) -> Result<Value, Value> {
        let app = mock_builder()
            .manage(Arc::clone(&host.encoders))
            .manage(Arc::clone(&host.secrets))
            .manage(Arc::new(Toasts::new(Arc::clone(&host.store))))
            .invoke_handler(crate::ipc::builder::<MockRuntime>().invoke_handler())
            .build(mock_context(tauri::test::noop_assets()))
            .expect("mock app builds");
        let window = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .expect("mock webview builds");
        let request = InvokeRequest {
            cmd: command.into(),
            callback: CallbackFn(0),
            error: CallbackFn(1),
            url: crate::ipc::WEBVIEW_ORIGIN.parse().unwrap(),
            body: InvokeBody::Json(args),
            headers: Default::default(),
            invoke_key: INVOKE_KEY.to_string(),
        };
        // `get_ipc_response` itself waits without a limit.
        let (answered, answer) = mpsc::channel();
        thread::spawn(move || answered.send(get_ipc_response(&window, request)));
        answer
            .recv_timeout(ANSWER_TIMEOUT)
            .unwrap_or_else(|err| panic!("no answer from {command}: {err}"))
            .map(|body| body.deserialize::<Value>().unwrap())
    }

    /// Saves a password in the edit dialog of the encoder.
    fn save_password(host: &Host, password: &str) {
        invoke(
            host,
            "secret_store",
            json!({ "secretRef": PASSWORD_REF, "password": password }),
        )
        .unwrap();
    }

    #[test]
    fn a_restart_goes_on_with_the_entered_password_until_another_is_saved() {
        let host = host();
        host.head_of_a_start(Some("hackme"));

        for restart in ["the first restart", "the second restart"] {
            let head = host.head_of_a_start(None);
            assert!(head.contains(HACKME_HEADER), "{restart}: {head}");
        }
        save_password(&host, "hackme-saved");

        assert!(!host.head_of_a_start(None).contains(HACKME_HEADER));
    }

    #[test]
    fn a_restart_goes_on_with_the_entered_password_until_another_is_kept_in_memory() {
        let host = host();
        host.head_of_a_start(Some("hackme"));

        invoke(
            &host,
            "secret_keep_in_memory",
            json!({ "secretRef": PASSWORD_REF, "password": "hackme-kept" }),
        )
        .unwrap();

        assert!(!host.head_of_a_start(None).contains(HACKME_HEADER));
    }

    #[test]
    fn a_password_that_is_saved_for_another_encoder_leaves_the_entered_one_alone() {
        let host = host();
        host.head_of_a_start(Some("hackme"));

        invoke(
            &host,
            "secret_store",
            json!({ "secretRef": "encoder:second", "password": "hackme-second" }),
        )
        .unwrap();

        assert!(host.head_of_a_start(None).contains(HACKME_HEADER));
    }

    #[test]
    fn a_password_that_is_saved_replaces_the_remembered_one() {
        let host = host();
        let (port, sources) = fake_icecast("HTTP/1.1 100 Continue");
        host.start_and_remember(config(port, "/live"), "hackme");
        sources.recv_timeout(SOURCE_TIMEOUT).unwrap();

        save_password(&host, "hackme-saved");

        assert!(!host.head_of_a_start(None).contains(HACKME_HEADER));
        host.encoders.stop("main");
        assert!(!host.head_of_a_start(None).contains(HACKME_HEADER));
    }

    #[test]
    fn at_quit_the_app_stops_its_encoders_and_its_engine() {
        let host = host_with(false);
        host.store_password("hackme");
        let silent_server = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = silent_server.local_addr().unwrap().port();
        let store = Arc::new(Store::new(1));
        let lifecycle = Lifecycle::new();
        let toasts = Arc::new(Toasts::new(Arc::clone(&store)));
        let running_engine = null_engine(&store, &toasts);
        let audio_engine = Arc::clone(&running_engine);
        crate::stop_audio_at_quit(&lifecycle, Some(running_engine));
        let encoders = crate::start_encoders(
            &lifecycle,
            Encoders::new(
                Some(Arc::clone(&audio_engine)),
                Arc::clone(&host.secrets),
                Arc::new(Health::new(Arc::clone(&store))),
                toasts,
                Arc::new(OnAir::new(Arc::clone(&store))),
                store,
                host.runtime.handle().clone(),
            ),
        );
        let _entered = host.runtime.enter();
        encoders.start(config(port, "/live"), None).unwrap();

        lifecycle.shutdown();

        assert!(!encoders.is_running("main"));
        assert_eq!(
            encoders.start(config(port, "/live"), None).err(),
            Some(EncoderError::Quitting)
        );
        assert_eq!(
            audio_engine.add_tap(99).err().unwrap(),
            "the audio engine has stopped"
        );
    }

    #[test]
    fn the_webview_starts_and_stops_a_stream_and_reads_why_it_was_refused() {
        let host = host();
        host.store_password("hackme");
        let (port, _sources) = fake_icecast("HTTP/1.1 100 Continue");
        let mut config = json!({
            "encoderId": "main",
            "bitrateKbps": 128,
            "sampleRate": 48000,
            "channels": 2,
            "host": "127.0.0.1",
            "port": port,
            "tls": false,
            "mount": "no-slash",
            "passwordRef": PASSWORD_REF,
            "publicListing": false
        });

        let refused = invoke(&host, "encoder_start", json!({ "config": config }));
        config["mount"] = json!("/live");
        let started = invoke(&host, "encoder_start", json!({ "config": config }));
        let running = host.encoders.is_running("main");
        let stopped = invoke(&host, "encoder_stop", json!({ "encoderId": "main" }));

        assert_eq!(
            refused.unwrap_err(),
            json!({"kind": "invalid", "fields": [
                {"field": "mount", "error": {"kind": "invalidMount"}}
            ]})
        );
        assert_eq!(started, Ok(json!(true)));
        assert!(running);
        assert_eq!(stopped, Ok(Value::Null));
        assert!(!host.encoders.is_running("main"));
    }
}
