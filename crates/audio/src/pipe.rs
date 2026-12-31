//! Pipes: ways into and out of the graph for sound that somebody else makes or reads, on a thread
//! that keeps no time of its own. Between that thread and the engine is a stock of sound, a bounded
//! ring. The render thread only copies out of it or into it. Converting, waiting and stopping happen
//! on the other side.
//!
//! An `OutputPipe` or an `InputPipe` is a port: it stays as long as its place in the routing, and its
//! node is in every graph, connected or not. That is what makes a pipe run at normal speed when
//! nobody hears it. On a port, one pipe is open at a time. Whoever opens it again takes over.
//!
//! An output pipe plays from when its stock is full. Every fade of it is over within one block: a
//! block is longer than 5 ms, so a new graph, a second stop or a second take-over never comes in the
//! middle of one. For that, the last block that there is fades out when nothing has come after it.
//!
//! An input pipe is a tap with a node of its own, which has the engine frame with every block.
//!
//! Frames are those of the engine's timeline, as for `Scheduler`. In a block that the render thread is
//! too late for, the timeline and the pipes stand still together, so a pipe that reads and one that
//! plays keep in step.
//!
//! The render thread never frees a pipe that ended. Its port keeps it until the render thread has let
//! go, and frees it when the port is opened again or goes away.

use std::ops::RangeInclusive;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use crossbeam_utils::atomic::AtomicCell;
use streamline_media::ToEngineFormat;

use crate::block_ring::Ring;
use crate::graph::Node;
use crate::player::{RAMP_DOWN_FRAMES, ramp_down_gain};
use crate::scheduler::{DueEvent, frames_in};
use crate::{BLOCK_FRAMES, Block, CHANNELS, SAMPLE_RATE, SILENCE};

/// How many pipes can be open at a time, outputs and inputs together.
pub const MAX_OPEN_PIPES: usize = 64;
pub const DEFAULT_STOCK: Duration = Duration::from_millis(200);
/// A stock is rounded up to whole blocks.
pub const STOCKS: RangeInclusive<Duration> = Duration::from_millis(20)..=Duration::from_secs(5);
pub const SAMPLE_RATES: RangeInclusive<u32> = 8_000..=384_000;

const SAMPLES_PER_BLOCK: usize = CHANNELS * BLOCK_FRAMES;
/// After the samples of a block, an output pipe has a word that is 1 when a finished sound ends there.
const END_MARK: usize = SAMPLES_PER_BLOCK;
/// Before the samples of a block, an input pipe has its first frame, in two words.
const FRAME_WORDS: usize = 2;
/// The frames that a writer converts at a time.
const STEP_FRAMES: usize = 256;
/// Nobody wakes a thread that waits for a pipe, since waking a thread is a system call. It looks
/// again after this long.
const BLOCK_TIME: Duration =
    Duration::from_nanos(BLOCK_FRAMES as u64 * 1_000_000_000 / SAMPLE_RATE as u64);
/// What `Playback::start_frame` is while no sound plays. No block starts here.
const NOT_PLAYING: u64 = u64::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PipeError {
    #[error("{MAX_OPEN_PIPES} pipes are open already")]
    TooManyOpen,
    #[error("a pipe takes {} to {} samples per second", SAMPLE_RATES.start(), SAMPLE_RATES.end())]
    SampleRate,
    #[error("a pipe has 1 or 2 channels")]
    Channels,
    #[error("a pipe has {:?} to {:?} in stock", STOCKS.start(), STOCKS.end())]
    Stock,
    #[error("the samples stop in the middle of a frame")]
    HalfFrame,
    /// The port was opened again.
    #[error("another pipe has taken over")]
    TakenOver,
    #[error("the pipe was stopped")]
    Stopped,
    #[error("the port of the pipe is gone")]
    PortGone,
}

/// Makes the ports of an engine, and counts the pipes that are open on them. A clone counts with it.
#[derive(Clone, Default)]
pub struct Pipes {
    open: Arc<AtomicUsize>,
}

impl Pipes {
    pub fn output(&self) -> OutputPipe {
        OutputPipe {
            port: Port::new(),
            pipes: self.clone(),
        }
    }

    pub fn input(&self) -> InputPipe {
        InputPipe {
            port: Port::new(),
            pipes: self.clone(),
        }
    }

    fn place(&self) -> Result<Place, PipeError> {
        let place = Place(Arc::clone(&self.open));
        if place.0.fetch_add(1, Ordering::Relaxed) < MAX_OPEN_PIPES {
            Ok(place)
        } else {
            Err(PipeError::TooManyOpen)
        }
    }
}

/// One of the `MAX_OPEN_PIPES`, until it is dropped.
struct Place(Arc<AtomicUsize>);

impl Drop for Place {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Why a pipe ended, once it has.
type End = Arc<AtomicCell<Option<PipeError>>>;

/// Ends a pipe from another thread, also while its writer or reader waits: that returns
/// `PipeError::Stopped` within a block.
#[derive(Clone)]
pub struct PipeStopper(End);

impl PipeStopper {
    pub fn stop(&self) {
        end(&self.0, PipeError::Stopped);
    }
}

/// The first reason counts.
fn end(end: &End, why: PipeError) {
    let _ = end.compare_exchange(None, Some(why));
}

/// A pipe that is open: what the render thread shares with the writer or the reader.
struct Opened<State> {
    ring: Arc<Ring>,
    end: End,
    state: State,
}

impl<State> Opened<State> {
    fn check(&self) -> Result<(), PipeError> {
        self.end.load().map_or(Ok(()), Err)
    }
}

/// What the control side of a port, its nodes, and its pipes share. The render thread never locks
/// anything here.
struct Port<State> {
    /// The pipe that was opened last, until the render thread takes it.
    next: AtomicCell<Option<Arc<Opened<State>>>>,
    /// The pipe that the render thread is at. The node takes it for the length of a block and puts it
    /// back, which hands it to the node of the next graph.
    current: AtomicCell<Option<Arc<Opened<State>>>>,
    /// Every pipe that the render thread can still have. So what that thread lets go of is never the
    /// last one there is, which would be freed there.
    kept: Mutex<Vec<Arc<Opened<State>>>>,
    /// What went wrong on all pipes of the port together: the times that an output was too late, or
    /// the frames that an input missed.
    trouble: AtomicU64,
}

impl<State> Port<State> {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            next: AtomicCell::new(None),
            current: AtomicCell::new(None),
            kept: Mutex::new(Vec::new()),
            trouble: AtomicU64::new(0),
        })
    }

    fn open(
        &self,
        stock: Duration,
        words_per_slot: usize,
        state: State,
    ) -> Result<Arc<Opened<State>>, PipeError> {
        if !STOCKS.contains(&stock) {
            return Err(PipeError::Stock);
        }
        let blocks = (frames_in(stock) as usize).div_ceil(BLOCK_FRAMES);
        let opened = Arc::new(Opened {
            ring: Ring::new(blocks, words_per_slot),
            end: End::default(),
            state,
        });
        let mut kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        kept.retain(|earlier| Arc::strong_count(earlier) > 1);
        for earlier in kept.iter() {
            end(&earlier.end, PipeError::TakenOver);
        }
        kept.push(Arc::clone(&opened));
        self.next.store(Some(Arc::clone(&opened)));
        Ok(opened)
    }

    fn close(&self) {
        let kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        for opened in kept.iter() {
            end(&opened.end, PipeError::PortGone);
        }
    }
}

/// What an output pipe has besides its ring.
#[derive(Default)]
struct Playback {
    /// The slot after the last finished sound that is in the ring as a whole.
    end_slot: AtomicU64,
    /// The slots before this one were thrown away.
    cleared_to: AtomicU64,
    /// The engine frame that slot 0 would have started at, for the sound that plays.
    start_frame: AtomicU64,
    /// The next start is in the middle of a sound, where it would click.
    starts_soft: AtomicBool,
    underruns: AtomicU64,
}

/// How a pipe is opened: 48 kHz stereo with 200 ms in stock, unless something else is asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutputFormat {
    pub sample_rate: u32,
    /// 1 or 2.
    pub channels: usize,
    pub stock: Duration,
}

impl Default for OutputFormat {
    fn default() -> Self {
        Self {
            sample_rate: SAMPLE_RATE,
            channels: CHANNELS,
            stock: DEFAULT_STOCK,
        }
    }
}

/// A port for sound that goes into the graph. Dropping it ends the pipe that is open, with a fade.
pub struct OutputPipe {
    port: Arc<Port<Playback>>,
    pipes: Pipes,
}

impl OutputPipe {
    /// The source of the sound, for the graph being built. It belongs in every graph, one node each:
    /// a pipe stands still while its node is in none.
    pub fn node(&self) -> OutputPipeNode {
        OutputPipeNode {
            port: Arc::clone(&self.port),
        }
    }

    /// Opens the pipe. One that is open ends: its sound fades out over 5 ms, and its writer gets
    /// `PipeError::TakenOver`.
    pub fn open(&self, format: OutputFormat) -> Result<PipeWriter, PipeError> {
        if !SAMPLE_RATES.contains(&format.sample_rate) {
            return Err(PipeError::SampleRate);
        }
        if !(1..=CHANNELS).contains(&format.channels) {
            return Err(PipeError::Channels);
        }
        let place = self.pipes.place()?;
        let playback = Playback {
            start_frame: AtomicU64::new(NOT_PLAYING),
            ..Playback::default()
        };
        Ok(PipeWriter {
            opened: self.port.open(format.stock, END_MARK + 1, playback)?,
            format,
            converter: new_converter(format.sample_rate),
            converted: Vec::new(),
            sound_slot: 0,
            sound_frames: 0,
            is_finishing: false,
            _place: place,
        })
    }

    /// How often a pipe of this port was too late, since the port was made. It only goes up, and it
    /// is apart from `XrunCounters`.
    pub fn underruns(&self) -> u64 {
        self.port.trouble.load(Ordering::Relaxed)
    }
}

impl Drop for OutputPipe {
    fn drop(&mut self) {
        self.port.close();
    }
}

fn new_converter(sample_rate: u32) -> ToEngineFormat {
    ToEngineFormat::in_chunks_of(STEP_FRAMES, sample_rate)
}

/// The end of an output pipe that gets the sound. `write` and `finish` wait on the thread that calls
/// them. A caller that has its own way to wait calls the `try_` functions, about once per block.
///
/// Dropping it stops the sound with a fade over 5 ms.
pub struct PipeWriter {
    opened: Arc<Opened<Playback>>,
    format: OutputFormat,
    converter: ToEngineFormat,
    /// What came out of the converter and isn't in the ring yet.
    converted: Vec<f32>,
    /// The slot that the sound that is being written started at, and its length so far, in frames of
    /// its own sample rate.
    sound_slot: u64,
    sound_frames: u64,
    is_finishing: bool,
    _place: Place,
}

impl PipeWriter {
    /// Puts samples in stock, left and right in turn, and waits until all of them are in. The sound
    /// starts when the stock is full. A sample that is not a number, or infinite, becomes silence, and
    /// one that is more than 120 dB over full scale gets that loudness.
    pub fn write(&mut self, mut samples: &[f32]) -> Result<(), PipeError> {
        while !self.try_write(&mut samples)? {
            thread::sleep(BLOCK_TIME);
        }
        Ok(())
    }

    /// Puts as many samples in stock as there is room for, and moves `samples` on past them. False
    /// when it has to be called again for the rest, also when `samples` is empty by then.
    pub fn try_write(&mut self, samples: &mut &[f32]) -> Result<bool, PipeError> {
        self.opened.check()?;
        let channels = self.format.channels;
        if !samples.len().is_multiple_of(channels) {
            return Err(PipeError::HalfFrame);
        }
        while self.push_blocks() {
            if samples.is_empty() {
                return Ok(true);
            }
            let (step, rest) = samples.split_at(samples.len().min(channels * STEP_FRAMES));
            self.converter.push(step, channels, &mut self.converted);
            self.sound_frames += (step.len() / channels) as u64;
            self.is_finishing = false;
            *samples = rest;
        }
        Ok(false)
    }

    /// Ends the sound here, and waits until the engine has played all of it. A sound that is shorter
    /// than the stock starts now. What is written after this is a new sound.
    pub fn finish(&mut self) -> Result<(), PipeError> {
        while !self.try_finish()? {
            thread::sleep(BLOCK_TIME);
        }
        Ok(())
    }

    /// Ends the sound here. False when it has to be called again, because the engine hasn't played
    /// all of it yet.
    pub fn try_finish(&mut self) -> Result<bool, PipeError> {
        self.opened.check()?;
        let ring = &self.opened.ring;
        if !self.is_finishing {
            self.is_finishing = true;
            self.converter.finish(&mut self.converted);
            let blocks = self.converted.len().div_ceil(SAMPLES_PER_BLOCK);
            self.converted.resize(blocks * SAMPLES_PER_BLOCK, 0.0);
            let written = ring.write_index();
            if blocks == 0 && self.sound_frames > 0 {
                // Its last block went into the ring without the mark.
                ring.slot(written - 1)[END_MARK].store(1, Ordering::Relaxed);
            }
            if blocks == 0 && ring.read_index() == written {
                // It fell silent already, so the next one doesn't start in the middle of a sound.
                let starts_soft = &self.opened.state.starts_soft;
                starts_soft.store(false, Ordering::Relaxed);
            }
            self.start_at(written + blocks as u64);
        }
        self.push_blocks();
        Ok(self.opened.ring.read_index() >= self.sound_slot)
    }

    /// Throws away what is in stock, for a jump in a song. What was playing fades out over 5 ms, and
    /// the sound after it comes in over 5 ms, once the stock is full again.
    pub fn clear(&mut self) {
        let next_slot = self.opened.ring.write_index();
        let cleared_to = &self.opened.state.cleared_to;
        cleared_to.store(next_slot, Ordering::Release);
        self.is_finishing = false;
        self.converted.clear();
        self.start_at(next_slot);
    }

    /// The engine frame in which the next sample that is written is heard, to the nearest frame. It
    /// is right for as long as the pipe is not too late. `None` while no sound plays: before the
    /// start, after a `clear` or `finish`, and after being late, until the stock is full.
    pub fn next_frame(&self) -> Option<u64> {
        if self.opened.ring.read_index() < self.sound_slot {
            return None;
        }
        let start_frame = self.opened.state.start_frame.load(Ordering::Acquire);
        let sample_rate = u128::from(self.format.sample_rate);
        let doubled = 2 * u128::from(self.sound_frames) * u128::from(SAMPLE_RATE);
        let frames = ((doubled + sample_rate) / (2 * sample_rate)) as u64;
        (start_frame != NOT_PLAYING)
            .then(|| start_frame.wrapping_add(self.sound_slot * BLOCK_FRAMES as u64 + frames))
    }

    /// How often the sound came too late since the pipe was opened: the engine played silence until
    /// the stock was full again.
    pub fn underruns(&self) -> u64 {
        self.opened.state.underruns.load(Ordering::Relaxed)
    }

    pub fn stopper(&self) -> PipeStopper {
        PipeStopper(Arc::clone(&self.opened.end))
    }

    /// Starts a new sound at `slot`.
    fn start_at(&mut self, slot: u64) {
        self.sound_slot = slot;
        self.sound_frames = 0;
        self.converter = new_converter(self.format.sample_rate);
    }

    /// Moves whole blocks into the ring while it has room, and marks the last one of a finished sound.
    /// True when none is left.
    fn push_blocks(&mut self) -> bool {
        let ring = &self.opened.ring;
        let mut pushed = 0;
        let blocks = self.converted.as_chunks::<SAMPLES_PER_BLOCK>().0;
        for block in blocks {
            if ring.write_index() - ring.read_index() == ring.capacity() {
                break;
            }
            pushed += 1;
            let is_end = self.is_finishing && pushed == blocks.len();
            ring.push_with(|slot| {
                store(slot, block);
                slot[END_MARK].store(u32::from(is_end), Ordering::Relaxed);
            });
        }
        let is_all = pushed == blocks.len();
        if is_all && self.is_finishing {
            let end_slot = &self.opened.state.end_slot;
            end_slot.store(ring.write_index(), Ordering::Release);
        }
        self.converted.drain(..pushed * SAMPLES_PER_BLOCK);
        is_all
    }
}

impl Drop for PipeWriter {
    fn drop(&mut self) {
        end(&self.opened.end, PipeError::Stopped);
    }
}

fn store(slot: &[AtomicU32], samples: &[f32]) {
    for (word, sample) in slot.iter().zip(samples) {
        word.store(sample.to_bits(), Ordering::Relaxed);
    }
}

fn load(slot: &[AtomicU32]) -> [[f32; CHANNELS]; BLOCK_FRAMES] {
    let mut frames = [[0.0; CHANNELS]; BLOCK_FRAMES];
    for (sample, word) in frames.as_flattened_mut().iter_mut().zip(slot) {
        *sample = f32::from_bits(word.load(Ordering::Relaxed));
    }
    frames
}

/// The render side of an output pipe: its sound, as a source in the graph.
pub struct OutputPipeNode {
    port: Arc<Port<Playback>>,
}

impl Node for OutputPipeNode {
    fn process(&mut self, inputs: &[Block], output: &mut Block) {
        self.process_events(0, &[], inputs, output);
    }

    fn process_events(
        &mut self,
        first_frame: u64,
        _events: &[DueEvent],
        _inputs: &[Block],
        output: &mut Block,
    ) {
        *output = SILENCE;
        let mut current = self.port.current.take();
        if let Some(next) = self.port.next.take()
            && let Some(old) = current.replace(next)
        {
            old.stop(output);
        }
        let goes_on = current
            .as_ref()
            .is_some_and(|opened| opened.play(first_frame, &self.port.trouble, output));
        self.port.current.store(current.filter(|_| goes_on));
    }
}

/// What the render thread does with an output pipe.
impl Opened<Playback> {
    /// Adds the next block of the sound to `output`, if one is due. False once the pipe has ended, so
    /// that nothing comes any more.
    fn play(&self, first_frame: u64, port_underruns: &AtomicU64, output: &mut Block) -> bool {
        let playback = &self.state;
        if self.end.load().is_some() {
            self.stop(output);
            return false;
        }
        // The writer stores these three in the opposite order. So a finished sound is in the ring as a
        // whole, and what is in the ring was not thrown away.
        let end_slot = playback.end_slot.load(Ordering::Acquire);
        let written = self.ring.write_index();
        let cleared_to = playback.cleared_to.load(Ordering::Acquire);
        let read = self.ring.read_index();
        if read < cleared_to {
            self.stop(output);
            self.ring.skip_to(cleared_to);
            playback.starts_soft.store(true, Ordering::Relaxed);
            return true;
        }

        let starts = playback.start_frame.load(Ordering::Relaxed) == NOT_PLAYING;
        let is_full = written - read == self.ring.capacity();
        let is_finished = read < end_slot;
        if starts && !is_full && !is_finished {
            return true;
        }
        let is_end = self.ring.slot(read)[END_MARK].load(Ordering::Relaxed) == 1;
        let is_late = read + 1 == written && !is_end;
        let start_frame = if is_late || is_end {
            NOT_PLAYING
        } else {
            first_frame.wrapping_sub(read * BLOCK_FRAMES as u64)
        };
        // Before the block leaves the ring, so `PipeWriter::next_frame` finds the one of its sound.
        playback.start_frame.store(start_frame, Ordering::Release);
        let is_soft = starts && playback.starts_soft.swap(false, Ordering::Relaxed);
        if is_late {
            playback.starts_soft.store(true, Ordering::Relaxed);
            playback.underruns.fetch_add(1, Ordering::Relaxed);
            port_underruns.fetch_add(1, Ordering::Relaxed);
        }
        self.add_block(output, |index| {
            let gain_in = if is_soft { ramp_up_gain(index) } else { 1.0 };
            let gain_out = if is_late { ramp_down_gain(index) } else { 1.0 };
            gain_in * gain_out
        });
        true
    }

    /// Fades out what plays, over 5 ms of this block. A sound that plays always has a block left.
    fn stop(&self, output: &mut Block) {
        let start_frame = &self.state.start_frame;
        if start_frame.swap(NOT_PLAYING, Ordering::AcqRel) != NOT_PLAYING {
            self.add_block(output, ramp_down_gain);
        }
    }

    fn add_block(&self, output: &mut Block, gain: impl Fn(usize) -> f32) {
        let Some(frames) = self.ring.pop_with(load) else {
            return;
        };
        let [left, right] = output;
        for (index, [left_sample, right_sample]) in frames.into_iter().enumerate() {
            let gain = gain(index);
            left[index] += left_sample * gain;
            right[index] += right_sample * gain;
        }
    }
}

/// The gain of the frame `index` frames into a block that comes in over 5 ms.
fn ramp_up_gain(index: usize) -> f32 {
    ((index + 1) as f32 / RAMP_DOWN_FRAMES as f32).min(1.0)
}

/// What an input pipe has besides its ring.
#[derive(Default)]
struct Listening {
    /// The engine frame that it hears first. There from its first block on.
    first_frame: AtomicU64,
}

/// A port for sound that comes out of the graph. Dropping it ends the pipe that is open.
pub struct InputPipe {
    port: Arc<Port<Listening>>,
    pipes: Pipes,
}

impl InputPipe {
    /// The node that hears what is connected to it, for the graph being built. It belongs in every
    /// graph, one node each: a pipe stands still while its node is in none. It passes on what it
    /// hears, for a meter.
    pub fn node(&self) -> InputPipeNode {
        InputPipeNode {
            port: Arc::clone(&self.port),
        }
    }

    /// Opens the pipe, which hears everything from the next block on. The one that is open ends: its
    /// reader gets `PipeError::TakenOver`.
    pub fn open(&self, stock: Duration) -> Result<PipeReader, PipeError> {
        let place = self.pipes.place()?;
        Ok(PipeReader {
            opened: self
                .port
                .open(stock, FRAME_WORDS + SAMPLES_PER_BLOCK, Listening::default())?,
            block: [[0.0; CHANNELS]; BLOCK_FRAMES],
            block_frame: 0,
            taken: BLOCK_FRAMES,
            next_frame: None,
            _place: place,
        })
    }

    /// How many frames the readers of this port missed since the port was made. It goes up in the
    /// block in which they are lost, also when the reader is stuck. It is apart from `XrunCounters`.
    pub fn missed_frames(&self) -> u64 {
        self.port.trouble.load(Ordering::Relaxed)
    }
}

impl Drop for InputPipe {
    fn drop(&mut self) {
        self.port.close();
    }
}

/// What a reader got. The frames follow each other without a gap.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Reading {
    /// The engine frame of the first one.
    pub frame: u64,
    pub frames: usize,
    /// The frames that were lost right before the first one, because the reader was too slow.
    pub missed: u64,
}

/// The end of an input pipe that gives the sound, as 48 kHz stereo. `read` waits on the thread that
/// calls it. A caller that has its own way to wait calls `try_read`, about once per block.
pub struct PipeReader {
    opened: Arc<Opened<Listening>>,
    /// The oldest block, the engine frame it starts at, and how many of its frames were read.
    block: [[f32; CHANNELS]; BLOCK_FRAMES],
    block_frame: u64,
    taken: usize,
    /// The frame after the last one that was read.
    next_frame: Option<u64>,
    _place: Place,
}

impl PipeReader {
    /// Fills `frames`, and waits until it is full. Where sound was lost, it stops: the next read goes
    /// on after the gap, and says how long that was.
    pub fn read(&mut self, frames: &mut [[f32; CHANNELS]]) -> Result<Reading, PipeError> {
        let mut reading = Reading::default();
        while !self.try_read(frames, &mut reading)? {
            thread::sleep(BLOCK_TIME);
        }
        Ok(reading)
    }

    /// Goes on with a `reading` into `frames`, which starts out as the default. False when it has to
    /// be called again with the same ones, because there is no more in stock.
    pub fn try_read(
        &mut self,
        frames: &mut [[f32; CHANNELS]],
        reading: &mut Reading,
    ) -> Result<bool, PipeError> {
        self.opened.check()?;
        while reading.frames < frames.len() {
            if self.taken == BLOCK_FRAMES {
                let Some((block_frame, block)) = self.opened.ring.pop_with(load_with_frame) else {
                    return Ok(false);
                };
                (self.block_frame, self.block, self.taken) = (block_frame, block, 0);
            }
            let frame = self.block_frame + self.taken as u64;
            let expected = self
                .next_frame
                .unwrap_or_else(|| self.opened.state.first_frame.load(Ordering::Relaxed));
            let missed = frame.saturating_sub(expected);
            if missed > 0 && reading.frames > 0 {
                return Ok(true);
            }
            if reading.frames == 0 {
                (reading.frame, reading.missed) = (frame, missed);
            }
            let room = &mut frames[reading.frames..];
            let count = room.len().min(BLOCK_FRAMES - self.taken);
            room[..count].copy_from_slice(&self.block[self.taken..][..count]);
            self.taken += count;
            reading.frames += count;
            self.next_frame = Some(frame + count as u64);
        }
        Ok(true)
    }

    pub fn stopper(&self) -> PipeStopper {
        PipeStopper(Arc::clone(&self.opened.end))
    }
}

impl Drop for PipeReader {
    fn drop(&mut self) {
        end(&self.opened.end, PipeError::Stopped);
    }
}

/// The render side of an input pipe.
pub struct InputPipeNode {
    port: Arc<Port<Listening>>,
}

impl Node for InputPipeNode {
    fn process(&mut self, inputs: &[Block], output: &mut Block) {
        self.process_events(0, &[], inputs, output);
    }

    fn process_events(
        &mut self,
        first_frame: u64,
        _events: &[DueEvent],
        inputs: &[Block],
        output: &mut Block,
    ) {
        *output = inputs[0];
        let mut current = self.port.current.take();
        if let Some(next) = self.port.next.take() {
            current = Some(next);
        }
        let current = current.filter(|opened| opened.end.load().is_none());
        if let Some(opened) = &current {
            if opened.ring.write_index() == 0 {
                opened
                    .state
                    .first_frame
                    .store(first_frame, Ordering::Relaxed);
            }
            // A block that has no room goes in place of the oldest one. The reader finds the gap.
            let is_oldest_lost = opened.ring.push_with(|slot| {
                let (frame_words, samples) = slot.split_at(FRAME_WORDS);
                frame_words[0].store(first_frame as u32, Ordering::Relaxed);
                frame_words[1].store((first_frame >> u32::BITS) as u32, Ordering::Relaxed);
                let [left, right] = &inputs[0];
                let frames = left.iter().zip(right);
                for (words, (left, right)) in samples.as_chunks::<CHANNELS>().0.iter().zip(frames) {
                    words[0].store(left.to_bits(), Ordering::Relaxed);
                    words[1].store(right.to_bits(), Ordering::Relaxed);
                }
            });
            if is_oldest_lost {
                let missed_frames = &self.port.trouble;
                missed_frames.fetch_add(BLOCK_FRAMES as u64, Ordering::Relaxed);
            }
        }
        self.port.current.store(current);
    }
}

fn load_with_frame(slot: &[AtomicU32]) -> (u64, [[f32; CHANNELS]; BLOCK_FRAMES]) {
    let (frame_words, samples) = slot.split_at(FRAME_WORDS);
    let [low, high] = [0, 1].map(|word| u64::from(frame_words[word].load(Ordering::Relaxed)));
    (low | high << u32::BITS, load(samples))
}

#[cfg(test)]
mod tests {
    use std::ops::Range;
    use std::time::Instant;

    use super::*;
    use crate::graph::{Graph, GraphBuilder};
    use crate::player::PlayerHandle;
    use crate::scheduler::{Scheduler, Timeline, timeline};
    use crate::test_decks::{new_deck, ramp_song, render_until_loaded};
    use crate::test_nodes::{Sine, constant_graph, sine_sample};
    use crate::utility::Bus;
    use crate::xruns::XrunCounters;

    const BLOCK: usize = BLOCK_FRAMES;
    /// The smallest stock, which is four blocks.
    const SHORT: OutputFormat = OutputFormat {
        sample_rate: SAMPLE_RATE,
        channels: CHANNELS,
        stock: Duration::from_millis(20),
    };
    const SHORT_FRAMES: usize = 4 * BLOCK;
    /// More than any test hears at a time. Without an end, one with a pipe that is stuck fills the memory.
    const MOST_FRAMES: usize = 500_000;

    /// Another one for every frame, and never silent.
    fn sample(frame: usize) -> f32 {
        (frame + 1) as f32 / 65_536.0
    }

    /// Right is the opposite of left.
    fn sound(frames: Range<usize>) -> Vec<f32> {
        frames
            .flat_map(|frame| [sample(frame), -sample(frame)])
            .collect()
    }

    /// What the left channel of `sound` gives.
    fn plain(frames: Range<usize>) -> Vec<f32> {
        frames.map(sample).collect()
    }

    /// The block of `sound` at `first_frame`, on its way to silence.
    fn fading_out(first_frame: usize) -> Vec<f32> {
        (0..BLOCK)
            .map(|index| sample(first_frame + index) * ramp_down_gain(index))
            .collect()
    }

    /// The block of `sound` at `first_frame`, on its way from silence.
    fn fading_in(first_frame: usize) -> Vec<f32> {
        (0..BLOCK)
            .map(|index| sample(first_frame + index) * ((index + 1) as f32 / 240.0).min(1.0))
            .collect()
    }

    fn silence(blocks: usize) -> Vec<f32> {
        vec![0.0; blocks * BLOCK]
    }

    fn sum(first: &[f32], second: &[f32]) -> Vec<f32> {
        first.iter().zip(second).map(|(a, b)| a + b).collect()
    }

    /// Puts all of `samples` in stock, without waiting.
    fn put(writer: &mut PipeWriter, samples: &[f32]) {
        let mut rest = samples;
        assert_eq!(writer.try_write(&mut rest), Ok(true));
        assert!(rest.is_empty());
    }

    /// A port in a graph on a timeline of its own, from frame 0 on.
    struct Rig {
        port: OutputPipe,
        graph: Graph,
        scheduler: Scheduler,
        timeline: Timeline,
    }

    fn graph_of(port: &OutputPipe) -> Graph {
        let mut builder = GraphBuilder::new();
        let node = builder.add(port.node());
        builder.compile(node).unwrap()
    }

    impl Rig {
        fn new() -> Self {
            let port = Pipes::default().output();
            let (scheduler, timeline) = timeline(&XrunCounters::default());
            Self {
                graph: graph_of(&port),
                port,
                scheduler,
                timeline,
            }
        }

        /// The left channel of the next blocks. The right one has to be the opposite.
        fn render(&mut self, blocks: usize) -> Vec<f32> {
            let mut heard = Vec::new();
            for _ in 0..blocks {
                self.timeline.render(&mut self.graph);
                let [left, right] = self.graph.output();
                assert!(left.iter().zip(right).all(|(left, right)| *left == -right));
                heard.extend_from_slice(left);
            }
            heard
        }

        /// Opens a pipe that plays: its stock is full, and the first block of `sound` was heard.
        fn playing(&mut self) -> PipeWriter {
            let mut writer = self.port.open(SHORT).unwrap();
            put(&mut writer, &sound(0..SHORT_FRAMES));
            assert_eq!(self.render(1), plain(0..BLOCK));
            writer
        }

        /// Writes `samples`, and renders a block every time the stock is full.
        fn feed(&mut self, writer: &mut PipeWriter, samples: &[f32]) -> Vec<f32> {
            let mut rest = samples;
            let mut heard = Vec::new();
            while !writer.try_write(&mut rest).unwrap() {
                heard.extend(self.render(1));
                assert!(heard.len() < MOST_FRAMES, "the stock stays full");
            }
            heard
        }

        fn finish(&mut self, writer: &mut PipeWriter) -> Vec<f32> {
            let mut heard = Vec::new();
            while !writer.try_finish().unwrap() {
                heard.extend(self.render(1));
                assert!(heard.len() < MOST_FRAMES, "the sound never ends");
            }
            heard
        }
    }

    #[test]
    fn the_sound_starts_as_sharp_as_it_is_when_the_stock_is_full() {
        let mut rig = Rig::new();
        let mut writer = rig.port.open(SHORT).unwrap();

        put(&mut writer, &sound(0..SHORT_FRAMES - 1));
        assert_eq!(rig.render(3), silence(3));
        put(&mut writer, &sound(SHORT_FRAMES - 1..SHORT_FRAMES));

        assert_eq!(rig.render(3), plain(0..3 * BLOCK));
        assert_eq!(writer.underruns(), 0);
    }

    #[test]
    fn finish_starts_a_sound_that_is_shorter_than_the_stock_and_plays_all_of_it() {
        let mut rig = Rig::new();
        let mut writer = rig.port.open(SHORT).unwrap();
        put(&mut writer, &sound(0..300));
        assert_eq!(rig.render(1), silence(1));

        assert_eq!(writer.try_finish(), Ok(false));
        let heard = rig.render(1);
        assert_eq!(writer.try_finish(), Ok(false));
        let heard = [heard, rig.render(1)].concat();

        assert_eq!(writer.try_finish(), Ok(true));
        assert_eq!(heard[..300], plain(0..300));
        assert_eq!(heard[300..], [0.0; 2 * BLOCK - 300]);
        assert_eq!(rig.render(2), silence(2));
        assert_eq!(rig.port.underruns(), 0);
    }

    #[test]
    fn a_finish_without_a_sound_is_over_at_once() {
        let mut rig = Rig::new();
        let mut writer = rig.port.open(SHORT).unwrap();

        assert_eq!(writer.finish(), Ok(()));
        assert_eq!(writer.finish(), Ok(()));
        assert_eq!(rig.render(1), silence(1));
    }

    #[test]
    fn what_is_written_after_a_finish_is_a_new_sound_with_a_sharp_start() {
        let mut rig = Rig::new();
        let mut writer = rig.port.open(SHORT).unwrap();
        put(&mut writer, &sound(0..100));
        rig.finish(&mut writer);

        put(&mut writer, &sound(5_000..5_000 + SHORT_FRAMES - 1));
        assert_eq!(rig.render(2), silence(2));
        put(
            &mut writer,
            &sound(5_000 + SHORT_FRAMES - 1..5_000 + SHORT_FRAMES),
        );
        assert_eq!(rig.render(1), plain(5_000..5_000 + BLOCK));
        assert_eq!(rig.finish(&mut writer), plain(5_000 + BLOCK..5_000 + 1_024));
        assert_eq!(writer.underruns(), 0);
    }

    #[test]
    fn a_finished_sound_starts_at_once_with_a_new_one_behind_it_too() {
        let mut rig = Rig::new();
        let mut writer = rig.port.open(SHORT).unwrap();
        put(&mut writer, &sound(0..300));
        assert_eq!(writer.try_finish(), Ok(false));
        put(&mut writer, &sound(5_000..5_000 + BLOCK));

        let heard = rig.render(4);

        assert_eq!(heard[..300], plain(0..300));
        assert_eq!(heard[300..], [0.0; 4 * BLOCK - 300]);
        put(&mut writer, &sound(5_000 + BLOCK..5_000 + SHORT_FRAMES));
        assert_eq!(rig.render(1), plain(5_000..5_000 + BLOCK));
        assert_eq!(writer.underruns(), 0);
    }

    #[test]
    fn a_new_sound_starts_sharp_after_one_that_was_late_or_cleared_and_then_finished() {
        let mut rig = Rig::new();
        let mut writer = rig.playing();
        rig.render(6);
        for _ in 0..2 {
            assert_eq!(writer.try_finish(), Ok(true));
            put(&mut writer, &sound(5_000..5_000 + SHORT_FRAMES));
            assert_eq!(rig.render(1), plain(5_000..5_000 + BLOCK));
            writer.clear();
            rig.render(1);
        }
    }

    #[test]
    fn sounds_that_are_finished_right_after_each_other_are_all_heard_to_their_end() {
        const SOUNDS: usize = 200_000;
        let mut rig = Rig::new();
        let mut writer = rig.port.open(SHORT).unwrap();
        let samples = [0.5, -0.5].repeat(BLOCK);

        let (mut heard_frames, mut faded_frames) = (0, 0);
        thread::scope(|scope| {
            let writes = scope.spawn(move || {
                for index in 0..SOUNDS {
                    // A sound of a whole block is in the ring before it is finished.
                    let frames = if index % 2 == 0 { BLOCK } else { BLOCK - 6 };
                    let mut rest = &samples[..CHANNELS * frames];
                    while !writer.try_write(&mut rest).unwrap() {
                        thread::yield_now();
                    }
                    writer.try_finish().unwrap();
                }
                writer.finish().unwrap();
            });
            while !writes.is_finished() {
                for sample in rig.render(1) {
                    heard_frames += usize::from(sample == 0.5);
                    faded_frames += usize::from(sample != 0.5 && sample != 0.0);
                }
            }
        });
        assert_eq!((faded_frames, rig.port.underruns()), (0, 0));
        assert_eq!(heard_frames, SOUNDS * (BLOCK - 3));
    }

    #[test]
    fn a_write_that_is_larger_than_the_stock_plays_in_order() {
        let mut rig = Rig::new();
        let mut writer = rig.port.open(SHORT).unwrap();

        let heard = rig.feed(&mut writer, &sound(0..5_000));
        let heard = [heard, rig.finish(&mut writer)].concat();

        assert_eq!(heard[..5_000], plain(0..5_000));
        assert_eq!(writer.underruns(), 0);
    }

    #[test]
    fn too_late_is_silence_until_the_stock_is_full_with_a_fade_at_both_ends() {
        let mut rig = Rig::new();
        let mut writer = rig.playing();

        let ran_dry = [plain(BLOCK..3 * BLOCK), fading_out(3 * BLOCK), silence(5)];
        assert_eq!(rig.render(8), ran_dry.concat());
        put(&mut writer, &sound(1_024..1_024 + 3 * BLOCK));
        assert_eq!(rig.render(1), silence(1));
        assert_eq!((writer.underruns(), rig.port.underruns()), (1, 1));

        put(&mut writer, &sound(1_024 + 3 * BLOCK..2_048));
        let goes_on = [fading_in(1_024), plain(1_024 + BLOCK..2_048 - BLOCK)];
        assert_eq!(rig.render(3), goes_on.concat());
        rig.render(5);
        assert_eq!((writer.underruns(), rig.port.underruns()), (2, 2));
    }

    #[test]
    fn a_finish_while_the_pipe_is_late_plays_the_rest_softly() {
        let mut rig = Rig::new();
        let mut writer = rig.playing();
        rig.render(6);

        put(&mut writer, &sound(1_024..1_024 + 400));
        let heard = rig.finish(&mut writer);

        assert_eq!(heard[..BLOCK], fading_in(1_024));
        assert_eq!(heard[BLOCK..400], plain(1_024 + BLOCK..1_024 + 400));
        assert_eq!(writer.underruns(), 1);
    }

    #[test]
    fn clear_fades_what_plays_and_starts_softly_with_what_comes_after_it() {
        let mut rig = Rig::new();
        let mut writer = rig.playing();

        writer.clear();
        writer.clear();
        assert_eq!(rig.render(3), [fading_out(BLOCK), silence(2)].concat());

        put(&mut writer, &sound(9_000..9_000 + SHORT_FRAMES));
        assert_eq!(
            rig.render(2),
            [fading_in(9_000), plain(9_000 + BLOCK..9_000 + 2 * BLOCK)].concat()
        );
        assert_eq!(writer.underruns(), 0);
    }

    #[test]
    fn a_clear_without_a_pause_after_it_drops_nothing_of_the_new_sound() {
        let mut rig = Rig::new();
        let mut writer = rig.playing();
        put(&mut writer, &sound(1_024..1_100));

        writer.clear();
        // The old sound still has three of the four places.
        let samples = sound(9_000..9_000 + SHORT_FRAMES);
        let mut rest = &samples[..];
        assert_eq!(writer.try_write(&mut rest), Ok(false));
        assert_eq!(rig.render(1), fading_out(BLOCK));
        assert_eq!(writer.try_write(&mut rest), Ok(true));

        assert_eq!(rig.render(1), fading_in(9_000));
        assert_eq!(rig.render(1), plain(9_000 + BLOCK..9_000 + 2 * BLOCK));
    }

    #[test]
    fn a_clear_takes_back_a_finish_and_what_waits_before_the_start() {
        let mut rig = Rig::new();
        let mut writer = rig.port.open(SHORT).unwrap();
        put(&mut writer, &sound(0..700));
        assert_eq!(writer.try_finish(), Ok(false));

        writer.clear();
        assert_eq!(rig.render(2), silence(2));
        let heard = rig.feed(&mut writer, &sound(9_000..11_000));

        let from_the_second_block = [fading_in(9_000), plain(9_000 + BLOCK..9_000 + 3 * BLOCK)];
        assert_eq!(heard, from_the_second_block.concat());
        assert_eq!(rig.render(1), plain(9_000 + 3 * BLOCK..9_000 + 4 * BLOCK));
        assert_eq!(writer.underruns(), 0);
    }

    #[test]
    fn what_is_cleared_before_the_start_is_never_heard_while_the_engine_runs() {
        let mut rig = Rig::new();
        let mut writer = rig.port.open(SHORT).unwrap();
        let samples = sound(0..700);

        thread::scope(|scope| {
            let writes = scope.spawn(move || {
                for _ in 0..200_000 {
                    // No room is fine: the engine hasn't seen the last clear yet.
                    writer.try_write(&mut &samples[..]).unwrap();
                    writer.clear();
                }
            });
            while !writes.is_finished() {
                assert_eq!(rig.render(1), silence(1));
            }
        });
        assert_eq!(rig.port.underruns(), 0);
    }

    #[test]
    fn dropping_the_writer_stops_the_sound_with_a_fade() {
        let mut rig = Rig::new();

        drop(rig.playing());

        assert_eq!(rig.render(3), [fading_out(BLOCK), silence(2)].concat());
        assert_eq!(rig.port.underruns(), 0);
    }

    #[test]
    fn a_drop_before_the_start_or_right_after_a_fade_is_silent() {
        let mut rig = Rig::new();
        let mut waits = rig.port.open(SHORT).unwrap();
        put(&mut waits, &sound(0..600));
        drop(waits);
        assert_eq!(rig.render(2), silence(2));

        let mut cleared = rig.playing();
        cleared.clear();
        rig.render(1);
        drop(cleared);
        assert_eq!(rig.render(2), silence(2));

        let late = rig.playing();
        rig.render(3);
        drop(late);
        assert_eq!(rig.render(2), silence(2));
    }

    #[test]
    fn a_drop_in_a_block_with_a_clear_fades_once() {
        let mut rig = Rig::new();
        let mut writer = rig.playing();
        put(&mut writer, &sound(1_024..1_024 + BLOCK));

        writer.clear();
        drop(writer);

        assert_eq!(rig.render(3), [fading_out(BLOCK), silence(2)].concat());
    }

    #[test]
    fn a_new_pipe_takes_over_and_the_old_sound_fades_out() {
        let mut rig = Rig::new();
        let mut old = rig.playing();

        let mut new = rig.port.open(SHORT).unwrap();
        assert_eq!(old.write(&sound(0..1)), Err(PipeError::TakenOver));
        assert_eq!(old.finish(), Err(PipeError::TakenOver));
        assert_eq!(rig.render(2), [fading_out(BLOCK), silence(1)].concat());
        drop(old);

        put(&mut new, &sound(7_000..7_000 + SHORT_FRAMES));
        assert_eq!(rig.render(1), plain(7_000..7_000 + BLOCK));
        assert_eq!(new.underruns(), 0);
    }

    #[test]
    fn a_new_pipe_whose_stock_is_full_already_starts_while_the_old_one_fades() {
        let mut rig = Rig::new();
        let old = rig.playing();

        let mut new = rig.port.open(SHORT).unwrap();
        put(&mut new, &sound(7_000..7_000 + SHORT_FRAMES));

        let both = sum(&fading_out(BLOCK), &plain(7_000..7_000 + BLOCK));
        assert_eq!(rig.render(1), both);
        assert_eq!(rig.render(1), plain(7_000 + BLOCK..7_000 + 2 * BLOCK));
        drop(old);
    }

    #[test]
    fn of_two_take_overs_in_one_block_only_the_last_one_is_heard() {
        let mut rig = Rig::new();
        let first = rig.playing();

        let mut second = rig.port.open(SHORT).unwrap();
        put(&mut second, &sound(5_000..5_000 + SHORT_FRAMES));
        let mut third = rig.port.open(SHORT).unwrap();
        put(&mut third, &sound(7_000..7_000 + SHORT_FRAMES));

        assert_eq!(second.write(&sound(0..1)), Err(PipeError::TakenOver));
        let both = sum(&fading_out(BLOCK), &plain(7_000..7_000 + BLOCK));
        assert_eq!(rig.render(1), both);
        assert_eq!(rig.render(1), plain(7_000 + BLOCK..7_000 + 2 * BLOCK));
        drop((first, second));
        assert_eq!(rig.render(1), plain(7_000 + 2 * BLOCK..7_000 + 3 * BLOCK));
        assert_eq!(third.underruns(), 0);
    }

    #[test]
    fn a_port_that_goes_away_ends_its_pipe() {
        let mut rig = Rig::new();
        let mut writer = rig.playing();

        rig.port = Pipes::default().output();

        assert_eq!(writer.write(&sound(0..1)), Err(PipeError::PortGone));
        assert_eq!(rig.render(2), [fading_out(BLOCK), silence(1)].concat());
    }

    /// Ends a pipe with `end` while `wait` waits for it on another thread. The engine stands still.
    fn end_while_waiting<Waits: Send + 'static>(
        waits: Waits,
        wait: impl FnOnce(Waits) -> Result<(), PipeError> + Send + 'static,
        end: impl FnOnce(),
    ) -> PipeError {
        let waiting = thread::spawn(move || wait(waits));
        thread::sleep(Duration::from_millis(30));
        assert!(!waiting.is_finished(), "it has nothing to wait for");
        let started = Instant::now();
        end();
        let ended = waiting.join().unwrap();
        assert!(started.elapsed() < Duration::from_secs(1));
        ended.unwrap_err()
    }

    #[test]
    fn a_writer_that_waits_can_be_stopped_at_once() {
        let port = Pipes::default().output();
        let write = |mut writer: PipeWriter| writer.write(&sound(0..10_000));
        let finish = |mut writer: PipeWriter| {
            put(&mut writer, &sound(0..500));
            writer.finish()
        };

        for wait in [write, finish] {
            let writer = port.open(SHORT).unwrap();
            let stopper = writer.stopper();
            let ended = end_while_waiting(writer, wait, || stopper.stop());
            assert_eq!(ended, PipeError::Stopped);
        }
        let ended = end_while_waiting(port.open(SHORT).unwrap(), write, || {
            port.open(SHORT).unwrap();
        });
        assert_eq!(ended, PipeError::TakenOver);
        let ended = end_while_waiting(port.open(SHORT).unwrap(), write, || drop(port));
        assert_eq!(ended, PipeError::PortGone);
    }

    #[test]
    fn a_stopper_also_stops_the_sound_and_the_first_reason_counts() {
        let mut rig = Rig::new();
        let mut writer = rig.playing();

        writer.stopper().stop();
        let _new = rig.port.open(SHORT).unwrap();

        assert_eq!(rig.render(2), [fading_out(BLOCK), silence(1)].concat());
        assert_eq!(writer.write(&sound(0..1)), Err(PipeError::Stopped));
    }

    #[test]
    fn a_pipe_goes_on_in_the_next_graph() {
        let mut rig = Rig::new();
        let mut writer = rig.playing();

        rig.graph = graph_of(&rig.port);
        assert_eq!(rig.render(1), plain(BLOCK..2 * BLOCK));
        writer.clear();
        rig.graph = graph_of(&rig.port);
        assert_eq!(rig.render(1), fading_out(2 * BLOCK));
        put(&mut writer, &sound(0..SHORT_FRAMES));
        rig.graph = graph_of(&rig.port);
        assert_eq!(rig.render(1), fading_in(0));
        drop(writer);
        rig.graph = graph_of(&rig.port);
        assert_eq!(rig.render(2), [fading_out(BLOCK), silence(1)].concat());
    }

    #[test]
    fn a_format_that_a_pipe_does_not_take_is_refused() {
        let port = Pipes::default().output();
        let error_of = |format| port.open(format).err().map(|err| err.to_string());

        for sample_rate in [0, 7_999, 384_001] {
            let format = OutputFormat {
                sample_rate,
                ..SHORT
            };
            let message = "a pipe takes 8000 to 384000 samples per second";
            assert_eq!(error_of(format).as_deref(), Some(message));
        }
        for channels in [0, 3] {
            let format = OutputFormat { channels, ..SHORT };
            let message = "a pipe has 1 or 2 channels";
            assert_eq!(error_of(format).as_deref(), Some(message));
        }
        for milliseconds in [0, 19, 5_001] {
            let stock = Duration::from_millis(milliseconds);
            let message = "a pipe has 20ms to 5s in stock";
            assert_eq!(
                error_of(OutputFormat { stock, ..SHORT }).as_deref(),
                Some(message)
            );
            let input = Pipes::default().input();
            assert_eq!(input.open(stock).err(), Some(PipeError::Stock));
        }
        for stock in [*STOCKS.start(), DEFAULT_STOCK, *STOCKS.end()] {
            assert_eq!(error_of(OutputFormat { stock, ..SHORT }), None);
        }
    }

    #[test]
    fn half_a_frame_is_refused_and_nothing_of_it_is_heard() {
        let mut rig = Rig::new();
        let mut writer = rig.port.open(SHORT).unwrap();

        assert_eq!(writer.write(&[0.5; 3]), Err(PipeError::HalfFrame));

        writer.finish().unwrap();
        assert_eq!(rig.render(1), silence(1));
    }

    #[test]
    fn a_sample_that_is_not_a_number_is_silent() {
        let mut rig = Rig::new();
        let mut writer = rig.port.open(SHORT).unwrap();
        let mut samples = sound(0..SHORT_FRAMES);
        for (frame, broken) in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY]
            .into_iter()
            .enumerate()
        {
            samples[2 * frame..2 * frame + 2].fill(broken);
        }

        put(&mut writer, &samples);

        let heard = rig.render(1);
        assert_eq!(heard[..3], [0.0; 3]);
        assert_eq!(heard[3..], plain(3..BLOCK));
    }

    #[test]
    fn samples_that_are_far_too_loud_do_not_break_the_sound_after_them() {
        for sample_rate in [44_100, 45_423, 48_000, 384_000] {
            let mut rig = Rig::new();
            let mut writer = rig
                .port
                .open(OutputFormat {
                    sample_rate,
                    ..SHORT
                })
                .unwrap();
            let mut samples = tone(sample_rate, 997.0, 3);
            for (frame, sample) in [f32::MAX, f32::MIN, f32::MAX].into_iter().enumerate() {
                samples[2_000 + 2 * frame] = sample;
                samples[2_000 + 2 * frame + 1] = -sample;
            }

            let mut heard = rig.feed(&mut writer, &samples);
            heard.extend(rig.finish(&mut writer));

            assert!(heard.iter().all(|sample| sample.is_finite()));
            // The converter takes up to a second at a time.
            for (frame, heard) in heard.iter().enumerate().take(130_000).skip(110_000) {
                let expected = 0.5 * sine_sample(997.0, frame as u64);
                assert!(
                    (heard - expected).abs() < 0.04,
                    "{sample_rate} Hz: {heard} in frame {frame}, not {expected}"
                );
            }
        }
    }

    #[test]
    fn only_so_many_pipes_are_open_and_the_next_one_is_refused_until_one_ends() {
        let pipes = Pipes::default();
        let outputs: Vec<_> = (0..MAX_OPEN_PIPES).map(|_| pipes.output()).collect();
        let input = pipes.input();
        let mut writers: Vec<_> = outputs[1..]
            .iter()
            .map(|port| port.open(SHORT).unwrap())
            .collect();
        let _reader = input.open(SHORT.stock).unwrap();

        for _ in 0..2 {
            let refused = outputs[0].open(SHORT).err();
            assert_eq!(refused, Some(PipeError::TooManyOpen));
        }
        assert_eq!(writers[0].write(&sound(0..1)), Ok(()), "the others play on");
        writers.pop();
        assert!(outputs[0].open(SHORT).is_ok());
    }

    #[test]
    fn a_port_keeps_no_more_pipes_than_the_render_thread_can_have() {
        let mut rig = Rig::new();
        for _ in 0..5 {
            drop(rig.playing());
            rig.render(1);
        }

        assert_eq!(rig.port.port.kept.lock().unwrap().len(), 1);
    }

    #[test]
    fn mono_is_heard_on_both_sides() {
        let port = Pipes::default().output();
        let mut graph = graph_of(&port);
        let mut writer = port
            .open(OutputFormat {
                channels: 1,
                ..SHORT
            })
            .unwrap();

        put(&mut writer, &plain(0..SHORT_FRAMES));
        graph.render();

        let [left, right] = graph.output();
        assert_eq!(left[..], plain(0..BLOCK));
        assert_eq!(left, right);
    }

    /// `seconds` of a tone, right the opposite of left.
    fn tone(sample_rate: u32, frequency: f64, seconds: usize) -> Vec<f32> {
        (0..sample_rate as usize * seconds)
            .flat_map(|frame| {
                let phase = frequency * frame as f64 / f64::from(sample_rate);
                let sample = (std::f64::consts::TAU * phase).sin() as f32 * 0.5;
                [sample, -sample]
            })
            .collect()
    }

    #[test]
    fn another_sample_rate_comes_out_with_the_same_pitch_and_length() {
        // The filter of an odd rate can be half a frame off, all along.
        let half_a_frame = 0.5 * std::f32::consts::TAU * 997.0 / 45_423.0 / 2.0;
        for (sample_rate, tolerance) in [
            (8_000, 1e-4),
            (22_050, 1e-4),
            (44_100, 1e-4),
            (45_423, half_a_frame + 1e-4),
            (96_000, 1e-4),
        ] {
            let mut rig = Rig::new();
            let mut writer = rig
                .port
                .open(OutputFormat {
                    sample_rate,
                    ..SHORT
                })
                .unwrap();

            let mut heard = Vec::new();
            // Pieces that divide nothing.
            for piece in tone(sample_rate, 997.0, 2).chunks(2 * 1_153) {
                heard.extend(rig.feed(&mut writer, piece));
            }
            heard.extend(rig.finish(&mut writer));

            let last = heard.iter().rposition(|sample| *sample != 0.0).unwrap();
            assert!(
                (95_998..96_000).contains(&last),
                "{sample_rate} Hz: the last sound is in frame {last}"
            );
            // Without the edges, where the tone starts and stops. The filter of an odd rate is long.
            for (frame, heard) in heard.iter().enumerate().take(86_000).skip(10_000) {
                let expected = 0.5 * sine_sample(997.0, frame as u64);
                assert!(
                    (heard - expected).abs() < tolerance,
                    "{sample_rate} Hz: {heard} in frame {frame}, not {expected}"
                );
            }
            assert_eq!(writer.underruns(), 0);
        }
    }

    /// Writes clicks with `gap` frames from one to the next, and checks that each is heard on the
    /// frame that the pipe told right before it. Returns how many frames it told.
    fn check_clicks(rig: &mut Rig, writer: &mut PipeWriter, gap: usize, clicks: usize) -> usize {
        let mut heard_from = rig.scheduler.next_frame();
        let mut click = vec![0.0; 2 * gap];
        click[..2].copy_from_slice(&[0.5, -0.5]);
        let mut told = Vec::new();
        let mut heard = Vec::new();
        let mut checked = 0;
        for _ in 0..clicks {
            told.extend(writer.next_frame());
            heard.extend(rig.feed(writer, &click));
            while let Some(frame) = told.first()
                && *frame + 100 < heard_from + heard.len() as u64
            {
                let index = (*frame - heard_from) as usize;
                let around = index.saturating_sub(100)..index + 100;
                let loudest = around
                    .max_by(|a, b| heard[*a].total_cmp(&heard[*b]))
                    .unwrap();
                assert!(heard[loudest] > 0.2, "no click around frame {frame}");
                assert!(
                    loudest.abs_diff(index) <= 1,
                    "told {frame}, heard in {}",
                    heard_from + loudest as u64
                );
                told.remove(0);
                checked += 1;
            }
            let passed = heard.len().saturating_sub(2 * gap);
            heard.drain(..passed);
            heard_from += passed as u64;
        }
        checked
    }

    #[test]
    fn a_writer_knows_on_which_frame_the_next_sample_is_heard() {
        for sample_rate in [48_000, 44_100, 45_423] {
            let mut rig = Rig::new();
            let mut writer = rig
                .port
                .open(OutputFormat {
                    sample_rate,
                    ..SHORT
                })
                .unwrap();
            assert_eq!(writer.next_frame(), None);
            assert!(check_clicks(&mut rig, &mut writer, 4_411, 20) > 10);

            // Too late, for a time that has nothing to do with the stock.
            rig.render(17);
            assert_eq!(writer.next_frame(), None);
            assert!(check_clicks(&mut rig, &mut writer, 4_411, 20) > 10);
            assert_eq!(writer.underruns(), 1);

            writer.clear();
            assert_eq!(writer.next_frame(), None);
            assert!(check_clicks(&mut rig, &mut writer, 4_411, 20) > 10);

            rig.finish(&mut writer);
            assert_eq!(writer.next_frame(), None);
            assert!(check_clicks(&mut rig, &mut writer, 4_411, 20) > 10);
        }
    }

    #[test]
    fn the_told_frame_does_not_drift_over_a_minute() {
        const SECONDS: usize = 60;
        let mut rig = Rig::new();
        let mut writer = rig
            .port
            .open(OutputFormat {
                sample_rate: 44_100,
                ..OutputFormat::default()
            })
            .unwrap();

        let told = check_clicks(&mut rig, &mut writer, 44_100, SECONDS);

        assert!(told >= SECONDS - 3, "{told}");
        assert_eq!(writer.underruns(), 0);
    }

    #[test]
    fn a_planned_start_on_the_told_frame_joins_the_pipe_without_a_gap() {
        let directory = tempfile::tempdir().unwrap();
        let (deck, output) = new_deck();
        let player = PlayerHandle::new(output);
        let mut rig = Rig::new();
        let mut builder = GraphBuilder::new();
        let bus = builder.add(Bus);
        let pipe_node = builder.add(rig.port.node());
        let player_node = builder.add(player.node());
        builder.connect(pipe_node, bus);
        builder.connect(player_node, bus);
        rig.graph = builder.compile(bus).unwrap();
        deck.load(ramp_song(directory.path(), 4_000));
        render_until_loaded(&deck, &mut rig.graph);
        let mut writer = rig.playing();

        put(&mut writer, &sound(1_024..1_100));
        let end = writer.next_frame().unwrap();
        assert_eq!(end, 1_100);
        rig.scheduler.play_at(&player, end).unwrap();
        let heard = rig.finish(&mut writer);

        let heard = &heard[1_100 - BLOCK - 3..][..6];
        let first = 1.0 / 32_768.0;
        let song = [first, 2.0 * first, 3.0 * first];
        assert_eq!(heard, [plain(1_097..1_100), song.to_vec()].concat());
    }

    #[test]
    fn a_graph_without_the_node_moves_the_told_frame() {
        let mut rig = Rig::new();
        let mut writer = rig.playing();
        assert_eq!(writer.next_frame(), Some(1_024));

        let with_the_pipe = std::mem::replace(&mut rig.graph, constant_graph(0.0));
        rig.timeline.render(&mut rig.graph);
        rig.graph = with_the_pipe;
        rig.render(1);

        assert_eq!(writer.next_frame(), Some(1_024 + BLOCK as u64));
        put(&mut writer, &sound(1_024..1_025));
        assert_eq!(writer.next_frame(), Some(1_025 + BLOCK as u64));
    }

    /// An input that hears a 997 Hz tone while it is connected, on a timeline of its own.
    struct InputRig {
        port: InputPipe,
        graph: Graph,
        timeline: Timeline,
        rendered: u64,
    }

    impl InputRig {
        fn new() -> Self {
            let mut rig = Self {
                port: Pipes::default().input(),
                graph: constant_graph(0.0),
                timeline: timeline(&XrunCounters::default()).1,
                rendered: 0,
            };
            rig.connect(true);
            rig
        }

        fn connect(&mut self, is_connected: bool) {
            let mut builder = GraphBuilder::new();
            let tone = builder.add(Sine {
                frequency: 997.0,
                frame: self.rendered * BLOCK as u64,
            });
            let node = builder.add(self.port.node());
            if is_connected {
                builder.connect(tone, node);
            }
            self.graph = builder.compile(node).unwrap();
        }

        fn render(&mut self, blocks: usize) {
            for _ in 0..blocks {
                self.timeline.render(&mut self.graph);
                self.rendered += 1;
            }
        }
    }

    /// What an `InputRig` is heard as from `frame` on.
    fn heard_tone(frame: u64, frames: usize) -> Vec<[f32; CHANNELS]> {
        (frame..)
            .map(|frame| [sine_sample(997.0, frame); CHANNELS])
            .take(frames)
            .collect()
    }

    /// Reads what is in stock, at most `frames`.
    fn read_ready(reader: &mut PipeReader, frames: usize) -> (Reading, Vec<[f32; CHANNELS]>) {
        let mut heard = vec![[0.0; CHANNELS]; frames];
        let mut reading = Reading::default();
        reader.try_read(&mut heard, &mut reading).unwrap();
        heard.truncate(reading.frames);
        (reading, heard)
    }

    #[test]
    fn a_reader_hears_what_is_connected_from_the_next_block_on_with_its_frame() {
        let mut rig = InputRig::new();
        rig.render(3);
        let mut reader = rig.port.open(DEFAULT_STOCK).unwrap();
        assert_eq!(read_ready(&mut reader, 10).0, Reading::default());

        rig.render(4);

        let mut next_frame = 3 * BLOCK as u64;
        for frames in [100, 1, 500, 423] {
            let (reading, heard) = read_ready(&mut reader, frames);
            let expected = Reading {
                frame: next_frame,
                frames,
                missed: 0,
            };
            assert_eq!(reading, expected);
            assert_eq!(heard, heard_tone(next_frame, frames));
            next_frame += frames as u64;
        }
        assert_eq!(read_ready(&mut reader, 10).0.frames, 0);
    }

    #[test]
    fn a_read_that_has_to_wait_goes_on_with_what_it_has() {
        let mut rig = InputRig::new();
        let mut reader = rig.port.open(SHORT.stock).unwrap();
        let mut heard = [[0.0; CHANNELS]; 600];
        let mut reading = Reading::default();
        assert_eq!(reader.try_read(&mut heard, &mut reading), Ok(false));

        rig.render(2);
        assert_eq!(reader.try_read(&mut heard, &mut reading), Ok(false));
        rig.render(1);
        assert_eq!(reader.try_read(&mut heard, &mut reading), Ok(true));

        let expected = Reading {
            frame: 0,
            frames: 600,
            missed: 0,
        };
        assert_eq!(reading, expected);
        assert_eq!(heard[..], heard_tone(0, 600));
    }

    #[test]
    fn an_input_is_silent_while_nothing_is_connected_and_keeps_time_over_new_graphs() {
        let mut rig = InputRig::new();
        let mut reader = rig.port.open(DEFAULT_STOCK).unwrap();

        for is_connected in [true, false, true, true] {
            rig.connect(is_connected);
            rig.render(2);
        }

        let (reading, heard) = read_ready(&mut reader, 10_000);
        let mut expected = heard_tone(0, 8 * BLOCK);
        expected[2 * BLOCK..4 * BLOCK].fill([0.0; CHANNELS]);
        assert_eq!(heard, expected);
        assert_eq!((reading.frame, reading.missed), (0, 0));
    }

    #[test]
    fn a_reader_that_is_too_slow_loses_the_oldest_sound_and_hears_exactly_how_much() {
        let mut rig = InputRig::new();
        let mut reader = rig.port.open(SHORT.stock).unwrap();
        rig.render(1);
        assert_eq!(read_ready(&mut reader, 200).0.frames, 200);

        rig.render(7);
        rig.connect(true);
        rig.render(3);

        // The rest of the block it was in, up to the gap.
        let (reading, heard) = read_ready(&mut reader, 5_000);
        let rest = Reading {
            frame: 200,
            frames: 56,
            missed: 0,
        };
        assert_eq!((reading, heard), (rest, heard_tone(200, 56)));
        let (reading, heard) = read_ready(&mut reader, 5_000);
        let after = Reading {
            frame: 7 * 256,
            frames: SHORT_FRAMES,
            missed: 6 * 256,
        };
        assert_eq!((reading, heard), (after, heard_tone(7 * 256, SHORT_FRAMES)));
        assert_eq!(rig.port.missed_frames(), 6 * 256);

        rig.render(1);
        assert_eq!(read_ready(&mut reader, 5_000).0.missed, 0);
        assert_eq!(rig.port.missed_frames(), 6 * 256);
    }

    #[test]
    fn a_reader_also_hears_what_it_missed_before_its_first_read() {
        let mut rig = InputRig::new();
        rig.render(3);
        let mut reader = rig.port.open(SHORT.stock).unwrap();
        rig.render(6);

        let expected = Reading {
            frame: 5 * 256,
            frames: 10,
            missed: 2 * 256,
        };
        assert_eq!(read_ready(&mut reader, 10).0, expected);
        assert_eq!(rig.port.missed_frames(), 2 * 256);
    }

    #[test]
    fn a_port_counts_what_a_reader_misses_while_it_is_stuck() {
        let mut rig = InputRig::new();
        let mut stuck = rig.port.open(SHORT.stock).unwrap();
        for blocks in 0..10 {
            assert_eq!(rig.port.missed_frames(), 256 * blocks_over(blocks));
            rig.render(1);
        }

        // Neither the read that finds the gap, nor what was still in stock at the end, counts.
        assert_eq!(read_ready(&mut stuck, 100).0.missed, 6 * 256);
        assert_eq!(rig.port.missed_frames(), 6 * 256);
        drop(stuck);
        rig.render(10);
        assert_eq!(rig.port.missed_frames(), 6 * 256);
    }

    /// How many of these blocks a stock of 20 ms has no room for.
    fn blocks_over(blocks: u64) -> u64 {
        blocks.saturating_sub(4)
    }

    #[test]
    fn a_reader_with_a_small_buffer_hears_about_a_gap_once() {
        let mut rig = InputRig::new();
        let mut reader = rig.port.open(SHORT.stock).unwrap();
        rig.render(1);
        read_ready(&mut reader, BLOCK);

        rig.render(6);

        let missed: Vec<_> = (0..4)
            .map(|_| read_ready(&mut reader, 100).0.missed)
            .collect();
        assert_eq!(missed, [2 * 256, 0, 0, 0]);
    }

    #[test]
    fn a_new_reader_takes_over_and_the_old_one_gets_an_error() {
        let mut rig = InputRig::new();
        let mut old = rig.port.open(SHORT.stock).unwrap();
        rig.render(2);

        let mut new = rig.port.open(SHORT.stock).unwrap();
        rig.render(1);

        let mut frames = [[0.0; CHANNELS]; 10];
        assert_eq!(old.read(&mut frames), Err(PipeError::TakenOver));
        assert_eq!(new.read(&mut frames).unwrap().frame, 2 * BLOCK as u64);
        drop(new);
        rig.render(1);
        assert_eq!(rig.port.missed_frames(), 0);
    }

    #[test]
    fn a_reader_that_waits_can_be_stopped_at_once() {
        let port = Pipes::default().input();
        let read = |mut reader: PipeReader| reader.read(&mut [[0.0; CHANNELS]; 10]).map(drop);

        let reader = port.open(SHORT.stock).unwrap();
        let stopper = reader.stopper();
        let ended = end_while_waiting(reader, read, || stopper.stop());
        assert_eq!(ended, PipeError::Stopped);
        let reader = port.open(SHORT.stock).unwrap();
        let ended = end_while_waiting(reader, read, || drop(port));
        assert_eq!(ended, PipeError::PortGone);
    }

    #[test]
    fn what_the_render_thread_loads_is_lock_free() {
        assert!(AtomicCell::<Option<PipeError>>::is_lock_free());
        assert!(AtomicCell::<Option<Arc<Opened<Playback>>>>::is_lock_free());
        assert!(AtomicCell::<Option<Arc<Opened<Listening>>>>::is_lock_free());
    }
}
