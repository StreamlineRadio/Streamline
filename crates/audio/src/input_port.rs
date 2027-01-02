//! An input device in the graph: a port that opens a device, and a node that gives what it records as
//! 48 kHz stereo, in step with the engine (see `follow`).
//!
//! The port stays as long as its place in the routing, with a device or without. While nothing is
//! open, or the device is gone, the node gives silence and `InputPort::is_missing` says so.
//!
//! Opening and closing a device can wait for ever on a sound server that hangs. `Inputs::open` and
//! dropping what `InputPort::stop` returns are the parts that do. They need no port, so whoever owns
//! that doesn't have to lock it meanwhile. Each device has a clock of its own, so one that opens too
//! late, when the port has another device, changes nothing there.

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

/// The followers that the render thread can be done with before `InputPort::start` looks again.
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

/// Makes the ports of an engine, and opens the devices for them.
#[derive(Clone)]
pub struct Inputs {
    pace: Arc<EnginePace>,
    xruns: XrunCounters,
}

/// A device that records, for `InputPort::start`. Dropping it closes the device.
pub struct OpenedInput {
    device: DeviceInput,
    follower: Box<InputFollower>,
}

impl Inputs {
    pub(crate) fn new(pace: Arc<EnginePace>, xruns: XrunCounters) -> Self {
        Self { pace, xruns }
    }

    /// A port without a device.
    pub fn port(&self) -> InputPort {
        InputPort::new(self.xruns.clone())
    }

    /// Opens the device with about this buffer (see `DeviceInput::open`). It is heard once a port
    /// starts it.
    pub fn open(&self, found: FoundInput, buffer_frames: u32) -> Result<OpenedInput, DeviceError> {
        let clock = ClockState::new();
        let (device, reader) =
            DeviceInput::open(found, buffer_frames, Arc::clone(&clock), &self.xruns)?;
        Ok(OpenedInput {
            device,
            follower: Box::new(InputFollower::new(&self.pace, &clock, reader)),
        })
    }
}

/// The control side of an input. Dropping it closes the device.
pub struct InputPort {
    shared: Arc<Shared>,
    done: Consumer<Box<InputFollower>>,
    xruns: XrunCounters,
    device: Option<DeviceInput>,
}

impl InputPort {
    fn new(xruns: XrunCounters) -> Self {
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
            xruns,
            device: None,
        };
        port.set_channels(InputChannels::mono(0));
        port
    }

    /// What gives the sound in the graph.
    pub fn source(&self) -> InputSource {
        InputSource {
            shared: Arc::clone(&self.shared),
            xruns: self.xruns.clone(),
        }
    }

    /// Records from this device from now on, once the sound of the one before it has faded out. That
    /// one closes, if `stop` didn't take it.
    pub fn start(&mut self, opened: OpenedInput) {
        drop(self.stop());
        while self.done.pop().is_ok() {}
        self.shared.next.store(Some(opened.follower));
        self.device = Some(opened.device);
    }

    /// Stops the device at once, without waiting for the audio host. Dropping what it returns closes
    /// it.
    pub fn stop(&mut self) -> Option<DeviceInput> {
        self.device.take().inspect(DeviceInput::stop)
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

    /// Which channels of the device are heard. The first one on both sides, until this is called.
    pub fn set_channels(&self, channels: InputChannels) {
        let packed = u32::from(channels.left) << u16::BITS | u32::from(channels.right);
        self.shared.channels.store(packed, Ordering::Relaxed);
    }
}

/// Makes the nodes of an input. A clone is the same input.
#[derive(Clone)]
pub struct InputSource {
    shared: Arc<Shared>,
    xruns: XrunCounters,
}

impl InputSource {
    /// The node that gives the sound, for the graph being built. Put it in one graph at a time.
    pub fn node(&self) -> InputNode {
        InputNode {
            shared: Arc::clone(&self.shared),
            xruns: self.xruns.clone(),
        }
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
        let current = render_side.current.as_ref();
        if current.is_none_or(|follower| follower.is_silent())
            && !render_side.done.is_full()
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
    use crate::BLOCK_FRAMES;
    use crate::block_ring::{BlockReader, block_ring};
    use crate::clock::{ClockChoice, ClockSource, EngineClock, now_nanos};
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
        inputs: Inputs,
        port: InputPort,
    }

    impl Studio {
        fn new() -> Self {
            let clock = EngineClock::new(ClockState::new());
            let choice = clock.choice();
            let (writer, output) = block_ring(8);
            let (levels, _) = level_ring(1);
            let silence = crate::test_nodes::constant_graph(0.0);
            let engine = Engine::start(silence, clock, writer, levels).unwrap();
            let inputs = engine.inputs();
            let mut studio = Self {
                engine,
                choice,
                output,
                port: inputs.port(),
                inputs,
            };
            studio.send_graph();
            studio
        }

        fn send_graph(&mut self) {
            let mut builder = GraphBuilder::new();
            let node = builder.add(self.port.source().node());
            self.engine.send_graph(builder.compile(node).unwrap());
        }

        fn open(&mut self, device: cpal::Device) {
            drop(self.port.stop());
            let opened = self.inputs.open(device.into(), 256).unwrap();
            self.choice.choose(opened.device.clock());
            self.port.start(opened);
        }

        fn clock(&self) -> &Arc<ClockState> {
            self.port.device().unwrap().clock()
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
        studio.clock().lose();
        assert!(studio.port.is_missing());
        assert!(studio.port.device().is_some());
        studio.wait_for(0.0, 0.0);

        studio.open(microphone("missing", 1, 44_100));
        assert!(!studio.port.is_missing());
        studio.wait_for(FIRST, FIRST);

        drop(studio.port.stop());
        assert!(studio.port.is_missing());
        assert!(studio.port.device().is_none());
        studio.wait_for(0.0, 0.0);
    }

    /// The render thread is the test itself, so that it hears every block.
    #[test]
    fn another_device_comes_in_after_the_last_one_has_faded_out() {
        let pace = Arc::<EnginePace>::default();
        let inputs = Inputs::new(Arc::clone(&pace), XrunCounters::default());
        let mut port = inputs.port();
        let mut node = port.source().node();
        let mut heard = Vec::new();
        let mut render_until = |is_there: bool| {
            for _ in 0..2_000 {
                pace.set(now_nanos() as i64, BLOCK_FRAMES as u64);
                let mut block = SILENCE;
                node.process(&[], &mut block);
                heard.extend(block[0]);
                if block[0].iter().all(|sample| (*sample > 0.06) == is_there) {
                    return;
                }
                thread::sleep(Duration::from_millis(2));
            }
            panic!("never {is_there}");
        };
        for name in ["first in turn", "second in turn", "third in turn"] {
            let stopped = port.stop();
            port.start(
                inputs
                    .open(microphone(name, 1, 48_000).into(), 256)
                    .unwrap(),
            );
            drop(stopped);
            render_until(false);
            render_until(true);
        }

        let steps = heard.windows(2).map(|pair| (pair[1] - pair[0]).abs());
        let largest = steps.fold(0.0, f32::max);
        assert!(largest < FIRST / 10.0, "a jump of {largest}");
    }

    #[test]
    fn the_engine_follows_an_input_that_is_the_clock_also_after_it_opened_again() {
        let mut studio = Studio::new();

        for _ in 0..3 {
            studio.open(microphone("clock", 1, 48_000));
            let clock = Arc::clone(studio.clock());
            let deadline = Instant::now() + Duration::from_secs(5);
            while clock.source() != ClockSource::Device {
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
