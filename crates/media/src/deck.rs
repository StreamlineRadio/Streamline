use std::fs::File;
use std::io;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rtrb::{Consumer, Producer, RingBuffer};
use streamline_core::priority::raise_above_normal;
use symphonia::core::io::MediaSource;

use crate::ReadGate;
use crate::engine_format::ToEngineFormat;
use crate::source::{Source, load_error};

/// Audio a load decodes before the deck is ready: 100 ms (SPK-06).
pub const READY_FRAMES: usize = 4_800;
/// Read-ahead the decode thread keeps: 10 s (SPK-06).
const RING_FRAMES: usize = 480_000;

const DECODE_THREAD: &str = "deck-decode";
/// How long the decode thread sleeps while the ring is full. The ring holds 10 s, so this only
/// bounds how fast a new command is picked up.
const IDLE_WAIT: Duration = Duration::from_millis(10);
/// How often a load checks whether the engine has dropped the old audio.
const SYNC_WAIT: Duration = Duration::from_millis(1);
/// The decode thread tops up the ring once this much of it is free.
const REFILL_FRAMES: usize = 4_096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadError {
    Io(io::ErrorKind),
    Unsupported,
    NoAudio,
    Corrupt,
}

#[derive(Debug, Clone, PartialEq)]
pub enum DeckEvent {
    Loaded {
        path: PathBuf,
        /// `None` when the file doesn't say, such as an MP3 without a LAME or Xing tag.
        duration: Option<Duration>,
    },
    LoadFailed {
        path: PathBuf,
        reason: LoadError,
    },
}

type Opener = Box<dyn Fn(&Path) -> io::Result<Box<dyn MediaSource>> + Send>;

enum Command {
    Load(PathBuf),
    Stop,
}

#[derive(Default)]
struct Shared {
    /// Bumped by the decode thread when the ring holds audio of an old load.
    flush_requested: AtomicU64,
    /// The last flush the engine side has done.
    flush_done: AtomicU64,
    /// The loaded song can play. False while a load runs.
    ready: AtomicBool,
    /// Nothing more is coming: the decode thread has pushed the last audio of the song, or no
    /// song is loaded.
    at_end: AtomicBool,
    starved: AtomicBool,
}

/// The control side of a deck: loads files on its own decode thread and reports what happened.
pub struct Deck {
    commands: Sender<Command>,
    events: Receiver<DeckEvent>,
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

/// The engine side of a deck. Real-time safe: it never locks, allocates or waits.
pub struct DeckOutput {
    ring: Consumer<f32>,
    shared: Arc<Shared>,
    flushes_seen: u64,
    position: u64,
}

impl Deck {
    /// Starts the deck's decode thread. A load holds `read_gate` busy while it opens the file and
    /// decodes the first 100 ms, so background reads wait.
    pub fn new(read_gate: Arc<ReadGate>) -> io::Result<(Deck, DeckOutput)> {
        Deck::with_opener(read_gate, Box::new(|path| Ok(Box::new(File::open(path)?))))
    }

    fn with_opener(read_gate: Arc<ReadGate>, opener: Opener) -> io::Result<(Deck, DeckOutput)> {
        let (producer, consumer) = RingBuffer::new(2 * RING_FRAMES);
        let (command_sender, commands) = mpsc::channel();
        let (event_sender, events) = mpsc::channel();
        let shared = Arc::new(Shared {
            at_end: AtomicBool::new(true),
            ..Shared::default()
        });
        let decode_thread = DecodeThread {
            commands,
            events: event_sender,
            shared: Arc::clone(&shared),
            ring: producer,
            read_gate,
            opener,
            playing: None,
            pending: Vec::new(),
            pending_at: 0,
            next_command: None,
        };
        let thread = thread::Builder::new()
            .name(DECODE_THREAD.into())
            .spawn(move || decode_thread.run())?;
        let deck = Deck {
            commands: command_sender,
            events,
            shared: Arc::clone(&shared),
            thread: Some(thread),
        };
        let output = DeckOutput {
            ring: consumer,
            shared,
            flushes_seen: 0,
            position: 0,
        };
        Ok((deck, output))
    }

    /// Starts loading a file. A load that is still reading its file is cancelled. The deck plays
    /// the song it has until the new one is ready, and keeps it when the load fails.
    pub fn load(&self, path: impl Into<PathBuf>) {
        let _ = self.commands.send(Command::Load(path.into()));
    }

    pub fn events(&self) -> &Receiver<DeckEvent> {
        &self.events
    }

    pub fn is_ready(&self) -> bool {
        self.shared.ready.load(Ordering::Acquire)
    }

    /// The engine asked for audio the decode thread had not read yet.
    pub fn is_buffering(&self) -> bool {
        self.shared.starved.load(Ordering::Relaxed) && !self.shared.at_end.load(Ordering::Acquire)
    }
}

impl Drop for Deck {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Stop);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl DeckOutput {
    /// Drops audio of a previous load. Call it every engine block, also while the deck is
    /// paused: a load only becomes ready once the old audio is gone.
    pub fn sync(&mut self) {
        let requested = self.shared.flush_requested.load(Ordering::Acquire);
        if requested == self.flushes_seen {
            return;
        }
        let stale = self.ring.slots();
        if let Ok(chunk) = self.ring.read_chunk(stale) {
            chunk.commit_all();
        }
        self.flushes_seen = requested;
        self.position = 0;
        self.shared.flush_done.store(requested, Ordering::Release);
    }

    /// Fills `out` with interleaved 48 kHz stereo. Returns the frames written; fewer than asked
    /// means the file ended or the decode thread fell behind.
    pub fn read(&mut self, out: &mut [f32]) -> usize {
        self.sync();
        let wanted = out.len() / 2;
        let (read, _) = self.ring.pop_partial_slice(&mut out[..2 * wanted]);
        let frames = read.len() / 2;
        self.position += frames as u64;
        // While a load runs the ring is about to switch songs, so a short read isn't buffering.
        let starved = frames < wanted
            && self.shared.ready.load(Ordering::Acquire)
            && !self.shared.at_end.load(Ordering::Acquire);
        self.shared.starved.store(starved, Ordering::Relaxed);
        frames
    }

    /// Frames read since the load.
    pub fn position(&self) -> u64 {
        self.position
    }

    /// Everything up to the end of the song has been read, or no song is loaded.
    pub fn is_finished(&self) -> bool {
        self.shared.at_end.load(Ordering::Acquire) && self.ring.is_empty()
    }
}

struct Playing {
    source: Source,
    converter: ToEngineFormat,
    decoded_all: bool,
    /// The error that ended the song early.
    read_error: Option<LoadError>,
}

impl Playing {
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
            Err(err) => self.read_error = Some(load_error(err)),
        }
        self.converter.finish(out);
        self.decoded_all = true;
        false
    }
}

struct DecodeThread {
    commands: Receiver<Command>,
    events: Sender<DeckEvent>,
    shared: Arc<Shared>,
    ring: Producer<f32>,
    read_gate: Arc<ReadGate>,
    opener: Opener,
    playing: Option<Playing>,
    /// Engine-format audio that did not fit in the ring yet.
    pending: Vec<f32>,
    pending_at: usize,
    /// A command that arrived while a load was running.
    next_command: Option<Command>,
}

impl DecodeThread {
    fn run(mut self) {
        raise_above_normal(DECODE_THREAD);
        loop {
            let command = match self.next_command.take() {
                Some(command) => command,
                None if self.shared.at_end.load(Ordering::Relaxed) => match self.commands.recv() {
                    Ok(command) => command,
                    Err(_) => return,
                },
                None => {
                    let wait = if self.wants_data() {
                        Duration::ZERO
                    } else {
                        IDLE_WAIT
                    };
                    match self.commands.recv_timeout(wait) {
                        Ok(command) => command,
                        Err(RecvTimeoutError::Timeout) => {
                            self.read_ahead();
                            continue;
                        }
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                }
            };
            match command {
                Command::Load(path) => self.load(path),
                Command::Stop => return,
            }
        }
    }

    fn load(&mut self, path: PathBuf) {
        let read_gate = Arc::clone(&self.read_gate);
        let deck_busy = read_gate.deck_busy();
        let was_ready = self.shared.ready.swap(false, Ordering::AcqRel);
        let started = panic::catch_unwind(AssertUnwindSafe(|| self.start(&path)))
            .unwrap_or(Err(LoadError::Corrupt));
        let (next, first) = match started {
            Ok(Some(started)) => started,
            Ok(None) => {
                self.shared.ready.store(was_ready, Ordering::Release);
                return;
            }
            Err(reason) => {
                self.shared.ready.store(was_ready, Ordering::Release);
                let _ = self.events.send(DeckEvent::LoadFailed { path, reason });
                return;
            }
        };

        let duration = next.source.duration;
        self.playing = Some(next);
        self.pending = first;
        self.pending_at = 0;
        self.shared.at_end.store(false, Ordering::Release);
        let flush = self.shared.flush_requested.fetch_add(1, Ordering::AcqRel) + 1;
        // The wait reads nothing from disk, and it lasts until the engine syncs.
        drop(deck_busy);
        // Without an engine output nothing drops the old audio.
        while self.shared.flush_done.load(Ordering::Acquire) != flush && !self.ring.is_abandoned() {
            match self.commands.recv_timeout(SYNC_WAIT) {
                // The old song is on its way out, so a new load runs after this one: if it fails,
                // the deck still has a song.
                Ok(Command::Load(path)) => self.next_command = Some(Command::Load(path)),
                Ok(Command::Stop) | Err(RecvTimeoutError::Disconnected) => {
                    self.next_command = Some(Command::Stop);
                    return;
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
        self.push_pending();
        self.shared.ready.store(true, Ordering::Release);
        let _ = self.events.send(DeckEvent::Loaded { path, duration });
    }

    /// Opens the file and decodes its first 100 ms, while the old song plays on. `None` when a
    /// command cancelled the load.
    fn start(&mut self, path: &Path) -> Result<Option<(Playing, Vec<f32>)>, LoadError> {
        let media = (self.opener)(path).map_err(|err| LoadError::Io(err.kind()))?;
        let source = Source::open(media, extension_of(path))?;
        let mut playing = Playing {
            converter: ToEngineFormat::new(source.sample_rate),
            source,
            decoded_all: false,
            read_error: None,
        };
        let mut first = Vec::new();
        while first.len() < 2 * READY_FRAMES && playing.decode_into(&mut first) {
            if self.command_arrived() {
                return Ok(None);
            }
        }
        if first.is_empty() {
            return Err(playing.read_error.unwrap_or(LoadError::NoAudio));
        }
        Ok(Some((playing, first)))
    }

    fn command_arrived(&mut self) -> bool {
        match self.commands.try_recv() {
            Ok(command) => self.next_command = Some(command),
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => self.next_command = Some(Command::Stop),
        }
        true
    }

    fn wants_data(&self) -> bool {
        self.playing.is_some()
            && !self.shared.at_end.load(Ordering::Acquire)
            && self.ring.slots() >= 2 * REFILL_FRAMES
    }

    /// Decodes and queues one packet, so a new command never waits for a whole refill.
    fn read_ahead(&mut self) {
        if !self.wants_data() {
            return;
        }
        if self.pending_at == self.pending.len() {
            self.pending.clear();
            self.pending_at = 0;
            let Some(playing) = &mut self.playing else {
                return;
            };
            // A panic in a decoder ends the song, like a read error does.
            let decoded =
                panic::catch_unwind(AssertUnwindSafe(|| playing.decode_into(&mut self.pending)));
            if decoded.is_err() {
                self.playing = None;
                self.pending.clear();
                self.shared.at_end.store(true, Ordering::Release);
                return;
            }
        }
        self.push_pending();
    }

    fn push_pending(&mut self) {
        let (pushed, _) = self
            .ring
            .push_partial_slice(&self.pending[self.pending_at..]);
        self.pending_at += pushed.len();
        let decoded_all = self
            .playing
            .as_ref()
            .is_some_and(|playing| playing.decoded_all);
        if decoded_all && self.pending_at == self.pending.len() {
            self.shared.at_end.store(true, Ordering::Release);
        }
    }
}

fn extension_of(path: &Path) -> Option<&str> {
    path.extension().and_then(|extension| extension.to_str())
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Seek, SeekFrom};
    use std::time::Instant;

    use super::*;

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
        opener: impl Fn(&Path) -> io::Result<Box<dyn MediaSource>> + Send + 'static,
    ) -> (Deck, DeckOutput) {
        Deck::with_opener(Arc::new(ReadGate::new()), Box::new(opener)).unwrap()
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

    /// A file that breaks once `broken_after` bytes are read: its reads panic, like a decoder bug
    /// would, or fail like a share that drops.
    struct BrokenFile {
        file: File,
        broken_after: u64,
        panics: bool,
        read: u64,
    }

    impl Read for BrokenFile {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            if self.read >= self.broken_after {
                assert!(!self.panics, "a bug in the decoder");
                return Err(io::ErrorKind::ConnectionReset.into());
            }
            let length = buffer
                .len()
                .min(4_096)
                .min((self.broken_after - self.read) as usize);
            let read = self.file.read(&mut buffer[..length])?;
            self.read += read as u64;
            Ok(read)
        }
    }

    impl Seek for BrokenFile {
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            self.file.seek(to)
        }
    }

    impl MediaSource for BrokenFile {
        fn is_seekable(&self) -> bool {
            true
        }

        fn byte_len(&self) -> Option<u64> {
            self.file.metadata().ok().map(|metadata| metadata.len())
        }
    }

    /// Opens files whose name starts with "panic" or "failing" through a `BrokenFile`.
    fn deck_with_broken_files(broken_after: u64) -> (Deck, DeckOutput) {
        deck_with_opener(move |path| {
            let file = File::open(path)?;
            let name = path.file_name().unwrap().to_string_lossy();
            let panics = name.starts_with("panic");
            if panics || name.starts_with("failing") {
                Ok(Box::new(BrokenFile {
                    file,
                    broken_after,
                    panics,
                    read: 0,
                }))
            } else {
                Ok(Box::new(file))
            }
        })
    }

    fn fixture_copy(directory: &Path, fixture: &str, name: &str) -> PathBuf {
        let source = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/audio")
            .join(fixture);
        let copy = directory.join(name);
        std::fs::copy(source, &copy).unwrap();
        copy
    }

    fn next_event(deck: &Deck, output: &mut DeckOutput) -> DeckEvent {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            output.sync();
            if let Ok(event) = deck.events().recv_timeout(Duration::from_millis(1)) {
                return event;
            }
            assert!(Instant::now() < deadline, "no deck event within 10 s");
        }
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
        assert!(output.read(&mut second) < 48_000);
        assert!(deck.is_buffering());

        while !output.is_finished() {
            output.read(&mut second);
            thread::sleep(Duration::from_millis(5));
        }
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
            Box::new(move |path| {
                opening.send(()).unwrap();
                let file = File::open(path)?;
                let delay = Duration::from_millis(5);
                Ok(Box::new(SlowFile { file, delay }))
            }),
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
    fn a_panic_while_loading_fails_the_load() {
        let directory = tempfile::tempdir().unwrap();
        let broken = fixture_copy(directory.path(), "flac.flac", "panic.flac");
        let fine = fixture_copy(directory.path(), "wav.wav", "fine.wav");
        let (deck, mut output) = deck_with_broken_files(0);

        deck.load(&broken);
        assert_eq!(
            next_event(&deck, &mut output),
            DeckEvent::LoadFailed {
                path: broken,
                reason: LoadError::Corrupt,
            }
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
    fn a_read_error_before_any_audio_fails_the_load_with_it() {
        let directory = tempfile::tempdir().unwrap();
        let failing = fixture_copy(directory.path(), "wav.wav", "failing.wav");
        // The probe reads less than 4 KB of the fixture, so it succeeds and the first packet fails.
        let (deck, mut output) = deck_with_broken_files(4_000);

        deck.load(&failing);
        assert_eq!(
            next_event(&deck, &mut output),
            DeckEvent::LoadFailed {
                path: failing,
                reason: LoadError::Io(io::ErrorKind::ConnectionReset),
            }
        );
    }
}
