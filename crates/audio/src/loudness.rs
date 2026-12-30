//! Loudness and true peak of a signal that goes on, as ITU-R BS.1770 and EBU Tech 3341 define them.
//! The fan-out thread measures. The render thread only copies its blocks into a tap.
//!
//! The windows always hold 400 ms and 3 s. What was not there yet counts as silence, so after the
//! start, and after a pause, the values rise to the level of the sound within that time. When the tap
//! drops blocks because the fan-out thread was late, the windows go on with the next ones, without
//! the true peak of the first.

use std::collections::VecDeque;
use std::sync::Arc;

use ebur128::{EbuR128, Mode, energy_to_loudness};
use serde_json::{Map, json};
use streamline_core::store::Store;
use streamline_plugin_api::interfaces::{self, MASTER, MASTER_INSTANCE};

use crate::levels::BlockLevel;
use crate::meters::{IDLE_FRAMES_BEFORE_SILENCE, Window};
use crate::tap::TapReader;
use crate::{BLOCK_FRAMES, Block, CHANNELS, SAMPLE_RATE, SILENCE};

/// The windows move in steps. Adding up the samples of 3 s again in every frame would cost more than
/// three times as much as all the rest here. A step is whole blocks and whole milliseconds.
const STEP_BLOCKS: usize = 3;
const STEP_MS: u32 = 16;
const _: () = assert!(STEP_BLOCKS * BLOCK_FRAMES * 1000 == (STEP_MS * SAMPLE_RATE) as usize);

const MOMENTARY_STEPS: usize = 400 / STEP_MS as usize;
/// 2.992 s, the nearest to 3 s.
const SHORT_TERM_STEPS: usize = 3000 / STEP_MS as usize;

/// The absolute gate of BS.1770. Anything softer is silence, or the filters would show how they fade
/// out for seconds after the last sound.
const SOFTEST_LUFS: f64 = -70.0;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Loudness {
    /// The largest of the last 300 ms per channel, linear, as the `peak` of a meter.
    true_peak: [f32; CHANNELS],
    /// Over the last 400 ms. `None` for silence.
    momentary_lufs: Option<f64>,
    /// Over the last 3 s. `None` for silence.
    short_term_lufs: Option<f64>,
}

struct LoudnessMeter {
    meter: EbuR128,
    true_peaks: Window,
    /// The mean energy of the last steps, the oldest first.
    energies: VecDeque<f64>,
    /// Since the last step.
    blocks: usize,
}

const VALID: &str = "stereo at the rate of the engine";

impl LoudnessMeter {
    fn new() -> Self {
        let modes = Mode::M | Mode::TRUE_PEAK;
        Self {
            meter: EbuR128::new(CHANNELS as u32, SAMPLE_RATE, modes).expect(VALID),
            true_peaks: Window::new(),
            energies: VecDeque::from([0.0; SHORT_TERM_STEPS]),
            blocks: 0,
        }
    }

    fn push(&mut self, block: &Block) {
        let true_peak = self.measure(block);
        self.true_peaks.push(true_peak);
    }

    /// For the first block after ones that were lost. The jump between them was never in the sound,
    /// and the filter shows it as a peak. It looks back 11 frames, so never further than this block.
    fn push_after_gap(&mut self, block: &Block) {
        self.measure(block);
        self.true_peaks.push(BlockLevel::default());
    }

    /// Adds the loudness of the block to the windows. Returns its true peak.
    fn measure(&mut self, block: &Block) -> BlockLevel {
        // It would stay in the filters for good.
        let is_damaged = block
            .as_flattened()
            .iter()
            .any(|sample| !sample.is_finite());
        let [left, right] = if is_damaged { &SILENCE } else { block };
        self.meter
            .add_frames_planar_f32(&[left, right])
            .expect(VALID);
        let true_peak = |channel| self.meter.prev_true_peak(channel).expect(VALID) as f32;
        let true_peak = BlockLevel {
            peak: [true_peak(0), true_peak(1)],
            ..BlockLevel::default()
        };
        self.blocks += 1;
        if self.blocks == STEP_BLOCKS {
            self.blocks = 0;
            let lufs = self.meter.loudness_window(STEP_MS).expect(VALID);
            self.energies.pop_front();
            self.energies.push_back(energy_of(lufs));
        }
        true_peak
    }

    fn reset(&mut self) {
        self.meter.reset();
        self.true_peaks.clear();
        self.energies.iter_mut().for_each(|energy| *energy = 0.0);
        self.blocks = 0;
    }

    fn read(&self) -> Loudness {
        Loudness {
            true_peak: self.true_peaks.frame().peak,
            momentary_lufs: self.loudness_of_last(MOMENTARY_STEPS),
            short_term_lufs: self.loudness_of_last(SHORT_TERM_STEPS),
        }
    }

    fn loudness_of_last(&self, steps: usize) -> Option<f64> {
        let energy: f64 = self.energies.iter().rev().take(steps).sum();
        Some(energy_to_loudness(energy / steps as f64)).filter(|&lufs| lufs >= SOFTEST_LUFS)
    }
}

/// The other way around from `energy_to_loudness`.
fn energy_of(lufs: f64) -> f64 {
    10_f64.powf((lufs + 0.691) / 10.0)
}

/// Measures what the tap on the output node brings, every time it is called: once per frame of
/// `FanOut::start`. Publishes it as the live field `loudness` of `MASTER`, which is silent from the
/// start. Without blocks the last values stay for as long as those of the other meters.
pub fn master_loudness_publisher(
    store: Arc<Store>,
    mut tap: TapReader,
) -> impl FnMut() + Send + 'static {
    store.register_interface(MASTER, interfaces::master());
    let mut meter = LoudnessMeter::new();
    let mut published = Loudness::default();
    publish(&store, published);
    let mut idle_frames = 0;
    let mut dropped_blocks = 0;
    move || {
        let mut has_blocks = false;
        while let Some(block) = tap.pop() {
            // The pop made room for a block, so what the tap dropped was before this one.
            let dropped = tap.dropped_blocks();
            if dropped == dropped_blocks {
                meter.push(&block);
            } else {
                dropped_blocks = dropped;
                meter.push_after_gap(&block);
            }
            has_blocks = true;
        }
        if has_blocks {
            idle_frames = 0;
        } else if idle_frames < IDLE_FRAMES_BEFORE_SILENCE {
            idle_frames += 1;
            if idle_frames == IDLE_FRAMES_BEFORE_SILENCE {
                meter.reset();
            }
        }
        let loudness = meter.read();
        if loudness != published {
            published = loudness;
            publish(&store, loudness);
        }
    }
}

fn publish(store: &Store, loudness: Loudness) {
    let value = json!({
        "truePeak": loudness.true_peak,
        "momentaryLufs": loudness.momentary_lufs,
        "shortTermLufs": loudness.short_term_lufs,
    });
    let changes = Map::from_iter([("loudness".to_owned(), value)]);
    if let Err(err) = store.publish(MASTER_INSTANCE, MASTER, changes) {
        tracing::error!(?err, "the loudness was not published");
    }
}

#[cfg(test)]
mod tests {
    use std::f64::consts::TAU;

    use streamline_core::store::StoreMessage;

    use super::*;
    use crate::tap::{TapHandle, tap_ring};

    /// Of the values of the EBU, and of the ticket (#212).
    const TOLERANCE: f64 = 0.1;

    fn from_db(db: f64) -> f64 {
        10_f64.powf(db / 20.0)
    }

    fn frames(seconds: f64) -> usize {
        (seconds * f64::from(SAMPLE_RATE)).round() as usize
    }

    /// A 1 kHz sine in both channels, as the EBU describes its test signals: each part is
    /// `(seconds, dBFS)`.
    fn tone(parts: &[(f64, f64)]) -> Vec<f64> {
        let levels = parts
            .iter()
            .flat_map(|&(seconds, db)| std::iter::repeat_n(from_db(db), frames(seconds)));
        levels
            .enumerate()
            .map(|(frame, level)| {
                level * (TAU * 1000.0 * frame as f64 / f64::from(SAMPLE_RATE)).sin()
            })
            .collect()
    }

    const SILENT: f64 = f64::NEG_INFINITY;

    /// The same in both channels. A part of a block at the end is left out.
    fn blocks(mono: &[f64]) -> impl Iterator<Item = Block> {
        mono.as_chunks::<BLOCK_FRAMES>()
            .0
            .iter()
            .map(|samples| [samples.map(|sample| sample as f32); CHANNELS])
    }

    /// What the meter says after every block.
    fn readings(mono: &[f64]) -> Vec<Loudness> {
        let mut meter = LoudnessMeter::new();
        blocks(mono)
            .map(|block| {
                meter.push(&block);
                meter.read()
            })
            .collect()
    }

    fn after(seconds: f64) -> usize {
        frames(seconds).div_ceil(BLOCK_FRAMES)
    }

    fn assert_lufs(actual: Option<f64>, expected: f64, what: &str) {
        let is_close = actual.is_some_and(|lufs| (lufs - expected).abs() <= TOLERANCE);
        assert!(is_close, "{what}: {actual:?} LUFS, not {expected}");
    }

    fn loudest(values: impl Iterator<Item = Option<f64>>) -> Option<f64> {
        values.flatten().reduce(f64::max)
    }

    /// EBU Tech 3341 (2023), table 1, signals 1 and 2, and the level for a first check in 2.9.
    #[test]
    fn a_steady_tone_reads_its_level() {
        for level in [-18.0, -23.0, -33.0] {
            let last = *readings(&tone(&[(5.0, level)])).last().unwrap();

            assert_lufs(last.momentary_lufs, level, "momentary");
            assert_lufs(last.short_term_lufs, level, "short-term");
        }
    }

    /// ITU-R BS.1770: a 997 Hz sine at full scale in the left channel alone reads -3.01.
    #[test]
    fn a_full_scale_tone_in_one_channel_is_3_below_full_scale() {
        let mut meter = LoudnessMeter::new();
        let sine: Vec<f64> = (0..frames(4.0))
            .map(|frame| (TAU * 997.0 * frame as f64 / f64::from(SAMPLE_RATE)).sin())
            .collect();
        for [left, _] in blocks(&sine) {
            meter.push(&[left, SILENCE[1]]);
        }

        assert_lufs(meter.read().momentary_lufs, -3.01, "momentary");
        assert_lufs(meter.read().short_term_lufs, -3.01, "short-term");
        assert_eq!(meter.read().true_peak[1], 0.0);
    }

    /// EBU signal 9: constant after 3 s.
    #[test]
    fn the_short_term_loudness_covers_3_seconds() {
        let signal = tone(&[(1.34, -20.0), (1.66, -30.0)].repeat(5));

        for reading in &readings(&signal)[after(3.0)..] {
            assert_lufs(reading.short_term_lufs, -23.0, "short-term");
        }
    }

    /// EBU signal 12: constant after 1 s.
    #[test]
    fn the_momentary_loudness_covers_400_milliseconds() {
        let signal = tone(&[(0.18, -20.0), (0.22, -30.0)].repeat(25));

        for reading in &readings(&signal)[after(1.0)..] {
            assert_lufs(reading.momentary_lufs, -23.0, "momentary");
        }
    }

    /// EBU signal 11: a tone of 3 s in every 6 s, 1 dB louder and 0.15 s later each time.
    #[test]
    fn the_short_term_loudness_follows_tones_of_3_seconds() {
        let segments = (0..20).map(f64::from);
        let parts: Vec<_> = segments
            .flat_map(|i| {
                [
                    (i * 0.15, SILENT),
                    (3.0, i - 38.0),
                    (3.0 - i * 0.15, SILENT),
                ]
            })
            .collect();
        let readings = readings(&tone(&parts));

        for i in 0..20 {
            let segment = after(6.0 * f64::from(i))..after(6.0 * f64::from(i + 1));
            let loudest = loudest(readings[segment].iter().map(|it| it.short_term_lufs));
            assert_lufs(loudest, f64::from(i) - 38.0, "short-term");
        }
    }

    /// EBU signal 14: a tone of 400 ms in every 800 ms, 1 dB louder and 20 ms later each time.
    #[test]
    fn the_momentary_loudness_follows_tones_of_400_milliseconds() {
        let segments = (0..20).map(f64::from);
        let parts: Vec<_> = segments
            .flat_map(|i| {
                [
                    (i * 0.02, SILENT),
                    (0.4, i - 38.0),
                    (0.4 - i * 0.02, SILENT),
                ]
            })
            .collect();
        let readings = readings(&tone(&parts));

        for i in 0..20 {
            let segment = after(0.8 * f64::from(i))..after(0.8 * f64::from(i + 1));
            let loudest = loudest(readings[segment].iter().map(|it| it.momentary_lufs));
            assert_lufs(loudest, f64::from(i) - 38.0, "momentary");
        }
    }

    /// The highest true peak per channel, in dBTP.
    fn highest_true_peak(mono: &[f64]) -> f64 {
        let peaks = readings(mono).into_iter().map(|it| it.true_peak);
        let highest = peaks.fold(0.0_f32, |highest, [left, right]| {
            assert_eq!(left, right);
            highest.max(left)
        });
        20.0 * f64::from(highest).log10()
    }

    fn tapered(sample_rate: u32, mut signal: Vec<f64>) -> Vec<f64> {
        let fade = sample_rate as usize / 100;
        let frames = signal.len();
        for frame in 0..fade {
            let gain = frame as f64 / fade as f64;
            signal[frame] *= gain;
            signal[frames - 1 - frame] *= gain;
        }
        signal
    }

    /// EBU signals 15 to 19: tones whose samples miss their peak.
    #[test]
    fn the_true_peak_is_that_between_the_samples() {
        for (frames_per_cycle, amplitude, phase_degrees, expected) in [
            (4.0, 0.50, 0.0_f64, -6.02),
            (4.0, 0.50, 45.0, -6.02),
            (6.0, 0.50, 60.0, -6.02),
            (8.0, 0.50, 67.5, -6.02),
            (4.0, 1.41, 45.0, 2.98),
        ] {
            let phase = phase_degrees.to_radians();
            let signal = (0..frames(1.0))
                .map(|frame| amplitude * (TAU * frame as f64 / frames_per_cycle + phase).sin())
                .collect();

            let dbtp = highest_true_peak(&tapered(SAMPLE_RATE, signal));

            println!("1/{frames_per_cycle} at {phase_degrees}: {dbtp:.3} dBTP, {expected}");
            assert!((dbtp - expected).abs() <= TOLERANCE);
        }
    }

    #[test]
    fn a_true_peak_stays_for_300_milliseconds() {
        let mut signal = vec![0.0; frames(1.0)];
        signal[0] = 0.5;
        let readings = readings(&signal);

        assert!(readings[55].true_peak[0] >= 0.5);
        assert_eq!(readings[57].true_peak, [0.0, 0.0]);
    }

    /// The time before the start counts as silence: a second of sound is a third of the 3 s.
    #[test]
    fn after_the_start_the_loudness_rises_until_its_window_is_full() {
        let readings = readings(&tone(&[(4.0, -20.0)]));

        assert_eq!(readings[0].momentary_lufs, None);
        let ten_steps_of_25 = -20.0 - 10.0 * 2.5_f64.log10();
        assert_lufs(
            readings[after(0.16)].momentary_lufs,
            ten_steps_of_25,
            "momentary",
        );
        assert_lufs(readings[after(0.42)].momentary_lufs, -20.0, "momentary");
        let a_third = -20.0 - 10.0 * 3_f64.log10();
        assert_lufs(readings[after(1.0)].short_term_lufs, a_third, "short-term");
        assert_lufs(readings[after(3.02)].short_term_lufs, -20.0, "short-term");
    }

    #[test]
    fn silence_and_what_is_softer_than_the_gate_have_no_loudness() {
        assert_eq!(
            *readings(&vec![0.0; frames(4.0)]).last().unwrap(),
            Loudness::default()
        );
        let soft = *readings(&tone(&[(4.0, -71.0)])).last().unwrap();
        assert_eq!((soft.momentary_lufs, soft.short_term_lufs), (None, None));
        assert!(soft.true_peak[0] > 0.0);
        let heard = *readings(&tone(&[(4.0, -69.0)])).last().unwrap();
        assert_lufs(heard.short_term_lufs, -69.0, "short-term");
    }

    #[test]
    fn the_loudness_is_gone_once_its_window_holds_only_silence() {
        let readings = readings(&tone(&[(4.0, -10.0), (4.0, SILENT)]));

        assert!(readings[after(4.38)].momentary_lufs.is_some());
        assert_eq!(readings[after(4.45)].momentary_lufs, None);
        assert!(readings[after(6.95)].short_term_lufs.is_some());
        assert_eq!(readings[after(7.05)].short_term_lufs, None);
    }

    #[test]
    fn a_damaged_sample_is_left_out_and_gone_with_its_block() {
        for damaged in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut meter = LoudnessMeter::new();
            for (index, mut block) in blocks(&tone(&[(8.0, -20.0)])).enumerate() {
                if index == 10 {
                    block[1][7] = damaged;
                }
                meter.push(&block);
                assert!(meter.read().true_peak.iter().all(|&peak| peak < 0.2));
            }

            assert_lufs(meter.read().momentary_lufs, -20.0, "momentary");
            assert_lufs(meter.read().short_term_lufs, -20.0, "short-term");
        }
    }

    /// As many as in the app.
    const TAP_BLOCKS: usize = 32;

    /// The publisher on a tap, and what it published last.
    struct Published {
        store: Arc<Store>,
        tap: TapHandle,
        next_frame: Box<dyn FnMut()>,
    }

    impl Published {
        fn new() -> Self {
            let store = Arc::new(Store::new(1));
            let (tap, reader) = tap_ring(TAP_BLOCKS);
            let next_frame = Box::new(master_loudness_publisher(Arc::clone(&store), reader));
            Self {
                store,
                tap,
                next_frame,
            }
        }

        fn play(&mut self, mono: &[f64]) {
            let mut writer = self.tap.writer();
            // Six blocks are 32 ms, about a frame.
            for frame in blocks(mono).collect::<Vec<_>>().chunks(6) {
                frame.iter().for_each(|block| writer.push(block));
                (self.next_frame)();
            }
        }

        fn loudness(&self) -> serde_json::Value {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap();
            let messages = runtime.block_on(self.store.subscribe(1).messages());
            let Some(StoreMessage::Snapshot { entries, .. }) = messages.first() else {
                panic!("a new subscription starts with a snapshot");
            };
            assert_eq!(entries.len(), 1);
            assert_eq!(
                (&*entries[0].instance, &*entries[0].interface),
                ("master", MASTER)
            );
            entries[0].state["loudness"].clone()
        }
    }

    fn assert_true_peak(loudness: &serde_json::Value, expected: f64) {
        for channel in 0..CHANNELS {
            let true_peak = loudness["truePeak"][channel].as_f64().unwrap();
            assert!((true_peak - expected).abs() < 0.001, "{true_peak}");
        }
    }

    fn silent() -> serde_json::Value {
        json!({"truePeak": [0.0, 0.0], "momentaryLufs": null, "shortTermLufs": null})
    }

    #[test]
    fn the_loudness_of_the_master_is_there_from_the_start_and_follows_the_tap() {
        let mut master = Published::new();
        assert_eq!(master.loudness(), silent());

        master.play(&tone(&[(4.0, -20.0)]));

        let loudness = master.loudness();
        assert_lufs(loudness["momentaryLufs"].as_f64(), -20.0, "momentary");
        assert_lufs(loudness["shortTermLufs"].as_f64(), -20.0, "short-term");
        assert_true_peak(&loudness, 0.1);
    }

    #[test]
    fn blocks_that_the_tap_dropped_leave_the_loudness_and_the_true_peak_as_they_were() {
        let mut master = Published::new();
        let signal = tone(&[(8.0, -20.0)]);
        let (before, mut rest) = signal.split_at(frames(4.0));
        master.play(before);
        let mut writer = master.tap.writer();

        // The tone jumps a third of a cycle for every block that is lost.
        for dropped in [1, 2, 200] {
            let (late, after) = rest.split_at((dropped + TAP_BLOCKS) * BLOCK_FRAMES);
            rest = after;
            blocks(late).for_each(|block| writer.push(&block));
            (master.next_frame)();

            let loudness = master.loudness();
            assert_lufs(loudness["momentaryLufs"].as_f64(), -20.0, "momentary");
            assert_lufs(loudness["shortTermLufs"].as_f64(), -20.0, "short-term");
            assert_true_peak(&loudness, 0.1);
        }
        master.play(rest);
        assert_lufs(
            master.loudness()["shortTermLufs"].as_f64(),
            -20.0,
            "short-term",
        );
    }

    #[test]
    fn frames_without_blocks_hold_the_loudness_and_then_it_starts_over() {
        let mut master = Published::new();
        master.play(&tone(&[(4.0, -20.0)]));
        let playing = master.loudness();

        for _ in 1..IDLE_FRAMES_BEFORE_SILENCE {
            (master.next_frame)();
            assert_eq!(master.loudness(), playing);
        }
        (master.next_frame)();
        assert_eq!(master.loudness(), silent());

        master.play(&tone(&[(1.0, -20.0)]));
        let a_third = -20.0 - 10.0 * 3_f64.log10();
        assert_lufs(
            master.loudness()["shortTermLufs"].as_f64(),
            a_third,
            "short-term",
        );
    }
}
