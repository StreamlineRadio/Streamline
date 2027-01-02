//! The decks of the active layout: one for every Deck window in it. They follow the layout, so a
//! window that comes gets a new, empty deck, and the deck of a window that leaves stops.
//!
//! A deck goes along to another layout, with its song and all else that is in it, when that has the same
//! deck: a Deck window with the same title, which is its letter unless the user gave it a name. Of two
//! with one title, the first is the same deck as the first there.

use std::io;
use std::mem;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use streamline_audio::playhead::DECK_INTERFACE;
use streamline_broadcast::audio::{AudioEngine, EnginePlayer};
use streamline_core::layouts::{DECK_MODULE_ID, Layouts, ModuleInstance, deck_letter};
use streamline_core::{autoconnect, routing};
use streamline_media::{Deck, DeckOutput};
use tokio::runtime::Handle;

use crate::connections::ConnectionMessages;
use crate::deck::{self, DeckControl, DeckError, DeckShared, DeckSongs, LoadRequest};

/// How long the songs of a layout fade out when another one takes over.
pub const LAYOUT_FADE: Duration = Duration::from_secs(1);

/// The letters from A to Z.
const ALPHABET: usize = 26;

type NewDeck = Box<dyn Fn() -> io::Result<(Deck, DeckOutput)> + Send + Sync>;

pub struct Decks {
    shared: Arc<DeckShared>,
    audio_engine: Arc<AudioEngine>,
    layouts: Layouts,
    runtime: Handle,
    new_deck: NewDeck,
    messages: Option<ConnectionMessages>,
    /// Held for all of `follow` and `stop`, so they run one at a time.
    following: Mutex<Following>,
    /// The decks in the engine, in the order the Library picks from.
    open: Mutex<Vec<OpenDeck>>,
}

struct Following {
    /// True once the app quits.
    stopped: bool,
    /// The user turned the Deck off, so its windows are away.
    turned_off: bool,
    /// The layout that the decks follow.
    layout_id: Option<String>,
    /// `LAYOUT_FADE`, except in a test that ends the fade itself.
    layout_fade: Duration,
    /// The ids of the Deck windows whose deck couldn't start. The store says so.
    not_started: Vec<String>,
}

struct OpenDeck {
    window: DeckWindow,
    control: Arc<DeckControl>,
    player: EnginePlayer,
}

/// A Deck window of a layout: its id and its title.
#[derive(Clone)]
struct DeckWindow {
    id: String,
    title: String,
    /// How many Deck windows before it in the layout have the same title.
    namesakes: usize,
}

impl DeckWindow {
    fn is_same_deck(&self, other: &DeckWindow) -> bool {
        (&self.title, self.namesakes) == (&other.title, other.namesakes)
    }
}

impl Decks {
    /// `new_deck` starts the thread of a deck. There is no deck until `follow` runs.
    pub fn new(
        shared: Arc<DeckShared>,
        audio_engine: Arc<AudioEngine>,
        layouts: Layouts,
        runtime: Handle,
        new_deck: impl Fn() -> io::Result<(Deck, DeckOutput)> + Send + Sync + 'static,
    ) -> Self {
        routing::register_interface(&shared.store);
        Self {
            shared,
            audio_engine,
            layouts,
            runtime,
            new_deck: Box::new(new_deck),
            messages: None,
            following: Mutex::new(Following {
                stopped: false,
                turned_off: false,
                layout_id: None,
                layout_fade: LAYOUT_FADE,
                not_started: Vec::new(),
            }),
            open: Mutex::new(Vec::new()),
        }
    }

    /// Has the connections that move on air told by these.
    pub fn with_messages(self, messages: ConnectionMessages) -> Self {
        Self {
            messages: Some(messages),
            ..self
        }
    }

    /// The deck of the Deck window with this id.
    pub fn deck(&self, deck_id: &str) -> Result<Arc<DeckControl>, DeckError> {
        lock(&self.open)
            .iter()
            .find(|deck| deck.window.id == deck_id)
            .map(|deck| Arc::clone(&deck.control))
            .ok_or(DeckError::NoDeck)
    }

    /// Takes a place for a library song in the first empty deck, else in the first one that isn't
    /// playing. The letters come first, A to Z and then AA, then the other titles in the order of
    /// the layout. A deck that fades out is playing. The next call sees the place taken, so two
    /// quick loads fill two empty decks.
    pub fn ask_for_library(&self) -> Result<LoadRequest, DeckError> {
        let open = lock(&self.open);
        if open.is_empty() {
            return Err(DeckError::NoDeck);
        }
        let picked = open
            .iter()
            .find(|deck| deck.control.is_empty())
            .or_else(|| open.iter().find(|deck| !deck.control.is_playing()))
            .ok_or(DeckError::Playing)?;
        picked.control.ask(false)
    }

    /// The songs that are in the decks or on their way into one.
    pub fn songs(&self) -> DeckSongs {
        let mut songs = DeckSongs::default();
        for deck in lock(&self.open).iter() {
            let in_deck = deck.control.songs();
            songs.song_ids.extend(in_deck.song_ids);
            songs.paths.extend(in_deck.paths);
        }
        songs
    }

    /// Gives every Deck window of the active layout a deck, connected as the routing of the layout
    /// says: the decks of the windows that stay play on, a window that comes gets a new, empty one,
    /// and the deck of one that left stops with a ramp of 5 ms, so it doesn't click. When another
    /// layout took over, the decks that it has too go along and play on. Before that, what plays in the
    /// others fades out, over `LAYOUT_FADE`, in the wiring that it is in.
    /// Blocks for a block or two, longer for that fade and when the engine stalls or a device opens,
    /// so it runs off the async threads. A deck that can't start says so in its window, and gets
    /// another try at the next change of the layout. The store has the routing from then on.
    pub fn follow(&self) {
        let mut following = lock(&self.following);
        if following.stopped {
            return;
        }
        let active = self.layouts.active_with_ports();
        if let Some(messages) = &self.messages {
            messages.follow(active.as_ref());
        }
        let (layout, ports) = active.unzip();
        let layout_id = layout.as_ref().map(|layout| layout.id.clone());
        let left_layout = mem::replace(&mut following.layout_id, layout_id.clone());
        let waiting = autoconnect::waiting(&ports.unwrap_or_default());
        // What is connected to a Deck that is off stays, and is silent.
        let routing = layout
            .as_ref()
            .map(|layout| layout.routing.clone())
            .unwrap_or_default();
        let is_same_layout = left_layout == layout_id;
        let layout = layout.filter(|_| !following.turned_off);
        let windows = layout.map(|layout| deck_windows(&layout.instances));
        let windows = windows.unwrap_or_default();
        following.not_started.retain(|window_id| {
            let stays = windows.iter().any(|window| window.id == *window_id);
            if !stays {
                self.shared.store.remove(window_id, DECK_INTERFACE);
            }
            stays
        });
        let window_of = |deck: &OpenDeck| {
            windows.iter().find(|window| match is_same_layout {
                true => window.id == deck.window.id,
                false => window.is_same_deck(&deck.window),
            })
        };
        // New commands for a deck that leaves find no deck from here on.
        let leaving: Vec<OpenDeck> = {
            let mut open = lock(&self.open);
            let (staying, leaving) = mem::take(&mut *open)
                .into_iter()
                .partition(|deck| window_of(deck).is_some());
            *open = staying;
            leaving
        };
        if !is_same_layout {
            let players: Vec<EnginePlayer> =
                leaving.iter().map(|deck| deck.player.clone()).collect();
            self.audio_engine.fade_out(&players, following.layout_fade);
        }
        let elsewhere = self.windows_elsewhere(layout_id.as_deref());
        let mut left_windows = Vec::new();
        let missing: Vec<&DeckWindow> = {
            let mut open = lock(&self.open);
            for deck in open.iter_mut() {
                let window = window_of(deck).expect("only the decks with a window stayed");
                if window.title != deck.window.title {
                    deck.control.set_title(&window.title);
                }
                if window.id != deck.window.id {
                    deck.control.go_to(&window.id);
                    left_windows.push(deck.window.id.clone());
                }
                deck.go_to(window, &elsewhere);
            }
            sort_for_library(&mut open, &windows);
            let is_open = |window: &&DeckWindow| open.iter().any(|it| it.window.id == window.id);
            windows.iter().filter(|window| !is_open(window)).collect()
        };
        let mut added = Vec::new();
        for window in missing {
            following.not_started.retain(|id| *id != window.id);
            match self.open_deck(window) {
                Ok(mut deck) => {
                    deck.go_to(window, &elsewhere);
                    added.push(deck);
                }
                Err(err) => {
                    tracing::error!(?err, deck = window.title, "the deck did not start");
                    deck::publish_start_failed(&self.shared.store, &window.id);
                    following.not_started.push(window.id.clone());
                }
            }
        }
        let mut players: Vec<EnginePlayer> = lock(&self.open)
            .iter()
            .map(|deck| deck.player.clone())
            .collect();
        players.extend(added.iter().map(|deck| deck.player.clone()));
        match is_same_layout {
            true => self.audio_engine.set_players(players, &routing),
            false => self.audio_engine.open_layout(players, &routing),
        }
        routing.publish(&waiting, &self.shared.store);
        for deck in &added {
            deck.control.start(&self.runtime, deck.player.meter());
        }
        {
            let mut open = lock(&self.open);
            open.extend(added);
            sort_for_library(&mut open, &windows);
        }
        for window_id in &left_windows {
            deck::remove_state(&self.shared.store, window_id);
        }
        for deck in leaving {
            deck.control.remove();
        }
    }

    /// The Deck windows of the layouts that aren't open.
    fn windows_elsewhere(&self, open_layout: Option<&str>) -> Vec<DeckWindow> {
        let stored = self.layouts.windows_of(DECK_MODULE_ID);
        let stored = stored.inspect_err(|err| tracing::warn!(%err, "can't read the other decks"));
        let stored = stored.unwrap_or_default();
        let layouts = stored.chunk_by(|(one, _), (other, _)| one == other);
        let elsewhere = layouts.filter(|windows| open_layout != Some(windows[0].0.as_str()));
        elsewhere
            .flat_map(|windows| deck_windows(windows.iter().map(|(_, window)| window)))
            .collect()
    }

    /// Runs `switch`, in which another layout takes over and the decks follow it. An encoder that starts
    /// meanwhile, with a deck of the new layout as its input, isn't told that the deck isn't there.
    pub fn while_switching<T>(&self, switch: impl FnOnce() -> T) -> T {
        self.audio_engine.while_inputs_come(switch)
    }

    /// While the Deck is off there are no decks: those there are stop as when their windows leave,
    /// and the windows get new ones when it is on again. It blocks like `follow`.
    pub fn set_enabled(&self, enabled: bool) {
        lock(&self.following).turned_off = !enabled;
        self.follow();
    }

    /// Whether a song plays on any deck.
    pub fn is_playing(&self) -> bool {
        lock(&self.open)
            .iter()
            .any(|deck| deck.control.is_playing())
    }

    /// Whether a song plays that fades out when a layout with these windows takes over, as that doesn't
    /// have its deck.
    pub fn would_stop(&self, windows: &[ModuleInstance]) -> bool {
        let there = deck_windows(windows);
        let goes_along = |deck: &OpenDeck| there.iter().any(|it| it.is_same_deck(&deck.window));
        lock(&self.open)
            .iter()
            .any(|deck| deck.control.is_playing() && !goes_along(deck))
    }

    /// Stops every deck, at quit. No deck starts after it.
    pub fn stop(&self) {
        let mut following = lock(&self.following);
        following.stopped = true;
        for deck in mem::take(&mut *lock(&self.open)) {
            deck.control.stop();
        }
    }

    fn open_deck(&self, window: &DeckWindow) -> io::Result<OpenDeck> {
        let media_deck = (self.new_deck)()?;
        let control = Arc::new(DeckControl::new(
            Arc::clone(&self.shared),
            &window.id,
            &window.title,
            media_deck,
        ));
        let player = self.audio_engine.new_player(&window.id, control.player());
        Ok(OpenDeck {
            window: window.clone(),
            control,
            player,
        })
    }
}

impl OpenDeck {
    /// The engine has it in this window from its next change on. An encoder whose input is the same deck
    /// in another layout, of these windows, finds it there.
    fn go_to(&mut self, window: &DeckWindow, elsewhere: &[DeckWindow]) {
        let same = elsewhere.iter().filter(|other| other.is_same_deck(window));
        let other_windows = same.map(|other| other.id.clone()).collect();
        self.player.go_to(&window.id, other_windows);
        self.window = window.clone();
    }
}

/// The Deck windows among the windows of a layout.
fn deck_windows<'a>(instances: impl IntoIterator<Item = &'a ModuleInstance>) -> Vec<DeckWindow> {
    let mut windows: Vec<DeckWindow> = Vec::new();
    for deck in instances {
        if deck.module_id == DECK_MODULE_ID {
            let namesakes = windows.iter().filter(|other| other.title == deck.title);
            windows.push(DeckWindow {
                id: deck.id.clone(),
                title: deck.title.clone(),
                namesakes: namesakes.count(),
            });
        }
    }
    windows
}

/// The letters first, in the order A to Z, then AA. The other titles after them, in the order of
/// `windows`, which is that of the layout. A layout never gives out a letter past the number of its
/// Deck windows, so FX is a name like any other unless there are that many. One up to Z always
/// counts: the deck keeps it when others leave.
fn sort_for_library(decks: &mut [OpenDeck], windows: &[DeckWindow]) {
    let letters: Vec<String> = (1..=windows.len().max(ALPHABET)).map(deck_letter).collect();
    decks.sort_by_cached_key(|deck| {
        let letter_order = letters
            .iter()
            .position(|letter| *letter == deck.window.title);
        let layout_order = windows
            .iter()
            .position(|window| window.id == deck.window.id);
        (letter_order.unwrap_or(letters.len()), layout_order)
    });
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::thread;
    use std::time::Instant;

    use serde::Serialize;
    use serde::de::DeserializeOwned;
    use serde_json::{Map, Value, json};
    use streamline_audio::{Block, SILENCE};
    use streamline_broadcast::audio::RunningEngine;
    use streamline_broadcast::now_playing;
    #[cfg(debug_assertions)]
    use streamline_broadcast::test_devices::TestDevices;
    use streamline_broadcast::test_host::null_engine;
    use streamline_core::layouts::{LIBRARY_MODULE_ID, Layout, LayoutError, SAVE_DEBOUNCE};
    use streamline_core::lifecycle::Lifecycle;
    use streamline_core::onair::OnAir;
    use streamline_core::routing::{Endpoint, NodeId, OUT, Routing};
    use streamline_core::store::{QUEUE_CAPACITY, Store, StoreMessage, Subscription};
    use streamline_core::toasts::{self, Toasts};
    use streamline_db::Writer;
    use streamline_media::{Clock, ReadGate};
    use tokio::sync::oneshot::{self, error::RecvError};

    use super::*;
    use crate::deck::tests::{add_song, fixture, long_song};

    const WAIT: Duration = Duration::from_secs(10);

    /// Reads what the app sends into the type that the SDK has for it. A field that only one of the
    /// two has fails the test.
    pub(crate) fn read_with_the_sdk<T: Serialize + DeserializeOwned>(sent: Value) -> T {
        let read = serde_json::from_value(sent.clone()).unwrap();
        assert_eq!(serde_json::to_value(&read).unwrap(), sent);
        read
    }

    /// Decks in an engine on the null backend, which plays in real time without a device, and the
    /// layouts they follow.
    pub(crate) struct Rig {
        directory: tempfile::TempDir,
        database: PathBuf,
        pub(crate) runtime: tokio::runtime::Runtime,
        pub(crate) store: Arc<Store>,
        pub(crate) on_air: Arc<OnAir>,
        pub(crate) layouts: Layouts,
        pub(crate) engine: RunningEngine,
        pub(crate) decks: Arc<Decks>,
        subscription: Subscription,
    }

    impl Rig {
        pub(crate) fn new() -> Self {
            let read_gate = Arc::new(ReadGate::new());
            Self::with_new_deck(move || Deck::new(Arc::clone(&read_gate)))
        }

        fn with_new_deck(
            new_deck: impl Fn() -> io::Result<(Deck, DeckOutput)> + Send + Sync + 'static,
        ) -> Self {
            Self::with_engine(null_engine, new_deck)
        }

        /// The Local Outputs of its engine play on these devices.
        #[cfg(debug_assertions)]
        pub(crate) fn on(devices: &TestDevices) -> Self {
            let read_gate = Arc::new(ReadGate::new());
            Self::with_engine(
                |store, toasts| devices.engine(store, toasts),
                move || Deck::new(Arc::clone(&read_gate)),
            )
        }

        fn with_engine(
            start_engine: impl FnOnce(&Arc<Store>, &Arc<Toasts>) -> RunningEngine,
            new_deck: impl Fn() -> io::Result<(Deck, DeckOutput)> + Send + Sync + 'static,
        ) -> Self {
            let directory = tempfile::tempdir().unwrap();
            let database = directory.path().join("streamline.db");
            let writer = Arc::new(Writer::spawn(streamline_db::open(&database).unwrap()));
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_time()
                .build()
                .unwrap();
            Self::open(
                directory,
                (database, writer),
                runtime,
                start_engine,
                new_deck,
            )
        }

        /// Decks on the database of another app. Nothing drives their runtime, so they never look
        /// at how a load went, and a song stays on its way into its deck.
        pub(crate) fn that_keeps_loading(database: &Path, writer: Arc<Writer>) -> Self {
            let read_gate = Arc::new(ReadGate::new());
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
                .unwrap();
            Self::open(
                tempfile::tempdir().unwrap(),
                (database.to_path_buf(), writer),
                runtime,
                null_engine,
                move || Deck::new(Arc::clone(&read_gate)),
            )
        }

        fn open(
            directory: tempfile::TempDir,
            (database, writer): (PathBuf, Arc<Writer>),
            runtime: tokio::runtime::Runtime,
            start_engine: impl FnOnce(&Arc<Store>, &Arc<Toasts>) -> RunningEngine,
            new_deck: impl Fn() -> io::Result<(Deck, DeckOutput)> + Send + Sync + 'static,
        ) -> Self {
            let store = Arc::new(Store::new(1));
            let toasts = Arc::new(Toasts::new(Arc::clone(&store)));
            let layouts = Layouts::open(
                writer,
                streamline_db::open(&database).unwrap(),
                runtime.handle().clone(),
                SAVE_DEBOUNCE,
            )
            .unwrap();
            let engine = start_engine(&store, &toasts);
            let on_air = Arc::new(OnAir::new(Arc::clone(&store)));
            let messages = ConnectionMessages::new(
                Arc::clone(&on_air),
                Arc::clone(&toasts),
                "en",
                |_| None,
                {
                    let outputs = Arc::clone(engine.outputs());
                    move |window_id| outputs.device_of(window_id)
                },
                runtime.handle().clone(),
            );
            let shared = Arc::new(DeckShared {
                store: Arc::clone(&store),
                toasts,
                library: Mutex::new(streamline_db::open(&database).unwrap()),
                cache_dir: directory.path().join("cache"),
            });
            let decks = Decks::new(
                shared,
                Arc::clone(&engine),
                layouts.clone(),
                runtime.handle().clone(),
                new_deck,
            );
            let decks = Arc::new(decks.with_messages(messages));
            let subscription = store.subscribe(QUEUE_CAPACITY);
            Self {
                directory,
                database,
                runtime,
                store,
                on_air,
                layouts,
                engine,
                decks,
                subscription,
            }
        }

        /// Saves the active layout with these Deck windows, as ids and titles, and a Library, and
        /// lets the decks follow, as `layout_save` does.
        pub(crate) fn save(&self, deck_windows: &[(&str, &str)]) -> Result<(), LayoutError> {
            let saved = self.layouts.save(layout("main", deck_windows));
            self.decks.follow();
            saved
        }

        /// From here on what plays when another layout takes over fades out until it is paused.
        pub(crate) fn hold_layout_fades(&self) {
            lock(&self.decks.following).layout_fade = Duration::from_secs(3_600);
        }

        pub(crate) fn state(&self, instance: &str) -> Map<String, Value> {
            let subscription = self.store.subscribe(1);
            let entries = match self.runtime.block_on(subscription.messages()).remove(0) {
                StoreMessage::Snapshot { entries, .. } => entries,
                other => panic!("expected a snapshot, got {other:?}"),
            };
            entries
                .into_iter()
                .find(|entry| entry.instance == instance && entry.interface == DECK_INTERFACE)
                .map(|entry| entry.state)
                .unwrap_or_default()
        }

        fn open_toasts(&self) -> Value {
            let subscription = self.store.subscribe(1);
            match self.runtime.block_on(subscription.messages()).remove(0) {
                StoreMessage::Snapshot { entries, .. } => entries
                    .into_iter()
                    .find(|entry| entry.interface == toasts::INTERFACE)
                    .map(|entry| entry.state["open"].clone())
                    .unwrap_or(json!([])),
                other => panic!("expected a snapshot, got {other:?}"),
            }
        }

        pub(crate) fn wait_for(
            &self,
            instance: &str,
            what: &str,
            condition: impl Fn(&Map<String, Value>) -> bool,
        ) -> Map<String, Value> {
            let deadline = Instant::now() + WAIT;
            loop {
                let state = self.state(instance);
                if condition(&state) {
                    return state;
                }
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for {what} on {instance}: {state:?}"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        pub(crate) fn wait_until_loaded(&self, instance: &str, title: &str) -> Map<String, Value> {
            self.wait_for(instance, title, |state| {
                state["isReady"] == true && state["currentSong"]["title"] == title
            })
        }

        fn position(&self, instance: &str) -> f64 {
            self.state(instance)["position"].as_f64().unwrap()
        }

        pub(crate) fn drop_file(
            &self,
            instance: &str,
            path: &Path,
            play_now: bool,
        ) -> Result<(), DeckError> {
            self.decks.deck(instance)?.ask(play_now)?.load_file(path)
        }

        pub(crate) fn load_from_library(&self, song_id: &str) -> Result<(), DeckError> {
            self.decks.ask_for_library()?.load_song(song_id)
        }

        pub(crate) fn add_song(&self, path: &Path, title: &str) -> String {
            add_song(&self.database, path, title)
        }

        /// No song is looked up while this is held.
        pub(crate) fn hold_the_library(&self) -> MutexGuard<'_, streamline_db::Connection> {
            lock(&self.decks.shared.library)
        }

        /// A song of 30 s named `name`, in the library.
        pub(crate) fn long_library_song(&self, name: &str) -> String {
            self.add_song(&long_song(self.directory.path(), name), name)
        }

        /// Loads a song of 30 s named `name` into the deck and plays it.
        pub(crate) fn play_long_song(&self, instance: &str, name: &str) {
            self.drop_file(instance, &long_song(self.directory.path(), name), false)
                .unwrap();
            self.wait_until_loaded(instance, name);
            self.decks.deck(instance).unwrap().play();
            self.wait_for(instance, "play", |state| {
                state["isPlaying"] == true && state["position"].as_f64() > Some(0.05)
            });
        }

        /// A counter of the engine, by its name in `AudioEngine::stats`.
        #[cfg(debug_assertions)]
        pub(crate) fn engine_count(&self, name: &str) -> u64 {
            self.engine.stats()[name].as_u64().unwrap()
        }

        /// The events the store sent within `window`, each with the instance it came from.
        fn events_within(&self, window: Duration) -> Vec<(String, String, Value)> {
            let mut events = Vec::new();
            let deadline = Instant::now() + window;
            while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
                let Ok(messages) = self.runtime.block_on(async {
                    tokio::time::timeout(remaining, self.subscription.messages()).await
                }) else {
                    break;
                };
                for message in messages {
                    if let StoreMessage::Event {
                        instance,
                        event,
                        payload,
                        ..
                    } = message
                    {
                        events.push((instance, event, payload));
                    }
                }
            }
            events
        }

        /// The payload of the next `name` event, with the instance it came from.
        fn wait_for_event(&self, name: &str) -> (String, Value) {
            let deadline = Instant::now() + WAIT;
            loop {
                let remaining = deadline.saturating_duration_since(Instant::now());
                let messages = self
                    .runtime
                    .block_on(async {
                        tokio::time::timeout(remaining, self.subscription.messages()).await
                    })
                    .unwrap_or_else(|_| panic!("no {name} event"));
                for message in messages {
                    if let StoreMessage::Event {
                        instance,
                        event,
                        payload,
                        ..
                    } = message
                        && event == name
                    {
                        return (instance, payload);
                    }
                }
            }
        }
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            self.decks.stop();
            self.engine.stop();
        }
    }

    /// An active layout with these Deck windows, as ids and titles, and a Library.
    pub(crate) fn layout(id: &str, deck_windows: &[(&str, &str)]) -> Layout {
        let window =
            |(z_index, (id, module_id, title)): (i32, (&str, &str, &str))| ModuleInstance {
                id: id.to_owned(),
                module_id: module_id.to_owned(),
                title: title.to_owned(),
                x: 0.0,
                y: 0.0,
                width: 400.0,
                height: 200.0,
                z_index,
                minimized: false,
                settings_json: "{}".to_owned(),
            };
        let library_id = format!("{id}-library");
        let windows = deck_windows
            .iter()
            .map(|(id, title)| (*id, DECK_MODULE_ID, *title))
            .chain([(library_id.as_str(), LIBRARY_MODULE_ID, "")]);
        Layout {
            id: id.to_owned(),
            name: id.to_owned(),
            is_active: true,
            created_at: 1,
            updated_at: 1,
            instances: (1..).zip(windows).map(window).collect(),
            routing: Routing::default(),
        }
    }

    #[test]
    fn every_deck_window_gets_a_deck_of_its_own_with_a_meter_of_its_own() {
        let rig = Rig::new();

        rig.save(&[("deck-a", "A"), ("deck-b", "B")]).unwrap();

        let a = rig.wait_for("deck-a", "the deck", |state| !state.is_empty());
        let b = rig.wait_for("deck-b", "the deck", |state| !state.is_empty());
        assert_eq!(a["currentSong"], Value::Null);
        assert_eq!(a["volume"], 1.0);
        assert!(a["meter"].as_str().unwrap().starts_with("node-"), "{a:?}");
        assert_ne!(a["meter"], b["meter"]);
        assert!(rig.state("main-library").is_empty());
    }

    #[test]
    fn two_decks_play_two_songs_at_once_and_what_one_does_leaves_the_other_alone() {
        let rig = Rig::new();
        rig.save(&[("deck-a", "A"), ("deck-b", "B")]).unwrap();
        rig.play_long_song("deck-a", "first");
        rig.play_long_song("deck-b", "second");
        let a = rig.decks.deck("deck-a").unwrap();
        let playing_on = |seconds: f64| {
            let b = rig.wait_for("deck-b", "B to play on", |state| {
                state["position"].as_f64() > Some(seconds)
            });
            assert_eq!(b["isPlaying"], true);
            assert_eq!(b["currentSong"]["title"], "second");
            assert_eq!(b["volume"], 1.0);
        };
        playing_on(0.05);
        assert_eq!(rig.state("deck-a")["isPlaying"], true);

        a.pause();
        rig.wait_for("deck-a", "the pause", |state| state["isPlaying"] == false);
        playing_on(rig.position("deck-b") + 0.05);
        a.seek(Duration::from_secs(20));
        rig.wait_for("deck-a", "the seek", |state| state["position"] == 20.0);
        a.set_volume(0.5);
        rig.wait_for("deck-a", "the volume", |state| state["volume"] == 0.5);
        let b_before = rig.position("deck-b");
        playing_on(b_before + 0.05);
        assert!(rig.position("deck-b") < 20.0);
        a.play();
        a.fade_out(Duration::from_millis(50));

        rig.wait_for("deck-a", "the fade", |state| {
            state["currentSong"] == Value::Null
        });
        playing_on(rig.position("deck-b") + 0.05);
    }

    #[test]
    fn listeners_see_the_song_of_the_deck_that_started_last() {
        let rig = Rig::new();
        let titles = now_playing::follow(
            &Lifecycle::new(),
            &rig.store,
            rig.layouts.clone(),
            rig.runtime.handle(),
        );
        let shows = |song: &str| {
            let deadline = Instant::now() + WAIT;
            while titles.borrow().line() != song {
                let shown = titles.borrow().line();
                assert!(Instant::now() < deadline, "{shown:?} instead of {song:?}");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        rig.save(&[("deck-a", "A"), ("deck-b", "B")]).unwrap();
        let song = rig.long_library_song("From The Library");
        let a = rig.decks.deck("deck-a").unwrap();
        a.ask(true).unwrap().load_song(&song).unwrap();
        shows("The Artist - From The Library");

        rig.play_long_song("deck-b", "no tags");
        shows("no tags");

        a.pause();
        rig.decks.deck("deck-b").unwrap().stop_song();
        shows("");

        // Longer than the song, so its title is there for as long as this takes to see it.
        a.fade_out(Duration::from_secs(60));
        shows("The Artist - From The Library");
        a.eject();
        shows("");
    }

    #[test]
    fn the_same_file_plays_on_two_decks() {
        let rig = Rig::new();
        rig.save(&[("deck-a", "A"), ("deck-b", "B")]).unwrap();
        let song = long_song(rig.directory.path(), "both");

        rig.drop_file("deck-a", &song, false).unwrap();
        rig.drop_file("deck-b", &song, false).unwrap();

        rig.wait_until_loaded("deck-a", "both");
        rig.wait_until_loaded("deck-b", "both");
    }

    #[test]
    fn a_failed_load_says_so_on_its_own_deck_only() {
        let rig = Rig::new();
        rig.save(&[("deck-a", "A"), ("deck-b", "B")]).unwrap();
        rig.wait_for("deck-b", "the deck", |state| !state.is_empty());

        rig.drop_file("deck-a", &fixture("bad/empty.mp3"), false)
            .unwrap();

        let (instance, payload) = rig.wait_for_event("loadFailed");
        assert_eq!(instance, "deck-a");
        assert_eq!(payload["file"], "empty.mp3");
        assert_eq!(payload["byModule"], false);
        let later = rig.events_within(Duration::from_millis(100));
        assert!(later.is_empty(), "{later:?}");
    }

    #[test]
    fn a_layout_without_deck_windows_has_no_deck() {
        let rig = Rig::new();

        rig.save(&[]).unwrap();

        assert_eq!(rig.decks.deck("deck-a").err(), Some(DeckError::NoDeck));
        assert_eq!(rig.load_from_library("song").err(), Some(DeckError::NoDeck));
        assert!(rig.engine.add_master_tap(0).is_ok());
    }

    #[test]
    fn a_layout_save_keeps_the_decks_that_stay_removes_the_others_and_starts_new_ones_empty() {
        let rig = Rig::new();
        rig.save(&[("deck-a", "A"), ("deck-b", "B")]).unwrap();
        rig.play_long_song("deck-a", "stays");
        rig.drop_file("deck-b", &fixture("wav.wav"), false).unwrap();
        rig.wait_until_loaded("deck-b", "wav");
        let before = rig.state("deck-a");

        rig.save(&[("deck-a", "A"), ("deck-c", "C")]).unwrap();

        let position = rig.position("deck-a");
        let after = rig.wait_for("deck-a", "A to play on", |state| {
            state["position"].as_f64() > Some(position + 0.05)
        });
        assert_eq!(after["loadId"], before["loadId"]);
        assert_eq!(after["meter"], before["meter"]);
        assert_eq!(after["isPlaying"], true);
        assert!(rig.state("deck-b").is_empty());
        assert_eq!(rig.decks.deck("deck-b").err(), Some(DeckError::NoDeck));
        let new_deck = rig.wait_for("deck-c", "the new deck", |state| !state.is_empty());
        assert_eq!(new_deck["currentSong"], Value::Null);
        assert_eq!(new_deck["volume"], 1.0);
    }

    #[test]
    fn a_deck_whose_window_gets_another_title_plays_on_and_takes_its_new_place_for_the_library() {
        let rig = Rig::new();
        rig.save(&[("deck-a", "A"), ("deck-b", "B"), ("deck-c", "C")])
            .unwrap();
        rig.play_long_song("deck-a", "stays");
        let before = rig.state("deck-a");
        let song = rig.add_song(&fixture("wav.wav"), "Song");

        rig.save(&[("deck-a", "Studio"), ("deck-b", "Jingles"), ("deck-c", "C")])
            .unwrap();
        rig.load_from_library(&song).unwrap();

        rig.wait_until_loaded("deck-c", "Song");
        assert_eq!(rig.state("deck-b")["currentSong"], Value::Null);
        let position = rig.position("deck-a");
        let after = rig.wait_for("deck-a", "A to play on", |state| {
            state["position"].as_f64() > Some(position + 0.05)
        });
        assert_eq!(after["loadId"], before["loadId"]);
        assert_eq!(after["meter"], before["meter"]);
    }

    #[test]
    fn a_deck_that_plays_goes_where_the_layout_connects_it() {
        let rig = Rig::new();
        rig.save(&[("deck-a", "A")]).unwrap();
        let song = long_song(rig.directory.path(), "loud");
        let mut wav = std::fs::read(&song).unwrap();
        wav[44..].fill(0x10);
        std::fs::write(&song, wav).unwrap();
        rig.drop_file("deck-a", &song, true).unwrap();
        let mut encoder = rig.engine.add_master_tap(1).unwrap();
        let mut wait_for_the_master = |what: &str, is_there: fn(&Block) -> bool| {
            let deadline = Instant::now() + WAIT;
            while !encoder.pop().as_ref().is_some_and(is_there) {
                assert!(Instant::now() < deadline, "{what} never comes");
                thread::sleep(Duration::from_millis(1));
            }
        };
        wait_for_the_master("sound", |block| *block != SILENCE);

        let mut nowhere = layout("main", &[("deck-a", "A")]);
        let deck = NodeId::Module("deck-a".to_owned());
        nowhere.routing.manual_ports = vec![Endpoint::new(deck, OUT)];
        rig.layouts.save(nowhere).unwrap();
        rig.decks.follow();
        wait_for_the_master("silence", |block| *block == SILENCE);
        assert_eq!(rig.state("deck-a")["isPlaying"], true);

        rig.save(&[("deck-a", "A")]).unwrap();
        wait_for_the_master("sound", |block| *block != SILENCE);
    }

    /// A song of 30 s at one level, in the deck of this window and playing.
    fn play_loud(rig: &Rig, instance: &str) {
        let song = long_song(rig.directory.path(), "loud");
        let mut wav = std::fs::read(&song).unwrap();
        wav[44..].fill(0x10);
        std::fs::write(&song, wav).unwrap();
        rig.drop_file(instance, &song, true).unwrap();
        rig.wait_for(instance, "play", |state| {
            state["isPlaying"] == true && state["position"].as_f64() > Some(0.05)
        });
    }

    #[test]
    fn another_layout_fades_out_what_plays_and_then_its_own_decks_are_there() {
        let rig = Rig::new();
        rig.save(&[("deck-a", "A"), ("deck-b", "B")]).unwrap();
        play_loud(&rig, "deck-a");
        let mut encoder = rig.engine.add_master_tap(1).unwrap();
        rig.layouts
            .save(layout("other", &[("deck-c", "C")]))
            .unwrap();
        let mut heard = Vec::new();

        thread::scope(|scope| {
            let switch = scope.spawn(|| rig.decks.follow());
            while !switch.is_finished() {
                heard.extend(encoder.pop());
                thread::sleep(Duration::from_millis(1));
            }
        });

        while let Some(block) = encoder.pop() {
            heard.push(block);
        }
        assert_eq!(encoder.dropped_blocks(), 0);
        let peak = |block: &Block| block[0].iter().copied().fold(0.0, f32::max);
        // A late block is silence, so the first one doesn't tell.
        let full = heard.iter().map(peak).fold(0.0, f32::max);
        let fading = heard.iter().map(peak).filter(|peak| *peak < full).count();
        let blocks_of_fade = (LAYOUT_FADE.as_secs_f32() * 48_000.0 / 256.0) as usize;
        assert!(fading >= blocks_of_fade - 10, "{fading} blocks");
        assert_eq!(heard.last(), Some(&SILENCE));
        for left in ["deck-a", "deck-b"] {
            assert!(rig.state(left).is_empty());
            assert_eq!(rig.decks.deck(left).err(), Some(DeckError::NoDeck));
        }
        assert_eq!(rig.state("deck-c")["currentSong"], Value::Null);
        rig.play_long_song("deck-c", "next");
    }

    /// Has a layout fade out for longer than `wait_until` waits, so nothing that waits for it passes.
    fn fade_for_too_long(rig: &Rig) {
        lock(&rig.decks.following).layout_fade = 2 * WAIT;
    }

    fn wait_until(what: &str, reached: impl Fn() -> bool) {
        let deadline = Instant::now() + WAIT;
        while !reached() {
            assert!(Instant::now() < deadline, "it never {what}");
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn only_another_layout_has_a_long_fade_and_only_when_something_plays() {
        let rig = Rig::new();
        rig.save(&[("deck-a", "A"), ("deck-b", "B")]).unwrap();
        rig.play_long_song("deck-b", "leaves");
        fade_for_too_long(&rig);

        for (layout_id, deck) in [("main", ("deck-a", "A")), ("other", ("deck-c", "C"))] {
            rig.layouts.save(layout(layout_id, &[deck])).unwrap();
            thread::scope(|scope| {
                let following = scope.spawn(|| rig.decks.follow());
                wait_until("follows without a fade", || following.is_finished());
            });
        }

        assert!(rig.decks.deck("deck-c").is_ok());
    }

    #[test]
    fn a_song_that_fades_out_already_is_over_at_the_end_of_a_switch() {
        let rig = Rig::new();
        rig.save(&[("deck-a", "A")]).unwrap();
        play_loud(&rig, "deck-a");
        let leaving = rig.decks.deck("deck-a").unwrap();
        leaving.fade_out(Duration::from_secs(20));

        rig.layouts.save(layout("other", &[])).unwrap();
        rig.decks.follow();

        assert!(!leaving.is_playing());
        let mut encoder = rig.engine.add_master_tap(1).unwrap();
        rig.wait_for("deck-a", "the end", Map::is_empty);
        thread::sleep(Duration::from_millis(50));
        while let Some(block) = encoder.pop() {
            assert_eq!(block, SILENCE);
        }
    }

    #[test]
    fn a_quit_right_after_a_switch_does_not_wait_for_the_fade() {
        let rig = Rig::new();
        rig.save(&[("deck-a", "A")]).unwrap();
        play_loud(&rig, "deck-a");
        fade_for_too_long(&rig);
        rig.layouts
            .save(layout("other", &[("deck-c", "C")]))
            .unwrap();

        thread::scope(|scope| {
            scope.spawn(|| rig.decks.follow());
            wait_until("switches", || rig.decks.deck("deck-a").is_err());

            let quitting = scope.spawn(|| {
                rig.engine.stop();
                rig.decks.stop();
            });

            wait_until("quits without the fade", || quitting.is_finished());
        });

        assert_eq!(rig.decks.deck("deck-c").err(), Some(DeckError::NoDeck));
    }

    #[test]
    fn a_failed_save_keeps_the_decks_of_the_layout_that_is_active() {
        let rig = Rig::new();
        rig.save(&[("deck-a", "A"), ("deck-b", "B")]).unwrap();
        rig.wait_for("deck-b", "the deck", |state| !state.is_empty());

        let refused = rig.layouts.save(layout("other", &[("deck-a", "A")]));
        rig.decks.follow();

        assert!(refused.is_err());
        assert!(rig.decks.deck("deck-a").is_ok());
        assert!(rig.decks.deck("deck-b").is_ok());
        assert!(!rig.state("deck-b").is_empty());
    }

    #[test]
    fn a_window_that_comes_back_gets_a_new_empty_deck_at_full_volume() {
        let rig = Rig::new();
        rig.save(&[("deck-a", "A")]).unwrap();
        rig.drop_file("deck-a", &fixture("wav.wav"), false).unwrap();
        rig.wait_until_loaded("deck-a", "wav");
        rig.decks.deck("deck-a").unwrap().set_volume(0.5);
        rig.wait_for("deck-a", "the volume", |state| state["volume"] == 0.5);

        rig.save(&[]).unwrap();
        rig.save(&[("deck-a", "A")]).unwrap();

        let state = rig.wait_for("deck-a", "the deck", |state| !state.is_empty());
        assert_eq!(state["currentSong"], Value::Null);
        assert_eq!(state["volume"], 1.0);
    }

    #[test]
    fn a_deck_that_leaves_while_it_plays_stops_and_never_comes_back_in_the_store() {
        let rig = Rig::new();
        rig.save(&[("deck-a", "A"), ("deck-b", "B")]).unwrap();
        rig.play_long_song("deck-b", "leaves");
        let b = rig.decks.deck("deck-b").unwrap();
        let looking_up = b.ask(true).unwrap();

        rig.save(&[("deck-a", "A")]).unwrap();
        b.play();
        b.set_volume(0.5);
        let late_load = looking_up.load_file(&fixture("wav.wav"));

        assert_eq!(late_load, Ok(()));
        assert!(!b.is_playing());
        std::thread::sleep(Duration::from_millis(100));
        assert!(rig.state("deck-b").is_empty(), "{:?}", rig.state("deck-b"));
    }

    #[test]
    fn while_the_deck_is_off_no_window_has_one_and_after_that_they_are_empty() {
        let rig = Rig::new();
        rig.save(&[("deck-a", "A")]).unwrap();
        assert!(!rig.decks.is_playing());
        rig.play_long_song("deck-a", "stops");
        assert!(rig.decks.is_playing());
        let playing = rig.decks.deck("deck-a").unwrap();

        rig.decks.set_enabled(false);

        assert!(!rig.decks.is_playing());
        assert!(!playing.is_playing());
        assert!(rig.state("deck-a").is_empty());
        rig.save(&[("deck-a", "A"), ("deck-b", "B")]).unwrap();
        assert_eq!(rig.decks.deck("deck-b").err(), Some(DeckError::NoDeck));
        assert_eq!(rig.load_from_library("song").err(), Some(DeckError::NoDeck));

        rig.decks.set_enabled(true);

        for instance in ["deck-a", "deck-b"] {
            let state = rig.wait_for(instance, "the deck", |state| !state.is_empty());
            assert_eq!(state["currentSong"], Value::Null);
        }
    }

    #[test]
    fn nothing_starts_after_quit() {
        let rig = Rig::new();
        rig.save(&[("deck-a", "A")]).unwrap();
        rig.wait_for("deck-a", "the deck", |state| !state.is_empty());

        rig.decks.stop();
        rig.save(&[("deck-a", "A"), ("deck-b", "B")]).unwrap();

        assert_eq!(rig.decks.deck("deck-a").err(), Some(DeckError::NoDeck));
        assert_eq!(rig.decks.deck("deck-b").err(), Some(DeckError::NoDeck));
        assert!(rig.state("deck-b").is_empty());
    }

    #[test]
    fn a_deck_whose_thread_does_not_start_leaves_the_others_working() {
        let read_gate = Arc::new(ReadGate::new());
        let starts = AtomicU32::new(0);
        let rig = Rig::with_new_deck(move || match starts.fetch_add(1, Ordering::Relaxed) {
            1 => Err(io::Error::other("no thread")),
            _ => Deck::new(Arc::clone(&read_gate)),
        });

        rig.save(&[("deck-a", "A"), ("deck-b", "B"), ("deck-c", "C")])
            .unwrap();

        assert_eq!(rig.decks.deck("deck-b").err(), Some(DeckError::NoDeck));
        assert_eq!(rig.state("deck-b")["startFailed"], true);
        for instance in ["deck-a", "deck-c"] {
            rig.drop_file(instance, &fixture("wav.wav"), false).unwrap();
            let state = rig.wait_until_loaded(instance, "wav");
            assert_eq!(state["startFailed"], false);
        }
    }

    /// Decks A and B, where the threads with these numbers, counted from 0, don't start.
    fn rig_without_threads(refused: &'static [u32]) -> Rig {
        let read_gate = Arc::new(ReadGate::new());
        let starts = AtomicU32::new(0);
        let rig = Rig::with_new_deck(move || {
            match refused.contains(&starts.fetch_add(1, Ordering::Relaxed)) {
                true => Err(io::Error::other("no thread")),
                false => Deck::new(Arc::clone(&read_gate)),
            }
        });
        rig.save(&[("deck-a", "A"), ("deck-b", "B")]).unwrap();
        rig
    }

    #[test]
    fn a_deck_that_did_not_start_is_tried_again_when_the_layout_changes() {
        let rig = rig_without_threads(&[1, 2]);
        assert_eq!(rig.state("deck-b")["startFailed"], true);

        rig.save(&[("deck-a", "A"), ("deck-b", "Jingles")]).unwrap();
        assert_eq!(rig.state("deck-b")["startFailed"], true);
        rig.save(&[("deck-a", "A"), ("deck-b", "B")]).unwrap();

        rig.drop_file("deck-b", &fixture("wav.wav"), false).unwrap();
        let state = rig.wait_until_loaded("deck-b", "wav");
        assert_eq!(state["startFailed"], false);
    }

    #[test]
    fn a_window_whose_deck_did_not_start_leaves_nothing_in_the_store() {
        let rig = rig_without_threads(&[1]);
        assert_eq!(rig.state("deck-b")["startFailed"], true);

        rig.save(&[("deck-a", "A")]).unwrap();

        assert!(rig.state("deck-b").is_empty(), "{:?}", rig.state("deck-b"));
    }

    /// The layouts here have the same decks, in windows of their own.
    mod songs_that_go_along {
        use super::*;

        /// Every block that the encoder on this tap gets while `switch` runs, and for a while after it.
        /// The only silence in it is that of the blocks that the engine was late for.
        #[cfg(debug_assertions)]
        fn heard_over(rig: &Rig, switch: impl FnOnce() + Send) -> Vec<Block> {
            let late_before = rig.engine_count("lateBlocks");
            let mut encoder = rig.engine.add_master_tap(1).unwrap();
            let mut heard = Vec::new();
            thread::scope(|scope| {
                let switching = scope.spawn(move || {
                    thread::sleep(Duration::from_millis(50));
                    switch();
                    thread::sleep(Duration::from_millis(50));
                });
                while !switching.is_finished() {
                    heard.extend(encoder.pop());
                    thread::sleep(Duration::from_millis(1));
                }
            });
            assert_eq!(encoder.dropped_blocks(), 0);
            rig.engine.remove_tap(1);
            let silent = heard.iter().filter(|block| **block == SILENCE).count();
            let late = rig.engine_count("lateBlocks") - late_before;
            assert!(silent as u64 <= late, "{silent} silent, {late} late");
            heard
        }

        fn switch_to(rig: &Rig, id: &str, deck_windows: &[(&str, &str)]) {
            rig.layouts.save(layout(id, deck_windows)).unwrap();
            rig.decks.follow();
        }

        fn has_no_deck(rig: &Rig, instance: &str) -> bool {
            rig.state(instance).is_empty()
                && rig.decks.deck(instance).err() == Some(DeckError::NoDeck)
        }

        /// A rig that counts the decks that it starts.
        #[cfg(debug_assertions)]
        fn counting_rig() -> (Rig, Arc<AtomicU32>) {
            let read_gate = Arc::new(ReadGate::new());
            let starts = Arc::new(AtomicU32::new(0));
            let counted = Arc::clone(&starts);
            let rig = Rig::with_new_deck(move || {
                counted.fetch_add(1, Ordering::Relaxed);
                Deck::new(Arc::clone(&read_gate))
            });
            (rig, starts)
        }

        #[test]
        #[cfg(debug_assertions)]
        fn a_song_plays_on_in_the_deck_with_the_same_letter() {
            let (rig, starts) = counting_rig();
            rig.save(&[("deck-a", "A"), ("deck-b", "B")]).unwrap();
            play_loud(&rig, "deck-b");
            rig.decks.deck("deck-b").unwrap().set_volume(0.5);
            let before = rig.wait_for("deck-b", "the volume", |state| state["volume"] == 0.5);
            let count = starts.load(Ordering::Relaxed);

            heard_over(&rig, || {
                switch_to(&rig, "evening", &[("evening-b", "B"), ("evening-c", "C")]);
            });

            let after = rig.state("evening-b");
            for field in [
                "currentSong",
                "duration",
                "isPlaying",
                "volume",
                "lastStartedAt",
                "loadId",
                "meter",
            ] {
                assert_eq!(after[field], before[field], "{field}");
            }
            assert!(after["position"].as_f64() > before["position"].as_f64());
            rig.wait_for("evening-b", "it to play on", |state| {
                state["position"].as_f64() > after["position"].as_f64()
            });
            assert!(has_no_deck(&rig, "deck-a") && has_no_deck(&rig, "deck-b"));
            assert_eq!(rig.state("evening-c")["currentSong"], Value::Null);
            // Only the one that wasn't there yet, and no file was read again.
            assert_eq!(starts.load(Ordering::Relaxed), count + 1);
            assert!(rig.events_within(Duration::from_millis(50)).is_empty());
        }

        #[test]
        fn the_first_that_the_webview_gets_of_the_other_deck_has_the_song_and_where_it_is() {
            let rig = Rig::new();
            rig.save(&[("deck-a", "A")]).unwrap();
            rig.play_long_song("deck-a", "plays");
            let webview = rig.store.subscribe(QUEUE_CAPACITY);
            rig.runtime.block_on(webview.messages());

            switch_to(&rig, "evening", &[("evening-a", "A")]);

            let update = rig.runtime.block_on(webview.next(Instant::now()));
            let first = update.messages.iter().find_map(|message| match message {
                StoreMessage::Patch {
                    instance, changes, ..
                } if instance == "evening-a" => Some(changes),
                _ => None,
            });
            let first = first.expect("the deck comes");
            assert_eq!(first["currentSong"]["title"], "plays");
            assert_eq!(first["isPlaying"], true);
            let has_position = |live: &streamline_core::store::LiveValue| {
                live.instance == "evening-a" && live.field == "position"
            };
            assert!(update.live.iter().any(has_position), "{:?}", update.live);
        }

        #[test]
        fn a_song_that_is_paused_goes_along_and_stays_where_it_is() {
            let rig = Rig::new();
            rig.save(&[("deck-a", "A")]).unwrap();
            rig.play_long_song("deck-a", "waits");
            let deck = rig.decks.deck("deck-a").unwrap();
            deck.pause();
            deck.seek(Duration::from_secs(20));
            rig.wait_for("deck-a", "the seek", |state| state["position"] == 20.0);

            switch_to(&rig, "evening", &[("evening-a", "A")]);

            let state = rig.state("evening-a");
            assert_eq!(state["currentSong"]["title"], "waits");
            assert_eq!(
                (&state["isPlaying"], &state["position"]),
                (&json!(false), &json!(20.0))
            );
            assert_eq!(state["level"]["peak"], json!([0.0, 0.0]));
            rig.decks.deck("evening-a").unwrap().play();
            let state = rig.wait_for("evening-a", "play", |state| {
                state["position"].as_f64() > Some(20.0)
            });
            assert!(state["position"].as_f64() < Some(21.0), "{state:?}");
        }

        #[test]
        #[cfg(debug_assertions)]
        fn a_song_goes_along_next_to_one_that_fades_out_and_listens_to_its_window_meanwhile() {
            let rig = Rig::new();
            rig.save(&[("deck-a", "A"), ("deck-b", "B")]).unwrap();
            rig.play_long_song("deck-b", "leaves");
            play_loud(&rig, "deck-a");
            rig.layouts
                .save(layout("evening", &[("evening-a", "A")]))
                .unwrap();

            let heard = heard_over(&rig, || {
                thread::scope(|scope| {
                    scope.spawn(|| rig.decks.follow());
                    wait_until("switches", || rig.decks.deck("deck-b").is_err());
                    rig.decks.deck("deck-a").unwrap().set_volume(0.5);
                });
            });

            let state = rig.state("evening-a");
            assert_eq!(
                (&state["isPlaying"], &state["volume"]),
                (&json!(true), &json!(0.5))
            );
            assert!(has_no_deck(&rig, "deck-a") && has_no_deck(&rig, "deck-b"));
            assert!(heard.len() as f32 > LAYOUT_FADE.as_secs_f32() * 48_000.0 / 256.0);
        }

        #[test]
        fn a_song_is_on_the_right_deck_after_quick_switches_and_back() {
            let rig = Rig::new();
            rig.save(&[("deck-a", "A"), ("deck-b", "B")]).unwrap();
            rig.play_long_song("deck-a", "first");
            rig.play_long_song("deck-b", "second");

            for (id, windows) in [
                ("evening", [("evening-b", "B"), ("evening-a", "A")]),
                ("night", [("night-a", "A"), ("night-b", "B")]),
                ("main", [("deck-a", "A"), ("deck-b", "B")]),
                ("evening", [("evening-b", "B"), ("evening-a", "A")]),
            ] {
                switch_to(&rig, id, &windows);
            }

            for (instance, title) in [("evening-a", "first"), ("evening-b", "second")] {
                let state = rig.state(instance);
                assert_eq!(state["currentSong"]["title"], title);
                assert_eq!(state["isPlaying"], true);
            }
            thread::sleep(Duration::from_millis(50));
            for left in ["deck-a", "deck-b", "night-a", "night-b"] {
                assert!(has_no_deck(&rig, left), "{left}");
            }
            let song = rig.add_song(&fixture("wav.wav"), "Song");
            assert_eq!(rig.load_from_library(&song), Err(DeckError::Playing));
        }

        #[test]
        fn a_song_that_loads_goes_along_and_plays_there() {
            let rig = Rig::new();
            rig.save(&[("deck-a", "A")]).unwrap();
            let song = rig.long_library_song("on its way");
            let request = rig.decks.deck("deck-a").unwrap().ask(true).unwrap();

            switch_to(&rig, "evening", &[("evening-a", "A")]);
            request.load_song(&song).unwrap();

            let state = rig.wait_for("evening-a", "play", |state| state["isPlaying"] == true);
            assert_eq!(state["currentSong"]["title"], "on its way");
        }

        #[test]
        fn a_song_that_fades_out_already_goes_on_with_that() {
            let rig = Rig::new();
            rig.save(&[("deck-a", "A")]).unwrap();
            rig.play_long_song("deck-a", "fades");
            let fade = Duration::from_millis(300);
            rig.decks.deck("deck-a").unwrap().fade_out(fade);

            switch_to(&rig, "evening", &[("evening-a", "A")]);

            assert_eq!(rig.state("evening-a")["isPlaying"], true);
            assert_eq!(rig.wait_for_event("ended").0, "evening-a");
            let state = rig.wait_for("evening-a", "the end", |state| state["isPlaying"] == false);
            assert_eq!(state["currentSong"], Value::Null);
        }

        #[test]
        fn a_deck_with_a_name_of_its_own_is_the_one_with_that_name() {
            let rig = Rig::new();
            rig.save(&[("deck-a", "A"), ("one", "Jingles"), ("two", "Jingles")])
                .unwrap();
            for (instance, name) in [("deck-a", "a"), ("one", "first"), ("two", "second")] {
                rig.drop_file(instance, &long_song(rig.directory.path(), name), false)
                    .unwrap();
                rig.wait_until_loaded(instance, name);
            }
            rig.layouts.rename_instance("deck-a", "B");
            rig.decks.follow();

            switch_to(
                &rig,
                "evening",
                &[
                    ("evening-one", "Jingles"),
                    ("evening-a", "A"),
                    ("evening-b", "B"),
                    ("evening-two", "Jingles"),
                ],
            );

            let titles = ["evening-a", "evening-b", "evening-one", "evening-two"]
                .map(|instance| rig.state(instance)["currentSong"]["title"].clone());
            assert_eq!(
                titles,
                [Value::Null, json!("a"), json!("first"), json!("second")]
            );
        }

        #[test]
        fn nothing_goes_along_while_the_deck_is_off() {
            let rig = Rig::new();
            rig.save(&[("deck-a", "A")]).unwrap();
            rig.play_long_song("deck-a", "stops");
            rig.decks.set_enabled(false);

            switch_to(&rig, "evening", &[("evening-a", "A")]);
            assert!(has_no_deck(&rig, "evening-a"));
            rig.decks.set_enabled(true);

            assert_eq!(rig.state("evening-a")["currentSong"], Value::Null);
        }
    }

    /// The user gave the encoder a deck of `main`. What it hears only changes when another layout opens,
    /// when the user gives it another input, or when its deck closes.
    mod a_running_encoder {
        use streamline_audio::tap::TapReader;
        use streamline_core::routing::{Edge, IN, Origin, TargetKind};

        use super::*;

        struct RunningEncoder {
            tap_id: u64,
            _tap: TapReader,
        }

        impl RunningEncoder {
            fn start(rig: &Rig, tap_id: u64, chosen: &str) -> Self {
                let input = Endpoint::new(NodeId::Module(chosen.to_owned()), OUT);
                let (_tap, _) = rig.engine.add_tap(tap_id, input).unwrap();
                Self { tap_id, _tap }
            }

            /// The Deck window that it hears. `None` for the master.
            fn window(&self, rig: &Rig) -> Option<String> {
                let encoder = NodeId::Module(format!("encoder:{}", self.tap_id));
                let is_heard = |window: &String| {
                    rig.engine.has_connection(&Edge {
                        from: Endpoint::new(NodeId::Module(window.clone()), OUT),
                        to: Endpoint::new(encoder.clone(), IN),
                        origin: Origin::Auto,
                        target_kind: TargetKind::Input,
                    })
                };
                let open = lock(&rig.decks.open);
                open.iter()
                    .map(|deck| deck.window.id.clone())
                    .find(is_heard)
            }

            #[track_caller]
            fn assert_hears(&self, rig: &Rig, window: impl Into<Option<&'static str>>) {
                assert_eq!(self.window(rig).as_deref(), window.into());
            }
        }

        const MASTER: Option<&str> = None;
        const MAIN: &[(&str, &str)] = &[("deck-a", "A"), ("deck-b", "B")];

        /// Opens the layout, or has the open one follow when it is that.
        fn open(rig: &Rig, id: &str, deck_windows: &[(&str, &str)]) {
            rig.layouts.save(layout(id, deck_windows)).unwrap();
            rig.decks.follow();
        }

        fn rename(rig: &Rig, window: &str, title: &str) {
            rig.layouts.rename_instance(window, title).unwrap();
            rig.decks.follow();
        }

        #[test]
        fn stays_on_the_master_when_a_new_deck_gets_the_letter_of_its_deck() {
            let rig = Rig::new();
            open(&rig, "main", MAIN);
            let encoder = RunningEncoder::start(&rig, 1, "deck-b");
            encoder.assert_hears(&rig, "deck-b");
            open(&rig, "evening", &[("evening-a", "A")]);
            encoder.assert_hears(&rig, MASTER);

            let with_b = [("evening-a", "A"), ("evening-b", "B")];
            open(&rig, "evening", &with_b);

            encoder.assert_hears(&rig, MASTER);
            RunningEncoder::start(&rig, 2, "deck-b").assert_hears(&rig, "evening-b");
            open(&rig, "main", MAIN);
            encoder.assert_hears(&rig, "deck-b");
            open(&rig, "evening", &with_b);
            encoder.assert_hears(&rig, "evening-b");
        }

        #[test]
        fn stays_on_its_deck_when_that_gets_another_name() {
            let rig = Rig::new();
            open(&rig, "main", MAIN);
            let encoder = RunningEncoder::start(&rig, 1, "deck-b");
            open(&rig, "evening", &[("evening-b", "B")]);
            encoder.assert_hears(&rig, "evening-b");

            rename(&rig, "evening-b", "Talk");
            encoder.assert_hears(&rig, "evening-b");
            open(
                &rig,
                "evening",
                &[("evening-b", "Talk"), ("evening-new", "B")],
            );
            encoder.assert_hears(&rig, "evening-b");
            // What a save of the encoder does when its input is the same.
            let same = Endpoint::new(NodeId::Module("deck-b".to_owned()), OUT);
            rig.engine.set_tap_input(1, same);

            encoder.assert_hears(&rig, "evening-b");
            RunningEncoder::start(&rig, 2, "deck-b").assert_hears(&rig, "evening-new");
            open(&rig, "main", MAIN);
            encoder.assert_hears(&rig, "deck-b");
            open(&rig, "evening", &[("evening-b", "Talk")]);
            encoder.assert_hears(&rig, MASTER);
        }

        #[test]
        fn stays_on_the_master_when_a_deck_gets_the_name_of_its_deck() {
            let rig = Rig::new();
            open(&rig, "main", MAIN);
            let encoder = RunningEncoder::start(&rig, 1, "deck-b");
            open(&rig, "evening", &[("evening-c", "C")]);

            rename(&rig, "evening-c", "B");

            encoder.assert_hears(&rig, MASTER);
            RunningEncoder::start(&rig, 2, "deck-b").assert_hears(&rig, "evening-c");
            open(&rig, "main", MAIN);
            encoder.assert_hears(&rig, "deck-b");
            open(&rig, "evening", &[("evening-c", "B")]);
            encoder.assert_hears(&rig, "evening-c");
        }

        #[test]
        fn of_two_decks_with_one_name_stays_on_its_own_when_the_first_one_closes() {
            let main = [("one", "Jingles"), ("two", "Jingles")];
            let rig = Rig::new();
            open(&rig, "main", &main);
            let on_first = RunningEncoder::start(&rig, 1, "one");
            let on_second = RunningEncoder::start(&rig, 2, "two");
            let evening = [("evening-one", "Jingles"), ("evening-two", "Jingles")];
            open(&rig, "evening", &evening);
            on_first.assert_hears(&rig, "evening-one");
            on_second.assert_hears(&rig, "evening-two");

            open(&rig, "evening", &evening[1..]);

            on_first.assert_hears(&rig, MASTER);
            on_second.assert_hears(&rig, "evening-two");
            open(&rig, "main", &main);
            on_first.assert_hears(&rig, "one");
            on_second.assert_hears(&rig, "two");
            open(&rig, "evening", &evening[1..]);
            on_first.assert_hears(&rig, "evening-two");
            on_second.assert_hears(&rig, MASTER);
        }

        #[test]
        fn stays_on_its_deck_when_the_windows_get_another_order() {
            let rig = Rig::new();
            open(&rig, "main", &[("one", "Jingles"), ("two", "Jingles")]);
            let encoder = RunningEncoder::start(&rig, 1, "one");
            let mut evening = [("evening-one", "Jingles"), ("evening-two", "Jingles")];
            open(&rig, "evening", &evening);

            evening.reverse();
            open(&rig, "evening", &evening);

            encoder.assert_hears(&rig, "evening-one");
        }

        #[test]
        fn gets_its_deck_back_when_the_deck_is_off_for_a_while() {
            let rig = Rig::new();
            open(&rig, "main", MAIN);
            let encoder = RunningEncoder::start(&rig, 1, "deck-b");
            open(&rig, "evening", &[("evening-b", "B")]);
            rename(&rig, "evening-b", "Talk");

            rig.decks.set_enabled(false);
            encoder.assert_hears(&rig, MASTER);
            rig.decks.set_enabled(true);

            encoder.assert_hears(&rig, "evening-b");
        }
    }

    mod the_library {
        use super::*;

        #[test]
        fn loads_into_the_first_empty_deck_by_letter() {
            let rig = Rig::new();
            rig.save(&[("deck-b", "B"), ("deck-a", "A")]).unwrap();
            let song = rig.add_song(&fixture("wav.wav"), "Song");

            rig.load_from_library(&song).unwrap();

            rig.wait_until_loaded("deck-a", "Song");
            assert_eq!(rig.state("deck-b")["currentSong"], Value::Null);
        }

        #[test]
        fn loads_two_quick_songs_into_two_decks_and_a_third_into_the_first_that_is_not_playing() {
            let rig = Rig::new();
            rig.save(&[("deck-a", "A"), ("deck-b", "B")]).unwrap();
            let songs = ["one", "two", "three"].map(|name| rig.long_library_song(name));

            let requests = songs
                .iter()
                .map(|_| rig.decks.ask_for_library().unwrap())
                .collect::<Vec<_>>();
            for (request, song) in requests.into_iter().zip(&songs) {
                request.load_song(song).unwrap();
            }

            rig.wait_until_loaded("deck-a", "three");
            rig.wait_until_loaded("deck-b", "two");
        }

        /// What the watcher of a load gets: `Ok` when its deck went away first.
        fn deck_gone(rig: &Rig, watcher: oneshot::Receiver<()>) -> Result<(), RecvError> {
            let answer = async { tokio::time::timeout(WAIT, watcher).await };
            rig.runtime.block_on(answer).expect("timed out")
        }

        #[test]
        fn hears_that_the_deck_went_away_while_the_song_was_looked_up() {
            let rig = Rig::new();
            rig.save(&[("deck-a", "A"), ("deck-b", "B")]).unwrap();
            let song = rig.add_song(&fixture("wav.wav"), "Song");
            let request = rig.decks.ask_for_library().unwrap();
            let watcher = request.watch_deck();

            rig.save(&[("deck-b", "B")]).unwrap();
            request.load_song(&song).unwrap();

            assert_eq!(deck_gone(&rig, watcher), Ok(()));
            assert!(rig.state("deck-a").is_empty());
            // The song doesn't go to the deck that is free.
            assert_eq!(rig.state("deck-b")["currentSong"], Value::Null);
            assert!(rig.decks.deck("deck-b").unwrap().is_empty());
        }

        #[test]
        fn hears_that_the_deck_went_away_right_after_it_was_picked() {
            let rig = Rig::new();
            rig.save(&[("deck-a", "A")]).unwrap();
            let request = rig.decks.ask_for_library().unwrap();

            rig.save(&[]).unwrap();

            assert_eq!(deck_gone(&rig, request.watch_deck()), Ok(()));
        }

        #[test]
        fn hears_nothing_of_a_deck_that_loaded_failed_or_got_a_newer_song() {
            let rig = Rig::new();
            rig.save(&[("deck-a", "A")]).unwrap();
            let load = |path: &Path| {
                let song = rig.add_song(path, "Song");
                let request = rig.decks.ask_for_library().unwrap();
                let watcher = request.watch_deck();
                request.load_song(&song).unwrap();
                watcher
            };

            assert!(deck_gone(&rig, load(&fixture("wav.wav"))).is_err());
            assert!(deck_gone(&rig, load(Path::new("/music/gone.wav"))).is_err());
            let older = rig.decks.ask_for_library().unwrap();
            let older_watcher = older.watch_deck();
            assert!(deck_gone(&rig, load(&fixture("opus.opus"))).is_err());
            assert!(deck_gone(&rig, older_watcher).is_err());

            rig.save(&[]).unwrap();
        }

        #[test]
        fn loads_into_the_first_deck_that_is_not_playing_when_none_is_empty() {
            let rig = Rig::new();
            rig.save(&[("deck-a", "A"), ("deck-b", "B")]).unwrap();
            rig.play_long_song("deck-a", "plays");
            rig.drop_file("deck-b", &fixture("wav.wav"), false).unwrap();
            rig.wait_until_loaded("deck-b", "wav");
            let song = rig.add_song(&fixture("opus.opus"), "Next");

            rig.load_from_library(&song).unwrap();

            rig.wait_until_loaded("deck-b", "Next");
            assert_eq!(rig.state("deck-a")["currentSong"]["title"], "plays");
        }

        #[test]
        fn refuses_when_every_deck_plays_also_one_that_fades_out() {
            let rig = Rig::new();
            rig.save(&[("deck-a", "A"), ("deck-b", "B")]).unwrap();
            rig.play_long_song("deck-a", "fades");
            rig.play_long_song("deck-b", "plays");
            rig.decks
                .deck("deck-a")
                .unwrap()
                .fade_out(Duration::from_secs(20));
            let song = rig.add_song(&fixture("wav.wav"), "Song");

            assert_eq!(rig.load_from_library(&song), Err(DeckError::Playing));
        }

        #[test]
        fn picks_the_letters_in_their_order_first_then_other_titles_in_the_order_of_the_layout() {
            let rig = Rig::new();
            rig.save(&[
                ("jingles", "Jingles"),
                ("deck-z", "Z"),
                ("main", "MAIN"),
                ("deck-b", "B"),
                ("fx", "FX"),
            ])
            .unwrap();
            let windows = ["deck-b", "deck-z", "jingles", "main", "fx"];
            let songs = windows.map(|window| rig.long_library_song(window));

            for song in &songs {
                rig.load_from_library(song).unwrap();
            }

            for window in windows {
                rig.wait_until_loaded(window, window);
            }
        }

        #[test]
        fn picks_aa_as_a_letter_in_a_layout_with_more_decks_than_the_alphabet() {
            let rig = Rig::new();
            let ids: Vec<String> = (0..27).map(|index| format!("deck-{index}")).collect();
            let mut windows = vec![("fx", "FX")];
            windows.extend(ids.iter().map(|id| (id.as_str(), "")));

            rig.save(&windows).unwrap();

            let picked_from: Vec<String> = lock(&rig.decks.open)
                .iter()
                .map(|deck| deck.window.title.clone())
                .collect();
            assert_eq!([&picked_from[0], &picked_from[25]], ["A", "Z"]);
            assert_eq!(picked_from[26..], ["AA", "FX"]);
        }
    }

    /// Windows has no named pipes in the file system, so the tests of the deck itself cover it.
    #[cfg(unix)]
    mod hanging_files {
        use super::*;

        /// Writes nothing to a new named pipe, so a load of it hangs.
        fn hanging_file(directory: &Path, name: &str) -> PathBuf {
            let file = directory.join(name);
            let mkfifo = std::process::Command::new("mkfifo").arg(&file).status();
            assert!(mkfifo.unwrap().success());
            file
        }

        #[test]
        fn a_load_that_hangs_on_one_deck_leaves_the_other_loading_and_playing() {
            let rig = Rig::new();
            rig.save(&[("deck-a", "A"), ("deck-b", "B")]).unwrap();
            let hanging = hanging_file(rig.directory.path(), "hung.wav");

            rig.drop_file("deck-a", &hanging, false).unwrap();
            rig.wait_for("deck-a", "the load", |state| {
                state["loadingFile"] == "hung.wav"
            });
            rig.play_long_song("deck-b", "plays");

            assert_eq!(rig.state("deck-b")["loadingFile"], Value::Null);
            assert_eq!(rig.state("deck-a")["loadingFile"], "hung.wav");
        }
    }

    /// Reads that hang like those at a share that doesn't answer, which no load can stop.
    mod hanging_reads {
        use super::*;

        const MAX_HANGING_READS: usize = 64;

        /// Decks A and B. Opens of `hung.wav` wait until `release` is dropped. While `limit_passed` is
        /// set, every load hits its limit at once.
        struct HangingRig {
            rig: Rig,
            hung: PathBuf,
            limit_passed: Arc<AtomicBool>,
            hanging_reads: Arc<AtomicUsize>,
            release: mpsc::Sender<()>,
        }

        impl HangingRig {
            fn new() -> Self {
                let (release, hold) = mpsc::channel::<()>();
                let hold = Arc::new(Mutex::new(hold));
                let limit_passed = Arc::new(AtomicBool::new(false));
                let hanging_reads = Arc::new(AtomicUsize::new(0));
                let readings = Arc::new(AtomicU32::new(0));
                let start = Instant::now();
                let clock: Clock = Arc::new({
                    let limit_passed = Arc::clone(&limit_passed);
                    move || match limit_passed.load(Ordering::Relaxed) {
                        true => {
                            start
                                + Duration::from_secs(10) * readings.fetch_add(1, Ordering::Relaxed)
                        }
                        false => start,
                    }
                });
                let read_gate = Arc::new(ReadGate::new());
                let counted = Arc::clone(&hanging_reads);
                let rig = Rig::with_new_deck(move || {
                    let hold = Arc::clone(&hold);
                    let counted = Arc::clone(&counted);
                    Deck::with_open_hook(Arc::clone(&read_gate), Arc::clone(&clock), move |path| {
                        if path.ends_with("hung.wav") {
                            counted.fetch_add(1, Ordering::Relaxed);
                            let _ = hold.lock().unwrap().recv();
                        }
                    })
                });
                rig.save(&[("deck-a", "A"), ("deck-b", "B")]).unwrap();
                let hung = rig.directory.path().join("hung.wav");
                std::fs::copy(fixture("wav.wav"), &hung).unwrap();
                Self {
                    rig,
                    hung,
                    limit_passed,
                    hanging_reads,
                    release,
                }
            }

            /// Hangs as many reads on deck A as it may have, so it refuses the load after them.
            fn fill_deck_a(&self) {
                for _ in 0..MAX_HANGING_READS {
                    self.hang_a_read(|| {
                        self.rig.drop_file("deck-a", &self.hung, false).unwrap();
                    });
                }
                self.rig
                    .drop_file("deck-a", &fixture("wav.wav"), false)
                    .unwrap();
                self.expect_failure_on_deck_a("busy");
            }

            /// Hangs as many reads on deck A as it may have before it refuses the loads of modules.
            fn fill_deck_a_for_modules(&self) {
                let hung = self.rig.add_song(&self.hung, "hung");
                for _ in 0..MAX_HANGING_READS / 2 {
                    self.hang_a_read(|| self.load_for_module(&hung));
                }
            }

            fn load_for_module(&self, song_id: &str) {
                let deck = self.rig.decks.deck("deck-a").unwrap();
                let request = deck.ask_for_module(false).unwrap().unwrap();
                request.load_song(song_id).unwrap();
            }

            /// Has deck A give up on a load of `hung.wav`, once that hangs: a load that gives up any
            /// sooner leaves no read.
            fn hang_a_read(&self, load: impl Fn()) {
                self.wait_for_a_hanging_read(load);
                self.limit_passed.store(true, Ordering::Relaxed);
                self.expect_failure_on_deck_a("unreadable");
                self.limit_passed.store(false, Ordering::Relaxed);
            }

            fn wait_for_a_hanging_read(&self, load: impl Fn()) {
                let before = self.hanging_reads.load(Ordering::Relaxed);
                load();
                let deadline = Instant::now() + WAIT;
                while self.hanging_reads.load(Ordering::Relaxed) == before {
                    assert!(Instant::now() < deadline, "no read hangs");
                    std::thread::sleep(Duration::from_millis(1));
                }
            }

            fn expect_failure_on_deck_a(&self, reason: &str) -> Value {
                let (instance, payload) = self.rig.wait_for_event("loadFailed");
                assert_eq!(
                    (instance.as_str(), &payload["reason"]),
                    ("deck-a", &json!(reason))
                );
                payload
            }
        }

        #[test]
        fn a_deck_at_its_limit_refuses_loads_and_names_itself_while_the_other_still_loads() {
            let hanging = HangingRig::new();

            hanging.fill_deck_a();
            hanging
                .rig
                .drop_file("deck-b", &fixture("wav.wav"), false)
                .unwrap();

            let open = hanging.rig.open_toasts();
            assert_eq!(open[0]["messageKey"], "deck_too_many_hanging", "{open}");
            assert_eq!(open[0]["params"], json!({"deck": "A"}));
            hanging.rig.wait_until_loaded("deck-b", "wav");
        }

        #[test]
        fn a_deck_with_too_many_hanging_loads_of_modules_still_loads_for_the_user() {
            let hanging = HangingRig::new();
            let rig = &hanging.rig;
            let fine = rig.add_song(&fixture("wav.wav"), "wav");
            hanging.fill_deck_a_for_modules();

            hanging.load_for_module(&fine);
            let refused = hanging.expect_failure_on_deck_a("busy");
            // The user isn't told that the deck can't load, because it can.
            assert_eq!(refused["byModule"], true);
            assert_eq!(rig.open_toasts(), json!([]));
            rig.drop_file("deck-a", &fixture("wav.wav"), false).unwrap();
            rig.wait_until_loaded("deck-a", "wav");
            rig.load_from_library(&fine).unwrap();
            rig.wait_until_loaded("deck-b", "wav");
        }

        #[test]
        fn a_load_of_a_module_that_is_refused_leaves_the_loads_of_the_user_on_their_way() {
            let hanging = HangingRig::new();
            let rig = &hanging.rig;
            let fine = rig.add_song(&fixture("wav.wav"), "wav");
            hanging.fill_deck_a_for_modules();

            // One that the deck reads, and then one that the app still looks up.
            hanging.wait_for_a_hanging_read(|| {
                rig.drop_file("deck-a", &hanging.hung, false).unwrap();
            });
            hanging.load_for_module(&fine);
            hanging.expect_failure_on_deck_a("busy");
            assert_eq!(rig.state("deck-a")["loadingFile"], "hung.wav");
            let looked_up = rig.decks.deck("deck-a").unwrap().ask(false).unwrap();
            hanging.load_for_module(&fine);
            hanging.expect_failure_on_deck_a("busy");
            drop(hanging.release);
            rig.wait_until_loaded("deck-a", "hung");

            looked_up.load_file(&fixture("flac.flac")).unwrap();
            rig.wait_until_loaded("deck-a", "flac");
        }

        #[test]
        fn a_deck_whose_window_got_another_title_names_itself_by_it() {
            let hanging = HangingRig::new();

            hanging
                .rig
                .save(&[("deck-a", "Jingles"), ("deck-b", "B")])
                .unwrap();
            hanging.fill_deck_a();

            let open = hanging.rig.open_toasts();
            assert_eq!(open[0]["params"], json!({"deck": "Jingles"}), "{open}");
        }

        #[test]
        fn a_song_of_which_the_file_hangs_goes_along_and_comes_once_the_file_answers() {
            let hanging = HangingRig::new();
            let rig = &hanging.rig;
            rig.play_long_song("deck-a", "plays");
            rig.drop_file("deck-b", &hanging.hung, true).unwrap();
            rig.wait_for("deck-b", "the load", |state| {
                state["loadingFile"] == "hung.wav"
            });

            let evening = [("evening-a", "A"), ("evening-b", "B")];
            rig.layouts.save(layout("evening", &evening)).unwrap();
            rig.decks.follow();

            assert_eq!(rig.state("evening-a")["isPlaying"], true);
            assert_eq!(rig.state("evening-b")["loadingFile"], "hung.wav");
            drop(hanging.release);
            rig.wait_until_loaded("evening-b", "hung");
        }

        #[test]
        fn a_deck_that_leaves_while_its_file_hangs_goes_at_once_and_never_comes_back() {
            let hanging = HangingRig::new();
            let rig = &hanging.rig;
            // The load fails once the file answers, which a deck that still ran would say.
            std::fs::write(&hanging.hung, b"no audio in here").unwrap();
            rig.play_long_song("deck-a", "plays");
            rig.drop_file("deck-b", &hanging.hung, true).unwrap();
            rig.wait_for("deck-b", "the load", |state| {
                state["loadingFile"] == "hung.wav"
            });

            let asked = Instant::now();
            rig.save(&[("deck-a", "A")]).unwrap();

            assert!(asked.elapsed() < WAIT, "the save waited for the file");
            assert!(rig.state("deck-b").is_empty());
            drop(hanging.release);
            let later = rig.events_within(Duration::from_millis(200));
            assert!(later.is_empty(), "{later:?}");
            assert!(rig.state("deck-b").is_empty(), "{:?}", rig.state("deck-b"));
            assert_eq!(rig.state("deck-a")["isPlaying"], true);
        }
    }
}
