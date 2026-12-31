use std::io;
use std::mem;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender, TryRecvError};
use std::thread::{self, JoinHandle, Thread};
use std::time::{Duration, Instant};

use rtrb::{Consumer, Producer, RingBuffer};
use streamline_core::priority::{lower_to_lowest, raise_above_normal};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::io::MediaSource;

use crate::engine_format::ToEngineFormat;
use crate::gated_file::GatedFile;
use crate::metadata::metadata_of;
use crate::read_gate::DeckBusy;
use crate::song_file::{open_song_file, stop_reads};
use crate::song_length::find_length;
use crate::source::{Source, packet_error};
use crate::{ENGINE_SAMPLE_RATE, LoadError, Metadata, ReadGate, SeekPoints};

/// Audio a load decodes before the deck is ready: 100 ms (SPK-06).
pub const READY_FRAMES: usize = 4_800;
/// Read-ahead the deck keeps: 10 s (SPK-06).
const RING_FRAMES: usize = 480_000;

const DECK_THREAD: &str = "deck";
const SONG_THREAD: &str = "deck-song";
const LENGTH_THREAD: &str = "deck-length";
/// The deck runs one load at a time. A load that a newer one replaced or that gave up stops, and so
/// does the thread of a song that left the deck. A read that hangs is stopped where the platform can
/// do that (`song_file`). The deck leaves the others to end when their file answers, and starts no
/// load while this many of them still hang.
const MAX_ABANDONED_READS: usize = 64;
/// While this many hang there is no room for a load of a module. The rest is for those of the user.
const MAX_ABANDONED_READS_FOR_MODULES: usize = MAX_ABANDONED_READS / 2;
/// A load that is not ready after this fails: its file hangs, such as on a share that went away.
const LOAD_LIMIT: Duration = Duration::from_secs(10);
/// A seek holds the read gate for this long at most: its file hangs, such as one on a share that
/// went away, and scans and analysis mustn't wait for it for good. The same limit as a load.
const SEEK_GATE_LIMIT: Duration = LOAD_LIMIT;
/// How often the deck's thread looks whether the ring has room, and whether a load or seek hit its
/// limit. A command, or an answer of a song's thread, wakes it at once.
const IDLE_WAIT: Duration = Duration::from_millis(10);
/// How often a load checks whether the engine has dropped the old audio.
const SYNC_WAIT: Duration = Duration::from_millis(1);
/// The deck tops up the ring once this much of it is free.
const REFILL_FRAMES: usize = 4_096;
/// A switch to new audio while the deck plays fades the old audio out and the new audio in over
/// 5 ms, so a seek doesn't click. It fits in one 256-frame engine block.
const FADE_FRAMES: usize = 240;

#[derive(Debug, Clone, PartialEq)]
pub enum DeckEvent {
    Loaded {
        /// What `Deck::load` returned for this load.
        load_id: u64,
        path: PathBuf,
        /// `None` when the file doesn't say, such as a raw AAC file or an MP3 without a LAME tag. A
        /// [`DeckEvent::LengthFound`] follows then.
        duration: Option<Duration>,
        /// The tags of the file, for a [`Deck::load_with_metadata`].
        metadata: Option<Metadata>,
    },
    /// The file didn't load, and the deck is as it was: a song that was playing plays on. A file
    /// that goes bad after it loaded isn't reported: a damaged packet is skipped, and a file that
    /// can't be read on ends the song like its end does.
    LoadFailed {
        /// What `Deck::load` returned for this load.
        load_id: u64,
        path: PathBuf,
        reason: LoadError,
    },
    /// How long the song on the deck is, when its file doesn't say it. This takes a read of the whole
    /// file, which starts once the read-ahead of the song is full and waits while a deck loads or
    /// seeks. A file that can't be read to its end has no such event.
    LengthFound {
        /// What `Deck::load` returned for the load of the song. The deck can have another by now.
        load_id: u64,
        duration: Duration,
    },
    /// The audio at the new position is ready.
    Seeked {
        /// Where playback goes on: the asked position for an exact seek, near it for a coarse one.
        position: Duration,
    },
}

/// How precisely a seek lands (ADR 0001).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeekMode {
    /// Lands on the exact frame: for cue points and any position the user keeps.
    Exact,
    /// Lands near the position and is fast even in long MP3s: for scrubbing. On an MP3 it can land
    /// seconds off, the position it reports is a guess from the bitrate, and the first frames after
    /// it can decode wrong.
    Coarse,
}

/// Opens the file of a load. The flag is set once the deck no longer waits for a read of the file:
/// the load is cancelled, its song left the deck, or the deck stopped.
type Opener =
    Arc<dyn Fn(&Path, &Arc<AtomicBool>) -> io::Result<Box<dyn MediaSource>> + Send + Sync>;

/// What the limits of a load and a seek go by. The tests have one that they move by hand.
pub type Clock = Arc<dyn Fn() -> Instant + Send + Sync>;

enum Command {
    Load(Load),
    Seek(Seek),
    /// Moves the song of this load to its start.
    Rewind(u64),
    Unload,
    Stop,
}

struct Load {
    load_id: u64,
    path: PathBuf,
    seek_points: Option<Arc<SeekPoints>>,
    with_metadata: bool,
}

#[derive(Clone, Copy)]
struct Seek {
    /// The load whose song it moves, or `None` for the newest load.
    load_id: Option<u64>,
    position: Duration,
    mode: SeekMode,
}

#[derive(Default)]
struct Shared {
    /// Bumped by the deck's thread when the ring holds audio of an old load or position.
    flush_requested: AtomicU64,
    /// The last flush the engine side has done.
    flush_done: AtomicU64,
    /// Where the audio after the requested flush starts in the song, in engine frames.
    flush_position: AtomicU64,
    /// The song on the deck can play at the asked position. False while a seek runs.
    ready: AtomicBool,
    /// A load runs, up to and including the switch to its song.
    loading: AtomicBool,
    /// The id of the newest load that the control side asked for, and of the newest one that is
    /// over: its song is on the deck, it failed, or something else took its place.
    loads_started: AtomicU64,
    loads_over: AtomicU64,
    /// Set from the end of a load to the start of an unload, also once the song has ended.
    has_song: AtomicBool,
    /// Nothing comes after what is in the ring: the deck's thread has pushed the last audio of the
    /// song, or no song is loaded. While a seek runs it says so of the audio from before it.
    at_end: AtomicBool,
    /// Set by the deck's thread until the new audio is queued: from the start of a seek, and for a
    /// load from the moment it asks for the old audio to be dropped.
    switching: AtomicBool,
    starved: AtomicBool,
    /// The thread of the load that runs, the one that finds out how long the song is, and the threads
    /// of reads the deck no longer waits for that still run.
    load_threads: AtomicUsize,
    /// Set by the control side: a load that is ready waits with the switch to its song.
    loads_held: AtomicBool,
    /// The rewinds that the control side asked for, and how many of them are over: the audio at the
    /// start is queued, or something else took the place of the rewind.
    rewinds_asked: AtomicU64,
    rewinds_done: AtomicU64,
    /// The same for the unloads. One is over once `has_song` says so.
    unloads_asked: AtomicU64,
    unloads_done: AtomicU64,
}

impl Shared {
    fn is_loading(&self) -> bool {
        self.loads_started.load(Ordering::Acquire) != self.loads_over.load(Ordering::Acquire)
    }

    fn is_rewinding(&self) -> bool {
        self.rewinds_asked.load(Ordering::Acquire) != self.rewinds_done.load(Ordering::Acquire)
    }

    fn is_unloading(&self) -> bool {
        self.unloads_asked.load(Ordering::Acquire) != self.unloads_done.load(Ordering::Acquire)
    }
}

/// The control side of a deck: loads and plays files, and reports what happened. The deck's thread
/// runs the commands and keeps the ring full, and never waits for a file. Each song has a thread of
/// its own that opens, reads and decodes it, because a read can hang.
pub struct Deck {
    commands: Sender<Command>,
    events: Receiver<DeckEvent>,
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

/// Fills the read-ahead of a [`DeckOutput`] by hand, in place of a deck, so a test says which block
/// finds how much of the song.
#[cfg(any(test, feature = "test-hooks"))]
pub struct DeckFeed {
    ring: Producer<f32>,
    shared: Arc<Shared>,
}

#[cfg(any(test, feature = "test-hooks"))]
impl DeckFeed {
    pub fn new() -> (DeckFeed, DeckOutput) {
        let (producer, consumer) = RingBuffer::new(2 * RING_FRAMES);
        let shared = Arc::new(Shared {
            has_song: AtomicBool::new(true),
            ..Shared::default()
        });
        let feed = DeckFeed {
            ring: producer,
            shared: Arc::clone(&shared),
        };
        let mut output = DeckOutput::new(consumer, shared);
        // The switch to the song.
        output.flushes_seen = 1;
        feed.shared.flush_requested.store(1, Ordering::Release);
        (feed, output)
    }

    /// Queues the next frames of the song, interleaved.
    pub fn push(&mut self, samples: &[f32]) {
        self.ring.push_entire_slice(samples).unwrap();
    }

    /// The song ends after what was pushed.
    pub fn end(&self) {
        self.shared.at_end.store(true, Ordering::Release);
    }
}

/// The engine side of a deck. Real-time safe: it never locks, allocates or waits.
pub struct DeckOutput {
    ring: Consumer<f32>,
    shared: Arc<Shared>,
    flushes_seen: u64,
    position: u64,
    /// Frames still to fade in, after a switch while playing, a ramp down or a `set_fade_in`.
    fade_in_left: usize,
    /// Whether anything has played since the last switch or rest.
    sounds: bool,
    /// Set by `look_ahead` while there is too little audio to play on: the frames left of the ramp to
    /// silence, and 0 once it is silent.
    ramp_down_left: Option<usize>,
}

impl Deck {
    /// Starts the deck's thread. A load or seek holds `read_gate` busy until it has decoded
    /// its first 100 ms, so background reads wait. A load that is not ready after 10 s fails, and a
    /// seek that is not ready lets go of `read_gate` then and goes on.
    pub fn new(read_gate: Arc<ReadGate>) -> io::Result<(Deck, DeckOutput)> {
        Deck::with_clock(read_gate, Arc::new(Instant::now))
    }

    /// Like [`Deck::new`], with another clock for the limit of a load.
    pub fn with_clock(read_gate: Arc<ReadGate>, clock: Clock) -> io::Result<(Deck, DeckOutput)> {
        Deck::with_opener(read_gate, Arc::new(open_song_file), clock)
    }

    /// Like [`Deck::with_clock`], and runs `before_open` ahead of every open of a file. A test can
    /// hold an open up in it, which a cancelled load can't stop, like one on a share that doesn't
    /// answer.
    #[cfg(feature = "test-hooks")]
    pub fn with_open_hook(
        read_gate: Arc<ReadGate>,
        clock: Clock,
        before_open: impl Fn(&Path) + Send + Sync + 'static,
    ) -> io::Result<(Deck, DeckOutput)> {
        let opener: Opener = Arc::new(move |path, cancelled| {
            before_open(path);
            open_song_file(path, cancelled)
        });
        Deck::with_opener(read_gate, opener, clock)
    }

    fn with_opener(
        read_gate: Arc<ReadGate>,
        opener: Opener,
        clock: Clock,
    ) -> io::Result<(Deck, DeckOutput)> {
        let (producer, consumer) = RingBuffer::new(2 * RING_FRAMES);
        let (command_sender, commands) = mpsc::channel();
        let (event_sender, events) = mpsc::channel();
        let shared = Arc::new(Shared {
            at_end: AtomicBool::new(true),
            ..Shared::default()
        });
        let deck_thread = DeckThread {
            commands,
            events: event_sender,
            shared: Arc::clone(&shared),
            ring: producer,
            read_gate,
            opener,
            clock,
            playing: None,
            pending: Vec::new(),
            pending_at: 0,
            queued: Queued::default(),
        };
        let thread = thread::Builder::new()
            .name(DECK_THREAD.into())
            .spawn(move || deck_thread.run())?;
        let deck = Deck {
            commands: command_sender,
            events,
            shared: Arc::clone(&shared),
            thread: Some(thread),
        };
        Ok((deck, DeckOutput::new(consumer, shared)))
    }

    /// Starts loading a file, and returns the id of the load, which its event carries. A load that
    /// is still reading its file is cancelled, and a cancelled load has no event. The deck plays
    /// the song it has until the new one is ready, and keeps it when the load fails. A load whose
    /// file hangs fails after 10 s.
    pub fn load(&self, path: impl Into<PathBuf>) -> u64 {
        self.send_load(path.into(), None, false)
    }

    /// Like [`Deck::load`], and reads the tags of the file, which come with [`DeckEvent::Loaded`].
    /// The 10 s are for the tags and the song together.
    pub fn load_with_metadata(&self, path: impl Into<PathBuf>) -> u64 {
        self.send_load(path.into(), None, true)
    }

    /// Like [`Deck::load`], and exact seeks in the song start from the seek points that the
    /// analysis pass found, which makes them fast in a long MP3. The points have to be those of
    /// this file as it is now. Ones that don't fit it are not used, and the seek is as slow as
    /// without them.
    pub fn load_with_seek_points(
        &self,
        path: impl Into<PathBuf>,
        seek_points: Arc<SeekPoints>,
    ) -> u64 {
        self.send_load(path.into(), Some(seek_points), false)
    }

    fn send_load(
        &self,
        path: PathBuf,
        seek_points: Option<Arc<SeekPoints>>,
        with_metadata: bool,
    ) -> u64 {
        let load_id = self.shared.loads_started.fetch_add(1, Ordering::AcqRel) + 1;
        self.send(Command::Load(Load {
            load_id,
            path,
            seek_points,
            with_metadata,
        }));
        load_id
    }

    fn send(&self, command: Command) {
        let _ = self.commands.send(command);
        self.wake();
    }

    fn wake(&self) {
        if let Some(thread) = &self.thread {
            thread.thread().unpark();
        }
    }

    /// Moves playback to `position`, and sends `DeckEvent::Seeked` once the audio there is ready.
    /// The deck plays on from where it was until then. A seek right after a load applies to the
    /// new song, and a newer seek replaces one that hasn't started. A seek past the end ends the
    /// song, and so does a read error. Does nothing when no song is loaded.
    pub fn seek(&self, position: Duration, mode: SeekMode) {
        self.send(Command::Seek(Seek {
            load_id: None,
            position,
            mode,
        }));
    }

    /// Like [`Deck::seek`], for the song of the load `load_id` only. It moves at once, also while a
    /// newer load is on its way, and the song of that load starts at its beginning. Once a newer
    /// load has taken its place, the seek does nothing.
    pub fn seek_song(&self, load_id: u64, position: Duration, mode: SeekMode) {
        self.send(Command::Seek(Seek {
            load_id: Some(load_id),
            position,
            mode,
        }));
    }

    /// Like [`Deck::seek_song`] to the start, and the engine plays nothing of the song from before it:
    /// [`DeckOutput::is_rewinding`] says so until the start is ready.
    pub fn rewind_song(&self, load_id: u64) {
        self.shared.rewinds_asked.fetch_add(1, Ordering::AcqRel);
        self.send(Command::Rewind(load_id));
    }

    /// Whether a [`Deck::rewind_song`] is on its way.
    pub fn is_rewinding(&self) -> bool {
        self.shared.is_rewinding()
    }

    /// Takes the song out of the deck, and drops the audio of it that the engine didn't play yet. A
    /// load that is on its way is cancelled, and has no event.
    pub fn unload(&self) {
        self.shared.unloads_asked.fetch_add(1, Ordering::AcqRel);
        self.send(Command::Unload);
    }

    /// While loads are held, a load that is ready waits with taking the place of the song, which
    /// plays on. A newer load cancels one that waits.
    pub fn hold_loads(&self, held: bool) {
        if self.shared.loads_held.swap(held, Ordering::AcqRel) != held {
            self.wake();
        }
    }

    pub fn events(&self) -> &Receiver<DeckEvent> {
        &self.events
    }

    /// Whether a module can load a song. While many files hang only the user can. Ask it before the
    /// load, which would cancel one that is on its way. That one counts too, as its file can hang.
    pub fn has_room_for_modules(&self) -> bool {
        self.shared.load_threads.load(Ordering::Relaxed) < MAX_ABANDONED_READS_FOR_MODULES
    }

    /// The song can play from the asked position: false while a load or seek runs.
    pub fn is_ready(&self) -> bool {
        !self.shared.loading.load(Ordering::Acquire) && self.shared.ready.load(Ordering::Acquire)
    }

    /// The engine asked for audio the deck had not read yet.
    pub fn is_buffering(&self) -> bool {
        self.shared.starved.load(Ordering::Relaxed) && !self.shared.at_end.load(Ordering::Acquire)
    }
}

impl Drop for Deck {
    fn drop(&mut self) {
        self.send(Command::Stop);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl DeckOutput {
    fn new(ring: Consumer<f32>, shared: Arc<Shared>) -> Self {
        Self {
            ring,
            shared,
            flushes_seen: 0,
            position: 0,
            fade_in_left: 0,
            sounds: false,
            ramp_down_left: None,
        }
    }

    /// Drops the audio of a previous load or position. Call it every engine block while the deck
    /// is paused: a load or seek only becomes ready once the old audio is gone. `read` does it
    /// while the deck plays, with a fade. What plays after this doesn't fade in.
    pub fn sync(&mut self) {
        // Nothing waits for audio any more. The last block before the pause can have come up short.
        self.shared.starved.store(false, Ordering::Relaxed);
        if let Some(flush) = self.flush_requested() {
            self.flush(flush);
        }
        self.fade_in_left = 0;
        self.sounds = false;
        self.ramp_down_left = None;
    }

    /// Call it before a `read` of `frames` frames, so a song whose read-ahead falls behind goes silent
    /// over 5 ms. The read plays in full while a whole ramp is left after it, or when the song ends
    /// before that. Otherwise it ramps down: the read after it may find nothing new, and then it is too
    /// late for a ramp. The song is silent until there is enough, and comes back over 5 ms with the next
    /// frame.
    pub fn look_ahead(&mut self, frames: usize) {
        // The ring goes first: all of the song is in it once `at_end` says so.
        let has_enough = self.ring.slots() / 2 >= frames + FADE_FRAMES
            || self.shared.at_end.load(Ordering::Acquire);
        match self.ramp_down_left {
            // The last frame of the ramp would be silent, so it stays for when the song goes on.
            None if !has_enough => {
                self.ramp_down_left = Some(if self.sounds { FADE_FRAMES - 1 } else { 0 });
            }
            Some(0) if has_enough => self.ramp_down_left = None,
            _ => {}
        }
    }

    /// Whether the next frames that it has fade in over 5 ms, like after a switch while playing. For
    /// a song that goes on after a pause, which clicks otherwise.
    pub fn set_fade_in(&mut self, fades_in: bool) {
        self.fade_in_left = if fades_in { FADE_FRAMES } else { 0 };
    }

    /// Fills `out` with interleaved 48 kHz stereo. Returns the frames written; the caller fills
    /// the rest with silence. Fewer than asked means the file ended, the read-ahead fell behind, or
    /// a load or seek is switching: the block that switches fades the old audio out over at
    /// most `FADE_FRAMES` frames, and the blocks after it can be empty until the new audio is
    /// ready.
    pub fn read(&mut self, out: &mut [f32]) -> usize {
        let mut switches = self.shared.switching.load(Ordering::Acquire);
        let mut faded = 0;
        if let Some(flush) = self.flush_requested() {
            faded = self.fade_out(out);
            self.flush(flush);
            self.fade_in_left = FADE_FRAMES;
            switches = true;
        }
        faded + self.take(&mut out[2 * faded..], switches)
    }

    /// Like `read`, for a song that stops in this block: it plays on without a switch to new audio.
    /// Call `sync` after it, so that a start after that has all of the new audio, without a fade.
    pub fn read_out(&mut self, out: &mut [f32]) -> usize {
        let switches = self.shared.switching.load(Ordering::Acquire);
        self.take(out, switches)
    }

    /// `switches` is whether the ring switched to new audio when the block began.
    fn take(&mut self, out: &mut [f32], switches: bool) -> usize {
        let wanted = out.len() / 2;
        let frames = self.pop(out);
        self.position += frames as u64;
        // While the ring switches to new audio, a short read isn't buffering. The switch can also
        // end between taking the audio and here. `at_end` is read before `switching`: the deck's
        // thread sets `switching` before it clears `at_end`.
        let starved = frames < wanted
            && !switches
            && !self.shared.at_end.load(Ordering::Acquire)
            && !self.shared.switching.load(Ordering::Acquire);
        self.shared.starved.store(starved, Ordering::Relaxed);
        frames
    }

    /// The last `read` came up short because the deck had not read far enough ahead. A
    /// short read while a load or seek switches, or at the end of the song, doesn't count.
    pub fn is_starved(&self) -> bool {
        self.shared.starved.load(Ordering::Relaxed)
    }

    /// Where playback is in the song, in frames: where the last load or seek started, plus the
    /// frames read since.
    pub fn position(&self) -> u64 {
        self.position
    }

    /// Everything up to the end of the song has been read and no seek runs, or no song is loaded.
    pub fn is_finished(&self) -> bool {
        self.shared.at_end.load(Ordering::Acquire)
            && !self.shared.switching.load(Ordering::Acquire)
            && self.ring.is_empty()
    }

    /// The audio it has is from before a [`Deck::rewind_song`], so it mustn't play. Call `sync`
    /// instead of `read` until this is over.
    pub fn is_rewinding(&self) -> bool {
        self.shared.is_rewinding()
    }

    /// The audio that plays next isn't there yet: a load, a seek or a rewind is on its way. A load is
    /// from the moment that [`Deck::load`] is called, also while [`Deck::hold_loads`] holds it.
    pub fn is_on_its_way(&self) -> bool {
        self.is_loading() || self.shared.switching.load(Ordering::Acquire) || self.is_rewinding()
    }

    /// A load is on its way. It is over before its event is sent.
    pub fn is_loading(&self) -> bool {
        self.shared.is_loading()
    }

    /// A song has been loaded, and not taken out since. It stays after it has ended, and it is gone
    /// from the moment that [`Deck::unload`] is called.
    pub fn has_song(&self) -> bool {
        // In this order: an unload that is over has cleared `has_song`.
        !self.shared.is_unloading() && self.shared.has_song.load(Ordering::Acquire)
    }

    /// Goes up when the audio switches to a new load or position, or to none, and only then.
    pub fn switches(&self) -> u64 {
        self.flushes_seen
    }

    fn flush_requested(&self) -> Option<u64> {
        let requested = self.shared.flush_requested.load(Ordering::Acquire);
        (requested != self.flushes_seen).then_some(requested)
    }

    fn flush(&mut self, requested: u64) {
        let stale = self.ring.slots();
        if let Ok(chunk) = self.ring.read_chunk(stale) {
            chunk.commit_all();
        }
        self.flushes_seen = requested;
        self.position = self.shared.flush_position.load(Ordering::Relaxed);
        self.fade_in_left = 0;
        self.sounds = false;
        self.ramp_down_left = None;
        self.shared.flush_done.store(requested, Ordering::Release);
    }

    /// Plays the next frames of the old audio into `out`, fading to silence. Returns the frames
    /// written.
    fn fade_out(&mut self, out: &mut [f32]) -> usize {
        let length = FADE_FRAMES.min(out.len() / 2);
        let frames = self.pop(&mut out[..2 * length]);
        for (index, frame) in out[..2 * frames]
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .enumerate()
        {
            let gain = 1.0 - (index + 1) as f32 / frames as f32;
            frame[0] *= gain;
            frame[1] *= gain;
        }
        frames
    }

    /// Moves the next frames that sound into `out`, with the fade-in and the ramp down on them.
    /// Returns the frames written.
    fn pop(&mut self, out: &mut [f32]) -> usize {
        let most = self
            .ramp_down_left
            .map_or(out.len() / 2, |left| left.min(out.len() / 2));
        let (read, _) = self.ring.pop_partial_slice(&mut out[..2 * most]);
        let frames = read.len() / 2;
        self.fade_in(&mut out[..2 * frames]);
        self.ramp_down(&mut out[..2 * frames]);
        self.sounds |= frames > 0;
        frames
    }

    fn ramp_down(&mut self, samples: &mut [f32]) {
        let Some(left) = &mut self.ramp_down_left else {
            return;
        };
        for frame in samples.as_chunks_mut::<2>().0 {
            let gain = *left as f32 / FADE_FRAMES as f32;
            frame[0] *= gain;
            frame[1] *= gain;
            *left -= 1;
            if *left == 0 {
                self.fade_in_left = FADE_FRAMES;
            }
        }
    }

    fn fade_in(&mut self, samples: &mut [f32]) {
        for frame in samples
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .take(self.fade_in_left)
        {
            let gain = (FADE_FRAMES - self.fade_in_left + 1) as f32 / FADE_FRAMES as f32;
            frame[0] *= gain;
            frame[1] *= gain;
            self.fade_in_left -= 1;
        }
    }
}

/// What the thread of a song reads and decodes.
struct SongFile {
    path: PathBuf,
    /// That of the load, for the opens of the file after it. `Playing::leave` sets it too.
    cancelled: Arc<AtomicBool>,
    seek_points: Option<Arc<SeekPoints>>,
    source: Source,
    converter: ToEngineFormat,
    decoded_all: bool,
    /// The error that ended the song early.
    read_error: Option<LoadError>,
}

impl SongFile {
    /// Decodes the next packet into `out`. Returns false once the song is done.
    fn decode_into(&mut self, out: &mut Vec<f32>) -> bool {
        if self.decoded_all {
            return false;
        }
        match self.source.next_packet() {
            Ok(Some(packet)) => {
                self.converter.push(packet.samples, packet.channels, out);
                return true;
            }
            Ok(None) => {}
            // A read error, such as the file going away mid-play, ends the song: playback runs
            // out what was decoded and stops.
            Err(err) => self.read_error = Some(packet_error(err)),
        }
        self.converter.finish(out);
        self.decoded_all = true;
        false
    }

    /// Moves the source to `position`. An exact seek starts from a seek point when one fits.
    fn seek_source(
        &mut self,
        position: Duration,
        mode: SeekMode,
        opener: &Opener,
    ) -> Result<(), SymphoniaError> {
        if mode == SeekMode::Exact
            && let Some(seek_points) = &self.seek_points
            && let Some(point) = self.source.seek_point_before(seek_points, position)
            && let Ok(media) = opener(&self.path, &self.cancelled)
            && self.source.seek_from_point(position, point, media).is_ok()
        {
            return Ok(());
        }
        self.source.seek(position, mode)
    }

    /// Moves to `position` and decodes the first 100 ms there. Returns that audio and where it
    /// starts.
    fn seek(
        &mut self,
        position: Duration,
        mode: SeekMode,
        opener: &Opener,
    ) -> (Vec<f32>, Duration) {
        // Symphonia's MP4 reader can't seek once it has read to the end of the file, so a seek
        // after the end opens the file again.
        if self.decoded_all {
            match open(opener, &self.path, &self.cancelled) {
                Ok((source, _)) => self.source = source,
                Err(_) => return (Vec::new(), position),
            }
        }
        self.converter = ToEngineFormat::new(self.source.sample_rate);
        // Past the end, or after a read error, nothing plays from the position on.
        self.decoded_all = self.seek_source(position, mode, opener).is_err();
        let mut first = Vec::new();
        while first.len() < 2 * READY_FRAMES && self.decode_into(&mut first) {}
        let landed = match mode {
            SeekMode::Exact => position,
            // Where the decoder starts, which can be a packet past where the file reader landed:
            // the Vorbis decoder drops the first packet after a seek.
            SeekMode::Coarse => self.source.landed.unwrap_or(position),
        };
        (first, landed)
    }

    /// Answers one read after the other, until the deck doesn't need the song any more. A panic in
    /// a decoder ends the thread, and with it the song.
    fn answer_reads(
        mut self,
        reads: &Receiver<Read>,
        answers: &SyncSender<Answer>,
        opener: &Opener,
        deck_thread: &Thread,
    ) {
        raise_above_normal(SONG_THREAD);
        while let Ok(read) = reads.recv() {
            let (samples, landed) = match read {
                Read::Next(mut samples) => {
                    self.decode_into(&mut samples);
                    (samples, None)
                }
                Read::Seek(position, mode) => {
                    let (first, landed) = self.seek(position, mode, opener);
                    (first, Some(landed))
                }
                Read::Leave(_counted) => return,
            };
            let answer = Answer {
                samples,
                landed,
                decoded_all: self.decoded_all,
            };
            if answers.send(answer).is_err() {
                return;
            }
            deck_thread.unpark();
        }
    }
}

/// What the deck asks the thread of its song, one read at a time.
enum Read {
    /// The next packet, into this buffer.
    Next(Vec<f32>),
    Seek(Duration, SeekMode),
    /// Another song took the place of this one.
    Leave(LoadThread),
}

struct Answer {
    samples: Vec<f32>,
    /// Where the audio starts in the song, after a seek.
    landed: Option<Duration>,
    decoded_all: bool,
}

/// The song on the deck, which a thread of its own reads.
struct Playing {
    load_id: u64,
    duration: Option<Duration>,
    decoded_all: bool,
    reads: SyncSender<Read>,
    answers: Receiver<Answer>,
    /// The flag of the song's opens and reads.
    cancelled: Arc<AtomicBool>,
    thread: JoinHandle<()>,
    /// The read that is not answered yet.
    reading: Option<Reading>,
    /// The file, until the thread that finds out how long the song is starts. `None` when the file
    /// says it, or can't be read twice.
    without_length: Option<PathBuf>,
    length_thread: Option<JoinHandle<()>>,
}

enum Reading {
    Next,
    Seek {
        position: Duration,
        /// Held while the seek reads, until `busy_until`.
        deck_busy: Option<DeckBusy>,
        busy_until: Instant,
    },
}

impl Playing {
    fn ask(&mut self, read: Read, reading: Reading) {
        // A thread that panicked doesn't take it, which `take_answer` finds out.
        let _ = self.reads.send(read);
        self.reading = Some(reading);
    }

    /// Lets the threads of the song end, and stops their reads where that can be done. One that is at
    /// a read can still hang there, so it counts as a load thread until it ends.
    fn leave(self, shared: &Arc<Shared>) {
        if let Some(thread) = self.length_thread {
            stop_reads(&self.cancelled, thread);
        }
        if self.reading.is_some() {
            let _ = self.reads.send(Read::Leave(LoadThread::count(shared)));
            stop_reads(&self.cancelled, self.thread);
        }
    }
}

struct DeckThread {
    commands: Receiver<Command>,
    events: Sender<DeckEvent>,
    shared: Arc<Shared>,
    ring: Producer<f32>,
    read_gate: Arc<ReadGate>,
    opener: Opener,
    clock: Clock,
    playing: Option<Playing>,
    /// Engine-format audio that did not fit in the ring yet.
    pending: Vec<f32>,
    pending_at: usize,
    /// Commands that can't run yet.
    queued: Queued,
}

/// The commands still to run: the latest load, and the latest seek after it.
#[derive(Default)]
struct Queued {
    load: Option<Load>,
    seek: Option<Seek>,
    /// The id of the newest load so far, also when it is no longer queued.
    newest_load: u64,
    /// Goes before the load.
    unload: bool,
    /// All of them so far.
    rewinds: u64,
    unloads: u64,
    stop: bool,
}

impl Queued {
    fn add(&mut self, command: Command) {
        match command {
            Command::Load(load) => {
                self.newest_load = load.load_id;
                self.load = Some(load);
                // A seek for the newest load sent before this one was for the old song.
                self.seek = self.seek.filter(|seek| seek.load_id.is_some());
            }
            Command::Seek(seek) => self.seek = Some(seek),
            Command::Rewind(load_id) => {
                self.seek = Some(Seek {
                    load_id: Some(load_id),
                    position: Duration::ZERO,
                    mode: SeekMode::Exact,
                });
                self.rewinds += 1;
            }
            Command::Unload => {
                self.load = None;
                self.seek = None;
                self.unload = true;
                self.unloads += 1;
            }
            Command::Stop => self.stop = true,
        }
    }

    /// A load on its way is cancelled by a newer one, an unload and a stop.
    fn cancels_a_load(&self) -> bool {
        self.load.is_some() || self.unload || self.stop
    }
}

impl DeckThread {
    fn run(mut self) {
        raise_above_normal(DECK_THREAD);
        while !self.queued.stop {
            if mem::take(&mut self.queued.unload) {
                self.unload();
                continue;
            }
            match self.queued.load.take() {
                Some(load) => self.load(load),
                None => self.play_on(),
            }
        }
        if let Some(playing) = self.playing.take() {
            playing.leave(&self.shared);
        }
    }

    fn unload(&mut self) {
        self.shared.has_song.store(false, Ordering::Release);
        self.shared
            .unloads_done
            .store(self.queued.unloads, Ordering::Release);
        self.end_loads();
        if let Some(playing) = self.playing.take() {
            playing.leave(&self.shared);
        }
        self.switch_to(Vec::new(), Duration::ZERO, None);
        self.shared.ready.store(false, Ordering::Release);
    }

    /// Keeps the song that plays going, and takes the commands that came in. Then it waits until
    /// there may be more to do, but never for a file.
    fn play_on(&mut self) {
        self.take_answer();
        self.let_go_of_a_seek_that_hangs();
        self.take_commands();
        // A newer load goes first: a seek after it is for its song.
        if self.queued.cancels_a_load() {
            return;
        }
        self.start_seek();
        self.end_rewinds();
        self.read_ahead();
        self.find_length();
        let reading = self
            .playing
            .as_ref()
            .is_some_and(|playing| playing.reading.is_some());
        let idle = !reading
            && !self.shared.loading.load(Ordering::Relaxed)
            && self.shared.at_end.load(Ordering::Relaxed);
        if idle {
            thread::park();
        } else {
            thread::park_timeout(IDLE_WAIT);
        }
    }

    /// Every load is over but the one that is still queued.
    fn end_loads(&self) {
        let queued = self.queued.load.as_ref();
        let newest_over = queued.map_or(self.queued.newest_load, |load| load.load_id - 1);
        self.shared.loads_over.store(newest_over, Ordering::Release);
        self.shared.loading.store(false, Ordering::Release);
    }

    fn take_commands(&mut self) {
        while let Ok(command) = self.commands.try_recv() {
            self.queued.add(command);
        }
    }

    fn load(&mut self, load: Load) {
        let gives_up_at = (self.clock)() + LOAD_LIMIT;
        let deck_busy = self.read_gate.deck_busy();
        self.shared.loading.store(true, Ordering::Release);
        let load_id = load.load_id;
        let path = load.path.clone();
        let (next, first, metadata) = match self.start(load, gives_up_at) {
            Some(Ok(started)) => started,
            None => {
                self.end_loads();
                return;
            }
            Some(Err(reason)) => {
                self.end_loads();
                // A seek for the newest load sent after this one was for the song that failed.
                self.queued.seek = self.queued.seek.filter(|seek| seek.load_id.is_some());
                let _ = self.events.send(DeckEvent::LoadFailed {
                    load_id,
                    path,
                    reason,
                });
                return;
            }
        };

        let deck_busy = if self.shared.loads_held.load(Ordering::Acquire) {
            // The hold can last for seconds, and the wait reads nothing but the song that plays.
            drop(deck_busy);
            if !self.wait_while_held() {
                self.end_loads();
                return;
            }
            self.read_gate.deck_busy()
        } else {
            deck_busy
        };

        let duration = next.duration;
        if let Some(old) = self.playing.replace(next) {
            old.leave(&self.shared);
        }
        if self.switch_to(first, Duration::ZERO, Some(deck_busy)) {
            self.shared.has_song.store(true, Ordering::Release);
            self.end_loads();
            let _ = self.events.send(DeckEvent::Loaded {
                load_id,
                path,
                duration,
                metadata,
            });
        }
    }

    /// Opens the file and decodes its first 100 ms on a thread of its own, which goes on as the
    /// thread of the song, and keeps the old song going meanwhile: a file that hangs, such as one
    /// on a share that doesn't answer, mustn't silence it. `None` when a newer load or a stop
    /// cancelled the load. A load that is not ready at `gives_up_at` fails. A thread that hangs in a
    /// read is left to end when the read does, and while `MAX_ABANDONED_READS` run, a load fails at
    /// once as `Busy`.
    fn start(
        &mut self,
        load: Load,
        gives_up_at: Instant,
    ) -> Option<Result<Started<Playing>, LoadError>> {
        // The load before this one has been answered or cancelled, so every load thread is one of
        // a read the deck no longer waits for.
        if self.shared.load_threads.load(Ordering::Relaxed) >= MAX_ABANDONED_READS {
            return Some(Err(LoadError::Busy));
        }
        let counted = LoadThread::count(&self.shared);
        let cancelled = Arc::new(AtomicBool::new(false));
        let (answer, started) = mpsc::sync_channel(1);
        // Room for a read and for `Read::Leave`, so the deck never waits to send.
        let (reads, asked) = mpsc::sync_channel(2);
        let (answers, answered) = mpsc::sync_channel(1);
        let opener = Arc::clone(&self.opener);
        let load_id = load.load_id;
        let load_cancelled = Arc::clone(&cancelled);
        let deck_thread = thread::current();
        let spawned = thread::Builder::new()
            .name(SONG_THREAD.into())
            .spawn(move || {
                let started = decode_start(&opener, load, &load_cancelled);
                // Before the answer, so the next load never counts a thread that has answered.
                drop(counted);
                let ((song, without_length), first, metadata) = match started {
                    Ok(Some(started)) => started,
                    Ok(None) => return,
                    Err(reason) => {
                        let _ = answer.send(Err(reason));
                        deck_thread.unpark();
                        return;
                    }
                };
                let song_start = (song.source.duration, song.decoded_all, without_length);
                let _ = answer.send(Ok((song_start, first, metadata)));
                deck_thread.unpark();
                song.answer_reads(&asked, &answers, &opener, &deck_thread);
            });
        let thread = match spawned {
            Ok(thread) => thread,
            Err(err) => return Some(Err(LoadError::Io(err.kind()))),
        };
        loop {
            self.play_on();
            if self.queued.cancels_a_load() {
                stop_reads(&cancelled, thread);
                return None;
            }
            match started.try_recv() {
                Ok(Ok(((duration, decoded_all, without_length), first, metadata))) => {
                    let playing = Playing {
                        load_id,
                        duration,
                        decoded_all,
                        reads,
                        answers: answered,
                        cancelled,
                        thread,
                        reading: None,
                        without_length,
                        length_thread: None,
                    };
                    return Some(Ok((playing, first, metadata)));
                }
                Ok(Err(reason)) => return Some(Err(reason)),
                Err(TryRecvError::Empty) if (self.clock)() >= gives_up_at => {
                    stop_reads(&cancelled, thread);
                    return Some(Err(LoadError::Io(io::ErrorKind::TimedOut)));
                }
                Err(TryRecvError::Empty) => {}
                // The thread ended without an answer: it panicked, like a decoder bug would.
                Err(TryRecvError::Disconnected) => return Some(Err(LoadError::Corrupt)),
            }
        }
    }

    /// Keeps the song that plays going until the loads aren't held any more. False when a newer
    /// load or a stop cancelled the load that waits.
    fn wait_while_held(&mut self) -> bool {
        loop {
            // Read before the commands: a newer load that ends the hold is sent before it ends.
            let held = self.shared.loads_held.load(Ordering::Acquire);
            self.take_commands();
            if self.queued.cancels_a_load() {
                return false;
            }
            if !held {
                return true;
            }
            self.play_on();
        }
    }

    /// Asks for the audio of a seek that waits, once the thread of the song has answered the read
    /// before it. The old audio plays until `take_answer` has the new.
    fn start_seek(&mut self) {
        let Some(playing) = &mut self.playing else {
            return;
        };
        if playing.reading.is_some() {
            return;
        }
        // During a load, a seek for the newest load waits for the new song.
        let loading = self.shared.loading.load(Ordering::Relaxed);
        let Some(seek) = self
            .queued
            .seek
            .take_if(|seek| !loading || seek.load_id.is_some())
        else {
            return;
        };
        // A newer load has taken the place of the song the seek is for.
        if seek
            .load_id
            .is_some_and(|load_id| load_id != playing.load_id)
        {
            return;
        }
        let Seek { position, mode, .. } = seek;
        let busy_until = (self.clock)() + SEEK_GATE_LIMIT;
        let deck_busy = Some(self.read_gate.deck_busy());
        self.shared.switching.store(true, Ordering::Release);
        self.shared.ready.store(false, Ordering::Release);
        playing.ask(
            Read::Seek(position, mode),
            Reading::Seek {
                position,
                deck_busy,
                busy_until,
            },
        );
    }

    /// Lets the song play again once no seek waits or runs: the last one has queued its audio, or
    /// had no song to move.
    fn end_rewinds(&self) {
        let seeking = self
            .playing
            .as_ref()
            .is_some_and(|playing| matches!(playing.reading, Some(Reading::Seek { .. })));
        if self.playing.is_none() || (self.queued.seek.is_none() && !seeking) {
            self.shared
                .rewinds_done
                .store(self.queued.rewinds, Ordering::Release);
        }
    }

    /// Lets background reads go on once the seek has held them up for `SEEK_GATE_LIMIT`. The deck
    /// still waits for the seek, and the seeks of other decks keep holding them up.
    fn let_go_of_a_seek_that_hangs(&mut self) {
        let Some(Playing {
            reading:
                Some(Reading::Seek {
                    deck_busy: deck_busy @ Some(_),
                    busy_until,
                    ..
                }),
            ..
        }) = &mut self.playing
        else {
            return;
        };
        if (self.clock)() >= *busy_until {
            *deck_busy = None;
        }
    }

    /// Takes what the thread of the song has read since the deck asked.
    fn take_answer(&mut self) {
        let Some(playing) = &mut self.playing else {
            return;
        };
        let Some(reading) = playing.reading.take() else {
            return;
        };
        let (samples, landed) = match playing.answers.try_recv() {
            Ok(answer) => {
                playing.decoded_all = answer.decoded_all;
                (answer.samples, answer.landed)
            }
            Err(TryRecvError::Empty) => {
                playing.reading = Some(reading);
                return;
            }
            // A panic in a decoder ends the song, like a read error does.
            Err(TryRecvError::Disconnected) => {
                self.playing = None;
                (Vec::new(), None)
            }
        };
        match reading {
            Reading::Next => {
                self.pending = samples;
                self.pending_at = 0;
                self.push_pending();
            }
            Reading::Seek {
                position,
                deck_busy,
                ..
            } => {
                let landed = landed.unwrap_or(position);
                if self.switch_to(samples, landed, deck_busy) {
                    // First, or the event looks like one from before the rewind.
                    self.end_rewinds();
                    let _ = self.events.send(DeckEvent::Seeked { position: landed });
                }
            }
        }
    }

    /// Queues `first`, audio from `start` into the song, once the engine has dropped the old
    /// audio. The old audio plays until then. False when the deck stops first.
    fn switch_to(&mut self, first: Vec<f32>, start: Duration, deck_busy: Option<DeckBusy>) -> bool {
        self.pending = first;
        self.pending_at = 0;
        self.shared.switching.store(true, Ordering::Release);
        self.shared.at_end.store(false, Ordering::Release);
        let start_frame = (start.as_secs_f64() * f64::from(ENGINE_SAMPLE_RATE)).round() as u64;
        self.shared
            .flush_position
            .store(start_frame, Ordering::Relaxed);
        let flush = self.shared.flush_requested.fetch_add(1, Ordering::AcqRel) + 1;
        // The wait reads nothing from disk, and it lasts until the engine syncs.
        drop(deck_busy);
        // Without an engine output nothing drops the old audio.
        while self.shared.flush_done.load(Ordering::Acquire) != flush && !self.ring.is_abandoned() {
            // The old audio is on its way out, so commands run after the switch: if a new load
            // fails, the deck still has a song.
            self.take_commands();
            if self.queued.stop {
                return false;
            }
            // A 1 ms park lasts until the next timer tick on Windows, up to 15.6 ms, and the
            // engine plays silence until the new audio is queued. A sleep doesn't.
            thread::sleep(SYNC_WAIT);
        }
        self.push_pending();
        self.shared.switching.store(false, Ordering::Release);
        self.shared.ready.store(true, Ordering::Release);
        true
    }

    /// Queues what is decoded while the ring has room, and asks for the next packet once all of it
    /// is in.
    fn read_ahead(&mut self) {
        let Some(playing) = &self.playing else {
            return;
        };
        if playing.reading.is_some()
            || self.shared.at_end.load(Ordering::Acquire)
            || self.ring.slots() < 2 * REFILL_FRAMES
        {
            return;
        }
        self.push_pending();
        if self.pending_at < self.pending.len() || self.shared.at_end.load(Ordering::Acquire) {
            return;
        }
        let mut buffer = mem::take(&mut self.pending);
        buffer.clear();
        self.pending_at = 0;
        if let Some(playing) = &mut self.playing {
            playing.ask(Read::Next(buffer), Reading::Next);
        }
    }

    /// Starts to find out how long the song is, when its file doesn't say it. That reads the whole
    /// file, so it waits until the read-ahead is full: the song itself comes first.
    fn find_length(&mut self) {
        let Some(playing) = &mut self.playing else {
            return;
        };
        let read_ahead_is_full =
            self.shared.at_end.load(Ordering::Acquire) || self.ring.slots() < 2 * REFILL_FRAMES;
        let Some(path) = playing.without_length.take_if(|_| read_ahead_is_full) else {
            return;
        };
        let counted = LoadThread::count(&self.shared);
        let load_id = playing.load_id;
        let opener = Arc::clone(&self.opener);
        let cancelled = Arc::clone(&playing.cancelled);
        let read_gate = Arc::clone(&self.read_gate);
        let events = self.events.clone();
        // Without this thread, nobody knows how long the song is.
        playing.length_thread = thread::Builder::new()
            .name(LENGTH_THREAD.into())
            .spawn(move || {
                let _counted = counted;
                lower_to_lowest(LENGTH_THREAD);
                let Ok(media) = read_gate.read(|| opener(&path, &cancelled)) else {
                    return;
                };
                let media = Box::new(GatedFile::new(media, &read_gate));
                let is_cancelled = || cancelled.load(Ordering::Relaxed);
                if let Some(length) = find_length(media, extension_of(&path), is_cancelled) {
                    let _ = events.send(DeckEvent::LengthFound {
                        load_id,
                        duration: length.duration,
                    });
                }
            })
            .ok();
    }

    fn push_pending(&mut self) {
        let (pushed, _) = self
            .ring
            .push_partial_slice(&self.pending[self.pending_at..]);
        self.pending_at += pushed.len();
        let decoded_all = self
            .playing
            .as_ref()
            .is_none_or(|playing| playing.decoded_all);
        if decoded_all && self.pending_at == self.pending.len() {
            self.shared.at_end.store(true, Ordering::Release);
        }
    }
}

/// Counts a load thread in `Shared::load_threads` until it ends, also when it panics.
struct LoadThread(Arc<Shared>);

impl LoadThread {
    fn count(shared: &Arc<Shared>) -> Self {
        shared.load_threads.fetch_add(1, Ordering::Relaxed);
        Self(Arc::clone(shared))
    }
}

impl Drop for LoadThread {
    fn drop(&mut self) {
        self.0.load_threads.fetch_sub(1, Ordering::Relaxed);
    }
}

/// The song, its first 100 ms, and its tags when the load asked for them.
type Started<T> = (T, Vec<f32>, Option<Metadata>);

/// A song, and what goes in [`Playing::without_length`] with it.
type Opened = (SongFile, Option<PathBuf>);

/// Reads the tags when the load asks for them, opens the file and decodes its first 100 ms. `None`
/// once the load is cancelled.
fn decode_start(
    opener: &Opener,
    load: Load,
    cancelled: &Arc<AtomicBool>,
) -> Result<Option<Started<Opened>>, LoadError> {
    let metadata = load
        .with_metadata
        .then(|| metadata_of(&load.path, opener(&load.path, cancelled)));
    if cancelled.load(Ordering::Relaxed) {
        return Ok(None);
    }
    let (source, can_be_read_twice) = open(opener, &load.path, cancelled)?;
    let without_length =
        (source.duration.is_none() && can_be_read_twice).then(|| load.path.clone());
    let mut song = SongFile {
        path: load.path,
        cancelled: Arc::clone(cancelled),
        seek_points: load.seek_points,
        converter: ToEngineFormat::new(source.sample_rate),
        source,
        decoded_all: false,
        read_error: None,
    };
    let mut first = Vec::new();
    while first.len() < 2 * READY_FRAMES && song.decode_into(&mut first) {
        if cancelled.load(Ordering::Relaxed) {
            return Ok(None);
        }
    }
    if first.is_empty() {
        return Err(song.read_error.unwrap_or(LoadError::NoAudio));
    }
    Ok(Some(((song, without_length), first, metadata)))
}

/// The song, and whether its file can be read twice, which a pipe can't.
fn open(
    opener: &Opener,
    path: &Path,
    cancelled: &Arc<AtomicBool>,
) -> Result<(Source, bool), LoadError> {
    let media = opener(path, cancelled).map_err(|err| LoadError::Io(err.kind()))?;
    let can_be_read_twice = media.is_seekable();
    Ok((Source::open(media, extension_of(path))?, can_be_read_twice))
}

fn extension_of(path: &Path) -> Option<&str> {
    path.extension().and_then(|extension| extension.to_str())
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::io::{Read, Seek, SeekFrom, Write};
    use std::sync::Mutex;

    use super::*;
    use crate::broken_file::{BadSpot, BrokenFile};
    #[cfg(any(target_os = "linux", windows))]
    use crate::test_files::WriteLease;
    use crate::test_files::{SilentPipe, wait_until};

    /// A file on a disk that takes `delay` for every 4 KB read.
    struct SlowFile {
        file: File,
        delay: Duration,
    }

    impl Read for SlowFile {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            thread::sleep(self.delay);
            let length = buffer.len().min(4_096);
            self.file.read(&mut buffer[..length])
        }
    }

    impl Seek for SlowFile {
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            self.file.seek(to)
        }
    }

    impl MediaSource for SlowFile {
        fn is_seekable(&self) -> bool {
            true
        }

        fn byte_len(&self) -> Option<u64> {
            self.file.metadata().ok().map(|metadata| metadata.len())
        }
    }

    fn deck_with_opener(
        opener: impl Fn(&Path) -> io::Result<Box<dyn MediaSource>> + Send + Sync + 'static,
    ) -> (Deck, DeckOutput) {
        Deck::with_opener(
            Arc::new(ReadGate::new()),
            Arc::new(move |path, _| opener(path)),
            Arc::new(Instant::now),
        )
        .unwrap()
    }

    /// Opens files whose name starts with "slow" through a `SlowFile`.
    fn deck_with_slow_files(delay: Duration) -> (Deck, DeckOutput) {
        deck_with_opener(move |path| {
            let file = File::open(path)?;
            let slow = path
                .file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("slow"));
            if slow {
                Ok(Box::new(SlowFile { file, delay }))
            } else {
                Ok(Box::new(file))
            }
        })
    }

    /// Opens files whose name starts with "panic" or "failing" through a `BrokenFile`.
    fn deck_with_broken_files(broken_after: u64) -> (Deck, DeckOutput) {
        deck_with_opener(move |path| {
            let file = File::open(path)?;
            let name = path.file_name().unwrap().to_string_lossy();
            let panics = name.starts_with("panic");
            if panics || name.starts_with("failing") {
                Ok(Box::new(BrokenFile::new(file, broken_after, panics)))
            } else {
                Ok(Box::new(file))
            }
        })
    }

    /// A file whose reads wait while `stalled` is set, like a disk busy with other work.
    struct StalledFile {
        file: File,
        stalled: Arc<AtomicBool>,
        /// The reads that wait, of every file that shares it.
        waiting: Arc<AtomicUsize>,
    }

    impl Read for StalledFile {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            self.waiting.fetch_add(1, Ordering::Relaxed);
            while self.stalled.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(1));
            }
            self.waiting.fetch_sub(1, Ordering::Relaxed);
            self.file.read(buffer)
        }
    }

    impl Seek for StalledFile {
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            self.file.seek(to)
        }
    }

    impl MediaSource for StalledFile {
        fn is_seekable(&self) -> bool {
            true
        }

        fn byte_len(&self) -> Option<u64> {
            self.file.metadata().ok().map(|metadata| metadata.len())
        }
    }

    /// Loads `song` through a `StalledFile` and waits until the read-ahead has all of it, so only a
    /// seek reads the file after that.
    fn load_stallable(
        read_gate: Arc<ReadGate>,
        song: &Path,
        stalled: &Arc<AtomicBool>,
    ) -> (Deck, DeckOutput) {
        let stalled = Arc::clone(stalled);
        let (deck, mut output) = Deck::with_opener(
            read_gate,
            Arc::new(move |path, _| {
                let file = File::open(path)?;
                let stalled = Arc::clone(&stalled);
                let waiting = Arc::default();
                Ok(Box::new(StalledFile {
                    file,
                    stalled,
                    waiting,
                }))
            }),
            Arc::new(Instant::now),
        )
        .unwrap();
        deck.load(song);
        assert!(matches!(
            next_event(&deck, &mut output),
            DeckEvent::Loaded { .. }
        ));
        wait_until(
            || deck.shared.at_end.load(Ordering::Acquire),
            "the read-ahead did not finish",
        );
        (deck, output)
    }

    /// Hung files stay hung until this is dropped. A test that fails drops it too, before the deck,
    /// so the threads that hang end. It also has the clock of the deck, which stands still until
    /// the test moves it, and the gate the deck shares with the background reads of the test.
    struct Hang {
        stalled: Arc<AtomicBool>,
        waiting: Arc<AtomicUsize>,
        clock_ms: Arc<AtomicU64>,
        read_gate: Arc<ReadGate>,
    }

    impl Hang {
        fn new() -> Self {
            Self {
                stalled: Arc::new(AtomicBool::new(true)),
                waiting: Arc::default(),
                clock_ms: Arc::default(),
                read_gate: Arc::default(),
            }
        }

        fn wait_for_hung_reads(&self, count: usize) {
            wait_until(
                || self.waiting.load(Ordering::Relaxed) == count,
                "the reads that hang are not the expected number",
            );
        }

        fn clock(&self) -> Clock {
            let clock_ms = Arc::clone(&self.clock_ms);
            let start = Instant::now();
            Arc::new(move || start + Duration::from_millis(clock_ms.load(Ordering::Relaxed)))
        }

        fn pass(&self, time: Duration) {
            self.clock_ms
                .fetch_add(time.as_millis() as u64, Ordering::Relaxed);
        }
    }

    impl Drop for Hang {
        fn drop(&mut self) {
            self.stalled.store(false, Ordering::Relaxed);
        }
    }

    /// Opens files whose name starts with "hung" through a `StalledFile` that waits until the
    /// `Hang` is dropped, files whose name starts with "slow" through a `SlowFile`, and the others
    /// as they are.
    fn deck_with_hung_files(delay: Duration) -> (Deck, DeckOutput, Hang) {
        let hang = Hang::new();
        let stalled = Arc::clone(&hang.stalled);
        let waiting = Arc::clone(&hang.waiting);
        let opener: Opener = Arc::new(move |path, _| {
            let file = File::open(path)?;
            let name = path.file_name().unwrap().to_string_lossy();
            if name.starts_with("hung") {
                Ok(Box::new(StalledFile {
                    file,
                    stalled: Arc::clone(&stalled),
                    waiting: Arc::clone(&waiting),
                }))
            } else if name.starts_with("slow") {
                Ok(Box::new(SlowFile { file, delay }))
            } else {
                Ok(Box::new(file))
            }
        });
        let (deck, output) =
            Deck::with_opener(Arc::clone(&hang.read_gate), opener, hang.clock()).unwrap();
        (deck, output, hang)
    }

    /// Writes `seconds` of 48 kHz stereo silence as a WAV file.
    fn long_wav(directory: &Path, name: &str, seconds: u32) -> PathBuf {
        let data_bytes = seconds * ENGINE_SAMPLE_RATE * 4;
        let mut wav = Vec::new();
        wav.extend(b"RIFF");
        wav.extend((36 + data_bytes).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16_u32.to_le_bytes());
        wav.extend(1_u16.to_le_bytes());
        wav.extend(2_u16.to_le_bytes());
        wav.extend(ENGINE_SAMPLE_RATE.to_le_bytes());
        wav.extend((ENGINE_SAMPLE_RATE * 4).to_le_bytes());
        wav.extend(4_u16.to_le_bytes());
        wav.extend(16_u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend(data_bytes.to_le_bytes());
        wav.resize(wav.len() + data_bytes as usize, 0);
        let path = directory.join(name);
        std::fs::write(&path, wav).unwrap();
        path
    }

    fn fixture_copy(directory: &Path, fixture: &str, name: &str) -> PathBuf {
        let source = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/audio")
            .join(fixture);
        let copy = directory.join(name);
        std::fs::copy(source, &copy).unwrap();
        copy
    }

    const WAIT: Duration = Duration::from_secs(10);

    fn next_event(deck: &Deck, output: &mut DeckOutput) -> DeckEvent {
        let deadline = Instant::now() + WAIT;
        loop {
            output.sync();
            if let Ok(event) = deck.events().recv_timeout(Duration::from_millis(1)) {
                return event;
            }
            assert!(Instant::now() < deadline, "no deck event within 10 s");
        }
    }

    #[test]
    fn a_flac_with_a_bad_spot_before_its_tag_loads_and_plays_up_to_there() {
        let directory = tempfile::tempdir().unwrap();
        let song = fixture_copy(directory.path(), "flac.flac", "tagged.flac");
        let mut tag = b"TAG".to_vec();
        tag.resize(128, 0);
        let length = std::fs::metadata(&song).unwrap().len();
        let mut file = File::options().append(true).open(&song).unwrap();
        file.write_all(&tag).unwrap();
        drop(file);
        let (deck, mut output) = deck_with_opener(move |path| {
            let start = length - 10_000;
            let file = File::open(path)?;
            Ok(Box::new(BadSpot::new(
                file,
                start..start + 1_000,
                usize::MAX,
            )))
        });

        deck.load(&song);
        let event = next_event(&deck, &mut output);

        assert!(matches!(event, DeckEvent::Loaded { .. }), "{event:?}");
        let deadline = Instant::now() + WAIT;
        let mut block = vec![0.0; 2 * 4_096];
        let mut frames_played = 0;
        while !output.is_finished() {
            frames_played += output.read(&mut block);
            assert!(Instant::now() < deadline, "the song did not end");
            thread::sleep(Duration::from_millis(1));
        }
        // The 3 s song has 144,000 frames, and the spot is about 0.3 s before its end.
        assert!(
            (100_000..140_000).contains(&frames_played),
            "{frames_played}"
        );
    }

    /// A file that counts the bytes read from it.
    struct CountingFile {
        file: File,
        bytes_read: Arc<AtomicU64>,
    }

    impl Read for CountingFile {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            let read = self.file.read(buffer)?;
            self.bytes_read.fetch_add(read as u64, Ordering::Relaxed);
            Ok(read)
        }
    }

    impl Seek for CountingFile {
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            self.file.seek(to)
        }
    }

    impl MediaSource for CountingFile {
        fn is_seekable(&self) -> bool {
            true
        }

        fn byte_len(&self) -> Option<u64> {
            self.file.metadata().ok().map(|metadata| metadata.len())
        }
    }

    /// The bytes read from `song` by one exact seek to 500 s, once it has loaded.
    fn bytes_read_by_an_exact_seek(song: &Path, seek_points: Option<Arc<SeekPoints>>) -> u64 {
        let bytes_read = Arc::new(AtomicU64::new(0));
        let counted = Arc::clone(&bytes_read);
        let (deck, mut output) = deck_with_opener(move |path| {
            let file = File::open(path)?;
            let bytes_read = Arc::clone(&counted);
            Ok(Box::new(CountingFile { file, bytes_read }))
        });
        match seek_points {
            Some(seek_points) => {
                deck.load_with_seek_points(song, seek_points);
            }
            None => {
                deck.load(song);
            }
        }
        assert!(matches!(
            next_event(&deck, &mut output),
            DeckEvent::Loaded { .. }
        ));
        wait_until(
            || deck.shared.ready.load(Ordering::Acquire),
            "the deck did not get ready",
        );
        let before = bytes_read.load(Ordering::Relaxed);

        deck.seek(Duration::from_secs(500), SeekMode::Exact);
        assert!(matches!(
            next_event(&deck, &mut output),
            DeckEvent::Seeked { .. }
        ));
        bytes_read.load(Ordering::Relaxed) - before
    }

    #[test]
    fn an_exact_seek_in_a_long_mp3_reads_a_second_from_a_seek_point_instead_of_the_file() {
        let directory = tempfile::tempdir().unwrap();
        let song = directory.path().join("long.mp3");
        let cbr = std::fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/audio/mp3-cbr.mp3"),
        )
        .unwrap();
        // 10 minutes of the fixture's frames, 14 MB.
        std::fs::write(&song, cbr[20 + 626..].repeat(200)).unwrap();
        let analysis = crate::analyze(&song, &Arc::new(ReadGate::new()), || false).unwrap();

        let without = bytes_read_by_an_exact_seek(&song, None);
        let with = bytes_read_by_an_exact_seek(&song, Some(Arc::new(analysis.seek_points)));

        assert!(without > 10_000_000, "{without} bytes without seek points");
        assert!(with < 300_000, "{with} bytes with seek points");
    }

    #[test]
    fn a_new_load_cancels_a_slow_load() {
        let directory = tempfile::tempdir().unwrap();
        let slow = fixture_copy(directory.path(), "mp3-cbr.mp3", "slow.mp3");
        let fast = fixture_copy(directory.path(), "flac.flac", "fast.flac");
        let (deck, mut output) = deck_with_slow_files(Duration::from_millis(20));

        deck.load(&slow);
        thread::sleep(Duration::from_millis(30));
        let started = Instant::now();
        deck.load(&fast);
        let event = next_event(&deck, &mut output);
        assert!(
            matches!(&event, DeckEvent::Loaded { path, .. } if *path == fast),
            "{event:?}"
        );
        assert!(started.elapsed() < Duration::from_millis(500));
        thread::sleep(Duration::from_millis(200));
        output.sync();
        assert!(deck.events().try_recv().is_err());
    }

    #[test]
    fn a_load_event_carries_the_id_of_the_load_when_the_same_file_loads_twice() {
        let directory = tempfile::tempdir().unwrap();
        let slow = fixture_copy(directory.path(), "mp3-cbr.mp3", "slow.mp3");
        let (deck, mut output) = deck_with_slow_files(Duration::from_millis(20));

        let cancelled = deck.load(&slow);
        thread::sleep(Duration::from_millis(30));
        let answered = deck.load(&slow);

        assert_ne!(cancelled, answered);
        assert!(matches!(
            next_event(&deck, &mut output),
            DeckEvent::Loaded { load_id, .. } if load_id == answered
        ));
        thread::sleep(Duration::from_millis(200));
        output.sync();
        assert!(deck.events().try_recv().is_err());
    }

    #[test]
    fn a_slow_disk_shows_buffering() {
        let directory = tempfile::tempdir().unwrap();
        let slow = fixture_copy(directory.path(), "wav.wav", "slow.wav");
        let (deck, mut output) = deck_with_slow_files(Duration::from_millis(5));

        deck.load(&slow);
        assert!(matches!(
            next_event(&deck, &mut output),
            DeckEvent::Loaded { .. }
        ));
        assert!(!deck.is_buffering());
        let mut second = vec![0.0; 2 * 48_000];
        assert!(!output.is_starved());
        assert!(output.read(&mut second) < 48_000);
        assert!(output.is_starved());
        assert!(deck.is_buffering());

        while !output.is_finished() {
            output.read(&mut second);
            thread::sleep(Duration::from_millis(5));
        }
        assert!(!deck.is_buffering());
    }

    /// The read that is busy while the new audio comes in has none yet, and then finds the switch
    /// done.
    #[test]
    fn a_seek_never_counts_as_buffering() {
        let directory = tempfile::tempdir().unwrap();
        let song = fixture_copy(directory.path(), "wav.wav", "song.wav");
        let (deck, mut output) = Deck::new(Arc::new(ReadGate::new())).unwrap();
        deck.load(&song);
        next_event(&deck, &mut output);
        let mut block = [0.0; 2 * 16];

        for seek in 0..200 {
            let before = output.switches();
            deck.seek(Duration::ZERO, SeekMode::Exact);
            wait_until(|| !deck.is_ready(), "the seek did not start");
            while output.switches() == before {
                output.read(&mut block);
                assert!(!output.is_starved(), "at the switch of seek {seek}");
            }
            while output.read(&mut block) == 0 {
                assert!(!output.is_starved(), "after the switch of seek {seek}");
            }
            next_event(&deck, &mut output);
        }
    }

    #[test]
    fn a_deck_that_stops_while_it_buffers_no_longer_says_so_also_not_of_the_next_song() {
        let directory = tempfile::tempdir().unwrap();
        let slow = fixture_copy(directory.path(), "wav.wav", "slow.wav");
        let next = fixture_copy(directory.path(), "flac.flac", "next.flac");
        let (deck, mut output) = deck_with_slow_files(Duration::from_millis(5));
        deck.load(&slow);
        next_event(&deck, &mut output);
        output.read(&mut vec![0.0; 2 * 48_000]);
        assert!(deck.is_buffering());

        output.sync();
        assert!(!deck.is_buffering());

        deck.load(&next);
        next_event(&deck, &mut output);
        assert!(deck.is_ready());
        assert!(!deck.is_buffering());
    }

    #[test]
    fn background_reads_wait_while_a_deck_loads() {
        let directory = tempfile::tempdir().unwrap();
        let song = fixture_copy(directory.path(), "flac.flac", "song.flac");
        let read_gate = Arc::new(ReadGate::new());
        let (opening, opened) = mpsc::channel();
        let (deck, mut output) = Deck::with_opener(
            Arc::clone(&read_gate),
            Arc::new(move |path, _| {
                opening.send(()).unwrap();
                let file = File::open(path)?;
                let delay = Duration::from_millis(5);
                Ok(Box::new(SlowFile { file, delay }))
            }),
            Arc::new(Instant::now),
        )
        .unwrap();

        deck.load(&song);
        opened.recv_timeout(Duration::from_secs(5)).unwrap();
        let shared = Arc::clone(&deck.shared);
        let scan = thread::spawn(move || {
            read_gate.read(|| shared.flush_requested.load(Ordering::Acquire))
        });
        assert!(matches!(
            next_event(&deck, &mut output),
            DeckEvent::Loaded { .. }
        ));
        assert_eq!(
            scan.join().unwrap(),
            1,
            "a background read ran before the first 100 ms were decoded"
        );
    }

    #[test]
    fn background_reads_wait_while_a_deck_seeks() {
        let directory = tempfile::tempdir().unwrap();
        let song = fixture_copy(directory.path(), "wav.wav", "song.wav");
        let read_gate = Arc::new(ReadGate::new());
        let stalled = Arc::new(AtomicBool::new(false));
        let (deck, mut output) = load_stallable(Arc::clone(&read_gate), &song, &stalled);

        stalled.store(true, Ordering::Relaxed);
        let position = Duration::from_secs(1);
        deck.seek(position, SeekMode::Exact);
        wait_until(|| !deck.is_ready(), "the seek did not start");
        let shared = Arc::clone(&deck.shared);
        let scan = thread::spawn(move || {
            read_gate.read(|| shared.flush_requested.load(Ordering::Acquire))
        });
        stalled.store(false, Ordering::Relaxed);
        assert_eq!(
            next_event(&deck, &mut output),
            DeckEvent::Seeked { position }
        );
        assert_eq!(
            scan.join().unwrap(),
            2,
            "a background read ran before the seek decoded its first 100 ms"
        );
    }

    #[test]
    fn a_seeking_deck_plays_on_until_the_new_position_is_ready() {
        let directory = tempfile::tempdir().unwrap();
        let song = fixture_copy(directory.path(), "wav.wav", "song.wav");
        let stalled = Arc::new(AtomicBool::new(false));
        let (deck, mut output) = load_stallable(Arc::new(ReadGate::new()), &song, &stalled);

        stalled.store(true, Ordering::Relaxed);
        let position = Duration::from_secs(1);
        deck.seek(position, SeekMode::Exact);
        wait_until(|| !deck.is_ready(), "the seek did not start");
        let mut block = [0.0; 2 * 256];
        for _ in 0..20 {
            assert_eq!(output.read(&mut block), 256);
        }
        assert_eq!(output.position(), 20 * 256);
        assert!(deck.events().try_recv().is_err());

        stalled.store(false, Ordering::Relaxed);
        assert_eq!(
            next_event(&deck, &mut output),
            DeckEvent::Seeked { position }
        );
        assert_eq!(output.position(), 48_000);
    }

    #[test]
    fn a_seeking_deck_is_not_finished() {
        let directory = tempfile::tempdir().unwrap();
        let song = fixture_copy(directory.path(), "wav.wav", "song.wav");
        let stalled = Arc::new(AtomicBool::new(false));
        let (deck, mut output) = load_stallable(Arc::new(ReadGate::new()), &song, &stalled);
        let mut block = [0.0; 2 * 4_096];
        while !output.is_finished() {
            output.read(&mut block);
        }

        stalled.store(true, Ordering::Relaxed);
        let position = Duration::from_secs(1);
        deck.seek(position, SeekMode::Exact);
        wait_until(|| !deck.is_ready(), "the seek did not start");
        let finished_while_seeking = output.is_finished();
        stalled.store(false, Ordering::Relaxed);
        assert!(!finished_while_seeking);
        assert_eq!(
            next_event(&deck, &mut output),
            DeckEvent::Seeked { position }
        );
        assert!(!output.is_finished());
    }

    #[test]
    fn a_song_that_runs_out_while_it_seeks_is_not_buffering() {
        let directory = tempfile::tempdir().unwrap();
        let song = fixture_copy(directory.path(), "wav.wav", "song.wav");
        let stalled = Arc::new(AtomicBool::new(false));
        let (deck, mut output) = load_stallable(Arc::new(ReadGate::new()), &song, &stalled);
        let mut block = [0.0; 2 * 256];
        while output.ring.slots() >= block.len() {
            output.read(&mut block);
        }

        stalled.store(true, Ordering::Relaxed);
        let position = Duration::from_secs(1);
        deck.seek(position, SeekMode::Exact);
        wait_until(|| !deck.is_ready(), "the seek did not start");
        let read = output.read(&mut block);
        let starved = (output.is_starved(), deck.is_buffering());
        stalled.store(false, Ordering::Relaxed);
        assert!(read < 256);
        assert_eq!(starved, (false, false));
        assert_eq!(
            next_event(&deck, &mut output),
            DeckEvent::Seeked { position }
        );
    }

    #[test]
    fn the_last_block_of_a_song_leaves_the_audio_it_switches_to_whole() {
        let directory = tempfile::tempdir().unwrap();
        let song = fixture_copy(directory.path(), "wav.wav", "song.wav");
        let (deck, mut output) = Deck::new(Arc::new(ReadGate::new())).unwrap();
        deck.load(&song);
        next_event(&deck, &mut output);
        let mut start = [0.0; 4 * 256];
        output.read(&mut start);

        deck.rewind_song(1);
        output.sync();
        next_event(&deck, &mut output);
        let mut block = [0.0; 2 * 256];
        output.read(&mut block);
        deck.rewind_song(1);
        wait_until(
            || output.flush_requested().is_some(),
            "the audio of the rewind did not get ready",
        );
        let switches = output.switches();
        assert_eq!(output.read_out(&mut block), 256);
        assert_eq!(block, start[2 * 256..]);
        assert_eq!(output.switches(), switches);

        output.sync();
        next_event(&deck, &mut output);
        output.read(&mut block);
        assert_eq!(block, start[..2 * 256]);
    }

    #[test]
    fn a_song_that_rested_goes_on_without_the_fade_in_of_a_switch_before_that() {
        let directory = tempfile::tempdir().unwrap();
        let song = fixture_copy(directory.path(), "wav.wav", "song.wav");
        let (deck, mut output) = Deck::new(Arc::new(ReadGate::new())).unwrap();
        deck.load(&song);
        next_event(&deck, &mut output);
        let mut start = [0.0; 2 * 256];
        output.read(&mut start);

        deck.seek(Duration::ZERO, SeekMode::Exact);
        wait_until(
            || output.flush_requested().is_some(),
            "the audio of the seek did not get ready",
        );
        let mut block = [0.0; 2 * 256];
        output.read(&mut block);
        // This syncs, like a player that rests.
        next_event(&deck, &mut output);

        let position = output.position() as usize;
        let read = output.read(&mut block[..2 * (256 - position)]);
        assert_eq!(block[..2 * read], start[2 * position..]);
    }

    #[test]
    fn a_fade_in_starts_at_the_first_frame_there_is_and_goes_on_in_the_next_read() {
        let (mut feed, mut output) = DeckFeed::new();
        output.position = 1_000;
        let mut samples = [0.0; 2 * 300];
        output.set_fade_in(true);
        assert_eq!(output.read(&mut samples), 0);

        feed.push(&[1.0; 2 * 300]);
        let (first, rest) = samples.split_at_mut(2 * 100);
        assert_eq!((output.read(first), output.read(rest)), (100, 200));

        for (index, frame) in samples.as_chunks::<2>().0.iter().enumerate() {
            let gain = (index + 1).min(FADE_FRAMES) as f32 / FADE_FRAMES as f32;
            assert_eq!(*frame, [gain; 2], "frame {index}");
        }
        assert_eq!(output.position(), 1_300);
    }

    #[test]
    fn a_song_that_runs_out_while_it_seeks_ramps_down_and_none_of_it_plays_after_that() {
        let (mut feed, mut output) = DeckFeed::new();
        let shared = Arc::clone(&feed.shared);
        let mut block = [0.0; 2 * 256];
        let mut read = |block: &mut [f32]| {
            output.look_ahead(256);
            (output.read(block), output.position(), output.is_starved())
        };
        feed.push(&[0.5; 2 * 1_000]);
        shared.switching.store(true, Ordering::Release);
        for position in [256, 512] {
            assert_eq!(read(&mut block), (256, position, false));
            assert_eq!(block, [0.5; 2 * 256]);
        }

        assert_eq!(read(&mut block), (FADE_FRAMES - 1, 751, false));
        for (index, frame) in block.as_chunks::<2>().0[..FADE_FRAMES - 1]
            .iter()
            .enumerate()
        {
            let gain = (FADE_FRAMES - 1 - index) as f32 / FADE_FRAMES as f32;
            assert_eq!(*frame, [0.5 * gain; 2], "frame {index}");
        }
        assert_eq!(read(&mut block), (0, 751, false));

        // 249 frames of it are left.
        shared.flush_position.store(5_000, Ordering::Relaxed);
        shared.flush_requested.store(2, Ordering::Release);
        assert_eq!(read(&mut block), (0, 5_000, false));
        assert_eq!(read(&mut block), (0, 5_000, false));
        feed.push(&[0.25; 2 * 1_000]);
        shared.switching.store(false, Ordering::Release);
        assert_eq!(read(&mut block), (256, 5_256, false));
        for (index, frame) in block.as_chunks::<2>().0.iter().enumerate() {
            let gain = (index + 1).min(FADE_FRAMES) as f32 / FADE_FRAMES as f32;
            assert_eq!(*frame, [0.25 * gain; 2], "frame {index}");
        }
    }

    #[test]
    fn a_song_that_reaches_its_end_while_it_seeks_plays_to_its_last_frame() {
        let directory = tempfile::tempdir().unwrap();
        let song = fixture_copy(directory.path(), "wav.wav", "song.wav");
        let play_all = |seeks: bool| {
            let stalled = Arc::new(AtomicBool::new(false));
            let (deck, mut output) = load_stallable(Arc::new(ReadGate::new()), &song, &stalled);
            if seeks {
                stalled.store(true, Ordering::Relaxed);
                deck.seek(Duration::from_secs(1), SeekMode::Exact);
                wait_until(|| !deck.is_ready(), "the seek did not start");
            }
            let mut samples = Vec::new();
            let mut block = [0.0; 2 * 256];
            loop {
                output.look_ahead(256);
                let read = output.read(&mut block);
                samples.extend_from_slice(&block[..2 * read]);
                if read < 256 {
                    break;
                }
            }
            assert_ne!(output.is_finished(), seeks);
            stalled.store(false, Ordering::Relaxed);
            samples
        };

        let whole = play_all(false);
        assert_eq!(whole.len(), 2 * 3 * 48_000);
        assert!(play_all(true) == whole);
    }

    #[test]
    fn a_deck_that_rewinds_says_so_until_the_start_of_the_song_is_ready() {
        let directory = tempfile::tempdir().unwrap();
        let song = fixture_copy(directory.path(), "wav.wav", "song.wav");
        let stalled = Arc::new(AtomicBool::new(false));
        let (deck, mut output) = load_stallable(Arc::new(ReadGate::new()), &song, &stalled);
        let mut start = [0.0; 2 * 256];
        output.read(&mut start);
        assert!(!output.is_rewinding());
        assert!(!output.is_on_its_way());

        stalled.store(true, Ordering::Relaxed);
        deck.rewind_song(1);
        assert!(output.is_on_its_way());
        wait_until(|| !deck.is_ready(), "the rewind did not start");
        let rewinding = output.is_rewinding();
        stalled.store(false, Ordering::Relaxed);
        assert!(rewinding);
        let position = Duration::ZERO;
        assert_eq!(
            next_event(&deck, &mut output),
            DeckEvent::Seeked { position }
        );
        wait_until(|| !output.is_rewinding(), "the rewind did not end");
        let mut block = [0.0; 2 * 256];
        assert_eq!(output.read(&mut block), 256);
        assert_eq!(block, start);
        assert_eq!(output.position(), 256);
    }

    #[test]
    fn a_rewind_has_ended_once_the_deck_says_where_it_went() {
        let directory = tempfile::tempdir().unwrap();
        let song = fixture_copy(directory.path(), "wav.wav", "song.wav");
        let (deck, mut output) = Deck::new(Arc::new(ReadGate::new())).unwrap();
        deck.load(&song);
        next_event(&deck, &mut output);

        let position = Duration::from_secs(1);
        for _ in 0..200 {
            deck.rewind_song(1);
            deck.seek_song(1, position, SeekMode::Exact);
            // Without a wait, to look at the deck right after it sends the event.
            let deadline = Instant::now() + WAIT;
            while deck.events().try_recv() != Ok(DeckEvent::Seeked { position }) {
                assert!(Instant::now() < deadline, "the seek did not land");
                output.sync();
            }
            assert!(!deck.is_rewinding());
        }
    }

    #[test]
    fn a_load_is_on_its_way_from_the_call_until_right_before_its_event() {
        let directory = tempfile::tempdir().unwrap();
        let song = fixture_copy(directory.path(), "wav.wav", "song.wav");
        let missing = directory.path().join("missing.wav");
        let (deck, mut output) = Deck::new(Arc::new(ReadGate::new())).unwrap();
        // Without a wait, to look at the deck right after it sends the event.
        let event_of = |output: &mut DeckOutput| {
            let deadline = Instant::now() + WAIT;
            loop {
                if let Ok(event) = deck.events().try_recv() {
                    return event;
                }
                assert!(Instant::now() < deadline, "the load was not answered");
                output.sync();
            }
        };
        assert!(!output.is_on_its_way());

        for _ in 0..50 {
            deck.load(&missing);
            assert!(matches!(
                event_of(&mut output),
                DeckEvent::LoadFailed { .. }
            ));
            assert!(!output.is_on_its_way());
            assert!(!output.has_song());

            deck.load(&song);
            // It can't be over before the engine syncs.
            assert!(output.is_on_its_way());
            assert!(matches!(event_of(&mut output), DeckEvent::Loaded { .. }));
            assert!(!output.is_on_its_way());
            assert!(output.has_song());

            deck.unload();
        }
    }

    #[test]
    fn a_deck_has_no_song_from_the_call_of_an_unload_until_the_next_load_is_over() {
        let directory = tempfile::tempdir().unwrap();
        let song = fixture_copy(directory.path(), "wav.wav", "song.wav");
        let (deck, mut output) = Deck::new(Arc::new(ReadGate::new())).unwrap();

        for _ in 0..50 {
            deck.load(&song);
            let event = next_event(&deck, &mut output);
            assert!(matches!(event, DeckEvent::Loaded { .. }), "{event:?}");
            assert!(output.has_song());

            deck.unload();
            for _ in 0..20 {
                assert!(!output.has_song());
                output.sync();
                thread::sleep(Duration::from_micros(100));
            }
        }
    }

    #[test]
    fn a_load_that_something_took_the_place_of_is_over_and_a_newer_one_is_not() {
        let directory = tempfile::tempdir().unwrap();
        let song = fixture_copy(directory.path(), "wav.wav", "song.wav");
        let stalled = Arc::new(AtomicBool::new(false));
        let (deck, mut output) = load_stallable(Arc::new(ReadGate::new()), &song, &stalled);
        let load_that_hangs = || {
            stalled.store(true, Ordering::Relaxed);
            deck.load(&song);
        };

        load_that_hangs();
        // The deck has begun with the load by then, and still has the old song.
        wait_until(|| !deck.is_ready(), "the load did not start");
        assert!(output.has_song());
        deck.unload();
        let deadline = Instant::now() + WAIT;
        while output.is_on_its_way() {
            assert!(Instant::now() < deadline, "the load is not over");
            output.sync();
        }
        assert!(!output.has_song());

        load_that_hangs();
        deck.unload();
        let load_id = deck.load(&song);
        let deadline = Instant::now() + Duration::from_millis(50);
        while Instant::now() < deadline {
            assert!(output.is_loading());
            output.sync();
        }
        stalled.store(false, Ordering::Relaxed);
        let event = next_event(&deck, &mut output);
        assert!(
            matches!(event, DeckEvent::Loaded { load_id: loaded, .. } if loaded == load_id),
            "{event:?}"
        );
        assert!(!output.is_on_its_way());
        assert!(output.has_song());
    }

    /// The audio of the seek must not play, so the rewind can't end with it.
    #[test]
    fn a_seek_from_before_a_rewind_does_not_end_it() {
        let directory = tempfile::tempdir().unwrap();
        let song = fixture_copy(directory.path(), "wav.wav", "song.wav");
        let stalled = Arc::new(AtomicBool::new(false));
        let (deck, mut output) = load_stallable(Arc::new(ReadGate::new()), &song, &stalled);

        stalled.store(true, Ordering::Relaxed);
        let position = Duration::from_secs(1);
        deck.seek_song(1, position, SeekMode::Exact);
        wait_until(|| !deck.is_ready(), "the seek did not start");
        deck.rewind_song(1);
        stalled.store(false, Ordering::Relaxed);
        assert_eq!(
            next_event(&deck, &mut output),
            DeckEvent::Seeked { position }
        );
        // The switch to the start waits for the next `sync`.
        assert!(output.is_rewinding());
        let position = Duration::ZERO;
        assert_eq!(
            next_event(&deck, &mut output),
            DeckEvent::Seeked { position }
        );
        wait_until(|| !output.is_rewinding(), "the rewind did not end");
    }

    #[test]
    fn a_rewind_of_a_song_that_left_the_deck_ends_without_a_seek() {
        let directory = tempfile::tempdir().unwrap();
        let song = fixture_copy(directory.path(), "wav.wav", "song.wav");
        let (deck, mut output) = Deck::new(Arc::new(ReadGate::new())).unwrap();
        for _ in 0..2 {
            deck.load(&song);
            next_event(&deck, &mut output);
        }

        deck.rewind_song(1);

        wait_until(|| !output.is_rewinding(), "the rewind did not end");
        deck.unload();
        deck.rewind_song(2);
        let deadline = Instant::now() + WAIT;
        while output.is_rewinding() {
            assert!(Instant::now() < deadline, "an empty deck keeps rewinding");
            output.sync();
        }
        assert!(deck.events().try_recv().is_err());
    }

    #[test]
    fn a_deck_without_its_song_has_nothing_more_to_play_and_takes_the_next_one() {
        let directory = tempfile::tempdir().unwrap();
        let song = fixture_copy(directory.path(), "wav.wav", "song.wav");
        let (deck, mut output) = Deck::new(Arc::new(ReadGate::new())).unwrap();
        deck.load(&song);
        next_event(&deck, &mut output);
        let mut block = [0.0; 2 * 256];
        output.read(&mut block);
        let switches = output.switches();

        deck.unload();

        wait_until(
            || deck.shared.flush_requested.load(Ordering::Acquire) != switches,
            "the song did not leave",
        );
        // The last block fades it out.
        assert_eq!(output.read(&mut block), FADE_FRAMES);
        assert_ne!(output.switches(), switches);
        assert_eq!(block[2 * FADE_FRAMES - 2..2 * FADE_FRAMES], [0.0; 2]);
        wait_until(|| output.is_finished(), "the deck is not empty");
        assert_eq!(output.read(&mut block), 0);
        assert_eq!(output.position(), 0);
        wait_until(|| !deck.is_ready(), "an empty deck is not ready");
        assert!(deck.events().try_recv().is_err());

        let load_id = deck.load(&song);
        let event = next_event(&deck, &mut output);
        assert!(
            matches!(event, DeckEvent::Loaded { load_id: loaded, .. } if loaded == load_id),
            "{event:?}"
        );
        assert_eq!(output.read(&mut block), 256);
    }

    #[test]
    fn an_unload_cancels_the_load_before_it_and_not_the_one_after_it() {
        let directory = tempfile::tempdir().unwrap();
        let hung = fixture_copy(directory.path(), "wav.wav", "hung.wav");
        let song = fixture_copy(directory.path(), "wav.wav", "song.wav");
        let (deck, mut output, hang) = deck_with_hung_files(Duration::ZERO);
        deck.load(&hung);
        hang.wait_for_hung_reads(1);

        deck.unload();
        let load_id = deck.load(&song);

        let event = next_event(&deck, &mut output);
        assert!(
            matches!(event, DeckEvent::Loaded { load_id: loaded, .. } if loaded == load_id),
            "{event:?}"
        );
        assert!(deck.is_ready());
    }

    #[test]
    fn a_load_waiting_for_the_engine_does_not_hold_up_background_reads() {
        let directory = tempfile::tempdir().unwrap();
        let song = fixture_copy(directory.path(), "flac.flac", "song.flac");
        let read_gate = Arc::new(ReadGate::new());
        let (deck, _output) = Deck::new(Arc::clone(&read_gate)).unwrap();

        deck.load(&song);
        let deadline = Instant::now() + Duration::from_secs(5);
        while deck.shared.flush_requested.load(Ordering::Acquire) == 0 {
            assert!(
                Instant::now() < deadline,
                "the load did not decode its start"
            );
            thread::sleep(Duration::from_millis(1));
        }
        let (done, finished) = mpsc::channel();
        thread::spawn(move || read_gate.read(|| done.send(()).unwrap()));
        finished.recv_timeout(Duration::from_secs(5)).unwrap();
    }

    #[test]
    fn a_playing_deck_keeps_its_song_until_the_next_one_is_ready() {
        let directory = tempfile::tempdir().unwrap();
        let playing = fixture_copy(directory.path(), "wav.wav", "playing.wav");
        let next = fixture_copy(directory.path(), "flac.flac", "slow.flac");
        let (deck, mut output) = deck_with_slow_files(Duration::from_millis(50));
        deck.load(&playing);
        assert!(matches!(
            next_event(&deck, &mut output),
            DeckEvent::Loaded { .. }
        ));
        let deadline = Instant::now() + Duration::from_secs(5);
        while !deck.shared.at_end.load(Ordering::Acquire) {
            assert!(Instant::now() < deadline, "the read-ahead did not finish");
            thread::sleep(Duration::from_millis(1));
        }

        deck.load(&next);
        let mut block = [0.0; 2 * 256];
        let mut missing = 0;
        loop {
            let loaded = deck.events().try_recv();
            missing += 256 - output.read(&mut block);
            if loaded.is_ok() {
                break;
            }
            assert!(Instant::now() < deadline, "the next song did not load");
            thread::sleep(Duration::from_millis(5));
        }
        // The switch itself takes a block or two: up to a timer tick on Windows (~16 ms).
        assert!(missing <= 2_400, "{missing} frames of silence");
    }

    #[test]
    fn a_playing_deck_plays_on_while_the_next_song_hangs_for_longer_than_its_read_ahead() {
        let directory = tempfile::tempdir().unwrap();
        let playing = long_wav(directory.path(), "playing.wav", 20);
        let next = fixture_copy(directory.path(), "flac.flac", "hung.flac");
        let (deck, mut output, hang) = deck_with_hung_files(Duration::ZERO);
        deck.load(&playing);
        assert!(matches!(
            next_event(&deck, &mut output),
            DeckEvent::Loaded { .. }
        ));
        wait_until(
            || output.ring.slots() >= 2 * (RING_FRAMES - REFILL_FRAMES),
            "the read-ahead did not fill up",
        );

        let next_load = deck.load(&next);
        wait_until(|| !deck.is_ready(), "the load did not start");
        // Faster than real time: the deck has to read on to get past the 10 s it read ahead.
        let mut block = [0.0; 2 * 256];
        let mut played = 0;
        let deadline = Instant::now() + Duration::from_secs(5);
        while played < 15 * 48_000 && Instant::now() < deadline {
            let frames = output.read(&mut block);
            if frames < 256 {
                thread::sleep(Duration::from_millis(1));
            }
            played += frames;
        }
        assert!(
            played >= 15 * 48_000,
            "the song went silent after {:.1} s",
            played as f64 / 48_000.0
        );
        assert!(deck.events().try_recv().is_err());

        drop(hang);
        assert!(matches!(
            next_event(&deck, &mut output),
            DeckEvent::Loaded { load_id, .. } if load_id == next_load
        ));
    }

    #[test]
    fn a_deck_that_runs_dry_while_the_next_song_loads_is_buffering() {
        let directory = tempfile::tempdir().unwrap();
        let playing = fixture_copy(directory.path(), "wav.wav", "slow.wav");
        let next = fixture_copy(directory.path(), "flac.flac", "hung.flac");
        let (deck, mut output, _hang) = deck_with_hung_files(Duration::from_millis(5));
        deck.load(&playing);
        assert!(matches!(
            next_event(&deck, &mut output),
            DeckEvent::Loaded { .. }
        ));

        deck.load(&next);
        wait_until(|| !deck.is_ready(), "the load did not start");
        let mut second = vec![0.0; 2 * 48_000];
        assert!(output.read(&mut second) < 48_000);
        assert!(output.is_starved());
        assert!(deck.is_buffering());
    }

    /// Windows takes the bytes that wait in a pipe for its length, and a load refuses an empty file.
    #[cfg(windows)]
    struct OfUnknownLength(Box<dyn MediaSource>);

    #[cfg(windows)]
    impl Read for OfUnknownLength {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            self.0.read(buffer)
        }
    }

    #[cfg(windows)]
    impl Seek for OfUnknownLength {
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            self.0.seek(to)
        }
    }

    #[cfg(windows)]
    impl MediaSource for OfUnknownLength {
        fn is_seekable(&self) -> bool {
            false
        }

        fn byte_len(&self) -> Option<u64> {
            None
        }
    }

    /// The deck with the opener of the app, and a named pipe that nothing writes to yet.
    fn deck_with_a_pipe(directory: &Path, clock: Clock) -> (Deck, DeckOutput, SilentPipe) {
        let opener: Opener = Arc::new(|path, cancelled| {
            let media = open_song_file(path, cancelled)?;
            #[cfg(windows)]
            if path.starts_with(r"\\.\pipe") {
                return Ok(Box::new(OfUnknownLength(media)));
            }
            Ok(media)
        });
        let (deck, output) = Deck::with_opener(Arc::default(), opener, clock).unwrap();
        (deck, output, SilentPipe::new(directory))
    }

    #[test]
    fn a_replaced_load_that_waits_on_a_pipe_stops_and_frees_its_place() {
        let directory = tempfile::tempdir().unwrap();
        let fine = fixture_copy(directory.path(), "flac.flac", "fine.flac");
        let (deck, mut output, pipe) = deck_with_a_pipe(directory.path(), Arc::new(Instant::now));
        let load_threads = || deck.shared.load_threads.load(Ordering::Relaxed);
        deck.load_with_metadata(&pipe.path);
        wait_until(|| load_threads() == 1, "the load of the pipe never started");

        let fine_load = deck.load(&fine);

        assert!(matches!(
            next_event(&deck, &mut output),
            DeckEvent::Loaded { load_id, .. } if load_id == fine_load
        ));
        wait_until(|| load_threads() == 0, "the read of the pipe still waits");
    }

    #[test]
    fn a_load_that_waits_on_a_pipe_and_gives_up_stops_and_frees_its_place() {
        let directory = tempfile::tempdir().unwrap();
        let hang = Hang::new();
        let (deck, mut output, pipe) = deck_with_a_pipe(directory.path(), hang.clock());
        let load_threads = || deck.shared.load_threads.load(Ordering::Relaxed);
        let pipe_load = deck.load(&pipe.path);
        wait_until(|| load_threads() == 1, "the load of the pipe never started");

        hang.pass(LOAD_LIMIT);

        assert_eq!(
            next_event(&deck, &mut output),
            gave_up(pipe_load, &pipe.path)
        );
        wait_until(|| load_threads() == 0, "the read of the pipe still waits");
    }

    #[test]
    fn a_load_of_a_pipe_waits_for_what_its_writer_sends() {
        let directory = tempfile::tempdir().unwrap();
        let (deck, mut output, pipe) = deck_with_a_pipe(directory.path(), Arc::new(Instant::now));
        let pipe_load = deck.load(&pipe.path);
        let waited_until = Instant::now() + Duration::from_millis(200);
        while Instant::now() < waited_until {
            output.sync();
            assert!(deck.events().try_recv().is_err(), "no wait for the writer");
            thread::sleep(Duration::from_millis(1));
        }

        pipe.writer().write_all(b"no audio in here").unwrap();

        assert!(matches!(
            next_event(&deck, &mut output),
            DeckEvent::LoadFailed { load_id, .. } if load_id == pipe_load
        ));
    }

    #[test]
    fn a_load_of_a_pipe_whose_writer_sends_nothing_fails_and_frees_its_place() {
        let directory = tempfile::tempdir().unwrap();
        let hang = Hang::new();
        let (deck, mut output, pipe) = deck_with_a_pipe(directory.path(), hang.clock());
        let load_threads = || deck.shared.load_threads.load(Ordering::Relaxed);
        let pipe_load = deck.load(&pipe.path);

        drop(pipe.writer());
        // macOS can miss a writer that was there so shortly, and then the load ends at its limit.
        hang.pass(LOAD_LIMIT);

        assert!(matches!(
            next_event(&deck, &mut output),
            DeckEvent::LoadFailed { load_id, .. } if load_id == pipe_load
        ));
        wait_until(|| load_threads() == 0, "the read of the pipe still waits");
    }

    #[test]
    fn a_song_from_a_pipe_with_a_slow_writer_plays_to_its_end() {
        let directory = tempfile::tempdir().unwrap();
        let wav = std::fs::read(long_wav(directory.path(), "long.wav", 1)).unwrap();
        let (deck, mut output, pipe) = deck_with_a_pipe(directory.path(), Arc::new(Instant::now));
        let pipe_load = deck.load(&pipe.path);
        let writer = thread::spawn(move || {
            let mut writer = pipe.writer();
            for part in wav.chunks(wav.len() / 5) {
                writer.write_all(part).unwrap();
                thread::sleep(Duration::from_millis(120));
            }
        });

        assert!(matches!(
            next_event(&deck, &mut output),
            DeckEvent::Loaded { load_id, .. } if load_id == pipe_load
        ));
        let mut block = [0.0; 2 * 256];
        let mut played = 0;
        let deadline = Instant::now() + WAIT;
        while !output.is_finished() {
            assert!(Instant::now() < deadline, "the song did not end");
            played += output.read(&mut block);
            thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(played, 48_000);
        wait_until(|| writer.is_finished(), "the writer still waits");
        writer.join().unwrap();
    }

    /// Loads the pipe and plays until the song waits for more of it. Its writer has sent a third of a
    /// second of the 20, which the deck reads ahead, and sends nothing more.
    fn play_until_the_pipe_is_silent(
        directory: &Path,
        deck: &Deck,
        output: &mut DeckOutput,
        pipe: SilentPipe,
    ) -> File {
        let wav = std::fs::read(long_wav(directory, "long.wav", 20)).unwrap();
        let pipe_load = deck.load(&pipe.path);
        let mut writer = pipe.writer();
        // On a thread of its own: a pipe on macOS holds less than this, and the deck reads on only
        // once the output below is in step with it.
        let writer = thread::spawn(move || {
            writer.write_all(&wav[..60_000]).unwrap();
            writer
        });
        assert!(matches!(
            next_event(deck, output),
            DeckEvent::Loaded { load_id, .. } if load_id == pipe_load
        ));
        let mut block = [0.0; 2 * 256];
        let deadline = Instant::now() + WAIT;
        while !(output.position() > 10_000 && deck.is_buffering()) {
            assert!(Instant::now() < deadline, "the song did not run out");
            output.read(&mut block);
            thread::sleep(Duration::from_millis(5));
        }
        wait_until(
            || writer.is_finished(),
            "the deck did not read all that was sent",
        );
        writer.join().unwrap()
    }

    #[test]
    fn a_song_that_leaves_the_deck_stops_its_read_that_waits_on_a_pipe() {
        let directory = tempfile::tempdir().unwrap();
        let fine = fixture_copy(directory.path(), "flac.flac", "fine.flac");
        let (deck, mut output, pipe) = deck_with_a_pipe(directory.path(), Arc::new(Instant::now));
        let load_threads = || deck.shared.load_threads.load(Ordering::Relaxed);
        let writer = play_until_the_pipe_is_silent(directory.path(), &deck, &mut output, pipe);

        let fine_load = deck.load(&fine);

        assert!(matches!(
            next_event(&deck, &mut output),
            DeckEvent::Loaded { load_id, .. } if load_id == fine_load
        ));
        wait_until(
            || load_threads() == 0,
            "the read of the song that left still waits",
        );
        drop(writer);
    }

    #[test]
    fn a_deck_that_stops_stops_the_read_of_its_song_that_waits_on_a_pipe() {
        let directory = tempfile::tempdir().unwrap();
        let (deck, mut output, pipe) = deck_with_a_pipe(directory.path(), Arc::new(Instant::now));
        let writer = play_until_the_pipe_is_silent(directory.path(), &deck, &mut output, pipe);
        let shared = Arc::clone(&deck.shared);

        drop(deck);

        wait_until(
            || shared.load_threads.load(Ordering::Relaxed) == 0,
            "the read of the song still waits",
        );
        drop(writer);
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn a_file_under_a_write_lease_loads_once_its_holder_gives_the_lease_up() {
        let directory = tempfile::tempdir().unwrap();
        let leased = fixture_copy(directory.path(), "flac.flac", "leased.flac");
        let holder = WriteLease::take(&leased);
        let (deck, mut output) = Deck::new(Arc::new(ReadGate::new())).unwrap();

        let leased_load = deck.load(&leased);
        holder.wait_until_asked_back();
        drop(holder);

        let event = next_event(&deck, &mut output);
        assert!(
            matches!(event, DeckEvent::Loaded { load_id, .. } if load_id == leased_load),
            "{event:?}"
        );
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn a_replaced_load_that_waits_for_a_write_lease_stops_and_frees_its_place() {
        let directory = tempfile::tempdir().unwrap();
        let leased = fixture_copy(directory.path(), "flac.flac", "leased.flac");
        let fine = fixture_copy(directory.path(), "flac.flac", "fine.flac");
        let holder = WriteLease::take(&leased);
        let (deck, mut output) = Deck::new(Arc::new(ReadGate::new())).unwrap();
        let load_threads = || deck.shared.load_threads.load(Ordering::Relaxed);
        deck.load(&leased);
        holder.wait_until_asked_back();

        let fine_load = deck.load(&fine);

        assert!(matches!(
            next_event(&deck, &mut output),
            DeckEvent::Loaded { load_id, .. } if load_id == fine_load
        ));
        wait_until(|| load_threads() == 0, "the load still waits for the lease");
    }

    #[test]
    fn a_load_replaces_the_one_that_hangs_also_while_three_replaced_reads_hang() {
        let directory = tempfile::tempdir().unwrap();
        let hung = fixture_copy(directory.path(), "flac.flac", "hung.flac");
        let fine = fixture_copy(directory.path(), "flac.flac", "fine.flac");
        let (deck, mut output, hang) = deck_with_hung_files(Duration::ZERO);
        for running in 1..=3 {
            deck.load(&hung);
            hang.wait_for_hung_reads(running);
        }

        let fine_load = deck.load(&fine);

        assert!(matches!(
            next_event(&deck, &mut output),
            DeckEvent::Loaded { load_id, .. } if load_id == fine_load
        ));
    }

    #[test]
    fn a_load_fails_at_once_only_while_64_reads_it_no_longer_waits_for_hang() {
        let directory = tempfile::tempdir().unwrap();
        let playing = long_wav(directory.path(), "playing.wav", 20);
        let hung = fixture_copy(directory.path(), "flac.flac", "hung.flac");
        let (deck, mut output, hang) = deck_with_hung_files(Duration::ZERO);
        deck.load(&playing);
        assert!(matches!(
            next_event(&deck, &mut output),
            DeckEvent::Loaded { .. }
        ));

        let load_threads = || deck.shared.load_threads.load(Ordering::Relaxed);
        for running in 1..=64 {
            deck.load(&hung);
            // A newer load ends the thread of one that has not opened its file yet.
            hang.wait_for_hung_reads(running);
        }
        let refused = deck.load(&hung);
        assert_eq!(
            next_event(&deck, &mut output),
            DeckEvent::LoadFailed {
                load_id: refused,
                path: hung,
                reason: LoadError::Busy,
            }
        );
        assert_eq!(load_threads(), 64);
        assert!(deck.is_ready());
        let mut block = [0.0; 2 * 256];
        assert_eq!(output.read(&mut block), 256);

        drop(hang);
        wait_until(|| load_threads() == 0, "the load threads did not end");
    }

    #[test]
    fn modules_have_room_until_half_of_the_reads_that_can_hang_do() {
        let directory = tempfile::tempdir().unwrap();
        let hung = fixture_copy(directory.path(), "flac.flac", "hung.flac");
        let (deck, _output, hang) = deck_with_hung_files(Duration::ZERO);

        for running in 1..=MAX_ABANDONED_READS {
            assert_eq!(deck.has_room_for_modules(), running <= 32, "{running}");
            deck.load(&hung);
            hang.wait_for_hung_reads(running);
        }

        drop(hang);
        wait_until(|| deck.has_room_for_modules(), "there is no room again");
    }

    /// The failure of a load of `path` that hung for longer than the limit.
    fn gave_up(load_id: u64, path: &Path) -> DeckEvent {
        DeckEvent::LoadFailed {
            load_id,
            path: path.to_path_buf(),
            reason: LoadError::Io(io::ErrorKind::TimedOut),
        }
    }

    #[test]
    fn a_load_that_hangs_gives_up_and_the_playing_song_plays_on() {
        let directory = tempfile::tempdir().unwrap();
        let hung = fixture_copy(directory.path(), "flac.flac", "hung.flac");
        let (deck, mut output, hang, _) = play_with_hung_files(directory.path());
        wait_until(
            || output.ring.slots() >= 2 * (RING_FRAMES - REFILL_FRAMES),
            "the read-ahead did not fill up",
        );

        let hung_load = deck.load(&hung);
        hang.wait_for_hung_reads(1);
        hang.pass(LOAD_LIMIT - Duration::from_millis(1));
        let mut block = [0.0; 2 * 256];
        let mut played = 0;
        let mut play_for = |blocks: usize| {
            for _ in 0..blocks {
                if let Ok(event) = deck.events().try_recv() {
                    return Some(event);
                }
                assert_eq!(output.read(&mut block), 256);
                played += 256;
                thread::sleep(Duration::from_millis(5));
            }
            None
        };
        assert_eq!(play_for(20), None, "the load gave up too early");
        hang.pass(Duration::from_millis(1));
        let event = play_for(1_000).expect("the load did not give up");

        assert_eq!(event, gave_up(hung_load, &hung));
        assert!(deck.is_ready());
        assert_eq!(output.position(), played);
        assert_eq!(output.read(&mut block), 256);
        assert_eq!(output.position(), played + 256);
    }

    #[test]
    fn a_paused_deck_plays_its_song_from_where_it_was_after_a_load_gave_up() {
        let directory = tempfile::tempdir().unwrap();
        let hung = fixture_copy(directory.path(), "flac.flac", "hung.flac");
        let (deck, mut output, hang, _) = play_with_hung_files(directory.path());
        let mut block = [0.0; 2 * 256];
        assert_eq!(output.read(&mut block), 256);

        let hung_load = deck.load(&hung);
        hang.wait_for_hung_reads(1);
        assert!(!deck.is_ready());
        hang.pass(LOAD_LIMIT);
        assert_eq!(next_event(&deck, &mut output), gave_up(hung_load, &hung));

        assert!(deck.is_ready());
        assert_eq!(output.position(), 256);
        assert_eq!(output.read(&mut block), 256);
        assert_eq!(output.position(), 2 * 256);
    }

    #[test]
    fn a_load_that_finishes_after_it_gave_up_changes_nothing() {
        let directory = tempfile::tempdir().unwrap();
        let hung = fixture_copy(directory.path(), "flac.flac", "hung.flac");
        let (deck, mut output, hang, _) = play_with_hung_files(directory.path());
        let hung_load = deck.load(&hung);
        hang.wait_for_hung_reads(1);
        hang.pass(LOAD_LIMIT);
        assert_eq!(next_event(&deck, &mut output), gave_up(hung_load, &hung));
        let switches = output.switches();
        let mut block = [0.0; 2 * 256];
        assert_eq!(output.read(&mut block), 256);

        drop(hang);
        wait_until(
            || deck.shared.load_threads.load(Ordering::Relaxed) == 0,
            "the load thread did not end",
        );
        thread::sleep(Duration::from_millis(50));

        output.sync();
        assert!(deck.events().try_recv().is_err());
        assert!(deck.is_ready());
        assert_eq!(output.switches(), switches);
        assert_eq!(output.position(), 256);
    }

    #[test]
    fn a_load_that_gave_up_counts_until_its_thread_ends() {
        let directory = tempfile::tempdir().unwrap();
        let hung = fixture_copy(directory.path(), "flac.flac", "hung.flac");
        let fine = fixture_copy(directory.path(), "flac.flac", "fine.flac");
        let (deck, mut output, hang, _) = play_with_hung_files(directory.path());
        let load_threads = || deck.shared.load_threads.load(Ordering::Relaxed);
        for running in 1..=MAX_ABANDONED_READS {
            let hung_load = deck.load(&hung);
            hang.wait_for_hung_reads(running);
            hang.pass(LOAD_LIMIT);
            assert_eq!(next_event(&deck, &mut output), gave_up(hung_load, &hung));
            assert_eq!(load_threads(), running);
        }

        let refused = deck.load(&fine);
        assert_eq!(
            next_event(&deck, &mut output),
            DeckEvent::LoadFailed {
                load_id: refused,
                path: fine.clone(),
                reason: LoadError::Busy,
            }
        );

        drop(hang);
        wait_until(|| load_threads() == 0, "the load threads did not end");
        let fine_load = deck.load(&fine);
        assert!(matches!(
            next_event(&deck, &mut output),
            DeckEvent::Loaded { load_id, .. } if load_id == fine_load
        ));
    }

    #[test]
    fn a_load_whose_tags_hang_gives_up_and_counts_like_any_other() {
        let directory = tempfile::tempdir().unwrap();
        let hung = fixture_copy(directory.path(), "flac.flac", "hung.flac");
        let (deck, mut output, hang, _) = play_with_hung_files(directory.path());
        let load_threads = || deck.shared.load_threads.load(Ordering::Relaxed);

        let hung_load = deck.load_with_metadata(&hung);
        hang.wait_for_hung_reads(1);
        hang.pass(LOAD_LIMIT);
        assert_eq!(next_event(&deck, &mut output), gave_up(hung_load, &hung));
        assert_eq!(load_threads(), 1);

        drop(hang);
        wait_until(|| load_threads() == 0, "the load thread did not end");
        thread::sleep(Duration::from_millis(50));
        output.sync();
        assert!(deck.events().try_recv().is_err());
        assert!(deck.is_ready());
        let mut block = [0.0; 2 * 256];
        assert_eq!(output.read(&mut block), 256);
        assert_eq!(output.position(), 256);
    }

    #[test]
    fn the_tags_and_the_song_have_one_limit_together() {
        let directory = tempfile::tempdir().unwrap();
        let song = fixture_copy(directory.path(), "flac.flac", "song.flac");
        let hang = Hang::new();
        // The tags and the song each open the file, which hangs until the test lets it go on.
        let (go_on, may_go_on) = mpsc::channel::<()>();
        let may_go_on = Mutex::new(may_go_on);
        let waiting = Arc::clone(&hang.waiting);
        let (deck, mut output) = Deck::with_opener(
            Arc::new(ReadGate::new()),
            Arc::new(move |path, _| {
                waiting.fetch_add(1, Ordering::Relaxed);
                let _ = may_go_on.lock().unwrap().recv();
                Ok(Box::new(File::open(path)?))
            }),
            hang.clock(),
        )
        .unwrap();

        let load = deck.load_with_metadata(&song);
        hang.wait_for_hung_reads(1);
        hang.pass(Duration::from_secs(6));
        go_on.send(()).unwrap();
        hang.wait_for_hung_reads(2);
        hang.pass(LOAD_LIMIT - Duration::from_secs(6) - Duration::from_millis(1));
        thread::sleep(Duration::from_millis(50));
        assert!(deck.events().try_recv().is_err(), "it gave up too early");

        hang.pass(Duration::from_millis(1));
        assert_eq!(next_event(&deck, &mut output), gave_up(load, &song));
    }

    #[test]
    fn a_load_thread_that_answered_no_longer_counts() {
        let directory = tempfile::tempdir().unwrap();
        let missing = directory.path().join("missing.mp3");
        let (deck, mut output) = deck_with_opener(|path| Ok(Box::new(File::open(path)?)));

        for _ in 0..500 {
            let load_id = deck.load(&missing);
            assert_eq!(
                next_event(&deck, &mut output),
                DeckEvent::LoadFailed {
                    load_id,
                    path: missing.clone(),
                    reason: LoadError::Io(io::ErrorKind::NotFound),
                }
            );
            assert_eq!(deck.shared.load_threads.load(Ordering::Relaxed), 0);
        }
    }

    #[test]
    fn a_new_load_replaces_a_load_that_hangs() {
        let directory = tempfile::tempdir().unwrap();
        let playing = fixture_copy(directory.path(), "wav.wav", "playing.wav");
        let hung = fixture_copy(directory.path(), "flac.flac", "hung.flac");
        let fine = fixture_copy(directory.path(), "flac.flac", "fine.flac");
        let (deck, mut output, hang) = deck_with_hung_files(Duration::ZERO);
        deck.load(&playing);
        assert!(matches!(
            next_event(&deck, &mut output),
            DeckEvent::Loaded { .. }
        ));

        deck.load(&hung);
        wait_until(|| !deck.is_ready(), "the load did not start");
        let fine_load = deck.load(&fine);
        assert!(matches!(
            next_event(&deck, &mut output),
            DeckEvent::Loaded { load_id, .. } if load_id == fine_load
        ));

        drop(hang);
        thread::sleep(Duration::from_millis(200));
        output.sync();
        assert!(deck.events().try_recv().is_err());
        assert!(deck.is_ready());
    }

    /// Plays 20 seconds of silence from a file, and returns the id of its load with the deck.
    fn play_with_hung_files(directory: &Path) -> (Deck, DeckOutput, Hang, u64) {
        let playing = long_wav(directory, "playing.wav", 20);
        let (deck, mut output, hang) = deck_with_hung_files(Duration::ZERO);
        let playing_load = deck.load(&playing);
        assert!(matches!(
            next_event(&deck, &mut output),
            DeckEvent::Loaded { .. }
        ));
        (deck, output, hang, playing_load)
    }

    /// Loads `song` while its file answers, hangs it once the read-ahead has all of it, and starts
    /// a seek that hangs in it.
    fn start_a_seek_that_hangs(deck: &Deck, output: &mut DeckOutput, hang: &Hang, song: &Path) {
        hang.stalled.store(false, Ordering::Relaxed);
        deck.load(song);
        assert!(matches!(next_event(deck, output), DeckEvent::Loaded { .. }));
        wait_until(
            || deck.shared.at_end.load(Ordering::Acquire),
            "the read-ahead did not finish",
        );
        hang.stalled.store(true, Ordering::Relaxed);
        deck.seek(Duration::from_secs(1), SeekMode::Exact);
        hang.wait_for_hung_reads(1);
    }

    /// Starts a background read, and gives back what says that it ran.
    fn start_background_read(read_gate: &Arc<ReadGate>) -> Receiver<()> {
        let (done, ran) = mpsc::channel();
        let read_gate = Arc::clone(read_gate);
        thread::spawn(move || {
            read_gate.read(|| {
                let _ = done.send(());
            })
        });
        ran
    }

    #[test]
    fn background_reads_go_on_once_a_seek_hangs_past_the_limit() {
        let directory = tempfile::tempdir().unwrap();
        let song = fixture_copy(directory.path(), "wav.wav", "hung.wav");
        let (deck, mut output, hang) = deck_with_hung_files(Duration::ZERO);
        start_a_seek_that_hangs(&deck, &mut output, &hang, &song);
        let ran = start_background_read(&hang.read_gate);

        hang.pass(SEEK_GATE_LIMIT - Duration::from_millis(1));
        assert!(
            ran.recv_timeout(Duration::from_millis(100)).is_err(),
            "a background read went on before the limit"
        );
        hang.pass(Duration::from_millis(1));
        assert!(
            ran.recv_timeout(Duration::from_secs(5)).is_ok(),
            "a background read still waits for a seek that hangs"
        );
    }

    #[test]
    fn seeking_again_on_a_file_that_hangs_does_not_hold_up_background_reads_again() {
        let directory = tempfile::tempdir().unwrap();
        let song = fixture_copy(directory.path(), "wav.wav", "hung.wav");
        let (deck, mut output, hang) = deck_with_hung_files(Duration::ZERO);
        start_a_seek_that_hangs(&deck, &mut output, &hang, &song);
        hang.pass(SEEK_GATE_LIMIT);

        for seconds in 2..5 {
            deck.seek(Duration::from_secs(seconds), SeekMode::Exact);
            hang.pass(SEEK_GATE_LIMIT);
            thread::sleep(Duration::from_millis(50));
            let ran = start_background_read(&hang.read_gate);
            assert!(
                ran.recv_timeout(Duration::from_secs(5)).is_ok(),
                "a seek again made the background reads wait again"
            );
        }
    }

    #[test]
    fn a_seek_that_hangs_does_not_end_the_wait_for_another_deck() {
        let directory = tempfile::tempdir().unwrap();
        let hung_song = fixture_copy(directory.path(), "wav.wav", "hung.wav");
        let other_song = fixture_copy(directory.path(), "wav.wav", "other.wav");
        let (deck, mut output, hang) = deck_with_hung_files(Duration::ZERO);
        start_a_seek_that_hangs(&deck, &mut output, &hang, &hung_song);
        let other_stalled = Arc::new(AtomicBool::new(false));
        let (other_deck, mut other_output) =
            load_stallable(Arc::clone(&hang.read_gate), &other_song, &other_stalled);
        other_stalled.store(true, Ordering::Relaxed);
        other_deck.seek(Duration::from_secs(1), SeekMode::Exact);
        wait_until(|| !other_deck.is_ready(), "the seek did not start");
        let ran = start_background_read(&hang.read_gate);

        hang.pass(SEEK_GATE_LIMIT);
        assert!(
            ran.recv_timeout(Duration::from_millis(100)).is_err(),
            "a background read went on while another deck seeks"
        );
        other_stalled.store(false, Ordering::Relaxed);
        assert!(matches!(
            next_event(&other_deck, &mut other_output),
            DeckEvent::Seeked { .. }
        ));
        assert!(ran.recv_timeout(Duration::from_secs(5)).is_ok());
    }

    #[test]
    fn a_seek_while_a_load_hangs_moves_the_playing_song_and_not_the_new_one() {
        let directory = tempfile::tempdir().unwrap();
        let next = long_wav(directory.path(), "hung.wav", 20);
        let (deck, mut output, hang, playing_load) = play_with_hung_files(directory.path());
        let mut block = [0.0; 2 * 256];
        assert_eq!(output.read(&mut block), 256);

        let next_load = deck.load(&next);
        wait_until(|| !deck.is_ready(), "the load did not start");
        for seconds in [4, 2] {
            let position = Duration::from_secs(seconds);
            deck.seek_song(playing_load, position, SeekMode::Exact);
            assert_eq!(
                next_event(&deck, &mut output),
                DeckEvent::Seeked { position }
            );
            assert_eq!(output.position(), seconds * 48_000);
            wait_until(|| output.ring.slots() >= 2 * 256, "the song ran dry");
            assert_eq!(output.read(&mut block), 256);
            assert_eq!(output.position(), seconds * 48_000 + 256);
        }
        wait_until(|| !deck.is_ready(), "the load no longer runs");
        drop(hang);

        assert!(matches!(
            next_event(&deck, &mut output),
            DeckEvent::Loaded { load_id, .. } if load_id == next_load
        ));
        assert_eq!(output.position(), 0);
        assert!(deck.is_ready());
    }

    #[test]
    fn a_song_moved_during_a_load_stays_there_when_the_load_fails() {
        let directory = tempfile::tempdir().unwrap();
        let broken = directory.path().join("hung.flac");
        std::fs::write(&broken, b"no audio in here").unwrap();
        let (deck, mut output, hang, playing_load) = play_with_hung_files(directory.path());

        let broken_load = deck.load(&broken);
        wait_until(|| !deck.is_ready(), "the load did not start");
        let position = Duration::from_secs(4);
        deck.seek_song(playing_load, position, SeekMode::Exact);
        assert_eq!(
            next_event(&deck, &mut output),
            DeckEvent::Seeked { position }
        );
        drop(hang);

        assert!(matches!(
            next_event(&deck, &mut output),
            DeckEvent::LoadFailed { load_id, .. } if load_id == broken_load
        ));
        assert!(deck.is_ready());
        assert_eq!(output.position(), 4 * 48_000);
        let mut block = [0.0; 2 * 256];
        assert_eq!(output.read(&mut block), 256);
    }

    #[test]
    fn a_load_takes_over_while_one_seek_after_the_other_moves_the_playing_song() {
        let directory = tempfile::tempdir().unwrap();
        let next = fixture_copy(directory.path(), "flac.flac", "hung.flac");
        let (deck, mut output, hang, playing_load) = play_with_hung_files(directory.path());

        let next_load = deck.load(&next);
        wait_until(|| !deck.is_ready(), "the load did not start");
        let mut hang = Some(hang);
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut seeks = 0;
        loop {
            // More seeks than the deck can run, so one always waits.
            for seconds in [4, 2] {
                let position = Duration::from_secs(seconds);
                deck.seek_song(playing_load, position, SeekMode::Exact);
            }
            output.sync();
            match deck.events().recv_timeout(Duration::from_millis(1)) {
                Ok(DeckEvent::Seeked { .. }) => seeks += 1,
                Ok(DeckEvent::Loaded { load_id, .. }) => {
                    assert_eq!(load_id, next_load);
                    break;
                }
                Ok(event) => panic!("{event:?}"),
                Err(_) => {}
            }
            if seeks == 10 {
                hang.take();
            }
            assert!(Instant::now() < deadline, "the seeks held up the load");
        }
        assert_eq!(output.position(), 0);
    }

    #[test]
    fn a_seek_for_the_song_that_plays_outlives_the_loads_that_replace_one_that_hangs() {
        let directory = tempfile::tempdir().unwrap();
        let hung = fixture_copy(directory.path(), "flac.flac", "hung.flac");
        let (deck, mut output, _hang, playing_load) = play_with_hung_files(directory.path());

        deck.load(&hung);
        wait_until(|| !deck.is_ready(), "the load did not start");
        let position = Duration::from_secs(4);
        deck.seek_song(playing_load, position, SeekMode::Exact);
        let missing_load = deck.load(directory.path().join("missing.flac"));

        // The seek and the load run side by side, so either can be done first.
        let events = [
            next_event(&deck, &mut output),
            next_event(&deck, &mut output),
        ];
        assert!(
            events.contains(&DeckEvent::Seeked { position }),
            "{events:?}"
        );
        assert!(
            events.iter().any(|event| matches!(
                event,
                DeckEvent::LoadFailed { load_id, .. } if *load_id == missing_load
            )),
            "{events:?}"
        );
        assert!(deck.is_ready());
        assert_eq!(output.position(), 4 * 48_000);
    }

    #[test]
    fn a_seek_for_the_song_that_plays_does_not_wait_for_a_held_load_that_hangs() {
        let directory = tempfile::tempdir().unwrap();
        let next = fixture_copy(directory.path(), "flac.flac", "hung.flac");
        let (deck, mut output, hang, playing_load) = play_with_hung_files(directory.path());

        deck.hold_loads(true);
        let next_load = deck.load(&next);
        wait_until(|| !deck.is_ready(), "the load did not start");
        let position = Duration::from_secs(4);
        deck.seek_song(playing_load, position, SeekMode::Exact);

        assert_eq!(
            next_event(&deck, &mut output),
            DeckEvent::Seeked { position }
        );
        wait_until(|| !deck.is_ready(), "the load no longer runs");
        drop(hang);
        deck.hold_loads(false);
        assert!(matches!(
            next_event(&deck, &mut output),
            DeckEvent::Loaded { load_id, .. } if load_id == next_load
        ));
        assert_eq!(output.position(), 0);
    }

    /// Plays from a share: the song and every other file whose name starts with "hung" answer until
    /// the test sets `Hang::stalled`.
    fn play_from_a_share(directory: &Path) -> (Deck, DeckOutput, Hang, u64) {
        let playing = long_wav(directory, "hung.wav", 20);
        let (deck, mut output, hang) = deck_with_hung_files(Duration::ZERO);
        hang.stalled.store(false, Ordering::Relaxed);
        let playing_load = deck.load(&playing);
        assert!(matches!(
            next_event(&deck, &mut output),
            DeckEvent::Loaded { .. }
        ));
        wait_until(
            || output.ring.slots() >= 2 * (RING_FRAMES - REFILL_FRAMES),
            "the read-ahead did not fill up",
        );
        (deck, output, hang, playing_load)
    }

    /// Stops the share, and plays until the read-ahead of the song hangs.
    fn hang_in_the_read_ahead(output: &mut DeckOutput, hang: &Hang) {
        hang.stalled.store(true, Ordering::Relaxed);
        let mut block = [0.0; 2 * 256];
        let deadline = Instant::now() + WAIT;
        while hang.waiting.load(Ordering::Relaxed) == 0 {
            assert!(Instant::now() < deadline, "the read-ahead did not hang");
            assert_eq!(output.read(&mut block), 256);
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// Stops the share, and seeks in the song to 4 s, which hangs.
    fn hang_in_a_seek(deck: &Deck, hang: &Hang, playing_load: u64) {
        hang.stalled.store(true, Ordering::Relaxed);
        let hung_reads = hang.waiting.load(Ordering::Relaxed);
        deck.seek_song(playing_load, Duration::from_secs(4), SeekMode::Exact);
        hang.wait_for_hung_reads(hung_reads + 1);
    }

    #[test]
    fn a_load_gives_up_while_the_read_ahead_of_the_playing_song_hangs() {
        let directory = tempfile::tempdir().unwrap();
        let next = fixture_copy(directory.path(), "flac.flac", "hung.flac");
        let (deck, mut output, hang, _) = play_from_a_share(directory.path());
        hang_in_the_read_ahead(&mut output, &hang);
        let played = output.position();

        let next_load = deck.load(&next);
        hang.wait_for_hung_reads(2);
        hang.pass(LOAD_LIMIT);

        assert_eq!(next_event(&deck, &mut output), gave_up(next_load, &next));
        assert!(deck.is_ready());
        let mut block = [0.0; 2 * 256];
        assert_eq!(output.read(&mut block), 256);
        assert_eq!(output.position(), played + 256);

        drop(hang);
        let deadline = Instant::now() + WAIT;
        while !output.is_finished() {
            assert!(Instant::now() < deadline, "the song did not play on");
            if output.read(&mut block) == 0 {
                thread::sleep(Duration::from_millis(1));
            }
        }
        assert_eq!(output.position(), 20 * 48_000);
    }

    #[test]
    fn a_load_gives_up_while_a_seek_of_the_playing_song_hangs() {
        for seek_first in [true, false] {
            let directory = tempfile::tempdir().unwrap();
            let next = fixture_copy(directory.path(), "flac.flac", "hung.flac");
            let (deck, mut output, hang, playing_load) = play_from_a_share(directory.path());
            hang.stalled.store(true, Ordering::Relaxed);

            if seek_first {
                hang_in_a_seek(&deck, &hang, playing_load);
            }
            let next_load = deck.load(&next);
            hang.wait_for_hung_reads(1 + usize::from(seek_first));
            if !seek_first {
                hang_in_a_seek(&deck, &hang, playing_load);
            }
            hang.pass(LOAD_LIMIT);

            assert_eq!(next_event(&deck, &mut output), gave_up(next_load, &next));
            assert!(!deck.is_ready(), "the seek still runs");
            let mut block = [0.0; 2 * 256];
            assert_eq!(output.read(&mut block), 256);
            assert_eq!(output.position(), 256);

            drop(hang);
            let position = Duration::from_secs(4);
            assert_eq!(
                next_event(&deck, &mut output),
                DeckEvent::Seeked { position }
            );
            assert!(deck.is_ready());
            assert_eq!(output.position(), 4 * 48_000);
        }
    }

    #[test]
    fn a_song_takes_the_place_of_one_whose_read_hangs_which_then_counts_as_a_load() {
        for in_a_seek in [true, false] {
            let directory = tempfile::tempdir().unwrap();
            let next = fixture_copy(directory.path(), "flac.flac", "next.flac");
            let (deck, mut output, hang, playing_load) = play_from_a_share(directory.path());
            let load_threads = || deck.shared.load_threads.load(Ordering::Relaxed);
            if in_a_seek {
                hang_in_a_seek(&deck, &hang, playing_load);
            } else {
                hang_in_the_read_ahead(&mut output, &hang);
            }
            assert_eq!(load_threads(), 0);

            let next_load = deck.load(&next);
            assert!(matches!(
                next_event(&deck, &mut output),
                DeckEvent::Loaded { load_id, .. } if load_id == next_load
            ));
            assert!(deck.is_ready());
            assert_eq!(output.position(), 0);
            assert_eq!(load_threads(), 1);

            drop(hang);
            wait_until(
                || load_threads() == 0,
                "the thread of the old song did not end",
            );
            let mut block = [0.0; 2 * 256];
            assert_eq!(output.read(&mut block), 256);
            assert_eq!(output.position(), 256);
            assert!(deck.events().try_recv().is_err());
        }
    }

    #[test]
    fn a_deck_stops_while_the_read_of_its_song_hangs() {
        let directory = tempfile::tempdir().unwrap();
        let (deck, _output, hang, playing_load) = play_from_a_share(directory.path());
        hang_in_a_seek(&deck, &hang, playing_load);

        let (done, stopped) = mpsc::channel();
        thread::spawn(move || {
            drop(deck);
            done.send(()).unwrap();
        });
        stopped
            .recv_timeout(WAIT)
            .expect("the deck waited for the read");
    }

    #[test]
    fn a_panic_while_loading_fails_the_load() {
        let directory = tempfile::tempdir().unwrap();
        let broken = fixture_copy(directory.path(), "flac.flac", "panic.flac");
        let fine = fixture_copy(directory.path(), "wav.wav", "fine.wav");
        let (deck, mut output) = deck_with_broken_files(0);

        let load_id = deck.load(&broken);
        assert_eq!(
            next_event(&deck, &mut output),
            DeckEvent::LoadFailed {
                load_id,
                path: broken,
                reason: LoadError::Corrupt,
            }
        );
        wait_until(
            || deck.shared.load_threads.load(Ordering::Relaxed) == 0,
            "the load thread that panicked is still counted",
        );
        deck.load(&fine);
        assert!(matches!(
            next_event(&deck, &mut output),
            DeckEvent::Loaded { .. }
        ));
    }

    #[test]
    fn a_panic_while_playing_ends_the_song() {
        let directory = tempfile::tempdir().unwrap();
        let broken = fixture_copy(directory.path(), "wav.wav", "panic.wav");
        let fine = fixture_copy(directory.path(), "wav.wav", "fine.wav");
        let (deck, mut output) = deck_with_broken_files(200_000);

        deck.load(&broken);
        assert!(matches!(
            next_event(&deck, &mut output),
            DeckEvent::Loaded { .. }
        ));
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut block = [0.0; 2 * 4_096];
        while !output.is_finished() {
            assert!(Instant::now() < deadline, "the song did not end");
            if output.read(&mut block) == 0 {
                thread::sleep(Duration::from_millis(1));
            }
        }
        let seconds = output.position() as f64 / f64::from(crate::ENGINE_SAMPLE_RATE);
        assert!((0.5..2.0).contains(&seconds), "played {seconds} s");

        deck.load(&fine);
        assert!(matches!(
            next_event(&deck, &mut output),
            DeckEvent::Loaded { .. }
        ));
    }

    #[test]
    fn a_load_during_the_switch_runs_after_it() {
        let directory = tempfile::tempdir().unwrap();
        let first = fixture_copy(directory.path(), "wav.wav", "first.wav");
        let second = fixture_copy(directory.path(), "flac.flac", "second.flac");
        let (deck, mut output) = deck_with_slow_files(Duration::ZERO);
        deck.load(&first);
        assert!(matches!(
            next_event(&deck, &mut output),
            DeckEvent::Loaded { .. }
        ));

        deck.load(&second);
        let deadline = Instant::now() + Duration::from_secs(5);
        while deck.shared.flush_requested.load(Ordering::Acquire) < 2 {
            assert!(
                Instant::now() < deadline,
                "the load did not decode its start"
            );
            thread::sleep(Duration::from_millis(1));
        }
        deck.load(directory.path().join("missing.mp3"));
        let event = next_event(&deck, &mut output);
        assert!(
            matches!(&event, DeckEvent::Loaded { path, .. } if *path == second),
            "{event:?}"
        );
        assert!(matches!(
            next_event(&deck, &mut output),
            DeckEvent::LoadFailed { .. }
        ));
        assert!(deck.is_ready());
        let mut block = [0.0; 2 * 256];
        assert_eq!(output.read(&mut block), 256);
    }

    #[test]
    fn a_load_and_a_seek_during_the_switch_of_a_seek_run_after_it_in_the_new_song() {
        let directory = tempfile::tempdir().unwrap();
        let first = fixture_copy(directory.path(), "wav.wav", "first.wav");
        let second = fixture_copy(directory.path(), "flac.flac", "second.flac");
        let (deck, mut output) = deck_with_slow_files(Duration::ZERO);
        let first_load = deck.load(&first);
        assert!(matches!(
            next_event(&deck, &mut output),
            DeckEvent::Loaded { .. }
        ));

        let in_first = Duration::from_secs(2);
        deck.seek_song(first_load, in_first, SeekMode::Exact);
        wait_until(
            || deck.shared.flush_requested.load(Ordering::Acquire) == 2,
            "the seek did not decode its start",
        );
        let second_load = deck.load(&second);
        let in_second = Duration::from_secs(1);
        deck.seek(in_second, SeekMode::Exact);

        assert_eq!(
            next_event(&deck, &mut output),
            DeckEvent::Seeked { position: in_first }
        );
        assert!(matches!(
            next_event(&deck, &mut output),
            DeckEvent::Loaded { load_id, .. } if load_id == second_load
        ));
        assert_eq!(
            next_event(&deck, &mut output),
            DeckEvent::Seeked {
                position: in_second
            }
        );
        assert_eq!(output.position(), 48_000);
    }

    #[test]
    fn a_read_error_before_any_audio_fails_the_load_with_it() {
        let directory = tempfile::tempdir().unwrap();
        let failing = fixture_copy(directory.path(), "wav.wav", "failing.wav");
        // The probe reads less than 4 KB of the fixture, so it succeeds and the first packet fails.
        let (deck, mut output) = deck_with_broken_files(4_000);

        let load_id = deck.load(&failing);
        assert_eq!(
            next_event(&deck, &mut output),
            DeckEvent::LoadFailed {
                load_id,
                path: failing,
                reason: LoadError::Io(io::ErrorKind::ConnectionReset),
            }
        );
    }

    /// A song of five minutes that doesn't say how long it is.
    fn long_mp3_without_length(directory: &Path) -> PathBuf {
        let song = fixture_copy(directory, "mp3-vbr-notoc.mp3", "long.mp3");
        let bytes = std::fs::read(&song).unwrap();
        std::fs::write(&song, bytes.repeat(100)).unwrap();
        song
    }

    /// A deck, and when it opened each file. The first open is that of the load. The next one, for the
    /// length of the song, gives what `second` makes of the file.
    fn deck_with_another_second_file(
        read_gate: &Arc<ReadGate>,
        second: impl Fn(File) -> Box<dyn MediaSource> + Send + Sync + 'static,
    ) -> (Deck, DeckOutput, Arc<Mutex<Vec<Instant>>>) {
        let opens = Arc::new(Mutex::new(Vec::new()));
        let opened = Arc::clone(&opens);
        let opener: Opener = Arc::new(move |path, _| {
            let file = File::open(path)?;
            let mut opened = opened.lock().unwrap();
            opened.push(Instant::now());
            if opened.len() == 2 {
                Ok(second(file))
            } else {
                Ok(Box::new(file))
            }
        });
        let clock = Arc::new(Instant::now);
        let (deck, output) = Deck::with_opener(Arc::clone(read_gate), opener, clock).unwrap();
        (deck, output, opens)
    }

    #[test]
    fn a_song_plays_and_leaves_while_the_read_for_its_length_hangs() {
        let directory = tempfile::tempdir().unwrap();
        let song = fixture_copy(directory.path(), "mp3-vbr-notoc.mp3", "song.mp3");
        let hang = Hang::new();
        let (stalled, waiting) = (Arc::clone(&hang.stalled), Arc::clone(&hang.waiting));
        let (deck, mut output, _) = deck_with_another_second_file(&hang.read_gate, move |file| {
            Box::new(StalledFile {
                file,
                stalled: Arc::clone(&stalled),
                waiting: Arc::clone(&waiting),
            })
        });

        deck.load(&song);
        assert!(matches!(
            next_event(&deck, &mut output),
            DeckEvent::Loaded { duration: None, .. }
        ));
        hang.wait_for_hung_reads(1);
        let mut block = vec![0.0; 2 * 4_096];
        while !output.is_finished() {
            if output.read(&mut block) == 0 {
                thread::sleep(Duration::from_millis(1));
            }
        }
        assert!(output.position() > 3 * u64::from(ENGINE_SAMPLE_RATE));

        deck.load(fixture_copy(directory.path(), "wav.wav", "next.wav"));
        let event = next_event(&deck, &mut output);
        assert!(matches!(event, DeckEvent::Loaded { .. }), "{event:?}");
        assert_eq!(deck.shared.load_threads.load(Ordering::Relaxed), 1);
        drop(hang);
        wait_until(
            || deck.shared.load_threads.load(Ordering::Relaxed) == 0,
            "the read for the length still counts",
        );
        // The song has left the deck, so nobody needs its length.
        assert!(deck.events().try_recv().is_err());
    }

    #[test]
    fn the_length_of_a_song_that_leaves_the_deck_is_not_read_on() {
        let directory = tempfile::tempdir().unwrap();
        let song = long_mp3_without_length(directory.path());
        // The whole file takes half a minute.
        let (deck, mut output, opens) = deck_with_another_second_file(&Arc::default(), |file| {
            let delay = Duration::from_millis(50);
            Box::new(SlowFile { file, delay })
        });
        deck.load(&song);
        assert!(matches!(
            next_event(&deck, &mut output),
            DeckEvent::Loaded { .. }
        ));
        wait_until(|| opens.lock().unwrap().len() == 2, "no second read");

        deck.unload();

        let left_at = Instant::now();
        while deck.shared.load_threads.load(Ordering::Relaxed) > 0 {
            output.sync();
            assert!(left_at.elapsed() < WAIT, "the file is still read");
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn the_read_for_the_length_waits_until_the_read_ahead_is_full() {
        let directory = tempfile::tempdir().unwrap();
        let song = long_mp3_without_length(directory.path());
        let opens = Arc::new(Mutex::new(Vec::new()));
        let opened = Arc::clone(&opens);
        let (deck, mut output) = deck_with_opener(move |path| {
            opened.lock().unwrap().push(Instant::now());
            let delay = Duration::from_millis(20);
            let file = File::open(path)?;
            Ok(Box::new(SlowFile { file, delay }))
        });

        deck.load(&song);

        assert!(matches!(
            next_event(&deck, &mut output),
            DeckEvent::Loaded { .. }
        ));
        wait_until(|| opens.lock().unwrap().len() == 2, "no second read");
        // 10 s of the song are 85 KB, so 21 reads.
        let opens = opens.lock().unwrap();
        let waited = opens[1] - opens[0];
        assert!(waited > Duration::from_millis(300), "{waited:?}");
    }

    #[test]
    fn the_read_for_the_length_waits_while_a_deck_loads() {
        let directory = tempfile::tempdir().unwrap();
        let song = fixture_copy(directory.path(), "mp3-vbr-notoc.mp3", "song.mp3");
        let read_gate = Arc::new(ReadGate::new());
        let (deck, mut output, opens) =
            deck_with_another_second_file(&read_gate, |file| Box::new(file));
        let other_deck_loads = read_gate.deck_busy();
        deck.load(&song);
        assert!(matches!(
            next_event(&deck, &mut output),
            DeckEvent::Loaded { .. }
        ));
        wait_until(
            || deck.shared.load_threads.load(Ordering::Relaxed) == 1,
            "no thread for the length",
        );

        let event = deck.events().recv_timeout(Duration::from_millis(100));

        assert!(event.is_err(), "{event:?}");
        assert_eq!(opens.lock().unwrap().len(), 1);
        drop(other_deck_loads);
        let event = next_event(&deck, &mut output);
        assert!(matches!(event, DeckEvent::LengthFound { .. }), "{event:?}");
    }

    /// Like a pipe: what was read is gone.
    struct ReadOnce(File);

    impl Read for ReadOnce {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            self.0.read(buffer)
        }
    }

    impl Seek for ReadOnce {
        fn seek(&mut self, _: SeekFrom) -> io::Result<u64> {
            Err(io::ErrorKind::Unsupported.into())
        }
    }

    impl MediaSource for ReadOnce {
        fn is_seekable(&self) -> bool {
            false
        }

        fn byte_len(&self) -> Option<u64> {
            None
        }
    }

    #[test]
    fn a_file_that_can_be_read_only_once_is_not_read_again_for_its_length() {
        let directory = tempfile::tempdir().unwrap();
        let song = fixture_copy(directory.path(), "mp3-vbr-notoc.mp3", "song.mp3");
        let opens = Arc::new(AtomicUsize::new(0));
        let opened = Arc::clone(&opens);
        let (deck, mut output) = deck_with_opener(move |path| {
            opened.fetch_add(1, Ordering::Relaxed);
            Ok(Box::new(ReadOnce(File::open(path)?)))
        });

        deck.load(&song);

        let event = next_event(&deck, &mut output);
        assert!(
            matches!(event, DeckEvent::Loaded { duration: None, .. }),
            "{event:?}"
        );
        wait_until(
            || deck.shared.at_end.load(Ordering::Acquire),
            "the read-ahead did not finish",
        );
        let event = deck.events().recv_timeout(Duration::from_millis(100));
        assert!(event.is_err(), "{event:?}");
        assert_eq!(opens.load(Ordering::Relaxed), 1);
    }
}
