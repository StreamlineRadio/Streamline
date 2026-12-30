//! An input device in the graph: a port that opens a device, and a node that gives what it records as
//! 48 kHz stereo, in step with the engine (see `follow`).
//!
//! The port stays as long as its place in the routing, with a device or without. While nothing is
//! open, or the device is gone, the node gives silence and `InputPort::is_missing` says so. The device
//! can be the engine's clock like any other: that is what `InputPort::clock` is for.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use crossbeam_utils::atomic::AtomicCell;
use rtrb::{Consumer, Producer, RingBuffer};

use crate::clock::{ClockState, EnginePace};
use crate::device::DeviceError;
pub use crate::follow::InputChannels;
use crate::follow::{InputFollower, InputTrouble};
use crate::graph::Node;
use crate::input::{DeviceInput, FoundInput};
use crate::xruns::XrunCounters;
use crate::{Block, SILENCE};

/// The followers that the render thread can be done with before `InputPort::open` looks again.
const DONE_CAPACITY: usize = 2;

/// What the port and its nodes share. The render thread never locks or frees anything here.
struct Shared {
    /// The device that was opened last, until the render thread takes it.
    next: AtomicCell<Option<Box<InputFollower>>>,
    /// The node takes this for the length of a block and puts it back, which hands it to the node of
    /// the next graph.
    render_side: AtomicCell<Option<Box<RenderSide>>>,
    /// `InputChannels`, with the left one in the upper half.
    channels: AtomicU32,
}

struct RenderSide {
    current: Option<Box<InputFollower>>,
    /// Back to the port, which frees them.
    done: Producer<Box<InputFollower>>,
}

/// The control side of an input. Dropping it closes the device.
pub struct InputPort {
    shared: Arc<Shared>,
    done: Consumer<Box<InputFollower>>,
    clock: Arc<ClockState>,
    pace: Arc<EnginePace>,
    xruns: XrunCounters,
    device: Option<DeviceInput>,
}

impl InputPort {
    pub(crate) fn new(pace: Arc<EnginePace>, xruns: XrunCounters) -> Self {
        let (done, port_done) = RingBuffer::new(DONE_CAPACITY);
        let render_side = RenderSide {
            current: None,
            done,
        };
        let port = Self {
            shared: Arc::new(Shared {
                next: AtomicCell::new(None),
                render_side: AtomicCell::new(Some(Box::new(render_side))),
                channels: AtomicU32::new(0),
            }),
            done: port_done,
            clock: ClockState::new(),
            pace,
            xruns,
            device: None,
        };
        port.set_channels(InputChannels::mono(0));
        port
    }

    /// The node that gives the sound, for the graph being built. Put it in one graph at a time.
    pub fn node(&self) -> InputNode {
        InputNode {
            shared: Arc::clone(&self.shared),
            xruns: self.xruns.clone(),
        }
    }

    /// Records from this device from now on. The one that was open is closed first, so when this
    /// fails there is none.
    pub fn open(&mut self, found: FoundInput) -> Result<(), DeviceError> {
        self.close();
        let (device, reader) = DeviceInput::open(found, Arc::clone(&self.clock), &self.xruns)?;
        let follower = InputFollower::new(&self.pace, &self.clock, reader);
        while self.done.pop().is_ok() {}
        self.shared.next.store(Some(Box::new(follower)));
        self.device = Some(device);
        Ok(())
    }

    pub fn close(&mut self) {
        self.device = None;
    }

    /// The device that was opened, also when it is gone since.
    pub fn device(&self) -> Option<&DeviceInput> {
        self.device.as_ref()
    }

    /// Whether the port gives silence because it has no device that records. One that only stalled is
    /// there again once it calls back, and one that was unplugged has to be opened again.
    pub fn is_missing(&self) -> bool {
        self.device.as_ref().is_none_or(DeviceInput::is_lost)
    }

    /// The clock of the device, for `ClockChoice::choose`. It is the same one for every device that
    /// this port opens.
    pub fn clock(&self) -> &Arc<ClockState> {
        &self.clock
    }

    /// Which channels of the device are heard. The first one on both sides, until this is called.
    pub fn set_channels(&self, channels: InputChannels) {
        let packed = u32::from(channels.left) << u16::BITS | u32::from(channels.right);
        self.shared.channels.store(packed, Ordering::Relaxed);
    }
}

/// The render side of an input, as a source in the graph.
pub struct InputNode {
    shared: Arc<Shared>,
    xruns: XrunCounters,
}

impl Node for InputNode {
    fn process(&mut self, _inputs: &[Block], output: &mut Block) {
        *output = SILENCE;
        let Some(mut render_side) = self.shared.render_side.take() else {
            return;
        };
        if !render_side.done.is_full()
            && let Some(next) = self.shared.next.take()
            && let Some(previous) = render_side.current.replace(next)
        {
            // There is room: this is the only producer.
            let _ = render_side.done.push(previous);
        }
        if let Some(follower) = &mut render_side.current {
            let packed = self.shared.channels.load(Ordering::Relaxed);
            let channels = InputChannels {
                left: (packed >> u16::BITS) as u16,
                right: packed as u16,
            };
            match follower.fill(channels, output) {
                Some(InputTrouble::RanDry) => self.xruns.record_device_underrun(),
                Some(InputTrouble::TooFull) => self.xruns.record_device_overrun(),
                None => {}
            }
        }
        self.shared.render_side.store(Some(render_side));
    }
}

#[cfg(all(test, debug_assertions))]
mod tests {
    use std::thread;
    use std::time::{Duration, Instant};

    use super::*;
    use crate::block_ring::{BlockReader, block_ring};
    use crate::clock::{ClockChoice, EngineClock};
    use crate::engine::Engine;
    use crate::graph::GraphBuilder;
    use crate::levels::level_ring;
    use crate::test_device::{microphone, microphone_sample};
    use crate::test_nodes::filled;

    const FIRST: f32 = 1.0 / 16.0;
    const SECOND: f32 = 2.0 / 16.0;

    /// An engine that plays an input, with the input as its clock: the test microphones are faster
    /// than real time.
    struct Studio {
        engine: Engine,
        choice: ClockChoice,
        output: BlockReader,
        port: InputPort,
    }

    impl Studio {
        fn new() -> Self {
            let clock = EngineClock::new(ClockState::new());
            let mut choice = clock.choice();
            let (writer, output) = block_ring(8);
            let (levels, _) = level_ring(1);
            let silence = crate::test_nodes::constant_graph(0.0);
            let engine = Engine::start(silence, clock, writer, levels).unwrap();
            let port = engine.input();
            choice.choose(port.clock());
            let mut studio = Self {
                engine,
                choice,
                output,
                port,
            };
            studio.send_graph();
            studio
        }

        fn send_graph(&mut self) {
            let mut builder = GraphBuilder::new();
            let node = builder.add(self.port.node());
            self.engine.send_graph(builder.compile(node).unwrap());
        }

        fn open(&mut self, device: cpal::Device) {
            self.port.open(device.into()).unwrap();
        }

        /// Until a whole block is this on the left and on the right.
        #[track_caller]
        fn wait_for(&mut self, left: f32, right: f32) {
            let wanted = [filled(left)[0], filled(right)[1]];
            let is_close = |block: &Block| {
                let samples = block.as_flattened().iter().zip(wanted.as_flattened());
                samples.into_iter().all(|(a, b)| (a - b).abs() < 1e-4)
            };
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                match self.output.pop() {
                    Some(block) if is_close(&block) => return,
                    Some(_) => {}
                    None => thread::sleep(Duration::from_millis(1)),
                }
                assert!(Instant::now() < deadline, "never {left} and {right}");
            }
        }
    }

    #[test]
    fn the_channels_that_were_picked_are_heard_on_the_left_and_on_the_right() {
        assert_eq!([0, 1].map(microphone_sample), [FIRST, SECOND]);
        let mut studio = Studio::new();
        studio.open(microphone("picked", 2, 48_000));

        studio.wait_for(FIRST, FIRST);
        studio
            .port
            .set_channels(InputChannels { left: 1, right: 0 });
        studio.wait_for(SECOND, FIRST);
        studio.port.set_channels(InputChannels::mono(1));
        studio.wait_for(SECOND, SECOND);
        // The device has two.
        studio
            .port
            .set_channels(InputChannels { left: 0, right: 2 });
        studio.wait_for(FIRST, 0.0);
    }

    #[test]
    fn an_input_without_a_device_is_silent_and_says_so() {
        let mut studio = Studio::new();
        assert!(studio.port.is_missing());
        studio.wait_for(0.0, 0.0);

        studio.open(microphone("missing", 1, 44_100));
        assert!(!studio.port.is_missing());
        assert_eq!(studio.port.device().unwrap().device_name(), "missing");
        studio.wait_for(FIRST, FIRST);

        // As the error callback does when it is unplugged.
        studio.port.clock().lose();
        assert!(studio.port.is_missing());
        assert!(studio.port.device().is_some());
        studio.wait_for(0.0, 0.0);

        studio.open(microphone("missing", 1, 44_100));
        assert!(!studio.port.is_missing());
        studio.wait_for(FIRST, FIRST);

        studio.port.close();
        assert!(studio.port.is_missing());
        assert!(studio.port.device().is_none());
        studio.wait_for(0.0, 0.0);
    }

    #[test]
    fn the_engine_follows_an_input_that_is_the_clock_also_after_it_opened_again() {
        let mut studio = Studio::new();
        assert!(Arc::ptr_eq(studio.choice.chosen(), studio.port.clock()));

        let clock = Arc::clone(studio.port.clock());

        for _ in 0..3 {
            let last_device = clock.generation();
            studio.open(microphone("clock", 1, 48_000));
            let deadline = Instant::now() + Duration::from_secs(5);
            while !clock.follows_device_attached_after(last_device) {
                assert!(Instant::now() < deadline, "it never follows the input");
                thread::sleep(Duration::from_millis(1));
            }
            // These blocks can be of the device that was open before.
            while studio.output.pop().is_some() {}
            studio.wait_for(FIRST, FIRST);
        }
    }

    #[test]
    fn a_new_graph_goes_on_with_the_input_of_the_old_one() {
        let mut studio = Studio::new();
        studio.open(microphone("handed over", 1, 48_000));
        studio.wait_for(FIRST, FIRST);
        let underruns = studio.engine.stats().device_underruns;

        for _ in 0..10 {
            studio.send_graph();
            let blocks = studio.engine.stats().blocks;
            while studio.engine.stats().blocks < blocks + 2 {
                thread::sleep(Duration::from_millis(1));
            }
        }

        studio.wait_for(FIRST, FIRST);
        assert_eq!(studio.engine.stats().device_underruns, underruns);
        assert_eq!(studio.engine.stats().device_overruns, 0);
    }
}
