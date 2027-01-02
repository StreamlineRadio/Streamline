//! Two plugins of two makers that share an interface which the app doesn't know, from their packages
//! to the messages between them. `dev/test-module/playlist` brings `com.alice:playlist@1`, and
//! `dev/test-module/wall` requires it.

use std::fs;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};
use streamline_core::store::{QUEUE_CAPACITY, Store, StoreMessage};
use streamline_db::Writer;
use streamline_plugin_api::interfaces;
use streamline_test_module::{PLAYLIST_WASM, PLAYLIST_WIT, RAW_WIT, WALL_WASM, WALL_WIT};
use tempfile::TempDir;
use tokio::time::timeout;

use crate::test_package::{package, stored_file};
use crate::{
    Bundled, CommandError, CompileCache, Folders, InstalledPackage, LifecycleParts,
    MODULE_INTERFACE, ModuleLifecycle, ModuleUis, ModuleWindow, Modules, Package, UnpackCache,
    test_hooks,
};

const PLAYLIST: &str = "com.alice:playlist@1";
const RAW: &str = "com.alice:raw@1";
const WALL: &str = "com.bob:wall@1";

/// The plugins, each with one instance that has the same id.
const ALICES_PLAYLIST: &str = "com.alice.playlist";
const ALICES_SETLIST: &str = "com.alice.setlist";
const BOBS_WALL: &str = "com.bob.wall";
const BOBS_REMOTE: &str = "com.bob.remote";

/// Nothing in a test takes this long, unless it hangs.
const WAIT: Duration = Duration::from_secs(20);

struct Rig {
    folder: TempDir,
    store: Arc<Store>,
    modules: Arc<Modules>,
    lifecycle: Arc<ModuleLifecycle>,
    tasks: tokio::runtime::Runtime,
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.lifecycle.shutdown();
    }
}

impl Rig {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::new(1));
        let modules = Arc::new(Modules::new(Arc::clone(&store), interfaces::all()));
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
            language: "en".to_owned(),
            folders: Arc::new(Folders::new(folder.path().join("plugin-data"), |_| None)),
            host_functions: Arc::new(|_| Ok(())),
        };
        let lifecycle =
            ModuleLifecycle::new(parts, &streamline_db::open(&database).unwrap()).unwrap();
        Rig {
            folder,
            store,
            modules,
            lifecycle,
            tasks,
        }
    }

    /// A headless plugin with this logic, and these files in `interfaces/`.
    fn package(
        &self,
        id: &str,
        contract: &str,
        descriptions: &[&str],
        logic: &[u8],
    ) -> InstalledPackage {
        self.package_of("headless", id, contract, descriptions, logic)
    }

    fn package_of(
        &self,
        kind: &str,
        id: &str,
        contract: &str,
        descriptions: &[&str],
        logic: &[u8],
    ) -> InstalledPackage {
        let manifest = format!(
            "id = \"{id}\"\nname = \"Test\"\nversion = \"1.0.0\"\nauthor = \"Test\"\n\
             hostApi = \"^1.0.0\"\nkind = \"{kind}\"\n{contract}"
        );
        let mut files = vec![
            stored_file("manifest.toml", manifest),
            stored_file("logic.wasm", logic),
            stored_file("ui/index.js", ""),
        ];
        files.extend(
            descriptions
                .iter()
                .enumerate()
                .map(|(index, text)| stored_file(format!("interfaces/{index}.wit"), text)),
        );
        let bytes = package(&files);
        let sha256 = Package::from_bytes(bytes.clone())
            .unwrap()
            .sha256()
            .to_owned();
        let path = self.folder.path().join(format!("{sha256}.slplugin"));
        fs::write(&path, bytes).unwrap();
        InstalledPackage {
            id: id.parse().unwrap(),
            version: "1.0.0".to_owned(),
            path,
            sha256,
        }
    }

    /// A plugin of Alice with this description of her playlist.
    fn playlist(&self, id: &str, description: &str) -> InstalledPackage {
        self.package(
            id,
            &format!("implements = [\"{PLAYLIST}\", \"{RAW}\"]"),
            &[description, RAW_WIT],
            PLAYLIST_WASM,
        )
    }

    fn wall(&self) -> InstalledPackage {
        let contract = format!(
            "implements = [\"{WALL}\"]\n\
             requires = [{{ interface = \"{PLAYLIST}\", access = \"control\" }}]"
        );
        self.package(BOBS_WALL, &contract, &[WALL_WIT], WALL_WASM)
    }

    fn state(&self, id: &str) -> Option<Map<String, Value>> {
        let everything = self
            .tasks
            .block_on(self.store.subscribe(QUEUE_CAPACITY).messages());
        // What the lifecycle publishes from its own threads meanwhile comes after the snapshot.
        let [StoreMessage::Snapshot { entries, .. }, ..] = &everything[..] else {
            panic!("{everything:?} does not start with a snapshot");
        };
        entries
            .iter()
            .find(|entry| entry.instance == id && entry.interface == MODULE_INTERFACE)
            .map(|entry| entry.state.clone())
    }

    /// Waits until the plugin runs, or is stopped for this reason.
    #[track_caller]
    fn until(&self, id: &str, expected: &str) {
        let deadline = Instant::now() + WAIT;
        loop {
            let state = self.state(id);
            let shown = state.as_ref().and_then(|state| match &state["status"] {
                Value::String(status) if status == "stopped" => state["stopReason"].as_str(),
                status => status.as_str(),
            });
            if shown == Some(expected) {
                return;
            }
            assert!(Instant::now() < deadline, "{id} is {state:?}");
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// The interface and the other module that the state of a plugin is about.
    fn about(&self, id: &str) -> [Value; 2] {
        let state = self.state(id).unwrap();
        ["interface", "otherModule"].map(|field| state[field].clone())
    }

    fn run(&self, id: &str) -> Value {
        self.state(id).unwrap()["run"].clone()
    }

    fn send(
        &self,
        sender: &str,
        target: &str,
        interface: &str,
        command: &str,
        payload: Value,
    ) -> Result<Value, CommandError> {
        let answer = self
            .modules
            .send(sender, target, interface, command, &payload);
        self.tasks
            .block_on(async { timeout(WAIT, answer).await })
            .expect("it hangs")
    }

    /// Has the logic of the wall add a song to a playlist.
    fn ask_for(&self, playlist: &str, title: &str) -> Result<Value, CommandError> {
        let payload = json!({"playlist": playlist, "title": title});
        self.send(BOBS_WALL, BOBS_WALL, WALL, "askFor", payload)
    }

    /// What the wall saw of the playlists, once it has this many messages.
    fn seen(&self, count: usize) -> Vec<String> {
        let mut seen: Vec<String> = Vec::new();
        let deadline = Instant::now() + WAIT;
        while seen.len() < count {
            assert!(Instant::now() < deadline, "it saw only {seen:?}");
            let more = self.send(BOBS_WALL, BOBS_WALL, WALL, "seen", Value::Null);
            seen.extend(serde_json::from_value::<Vec<String>>(more.unwrap()).unwrap());
        }
        seen
    }

    /// Waits until the wall runs and follows the playlists. What came before that is in its first
    /// snapshot, and not a message of its own.
    fn until_the_wall_follows(&self) {
        self.until(BOBS_WALL, "running");
        self.until_seen("snapshot");
    }

    /// Waits until the wall saw this. What it sees of the start of the playlists before that
    /// depends on which of them was first.
    fn until_seen(&self, message: &str) {
        while !self.seen(1).iter().any(|seen| seen.starts_with(message)) {}
    }

    /// Has a playlist show or send this text.
    fn raw(&self, id: &str, command: &str, payload: Value) -> Result<Value, CommandError> {
        self.send(id, id, RAW, command, payload)
    }

    fn publish(&self, id: &str, field: &str, value: &str) -> Result<Value, CommandError> {
        self.raw(id, "publish", json!({"field": field, "value": value}))
    }
}

/// The description of the playlist with a change.
fn changed(old: &str, new: &str) -> String {
    let description = PLAYLIST_WIT.replace(old, new);
    assert_ne!(description, PLAYLIST_WIT, "{old}");
    description
}

fn failed(reason: &str) -> Result<Value, CommandError> {
    Err(CommandError::Failed {
        reason: reason.to_owned(),
    })
}

#[test]
fn a_plugin_reads_and_controls_one_of_another_maker() {
    let rig = Rig::new();
    let playlist = rig.playlist(ALICES_PLAYLIST, PLAYLIST_WIT);
    rig.lifecycle.installed([rig.wall(), playlist]);
    rig.until(ALICES_PLAYLIST, "running");
    rig.until_the_wall_follows();
    rig.publish(ALICES_PLAYLIST, "isLocked", "true").unwrap();
    rig.until_seen(&format!("patch {ALICES_PLAYLIST} isLocked=true"));

    // From the logic of the wall.
    assert_eq!(rig.ask_for(ALICES_PLAYLIST, "Intro"), Ok(json!(1)));
    let song = r#"{"playedBy":null,"seconds":180,"title":"Intro"}"#;
    assert_eq!(
        rig.seen(2),
        [
            format!("patch {ALICES_PLAYLIST} songs=[{song}]"),
            format!("event {ALICES_PLAYLIST} songAdded {song}"),
        ]
    );

    // And from its UI.
    let clear = rig.send(BOBS_WALL, ALICES_PLAYLIST, PLAYLIST, "clear", Value::Null);
    assert_eq!(clear, Ok(Value::Null));
    assert_eq!(
        rig.seen(2),
        [
            format!("patch {ALICES_PLAYLIST} songs=[]"),
            format!("event {ALICES_PLAYLIST} cleared null"),
        ]
    );
    rig.publish(ALICES_PLAYLIST, "position", "2.5").unwrap();
    assert_eq!(
        rig.seen(1),
        [format!("live {ALICES_PLAYLIST} position=2.5")]
    );
}

/// What an earlier version asked for doesn't count any more.
#[test]
fn a_page_reads_and_controls_what_the_version_that_runs_asks_for() {
    let rig = Rig::new();
    rig.lifecycle
        .installed([rig.playlist(ALICES_PLAYLIST, PLAYLIST_WIT)]);
    rig.until(ALICES_PLAYLIST, "running");
    rig.publish(ALICES_PLAYLIST, "isLocked", "true").unwrap();
    let read_and_control = || {
        let read = rig
            .modules
            .subscribe(BOBS_REMOTE, vec![PLAYLIST.to_owned()]);
        let clear = rig.send(BOBS_REMOTE, ALICES_PLAYLIST, PLAYLIST, "clear", Value::Null);
        (read.map(drop), clear.map(drop))
    };
    let requires = |access: &str| {
        format!("requires = [{{ interface = \"{PLAYLIST}\", access = \"{access}\" }}]")
    };
    let no_logic = wat::parse_str("(component)").unwrap();
    let denied = Err(CommandError::Denied);

    for (contract, expected) in [
        (requires("control"), (Ok(()), Ok(()))),
        (requires("read"), (Ok(()), denied.clone())),
        (String::new(), (denied.clone(), denied)),
        (requires("control"), (Ok(()), Ok(()))),
    ] {
        rig.lifecycle
            .installed([rig.package(BOBS_REMOTE, &contract, &[], &no_logic)]);
        rig.until(BOBS_REMOTE, "running");

        assert_eq!(read_and_control(), expected, "{contract:?}");
    }

    let gone = Err(CommandError::Unavailable);
    rig.lifecycle.set_enabled(BOBS_REMOTE, false).unwrap();
    assert_eq!(read_and_control(), (gone.clone(), gone.clone()), "off");
    rig.lifecycle.set_enabled(BOBS_REMOTE, true).unwrap();
    rig.until(BOBS_REMOTE, "running");
    rig.lifecycle.remove(BOBS_REMOTE, true).unwrap();
    assert_eq!(read_and_control(), (gone.clone(), gone), "removed");
}

#[test]
fn a_plugin_works_with_every_plugin_that_has_what_it_requires() {
    let rig = Rig::new();
    let both = [ALICES_PLAYLIST, ALICES_SETLIST];
    rig.lifecycle
        .installed(both.map(|id| rig.playlist(id, PLAYLIST_WIT)));
    rig.lifecycle.installed([rig.wall()]);
    for id in both {
        rig.until(id, "running");
    }
    rig.until_the_wall_follows();

    for id in both {
        assert_eq!(rig.ask_for(id, "Intro"), Ok(json!(1)), "{id}");
        rig.until_seen(&format!("event {id} songAdded"));
    }
}

#[test]
fn a_plugin_waits_for_one_that_has_what_it_requires() {
    let rig = Rig::new();
    rig.lifecycle.installed([rig.wall()]);
    rig.until(BOBS_WALL, "interfaceMissing");
    assert_eq!(rig.about(BOBS_WALL), [json!(PLAYLIST), Value::Null]);
    assert_eq!(
        rig.ask_for(ALICES_PLAYLIST, "Intro"),
        Err(CommandError::Unavailable)
    );

    rig.lifecycle
        .installed([rig.playlist(ALICES_PLAYLIST, PLAYLIST_WIT)]);
    rig.until(BOBS_WALL, "running");
    assert_eq!(rig.about(BOBS_WALL), [Value::Null, Value::Null]);
    rig.until(ALICES_PLAYLIST, "running");
    assert_eq!(rig.ask_for(ALICES_PLAYLIST, "Intro"), Ok(json!(1)));

    rig.lifecycle.set_enabled(ALICES_PLAYLIST, false).unwrap();
    rig.until(BOBS_WALL, "interfaceMissing");
    rig.lifecycle.set_enabled(ALICES_PLAYLIST, true).unwrap();
    rig.until(BOBS_WALL, "running");
}

#[test]
fn an_update_of_one_plugin_leaves_the_others_running() {
    let rig = Rig::new();
    let playlist = rig.playlist(ALICES_PLAYLIST, PLAYLIST_WIT);
    rig.lifecycle.installed([playlist, rig.wall()]);
    rig.until(BOBS_WALL, "running");
    rig.until(ALICES_PLAYLIST, "running");
    let [playlist_run, wall_run] = [ALICES_PLAYLIST, BOBS_WALL].map(|id| rig.run(id));

    let grown = changed("is-locked: bool,", "is-locked: bool, owner: string,");
    rig.lifecycle
        .installed([rig.playlist(ALICES_PLAYLIST, &grown)]);
    rig.until(ALICES_PLAYLIST, "running");

    assert_ne!(rig.run(ALICES_PLAYLIST), playlist_run);
    assert_eq!(rig.run(BOBS_WALL), wall_run);
    rig.publish(ALICES_PLAYLIST, "owner", "\"Alice\"").unwrap();
    assert_eq!(rig.ask_for(ALICES_PLAYLIST, "Intro"), Ok(json!(1)));
}

#[test]
fn what_doesnt_fit_the_description_reaches_nobody() {
    let rig = Rig::new();
    let playlist = rig.playlist(ALICES_PLAYLIST, PLAYLIST_WIT);
    rig.lifecycle.installed([playlist, rig.wall()]);
    rig.until(ALICES_PLAYLIST, "running");
    rig.until_the_wall_follows();
    rig.publish(ALICES_PLAYLIST, "isLocked", "false").unwrap();
    rig.until_seen(&format!("patch {ALICES_PLAYLIST} isLocked=false"));

    for (field, value) in [
        ("songs", "5"),
        ("songs", r#"[{"title": 5, "seconds": 1}]"#),
        ("songs", r#"[{"title": "Intro"}]"#),
        (
            "songs",
            r#"[{"title": "Intro", "seconds": 1, "rating": 5}]"#,
        ),
        ("isLocked", "1"),
        ("position", "\"1\""),
        ("songs", "[["),
    ] {
        assert_eq!(
            rig.publish(ALICES_PLAYLIST, field, value),
            failed(&format!("StateError::WrongType({field:?})")),
            "{value}"
        );
    }
    assert_eq!(
        rig.publish(ALICES_PLAYLIST, "owner", "1"),
        failed("StateError::UnknownField(\"owner\")")
    );
    // 875 KB as a text, and 1.1 MB in the memory of a module.
    let many = format!(
        "[{}]",
        vec![r#"{"title":"","seconds":1}"#; 35_000].join(",")
    );
    assert_eq!(
        rig.publish(ALICES_PLAYLIST, "songs", &many),
        failed("StateError::TooLarge")
    );
    for (event, payload, error) in [
        ("songAdded", "null", "WrongType(\"songAdded\")"),
        (
            "songAdded",
            r#"{"title": "Intro"}"#,
            "WrongType(\"songAdded\")",
        ),
        ("cleared", "true", "WrongType(\"cleared\")"),
        ("shuffled", "null", "UnknownEvent(\"shuffled\")"),
    ] {
        assert_eq!(
            rig.raw(
                ALICES_PLAYLIST,
                "emit",
                json!({"event": event, "payload": payload})
            ),
            failed(&format!("StateError::{error}"))
        );
    }
    let add = |song: Value| {
        let payload = json!({"song": song});
        rig.send(BOBS_WALL, ALICES_PLAYLIST, PLAYLIST, "addSong", payload)
    };
    for song in [
        json!(5),
        json!({}),
        json!({"title": "Intro", "seconds": "1"}),
    ] {
        assert!(matches!(add(song), Err(CommandError::WrongPayload { .. })));
    }
    let shuffle = rig.send(BOBS_WALL, ALICES_PLAYLIST, PLAYLIST, "shuffle", json!({}));
    assert_eq!(shuffle, Err(CommandError::UnknownCommand));

    rig.publish(ALICES_PLAYLIST, "isLocked", "true").unwrap();
    assert_eq!(
        rig.seen(1),
        [format!("patch {ALICES_PLAYLIST} isLocked=true")]
    );
}

#[test]
fn of_two_plugins_with_another_idea_of_an_interface_the_first_one_runs() {
    let rig = Rig::new();
    let other = changed("is-locked: bool", "is-locked: string");
    // The order of their ids is the other way around.
    rig.lifecycle.installed([
        rig.playlist(ALICES_SETLIST, PLAYLIST_WIT),
        rig.playlist(ALICES_PLAYLIST, &other),
        rig.wall(),
    ]);

    rig.until(ALICES_PLAYLIST, "interfaceClash");
    rig.until(ALICES_SETLIST, "running");
    rig.until(BOBS_WALL, "running");
    assert_eq!(
        rig.about(ALICES_PLAYLIST),
        [json!(PLAYLIST), json!(ALICES_SETLIST)]
    );
    assert_eq!(rig.ask_for(ALICES_SETLIST, "Intro"), Ok(json!(1)));
    assert_eq!(
        rig.ask_for(ALICES_PLAYLIST, "Intro"),
        Err(CommandError::Unavailable)
    );
    rig.lifecycle.load_again(ALICES_PLAYLIST);
    rig.until(ALICES_PLAYLIST, "interfaceClash");

    // With nothing in the way it runs, and its own description counts.
    rig.lifecycle.set_enabled(ALICES_SETLIST, false).unwrap();
    rig.until(ALICES_PLAYLIST, "running");
    rig.publish(ALICES_PLAYLIST, "isLocked", "\"by Alice\"")
        .unwrap();
    rig.lifecycle.set_enabled(ALICES_SETLIST, true).unwrap();
    rig.until(ALICES_PLAYLIST, "interfaceClash");
    rig.until(ALICES_SETLIST, "running");
}

/// Without that it would run until the first one is there, and lose what it did.
#[test]
fn a_plugin_waits_for_an_earlier_one_of_its_maker_that_may_clash_with_it() {
    let rig = Rig::new();
    let other = changed("is-locked: bool", "is-locked: string");
    let window = "[ui]\ndefaultSize = { width = 480, height = 320 }";
    let contract = format!("implements = [\"{PLAYLIST}\", \"{RAW}\"]\n{window}");
    let playlist = rig.package_of(
        "window",
        ALICES_PLAYLIST,
        &contract,
        &[&other, RAW_WIT],
        PLAYLIST_WASM,
    );
    rig.lifecycle
        .installed([rig.playlist(ALICES_SETLIST, PLAYLIST_WIT)]);
    rig.lifecycle.set_enabled(ALICES_SETLIST, false).unwrap();
    rig.lifecycle.installed([playlist, rig.wall()]);
    // So the playlist is loaded, and has no window yet.
    rig.until(BOBS_WALL, "running");
    let window = |id: &str, module_id: &str| ModuleWindow {
        id: id.to_owned(),
        module_id: module_id.to_owned(),
        title: String::new(),
        settings_json: "{}".to_owned(),
    };

    let hung = rig.lifecycle.reader.hang();
    rig.lifecycle.set_enabled(ALICES_SETLIST, true).unwrap();
    rig.lifecycle
        .follow(|| vec![window("playlist-1", ALICES_PLAYLIST)]);

    let deadline = Instant::now() + Duration::from_millis(500);
    while Instant::now() < deadline {
        assert_eq!(rig.state("playlist-1").unwrap()["status"], "starting");
        thread::sleep(Duration::from_millis(5));
    }
    drop(hung);
    rig.until("playlist-1", "interfaceClash");
    rig.until(ALICES_SETLIST, "running");
}

/// Two of them only run together because the third one has all that they have.
#[test]
fn an_update_of_the_plugin_that_joins_two_others_leaves_them_running() {
    const ALICES_MEDLEY: &str = "com.alice.medley";
    let rig = Rig::new();
    let with = |fields: &str| changed("is-locked: bool,", &format!("is-locked: bool, {fields}"));
    rig.lifecycle.installed([
        rig.playlist(ALICES_SETLIST, &with("owner: string,")),
        rig.playlist(ALICES_PLAYLIST, &with("label: string,")),
        rig.playlist(ALICES_MEDLEY, &with("owner: string, label: string,")),
    ]);
    for id in [ALICES_SETLIST, ALICES_PLAYLIST, ALICES_MEDLEY] {
        rig.until(id, "running");
    }
    let run = rig.run(ALICES_PLAYLIST);

    let hung = rig.lifecycle.reader.hang();
    let larger = with("owner: string, label: string, year: u32,");
    rig.lifecycle
        .installed([rig.playlist(ALICES_MEDLEY, &larger)]);
    assert_eq!(rig.run(ALICES_PLAYLIST), run);
    for (id, field) in [(ALICES_SETLIST, "owner"), (ALICES_PLAYLIST, "label")] {
        rig.publish(id, field, "\"Alice\"").unwrap();
    }
    drop(hung);

    rig.until(ALICES_MEDLEY, "running");
    assert_eq!(rig.run(ALICES_PLAYLIST), run);
}

/// What it says doesn't change for a moment with each other plugin that is loaded.
#[test]
fn a_plugin_that_is_stopped_stays_so_while_another_one_is_loaded() {
    let rig = Rig::new();
    rig.lifecycle.installed([rig.wall()]);
    rig.until(BOBS_WALL, "interfaceMissing");

    let hung = rig.lifecycle.reader.hang();
    rig.lifecycle
        .installed([rig.playlist(ALICES_PLAYLIST, PLAYLIST_WIT)]);

    rig.until(BOBS_WALL, "interfaceMissing");
    assert_eq!(rig.about(BOBS_WALL), [json!(PLAYLIST), Value::Null]);
    drop(hung);
    rig.until(BOBS_WALL, "running");
}

/// The app tells the user about each crash once, so what is known of one can't go for a moment.
#[cfg(debug_assertions)]
#[test]
fn a_crash_is_unseen_while_another_plugin_of_the_same_maker_is_loaded() {
    const ALICES_QUEUE: &str = "com.alice.queue";
    let rig = Rig::new();
    let both = [ALICES_PLAYLIST, ALICES_SETLIST];
    rig.lifecycle
        .installed(both.map(|id| rig.playlist(id, PLAYLIST_WIT)));
    for id in both {
        rig.until(id, "running");
    }
    let unseen = || {
        let stopped = rig.lifecycle.stopped_runs().into_iter();
        let mut unseen: Vec<_> = stopped
            .filter(|it| it.is_unseen)
            .map(|it| it.module_id)
            .collect();
        unseen.sort();
        unseen
    };
    rig.lifecycle.crash(ALICES_PLAYLIST);
    rig.until(ALICES_PLAYLIST, "crashed");
    assert_eq!(unseen(), [ALICES_PLAYLIST]);

    let queue = rig.playlist(ALICES_QUEUE, PLAYLIST_WIT);
    let hung = rig.lifecycle.reader.hang();
    rig.lifecycle.installed([queue]);

    assert_eq!(unseen(), [ALICES_PLAYLIST], "it crashed before the load");
    rig.lifecycle.crash(ALICES_SETLIST);
    rig.until(ALICES_SETLIST, "crashed");
    assert_eq!(unseen(), both, "one crashed during the load");
    drop(hung);
    rig.until(ALICES_QUEUE, "running");
    assert_eq!(unseen(), both);
}

#[test]
fn a_plugin_that_cannot_run_keeps_no_other_from_running() {
    let rig = Rig::new();
    let other = changed("is-locked: bool", "is-locked: string");
    let contract = format!(
        "implements = [\"{PLAYLIST}\", \"{RAW}\"]\n\
         requires = [{{ interface = \"com.bob:nowhere@1\", access = \"read\" }}]"
    );
    let descriptions = [PLAYLIST_WIT, RAW_WIT];
    let setlist = rig.package(ALICES_SETLIST, &contract, &descriptions, PLAYLIST_WASM);

    rig.lifecycle
        .installed([setlist, rig.playlist(ALICES_PLAYLIST, &other)]);

    rig.until(ALICES_SETLIST, "interfaceMissing");
    rig.until(ALICES_PLAYLIST, "running");
    rig.publish(ALICES_PLAYLIST, "isLocked", "\"by Alice\"")
        .unwrap();

    // While another one is loaded the running one still counts, and not the one before it.
    let hung = rig.lifecycle.reader.hang();
    rig.lifecycle.installed([rig.wall()]);
    rig.publish(ALICES_PLAYLIST, "isLocked", "\"by Bob\"")
        .unwrap();
    drop(hung);
    rig.until(BOBS_WALL, "running");
}

/// The second one is the newcomer, also when it replaces an older package.
#[test]
fn an_update_that_clashes_doesnt_stop_the_other_plugin() {
    let rig = Rig::new();
    let both = [ALICES_PLAYLIST, ALICES_SETLIST];
    rig.lifecycle
        .installed(both.map(|id| rig.playlist(id, PLAYLIST_WIT)));
    for id in both {
        rig.until(id, "running");
    }
    let setlist_run = rig.run(ALICES_SETLIST);

    let other = changed("is-locked: bool", "is-locked: string");
    rig.lifecycle
        .installed([rig.playlist(ALICES_PLAYLIST, &other)]);

    rig.until(ALICES_PLAYLIST, "interfaceClash");
    assert_eq!(rig.run(ALICES_SETLIST), setlist_run);
}

#[test]
fn plugins_with_a_smaller_and_a_larger_description_run_together() {
    let rig = Rig::new();
    let grown = changed("is-locked: bool,", "is-locked: bool, owner: string,");
    rig.lifecycle.installed([
        rig.playlist(ALICES_PLAYLIST, PLAYLIST_WIT),
        rig.playlist(ALICES_SETLIST, &grown),
        rig.wall(),
    ]);
    for id in [ALICES_PLAYLIST, ALICES_SETLIST, BOBS_WALL] {
        rig.until(id, "running");
    }

    rig.publish(ALICES_SETLIST, "owner", "\"Alice\"").unwrap();

    for id in [ALICES_PLAYLIST, ALICES_SETLIST] {
        assert_eq!(rig.ask_for(id, "Intro"), Ok(json!(1)));
    }
}

#[test]
fn logic_that_differs_from_its_description_doesnt_load() {
    for (old, new) in [
        ("clear: func()", "clear: func(count: u32)"),
        ("seconds: f64", "seconds: f32"),
        (
            "clear: func() -> result<_, call-error>;",
            "clear: func() -> result<_, call-error>; shuffle: func() -> result<_, call-error>;",
        ),
    ] {
        let rig = Rig::new();
        rig.lifecycle.installed([
            rig.playlist(ALICES_PLAYLIST, &changed(old, new)),
            rig.playlist(ALICES_SETLIST, PLAYLIST_WIT),
        ]);
        // A headless module that isn't loaded has no state, so the other one tells when they are.
        rig.until(ALICES_SETLIST, "running");
        rig.lifecycle.installed([rig.wall()]);
        rig.until(BOBS_WALL, "running");
        assert_eq!(rig.state(ALICES_PLAYLIST), None, "{new}");
    }
}

#[test]
fn a_plugin_that_needs_an_interface_of_a_newer_app_says_so() {
    let rig = Rig::new();
    let contract = format!(
        "implements = [\"{WALL}\"]\n\
         requires = [{{ interface = \"{PLAYLIST}\", access = \"control\" }}, \
                     {{ interface = \"streamline:future@1\", access = \"read\" }}]"
    );
    let wall = rig.package(BOBS_WALL, &contract, &[WALL_WIT], WALL_WASM);

    rig.lifecycle
        .installed([rig.playlist(ALICES_PLAYLIST, PLAYLIST_WIT), wall]);

    rig.until(BOBS_WALL, "appTooOld");
    assert_eq!(
        rig.about(BOBS_WALL),
        [json!("streamline:future@1"), Value::Null]
    );
}

/// Another maker can't bring the interface of Alice, so without her there is none.
#[test]
fn a_plugin_that_doesnt_bring_what_it_implements_doesnt_load() {
    let rig = Rig::new();
    let contract = format!("implements = [\"{PLAYLIST}\"]");
    let impostor = rig.package("com.mallory.playlist", &contract, &[], PLAYLIST_WASM);

    rig.lifecycle.installed([impostor, rig.wall()]);

    rig.until(BOBS_WALL, "interfaceMissing");
    assert_eq!(rig.state("com.mallory.playlist"), None);
}
