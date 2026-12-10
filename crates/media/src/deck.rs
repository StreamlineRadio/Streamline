use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rtrb::{Consumer, Producer, RingBuffer};
use symphonia::core::io::MediaSource;

use crate::engine_format::ToEngineFormat;
use crate::source::Source;

/// Audio a load decodes before the deck is ready: 100 ms (SPK-06).
pub const READY_FRAMES: usize = 4_800;
/// Read-ahead the decode thread keeps: 10 s (SPK-06).
pub const RING_FRAMES: usize = 480_000;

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
    ready: AtomicBool,
    /// The decode thread has pushed the last audio of the file.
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
    pub fn new() -> (Deck, DeckOutput) {
        Deck::with_opener(Box::new(|path| Ok(Box::new(File::open(path)?))))
    }

    fn with_opener(opener: Opener) -> (Deck, DeckOutput) {
        let (producer, consumer) = RingBuffer::new(2 * RING_FRAMES);
        let (command_sender, commands) = mpsc::channel();
        let (event_sender, events) = mpsc::channel();
        let shared = Arc::new(Shared::default());
        let decode = DecodeThread {
            commands,
            events: event_sender,
            shared: Arc::clone(&shared),
            ring: producer,
            opener,
            playing: None,
            pending: Vec::new(),
            pending_at: 0,
            next_command: None,
        };
        let thread = thread::Builder::new()
            .name("deck-decode".into())
            .spawn(move || decode.run())
            .expect("spawning the deck decode thread");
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
        (deck, output)
    }

    /// Starts loading a file. A load that is still running is cancelled.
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
        self.shared.starved.load(Ordering::Relaxed)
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
        let starved = frames < wanted && !self.shared.at_end.load(Ordering::Acquire);
        self.shared.starved.store(starved, Ordering::Relaxed);
        frames
    }

    /// Frames read since the load.
    pub fn position(&self) -> u64 {
        self.position
    }

    /// Everything up to the end of the file has been read.
    pub fn is_finished(&self) -> bool {
        self.shared.at_end.load(Ordering::Acquire) && self.ring.is_empty()
    }
}

struct Playing {
    source: Source,
    converter: ToEngineFormat,
    decoded_all: bool,
}

struct DecodeThread {
    commands: Receiver<Command>,
    events: Sender<DeckEvent>,
    shared: Arc<Shared>,
    ring: Producer<f32>,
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
        loop {
            let command = match self.next_command.take() {
                Some(command) => command,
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
        self.playing = None;
        self.pending.clear();
        self.pending_at = 0;
        self.shared.ready.store(false, Ordering::Release);
        self.shared.at_end.store(false, Ordering::Release);
        let flush = self.shared.flush_requested.fetch_add(1, Ordering::AcqRel) + 1;

        let source = (self.opener)(&path)
            .map_err(|err| LoadError::Io(err.kind()))
            .and_then(|media| Source::open(media, extension_of(&path)));
        let source = match source {
            Ok(source) => source,
            Err(reason) => {
                let _ = self.events.send(DeckEvent::LoadFailed { path, reason });
                return;
            }
        };
        let duration = source.duration;
        let converter = ToEngineFormat::new(source.sample_rate);
        self.playing = Some(Playing {
            source,
            converter,
            decoded_all: false,
        });

        while self.pending.len() < 2 * READY_FRAMES && self.decode_more() {
            if self.command_arrived() {
                self.playing = None;
                return;
            }
        }
        while self.shared.flush_done.load(Ordering::Acquire) != flush {
            match self.commands.recv_timeout(SYNC_WAIT) {
                Ok(command) => {
                    self.next_command = Some(command);
                    self.playing = None;
                    return;
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    self.next_command = Some(Command::Stop);
                    return;
                }
            }
        }
        self.push_pending();
        self.shared.ready.store(true, Ordering::Release);
        let _ = self.events.send(DeckEvent::Loaded { path, duration });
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
            self.decode_more();
        }
        self.push_pending();
    }

    /// Decodes the next packet into `pending`. Returns false once the file is done.
    fn decode_more(&mut self) -> bool {
        let Some(playing) = &mut self.playing else {
            return false;
        };
        if playing.decoded_all {
            return false;
        }
        match playing.source.next_packet() {
            Ok(Some(packet)) => {
                playing
                    .converter
                    .push(packet.samples, packet.channels, &mut self.pending);
                true
            }
            // The end of the file, or a read error such as the file going away mid-play: either
            // way playback runs out what was decoded and stops.
            Ok(None) | Err(_) => {
                playing.converter.finish(&mut self.pending);
                playing.decoded_all = true;
                false
            }
        }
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

    /// Opens files whose name starts with "slow" through a `SlowFile`.
    fn deck_with_slow_files(delay: Duration) -> (Deck, DeckOutput) {
        Deck::with_opener(Box::new(move |path| {
            let file = File::open(path)?;
            let slow = path
                .file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("slow"));
            if slow {
                Ok(Box::new(SlowFile { file, delay }))
            } else {
                Ok(Box::new(file))
            }
        }))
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
}
