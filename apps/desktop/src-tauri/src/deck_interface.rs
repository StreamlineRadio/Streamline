//! The commands of `streamline:deck@1`, for the modules that control a deck. The Deck is a part of
//! the app and not a module that runs (#338), so the app does them itself. An instance is a Deck
//! window of the active layout, by its id, and `DeckControl` shows its state.
//!
//! A module can load as many songs as it likes without holding up the user or another module. Each
//! has places of its own for the loads that are on their way, and only that module hears `busy` when
//! those are taken. Its songs are looked up in turns with those of the others. The loads of the user
//! need no place, and don't come here.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use streamline_plugin_api::interfaces;
use streamline_plugin_host::{AppAnswer, AppCommand, CommandError, Modules, Sender};
use tokio::sync::{Mutex as AsyncMutex, OwnedSemaphorePermit, Semaphore, oneshot};

use crate::deck::{
    DeckControl, DeckError, MAX_SONG_ID_LENGTH, blocking, checked_volume, fade_length,
    seek_position,
};
use crate::plans::PlanError;

/// The most loads of a module that are on their way to a deck.
const MAX_LOADS: usize = 16;

/// The same for all modules together, so that what they take in memory has an end.
const MAX_LOADS_OF_ALL: usize = 64;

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
    PlayAt { frame: u64 },
    StopAt { frame: u64, fade_ms: u32 },
    CancelPlan { plan: u64 },
}

/// The loads of modules, from the command until the deck is done with them.
struct Loads {
    /// By the id of the module.
    by_module: Mutex<HashMap<String, LoadsOfModule>>,
    of_all: LoadsOfModule,
}

/// Those of one module, or of all together.
#[derive(Clone)]
struct LoadsOfModule {
    places: Arc<Semaphore>,
    /// Held while a song is looked up. Who waits for it the longest gets it first.
    lookup: Arc<AsyncMutex<()>>,
}

/// A place among the loads of the module, and one among those of all.
struct Places {
    own: OwnedSemaphorePermit,
    of_all: OwnedSemaphorePermit,
}

impl Loads {
    fn new() -> Self {
        Self {
            by_module: Mutex::default(),
            of_all: LoadsOfModule::new(MAX_LOADS_OF_ALL),
        }
    }

    fn of(&self, module_id: &str) -> LoadsOfModule {
        let mut by_module = self
            .by_module
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let of_module = by_module.entry(module_id.to_owned());
        of_module
            .or_insert_with(|| LoadsOfModule::new(MAX_LOADS))
            .clone()
    }
}

impl LoadsOfModule {
    fn new(places: usize) -> Self {
        Self {
            places: Arc::new(Semaphore::new(places)),
            lookup: Arc::default(),
        }
    }

    fn place(&self) -> Result<OwnedSemaphorePermit, CommandError> {
        let place = Arc::clone(&self.places).try_acquire_owned();
        place.map_err(|_| CommandError::Busy)
    }
}

impl Places {
    /// Keeps them until the deck is done with the load. When the module ends, its own place is free at
    /// once, so it has all of them when it comes back.
    async fn keep(self, mut done: oneshot::Receiver<()>, sender: Sender) {
        tokio::select! {
            _ = &mut done => return,
            () = sender.ended() => drop(self.own),
        }
        let _ = done.await;
        drop(self.of_all);
    }
}

/// Waits until it is the turn of a load, and gives what it has to hold while it looks its song up. The
/// modules take turns, so they take one thread together, and one with many loads doesn't hold up the
/// others.
async fn turn(own: LoadsOfModule, of_all: LoadsOfModule) -> impl Send {
    let own_turn = own.lookup.lock_owned().await;
    (own_turn, of_all.lookup.lock_owned().await)
}

/// Lets modules control the decks, which `deck` gives by their id. While the Deck is off there are
/// none, and every command answers `unavailable`.
pub fn provide(
    modules: &Modules,
    deck: impl Fn(&str) -> Result<Arc<DeckControl>, DeckError> + Send + Sync + 'static,
) {
    let loads = Loads::new();
    modules.do_commands_of(interfaces::DECK, move |command| {
        start(&deck, &loads, command).unwrap_or_else(|refusal| Box::pin(async { Err(refusal) }))
    });
}

fn start(
    deck: impl Fn(&str) -> Result<Arc<DeckControl>, DeckError>,
    loads: &Loads,
    command: AppCommand<'_>,
) -> Result<AppAnswer, CommandError> {
    let deck_id = command.instance;
    let sender = command.sender;
    let command = read(command.name, command.arguments)?;
    let deck = deck(deck_id).map_err(refusal)?;
    match command {
        DeckCommand::Load { song } => return load(&deck, loads, sender, song, false),
        DeckCommand::LoadIfIdle { song } => return load(&deck, loads, sender, song, true),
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
        DeckCommand::PlayAt { frame } => {
            let plan = deck.play_at(frame, sender).map_err(plan_refusal)?;
            return Ok(answer(json!(plan)));
        }
        DeckCommand::StopAt { frame, fade_ms } => {
            let fade = match fade_ms {
                0 => Duration::ZERO,
                fade_ms => fade_length(fade_ms).map_err(refusal)?,
            };
            let plan = deck.stop_at(frame, fade, sender).map_err(plan_refusal)?;
            return Ok(answer(json!(plan)));
        }
        DeckCommand::CancelPlan { plan } => {
            return Ok(answer(json!(deck.cancel_plan(plan, &sender))));
        }
    }
    Ok(answer(Value::Null))
}

fn read(command: &str, arguments: Value) -> Result<DeckCommand, CommandError> {
    serde_json::from_value(json!({command: arguments})).map_err(|err| CommandError::WrongPayload {
        problem: err.to_string(),
    })
}

/// Takes the place in the deck now, and looks the song up on another thread. What a module waits for
/// doesn't outlive it: when it ends, its loads that are not looked up yet are dropped.
fn load(
    deck: &Arc<DeckControl>,
    loads: &Loads,
    sender: Sender,
    song: String,
    only_if_idle: bool,
) -> Result<AppAnswer, CommandError> {
    if song.len() > MAX_SONG_ID_LENGTH {
        return Err(refusal(DeckError::UnknownSong));
    }
    let own = loads.of(sender.module_id());
    let places = Places {
        own: own.place()?,
        of_all: loads.of_all.place()?,
    };
    let Some(request) = deck.ask_for_module(only_if_idle).map_err(refusal)? else {
        return Ok(answer(Value::Null));
    };
    let load_id = request.id();
    tauri::async_runtime::spawn(places.keep(request.watch_deck(), sender.clone()));
    let turn = turn(own, loads.of_all.clone());
    let looked_up = tauri::async_runtime::spawn(async move {
        let turn = tokio::select! {
            biased;
            () = sender.ended() => return Err(CommandError::Unavailable),
            turn = turn => turn,
        };
        let looked_up = blocking(move || {
            let _turn = turn;
            request.load_song(&song)
        });
        looked_up.await.map_err(refusal)
    });
    Ok(Box::pin(async move {
        looked_up.await.unwrap_or(Err(CommandError::Unavailable))?;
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

fn plan_refusal(error: PlanError) -> CommandError {
    let reason = match error {
        PlanError::Unavailable => return CommandError::Unavailable,
        PlanError::Busy => return CommandError::Busy,
        PlanError::NoSong => "noSong",
        PlanError::TooFarAhead => "tooFarAhead",
    };
    CommandError::Failed {
        reason: reason.to_owned(),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::time::Instant;

    use serde_json::Map;
    use streamline_audio::playhead::DECK_INTERFACE;
    use streamline_core::store::{InterfaceSchema, Store, StoreMessage};
    use streamline_plugin_api::Manifest;
    use streamline_plugin_api::interfaces::{MASTER, MASTER_INSTANCE, NOW_PLAYING_SOURCE};
    use streamline_plugin_host::{Limits, ModuleRuntime, test_hooks};
    use streamline_sdk::{deck, master, now_playing_source, state};
    use streamline_test_module::REMOTE_WASM;

    use super::*;
    use crate::decks::tests::{Rig, read_with_the_sdk};

    pub(crate) const REMOTE: &str = "test:remote@1";
    const BACKGROUND: &str = "test:background@1";
    const WAIT: Duration = Duration::from_secs(10);
    /// The instance of the test plugin.
    const PLUGIN: &str = "remote-1";
    const PLUGIN_ID: &str = "com.example.remote";

    /// Two decks, A and B, and a plugin that requires them.
    struct Studio {
        rig: Rig,
        modules: Arc<Modules>,
        runtime: ModuleRuntime,
    }

    /// Modules with the interfaces of the app and those of the test plugin.
    pub(crate) fn modules_with_a_remote(store: &Arc<Store>) -> Arc<Modules> {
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
            "playAt",
            "stopAt",
            "cancelPlan",
            "now",
            "follow",
            "shown",
            "events",
            "crash",
        ];
        let remote = own_commands
            .into_iter()
            .fold(InterfaceSchema::new(), InterfaceSchema::command);
        let act = InterfaceSchema::new().command("act");
        let interfaces = interfaces::all().into_iter().chain([
            (REMOTE.parse().unwrap(), remote),
            (BACKGROUND.parse().unwrap(), act),
        ]);
        Arc::new(Modules::new(Arc::clone(store), interfaces))
    }

    /// Starts an instance of the test plugin, which controls decks.
    pub(crate) async fn start_remote(
        modules: &Arc<Modules>,
        runtime: &ModuleRuntime,
        module_id: &str,
        instance_id: &str,
    ) {
        let manifest = Manifest::parse(&format!(
            r#"
            id = "{module_id}"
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
        let module = modules.load(runtime, &manifest, &[], REMOTE_WASM, |_| Ok(()));
        let module = module.await.unwrap();
        let started = modules.start(runtime, instance_id, &module);
        started.await.unwrap();
    }

    impl Studio {
        fn new() -> Self {
            let rig = Rig::new();
            rig.save(&[("deck-a", "A"), ("deck-b", "B")]).unwrap();
            let modules = modules_with_a_remote(&rig.store);
            let decks = Arc::clone(&rig.decks);
            provide(&modules, move |deck_id| decks.deck(deck_id));
            let scheduler = rig.scheduler();
            modules.set_engine_clock(move || scheduler.next_frame());
            let studio = Self {
                rig,
                modules,
                runtime: ModuleRuntime::start(
                    Limits::default(),
                    test_hooks::compile_program(),
                    None,
                ),
            };
            studio.start_plugin(PLUGIN_ID, PLUGIN);
            studio
        }

        fn start_plugin(&self, module_id: &str, instance_id: &str) {
            let started = start_remote(&self.modules, &self.runtime, module_id, instance_id);
            self.rig.runtime.block_on(started);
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

        /// Has the window of a plugin load a song into deck A, while no song is looked up. `None` when
        /// the plugin hears that it is busy.
        fn load(&self, plugin: &str, song: &str) -> Option<AppAnswer> {
            let payload = json!({"song": song});
            let sent = self
                .modules
                .send(plugin, "deck-a", DECK_INTERFACE, "load", &payload);
            let mut answer: AppAnswer = Box::pin(sent);
            // A refusal is there at once.
            let refusal = self
                .rig
                .runtime
                .block_on(async { tokio::time::timeout(Duration::ZERO, &mut answer).await });
            match refusal {
                Ok(refusal) => {
                    assert_eq!(refusal, Err(CommandError::Busy));
                    None
                }
                Err(_) => Some(answer),
            }
        }

        /// Waits until a load looks its song up for deck A, and gives its `loadId`.
        fn looked_up(&self) -> u64 {
            let deck = self.rig.decks.deck("deck-a").unwrap();
            let deadline = Instant::now() + WAIT;
            loop {
                if let Some(load_id) = deck.looked_up_load() {
                    return load_id;
                }
                assert!(Instant::now() < deadline, "no song is looked up");
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        /// The answers of the loads that a plugin can have, after which it is busy.
        fn load_until_busy(&self, plugin: &str, song: &str) -> Vec<AppAnswer> {
            (0..=MAX_LOADS_OF_ALL)
                .map_while(|_| self.load(plugin, song))
                .collect()
        }

        fn wait_for(&self, answers: Vec<AppAnswer>) -> Vec<Result<Value, CommandError>> {
            let within_time = |answer| async { tokio::time::timeout(WAIT, answer).await };
            answers
                .into_iter()
                .map(|answer| self.rig.runtime.block_on(within_time(answer)).unwrap())
                .collect()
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

    /// Every command ends up on the render thread. A new one has to be done here too.
    #[test]
    #[cfg(debug_assertions)]
    fn no_command_of_a_plugin_makes_a_real_time_thread_allocate_or_free() {
        let studio = Studio::new();
        let song = studio.rig.long_library_song("Long");
        let wait_for_blocks = || {
            let enough = studio.rig.engine_count("blocks") + 20;
            let deadline = Instant::now() + WAIT;
            while studio.rig.engine_count("blocks") < enough {
                assert!(Instant::now() < deadline, "the engine stalled");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let next_frame = || studio.modules.engine_now().unwrap();
        let deck_command = |command: &str| {
            let arguments = match command {
                "load" | "loadIfIdle" => json!({"song": song}),
                "play" | "pause" | "stop" | "eject" => Value::Null,
                "seek" => json!({"seconds": 5}),
                "setVolume" => json!({"volume": 0.5}),
                "fadeOut" => json!({"durationMs": 20}),
                "playAt" => json!({"frame": next_frame()}),
                "stopAt" => json!({"frame": next_frame() + 1_000, "fadeMs": 20}),
                "cancelPlan" => {
                    let plan = json!({"frame": next_frame() + 48_000});
                    json!({"plan": studio.window("deck-a", "playAt", plan).unwrap()})
                }
                new => panic!("give {new} its arguments, and a deck that it does something to"),
            };
            studio.window("deck-a", command, arguments).unwrap();
        };
        studio.rig.play_long_song("deck-b", "plays on");

        for command in interfaces::deck().commands() {
            deck_command("eject");
            studio
                .rig
                .wait_for("deck-a", "eject", |deck| deck["currentSong"].is_null());
            if !command.starts_with("load") {
                deck_command("load");
                studio
                    .rig
                    .wait_for("deck-a", "song", |deck| deck["isReady"] == true);
                deck_command("play");
                studio.rig.wait_for("deck-a", "play", |deck| {
                    deck["position"].as_f64() > Some(0.05)
                });
            }
            deck_command(command);
            wait_for_blocks();
            assert_eq!(
                studio.rig.engine_count("realtimeViolations"),
                0,
                "{command}"
            );
        }

        assert_eq!(studio.rig.state("deck-b")["isPlaying"], true);
        studio.rig.decks.set_enabled(false);
        wait_for_blocks();
        assert_eq!(studio.rig.engine_count("realtimeViolations"), 0);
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
            [
                r#"deck-a loadFailed {"byModule":true,"file":"gone.wav","loadId":1,"reason":"missing"}"#
            ]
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
                "stopAt",
                json!({"frame": 0, "fadeMs": 60_001}),
                "the fade is 60001",
            ),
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
            ("playAt", json!({"frame": 1.5}), "invalid type"),
            ("playAt", json!({"frame": -1}), "invalid value"),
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
    fn a_plugin_that_floods_a_deck_with_loads_is_busy_and_the_others_and_the_user_are_not() {
        let studio = Studio::new();
        studio.start_plugin("org.other.remote", "other-1");
        let song = studio.rig.long_library_song("Long");
        let library = studio.rig.hold_the_library();

        let flood = studio.load_until_busy(PLUGIN, &song);
        assert_eq!(flood.len(), MAX_LOADS);
        let of_the_other = studio.load("other-1", &song).unwrap();
        // The load of the user is the newest, so its song is the one that stays.
        let deck = studio.rig.decks.deck("deck-a").unwrap();
        let of_the_user = deck.ask(false).unwrap();
        let load_id = of_the_user.id();
        drop(library);
        of_the_user.load_song(&song).unwrap();

        for (load_id, answer) in (1..).zip(studio.wait_for(flood)) {
            assert_eq!(answer, Ok(json!(load_id)));
        }
        assert_eq!(
            studio.wait_for(vec![of_the_other]),
            [Ok(json!(MAX_LOADS + 1))]
        );
        studio
            .rig
            .wait_for("deck-a", "the song", |deck| deck["loadId"] == load_id);
        // The deck is done with every load now, so the places are free.
        let payload = json!({"song": song});
        let deadline = Instant::now() + WAIT;
        while studio.window("deck-a", "load", payload.clone()) == Err(CommandError::Busy) {
            assert!(Instant::now() < deadline, "it stays busy");
        }
    }

    #[test]
    fn all_plugins_together_have_64_loads_on_their_way_and_the_user_as_many_as_before() {
        let studio = Studio::new();
        let song = studio.rig.long_library_song("Long");
        let plugins = ["a", "b", "c", "d", "e"];
        for plugin in plugins {
            studio.start_plugin(&format!("com.example.{plugin}"), plugin);
        }
        let library = studio.rig.hold_the_library();

        let accepted = plugins.map(|plugin| studio.load_until_busy(plugin, &song));
        let counts = accepted.each_ref().map(Vec::len);
        assert_eq!(counts, [16, 16, 16, 16, 0]);
        let deck = studio.rig.decks.deck("deck-a").unwrap();
        let of_the_user: Vec<_> = (0..20).map(|_| deck.ask(false).unwrap()).collect();
        drop(library);

        for request in of_the_user {
            request.load_song(&song).unwrap();
        }
        for answer in studio.wait_for(accepted.into_iter().flatten().collect()) {
            assert!(answer.is_ok(), "{answer:?}");
        }
    }

    /// The song that is looked up can't be stopped, so that one is finished.
    #[test]
    fn a_plugin_that_stops_or_crashes_frees_its_places_and_its_loads_that_wait_are_dropped() {
        let ends: [fn(&Studio); 2] = [
            |studio| studio.modules.stop(PLUGIN),
            |studio| {
                let crash = studio.logic("crash", Value::Null);
                assert_eq!(crash, Err(CommandError::Unavailable));
            },
        ];
        for end in ends {
            let studio = Studio::new();
            let song = studio.rig.long_library_song("Long");
            let library = studio.rig.hold_the_library();
            let mut loads = studio.load_until_busy(PLUGIN, &song);
            assert_eq!(loads.len(), MAX_LOADS);
            // Which of the loads is looked up first is up to the runtime.
            let looked_up = studio.looked_up();

            end(&studio);

            let of_looked_up = loads.remove(usize::try_from(looked_up - 1).unwrap());
            for answer in studio.wait_for(loads) {
                assert_eq!(answer, Err(CommandError::Unavailable));
            }
            studio.start_plugin(PLUGIN_ID, PLUGIN);
            let deadline = Instant::now() + WAIT;
            let mut again = Vec::new();
            while again.len() < MAX_LOADS {
                again.extend(studio.load(PLUGIN, &song));
                assert!(Instant::now() < deadline, "{} are free", again.len());
            }
            assert!(studio.load(PLUGIN, &song).is_none());

            drop(library);
            assert_eq!(studio.wait_for(vec![of_looked_up]), [Ok(json!(looked_up))]);
            for (load_id, answer) in (MAX_LOADS + 1..).zip(studio.wait_for(again)) {
                assert_eq!(answer, Ok(json!(load_id)));
            }
            studio.rig.wait_for("deck-a", "the song", |deck| {
                deck["loadId"] == json!(2 * MAX_LOADS)
            });
        }
    }

    #[test]
    fn modules_take_turns_to_look_up_their_songs() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let loads = Loads::new();
        let order: Arc<Mutex<Vec<&str>>> = Arc::default();

        runtime.block_on(async {
            let first = turn(loads.of("a"), loads.of_all.clone()).await;
            let waiting = ["a", "a", "a", "b", "b", "c"].map(|module_id| {
                let turn = turn(loads.of(module_id), loads.of_all.clone());
                let order = Arc::clone(&order);
                tokio::spawn(async move {
                    let _turn = turn.await;
                    order.lock().unwrap().push(module_id);
                    tokio::task::yield_now().await;
                })
            });
            tokio::task::yield_now().await;
            assert!(order.lock().unwrap().is_empty());
            drop(first);
            for lookup in waiting {
                lookup.await.unwrap();
            }
        });

        assert_eq!(*order.lock().unwrap(), ["b", "c", "a", "b", "a", "a"]);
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
