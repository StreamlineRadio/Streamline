//! The output sinks: each plays what the graph sends to it (see `GraphBuilder::send`) on an output
//! device. The render thread pushes every block of that into the ring of the open device, and the
//! device callback copies it out (see `device`). The device that is the engine's clock gets the
//! blocks as they are, and only while the engine follows it. The others go through a resampler that
//! keeps them in step (see `follow`). `Engine::output_sinks` hands out the control side.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use std::{mem, slice, thread};

use rtrb::{Consumer, Producer, RingBuffer};
use streamline_core::settings::AudioHost;

use crate::backend::Backend;
use crate::clock::{ClockState, EnginePace};
use crate::collector::RetireQueue;
use crate::device::{
    ClosingOutput, DeviceError, DeviceOutput, DeviceWriter, FoundOutput, HostFallback,
    OutputOpener, PreparedOutput, find_output,
};
use crate::follow::OutputFollower;
use crate::graph::Node;
use crate::limiter::{LOOKAHEAD_FRAMES, Limiter};
use crate::xruns::XrunCounters;
use crate::{BLOCK_FRAMES, Block, SILENCE};

/// Writers waiting for the render thread.
const PENDING_WRITERS: usize = 2;
/// How long a device that opens waits for the engine to pick up the last change.
pub const ENGINE_LIMIT: Duration = Duration::from_millis(200);

#[derive(Debug, thiserror::Error)]
pub enum SinkError {
    #[error(transparent)]
    Device(#[from] DeviceError),
    #[error("the engine is not running")]
    EngineStopped,
    #[error("the engine has not picked up the last device change yet")]
    EngineBehind,
    #[error("the engine plays on as many devices as it can")]
    TooManyDevices,
}

/// The ring of the open device, and the clock that says when to feed it.
pub(crate) struct SinkWriter {
    writer: DeviceWriter,
    follower: OutputFollower,
    clock: Arc<ClockState>,
    /// The clock generation when the ring was installed: it belongs to the device that attaches
    /// after that.
    installed_generation: u64,
}

impl SinkWriter {
    /// A writer for the ring of the device that attaches next.
    pub(crate) fn new(
        writer: DeviceWriter,
        clock: &Arc<ClockState>,
        pace: &Arc<EnginePace>,
    ) -> Self {
        Self {
            writer,
            follower: OutputFollower::new(pace),
            clock: Arc::clone(clock),
            installed_generation: clock.generation(),
        }
    }

    /// Plays a block that is `late_frames` late already, if the device is ready for it. True when
    /// sound was thrown away.
    ///
    /// The clock device gets nothing while the timer stands in for it: that gets the engine ahead of
    /// it, and the blocks would only pile up as latency.
    fn push(&mut self, block: &Block, late_frames: usize) -> bool {
        let is_the_clock = self
            .clock
            .follows_device_attached_after(self.installed_generation);
        let is_follower = self.follower.resamples() || !self.clock.is_chosen();
        let is_there =
            self.clock.generation() > self.installed_generation && self.clock.device_alive();
        let dropped = if is_the_clock && !self.follower.resamples() {
            self.follower.pass(block, &mut self.writer, &self.clock)
        } else if is_follower && is_there {
            self.follower.push(block, &mut self.writer, &self.clock)
        } else {
            self.clock.set_following(false);
            return false;
        };
        self.clock.set_queued_frames(
            self.writer.queued_frames() + self.follower.held_frames() + late_frames,
        );
        self.clock.set_following(is_follower);
        dropped
    }
}

#[cfg(test)]
impl SinkWriter {
    /// A writer for the ring of the first device the clock attached, as if installed before it.
    fn for_first_device(writer: DeviceWriter, clock: &Arc<ClockState>) -> Self {
        Self {
            installed_generation: 0,
            ..Self::new(writer, clock, &Arc::default())
        }
    }
}

/// What the render thread counts for health. Readable from any thread.
#[derive(Default)]
pub(crate) struct SinkCounters {
    dropped_blocks: AtomicU64,
}

impl SinkCounters {
    pub(crate) fn dropped_blocks(&self) -> u64 {
        self.dropped_blocks.load(Ordering::Relaxed)
    }
}

/// The render thread's side. `push` never locks, allocates or waits.
pub(crate) struct SinkFeed {
    writers: Consumer<Option<Box<SinkWriter>>>,
    retired: RetireQueue,
    current: Option<Box<SinkWriter>>,
    counters: Arc<SinkCounters>,
    /// What the device plays of this block, kept here so `push` never allocates.
    mix: Block,
    clip_guard: ClipGuard,
}

/// The control side of the swap: sends writers.
pub(crate) struct SinkControl {
    /// What the graph knows the sink by.
    number: usize,
    writers: Producer<Option<Box<SinkWriter>>>,
    counters: Arc<SinkCounters>,
}

/// Keeps a device from clipping while what plays on it can be louder than full scale. Until the
/// first time that it can, the sound passes as it is, without the delay of a limiter. After that it
/// goes through the limiter until another device opens, since going back would be a jump of 2 ms.
struct ClipGuard {
    limiter: Limiter,
    is_limiting: bool,
    /// The last block that passed as it is.
    passed: Block,
    limited: Block,
}

impl ClipGuard {
    /// How long the sound takes to move over to the limiter. Short enough that it doesn't get louder
    /// than full scale meanwhile, as the gain takes 10 ms to go up.
    const HANDOVER_FRAMES: usize = BLOCK_FRAMES / 2;

    fn new() -> Self {
        Self {
            limiter: Limiter::new(),
            is_limiting: false,
            passed: SILENCE,
            limited: SILENCE,
        }
    }

    /// `can_clip` is for a block that has just started to be louder: see `Graph::mix_for`.
    fn guard(&mut self, block: &mut Block, can_clip: bool) {
        if self.is_limiting {
            self.limiter
                .process(slice::from_ref(block), &mut self.limited);
            *block = self.limited;
        } else if can_clip {
            self.is_limiting = true;
            // The limiter is behind by its lookahead, which is in the block before this one.
            self.limiter
                .process(slice::from_ref(&self.passed), &mut self.limited);
            self.limiter
                .process(slice::from_ref(block), &mut self.limited);
            for (channel, limited_channel) in block.iter_mut().zip(&self.limited) {
                let samples = channel.iter_mut().zip(limited_channel);
                for (frame, (sample, limited)) in samples.enumerate() {
                    let part = (frame as f32 / Self::HANDOVER_FRAMES as f32).min(1.0);
                    *sample = *sample * (1.0 - part) + limited * part;
                }
            }
        } else {
            self.passed = *block;
        }
    }

    fn late_frames(&self) -> usize {
        if self.is_limiting {
            LOOKAHEAD_FRAMES
        } else {
            0
        }
    }
}

/// The writers that are swapped out go into `retired`.
pub(crate) fn sink_link(number: usize, retired: RetireQueue) -> (SinkControl, SinkFeed) {
    let (writers_producer, writers_consumer) = RingBuffer::new(PENDING_WRITERS);
    let counters = Arc::new(SinkCounters::default());
    (
        SinkControl {
            number,
            writers: writers_producer,
            counters: Arc::clone(&counters),
        },
        SinkFeed {
            writers: writers_consumer,
            retired,
            current: None,
            counters,
            mix: SILENCE,
            clip_guard: ClipGuard::new(),
        },
    )
}

impl SinkFeed {
    /// Plays a block on the open device, if there is one and it attached after its ring was
    /// installed. So a block the engine still owed the device before never reaches the ring of the
    /// next one. A block the ring has no room for is dropped and counted. The clock gets the frames
    /// the ring holds, for the playhead. `mix` fills in the block, and says whether it can be louder
    /// than a device takes. It isn't called while no device is open.
    pub(crate) fn push(&mut self, mix: impl FnOnce(&mut Block) -> bool) {
        self.adopt_pending();
        if let Some(sink) = &mut self.current {
            let can_clip = mix(&mut self.mix);
            self.clip_guard.guard(&mut self.mix, can_clip);
            if sink.push(&self.mix, self.clip_guard.late_frames()) {
                self.counters.dropped_blocks.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    /// Takes the next pending writer, if any. Never frees memory: the old writer goes to the drop
    /// collector, and a pending one waits while the collector has no room.
    fn adopt_pending(&mut self) {
        if !self.retired.has_room() {
            return;
        }
        if let Ok(next) = self.writers.pop() {
            self.clip_guard = ClipGuard::new();
            if let Some(previous) = mem::replace(&mut self.current, next) {
                previous.clock.set_following(false);
                self.retired.retire(previous);
            }
        }
    }
}

#[cfg(test)]
impl SinkFeed {
    /// Plays a block that is never louder than a device takes.
    pub(crate) fn play(&mut self, block: &Block) {
        self.push(|mix| {
            *mix = *block;
            false
        });
    }
}

/// A feed that plays on the ring of a device that is the clock, for tests of what plays from
/// it. The ring starts empty.
#[cfg(test)]
pub(crate) fn feed_with_ring(clock: &Arc<ClockState>) -> (SinkControl, SinkFeed, Consumer<f32>) {
    let (mut control, mut feed) = sink_link(0, crate::collector::uncollected());
    let (writer, ring) = crate::device::device_ring(crate::device::RING_FRAMES, 0);
    control.send(Some(SinkWriter::for_first_device(writer, clock)));
    feed.adopt_pending();
    (control, feed, ring)
}

impl SinkControl {
    pub(crate) fn counters(&self) -> Arc<SinkCounters> {
        Arc::clone(&self.counters)
    }

    /// Checks that the render thread will take another writer: it is running, and has not left so
    /// many pending that the queue is full. `send` needs an `Ok`.
    fn ready(&self) -> Result<(), SinkError> {
        if self.writers.is_abandoned() {
            Err(SinkError::EngineStopped)
        } else if self.writers.is_full() {
            Err(SinkError::EngineBehind)
        } else {
            Ok(())
        }
    }

    /// Queues a writer for the render thread, or `None` to stop feeding.
    pub(crate) fn send(&mut self, writer: Option<SinkWriter>) {
        // Can't fail after `ready`: this is the only producer.
        let _ = self.writers.push(writer.map(Box::new));
    }
}

/// The sinks that an engine has left. There are as many as devices can play at a time.
#[derive(Clone)]
pub struct OutputSinks {
    pace: Arc<EnginePace>,
    xruns: XrunCounters,
    free: Arc<Mutex<Vec<SinkControl>>>,
}

impl OutputSinks {
    pub(crate) fn new(
        pace: Arc<EnginePace>,
        xruns: XrunCounters,
        controls: Vec<SinkControl>,
    ) -> Self {
        Self {
            pace,
            xruns,
            free: Arc::new(Mutex::new(controls)),
        }
    }

    /// A sink that plays on an output device. `backend` is the one the engine's
    /// clock came from: on the null backend the sink opens no device. `clock` is for this sink alone.
    /// The device paces the engine when that is the chosen clock, as the state is that the engine
    /// started with, and keeps up with it otherwise. Fails when all of them are in use. One that is
    /// dropped makes room for another.
    pub fn take(&self, backend: Backend, clock: Arc<ClockState>) -> Result<OutputSink, SinkError> {
        let mut free = self.lock();
        if free.is_empty() {
            return Err(SinkError::TooManyDevices);
        }
        // The engine may not have picked up yet that the others have stopped. When none is ready, the
        // first one says why once it opens a device.
        let ready = free.iter().position(|control| control.ready().is_ok());
        let control = free.swap_remove(ready.unwrap_or(0));
        Ok(OutputSink {
            device: DeviceOutput::new(backend, Arc::clone(&clock), self.xruns.clone()),
            clock,
            control: Some(control),
            sinks: self.clone(),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Vec<SinkControl>> {
        self.free.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A device that is built and plays silence, for `OutputSink::start`.
pub struct PreparedSink {
    output: PreparedOutput,
    writer: DeviceWriter,
}

impl PreparedSink {
    /// Set when the chosen host wasn't available and the device is on another one.
    pub fn host_fallback(&self) -> Option<HostFallback> {
        self.output.host_fallback()
    }
}

/// Builds streams for one `OutputSink`, also while that is locked and plays on.
pub struct SinkOpener(OutputOpener);

impl SinkOpener {
    /// Builds a stream on this device for `OutputSink::start`, with a buffer of `buffer_frames` or the
    /// nearest that the device can have. It waits on the audio host. The device that is open keeps
    /// playing. It can be the same one, when its host lets it be open twice.
    pub fn prepare(
        &self,
        found: &FoundOutput,
        buffer_frames: u32,
    ) -> Result<PreparedSink, DeviceError> {
        let (output, writer) = self.0.prepare(found, buffer_frames)?;
        Ok(PreparedSink { output, writer })
    }
}

/// Opens the output device that plays what the graph sends to the sink. The device keeps the engine
/// going when its clock is the chosen one, and follows the engine otherwise. On the null backend it
/// has no device to open. Dropping it closes the device.
pub struct OutputSink {
    device: DeviceOutput,
    clock: Arc<ClockState>,
    /// It goes back to the others when this is dropped, and is there until then.
    control: Option<SinkControl>,
    sinks: OutputSinks,
}

impl Drop for OutputSink {
    fn drop(&mut self) {
        self.close();
        self.sinks.lock().extend(self.control.take());
    }
}

impl OutputSink {
    fn control(&mut self) -> &mut SinkControl {
        self.control.as_mut().expect("it is there until the drop")
    }

    /// Plays on the device with this id, from `list_devices`, or on the default device of the chosen
    /// host for `None`, with a buffer of a block. On the null backend this always fails with
    /// `DeviceError::NullBackend`: nothing opens, and the engine stays on the timer. The device that was
    /// open is closed once the new one plays, and keeps playing when this fails. Returns the fallback
    /// when the chosen host wasn't available and the device is on another one.
    pub fn open(
        &mut self,
        host: AudioHost,
        device_id: Option<&str>,
    ) -> Result<Option<HostFallback>, SinkError> {
        // A sink whose engine stopped never asks the host.
        self.ready()?;
        let found = find_output(self.device.backend(), host, device_id)?;
        let prepared = self.prepare(&found, BLOCK_FRAMES as u32)?;
        let host_fallback = prepared.host_fallback();
        self.start(prepared);
        Ok(host_fallback)
    }

    /// Builds the stream on a device that `find_output` found, for `start`, with a buffer of
    /// `buffer_frames` or the nearest that the device can have. It waits on the audio host.
    /// The device that was open keeps playing, also when this fails. One that the system reported gone
    /// is closed first: a card that is back can't open while its dead stream holds it (ALSA's EBUSY).
    pub fn prepare(
        &mut self,
        found: &FoundOutput,
        buffer_frames: u32,
    ) -> Result<PreparedSink, SinkError> {
        self.wait_for_the_engine()?;
        if self.clock.is_gone() {
            self.device.close();
        }
        Ok(self.opener().prepare(found, buffer_frames)?)
    }

    /// For `prepare` without this sink, for `start` once the engine is `ready`.
    pub fn opener(&self) -> SinkOpener {
        SinkOpener(self.device.opener())
    }

    /// Plays on the prepared device. The one that was open before is closed.
    pub fn start(&mut self, prepared: PreparedSink) {
        // The engine gets the ring before the new device attaches: a ring only gets blocks for a
        // device that attached after it was installed.
        self.device.close();
        self.install(prepared.writer);
        self.device.start(prepared.output);
    }

    /// The sink can have been released just now. The engine picks that up at its next block.
    fn wait_for_the_engine(&self) -> Result<(), SinkError> {
        let deadline = Instant::now() + ENGINE_LIMIT;
        loop {
            match self.ready() {
                Err(SinkError::EngineBehind) if Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(1));
                }
                ready => return ready,
            }
        }
    }

    fn install(&mut self, writer: DeviceWriter) {
        let writer = SinkWriter::new(writer, &self.clock, &self.sinks.pace);
        self.control().send(Some(writer));
    }

    /// Whether the engine will play on another device, as `start` needs.
    pub fn ready(&self) -> Result<(), SinkError> {
        let control = self.control.as_ref().expect("it is there until the drop");
        control.ready()
    }

    /// Closes the device. The engine goes on with the timer when it was the clock.
    pub fn close(&mut self) {
        self.device.close();
        if self.ready().is_ok() {
            self.control().send(None);
        }
    }

    /// Stops the sound and makes room for another sink, both at once. Dropping what is left closes the
    /// device, which waits on the audio host. `None` when no device is open.
    pub fn release(mut self) -> Option<ClosingOutput> {
        self.stop()
    }

    /// Stops the sound at once, like `release`, for another device on this sink.
    pub fn stop(&mut self) -> Option<ClosingOutput> {
        self.device.release()
    }

    /// What `GraphBuilder::send` knows this sink by. The next sink can get the same number once this
    /// one is gone.
    pub fn number(&self) -> usize {
        let control = self.control.as_ref().expect("it is there until the drop");
        control.number
    }

    pub fn clock(&self) -> &Arc<ClockState> {
        &self.clock
    }

    /// The buffer size the host accepted, or `None` when it runs on the host default.
    pub fn buffer_frames(&self) -> Option<u32> {
        self.device.buffer_frames()
    }

    /// Whether the open device would get the same buffer again when it is asked for this one. Also
    /// when that is not the one it runs with, because it can't have it. True while none is open.
    pub fn has_buffer(&self, frames: u32) -> bool {
        self.device.has_buffer(frames)
    }

    /// Whether the device gets the same buffer for both of these, by what it offered when it opened
    /// last. It can be closed by now.
    pub fn gets_the_same_buffer(&self, one: u32, other: u32) -> bool {
        self.device.gets_the_same_buffer(one, other)
    }

    /// Whether the open device is the default one, on a system that moves its stream along when
    /// another device becomes the default.
    pub fn follows_default(&self) -> bool {
        self.device.follows_default()
    }

    /// The id of the open device, as `list_devices` has it.
    pub fn device_id(&self) -> Option<&str> {
        self.device.device_id()
    }

    /// The name of the open device, as `list_devices` has it.
    pub fn device_name(&self) -> Option<&str> {
        self.device.device_name()
    }

    /// For fault injection: the open device fails like one that was unplugged, and the engine
    /// moves to the timer. See `DeviceOutput::fail`.
    #[cfg(debug_assertions)]
    pub fn fail(&mut self, device_id: &str) -> Result<(), SinkError> {
        Ok(self.device.fail(device_id)?)
    }
}

#[cfg(all(test, debug_assertions))]
impl OutputSink {
    pub(crate) fn play_on(&mut self, device: cpal::Device) {
        let prepared = self.prepare(&device.into(), 256).unwrap();
        self.start(prepared);
    }
}

#[cfg(test)]
mod tests {
    use std::thread::JoinHandle;

    use super::*;
    use crate::CHANNELS;
    use crate::backend::Backend;
    use crate::block_ring::{BlockReader, block_ring};
    use crate::buses::Buses;
    #[cfg(debug_assertions)]
    use crate::clock::clock_devices;
    use crate::clock::{ClockSource, EngineClock};
    use crate::collector::{retire_queue, uncollected};
    use crate::device::{RING_FRAMES, device_ring};
    use crate::engine::{Clock, Engine, MAX_OUTPUT_SINKS};
    use crate::graph::{Graph, GraphBuilder, Node};
    use crate::levels::level_ring;
    use crate::limiter::CEILING;
    use crate::master::{MasterHandle, add_master_bus};
    use crate::parameter::ParameterHandle;
    use crate::player::PlayerHandle;
    #[cfg(debug_assertions)]
    use crate::realtime::checked;
    use crate::test_decks::{new_deck, ramp_frame, ramp_song};
    #[cfg(debug_assertions)]
    use crate::test_device::{self, silent_device};
    use crate::test_nodes::{CEILING_WITH_ROUNDING, Signal, filled, sine_sample};
    use streamline_media::DeckEvent;

    /// The silence a test device's ring starts with, as the real one's does.
    const PRIMED_FRAMES: usize = 4 * BLOCK_FRAMES;

    fn writer_for(clock: &Arc<ClockState>, primed_frames: usize) -> (SinkWriter, Consumer<f32>) {
        let (writer, ring) = device_ring(RING_FRAMES, primed_frames);
        (SinkWriter::for_first_device(writer, clock), ring)
    }

    /// A clock that has moved onto the device, with no render thread behind it.
    fn clock_on_device() -> (Arc<ClockState>, EngineClock) {
        let state = ClockState::new();
        let mut clock = EngineClock::new(Arc::clone(&state));
        state.attach();
        state.advance(BLOCK_FRAMES as u32);
        clock.wait();
        assert_eq!(state.source(), ClockSource::Device);
        (state, clock)
    }

    fn state_on_device() -> Arc<ClockState> {
        clock_on_device().0
    }

    fn take_all(ring: &mut Consumer<f32>) -> Vec<f32> {
        ring.read_chunk(ring.slots()).unwrap().into_iter().collect()
    }

    fn frames_of(value: f32) -> Vec<f32> {
        vec![value; BLOCK_FRAMES * CHANNELS]
    }

    #[test]
    fn a_block_reaches_the_ring_of_the_device_that_is_the_clock() {
        let state = state_on_device();
        let (mut control, mut feed) = sink_link(0, uncollected());
        let (writer, mut ring) = writer_for(&state, 0);
        control.send(Some(writer));

        feed.play(&filled(0.25));

        assert_eq!(take_all(&mut ring), frames_of(0.25));
    }

    #[test]
    fn blocks_keep_their_order() {
        let state = state_on_device();
        let (mut control, mut feed) = sink_link(0, uncollected());
        let (writer, mut ring) = writer_for(&state, 0);
        control.send(Some(writer));

        for value in [1.0, 2.0, 3.0] {
            feed.play(&filled(value));
        }

        let expected: Vec<f32> = [1.0, 2.0, 3.0].into_iter().flat_map(frames_of).collect();
        assert_eq!(take_all(&mut ring), expected);
    }

    #[test]
    fn nothing_is_played_while_the_clock_is_the_timer() {
        let state = ClockState::new();
        let (mut control, mut feed) = sink_link(0, uncollected());
        let (writer, mut ring) = writer_for(&state, 0);
        control.send(Some(writer));

        feed.play(&filled(0.25));

        assert!(take_all(&mut ring).is_empty());
        assert_eq!(state.queued_frames(), 0);
    }

    #[test]
    fn nothing_is_played_before_a_device_is_open() {
        let (control, mut feed) = sink_link(0, uncollected());

        feed.play(&filled(0.25));

        assert_eq!(control.counters().dropped_blocks(), 0);
    }

    #[test]
    fn a_ring_with_no_room_drops_the_block_and_counts_it() {
        let state = state_on_device();
        let (mut control, mut feed) = sink_link(0, uncollected());
        let (writer, mut ring) = writer_for(&state, 0);
        control.send(Some(writer));
        let capacity_blocks = ring.buffer().capacity() / (BLOCK_FRAMES * CHANNELS);

        for _ in 0..capacity_blocks {
            feed.play(&filled(0.5));
        }
        assert_eq!(control.counters().dropped_blocks(), 0);
        feed.play(&filled(0.75));
        feed.play(&filled(0.75));

        assert_eq!(control.counters().dropped_blocks(), 2);
        let heard = take_all(&mut ring);
        assert_eq!(heard.len(), capacity_blocks * BLOCK_FRAMES * CHANNELS);
        assert!(
            heard.iter().all(|sample| *sample == 0.5),
            "the newest block won"
        );
    }

    fn left_channel(ring: &mut Consumer<f32>) -> Vec<f32> {
        take_all(ring).iter().step_by(CHANNELS).copied().collect()
    }

    #[test]
    fn a_block_that_can_not_be_too_loud_passes_as_it_is() {
        let state = state_on_device();
        let (mut control, mut feed) = sink_link(0, uncollected());
        let (writer, mut ring) = writer_for(&state, 0);
        control.send(Some(writer));

        feed.play(&filled(1.5));

        assert_eq!(take_all(&mut ring), frames_of(1.5));
        assert_eq!(state.queued_frames(), BLOCK_FRAMES as u64);
    }

    #[test]
    fn a_sum_that_is_too_loud_is_limited_without_a_click_or_a_clipped_sample() {
        const BLOCKS: u64 = 40;
        let state = state_on_device();
        let (mut control, mut feed) = sink_link(0, uncollected());
        let (writer, mut ring) = writer_for(&state, 0);
        control.send(Some(writer));
        let gain = ParameterHandle::new(1.0);
        let mut builder = GraphBuilder::new();
        let sine = builder.add(Signal {
            // As loud as the master bus gets.
            samples: |frame| [CEILING * sine_sample(200.0, frame as u64); CHANNELS],
            frame: 0,
        });
        builder.send(sine, 0, &gain, true);
        let mut graph = builder.compile(sine).unwrap();
        let mut heard = Vec::new();

        for block in 0..BLOCKS {
            if block == 4 {
                gain.set(2.0);
            }
            graph.render();
            feed.push(|mix| graph.mix_for(0, mix));
            assert_eq!(
                state.queued_frames(),
                (BLOCK_FRAMES + if block < 4 { 0 } else { LOOKAHEAD_FRAMES }) as u64
            );
            heard.extend(left_channel(&mut ring));
        }

        let loudest = heard
            .iter()
            .fold(0.0, |loudest, sample| f32::max(loudest, sample.abs()));
        assert!(loudest < 1.0, "{loudest}");
        let settled = &heard[heard.len() / 2..];
        let loud = settled
            .iter()
            .fold(0.0, |loudest, sample| f32::max(loudest, sample.abs()));
        assert!(loud > 0.85 && loud <= CEILING_WITH_ROUNDING, "{loud}");
        // At its steepest a sine of 200 Hz takes a step of 0.026, and twice as loud one of 0.052.
        let widest_step = heard
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).abs())
            .fold(0.0, f32::max);
        assert!(widest_step < 0.06, "a step of {widest_step}");
    }

    #[test]
    fn the_limiter_is_off_again_for_the_next_device() {
        let state = state_on_device();
        let (mut control, mut feed) = sink_link(0, uncollected());
        let (writer, _ring) = writer_for(&state, 0);
        control.send(Some(writer));
        feed.push(|mix| {
            *mix = filled(0.5);
            true
        });
        for _ in 0..3 {
            feed.play(&filled(0.5));
        }
        let (writer, mut ring) = writer_for(&state, 0);
        control.send(Some(writer));
        feed.play(&filled(0.5));

        assert_eq!(take_all(&mut ring), frames_of(0.5));
    }

    #[test]
    fn the_queue_is_what_the_ring_held_after_the_last_block() {
        let state = state_on_device();
        let (mut control, mut feed) = sink_link(0, uncollected());
        let (writer, mut ring) = writer_for(&state, PRIMED_FRAMES);
        control.send(Some(writer));

        feed.play(&filled(0.5));
        assert_eq!(state.queued_frames(), (PRIMED_FRAMES + BLOCK_FRAMES) as u64);

        take_all(&mut ring);
        feed.play(&filled(0.5));
        assert_eq!(state.queued_frames(), BLOCK_FRAMES as u64);
    }

    #[test]
    fn the_queue_reads_zero_again_once_the_timer_takes_over() {
        let (state, mut clock) = clock_on_device();
        let (mut control, mut feed) = sink_link(0, uncollected());
        let (writer, _ring) = writer_for(&state, 0);
        control.send(Some(writer));
        feed.play(&filled(0.5));
        assert_eq!(state.queued_frames(), BLOCK_FRAMES as u64);

        state.lose();
        clock.wait();
        assert_eq!(state.source(), ClockSource::Timer);
        feed.play(&filled(0.5));

        assert_eq!(state.queued_frames(), 0);
    }

    #[test]
    fn a_new_writer_takes_over_and_the_old_one_is_retired() {
        let state = state_on_device();
        let (queue, mut retired) = retire_queue(&XrunCounters::default());
        let (mut control, mut feed) = sink_link(0, queue);
        let (first, mut first_ring) = writer_for(&state, 0);
        let (second, mut second_ring) = writer_for(&state, 0);
        control.send(Some(first));
        feed.play(&filled(1.0));

        control.send(Some(second));
        feed.play(&filled(2.0));

        assert_eq!(take_all(&mut first_ring), frames_of(1.0));
        assert_eq!(take_all(&mut second_ring), frames_of(2.0));
        assert!(!first_ring.is_abandoned(), "the render thread freed it");
        drop(retired.pop().unwrap());
        assert!(first_ring.is_abandoned());
    }

    #[test]
    fn a_block_owed_to_the_old_device_never_reaches_the_ring_of_the_new_one() {
        let state = ClockState::manual();
        let mut clock = EngineClock::new(Arc::clone(&state));
        let (mut control, mut feed) = sink_link(0, uncollected());
        let (first, _first_ring) = writer_for(&state, 0);
        control.send(Some(first));
        state.attach();
        state.advance(BLOCK_FRAMES as u32);
        assert_eq!(clock.wait(), 1);
        feed.play(&filled(1.0));
        // The device takes another block, and the engine sees it owes one...
        state.advance(BLOCK_FRAMES as u32);
        assert_eq!(clock.wait(), 1);

        // ...but before it pushes that block, the sink moves to another device, as `open` does.
        state.detach();
        let (second_writer, mut second_ring) = device_ring(RING_FRAMES, 0);
        control.send(Some(SinkWriter::new(
            second_writer,
            &state,
            &Arc::default(),
        )));
        state.attach();
        feed.play(&filled(2.0));

        assert!(take_all(&mut second_ring).is_empty());
    }

    #[test]
    fn closing_stops_the_feed() {
        let state = state_on_device();
        let (queue, mut retired) = retire_queue(&XrunCounters::default());
        let (mut control, mut feed) = sink_link(0, queue);
        let (writer, mut ring) = writer_for(&state, 0);
        control.send(Some(writer));
        feed.play(&filled(1.0));

        control.send(None);
        feed.play(&filled(2.0));

        assert_eq!(take_all(&mut ring), frames_of(1.0));
        drop(retired.pop().unwrap());
        assert!(ring.is_abandoned());
    }

    #[test]
    fn a_pending_writer_waits_while_the_collector_has_no_room() {
        let state = state_on_device();
        let (mut queue, mut retired) = retire_queue(&XrunCounters::default());
        while queue.has_room() {
            queue.retire(Box::new(()));
        }
        let (mut control, mut feed) = sink_link(0, queue);
        let (last, mut last_ring) = writer_for(&state, 0);
        control.send(Some(last));

        feed.play(&filled(0.5));
        assert!(
            take_all(&mut last_ring).is_empty(),
            "swapped in without room for the old one"
        );
        drop(retired.pop().unwrap());
        feed.play(&filled(0.5));

        assert_eq!(take_all(&mut last_ring), frames_of(0.5));
    }

    #[cfg(debug_assertions)]
    #[test]
    fn feeding_and_swapping_writers_do_not_allocate() {
        let xruns = XrunCounters::default();
        let state = state_on_device();
        let (mut control, mut feed) = sink_link(0, uncollected());
        let (first, _first_ring) = writer_for(&state, 0);
        let (second, _second_ring) = writer_for(&state, 0);

        for writer in [Some(first), Some(second), None] {
            control.send(writer);
            for can_clip in [true, false] {
                checked(&xruns, || {
                    feed.push(|mix| {
                        *mix = filled(0.5);
                        can_clip
                    });
                });
            }
        }

        assert_eq!(xruns.realtime_violations(), 0);
    }

    /// Counts frames: frame `n` of the output is `n + 1` on both channels, so a gap or a repeat
    /// in what the device heard shows.
    struct Count {
        frame: u64,
    }

    impl Node for Count {
        fn process(&mut self, _inputs: &[Block], output: &mut Block) {
            for index in 0..BLOCK_FRAMES {
                self.frame += 1;
                for channel in output.iter_mut() {
                    channel[index] = self.frame as f32;
                }
            }
        }
    }

    fn counting_engine(clock: impl Clock) -> (Engine, BlockReader) {
        let mut builder = GraphBuilder::new();
        let output_node = builder.add(Count { frame: 0 });
        builder.send(output_node, 0, &ParameterHandle::new(1.0), true);
        engine_for(builder.compile(output_node).unwrap(), clock)
    }

    fn engine_for(graph: Graph, clock: impl Clock) -> (Engine, BlockReader) {
        let (output, encoder_side) = block_ring(1024);
        let (levels, _meters_side) = level_ring(1);
        let engine = Engine::start(graph, clock, output, levels).unwrap();
        // The render thread asks for RT priority before its first block, which can take a while.
        wait_until(
            || engine.stats().blocks > 0,
            "the render thread never started",
        );
        (engine, encoder_side)
    }

    fn wait_until(reached: impl Fn() -> bool, what: &str) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !reached() {
            assert!(Instant::now() < deadline, "{what}");
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// A device that takes a block whenever its ring has one, so what it hears doesn't depend
    /// on how the scheduler treats the render thread. Gives back what it heard and the ring.
    /// Run it on a `ClockState::manual()`: on wall-clock time, a runner that leaves this thread
    /// waiting 100 ms makes the watchdog give up on the device, and the timer renders a block
    /// the device never hears.
    fn run_device(
        state: &Arc<ClockState>,
        mut ring: Consumer<f32>,
        blocks: usize,
    ) -> JoinHandle<(Vec<f32>, Consumer<f32>)> {
        let state = Arc::clone(state);
        thread::spawn(move || {
            let mut heard = Vec::new();
            for _ in 0..blocks {
                wait_until(
                    || ring.slots() >= BLOCK_FRAMES * CHANNELS,
                    "the engine stopped feeding the device",
                );
                let chunk = ring.read_chunk(BLOCK_FRAMES * CHANNELS).unwrap();
                heard.extend(chunk);
                state.advance(BLOCK_FRAMES as u32);
            }
            (heard, ring)
        })
    }

    /// Like `run_device`, for a device that is new: attaches the clock first. Call `install`
    /// before it, as `OutputSink::open` hands the engine the ring before the clock attaches.
    fn start_device(
        state: &Arc<ClockState>,
        ring: Consumer<f32>,
        blocks: usize,
    ) -> JoinHandle<(Vec<f32>, Consumer<f32>)> {
        state.attach();
        run_device(state, ring, blocks)
    }

    /// Checks interleaved frames count up by one with the same value on both channels. Returns
    /// the first and the last.
    fn assert_ramp(samples: &[f32]) -> (f32, f32) {
        let frames = samples.as_chunks::<2>().0;
        for pair in frames.windows(2) {
            assert_eq!(pair[0][0], pair[0][1]);
            assert_eq!(pair[1][0], pair[0][0] + 1.0, "a gap or a repeat");
        }
        (frames[0][0], frames[frames.len() - 1][0])
    }

    /// Splits what a device heard into the silence its ring started with and the counted frames
    /// after it, and checks those follow each other with no gap. Returns the first and last.
    fn counted_frames(heard: &[f32]) -> (f32, f32) {
        let (silence, counted) = heard.split_at(PRIMED_FRAMES * CHANNELS);
        assert!(silence.iter().all(|sample| *sample == 0.0));
        assert_ramp(counted)
    }

    #[test]
    fn the_engines_out_reaches_the_device_whole_and_in_order() {
        let state = ClockState::manual();
        let (engine, _encoder_side) = counting_engine(EngineClock::new(Arc::clone(&state)));
        let mut sink = engine
            .output_sinks()
            .take(Backend::Device, Arc::clone(&state))
            .unwrap();
        let (writer, ring) = device_ring(RING_FRAMES, PRIMED_FRAMES);
        sink.install(writer);
        let device = start_device(&state, ring, 60);

        let (heard, _ring) = device.join().unwrap();

        assert_eq!(state.source(), ClockSource::Device);
        assert_eq!(heard.len(), 60 * BLOCK_FRAMES * CHANNELS);
        counted_frames(&heard);
        assert_eq!(engine.stats().sink_dropped_blocks, 0);
    }

    /// The left channel counts frames, quietly enough for the limiter. The right one is a microphone
    /// that only goes to the stream.
    #[test]
    fn a_device_plays_the_monitor_and_is_at_the_same_frame_as_the_encoders() {
        const STEP: f32 = 1.0 / 1_048_576.0;
        let mut builder = GraphBuilder::new();
        let buses = Buses::new(MasterHandle::default()).add_to(&mut builder);
        let song = builder.add(Signal {
            samples: |frame| [frame as f32 * STEP, 0.0],
            frame: 1,
        });
        let microphone = builder.add(Signal {
            samples: |_| [0.0, 0.25],
            frame: 0,
        });
        builder.connect(song, buses.master.input);
        builder.connect(song, buses.monitor.input);
        builder.connect(microphone, buses.master.input);
        builder.send(buses.monitor.output, 0, &ParameterHandle::new(1.0), true);
        let state = ClockState::manual();
        let (engine, mut encoder_side) = engine_for(
            builder.compile(buses.master.output).unwrap(),
            EngineClock::new(Arc::clone(&state)),
        );
        let mut sink = engine
            .output_sinks()
            .take(Backend::Device, Arc::clone(&state))
            .unwrap();
        let (writer, ring) = device_ring(RING_FRAMES, PRIMED_FRAMES);
        sink.install(writer);

        let (heard, mut ring) = start_device(&state, ring, 60).join().unwrap();

        // The engine replaces every block that the device took, and then waits for the next.
        wait_until(
            || ring.slots() >= PRIMED_FRAMES * CHANNELS,
            "the engine did not answer the device",
        );
        let on_the_device = [heard, take_all(&mut ring)].concat();
        let on_the_device = on_the_device[PRIMED_FRAMES * CHANNELS..].as_chunks::<2>().0;
        let streamed: Vec<Block> = std::iter::from_fn(|| encoder_side.pop()).collect();
        let streamed: Vec<[f32; 2]> = streamed
            .iter()
            .flat_map(|[left, right]| left.iter().zip(right).map(|(left, right)| [*left, *right]))
            .collect();
        let streamed = &streamed[streamed.len() - on_the_device.len()..];
        assert_eq!(on_the_device.len(), 60 * BLOCK_FRAMES);
        for (heard, streamed) in on_the_device.iter().zip(streamed) {
            assert_eq!(heard[0], streamed[0]);
            assert_eq!((heard[1], streamed[1]), (0.0, 0.25));
        }
        let first_frame = on_the_device[0][0];
        assert_eq!(
            on_the_device.last().unwrap()[0],
            first_frame + (60 * BLOCK_FRAMES - 1) as f32 * STEP
        );
    }

    #[test]
    fn another_device_takes_over_the_sink_and_the_clock() {
        let state = ClockState::manual();
        let (engine, _encoder_side) = counting_engine(EngineClock::new(Arc::clone(&state)));
        let mut sink = engine
            .output_sinks()
            .take(Backend::Device, Arc::clone(&state))
            .unwrap();
        let (first_writer, first_ring) = device_ring(RING_FRAMES, PRIMED_FRAMES);
        sink.install(first_writer);
        let first_device = start_device(&state, first_ring, 40);
        let (_, last_heard_on_first) = counted_frames(&first_device.join().unwrap().0);

        // As `open` does: the first device closes, then the second gets its ring and attaches.
        state.detach();
        let (second_writer, second_ring) = device_ring(RING_FRAMES, PRIMED_FRAMES);
        sink.install(second_writer);
        let second_device = start_device(&state, second_ring, 40);
        let (first_heard_on_second, _) = counted_frames(&second_device.join().unwrap().0);

        assert_eq!(state.source(), ClockSource::Device);
        assert!(
            first_heard_on_second > last_heard_on_first,
            "the song went back"
        );
        assert_eq!(engine.stats().sink_dropped_blocks, 0);
    }

    /// What a device does with its callback: takes a block off the ring, and the clock moves on.
    fn device_takes_a_block(state: &ClockState, ring: &mut Consumer<f32>) -> Vec<f32> {
        let block = ring
            .read_chunk(BLOCK_FRAMES * CHANNELS)
            .unwrap()
            .into_iter()
            .collect();
        state.advance(BLOCK_FRAMES as u32);
        block
    }

    #[test]
    fn the_playhead_is_the_song_the_device_has_played_while_the_sink_feeds_it() {
        let directory = tempfile::tempdir().unwrap();
        let (deck, deck_output) = new_deck();
        let player = PlayerHandle::new(deck_output);
        let mut builder = GraphBuilder::new();
        let bus = add_master_bus(&mut builder, &MasterHandle::default());
        let node = builder.add(player.node());
        builder.connect(node, bus.input);
        builder.send(bus.output, 0, &ParameterHandle::new(1.0), true);
        let state = ClockState::manual();
        let playhead = player.playhead(Arc::clone(&state));
        let (engine, _encoder_side) = engine_for(
            builder.compile(bus.output).unwrap(),
            EngineClock::new(Arc::clone(&state)),
        );
        deck.load(ramp_song(directory.path(), 14_000));
        wait_until(
            || matches!(deck.events().try_recv(), Ok(DeckEvent::Loaded { .. })),
            "the deck never loaded",
        );
        let mut sink = engine
            .output_sinks()
            .take(Backend::Device, Arc::clone(&state))
            .unwrap();
        let (writer, mut ring) = device_ring(RING_FRAMES, PRIMED_FRAMES);
        sink.install(writer);
        state.attach();

        // The device takes a block and the engine renders one to replace it, so before each take
        // the ring holds what the engine keeps ahead of the device, as of the last block pushed.
        let mut heard = 0;
        for step in 0..40 {
            if step > 0 {
                wait_until(
                    || ring.slots() >= PRIMED_FRAMES * CHANNELS,
                    "the engine did not answer the device",
                );
            }
            // The device is the clock by now, so the song starts on the device.
            if step == 8 {
                assert_eq!(state.source(), ClockSource::Device);
                player.play();
            }
            let reading = playhead.reading();
            assert_eq!(reading.frames, heard, "step {step}, {reading:?}");
            let block = device_takes_a_block(&state, &mut ring);
            let last_left_sample = block[block.len() - CHANNELS];
            heard = if last_left_sample == 0.0 {
                0
            } else {
                ramp_frame(last_left_sample) + 1
            };
        }

        assert!(heard > 20 * BLOCK_FRAMES as u64, "{heard}");
        assert_eq!(engine.stats().sink_dropped_blocks, 0);
    }

    #[test]
    fn the_null_backend_never_feeds_a_device() {
        let state = ClockState::new();
        let (engine, _encoder_side) = counting_engine(Backend::Null.clock(Arc::clone(&state)));
        let mut sink = engine
            .output_sinks()
            .take(Backend::Null, Arc::clone(&state))
            .unwrap();
        let (writer, mut ring) = device_ring(RING_FRAMES, 0);
        sink.install(writer);
        state.attach();

        state.advance(2 * BLOCK_FRAMES as u32);
        let blocks = engine.stats().blocks;
        wait_until(
            || engine.stats().blocks >= blocks + 10,
            "the engine stalled",
        );

        assert_eq!(state.source(), ClockSource::Timer);
        assert!(take_all(&mut ring).is_empty());
        assert_eq!(state.queued_frames(), 0);
    }

    #[test]
    fn the_null_backend_opens_no_device_and_the_engine_stays_on_the_timer() {
        let state = ClockState::new();
        let (engine, _encoder_side) = counting_engine(Backend::Null.clock(Arc::clone(&state)));
        let mut sink = engine
            .output_sinks()
            .take(Backend::Null, Arc::clone(&state))
            .unwrap();

        // `None` would open the default device on a machine with sound.
        let error = sink.open(AudioHost::Auto, None).unwrap_err();
        let blocks = engine.stats().blocks;
        wait_until(
            || engine.stats().blocks >= blocks + 10,
            "the engine stalled",
        );

        assert!(matches!(error, SinkError::Device(DeviceError::NullBackend)));
        assert_eq!(state.source(), ClockSource::Timer);
        assert!(!state.is_lost());
        assert_eq!(sink.buffer_frames(), None);
        sink.close();
    }

    #[test]
    fn the_stats_handle_counts_the_blocks_a_ring_with_no_room_dropped() {
        let state = ClockState::manual();
        let (engine, _encoder_side) = counting_engine(EngineClock::new(Arc::clone(&state)));
        let handle = engine.stats_handle();
        let mut sink = engine
            .output_sinks()
            .take(Backend::Device, Arc::clone(&state))
            .unwrap();
        let (writer, ring) = device_ring(RING_FRAMES, PRIMED_FRAMES);
        let free_blocks =
            (ring.buffer().capacity() / (BLOCK_FRAMES * CHANNELS)) - PRIMED_FRAMES / BLOCK_FRAMES;
        sink.install(writer);
        state.attach();

        // A device that takes frames from the clock and nothing from its ring.
        for _ in 0..free_blocks + 5 {
            state.advance(BLOCK_FRAMES as u32);
        }

        wait_until(
            || handle.snapshot().sink_dropped_blocks == 5,
            "the dropped blocks were not counted",
        );
    }

    #[test]
    fn a_device_that_stalls_and_calls_back_again_is_fed_again() {
        let state = ClockState::manual();
        let (engine, _encoder_side) = counting_engine(EngineClock::new(Arc::clone(&state)));
        let mut sink = engine
            .output_sinks()
            .take(Backend::Device, Arc::clone(&state))
            .unwrap();
        let (writer, ring) = device_ring(RING_FRAMES, PRIMED_FRAMES);
        sink.install(writer);
        let (heard, ring) = start_device(&state, ring, 20).join().unwrap();
        let (_, last_heard_before) = counted_frames(&heard);
        // A stall before the engine replaced every block the device took would leave a gap.
        wait_until(
            || ring.slots() >= PRIMED_FRAMES * CHANNELS,
            "the engine never caught up with the device",
        );
        // The device calls back no more, for longer than the watchdog's 100 ms: the timer is the
        // clock.
        state.tick(Duration::from_secs(1));
        wait_until(
            || state.is_lost() && state.source() == ClockSource::Timer,
            "the stall went unnoticed",
        );

        // It calls back again, with the same ring.
        let (heard, _ring) = run_device(&state, ring, 30).join().unwrap();

        assert!(!state.is_lost());
        assert_eq!(state.source(), ClockSource::Device);
        // First the blocks that were waiting in the ring, then what the engine renders now.
        let (waiting, fed_again) = heard.split_at(PRIMED_FRAMES * CHANNELS);
        let (first_waiting, last_waiting) = assert_ramp(waiting);
        let (first_fed_again, _) = assert_ramp(fed_again);
        assert_eq!(first_waiting, last_heard_before + 1.0);
        assert!(first_fed_again > last_waiting, "the song went back");
        assert_eq!(fed_again.len(), 26 * BLOCK_FRAMES * CHANNELS);
        assert_eq!(engine.stats().sink_dropped_blocks, 0);
    }

    #[test]
    fn a_queue_the_engine_has_not_emptied_is_not_a_stopped_engine() {
        let state = ClockState::new();
        let (mut control, feed) = sink_link(0, uncollected());
        for _ in 0..PENDING_WRITERS {
            control.send(Some(writer_for(&state, 0).0));
        }

        assert!(matches!(control.ready(), Err(SinkError::EngineBehind)));

        drop(feed);
        assert!(matches!(control.ready(), Err(SinkError::EngineStopped)));
    }

    #[test]
    fn there_are_as_many_sinks_as_devices_can_play_and_a_dropped_one_can_be_taken_again() {
        let state = ClockState::new();
        let (engine, _encoder_side) = counting_engine(Backend::Null.clock(Arc::clone(&state)));

        let sinks = engine.output_sinks();
        let take = || sinks.take(Backend::Null, Arc::clone(&state));
        let mut taken: Vec<_> = (0..MAX_OUTPUT_SINKS).map(|_| take().unwrap()).collect();
        assert!(matches!(take(), Err(SinkError::TooManyDevices)));

        let mut numbers: Vec<usize> = taken.iter().map(OutputSink::number).collect();
        numbers.sort();
        assert!(numbers.into_iter().eq(0..MAX_OUTPUT_SINKS));

        let dropped = taken.pop().unwrap();
        let number = dropped.number();
        drop(dropped);

        assert_eq!(take().unwrap().number(), number);
    }

    /// The stream of a device ends when its sink goes, and the render thread lets go of its ring.
    #[test]
    #[cfg(debug_assertions)]
    fn a_sink_that_is_dropped_closes_its_device_and_nothing_else() {
        let state = ClockState::new();
        let (engine, mut encoder_side) = counting_engine(Backend::Device.clock(Arc::clone(&state)));
        let open = |name, clock: Arc<ClockState>| {
            let mut sink = engine.output_sinks().take(Backend::Device, clock).unwrap();
            sink.play_on(silent_device(name));
            sink
        };
        let first = open("goes", Arc::clone(&state));
        let other = open("stays", ClockState::new());
        wait_until(|| state.source() == ClockSource::Device, "the clock");

        drop(first);
        wait_until(|| state.source() == ClockSource::Timer, "the timer");
        let taken = other.clock().frames_consumed();
        wait_until(
            || other.clock().frames_consumed() > taken + 10 * BLOCK_FRAMES as u64,
            "the other device",
        );

        assert!(!other.clock().is_lost());
        assert!(encoder_side.pop().is_some());
        assert_eq!(other.device_id(), Some("custom:stays"));
        // It can open again at once, for another output.
        drop(open("goes", ClockState::new()));
    }

    #[test]
    #[cfg(debug_assertions)]
    fn a_released_sink_stops_at_once_and_its_device_closes_when_the_host_answers() {
        const NAME: &str = "hangs while it closes";
        let state = ClockState::new();
        let (engine, _encoder_side) = counting_engine(Backend::Device.clock(Arc::clone(&state)));
        let sinks = engine.output_sinks();
        let mut taken: Vec<_> = (0..MAX_OUTPUT_SINKS)
            .map(|_| sinks.take(Backend::Device, ClockState::new()).unwrap())
            .collect();
        let mut sink = taken.pop().unwrap();
        let clock = Arc::clone(sink.clock());
        let can_be_the_clock = || {
            let devices = clock_devices();
            devices.iter().any(|open| Arc::ptr_eq(&open.clock, &clock))
        };
        sink.play_on(silent_device(NAME));
        wait_until(|| clock.frames_consumed() > 0, "a callback");
        assert!(can_be_the_clock());
        test_device::hang(NAME, true);

        let closing = sink.release().unwrap();

        assert!(!can_be_the_clock());
        let mut next = sinks.take(Backend::Device, ClockState::new()).unwrap();
        next.play_on(silent_device("the next one"));
        let again = next.prepare(&silent_device(NAME).into(), 256).err();
        assert!(matches!(
            again,
            Some(SinkError::Device(DeviceError::AlreadyOpen(_)))
        ));
        test_device::hang(NAME, false);
        drop(closing);
        next.play_on(silent_device(NAME));
    }

    #[test]
    fn an_id_that_is_not_a_device_id_fails_and_leaves_the_clock_alone() {
        let state = ClockState::new();
        let (engine, _encoder_side) = counting_engine(EngineClock::new(Arc::clone(&state)));
        let mut sink = engine
            .output_sinks()
            .take(Backend::Device, Arc::clone(&state))
            .unwrap();

        let error = sink
            .open(AudioHost::Auto, Some("not a device id"))
            .unwrap_err();

        assert!(matches!(
            error,
            SinkError::Device(DeviceError::InvalidId(_))
        ));
        assert_eq!(state.source(), ClockSource::Timer);
        assert!(!state.is_lost());
    }

    #[test]
    fn a_sink_whose_engine_stopped_does_not_open_a_device() {
        let state = ClockState::new();
        let (engine, _encoder_side) = counting_engine(Backend::Null.clock(Arc::clone(&state)));
        let mut sink = engine
            .output_sinks()
            .take(Backend::Null, Arc::clone(&state))
            .unwrap();
        drop(engine);

        // Without the guard this would be `NullBackend`, and never a device.
        let error = sink.open(AudioHost::Auto, None).unwrap_err();

        assert!(matches!(error, SinkError::EngineStopped));
    }
}
