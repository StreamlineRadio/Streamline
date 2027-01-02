//! The commands of `streamline:microphone@1`, for the modules that put a microphone on air. The app does
//! them itself, as those of a deck (see `deck_interface`). An instance is a Microphone window of the
//! active layout, by its id, and `Microphones` shows its state.
//!
//! A module that ends can't let go of the button any more, so what it put on air goes off air then.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use serde::Deserialize;
use serde_json::{Value, json};
use streamline_broadcast::audio::AudioEngine;
use streamline_broadcast::microphones::{Microphones, TalkError, Turn};
use streamline_plugin_api::interfaces;
use streamline_plugin_host::{AppCommand, CommandError, Modules, Sender};
use tauri::async_runtime::JoinHandle;

/// The commands with their arguments. `crates/plugin-api/wit/interfaces/microphone.wit` says what they
/// do.
#[derive(Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
enum MicrophoneCommand {
    PttDown {},
    PttUp {},
    Lock { locked: bool },
}

/// Waits for the end of the module that began the last turn of a window, by the id of the window. An
/// earlier turn is over, so there is never more than one for each.
type Watches = Mutex<HashMap<String, JoinHandle<()>>>;

/// Lets modules talk over the microphones. While the Microphone module is off there are none, and every
/// command answers `unavailable`.
pub fn provide(modules: &Modules, audio_engine: &Arc<AudioEngine>) {
    let microphones = Arc::clone(audio_engine.microphones());
    let watches = Watches::default();
    modules.do_commands_of(interfaces::MICROPHONE, move |command| {
        let done = follow(&microphones, &watches, command).map(|()| Value::Null);
        Box::pin(async { done })
    });
}

fn follow(
    microphones: &Arc<Microphones>,
    watches: &Watches,
    command: AppCommand<'_>,
) -> Result<(), CommandError> {
    let window_id = command.instance;
    let begin: fn(&Microphones, &str) -> Result<Turn, TalkError> =
        match read(command.name, command.arguments)? {
            MicrophoneCommand::PttDown {} => Microphones::ptt_down,
            MicrophoneCommand::Lock { locked: true } => Microphones::lock_on_air,
            MicrophoneCommand::PttUp {} => return microphones.ptt_up(window_id).map_err(refusal),
            MicrophoneCommand::Lock { locked: false } => {
                return microphones.unlock(window_id).map_err(refusal);
            }
        };
    // Held for both, so that the watch of a later turn is the later one here too.
    let mut watches = watches.lock().unwrap_or_else(PoisonError::into_inner);
    let turn = begin(microphones, window_id).map_err(refusal)?;
    let watch = end_with(command.sender, Arc::clone(microphones), window_id, turn);
    if let Some(earlier) = watches.insert(window_id.to_owned(), watch) {
        earlier.abort();
    }
    Ok(())
}

fn end_with(
    sender: Sender,
    microphones: Arc<Microphones>,
    window_id: &str,
    turn: Turn,
) -> JoinHandle<()> {
    let window_id = window_id.to_owned();
    tauri::async_runtime::spawn(async move {
        sender.ended().await;
        microphones.end_turn(&window_id, turn);
    })
}

fn read(command: &str, arguments: Value) -> Result<MicrophoneCommand, CommandError> {
    serde_json::from_value(json!({command: arguments})).map_err(|err| CommandError::WrongPayload {
        problem: err.to_string(),
    })
}

fn refusal(error: TalkError) -> CommandError {
    match error {
        TalkError::NoMicrophone => CommandError::Unavailable,
        TalkError::NoDevice => CommandError::Failed {
            reason: "noDevice".to_owned(),
        },
    }
}

#[cfg(all(test, debug_assertions))]
mod tests {
    use std::time::{Duration, Instant};

    use streamline_audio::device_watch::SeenDevices;
    use streamline_broadcast::audio::RunningEngine;
    use streamline_broadcast::microphones::{MicrophoneSettings, MicrophoneWindow};
    use streamline_broadcast::test_devices::TestDevices;
    use streamline_broadcast::test_host::snapshot_entry;
    use streamline_core::store::{InterfaceSchema, Store};
    use streamline_core::toasts::Toasts;
    use streamline_plugin_api::Manifest;
    use streamline_plugin_api::interfaces::{DECK, MASTER, MICROPHONE, NOW_PLAYING_SOURCE};
    use streamline_plugin_host::{Limits, ModuleRuntime, test_hooks};
    use streamline_test_module::REMOTE_WASM;
    use tokio::runtime::Runtime;

    use super::*;

    const REMOTE: &str = "test:remote@1";
    const WAIT: Duration = Duration::from_secs(10);
    /// The instances of two plugins.
    const PLUGIN: &str = "remote-1";
    const OTHER: &str = "remote-2";

    /// A Microphone window `mic` that records, and two plugins that may control it.
    struct Studio {
        devices: TestDevices,
        audio_engine: RunningEngine,
        store: Arc<Store>,
        modules: Arc<Modules>,
        module_runtime: ModuleRuntime,
        runtime: Runtime,
    }

    impl Studio {
        fn new() -> Self {
            let store = Arc::new(Store::new(1));
            let toasts = Arc::new(Toasts::new(Arc::clone(&store)));
            let devices = TestDevices::with_microphones(&["speakers"], &["desk"]);
            let audio_engine = devices.engine(&store, &toasts);
            let remote = InterfaceSchema::new().command("crash");
            let interfaces = interfaces::all()
                .into_iter()
                .chain([(REMOTE.parse().unwrap(), remote)]);
            let modules = Arc::new(Modules::new(Arc::clone(&store), interfaces));
            provide(&modules, &audio_engine);
            let studio = Self {
                devices,
                audio_engine,
                store,
                modules,
                module_runtime: ModuleRuntime::start(
                    Limits::default(),
                    test_hooks::compile_program(),
                    None,
                ),
                runtime: Runtime::new().unwrap(),
            };
            for instance in [PLUGIN, OTHER] {
                studio.start_plugin(instance);
            }
            studio
                .audio_engine
                .microphones()
                .follow(vec![MicrophoneWindow {
                    id: "mic".to_owned(),
                    settings: MicrophoneSettings::default(),
                }]);
            studio.wait_until("the device", |mic| mic["status"] == "open");
            studio
        }

        fn start_plugin(&self, instance: &str) {
            let manifest = Manifest::parse(&format!(
                r#"
                id = "com.example.{instance}"
                name = "Remote"
                version = "1.0.0"
                author = "Example"
                hostApi = "^1.0.0"
                kind = "window"
                implements = ["{REMOTE}"]
                [[requires]]
                interface = "{MICROPHONE}"
                access = "control"
                [[requires]]
                interface = "{DECK}"
                access = "control"
                [[requires]]
                interface = "{NOW_PLAYING_SOURCE}"
                access = "read"
                [[requires]]
                interface = "{MASTER}"
                access = "read"
                [ui]
                defaultSize = {{ width = 300, height = 200 }}
                "#
            ))
            .unwrap();
            self.runtime.block_on(async {
                let module = self.modules.load(
                    &self.module_runtime,
                    &manifest,
                    &[],
                    REMOTE_WASM,
                    |_| Ok(()),
                );
                let module = module.await.unwrap();
                let started = self.modules.start(&self.module_runtime, instance, &module);
                started.await.unwrap();
            });
        }

        fn send(&self, plugin: &str, command: &str, payload: Value) -> Result<Value, CommandError> {
            self.send_to("mic", plugin, command, payload)
        }

        fn send_to(
            &self,
            window_id: &str,
            plugin: &str,
            command: &str,
            payload: Value,
        ) -> Result<Value, CommandError> {
            let sent = self
                .modules
                .send(plugin, window_id, MICROPHONE, command, &payload);
            self.runtime.block_on(sent)
        }

        fn crash(&self, plugin: &str) {
            let crash = self
                .modules
                .send(plugin, plugin, REMOTE, "crash", &Value::Null);
            assert_eq!(self.runtime.block_on(crash), Err(CommandError::Unavailable));
        }

        fn mic(&self) -> Value {
            snapshot_entry(&self.store, "mic", MICROPHONE)
        }

        fn is_live_and_locked(&self) -> (bool, bool) {
            let mic = self.mic();
            (mic["isLive"] == true, mic["isLocked"] == true)
        }

        #[track_caller]
        fn wait_until(&self, what: &str, reached: impl Fn(&Value) -> bool) {
            let deadline = Instant::now() + WAIT;
            while !reached(&self.mic()) {
                let microphones = self.audio_engine.microphones();
                microphones.check(&SeenDevices::default(), Instant::now());
                assert!(Instant::now() < deadline, "never {what}: {}", self.mic());
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    #[test]
    fn the_app_knows_every_command_of_the_interface() {
        for command in interfaces::microphone().commands() {
            let unknown = read(command, json!({"other": 1})).unwrap_err().to_string();
            assert!(!unknown.contains("unknown variant"), "{unknown}");
        }
    }

    #[test]
    fn a_plugin_talks_and_locks_as_the_window_does() {
        let studio = Studio::new();

        let down = studio.send(PLUGIN, "pttDown", json!({}));
        assert_eq!(down, Ok(Value::Null));
        assert_eq!(studio.is_live_and_locked(), (true, false));
        studio.send(PLUGIN, "pttUp", json!({})).unwrap();
        assert_eq!(studio.is_live_and_locked(), (false, false));

        studio
            .send(PLUGIN, "lock", json!({"locked": true}))
            .unwrap();
        studio.send(PLUGIN, "pttUp", json!({})).unwrap();
        assert_eq!(studio.is_live_and_locked(), (true, true));
        studio
            .send(OTHER, "lock", json!({"locked": false}))
            .unwrap();
        assert_eq!(studio.is_live_and_locked(), (false, false));
    }

    #[test]
    fn a_command_that_cant_be_done_says_why() {
        let studio = Studio::new();

        let gone = studio.send_to("other", PLUGIN, "pttDown", json!({}));
        assert_eq!(gone, Err(CommandError::Unavailable));
        let wrong = studio.send(PLUGIN, "lock", json!({}));
        assert!(
            matches!(wrong, Err(CommandError::WrongPayload { .. })),
            "{wrong:?}"
        );
        studio.devices.stand_still("desk", true);
        studio.wait_until("closed", |mic| mic["channelCount"] == Value::Null);
        let silent = studio.send(PLUGIN, "pttDown", json!({}));
        let reason = "noDevice".to_owned();
        assert_eq!(silent, Err(CommandError::Failed { reason }));
        assert_eq!(studio.is_live_and_locked(), (false, false));
    }

    #[test]
    fn a_plugin_that_stops_or_crashes_leaves_no_microphone_on_air() {
        let ends: [fn(&Studio); 2] = [
            |studio| studio.modules.stop(PLUGIN),
            |studio| studio.crash(PLUGIN),
        ];
        for end in ends {
            for (command, payload) in [("pttDown", json!({})), ("lock", json!({"locked": true}))] {
                let studio = Studio::new();
                studio.send(PLUGIN, command, payload).unwrap();
                assert!(studio.is_live_and_locked().0);

                end(&studio);

                studio.wait_until("off air", |mic| mic["isLive"] == false);
                studio.start_plugin(PLUGIN);
                assert_eq!(studio.is_live_and_locked(), (false, false));
            }
        }
    }

    #[test]
    fn a_plugin_that_stops_leaves_what_someone_else_put_on_air() {
        let studio = Studio::new();
        studio.send(PLUGIN, "pttDown", json!({})).unwrap();
        studio.send(OTHER, "lock", json!({"locked": true})).unwrap();

        studio.crash(PLUGIN);
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(studio.is_live_and_locked(), (true, true));

        // The user takes over in the window.
        let microphones = studio.audio_engine.microphones();
        microphones.ptt_down("mic").unwrap();
        studio.crash(OTHER);
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(studio.is_live_and_locked(), (true, false));
    }
}
