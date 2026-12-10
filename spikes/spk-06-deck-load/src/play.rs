//! Real-time playback: a timer-clocked engine pulls 256-frame blocks from each deck's 10 s ring,
//! while deck threads load, seek and read ahead. A block a playing deck can't fill is an xrun.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use rtrb::{Consumer, Producer, RingBuffer};
use symphonia::core::codecs::registry::CodecRegistry;

use crate::deck::{self, DeckSource, seek_mode_for};
use crate::media::{Storage, extension_of, file_id};
use crate::scan::IoGate;

pub const ENGINE_RATE: u32 = 48_000;
pub const BLOCK_FRAMES: u32 = 256;
pub const RING_SECONDS: usize = 10;
const MAX_CHANNELS: usize = 2;

pub struct PlayConfig {
    pub files: Vec<PathBuf>,
    pub decks: usize,
    pub round_secs: f64,
    /// (seconds into the round, fraction of the song to seek to)
    pub seeks: Vec<(f64, f64)>,
    pub ready_ms: f64,
}

#[derive(Debug, Default)]
pub struct PlayReport {
    pub loads_ms: Vec<f64>,
    pub seeks_ms: Vec<f64>,
    pub xruns: u64,
    pub late_blocks: u64,
    pub blocks: u64,
    /// Loads or seeks still waiting for the engine when the round ended.
    pub unfinished: u64,
    pub failures: Vec<String>,
}

const IDLE: u8 = 0;
const FLUSHING: u8 = 1;
const FILLING: u8 = 2;
const PLAYING: u8 = 3;

#[derive(Default)]
struct DeckShared {
    state: AtomicU8,
    sample_rate: AtomicU32,
    channels: AtomicU32,
    at_end: AtomicBool,
    xruns: AtomicU64,
}

enum Command {
    Load(PathBuf),
    Seek(f64),
    Stop,
}

enum Event {
    Loaded(f64),
    Seeked(f64),
    Unfinished,
    Failed(String),
}

pub fn run_rounds(
    config: &PlayConfig,
    storage: &Storage,
    codecs: &CodecRegistry,
    gate: Option<&IoGate>,
) -> PlayReport {
    let mut report = PlayReport::default();
    for round_files in config.files.chunks(config.decks) {
        run_round(config, round_files, storage, codecs, gate, &mut report);
    }
    report
}

fn run_round(
    config: &PlayConfig,
    round_files: &[PathBuf],
    storage: &Storage,
    codecs: &CodecRegistry,
    gate: Option<&IoGate>,
    report: &mut PlayReport,
) {
    let shared: Vec<DeckShared> = round_files.iter().map(|_| DeckShared::default()).collect();
    let stop_engine = AtomicBool::new(false);
    let (event_sender, events) = mpsc::channel();

    thread::scope(|scope| {
        let mut consumers = Vec::new();
        let mut commands = Vec::new();
        for deck_shared in &shared {
            let (producer, consumer) =
                RingBuffer::new(RING_SECONDS * ENGINE_RATE as usize * MAX_CHANNELS);
            consumers.push(consumer);
            let (command_sender, command_receiver) = mpsc::channel();
            commands.push(command_sender);
            let deck_events = event_sender.clone();
            let engine_stopped = &stop_engine;
            scope.spawn(move || {
                let mut deck = DeckThread {
                    shared: deck_shared,
                    producer,
                    storage,
                    codecs,
                    gate,
                    engine_stopped,
                    ready_ms: config.ready_ms,
                    events: deck_events,
                    source: None,
                    extension: None,
                    pending: Vec::new(),
                    pending_at: 0,
                };
                deck.run(command_receiver);
            });
        }

        let engine_shared = &shared;
        let stop = &stop_engine;
        let engine = scope.spawn(move || run_engine(engine_shared, consumers, stop));

        let started = Instant::now();
        let stagger = 0.5;
        let mut timeline: Vec<(f64, usize, Command)> = Vec::new();
        for (deck_index, path) in round_files.iter().enumerate() {
            let offset = deck_index as f64 * stagger;
            timeline.push((offset, deck_index, Command::Load(path.clone())));
            for &(at, fraction) in &config.seeks {
                timeline.push((offset + at, deck_index, Command::Seek(fraction)));
            }
        }
        timeline.sort_by(|left, right| left.0.total_cmp(&right.0));
        for (at, deck_index, command) in timeline {
            sleep_until(started + Duration::from_secs_f64(at));
            commands[deck_index].send(command).unwrap();
        }
        sleep_until(started + Duration::from_secs_f64(config.round_secs));
        for command in &commands {
            command.send(Command::Stop).unwrap();
        }
        stop_engine.store(true, Ordering::SeqCst);
        let (blocks, late_blocks) = engine.join().unwrap();
        report.blocks += blocks;
        report.late_blocks += late_blocks;
    });

    drop(event_sender);
    for event in events {
        match event {
            Event::Loaded(ms) => report.loads_ms.push(ms),
            Event::Seeked(ms) => report.seeks_ms.push(ms),
            Event::Unfinished => report.unfinished += 1,
            Event::Failed(message) => report.failures.push(message),
        }
    }
    report.xruns += shared
        .iter()
        .map(|deck| deck.xruns.load(Ordering::SeqCst))
        .sum::<u64>();
}

fn sleep_until(deadline: Instant) {
    let now = Instant::now();
    if deadline > now {
        thread::sleep(deadline - now);
    }
}

fn run_engine(
    shared: &[DeckShared],
    mut consumers: Vec<Consumer<f32>>,
    stop: &AtomicBool,
) -> (u64, u64) {
    let block = Duration::from_secs_f64(f64::from(BLOCK_FRAMES) / f64::from(ENGINE_RATE));
    let started = Instant::now();
    let mut owed_frames = vec![0.0_f64; shared.len()];
    let mut blocks = 0_u64;
    let mut late_blocks = 0_u64;

    while !stop.load(Ordering::SeqCst) {
        let deadline = started + block * (blocks as u32 + 1);
        sleep_until(deadline);
        if Instant::now() > deadline + block {
            late_blocks += 1;
        }
        blocks += 1;

        for ((deck, consumer), owed) in shared.iter().zip(&mut consumers).zip(&mut owed_frames) {
            match deck.state.load(Ordering::Acquire) {
                FLUSHING => {
                    let queued = consumer.slots();
                    if let Ok(chunk) = consumer.read_chunk(queued) {
                        chunk.commit_all();
                    }
                    *owed = 0.0;
                    deck.state.store(FILLING, Ordering::Release);
                }
                PLAYING => {
                    let sample_rate = f64::from(deck.sample_rate.load(Ordering::Acquire));
                    let channels = deck.channels.load(Ordering::Acquire) as usize;
                    *owed += f64::from(BLOCK_FRAMES) * sample_rate / f64::from(ENGINE_RATE);
                    let frames = owed.floor();
                    *owed -= frames;
                    let wanted = frames as usize * channels;
                    let available = consumer.slots();
                    if available < wanted && !deck.at_end.load(Ordering::Acquire) {
                        deck.xruns.fetch_add(1, Ordering::SeqCst);
                    }
                    if let Ok(chunk) = consumer.read_chunk(available.min(wanted)) {
                        chunk.commit_all();
                    }
                }
                _ => {}
            }
        }
    }
    (blocks, late_blocks)
}

struct DeckThread<'a> {
    shared: &'a DeckShared,
    producer: Producer<f32>,
    storage: &'a Storage,
    codecs: &'a CodecRegistry,
    gate: Option<&'a IoGate>,
    engine_stopped: &'a AtomicBool,
    ready_ms: f64,
    events: Sender<Event>,
    source: Option<DeckSource>,
    extension: Option<String>,
    pending: Vec<f32>,
    pending_at: usize,
}

impl DeckThread<'_> {
    fn run(&mut self, commands: Receiver<Command>) {
        loop {
            let wait = if self.wants_data() {
                Duration::ZERO
            } else {
                Duration::from_millis(5)
            };
            match commands.recv_timeout(wait) {
                Ok(Command::Load(path)) => self.load(&path),
                Ok(Command::Seek(fraction)) => self.seek(fraction),
                Ok(Command::Stop) | Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => {}
            }
            self.read_ahead();
        }
    }

    fn wants_data(&self) -> bool {
        self.source.is_some()
            && self.shared.state.load(Ordering::Acquire) == PLAYING
            && !self.shared.at_end.load(Ordering::Acquire)
            && self.producer.slots() >= 4096
    }

    /// Asks the engine to drop what is queued, and waits until it has. Returns false when the
    /// round ended first; the ring may still hold old audio then.
    fn flush(&mut self) -> bool {
        self.shared.state.store(FLUSHING, Ordering::Release);
        while self.shared.state.load(Ordering::Acquire) != FILLING {
            if self.engine_stopped.load(Ordering::SeqCst) {
                return false;
            }
            thread::sleep(Duration::from_micros(200));
        }
        self.shared.at_end.store(false, Ordering::Release);
        self.pending.clear();
        self.pending_at = 0;
        true
    }

    fn start_playing(&mut self, ready: &[f32]) {
        let source = self.source.as_ref().unwrap();
        self.shared
            .sample_rate
            .store(source.sample_rate, Ordering::Release);
        self.shared
            .channels
            .store(source.channels as u32, Ordering::Release);
        self.producer.push_entire_slice(ready).unwrap();
        self.shared.state.store(PLAYING, Ordering::Release);
    }

    fn load(&mut self, path: &Path) {
        let started = Instant::now();
        let _foreground = self.gate.map(IoGate::foreground);
        if !self.flush() {
            self.report(Event::Unfinished);
            return;
        }
        let file_id = file_id(path);
        let opened = self
            .storage
            .make_cold(path, file_id)
            .and_then(|()| self.storage.open(path, file_id));
        let loaded = match opened {
            Ok(media) => deck::load(media, extension_of(path), self.codecs, self.ready_ms),
            Err(err) => Err(err.into()),
        };
        match loaded {
            Ok(loaded) => {
                self.source = Some(loaded.source);
                self.extension = extension_of(path).map(str::to_owned);
                self.start_playing(&loaded.ready);
                self.report(Event::Loaded(elapsed_ms(started)));
            }
            Err(err) => {
                self.source = None;
                self.shared.state.store(IDLE, Ordering::Release);
                self.report(Event::Failed(format!("load {}: {err}", path.display())));
            }
        }
    }

    fn seek(&mut self, fraction: f64) {
        let Some(duration) = self.source.as_ref().and_then(|source| source.duration_secs) else {
            return;
        };
        let started = Instant::now();
        let _foreground = self.gate.map(IoGate::foreground);
        if !self.flush() {
            self.report(Event::Unfinished);
            return;
        }
        let mode = seek_mode_for(self.extension.as_deref());
        let mut ready = Vec::new();
        let source = self.source.as_mut().unwrap();
        match source.seek_until_ready(duration * fraction, mode, self.ready_ms, &mut ready) {
            Ok(_) => {
                self.start_playing(&ready);
                self.report(Event::Seeked(elapsed_ms(started)));
            }
            Err(err) => {
                self.shared.state.store(IDLE, Ordering::Release);
                self.report(Event::Failed(format!("seek: {err}")));
            }
        }
    }

    fn read_ahead(&mut self) {
        while self.wants_data() {
            if self.pending_at == self.pending.len() {
                let source = self.source.as_mut().unwrap();
                match source.decode_packet() {
                    Ok(Some(packet)) => {
                        self.pending.clear();
                        self.pending.extend_from_slice(packet);
                        self.pending_at = 0;
                    }
                    Ok(None) | Err(_) => {
                        self.shared.at_end.store(true, Ordering::Release);
                        return;
                    }
                }
            }
            let (pushed, _) = self
                .producer
                .push_partial_slice(&self.pending[self.pending_at..]);
            self.pending_at += pushed.len();
        }
    }

    fn report(&self, event: Event) {
        let _ = self.events.send(event);
    }
}

fn elapsed_ms(since: Instant) -> f64 {
    since.elapsed().as_secs_f64() * 1000.0
}
