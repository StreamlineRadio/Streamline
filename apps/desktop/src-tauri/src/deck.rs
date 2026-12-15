//! The deck (DECK-01): the one deck of Inc 1, played by the player node into the master bus. Its
//! state is the `deck` instance of `streamline:deck@1` in the store, and the commands here drive
//! it. It loads library songs by id, and other files only when the user dropped them on a window.

use std::collections::VecDeque;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::{Map, Value, json};
use specta::Type;
use streamline_audio::player::{MAX_VOLUME, PlayerHandle};
use streamline_audio::playhead::DECK_INTERFACE;
use streamline_core::store::{FieldType, InterfaceSchema, Store};
use streamline_db::{Connection, songs};
use streamline_media::{Deck, DeckEvent, ReadGate, SeekMode, SeekPoints};
use tauri::State;
use tokio::runtime::Handle;
use tokio::task::JoinHandle;
use tokio::time::MissedTickBehavior;

use crate::file_drop::DroppedFiles;

/// The deck's instance in the store.
pub const DECK_INSTANCE: &str = "deck";
/// How often the deck's events and state are looked at: a load that is ready starts playing at
/// most this late.
const PUMP_INTERVAL: Duration = Duration::from_millis(10);
const MAX_FADE_MS: u32 = 60_000;
/// Song ids are 32 hex digits.
const MAX_SONG_ID_LENGTH: usize = 64;

#[derive(Debug, PartialEq, Serialize, Type)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum DeckError {
    /// The app runs without an audio engine, so it has no deck.
    NoEngine,
    /// No song in the library has this id.
    UnknownSong,
    /// The path is not one of the files the user last dropped on a window.
    NotDropped,
    /// The deck is playing, and a load would cut the song that is on air.
    Playing,
    Invalid {
        message: String,
    },
    Db {
        message: String,
    },
    /// The work stopped on a bug, such as a decoder that panicked.
    Failed {
        message: String,
    },
}

/// Loads the library song with this id. It waits at its start. A deck that is playing refuses the
/// load with `Playing`, so a song that is on air is never cut by accident.
#[tauri::command]
pub async fn deck_load(
    deck: State<'_, Option<Arc<DeckControl>>>,
    song_id: String,
) -> Result<(), DeckError> {
    let deck = engine_deck(&deck)?;
    if song_id.len() > MAX_SONG_ID_LENGTH {
        return Err(DeckError::UnknownSong);
    }
    blocking(move || deck.load_song(&song_id)).await
}

/// Loads a file the user dropped on a window, like `deck_load` does a library song. With
/// `play_now`, the new song plays as soon as it is ready, and a deck that is playing doesn't
/// refuse: its song plays until then. If the new one fails to load, the deck keeps what it had.
#[tauri::command]
pub async fn deck_load_file(
    deck: State<'_, Option<Arc<DeckControl>>>,
    dropped: State<'_, Arc<DroppedFiles>>,
    path: PathBuf,
    play_now: bool,
) -> Result<(), DeckError> {
    let deck = engine_deck(&deck)?;
    if !dropped.contains(&path) {
        return Err(DeckError::NotDropped);
    }
    blocking(move || deck.load_file(&path, play_now)).await
}

/// Plays the song. While a song loads, it plays once it is ready.
#[tauri::command]
pub async fn deck_play(deck: State<'_, Option<Arc<DeckControl>>>) -> Result<(), DeckError> {
    engine_deck(&deck)?.play();
    Ok(())
}

#[tauri::command]
pub async fn deck_pause(deck: State<'_, Option<Arc<DeckControl>>>) -> Result<(), DeckError> {
    engine_deck(&deck)?.pause();
    Ok(())
}

/// Moves to `seconds` into the song, exactly. Past the end, the song ends.
#[tauri::command]
pub async fn deck_seek(
    deck: State<'_, Option<Arc<DeckControl>>>,
    seconds: f64,
) -> Result<(), DeckError> {
    let deck = engine_deck(&deck)?;
    deck.seek(seek_position(seconds)?);
    Ok(())
}

/// Linear gain, from 0 to 1.4125 (+3 dB). 1 is 0 dB.
#[tauri::command]
pub async fn deck_set_volume(
    deck: State<'_, Option<Arc<DeckControl>>>,
    volume: f64,
) -> Result<(), DeckError> {
    let deck = engine_deck(&deck)?;
    deck.set_volume(checked_volume(volume)?);
    Ok(())
}

/// Fades the playing song out over `duration_ms`, then empties the deck.
#[tauri::command]
pub async fn deck_fade_out(
    deck: State<'_, Option<Arc<DeckControl>>>,
    duration_ms: u32,
) -> Result<(), DeckError> {
    let deck = engine_deck(&deck)?;
    deck.fade_out(fade_length(duration_ms)?);
    Ok(())
}

fn engine_deck(deck: &Option<Arc<DeckControl>>) -> Result<Arc<DeckControl>, DeckError> {
    deck.clone().ok_or(DeckError::NoEngine)
}

fn seek_position(seconds: f64) -> Result<Duration, DeckError> {
    Duration::try_from_secs_f64(seconds).map_err(|_| DeckError::Invalid {
        message: format!("{seconds} is not a position in seconds"),
    })
}

fn checked_volume(volume: f64) -> Result<f32, DeckError> {
    if (0.0..=MAX_VOLUME).contains(&volume) {
        Ok(volume as f32)
    } else {
        Err(DeckError::Invalid {
            message: format!("the volume is {volume}, not 0 to {MAX_VOLUME}"),
        })
    }
}

fn fade_length(duration_ms: u32) -> Result<Duration, DeckError> {
    if (1..=MAX_FADE_MS).contains(&duration_ms) {
        Ok(Duration::from_millis(duration_ms.into()))
    } else {
        Err(DeckError::Invalid {
            message: format!("the fade is {duration_ms} ms, not 1 to {MAX_FADE_MS}"),
        })
    }
}

/// Song lookups and tag reads touch the disk. A panic in them answers with an error: a command
/// that panicked would never answer, and the webview would wait for it forever.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, DeckError> + Send + 'static,
) -> Result<T, DeckError> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .unwrap_or_else(|err| {
            tracing::error!(?err, "the deck work panicked");
            Err(DeckError::Failed {
                message: "the deck stopped on an unexpected error".to_owned(),
            })
        })
}

/// The `currentSong` of the deck's state.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct CurrentSong {
    /// The library song, or `None` for a file that isn't in the library.
    id: Option<String>,
    title: String,
    artist: Option<String>,
    album: Option<String>,
}

struct Load {
    path: PathBuf,
    song: CurrentSong,
    /// What the tags say, for a file whose length the deck can't tell.
    duration_sec: Option<f64>,
}

struct LoadedSong {
    song: CurrentSong,
    duration_sec: Option<f64>,
}

pub struct DeckControl {
    store: Arc<Store>,
    player: Arc<PlayerHandle>,
    library: Mutex<Connection>,
    cache_dir: PathBuf,
    inner: Mutex<Inner>,
    pump: Mutex<Option<JoinHandle<()>>>,
}

struct Inner {
    /// `None` once the deck has stopped.
    deck: Option<Deck>,
    /// The loads the deck has not answered yet, with the id `Deck::load` gave them, oldest first.
    /// A newer load cancels an older one that is still reading its file, and a cancelled load is
    /// never answered: the answer to a newer load drops it.
    loads: VecDeque<(u64, Load)>,
    /// `None` while the deck is empty: before the first load, and after a song ended.
    song: Option<LoadedSong>,
    play_when_loaded: bool,
    volume: f32,
    /// Milliseconds since the Unix epoch.
    last_started_at: Option<u64>,
    /// The songs the player has seen end or fade out.
    endings_seen: u64,
    /// The fields as last published, so only changes go out.
    published: Map<String, Value>,
}

fn schema() -> InterfaceSchema {
    InterfaceSchema::new()
        .field("currentSong", FieldType::Json)
        .field("duration", FieldType::Number)
        .field("isReady", FieldType::Bool)
        .field("isPlaying", FieldType::Bool)
        .field("isBuffering", FieldType::Bool)
        .field("volume", FieldType::Number)
        .field("acceptsFromQueue", FieldType::Bool)
        .field("lastStartedAt", FieldType::Number)
        .live_field("position", FieldType::Number)
        .event("ended")
        .event("loadFailed")
}

impl DeckControl {
    /// Starts the deck's decode thread. `library` is a connection of its own to the database, and
    /// `cache_dir` holds the seek points of the analysed songs. The engine plays `player()`.
    pub fn new(
        store: Arc<Store>,
        library: Connection,
        cache_dir: PathBuf,
        read_gate: Arc<ReadGate>,
    ) -> io::Result<Self> {
        let (deck, output) = Deck::new(read_gate)?;
        Ok(Self {
            store,
            player: Arc::new(PlayerHandle::new(output)),
            library: Mutex::new(library),
            cache_dir,
            inner: Mutex::new(Inner {
                deck: Some(deck),
                loads: VecDeque::new(),
                song: None,
                play_when_loaded: false,
                volume: 1.0,
                last_started_at: None,
                endings_seen: 0,
                published: Map::new(),
            }),
            pump: Mutex::new(None),
        })
    }

    pub fn player(&self) -> Arc<PlayerHandle> {
        Arc::clone(&self.player)
    }

    /// Puts the deck in the store, and looks at it every `PUMP_INTERVAL` from then on.
    pub fn start(self: &Arc<Self>, runtime: &Handle) {
        self.store.register_interface(DECK_INTERFACE, schema());
        self.publish_position(0.0);
        self.publish_changes(&mut self.lock());
        let control = Arc::clone(self);
        let pump = runtime.spawn(async move {
            let mut interval = tokio::time::interval(PUMP_INTERVAL);
            interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
            loop {
                interval.tick().await;
                control.tick();
            }
        });
        *self.pump.lock().unwrap_or_else(PoisonError::into_inner) = Some(pump);
    }

    /// Stops looking at the deck and stops its decode thread.
    pub fn stop(&self) {
        if let Some(pump) = self
            .pump
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            pump.abort();
        }
        self.lock().deck = None;
    }

    fn load_song(&self, song_id: &str) -> Result<(), DeckError> {
        let song = songs::get(&self.library(), song_id)
            .map_err(db_error)?
            .ok_or(DeckError::UnknownSong)?;
        self.load_library_song(song, false)
    }

    /// A dropped file that is in the library loads as that song, with its tags and seek points.
    fn load_file(&self, path: &Path, play_now: bool) -> Result<(), DeckError> {
        let library_song = match path.to_str() {
            Some(path) => songs::get_by_path(&self.library(), path).map_err(db_error)?,
            None => None,
        };
        if let Some(song) = library_song {
            return self.load_library_song(song, play_now);
        }
        let metadata = streamline_media::read_metadata(path);
        let load = Load {
            path: path.to_path_buf(),
            song: CurrentSong {
                id: None,
                title: metadata.title,
                artist: metadata.artist,
                album: metadata.album,
            },
            duration_sec: metadata.duration_sec,
        };
        self.load(load, None, play_now)
    }

    fn load_library_song(&self, song: songs::Song, play_now: bool) -> Result<(), DeckError> {
        let path = PathBuf::from(&song.path);
        let seek_points = streamline_media::read_seek_points(&self.cache_dir, &song.id);
        let title = song.title.unwrap_or_else(|| file_name(&path));
        let load = Load {
            song: CurrentSong {
                id: Some(song.id),
                title,
                artist: song.artist,
                album: song.album,
            },
            path,
            duration_sec: song.duration_sec,
        };
        self.load(load, seek_points, play_now)
    }

    /// A deck that is playing refuses the load, unless it is to `play_now`: then the song plays on
    /// until the new one is ready. A load to `play_now` plays as soon as it is ready.
    fn load(
        &self,
        load: Load,
        seek_points: Option<SeekPoints>,
        play_now: bool,
    ) -> Result<(), DeckError> {
        let mut inner = self.lock();
        let deck = inner.deck.as_ref().ok_or(DeckError::NoEngine)?;
        // Under the lock that starts a song too, so a load never slips in between its start and
        // this check.
        if self.player.is_playing() && !play_now {
            return Err(DeckError::Playing);
        }
        let load_id = match seek_points {
            Some(seek_points) => deck.load_with_seek_points(&load.path, Arc::new(seek_points)),
            None => deck.load(&load.path),
        };
        inner.loads.push_back((load_id, load));
        inner.play_when_loaded |= play_now;
        Ok(())
    }

    fn play(&self) {
        let mut inner = self.lock();
        if !inner.loads.is_empty() {
            inner.play_when_loaded = true;
        } else if inner.song.is_some() {
            self.start_playing(&mut inner);
        }
        self.publish_changes(&mut inner);
    }

    fn pause(&self) {
        let mut inner = self.lock();
        inner.play_when_loaded = false;
        self.player.pause();
        self.publish_changes(&mut inner);
    }

    fn seek(&self, position: Duration) {
        let inner = self.lock();
        if (inner.song.is_some() || !inner.loads.is_empty())
            && let Some(deck) = &inner.deck
        {
            deck.seek(position, SeekMode::Exact);
        }
    }

    fn set_volume(&self, volume: f32) {
        let mut inner = self.lock();
        self.player.set_volume(volume);
        inner.volume = volume;
        self.publish_changes(&mut inner);
    }

    fn fade_out(&self, length: Duration) {
        let inner = self.lock();
        if inner.song.is_some() && self.player.is_playing() {
            self.player.fade_out(length);
        }
    }

    fn start_playing(&self, inner: &mut Inner) {
        if !self.player.is_playing() {
            self.player.play();
            inner.last_started_at = Some(now_ms());
        }
    }

    /// Takes in what the deck and the player did since the last tick, and publishes what changed.
    fn tick(&self) {
        let mut inner = self.lock();
        let Some(deck) = &inner.deck else { return };
        let events: Vec<DeckEvent> = deck.events().try_iter().collect();
        // Before the events: a song that ended before the next one loaded mustn't empty that one.
        let endings = self.player.ended() + self.player.faded();
        if endings != inner.endings_seen {
            inner.endings_seen = endings;
            inner.song = None;
            self.publish_position(0.0);
            // The queue answers `ended` with the next song, so the deck is empty first.
            self.publish_changes(&mut inner);
            self.emit("ended", Value::Null);
        }
        for event in events {
            self.take_in(&mut inner, event);
        }
        self.publish_changes(&mut inner);
    }

    fn take_in(&self, inner: &mut Inner, event: DeckEvent) {
        match event {
            DeckEvent::Loaded {
                load_id, duration, ..
            } => {
                let Some(load) = answered(&mut inner.loads, load_id) else {
                    return;
                };
                inner.song = Some(LoadedSong {
                    song: load.song,
                    duration_sec: duration
                        .map(|duration| duration.as_secs_f64())
                        .or(load.duration_sec),
                });
                self.publish_position(0.0);
                if inner.play_when_loaded && inner.loads.is_empty() {
                    inner.play_when_loaded = false;
                    self.player.cancel_fade();
                    self.start_playing(inner);
                }
            }
            DeckEvent::LoadFailed {
                load_id,
                path,
                reason,
            } => {
                answered(&mut inner.loads, load_id);
                if inner.loads.is_empty() {
                    inner.play_when_loaded = false;
                }
                self.emit(
                    "loadFailed",
                    json!({"reason": reason.reason(), "file": file_name(&path)}),
                );
            }
            DeckEvent::Seeked { position } => self.publish_position(position.as_secs_f64()),
        }
    }

    fn publish_changes(&self, inner: &mut Inner) {
        let deck = inner.deck.as_ref();
        let loaded = inner.song.as_ref();
        let state = [
            ("currentSong", json!(loaded.map(|loaded| &loaded.song))),
            (
                "duration",
                json!(loaded.and_then(|loaded| loaded.duration_sec)),
            ),
            (
                "isReady",
                json!(loaded.is_some() && deck.is_some_and(Deck::is_ready)),
            ),
            ("isPlaying", json!(self.player.is_playing())),
            (
                "isBuffering",
                json!(loaded.is_some() && deck.is_some_and(Deck::is_buffering)),
            ),
            ("volume", json!(inner.volume)),
            ("acceptsFromQueue", json!(false)),
            ("lastStartedAt", json!(inner.last_started_at)),
        ];
        let mut changes = Map::new();
        for (field, value) in state {
            if inner.published.get(field) != Some(&value) {
                inner.published.insert(field.to_owned(), value.clone());
                changes.insert(field.to_owned(), value);
            }
        }
        if changes.is_empty() {
            return;
        }
        if let Err(err) = self.store.publish(DECK_INSTANCE, DECK_INTERFACE, changes) {
            tracing::error!(?err, "the deck state was not published");
        }
    }

    /// While the song plays, the playhead publishes the position. A load or a seek while it is
    /// paused move it here, and so does an end, which the playhead also rests at 0.
    fn publish_position(&self, seconds: f64) {
        let mut changes = Map::new();
        changes.insert("position".to_owned(), json!(seconds));
        if let Err(err) = self.store.publish(DECK_INSTANCE, DECK_INTERFACE, changes) {
            tracing::error!(?err, "the deck position was not published");
        }
    }

    fn emit(&self, event: &str, payload: Value) {
        if let Err(err) = self
            .store
            .emit(DECK_INSTANCE, DECK_INTERFACE, event, payload)
        {
            tracing::error!(?err, event, "a deck event was not sent");
        }
    }

    fn library(&self) -> MutexGuard<'_, Connection> {
        self.library.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Takes the load the deck answered, and drops the older ones a newer load cancelled before it.
/// The path can't tell them apart: the same file can be loaded twice.
fn answered(loads: &mut VecDeque<(u64, Load)>, load_id: u64) -> Option<Load> {
    let index = loads.iter().position(|(id, _)| *id == load_id)?;
    loads.drain(..=index).next_back().map(|(_, load)| load)
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

fn db_error(err: streamline_db::Error) -> DeckError {
    DeckError::Db {
        message: err.to_string(),
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use streamline_audio::backend::Backend;
    use streamline_core::health::Health;
    use streamline_core::store::{QUEUE_CAPACITY, StoreMessage, Subscription};
    use streamline_core::toasts::{self, Toasts};

    use super::*;
    use crate::audio::{self, AudioEngine};

    const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../fixtures/audio");
    const WAIT: Duration = Duration::from_secs(10);

    fn fixture(name: &str) -> PathBuf {
        Path::new(FIXTURES).join(name)
    }

    fn load_of(path: &Path) -> Load {
        Load {
            path: path.to_path_buf(),
            song: CurrentSong {
                id: None,
                title: file_name(path),
                artist: None,
                album: None,
            },
            duration_sec: None,
        }
    }

    /// A deck in an engine on the null backend, which plays in real time without a device.
    struct Rig {
        directory: tempfile::TempDir,
        runtime: tokio::runtime::Runtime,
        store: Arc<Store>,
        deck: Arc<DeckControl>,
        engine: Arc<AudioEngine>,
        subscription: Subscription,
    }

    impl Rig {
        fn new() -> Self {
            let directory = tempfile::tempdir().unwrap();
            let store = Arc::new(Store::new(1));
            let toasts = Arc::new(Toasts::new(Arc::clone(&store)));
            let health = Health::new(Arc::clone(&store));
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_time()
                .build()
                .unwrap();
            let deck = Arc::new(
                DeckControl::new(
                    Arc::clone(&store),
                    streamline_db::open(&directory.path().join("streamline.db")).unwrap(),
                    directory.path().join("cache"),
                    Arc::new(ReadGate::new()),
                )
                .unwrap(),
            );
            let engine = audio::start(
                Ok(Backend::Null),
                None,
                &store,
                &toasts,
                &health,
                deck.player(),
            )
            .unwrap();
            let subscription = store.subscribe(QUEUE_CAPACITY);
            deck.start(runtime.handle());
            Self {
                directory,
                runtime,
                store,
                deck,
                engine,
                subscription,
            }
        }

        /// Puts the file in the library, and returns its song id.
        fn add_song(&self, path: &Path, title: &str) -> String {
            let path = path.to_str().unwrap();
            let song = songs::Song {
                id: streamline_db::song_id(path, 1, 1),
                path: path.to_owned(),
                file_size: 1,
                file_mtime: 1,
                title: Some(title.to_owned()),
                artist: Some("The Artist".to_owned()),
                album: None,
                duration_sec: Some(99.0),
                sample_rate: None,
                channels: None,
                bitrate_kbps: None,
                codec: None,
                added_at: 1,
                last_played_at: None,
                play_count: 0,
                missing: false,
                peaks_key: None,
                analyzed_at: None,
            };
            let library =
                streamline_db::open(&self.directory.path().join("streamline.db")).unwrap();
            songs::upsert(&library, &song).unwrap();
            song.id
        }

        fn entries(&self) -> Vec<streamline_core::store::StoreEntry> {
            let subscription = self.store.subscribe(1);
            match self.runtime.block_on(subscription.messages()).remove(0) {
                StoreMessage::Snapshot { entries, .. } => entries,
                other => panic!("expected a snapshot, got {other:?}"),
            }
        }

        fn state(&self) -> Map<String, Value> {
            self.entries()
                .into_iter()
                .find(|entry| entry.instance == DECK_INSTANCE && entry.interface == DECK_INTERFACE)
                .map(|entry| entry.state)
                .unwrap_or_default()
        }

        fn wait_for(
            &self,
            what: &str,
            condition: impl Fn(&Map<String, Value>) -> bool,
        ) -> Map<String, Value> {
            let deadline = Instant::now() + WAIT;
            loop {
                let state = self.state();
                if condition(&state) {
                    return state;
                }
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for {what}: {state:?}"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        fn wait_until_loaded(&self, title: &str) -> Map<String, Value> {
            self.wait_for(title, |state| {
                state["isReady"] == true && state["currentSong"]["title"] == title
            })
        }

        fn position(&self) -> f64 {
            self.state()["position"].as_f64().unwrap()
        }

        /// The playhead publishes at 30 Hz, and the publish after a stop is the last one: what
        /// the position is after it is where the deck rests.
        fn wait_past_the_next_position_publish(&self) {
            std::thread::sleep(Duration::from_millis(150));
        }

        /// Loads the file without reading its tags first, so that two loads follow each other
        /// closer than the deck needs to read the start of a file.
        fn load_without_tags(&self, path: &Path) {
            self.deck.load(load_of(path), None, false).unwrap();
        }

        /// Waits until the deck has answered the loads it was asked for. A load that never ends
        /// fails the test, as `play` would wait for it forever.
        fn wait_until_all_loads_are_answered(&self) {
            let deadline = Instant::now() + Duration::from_secs(2);
            while !self.deck.lock().loads.is_empty() {
                assert!(Instant::now() < deadline, "a load was never answered");
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        /// The payload of the next `name` event of the deck.
        fn wait_for_event(&self, name: &str) -> Value {
            match self.messages_until_event(name).pop() {
                Some(StoreMessage::Event { payload, .. }) => payload,
                other => panic!("expected the {name} event, got {other:?}"),
            }
        }

        /// The messages the store sent since the last call, up to the next `name` event of the
        /// deck, which comes last.
        fn messages_until_event(&self, name: &str) -> Vec<StoreMessage> {
            let deadline = Instant::now() + WAIT;
            let mut seen = Vec::new();
            loop {
                let remaining = deadline.saturating_duration_since(Instant::now());
                let messages = self
                    .runtime
                    .block_on(async {
                        tokio::time::timeout(remaining, self.subscription.messages()).await
                    })
                    .unwrap_or_else(|_| panic!("no {name} event"));
                for message in messages {
                    let found = matches!(
                        &message,
                        StoreMessage::Event { instance, event, .. }
                            if instance == DECK_INSTANCE && event == name
                    );
                    seen.push(message);
                    if found {
                        return seen;
                    }
                }
            }
        }

        fn events_within(&self, window: Duration) -> Vec<String> {
            let mut events = Vec::new();
            let deadline = Instant::now() + window;
            while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
                let Ok(messages) = self.runtime.block_on(async {
                    tokio::time::timeout(remaining, self.subscription.messages()).await
                }) else {
                    break;
                };
                for message in messages {
                    if let StoreMessage::Event { event, .. } = message {
                        events.push(event);
                    }
                }
            }
            events
        }
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            self.deck.stop();
            self.engine.stop();
        }
    }

    #[test]
    fn the_deck_starts_empty_and_paused_at_full_volume() {
        let rig = Rig::new();

        let state = rig.wait_for("the deck", |state| !state.is_empty());

        assert_eq!(state["currentSong"], Value::Null);
        assert_eq!(state["duration"], Value::Null);
        assert_eq!(state["isReady"], false);
        assert_eq!(state["isPlaying"], false);
        assert_eq!(state["isBuffering"], false);
        assert_eq!(state["volume"], 1.0);
        assert_eq!(state["acceptsFromQueue"], false);
        assert_eq!(state["lastStartedAt"], Value::Null);
        assert_eq!(state["position"], 0.0);
    }

    #[test]
    fn a_library_song_loads_paused_at_its_start_with_its_tags_and_the_length_the_file_has() {
        let rig = Rig::new();
        let song_id = rig.add_song(&fixture("wav.wav"), "Fixture");

        rig.deck.load_song(&song_id).unwrap();

        let state = rig.wait_until_loaded("Fixture");
        assert_eq!(
            state["currentSong"],
            json!({"id": song_id, "title": "Fixture", "artist": "The Artist", "album": null})
        );
        let duration = state["duration"].as_f64().unwrap();
        assert!((duration - 3.0).abs() < 0.01, "{duration}");
        assert_eq!(state["isPlaying"], false);
        assert_eq!(state["position"], 0.0);
    }

    #[test]
    fn an_unknown_song_id_loads_nothing() {
        let rig = Rig::new();

        assert_eq!(
            rig.deck.load_song("no-such-song"),
            Err(DeckError::UnknownSong)
        );
    }

    #[test]
    fn a_file_that_is_not_in_the_library_loads_with_the_title_from_its_name() {
        let rig = Rig::new();

        rig.deck.load_file(&fixture("opus.opus"), false).unwrap();

        let state = rig.wait_until_loaded("opus");
        assert_eq!(state["currentSong"]["id"], Value::Null);
    }

    #[test]
    fn a_dropped_file_that_is_in_the_library_loads_as_that_song() {
        let rig = Rig::new();
        let song_id = rig.add_song(&fixture("wav.wav"), "Fixture");

        rig.deck.load_file(&fixture("wav.wav"), false).unwrap();

        let state = rig.wait_until_loaded("Fixture");
        assert_eq!(state["currentSong"]["id"], song_id);
    }

    #[test]
    fn play_starts_the_song_and_moves_the_position_and_pause_holds_it() {
        let rig = Rig::new();
        rig.deck.load_file(&fixture("wav.wav"), false).unwrap();
        rig.wait_until_loaded("wav");

        rig.deck.play();
        let playing = rig.wait_for("play", |state| state["isPlaying"] == true);
        assert!(playing["lastStartedAt"].as_u64().unwrap() > 0);
        rig.wait_for("the position to move", |state| {
            state["position"].as_f64() > Some(0.2)
        });

        rig.deck.pause();
        rig.wait_for("pause", |state| state["isPlaying"] == false);
        std::thread::sleep(Duration::from_millis(100));
        let resting = rig.position();
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(rig.position(), resting);
    }

    #[test]
    fn play_while_a_song_loads_plays_it_once_it_is_ready() {
        let rig = Rig::new();

        rig.deck.load_file(&fixture("wav.wav"), false).unwrap();
        rig.deck.play();

        rig.wait_for("the song to play", |state| {
            state["isPlaying"] == true && state["currentSong"]["title"] == "wav"
        });
    }

    #[test]
    fn play_works_after_the_same_file_was_loaded_twice_in_a_row() {
        let rig = Rig::new();
        let path = fixture("wav.wav");
        // A newer load cancels an older one that still reads its file, and the older one is then
        // never answered. Once in a while is enough to leave a load behind.
        for _ in 0..40 {
            rig.load_without_tags(&path);
            rig.load_without_tags(&path);
            rig.wait_until_all_loads_are_answered();
        }

        rig.deck.play();

        rig.wait_for("the song to play", |state| state["isPlaying"] == true);
    }

    #[test]
    fn an_answer_drops_the_older_loads_it_cancelled_even_of_the_same_file() {
        let path = Path::new("/music/a.wav");
        let mut loads = VecDeque::from([
            (1, load_of(path)),
            (2, load_of(path)),
            (3, load_of(Path::new("/music/b.wav"))),
        ]);

        let answered_load = answered(&mut loads, 2).unwrap();

        assert_eq!(answered_load.path, path);
        assert_eq!(loads.len(), 1);
        assert!(answered(&mut loads, 2).is_none());
        assert_eq!(loads.len(), 1);
    }

    #[test]
    fn play_on_an_empty_deck_does_nothing() {
        let rig = Rig::new();
        rig.wait_for("the deck", |state| !state.is_empty());

        rig.deck.play();

        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(rig.state()["isPlaying"], false);
    }

    #[test]
    fn a_seek_while_paused_moves_the_position_there() {
        let rig = Rig::new();
        rig.deck.load_file(&fixture("wav.wav"), false).unwrap();
        rig.wait_until_loaded("wav");

        rig.deck.seek(Duration::from_millis(1_500));

        rig.wait_for("the seek", |state| state["position"] == 1.5);
    }

    #[test]
    fn the_volume_is_in_the_state() {
        let rig = Rig::new();

        rig.deck.set_volume(0.5);
        rig.wait_for("the volume", |state| state["volume"] == 0.5);

        rig.deck.set_volume(1.25);
        rig.wait_for("a boost", |state| state["volume"] == 1.25);
    }

    #[test]
    fn the_end_of_the_song_empties_the_deck_and_sends_ended() {
        let rig = Rig::new();
        rig.deck.load_file(&fixture("wav.wav"), false).unwrap();
        rig.wait_until_loaded("wav");
        rig.deck.seek(Duration::from_millis(2_800));
        rig.wait_for("the seek", |state| state["position"] == 2.8);

        rig.deck.play();

        let messages = rig.messages_until_event("ended");
        let last_song = messages.iter().rev().find_map(|message| match message {
            StoreMessage::Patch { changes, .. } => changes.get("currentSong"),
            _ => None,
        });
        assert_eq!(last_song, Some(&Value::Null), "{messages:?}");
        rig.wait_past_the_next_position_publish();
        let state = rig.state();
        assert_eq!(state["isPlaying"], false);
        assert_eq!(state["isReady"], false);
        assert_eq!(state["duration"], Value::Null);
        assert_eq!(state["position"], 0.0);
    }

    #[test]
    fn a_fade_out_empties_the_deck_and_sends_ended() {
        let rig = Rig::new();
        rig.deck.load_file(&fixture("wav.wav"), false).unwrap();
        rig.deck.play();
        rig.wait_for("play", |state| state["isPlaying"] == true);

        rig.deck.fade_out(Duration::from_millis(100));

        assert_eq!(rig.wait_for_event("ended"), Value::Null);
        rig.wait_for("an empty deck", |state| {
            state["currentSong"].is_null() && state["isPlaying"] == false
        });
        rig.wait_past_the_next_position_publish();
        assert_eq!(rig.position(), 0.0);
    }

    #[test]
    fn a_fade_out_while_paused_does_nothing() {
        let rig = Rig::new();
        rig.deck.load_file(&fixture("wav.wav"), false).unwrap();
        rig.wait_until_loaded("wav");

        rig.deck.fade_out(Duration::from_millis(1));

        assert!(rig.events_within(Duration::from_millis(200)).is_empty());
        assert_eq!(rig.state()["currentSong"]["title"], "wav");
    }

    #[test]
    fn a_load_onto_a_playing_deck_is_refused_and_the_song_plays_on() {
        let rig = Rig::new();
        let song_id = rig.add_song(&fixture("opus.opus"), "Other");
        rig.deck.load_file(&fixture("wav.wav"), false).unwrap();
        rig.deck.play();
        rig.wait_for("play", |state| state["isPlaying"] == true);

        assert_eq!(
            rig.deck.load_file(&fixture("opus.opus"), false),
            Err(DeckError::Playing)
        );
        assert_eq!(rig.deck.load_song(&song_id), Err(DeckError::Playing));

        assert!(rig.deck.lock().loads.is_empty());
        std::thread::sleep(Duration::from_millis(300));
        let state = rig.state();
        assert_eq!(state["currentSong"]["title"], "wav");
        assert_eq!(state["isPlaying"], true);
        assert!(rig.events_within(Duration::from_millis(100)).is_empty());
    }

    #[test]
    fn a_load_that_replaces_swaps_the_song_of_a_playing_deck_and_plays_the_new_one_at_once() {
        let rig = Rig::new();
        rig.deck.load_file(&fixture("wav.wav"), false).unwrap();
        rig.deck.play();
        rig.wait_for("play", |state| state["position"].as_f64() > Some(0.3));

        rig.deck.load_file(&fixture("opus.opus"), true).unwrap();

        let state = rig.wait_until_loaded("opus");
        assert_eq!(state["isPlaying"], true);
        rig.wait_for("the new song to play from its start", |state| {
            state["position"]
                .as_f64()
                .is_some_and(|position| position > 0.15 && position < 1.0)
        });
        assert_eq!(rig.state()["isPlaying"], true);
        assert!(rig.deck.lock().loads.is_empty());
    }

    #[test]
    fn a_load_that_replaces_and_fails_leaves_the_playing_song_alone_and_says_why() {
        let rig = Rig::new();
        rig.deck.load_file(&fixture("wav.wav"), false).unwrap();
        rig.deck.play();
        rig.wait_for("play", |state| state["position"].as_f64() > Some(0.3));

        rig.deck.load_file(&fixture("bad/empty.mp3"), true).unwrap();

        assert_eq!(
            rig.wait_for_event("loadFailed"),
            json!({"reason": "empty", "file": "empty.mp3"})
        );
        let before = rig.position();
        rig.wait_for("the song to play on", |state| {
            state["position"]
                .as_f64()
                .is_some_and(|position| position > before + 0.2)
        });
        let state = rig.state();
        assert_eq!(state["currentSong"]["title"], "wav");
        assert_eq!(state["isPlaying"], true);
        assert!(!rig.deck.lock().play_when_loaded);
        assert!(rig.deck.lock().loads.is_empty());
    }

    #[test]
    fn a_load_that_replaces_ends_the_fade_of_a_fading_deck_and_the_new_song_plays_on() {
        let rig = Rig::new();
        rig.deck.load_file(&fixture("wav.wav"), false).unwrap();
        rig.deck.play();
        rig.wait_for("play", |state| state["isPlaying"] == true);
        rig.deck.fade_out(Duration::from_millis(800));

        rig.deck.load_file(&fixture("opus.opus"), true).unwrap();

        rig.wait_until_loaded("opus");
        std::thread::sleep(Duration::from_millis(1_000));
        let state = rig.state();
        assert_eq!(state["currentSong"]["title"], "opus");
        assert_eq!(state["isPlaying"], true);
        assert_eq!(rig.deck.player().faded(), 0);
    }

    #[test]
    fn a_load_to_play_now_onto_a_paused_deck_plays_the_new_song_from_its_start_at_once() {
        let rig = Rig::new();
        rig.deck.load_file(&fixture("wav.wav"), false).unwrap();
        rig.deck.play();
        rig.wait_for("play", |state| state["position"].as_f64() > Some(0.2));
        rig.deck.pause();
        rig.wait_for("pause", |state| state["isPlaying"] == false);

        rig.deck.load_file(&fixture("opus.opus"), true).unwrap();

        rig.wait_for("the new song to play", |state| {
            state["isPlaying"] == true && state["currentSong"]["title"] == "opus"
        });
        rig.wait_for("the new song to play from its start", |state| {
            state["position"]
                .as_f64()
                .is_some_and(|position| position > 0.15 && position < 1.0)
        });
    }

    #[test]
    fn a_load_to_play_now_onto_an_empty_deck_plays_the_song_at_once() {
        let rig = Rig::new();
        rig.wait_for("the deck", |state| !state.is_empty());

        rig.deck.load_file(&fixture("opus.opus"), true).unwrap();

        let state = rig.wait_for("the song to play", |state| {
            state["isPlaying"] == true && state["currentSong"]["title"] == "opus"
        });
        assert!(state["lastStartedAt"].as_u64().unwrap() > 0);
    }

    #[test]
    fn a_load_to_play_now_that_fails_leaves_the_song_of_a_paused_deck_paused_and_says_why() {
        let rig = Rig::new();
        rig.deck.load_file(&fixture("wav.wav"), false).unwrap();
        rig.wait_until_loaded("wav");

        rig.deck.load_file(&fixture("bad/empty.mp3"), true).unwrap();

        assert_eq!(
            rig.wait_for_event("loadFailed"),
            json!({"reason": "empty", "file": "empty.mp3"})
        );
        std::thread::sleep(Duration::from_millis(100));
        let state = rig.state();
        assert_eq!(state["currentSong"]["title"], "wav");
        assert_eq!(state["isPlaying"], false);
        assert!(!rig.deck.lock().play_when_loaded);
    }

    #[test]
    fn a_load_onto_a_fading_deck_is_refused() {
        let rig = Rig::new();
        rig.deck.load_file(&fixture("wav.wav"), false).unwrap();
        rig.deck.play();
        rig.wait_for("play", |state| state["isPlaying"] == true);

        rig.deck.fade_out(Duration::from_millis(1_000));

        assert_eq!(
            rig.deck.load_file(&fixture("opus.opus"), false),
            Err(DeckError::Playing)
        );
    }

    #[test]
    fn a_paused_deck_still_loads_and_the_new_song_waits_at_its_start() {
        let rig = Rig::new();
        rig.deck.load_file(&fixture("wav.wav"), false).unwrap();
        rig.deck.play();
        rig.wait_for("play", |state| state["position"].as_f64() > Some(0.2));
        rig.deck.pause();
        rig.wait_for("pause", |state| state["isPlaying"] == false);

        rig.deck.load_file(&fixture("opus.opus"), false).unwrap();

        let state = rig.wait_until_loaded("opus");
        assert_eq!(state["isPlaying"], false);
        rig.wait_past_the_next_position_publish();
        assert_eq!(rig.position(), 0.0);
    }

    #[test]
    fn a_deck_whose_song_ended_loads_again() {
        let rig = Rig::new();
        rig.deck.load_file(&fixture("wav.wav"), false).unwrap();
        rig.wait_until_loaded("wav");
        rig.deck.seek(Duration::from_millis(2_800));
        rig.wait_for("the seek", |state| state["position"] == 2.8);
        rig.deck.play();
        rig.wait_for_event("ended");

        rig.deck.load_file(&fixture("opus.opus"), false).unwrap();

        rig.wait_until_loaded("opus");
    }

    #[test]
    fn a_failed_load_keeps_the_song_and_says_why_in_the_deck_without_a_toast() {
        let rig = Rig::new();
        rig.deck.load_file(&fixture("wav.wav"), false).unwrap();
        rig.wait_until_loaded("wav");

        rig.deck
            .load_file(&fixture("bad/not-audio.mp3"), false)
            .unwrap();

        assert_eq!(
            rig.wait_for_event("loadFailed"),
            json!({"reason": "unsupported", "file": "not-audio.mp3"})
        );
        let state = rig.state();
        assert_eq!(state["currentSong"]["title"], "wav");
        assert_eq!(state["isReady"], true);
        let open_toasts = rig
            .entries()
            .into_iter()
            .find(|entry| entry.interface == toasts::INTERFACE)
            .map(|entry| entry.state["open"].clone());
        assert_eq!(open_toasts, Some(json!([])));
    }

    #[test]
    fn a_file_is_named_without_its_folder_and_a_path_without_a_name_in_full() {
        assert_eq!(
            file_name(Path::new("/music/shows/jingle.mp3")),
            "jingle.mp3"
        );
        assert_eq!(file_name(Path::new("/")), "/");
    }

    #[test]
    fn play_waiting_for_a_load_that_fails_is_dropped() {
        let rig = Rig::new();
        rig.deck.load_file(&fixture("wav.wav"), false).unwrap();
        rig.wait_until_loaded("wav");

        rig.deck
            .load_file(&fixture("bad/empty.mp3"), false)
            .unwrap();
        rig.deck.play();

        rig.wait_for_event("loadFailed");
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(rig.state()["isPlaying"], false);
    }

    #[test]
    fn positions_volumes_and_fades_out_of_range_are_refused() {
        assert_eq!(seek_position(1.5), Ok(Duration::from_millis(1_500)));
        for seconds in [-1.0, f64::NAN, f64::INFINITY] {
            assert!(matches!(
                seek_position(seconds),
                Err(DeckError::Invalid { .. })
            ));
        }
        assert_eq!(checked_volume(0.25), Ok(0.25));
        assert_eq!(checked_volume(1.2), Ok(1.2));
        assert_eq!(checked_volume(MAX_VOLUME), Ok(MAX_VOLUME as f32));
        for volume in [-0.1, MAX_VOLUME + 1e-9, 2.0, f64::NAN] {
            assert!(matches!(
                checked_volume(volume),
                Err(DeckError::Invalid { .. })
            ));
        }
        assert_eq!(fade_length(3_000), Ok(Duration::from_secs(3)));
        for duration_ms in [0, MAX_FADE_MS + 1] {
            assert!(matches!(
                fade_length(duration_ms),
                Err(DeckError::Invalid { .. })
            ));
        }
    }

    #[test]
    fn work_that_panics_answers_with_an_error() {
        let answer = tauri::async_runtime::block_on(blocking(|| -> Result<(), DeckError> {
            panic!("a bug in the decoder")
        }));

        assert!(matches!(answer, Err(DeckError::Failed { .. })));
    }

    #[test]
    fn without_an_engine_there_is_no_deck() {
        assert!(matches!(engine_deck(&None), Err(DeckError::NoEngine)));
    }
}
