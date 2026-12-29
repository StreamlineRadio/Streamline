//! The AGC node: a gain that follows the level of the signal, to even out the songs.

use std::array;
use std::hint::black_box;
use std::mem;
use std::sync::Arc;
use std::time::Duration;

use crossbeam_utils::atomic::AtomicCell;

use crate::graph::Node;
use crate::live_key::LiveKey;
use crate::parameter::{Parameter, ParameterHandle};
use crate::{BLOCK_FRAMES, Block, CHANNELS, SAMPLE_RATE, SILENCE};

/// The level is the RMS over this many frames, 400 ms.
const WINDOW_FRAMES: usize = SAMPLE_RATE as usize * 2 / 5;
/// The most it attenuates.
const LOWEST_GAIN_DB: f32 = -24.0;

/// The control side of an AGC. Setting it never locks, and every change ramps over 10 ms. It
/// outlives the graphs: a graph built later takes its own `Agc` from it, which goes on where the
/// one before it stopped. A value outside its range is clamped, and a NaN is ignored.
pub struct AgcHandle {
    target_db: ParameterHandle,
    attack_rate: ParameterHandle,
    release_rate: ParameterHandle,
    max_gain_db: ParameterHandle,
    gate_db: ParameterHandle,
    shared: Arc<Shared>,
}

/// What the control side and the nodes share. Nothing here locks.
struct Shared {
    /// The node takes it for the length of a block and puts it back, which hands it from one
    /// graph's node to the next on a swap: the render thread never runs two graphs at once.
    leveler: AtomicCell<Option<Box<Leveler>>>,
    gain_db: LiveKey<f32>,
    is_gated: LiveKey<bool>,
}

impl Default for AgcHandle {
    fn default() -> Self {
        Self {
            target_db: ParameterHandle::new(-18.0),
            attack_rate: ParameterHandle::new(rate_of(Duration::from_secs(1))),
            release_rate: ParameterHandle::new(rate_of(Duration::from_secs(3))),
            max_gain_db: ParameterHandle::new(12.0),
            gate_db: ParameterHandle::new(-45.0),
            shared: Arc::new(Shared {
                leveler: AtomicCell::new(Some(Box::new(Leveler::new()))),
                gain_db: LiveKey::new(0.0),
                is_gated: LiveKey::new(true),
            }),
        }
    }
}

impl AgcHandle {
    /// The level it steers to, from -30 to -6 dBFS RMS. A new AGC has -18.
    pub fn set_target_db(&self, target_db: f32) {
        self.target_db.set(target_db.clamp(-30.0, -6.0));
    }

    /// The time constant of a gain that falls, from 50 ms to 10 s. A new AGC has 1 s.
    pub fn set_attack(&self, attack: Duration) {
        let attack = attack.clamp(Duration::from_millis(50), Duration::from_secs(10));
        self.attack_rate.set(rate_of(attack));
    }

    /// The time constant of a gain that rises, from 100 ms to 30 s. A new AGC has 3 s.
    pub fn set_release(&self, release: Duration) {
        let release = release.clamp(Duration::from_millis(100), Duration::from_secs(30));
        self.release_rate.set(rate_of(release));
    }

    /// The most it boosts, from 0 to 24 dB. At 0 it only attenuates. A new AGC has 12.
    pub fn set_max_gain_db(&self, max_gain_db: f32) {
        self.max_gain_db.set(max_gain_db.clamp(0.0, 24.0));
    }

    /// The gain stands still while the level is below this, from -70 to -20 dBFS RMS. A new AGC
    /// has -45.
    pub fn set_gate_db(&self, gate_db: f32) {
        self.gate_db.set(gate_db.clamp(-70.0, -20.0));
    }

    /// The gain in decibels in the last frame of the last block.
    pub fn gain_db(&self) -> LiveKey<f32> {
        self.shared.gain_db.clone()
    }

    /// Whether the gain stood still in the last frame of the last block, as the level was below
    /// the gate.
    pub fn is_gated(&self) -> LiveKey<bool> {
        self.shared.is_gated.clone()
    }

    /// A node for the graph being built. Put it in one graph at a time, once.
    pub fn node(&self) -> Agc {
        Agc {
            target_db: self.target_db.attach(),
            attack_rate: self.attack_rate.attach(),
            release_rate: self.release_rate.attach(),
            max_gain_db: self.max_gain_db.attach(),
            gate_db: self.gate_db.attach(),
            shared: Arc::clone(&self.shared),
        }
    }
}

/// How much of the way to its end a one-pole filter goes per frame.
fn rate_of(time_constant: Duration) -> f32 {
    -(-1.0 / (time_constant.as_secs_f64() * f64::from(SAMPLE_RATE))).exp_m1() as f32
}

struct Settings {
    target_db: f32,
    attack_rate: f32,
    release_rate: f32,
    max_gain_db: f32,
    gate_db: f32,
}

/// The power of the last `WINDOW_FRAMES` frames. It is kept in whole numbers: what a frame adds to
/// the total is exactly what it takes away 400 ms later. So the total is always that of the frames
/// in the window, with no rounding that adds up over the days, and it is 0 after 400 ms of silence.
struct LevelWindow {
    powers: Box<[u64]>,
    next: usize,
    total: u64,
}

/// What a power of 1.0 counts as. The smallest power that counts is -120 dBFS.
const POWER_UNIT: f64 = (1_u64 << 40) as f64;
/// The most that a frame counts as, so the total fits: both channels at 26 dBFS.
const MOST_POWER: u64 = u64::MAX / WINDOW_FRAMES as u64;
/// The total at 0 dBFS.
const FULL_SCALE: f32 = (POWER_UNIT * (WINDOW_FRAMES * CHANNELS) as f64) as f32;

impl LevelWindow {
    fn new() -> Self {
        Self {
            // Written one by one: the kernel only hands out the memory of `vec![0; _]` at the first
            // write to it, which would be on the render thread.
            powers: (0..WINDOW_FRAMES).map(|_| black_box(0)).collect(),
            next: 0,
            total: 0,
        }
    }

    /// Moves on by a frame. The RMS over both channels of the frames up to and with this one, in
    /// dBFS: minus infinity when they are silent.
    fn push(&mut self, samples: [f32; CHANNELS]) -> f32 {
        let power: f64 = samples
            .iter()
            .map(|&sample| {
                if sample.is_finite() {
                    f64::from(sample).powi(2)
                } else {
                    // The limiter turns it into silence too.
                    0.0
                }
            })
            .sum();
        let power = ((power * POWER_UNIT) as u64).min(MOST_POWER);
        let oldest = mem::replace(&mut self.powers[self.next], power);
        self.next = (self.next + 1) % WINDOW_FRAMES;
        self.total = self.total - oldest + power;
        10.0 * (self.total as f32 / FULL_SCALE).log10()
    }
}

/// Closer than this to the desired gain, it is there. Without it, the way to 0 dB would go on
/// through numbers that are so small that the CPU takes a hundred times as long for them.
const ARRIVED_DB: f64 = 1e-6;

/// What the node remembers from block to block.
struct Leveler {
    window: LevelWindow,
    /// In 64 bits: with a release of 30 s, the steps of the last 0.7 dB are too small for 32.
    gain_db: f64,
    /// The same gain, to multiply with.
    gain: f32,
    is_gated: bool,
}

impl Leveler {
    fn new() -> Self {
        Self {
            window: LevelWindow::new(),
            gain_db: 0.0,
            gain: 1.0,
            is_gated: true,
        }
    }

    /// The gain of the next frame, which has these samples.
    fn next_gain(&mut self, samples: [f32; CHANNELS], settings: &Settings) -> f32 {
        let level_db = self.window.push(samples);
        self.is_gated = level_db < settings.gate_db;
        if !self.is_gated {
            let desired_db =
                (settings.target_db - level_db).clamp(LOWEST_GAIN_DB, settings.max_gain_db);
            let distance = f64::from(desired_db) - self.gain_db;
            let rate = if distance < 0.0 {
                settings.attack_rate
            } else {
                settings.release_rate
            };
            self.gain_db = if distance.abs() < ARRIVED_DB {
                desired_db.into()
            } else {
                self.gain_db + distance * f64::from(rate)
            };
            self.gain = 10.0_f32.powf(self.gain_db as f32 / 20.0);
        }
        self.gain
    }
}

/// The render side of an AGC. Both channels get the same gain.
pub struct Agc {
    target_db: Parameter,
    attack_rate: Parameter,
    release_rate: Parameter,
    max_gain_db: Parameter,
    gate_db: Parameter,
    shared: Arc<Shared>,
}

impl Node for Agc {
    fn process(&mut self, inputs: &[Block], output: &mut Block) {
        let Some(mut leveler) = self.shared.leveler.take() else {
            *output = SILENCE;
            return;
        };
        let target_db = self.target_db.next_block();
        let attack_rate = self.attack_rate.next_block();
        let release_rate = self.release_rate.next_block();
        let max_gain_db = self.max_gain_db.next_block();
        let gate_db = self.gate_db.next_block();
        let input = &inputs[0];
        let gains: [f32; BLOCK_FRAMES] = array::from_fn(|frame| {
            leveler.next_gain(
                array::from_fn(|channel| input[channel][frame]),
                &Settings {
                    target_db: target_db[frame],
                    attack_rate: attack_rate[frame],
                    release_rate: release_rate[frame],
                    max_gain_db: max_gain_db[frame],
                    gate_db: gate_db[frame],
                },
            )
        });
        for (output_channel, input_channel) in output.iter_mut().zip(input) {
            for ((output_sample, input_sample), gain) in
                output_channel.iter_mut().zip(input_channel).zip(&gains)
            {
                *output_sample = input_sample * gain;
            }
        }
        self.shared.gain_db.set(leveler.gain_db as f32);
        self.shared.is_gated.set(leveler.is_gated);
        self.shared.leveler.store(Some(leveler));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collector::uncollected;
    use crate::graph::{Graph, GraphBuilder, swap_channel};

    /// The samples of both channels in a frame, for `frame` counted from 0.
    struct Signal<F> {
        samples: F,
        frame: usize,
    }

    impl<F: Fn(usize) -> [f32; CHANNELS] + Send> Node for Signal<F> {
        fn process(&mut self, _inputs: &[Block], output: &mut Block) {
            for index in 0..BLOCK_FRAMES {
                for (channel, sample) in output.iter_mut().zip((self.samples)(self.frame)) {
                    channel[index] = sample;
                }
                self.frame += 1;
            }
        }
    }

    fn graph_of(
        agc: &AgcHandle,
        first_frame: usize,
        samples: impl Fn(usize) -> [f32; CHANNELS] + Send + 'static,
    ) -> Graph {
        let mut builder = GraphBuilder::new();
        let source = builder.add(Signal {
            samples,
            frame: first_frame,
        });
        let output_node = builder.add(agc.node());
        builder.connect(source, output_node);
        builder.compile(output_node).unwrap()
    }

    fn render(graph: &mut Graph, blocks: usize) -> Vec<[f32; CHANNELS]> {
        let mut frames = Vec::new();
        for _ in 0..blocks {
            graph.render();
            let [left, right] = graph.output();
            frames.extend(left.iter().zip(right).map(|(left, right)| [*left, *right]));
        }
        frames
    }

    fn amplitude(level_db: f64) -> f64 {
        10.0_f64.powf(level_db / 20.0)
    }

    struct Noise(u32);

    impl Noise {
        fn next(&mut self) -> f32 {
            self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            self.0 as f32 / u32::MAX as f32 * 2.0 - 1.0
        }
    }

    #[test]
    fn a_frame_is_in_the_window_for_exactly_400_ms() {
        for first_frame in [0, 1, 255, 256, WINDOW_FRAMES - 1, WINDOW_FRAMES, 30_000] {
            let mut window = LevelWindow::new();
            for _ in 0..first_frame {
                assert_eq!(window.push([0.0; 2]), f32::NEG_INFINITY);
            }

            let level = window.push([1.0; 2]);

            assert!(
                (level + 10.0 * 19_200.0_f32.log10()).abs() < 1e-4,
                "{level}"
            );
            for _ in 1..19_200 {
                assert_eq!(window.push([0.0; 2]), level);
            }
            assert_eq!(window.push([0.0; 2]), f32::NEG_INFINITY);
        }
    }

    #[test]
    fn the_level_is_the_rms_over_both_channels() {
        let sine = |frame: usize| {
            (std::f64::consts::TAU * 500.0 * frame as f64 / f64::from(SAMPLE_RATE)).sin() as f32
        };
        let level_of = |samples: &dyn Fn(f32) -> [f32; CHANNELS]| {
            let mut window = LevelWindow::new();
            (0..WINDOW_FRAMES)
                .map(|frame| window.push(samples(sine(frame))))
                .last()
                .unwrap()
        };
        let half = 10.0 * 0.5_f32.log10();

        for (level, expected) in [
            (level_of(&|_| [1.0, 1.0]), 0.0),
            (level_of(&|sample| [sample, sample]), half),
            (level_of(&|sample| [sample, -sample]), half),
            (level_of(&|sample| [sample, 0.0]), 2.0 * half),
            (level_of(&|sample| [0.0, sample]), 2.0 * half),
            (
                level_of(&|sample| [sample * 0.001, sample * 0.001]),
                half - 60.0,
            ),
        ] {
            assert!(
                (level - expected).abs() < 0.001,
                "{level} is not {expected}"
            );
        }
    }

    /// Goes from -80 to 20 dBFS and back, with a frame that is not a number or infinite in between.
    fn rough_frame(noise: &mut Noise, frame: usize) -> [f32; CHANNELS] {
        let level = f64::from(noise.next()) * 50.0 - 30.0;
        let loudness = amplitude(level) as f32;
        match frame % 1_000 {
            0 => [f32::NAN, noise.next() * loudness],
            1 => [f32::INFINITY, f32::NEG_INFINITY],
            2 => [f32::MAX, f32::MIN],
            3 => [f32::MIN_POSITIVE / 2.0; 2],
            _ => [noise.next() * loudness, noise.next() * loudness],
        }
    }

    #[test]
    fn the_total_is_always_exactly_that_of_the_frames_in_the_window() {
        let mut noise = Noise(1);
        let mut window = LevelWindow::new();
        for round in 0..20 {
            for frame in 0..WINDOW_FRAMES + 77 {
                window.push(rough_frame(&mut noise, frame));
            }
            assert_eq!(window.total, window.powers.iter().sum::<u64>(), "{round}");
        }

        for _ in 0..WINDOW_FRAMES - 1 {
            window.push([0.0; 2]);
        }
        assert!(window.total > 0);
        assert_eq!(window.push([0.0; 2]), f32::NEG_INFINITY);
        assert_eq!(window.total, 0);
    }

    #[test]
    fn the_loudest_samples_fit_in_the_window() {
        let mut window = LevelWindow::new();
        for _ in 0..2 * WINDOW_FRAMES {
            window.push([f32::MAX; 2]);
        }

        assert_eq!(window.total, MOST_POWER * WINDOW_FRAMES as u64);
        assert!(window.push([f32::MAX; 2]) > 26.0);
    }

    #[test]
    fn a_sample_that_is_not_finite_counts_as_silence_and_does_not_stay() {
        for broken in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let render_with = |sample: f32| {
                let agc = AgcHandle::default();
                let mut graph = graph_of(&agc, 0, move |frame| {
                    [if frame == 30_000 { sample } else { 0.25 }, 0.25]
                });
                let frames = render(&mut graph, 200);
                (frames, agc.gain_db().get())
            };
            let (expected, expected_gain) = render_with(0.0);

            let (frames, gain) = render_with(broken);

            assert_eq!(gain, expected_gain);
            for (frame, (samples, expected)) in frames.iter().zip(&expected).enumerate() {
                assert_eq!(samples[1], expected[1], "{frame}");
                assert_eq!(samples[0] == expected[0], frame != 30_000, "{frame}");
            }
        }
    }

    #[test]
    fn opposite_phase_gets_the_same_gain() {
        let gains = |right: f32| {
            let mut noise = Noise(1);
            let samples: Vec<f32> = (0..200 * BLOCK_FRAMES)
                .map(|_| noise.next() * 0.1)
                .collect();
            let agc = AgcHandle::default();
            let mut graph = graph_of(&agc, 0, move |frame| {
                [samples[frame], samples[frame] * right]
            });
            let left: Vec<f32> = render(&mut graph, 200)
                .iter()
                .map(|frame| frame[0])
                .collect();
            (left, agc.is_gated().get())
        };

        assert!(gains(-1.0) == gains(1.0));
        assert!(!gains(-1.0).1);
    }

    #[derive(Clone, Copy)]
    struct Values {
        target_db: f32,
        attack_ms: u64,
        release_ms: u64,
        max_gain_db: f32,
        gate_db: f32,
    }

    /// Those of the ticket.
    const DEFAULTS: Values = Values {
        target_db: -18.0,
        attack_ms: 1_000,
        release_ms: 3_000,
        max_gain_db: 12.0,
        gate_db: -45.0,
    };

    impl Values {
        fn set(self, agc: &AgcHandle) {
            agc.set_target_db(self.target_db);
            agc.set_attack(Duration::from_millis(self.attack_ms));
            agc.set_release(Duration::from_millis(self.release_ms));
            agc.set_max_gain_db(self.max_gain_db);
            agc.set_gate_db(self.gate_db);
        }

        /// Target, attack rate, release rate, max gain and gate, in 64 bits.
        fn exact(self) -> [f64; 5] {
            let rate = |milliseconds: u64| 1.0 - (-1.0 / (milliseconds as f64 * 48.0)).exp();
            [
                self.target_db.into(),
                rate(self.attack_ms),
                rate(self.release_ms),
                self.max_gain_db.into(),
                self.gate_db.into(),
            ]
        }
    }

    /// The gain in every frame of a constant signal of `level_db` that starts at frame 0, modelled
    /// apart from the node, in 64 bits. Each of `changes` is a block and the values from there on.
    fn ideal_gains(level_db: f64, blocks: usize, changes: &[(usize, Values)]) -> Vec<f64> {
        let mut gain_db = 0.0;
        let (mut from, mut to, mut first_frame) = (DEFAULTS.exact(), DEFAULTS.exact(), 0);
        (0..blocks * 256)
            .map(|frame| {
                if let Some((_, values)) = changes.iter().find(|(block, _)| block * 256 == frame) {
                    assert!(first_frame == 0 || frame >= first_frame + 480);
                    (from, to, first_frame) = (to, values.exact(), frame);
                }
                let progress = ((frame - first_frame + 1) as f64 / 480.0).min(1.0);
                let [target, attack, release, max_gain, gate] =
                    array::from_fn(|index| from[index] + (to[index] - from[index]) * progress);
                let filled = ((frame + 1) as f64 / 19_200.0).min(1.0);
                let level = level_db + 10.0 * filled.log10();
                if level >= gate {
                    let desired = (target - level).max(-24.0).min(max_gain);
                    let rate = if desired < gain_db { attack } else { release };
                    gain_db += (desired - gain_db) * rate;
                }
                amplitude(gain_db)
            })
            .collect()
    }

    /// What `ideal_gains` models, from the node itself.
    fn node_gains(level_db: f64, blocks: usize, changes: &[(usize, Values)]) -> Vec<f64> {
        let agc = AgcHandle::default();
        let sample = amplitude(level_db);
        let mut graph = graph_of(&agc, 0, move |_| [sample as f32; 2]);
        let mut gains = Vec::new();
        for block in 0..blocks {
            for (_, values) in changes.iter().filter(|(at_block, _)| *at_block == block) {
                values.set(&agc);
            }
            gains.extend(
                render(&mut graph, 1)
                    .iter()
                    .map(|frame| f64::from(frame[0]) / sample),
            );
        }
        gains
    }

    /// Each value at both ends of its range.
    fn changed_values() -> Vec<Values> {
        let mut changed = Vec::new();
        for target_db in [-30.0, -6.0] {
            changed.push(Values {
                target_db,
                ..DEFAULTS
            });
        }
        for attack_ms in [50, 10_000] {
            changed.push(Values {
                attack_ms,
                ..DEFAULTS
            });
        }
        for release_ms in [100, 30_000] {
            changed.push(Values {
                release_ms,
                ..DEFAULTS
            });
        }
        for max_gain_db in [0.0, 24.0] {
            changed.push(Values {
                max_gain_db,
                ..DEFAULTS
            });
        }
        for gate_db in [-70.0, -20.0] {
            changed.push(Values {
                gate_db,
                ..DEFAULTS
            });
        }
        changed
    }

    #[test]
    fn a_new_agc_has_the_defaults_of_the_ticket() {
        for level_db in [-40.0, -10.0] {
            let gains = node_gains(level_db, 400, &[]);

            for (frame, (gain, ideal)) in gains
                .iter()
                .zip(ideal_gains(level_db, 400, &[]))
                .enumerate()
            {
                assert!(
                    (gain / ideal - 1.0).abs() < 1e-5,
                    "{frame}: {gain}, {ideal}"
                );
            }
        }
    }

    #[test]
    fn every_change_goes_over_in_10_ms_without_a_discontinuity_above_minus_60_dbfs() {
        const CHANGED_AT: usize = 200;
        const BLOCKS: usize = 300;
        for level_db in [-50.0, -36.0, -24.0, -10.0] {
            let unchanged = node_gains(level_db, BLOCKS, &[]);
            for values in changed_values() {
                for back in [false, true] {
                    let mut changes = vec![(CHANGED_AT, values)];
                    if back {
                        changes.push((CHANGED_AT + 5, DEFAULTS));
                    }

                    let gains = node_gains(level_db, BLOCKS, &changes);

                    let ideal = ideal_gains(level_db, BLOCKS, &changes);
                    let sample = amplitude(level_db);
                    let mut last_difference = 0.0;
                    for (frame, gain) in gains.iter().enumerate() {
                        let off = (gain / ideal[frame] - 1.0).abs();
                        assert!(off < 1e-4, "{level_db} dBFS, frame {frame}: {off}");
                        let difference = (gain - unchanged[frame]) * sample;
                        let step = (difference - last_difference).abs();
                        assert!(step < 1e-3, "{level_db} dBFS, frame {frame}: {step}");
                        last_difference = difference;
                    }
                }
            }
        }
    }

    #[test]
    fn a_value_past_its_range_is_the_end_of_it_and_one_that_is_not_a_number_is_ignored() {
        let agc = AgcHandle::default();
        let values = || {
            [
                agc.target_db.target(),
                agc.attack_rate.target(),
                agc.release_rate.target(),
                agc.max_gain_db.target(),
                agc.gate_db.target(),
            ]
        };
        let rate = |seconds: f64| rate_of(Duration::from_secs_f64(seconds));

        agc.set_target_db(-99.0);
        agc.set_attack(Duration::ZERO);
        agc.set_release(Duration::ZERO);
        agc.set_max_gain_db(-1.0);
        agc.set_gate_db(f32::NEG_INFINITY);
        assert_eq!(values(), [-30.0, rate(0.05), rate(0.1), 0.0, -70.0]);

        agc.set_target_db(0.0);
        agc.set_attack(Duration::MAX);
        agc.set_release(Duration::MAX);
        agc.set_max_gain_db(f32::INFINITY);
        agc.set_gate_db(0.0);
        let highest = [-6.0, rate(10.0), rate(30.0), 24.0, -20.0];
        assert_eq!(values(), highest);

        agc.set_target_db(f32::NAN);
        agc.set_max_gain_db(f32::NAN);
        agc.set_gate_db(f32::NAN);
        assert_eq!(values(), highest);
    }

    fn settings_with(target_db: f32, max_gain_db: f32, time: Duration) -> Settings {
        Settings {
            target_db,
            attack_rate: rate_of(time),
            release_rate: rate_of(time),
            max_gain_db,
            gate_db: -70.0,
        }
    }

    #[test]
    fn the_slowest_release_gets_there_too() {
        let settings = settings_with(-6.0, 24.0, Duration::from_secs(30));
        let mut leveler = Leveler::new();
        let sample = amplitude(-18.0) as f32;
        for _ in 0..WINDOW_FRAMES {
            leveler.next_gain([sample; 2], &settings);
        }
        leveler.gain_db = 11.9;

        for _ in 0..4 * 30 * SAMPLE_RATE {
            leveler.next_gain([sample; 2], &settings);
        }

        assert!(
            (leveler.gain_db - 12.0).abs() < 0.003,
            "{}",
            leveler.gain_db
        );
    }

    #[test]
    fn a_gain_that_goes_to_0_db_arrives_and_then_changes_no_bit() {
        let settings = settings_with(-18.0, 0.0, Duration::from_millis(100));
        let mut leveler = Leveler::new();
        leveler.gain_db = -20.0;

        for _ in 0..3 * SAMPLE_RATE {
            leveler.next_gain([0.01; 2], &settings);
        }

        assert_eq!((leveler.gain_db, leveler.gain), (0.0, 1.0));
    }

    #[test]
    fn a_level_below_the_gate_changes_no_bit() {
        let agc = AgcHandle::default();
        let sample = amplitude(-45.1) as f32;

        let frames = render(&mut graph_of(&agc, 0, move |_| [sample; 2]), 200);

        assert!(frames.iter().all(|frame| *frame == [sample; 2]));
        assert_eq!((agc.gain_db().get(), agc.is_gated().get()), (0.0, true));
    }

    #[test]
    fn a_level_at_the_gate_is_not_below_it() {
        let mut settings = settings_with(-18.0, 12.0, Duration::from_secs(1));
        settings.gate_db = LevelWindow::new().push([0.5; 2]);
        let mut leveler = Leveler::new();

        leveler.next_gain([0.5; 2], &settings);

        assert!(!leveler.is_gated);
    }

    #[test]
    fn the_live_keys_have_the_gain_and_the_gate_of_the_last_frame() {
        let agc = AgcHandle::default();
        let (gain_db, is_gated) = (agc.gain_db(), agc.is_gated());
        assert_eq!((gain_db.get(), is_gated.get()), (0.0, true));
        let mut graph = graph_of(&agc, 0, |frame| {
            [if frame < 100 * BLOCK_FRAMES { 0.5 } else { 0.0 }; 2]
        });

        for block in 0..100 {
            let frames = render(&mut graph, 1);

            let gain = 20.0 * (frames[BLOCK_FRAMES - 1][0] / 0.5).log10();
            assert!((gain_db.get() - gain).abs() < 1e-5, "{block}");
            assert!(!is_gated.get(), "{block}");
        }
        assert!(gain_db.get() < -1.0);

        // The window takes 75 blocks to empty.
        render(&mut graph, 74);
        assert!(!is_gated.get());
        render(&mut graph, 1);
        assert!(is_gated.get());
        let frozen = gain_db.get();
        render(&mut graph, 100);
        assert_eq!((gain_db.get(), is_gated.get()), (frozen, true));
    }

    /// 200 blocks in which everything happens. With `replaced_at`, a new graph takes over there. It
    /// is built at half of that, while the first one renders.
    fn busy_frames(replaced_at: Option<usize>) -> Vec<[f32; CHANNELS]> {
        let mut noise = Noise(1);
        let samples: Vec<[f32; CHANNELS]> = (0..200 * BLOCK_FRAMES)
            .map(|frame| {
                let loudness = [0.05, 0.8, 0.0][frame / (70 * BLOCK_FRAMES)];
                [noise.next() * loudness, noise.next() * loudness]
            })
            .collect();
        let samples: Arc<[[f32; CHANNELS]]> = samples.into();
        let agc = AgcHandle::default();
        let graph_from = |block: usize| {
            let samples = Arc::clone(&samples);
            graph_of(&agc, block * BLOCK_FRAMES, move |frame| samples[frame])
        };
        let mut current = Box::new(graph_from(0));
        let mut next = None;
        let (mut sender, mut receiver) = swap_channel(uncollected());
        let mut frames = Vec::new();
        for block in 0..200 {
            match block {
                20 => agc.set_release(Duration::from_millis(100)),
                40 => agc.set_target_db(-10.0),
                90 => agc.set_attack(Duration::from_millis(50)),
                100 => agc.set_max_gain_db(3.0),
                120 => agc.set_gate_db(-20.0),
                _ => {}
            }
            if let Some(replaced_at) = replaced_at
                && replaced_at / 2 == block
            {
                next = Some(graph_from(replaced_at));
            }
            if replaced_at == Some(block) {
                sender.send(next.take().unwrap());
            }
            receiver.swap_in(&mut current);
            frames.extend(render(&mut current, 1));
        }
        frames
    }

    #[test]
    fn a_new_graph_changes_no_bit_of_what_goes_on() {
        let expected = busy_frames(None);
        for replaced_at in (0..200)
            .step_by(7)
            .chain([20, 21, 40, 41, 90, 91, 100, 101, 120, 121])
        {
            assert!(
                busy_frames(Some(replaced_at)) == expected,
                "replaced at block {replaced_at}"
            );
        }
    }
}
