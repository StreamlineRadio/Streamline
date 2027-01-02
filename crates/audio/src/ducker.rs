//! The Ducker node: turns the sound down while it hears something on its sidechain, such as the
//! music while someone talks.

use std::array;
use std::sync::Arc;
use std::time::Duration;

use crossbeam_utils::atomic::AtomicCell;
use streamline_core::node_ranges::{self, clamp};

use crate::graph::Node;
use crate::live_key::LiveKey;
use crate::parameter::{Parameter, ParameterHandle};
use crate::scheduler::DueEvent;
use crate::{BLOCK_FRAMES, Block, SAMPLE_RATE, SILENCE};

/// The inputs of the node. The sound goes to the first one with `GraphBuilder::connect`, and what
/// it listens to goes to the other one with `GraphBuilder::connect_sidechain`.
pub const INPUT: usize = 0;
pub const SIDECHAIN: usize = 1;

/// The control side of a Ducker. Setting it never locks. It outlives the graphs: a graph built
/// later takes its own `Ducker` from it, which goes on where the one before it stopped. A value
/// outside its range is clamped, and a NaN is ignored.
pub struct DuckerHandle {
    /// The gain at the depth.
    depth: ParameterHandle,
    shared: Arc<Shared>,
}

/// What the control side and the nodes share. Nothing here locks.
struct Shared {
    /// The amplitude from which on a sample counts as heard.
    threshold: AtomicCell<f32>,
    /// How much of the way to the depth, or back, it goes per frame.
    attack_step: AtomicCell<f64>,
    release_step: AtomicCell<f64>,
    hold_frames: AtomicCell<u32>,
    /// The node takes it for the length of a block and puts it back, which hands it from one
    /// graph's node to the next on a swap: the render thread never runs two graphs at once.
    duck: AtomicCell<Option<Box<Duck>>>,
    gain_reduction_db: LiveKey<f32>,
}

impl Default for DuckerHandle {
    fn default() -> Self {
        Self {
            depth: ParameterHandle::new(amplitude_of(-12.0)),
            shared: Arc::new(Shared {
                threshold: AtomicCell::new(amplitude_of(-40.0)),
                attack_step: AtomicCell::new(step_of(Duration::from_millis(10))),
                release_step: AtomicCell::new(step_of(Duration::from_millis(500))),
                hold_frames: AtomicCell::new(frames_in(Duration::from_millis(300))),
                duck: AtomicCell::new(Some(Box::default())),
                gain_reduction_db: LiveKey::new(0.0),
            }),
        }
    }
}

impl DuckerHandle {
    /// From which peak on it hears the sidechain, from -70 to 0 dBFS. A new Ducker has -40.
    pub fn set_threshold_db(&self, threshold_db: f32) {
        if !threshold_db.is_nan() {
            let threshold = amplitude_of(clamp(threshold_db, &node_ranges::DUCKER_THRESHOLD_DB));
            self.shared.threshold.store(threshold);
        }
    }

    /// The gain while it hears the sidechain, from -60 to 0 dB. A new Ducker has -12. A change
    /// ramps over 10 ms.
    pub fn set_depth_db(&self, depth_db: f32) {
        self.depth
            .set(amplitude_of(clamp(depth_db, &node_ranges::DUCKER_DEPTH_DB)));
    }

    /// How long the gain takes to get to the depth, from 5 ms to 1 s. A new Ducker has 10 ms.
    pub fn set_attack(&self, attack: Duration) {
        let attack = clamp(attack, &node_ranges::DUCKER_ATTACK);
        self.shared.attack_step.store(step_of(attack));
    }

    /// How long the sound stays down after the last sample over the threshold, from 50 ms to 5 s.
    /// A new Ducker has 300 ms. With less than 50 ms, the gain would go up and down between the
    /// peaks of a tone of 20 Hz.
    pub fn set_hold(&self, hold: Duration) {
        let hold = clamp(hold, &node_ranges::DUCKER_HOLD);
        self.shared.hold_frames.store(frames_in(hold));
    }

    /// How long the gain takes to come back from the depth, from 50 ms to 10 s. A new Ducker has
    /// 500 ms.
    pub fn set_release(&self, release: Duration) {
        let release = clamp(release, &node_ranges::DUCKER_RELEASE);
        self.shared.release_step.store(step_of(release));
    }

    /// The gain in decibels in the last frame of the last block: 0 while the Ducker does nothing,
    /// and down to the depth.
    pub fn gain_reduction_db(&self) -> LiveKey<f32> {
        self.shared.gain_reduction_db.clone()
    }

    /// A node for the graph being built. Put it in one graph at a time, once.
    pub fn node(&self) -> Ducker {
        Ducker {
            depth: self.depth.attach(),
            shared: Arc::clone(&self.shared),
        }
    }
}

fn amplitude_of(level_db: f32) -> f32 {
    10.0_f32.powf(level_db / 20.0)
}

fn frames_in(duration: Duration) -> u32 {
    (duration.as_secs_f64() * f64::from(SAMPLE_RATE)).round() as u32
}

fn step_of(duration: Duration) -> f64 {
    1.0 / f64::from(frames_in(duration))
}

/// What the node remembers from block to block.
#[derive(Default)]
struct Duck {
    /// How far the gain is on its way to the depth, from 0.0 to 1.0.
    share: f64,
    hold_left: u32,
    /// The engine frame of the next block, when the node stays in the graph. After blocks without
    /// it, the node starts over.
    next_block: u64,
}

struct Settings {
    attack_step: f64,
    release_step: f64,
    hold_frames: u32,
}

impl Duck {
    /// How much of the depth the next frame gets.
    fn next_share(&mut self, is_heard: bool, settings: &Settings) -> f32 {
        let is_down = is_heard || self.hold_left > 0;
        self.hold_left = if is_heard {
            settings.hold_frames
        } else {
            self.hold_left.saturating_sub(1)
        };
        self.share = if is_down {
            (self.share + settings.attack_step).min(1.0)
        } else {
            (self.share - settings.release_step).max(0.0)
        };
        self.share as f32
    }
}

/// The render side of a Ducker. Both channels get the same gain, so the stereo image holds.
pub struct Ducker {
    depth: Parameter,
    shared: Arc<Shared>,
}

impl Node for Ducker {
    fn input_count(&self) -> usize {
        2
    }

    fn is_sidechain(&self, input: usize) -> bool {
        input == SIDECHAIN
    }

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
        let Some(mut duck) = self.shared.duck.take() else {
            *output = SILENCE;
            return;
        };
        if first_frame != duck.next_block {
            *duck = Duck::default();
        }
        duck.next_block = first_frame + BLOCK_FRAMES as u64;
        let depth = self.depth.next_block();
        let threshold = self.shared.threshold.load();
        let settings = Settings {
            attack_step: self.shared.attack_step.load(),
            release_step: self.shared.release_step.load(),
            hold_frames: self.shared.hold_frames.load(),
        };
        let sidechain = &inputs[SIDECHAIN];
        let gains: [f32; BLOCK_FRAMES] = array::from_fn(|frame| {
            let is_heard = sidechain.iter().any(|channel| {
                let sample = channel[frame].abs();
                // The limiter turns what is not finite into silence too.
                sample >= threshold && sample.is_finite()
            });
            1.0 + (depth[frame] - 1.0) * duck.next_share(is_heard, &settings)
        });
        for (output_channel, input_channel) in output.iter_mut().zip(&inputs[INPUT]) {
            for ((output_sample, input_sample), gain) in
                output_channel.iter_mut().zip(input_channel).zip(&gains)
            {
                *output_sample = input_sample * gain;
            }
        }
        let gain_reduction_db = 20.0 * gains[BLOCK_FRAMES - 1].log10();
        self.shared.gain_reduction_db.set(gain_reduction_db);
        self.shared.duck.store(Some(duck));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CHANNELS;
    use crate::collector::uncollected;
    use crate::graph::{Graph, GraphBuilder, GraphError, swap_channel};
    use crate::scheduler::{Timeline, timeline};
    use crate::test_nodes::{Constant, Gain, Noise, Signal, constant_graph, render_frames};
    use crate::utility::{Bus, GainHandle};
    use crate::xruns::XrunCounters;

    type Frame = [f32; CHANNELS];

    /// -12 dB.
    const DEPTH: f64 = 0.251_188_643_150_958;
    const ATTACK_FRAMES: usize = 480;
    const HOLD_FRAMES: usize = 14_400;
    const RELEASE_FRAMES: usize = 24_000;

    fn new_timeline() -> Timeline {
        timeline(&XrunCounters::default()).1
    }

    fn graph_from(
        ducker: &DuckerHandle,
        first_frame: usize,
        sound: impl Fn(usize) -> Frame + Send + 'static,
        sidechain: impl Fn(usize) -> Frame + Send + 'static,
    ) -> Graph {
        let mut builder = GraphBuilder::new();
        // In the order that would be the wrong one to render in.
        let output_node = builder.add(ducker.node());
        let sound = builder.add(Signal {
            samples: sound,
            frame: first_frame,
        });
        let sidechain = builder.add(Signal {
            samples: sidechain,
            frame: first_frame,
        });
        builder.connect(sound, output_node);
        builder.connect_sidechain(sidechain, output_node, SIDECHAIN);
        builder.compile(output_node).unwrap()
    }

    /// The gain in every frame, for a sidechain with these samples.
    fn gains_with(
        ducker: &DuckerHandle,
        blocks: usize,
        sidechain: impl Fn(usize) -> Frame + Send + 'static,
    ) -> Vec<f32> {
        let mut graph = graph_from(ducker, 0, |_| [1.0, -1.0], sidechain);
        render_frames(&mut graph, &mut new_timeline(), blocks)
            .iter()
            .map(|frame| {
                assert_eq!(frame[0], -frame[1]);
                frame[0]
            })
            .collect()
    }

    /// The gain in every frame, modelled apart from the node: `is_loud` says of each frame whether
    /// the sidechain is over the threshold.
    fn ideal_gains(frames: usize, is_loud: impl Fn(usize) -> bool) -> Vec<f64> {
        let mut last_loud = None;
        let mut gain = 1.0_f64;
        (0..frames)
            .map(|frame| {
                if is_loud(frame) {
                    last_loud = Some(frame);
                }
                let is_down = last_loud.is_some_and(|last_loud| frame - last_loud <= HOLD_FRAMES);
                gain = if is_down {
                    (gain - (1.0 - DEPTH) / ATTACK_FRAMES as f64).max(DEPTH)
                } else {
                    (gain + (1.0 - DEPTH) / RELEASE_FRAMES as f64).min(1.0)
                };
                gain
            })
            .collect()
    }

    fn assert_follows(gains: &[f32], ideal: &[f64]) {
        assert_eq!(gains.len(), ideal.len());
        for (frame, (gain, ideal)) in gains.iter().zip(ideal).enumerate() {
            assert!(
                (f64::from(*gain) - ideal).abs() < 1e-6,
                "frame {frame}: {gain} is not {ideal}"
            );
        }
    }

    #[test]
    fn attack_hold_and_release_of_a_new_ducker_are_those_of_the_ticket() {
        let is_loud = |frame: usize| (1_000..1_100).contains(&frame);

        let gains = gains_with(&DuckerHandle::default(), 170, move |frame| {
            [if is_loud(frame) { 0.5 } else { 0.0 }; 2]
        });

        assert_follows(&gains, &ideal_gains(170 * BLOCK_FRAMES, is_loud));
        assert_eq!(gains[999], 1.0);
        assert!(gains[1_000] < 1.0);
        let last_down = 1_099 + HOLD_FRAMES;
        assert_eq!(gains[last_down], gains[1_000 + ATTACK_FRAMES]);
        assert!(gains[last_down + 1] > gains[last_down]);
        assert_eq!(gains[last_down + RELEASE_FRAMES + 1], 1.0);
    }

    #[test]
    fn it_hears_the_sidechain_from_minus_40_dbfs_on() {
        let ducker = DuckerHandle::default();

        assert_eq!(gains_with(&ducker, 10, |_| [0.0099; 2]), [1.0; 2_560]);
        assert!(gains_with(&ducker, 10, |_| [0.0101; 2])[2_559] < 0.26);
    }

    #[test]
    fn without_a_source_it_changes_no_bit() {
        let mut noise = Noise(1);
        let samples: Arc<[Frame]> = (0..20 * BLOCK_FRAMES)
            .map(|frame| match frame % 100 {
                0 => [f32::MIN_POSITIVE / 3.0, -f32::MAX],
                _ => [noise.next(), noise.next()],
            })
            .collect();
        let ducker = DuckerHandle::default();
        ducker.set_depth_db(-60.0);
        ducker.set_threshold_db(-70.0);
        let mut builder = GraphBuilder::new();
        let output_node = builder.add(ducker.node());
        let sound = builder.add(Signal {
            samples: {
                let samples = Arc::clone(&samples);
                move |frame| samples[frame]
            },
            frame: 0,
        });
        builder.connect(sound, output_node);
        let mut graph = builder.compile(output_node).unwrap();

        let frames = render_frames(&mut graph, &mut new_timeline(), 20);

        let bits = |frames: &[Frame]| -> Vec<u32> {
            frames.as_flattened().iter().map(|s| s.to_bits()).collect()
        };
        assert!(bits(&frames) == bits(&samples));
        assert_eq!(ducker.gain_reduction_db().get(), 0.0);
    }

    #[test]
    fn nothing_of_the_sidechain_is_in_the_output() {
        let silence_under = |sidechain: fn(usize) -> Frame| {
            let ducker = DuckerHandle::default();
            let mut graph = graph_from(&ducker, 0, |_| [0.0; 2], sidechain);
            render_frames(&mut graph, &mut new_timeline(), 100)
        };
        for sidechain in [
            (|_| [1.0; 2]) as fn(usize) -> Frame,
            |frame| [if frame % 7 == 0 { 40.0 } else { -40.0 }, 0.3],
            |_| [f32::NAN, f32::INFINITY],
        ] {
            assert_eq!(silence_under(sidechain), [[0.0; 2]; 100 * BLOCK_FRAMES]);
        }

        // How loud it is doesn't matter either, once it is over the threshold.
        let quiet = gains_with(&DuckerHandle::default(), 100, |_| [0.02; 2]);
        let loud = gains_with(&DuckerHandle::default(), 100, |_| [40.0; 2]);
        assert_eq!(quiet, loud);
    }

    #[test]
    fn it_hears_either_channel_and_both_get_one_gain() {
        let expected = gains_with(&DuckerHandle::default(), 10, |_| [0.5; 2]);
        assert!(expected[ATTACK_FRAMES] < 0.26);
        for samples in [[0.5, 0.0], [0.0, 0.5], [0.5, -0.5], [f32::NAN, 0.5]] {
            let gains = gains_with(&DuckerHandle::default(), 10, move |_| samples);

            assert_eq!(gains, expected, "{samples:?}");
        }
    }

    #[test]
    fn it_hears_the_block_that_is_rendered_now_also_behind_other_nodes() {
        let ducker = DuckerHandle::default();
        let mut builder = GraphBuilder::new();
        let output_node = builder.add(ducker.node());
        let sound = builder.add(Constant(1.0));
        let voice_bus = builder.add(Bus);
        let voice_gain = builder.add(Gain(0.5));
        let voice = builder.add(Signal {
            samples: |frame| [if frame >= 1_000 { 1.0 } else { 0.0 }; 2],
            frame: 0,
        });
        builder.connect(sound, output_node);
        builder.connect_sidechain(voice_bus, output_node, SIDECHAIN);
        builder.connect(voice_gain, voice_bus);
        builder.connect(voice, voice_gain);
        let mut graph = builder.compile(output_node).unwrap();

        let frames = render_frames(&mut graph, &mut new_timeline(), 5);

        assert_eq!(frames.iter().position(|frame| frame[0] < 1.0), Some(1_000));
    }

    #[test]
    fn a_ducker_that_would_hear_itself_is_rejected() {
        let ducker = DuckerHandle::default();
        let mut builder = GraphBuilder::new();
        let node = builder.add(ducker.node());
        let bus = builder.add(Bus);
        builder.connect(node, bus);
        builder.connect_sidechain(bus, node, SIDECHAIN);

        assert_eq!(builder.compile(bus).err(), Some(GraphError::Cycle));
    }

    #[test]
    fn a_voice_with_short_pauses_keeps_the_sound_down() {
        // 200 ms of voice, then 290 ms without.
        let is_loud = |frame: usize| frame % 23_520 < 9_600;

        let gains = gains_with(&DuckerHandle::default(), 600, move |frame| {
            [if is_loud(frame) { 0.3 } else { 0.0 }; 2]
        });

        let down = gains[ATTACK_FRAMES];
        assert!((f64::from(down) - DEPTH).abs() < 1e-6);
        assert!(gains[ATTACK_FRAMES..].iter().all(|gain| *gain == down));
    }

    #[test]
    fn low_tones_do_not_make_the_gain_go_up_and_down_also_with_the_shortest_hold() {
        for frequency in [20.0, 31.5, 50.0, 100.0] {
            let ducker = DuckerHandle::default();
            ducker.set_hold(Duration::ZERO);
            ducker.set_release(Duration::ZERO);

            // Right over the threshold, and only on one side of 0.
            let gains = gains_with(&ducker, 400, move |frame| {
                let phase = std::f64::consts::TAU * frequency * frame as f64 / 48_000.0;
                [(phase.sin() as f32).max(0.0) * 0.010_01; 2]
            });

            let settled = &gains[5_000..];
            assert!((f64::from(settled[0]) - DEPTH).abs() < 1e-6);
            assert!(
                settled.iter().all(|gain| *gain == settled[0]),
                "{frequency}"
            );
        }
    }

    #[test]
    fn a_voice_that_comes_back_during_the_release_goes_on_from_the_gain_of_that_frame() {
        let is_loud = |frame: usize| frame < 1_000 || (25_000..26_000).contains(&frame);

        let gains = gains_with(&DuckerHandle::default(), 260, move |frame| {
            [if is_loud(frame) { 0.3 } else { 0.0 }; 2]
        });

        assert!(gains[24_999] > 0.5 && gains[24_999] < 0.7);
        assert_follows(&gains, &ideal_gains(260 * BLOCK_FRAMES, is_loud));
    }

    #[test]
    fn the_gain_never_jumps_whatever_it_hears_and_is_set_to() {
        let mut noise = Noise(1);
        let sidechain: Vec<Frame> = (0..1_000 * BLOCK_FRAMES)
            .map(|frame| {
                let loudness = [0.0, 0.3, 0.011, 0.0, 0.0][frame / 3_001 % 5];
                [noise.next() * loudness, noise.next() * loudness]
            })
            .collect();
        let ducker = DuckerHandle::default();
        let mut graph = graph_from(&ducker, 0, |_| [1.0; 2], move |frame| sidechain[frame]);
        let mut timeline = new_timeline();
        let mut gains = Vec::new();
        for block in 0..1_000 {
            let choice = noise.next();
            match block % 9 {
                0 => ducker.set_depth_db(choice * 30.0 - 30.0),
                2 => ducker.set_threshold_db(choice * 35.0 - 35.0),
                4 => ducker.set_attack(Duration::from_millis(5)),
                5 => ducker.set_hold(Duration::from_millis(50)),
                7 => ducker.set_release(Duration::from_millis(50)),
                _ => {}
            }
            gains.extend(
                render_frames(&mut graph, &mut timeline, 1)
                    .iter()
                    .map(|frame| frame[0]),
            );
        }

        assert!(gains.iter().any(|gain| *gain < 0.01));
        assert!(gains.contains(&1.0));
        // The shortest attack to the lowest depth, and a change of the depth on top of it.
        let steepest = 1.0 / 240.0 + 1.0 / 480.0;
        for (frame, pair) in gains.windows(2).enumerate() {
            assert!((pair[1] - pair[0]).abs() <= steepest * 1.001, "{frame}");
            assert!((0.000_99..=1.0).contains(&pair[1]), "{frame}");
        }
    }

    #[test]
    fn a_sample_that_is_not_finite_is_silence_in_the_sidechain_and_does_not_stay_in_the_sound() {
        for broken in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(
                gains_with(&DuckerHandle::default(), 10, move |_| [broken; 2]),
                [1.0; 2_560]
            );

            let ducker = DuckerHandle::default();
            let sound = move |frame| [if frame == 700 { broken } else { 0.5 }; 2];
            let mut graph = graph_from(&ducker, 0, sound, |_| [0.5; 2]);
            let frames = render_frames(&mut graph, &mut new_timeline(), 10);
            for (frame, samples) in frames.iter().enumerate() {
                assert_eq!(samples[0].is_finite(), frame != 700, "{frame}");
            }
        }
    }

    #[test]
    fn a_source_that_goes_away_lets_the_sound_come_back_after_the_hold() {
        let ducker = DuckerHandle::default();
        let mut current = Box::new(graph_from(&ducker, 0, |_| [1.0; 2], |_| [0.5; 2]));
        let without_source = {
            let mut builder = GraphBuilder::new();
            let sound = builder.add(Constant(1.0));
            let output_node = builder.add(ducker.node());
            builder.connect(sound, output_node);
            builder.compile(output_node).unwrap()
        };
        let (mut sender, mut receiver) = swap_channel(uncollected());
        let mut timeline = new_timeline();

        let mut frames = render_frames(&mut current, &mut timeline, 10);
        sender.send(without_source);
        receiver.swap_in(&mut current);
        frames.extend(render_frames(&mut current, &mut timeline, 160));

        let gains: Vec<f32> = frames.iter().map(|frame| frame[0]).collect();
        let ideal = ideal_gains(170 * BLOCK_FRAMES, |frame| frame < 10 * BLOCK_FRAMES);
        assert_follows(&gains, &ideal);
        assert_eq!(gains.last(), Some(&1.0));
        assert_eq!(ducker.gain_reduction_db().get(), 0.0);
    }

    #[test]
    fn a_microphone_that_is_not_keyed_does_not_duck() {
        let ducker = DuckerHandle::default();
        let push_to_talk = GainHandle::default();
        push_to_talk.set_gain_db(f32::NEG_INFINITY);
        let mut builder = GraphBuilder::new();
        let music = builder.add(Constant(1.0));
        let microphone = builder.add(Constant(0.9));
        let keyed_microphone = builder.add(push_to_talk.node());
        let output_node = builder.add(ducker.node());
        builder.connect(music, output_node);
        builder.connect(microphone, keyed_microphone);
        builder.connect_sidechain(keyed_microphone, output_node, SIDECHAIN);
        let mut graph = builder.compile(output_node).unwrap();
        let mut timeline = new_timeline();

        let before = render_frames(&mut graph, &mut timeline, 20);
        push_to_talk.set_gain_db(0.0);
        let keyed = render_frames(&mut graph, &mut timeline, 20);
        push_to_talk.set_gain_db(f32::NEG_INFINITY);
        let after = render_frames(&mut graph, &mut timeline, 200);

        assert_eq!(before, [[1.0; 2]; 20 * BLOCK_FRAMES]);
        assert!(keyed.last().unwrap()[0] < 0.26);
        assert_eq!(after.last(), Some(&[1.0; 2]));
    }

    #[test]
    fn a_depth_of_0_db_changes_no_bit() {
        let ducker = DuckerHandle::default();
        ducker.set_depth_db(0.0);

        let gains = gains_with(&ducker, 10, |_| [0.5; 2]);

        // The first graph starts at what was set before it.
        assert_eq!(gains, [1.0; 2_560]);
    }

    #[test]
    fn a_change_of_the_depth_while_the_sound_is_down_ramps_over_10_ms() {
        let ducker = DuckerHandle::default();
        let mut graph = graph_from(&ducker, 0, |_| [1.0; 2], |_| [0.5; 2]);
        let mut timeline = new_timeline();
        render_frames(&mut graph, &mut timeline, 10);

        ducker.set_depth_db(-20.0);
        let frames = render_frames(&mut graph, &mut timeline, 3);

        for (index, frame) in frames.iter().enumerate() {
            let progress = ((index + 1) as f64 / 480.0).min(1.0);
            let expected = DEPTH + (0.1 - DEPTH) * progress;
            assert!((f64::from(frame[0]) - expected).abs() < 1e-6, "{index}");
        }
    }

    #[test]
    fn a_value_outside_its_range_is_clamped_and_nan_is_ignored() {
        let set_to = |ducker: &DuckerHandle, value: f32, duration: Duration| {
            ducker.set_threshold_db(value);
            ducker.set_depth_db(value);
            ducker.set_attack(duration);
            ducker.set_hold(duration);
            ducker.set_release(duration);
        };
        let values_of = |ducker: &DuckerHandle| {
            (
                ducker.shared.threshold.load(),
                ducker.depth.target(),
                ducker.shared.attack_step.load(),
                ducker.shared.hold_frames.load(),
                ducker.shared.release_step.load(),
            )
        };
        let ducker = DuckerHandle::default();

        set_to(&ducker, f32::NEG_INFINITY, Duration::ZERO);
        let lowest = (
            amplitude_of(-70.0),
            amplitude_of(-60.0),
            1.0 / 240.0,
            2_400,
            1.0 / 2_400.0,
        );
        assert_eq!(values_of(&ducker), lowest);
        ducker.set_threshold_db(f32::NAN);
        ducker.set_depth_db(f32::NAN);
        assert_eq!(values_of(&ducker), lowest);

        set_to(&ducker, f32::INFINITY, Duration::MAX);
        assert_eq!(
            values_of(&ducker),
            (1.0, 1.0, 1.0 / 48_000.0, 240_000, 1.0 / 480_000.0)
        );
    }

    #[test]
    fn the_live_key_has_the_gain_of_the_last_frame() {
        let ducker = DuckerHandle::default();
        let gain_reduction_db = ducker.gain_reduction_db();
        assert_eq!(gain_reduction_db.get(), 0.0);
        let mut graph = graph_from(
            &ducker,
            0,
            |_| [1.0; 2],
            |frame| [if frame < 1_000 { 0.5 } else { 0.0 }; 2],
        );
        let mut timeline = new_timeline();

        let mut lowest = 0.0_f32;
        for block in 0..200 {
            let frames = render_frames(&mut graph, &mut timeline, 1);

            let gain_db = 20.0 * frames[BLOCK_FRAMES - 1][0].log10();
            assert!((gain_reduction_db.get() - gain_db).abs() < 1e-5, "{block}");
            lowest = lowest.min(gain_reduction_db.get());
        }

        assert!((lowest + 12.0).abs() < 1e-4, "{lowest}");
        assert_eq!(gain_reduction_db.get(), 0.0);
    }

    /// 300 blocks with a voice that comes and goes. With `replaced_at`, a new graph takes over
    /// there. It is built at half of that, while the first one renders.
    fn busy_frames(replaced_at: Option<usize>) -> Vec<Frame> {
        let ducker = DuckerHandle::default();
        let graph_at = |block: usize| {
            graph_from(
                &ducker,
                block * BLOCK_FRAMES,
                |frame| [(frame as f32 * 0.01).sin(), 0.7],
                |frame| [if frame / 5_000 % 5 == 1 { 0.4 } else { 0.0 }; 2],
            )
        };
        let mut current = Box::new(graph_at(0));
        let mut next = None;
        let (mut sender, mut receiver) = swap_channel(uncollected());
        let mut timeline = new_timeline();
        let mut frames = Vec::new();
        for block in 0..300 {
            if block == 60 {
                ducker.set_depth_db(-24.0);
            }
            if let Some(replaced_at) = replaced_at
                && replaced_at / 2 == block
            {
                next = Some(graph_at(replaced_at));
            }
            if replaced_at == Some(block) {
                sender.send(next.take().unwrap());
            }
            receiver.swap_in(&mut current);
            frames.extend(render_frames(&mut current, &mut timeline, 1));
        }
        frames
    }

    #[test]
    fn a_new_graph_changes_no_bit_of_what_goes_on() {
        let expected = busy_frames(None);
        for replaced_at in (0..300).step_by(11).chain([19, 20, 21, 60, 61, 95, 96, 97]) {
            assert!(
                busy_frames(Some(replaced_at)) == expected,
                "replaced at block {replaced_at}"
            );
        }
    }

    #[test]
    fn a_ducker_that_was_out_of_the_graph_starts_with_the_sound_up() {
        let ducker = DuckerHandle::default();
        let mut timeline = new_timeline();
        let mut graph = graph_from(&ducker, 0, |_| [1.0; 2], |_| [0.5; 2]);
        render_frames(&mut graph, &mut timeline, 10);
        assert!(ducker.gain_reduction_db().get() < -11.0);

        render_frames(&mut constant_graph(0.0), &mut timeline, 1);
        let mut graph = graph_from(&ducker, 0, |_| [1.0; 2], |_| [0.0; 2]);
        let frames = render_frames(&mut graph, &mut timeline, 10);

        assert_eq!(frames, [[1.0; 2]; 10 * BLOCK_FRAMES]);
    }
}
