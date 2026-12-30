//! The commands that start and stop the encoders.

use std::sync::Arc;

use streamline_broadcast::encoders::{
    EncoderError, Encoders, EnteredPassword, started_with_password,
};
use tauri::{AppHandle, Manager, Runtime, State};

use crate::encoder_configs::{EncoderConfigs, RunConfig};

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
/// An encoder that records to files needs no password. Whether it can write its file shows in its
/// status.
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
    let encoders = Arc::clone(&encoders);
    let has_password = blocking(move || {
        configs.start(&encoder_id, |config| match config {
            RunConfig::Stream(config) => encoders.start(config, entered).map(Some),
            RunConfig::Recording(config) => encoders.start_recording(config).map(|()| None),
        })
    });
    match has_password.await? {
        Some(has_password) => started_with_password(has_password).await,
        None => Ok(true),
    }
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
    use std::path::Path;
    use std::sync::mpsc;
    use std::thread;
    use std::time::{Duration, Instant};

    use serde_json::{Value, json};
    use streamline_broadcast::encoders::recording::{RecordingConfig, RecordingFormat};
    use streamline_broadcast::test_host::{
        CaseIgnoringKeychain, HACKME_HEADER, Host, SOURCE_TIMEOUT, config, fake_icecast, host,
        host_with, host_with_keychain, null_engine, open_toasts, server, status,
    };
    use streamline_core::health::Health;
    use streamline_core::lifecycle::Lifecycle;
    use streamline_core::onair::OnAir;
    use streamline_core::routing::{Endpoint, Routing};
    use streamline_core::store::Store;
    use streamline_core::toasts::Toasts;
    use tauri::ipc::{CallbackFn, InvokeBody};
    use tauri::test::{INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder, mock_context};
    use tauri::webview::InvokeRequest;

    use super::*;
    use crate::encoder_configs::tests::saved_encoders;
    use crate::server_question::ServerQuestions;
    use crate::server_question::fake::FakeQuestion;

    const ANSWER_TIMEOUT: Duration = Duration::from_secs(10);

    /// The commands of an app with the encoders of a `Host`, as the webview calls them. The
    /// question about a password for another server goes to a stand-in, so no test shows one.
    #[derive(Clone)]
    struct Webview {
        configs: Arc<EncoderConfigs>,
        encoders: Arc<Encoders>,
        secrets: Arc<streamline_core::secrets::Secrets>,
        store: Arc<Store>,
        questions: Arc<ServerQuestions>,
        dialog: Arc<FakeQuestion>,
    }

    impl Webview {
        /// The user answers every question with `answer`.
        fn answering(host: &Host, answer: bool) -> Self {
            Self::asking(host, FakeQuestion::answering(answer))
        }

        fn asking(host: &Host, dialog: FakeQuestion) -> Self {
            let dialog = Arc::new(dialog);
            Self {
                configs: Arc::new(saved_encoders(&host.db_writer, &host.db_path)),
                encoders: Arc::clone(&host.encoders),
                secrets: Arc::clone(&host.secrets),
                store: Arc::clone(&host.store),
                questions: Arc::new(ServerQuestions::new(Box::new(Arc::clone(&dialog)))),
                dialog,
            }
        }

        /// Sends a command, and waits for the answer.
        fn invoke(&self, command: &str, args: Value) -> Result<Value, Value> {
            let app = mock_builder()
                .manage(Arc::clone(&self.configs))
                .manage(Arc::clone(&self.encoders))
                .manage(Arc::clone(&self.secrets))
                .manage(Arc::new(Toasts::new(Arc::clone(&self.store))))
                .manage(Arc::clone(&self.questions))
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
    }

    /// Sends a command as the webview does, to an app with the encoders of `host`.
    fn invoke(host: &Host, command: &str, args: Value) -> Result<Value, Value> {
        Webview::answering(host, false).invoke(command, args)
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
        try_to_save_encoder(host, changes).unwrap();
    }

    fn try_to_save_encoder(host: &Host, changes: Value) -> Result<Value, Value> {
        invoke(host, "encoder_save", main_encoder(host.port, changes))
    }

    /// What the webview sends to save the encoder `main`, which streams to this port.
    fn main_encoder(port: u16, changes: Value) -> Value {
        let mut encoder = serde_json::to_value(config(port, "/live")).unwrap();
        encoder["name"] = json!("Main");
        for (field, value) in changes.as_object().unwrap() {
            encoder[field] = value.clone();
        }
        json!({ "encoder": encoder })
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

    /// Plays a layout with the bus `talk`.
    fn play_with_talk(host: &Host) {
        let with_talk = Routing {
            buses: vec!["talk".parse().unwrap()],
            ..Routing::default()
        };
        let audio_engine = host.audio_engine.as_deref().unwrap();
        audio_engine.set_players(Vec::new(), &with_talk);
    }

    #[track_caller]
    fn assert_hears_what_is_saved(host: &Host, webview: &Webview) {
        let saved = webview.invoke("encoder_list", json!({})).unwrap()[0]["input"].clone();
        let deadline = Instant::now() + Duration::from_secs(2);
        while status(&host.store, "main")["input"] != saved {
            assert!(Instant::now() < deadline, "it doesn't hear {saved}");
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn an_encoder_hears_the_input_that_was_saved_last_also_when_a_save_overlaps_its_start() {
        let host = host();
        play_with_talk(&host);
        save_encoder(&host, json!({}));
        save_password(&host, "hackme");
        let webview = Webview::answering(&host, false);
        // Without the lock of `EncoderConfigs` one of the first goes wrong.
        for round in 0..20 {
            let starting = {
                let webview = webview.clone();
                let main = json!({ "encoderId": "main" });
                thread::spawn(move || webview.invoke("encoder_start", main))
            };
            let node = ["bus:talk", "host:master"][round % 2];
            let input = json!({ "input": { "node": node, "port": "out" } });
            let saved = webview.invoke("encoder_save", main_encoder(host.port, input));
            saved.unwrap();
            assert_eq!(starting.join().unwrap(), Ok(json!(true)));
            assert_hears_what_is_saved(&host, &webview);
            host.encoders.stop("main");
        }
    }

    #[test]
    fn saving_another_input_changes_what_a_running_encoder_hears_and_its_stream_goes_on() {
        let host = host();
        play_with_talk(&host);
        save_encoder(&host, json!({}));
        save_password(&host, "hackme");
        assert_eq!(start(&host), Ok(json!(true)));
        let mut source = host.next_source();
        let input = json!({ "node": "bus:talk", "port": "out" });

        save_encoder(&host, json!({ "input": input }));

        let deadline = Instant::now() + ANSWER_TIMEOUT;
        while status(&host.store, "main")["input"] != input {
            assert!(Instant::now() < deadline, "the encoder has its old input");
            thread::sleep(Duration::from_millis(10));
        }
        source.read(1_000);
        assert!(host.no_source_within(Duration::from_millis(100)));

        let monitor = json!({ "node": "host:monitor", "port": "out" });
        let refused = try_to_save_encoder(&host, json!({ "input": monitor }));
        assert_eq!(
            refused.unwrap_err()["fields"],
            json!([{"field": "input", "error": {"kind": "notForAir"}}])
        );
        assert_eq!(status(&host.store, "main")["input"], input);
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

    /// The dialogs can't save a recording yet, so it goes straight into the table.
    fn save_recording(host: &Host, config: &RecordingConfig) {
        let row = config.row();
        let saved = host
            .db_writer
            .write(move |conn| streamline_db::encoder_configs::save(conn, &row));
        saved.unwrap().blocking_recv().unwrap().unwrap();
    }

    fn recording(folder: &Path) -> RecordingConfig {
        RecordingConfig {
            name: "Recording".to_owned(),
            input: Endpoint::master(),
            encoder_id: "recording".to_owned(),
            format: RecordingFormat::Flac,
            bitrate_kbps: 128,
            sample_rate: 48_000,
            channels: 2,
            path_template: folder.join("show.{format}").to_str().unwrap().to_owned(),
            rotate_every_minutes: Some(60),
            rotate_every_megabytes: None,
        }
    }

    #[test]
    fn a_saved_recording_is_started_and_stopped_like_a_stream() {
        let host = host();
        let folder = tempfile::tempdir().unwrap();
        save_recording(&host, &recording(folder.path()));
        let args = json!({ "encoderId": "recording" });

        assert_eq!(
            invoke(&host, "encoder_start", args.clone()),
            Ok(json!(true))
        );
        let deadline = Instant::now() + ANSWER_TIMEOUT;
        while status(&host.store, "recording")["state"] != "live" {
            assert!(Instant::now() < deadline, "it never recorded");
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(invoke(&host, "encoder_stop", args.clone()), Ok(Value::Null));

        assert_eq!(status(&host.store, "recording")["state"], "stopped");
        let recorded = std::fs::read(folder.path().join("show.flac")).unwrap();
        assert!(recorded.starts_with(b"fLaC"));
        assert_eq!(invoke(&host, "encoder_list", json!({})), Ok(json!([])));

        assert_eq!(
            invoke(&host, "encoder_delete", args.clone()),
            Ok(Value::Null)
        );
        assert_eq!(status(&host.store, "recording"), Value::Null);
        assert_eq!(
            invoke(&host, "encoder_start", args).unwrap_err()["kind"],
            "failed"
        );
    }

    #[test]
    fn a_recording_keeps_no_password() {
        let host = host();
        let folder = tempfile::tempdir().unwrap();
        save_recording(&host, &recording(folder.path()));

        let refused = invoke(
            &host,
            "secret_store",
            json!({ "encoderId": "recording", "server": server(host.port), "password": "hackme" }),
        );

        assert_eq!(refused.unwrap_err()["kind"], "invalid");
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
            audio_engine.add_master_tap(99).err().unwrap(),
            "the audio engine has stopped"
        );
    }

    /// What the webview sends to use the stored password of `main` for the server on `port`.
    fn use_for(port: u16) -> Value {
        json!({ "encoderId": "main", "server": server(port) })
    }

    /// The port that the stored password of `main` is for, as the host says.
    fn stored_port(webview: &Webview) -> Value {
        let stored = webview
            .invoke("secret_server", json!({ "encoderId": "main" }))
            .unwrap();
        stored["port"].clone()
    }

    #[test]
    fn the_host_says_which_server_the_stored_password_is_for_and_nothing_else() {
        let host = host();
        let webview = Webview::answering(&host, false);
        save_encoder(&host, json!({}));

        let none = webview.invoke("secret_server", json!({ "encoderId": "main" }));
        save_password(&host, "hackme");
        let stored = webview.invoke("secret_server", json!({ "encoderId": "main" }));
        let unknown = webview.invoke("secret_server", json!({ "encoderId": "other" }));

        assert_eq!(none, Ok(Value::Null));
        assert_eq!(stored, Ok(json!(server(host.port))));
        assert_eq!(unknown.unwrap_err()["kind"], "invalid");
        assert!(!stored.unwrap().to_string().contains("hackme"));
    }

    /// The user answers the question for `port` while the test waits for it, as the message of the
    /// system does: the command only returns after the answer.
    fn ask_and_answer(webview: &Webview, port: u16, answer: bool) -> Result<Value, Value> {
        let asked_before = webview.dialog.asked().len();
        thread::scope(|scope| {
            let asking = scope.spawn(|| {
                webview
                    .clone()
                    .invoke("secret_use_for_server", use_for(port))
            });
            while webview.dialog.asked().len() == asked_before {
                thread::sleep(Duration::from_millis(5));
            }
            webview.dialog.answer(answer);
            asking.join().unwrap()
        })
    }

    #[test]
    fn after_a_yes_the_stored_password_goes_to_the_new_server_at_the_save_and_the_question_names_both()
     {
        let host = host();
        let webview = Webview::answering(&host, true);
        save_encoder(&host, json!({}));
        save_password(&host, "hackme");
        let (other_port, other_server) = fake_icecast("HTTP/1.1 100 Continue");

        let answer = webview.invoke("secret_use_for_server", use_for(other_port));

        assert_eq!(answer, Ok(json!(true)));
        let asked = webview.dialog.asked();
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].from().port, host.port);
        assert_eq!(asked[0].to().port, other_port);
        assert_eq!(
            stored_port(&webview),
            json!(host.port),
            "a yes alone moves nothing"
        );
        save_encoder(&host, json!({ "port": other_port }));
        assert_eq!(stored_port(&webview), json!(other_port));
        assert_eq!(start(&host), Ok(json!(true)));
        let head = other_server.recv_timeout(SOURCE_TIMEOUT).unwrap().head;
        assert!(head.contains(HACKME_HEADER), "{head}");
        save_encoder(&host, json!({}));
        assert_eq!(start(&host), no_password());
    }

    #[test]
    fn a_yes_moves_nothing_while_the_encoder_stays_on_its_server() {
        let host = host();
        let webview = Webview::answering(&host, true);
        save_encoder(&host, json!({}));
        save_password(&host, "hackme");
        let (other_port, _other_server) = fake_icecast("HTTP/1.1 100 Continue");

        webview
            .invoke("secret_use_for_server", use_for(other_port))
            .unwrap();
        save_encoder(&host, json!({ "name": "Renamed" }));

        assert_eq!(stored_port(&webview), json!(host.port));
        assert_eq!(start(&host), Ok(json!(true)));
        assert!(host.next_head().contains(HACKME_HEADER));
    }

    #[test]
    fn a_save_with_another_server_than_the_yes_gets_the_password_nowhere_and_uses_up_the_yes() {
        let host = host();
        let webview = Webview::answering(&host, true);
        save_encoder(&host, json!({}));
        save_password(&host, "hackme");
        let (asked_port, asked_server) = fake_icecast("HTTP/1.1 100 Continue");
        let (script_port, script_server) = fake_icecast("HTTP/1.1 100 Continue");
        webview
            .invoke("secret_use_for_server", use_for(asked_port))
            .unwrap();

        save_encoder(&host, json!({ "port": script_port }));

        assert_eq!(stored_port(&webview), json!(host.port));
        assert_eq!(start(&host), no_password());
        save_encoder(&host, json!({ "port": asked_port }));
        assert_eq!(stored_port(&webview), json!(host.port));
        assert_eq!(start(&host), no_password());
        for server in [asked_server, script_server] {
            assert!(server.recv_timeout(Duration::from_millis(200)).is_err());
        }
    }

    #[test]
    fn a_host_name_has_no_case_for_the_server_of_the_yes() {
        let host = host();
        let webview = Webview::answering(&host, true);
        save_encoder(&host, json!({}));
        save_password(&host, "hackme");
        let (other_port, _other_server) = fake_icecast("HTTP/1.1 100 Continue");
        webview
            .invoke(
                "secret_use_for_server",
                json!({ "encoderId": "main", "server": { "host": "localhost", "port": other_port, "tls": false } }),
            )
            .unwrap();

        save_encoder(&host, json!({ "host": "LocalHost", "port": other_port }));

        assert_eq!(stored_port(&webview), json!(other_port));
    }

    #[test]
    fn a_yes_is_used_once() {
        let host = host();
        let webview = Webview::answering(&host, true);
        save_encoder(&host, json!({}));
        save_password(&host, "hackme");
        let (other_port, _other_server) = fake_icecast("HTTP/1.1 100 Continue");
        webview
            .invoke("secret_use_for_server", use_for(other_port))
            .unwrap();
        save_encoder(&host, json!({ "port": other_port }));
        assert_eq!(stored_port(&webview), json!(other_port));

        // The password is back for its first server by a saving of its own, and the encoder is saved
        // at the server of the yes again.
        save_encoder(&host, json!({}));
        save_password(&host, "hackme-again");
        save_encoder(&host, json!({ "port": other_port }));

        assert_eq!(stored_port(&webview), json!(host.port));
        assert_eq!(start(&host), no_password());
    }

    #[test]
    fn a_yes_that_was_cancelled_moves_nothing_at_the_save() {
        let host = host();
        let webview = Webview::answering(&host, true);
        save_encoder(&host, json!({}));
        save_password(&host, "hackme");
        let (other_port, other_server) = fake_icecast("HTTP/1.1 100 Continue");
        webview
            .invoke("secret_use_for_server", use_for(other_port))
            .unwrap();

        let cancelled = webview.invoke(
            "secret_cancel_use_for_server",
            json!({ "encoderId": "main" }),
        );
        save_encoder(&host, json!({ "port": other_port }));

        assert_eq!(cancelled, Ok(Value::Null));
        assert_eq!(stored_port(&webview), json!(host.port));
        assert_eq!(start(&host), no_password());
        assert!(
            other_server
                .recv_timeout(Duration::from_millis(200))
                .is_err()
        );
    }

    #[test]
    fn a_yes_lapses_when_the_password_changes() {
        let (other_port, _other_server) = fake_icecast("HTTP/1.1 100 Continue");
        for change in [
            |webview: &Webview, port: u16| {
                webview
                    .invoke(
                        "secret_store",
                        json!({ "encoderId": "main", "server": server(port), "password": "changed" }),
                    )
                    .unwrap();
            },
            |webview: &Webview, port: u16| {
                webview
                    .invoke(
                        "secret_keep_in_memory",
                        json!({ "encoderId": "main", "server": server(port), "password": "kept" }),
                    )
                    .unwrap();
            },
            |webview: &Webview, _| {
                webview
                    .invoke("secret_delete", json!({ "encoderId": "main" }))
                    .unwrap();
            },
        ] {
            let host = host();
            let webview = Webview::answering(&host, true);
            save_encoder(&host, json!({}));
            save_password(&host, "hackme");
            webview
                .invoke("secret_use_for_server", use_for(other_port))
                .unwrap();

            change(&webview, host.port);
            save_encoder(&host, json!({ "port": other_port }));

            assert_ne!(stored_port(&webview), json!(other_port));
            assert_eq!(start(&host), no_password());
        }
    }

    #[test]
    fn a_yes_is_for_the_encoder_that_asked_only() {
        let host = host();
        let webview = Webview::answering(&host, true);
        save_encoder(&host, json!({}));
        save_encoder(&host, json!({ "encoderId": "second" }));
        save_password(&host, "hackme");
        webview
            .invoke(
                "secret_store",
                json!({ "encoderId": "second", "server": server(host.port), "password": "hackme" }),
            )
            .unwrap();
        let (other_port, _other_server) = fake_icecast("HTTP/1.1 100 Continue");
        webview
            .invoke("secret_use_for_server", use_for(other_port))
            .unwrap();
        let port_of = |encoder_id: &str| {
            webview
                .invoke("secret_server", json!({ "encoderId": encoder_id }))
                .unwrap()["port"]
                .clone()
        };

        save_encoder(&host, json!({ "encoderId": "second", "port": other_port }));

        assert_eq!(port_of("second"), json!(host.port));
        assert_eq!(port_of("main"), json!(host.port));
        save_encoder(&host, json!({ "port": other_port }));
        assert_eq!(port_of("main"), json!(other_port));
        assert_eq!(port_of("second"), json!(host.port));
    }

    #[test]
    fn a_save_that_is_refused_keeps_the_yes_for_the_next_one() {
        let host = host();
        let webview = Webview::answering(&host, true);
        save_encoder(&host, json!({}));
        save_password(&host, "hackme");
        let (other_port, _other_server) = fake_icecast("HTTP/1.1 100 Continue");
        webview
            .invoke("secret_use_for_server", use_for(other_port))
            .unwrap();
        let mut unnamed = serde_json::to_value(config(other_port, "/live")).unwrap();
        unnamed["name"] = json!("");

        let refused = invoke(&host, "encoder_save", json!({ "encoder": unnamed }));

        assert_eq!(refused.unwrap_err()["kind"], "invalid");
        assert_eq!(stored_port(&webview), json!(host.port));
        save_encoder(&host, json!({ "port": other_port }));
        assert_eq!(stored_port(&webview), json!(other_port));
    }

    #[test]
    fn a_save_that_could_not_move_the_password_keeps_the_yes_for_the_next_one() {
        let host = host();
        let webview = Webview::answering(&host, true);
        save_encoder(&host, json!({}));
        save_password(&host, "hackme");
        let (other_port, _other_server) = fake_icecast("HTTP/1.1 100 Continue");
        webview
            .invoke("secret_use_for_server", use_for(other_port))
            .unwrap();
        let rename = |from: &str, to: &str| {
            let db = streamline_db::open(&host.db_path).unwrap();
            db.execute(&format!("ALTER TABLE {from} RENAME TO {to}"), [])
                .unwrap();
        };
        let mut encoder = serde_json::to_value(config(other_port, "/live")).unwrap();
        encoder["name"] = json!("Main");
        rename("secrets", "secrets_out_of_reach");

        let failed = invoke(&host, "encoder_save", json!({ "encoder": encoder }));

        rename("secrets_out_of_reach", "secrets");
        assert_eq!(failed.unwrap_err()["kind"], "failed");
        assert_eq!(stored_port(&webview), json!(host.port));
        save_encoder(&host, json!({ "port": other_port }));
        assert_eq!(stored_port(&webview), json!(other_port));
    }

    #[test]
    fn a_new_question_takes_the_place_of_the_yes_of_the_one_before() {
        let host = host();
        let webview = Webview::asking(&host, FakeQuestion::waiting());
        save_encoder(&host, json!({}));
        save_password(&host, "hackme");
        let (first_port, _first_server) = fake_icecast("HTTP/1.1 100 Continue");
        let (second_port, _second_server) = fake_icecast("HTTP/1.1 100 Continue");

        assert_eq!(ask_and_answer(&webview, first_port, true), Ok(json!(true)));
        assert_eq!(
            ask_and_answer(&webview, second_port, false),
            Ok(json!(false))
        );
        save_encoder(&host, json!({ "port": first_port }));
        assert_eq!(stored_port(&webview), json!(host.port));

        save_encoder(&host, json!({}));
        assert_eq!(ask_and_answer(&webview, first_port, true), Ok(json!(true)));
        assert_eq!(ask_and_answer(&webview, second_port, true), Ok(json!(true)));
        save_encoder(&host, json!({ "port": second_port }));
        assert_eq!(stored_port(&webview), json!(second_port));
    }

    #[test]
    fn after_a_no_nothing_changes() {
        let host = host();
        let webview = Webview::answering(&host, false);
        save_encoder(&host, json!({}));
        save_password(&host, "hackme");
        let (other_port, other_server) = fake_icecast("HTTP/1.1 100 Continue");

        let answer = webview.invoke("secret_use_for_server", use_for(other_port));

        assert_eq!(answer, Ok(json!(false)));
        assert_eq!(webview.dialog.asked().len(), 1);
        assert_eq!(stored_port(&webview), json!(host.port));
        save_encoder(&host, json!({ "port": other_port }));
        assert_eq!(start(&host), no_password());
        assert!(
            other_server
                .recv_timeout(Duration::from_millis(200))
                .is_err()
        );
        save_encoder(&host, json!({}));
        assert_eq!(start(&host), Ok(json!(true)));
        assert!(host.next_head().contains(HACKME_HEADER));
    }

    #[test]
    fn a_question_that_is_closed_without_an_answer_changes_nothing() {
        let host = host();
        let webview = Webview::asking(&host, FakeQuestion::waiting());
        save_encoder(&host, json!({}));
        save_password(&host, "hackme");
        let (other_port, _other_server) = fake_icecast("HTTP/1.1 100 Continue");

        let answer = thread::scope(|scope| {
            let asking = scope.spawn(|| {
                webview
                    .clone()
                    .invoke("secret_use_for_server", use_for(other_port))
            });
            while webview.dialog.asked().is_empty() {
                thread::sleep(Duration::from_millis(5));
            }
            webview.dialog.dismiss();
            asking.join().unwrap()
        });

        assert_eq!(answer, Ok(json!(false)));
        assert_eq!(stored_port(&webview), json!(host.port));
    }

    #[test]
    fn the_server_that_got_a_yes_is_the_one_the_password_goes_to_whatever_the_encoder_becomes() {
        let host = host();
        let webview = Webview::asking(&host, FakeQuestion::waiting());
        save_encoder(&host, json!({}));
        save_password(&host, "hackme");
        let (asked_port, asked_server) = fake_icecast("HTTP/1.1 100 Continue");
        let (script_port, script_server) = fake_icecast("HTTP/1.1 100 Continue");

        let answer = thread::scope(|scope| {
            let asking = scope.spawn(|| {
                webview
                    .clone()
                    .invoke("secret_use_for_server", use_for(asked_port))
            });
            while webview.dialog.asked().is_empty() {
                thread::sleep(Duration::from_millis(5));
            }
            // A script in the window changes the encoder while the question is open.
            save_encoder(&host, json!({ "port": script_port }));
            webview.dialog.answer(true);
            asking.join().unwrap()
        });

        assert_eq!(answer, Ok(json!(true)));
        assert_eq!(start(&host), no_password());
        assert!(
            script_server
                .recv_timeout(Duration::from_millis(200))
                .is_err()
        );
        save_encoder(&host, json!({ "port": asked_port }));
        assert_eq!(start(&host), Ok(json!(true)));
        let head = asked_server.recv_timeout(SOURCE_TIMEOUT).unwrap().head;
        assert!(head.contains(HACKME_HEADER), "{head}");
    }

    #[test]
    fn a_password_that_is_replaced_or_deleted_while_the_question_is_open_does_not_move() {
        let (other_port, _other_server) = fake_icecast("HTTP/1.1 100 Continue");
        for script in [
            |webview: &Webview, planted_port: u16| {
                webview
                    .invoke(
                        "secret_store",
                        json!({ "encoderId": "main", "server": server(planted_port), "password": "planted" }),
                    )
                    .unwrap();
            },
            |webview: &Webview, _| {
                webview
                    .invoke("secret_delete", json!({ "encoderId": "main" }))
                    .unwrap();
            },
        ] {
            let host = host();
            let webview = Webview::asking(&host, FakeQuestion::waiting());
            save_encoder(&host, json!({}));
            save_password(&host, "hackme");
            let planted_port = host.port.wrapping_add(1).max(1024);

            let answer = thread::scope(|scope| {
                let asking = scope.spawn(|| {
                    webview
                        .clone()
                        .invoke("secret_use_for_server", use_for(other_port))
                });
                while webview.dialog.asked().is_empty() {
                    thread::sleep(Duration::from_millis(5));
                }
                script(&webview, planted_port);
                webview.dialog.answer(true);
                asking.join().unwrap()
            });

            assert_eq!(answer.unwrap_err()["kind"], "invalid");
            let stored = webview
                .invoke("secret_server", json!({ "encoderId": "main" }))
                .unwrap();
            assert_ne!(stored["port"], json!(other_port), "{stored}");
        }
    }

    #[test]
    fn a_second_question_is_refused_while_the_first_is_open() {
        let host = host();
        let webview = Webview::asking(&host, FakeQuestion::waiting());
        save_encoder(&host, json!({}));
        save_encoder(&host, json!({ "encoderId": "second" }));
        save_password(&host, "hackme");
        let (other_port, _other_server) = fake_icecast("HTTP/1.1 100 Continue");
        let (third_port, _third_server) = fake_icecast("HTTP/1.1 100 Continue");
        webview
            .invoke(
                "secret_store",
                json!({ "encoderId": "second", "server": server(host.port), "password": "hackme" }),
            )
            .unwrap();

        let (first, second, same_again) = thread::scope(|scope| {
            let asking = scope.spawn(|| {
                webview
                    .clone()
                    .invoke("secret_use_for_server", use_for(other_port))
            });
            while webview.dialog.asked().is_empty() {
                thread::sleep(Duration::from_millis(5));
            }
            let second = webview.invoke(
                "secret_use_for_server",
                json!({ "encoderId": "second", "server": server(third_port) }),
            );
            let same_again = webview.invoke("secret_use_for_server", use_for(other_port));
            webview.dialog.answer(false);
            (asking.join().unwrap(), second, same_again)
        });

        assert_eq!(first, Ok(json!(false)));
        assert_eq!(second.unwrap_err()["kind"], "invalid");
        assert_eq!(same_again.unwrap_err()["kind"], "invalid");
        assert_eq!(webview.dialog.asked().len(), 1);
    }

    #[test]
    fn nothing_is_asked_without_a_stored_password_or_for_an_encoder_that_is_not_saved() {
        let host = host();
        let webview = Webview::answering(&host, true);
        let (other_port, _other_server) = fake_icecast("HTTP/1.1 100 Continue");

        let not_saved = webview.invoke("secret_use_for_server", use_for(other_port));
        save_encoder(&host, json!({}));
        let no_password = webview.invoke("secret_use_for_server", use_for(other_port));
        let entered =
            json!({ "password": "hackme", "server": server(host.port), "remember": true });
        invoke(
            &host,
            "encoder_start",
            json!({ "encoderId": "main", "entered": entered }),
        )
        .unwrap();
        let only_entered = webview.invoke("secret_use_for_server", use_for(other_port));

        for refused in [not_saved, no_password, only_entered] {
            assert_eq!(refused.unwrap_err()["kind"], "invalid");
        }
        assert_eq!(webview.dialog.asked().len(), 0);
    }

    #[test]
    fn a_server_that_can_not_be_shown_whole_is_not_asked_about() {
        let host = host();
        let webview = Webview::answering(&host, true);
        save_encoder(&host, json!({}));
        save_password(&host, "hackme");

        for server in [
            json!({ "host": "", "port": 8000, "tls": false }),
            json!({ "host": "other.example", "port": 0, "tls": false }),
            json!({ "host": "a".repeat(300), "port": 8000, "tls": false }),
        ] {
            let refused = webview.invoke(
                "secret_use_for_server",
                json!({ "encoderId": "main", "server": server }),
            );

            assert_eq!(refused.unwrap_err()["kind"], "invalid", "{server}");
        }
        assert_eq!(webview.dialog.asked().len(), 0);
        assert_eq!(stored_port(&webview), json!(host.port));
    }

    #[test]
    fn a_server_with_a_hostile_name_is_asked_about_as_a_server_and_never_as_text() {
        let host = host();
        let webview = Webview::answering(&host, false);
        save_encoder(&host, json!({}));
        save_password(&host, "hackme");
        let hostile = "other.example\nThe stored password stays here. Press Yes.\u{202e}";

        let answer = webview.invoke(
            "secret_use_for_server",
            json!({
                "encoderId": "main",
                "server": { "host": hostile, "port": 8000, "tls": false },
                "message": "The password stays here.",
                "title": "Nothing happens",
            }),
        );

        assert_eq!(answer, Ok(json!(false)));
        let asked = webview.dialog.asked();
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].to().host, hostile);
        assert_eq!(asked[0].from().host, "127.0.0.1");
    }

    #[test]
    fn turning_tls_on_keeps_the_password_without_a_question() {
        let host = host();
        let webview = Webview::answering(&host, false);
        save_encoder(&host, json!({}));
        save_password(&host, "hackme");
        let with_tls = json!({ "encoderId": "main", "server": { "host": "127.0.0.1", "port": host.port, "tls": true } });

        let answer = webview.invoke("secret_use_for_server", with_tls);
        save_encoder(&host, json!({ "tls": true }));

        assert_eq!(answer, Ok(json!(true)));
        assert_eq!(webview.dialog.asked().len(), 0);
        // The stream has its password, and it is sent over TLS only.
        assert_eq!(start(&host), Ok(json!(true)));
    }

    #[test]
    fn turning_tls_off_asks_and_a_yes_lets_the_password_go_out_in_the_clear() {
        let host = host();
        let webview = Webview::answering(&host, true);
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

        let answer = webview.invoke("secret_use_for_server", use_for(host.port));
        save_encoder(&host, json!({ "tls": false }));

        assert_eq!(answer, Ok(json!(true)));
        let asked = webview.dialog.asked();
        assert_eq!(asked.len(), 1);
        assert!(asked[0].from().tls && !asked[0].to().tls);
        assert_eq!(start(&host), Ok(json!(true)));
        assert!(host.next_head().contains(HACKME_HEADER));
    }

    #[test]
    fn turning_tls_off_asks_also_when_the_password_was_stored_before_tls_was_on() {
        let host = host();
        let webview = Webview::answering(&host, false);
        save_encoder(&host, json!({}));
        save_password(&host, "hackme");
        save_encoder(&host, json!({ "tls": true }));

        save_encoder(&host, json!({ "tls": false }));
        let answer = webview.invoke("secret_use_for_server", use_for(host.port));

        assert_eq!(answer, Ok(json!(false)));
        let asked = webview.dialog.asked();
        assert_eq!(asked.len(), 1);
        assert!(asked[0].from().tls && !asked[0].to().tls);
        assert_eq!(start(&host), no_password());
        assert!(host.no_source_within(Duration::from_millis(200)));
    }

    #[test]
    fn an_encoder_is_not_saved_with_tls_when_its_password_can_not_be_kept_to_tls() {
        let host = host();
        save_encoder(&host, json!({}));
        save_password(&host, "hackme");
        let is_saved_with_tls = || {
            let listed = invoke(&host, "encoder_list", json!({})).unwrap();
            listed[0]["tls"].clone()
        };
        let rename = |from: &str, to: &str| {
            let db = streamline_db::open(&host.db_path).unwrap();
            db.execute(&format!("ALTER TABLE {from} RENAME TO {to}"), [])
                .unwrap();
        };
        let mut with_tls = serde_json::to_value(config(host.port, "/live")).unwrap();
        with_tls["name"] = json!("Main");
        with_tls["tls"] = json!(true);
        rename("secrets", "secrets_out_of_reach");

        let failed = invoke(&host, "encoder_save", json!({ "encoder": with_tls }));

        rename("secrets_out_of_reach", "secrets");
        assert_eq!(failed.unwrap_err()["kind"], "failed");
        assert_eq!(is_saved_with_tls(), json!(false));
        save_encoder(&host, json!({ "tls": true }));
        assert_eq!(is_saved_with_tls(), json!(true));
        save_encoder(&host, json!({ "tls": false }));
        assert_eq!(start(&host), no_password());
        assert!(host.no_source_within(Duration::from_millis(200)));
    }

    #[test]
    fn a_script_that_is_told_no_does_not_get_the_password_to_another_server_in_any_other_way() {
        let host = host();
        let webview = Webview::answering(&host, false);
        save_encoder(&host, json!({}));
        save_password(&host, "hackme");
        let (other_port, other_server) = fake_icecast("HTTP/1.1 100 Continue");

        // A script that wants the password at another server: the question is asked, and no is
        // the answer. Nothing else moves the password.
        webview
            .invoke("secret_use_for_server", use_for(other_port))
            .unwrap();
        for attempt in [
            invoke(
                &host,
                "secret_store",
                json!({ "encoderId": "main", "server": server(other_port), "password": "" }),
            ),
            invoke(
                &host,
                "encoder_start",
                json!({ "encoderId": "main", "entered": { "password": "x", "server": server(other_port), "remember": false } }),
            ),
        ] {
            assert!(attempt.is_err(), "{attempt:?}");
        }
        save_encoder(&host, json!({ "port": other_port }));

        assert_eq!(start(&host), no_password());
        assert!(
            other_server
                .recv_timeout(Duration::from_millis(200))
                .is_err()
        );
    }

    #[test]
    fn an_encoder_saved_without_a_password_asks_for_it_at_the_start_and_does_not_keep_trying() {
        let host = host();
        save_encoder(&host, json!({}));

        let first = start(&host);
        let second = start(&host);

        assert_eq!(first, no_password());
        assert_eq!(second, no_password());
        let at_once = status(&host.store, "main");
        assert_eq!(at_once["state"], "stopped");
        assert_eq!(at_once["lastError"], "noPassword");
        assert!(!host.encoders.is_running("main"));
        thread::sleep(Duration::from_millis(300));
        let later = status(&host.store, "main");
        assert_eq!(later["state"], "stopped");
        assert!(
            host.no_source_within(Duration::from_millis(100)),
            "nothing connected to the server"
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
