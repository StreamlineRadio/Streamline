//! What the host gives a module for itself: the log, its settings, the time, timers, messages, files,
//! folders, connections, requests and background work. With the real module in
//! `dev/test-module/background`, from its package on.

mod background;
mod engine;
mod files_and_connections;
mod folders;
mod http;
mod song_list;
mod window_names;

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Write};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};
use streamline_core::open_files::raise_open_files_limit;
use streamline_core::store::{FieldType, InterfaceSchema, QUEUE_CAPACITY, Store, StoreMessage};
use streamline_db::Writer;
use streamline_plugin_host::{
    Bundled, CommandError, CompileCache, Folders, InstalledPackage, LifecycleParts,
    MODULE_INTERFACE, MODULE_MESSAGES_INTERFACE, ModuleLifecycle, ModuleUis, ModuleWindow, Modules,
    Package, UnpackCache, test_hooks,
};
use streamline_test_module::BACKGROUND_WASM;
use tempfile::TempDir;
use tokio::time::timeout;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

const BACKGROUND: &str = "test:background@1";
const CALLER: &str = "test:caller@1";
/// Without commands, so any module can say that it implements it.
const NOTES: &str = "test:notes@1";

/// Nothing in a test takes this long, unless it hangs.
const WAIT: Duration = Duration::from_secs(20);

const SETTINGS: &str = r#"
[[settings]]
key = "showTitles"
label = "Show titles"
type = "switch"
default = true

[[settings]]
key = "fade"
label = "Fade"
type = "number"
default = 3
minimum = 0
maximum = 10
step = 0.5
"#;

/// Compiles in a process of its own, for the tests here that load a module.
#[test]
fn compiles_for_the_other_tests() {
    test_hooks::compile_if_asked();
}

/// The module in an app, under an id that the test chooses. The tests share one log, and the id tells
/// what is from which test.
struct Rig {
    module_id: String,
    store: Arc<Store>,
    modules: Arc<Modules>,
    lifecycle: Arc<ModuleLifecycle>,
    compile_cache: Arc<CompileCache>,
    tasks: tokio::runtime::Runtime,
    folder: TempDir,
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.lifecycle.shutdown();
    }
}

impl Rig {
    /// The module without a window, once it runs.
    fn headless(module_id: &str) -> Self {
        let rig = Self::new(module_id, "kind = \"headless\"\n", SETTINGS);
        rig.wait_until_it_runs(module_id);
        rig
    }

    /// The module in these windows, once they run.
    fn windows(module_id: &str, window_ids: &[&str]) -> Self {
        let kind = "kind = \"window\"\nui = { defaultSize = { width = 400, height = 300 } }\n";
        let rig = Self::new(module_id, kind, SETTINGS);
        let windows: Vec<_> = window_ids.iter().map(|id| (*id, "{}")).collect();
        rig.follow(&windows);
        for window_id in window_ids {
            rig.wait_until_it_runs(window_id);
        }
        rig
    }

    fn new(module_id: &str, kind: &str, more: &str) -> Self {
        Self::with_logic(
            module_id,
            BACKGROUND_WASM,
            BACKGROUND,
            &format!("{kind}{more}"),
        )
    }

    fn with_logic(module_id: &str, logic: &[u8], implements: &str, more: &str) -> Self {
        Self::with_files(module_id, logic, implements, more, "en", &[])
    }

    /// The module without a window, in an app in this language and with these message files.
    fn in_language(module_id: &str, language: &str, files: &[(&str, &str)]) -> Self {
        let kind = "kind = \"headless\"\n";
        let rig = Self::with_files(
            module_id,
            BACKGROUND_WASM,
            BACKGROUND,
            kind,
            language,
            files,
        );
        rig.wait_until_it_runs(module_id);
        rig
    }

    fn with_files(
        module_id: &str,
        logic: &[u8],
        implements: &str,
        more: &str,
        language: &str,
        files: &[(&str, &str)],
    ) -> Self {
        let rig = Self::without_plugins(module_id, language, no_folders);
        let manifest = manifest(module_id, implements, more);
        rig.install(rig.folder.path(), &manifest, logic, files);
        rig
    }

    /// The app before the module is there. `folders` makes what the modules get of the folder of the
    /// test.
    fn without_plugins(
        module_id: &str,
        language: &str,
        folders: impl FnOnce(&Path) -> Folders,
    ) -> Self {
        log();
        // As the app does at its start.
        raise_open_files_limit();
        let folder = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::new(1));
        let interfaces = [
            (
                BACKGROUND,
                InterfaceSchema::new()
                    .command("act")
                    .field("title", FieldType::String),
            ),
            (
                CALLER,
                ["pass", "passInBackground", "heard"]
                    .into_iter()
                    .fold(InterfaceSchema::new(), InterfaceSchema::command),
            ),
            (NOTES, InterfaceSchema::new()),
        ]
        .map(|(interface, schema)| (interface.parse().unwrap(), schema));
        let modules = Arc::new(Modules::new(Arc::clone(&store), interfaces));
        let tasks = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_time()
            .build()
            .unwrap();
        let database = folder.path().join("streamline.db");
        let writer = Writer::spawn(streamline_db::open(&database).unwrap());
        let compile_cache = Arc::new(CompileCache::new(folder.path().join("compiled")));
        let parts = LifecycleParts {
            store: Arc::clone(&store),
            modules: Arc::clone(&modules),
            uis: Arc::new(ModuleUis::default()),
            built_ins: Bundled::parse("modules = []").unwrap(),
            unpack_cache: Arc::new(UnpackCache::new(folder.path().join("cache"))),
            compile_program: test_hooks::compile_program(),
            compile_cache: Arc::clone(&compile_cache),
            tasks: tasks.handle().clone(),
            db_writer: Arc::new(writer),
            language: language.to_owned(),
            folders: Arc::new(folders(folder.path())),
            host_functions: Arc::new(|_| Ok(())),
        };
        let lifecycle =
            ModuleLifecycle::new(parts, &streamline_db::open(&database).unwrap()).unwrap();
        Rig {
            module_id: module_id.to_owned(),
            store,
            modules,
            lifecycle,
            compile_cache,
            tasks,
            folder,
        }
    }

    /// The tests here are about what a module does, so it is compiled already.
    fn install(&self, folder: &Path, manifest: &str, logic: &[u8], files: &[(&str, &str)]) {
        let package = package(folder, manifest, logic, files);
        test_hooks::keep_code(&self.compile_cache, &package.id, logic);
        self.lifecycle.installed([package]);
    }

    /// The windows with the settings that they have of their own.
    fn follow(&self, windows: &[(&str, &str)]) {
        let windows = windows.iter().map(|(id, settings_json)| ModuleWindow {
            id: (*id).to_owned(),
            module_id: self.module_id.clone(),
            title: String::new(),
            settings_json: (*settings_json).to_owned(),
        });
        self.lifecycle.follow(|| windows.collect());
    }

    /// What the user chose for all windows of the module.
    fn choose(&self, settings_json: &str) {
        let defaults = (self.module_id.clone(), settings_json.to_owned());
        self.lifecycle
            .follow_defaults(|| Some(HashMap::from([defaults])));
    }

    fn act_in(&self, instance_id: &str, what: &str, text: &str) -> Result<String, CommandError> {
        let payload = json!({ "what": what, "text": text });
        let answer = self
            .modules
            .send(instance_id, instance_id, BACKGROUND, "act", &payload);
        let answer = self
            .tasks
            .block_on(async { timeout(WAIT, answer).await })
            .expect("it hangs")?;
        Ok(answer.as_str().expect("a text").to_owned())
    }

    /// Of the module without a window, whose instance has its id.
    fn act(&self, what: &str, text: &str) -> Result<String, CommandError> {
        self.act_in(&self.module_id, what, text)
    }

    fn entry(&self, instance: &str, interface: &str) -> Option<Map<String, Value>> {
        let everything = self
            .tasks
            .block_on(self.store.subscribe(QUEUE_CAPACITY).messages());
        let [StoreMessage::Snapshot { entries, .. }, ..] = &everything[..] else {
            panic!("{everything:?} does not start with a snapshot");
        };
        entries
            .iter()
            .find(|entry| entry.instance == instance && entry.interface == interface)
            .map(|entry| entry.state.clone())
    }

    fn status(&self, instance: &str) -> Value {
        let state = self.entry(instance, MODULE_INTERFACE).unwrap_or_default();
        state.get("status").cloned().unwrap_or_default()
    }

    fn wait_until_it_runs(&self, instance: &str) {
        wait_until("it runs", || self.status(instance) == "running");
    }

    /// The texts of its open messages, with how often each was repeated.
    fn messages(&self) -> Vec<(String, u64)> {
        let shown = self.entry(&self.module_id, MODULE_MESSAGES_INTERFACE);
        let Some(Value::Array(open)) = shown.map(|shown| shown["open"].clone()) else {
            return Vec::new();
        };
        open.iter()
            .map(|message| {
                let text = message["text"].as_str().unwrap().to_owned();
                (text, message["repeats"].as_u64().unwrap())
            })
            .collect()
    }

    /// The lines that the log has about the module.
    fn log(&self) -> Vec<String> {
        let log = String::from_utf8(log().0.lock().unwrap().clone()).unwrap();
        let of_this = format!("module={}", self.module_id);
        log.lines()
            .filter(|line| line.split(' ').any(|part| part == of_this))
            .map(str::to_owned)
            .collect()
    }

    /// What the module says in the log.
    fn said(&self) -> Vec<String> {
        let mut lines = self.log();
        lines.retain(|line| line.contains("a module says"));
        lines
    }
}

/// For the tests that are about something else.
fn no_folders(folder: &Path) -> Folders {
    Folders::new(folder.join("plugin-data"), |_| None)
}

fn manifest(module_id: &str, implements: &str, more: &str) -> String {
    format!(
        "id = \"{module_id}\"\nname = {{ en = \"Background\", nl = \"Achtergrond\" }}\n\
         version = \"1.0.0\"\nauthor = \"Alice\"\nhostApi = \"^1.2.0\"\n\
         implements = [\"{implements}\"]\n{more}"
    )
}

fn wait_until(what: &str, condition: impl Fn() -> bool) {
    let deadline = Instant::now() + WAIT;
    while !condition() {
        assert!(Instant::now() < deadline, "not {what}");
        thread::sleep(Duration::from_millis(5));
    }
}

/// What the host logs for all tests in this file, because the modules run on other threads.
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

fn log() -> &'static Log {
    static LOG: OnceLock<Log> = OnceLock::new();
    LOG.get_or_init(|| {
        let log = Log::default();
        let writer = log.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        tracing::subscriber::set_global_default(subscriber).unwrap();
        log
    })
}

fn package(folder: &Path, manifest: &str, logic: &[u8], more: &[(&str, &str)]) -> InstalledPackage {
    let path = folder.join("background.slplugin");
    let mut zip = ZipWriter::new(File::create(&path).unwrap());
    let mut files = vec![
        ("manifest.toml", manifest.as_bytes()),
        ("logic.wasm", logic),
    ];
    if manifest.contains("kind = \"window\"") {
        files.push(("ui/index.js", b"the window"));
    }
    files.extend(
        more.iter()
            .map(|(name, content)| (*name, content.as_bytes())),
    );
    for (name, content) in files {
        zip.start_file(name, SimpleFileOptions::default()).unwrap();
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

const CRASHED: Result<String, CommandError> = Err(CommandError::Unavailable);

#[test]
fn the_log_has_the_text_of_a_panic() {
    let rig = Rig::headless("com.alice.panics");

    assert_eq!(rig.act("panic", "no more jingles"), CRASHED);

    let log = rig.log();
    let [report] = &log[..] else {
        panic!("{log:?}");
    };
    assert!(report.contains("no more jingles"), "{report}");
    assert!(report.contains("lib.rs:"), "{report}");
    assert!(report.contains("a module crashed"), "{report}");
}

#[test]
fn what_was_printed_before_a_panic_is_in_its_report() {
    let rig = Rig::headless("com.alice.prints-and-panics");

    assert_eq!(rig.act("print and panic", "the last words"), CRASHED);

    let log = rig.log();
    assert_eq!(log.len(), 1, "{log:?}");
    assert!(log[0].contains(r"the last words\n"), "{}", log[0]);
    assert!(log[0].contains("after the print"), "{}", log[0]);
}

#[test]
fn a_hash_map_works() {
    let rig = Rig::headless("com.alice.counts");

    let counted = rig.act("count words", "b a b");

    assert_eq!(counted, Ok("a 1, b 2".to_owned()));
}

#[test]
fn a_line_in_the_log_says_which_module_and_instance_it_is_from() {
    let rig = Rig::windows("com.alice.logs", &["window-1"]);

    rig.act_in("window-1", "log", "the first song").unwrap();
    rig.act_in("window-1", "warn", "no title").unwrap();

    let said = rig.said();
    let [info, warning] = &said[..] else {
        panic!("{said:?}");
    };
    for part in [
        " INFO ",
        "module=com.alice.logs",
        "instance=\"window-1\"",
        "text=\"the first song\"",
    ] {
        assert!(info.contains(part), "no {part} in {info}");
    }
    assert!(warning.contains(" WARN "), "{warning}");
}

#[test]
fn what_a_module_prints_is_in_the_log_line_by_line() {
    let rig = Rig::headless("com.alice.prints");

    rig.act("print", "one\n\ntwo").unwrap();
    rig.act("print an error", "three").unwrap();
    rig.act("print half a line", "four").unwrap();
    let long = "x".repeat(10_000);
    rig.act("print", &format!("{long}\nfive")).unwrap();

    let said = rig.said();
    for (line, text) in said.iter().zip(["one", "two", "an error: three", "four"]) {
        assert!(line.contains(&format!("text=\"{text}\"")), "{line}");
    }
    assert_eq!(said.len(), 6, "{said:?}");
    let longest = format!("text=\"{}\"", "x".repeat(1_000));
    assert!(said[4].contains(&longest), "{}", said[4]);
    assert!(said[5].contains("text=\"five\""), "{}", said[5]);
}

#[test]
fn printing_more_than_can_wait_loses_no_lines() {
    let rig = Rig::headless("com.alice.prints-a-lot");
    let lines: Vec<_> = (10..90)
        .map(|number| format!("{number} {}", "x".repeat(150)))
        .collect();

    rig.act("print", &lines.join("\n")).unwrap();

    let said = rig.said();
    assert_eq!(said.len(), lines.len());
    for (line, text) in said.iter().zip(&lines) {
        assert!(line.contains(&format!("text=\"{text}\"")), "{line}");
    }
}

#[test]
fn a_line_cant_look_like_that_of_another_module() {
    let rig = Rig::headless("com.alice.fakes");
    let fake = "\"\n2026-12-26T10:00:00Z  WARN streamline: module=com.bob.wall \u{1b}[31mred";

    rig.act("log", fake).unwrap();
    rig.act("print", fake).unwrap();

    let log = String::from_utf8(log().0.lock().unwrap().clone()).unwrap();
    let from_bob: Vec<_> = log
        .lines()
        .filter(|line| line.contains("com.bob.wall"))
        .collect();
    assert_eq!(from_bob.len(), 2);
    for line in from_bob {
        let (before, _) = line.split_once("com.bob.wall").unwrap();
        assert!(before.contains("module=com.alice.fakes"), "{line}");
        assert!(before.contains("text=\""), "{line}");
        assert!(!line.contains('\u{1b}'), "{line}");
    }
}

#[test]
fn a_module_that_logs_too_much_is_cut_off_for_a_while() {
    let rig = Rig::headless("com.alice.floods");

    rig.act("log a lot", "5000").unwrap();
    // A second gives one more, and a slow computer may take a few.
    let said = rig.said().len();
    assert!((100..110).contains(&said), "{said} lines");
    let notices = |rig: &Rig| {
        let log = rig.log();
        log.iter()
            .filter(|line| line.contains("logs too much"))
            .count()
    };
    assert_eq!(notices(&rig), 1);

    wait_until("it may say something again", || {
        rig.act("log", "later").unwrap();
        rig.said().iter().any(|line| line.contains("later"))
    });
    let said = rig.said();
    let later = said.iter().find(|line| line.contains("later")).unwrap();
    assert!(later.contains("left_out="), "{later}");

    rig.act("log a lot", "500").unwrap();
    assert_eq!(notices(&rig), 1, "the count on the next line says it again");
}

/// Each of these characters takes ten in the log.
#[test]
fn the_windows_of_a_module_share_what_it_can_write() {
    let windows = ["window-1", "window-2"];
    let rig = Rig::windows("com.alice.writes-a-lot", &windows);
    let text = "\u{10ffff}".repeat(1_000);

    for window in windows {
        for _ in 0..80 {
            rig.act_in(window, "log", &text).unwrap();
        }
    }

    let said = rig.said().len();
    assert!((95..100).contains(&said), "{said} lines, so not 1 MB");
    let log = rig.log();
    let notices = log
        .iter()
        .filter(|line| line.contains("writes too much to the log"));
    assert_eq!(notices.count(), 1);
}

/// The host says this itself, so the limits on what a module says don't count for it.
#[test]
fn a_module_without_a_listener_is_told_once() {
    // It subscribes each time that its timer rings, and doesn't export `subscriber`.
    let subscribes = r#"(component
        (import "streamline:host/timers@1.0.0" (instance $timers
            (export "set" (func (param "id" u32) (param "milliseconds" u32) (param "repeats" bool)
                (result (result))))))
        (import "streamline:host/state@1.0.0" (instance $state
            (type $reasons (variant (case "denied" string) (case "unknown-interface" string)
                (case "unknown-field" string) (case "unknown-event" string)
                (case "wrong-type" string) (case "too-large") (case "not-running")))
            (export "state-error" (type $state-error (eq $reasons)))
            (export "subscribe" (func (param "interfaces" (list string))
                (result (result (error $state-error)))))))
        (core module $memory
            (memory (export "memory") 1)
            (data (i32.const 0) "\10\00\00\00\0c\00\00\00")
            (data (i32.const 16) "test:notes@1")
            (func (export "realloc") (param i32 i32 i32 i32) (result i32) (i32.const 1000)))
        (core instance $memory (instantiate $memory))
        (core func $set (canon lower (func $timers "set")))
        (core func $subscribe (canon lower (func $state "subscribe")
            (memory (core memory $memory "memory"))
            (realloc (core func $memory "realloc"))))
        (core module $logic
            (import "host" "set" (func $set (param i32 i32 i32) (result i32)))
            (import "host" "subscribe" (func $subscribe (param i32 i32 i32)))
            (func $start (drop (call $set (i32.const 1) (i32.const 10) (i32.const 1))))
            (start $start)
            (func (export "ring") (param i32)
                (call $subscribe (i32.const 0) (i32.const 1) (i32.const 100))))
        (core instance $logic (instantiate $logic (with "host" (instance
            (export "set" (func $set)) (export "subscribe" (func $subscribe))))))
        (func $ring (param "id" u32) (canon lift (core func $logic "ring")))
        (instance (export "streamline:host/timer-listener@1.0.0") (export "ring" (func $ring))))"#;
    // And this one only sets a timer, again and again, and doesn't export `timer-listener`.
    let sets_timers = r#"(component
        (import "streamline:host/timers@1.0.0" (instance $timers
            (export "set" (func (param "id" u32) (param "milliseconds" u32) (param "repeats" bool)
                (result (result))))))
        (core func $set (canon lower (func $timers "set")))
        (core module $logic
            (import "host" "set" (func $set (param i32 i32 i32) (result i32)))
            (func (export "changed") (drop (call $set (i32.const 1) (i32.const 10) (i32.const 0)))))
        (core instance $logic (instantiate $logic (with "host" (instance
            (export "set" (func $set))))))
        (func $changed (canon lift (core func $logic "changed")))
        (instance (export "streamline:host/settings-listener@1.0.0")
            (export "changed" (func $changed))))"#;

    for (module_id, logic, problem) in [
        ("com.alice.subscribes", subscribes, "a module subscribes"),
        (
            "com.alice.sets-timers",
            sets_timers,
            "a module sets a timer",
        ),
    ] {
        let logic = wat::parse_str(logic).unwrap();
        let more = format!("kind = \"headless\"\n{SETTINGS}");
        let rig = Rig::with_logic(module_id, &logic, NOTES, &more);
        rig.wait_until_it_runs(module_id);

        for fade in 1..=10 {
            rig.choose(&format!("{{\"fade\": {fade}}}"));
            thread::sleep(Duration::from_millis(30));
        }

        let log = rig.log();
        let told = log.iter().filter(|line| line.contains(problem)).count();
        assert_eq!(told, 1, "{log:?}");
    }
}

#[test]
fn an_instance_knows_its_id() {
    let rig = Rig::windows("com.alice.knows", &["window-1", "window-2"]);

    for window_id in ["window-1", "window-2"] {
        let known = rig.act_in(window_id, "instance id", "");
        assert_eq!(known, Ok(window_id.to_owned()));
    }
    let rig = Rig::headless("com.alice.alone");
    assert_eq!(rig.act("instance id", ""), Ok("com.alice.alone".to_owned()));
}

#[test]
fn a_window_reads_its_own_settings_and_hears_of_each_change() {
    let rig = Rig::windows("com.alice.chooses", &["window-1", "window-2"]);
    let settings = |window_id: &str| {
        let settings = rig.act_in(window_id, "settings", "").unwrap();
        serde_json::from_str::<Value>(&settings).unwrap()
    };
    let changes = |window_id: &str| rig.act_in(window_id, "settings changes", "").unwrap();
    let defaults = json!({ "showTitles": true, "fade": 3 });
    assert_eq!(settings("window-1"), defaults);

    rig.follow(&[("window-1", r#"{ "fade": 4.5 }"#), ("window-2", "{}")]);
    let own = json!({ "showTitles": true, "fade": 4.5 });
    assert_eq!(settings("window-1"), own);
    assert_eq!(settings("window-2"), defaults);
    wait_until("it heard", || changes("window-1") == "1");

    rig.choose(r#"{ "showTitles": false, "fade": 1 }"#);
    assert_eq!(
        settings("window-1"),
        json!({ "showTitles": false, "fade": 4.5 })
    );
    assert_eq!(
        settings("window-2"),
        json!({ "showTitles": false, "fade": 1 })
    );
    wait_until("both heard", || {
        changes("window-1") == "2" && changes("window-2") == "1"
    });

    // Its place in the layout, and settings of its own that aren't in the manifest.
    rig.follow(&[
        ("window-1", r#"{ "fade": 4.5, "sorted": "title" }"#),
        ("window-2", "{}"),
    ]);
    thread::sleep(Duration::from_millis(50));
    assert_eq!(changes("window-1"), "2", "nothing changed for it");
}

#[test]
fn a_module_without_a_window_has_the_settings_of_the_module() {
    let rig = Rig::headless("com.alice.shares");
    // Its first command starts it at the latest, and from then on it hears of changes.
    assert_eq!(rig.act("settings changes", "").unwrap(), "0");

    rig.choose(r#"{ "fade": 7 }"#);

    let settings = rig.act("settings", "").unwrap();
    let settings: Value = serde_json::from_str(&settings).unwrap();
    assert_eq!(settings, json!({ "showTitles": true, "fade": 7 }));
    wait_until("it heard", || {
        rig.act("settings changes", "").unwrap() == "1"
    });

    // One that starts later has them from its start.
    rig.lifecycle.set_enabled(&rig.module_id, false).unwrap();
    rig.lifecycle.set_enabled(&rig.module_id, true).unwrap();
    rig.wait_until_it_runs(&rig.module_id);
    let settings = rig.act("settings", "").unwrap();
    assert!(settings.contains("7"), "{settings}");
    assert_eq!(rig.act("settings changes", "").unwrap(), "0");
}

#[test]
fn a_module_knows_the_time_and_how_long_something_takes() {
    let rig = Rig::headless("com.alice.clock");
    let now = || SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let time = |what: &str| u128::from(rig.act(what, "").unwrap().parse::<u64>().unwrap());

    let before = now().as_millis();
    let told = time("time");
    assert!((before..=now().as_millis()).contains(&told), "{told}");

    let first = time("since the start");
    thread::sleep(Duration::from_millis(20));
    let elapsed = time("since the start") - first;
    assert!(elapsed >= 20_000, "{elapsed} microseconds");
}

#[test]
fn a_timer_rings_and_ends_with_its_instance() {
    let rig = Rig::headless("com.alice.timers");
    let rings = || rig.act("rings", "").unwrap();

    rig.act("ring once", "7 10").unwrap();
    wait_until("it rang", || rings() == "[7]");
    thread::sleep(Duration::from_millis(50));
    assert_eq!(rings(), "[]", "it rings once");

    rig.act("ring again and again", "8 10").unwrap();
    for _ in 0..3 {
        wait_until("it rang again", || rings().contains('8'));
    }
    rig.act("cancel", "8").unwrap();
    rings();
    thread::sleep(Duration::from_millis(50));
    assert_eq!(rings(), "[]", "it was cancelled");

    rig.act("ring again and again", "9 10").unwrap();
    rig.lifecycle.set_enabled(&rig.module_id, false).unwrap();
    rig.lifecycle.set_enabled(&rig.module_id, true).unwrap();
    rig.wait_until_it_runs(&rig.module_id);
    thread::sleep(Duration::from_millis(50));
    assert_eq!(rings(), "[]", "another instance has it");
}

#[test]
fn timers_of_a_busy_instance_dont_pile_up() {
    let rig = Rig::headless("com.alice.late");

    rig.act("ring again and again", "3 10").unwrap();
    // It can't ring in the meantime. What it missed comes as one.
    rig.act("compute", "300").unwrap();
    thread::sleep(Duration::from_millis(5));

    let rings = rig.act("rings", "").unwrap();
    assert!(rings.matches('3').count() < 10, "{rings}");
}

#[test]
fn an_instance_has_so_many_timers_at_most() {
    let rig = Rig::headless("com.alice.many-timers");
    for id in 0..16 {
        rig.act("ring once", &format!("{id} 60000")).unwrap();
    }

    let reason = "TooManyTimers".to_owned();
    let refused = Err(CommandError::Failed { reason });
    assert_eq!(rig.act("ring once", "16 60000"), refused);
    assert_eq!(rig.act("ring once", "3 60000"), Ok(String::new()));
    rig.act("cancel", "3").unwrap();
    assert_eq!(rig.act("ring once", "16 60000"), Ok(String::new()));
}

#[test]
fn a_module_without_a_window_shows_messages() {
    let rig = Rig::headless("com.alice.shows");

    rig.act("show", "The jingles are ready.").unwrap();
    rig.act("warn the user", &"é".repeat(2_000)).unwrap();
    rig.act("show", "The jingles are ready.").unwrap();

    let shown = rig
        .entry(&rig.module_id, MODULE_MESSAGES_INTERFACE)
        .unwrap();
    assert_eq!(
        Value::Object(shown),
        json!({
            "moduleId": "com.alice.shows",
            "name": { "en": "Background", "nl": "Achtergrond" },
            "open": [
                {
                    "id": 0,
                    "kind": "info",
                    "text": "The jingles are ready.",
                    "countdownMs": 8_000,
                    "repeats": 1,
                },
                {
                    "id": 1,
                    "kind": "warning",
                    "text": "é".repeat(1_000),
                    "countdownMs": 15_000,
                    "repeats": 0,
                },
            ]
        })
    );

    rig.modules.close_message(&rig.module_id, 0);
    assert_eq!(rig.messages(), [("é".repeat(1_000), 0)]);

    rig.lifecycle.set_enabled(&rig.module_id, false).unwrap();
    assert_eq!(rig.entry(&rig.module_id, MODULE_MESSAGES_INTERFACE), None);
}

#[test]
fn messages_dont_flood_the_user() {
    let rig = Rig::headless("com.alice.shouts");

    let shown = (0..50)
        .filter(|number| rig.act("show", &number.to_string()).is_ok())
        .count();

    assert!((10..15).contains(&shown), "{shown} messages");
    let refused = rig.act("show", "again").unwrap_err().to_string();
    assert!(refused.contains("\"busy\""), "{refused}");
}

#[test]
fn a_module_with_a_window_shows_no_messages_outside_it() {
    let rig = Rig::windows("com.alice.has-a-window", &["window-1"]);

    let refused = rig.act_in("window-1", "show", "hello");
    let refused = refused.unwrap_err().to_string();
    assert!(refused.contains("\"has-window\""), "{refused}");
    assert_eq!(rig.entry("window-1", MODULE_MESSAGES_INTERFACE), None);
}

/// Nobody types anything for a module, and it doesn't see what the variables of the user say.
#[test]
fn a_module_has_no_environment_and_no_input() {
    let rig = Rig::headless("com.alice.snoops");

    assert_eq!(rig.act("environment", ""), Ok("[] []".to_owned()));
    assert_eq!(rig.act("read the input", ""), Ok(String::new()));
}

#[test]
fn a_module_that_exits_ends_its_instance() {
    let rig = Rig::headless("com.alice.exits");

    assert_eq!(rig.act("exit", ""), CRASHED);

    let log = rig.log();
    assert!(log[0].contains("Exited with i32 exit status 0"), "{log:?}");
}

const ENGLISH: (&str, &str) = (
    "ui/messages/en.json",
    r#"{ "played": "{count} songs played in {folder}", "stopped": "Stopped" }"#,
);
const DUTCH: (&str, &str) = (
    "ui/messages/nl.json",
    r#"{ "played": "{count} nummers gespeeld uit {folder}" }"#,
);

#[test]
fn a_module_has_its_texts_in_the_language_of_the_app() {
    let rig = Rig::in_language("com.alice.speaks-dutch", "nl", &[ENGLISH, DUTCH]);
    let text = |text| rig.act("text", text).unwrap();

    assert_eq!(rig.act("language", "").unwrap(), "nl");
    assert_eq!(
        text("played count=3 folder=<b>{count}</b>"),
        "3 nummers gespeeld uit <b>{count}</b>"
    );
    assert_eq!(text("played count=3"), "3 nummers gespeeld uit {folder}");
    assert_eq!(text("stopped"), "Stopped");
    assert_eq!(text("nowhere"), "nowhere");
}

#[test]
fn a_module_without_a_file_for_the_language_still_knows_which_one_it_is() {
    let rig = Rig::in_language("com.alice.speaks-english", "nl", &[ENGLISH]);

    assert_eq!(rig.act("language", "").unwrap(), "nl");
    assert_eq!(
        rig.act("text", "played count=3 folder=Intro").unwrap(),
        "3 songs played in Intro"
    );
}

/// `JSON.parse` of the page takes these files.
#[test]
fn the_log_names_a_message_file_that_only_the_page_can_use() {
    let nested = format!("{}{}", "[".repeat(127), "]".repeat(127));

    for (name, value) in [
        ("half-a-character", r#""\ud83d""#),
        ("endless-number", "1e999"),
        ("deep", &nested),
    ] {
        let dutch = format!(r#"{{ "stopped": "Gestopt", "other": {value} }}"#);
        let files = [ENGLISH, ("ui/messages/nl.json", &dutch)];
        let rig = Rig::in_language(&format!("com.alice.{name}"), "nl", &files);

        assert_eq!(rig.act("text", "stopped").unwrap(), "Stopped", "{name}");
        let log = rig.log();
        assert_eq!(log.len(), 1, "{log:?}");
        let problem = "ui/messages/nl.json can't be used: ";
        assert!(log[0].contains(problem), "{}", log[0]);
    }
}

#[test]
fn a_module_without_message_files_has_the_keys() {
    let rig = Rig::in_language("com.alice.says-nothing", "nl", &[]);

    assert_eq!(rig.act("language", "").unwrap(), "nl");
    assert_eq!(rig.act("text", "played count=3").unwrap(), "played");
    assert_eq!(rig.log(), [""; 0]);
}

/// They share one thread, so both take the time of two.
#[test]
fn windows_that_compute_at_their_start_dont_stop_each_other() {
    let logic = r#"
        (component
            (import "wasi:clocks/monotonic-clock@0.2.6" (instance $clock
                (export "now" (func (result u64)))))
            (core func $now (canon lower (func $clock "now")))
            (core module $module
                (import "clock" "now" (func $now (result i64)))
                (func $start (local $until i64)
                    (local.set $until (i64.add (call $now) (i64.const 11_000_000_000)))
                    (loop $on (br_if $on (i64.lt_u (call $now) (local.get $until)))))
                (start $start))
            (core instance (instantiate $module
                (with "clock" (instance (export "now" (func $now)))))))
    "#;
    let logic = wat::parse_str(logic).unwrap();
    let kind = "kind = \"window\"\nui = { defaultSize = { width = 400, height = 300 } }\n";
    let rig = Rig::with_logic("com.alice.starts-slowly", &logic, NOTES, kind);
    let windows = ["window-1", "window-2"];

    rig.follow(&windows.map(|id| (id, "{}")));

    for id in windows {
        rig.wait_until_it_runs(id);
    }
}
