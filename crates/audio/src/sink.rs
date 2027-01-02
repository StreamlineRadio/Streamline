//! The output sinks: each plays the engine's out on an output device. The render thread pushes every
//! block it delivers into the ring of the open device, at the sink's own volume, and the device
//! callback copies it out (see `device`). The device that is the engine's clock gets the blocks as
//! they are, and only while the engine follows it. The others go through a resampler that keeps them
//! in step (see `follow`). `Engine::output_sink` hands out the control side.

use std::mem;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rtrb::{Consumer, Producer, RingBuffer};
use streamline_core::settings::AudioHost;

use crate::backend::Backend;
use crate::clock::{ClockState, EnginePace};
use crate::collector::RetireQueue;
use crate::device::{
    DeviceError, DeviceOutput, DeviceWriter, FoundOutput, HostFallback, find_output,
};
use crate::follow::OutputFollower;
use crate::parameter::{Parameter, ParameterHandle, parameter};
use crate::xruns::XrunCounters;
use crate::{Block, SILENCE};

/// Writers waiting for the render thread.
const PENDING_WRITERS: usize = 2;

#[derive(Debug, thiserror::Error)]
pub enum SinkError {
    #[error(transparent)]
    Device(#[from] DeviceError),
    #[error("the engine is not running")]
    EngineStopped,
    #[error("the engine has not picked up the last device change yet")]
    EngineBehind,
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

    /// Plays a block, if the device is ready for it. True when sound was thrown away.
    ///
    /// The clock device gets nothing while the timer stands in for it: that gets the engine ahead of
    /// it, and the blocks would only pile up as latency.
    fn push(&mut self, block: &Block) -> bool {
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
        self.clock
            .set_queued_frames(self.writer.queued_frames() + self.follower.held_frames());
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
    volume: Parameter,
    /// The block at the sink's volume, kept here so `push` never allocates.
    scaled: Block,
}

/// The control side of the swap: sends writers.
pub(crate) struct SinkControl {
    writers: Producer<Option<Box<SinkWriter>>>,
    counters: Arc<SinkCounters>,
    volume: OutputVolume,
}

/// The volume of what the device plays, as linear gain from 0.0 to 1.0. Setting it never waits for
/// a device that opens, and the device gets it within 10 ms. A clone sets the same volume. The
/// encoders don't get it.
#[derive(Clone)]
pub struct OutputVolume {
    played: ParameterHandle,
    /// Held for no longer than it takes to set `played`. The render thread never locks it.
    chosen: Arc<Mutex<ChosenVolume>>,
}

struct ChosenVolume {
    volume: f32,
    is_silenced: bool,
}

impl OutputVolume {
    fn new(played: ParameterHandle) -> Self {
        let chosen = ChosenVolume {
            volume: played.target(),
            is_silenced: false,
        };
        OutputVolume {
            played,
            chosen: Arc::new(Mutex::new(chosen)),
        }
    }

    /// Anything outside 0.0 to 1.0 is clamped.
    pub fn set(&self, volume: f32) {
        if !volume.is_nan() {
            let mut chosen = self.lock();
            chosen.volume = volume.clamp(0.0, 1.0);
            self.play(&chosen);
        }
    }

    /// The volume set last, also while it is silenced.
    pub fn get(&self) -> f32 {
        self.lock().volume
    }

    /// Silences the device and nothing else. After that it plays at the volume set last.
    pub fn silence(&self, is_silenced: bool) {
        let mut chosen = self.lock();
        chosen.is_silenced = is_silenced;
        self.play(&chosen);
    }

    pub fn is_silenced(&self) -> bool {
        self.lock().is_silenced
    }

    fn play(&self, chosen: &ChosenVolume) {
        self.played.set(if chosen.is_silenced {
            0.0
        } else {
            chosen.volume
        });
    }

    fn lock(&self) -> MutexGuard<'_, ChosenVolume> {
        self.chosen.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The writers that are swapped out go into `retired`.
pub(crate) fn sink_link(retired: RetireQueue) -> (SinkControl, SinkFeed) {
    let (writers_producer, writers_consumer) = RingBuffer::new(PENDING_WRITERS);
    let counters = Arc::new(SinkCounters::default());
    let (volume_handle, volume) = parameter(1.0);
    (
        SinkControl {
            writers: writers_producer,
            counters: Arc::clone(&counters),
            volume: OutputVolume::new(volume_handle),
        },
        SinkFeed {
            writers: writers_consumer,
            retired,
            current: None,
            counters,
            volume,
            scaled: SILENCE,
        },
    )
}

impl SinkFeed {
    /// Plays a block on the open device, if there is one and it attached after its ring was
    /// installed. So a block the engine still owed the device before never reaches the ring of the
    /// next one. A block the ring has no room for is dropped and counted. The clock gets the frames
    /// the ring holds, for the playhead. The device gets the block at the sink's volume; the encoders
    /// never see it.
    pub(crate) fn push(&mut self, block: &Block) {
        self.adopt_pending();
        let gains = self.volume.next_block();
        if let Some(sink) = &mut self.current {
            for (scaled_channel, channel) in self.scaled.iter_mut().zip(block) {
                for ((scaled, sample), gain) in scaled_channel.iter_mut().zip(channel).zip(&gains) {
                    *scaled = sample * gain;
                }
            }
            if sink.push(&self.scaled) {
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
        if let Ok(next) = self.writers.pop()
            && let Some(previous) = mem::replace(&mut self.current, next)
        {
            previous.clock.set_following(false);
            self.retired.retire(previous);
        }
    }
}

/// A feed that plays on the ring of a device that is the clock, for tests of what plays from
/// it. The ring starts empty.
#[cfg(test)]
pub(crate) fn feed_with_ring(clock: &Arc<ClockState>) -> (SinkControl, SinkFeed, Consumer<f32>) {
    let (mut control, mut feed) = sink_link(crate::collector::uncollected());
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

/// A local output. Opens the output device that plays the engine's out. The device keeps the engine
/// going when its clock is the chosen one, and follows the engine otherwise. On the null backend it
/// has no device to open.
pub struct OutputSink {
    device: DeviceOutput,
    clock: Arc<ClockState>,
    pace: Arc<EnginePace>,
    /// The engine has it too, and gives it to another sink once this one is gone.
    control: Arc<Mutex<SinkControl>>,
}

impl OutputSink {
    pub(crate) fn new(
        backend: Backend,
        clock: Arc<ClockState>,
        pace: Arc<EnginePace>,
        xruns: XrunCounters,
        control: Arc<Mutex<SinkControl>>,
    ) -> Self {
        let sink = Self {
            device: DeviceOutput::new(backend, Arc::clone(&clock), xruns),
            clock,
            pace,
            control,
        };
        // Not that of the sink that had the control before.
        sink.volume().set(1.0);
        sink.volume().silence(false);
        sink
    }

    fn control(&self) -> MutexGuard<'_, SinkControl> {
        self.control.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Plays the engine's out on the device with this id, from `list_devices`, or on the
    /// default device of the chosen host for `None`. On the null backend this always fails with
    /// `DeviceError::NullBackend`: nothing opens, and the engine stays on the timer. See
    /// `open_found`.
    pub fn open(
        &mut self,
        host: AudioHost,
        device_id: Option<&str>,
    ) -> Result<Option<HostFallback>, SinkError> {
        // A sink whose engine stopped never asks the host.
        self.control().ready()?;
        self.open_found(find_output(self.device.backend(), host, device_id)?)
    }

    /// Plays the engine's out on a device that `find_output` found. Returns the fallback when the
    /// chosen host wasn't available and the device is on another one. The device that was open
    /// before is closed once the new one plays, and the clock moves to the new one. When this
    /// fails, the device that was open keeps playing. A device the system reported gone is
    /// closed first: a card that is back can't open while its dead stream holds it (ALSA's
    /// EBUSY).
    pub fn open_found(&mut self, found: FoundOutput) -> Result<Option<HostFallback>, SinkError> {
        self.control().ready()?;
        if self.clock.is_gone() {
            self.device.close();
        }
        let (prepared, writer) = self.device.prepare(found)?;
        let host_fallback = prepared.host_fallback();
        // The engine gets the ring before the new device attaches: a ring only gets blocks for a
        // device that attached after it was installed.
        self.device.close();
        self.install(writer);
        self.device.start(prepared);
        Ok(host_fallback)
    }

    fn install(&mut self, writer: DeviceWriter) {
        let writer = SinkWriter::new(writer, &self.clock, &self.pace);
        self.control().send(Some(writer));
    }

    /// Closes the device. The engine goes on with the timer as its clock.
    pub fn close(&mut self) {
        self.device.close();
        let mut control = self.control();
        if control.ready().is_ok() {
            control.send(None);
        }
    }

    /// The volume of what the device plays, which every device the sink opens gets.
    pub fn volume(&self) -> OutputVolume {
        self.control().volume.clone()
    }

    /// The buffer size the host accepted, or `None` when it runs on the host default.
    pub fn buffer_frames(&self) -> Option<u32> {
        self.device.buffer_frames()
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

#[cfg(test)]
mod tests {
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    use super::*;
    use crate::backend::Backend;
    use crate::block_ring::{BlockReader, block_ring};
    use crate::clock::{ClockSource, EngineClock};
    use crate::collector::{retire_queue, uncollected};
    use crate::device::{RING_FRAMES, device_ring};
    use crate::engine::{Clock, Engine, MAX_OUTPUT_SINKS};
    use crate::graph::{Graph, GraphBuilder, Node};
    use crate::levels::level_ring;
    use crate::master::{MasterHandle, add_master_bus};
    use crate::player::PlayerHandle;
    #[cfg(debug_assertions)]
    use crate::realtime::checked;
    use crate::test_decks::{new_deck, ramp_frame, ramp_song};
    use crate::test_nodes::filled;
    use crate::{BLOCK_FRAMES, CHANNELS, SAMPLE_RATE};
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
        let (mut control, mut feed) = sink_link(uncollected());
        let (writer, mut ring) = writer_for(&state, 0);
        control.send(Some(writer));

        feed.push(&filled(0.25));

        assert_eq!(take_all(&mut ring), frames_of(0.25));
    }

    #[test]
    fn blocks_keep_their_order() {
        let state = state_on_device();
        let (mut control, mut feed) = sink_link(uncollected());
        let (writer, mut ring) = writer_for(&state, 0);
        control.send(Some(writer));

        for value in [1.0, 2.0, 3.0] {
            feed.push(&filled(value));
        }

        let expected: Vec<f32> = [1.0, 2.0, 3.0].into_iter().flat_map(frames_of).collect();
        assert_eq!(take_all(&mut ring), expected);
    }

    #[test]
    fn nothing_is_played_while_the_clock_is_the_timer() {
        let state = ClockState::new();
        let (mut control, mut feed) = sink_link(uncollected());
        let (writer, mut ring) = writer_for(&state, 0);
        control.send(Some(writer));

        feed.push(&filled(0.25));

        assert!(take_all(&mut ring).is_empty());
        assert_eq!(state.queued_frames(), 0);
    }

    #[test]
    fn nothing_is_played_before_a_device_is_open() {
        let (control, mut feed) = sink_link(uncollected());

        feed.push(&filled(0.25));

        assert_eq!(control.counters().dropped_blocks(), 0);
    }

    #[test]
    fn a_ring_with_no_room_drops_the_block_and_counts_it() {
        let state = state_on_device();
        let (mut control, mut feed) = sink_link(uncollected());
        let (writer, mut ring) = writer_for(&state, 0);
        control.send(Some(writer));
        let capacity_blocks = ring.buffer().capacity() / (BLOCK_FRAMES * CHANNELS);

        for _ in 0..capacity_blocks {
            feed.push(&filled(0.5));
        }
        assert_eq!(control.counters().dropped_blocks(), 0);
        feed.push(&filled(0.75));
        feed.push(&filled(0.75));

        assert_eq!(control.counters().dropped_blocks(), 2);
        let heard = take_all(&mut ring);
        assert_eq!(heard.len(), capacity_blocks * BLOCK_FRAMES * CHANNELS);
        assert!(
            heard.iter().all(|sample| *sample == 0.5),
            "the newest block won"
        );
    }

    #[test]
    fn the_volume_ramps_over_10_ms_and_then_scales_every_block_the_device_gets() {
        let state = state_on_device();
        let (mut control, mut feed) = sink_link(uncollected());
        let (writer, mut ring) = writer_for(&state, 0);
        control.send(Some(writer));

        control.volume.set(0.5);
        for _ in 0..3 {
            feed.push(&filled(1.0));
        }

        let heard = take_all(&mut ring);
        let left: Vec<f32> = heard.iter().step_by(CHANNELS).copied().collect();
        assert!(left[0] < 1.0 && left[0] > 0.99, "{}", left[0]);
        assert!(left.windows(2).all(|pair| pair[1] <= pair[0]), "a jump");
        let ramp_frames = SAMPLE_RATE as usize / 100;
        assert!(left[ramp_frames - 1..].iter().all(|sample| *sample == 0.5));
        assert!(
            heard
                .as_chunks::<2>()
                .0
                .iter()
                .all(|frame| frame[0] == frame[1])
        );
    }

    #[test]
    fn a_volume_outside_0_to_1_is_clamped() {
        let state = state_on_device();
        let (mut control, mut feed) = sink_link(uncollected());
        let (writer, mut ring) = writer_for(&state, 0);
        control.send(Some(writer));

        control.volume.set(3.0);
        feed.push(&filled(0.5));
        feed.push(&filled(0.5));
        control.volume.set(-1.0);
        for _ in 0..3 {
            feed.push(&filled(0.5));
        }

        let heard = take_all(&mut ring);
        assert!(heard.iter().all(|sample| *sample <= 0.5));
        assert_eq!(heard[heard.len() - 1], 0.0);
    }

    #[test]
    fn a_silenced_device_plays_nothing_and_keeps_the_volume_for_later() {
        let state = state_on_device();
        let (mut control, mut feed) = sink_link(uncollected());
        let (writer, mut ring) = writer_for(&state, 0);
        control.send(Some(writer));
        let mut last_sample = || {
            for _ in 0..3 {
                feed.push(&filled(1.0));
            }
            *take_all(&mut ring).last().unwrap()
        };

        control.volume.silence(true);
        assert_eq!(last_sample(), 0.0);
        control.volume.set(0.5);
        assert_eq!(last_sample(), 0.0);
        assert_eq!(control.volume.get(), 0.5);
        control.volume.silence(false);
        assert_eq!(last_sample(), 0.5);
    }

    #[test]
    fn the_queue_is_what_the_ring_held_after_the_last_block() {
        let state = state_on_device();
        let (mut control, mut feed) = sink_link(uncollected());
        let (writer, mut ring) = writer_for(&state, PRIMED_FRAMES);
        control.send(Some(writer));

        feed.push(&filled(0.5));
        assert_eq!(state.queued_frames(), (PRIMED_FRAMES + BLOCK_FRAMES) as u64);

        take_all(&mut ring);
        feed.push(&filled(0.5));
        assert_eq!(state.queued_frames(), BLOCK_FRAMES as u64);
    }

    #[test]
    fn the_queue_reads_zero_again_once_the_timer_takes_over() {
        let (state, mut clock) = clock_on_device();
        let (mut control, mut feed) = sink_link(uncollected());
        let (writer, _ring) = writer_for(&state, 0);
        control.send(Some(writer));
        feed.push(&filled(0.5));
        assert_eq!(state.queued_frames(), BLOCK_FRAMES as u64);

        state.lose();
        clock.wait();
        assert_eq!(state.source(), ClockSource::Timer);
        feed.push(&filled(0.5));

        assert_eq!(state.queued_frames(), 0);
    }

    #[test]
    fn a_new_writer_takes_over_and_the_old_one_is_retired() {
        let state = state_on_device();
        let (queue, mut retired) = retire_queue(&XrunCounters::default());
        let (mut control, mut feed) = sink_link(queue);
        let (first, mut first_ring) = writer_for(&state, 0);
        let (second, mut second_ring) = writer_for(&state, 0);
        control.send(Some(first));
        feed.push(&filled(1.0));

        control.send(Some(second));
        feed.push(&filled(2.0));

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
        let (mut control, mut feed) = sink_link(uncollected());
        let (first, _first_ring) = writer_for(&state, 0);
        control.send(Some(first));
        state.attach();
        state.advance(BLOCK_FRAMES as u32);
        assert_eq!(clock.wait(), 1);
        feed.push(&filled(1.0));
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
        feed.push(&filled(2.0));

        assert!(take_all(&mut second_ring).is_empty());
    }

    #[test]
    fn closing_stops_the_feed() {
        let state = state_on_device();
        let (queue, mut retired) = retire_queue(&XrunCounters::default());
        let (mut control, mut feed) = sink_link(queue);
        let (writer, mut ring) = writer_for(&state, 0);
        control.send(Some(writer));
        feed.push(&filled(1.0));

        control.send(None);
        feed.push(&filled(2.0));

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
        let (mut control, mut feed) = sink_link(queue);
        let (last, mut last_ring) = writer_for(&state, 0);
        control.send(Some(last));

        feed.push(&filled(0.5));
        assert!(
            take_all(&mut last_ring).is_empty(),
            "swapped in without room for the old one"
        );
        drop(retired.pop().unwrap());
        feed.push(&filled(0.5));

        assert_eq!(take_all(&mut last_ring), frames_of(0.5));
    }

    #[cfg(debug_assertions)]
    #[test]
    fn feeding_and_swapping_writers_do_not_allocate() {
        let xruns = XrunCounters::default();
        let state = state_on_device();
        let (mut control, mut feed) = sink_link(uncollected());
        let (first, _first_ring) = writer_for(&state, 0);
        let (second, _second_ring) = writer_for(&state, 0);

        for writer in [Some(first), Some(second), None] {
            control.send(writer);
            checked(&xruns, || feed.push(&filled(0.5)));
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
        let (mut engine, _encoder_side) = counting_engine(EngineClock::new(Arc::clone(&state)));
        let mut sink = engine
            .output_sink(Backend::Device, Arc::clone(&state))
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

    #[test]
    fn another_device_takes_over_the_sink_and_the_clock() {
        let state = ClockState::manual();
        let (mut engine, _encoder_side) = counting_engine(EngineClock::new(Arc::clone(&state)));
        let mut sink = engine
            .output_sink(Backend::Device, Arc::clone(&state))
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
        let state = ClockState::manual();
        let playhead = player.playhead(Arc::clone(&state));
        let (mut engine, _encoder_side) = engine_for(
            builder.compile(bus.output).unwrap(),
            EngineClock::new(Arc::clone(&state)),
        );
        deck.load(ramp_song(directory.path(), 14_000));
        wait_until(
            || matches!(deck.events().try_recv(), Ok(DeckEvent::Loaded { .. })),
            "the deck never loaded",
        );
        let mut sink = engine
            .output_sink(Backend::Device, Arc::clone(&state))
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
        let (mut engine, _encoder_side) = counting_engine(Backend::Null.clock(Arc::clone(&state)));
        let mut sink = engine
            .output_sink(Backend::Null, Arc::clone(&state))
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
        let (mut engine, _encoder_side) = counting_engine(Backend::Null.clock(Arc::clone(&state)));
        let mut sink = engine
            .output_sink(Backend::Null, Arc::clone(&state))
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
        let (mut engine, _encoder_side) = counting_engine(EngineClock::new(Arc::clone(&state)));
        let handle = engine.stats_handle();
        let mut sink = engine
            .output_sink(Backend::Device, Arc::clone(&state))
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
        let (mut engine, _encoder_side) = counting_engine(EngineClock::new(Arc::clone(&state)));
        let mut sink = engine
            .output_sink(Backend::Device, Arc::clone(&state))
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
        let (mut control, feed) = sink_link(uncollected());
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
        let (mut engine, _encoder_side) = counting_engine(Backend::Null.clock(Arc::clone(&state)));

        let mut take = || engine.output_sink(Backend::Null, Arc::clone(&state));
        let mut sinks: Vec<_> = (0..MAX_OUTPUT_SINKS).map(|_| take().unwrap()).collect();
        assert!(take().is_none());

        let dropped = sinks.pop().unwrap();
        dropped.volume().set(0.5);
        dropped.volume().silence(true);
        drop(dropped);
        let volume = take().unwrap().volume();
        assert_eq!((volume.get(), volume.is_silenced()), (1.0, false));
    }

    #[test]
    fn an_id_that_is_not_a_device_id_fails_and_leaves_the_clock_alone() {
        let state = ClockState::new();
        let (mut engine, _encoder_side) = counting_engine(EngineClock::new(Arc::clone(&state)));
        let mut sink = engine
            .output_sink(Backend::Device, Arc::clone(&state))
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
        let (mut engine, _encoder_side) = counting_engine(Backend::Null.clock(Arc::clone(&state)));
        let mut sink = engine
            .output_sink(Backend::Null, Arc::clone(&state))
            .unwrap();
        drop(engine);

        // Without the guard this would be `NullBackend`, and never a device.
        let error = sink.open(AudioHost::Auto, None).unwrap_err();

        assert!(matches!(error, SinkError::EngineStopped));
    }
}
