//! The commands that start and stop the encoders.

use std::sync::Arc;

use streamline_broadcast::encoders::{EncoderError, Encoders, EnteredPassword};
use tauri::{AppHandle, Manager, Runtime, State};

use crate::encoder_configs::EncoderConfigs;

/// Starts the stream of the encoder that is saved under this id, in place of a running one. A
/// stream that the server refuses for good (a wrong password, a forbidden source, no such mount)
/// stops its encoder and is gone.
///
/// `entered` is what the user entered for this start, for the server they were shown. A reconnect
/// and a restart of the running encoder use it again on that server, and it goes when the encoder
/// stops or another password is saved. Without it the stream reads the password that is stored for
/// its server. When there is none, the encoder stops and the answer is `noPassword`: ask the user,
/// and start with what they enter.
///
/// Returns whether the encoder started. It did not when it was stopped while the keychain waited
/// on its unlock prompt.
#[tauri::command]
pub async fn encoder_start(
    encoders: State<'_, Arc<Encoders>>,
    configs: State<'_, Arc<EncoderConfigs>>,
    encoder_id: String,
    entered: Option<EnteredPassword>,
) -> Result<bool, EncoderError> {
    let configs = Arc::clone(&configs);
    let config = blocking(move || configs.get(&encoder_id)).await?;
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
        CaseIgnoringKeychain, HACKME_HEADER, Host, config, fake_icecast, host, host_with,
        host_with_keychain, null_engine, open_toasts, server,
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
        let configs = EncoderConfigs::new(
            Arc::clone(&host.db_writer),
            streamline_db::open(&host.db_path).unwrap(),
        );
        let app = mock_builder()
            .manage(Arc::new(configs))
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
            json!({ "encoderId": "main", "server": server(host.port), "password": password }),
        )
        .unwrap();
    }

    /// Saves the encoder `main` as the webview does. Without `changes` it streams to `port` of the
    /// host.
    fn save_encoder(host: &Host, changes: Value) {
        let mut encoder = serde_json::to_value(config(host.port, "/live")).unwrap();
        encoder["name"] = json!("Main");
        for (field, value) in changes.as_object().unwrap() {
            encoder[field] = value.clone();
        }
        invoke(host, "encoder_save", json!({ "encoder": encoder })).unwrap();
    }

    fn start(host: &Host) -> Result<Value, Value> {
        invoke(host, "encoder_start", json!({ "encoderId": "main" }))
    }

    /// What starts nothing: no server gets a password, and the user is asked for one.
    fn no_password() -> Result<Value, Value> {
        Err(json!({"kind": "noPassword"}))
    }

    #[test]
    fn a_stored_password_does_not_go_along_when_the_server_of_the_encoder_is_changed() {
        let host = host();
        save_encoder(&host, json!({}));
        save_password(&host, "hackme");
        let (other_port, other_server) = fake_icecast("HTTP/1.1 100 Continue");

        for change in [
            json!({ "port": other_port }),
            json!({ "host": "localhost" }),
            json!({ "tls": true }),
            // What the webview could once pick itself.
            json!({ "port": other_port, "passwordRef": "encoder:main" }),
        ] {
            save_encoder(&host, change.clone());
            assert_eq!(start(&host), no_password(), "{change}");
        }

        assert!(
            other_server
                .recv_timeout(Duration::from_millis(200))
                .is_err()
        );
        save_encoder(&host, json!({ "mount": "/other", "username": "source" }));
        assert_eq!(start(&host), Ok(json!(true)));
        assert!(host.next_head().contains(HACKME_HEADER));
    }

    #[test]
    fn a_password_that_was_saved_for_tls_does_not_go_out_in_the_clear() {
        let host = host();
        save_encoder(&host, json!({ "tls": true }));
        let mut over_tls = json!(server(host.port));
        over_tls["tls"] = json!(true);
        invoke(
            &host,
            "secret_store",
            json!({ "encoderId": "main", "server": over_tls, "password": "hackme" }),
        )
        .unwrap();

        save_encoder(&host, json!({ "tls": false }));

        assert_eq!(start(&host), no_password());
    }

    #[test]
    fn a_running_encoder_does_not_take_its_password_to_another_server() {
        let host = host();
        save_encoder(&host, json!({}));
        save_password(&host, "hackme");
        assert_eq!(start(&host), Ok(json!(true)));
        host.next_head();
        let (other_port, other_server) = fake_icecast("HTTP/1.1 100 Continue");

        save_encoder(&host, json!({ "port": other_port }));

        assert_eq!(start(&host), no_password());
        assert!(
            other_server
                .recv_timeout(Duration::from_millis(200))
                .is_err()
        );
    }

    #[test]
    fn another_encoder_does_not_get_the_password() {
        let host = host();
        save_encoder(&host, json!({}));
        save_password(&host, "hackme");
        save_encoder(
            &host,
            json!({ "encoderId": "second", "passwordRef": "encoder:main" }),
        );

        let second = invoke(&host, "encoder_start", json!({ "encoderId": "second" }));

        assert_eq!(second, no_password());
    }

    /// The keychain of Windows ignores case, so `main` and `MAIN` are one entry there.
    #[test]
    fn an_id_that_only_differs_in_case_does_not_get_the_password() {
        let host = host_with_keychain(true, Box::new(CaseIgnoringKeychain::default()));
        let (other_port, other_server) = fake_icecast("HTTP/1.1 100 Continue");
        save_encoder(&host, json!({}));
        save_encoder(&host, json!({ "encoderId": "MAIN", "port": other_port }));
        invoke(
            &host,
            "secret_store",
            json!({ "encoderId": "MAIN", "server": server(other_port), "password": "planted" }),
        )
        .unwrap();

        assert_eq!(start(&host), no_password());
        save_password(&host, "hackme");
        let twin = invoke(&host, "encoder_start", json!({ "encoderId": "MAIN" }));

        assert_eq!(twin, no_password());
        assert!(
            other_server
                .recv_timeout(Duration::from_millis(200))
                .is_err()
        );
        assert_eq!(start(&host), Ok(json!(true)));
        assert!(host.next_head().contains(HACKME_HEADER));
    }

    #[test]
    fn an_encoder_with_capitals_in_its_id_from_an_older_version_is_deleted_with_its_password() {
        let host = host();
        save_encoder(&host, json!({ "encoderId": "MAIN" }));
        let older = host.db_writer.write(|conn| {
            conn.execute(
                "UPDATE encoder_configs SET password_ref = 'encoder:MAIN'",
                [],
            )?;
            Ok(())
        });
        older.unwrap().blocking_recv().unwrap().unwrap();
        host.store_password(host.port, "hackme");

        let deleted = invoke(&host, "encoder_delete", json!({ "encoderId": "MAIN" }));

        assert_eq!(deleted, Ok(Value::Null));
        assert!(!host.has_password(host.port));
    }

    #[test]
    fn a_password_is_only_kept_for_an_encoder_that_is_saved() {
        let host = host();
        let args =
            json!({ "encoderId": "main", "server": server(host.port), "password": "hackme" });

        for command in ["secret_store", "secret_keep_in_memory"] {
            let refused = invoke(&host, command, args.clone()).unwrap_err();
            assert_eq!(refused["kind"], "invalid", "{command}: {refused}");
            assert!(!host.has_password(host.port), "{command}");
        }
        assert_eq!(open_toasts(&host.store), json!([]));

        save_encoder(&host, json!({}));
        for command in ["secret_store", "secret_keep_in_memory"] {
            assert!(invoke(&host, command, args.clone()).is_ok(), "{command}");
        }
    }

    #[test]
    fn a_password_that_is_entered_goes_to_the_server_the_user_was_shown_only() {
        let host = host();
        let (other_port, other_server) = fake_icecast("HTTP/1.1 100 Continue");
        save_encoder(&host, json!({ "port": other_port }));
        let entered =
            json!({ "password": "hackme", "server": server(host.port), "remember": true });

        let refused = invoke(
            &host,
            "encoder_start",
            json!({ "encoderId": "main", "entered": entered }),
        );
        save_encoder(&host, json!({}));
        let started = invoke(
            &host,
            "encoder_start",
            json!({ "encoderId": "main", "entered": entered }),
        );

        assert_eq!(refused, no_password());
        assert!(
            other_server
                .recv_timeout(Duration::from_millis(200))
                .is_err()
        );
        assert_eq!(started, Ok(json!(true)));
        assert!(host.next_head().contains(HACKME_HEADER));
    }

    #[test]
    fn a_restart_goes_on_with_the_entered_password_until_another_is_saved() {
        let host = host();
        save_encoder(&host, json!({}));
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
        save_encoder(&host, json!({}));
        host.head_of_a_start(Some("hackme"));

        invoke(
            &host,
            "secret_keep_in_memory",
            json!({ "encoderId": "main", "server": server(host.port), "password": "hackme-kept" }),
        )
        .unwrap();

        assert!(!host.head_of_a_start(None).contains(HACKME_HEADER));
    }

    #[test]
    fn a_password_that_is_saved_for_another_encoder_leaves_the_entered_one_alone() {
        let host = host();
        save_encoder(&host, json!({ "encoderId": "second" }));
        host.head_of_a_start(Some("hackme"));

        invoke(
            &host,
            "secret_store",
            json!({ "encoderId": "second", "server": server(host.port), "password": "hackme-second" }),
        )
        .unwrap();

        assert!(host.head_of_a_start(None).contains(HACKME_HEADER));
    }

    #[test]
    fn a_password_that_is_saved_replaces_the_remembered_one() {
        let host = host();
        save_encoder(&host, json!({}));
        host.start_and_remember(config(host.port, "/live"), "hackme");
        host.next_head();

        save_password(&host, "hackme-saved");

        assert!(!host.head_of_a_start(None).contains(HACKME_HEADER));
        host.encoders.stop("main");
        assert!(!host.head_of_a_start(None).contains(HACKME_HEADER));
    }

    #[test]
    fn at_quit_the_app_stops_its_encoders_and_its_engine() {
        let host = host_with(false);
        let silent_server = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = silent_server.local_addr().unwrap().port();
        host.store_password(port, "hackme");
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
    fn the_webview_starts_and_stops_a_stream_by_its_id_alone_and_reads_why_it_was_refused() {
        let host = host();
        let args = json!({ "encoderId": "main" });

        let unknown = invoke(&host, "encoder_start", args.clone());
        save_encoder(&host, json!({}));
        save_password(&host, "hackme");
        let started = invoke(&host, "encoder_start", args.clone());
        let running = host.encoders.is_running("main");
        let stopped = invoke(&host, "encoder_stop", args);

        assert_eq!(
            unknown,
            Err(json!({"kind": "failed", "message": "no encoder is saved under this id"}))
        );
        assert_eq!(started, Ok(json!(true)));
        assert!(running);
        assert_eq!(stopped, Ok(Value::Null));
        assert!(!host.encoders.is_running("main"));
    }
}
