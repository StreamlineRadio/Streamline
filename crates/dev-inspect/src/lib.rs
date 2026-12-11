//! Dev-inspect bridge for agents and tests: a local interface to look inside the running app
//! and to break things on purpose. Debug builds only: in a release build this crate is empty.
//!
//! The protocol is one JSON object per line over TCP on 127.0.0.1. A request is
//! `{"token", "id", "method", "params"}`, and the answer is `{"id", "result"}` or
//! `{"id", "error"}`. The port and the token are in `DISCOVERY_FILE` in the app data folder.

#![cfg(debug_assertions)]

use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use streamline_core::store::{Store, StoreEntry, StoreMessage};
use tauri::{AppHandle, Manager, Runtime};

pub mod fixtures;

/// Holds `{"port", "token"}` for clients, in the app data folder.
pub const DISCOVERY_FILE: &str = "dev-inspect.json";

const TEST_SERVERS_ENV: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../dev/.test-servers.env");
const WAIT_FOR_POLL: Duration = Duration::from_millis(20);

/// Listens on a free localhost port and writes the port and a fresh token to `DISCOVERY_FILE`
/// in `data_dir`. Each connection gets its own thread. A crash leaves the file behind, so
/// whoever launches the app should delete it first.
pub fn start<R: Runtime>(app: AppHandle<R>, data_dir: &Path) -> io::Result<()> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let port = listener.local_addr()?.port();
    let mut token_bytes = [0u8; 16];
    getrandom::fill(&mut token_bytes).map_err(|err| io::Error::other(err.to_string()))?;
    let token: String = token_bytes
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    fs::create_dir_all(data_dir)?;
    write_discovery_file(data_dir, &json!({"port": port, "token": token}).to_string())?;
    tracing::info!(port, "dev-inspect listening");

    let bridge = Arc::new(Bridge { app, token });
    thread::Builder::new()
        .name("dev-inspect".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let bridge = Arc::clone(&bridge);
                thread::spawn(move || bridge.serve(stream));
            }
        })?;
    Ok(())
}

/// The token is the only gate, so the file is owner-only. It is renamed into place, so a client
/// never reads half of it.
fn write_discovery_file(data_dir: &Path, contents: &str) -> io::Result<()> {
    let temporary = data_dir.join(format!("{DISCOVERY_FILE}.tmp"));
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(&temporary)?.write_all(contents.as_bytes())?;
    fs::rename(temporary, data_dir.join(DISCOVERY_FILE))
}

struct Bridge<R: Runtime> {
    app: AppHandle<R>,
    token: String,
}

#[derive(Deserialize)]
struct Request {
    token: String,
    #[serde(default)]
    id: Value,
    method: String,
    #[serde(default)]
    params: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WaitFor {
    instance: String,
    interface: String,
    field: String,
    equals: Value,
    timeout_ms: u64,
}

#[derive(Deserialize)]
struct Eval {
    script: String,
}

#[derive(Deserialize)]
struct Stall {
    ms: u64,
}

impl<R: Runtime> Bridge<R> {
    fn serve(&self, stream: TcpStream) {
        let Ok(mut writer) = stream.try_clone() else {
            return;
        };
        for line in BufReader::new(stream).lines() {
            let Ok(line) = line else { return };
            if writeln!(writer, "{}", self.respond(&line)).is_err() {
                return;
            }
        }
    }

    fn respond(&self, line: &str) -> Value {
        let request: Request = match serde_json::from_str(line) {
            Ok(request) => request,
            Err(err) => return json!({"id": null, "error": format!("bad request: {err}")}),
        };
        if request.token != self.token {
            return json!({"id": request.id, "error": "wrong token"});
        }
        match self.call(&request.method, request.params) {
            Ok(result) => json!({"id": request.id, "result": result}),
            Err(err) => json!({"id": request.id, "error": err}),
        }
    }

    fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        match method {
            "store_dump" => Ok(json!(store_entries(&self.app.state::<Arc<Store>>()))),
            "wait_for" => wait_for(&self.app.state::<Arc<Store>>(), parse(params)?),
            "test_servers" => Ok(test_server_urls(
                &fs::read_to_string(TEST_SERVERS_ENV).unwrap_or_default(),
            )),
            "eval" => {
                let Eval { script } = parse(params)?;
                let window = self
                    .app
                    .get_webview_window("main")
                    .ok_or("no main window")?;
                window.eval(&script).map_err(|err| err.to_string())?;
                Ok(Value::Null)
            }
            "stall_main_thread" => {
                let Stall { ms } = parse(params)?;
                self.app
                    .run_on_main_thread(move || thread::sleep(Duration::from_millis(ms)))
                    .map_err(|err| err.to_string())?;
                Ok(Value::Null)
            }
            _ => Err(format!("unknown method: {method}")),
        }
    }
}

fn parse<T: DeserializeOwned>(params: Value) -> Result<T, String> {
    serde_json::from_value(params).map_err(|err| format!("bad params: {err}"))
}

fn store_entries(store: &Store) -> Vec<StoreEntry> {
    let subscription = store.subscribe(1);
    match tauri::async_runtime::block_on(subscription.messages())
        .into_iter()
        .next()
    {
        Some(StoreMessage::Snapshot { entries, .. }) => entries,
        _ => unreachable!("a subscription starts with a snapshot"),
    }
}

/// Polls the store, so live fields like positions count too. A missing instance, interface or
/// field reads as null, so `equals: null` also waits for an entry to go away.
fn wait_for(store: &Store, wanted: WaitFor) -> Result<Value, String> {
    let started = Instant::now();
    loop {
        let current = store_entries(store)
            .into_iter()
            .find(|entry| entry.instance == wanted.instance && entry.interface == wanted.interface)
            .and_then(|entry| entry.state.get(&wanted.field).cloned())
            .unwrap_or(Value::Null);
        let waited_ms = started.elapsed().as_millis() as u64;
        if current == wanted.equals {
            return Ok(json!({ "waitedMs": waited_ms }));
        }
        if waited_ms >= wanted.timeout_ms {
            return Err(format!(
                "timed out after {} ms: {} {} {} is {current}",
                wanted.timeout_ms, wanted.instance, wanted.interface, wanted.field
            ));
        }
        thread::sleep(WAIT_FOR_POLL);
    }
}

/// The `*_URL` lines of the env file `pnpm test-servers:up` writes.
fn test_server_urls(env_file_contents: &str) -> Value {
    let urls: Map<String, Value> = env_file_contents
        .lines()
        .filter_map(|line| line.split_once('='))
        .filter(|(key, _)| key.ends_with("_URL"))
        .map(|(key, value)| (key.to_owned(), json!(value)))
        .collect();
    Value::Object(urls)
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpStream;
    use std::path::Path;
    use std::sync::Arc;
    use std::thread;
    use std::time::{Duration, Instant};

    use serde_json::{Value, json};
    use streamline_core::store::{FieldType, InterfaceSchema, Store};
    use tauri::test::{MockRuntime, mock_builder, mock_context, noop_assets};

    use super::*;

    const DECK: &str = "streamline:deck@1";

    fn deck_store() -> Arc<Store> {
        let store = Store::new(7);
        store.register_interface(
            DECK,
            InterfaceSchema::new()
                .field("isPlaying", FieldType::Bool)
                .live_field("position", FieldType::Number),
        );
        Arc::new(store)
    }

    fn publish(store: &Store, changes: Value) {
        store
            .publish("deck-a", DECK, changes.as_object().unwrap().clone())
            .unwrap();
    }

    struct Client {
        reader: BufReader<TcpStream>,
        writer: TcpStream,
        token: String,
    }

    impl Client {
        fn connect(data_dir: &Path) -> Self {
            let discovery: Value = serde_json::from_str(
                &std::fs::read_to_string(data_dir.join(DISCOVERY_FILE)).unwrap(),
            )
            .unwrap();
            let port = discovery["port"].as_u64().unwrap() as u16;
            let writer = TcpStream::connect(("127.0.0.1", port)).unwrap();
            Self {
                reader: BufReader::new(writer.try_clone().unwrap()),
                writer,
                token: discovery["token"].as_str().unwrap().to_owned(),
            }
        }

        fn send(&mut self, request: Value) -> Value {
            writeln!(self.writer, "{request}").unwrap();
            let mut line = String::new();
            self.reader.read_line(&mut line).unwrap();
            serde_json::from_str(&line).unwrap()
        }

        fn call(&mut self, method: &str, params: Value) -> Value {
            let token = self.token.clone();
            self.send(json!({"token": token, "id": 1, "method": method, "params": params}))
        }
    }

    struct Running {
        _app: tauri::App<MockRuntime>,
        data_dir: tempfile::TempDir,
    }

    fn start_bridge(store: Arc<Store>) -> Running {
        let app = mock_builder()
            .manage(store)
            .build(mock_context(noop_assets()))
            .unwrap();
        let data_dir = tempfile::tempdir().unwrap();
        start(app.handle().clone(), data_dir.path()).unwrap();
        Running {
            _app: app,
            data_dir,
        }
    }

    #[test]
    fn writes_the_port_and_a_fresh_token_for_clients() {
        let first = start_bridge(deck_store());
        let second = start_bridge(deck_store());

        let first_client = Client::connect(first.data_dir.path());
        let second_client = Client::connect(second.data_dir.path());

        assert_eq!(first_client.token.len(), 32);
        assert_ne!(first_client.token, second_client.token);
    }

    #[cfg(unix)]
    #[test]
    fn only_the_owner_can_read_the_discovery_file() {
        use std::os::unix::fs::PermissionsExt;
        let running = start_bridge(deck_store());

        let metadata = std::fs::metadata(running.data_dir.path().join(DISCOVERY_FILE)).unwrap();

        assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn refuses_a_request_with_the_wrong_token() {
        let running = start_bridge(deck_store());
        let mut client = Client::connect(running.data_dir.path());

        let response =
            client.send(json!({"token": "wrong", "id": 3, "method": "store_dump", "params": {}}));

        assert_eq!(response, json!({"id": 3, "error": "wrong token"}));
    }

    #[test]
    fn store_dump_lists_every_entry_with_its_live_values() {
        let store = deck_store();
        publish(&store, json!({"isPlaying": true, "position": 1.5}));
        let running = start_bridge(store);
        let mut client = Client::connect(running.data_dir.path());

        let response = client.call("store_dump", json!({}));

        assert_eq!(
            response["result"],
            json!([{
                "instance": "deck-a",
                "interface": DECK,
                "state": {"isPlaying": true, "position": 1.5}
            }])
        );
    }

    #[test]
    fn wait_for_returns_once_the_field_has_the_value() {
        let store = deck_store();
        let running = start_bridge(Arc::clone(&store));
        let mut client = Client::connect(running.data_dir.path());
        let started = Instant::now();
        let publisher = thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            publish(&store, json!({"isPlaying": true}));
        });

        let response = client.call(
            "wait_for",
            json!({
                "instance": "deck-a",
                "interface": DECK,
                "field": "isPlaying",
                "equals": true,
                "timeoutMs": 5000
            }),
        );

        publisher.join().unwrap();
        assert!(started.elapsed() >= Duration::from_millis(100));
        assert!(response["result"]["waitedMs"].is_u64());
    }

    #[test]
    fn wait_for_null_matches_an_entry_that_is_not_there() {
        let running = start_bridge(deck_store());
        let mut client = Client::connect(running.data_dir.path());

        let response = client.call(
            "wait_for",
            json!({
                "instance": "deck-gone",
                "interface": DECK,
                "field": "isPlaying",
                "equals": null,
                "timeoutMs": 5000
            }),
        );

        assert!(response["result"]["waitedMs"].is_u64());
    }

    #[test]
    fn wait_for_times_out_and_says_what_the_field_holds() {
        let store = deck_store();
        publish(&store, json!({"isPlaying": false}));
        let running = start_bridge(store);
        let mut client = Client::connect(running.data_dir.path());

        let started = Instant::now();
        let response = client.call(
            "wait_for",
            json!({
                "instance": "deck-a",
                "interface": DECK,
                "field": "isPlaying",
                "equals": true,
                "timeoutMs": 100
            }),
        );

        assert!(started.elapsed() >= Duration::from_millis(100));
        assert_eq!(
            response["error"],
            "timed out after 100 ms: deck-a streamline:deck@1 isPlaying is false"
        );
    }

    #[test]
    fn stall_main_thread_answers_null() {
        let running = start_bridge(deck_store());
        let mut client = Client::connect(running.data_dir.path());

        let response = client.call("stall_main_thread", json!({"ms": 10}));

        assert_eq!(response, json!({"id": 1, "result": null}));
    }

    #[test]
    fn eval_needs_the_main_window() {
        let running = start_bridge(deck_store());
        let mut client = Client::connect(running.data_dir.path());

        let response = client.call("eval", json!({"script": "1 + 1"}));

        assert_eq!(response["error"], "no main window");
    }

    #[test]
    fn unknown_methods_and_bad_params_are_errors() {
        let running = start_bridge(deck_store());
        let mut client = Client::connect(running.data_dir.path());

        assert_eq!(
            client.call("reboot", json!({}))["error"],
            "unknown method: reboot"
        );
        assert!(
            client.call("stall_main_thread", json!({}))["error"]
                .as_str()
                .unwrap()
                .starts_with("bad params: missing field `ms`")
        );
    }

    #[test]
    fn test_server_urls_keep_only_the_url_lines() {
        let env = "COMPOSE_PROJECT_NAME=streamline-test-1234abcd\nICECAST_PORT=41000\nICECAST_SOURCE_PASSWORD=hackme\nICECAST_URL=http://127.0.0.1:41000\n";

        assert_eq!(
            test_server_urls(env),
            json!({"ICECAST_URL": "http://127.0.0.1:41000"})
        );
    }
}
