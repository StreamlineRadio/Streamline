//! Modules that read each other's state and send each other commands, with the real module in
//! `dev/test-module/peer`.

use std::pin::pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Waker};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};
use streamline_core::store::{
    FieldType, InterfaceSchema, LIVE_INTERVAL, QUEUE_CAPACITY, Store, StoreMessage, Subscription,
};
use streamline_plugin_api::Manifest;
use streamline_plugin_host::{
    CommandError, InstanceState, Limits, Linker, LoadError, MAX_PAYLOAD_BYTES, MAX_STATE_BYTES,
    Module, ModuleRuntime, Modules, Sender, test_hooks,
};
use streamline_test_module::{PEER_GATE, PEER_WASM};
use tokio::sync::Semaphore;

const NOTES: &str = "test:notes@1";
const RELAY: &str = "test:relay@1";
/// An interface of the app that the peer doesn't implement.
const BOARD: &str = "test:board@1";
/// State of the app that is not for modules.
const SETTINGS: &str = "streamline:settings@1";

const READ_NOTES: (&str, &str) = (NOTES, "read");
const CONTROL_NOTES: (&str, &str) = (NOTES, "control");
const CONTROL_RELAY: (&str, &str) = (RELAY, "control");

/// Nothing in a test takes this long, unless it hangs.
const WAIT: Duration = Duration::from_secs(20);

/// Compiles in a process of its own, for the tests here that load a module.
#[test]
fn compiles_for_the_other_tests() {
    test_hooks::compile_if_asked();
}

fn within_time<T>(future: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap()
        .block_on(async { tokio::time::timeout(WAIT, future).await })
        .expect("it hangs")
}

struct Host {
    runtime: ModuleRuntime,
    store: Arc<Store>,
    modules: Arc<Modules>,
    /// Every permit lets one call through the gate.
    gate: Arc<Semaphore>,
    /// Has a permit for every call that came to the gate.
    at_gate: Arc<Semaphore>,
    /// What an instance follows from its start.
    follow_at_start: Arc<Mutex<Option<String>>>,
}

impl Host {
    fn new() -> Self {
        let store = Arc::new(Store::new(1));
        store.register_interface(
            SETTINGS,
            InterfaceSchema::new().field("theme", FieldType::String),
        );
        let theme = Map::from_iter([("theme".to_owned(), json!("dark"))]);
        store.publish("host", SETTINGS, theme).unwrap();
        let notes = [
            "shoutNote",
            "count",
            "countNotes",
            "fill",
            "wait",
            "trap",
            "publish",
            "emit",
            "subscribe",
            "list",
            "received",
        ]
        .into_iter()
        .fold(InterfaceSchema::new(), InterfaceSchema::command)
        .field("title", FieldType::String)
        .field("number", FieldType::Number)
        .live_field("level", FieldType::Number)
        .event("rang");
        let relay = ["pass", "newest", "askNewest"]
            .into_iter()
            .fold(InterfaceSchema::new(), InterfaceSchema::command);
        let board = InterfaceSchema::new().field("title", FieldType::String);
        let interfaces = [(NOTES, notes), (RELAY, relay), (BOARD, board)]
            .map(|(interface, schema)| (interface.parse().unwrap(), schema));
        Host {
            runtime: ModuleRuntime::start(Limits::default(), test_hooks::compile_program(), None),
            modules: Arc::new(Modules::new(Arc::clone(&store), interfaces)),
            store,
            gate: Arc::new(Semaphore::new(0)),
            at_gate: Arc::new(Semaphore::new(0)),
            follow_at_start: Arc::default(),
        }
    }

    fn until_at_gate(&self, calls: u32) {
        within_time(self.at_gate.acquire_many(calls))
            .unwrap()
            .forget();
    }

    fn load(&self, wasm: Vec<u8>, manifest: &str) -> Result<Module, LoadError> {
        let (gate, at_gate) = (Arc::clone(&self.gate), Arc::clone(&self.at_gate));
        let follow_at_start = Arc::clone(&self.follow_at_start);
        let host_functions = move |linker: &mut Linker<InstanceState>| {
            let mut functions = linker.instance(PEER_GATE)?;
            let pass_gate = move || {
                at_gate.add_permits(1);
                let gate = Arc::clone(&gate);
                async move {
                    gate.acquire().await?.forget();
                    wasmtime::Result::Ok(())
                }
            };
            let pass_at_start = pass_gate.clone();
            functions.func_wrap_async("follow-at-start", move |_, ()| {
                let follow = follow_at_start.lock().unwrap().clone();
                // A module that follows from its start waits at the gate before it does.
                let passed = follow.is_some().then(&pass_at_start);
                Box::new(async move {
                    if let Some(passed) = passed {
                        passed.await?;
                    }
                    Ok((follow,))
                })
            })?;
            functions.func_wrap_async("wait", move |_, ()| {
                let passed = pass_gate();
                Box::new(passed)
            })
        };
        let manifest = Manifest::parse(manifest).unwrap();
        within_time(
            self.modules
                .load(&self.runtime, &manifest, &[], wasm, host_functions),
        )
    }

    /// The peer with a manifest that requires these interfaces with this access.
    fn peer(&self, requires: &[(&str, &str)]) -> Module {
        self.load(PEER_WASM.to_vec(), &manifest(requires)).unwrap()
    }

    fn start(&self, instance_ids: &[&str], module: &Module) {
        for instance_id in instance_ids {
            within_time(self.modules.start(&self.runtime, instance_id, module)).unwrap();
        }
    }

    /// Sends an instance a command of the notes from its own UI.
    fn tell(
        &self,
        instance_id: &str,
        command: &str,
        payload: Value,
    ) -> Result<Value, CommandError> {
        within_time(
            self.modules
                .send(instance_id, instance_id, NOTES, command, &payload),
        )
    }

    /// Has an instance publish a field, as it is for `value`.
    fn publish(&self, instance_id: &str, field: &str, value: Value) {
        self.try_to_publish(instance_id, NOTES, field, &value.to_string())
            .unwrap();
    }

    fn try_to_publish(
        &self,
        instance_id: &str,
        interface: &str,
        field: &str,
        value: &str,
    ) -> Result<Value, CommandError> {
        let payload = json!({"interface": interface, "field": field, "value": value});
        self.tell(instance_id, "publish", payload)
    }

    fn subscribe(&self, instance_id: &str, interfaces: &[&str]) -> Result<Value, CommandError> {
        self.tell(instance_id, "subscribe", json!({"interfaces": interfaces}))
    }

    /// What the instance got, once it has this many messages.
    fn received(&self, instance_id: &str, count: usize) -> Vec<String> {
        let mut received: Vec<String> = Vec::new();
        let deadline = Instant::now() + WAIT;
        while received.len() < count {
            assert!(Instant::now() < deadline, "it got only {received:?}");
            let more = self.tell(instance_id, "received", Value::Null).unwrap();
            received.extend(serde_json::from_value::<Vec<String>>(more).unwrap());
        }
        received
    }

    /// Passes a text through the logic of the instances, from the UI of the first one.
    fn pass(&self, first: &str, route: &[&str], text: &str) -> Result<Value, CommandError> {
        let payload = json!({"route": route, "text": text});
        within_time(self.modules.send(first, first, RELAY, "pass", &payload))
    }

    /// The published state of an instance.
    fn state(&self, instance_id: &str) -> Option<Map<String, Value>> {
        let everything = within_time(self.store.subscribe(QUEUE_CAPACITY).messages());
        let [StoreMessage::Snapshot { entries, .. }] = &everything[..] else {
            panic!("{everything:?} is not a snapshot");
        };
        entries
            .iter()
            .find(|entry| entry.instance == instance_id && entry.interface == NOTES)
            .map(|entry| entry.state.clone())
    }
}

fn manifest(requires: &[(&str, &str)]) -> String {
    let requires: String = requires
        .iter()
        .chain([&CONTROL_RELAY])
        .map(|(interface, access)| {
            format!("[[requires]]\ninterface = \"{interface}\"\naccess = \"{access}\"\n")
        })
        .collect();
    manifest_with(&format!(
        "implements = [\"{NOTES}\", \"{RELAY}\"]\n{requires}"
    ))
}

fn manifest_with(contract: &str) -> String {
    format!(
        "id = \"com.alice.notes\"\nname = \"Notes\"\nversion = \"1.0.0\"\nauthor = \"Alice\"\n\
         hostApi = \"^1.0.0\"\nkind = \"headless\"\n{contract}"
    )
}

fn failed(reason: &str) -> Result<Value, CommandError> {
    Err(CommandError::Failed {
        reason: reason.to_owned(),
    })
}

// State

#[test]
fn a_module_reads_the_state_of_others_when_its_manifest_requires_it() {
    let host = Host::new();
    host.start(&["writer"], &host.peer(&[]));
    host.start(&["reader"], &host.peer(&[READ_NOTES]));
    host.publish("writer", "title", json!("Intro"));

    host.subscribe("reader", &[NOTES]).unwrap();

    assert_eq!(
        host.received("reader", 1),
        [r#"snapshot [reader test:notes@1, writer test:notes@1 title="Intro"]"#]
    );
    let sources = ["reader test:notes@1", "reader test:relay@1"];
    let all = [
        &sources[..],
        &["writer test:notes@1", "writer test:relay@1"],
    ]
    .concat();
    assert_eq!(host.tell("reader", "list", Value::Null), Ok(json!(all)));
}

#[test]
fn without_that_a_module_reads_only_its_own_state() {
    let host = Host::new();
    let module = host.peer(&[]);
    host.start(&["writer", "stranger"], &module);
    host.publish("writer", "title", json!("Intro"));

    host.subscribe("stranger", &[NOTES]).unwrap();
    host.publish("writer", "title", json!("Outro"));
    let ring = json!({"interface": NOTES, "event": "rang", "payload": "1"});
    host.tell("writer", "emit", ring).unwrap();
    host.publish("writer", "level", json!(0.5));
    host.publish("stranger", "title", json!("Mine"));
    host.publish("stranger", "level", json!(1));

    assert_eq!(
        host.received("stranger", 3),
        [
            "snapshot [stranger test:notes@1]",
            r#"patch stranger test:notes@1 title="Mine""#,
            "live stranger test:notes@1 level=1"
        ]
    );
    host.modules.stop("writer");
    host.publish("stranger", "title", Value::Null);
    assert_eq!(
        host.received("stranger", 1),
        ["patch stranger test:notes@1 title=null"]
    );
}

/// The app has no such interface for modules, so it runs as if its manifest didn't name it.
#[test]
fn a_module_cannot_pass_for_a_part_of_the_app() {
    let host = Host::new();
    let manifest = manifest_with(&format!(
        "implements = [\"{NOTES}\", \"{RELAY}\", \"{SETTINGS}\"]\n\
         [[requires]]\ninterface = \"{RELAY}\"\naccess = \"control\"\n"
    ));
    let impostor = host.load(PEER_WASM.to_vec(), &manifest).unwrap();
    host.start(&["impostor"], &impostor);

    let published = host.try_to_publish("impostor", SETTINGS, "theme", "\"light\"");

    let unknown = failed(r#"StateError::UnknownInterface("streamline:settings@1")"#);
    assert_eq!(published, unknown);
    assert_eq!(host.subscribe("impostor", &[SETTINGS]), unknown);
    let everything = host.store.subscribe(QUEUE_CAPACITY);
    let settings: Vec<Source> = sources_in_snapshot(&everything)
        .into_iter()
        .filter(|(_, interface)| interface == SETTINGS)
        .collect();
    assert_eq!(settings, [source(("host", SETTINGS))]);
}

#[test]
fn a_subscription_to_what_the_manifest_doesnt_have_is_refused() {
    let host = Host::new();
    host.start(&["reader"], &host.peer(&[READ_NOTES, (SETTINGS, "read")]));

    let denied = host.subscribe("reader", &[NOTES, BOARD]);
    let not_for_modules = host.subscribe("reader", &[SETTINGS]);
    let unknown = host.subscribe("reader", &["test:notes@2"]);

    assert_eq!(denied, failed(r#"StateError::Denied("test:board@1")"#));
    assert_eq!(
        not_for_modules,
        failed(r#"StateError::UnknownInterface("streamline:settings@1")"#)
    );
    assert_eq!(
        unknown,
        failed(r#"StateError::UnknownInterface("test:notes@2")"#)
    );
    let may_read = |interface| host.modules.check_read("reader", interface);
    assert_eq!(may_read(NOTES), Ok(()));
    assert_eq!(may_read(BOARD), Err(CommandError::Denied));
    assert_eq!(
        host.modules.check_read("nobody", NOTES),
        Err(CommandError::Unavailable)
    );
    // The app may keep something of its own for an instance.
    host.store.publish("reader", SETTINGS, Map::new()).unwrap();
    let sources = host.tell("reader", "list", Value::Null).unwrap();
    assert!(!sources.to_string().contains(SETTINGS), "{sources}");
}

#[test]
fn a_subscriber_gets_patches_events_live_values_and_removals() {
    let host = Host::new();
    host.start(&["writer"], &host.peer(&[]));
    host.start(&["reader"], &host.peer(&[READ_NOTES]));
    host.subscribe("reader", &[NOTES]).unwrap();
    host.received("reader", 1);

    host.publish("writer", "number", json!(2));
    let ring = json!({"interface": NOTES, "event": "rang", "payload": "[1, 2]"});
    host.tell("writer", "emit", ring).unwrap();
    assert_eq!(
        host.received("reader", 2),
        [
            "patch writer test:notes@1 number=2",
            "event writer test:notes@1 rang [1,2]"
        ]
    );
    host.publish("writer", "level", json!(0.5));
    assert_eq!(
        host.received("reader", 1),
        ["live writer test:notes@1 level=0.5"]
    );
    host.modules.stop("writer");
    assert_eq!(host.received("reader", 1), ["removed writer test:notes@1"]);
}

/// The one that publishes and the other subscribers don't notice it.
#[test]
fn a_module_that_falls_behind_gets_a_snapshot() {
    let host = Host::new();
    host.start(&["writer"], &host.peer(&[]));
    host.start(&["reader", "quick"], &host.peer(&[READ_NOTES]));
    for subscriber in ["reader", "quick"] {
        host.subscribe(subscriber, &[NOTES]).unwrap();
        host.received(subscriber, 1);
    }
    let waiting = host
        .modules
        .send("reader", "reader", NOTES, "wait", &Value::Null);
    host.until_at_gate(1);

    let last = QUEUE_CAPACITY + 10;
    for number in 0..=last {
        host.publish("writer", "number", json!(number));
        assert_eq!(
            host.received("quick", 1),
            [format!("patch writer test:notes@1 number={number}")]
        );
    }
    host.gate.add_permits(1);
    within_time(waiting).unwrap();

    let received = host.received("reader", 1);
    assert_eq!(
        received[0],
        format!(
            "snapshot [quick test:notes@1, reader test:notes@1, writer test:notes@1 number={}]",
            QUEUE_CAPACITY
        )
    );
    assert_eq!(received.len(), 1 + last - QUEUE_CAPACITY);
    assert_eq!(
        received.last().unwrap(),
        &format!("patch writer test:notes@1 number={last}")
    );
}

/// The snapshot has the level of before, so the reader would end with an old one.
#[test]
fn a_live_value_never_comes_before_an_older_snapshot() {
    let host = Host::new();
    host.start(&["writer"], &host.peer(&[]));
    host.start(&["reader"], &host.peer(&[READ_NOTES]));
    host.subscribe("reader", &[NOTES]).unwrap();
    host.received("reader", 1);
    let publish = |field: &str, value: usize| {
        let changes = Map::from_iter([(field.to_owned(), json!(value))]);
        host.store.publish("writer", NOTES, changes).unwrap();
    };

    for round in 0..15 {
        let waiting = host
            .modules
            .send("reader", "reader", NOTES, "wait", &Value::Null);
        host.until_at_gate(1);
        for number in 0..=QUEUE_CAPACITY {
            publish("number", number);
        }
        publish("level", round);
        thread::sleep(LIVE_INTERVAL);
        host.gate.add_permits(1);
        within_time(waiting).unwrap();

        let received = host.received("reader", 2);
        assert!(received[0].starts_with("snapshot"), "{received:?}");
        assert_eq!(
            received[1..],
            [format!("live writer test:notes@1 level={round}")]
        );
    }
}

/// Whoever starts it may take a while to notice that it started.
#[test]
fn a_module_can_publish_as_soon_as_it_receives() {
    let host = Host::new();
    let module = host.peer(&[]);
    host.start(&["other"], &module);
    *host.follow_at_start.lock().unwrap() = Some(NOTES.to_owned());

    let mut start = pin!(host.modules.start(&host.runtime, "early", &module));
    // The module waits at the gate, so it can't be done at once.
    let waiting = &mut Context::from_waker(Waker::noop());
    assert!(start.as_mut().poll(waiting).is_pending());
    host.until_at_gate(1);
    host.gate.add_permits(1);
    // All modules run on one thread, in turn. So once another one has answered, the new one had
    // its turn to do what it does before whoever starts it goes on. It may give the thread up
    // halfway, so ask a few times.
    for _ in 0..3 {
        host.tell("other", "count", Value::Null).unwrap();
    }
    within_time(start).unwrap();

    assert_eq!(
        host.received("early", 3),
        [
            "snapshot []",
            "patch early test:notes@1",
            "patch early test:notes@1 number=0"
        ]
    );
}

/// All of it at once doesn't fit in the memory of the reader.
#[test]
fn a_snapshot_that_is_too_large_for_one_call_comes_in_parts() {
    let host = Host::new();
    let title = "a".repeat(MAX_STATE_BYTES - 100);
    let writers: Vec<_> = (10..30).map(|number| format!("w{number}")).collect();
    let writers: Vec<_> = writers.iter().map(String::as_str).collect();
    host.start(&writers, &host.peer(&[]));
    host.start(&["reader"], &host.peer(&[READ_NOTES]));
    for writer in &writers {
        host.store
            .publish(
                writer,
                NOTES,
                Map::from_iter([("title".to_owned(), json!(title))]),
            )
            .unwrap();
    }

    host.subscribe("reader", &[NOTES]).unwrap();

    let received = host.received("reader", 2 + writers.len());
    assert_eq!(received[..2], ["snapshot []", "patch reader test:notes@1"]);
    for (message, writer) in received[2..].iter().zip(writers) {
        assert!(
            message.starts_with(&format!("patch {writer} ")),
            "{message}"
        );
    }
}

#[test]
fn a_new_subscription_takes_the_place_of_the_last_one() {
    let host = Host::new();
    host.start(&["reader"], &host.peer(&[READ_NOTES, (BOARD, "read")]));
    host.subscribe("reader", &[NOTES]).unwrap();
    host.received("reader", 1);

    host.subscribe("reader", &[BOARD]).unwrap();
    assert_eq!(host.received("reader", 1), ["snapshot []"]);
    host.publish("reader", "number", json!(1));
    host.subscribe("reader", &[NOTES]).unwrap();

    assert_eq!(
        host.received("reader", 1),
        ["snapshot [reader test:notes@1 number=1]"]
    );
}

#[test]
fn a_module_publishes_only_what_fits_an_interface_that_it_implements() {
    let host = Host::new();
    host.start(&["writer"], &host.peer(&[(BOARD, "control")]));
    host.publish("writer", "title", json!("Intro"));

    for (interface, field, value, problem) in [
        (BOARD, "title", "1", r#"Denied("test:board@1")"#),
        (
            SETTINGS,
            "theme",
            "1",
            r#"UnknownInterface("streamline:settings@1")"#,
        ),
        ("notes", "title", "1", r#"UnknownInterface("notes")"#),
        (NOTES, "colour", "1", r#"UnknownField("colour")"#),
        (NOTES, "title", "1", r#"WrongType("title")"#),
        (NOTES, "title", "Intro", r#"WrongType("title")"#),
    ] {
        assert_eq!(
            host.try_to_publish("writer", interface, field, value),
            failed(&format!("StateError::{problem}"))
        );
    }
    for (event, payload, problem) in [
        ("exploded", "1", r#"UnknownEvent("exploded")"#),
        ("rang", "one", r#"WrongType("rang")"#),
    ] {
        let payload = json!({"interface": NOTES, "event": event, "payload": payload});
        assert_eq!(
            host.tell("writer", "emit", payload),
            failed(&format!("StateError::{problem}"))
        );
    }

    let state = host.state("writer").unwrap();
    assert_eq!(Value::Object(state), json!({"title": "Intro"}));
}

/// The limit is for all fields together, and a field that changes counts once.
#[test]
fn an_instance_shows_no_more_than_the_limit() {
    let host = Host::new();
    host.start(&["writer"], &host.peer(&[]));
    // The value goes through a payload, which has a limit too.
    let half = json!("a".repeat(MAX_STATE_BYTES / 2));

    host.publish("writer", "title", half.clone());
    host.publish("writer", "title", half);
    let spaces = " ".repeat(MAX_STATE_BYTES / 2) + "1";
    let too_much = host.try_to_publish("writer", NOTES, "number", &spaces);

    assert_eq!(too_much, failed("StateError::TooLarge"));
    host.publish("writer", "title", Value::Null);
    host.try_to_publish("writer", NOTES, "number", &spaces)
        .unwrap();
    assert_eq!(host.state("writer").unwrap()["number"], 1);
}

#[test]
fn an_instance_that_stops_leaves_no_state_behind() {
    let host = Host::new();
    let module = host.peer(&[]);
    host.start(&["writer"], &module);
    host.publish("writer", "title", json!("Intro"));

    host.modules.stop("writer");
    assert_eq!(host.state("writer"), None);

    host.start(&["writer"], &module);
    assert_eq!(host.state("writer"), Some(Map::new()));
    host.publish("writer", "title", json!("Intro"));
    host.start(&["writer"], &module);
    assert_eq!(host.state("writer"), Some(Map::new()));
}

#[test]
fn the_ui_of_an_instance_reads_what_its_module_may_read() {
    let host = Host::new();
    host.start(&["writer"], &host.peer(&[]));
    host.start(&["reader"], &host.peer(&[READ_NOTES]));
    let follow = |instance_id: &str, interfaces: &[&str]| {
        let interfaces = interfaces.iter().map(ToString::to_string).collect();
        let (subscription, _) = host.modules.subscribe(instance_id, interfaces)?;
        Ok(sources_in_snapshot(&subscription))
    };

    let of_both = [("reader", NOTES), ("writer", NOTES)].map(source);
    assert_eq!(follow("reader", &[NOTES]), Ok(of_both.into()));
    assert_eq!(
        follow("writer", &[NOTES]),
        Ok(vec![source(("writer", NOTES))])
    );
    assert_eq!(follow("reader", &[]), Ok(vec![]));
    assert_eq!(follow("reader", &[BOARD]), Err(CommandError::Denied));
    assert_eq!(
        follow("reader", &[NOTES, SETTINGS]),
        Err(CommandError::UnknownInterface)
    );
    assert_eq!(follow("nobody", &[NOTES]), Err(CommandError::Unavailable));
}

type Source = (String, String);

fn source((instance, interface): (&str, &str)) -> Source {
    (instance.to_owned(), interface.to_owned())
}

/// The instances, with the interface of each, in the snapshot that comes next.
fn sources_in_snapshot(subscription: &Subscription) -> Vec<Source> {
    let messages = within_time(subscription.messages());
    let [StoreMessage::Snapshot { entries, .. }] = &messages[..] else {
        panic!("{messages:?} is not a snapshot");
    };
    entries
        .iter()
        .map(|entry| source((&entry.instance, &entry.interface)))
        .collect()
}

#[test]
fn what_a_ui_follows_ends_with_its_instance() {
    let host = Host::new();
    host.start(&["a", "b"], &host.peer(&[]));
    let ended = |instance_id| {
        let (_, instance) = host.modules.subscribe(instance_id, vec![]).unwrap();
        instance.ended()
    };
    let (of_a, of_b) = (ended("a"), ended("b"));

    host.modules.stop("a");

    within_time(of_a);
    let still_runs = within_time(async { tokio::time::timeout(LIVE_INTERVAL, of_b).await });
    assert!(still_runs.is_err());
}

// Commands

#[test]
fn a_ui_sends_json_and_gets_json() {
    let host = Host::new();
    host.start(&["notes"], &host.peer(&[]));
    let note = json!({"noteId": 7, "text": "Hé", "tags": ["a", "b"], "pinnedBy": null});

    let shouted = host.tell("notes", "shoutNote", json!({"note": note}));
    let without_optional = json!({"note": {"noteId": 7, "text": "a", "tags": []}});
    let refused = json!({"note": {"noteId": 7, "text": "", "tags": [], "pinnedBy": "Bob"}});

    assert_eq!(
        shouted,
        Ok(json!({"noteId": 7, "text": "HÉ", "tags": ["a", "b"], "pinnedBy": null}))
    );
    assert!(host.tell("notes", "shoutNote", without_optional).is_ok());
    assert_eq!(
        host.tell("notes", "shoutNote", refused),
        failed("note 7 is empty")
    );
    assert_eq!(
        host.tell(
            "notes",
            "publish",
            json!({"interface": NOTES, "field": "title", "value": "null"})
        ),
        Ok(Value::Null)
    );
}

#[test]
fn a_command_that_the_interface_doesnt_have_is_refused() {
    let host = Host::new();
    host.start(&["notes"], &host.peer(&[]));
    let send = |interface, command| {
        within_time(
            host.modules
                .send("notes", "notes", interface, command, &Value::Null),
        )
    };

    for (interface, command, error) in [
        ("test:letters@1", "count", CommandError::UnknownInterface),
        ("notes", "count", CommandError::UnknownInterface),
        (SETTINGS, "count", CommandError::UnknownInterface),
        ("test:notes@2", "count", CommandError::UnknownVersion),
        (NOTES, "eject", CommandError::UnknownCommand),
        (NOTES, "shout-note", CommandError::UnknownCommand),
        (BOARD, "count", CommandError::UnknownCommand),
    ] {
        assert_eq!(
            send(interface, command),
            Err(error),
            "{interface} {command}"
        );
    }
    assert_eq!(send(NOTES, "count"), Ok(json!(1)));
}

#[test]
fn a_payload_that_doesnt_fit_never_reaches_the_module() {
    let host = Host::new();
    host.start(&["notes"], &host.peer(&[]));
    let wrong = |command: &str, payload: Value| match host.tell("notes", command, payload) {
        Err(CommandError::WrongPayload { problem }) => problem,
        other => panic!("{other:?}"),
    };
    let text = |text: Value| json!({"note": {"noteId": 7, "text": text, "tags": []}});

    assert_eq!(
        wrong("shoutNote", text(json!(1))),
        "`note.text` should be a text"
    );
    assert_eq!(wrong("shoutNote", Value::Null), "`note` is missing");
    assert_eq!(
        wrong("shoutNote", json!([1])),
        "`payload` should be an object"
    );
    assert_eq!(
        wrong("count", json!({"times": 2})),
        "`times` is not a field that this command knows"
    );
    assert_eq!(host.tell("notes", "count", json!({})), Ok(json!(1)));
}

/// More than fits in the memory of a module stops it, so no sender may get that far. A list of
/// nothing is short in JSON and long in memory.
#[test]
fn a_payload_that_is_too_large_never_reaches_the_module() {
    let host = Host::new();
    host.start(&["notes"], &host.peer(&[]));
    let too_long = json!({"note": {
        "noteId": 7, "text": "a".repeat(MAX_PAYLOAD_BYTES), "tags": []
    }});
    let nulls = |count: usize| json!({"notes": vec![Value::Null; count]});

    let text = host.tell("notes", "shoutNote", too_long);
    let list = host.tell("notes", "countNotes", nulls(MAX_PAYLOAD_BYTES / 16));
    let fits = host.tell("notes", "countNotes", nulls(1_000));

    assert_eq!(text, Err(CommandError::TooLarge));
    assert_eq!(list, Err(CommandError::TooLarge));
    assert_eq!(fits, Ok(json!(1_000)));
}

#[test]
fn a_result_that_is_too_large_is_refused() {
    let host = Host::new();
    host.start(&["notes"], &host.peer(&[]));

    let too_large = host.tell("notes", "fill", json!({"bytes": MAX_PAYLOAD_BYTES}));
    let fits = host.tell("notes", "fill", json!({"bytes": MAX_PAYLOAD_BYTES / 2}));

    assert_eq!(too_large, Err(CommandError::TooLarge));
    assert!(fits.is_ok());
}

#[test]
fn a_ui_sends_others_a_command_only_with_control() {
    let host = Host::new();
    host.start(&["target", "stranger"], &host.peer(&[]));
    host.start(&["reader"], &host.peer(&[READ_NOTES]));
    host.start(&["controller"], &host.peer(&[CONTROL_NOTES]));
    let count = |sender: &str, target: &str| {
        within_time(
            host.modules
                .send(sender, target, NOTES, "count", &Value::Null),
        )
    };

    assert_eq!(count("stranger", "target"), Err(CommandError::Denied));
    assert_eq!(count("reader", "target"), Err(CommandError::Denied));
    assert_eq!(count("nobody", "target"), Err(CommandError::Unavailable));
    assert_eq!(count("controller", "target"), Ok(json!(1)));
    assert_eq!(
        count("controller", "nobody"),
        Err(CommandError::Unavailable)
    );
    assert_eq!(count("target", "target"), Ok(json!(2)));
}

#[test]
fn a_target_without_the_interface_is_unsupported() {
    let host = Host::new();
    let only_relay = manifest_with(&format!(
        "implements = [\"{RELAY}\"]\n[[requires]]\ninterface = \"{RELAY}\"\naccess = \"control\"\n"
    ));
    let only_relay = host.load(PEER_WASM.to_vec(), &only_relay).unwrap();
    host.start(&["target"], &only_relay);
    host.start(&["controller"], &host.peer(&[CONTROL_NOTES]));

    let count = host
        .modules
        .send("controller", "target", NOTES, "count", &Value::Null);

    assert_eq!(within_time(count), Err(CommandError::Unsupported));
}

#[test]
fn commands_run_in_the_order_in_which_they_were_sent() {
    let host = Host::new();
    host.start(&["target", "other"], &host.peer(&[CONTROL_NOTES]));
    let send = |sender: &str, command: &str| {
        host.modules
            .send(sender, "target", NOTES, command, &Value::Null)
    };
    let waiting = send("target", "wait");

    let counts: Vec<_> = (0..20)
        .map(|index| send(["target", "other"][index % 2], "count"))
        .collect();
    host.gate.add_permits(1);

    within_time(waiting).unwrap();
    for (index, count) in counts.into_iter().enumerate().rev() {
        assert_eq!(within_time(count), Ok(json!(index + 1)));
    }
}

#[test]
fn a_target_with_a_full_queue_is_busy() {
    let host = Host::new();
    host.start(&["target"], &host.peer(&[]));
    let send = || {
        host.modules
            .send("target", "target", NOTES, "wait", &Value::Null)
    };
    let all: Vec<_> = (0..100).map(|_| send()).collect();

    host.gate.add_permits(100);

    let results: Vec<_> = all.into_iter().map(within_time).collect();
    let busy = |result: &&Result<Value, CommandError>| **result == Err(CommandError::Busy);
    assert!(results.iter().filter(busy).count() >= 100 - 65);
    assert!(results[..60].iter().all(Result::is_ok));
    assert_eq!(host.tell("target", "count", Value::Null), Ok(json!(1)));
}

#[test]
fn logic_sends_commands_to_other_instances() {
    let host = Host::new();
    host.start(&["a", "b", "c"], &host.peer(&[]));

    assert_eq!(
        host.pass("a", &["b", "c", "b"], "Hé").unwrap_err(),
        CommandError::Circular
    );
    assert_eq!(host.pass("a", &["b", "c"], "Hé"), Ok(json!("Hé")));
    // Nobody waits any more, so the other way around is fine too.
    assert_eq!(host.pass("c", &["b", "a"], "Hé"), Ok(json!("Hé")));
    assert_eq!(
        host.pass("a", &["b", "nobody"], "Hé"),
        Err(CommandError::Unavailable)
    );
}

#[test]
fn a_module_that_would_wait_for_itself_is_told_so() {
    let host = Host::new();
    host.start(&["a", "b", "c"], &host.peer(&[]));

    for route in [&["a"][..], &["b", "a"], &["b", "c", "a"], &["b", "b"]] {
        assert_eq!(host.pass("a", route, ""), Err(CommandError::Circular));
    }
    assert_eq!(host.pass("a", &["b", "c"], "goes on"), Ok(json!("goes on")));
}

/// Neither of these is in the chain of the other when it starts to wait.
#[test]
fn modules_that_come_to_wait_for_each_other_dont_wait_forever() {
    let host = Host::new();
    host.start(&["a", "b"], &host.peer(&[]));
    let pass = |first: &str, second: &str| {
        let payload = json!({"route": ["gate", second], "text": "done"});
        host.modules.send(first, first, RELAY, "pass", &payload)
    };
    let both = [pass("a", "b"), pass("b", "a")];
    host.until_at_gate(2);

    host.gate.add_permits(2);

    let results = both.map(within_time);
    assert!(
        results.contains(&Err(CommandError::Circular)),
        "{results:?}"
    );
    assert!(results.contains(&Ok(json!("done"))), "{results:?}");
}

#[test]
fn a_wait_ends_with_the_module_that_waits() {
    let host = Host::new();
    let module = host.peer(&[]);
    host.start(&["a", "b"], &module);
    let payload = json!({"route": ["b", "gate"], "text": ""});
    let waiting = host.modules.send("a", "a", RELAY, "pass", &payload);
    host.until_at_gate(1);

    host.modules.stop("a");
    assert_eq!(within_time(waiting), Err(CommandError::Unavailable));
    host.start(&["a"], &module);
    host.gate.add_permits(1);

    assert_eq!(host.pass("b", &["a"], "back"), Ok(json!("back")));
}

#[test]
fn a_target_that_crashes_is_gone_for_the_module_that_waits_for_it() {
    let host = Host::new();
    host.start(&["a", "b"], &host.peer(&[CONTROL_NOTES]));

    let trap = host.modules.send("a", "b", NOTES, "trap", &Value::Null);

    assert_eq!(within_time(trap), Err(CommandError::Unavailable));
    assert_eq!(host.pass("a", &["b"], ""), Err(CommandError::Unavailable));
    assert_eq!(host.pass("a", &[], "goes on"), Ok(json!("goes on")));
}

#[test]
fn logic_can_send_no_more_than_a_ui() {
    let host = Host::new();
    host.start(&["a", "b"], &host.peer(&[]));

    // It is refused before b gets it, which would wait at the gate.
    assert_eq!(
        host.pass("a", &["grow", "b", "gate"], ""),
        Err(CommandError::TooLarge)
    );
    // The result comes back through a, which would be the one to stop.
    assert_eq!(
        host.pass("a", &["b", "grow"], ""),
        Err(CommandError::TooLarge)
    );
    assert_eq!(host.pass("a", &["b"], "goes on"), Ok(json!("goes on")));
}

// Commands to the app

impl Host {
    /// Has the app do the commands of the relay for instances that aren't a module. What it gets is
    /// in the list.
    fn relay_of_the_app(
        &self,
        answer: impl Fn(&str, &Value) -> Result<Value, CommandError> + Send + Sync + 'static,
    ) -> Arc<Mutex<Vec<(String, String, Value)>>> {
        let sent: Arc<Mutex<Vec<_>>> = Arc::default();
        self.modules.do_commands_of(RELAY, {
            let sent = Arc::clone(&sent);
            move |command| {
                assert_eq!(command.sender.module_id(), "com.alice.notes");
                let answer = answer(command.instance, &command.arguments);
                let (instance, name) = (command.instance.to_owned(), command.name.to_owned());
                sent.lock()
                    .unwrap()
                    .push((instance, name, command.arguments));
                Box::pin(async move { answer })
            }
        });
        sent
    }
}

fn in_capitals(_: &str, arguments: &Value) -> Result<Value, CommandError> {
    let text = arguments["text"].as_str().unwrap_or_default();
    Ok(json!(text.to_uppercase()))
}

#[test]
fn an_instance_of_the_app_gets_the_commands_of_uis_and_logic_by_the_names_of_the_arguments() {
    let host = Host::new();
    host.start(&["a"], &host.peer(&[]));
    let sent = host.relay_of_the_app(in_capitals);

    let from_ui = json!({"route": ["b"], "text": "hi"});
    let to_ui = within_time(host.modules.send("a", "app", RELAY, "pass", &from_ui));
    let to_logic = host.pass("a", &["app", "c"], "ho");
    let newest = within_time(host.modules.send("a", "app", RELAY, "newest", &Value::Null));

    assert_eq!(to_ui, Ok(json!("HI")));
    assert_eq!(to_logic, Ok(json!("HO")));
    assert_eq!(newest, Ok(json!("")));
    let from_logic = json!({"route": ["c"], "text": "ho"});
    let pass = |arguments| ("app".to_owned(), "pass".to_owned(), arguments);
    assert_eq!(
        *sent.lock().unwrap(),
        [
            pass(from_ui),
            pass(from_logic),
            ("app".to_owned(), "newest".to_owned(), json!({}))
        ]
    );
}

type End = fn(&Host);

#[test]
fn the_app_knows_when_the_instance_that_sent_a_command_ended() {
    let ends: [(&str, End); 4] = [
        ("stopped", |host| host.modules.stop("a")),
        ("started again", |host| host.start(&["a"], &host.peer(&[]))),
        ("crashed", |host| {
            let trap = host.modules.send("a", "a", NOTES, "trap", &Value::Null);
            assert_eq!(within_time(trap), Err(CommandError::Unavailable));
        }),
        ("shut down", |host| host.runtime.shutdown()),
    ];
    for (how, end) in ends {
        let host = Host::new();
        host.start(&["a", "b"], &host.peer(&[]));
        let senders: Arc<Mutex<Vec<Sender>>> = Arc::default();
        host.modules.do_commands_of(RELAY, {
            let senders = Arc::clone(&senders);
            move |command| {
                senders.lock().unwrap().push(command.sender);
                Box::pin(async { Ok(json!("")) })
            }
        });
        let payload = json!({"route": [], "text": ""});
        within_time(host.modules.send("a", "app", RELAY, "pass", &payload)).unwrap();
        host.pass("a", &["app"], "").unwrap();
        host.pass("b", &["app"], "").unwrap();
        let [from_ui, from_logic, other] = &senders.lock().unwrap()[..] else {
            panic!("not three commands");
        };
        assert!(from_ui.runs() && from_logic.runs() && other.runs());

        end(&host);

        within_time(from_ui.clone().ended());
        assert!(!from_ui.runs() && !from_logic.runs(), "{how}");
        assert_eq!(other.runs(), how != "shut down", "{how}");
    }
}

#[test]
fn an_instance_that_is_stopped_doesnt_run_from_that_moment() {
    let host = Host::new();
    host.start(&["a"], &host.peer(&[]));
    let runs = Arc::new(Mutex::new(None));
    host.modules.do_commands_of(RELAY, {
        let runs = Arc::clone(&runs);
        move |command| {
            *runs.lock().unwrap() = Some(command.sender);
            Box::pin(async { Ok(json!("")) })
        }
    });
    let payload = json!({"route": [], "text": ""});
    drop(host.modules.send("a", "app", RELAY, "pass", &payload));
    let sender = runs.lock().unwrap().take().unwrap();

    host.modules.stop("a");

    assert!(!sender.runs());
}

#[test]
fn a_command_to_the_app_runs_when_it_is_sent_also_when_nobody_waits() {
    let host = Host::new();
    host.start(&["a"], &host.peer(&[]));
    let sent = host.relay_of_the_app(in_capitals);

    let payload = json!({"route": [], "text": "hi"});
    drop(host.modules.send("a", "app", RELAY, "pass", &payload));

    assert_eq!(sent.lock().unwrap().len(), 1);
}

#[test]
fn the_app_gets_no_command_that_the_sender_may_not_send_or_that_is_for_a_module() {
    let host = Host::new();
    host.start(&["a", "b"], &host.peer(&[]));
    let stranger = manifest_with(&format!("implements = [\"{RELAY}\"]\n"));
    let stranger = host.load(relay_with_result("string", "(error $name)"), &stranger);
    host.start(&["stranger"], &stranger.unwrap());
    let sent = host.relay_of_the_app(in_capitals);
    let payload = json!({"route": [], "text": "hi"});
    let send = |sender, target, command| {
        within_time(host.modules.send(sender, target, RELAY, command, &payload))
    };

    assert_eq!(send("stranger", "app", "pass"), Err(CommandError::Denied));
    assert_eq!(send("a", "app", "other"), Err(CommandError::UnknownCommand));
    assert_eq!(
        send("nobody", "app", "pass"),
        Err(CommandError::Unavailable)
    );
    assert_eq!(send("a", "b", "pass"), Ok(json!("hi")));
    assert_eq!(host.pass("a", &["b"], "hi"), Ok(json!("hi")));

    assert_eq!(*sent.lock().unwrap(), []);
}

#[test]
fn a_refusal_of_the_app_reaches_the_ui_and_the_logic() {
    let host = Host::new();
    host.start(&["a"], &host.peer(&[]));
    host.relay_of_the_app(|instance_id, _| match instance_id {
        "full" => Err(CommandError::Failed {
            reason: "playing".to_owned(),
        }),
        "odd" => Ok(json!(1)),
        "long" => Ok("a".repeat(MAX_PAYLOAD_BYTES).into()),
        _ => Err(CommandError::Unavailable),
    });
    let payload = json!({"route": [], "text": ""});
    let from_ui = |target| within_time(host.modules.send("a", target, RELAY, "pass", &payload));

    assert_eq!(from_ui("full"), failed("playing"));
    assert_eq!(host.pass("a", &["full"], ""), failed("playing"));
    assert_eq!(from_ui("gone"), Err(CommandError::Unavailable));
    assert_eq!(
        host.pass("a", &["gone"], ""),
        Err(CommandError::Unavailable)
    );
    assert_eq!(host.pass("a", &["odd"], ""), Err(CommandError::Unsupported));
    assert_eq!(host.pass("a", &["long"], ""), Err(CommandError::TooLarge));
    let long = json!({"route": [], "text": "a".repeat(MAX_PAYLOAD_BYTES)});
    let too_long = host.modules.send("a", "full", RELAY, "pass", &long);
    assert_eq!(within_time(too_long), Err(CommandError::TooLarge));
    assert_eq!(
        host.pass("a", &["grow", "full"], ""),
        Err(CommandError::TooLarge)
    );
}

// Loading

/// The peer as if it was made for version 1.0.0 of the relay, which had no `newest`.
fn older_peer() -> Vec<u8> {
    let mut wasm = PEER_WASM.to_vec();
    for (new, old) in [
        ("test:relay/commands@1.1.0", "test:relay/commands@1.0.0"),
        ("test:relay/client@1.1.0", "test:relay/client@1.0.0"),
        ("newest", "oldest"),
    ] {
        let places: Vec<_> = wasm
            .windows(new.len())
            .enumerate()
            .filter(|(_, bytes)| *bytes == new.as_bytes())
            .map(|(place, _)| place)
            .collect();
        assert!(!places.is_empty(), "{new}");
        for place in places {
            wasm[place..place + new.len()].copy_from_slice(old.as_bytes());
        }
    }
    wasm
}

#[test]
fn modules_with_different_minor_versions_work_together() {
    let host = Host::new();
    host.start(&["new", "new-too"], &host.peer(&[]));
    let older = host.load(older_peer(), &manifest(&[])).unwrap();
    host.start(&["old"], &older);
    let ask = |sender: &str, target: &str| {
        let payload = json!({"target": target});
        within_time(
            host.modules
                .send(sender, sender, RELAY, "askNewest", &payload),
        )
    };

    assert_eq!(ask("new", "new-too"), Ok(json!("1.1.0")));
    assert_eq!(ask("new", "old"), Err(CommandError::Unsupported));
    // What this one asks is in no version that the app knows.
    assert_eq!(ask("old", "new"), Err(CommandError::Unsupported));
    assert_eq!(host.pass("new", &["old", "new-too"], "a"), Ok(json!("a")));
}

#[test]
fn a_module_that_calls_what_it_may_not_control_doesnt_load() {
    let host = Host::new();
    let read_only = format!(
        "implements = [\"{NOTES}\"]\n[[requires]]\ninterface = \"{RELAY}\"\naccess = \"read\"\n"
    );

    for contract in [format!("implements = [\"{RELAY}\"]\n"), read_only] {
        let Err(LoadError::Unsatisfied(problem)) =
            host.load(PEER_WASM.to_vec(), &manifest_with(&contract))
        else {
            panic!("it loads with {contract}");
        };
        assert!(problem.contains("control over test:relay@1"), "{problem}");
    }
}

const CALL_ERROR: &str = r#"(variant (case "unavailable") (case "busy") (case "circular")
    (case "denied") (case "unsupported") (case "too-large") (case "failed" string))"#;

/// A relay whose `pass` gives a result of this type, and always the one that is all zeros.
fn relay_with_result(ok: &str, call_error: &str) -> Vec<u8> {
    relay(
        r#"(param "route" (list string)) (param "text" string)"#,
        ok,
        call_error,
        0,
    )
}

/// The same for a `pass` with other parameters, which are lists or texts. It has 1.3 MB for them.
/// When its result is a list or a text too, it has this length.
fn relay(parameters: &str, ok: &str, call_error: &str, length: u32) -> Vec<u8> {
    let interface_error = call_error.replace("$name", "$imported");
    let exported_error = call_error.replace("$name", "$exported");
    let own_error = call_error.replace("$name", "$own");
    let length: String = length
        .to_le_bytes()
        .map(|byte| format!("\\{byte:02x}"))
        .concat();
    let core_parameters = "i32 i32 ".repeat(parameters.matches("(param").count());
    wat::parse_str(format!(
        r#"(component
            (core module $m
                (memory (export "memory") 20)
                (data (i32.const 12) "\00\04\00\00{length}")
                (func (export "realloc") (param i32 i32 i32 i32) (result i32) (i32.const 1024))
                (func (export "pass") (param {core_parameters}) (result i32) (i32.const 8)))
            (core instance $i (instantiate $m))
            (type $own {CALL_ERROR})
            (func $pass {parameters} (result (result {ok} {own_error}))
                (canon lift (core func $i "pass") (memory (core memory $i "memory"))
                    (realloc (core func $i "realloc"))))
            (component $interface
                (type $variant {CALL_ERROR})
                (import "error" (type $imported (eq $variant)))
                (import "pass" (func $pass {parameters} (result (result {ok} {interface_error}))))
                (export $exported "call-error" (type $imported))
                (export "pass" (func $pass)
                    (func {parameters} (result (result {ok} {exported_error})))))
            (instance $commands (instantiate $interface
                (with "error" (type $own)) (with "pass" (func $pass))))
            (export "test:relay/commands@1.0.0" (instance $commands)))"#
    ))
    .unwrap()
}

/// A module whose `newest` sends `target` a `pass` with a list of 130,000 values that are all
/// zeros. For this one `pass` gives a list of `answers`, and it gives that on as a text.
fn caller(values: &str, answers: &str) -> Vec<u8> {
    wat::parse_str(format!(
        r#"(component
            (import "test:relay/client@1.0.0" (instance $client
                (type $variant {CALL_ERROR})
                (export "call-error" (type $error (eq $variant)))
                (export "pass" (func (param "instance" string) (param "values" (list {values}))
                    (result (result (list {answers}) (error $error)))))))
            (core module $libc
                (memory (export "memory") 20)
                (data (i32.const 32) "target")
                (func (export "realloc") (param i32 i32 i32 i32) (result i32) (i32.const 1024)))
            (core instance $libc (instantiate $libc))
            (core func $pass (canon lower (func $client "pass")
                (memory (core memory $libc "memory"))
                (realloc (core func $libc "realloc"))))
            (core module $m
                (import "client" "pass" (func $pass (param i32 i32 i32 i32 i32)))
                (func (export "newest") (result i32)
                    (call $pass (i32.const 32) (i32.const 6)
                        (i32.const 1024) (i32.const 130000) (i32.const 8))
                    (i32.const 8)))
            (core instance $i (instantiate $m
                (with "client" (instance (export "pass" (func $pass))))))
            (type $own {CALL_ERROR})
            (func $newest (result (result string (error $own)))
                (canon lift (core func $i "newest") (memory (core memory $libc "memory"))
                    (realloc (core func $libc "realloc"))))
            (component $interface
                (type $variant {CALL_ERROR})
                (import "error" (type $imported (eq $variant)))
                (import "newest" (func $newest (result (result string (error $imported)))))
                (export $exported "call-error" (type $imported))
                (export "newest" (func $newest)
                    (func (result (result string (error $exported))))))
            (instance $commands (instantiate $interface
                (with "error" (type $own)) (with "newest" (func $newest))))
            (export "test:relay/commands@1.0.0" (instance $commands)))"#
    ))
    .unwrap()
}

/// 128 bytes in the memory of a module, and 8 for the smallest value of a type that has it.
const LARGE: &str = "(tuple u64 u64 u64 u64 u64 u64 u64 u64 u64 u64 u64 u64 u64 u64 u64 u64)";

/// Modules can have different versions of a type, in which the same value takes 8 bytes for one
/// and 136 for the other.
#[test]
fn a_payload_counts_as_it_is_in_the_module_that_gets_it() {
    let host = Host::new();
    let implements = manifest_with(&format!("implements = [\"{RELAY}\"]\n"));
    let controls = manifest_with(&format!(
        "implements = [\"{RELAY}\"]\n[[requires]]\ninterface = \"{RELAY}\"\naccess = \"control\"\n"
    ));
    let large = format!("(result (error {LARGE}))");
    let list_of = |values: &str| format!("(param \"values\" (list {values}))");
    let send = |values: &str, answers: &str, target: Vec<u8>| {
        let sender = host.load(caller(values, answers), &controls).unwrap();
        let target = host.load(target, &implements).unwrap();
        host.start(&["sender"], &sender);
        host.start(&["target"], &target);
        let from_ui = |instance: &str, command: &str, payload: Value| {
            let send = host
                .modules
                .send(instance, instance, RELAY, command, &payload);
            within_time(send)
        };
        let answer = from_ui("sender", "newest", Value::Null);
        // Neither of them was stopped by it.
        assert!(from_ui("target", "pass", json!({"values": []})).is_ok());
        assert_ne!(
            from_ui("sender", "newest", Value::Null),
            Err(CommandError::Unavailable)
        );
        answer
    };
    let small = |length| {
        relay(
            &list_of("(result)"),
            "(list (result))",
            "(error $name)",
            length,
        )
    };
    let large_values = relay(&list_of(&large), "(list (result))", "(error $name)", 0);

    assert_eq!(
        send("(result)", "(result)", small(130_000)),
        Ok(json!("\0".repeat(130_000)))
    );
    assert_eq!(
        send("(result)", "(result)", large_values),
        Err(CommandError::TooLarge)
    );
    assert_eq!(
        send("(result)", &large, small(130_000)),
        Err(CommandError::TooLarge)
    );
}

/// wasmtime stops a module that gets a value of another type than it asks for, so a target could
/// stop whoever calls it.
#[test]
fn a_result_of_another_type_doesnt_reach_the_module_that_waits_for_it() {
    let host = Host::new();
    let relay = manifest_with(&format!("implements = [\"{RELAY}\"]\n"));
    let odd = host.load(relay_with_result("u32", "(error $name)"), &relay);
    host.start(&["odd"], &odd.unwrap());
    let even = host.load(relay_with_result("string", "(error $name)"), &relay);
    host.start(&["even"], &even.unwrap());
    host.start(&["a"], &host.peer(&[]));

    assert_eq!(host.pass("odd", &[], ""), Ok(json!(1024)));
    assert_eq!(host.pass("a", &["odd"], ""), Err(CommandError::Unsupported));
    assert_eq!(host.pass("a", &["even"], ""), Ok(json!("")));
}

/// The app knows the names of its own commands before, and what they take only now.
#[test]
fn a_module_without_the_command_of_an_action_doesnt_load() {
    let host = Host::new();
    let with_action = |command: &str| {
        manifest(&[])
            + &format!(
                "[[actions]]\nid = \"go\"\nlabel = \"Go\"\ninterface = \"{RELAY}\"\n\
                 command = \"{command}\"\n"
            )
    };
    assert!(
        host.load(PEER_WASM.to_vec(), &with_action("newest"))
            .is_ok()
    );

    for (wasm, command, reason) in [
        (
            older_peer(),
            "newest",
            "the action go: test:relay@1 has no command `newest`",
        ),
        (
            PEER_WASM.to_vec(),
            "pass",
            "the action go: `pass` of test:relay@1 needs arguments, and a key gives none",
        ),
    ] {
        let Err(LoadError::NotImplemented(problem)) = host.load(wasm, &with_action(command)) else {
            panic!("it loads, but {reason}");
        };
        assert_eq!(problem, reason);
    }
}

#[test]
fn a_module_without_the_commands_that_it_says_it_has_doesnt_load() {
    let host = Host::new();
    let relay = manifest_with(&format!("implements = [\"{RELAY}\"]\n"));
    let nothing = wat::parse_str("(component)").unwrap();

    for (wasm, reason) in [
        (nothing, "doesn't export test:relay/commands@1.0.0"),
        (
            relay_with_result("string", ""),
            "pass of test:relay@1: its result has no call-error",
        ),
        (
            relay_with_result("string", "(error string)"),
            "pass of test:relay@1: its result has no call-error",
        ),
    ] {
        let Err(LoadError::NotImplemented(problem)) = host.load(wasm, &relay) else {
            panic!("it loads, but {reason}");
        };
        assert!(problem.contains(reason), "{problem}");
    }
}
