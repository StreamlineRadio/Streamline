//! A deck (DECK-01), played by its player node into the master bus. Every Deck window has one, and
//! `Decks` keeps them. Its state is the instance of `streamline:deck@1` with the id of its window,
//! and the commands here drive it. It loads library songs by id, and other files only when the user
//! dropped them on its window.

use std::collections::VecDeque;
use std::mem;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::{Map, Value, json};
use specta::Type;
use streamline_audio::player::{MAX_VOLUME, PlayerHandle};
use streamline_audio::playhead::DECK_INTERFACE;
use streamline_core::store::Store;
use streamline_core::toasts::{Toast, Toasts};
use streamline_db::{Connection, songs};
use streamline_library::Library;
use streamline_media::{Deck, DeckEvent, DeckOutput, LoadError, SeekMode, SeekPoints};
use streamline_plugin_api::interfaces::{self, NOW_PLAYING_SOURCE};
use streamline_plugin_host::Sender;
use tauri::State;
use tokio::runtime::Handle;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::MissedTickBehavior;

use crate::decks::Decks;
use crate::file_drop::DroppedFiles;
use crate::plans::{PlanError, Plans, SongToStop};

/// How often the deck's events and state are looked at: a load that is ready starts playing at
/// most this late.
const PUMP_INTERVAL: Duration = Duration::from_millis(10);
const MAX_FADE_MS: u32 = 60_000;
/// How many seconds before the end of the song `nearEnd` comes. As long as a load may take, so one
/// that starts then is ready in time.
const NEAR_END_SEC: f64 = 10.0;
/// Song ids are 32 hex digits.
pub const MAX_SONG_ID_LENGTH: usize = 64;
/// The toast when the deck refuses loads until a read that hangs ends.
const TOO_MANY_HANGING: &str = "deck_too_many_hanging";

#[derive(Debug, PartialEq, Serialize, Type)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum DeckError {
    /// The app runs without an audio engine, so it has no deck.
    NoEngine,
    /// The deck a library song was on its way into went away before the song was in it.
    DeckGone,
    /// No Deck window of the active layout has this id, or the layout has no Deck window.
    NoDeck,
    /// No song in the library has this id.
    UnknownSong,
    /// The path is not one of the files of the last drops on a window.
    NotDropped,
    /// The deck is playing, and a load would cut the song that is on air. For a library song: every
    /// deck is.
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

/// Loads the library song with this id into the deck the Library picks: the first empty one, else
/// the first one that isn't playing, letters first. It waits at its start. When every deck plays,
/// the load is refused with `Playing`, so a song that is on air is never cut by accident. The file
/// of the song is checked too, so the Library shows it as missing when it is gone. Answers once the
/// song is in the deck, failed to load or made way for a newer one, or with `DeckGone` when the deck
/// went away first.
#[tauri::command]
pub async fn deck_load(
    decks: State<'_, Option<Arc<Decks>>>,
    library: State<'_, Arc<Library>>,
    song_id: String,
) -> Result<(), DeckError> {
    let decks = engine_decks(&decks)?;
    if song_id.len() > MAX_SONG_ID_LENGTH {
        return Err(DeckError::UnknownSong);
    }
    let request = decks.ask_for_library()?;
    let deck_gone = request.watch_deck();
    check_file(&library, &song_id);
    blocking(move || request.load_song(&song_id)).await?;
    match deck_gone.await {
        Ok(()) => Err(DeckError::DeckGone),
        // The load left the queue of the deck, which has answered it.
        Err(_) => Ok(()),
    }
}

/// Loads a file the user dropped on a Deck window into its deck, like `deck_load` does a library
/// song. With `play_now`, the new song plays as soon as it is ready, and a deck that is playing
/// doesn't refuse: its song plays until then. If the new one fails to load, the deck keeps what it
/// had.
#[tauri::command]
pub async fn deck_load_file(
    decks: State<'_, Option<Arc<Decks>>>,
    dropped: State<'_, Arc<DroppedFiles>>,
    deck_id: String,
    path: PathBuf,
    play_now: bool,
) -> Result<(), DeckError> {
    let deck = engine_decks(&decks)?.deck(&deck_id)?;
    if !dropped.contains(&path) {
        return Err(DeckError::NotDropped);
    }
    let request = deck.ask(play_now)?;
    blocking(move || request.load_file(&path)).await
}

/// Loads a library song the user dragged onto a Deck window into its deck, by the rules that
/// `deck_load_file` has for a file. The file of the song is checked too, as `deck_load` does.
#[tauri::command]
pub async fn deck_load_song(
    decks: State<'_, Option<Arc<Decks>>>,
    library: State<'_, Arc<Library>>,
    deck_id: String,
    song_id: String,
    play_now: bool,
) -> Result<(), DeckError> {
    let deck = engine_decks(&decks)?.deck(&deck_id)?;
    if song_id.len() > MAX_SONG_ID_LENGTH {
        return Err(DeckError::UnknownSong);
    }
    let request = deck.ask(play_now)?;
    check_file(&library, &song_id);
    blocking(move || request.load_song(&song_id)).await
}

/// Plays the song. While a song loads, it plays once it is ready.
#[tauri::command]
pub async fn deck_play(
    decks: State<'_, Option<Arc<Decks>>>,
    deck_id: String,
) -> Result<(), DeckError> {
    engine_decks(&decks)?.deck(&deck_id)?.play();
    Ok(())
}

#[tauri::command]
pub async fn deck_pause(
    decks: State<'_, Option<Arc<Decks>>>,
    deck_id: String,
) -> Result<(), DeckError> {
    engine_decks(&decks)?.deck(&deck_id)?.pause();
    Ok(())
}

/// Stops the song and goes back to its start.
#[tauri::command]
pub async fn deck_stop(
    decks: State<'_, Option<Arc<Decks>>>,
    deck_id: String,
) -> Result<(), DeckError> {
    engine_decks(&decks)?.deck(&deck_id)?.stop_song();
    Ok(())
}

/// Empties the deck at once, also while it plays.
#[tauri::command]
pub async fn deck_eject(
    decks: State<'_, Option<Arc<Decks>>>,
    deck_id: String,
) -> Result<(), DeckError> {
    engine_decks(&decks)?.deck(&deck_id)?.eject();
    Ok(())
}

/// Moves to `seconds` into the song, exactly. Past the end, the song ends.
#[tauri::command]
pub async fn deck_seek(
    decks: State<'_, Option<Arc<Decks>>>,
    deck_id: String,
    seconds: f64,
) -> Result<(), DeckError> {
    let deck = engine_decks(&decks)?.deck(&deck_id)?;
    deck.seek(seek_position(seconds)?);
    Ok(())
}

/// Linear gain, from 0 to 1.4125 (+3 dB). 1 is 0 dB.
#[tauri::command]
pub async fn deck_set_volume(
    decks: State<'_, Option<Arc<Decks>>>,
    deck_id: String,
    volume: f64,
) -> Result<(), DeckError> {
    let deck = engine_decks(&decks)?.deck(&deck_id)?;
    deck.set_volume(checked_volume(volume)?);
    Ok(())
}

/// Fades the song out over `duration_ms`, then empties the deck. A paused song plays while it
/// fades.
#[tauri::command]
pub async fn deck_fade_out(
    decks: State<'_, Option<Arc<Decks>>>,
    deck_id: String,
    duration_ms: u32,
) -> Result<(), DeckError> {
    let deck = engine_decks(&decks)?.deck(&deck_id)?;
    deck.fade_out(fade_length(duration_ms)?);
    Ok(())
}

/// So the Library shows the song as missing when its file is gone.
fn check_file(library: &Library, song_id: &String) {
    if library.check_files(std::slice::from_ref(song_id)).is_err() {
        tracing::debug!("the file of the song that loads is not checked: the queue is full");
    }
}

fn engine_decks(decks: &Option<Arc<Decks>>) -> Result<&Decks, DeckError> {
    decks.as_deref().ok_or(DeckError::NoEngine)
}

pub fn seek_position(seconds: f64) -> Result<Duration, DeckError> {
    Duration::try_from_secs_f64(seconds).map_err(|_| DeckError::Invalid {
        message: format!("{seconds} is not a position in seconds"),
    })
}

pub fn checked_volume(volume: f64) -> Result<f32, DeckError> {
    if (0.0..=MAX_VOLUME).contains(&volume) {
        Ok(volume as f32)
    } else {
        Err(DeckError::Invalid {
            message: format!("the volume is {volume}, not 0 to {MAX_VOLUME}"),
        })
    }
}

pub fn fade_length(duration_ms: u32) -> Result<Duration, DeckError> {
    if (1..=MAX_FADE_MS).contains(&duration_ms) {
        Ok(Duration::from_millis(duration_ms.into()))
    } else {
        Err(DeckError::Invalid {
            message: format!("the fade is {duration_ms} ms, not 1 to {MAX_FADE_MS}"),
        })
    }
}

/// Song lookups touch the disk. The work starts right away, also when nobody waits for it. A panic
/// in it answers with an error: a command that panicked would never answer, and the webview would
/// wait for it forever.
pub fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, DeckError> + Send + 'static,
) -> impl Future<Output = Result<T, DeckError>> + Send + 'static {
    let answer = tauri::async_runtime::spawn_blocking(work);
    async move {
        answer.await.unwrap_or_else(|err| {
            tracing::error!(?err, "the deck work panicked");
            Err(DeckError::Failed {
                message: "the deck stopped on an unexpected error".to_owned(),
            })
        })
    }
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
    /// `None` for a file that isn't in the library: the deck reads its tags with the load.
    song: Option<CurrentSong>,
    /// What the library says, for a file whose length the deck can't tell.
    duration_sec: Option<f64>,
}

/// A load the user or a module asked for and the deck has not answered yet.
struct PendingLoad {
    /// The state and the events have it as `loadId`: every load has its own, also of the same song.
    request_id: u64,
    by_module: bool,
    /// Whether the song plays as soon as it is ready.
    plays: bool,
    /// The library song it loads, from when it is asked for. `None` for a dropped file until its
    /// song is looked up, and for a file that is not in the library.
    song_id: Option<String>,
    /// The dropped file it loads, from when it is asked for. `None` for a library song.
    path: Option<PathBuf>,
    /// What the deck loads, with the id `Deck::load` gave it. `None` while the song is looked up.
    sent: Option<(u64, Load)>,
    /// Told when the deck goes away with this load on its way. See `LoadRequest::watch_deck`.
    deck_gone: Option<oneshot::Sender<()>>,
}

struct LoadedSong {
    path: PathBuf,
    request_id: u64,
    /// What `Deck::load` returned for it.
    load_id: u64,
    song: CurrentSong,
    duration_sec: Option<f64>,
    /// `nearEnd` went out, and the song didn't go back since.
    near_end: bool,
    /// The song is to play, but newer loads come first: it plays when they all fail.
    plays_if_loads_fail: bool,
}

/// The songs in a deck: library songs by id, and files by path. A file dropped on the deck keeps
/// no id, also once the library has it.
#[derive(Debug, Default, PartialEq)]
pub struct DeckSongs {
    pub song_ids: Vec<String>,
    pub paths: Vec<PathBuf>,
}

/// What every deck of the app shares.
pub struct DeckShared {
    pub store: Arc<Store>,
    pub toasts: Arc<Toasts>,
    /// A connection of its own to the database, for the song lookups of every deck.
    pub library: Mutex<Connection>,
    /// Holds the seek points of the analysed songs.
    pub cache_dir: PathBuf,
    pub plans: Plans,
}

pub struct DeckControl {
    shared: Arc<DeckShared>,
    /// The id of its Deck window, which is its instance in the store.
    instance: String,
    player: Arc<PlayerHandle>,
    inner: Mutex<Inner>,
    pump: Mutex<Option<JoinHandle<()>>>,
}

struct Inner {
    /// `None` once the deck has stopped. A stopped deck publishes nothing.
    deck: Option<Deck>,
    /// The title of its Deck window, which the toast of the app names.
    title: String,
    /// Its level in `streamline:meters@1`, once it plays in the engine.
    meter: Option<String>,
    /// The loads that are on their way, oldest first. A newer load cancels an older one that is
    /// still reading its file, and a cancelled load is never answered: the answer to a newer load
    /// drops it.
    loads: VecDeque<PendingLoad>,
    loads_asked: u64,
    /// `None` while the deck is empty: before the first load, and after a song ended or was ejected.
    song: Option<LoadedSong>,
    volume: f32,
    /// Milliseconds since the Unix epoch.
    last_started_at: Option<u64>,
    /// The planned starts of the player that a tick has taken in.
    planned_starts_seen: u64,
    /// The fields as last published, so only changes go out.
    published: Map<String, Value>,
    /// The same for `streamline:now-playing-source@1`.
    published_source: Map<String, Value>,
}

/// The deck's place for a load, taken when the user asks for it. Looking the song up can take a while
/// on a slow disk, and what the user does meanwhile counts for the load like it does for one that
/// the deck has. Dropping the request gives the place up.
pub struct LoadRequest {
    control: Arc<DeckControl>,
    id: u64,
}

impl LoadRequest {
    /// The `loadId` of the song once it is in the deck.
    pub fn id(&self) -> u64 {
        self.id
    }

    /// Notes in the deck's place for the load what it is going to load, so the deck can tell
    /// while it looks the song up.
    fn note(&self, note: impl FnOnce(&mut PendingLoad)) {
        if let Some(pending) = self
            .control
            .lock()
            .loads
            .iter_mut()
            .find(|load| load.request_id == self.id)
        {
            note(pending);
        }
    }

    /// Gets a message when the deck goes away with this load still on its way, and an error once the
    /// deck is done with the load in another way.
    pub fn watch_deck(&self) -> oneshot::Receiver<()> {
        let (deck_gone, watcher) = oneshot::channel();
        let mut inner = self.control.lock();
        if inner.deck.is_none() {
            let _ = deck_gone.send(());
        } else if let Some(pending) = inner
            .loads
            .iter_mut()
            .find(|load| load.request_id == self.id)
        {
            pending.deck_gone = Some(deck_gone);
        }
        watcher
    }

    pub fn load_song(self, song_id: &str) -> Result<(), DeckError> {
        self.note(|pending| pending.song_id = Some(song_id.to_owned()));
        let song = songs::get(&self.control.library(), song_id)
            .map_err(db_error)?
            .ok_or(DeckError::UnknownSong)?;
        self.load_library_song(song)
    }

    /// A dropped file that is in the library loads as that song, with its tags and seek points. The
    /// deck reads the tags of another one, so a file that hangs has one limit for its tags and audio.
    pub fn load_file(self, path: &Path) -> Result<(), DeckError> {
        self.note(|pending| pending.path = Some(path.to_path_buf()));
        let library_song = match path.to_str() {
            Some(path) => songs::get_by_path(&self.control.library(), path).map_err(db_error)?,
            None => None,
        };
        if let Some(song) = library_song {
            return self.load_library_song(song);
        }
        let load = Load {
            path: path.to_path_buf(),
            song: None,
            duration_sec: None,
        };
        self.send(load, None)
    }

    fn load_library_song(self, song: songs::Song) -> Result<(), DeckError> {
        let path = PathBuf::from(&song.path);
        let seek_points =
            streamline_media::read_seek_points(&self.control.shared.cache_dir, &song.id);
        let title = song.title.unwrap_or_else(|| file_name(&path));
        let load = Load {
            song: Some(CurrentSong {
                id: Some(song.id),
                title,
                artist: song.artist,
                album: song.album,
            }),
            path,
            duration_sec: song.duration_sec,
        };
        self.send(load, seek_points)
    }

    /// Hands the load to the deck, unless a newer one was faster: then this one is cancelled, and
    /// so is one for a deck that stopped meanwhile. One of a module fails here when the deck has no
    /// room for it, so it cancels no load of the user.
    fn send(self, load: Load, seek_points: Option<SeekPoints>) -> Result<(), DeckError> {
        let mut inner = self.control.lock();
        let Inner { deck, loads, .. } = &mut *inner;
        let Some(deck) = deck.as_ref() else {
            return Ok(());
        };
        let Some(index) = loads.iter().position(|load| load.request_id == self.id) else {
            return Ok(());
        };
        let pending = &mut loads[index];
        if pending.by_module && !deck.has_room_for_modules() {
            if let Some(pending) = loads.remove(index) {
                self.control
                    .load_failed(&mut inner, &pending, &load.path, LoadError::Busy);
            }
            return Ok(());
        }
        let load_id = match seek_points {
            Some(seek_points) => deck.load_with_seek_points(&load.path, Arc::new(seek_points)),
            None if load.song.is_none() => deck.load_with_metadata(&load.path),
            None => deck.load(&load.path),
        };
        pending.sent = Some((load_id, load));
        self.control
            .shared
            .plans
            .song_found(&self.control.player, self.id, load_id);
        if pending.plays {
            deck.hold_loads(false);
        }
        loads.retain(|load| load.sent.is_some() || load.request_id > self.id);
        Ok(())
    }
}

impl Drop for LoadRequest {
    fn drop(&mut self) {
        let mut inner = self.control.lock();
        inner
            .loads
            .retain(|load| load.sent.is_some() || load.request_id != self.id);
        self.control.update_plans(&inner);
        self.control.play_if_loads_failed(&mut inner);
    }
}

fn register_interfaces(store: &Store) {
    for (interface, schema) in interfaces::all() {
        store.register_interface(&interface.to_string(), schema);
    }
}

/// Says that the deck of the Deck window `instance` couldn't start. A deck that starts for it later
/// takes this back.
pub fn publish_start_failed(store: &Store, instance: &str) {
    register_interfaces(store);
    let state = Map::from_iter([("startFailed".to_owned(), json!(true))]);
    if let Err(err) = store.publish(instance, DECK_INTERFACE, state) {
        tracing::error!(?err, "the deck that did not start was not published");
    }
}

impl DeckControl {
    /// A deck for the Deck window with the id `instance` and `title`, on a deck whose thread has
    /// started. The engine plays `player()`.
    pub fn new(
        shared: Arc<DeckShared>,
        instance: impl Into<String>,
        title: impl Into<String>,
        (deck, output): (Deck, DeckOutput),
    ) -> Self {
        Self {
            shared,
            instance: instance.into(),
            player: Arc::new(PlayerHandle::new(output)),
            inner: Mutex::new(Inner {
                deck: Some(deck),
                title: title.into(),
                meter: None,
                loads: VecDeque::new(),
                loads_asked: 0,
                song: None,
                volume: 1.0,
                last_started_at: None,
                planned_starts_seen: 0,
                published: Map::new(),
                published_source: Map::new(),
            }),
            pump: Mutex::new(None),
        }
    }

    pub fn player(&self) -> Arc<PlayerHandle> {
        Arc::clone(&self.player)
    }

    /// The songs that are in the deck or on their way into it.
    pub fn songs(&self) -> DeckSongs {
        let inner = self.lock();
        let mut songs = DeckSongs::default();
        if let Some(loaded) = &inner.song {
            songs.song_ids.extend(loaded.song.id.clone());
            songs.paths.push(loaded.path.clone());
        }
        for load in &inner.loads {
            match &load.sent {
                Some((_, sent)) => {
                    songs
                        .song_ids
                        .extend(sent.song.as_ref().and_then(|song| song.id.clone()));
                    songs.paths.push(sent.path.clone());
                }
                None => {
                    songs.song_ids.extend(load.song_id.clone());
                    songs.paths.extend(load.path.clone());
                }
            }
        }
        songs
    }

    /// Puts the deck in the store with `meter`, the meter of its player in the engine, and looks
    /// at it every `PUMP_INTERVAL` from then on.
    pub fn start(self: &Arc<Self>, runtime: &Handle, meter: String) {
        register_interfaces(&self.shared.store);
        {
            let mut inner = self.lock();
            inner.meter = Some(meter);
            let silence = json!({"peak": [0.0, 0.0], "rms": [0.0, 0.0]});
            self.publish(
                DECK_INTERFACE,
                Map::from_iter([("level".to_owned(), silence)]),
            );
            self.publish_position(&inner, 0.0);
            self.publish_changes(&mut inner);
        }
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

    /// Stops looking at the deck and stops its thread. It publishes nothing from then on.
    pub fn stop(&self) {
        self.stop_pump();
        self.lock().deck = None;
        self.shared.plans.cancel_all(&self.player);
    }

    /// Stops the deck and takes its state out of the store, for a Deck window that left the
    /// layout. Its player must have left the engine first, which publishes its position until then.
    /// A command or a lookup that still runs finds a stopped deck, so the state never comes back.
    pub fn remove(&self) {
        self.stop_pump();
        let mut inner = self.lock();
        inner.deck = None;
        self.shared.plans.cancel_all(&self.player);
        for deck_gone in inner.loads.drain(..).filter_map(|load| load.deck_gone) {
            let _ = deck_gone.send(());
        }
        for interface in [DECK_INTERFACE, NOW_PLAYING_SOURCE] {
            self.shared.store.remove(&self.instance, interface);
        }
    }

    fn stop_pump(&self) {
        if let Some(pump) = self
            .pump
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            pump.abort();
        }
    }

    pub fn set_title(&self, title: &str) {
        title.clone_into(&mut self.lock().title);
    }

    /// No song, and no load on its way.
    pub fn is_empty(&self) -> bool {
        self.lock().is_empty()
    }

    /// Also while it fades out.
    pub fn is_playing(&self) -> bool {
        self.player.is_playing()
    }

    /// Takes a place for a load. A deck that is playing refuses it, unless it is to `play_now`:
    /// then the song plays on until the new one is ready. A load to `play_now` plays as soon as it
    /// is ready, and so does one that comes while the song before it was still to do so.
    pub fn ask(self: &Arc<Self>, play_now: bool) -> Result<LoadRequest, DeckError> {
        self.ask_in(&mut self.lock(), play_now, false)
    }

    /// The `loadId` of a load whose song is looked up.
    #[cfg(test)]
    pub(crate) fn looked_up_load(&self) -> Option<u64> {
        let inner = self.lock();
        let looked_up = inner.loads.iter().find(|load| load.song_id.is_some());
        looked_up.map(|load| load.request_id)
    }

    /// Like `ask` for a load that a module asks for, which doesn't play at once. `None` with
    /// `only_if_empty` when the deck isn't.
    pub fn ask_for_module(
        self: &Arc<Self>,
        only_if_empty: bool,
    ) -> Result<Option<LoadRequest>, DeckError> {
        let mut inner = self.lock();
        if only_if_empty && !inner.is_empty() {
            return Ok(None);
        }
        self.ask_in(&mut inner, false, true).map(Some)
    }

    fn ask_in(
        self: &Arc<Self>,
        inner: &mut Inner,
        play_now: bool,
        by_module: bool,
    ) -> Result<LoadRequest, DeckError> {
        if inner.deck.is_none() {
            return Err(DeckError::NoDeck);
        }
        if self.player.is_playing() && !play_now {
            return Err(DeckError::Playing);
        }
        inner.loads_asked += 1;
        let id = inner.loads_asked;
        let plays = play_now || inner.loads.iter().any(|load| load.plays);
        inner.loads.push_back(PendingLoad {
            request_id: id,
            by_module,
            plays,
            song_id: None,
            path: None,
            sent: None,
            deck_gone: None,
        });
        self.update_plans(inner);
        Ok(LoadRequest {
            control: Arc::clone(self),
            id,
        })
    }

    /// Plays the song. While loads are on their way the newest one plays once it is ready, and the
    /// song the deck has only when they all fail.
    pub fn play(&self) {
        let mut inner = self.lock();
        for load in &mut inner.loads {
            load.plays = true;
        }
        if let Some(song) = &mut inner.song {
            song.plays_if_loads_fail = true;
        }
        if let Some(deck) = &inner.deck {
            deck.hold_loads(false);
        }
        self.play_if_loads_failed(&mut inner);
        self.publish_changes(&mut inner);
    }

    pub fn pause(&self) {
        let mut inner = self.lock();
        cancel_starts(&mut inner);
        self.player.pause();
        self.publish_changes(&mut inner);
    }

    /// Stops the song and goes back to its start, also during a fade-out. A song on its way loads,
    /// and waits at its start.
    pub fn stop_song(&self) {
        let mut inner = self.lock();
        cancel_starts(&mut inner);
        let was_playing = self.player.is_playing();
        self.player.stop();
        if let Some(song) = &mut inner.song {
            song.near_end = false;
        }
        if let (Some(deck), Some(song)) = (&inner.deck, &inner.song) {
            deck.rewind_song(song.load_id);
            // The playhead publishes the position of a player until its last block, and then 0.
            if !was_playing {
                self.publish_position(&inner, 0.0);
            }
        }
        self.publish_changes(&mut inner);
    }

    /// Empties the deck at once: the song it has, also when it plays, and those on their way.
    pub fn eject(&self) {
        let mut inner = self.lock();
        let Some(deck) = &inner.deck else { return };
        self.player.stop();
        deck.unload();
        inner.loads.clear();
        inner.song = None;
        self.update_plans(&inner);
        self.publish_position(&inner, 0.0);
        self.publish_changes(&mut inner);
    }

    /// Moves the song the deck has, which is the one the user sees and hears, also while it fades
    /// out: a song on its way starts at its beginning. An empty deck moves the song on its way.
    pub fn seek(&self, position: Duration) {
        let inner = self.lock();
        let Some(deck) = &inner.deck else { return };
        if let Some(song) = &inner.song {
            // The playhead publishes where the deck is, so the deck must not go past the end.
            let end = song.duration_sec.map(Duration::from_secs_f64);
            let position = end.map_or(position, |end| position.min(end));
            deck.seek_song(song.load_id, position, SeekMode::Exact);
        } else if !inner.loads.is_empty() {
            deck.seek(position, SeekMode::Exact);
        }
    }

    pub fn set_volume(&self, volume: f32) {
        let mut inner = self.lock();
        self.player.set_volume(volume);
        inner.volume = volume;
        self.publish_changes(&mut inner);
    }

    /// Fades the song out, and starts a paused one to do so. A song on its way waits at its start,
    /// once the fade is over: the deck has the audio of one song, so the new one would cut the fade
    /// off.
    pub fn fade_out(&self, length: Duration) {
        let mut inner = self.lock();
        let plays = self.player.is_playing();
        if inner.song.is_none() || self.is_song_over(&inner) {
            return;
        }
        cancel_starts(&mut inner);
        let Some(deck) = &inner.deck else { return };
        deck.hold_loads(true);
        if plays {
            self.player.fade_out(length);
        } else {
            self.shared.plans.cancel_starts(&self.player);
            self.player.play_fading_out(length);
            inner.last_started_at = Some(now_ms());
        }
        self.publish_changes(&mut inner);
    }

    /// Plans for the module of `sender` that the song plays from `frame` of the engine on, and gives the
    /// number of the plan. A song that is on its way by then plays once it is ready. What starts the
    /// song before that takes the plan back. A frame that is over counts as the next one.
    pub fn play_at(&self, frame: u64, sender: Sender) -> Result<u64, PlanError> {
        let inner = self.lock();
        self.song_to_plan(&inner)?;
        self.shared.plans.play_at(&self.player, frame, sender)
    }

    /// Like `play_at`, for a stop: the song fades out over `fade` from `frame` on, and the deck is empty
    /// after that. Without a fade, the frame before `frame` is the last one that is heard. The plan goes
    /// when the song that it is for leaves the deck.
    pub fn stop_at(&self, frame: u64, fade: Duration, sender: Sender) -> Result<u64, PlanError> {
        let inner = self.lock();
        let song = self.song_to_plan(&inner)?;
        self.shared
            .plans
            .stop_at(&self.player, song, frame, fade, sender)
    }

    /// Takes back a plan of the module of `sender`. False when there is none that waits for its frame or
    /// its song.
    pub fn cancel_plan(&self, plan: u64, sender: &Sender) -> bool {
        self.shared.plans.cancel(&self.player, plan, sender)
    }

    /// The song that a stop is for when it is planned now: the one that plays, or else the newest one on
    /// its way, or else the one that rests in the deck.
    fn song_to_plan(&self, inner: &Inner) -> Result<SongToStop, PlanError> {
        if inner.deck.is_none() {
            return Err(PlanError::Unavailable);
        }
        // A planned start that no tick has taken in can play a song that isn't in `song` yet.
        let plays =
            self.player.is_playing() && self.player.planned_starts() == inner.planned_starts_seen;
        let loaded = inner.song.as_ref().filter(|_| !self.is_song_over(inner));
        let loaded = loaded.map(|song| SongToStop {
            request_id: song.request_id,
            load_id: Some(song.load_id),
        });
        let on_its_way = inner.loads.back().map(|load| SongToStop {
            request_id: load.request_id,
            load_id: load.sent.as_ref().map(|(load_id, _)| *load_id),
        });
        let song = if plays {
            loaded.or(on_its_way)
        } else {
            on_its_way.or(loaded)
        };
        song.ok_or(PlanError::NoSong)
    }

    /// A song that ended or faded out leaves with the next tick, and doesn't play again. The fade-out of
    /// the song before it can be over only after it came in.
    fn is_song_over(&self, inner: &Inner) -> bool {
        let last_song_over = self.player.last_song_over();
        inner
            .song
            .as_ref()
            .is_some_and(|song| song.load_id == last_song_over)
    }

    /// For when a song came or went, or is on its way. A planned start waits for a song that is looked
    /// up, as it does for one that the deck loads, and a planned stop goes with its song.
    fn update_plans(&self, inner: &Inner) {
        let is_looked_up = inner.loads.iter().any(|load| load.sent.is_none());
        self.player.expect_song(is_looked_up);
        let loads = inner.loads.iter().map(|load| load.request_id);
        let songs: Vec<u64> = loads
            .chain(inner.song.as_ref().map(|song| song.request_id))
            .collect();
        self.shared
            .plans
            .cancel_stops_of_gone_songs(&self.player, |id| songs.contains(&id));
    }

    fn start_playing(&self, inner: &mut Inner) {
        if self.is_song_over(inner) {
            return;
        }
        self.shared.plans.cancel_starts(&self.player);
        self.player.cancel_fade();
        self.player.play();
        inner.last_started_at = Some(now_ms());
    }

    /// Starts the song that waited for loads, once none is left.
    fn play_if_loads_failed(&self, inner: &mut Inner) {
        if inner.loads.is_empty()
            && let Some(song) = &mut inner.song
            && mem::take(&mut song.plays_if_loads_fail)
            && !self.player.is_playing()
        {
            self.start_playing(inner);
        }
    }

    /// Takes in what the deck and the player did since the last tick, and publishes what changed.
    fn tick(&self) {
        self.shared.plans.drop_ended();
        let mut inner = self.lock();
        // Before the events, so the song that the planned start found is in them.
        let planned_starts = self.player.planned_starts();
        let Some(deck) = &inner.deck else { return };
        let events: Vec<DeckEvent> = deck.events().try_iter().collect();
        if planned_starts != mem::replace(&mut inner.planned_starts_seen, planned_starts) {
            inner.last_started_at = Some(now_ms());
        }
        // Before the events, so that a song that ended before the next one loaded gets its `ended`.
        if self.is_song_over(&inner)
            && let Some(song) = inner.song.take()
        {
            if inner.loads.is_empty() {
                // A play can have come in just as it ended. No other song can play now.
                self.player.pause();
            }
            self.player.forget_fade_out();
            self.publish_position(&inner, 0.0);
            // The queue answers `ended` with the next song, so the deck is empty first.
            self.publish_changes(&mut inner);
            self.emit(&inner, "ended", json!({"loadId": song.request_id}));
        }
        // Before the events too: a song that they bring is at its start only from the next block.
        self.look_for_the_end(&mut inner);
        for event in events {
            self.take_in(&mut inner, event);
        }
        self.update_plans(&inner);
        if !self.player.is_playing()
            && let Some(deck) = &inner.deck
        {
            deck.hold_loads(false);
        }
        self.publish_changes(&mut inner);
    }

    /// Says it once when the song that plays comes near its end, and again when it does after it
    /// went back.
    fn look_for_the_end(&self, inner: &mut Inner) {
        // Until the song is back at its start, its position is the one from before.
        if !self.player.is_playing() || is_rewinding(inner) {
            return;
        }
        let Some(song) = &mut inner.song else { return };
        let Some(duration_sec) = song.duration_sec else {
            return;
        };
        let remaining = (duration_sec - self.player.position().as_secs_f64()).max(0.0);
        let near_end = remaining <= NEAR_END_SEC;
        if !mem::replace(&mut song.near_end, near_end) && near_end {
            let payload = json!({"loadId": song.request_id, "remaining": remaining});
            self.emit(inner, "nearEnd", payload);
        }
    }

    fn take_in(&self, inner: &mut Inner, event: DeckEvent) {
        match event {
            DeckEvent::Loaded {
                load_id,
                duration,
                metadata,
                ..
            } => {
                let Some((pending, load)) = answered(&mut inner.loads, load_id) else {
                    return;
                };
                let metadata = metadata.unwrap_or_default();
                inner.song = Some(LoadedSong {
                    path: load.path,
                    request_id: pending.request_id,
                    load_id,
                    song: load.song.unwrap_or(CurrentSong {
                        id: None,
                        title: metadata.title,
                        artist: metadata.artist,
                        album: metadata.album,
                    }),
                    duration_sec: duration
                        .map(|duration| duration.as_secs_f64())
                        .or(load.duration_sec)
                        .or(metadata.duration_sec),
                    near_end: false,
                    plays_if_loads_fail: pending.plays,
                });
                self.publish_position(inner, 0.0);
                if !pending.plays {
                    // Only a fade-out that came in as the songs switched leaves it playing, and a
                    // planned start.
                    self.player.pause_unless_planned(load_id);
                } else if inner.loads.is_empty() || self.player.is_playing() {
                    self.start_playing(inner);
                }
            }
            DeckEvent::LoadFailed {
                load_id,
                path,
                reason,
            } => {
                // One that failed as it was ejected is nobody's any more.
                let Some((pending, _)) = answered(&mut inner.loads, load_id) else {
                    return;
                };
                // The deck can answer just as a newer load takes the place of this one.
                if inner.loads.iter().any(|load| load.sent.is_some()) {
                    return;
                }
                self.load_failed(inner, &pending, &path, reason);
            }
            // A seek that lands as the song ends, or after it, is for a song the deck no longer has.
            // One from before a stop is over too: the song is on its way to its start.
            DeckEvent::Seeked { position } => {
                let Some(song) = &inner.song else { return };
                if position.is_zero() || !is_rewinding(inner) {
                    let position_sec = position.as_secs_f64();
                    // A seek of a song on its way can go past the end, which isn't known by then.
                    let end_sec = song.duration_sec.unwrap_or(position_sec);
                    self.publish_position(inner, position_sec.min(end_sec));
                }
            }
        }
    }

    fn load_failed(&self, inner: &mut Inner, load: &PendingLoad, path: &Path, reason: LoadError) {
        // Besides the deck's own message: no song loads now, also one from the library with no deck
        // window open. After a load of a module the user still can load.
        if reason == LoadError::Busy && !load.by_module {
            self.shared
                .toasts
                .raise(Toast::warning(TOO_MANY_HANGING).param("deck", inner.title.clone()));
        }
        self.play_if_loads_failed(inner);
        // An earlier load may just have put its song in. It goes out first, so it doesn't pass for a
        // song that came after the failure.
        self.publish_changes(inner);
        self.emit(
            inner,
            "loadFailed",
            json!({
                "loadId": load.request_id,
                "reason": reason.reason(),
                "file": file_name(path),
                "byModule": load.by_module,
            }),
        );
    }

    fn publish_changes(&self, inner: &mut Inner) {
        let Some(deck) = inner.deck.as_ref() else {
            return;
        };
        let is_playing = self.player.is_playing();
        // After `is_playing`. The song that a planned start found may not be in `song` yet: the next
        // tick shows them together.
        if self.player.planned_starts() != inner.planned_starts_seen {
            return;
        }
        let loaded = inner.song.as_ref();
        let state = json!({
            "currentSong": loaded.map(|loaded| &loaded.song),
            "duration": loaded.and_then(|loaded| loaded.duration_sec),
            "isReady": loaded.is_some() && deck.is_ready(),
            "isPlaying": is_playing,
            "endsAt": loaded.and_then(|_| self.player.ends_at()),
            "isBuffering": loaded.is_some() && deck.is_buffering(),
            "volume": inner.volume,
            "acceptsFromQueue": false,
            "lastStartedAt": inner.last_started_at,
            "loadId": loaded.map(|loaded| loaded.request_id),
            "loadingFile": loading_file(&inner.loads),
            "meter": inner.meter,
            "startFailed": false,
        });
        let source = json!({
            "nowPlaying": loaded.map(|loaded| json!({
                "title": loaded.song.title,
                "artist": loaded.song.artist,
                "album": loaded.song.album,
            })),
            "isPlaying": state["isPlaying"],
            "lastStartedAt": inner.last_started_at,
            // A window has no setting for it yet.
            "sendMetadata": true,
        });
        self.publish(DECK_INTERFACE, changes(&mut inner.published, state));
        self.publish(
            NOW_PLAYING_SOURCE,
            changes(&mut inner.published_source, source),
        );
    }

    fn publish(&self, interface: &str, changes: Map<String, Value>) {
        if changes.is_empty() {
            return;
        }
        if let Err(err) = self
            .shared
            .store
            .publish(&self.instance, interface, changes)
        {
            tracing::error!(?err, interface, "the state of a deck was not published");
        }
    }

    /// While the song plays, the playhead publishes the position. A load or a seek while it is
    /// paused move it here, and so does an end, which the playhead also rests at 0.
    fn publish_position(&self, inner: &Inner, seconds: f64) {
        if inner.deck.is_none() {
            return;
        }
        let position = Map::from_iter([("position".to_owned(), json!(seconds))]);
        self.publish(DECK_INTERFACE, position);
    }

    fn emit(&self, inner: &Inner, event: &str, payload: Value) {
        if inner.deck.is_none() {
            return;
        }
        if let Err(err) = self
            .shared
            .store
            .emit(&self.instance, DECK_INTERFACE, event, payload)
        {
            tracing::error!(?err, event, "a deck event was not sent");
        }
    }

    fn library(&self) -> MutexGuard<'_, Connection> {
        self.shared
            .library
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Inner {
    fn is_empty(&self) -> bool {
        self.song.is_none() && self.loads.is_empty()
    }
}

/// The fields of the state that are not what was published last, which they are from then on.
fn changes(published: &mut Map<String, Value>, state: Value) -> Map<String, Value> {
    let Value::Object(mut fields) = state else {
        return Map::new();
    };
    fields.retain(|field, value| published.get(field) != Some(value));
    published.extend(fields.clone());
    fields
}

/// Whether the song is on its way back to its start after a stop.
fn is_rewinding(inner: &Inner) -> bool {
    inner.deck.as_ref().is_some_and(Deck::is_rewinding)
}

/// The user stopped the deck: what is on its way loads, but waits at its start.
fn cancel_starts(inner: &mut Inner) {
    for load in &mut inner.loads {
        load.plays = false;
    }
    if let Some(song) = &mut inner.song {
        song.plays_if_loads_fail = false;
    }
}

/// Takes the load the deck answered, with what it loaded, and drops the older ones a newer load
/// cancelled before it. The path can't tell them apart: the same file can be loaded twice. `None` for
/// a load that was ejected.
fn answered(loads: &mut VecDeque<PendingLoad>, load_id: u64) -> Option<(PendingLoad, Load)> {
    let index = loads
        .iter()
        .position(|load| matches!(&load.sent, Some((id, _)) if *id == load_id))?;
    let mut answered = loads.drain(..=index).next_back()?;
    let (_, load) = answered.sent.take()?;
    Some((answered, load))
}

/// The name of the file the deck loads: that of the newest load it was handed. A newer load that is
/// still looked up hasn't taken its place yet.
fn loading_file(loads: &VecDeque<PendingLoad>) -> Option<String> {
    loads
        .iter()
        .rev()
        .find_map(|load| load.sent.as_ref())
        .map(|(_, load)| file_name(&load.path))
}

pub fn file_name(path: &Path) -> String {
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
pub(crate) mod tests {
    use std::time::Instant;

    use streamline_broadcast::audio::RunningEngine;
    use streamline_broadcast::test_host::null_engine;
    use streamline_core::store::{QUEUE_CAPACITY, StoreMessage, Subscription};
    use streamline_core::toasts::{self, Toasts};
    use streamline_media::{Clock, ReadGate};

    use super::*;

    /// The id of the deck's window, which is its instance in the store.
    const INSTANCE: &str = "deck-a";

    const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../fixtures/audio");
    const WAIT: Duration = Duration::from_secs(10);
    /// How long a position holds still before it counts as at rest. The last publish after a
    /// pause waits for the render thread and for the next 30 Hz tick, and a slow machine delays
    /// both.
    const REST: Duration = Duration::from_millis(500);
    /// A fade that still runs when a load is ready, also on a slow machine: a test waits at most
    /// `WAIT` for the load.
    const FADE_OUTLASTS_A_LOAD: Duration = Duration::from_secs(15);

    pub(crate) fn fixture(name: &str) -> PathBuf {
        Path::new(FIXTURES).join(name)
    }

    /// Writes 30 s of silence as `{name}.wav`, for the tests in which the song must not end.
    pub(crate) fn long_song(directory: &Path, name: &str) -> PathBuf {
        write_song(directory, name, 8_000, &[0], 30 * 8_000)
    }

    /// Writes a mono song as `{name}.wav`, which has these samples so many times.
    pub(crate) fn write_song(
        directory: &Path,
        name: &str,
        rate: u32,
        samples: &[i16],
        times: usize,
    ) -> PathBuf {
        let samples: Vec<u8> = samples.iter().flat_map(|it| it.to_le_bytes()).collect();
        let data = samples.repeat(times);
        let data_bytes = data.len() as u32;
        let path = directory.join(format!("{name}.wav"));
        let mut wav = Vec::new();
        wav.extend(b"RIFF");
        wav.extend((36 + data_bytes).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16_u32.to_le_bytes());
        wav.extend(1_u16.to_le_bytes());
        wav.extend(1_u16.to_le_bytes());
        wav.extend(rate.to_le_bytes());
        wav.extend((rate * 2).to_le_bytes());
        wav.extend(2_u16.to_le_bytes());
        wav.extend(16_u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend(data_bytes.to_le_bytes());
        wav.extend(data);
        std::fs::write(&path, wav).unwrap();
        path
    }

    fn load_of(path: &Path) -> Load {
        Load {
            path: path.to_path_buf(),
            song: Some(CurrentSong {
                id: None,
                title: file_name(path),
                artist: None,
                album: None,
            }),
            duration_sec: None,
        }
    }

    /// Puts the file in the library of the database at `database`, and returns its song id.
    pub(crate) fn add_song(database: &Path, path: &Path, title: &str) -> String {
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
            analysis_failed_key: None,
            artwork_key: None,
        };
        songs::upsert(&streamline_db::open(database).unwrap(), &song).unwrap();
        song.id
    }

    /// A deck in an engine on the null backend, which plays in real time without a device.
    struct Rig {
        directory: tempfile::TempDir,
        runtime: tokio::runtime::Runtime,
        store: Arc<Store>,
        deck: Arc<DeckControl>,
        engine: RunningEngine,
        subscription: Subscription,
    }

    impl Rig {
        fn new() -> Self {
            Self::with_clock(Arc::new(Instant::now))
        }

        fn with_clock(clock: Clock) -> Self {
            Self::with_media_deck(Deck::with_clock(Arc::new(ReadGate::new()), clock).unwrap())
        }

        fn with_media_deck(media_deck: (Deck, DeckOutput)) -> Self {
            let directory = tempfile::tempdir().unwrap();
            let store = Arc::new(Store::new(1));
            let toasts = Arc::new(Toasts::new(Arc::clone(&store)));
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_time()
                .build()
                .unwrap();
            let engine = null_engine(&store, &toasts);
            let shared = Arc::new(DeckShared {
                store: Arc::clone(&store),
                toasts: Arc::clone(&toasts),
                library: Mutex::new(
                    streamline_db::open(&directory.path().join("streamline.db")).unwrap(),
                ),
                cache_dir: directory.path().join("cache"),
                plans: Plans::new(engine.scheduler()),
            });
            let deck = Arc::new(DeckControl::new(shared, INSTANCE, "A", media_deck));
            let player = engine.new_player(INSTANCE, deck.player());
            engine.set_players(vec![player.clone()]);
            let subscription = store.subscribe(QUEUE_CAPACITY);
            deck.start(runtime.handle(), player.meter());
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
            add_song(&self.directory.path().join("streamline.db"), path, title)
        }

        fn entries(&self) -> Vec<streamline_core::store::StoreEntry> {
            let subscription = self.store.subscribe(1);
            match self.runtime.block_on(subscription.messages()).remove(0) {
                StoreMessage::Snapshot { entries, .. } => entries,
                other => panic!("expected a snapshot, got {other:?}"),
            }
        }

        fn open_toasts(&self) -> Value {
            self.entries()
                .into_iter()
                .find(|entry| entry.interface == toasts::INTERFACE)
                .map(|entry| entry.state["open"].clone())
                .unwrap()
        }

        fn state(&self) -> Map<String, Value> {
            self.entries()
                .into_iter()
                .find(|entry| entry.instance == INSTANCE && entry.interface == DECK_INTERFACE)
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

        /// Waits until the position has held still for `REST`, and returns it. The deck reports a
        /// pause at once, but the playhead's last publish, the one that says where it rests,
        /// comes after the render thread has stopped and the next 30 Hz tick has run.
        fn wait_for_the_position_to_rest(&self) -> f64 {
            let deadline = Instant::now() + WAIT;
            let mut resting = self.position();
            let mut held_since = Instant::now();
            while held_since.elapsed() < REST {
                assert!(
                    Instant::now() < deadline,
                    "the position did not come to rest: {resting}"
                );
                std::thread::sleep(Duration::from_millis(5));
                let position = self.position();
                if position != resting {
                    resting = position;
                    held_since = Instant::now();
                }
            }
            resting
        }

        /// Loads the file without reading its tags first, so that two loads follow each other
        /// closer than the deck needs to read the start of a file.
        fn load_without_tags(&self, path: &Path) {
            let request = self.deck.ask(false).unwrap();
            request.send(load_of(path), None).unwrap();
        }

        /// Drops the file on the deck, with Shift held to `play_now`.
        fn drop_file(&self, path: &Path, play_now: bool) -> Result<(), DeckError> {
            self.deck.ask(play_now)?.load_file(path)
        }

        fn load_song(&self, song_id: &str) -> Result<(), DeckError> {
            self.deck.ask(false)?.load_song(song_id)
        }

        /// Plays a 30 s song from 10 s, further than a fixture that starts after it can get.
        fn play_long_song_from_ten_seconds(&self) {
            self.play_long_song_from_ten_seconds_with(|| self.deck.play());
        }

        fn play_long_song_from_ten_seconds_with(&self, play: impl Fn()) {
            self.drop_file(&long_song(self.directory.path(), "long"), false)
                .unwrap();
            self.wait_until_loaded("long");
            self.deck.seek(Duration::from_secs(10));
            self.wait_for("the seek", |state| state["position"] == 10.0);
            play();
            self.wait_for("play", |state| state["position"].as_f64() > Some(10.05));
        }

        /// Has the engine start the song of the deck as soon as it can, like the plan of a module does.
        fn start_by_a_plan(&self) {
            let player = self.deck.player();
            let scheduler = self.engine.scheduler();
            scheduler
                .with(|scheduler| scheduler.play_at(&player, 0))
                .unwrap()
                .unwrap();
        }

        /// The same for a stop of the song of the load `song`.
        fn stop_by_a_plan(&self, song: u64, fade: Duration) {
            let player = self.deck.player();
            let scheduler = self.engine.scheduler();
            scheduler
                .with(|scheduler| scheduler.stop_at(&player, Some(song), 0, fade))
                .unwrap()
                .unwrap();
        }

        fn wait_until_faded(&self) {
            let deadline = Instant::now() + WAIT;
            while self.deck.player().faded() == 0 {
                assert!(Instant::now() < deadline, "the song does not fade out");
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        /// Stops taking in what the deck answers, until the test calls `tick_until`.
        fn stop_the_pump(&self) {
            let pump = self.deck.pump.lock().unwrap().take().unwrap();
            pump.abort();
            let _ = self.runtime.block_on(pump);
        }

        /// Waits for what the deck answers next, which the deck control then never hears of.
        fn next_deck_event(&self) -> DeckEvent {
            let inner = self.deck.lock();
            let deck = inner.deck.as_ref().unwrap();
            deck.events().recv_timeout(WAIT).unwrap()
        }

        fn tick_until(&self, what: &str, condition: impl Fn() -> bool) {
            let deadline = Instant::now() + WAIT;
            while !condition() {
                assert!(Instant::now() < deadline, "timed out waiting for {what}");
                std::thread::sleep(Duration::from_millis(5));
                self.deck.tick();
            }
        }

        fn assert_plays_from_its_start(&self, title: &str) {
            self.wait_for(title, |state| {
                state["isPlaying"] == true
                    && state["currentSong"]["title"] == title
                    && state["position"]
                        .as_f64()
                        .is_some_and(|position| position > 0.15 && position < 5.0)
            });
            assert!(self.deck.lock().loads.is_empty());
        }

        /// Fades the song out in a moment, which a fade that still runs would prevent.
        fn assert_no_fade_runs(&self) {
            assert_eq!(self.deck.player().faded(), 0);
            self.deck.fade_out(Duration::from_millis(1));
            self.wait_until_faded();
        }

        fn assert_stays_at_the_start(&self) {
            for _ in 0..60 {
                assert_eq!(self.position(), 0.0);
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        fn assert_waits_at_its_start(&self, title: &str) {
            self.wait_until_loaded(title);
            self.wait_past_the_next_position_publish();
            let state = self.state();
            assert_eq!(state["currentSong"]["title"], title);
            assert_eq!(state["isPlaying"], false);
            assert_eq!(state["position"], 0.0);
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
                            if instance == INSTANCE && event == name
                    );
                    seen.push(message);
                    if found {
                        return seen;
                    }
                }
            }
        }

        /// The events the store sent within `window`, each with its payload.
        fn events_within(&self, window: Duration) -> Vec<(String, Value)> {
            let mut events = Vec::new();
            let deadline = Instant::now() + window;
            while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
                let Ok(messages) = self.runtime.block_on(async {
                    tokio::time::timeout(remaining, self.subscription.messages()).await
                }) else {
                    break;
                };
                for message in messages {
                    if let StoreMessage::Event { event, payload, .. } = message {
                        events.push((event, payload));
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
        assert_eq!(state["loadId"], Value::Null);
        assert_eq!(state["loadingFile"], Value::Null);
        assert_eq!(state["position"], 0.0);
    }

    #[test]
    fn a_file_that_loaded_is_no_longer_loading() {
        let rig = Rig::new();

        rig.drop_file(&fixture("wav.wav"), false).unwrap();

        assert_eq!(rig.wait_until_loaded("wav")["loadingFile"], Value::Null);
    }

    #[test]
    fn every_load_has_a_load_id_of_its_own_also_of_the_same_song() {
        let rig = Rig::new();
        rig.drop_file(&fixture("wav.wav"), false).unwrap();
        let first = rig.wait_until_loaded("wav")["loadId"].clone();
        assert!(first.as_u64().is_some(), "{first:?}");

        rig.drop_file(&fixture("wav.wav"), false).unwrap();

        rig.wait_for("the second load", |state| {
            state["currentSong"]["title"] == "wav"
                && state["loadId"].as_u64().is_some()
                && state["loadId"] != first
        });
    }

    #[test]
    fn a_library_song_loads_paused_at_its_start_with_its_tags_and_the_length_the_file_has() {
        let rig = Rig::new();
        let song_id = rig.add_song(&fixture("wav.wav"), "Fixture");

        rig.load_song(&song_id).unwrap();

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
    fn the_deck_names_the_songs_it_has_and_the_ones_on_their_way_into_it() {
        let rig = Rig::new();
        let loaded = rig.add_song(&fixture("wav.wav"), "Loaded");
        let loading = rig.add_song(&fixture("opus.opus"), "Loading");
        assert_eq!(rig.deck.songs(), DeckSongs::default());

        rig.load_song(&loaded).unwrap();
        rig.wait_until_loaded("Loaded");
        assert_eq!(
            rig.deck.songs(),
            DeckSongs {
                song_ids: vec![loaded.clone()],
                paths: vec![fixture("wav.wav")]
            }
        );

        rig.stop_the_pump();
        rig.load_song(&loading).unwrap();
        rig.load_without_tags(&fixture("flac.flac"));
        assert_eq!(
            rig.deck.songs(),
            DeckSongs {
                song_ids: vec![loaded, loading],
                paths: vec![
                    fixture("wav.wav"),
                    fixture("opus.opus"),
                    fixture("flac.flac")
                ]
            }
        );
    }

    #[test]
    fn the_deck_names_a_dropped_file_by_its_path_from_when_it_is_asked_for() {
        let rig = Rig::new();
        let dropped = fixture("opus.opus");
        let library = rig.deck.library();

        let deck = Arc::clone(&rig.deck);
        let path = dropped.clone();
        let dropping = std::thread::spawn(move || deck.ask(false)?.load_file(&path));
        rig.tick_until("the dropped file", || {
            rig.deck.songs().paths == std::slice::from_ref(&dropped)
        });
        assert!(rig.deck.songs().song_ids.is_empty());

        drop(library);
        dropping.join().unwrap().unwrap();
    }

    #[test]
    fn an_unknown_song_id_loads_nothing() {
        let rig = Rig::new();

        assert_eq!(rig.load_song("no-such-song"), Err(DeckError::UnknownSong));
    }

    #[test]
    fn a_file_that_is_not_in_the_library_loads_with_the_title_from_its_name() {
        let rig = Rig::new();

        rig.drop_file(&fixture("opus.opus"), false).unwrap();

        let state = rig.wait_until_loaded("opus");
        assert_eq!(state["currentSong"]["id"], Value::Null);
    }

    /// Windows has no named pipes in the file system, so the tests of the deck itself cover it.
    #[cfg(unix)]
    mod hung_drops {
        use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
        use std::sync::mpsc;

        use super::*;

        /// A clock that stands still until the returned flag is set. From then on each reading is
        /// the limit of a load later than the one before, so a load hits its limit also when the
        /// deck reads its start after the flag was set.
        fn limit_clock() -> (Clock, Arc<AtomicBool>) {
            let limit_passed = Arc::new(AtomicBool::new(false));
            let readings_past_the_flag = AtomicU32::new(1);
            let start = Instant::now();
            let clock: Clock = Arc::new({
                let limit_passed = Arc::clone(&limit_passed);
                move || match limit_passed.load(Ordering::Relaxed) {
                    true => {
                        let readings = readings_past_the_flag.fetch_add(1, Ordering::Relaxed);
                        start + Duration::from_secs(10) * readings
                    }
                    false => start,
                }
            });
            (clock, limit_passed)
        }

        /// A deck whose loads all hit their limit once `give_up` is called, and a file that hangs: a
        /// named pipe that nothing writes to.
        struct HungDrop {
            rig: Rig,
            file: PathBuf,
            limit_passed: Arc<AtomicBool>,
        }

        impl HungDrop {
            fn new() -> Self {
                let (clock, limit_passed) = limit_clock();
                let rig = Rig::with_clock(clock);
                let file = rig.directory.path().join("hung.wav");
                let mkfifo = std::process::Command::new("mkfifo").arg(&file).status();
                assert!(mkfifo.unwrap().success());
                Self {
                    rig,
                    file,
                    limit_passed,
                }
            }

            /// Drops the file that hangs, and waits until the deck is at it.
            fn drop_it(&self, play_now: bool) {
                self.rig.drop_file(&self.file, play_now).unwrap();
                self.rig
                    .wait_for("the load", |state| state["isReady"] == false);
            }

            fn give_up(&self) {
                let load_id = self.rig.deck.lock().loads_asked;
                self.limit_passed.store(true, Ordering::Relaxed);
                assert_eq!(
                    self.rig.wait_for_event("loadFailed"),
                    json!({"loadId": load_id, "reason": "unreadable", "file": "hung.wav", "byModule": false})
                );
            }

            /// Another file that hangs, next to the first.
            fn another(&self, name: &str) -> PathBuf {
                let file = self.rig.directory.path().join(name);
                let mkfifo = std::process::Command::new("mkfifo").arg(&file).status();
                assert!(mkfifo.unwrap().success());
                file
            }

            fn wait_until_loading(&self, file: &str) -> Map<String, Value> {
                self.rig
                    .wait_for(file, |state| state["loadingFile"] == file)
            }

            /// Writes `bytes` to the reads that wait on the file. False when none waits.
            fn write_to_waiting_reads(&self, bytes: &[u8]) -> bool {
                use std::io::Write;
                use std::os::unix::fs::OpenOptionsExt;

                // A plain open would wait for a read.
                let writer = std::fs::OpenOptions::new()
                    .write(true)
                    .custom_flags(libc::O_NONBLOCK)
                    .open(&self.file);
                writer.is_ok_and(|mut writer| writer.write_all(bytes).is_ok())
            }
        }

        #[test]
        fn an_empty_deck_says_which_file_it_loads_until_the_load_gives_up() {
            let hung = HungDrop::new();

            hung.rig.drop_file(&hung.file, false).unwrap();

            let loading = hung.wait_until_loading("hung.wav");
            assert_eq!(loading["currentSong"], Value::Null);
            hung.give_up();
            assert_eq!(hung.rig.state()["loadingFile"], Value::Null);
        }

        #[test]
        fn a_deck_with_a_song_keeps_it_and_says_which_file_it_loads_next() {
            let hung = HungDrop::new();
            hung.rig.drop_file(&fixture("wav.wav"), false).unwrap();
            hung.rig.wait_until_loaded("wav");

            hung.rig.drop_file(&hung.file, false).unwrap();

            let loading = hung.wait_until_loading("hung.wav");
            assert_eq!(loading["currentSong"]["title"], "wav");
            hung.give_up();
            let state = hung.rig.state();
            assert_eq!(state["loadingFile"], Value::Null);
            assert_eq!(state["currentSong"]["title"], "wav");
        }

        #[test]
        fn a_newer_load_takes_the_place_of_the_one_that_hangs() {
            let hung = HungDrop::new();
            let other = hung.another("other.wav");
            hung.rig.drop_file(&hung.file, false).unwrap();
            hung.wait_until_loading("hung.wav");

            hung.rig.drop_file(&other, false).unwrap();
            hung.wait_until_loading("other.wav");
            hung.rig.drop_file(&fixture("wav.wav"), false).unwrap();

            assert_eq!(
                hung.rig.wait_until_loaded("wav")["loadingFile"],
                Value::Null
            );
        }

        /// Drops the file that hangs, and waits a moment, so the deck has started its load before
        /// the next drop replaces it.
        fn drop_and_let_it_hang(hung: &HungDrop) {
            hung.rig.drop_file(&hung.file, false).unwrap();
            let events = hung.rig.events_within(Duration::from_millis(100));
            assert!(events.is_empty(), "{events:?}");
        }

        #[test]
        fn a_song_dropped_after_three_drops_that_hang_loads_at_once() {
            let hung = HungDrop::new();
            for _ in 0..3 {
                drop_and_let_it_hang(&hung);
            }

            hung.rig.drop_file(&fixture("wav.wav"), false).unwrap();

            let state = hung.rig.wait_until_loaded("wav");
            assert_eq!(state["loadingFile"], Value::Null);
            hung.write_to_waiting_reads(b"");
        }

        #[test]
        fn a_drop_replaces_the_one_that_hangs_whose_late_read_changes_nothing() {
            let hung = HungDrop::new();
            let other = hung.another("other.wav");
            drop_and_let_it_hang(&hung);

            hung.rig.drop_file(&other, false).unwrap();
            hung.wait_until_loading("other.wav");
            // Ends the read of the first drop, where it still waits.
            hung.write_to_waiting_reads(b"no audio in here");

            let events = hung.rig.events_within(Duration::from_millis(200));
            assert!(events.is_empty(), "{events:?}");
            assert_eq!(hung.rig.state()["loadingFile"], "other.wav");
            // On Linux the read stops by itself, which leaves no read on the pipe.
            #[cfg(target_os = "linux")]
            hung.rig
                .wait_for("the read of the first drop to stop", |_| {
                    !hung.write_to_waiting_reads(b"")
                });
            hung.limit_passed.store(true, Ordering::Relaxed);
            assert_eq!(
                hung.rig.wait_for_event("loadFailed"),
                json!({"loadId": 2, "reason": "unreadable", "file": "other.wav", "byModule": false})
            );
        }

        #[test]
        fn a_dropped_file_whose_tags_hang_gives_up_and_leaves_the_deck_as_it_was() {
            let hung = HungDrop::new();
            let rig = &hung.rig;
            rig.drop_file(&fixture("wav.wav"), false).unwrap();
            rig.wait_until_loaded("wav");
            rig.deck.seek(Duration::from_secs(1));
            rig.wait_for("the seek", |state| {
                state["position"] == 1.0 && state["isReady"] == true
            });
            let before = rig.state();

            hung.drop_it(false);
            hung.give_up();

            rig.wait_for("the deck", |state| *state == before);
            rig.deck.play();
            rig.wait_for("play", |state| state["position"].as_f64() > Some(1.05));
            assert_eq!(rig.state()["currentSong"]["title"], "wav");
        }

        #[test]
        fn a_play_while_the_tags_of_a_dropped_file_hang_plays_the_old_song_once_the_drop_gives_up()
        {
            let hung = HungDrop::new();
            hung.rig.drop_file(&fixture("wav.wav"), false).unwrap();
            hung.rig.wait_until_loaded("wav");

            hung.drop_it(false);
            hung.rig.deck.play();
            assert_eq!(hung.rig.state()["isPlaying"], false);
            hung.give_up();

            hung.rig.assert_plays_from_its_start("wav");
        }

        #[test]
        fn a_song_plays_on_while_the_tags_of_a_dropped_file_hang_and_after_the_drop_gave_up() {
            let hung = HungDrop::new();
            let rig = &hung.rig;
            rig.play_long_song_from_ten_seconds();
            let plays_past = |seconds: f64| {
                let state = rig.wait_for("the song", |state| {
                    state["position"].as_f64() > Some(seconds)
                });
                assert_eq!(state["currentSong"]["title"], "long");
                assert_eq!(state["isPlaying"], true);
            };

            hung.drop_it(true);
            plays_past(rig.position() + 0.1);
            hung.give_up();

            plays_past(rig.position() + 0.1);
            assert_eq!(rig.state()["isReady"], true);
        }

        #[test]
        fn tags_that_are_read_after_the_drop_gave_up_change_nothing() {
            // The open of `late.wav` waits for the test, also once the load gave up, like one on a
            // share that doesn't answer. A pipe can't stand in: the tags of a pipe are never read.
            let (let_it_open, may_open) = mpsc::channel::<()>();
            let may_open = Mutex::new(may_open);
            let (report_open, opening) = mpsc::channel();
            let (clock, limit_passed) = limit_clock();
            let hold_late_file = move |path: &Path| {
                if path.ends_with("late.wav") {
                    let _ = may_open.lock().unwrap().recv();
                    let _ = report_open.send(());
                }
            };
            let rig = Rig::with_media_deck(
                Deck::with_open_hook(Arc::new(ReadGate::new()), clock, hold_late_file).unwrap(),
            );
            let late = rig.directory.path().join("late.wav");
            std::fs::copy(fixture("wav.wav"), &late).unwrap();
            rig.drop_file(&fixture("wav.wav"), false).unwrap();
            rig.wait_until_loaded("wav");
            let before = rig.state();
            rig.drop_file(&late, false).unwrap();
            rig.wait_for("the load", |state| state["isReady"] == false);
            limit_passed.store(true, Ordering::Relaxed);
            assert_eq!(
                rig.wait_for_event("loadFailed"),
                json!({"loadId": 2, "reason": "unreadable", "file": "late.wav", "byModule": false})
            );

            // The file opens now, and its tags are read.
            let_it_open.send(()).unwrap();
            opening.recv_timeout(WAIT).unwrap();

            let events = rig.events_within(Duration::from_millis(200));
            assert!(events.is_empty(), "{events:?}");
            assert_eq!(rig.state(), before);
        }
    }

    #[test]
    fn a_dropped_file_that_is_in_the_library_loads_as_that_song() {
        let rig = Rig::new();
        let song_id = rig.add_song(&fixture("wav.wav"), "Fixture");

        rig.drop_file(&fixture("wav.wav"), false).unwrap();

        let state = rig.wait_until_loaded("Fixture");
        assert_eq!(state["currentSong"]["id"], song_id);
    }

    #[test]
    fn play_starts_the_song_and_moves_the_position_and_pause_holds_it() {
        let rig = Rig::new();
        rig.drop_file(&fixture("wav.wav"), false).unwrap();
        rig.wait_until_loaded("wav");

        rig.deck.play();
        let playing = rig.wait_for("play", |state| state["isPlaying"] == true);
        assert!(playing["lastStartedAt"].as_u64().unwrap() > 0);
        rig.wait_for("the position to move", |state| {
            state["position"].as_f64() > Some(0.2)
        });

        rig.deck.pause();
        let paused = rig.wait_for("pause", |state| state["isPlaying"] == false);
        let paused_at = paused["position"].as_f64().unwrap();
        let resting = rig.wait_for_the_position_to_rest();
        assert!(
            (paused_at..=paused_at + 1.0).contains(&resting),
            "the deck rests at {resting}, where it was at {paused_at} when it paused"
        );
    }

    #[test]
    fn play_while_a_song_loads_plays_it_once_it_is_ready() {
        let rig = Rig::new();

        rig.drop_file(&fixture("wav.wav"), false).unwrap();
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
        let mut loads: VecDeque<PendingLoad> = [path, path, Path::new("/music/b.wav")]
            .into_iter()
            .zip(1..)
            .map(|(path, id)| PendingLoad {
                request_id: id,
                by_module: false,
                plays: id == 2,
                song_id: None,
                path: None,
                sent: Some((id, load_of(path))),
                deck_gone: None,
            })
            .collect();

        let (pending, answered_load) = answered(&mut loads, 2).unwrap();

        assert!(pending.plays);
        assert_eq!(pending.request_id, 2);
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
        rig.drop_file(&fixture("wav.wav"), false).unwrap();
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
        rig.drop_file(&fixture("wav.wav"), false).unwrap();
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
        assert_eq!(state["loadId"], Value::Null);
        assert_eq!(state["position"], 0.0);
    }

    #[test]
    fn play_after_a_paused_seek_to_the_end_ends_the_song_like_its_end_does() {
        let rig = Rig::new();
        rig.drop_file(&fixture("wav.wav"), false).unwrap();
        let duration = rig.wait_until_loaded("wav")["duration"].as_f64().unwrap();
        rig.deck.seek(Duration::from_secs_f64(duration));
        rig.wait_for("the seek", |state| {
            state["position"]
                .as_f64()
                .is_some_and(|position| (position - duration).abs() < 1e-6)
        });

        rig.deck.play();

        assert_eq!(rig.wait_for_event("ended"), json!({"loadId": 1}));
        rig.wait_for("an empty deck", |state| {
            state["currentSong"].is_null() && state["isPlaying"] == false
        });
    }

    #[test]
    fn a_seek_that_lands_as_the_song_ends_leaves_the_empty_deck_at_no_position() {
        let rig = Rig::new();
        rig.drop_file(&fixture("wav.wav"), false).unwrap();
        rig.deck.play();
        rig.wait_for("play", |state| state["isPlaying"] == true);
        rig.stop_the_pump();

        // Past the end: the seek lands and the song ends before the deck takes in either.
        rig.deck.seek(Duration::from_secs(10));
        let player = rig.deck.player();
        let deadline = Instant::now() + WAIT;
        while player.ended() == 0 {
            assert!(Instant::now() < deadline, "the song did not end");
            std::thread::sleep(Duration::from_millis(1));
        }
        let ended_at = Instant::now();
        rig.tick_until("the seek and the end", || {
            ended_at.elapsed() > Duration::from_millis(100)
        });

        assert_eq!(rig.wait_for_the_position_to_rest(), 0.0);
        assert_eq!(rig.state()["currentSong"], Value::Null);
    }

    /// Nobody started the next song by hand, which would take the fade back.
    #[test]
    fn a_fade_out_that_comes_as_the_song_ends_is_not_for_the_next_song_that_a_plan_starts() {
        let rig = Rig::new();
        rig.drop_file(&fixture("wav.wav"), false).unwrap();
        rig.deck.play();
        rig.wait_for("play", |state| state["isPlaying"] == true);
        rig.stop_the_pump();
        rig.deck.seek(Duration::from_secs(10));
        let player = rig.deck.player();
        let deadline = Instant::now() + WAIT;
        while player.ended() == 0 {
            assert!(Instant::now() < deadline, "the song did not end");
            std::thread::sleep(Duration::from_millis(1));
        }
        player.fade_out(Duration::from_millis(10));
        rig.deck.tick();

        rig.drop_file(&long_song(rig.directory.path(), "long"), false)
            .unwrap();
        rig.tick_until("the next song", || rig.state()["isReady"] == true);
        rig.start_by_a_plan();

        rig.tick_until("play", || rig.state()["position"].as_f64() > Some(0.1));
        assert!(player.is_playing());
        assert_eq!(player.faded(), 0);
    }

    #[test]
    fn a_seek_during_a_fade_moves_the_fading_song_and_the_song_that_waits_starts_at_its_beginning()
    {
        let rig = Rig::new();
        rig.play_long_song_from_ten_seconds();
        let request = rig.deck.ask(true).unwrap();
        rig.deck.fade_out(Duration::from_secs(2));
        request.load_file(&fixture("opus.opus")).unwrap();

        rig.deck.seek(Duration::from_secs(2));

        rig.wait_for("the fading song to move", |state| {
            state["currentSong"]["title"] == "long"
                && state["position"]
                    .as_f64()
                    .is_some_and(|position| (2.0..3.0).contains(&position))
        });
        rig.assert_waits_at_its_start("opus");
        assert_eq!(rig.deck.player().faded(), 1);
    }

    #[test]
    fn a_fade_out_empties_the_deck_and_sends_ended() {
        let rig = Rig::new();
        rig.drop_file(&fixture("wav.wav"), false).unwrap();
        rig.deck.play();
        rig.wait_for("play", |state| state["isPlaying"] == true);

        rig.deck.fade_out(Duration::from_millis(100));

        assert_eq!(rig.wait_for_event("ended"), json!({"loadId": 1}));
        rig.wait_for("an empty deck", |state| {
            state["currentSong"].is_null() && state["isPlaying"] == false
        });
        rig.wait_past_the_next_position_publish();
        assert_eq!(rig.position(), 0.0);
    }

    #[test]
    fn stop_goes_back_to_the_start_and_keeps_the_song_without_an_ended() {
        let rig = Rig::new();
        rig.play_long_song_from_ten_seconds();
        let load_id = rig.state()["loadId"].clone();

        rig.deck.stop_song();

        assert_eq!(rig.state()["isPlaying"], false);
        rig.wait_for("the start", |state| state["position"] == 0.0);
        rig.assert_stays_at_the_start();
        rig.assert_waits_at_its_start("long");
        assert_eq!(rig.state()["loadId"], load_id);
        assert!(rig.events_within(Duration::from_millis(200)).is_empty());

        rig.deck.play();
        rig.assert_plays_from_its_start("long");
    }

    #[test]
    fn a_play_right_after_a_stop_starts_the_song_again() {
        let rig = Rig::new();
        rig.play_long_song_from_ten_seconds();

        rig.deck.stop_song();
        rig.deck.play();

        rig.assert_plays_from_its_start("long");
        assert!(rig.events_within(Duration::from_millis(100)).is_empty());
    }

    #[test]
    fn a_stop_during_a_fade_out_cancels_it_and_keeps_the_song() {
        let rig = Rig::new();
        rig.play_long_song_from_ten_seconds();
        rig.deck.fade_out(Duration::from_millis(300));

        rig.deck.stop_song();

        assert!(rig.events_within(Duration::from_millis(500)).is_empty());
        rig.assert_waits_at_its_start("long");
        assert_eq!(rig.deck.player().faded(), 0);
    }

    #[test]
    fn a_stop_while_a_paused_song_fades_out_keeps_it_to_play_from_its_start() {
        let rig = Rig::new();
        rig.play_long_song_from_ten_seconds();
        rig.deck.pause();
        let resting = rig.wait_for_the_position_to_rest();
        rig.deck.fade_out(Duration::from_secs(2));
        rig.wait_for("the song to play on", |state| {
            state["position"].as_f64() > Some(resting + 0.1)
        });

        rig.deck.stop_song();

        assert!(rig.events_within(Duration::from_millis(200)).is_empty());
        rig.assert_waits_at_its_start("long");
        rig.deck.play();
        rig.assert_plays_from_its_start("long");
        assert_eq!(rig.deck.player().faded(), 0);
    }

    #[test]
    fn an_eject_while_a_paused_song_fades_out_empties_the_deck_at_once() {
        let rig = Rig::new();
        rig.play_long_song_from_ten_seconds();
        rig.deck.pause();
        rig.deck.fade_out(Duration::from_secs(2));

        rig.deck.eject();

        assert_eq!(rig.state()["currentSong"], Value::Null);
        assert_eq!(rig.state()["isPlaying"], false);
        assert!(rig.events_within(Duration::from_millis(300)).is_empty());
        assert_eq!(rig.deck.player().faded(), 0);
    }

    #[test]
    fn a_fade_out_right_after_a_stop_plays_the_song_from_its_start() {
        let rig = Rig::new();
        rig.play_long_song_from_ten_seconds();
        rig.deck.stop_song();

        rig.deck.fade_out(Duration::from_secs(1));

        rig.wait_for("the song to play from its start", |state| {
            state["isPlaying"] == true
                && state["position"]
                    .as_f64()
                    .is_some_and(|position| (0.1..1.5).contains(&position))
        });
        assert_eq!(rig.wait_for_event("ended")["loadId"], 1);
    }

    #[test]
    fn a_stop_while_paused_goes_back_to_the_start() {
        let rig = Rig::new();
        rig.drop_file(&fixture("wav.wav"), false).unwrap();
        rig.wait_until_loaded("wav");
        rig.deck.seek(Duration::from_millis(1_500));
        rig.wait_for("the seek", |state| state["position"] == 1.5);

        rig.deck.stop_song();

        assert_eq!(rig.position(), 0.0);
        rig.assert_waits_at_its_start("wav");
    }

    /// The seek lands while the song goes back, and its position must not show.
    #[test]
    fn a_stop_right_after_a_seek_shows_the_start_and_nothing_else() {
        let rig = Rig::new();
        rig.drop_file(&fixture("wav.wav"), false).unwrap();
        rig.wait_until_loaded("wav");

        rig.deck.seek(Duration::from_millis(1_500));
        rig.deck.stop_song();

        rig.assert_stays_at_the_start();
        rig.assert_waits_at_its_start("wav");
        assert_eq!(rig.deck.player().position(), Duration::ZERO);
    }

    #[test]
    fn a_song_on_its_way_waits_at_its_start_after_a_stop() {
        let rig = Rig::new();
        rig.play_long_song_from_ten_seconds();
        let request = rig.deck.ask(true).unwrap();

        rig.deck.stop_song();
        request.load_file(&fixture("opus.opus")).unwrap();

        rig.assert_waits_at_its_start("opus");
    }

    #[test]
    fn stop_and_eject_on_an_empty_deck_do_nothing() {
        let rig = Rig::new();
        rig.wait_for("the deck", |state| !state.is_empty());

        rig.deck.stop_song();
        rig.deck.eject();
        rig.deck.play();

        assert!(rig.events_within(Duration::from_millis(200)).is_empty());
        assert_eq!(rig.state()["isPlaying"], false);
        rig.drop_file(&fixture("wav.wav"), false).unwrap();
        rig.assert_waits_at_its_start("wav");
    }

    #[test]
    fn eject_empties_a_playing_deck_at_once_without_an_ended() {
        let rig = Rig::new();
        rig.play_long_song_from_ten_seconds();
        rig.deck.set_volume(0.5);

        rig.deck.eject();

        let state = rig.state();
        assert_eq!(state["currentSong"], Value::Null);
        assert_eq!(state["loadId"], Value::Null);
        assert_eq!(state["duration"], Value::Null);
        assert_eq!(state["isPlaying"], false);
        assert_eq!(state["isReady"], false);
        assert_eq!(state["position"], 0.0);
        assert_eq!(state["volume"], 0.5);
        assert!(rig.deck.is_empty());
        assert!(rig.events_within(Duration::from_millis(300)).is_empty());
        assert_eq!(rig.wait_for_the_position_to_rest(), 0.0);
        assert_eq!(
            (rig.deck.player().ended(), rig.deck.player().faded()),
            (0, 0)
        );

        rig.drop_file(&fixture("wav.wav"), false).unwrap();
        rig.assert_waits_at_its_start("wav");
        rig.deck.play();
        rig.assert_plays_from_its_start("wav");
    }

    #[test]
    fn eject_during_a_fade_out_sends_no_ended() {
        let rig = Rig::new();
        rig.play_long_song_from_ten_seconds();
        rig.deck.fade_out(Duration::from_millis(300));

        rig.deck.eject();

        assert!(rig.events_within(Duration::from_millis(500)).is_empty());
        assert_eq!(rig.state()["currentSong"], Value::Null);
    }

    #[test]
    fn a_song_that_ends_as_it_is_ejected_sends_no_ended() {
        let rig = Rig::new();
        rig.drop_file(&fixture("wav.wav"), false).unwrap();
        rig.wait_until_loaded("wav");
        rig.stop_the_pump();
        rig.deck.seek(Duration::from_secs(10));
        rig.deck.play();
        let player = rig.deck.player();
        let deadline = Instant::now() + WAIT;
        while player.ended() == 0 {
            assert!(Instant::now() < deadline, "the song did not end");
            std::thread::sleep(Duration::from_millis(1));
        }

        rig.deck.eject();
        rig.deck.tick();

        assert!(rig.events_within(Duration::from_millis(100)).is_empty());
    }

    #[test]
    fn eject_drops_the_loads_on_their_way_in_every_state() {
        let rig = Rig::new();
        rig.wait_for("the deck", |state| !state.is_empty());
        rig.stop_the_pump();
        let looked_up = rig.deck.ask(true).unwrap();
        rig.deck.eject();
        assert!(rig.deck.is_empty());
        assert_eq!(looked_up.load_file(&fixture("wav.wav")), Ok(()));

        // Time for the media deck to answer, which the deck control only hears of after the eject.
        let time_to_answer = Duration::from_millis(200);
        for file in ["wav.wav", "bad/empty.mp3"] {
            rig.drop_file(&fixture(file), true).unwrap();
            std::thread::sleep(time_to_answer);
            rig.deck.eject();
            assert!(rig.deck.is_empty());
        }

        let ejected_at = Instant::now();
        rig.tick_until("the answers", || ejected_at.elapsed() > time_to_answer);
        assert!(rig.events_within(Duration::from_millis(100)).is_empty());
        let state = rig.state();
        assert_eq!(state["currentSong"], Value::Null);
        assert_eq!(state["loadingFile"], Value::Null);
        assert_eq!(state["isPlaying"], false);
    }

    /// The song is 30 s, so its end is near at 20 s.
    #[test]
    fn a_song_that_comes_near_its_end_says_so_once_and_again_after_it_went_back() {
        let rig = Rig::new();
        rig.play_long_song_from_ten_seconds();
        let load_id = rig.state()["loadId"].clone();
        let near_end = |seconds: u64, most: f64| {
            rig.deck.seek(Duration::from_secs(seconds));
            let payload = rig.wait_for_event("nearEnd");
            assert_eq!(payload["loadId"], load_id);
            let remaining = payload["remaining"].as_f64().unwrap();
            assert!(remaining <= most && remaining > most - 1.0, "{payload}");
        };

        near_end(25, 5.0);
        rig.deck.pause();
        rig.deck.play();
        assert!(rig.events_within(Duration::from_millis(200)).is_empty());

        rig.deck.seek(Duration::from_secs(1));
        // Two seeks right after each other can both land between two ticks.
        rig.wait_for("a tick after the seek", |_| {
            !rig.deck.lock().song.as_ref().unwrap().near_end
        });
        near_end(22, 8.0);
    }

    #[test]
    fn a_short_song_that_is_stopped_and_played_again_is_near_its_end_again() {
        let rig = Rig::new();
        rig.drop_file(&fixture("wav.wav"), false).unwrap();
        rig.wait_until_loaded("wav");
        rig.deck.play();
        rig.wait_for_event("nearEnd");

        rig.deck.stop_song();
        rig.deck.play();

        let remaining = rig.wait_for_event("nearEnd")["remaining"].as_f64();
        assert!(remaining > Some(2.0), "{remaining:?}");
    }

    #[test]
    fn a_song_on_its_way_back_to_the_start_is_not_near_its_end() {
        let rig = Rig::new();
        rig.play_long_song_from_ten_seconds();
        rig.deck.seek(Duration::from_secs(25));
        rig.wait_for_event("nearEnd");
        rig.stop_the_pump();

        rig.deck.stop_song();
        rig.deck.play();
        assert!(rig.deck.lock().deck.as_ref().unwrap().is_rewinding());
        rig.deck.tick();

        rig.tick_until("the start of the song", || {
            let position = rig.deck.player.position().as_secs_f64();
            position > 0.0 && position < 5.0
        });
        let events = rig.events_within(Duration::from_millis(100));
        assert!(events.is_empty(), "{events:?}");
    }

    #[test]
    fn a_seek_past_the_end_goes_to_the_end_of_the_song_and_ends_it() {
        let rig = Rig::new();
        rig.play_long_song_from_ten_seconds();
        rig.stop_the_pump();

        rig.deck.seek(Duration::from_secs(1_000_000));

        let position = Duration::from_secs(30);
        assert_eq!(rig.next_deck_event(), DeckEvent::Seeked { position });
        rig.tick_until("the end", || rig.state()["currentSong"].is_null());
        assert_eq!(rig.wait_for_event("ended")["loadId"], 1);
    }

    #[test]
    fn a_seek_past_the_end_of_a_song_on_its_way_shows_its_end() {
        let rig = Rig::new();
        rig.stop_the_pump();
        rig.drop_file(&long_song(rig.directory.path(), "long"), false)
            .unwrap();

        rig.deck.seek(Duration::from_secs(1_000_000));

        rig.tick_until("the end", || rig.position() == 30.0);
    }

    #[test]
    fn a_seek_right_after_a_stop_shows_where_it_lands() {
        let rig = Rig::new();
        rig.play_long_song_from_ten_seconds();

        for seconds in [20, 21, 22, 23, 24] {
            rig.deck.stop_song();
            rig.deck.seek(Duration::from_secs(seconds));
            rig.wait_for("the seek", |state| state["position"] == seconds as f64);
            rig.wait_past_the_next_position_publish();
            assert_eq!(rig.position(), seconds as f64);
            rig.deck.play();
            rig.wait_for("play", |state| {
                state["position"].as_f64() > Some(seconds as f64)
            });
        }
    }

    #[test]
    fn a_paused_song_is_not_near_its_end_until_it_plays() {
        let rig = Rig::new();
        rig.drop_file(&fixture("wav.wav"), false).unwrap();
        rig.wait_until_loaded("wav");
        assert!(rig.events_within(Duration::from_millis(100)).is_empty());

        rig.deck.play();

        let remaining = rig.wait_for_event("nearEnd")["remaining"].as_f64();
        assert!(remaining > Some(2.0), "{remaining:?}");
    }

    #[test]
    fn a_deck_is_a_source_of_what_is_playing() {
        let rig = Rig::new();
        let source = |rig: &Rig| {
            // The deck publishes this one right after its own state, with the lock held.
            let _published = rig.deck.lock();
            rig.entries()
                .into_iter()
                .find(|entry| entry.interface == NOW_PLAYING_SOURCE)
                .map(|entry| (entry.instance, Value::Object(entry.state)))
        };
        rig.wait_for("the deck", |state| !state.is_empty());
        let empty = json!({
            "nowPlaying": null, "isPlaying": false, "lastStartedAt": null, "sendMetadata": true
        });
        assert_eq!(source(&rig), Some((INSTANCE.to_owned(), empty)));

        let song_id = rig.add_song(&fixture("wav.wav"), "Song");
        rig.load_song(&song_id).unwrap();
        rig.deck.play();

        let state = rig.wait_for("play", |state| state["isPlaying"] == true);
        let playing = json!({
            "nowPlaying": {"title": "Song", "artist": "The Artist", "album": null},
            "isPlaying": true,
            "lastStartedAt": state["lastStartedAt"],
            "sendMetadata": true,
        });
        assert_eq!(source(&rig), Some((INSTANCE.to_owned(), playing)));

        rig.engine.set_players(Vec::new());
        rig.deck.remove();
        assert_eq!(source(&rig), None);
    }

    #[test]
    fn a_deck_shows_its_level() {
        let rig = Rig::new();
        let deck = rig.wait_for("the deck", |state| !state.is_empty());
        assert_eq!(
            deck["level"],
            json!({"peak": [0.0, 0.0], "rms": [0.0, 0.0]})
        );
        let channels = |state: &Map<String, Value>, field: &str| -> Vec<f64> {
            serde_json::from_value(state["level"][field].clone()).unwrap()
        };

        rig.drop_file(&fixture("wav.wav"), false).unwrap();
        rig.deck.play();
        rig.wait_for("a level", |state| {
            channels(state, "peak").iter().all(|peak| *peak > 0.0)
                && channels(state, "rms").iter().all(|rms| *rms > 0.0)
        });
        rig.deck.eject();

        rig.wait_for("silence", |state| {
            state["level"] == json!({"peak": [0.0, 0.0], "rms": [0.0, 0.0]})
        });
    }

    #[test]
    fn only_an_empty_deck_gives_a_place_to_a_load_that_needs_one() {
        let rig = Rig::new();
        let first = rig.deck.ask_for_module(true).unwrap().unwrap();
        assert!(rig.deck.ask_for_module(true).unwrap().is_none());

        let load_id = first.id();
        first.load_file(&fixture("wav.wav")).unwrap();
        assert!(rig.deck.ask_for_module(true).unwrap().is_none());

        assert_eq!(rig.wait_until_loaded("wav")["loadId"], load_id);
        assert!(rig.deck.ask_for_module(true).unwrap().is_none());
        rig.deck.eject();
        assert!(rig.deck.ask_for_module(true).unwrap().is_some());
    }

    #[test]
    fn a_fade_out_of_a_paused_song_starts_it_where_it_is_and_empties_the_deck() {
        let rig = Rig::new();
        rig.play_long_song_from_ten_seconds();
        rig.deck.pause();
        let resting = rig.wait_for_the_position_to_rest();
        let started_at = rig.state()["lastStartedAt"].as_u64().unwrap();

        rig.deck.fade_out(Duration::from_secs(1));

        let fading = rig.state();
        assert_eq!(fading["isPlaying"], true);
        assert!(fading["lastStartedAt"].as_u64().unwrap() > started_at);
        rig.wait_for("the song to play on", |state| {
            state["position"]
                .as_f64()
                .is_some_and(|position| (resting + 0.1..resting + 1.5).contains(&position))
        });
        assert_eq!(rig.wait_for_event("ended")["loadId"], 1);
        rig.wait_for("an empty deck", |state| {
            state["currentSong"].is_null() && state["isPlaying"] == false
        });
    }

    #[test]
    fn a_fade_out_of_a_song_that_has_not_played_plays_it_from_its_beginning() {
        let rig = Rig::new();
        rig.drop_file(&long_song(rig.directory.path(), "long"), false)
            .unwrap();
        rig.wait_until_loaded("long");

        rig.deck.fade_out(Duration::from_secs(1));

        rig.wait_for("the song to play", |state| {
            state["isPlaying"] == true
                && state["position"]
                    .as_f64()
                    .is_some_and(|position| (0.1..1.5).contains(&position))
        });
        assert_eq!(rig.wait_for_event("ended")["loadId"], 1);
    }

    #[test]
    fn a_fade_out_right_after_a_seek_of_a_paused_song_fades_from_there() {
        let rig = Rig::new();
        rig.drop_file(&long_song(rig.directory.path(), "long"), false)
            .unwrap();
        rig.wait_until_loaded("long");

        rig.deck.seek(Duration::from_secs(20));
        rig.deck.fade_out(Duration::from_secs(1));

        rig.wait_for("the song to play from the seek", |state| {
            state["isPlaying"] == true && state["position"].as_f64() > Some(20.1)
        });
        assert_eq!(rig.wait_for_event("ended")["loadId"], 1);
    }

    #[test]
    fn a_fade_out_of_a_paused_deck_makes_the_song_on_its_way_wait_until_it_has_faded() {
        let rig = Rig::new();
        rig.play_long_song_from_ten_seconds();
        rig.deck.pause();

        let request = rig.deck.ask(true).unwrap();
        rig.deck.fade_out(Duration::from_secs(2));
        request.load_file(&fixture("opus.opus")).unwrap();

        std::thread::sleep(Duration::from_millis(300));
        let fading = rig.state();
        assert_eq!(fading["currentSong"]["title"], "long");
        assert_eq!(fading["isPlaying"], true);
        rig.assert_waits_at_its_start("opus");
        assert_eq!(rig.deck.player().faded(), 1);
    }

    #[test]
    fn a_song_that_faded_out_does_not_play_again_before_the_deck_lets_go_of_it() {
        let plays: [fn(&Rig); 2] = [
            |rig| rig.deck.fade_out(Duration::from_secs(2)),
            |rig| rig.deck.play(),
        ];
        for play in plays {
            let rig = Rig::new();
            rig.play_long_song_from_ten_seconds();
            rig.stop_the_pump();
            rig.deck.fade_out(Duration::from_millis(1));
            rig.wait_until_faded();

            play(&rig);

            assert!(!rig.deck.is_playing());
            rig.tick_until("an empty deck", || rig.state()["currentSong"].is_null());
            assert_eq!(rig.state()["isPlaying"], false);
        }
    }

    /// The song ended between the look at it and the play of `start_playing`.
    #[test]
    fn a_song_that_leaves_the_deck_as_it_is_played_again_is_silent() {
        let rig = Rig::new();
        rig.play_long_song_from_ten_seconds();
        rig.stop_the_pump();
        rig.deck.fade_out(Duration::from_millis(1));
        rig.wait_until_faded();
        rig.deck.player().play();

        rig.deck.tick();

        assert_eq!(rig.state()["currentSong"], Value::Null);
        assert!(!rig.deck.is_playing());
    }

    /// The tick took the new song in just before the fade-out of the one before it was over.
    #[test]
    fn a_song_to_play_now_stays_in_the_deck_when_the_one_before_it_fades_out_after_it_came_in() {
        let length = Duration::from_millis(50);
        let fades: [fn(&Rig, Duration); 2] = [
            |rig, length| rig.deck.player().fade_out(length),
            |rig, length| rig.stop_by_a_plan(1, length),
        ];
        for fade in fades {
            let rig = Rig::new();
            rig.play_long_song_from_ten_seconds();
            rig.stop_the_pump();
            fade(&rig, length);
            rig.drop_file(&long_song(rig.directory.path(), "new"), true)
                .unwrap();
            rig.wait_until_faded();
            let loaded = rig.next_deck_event();
            rig.deck.take_in(&mut rig.deck.lock(), loaded);

            rig.deck.tick();

            let state = rig.state();
            assert_eq!(state["currentSong"]["title"], "new");
            assert_eq!(state["isPlaying"], true);
            assert!(rig.events_within(Duration::from_millis(100)).is_empty());
        }
    }

    /// The song plays already by then, as the one before it did.
    #[test]
    fn a_song_to_play_now_that_a_plan_stopped_before_the_tick_took_it_in_leaves_the_deck() {
        let rig = Rig::new();
        rig.play_long_song_from_ten_seconds();
        rig.stop_the_pump();
        rig.drop_file(&long_song(rig.directory.path(), "new"), true)
            .unwrap();
        rig.wait_for("the switch", |state| state["position"].as_f64() < Some(5.0));
        rig.stop_by_a_plan(2, Duration::ZERO);
        rig.wait_until_faded();

        rig.tick_until("the answer", || rig.deck.lock().loads.is_empty());
        rig.deck.tick();

        assert_eq!(rig.state()["currentSong"], Value::Null);
        assert!(!rig.deck.is_playing());
        let ended = ("ended".to_owned(), json!({"loadId": 2}));
        assert_eq!(rig.events_within(Duration::from_millis(100)), [ended]);
    }

    #[test]
    fn a_fade_out_of_a_deck_that_stopped_starts_nothing() {
        let rig = Rig::new();
        rig.drop_file(&fixture("wav.wav"), false).unwrap();
        rig.wait_until_loaded("wav");
        rig.deck.stop();

        rig.deck.fade_out(Duration::from_secs(1));

        assert!(!rig.deck.is_playing());
    }

    #[test]
    fn a_load_onto_a_playing_deck_is_refused_and_the_song_plays_on() {
        let rig = Rig::new();
        let song_id = rig.add_song(&fixture("opus.opus"), "Other");
        rig.drop_file(&fixture("wav.wav"), false).unwrap();
        rig.deck.play();
        rig.wait_for("play", |state| state["isPlaying"] == true);

        assert_eq!(
            rig.drop_file(&fixture("opus.opus"), false),
            Err(DeckError::Playing)
        );
        assert_eq!(rig.load_song(&song_id), Err(DeckError::Playing));

        assert!(rig.deck.lock().loads.is_empty());
        std::thread::sleep(Duration::from_millis(300));
        let state = rig.state();
        assert_eq!(state["currentSong"]["title"], "wav");
        assert_eq!(state["isPlaying"], true);
        let events = rig.events_within(Duration::from_millis(100));
        assert!(
            events.iter().all(|(event, _)| event == "nearEnd"),
            "{events:?}"
        );
    }

    #[test]
    fn a_load_that_replaces_swaps_the_song_of_a_playing_deck_and_plays_the_new_one_at_once() {
        let rig = Rig::new();
        rig.play_long_song_from_ten_seconds();
        let started_at = rig.state()["lastStartedAt"].as_u64().unwrap();

        rig.drop_file(&fixture("opus.opus"), true).unwrap();

        let state = rig.wait_until_loaded("opus");
        assert_eq!(state["isPlaying"], true);
        assert!(state["lastStartedAt"].as_u64().unwrap() > started_at);
        rig.assert_plays_from_its_start("opus");
    }

    #[test]
    fn a_load_that_replaces_and_fails_leaves_the_playing_song_alone_and_says_why() {
        let rig = Rig::new();
        rig.drop_file(&fixture("wav.wav"), false).unwrap();
        rig.deck.play();
        let started_at =
            rig.wait_for("play", |state| state["position"].as_f64() > Some(0.3))["lastStartedAt"]
                .clone();

        rig.drop_file(&fixture("bad/empty.mp3"), true).unwrap();

        assert_eq!(
            rig.wait_for_event("loadFailed"),
            json!({"loadId": 2, "reason": "empty", "file": "empty.mp3", "byModule": false})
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
        assert_eq!(state["lastStartedAt"], started_at);
        assert!(rig.deck.lock().loads.is_empty());
    }

    #[test]
    fn a_load_that_replaces_ends_the_fade_of_a_fading_deck_and_the_new_song_plays_on() {
        let rig = Rig::new();
        rig.play_long_song_from_ten_seconds();
        rig.deck.fade_out(FADE_OUTLASTS_A_LOAD);

        rig.drop_file(&long_song(rig.directory.path(), "new"), true)
            .unwrap();

        rig.assert_plays_from_its_start("new");
        rig.assert_no_fade_runs();
    }

    #[test]
    fn a_load_to_play_now_onto_a_paused_deck_plays_the_new_song_from_its_start_at_once() {
        let rig = Rig::new();
        rig.play_long_song_from_ten_seconds();
        rig.deck.pause();
        rig.wait_for("pause", |state| state["isPlaying"] == false);

        rig.drop_file(&fixture("opus.opus"), true).unwrap();

        rig.assert_plays_from_its_start("opus");
    }

    #[test]
    fn a_pause_while_a_song_to_play_now_is_looked_up_makes_it_wait() {
        let rig = Rig::new();
        rig.play_long_song_from_ten_seconds();

        let request = rig.deck.ask(true).unwrap();
        rig.deck.pause();
        request.load_file(&fixture("opus.opus")).unwrap();

        rig.assert_waits_at_its_start("opus");
        rig.deck.play();
        rig.assert_plays_from_its_start("opus");
    }

    #[test]
    fn a_play_while_a_song_is_looked_up_plays_that_song() {
        let rig = Rig::new();
        rig.drop_file(&fixture("wav.wav"), false).unwrap();
        rig.wait_until_loaded("wav");

        let request = rig.deck.ask(false).unwrap();
        rig.deck.play();
        request.load_file(&fixture("opus.opus")).unwrap();

        rig.assert_plays_from_its_start("opus");
    }

    #[test]
    fn a_song_that_is_looked_up_slower_than_a_newer_one_never_takes_its_place() {
        let rig = Rig::new();

        let slow = rig.deck.ask(true).unwrap();
        rig.drop_file(&fixture("opus.opus"), true).unwrap();
        rig.assert_plays_from_its_start("opus");
        slow.load_file(&fixture("wav.wav")).unwrap();

        std::thread::sleep(Duration::from_millis(300));
        let state = rig.state();
        assert_eq!(state["currentSong"]["title"], "opus");
        assert_eq!(state["isPlaying"], true);
        assert!(rig.deck.lock().loads.is_empty());
    }

    #[test]
    fn a_plain_load_while_a_song_to_play_now_is_looked_up_plays_at_once_too() {
        let rig = Rig::new();

        let _slow = rig.deck.ask(true).unwrap();
        rig.drop_file(&fixture("opus.opus"), false).unwrap();

        rig.assert_plays_from_its_start("opus");
    }

    #[test]
    fn a_refused_load_leaves_the_song_to_play_now_that_is_on_its_way_alone() {
        let rig = Rig::new();
        rig.play_long_song_from_ten_seconds();

        let request = rig.deck.ask(true).unwrap();
        assert_eq!(
            rig.drop_file(&fixture("vorbis.ogg"), false),
            Err(DeckError::Playing)
        );
        request.load_file(&fixture("opus.opus")).unwrap();

        rig.assert_plays_from_its_start("opus");
    }

    #[test]
    fn a_song_to_play_now_that_got_ready_plays_when_the_newer_load_it_waited_for_fails() {
        let rig = Rig::new();
        rig.stop_the_pump();
        rig.drop_file(&fixture("opus.opus"), true).unwrap();
        let deadline = Instant::now() + WAIT;
        while !rig.deck.lock().deck.as_ref().unwrap().is_ready() {
            assert!(Instant::now() < deadline, "the song never got ready");
            std::thread::sleep(Duration::from_millis(1));
        }

        rig.drop_file(&fixture("bad/empty.mp3"), true).unwrap();
        rig.tick_until("the answers", || rig.deck.lock().loads.is_empty());

        let state = rig.state();
        assert_eq!(state["currentSong"]["title"], "opus");
        assert_eq!(state["isPlaying"], true);
        assert!(state["lastStartedAt"].as_u64().is_some());
    }

    #[test]
    fn a_play_while_a_song_loads_plays_the_old_song_when_that_load_fails() {
        let rig = Rig::new();
        rig.play_long_song_from_ten_seconds();
        rig.stop_the_pump();

        rig.drop_file(&fixture("bad/empty.mp3"), true).unwrap();
        rig.deck.pause();
        rig.deck.play();
        rig.tick_until("the answer", || rig.deck.lock().loads.is_empty());

        let state = rig.state();
        assert_eq!(state["currentSong"]["title"], "long");
        assert_eq!(state["isPlaying"], true);
    }

    #[test]
    fn a_play_while_a_song_is_looked_up_plays_the_old_song_when_it_is_unknown() {
        let rig = Rig::new();
        rig.drop_file(&fixture("wav.wav"), false).unwrap();
        rig.wait_until_loaded("wav");

        let request = rig.deck.ask(false).unwrap();
        rig.deck.play();
        assert_eq!(
            request.load_song("no-such-song"),
            Err(DeckError::UnknownSong)
        );

        rig.assert_plays_from_its_start("wav");
    }

    #[test]
    fn a_fade_out_cancels_the_start_of_a_song_on_its_way_which_waits_until_the_old_one_has_faded() {
        let rig = Rig::new();
        rig.play_long_song_from_ten_seconds();

        let request = rig.deck.ask(true).unwrap();
        rig.deck.fade_out(Duration::from_secs(2));
        request.load_file(&fixture("opus.opus")).unwrap();

        std::thread::sleep(Duration::from_millis(300));
        let fading = rig.state();
        assert_eq!(fading["currentSong"]["title"], "long");
        assert_eq!(fading["isPlaying"], true);
        rig.assert_waits_at_its_start("opus");
        assert_eq!(rig.deck.player().faded(), 1);
        rig.deck.play();
        rig.assert_plays_from_its_start("opus");
    }

    #[test]
    fn a_fade_out_right_after_a_song_to_play_now_was_sent_to_the_deck_cancels_its_start() {
        let rig = Rig::new();
        rig.play_long_song_from_ten_seconds();

        rig.drop_file(&fixture("opus.opus"), true).unwrap();
        rig.deck.fade_out(Duration::from_millis(200));

        rig.assert_waits_at_its_start("opus");
    }

    #[test]
    fn a_fade_out_as_the_songs_switch_makes_the_new_song_wait() {
        for is_planned in [false, true] {
            let rig = Rig::new();
            if is_planned {
                rig.play_long_song_from_ten_seconds_with(|| rig.start_by_a_plan());
            } else {
                rig.play_long_song_from_ten_seconds();
            }
            rig.stop_the_pump();
            rig.drop_file(&fixture("opus.opus"), true).unwrap();
            rig.wait_for("the switch", |state| state["position"].as_f64() < Some(5.0));

            rig.deck.fade_out(Duration::from_secs(3));
            rig.tick_until("the answer", || rig.deck.lock().loads.is_empty());

            let state = rig.state();
            assert_eq!(state["currentSong"]["title"], "opus");
            assert_eq!(state["isPlaying"], false);
        }
    }

    /// A store that says that the song before it plays would also put its title on the stream.
    #[test]
    fn a_planned_start_shows_only_together_with_the_song_that_it_starts() {
        let rig = Rig::new();
        rig.drop_file(&long_song(rig.directory.path(), "long"), false)
            .unwrap();
        rig.wait_for("the song", |state| state["isReady"] == true);
        rig.stop_the_pump();
        rig.drop_file(&fixture("opus.opus"), false).unwrap();
        rig.start_by_a_plan();
        let deadline = Instant::now() + WAIT;
        while !rig.deck.is_playing() {
            assert!(Instant::now() < deadline, "the song does not start");
            std::thread::sleep(Duration::from_millis(1));
        }

        rig.deck.set_volume(0.5);
        let state = rig.state();
        assert_eq!(state["currentSong"]["title"], "long");
        assert_eq!(state["isPlaying"], false);

        rig.tick_until("the answer", || rig.deck.lock().loads.is_empty());
        let state = rig.state();
        assert_eq!(state["currentSong"]["title"], "opus");
        assert_eq!(
            (&state["isPlaying"], &state["volume"]),
            (&json!(true), &json!(0.5))
        );
    }

    #[test]
    fn a_play_during_the_fade_plays_the_song_that_waited_for_it_at_once() {
        let rig = Rig::new();
        rig.play_long_song_from_ten_seconds();
        let request = rig.deck.ask(true).unwrap();
        rig.deck.fade_out(FADE_OUTLASTS_A_LOAD);
        request.load_file(&fixture("opus.opus")).unwrap();

        rig.deck.play();

        rig.assert_plays_from_its_start("opus");
        assert_eq!(rig.deck.player().faded(), 0);
    }

    #[test]
    fn a_song_to_play_now_plays_over_a_fade_and_the_song_that_waited_for_it() {
        let rig = Rig::new();
        rig.play_long_song_from_ten_seconds();
        let request = rig.deck.ask(true).unwrap();
        rig.deck.fade_out(FADE_OUTLASTS_A_LOAD);
        request.load_file(&fixture("vorbis.ogg")).unwrap();

        rig.drop_file(&long_song(rig.directory.path(), "new"), true)
            .unwrap();

        rig.assert_plays_from_its_start("new");
        rig.assert_no_fade_runs();
        rig.wait_for("an empty deck", |state| state["currentSong"].is_null());
        rig.wait_past_the_next_position_publish();
        assert_eq!(rig.state()["currentSong"], Value::Null);
    }

    #[test]
    fn a_load_to_play_now_onto_an_empty_deck_plays_the_song_at_once() {
        let rig = Rig::new();
        rig.wait_for("the deck", |state| !state.is_empty());

        rig.drop_file(&fixture("opus.opus"), true).unwrap();

        let state = rig.wait_for("the song to play", |state| {
            state["isPlaying"] == true && state["currentSong"]["title"] == "opus"
        });
        assert!(state["lastStartedAt"].as_u64().unwrap() > 0);
    }

    #[test]
    fn a_load_to_play_now_that_fails_leaves_the_song_of_a_paused_deck_paused_and_says_why() {
        let rig = Rig::new();
        rig.drop_file(&fixture("wav.wav"), false).unwrap();
        rig.wait_until_loaded("wav");

        rig.drop_file(&fixture("bad/empty.mp3"), true).unwrap();

        assert_eq!(
            rig.wait_for_event("loadFailed"),
            json!({"loadId": 2, "reason": "empty", "file": "empty.mp3", "byModule": false})
        );
        std::thread::sleep(Duration::from_millis(100));
        let state = rig.state();
        assert_eq!(state["currentSong"]["title"], "wav");
        assert_eq!(state["isPlaying"], false);
    }

    #[test]
    fn a_load_onto_a_fading_deck_is_refused() {
        let rig = Rig::new();
        rig.drop_file(&fixture("wav.wav"), false).unwrap();
        rig.deck.play();
        rig.wait_for("play", |state| state["isPlaying"] == true);

        rig.deck.fade_out(Duration::from_millis(1_000));

        assert_eq!(
            rig.drop_file(&fixture("opus.opus"), false),
            Err(DeckError::Playing)
        );
    }

    #[test]
    fn a_paused_deck_still_loads_and_the_new_song_waits_at_its_start() {
        let rig = Rig::new();
        rig.drop_file(&fixture("wav.wav"), false).unwrap();
        rig.deck.play();
        rig.wait_for("play", |state| state["position"].as_f64() > Some(0.2));
        rig.deck.pause();
        rig.wait_for("pause", |state| state["isPlaying"] == false);

        rig.drop_file(&fixture("opus.opus"), false).unwrap();

        let state = rig.wait_until_loaded("opus");
        assert_eq!(state["isPlaying"], false);
        rig.wait_past_the_next_position_publish();
        assert_eq!(rig.position(), 0.0);
    }

    #[test]
    fn a_deck_whose_song_ended_loads_again() {
        let rig = Rig::new();
        rig.drop_file(&fixture("wav.wav"), false).unwrap();
        rig.wait_until_loaded("wav");
        rig.deck.seek(Duration::from_millis(2_800));
        rig.wait_for("the seek", |state| state["position"] == 2.8);
        rig.deck.play();
        rig.wait_for_event("ended");

        rig.drop_file(&fixture("opus.opus"), false).unwrap();

        rig.wait_until_loaded("opus");
    }

    #[test]
    fn a_failed_load_keeps_the_song_and_says_why_in_the_deck_without_a_toast() {
        let rig = Rig::new();
        rig.drop_file(&fixture("wav.wav"), false).unwrap();
        rig.wait_until_loaded("wav");

        rig.drop_file(&fixture("bad/not-audio.mp3"), false).unwrap();

        assert_eq!(
            rig.wait_for_event("loadFailed"),
            json!({"loadId": 2, "reason": "unsupported", "file": "not-audio.mp3", "byModule": false})
        );
        let state = rig.state();
        assert_eq!(state["currentSong"]["title"], "wav");
        assert_eq!(state["isReady"], true);
        assert_eq!(rig.open_toasts(), json!([]));
    }

    #[test]
    fn a_load_refused_for_reads_that_hang_is_said_in_the_deck_and_in_a_toast_of_the_app() {
        let rig = Rig::new();

        let failed = DeckEvent::LoadFailed {
            load_id: 1,
            path: "song.wav".into(),
            reason: LoadError::Busy,
        };
        let mut inner = rig.deck.lock();
        inner.loads.push_back(PendingLoad {
            request_id: 1,
            by_module: false,
            plays: false,
            song_id: None,
            path: None,
            sent: Some((1, load_of(Path::new("song.wav")))),
            deck_gone: None,
        });
        rig.deck.take_in(&mut inner, failed);
        drop(inner);

        assert_eq!(
            rig.wait_for_event("loadFailed"),
            json!({"loadId": 1, "reason": "busy", "file": "song.wav", "byModule": false})
        );
        let open = rig.open_toasts();
        assert_eq!(open.as_array().unwrap().len(), 1, "{open}");
        assert_eq!(open[0]["kind"], "warning");
        assert_eq!(open[0]["messageKey"], "deck_too_many_hanging");
        assert_eq!(open[0]["params"], json!({"deck": "A"}));
    }

    #[test]
    fn the_toast_for_reads_that_hang_names_the_deck_in_every_language() {
        for messages in [
            include_str!("../../ui/messages/en.json"),
            include_str!("../../ui/messages/nl.json"),
        ] {
            let messages: Value = serde_json::from_str(messages).unwrap();
            let text = messages["deck_too_many_hanging"].as_str().unwrap();
            assert!(text.contains("{deck}"), "{text}");
        }
    }

    #[test]
    fn a_song_that_loaded_right_before_a_failed_load_is_in_the_state_before_the_failure() {
        let rig = Rig::new();
        rig.stop_the_pump();
        rig.drop_file(&fixture("opus.opus"), false).unwrap();
        let mut answers = vec![rig.next_deck_event()];
        rig.drop_file(&fixture("bad/empty.mp3"), false).unwrap();
        answers.push(rig.next_deck_event());

        for answer in answers {
            rig.deck.take_in(&mut rig.deck.lock(), answer);
        }

        let messages = rig.messages_until_event("loadFailed");
        let song = messages.iter().rev().find_map(|message| match message {
            StoreMessage::Patch { changes, .. } => changes.get("currentSong"),
            _ => None,
        });
        assert_eq!(song.unwrap()["title"], "opus", "{messages:?}");
    }

    #[test]
    fn a_load_that_failed_just_as_a_newer_one_took_its_place_says_nothing() {
        let rig = Rig::new();
        rig.stop_the_pump();
        rig.drop_file(&fixture("bad/empty.mp3"), false).unwrap();
        let failed = rig.next_deck_event();
        rig.drop_file(&fixture("wav.wav"), false).unwrap();

        rig.deck.take_in(&mut rig.deck.lock(), failed);

        let events = rig.events_within(Duration::from_millis(100));
        assert!(events.is_empty(), "{events:?}");
        let loaded = rig.next_deck_event();
        rig.deck.take_in(&mut rig.deck.lock(), loaded);
        assert_eq!(rig.deck.lock().song.as_ref().unwrap().request_id, 2);
        assert!(rig.deck.lock().loads.is_empty());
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
    fn a_play_on_an_empty_deck_waiting_for_a_load_that_fails_is_dropped() {
        let rig = Rig::new();

        let request = rig.deck.ask(false).unwrap();
        rig.deck.play();
        request.load_file(&fixture("bad/empty.mp3")).unwrap();

        rig.wait_for_event("loadFailed");
        rig.drop_file(&fixture("wav.wav"), false).unwrap();
        rig.assert_waits_at_its_start("wav");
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
        assert!(matches!(engine_decks(&None), Err(DeckError::NoEngine)));
    }

    #[test]
    fn the_state_names_the_meter_of_the_deck() {
        let rig = Rig::new();

        let state = rig.wait_for("the deck", |state| !state.is_empty());

        let meter = state["meter"].as_str().unwrap();
        assert!(meter.starts_with("node-"), "{meter}");
    }

    #[test]
    fn a_removed_deck_leaves_the_store_and_never_comes_back() {
        let rig = Rig::new();
        rig.drop_file(&fixture("wav.wav"), false).unwrap();
        rig.wait_until_loaded("wav");
        let looking_up = rig.deck.ask(false).unwrap();
        rig.engine.set_players(Vec::new());

        rig.deck.remove();
        rig.deck.play();
        rig.deck.set_volume(0.5);
        rig.deck.tick();
        let late_load = looking_up.load_file(&fixture("opus.opus"));

        assert_eq!(late_load, Ok(()));
        assert!(rig.state().is_empty(), "{:?}", rig.state());
        assert_eq!(rig.deck.ask(false).err(), Some(DeckError::NoDeck));
        let events = rig.events_within(Duration::from_millis(100));
        assert!(events.is_empty(), "{events:?}");
    }
}
