//! The example of the Rust SDK, `sdk/examples/hello-module`, from its package to what it says and
//! does. It has nothing but the SDK, so this is also the test that the SDK and the host go together.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Write};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};
use streamline_core::store::{QUEUE_CAPACITY, Store, StoreMessage, Subscription};
use streamline_db::Writer;
use streamline_plugin_api::interfaces::{self, DECK};
use streamline_plugin_host::{
    Bundled, CommandError, CompileCache, Folders, InstalledPackage, LifecycleParts,
    MODULE_INTERFACE, MODULE_MESSAGES_INTERFACE, ModuleLifecycle, ModuleUis, Modules, Package,
    UnpackCache, test_hooks,
};
use streamline_test_module::{HELLO_MANIFEST, HELLO_MESSAGES, HELLO_WASM, HELLO_WIT};
use tempfile::TempDir;
use tokio::time::timeout;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

const HELLO: &str = "com.example:hello@1";
/// The module has no window, so its one instance has the id of the module.
const INSTANCE: &str = "com.example.hello";

/// Nothing in a test takes this long, unless it hangs.
const WAIT: Duration = Duration::from_secs(20);

/// Between two things that a test does again and again, so the module has room to run.
const PAUSE: Duration = Duration::from_micros(100);

/// Compiles in a process of its own, for the tests here that load a module.
#[test]
fn compiles_for_the_other_tests() {
    test_hooks::compile_if_asked();
}

/// The hello-module in an app that has decks.
struct Rig {
    store: Arc<Store>,
    modules: Arc<Modules>,
    lifecycle: Arc<ModuleLifecycle>,
    /// The commands that the decks got, such as `deck-a pause`.
    deck_commands: Arc<Mutex<Vec<String>>>,
    tasks: tokio::runtime::Runtime,
    folder: TempDir,
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.lifecycle.shutdown();
    }
}

impl Rig {
    fn new() -> Self {
        Self::in_language("en")
    }

    fn in_language(language: &str) -> Self {
        let rig = Self::without_the_module(language);
        rig.lifecycle.installed([package(&rig.folder)]);
        rig.wait_until_it_runs();
        rig
    }

    fn without_the_module(language: &str) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::new(1));
        let modules = Arc::new(Modules::new(Arc::clone(&store), interfaces::all()));
        let deck_commands = Arc::<Mutex<Vec<String>>>::default();
        let got = Arc::clone(&deck_commands);
        modules.do_commands_of(DECK, move |command| {
            let answer = match command.instance {
                "deck-busy" => Err(CommandError::Busy),
                "deck-closed" => Err(CommandError::Unavailable),
                deck_id => {
                    let command = format!("{deck_id} {}", command.name);
                    got.lock().unwrap().push(command);
                    Ok(Value::Null)
                }
            };
            Box::pin(async { answer })
        });
        let tasks = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_time()
            .build()
            .unwrap();
        let database = folder.path().join("streamline.db");
        let writer = Writer::spawn(streamline_db::open(&database).unwrap());
        let parts = LifecycleParts {
            store: Arc::clone(&store),
            modules: Arc::clone(&modules),
            uis: Arc::new(ModuleUis::default()),
            built_ins: Bundled::parse("modules = []").unwrap(),
            unpack_cache: Arc::new(UnpackCache::new(folder.path().join("cache"))),
            compile_program: test_hooks::compile_program(),
            compile_cache: Arc::new(CompileCache::new(folder.path().join("compiled"))),
            tasks: tasks.handle().clone(),
            db_writer: Arc::new(writer),
            language: language.to_owned(),
            folders: Arc::new(Folders::new(folder.path().join("plugin-data"), |_| None)),
            host_functions: Arc::new(|_| Ok(())),
        };
        let lifecycle =
            ModuleLifecycle::new(parts, &streamline_db::open(&database).unwrap()).unwrap();
        Rig {
            store,
            modules,
            lifecycle,
            deck_commands,
            tasks,
            folder,
        }
    }

    fn wait_until_it_runs(&self) {
        self.wait_until("it shows its state", |rig| {
            rig.shown(INSTANCE, HELLO)
                .is_some_and(|hello| !hello.is_empty())
        });
    }

    fn turn(&self, on: bool) {
        self.lifecycle.set_enabled(INSTANCE, on).unwrap();
    }

    fn deck_shows(&self, deck_id: &str, fields: Value) {
        let Value::Object(fields) = fields else {
            panic!("{fields} are no fields");
        };
        self.store.publish(deck_id, DECK, fields).unwrap();
    }

    fn deck_sends(&self, deck_id: &str, event: &str, payload: Value) {
        self.store.emit(deck_id, DECK, event, payload).unwrap();
    }

    /// Sends the module a command, as a window of its own would.
    fn tell(&self, command: &str, payload: Value) -> Result<Value, CommandError> {
        let answer = self
            .modules
            .send(INSTANCE, INSTANCE, HELLO, command, &payload);
        self.tasks
            .block_on(async { timeout(WAIT, answer).await })
            .expect("it hangs")
    }

    fn shown(&self, instance: &str, interface: &str) -> Option<Map<String, Value>> {
        let everything = self.next_messages(&self.store.subscribe(QUEUE_CAPACITY));
        let [StoreMessage::Snapshot { entries, .. }, ..] = &everything[..] else {
            panic!("{everything:?} does not start with a snapshot");
        };
        entries
            .iter()
            .find(|entry| entry.instance == instance && entry.interface == interface)
            .map(|entry| entry.state.clone())
    }

    fn next_messages(&self, subscription: &Subscription) -> Vec<StoreMessage> {
        self.tasks
            .block_on(async { timeout(WAIT, subscription.messages()).await })
            .expect("nothing comes")
    }

    fn wait_until(&self, what: &str, condition: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + WAIT;
        while !condition(self) {
            assert!(
                Instant::now() < deadline,
                "not {what}: {:?}, {:?}",
                self.shown(INSTANCE, MODULE_INTERFACE),
                self.shown(INSTANCE, HELLO)
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn wait_until_played(&self, songs: u32) {
        self.wait_until(&format!("{songs} songs played"), |rig| {
            rig.shown(INSTANCE, HELLO).unwrap()["songsPlayed"] == songs
        });
    }
}

/// What the host logs.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Write for Log {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// What `streamline-plugin pack` makes of the folder of the module.
fn package(folder: &TempDir) -> InstalledPackage {
    let path = folder.path().join("hello.slplugin");
    let mut zip = ZipWriter::new(File::create(&path).unwrap());
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let messages =
        HELLO_MESSAGES.map(|(name, content)| (format!("ui/messages/{name}"), content.as_bytes()));
    let others = [
        ("manifest.toml", HELLO_MANIFEST.as_bytes()),
        ("logic.wasm", HELLO_WASM),
        ("interfaces/hello.wit", HELLO_WIT.as_bytes()),
    ]
    .map(|(name, content)| (name.to_owned(), content));
    for (name, content) in others.into_iter().chain(messages) {
        zip.start_file(name, stored).unwrap();
        zip.write_all(content).unwrap();
    }
    zip.finish().unwrap();
    let package = Package::read(&path).unwrap();
    InstalledPackage {
        id: package.manifest().id.clone(),
        version: package.manifest().version.to_string(),
        sha256: package.sha256().to_owned(),
        path,
    }
}

#[test]
fn it_answers_a_command_and_sends_an_event() {
    let rig = Rig::new();
    let everything = rig.store.subscribe(QUEUE_CAPACITY);
    rig.next_messages(&everything);

    let greeting = rig.tell("greet", json!({"name": "Alice"}));

    assert_eq!(greeting, Ok(json!("Hello Alice! 0 songs played so far.")));
    let messages = rig.next_messages(&everything);
    assert!(
        matches!(
            &messages[..],
            [StoreMessage::Event { instance, interface, event, payload, .. }]
                if instance == INSTANCE
                    && interface == HELLO
                    && event == "greeted"
                    && *payload == json!("Alice")
        ),
        "{messages:?}"
    );
}

#[test]
fn it_speaks_the_language_of_the_app() {
    for (language, greeting) in [
        ("nl", "Hello Alice! Tot nu toe 0 nummers gespeeld."),
        ("de", "Hello Alice! 0 songs played so far."),
    ] {
        let rig = Rig::in_language(language);

        assert_eq!(
            rig.tell("greet", json!({"name": "Alice"})),
            Ok(json!(greeting)),
            "{language}"
        );
    }
}

#[test]
fn it_goes_by_what_the_user_chose() {
    let rig = Rig::new();
    let chosen = r#"{"greeting": "Good morning", "messageEvery": 2}"#.to_owned();

    rig.lifecycle
        .follow_defaults(|| Some(HashMap::from([(INSTANCE.to_owned(), chosen)])));

    // It hears of it like of everything else, one thing after the other.
    rig.wait_until("it greets like that", |rig| {
        let greeting = rig.tell("greet", json!({"name": "Alice"})).unwrap();
        greeting == "Good morning Alice! 0 songs played so far."
    });
    for songs in 1..=5 {
        rig.deck_sends("deck-a", "ended", json!({"loadId": songs}));
        rig.wait_until_played(songs);
    }
    let texts = || {
        let shown = rig.shown(INSTANCE, MODULE_MESSAGES_INTERFACE)?;
        let open = shown["open"].as_array()?.iter();
        Some(open.map(|it| it["text"].clone()).collect::<Vec<_>>())
    };
    let expected = ["2 songs played so far.", "4 songs played so far."].map(Value::from);
    assert_eq!(texts(), Some(expected.to_vec()));
}

#[test]
fn its_errors_come_with_their_reason() {
    let rig = Rig::new();

    let refused = rig.tell("greet", json!({"name": ""}));

    let reason = "noName".to_owned();
    assert_eq!(refused, Err(CommandError::Failed { reason }));
}

#[test]
fn it_counts_the_songs_that_the_decks_play() {
    let rig = Rig::new();
    assert_eq!(rig.shown(INSTANCE, HELLO).unwrap()["songsPlayed"], 0);

    rig.deck_shows("deck-a", json!({"isPlaying": true}));
    rig.deck_sends("deck-a", "ended", json!({"loadId": 1}));
    rig.wait_until_played(1);
    rig.deck_sends("deck-b", "nearEnd", json!({"loadId": 1, "remaining": 9.5}));
    rig.deck_sends("deck-b", "ended", json!({"loadId": 1}));
    rig.wait_until_played(2);

    let greeting = rig.tell("greet", json!({"name": "Bob"}));
    assert_eq!(greeting, Ok(json!("Hello Bob! 2 songs played so far.")));
}

#[test]
fn it_pauses_the_decks_that_play() {
    let rig = Rig::new();
    let playing = json!({"isPlaying": true, "volume": 1});
    for deck_id in ["deck-a", "deck-b", "deck-c", "deck-closed"] {
        rig.deck_shows(deck_id, playing.clone());
    }
    rig.deck_shows("deck-b", json!({"isPlaying": false}));
    rig.deck_sends("deck-a", "ended", json!({"loadId": 1}));
    // By then it has the state from before the event too.
    rig.wait_until_played(1);

    assert_eq!(rig.tell("pauseAll", Value::Null), Ok(json!(2)));
    assert_eq!(
        *rig.deck_commands.lock().unwrap(),
        ["deck-a pause", "deck-c pause"]
    );
}

#[test]
fn a_deck_that_cant_pause_keeps_no_other_from_it() {
    let rig = Rig::new();
    for deck_id in ["deck-a", "deck-busy", "deck-c"] {
        rig.deck_shows(deck_id, json!({"isPlaying": true}));
    }
    rig.deck_sends("deck-a", "ended", json!({"loadId": 1}));
    rig.wait_until_played(1);

    assert_eq!(rig.tell("pauseAll", Value::Null), Err(CommandError::Busy));
    assert_eq!(
        *rig.deck_commands.lock().unwrap(),
        ["deck-a pause", "deck-c pause"]
    );
}

#[test]
fn it_says_so_when_it_doesnt_know_the_decks_yet() {
    let rig = Rig::without_the_module("en");
    rig.deck_shows("deck-a", json!({"isPlaying": true}));
    rig.lifecycle.installed([package(&rig.folder)]);

    // Its first command may come before what the decks show, or after it.
    for _ in 0..5 {
        let deadline = Instant::now() + WAIT;
        loop {
            match rig.tell("pauseAll", Value::Null) {
                Ok(paused) => {
                    assert_eq!(paused, 1);
                    break;
                }
                Err(CommandError::Unavailable) => {}
                Err(error) => {
                    let reason = "notReady".to_owned();
                    assert_eq!(error, CommandError::Failed { reason });
                }
            }
            assert!(Instant::now() < deadline, "it never knows the decks");
            thread::sleep(PAUSE);
        }
        rig.turn(false);
        rig.turn(true);
    }
}

#[test]
fn turning_it_off_while_it_counts_is_no_crash() {
    let log = Log::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_max_level(tracing::Level::WARN)
        .with_writer(move || writer.clone());
    // For all tests in this file, because the module runs on other threads. None of them crashes.
    tracing::subscriber::set_global_default(subscriber.finish()).unwrap();
    let rig = Rig::new();

    // The songs keep ending until the test does.
    let store = Arc::downgrade(&rig.store);
    thread::spawn(move || {
        while let Some(store) = store.upgrade() {
            let payload = json!({"loadId": 1});
            store.emit("deck-a", DECK, "ended", payload).unwrap();
            thread::sleep(PAUSE);
        }
    });
    for _ in 0..4 {
        rig.wait_until("it counts", |rig| {
            let hello = rig.shown(INSTANCE, HELLO).unwrap_or_default();
            hello.get("songsPlayed").and_then(Value::as_u64) > Some(0)
        });
        rig.turn(false);
        rig.turn(true);
    }

    let log = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    assert!(!log.contains("crashed"), "{log:.3000}");
}

#[test]
fn a_deck_of_a_later_version_does_not_break_it() {
    let rig = Rig::new();
    rig.store.register_interface(
        DECK,
        interfaces::deck()
            .field("crossfade", streamline_plugin_api::FieldType::Json)
            .event("rewound"),
    );

    let playing = json!({
        "isPlaying": true,
        "crossfade": {"seconds": 3},
        "currentSong": {"id": null, "title": "Intro", "artist": null, "album": null, "year": 1999},
    });
    rig.deck_shows("deck-a", playing);
    rig.deck_sends("deck-a", "rewound", json!({"loadId": 1}));
    rig.deck_sends("deck-a", "ended", json!({"loadId": 1, "wasSkipped": false}));
    rig.wait_until_played(1);

    assert_eq!(rig.tell("pauseAll", Value::Null), Ok(json!(1)));
}
