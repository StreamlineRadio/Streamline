//! The commands of `streamline:deck@1`, for the modules that control a deck. The Deck is a part of
//! the app and not a module that runs (#338), so the app does them itself. An instance is a Deck
//! window of the active layout, by its id, and `DeckControl` shows its state.

use std::sync::Arc;

use serde::Deserialize;
use serde_json::{Value, json};
use streamline_plugin_api::interfaces;
use streamline_plugin_host::{AppAnswer, AppCommand, CommandError, Modules};
use tokio::sync::Semaphore;

use crate::deck::{
    DeckControl, DeckError, LoadRequest, MAX_SONG_ID_LENGTH, blocking, checked_volume, fade_length,
    seek_position,
};
use crate::decks::Decks;

/// The most songs that are looked up for modules at once. A command that comes on top of that is
/// refused, so a module can't fill the threads of the app while the disk is slow.
const MAX_LOOKUPS: usize = 16;

/// The commands with their arguments. `crates/plugin-api/wit/interfaces/deck.wit` says what they do.
#[derive(Debug, PartialEq, Deserialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum DeckCommand {
    Load { song: String },
    LoadIfIdle { song: String },
    Play {},
    Pause {},
    Stop {},
    Eject {},
    Seek { seconds: f64 },
    SetVolume { volume: f64 },
    FadeOut { duration_ms: u32 },
}

/// Lets modules control the decks. While the Deck is off there are none, and every command answers
/// `unavailable`.
pub fn provide(modules: &Modules, decks: Arc<Decks>) {
    let lookups = Arc::new(Semaphore::new(MAX_LOOKUPS));
    modules.do_commands_of(interfaces::DECK, move |command| {
        start(&decks, &lookups, command).unwrap_or_else(|refusal| Box::pin(async { Err(refusal) }))
    });
}

fn start(
    decks: &Decks,
    lookups: &Arc<Semaphore>,
    command: AppCommand<'_>,
) -> Result<AppAnswer, CommandError> {
    let deck_id = command.instance;
    let command = read(command.name, command.arguments)?;
    let deck = decks.deck(deck_id).map_err(refusal)?;
    match command {
        DeckCommand::Load { song } => return load(&deck, lookups, song, false),
        DeckCommand::LoadIfIdle { song } => return load(&deck, lookups, song, true),
        DeckCommand::Play {} => deck.play(),
        DeckCommand::Pause {} => deck.pause(),
        DeckCommand::Stop {} => deck.stop_song(),
        DeckCommand::Eject {} => deck.eject(),
        DeckCommand::Seek { seconds } => deck.seek(seek_position(seconds).map_err(refusal)?),
        DeckCommand::SetVolume { volume } => {
            deck.set_volume(checked_volume(volume).map_err(refusal)?)
        }
        DeckCommand::FadeOut { duration_ms } => {
            deck.fade_out(fade_length(duration_ms).map_err(refusal)?)
        }
    }
    Ok(answer(Value::Null))
}

fn read(command: &str, arguments: Value) -> Result<DeckCommand, CommandError> {
    serde_json::from_value(json!({command: arguments})).map_err(|err| CommandError::WrongPayload {
        problem: err.to_string(),
    })
}

/// Takes the place in the deck now, and looks the song up on another thread.
fn load(
    deck: &Arc<DeckControl>,
    lookups: &Arc<Semaphore>,
    song: String,
    only_if_idle: bool,
) -> Result<AppAnswer, CommandError> {
    if song.len() > MAX_SONG_ID_LENGTH {
        return Err(refusal(DeckError::UnknownSong));
    }
    let lookup = Arc::clone(lookups)
        .try_acquire_owned()
        .map_err(|_| CommandError::Busy)?;
    let request: Option<LoadRequest> = if only_if_idle {
        deck.ask_if_empty().map_err(refusal)?
    } else {
        Some(deck.ask(false).map_err(refusal)?)
    };
    let Some(request) = request else {
        return Ok(answer(Value::Null));
    };
    let load_id = request.id();
    let looked_up = blocking(move || {
        let _lookup = lookup;
        request.load_song(&song)
    });
    Ok(Box::pin(async move {
        looked_up.await.map_err(refusal)?;
        Ok(json!(load_id))
    }))
}

fn answer(value: Value) -> AppAnswer {
    Box::pin(async { Ok(value) })
}

fn refusal(error: DeckError) -> CommandError {
    let reason = match error {
        DeckError::NoEngine | DeckError::NoDeck | DeckError::DeckGone => {
            return CommandError::Unavailable;
        }
        DeckError::Playing => "playing".to_owned(),
        DeckError::UnknownSong => "unknownSong".to_owned(),
        DeckError::Invalid { message } => message,
        DeckError::NotDropped | DeckError::Db { .. } | DeckError::Failed { .. } => {
            tracing::error!(?error, "a deck couldn't load a song for a module");
            "internal".to_owned()
        }
    };
    CommandError::Failed { reason }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use serde_json::Map;
    use streamline_audio::playhead::DECK_INTERFACE;
    use streamline_core::store::{InterfaceSchema, StoreMessage};
    use streamline_plugin_api::Manifest;
    use streamline_plugin_api::interfaces::{MASTER, MASTER_INSTANCE, NOW_PLAYING_SOURCE};
    use streamline_plugin_host::{Limits, ModuleRuntime, test_hooks};
    use streamline_sdk::{deck, master, now_playing_source, state};
    use streamline_test_module::REMOTE_WASM;

    use super::*;
    use crate::decks::tests::{Rig, read_with_the_sdk};

    const REMOTE: &str = "test:remote@1";
    const BACKGROUND: &str = "test:background@1";
    const WAIT: Duration = Duration::from_secs(10);
    /// The instance of the test plugin.
    const PLUGIN: &str = "remote-1";

    /// Two decks, A and B, and a plugin that requires them.
    struct Studio {
        rig: Rig,
        modules: Arc<Modules>,
        runtime: ModuleRuntime,
    }

    impl Studio {
        fn new() -> Self {
            let rig = Rig::new();
            rig.save(&[("deck-a", "A"), ("deck-b", "B")]).unwrap();
            let own_commands = [
                "load",
                "loadIfIdle",
                "play",
                "pause",
                "stop",
                "eject",
                "seek",
                "setVolume",
                "fadeOut",
                "follow",
                "shown",
                "events",
            ];
            let remote = own_commands
                .into_iter()
                .fold(InterfaceSchema::new(), InterfaceSchema::command);
            let act = InterfaceSchema::new().command("act");
            let interfaces = interfaces::all().into_iter().chain([
                (REMOTE.parse().unwrap(), remote),
                (BACKGROUND.parse().unwrap(), act),
            ]);
            let modules = Arc::new(Modules::new(Arc::clone(&rig.store), interfaces));
            provide(&modules, Arc::clone(&rig.decks));
            let studio = Self {
                rig,
                modules,
                runtime: ModuleRuntime::start(
                    Limits::default(),
                    test_hooks::compile_program(),
                    None,
                ),
            };
            studio.start_plugin();
            studio
        }

        fn start_plugin(&self) {
            let manifest = Manifest::parse(&format!(
                r#"
                id = "com.example.remote"
                name = "Remote"
                version = "1.0.0"
                author = "Example"
                hostApi = "^1.0.0"
                kind = "window"
                implements = ["{REMOTE}"]
                [[requires]]
                interface = "{DECK_INTERFACE}"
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
            self.rig.runtime.block_on(async {
                let module = self
                    .modules
                    .load(&self.runtime, &manifest, &[], REMOTE_WASM, |_| Ok(()));
                let module = module.await.unwrap();
                let started = self.modules.start(&self.runtime, PLUGIN, &module);
                started.await.unwrap();
            });
        }

        /// Has the logic of the plugin do something.
        fn logic(&self, command: &str, payload: Value) -> Result<Value, CommandError> {
            self.send(PLUGIN, REMOTE, command, payload)
        }

        /// Sends a command to a deck from the window of the plugin.
        fn window(
            &self,
            deck_id: &str,
            command: &str,
            payload: Value,
        ) -> Result<Value, CommandError> {
            self.send(deck_id, DECK_INTERFACE, command, payload)
        }

        fn send(
            &self,
            target: &str,
            interface: &str,
            command: &str,
            payload: Value,
        ) -> Result<Value, CommandError> {
            let answer = self
                .modules
                .send(PLUGIN, target, interface, command, &payload);
            self.rig.runtime.block_on(answer)
        }

        /// What the logic of the plugin sees of an instance.
        fn shown(&self, instance: &str, interface: &str) -> Option<Map<String, Value>> {
            let source = json!({"instance": instance, "interface": interface});
            let shown = self.logic("shown", source).unwrap();
            shown.as_str().map(|it| serde_json::from_str(it).unwrap())
        }

        fn wait_until_shown(
            &self,
            deck_id: &str,
            what: &str,
            condition: impl Fn(&Value) -> bool,
        ) -> Map<String, Value> {
            let deadline = Instant::now() + WAIT;
            loop {
                let shown = self.shown(deck_id, DECK_INTERFACE).unwrap_or_default();
                // The first snapshot can still be on its way, and then every field is null.
                if condition(&Value::Object(shown.clone())) {
                    return shown;
                }
                assert!(Instant::now() < deadline, "no {what}: {shown:?}");
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        /// Waits until the logic of the plugin got this event, and returns all that came with it.
        fn events_until(&self, event: &str) -> Vec<String> {
            let deadline = Instant::now() + WAIT;
            let mut events: Vec<String> = Vec::new();
            while !events.iter().any(|it| it.contains(event)) {
                assert!(Instant::now() < deadline, "no {event}: {events:?}");
                let more = self.logic("events", Value::Null).unwrap();
                events.extend(serde_json::from_value::<Vec<String>>(more).unwrap());
                std::thread::sleep(Duration::from_millis(5));
            }
            events
        }

        /// The event as a plugin with the SDK has it, once it comes.
        fn next_event(&self, name: &str) -> state::Event {
            let events = self.events_until(name);
            let event = events.iter().find(|it| it.contains(name)).unwrap();
            let [instance, name, payload] = event.splitn(3, ' ').collect::<Vec<_>>()[..] else {
                panic!("{event}");
            };
            state::Event {
                source: state::Source {
                    instance: instance.to_owned(),
                    interface: DECK_INTERFACE.to_owned(),
                },
                name: name.to_owned(),
                payload: payload.to_owned(),
            }
        }
    }

    fn failed(reason: &str) -> Result<Value, CommandError> {
        Err(CommandError::Failed {
            reason: reason.to_owned(),
        })
    }

    #[test]
    fn the_app_knows_every_command_of_the_interface() {
        for command in interfaces::deck().commands() {
            let CommandError::WrongPayload { problem } =
                read(command, json!({"other": 1})).unwrap_err()
            else {
                panic!("{command} takes everything");
            };
            assert!(problem.contains("unknown field `other`"), "{problem}");
        }
    }

    #[test]
    fn the_logic_of_a_plugin_follows_a_deck_and_does_every_command_on_it() {
        let studio = Studio::new();
        let song = studio.rig.long_library_song("Long");
        let on_a = |command: &str, mut arguments: Value| {
            arguments["deck"] = json!("deck-a");
            studio.logic(command, arguments)
        };
        let follow = json!({"interfaces": [DECK_INTERFACE, NOW_PLAYING_SOURCE]});
        studio.logic("follow", follow).unwrap();
        studio.wait_until_shown("deck-a", "empty deck", |deck| {
            deck.get("currentSong") == Some(&Value::Null)
        });

        assert_eq!(on_a("load", json!({"song": song})), Ok(json!(1)));
        let deck = studio.wait_until_shown("deck-a", "song", |deck| deck["isReady"] == true);
        assert_eq!(deck["currentSong"]["id"], song);
        assert_eq!(deck["currentSong"]["title"], "Long");
        assert_eq!(deck["loadId"], 1);
        assert_eq!(on_a("loadIfIdle", json!({"song": song})), Ok(Value::Null));

        on_a("setVolume", json!({"volume": 1.4})).unwrap();
        on_a("play", json!({})).unwrap();
        let deck = studio.wait_until_shown("deck-a", "play", |deck| {
            deck["position"].as_f64() > Some(0.1) && deck["volume"].as_f64() > Some(1.3)
        });
        assert_eq!(deck["isPlaying"], true);
        assert!(deck["lastStartedAt"].is_u64());
        assert!(deck["level"]["peak"].is_array(), "{deck:?}");
        let source = studio.shown("deck-a", NOW_PLAYING_SOURCE).unwrap();
        assert_eq!(source["nowPlaying"]["title"], "Long");
        assert_eq!(source["isPlaying"], true);
        assert_eq!(on_a("load", json!({"song": song})), failed("playing"));

        on_a("pause", json!({})).unwrap();
        studio.wait_until_shown("deck-a", "pause", |deck| deck["isPlaying"] == false);
        on_a("seek", json!({"seconds": 12.5})).unwrap();
        studio.wait_until_shown("deck-a", "seek", |deck| deck["position"] == 12.5);
        on_a("stop", json!({})).unwrap();
        let deck = studio.wait_until_shown("deck-a", "stop", |deck| deck["position"] == 0.0);
        assert_eq!(deck["currentSong"]["title"], "Long");

        on_a("play", json!({})).unwrap();
        on_a("seek", json!({"seconds": 25})).unwrap();
        let near_end = studio.events_until("nearEnd");
        assert!(near_end[0].starts_with("deck-a nearEnd {"), "{near_end:?}");
        on_a("fadeOut", json!({"durationMs": 20})).unwrap();
        assert_eq!(
            studio.events_until("ended"),
            [r#"deck-a ended {"loadId":1}"#]
        );

        assert_eq!(on_a("loadIfIdle", json!({"song": song})), Ok(json!(2)));
        studio.wait_until_shown("deck-a", "song", |deck| deck["loadId"] == 2);
        on_a("eject", json!({})).unwrap();
        studio.wait_until_shown("deck-a", "eject", |deck| deck["currentSong"].is_null());
        assert_eq!(studio.logic("events", Value::Null), Ok(json!([])));
    }

    /// The window of a plugin gets the state from the store itself, and not through its logic.
    #[test]
    fn the_window_of_a_plugin_sees_the_state_the_live_values_and_the_events_of_a_deck() {
        let studio = Studio::new();
        let interfaces = [DECK_INTERFACE, NOW_PLAYING_SOURCE, REMOTE].map(str::to_owned);
        let (subscription, _) = studio.modules.subscribe(PLUGIN, interfaces.into()).unwrap();
        let next = || {
            let update =
                async { tokio::time::timeout(WAIT, subscription.next(Instant::now())).await };
            studio.rig.runtime.block_on(update).unwrap()
        };

        let first = next().messages.remove(0);
        let StoreMessage::Snapshot { entries, .. } = first else {
            panic!("no snapshot, but {first:?}");
        };
        let sources = entries
            .iter()
            .map(|entry| (entry.instance.as_str(), entry.interface.as_str()));
        assert_eq!(
            sources.collect::<Vec<_>>(),
            [
                ("deck-a", DECK_INTERFACE),
                ("deck-a", NOW_PLAYING_SOURCE),
                ("deck-b", DECK_INTERFACE),
                ("deck-b", NOW_PLAYING_SOURCE),
                (PLUGIN, REMOTE),
            ]
        );

        studio.rig.play_long_song("deck-a", "long");
        let to_the_end = json!({"seconds": 25});
        studio.window("deck-a", "seek", to_the_end).unwrap();
        let (mut is_moving, mut is_near_end) = (false, false);
        while !is_moving || !is_near_end {
            let update = next();
            is_moving |= update
                .live
                .iter()
                .any(|live| live.instance == "deck-a" && live.field == "position");
            is_near_end |= update.messages.iter().any(|message| {
                matches!(message, StoreMessage::Event { instance, event, .. }
                    if instance == "deck-a" && event == "nearEnd")
            });
        }
    }

    #[test]
    fn a_command_from_a_window_goes_to_the_deck_that_it_names() {
        let studio = Studio::new();
        let song = studio.rig.long_library_song("Long");

        assert_eq!(
            studio.window("deck-b", "load", json!({"song": song})),
            Ok(json!(1))
        );
        assert_eq!(
            studio.window("deck-b", "play", Value::Null),
            Ok(Value::Null)
        );

        studio
            .rig
            .wait_for("deck-b", "play", |deck| deck["isPlaying"] == true);
        let other = studio.rig.state("deck-a");
        assert_eq!(other["currentSong"], Value::Null);
        assert_eq!(other["isPlaying"], false);
        for nowhere in ["deck-c", "main-library", ""] {
            assert_eq!(
                studio.window(nowhere, "play", Value::Null),
                Err(CommandError::Unavailable)
            );
        }
    }

    #[test]
    fn a_load_that_fails_says_which_load_it_was() {
        let studio = Studio::new();
        let gone = studio
            .rig
            .add_song(std::path::Path::new("/music/gone.wav"), "Gone");
        studio
            .logic("follow", json!({"interfaces": [DECK_INTERFACE]}))
            .unwrap();

        let load = json!({"deck": "deck-a", "song": gone});
        assert_eq!(studio.logic("load", load), Ok(json!(1)));

        assert_eq!(
            studio.events_until("deck-a"),
            [r#"deck-a loadFailed {"file":"gone.wav","loadId":1,"reason":"missing"}"#]
        );
    }

    #[test]
    fn the_sdk_has_the_types_of_what_a_deck_shows_and_sends() {
        let studio = Studio::new();
        let song = studio.rig.long_library_song("Long");
        let gone = studio
            .rig
            .add_song(std::path::Path::new("/music/gone.wav"), "Gone");
        let follow = json!({"interfaces": [DECK_INTERFACE, NOW_PLAYING_SOURCE, MASTER]});
        studio.logic("follow", follow).unwrap();
        let on_a = |command: &str, mut arguments: Value| {
            arguments["deck"] = json!("deck-a");
            studio.logic(command, arguments).unwrap()
        };

        on_a("load", json!({"song": song}));
        on_a("play", json!({}));
        let mut deck = studio.wait_until_shown("deck-a", "play", |deck| {
            deck["position"].as_f64() > Some(0.1) && deck["level"].is_object()
        });
        deck.remove("meter").expect("it is for the app itself");
        let deck: deck::State = read_with_the_sdk(Value::Object(deck));
        let playing = deck.current_song.unwrap();
        assert_eq!(playing.id, Some(song));
        assert_eq!(playing.title, "Long");
        assert!(deck.is_playing && deck.position > 0.1);
        assert_eq!(deck.load_id, Some(1));
        assert!(deck.last_started_at.is_some());
        let source = studio.shown("deck-a", NOW_PLAYING_SOURCE).unwrap();
        let source: now_playing_source::State = read_with_the_sdk(Value::Object(source));
        assert!(source.is_playing && source.send_metadata);
        assert_eq!(source.now_playing.unwrap().title, "Long");
        let mix = studio.shown(MASTER_INSTANCE, MASTER).unwrap();
        let _: master::State = read_with_the_sdk(Value::Object(mix));

        on_a("seek", json!({"seconds": 25}));
        let event = studio.next_event("nearEnd");
        let near_end: deck::NearEnd = read_with_the_sdk(event.read().unwrap());
        assert!(near_end.load_id == 1 && near_end.remaining > 0.0);
        let near_end = deck::Event::NearEnd(near_end);
        assert_eq!(deck::Event::read(&event), Some(near_end));

        on_a("fadeOut", json!({"durationMs": 20}));
        let event = studio.next_event("ended");
        let ended: deck::Ended = read_with_the_sdk(event.read().unwrap());
        assert_eq!(ended.load_id, 1);
        assert_eq!(deck::Event::read(&event), Some(deck::Event::Ended(ended)));

        on_a("load", json!({"song": gone}));
        let event = studio.next_event("loadFailed");
        let failed: deck::LoadFailed = read_with_the_sdk(event.read().unwrap());
        assert_eq!(failed.load_id, 2);
        assert_eq!((&*failed.reason, &*failed.file), ("missing", "gone.wav"));
        let failed = deck::Event::LoadFailed(failed);
        assert_eq!(deck::Event::read(&event), Some(failed));
    }

    #[test]
    fn a_command_that_the_deck_cant_do_says_why_and_changes_nothing() {
        let studio = Studio::new();
        let window = |command, payload| studio.window("deck-a", command, payload);
        let before = studio
            .rig
            .wait_for("deck-a", "the deck", |deck| !deck.is_empty());

        for unknown in ["", "nothing", &"a".repeat(1_000)] {
            assert_eq!(
                window("load", json!({"song": unknown})),
                failed("unknownSong")
            );
        }
        for (command, payload, reason) in [
            ("seek", json!({"seconds": -1}), "-1 is not a position"),
            ("setVolume", json!({"volume": 1.5}), "the volume is 1.5"),
            ("setVolume", json!({"volume": -0.1}), "the volume is -0.1"),
            ("fadeOut", json!({"durationMs": 0}), "the fade is 0 ms"),
            (
                "fadeOut",
                json!({"durationMs": 60_001}),
                "the fade is 60001",
            ),
        ] {
            let Err(CommandError::Failed { reason: given }) = window(command, payload) else {
                panic!("{command} does something");
            };
            assert!(given.contains(reason), "{given}");
        }
        for (command, payload, problem) in [
            ("load", Value::Null, "missing field `song`"),
            ("load", json!({"song": 1}), "invalid type"),
            ("play", json!({"song": "a"}), "unknown field `song`"),
            ("fadeOut", json!({"durationMs": 1.5}), "invalid type"),
            ("seek", json!([]), "invalid"),
        ] {
            let Err(CommandError::WrongPayload { problem: given }) = window(command, payload)
            else {
                panic!("{command} takes a wrong payload");
            };
            assert!(given.contains(problem), "{given}");
        }

        assert_eq!(studio.rig.state("deck-a"), before);
        assert!(studio.rig.decks.deck("deck-a").unwrap().is_empty());
    }

    #[test]
    fn a_plugin_that_floods_a_deck_with_loads_is_told_that_it_is_busy() {
        let studio = Studio::new();
        let song = studio.rig.long_library_song("Long");
        let payload = json!({"song": song});
        let library = studio.rig.hold_the_library();
        let send = || {
            studio
                .modules
                .send(PLUGIN, "deck-a", DECK_INTERFACE, "load", &payload)
        };

        let waiting: Vec<_> = (0..MAX_LOOKUPS).map(|_| send()).collect();
        assert_eq!(studio.rig.runtime.block_on(send()), Err(CommandError::Busy));
        drop(library);
        for (load_id, load) in (1..).zip(waiting) {
            assert_eq!(studio.rig.runtime.block_on(load), Ok(json!(load_id)));
        }

        assert_eq!(
            studio.rig.runtime.block_on(send()),
            Ok(json!(MAX_LOOKUPS + 1))
        );
    }

    #[test]
    fn while_the_deck_is_off_a_plugin_finds_no_deck_and_no_state() {
        let studio = Studio::new();
        studio
            .logic(
                "follow",
                json!({"interfaces": [DECK_INTERFACE, NOW_PLAYING_SOURCE]}),
            )
            .unwrap();
        studio.rig.play_long_song("deck-a", "long");
        studio.wait_until_shown("deck-a", "play", |deck| {
            deck.get("isPlaying") == Some(&json!(true))
        });
        let play = json!({"deck": "deck-a"});

        studio.rig.decks.set_enabled(false);

        assert_eq!(
            studio.logic("play", play.clone()),
            Err(CommandError::Unavailable)
        );
        assert_eq!(
            studio.window("deck-a", "play", Value::Null),
            Err(CommandError::Unavailable)
        );
        let deadline = Instant::now() + WAIT;
        while studio.shown("deck-a", DECK_INTERFACE).is_some()
            || studio.shown("deck-a", NOW_PLAYING_SOURCE).is_some()
        {
            assert!(Instant::now() < deadline, "the deck still shows its state");
        }

        studio.rig.decks.set_enabled(true);

        studio.wait_until_shown("deck-a", "new deck", |deck| {
            deck.get("currentSong") == Some(&Value::Null)
        });
        assert_eq!(studio.logic("play", play), Ok(Value::Null));
    }

    /// The files are pipes that nobody writes to, which is like a disk that doesn't answer.
    #[cfg(all(unix, debug_assertions))]
    #[test]
    fn the_decks_play_on_while_plugins_wait_for_a_file_and_compute() {
        // All that run at once, each plugin with as many as it may have.
        const FILE_CALLS: usize = 64;
        const PLUGINS: usize = 4;
        const DECKS: [&str; 2] = ["deck-a", "deck-b"];
        let studio = Studio::new();
        let runtime = &studio.runtime;
        let start = |command: &str, text: String, number: usize| {
            let instance = format!("background-{number}");
            let act = json!({"what": command, "text": text});
            let modules = Arc::clone(&studio.modules);
            studio.rig.runtime.spawn(async move {
                let answer = modules.send(&instance, &instance, BACKGROUND, "act", &act);
                answer.await
            })
        };
        studio.rig.runtime.block_on(async {
            let modules = &studio.modules;
            for plugin in 0..=PLUGINS {
                let manifest = Manifest::parse(&format!(
                    "id = \"com.example.background-{plugin}\"\nname = \"Background\"\n\
                     version = \"1.0.0\"\nauthor = \"Example\"\nhostApi = \"^1.2.0\"\n\
                     kind = \"window\"\nimplements = [\"{BACKGROUND}\"]\n\
                     [ui]\ndefaultSize = {{ width = 300, height = 200 }}\n"
                ));
                let wasm = streamline_test_module::BACKGROUND_WASM;
                let manifest = manifest.unwrap();
                let module = modules.load(runtime, &manifest, &[], wasm, |_| Ok(()));
                let module = module.await.unwrap();
                let first = plugin * FILE_CALLS / PLUGINS;
                for number in first..first + FILE_CALLS / PLUGINS {
                    let instance = format!("background-{number}");
                    let started = modules.start(runtime, &instance, &module);
                    started.await.unwrap();
                }
            }
        });
        studio.rig.play_long_song("deck-a", "a");
        let pipes = tempfile::tempdir().unwrap();
        let (blocks_before, late_before) = studio.rig.blocks();

        let waiting: Vec<_> = (0..FILE_CALLS)
            .map(|number| {
                let pipe = pipes.path().join(number.to_string());
                let mkfifo = std::process::Command::new("mkfifo").arg(&pipe).status();
                assert!(mkfifo.unwrap().success());
                start("read a file", pipe.to_str().unwrap().to_owned(), number)
            })
            .collect();
        start("compute", "8000".to_owned(), FILE_CALLS);
        // The calls are on their way to the modules.
        std::thread::sleep(Duration::from_millis(200));

        // It loads and starts a song too.
        studio.rig.play_long_song("deck-b", "b");
        for deck in DECKS {
            let position = |state: &Map<String, Value>| state["position"].as_f64().unwrap();
            let before = position(&studio.rig.state(deck));
            let plays_on = |state: &Map<String, Value>| position(state) > before + 1.0;
            studio.rig.wait_for(deck, "the song goes on", plays_on);
        }
        assert!(waiting.iter().all(|call| !call.is_finished()));
        assert_eq!(runtime.waited_file_calls(), 0, "they all have a thread");
        assert_eq!(DECKS.map(|deck| studio.rig.underruns(deck)), [0, 0]);
        let (blocks, late) = studio.rig.blocks();
        let (blocks, late) = (blocks - blocks_before, late - late_before);
        // A busy computer has some too: background_pool_xruns.rs has the same margin.
        assert!(late <= blocks / 4, "{late} late blocks of {blocks}");
    }
}
