//! Loudness and true peak of a song, measured while the analysis pass decodes it.
//!
//! The loudness is that of ITU-R BS.1770 with the gates of EBU R 128, over the whole song. The
//! true peak is the highest level of the signal between its samples, found by oversampling.

use ebur128::{EbuR128, Error, Mode};

/// Frames in a block of [`TruePeakMeter`]. The filter that oversamples looks back over 23 frames
/// at most, so one block before another is all that it needs.
const BLOCK_FRAMES: usize = 32;

const BLOCK_SAMPLES: usize = 2 * BLOCK_FRAMES;

/// How many times louder than the loudest sample it looks at a sample can be after oversampling:
/// the sum of the filter's coefficients without their signs, rounded up.
fn largest_gain(sample_rate: u32) -> f64 {
    // Four samples of one below 96 kHz, and two of one above it.
    if sample_rate < 96_000 { 1.87 } else { 2.31 }
}

/// The loudness filter turns at 1,682 Hz, and audio with a sample rate below twice that has no such
/// tones. No real song has one that low.
const LOWEST_SAMPLE_RATE: u32 = 4_000;

/// A peak above this comes from a damaged sample, and then neither value says anything about the
/// song. Float files can really be above full scale, but +60 dBTP takes a thousand full-scale
/// tracks added up.
const HIGHEST_TRUE_PEAK_DBTP: f64 = 60.0;

/// How loud a song is. A value that can't be measured is absent, never infinite or NaN.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Loudness {
    /// Integrated loudness. `None` for a song that is shorter than 400 ms, the length of one
    /// measurement, or that never gets louder than -70 LUFS, or that has a damaged sample.
    pub integrated_lufs: Option<f64>,
    /// `None` for a song of digital silence, or one that has a damaged sample.
    pub true_peak_dbtp: Option<f64>,
}

/// Measures [`Loudness`] from decoded audio, packet by packet.
pub(crate) struct LoudnessMeter {
    /// `None` at a sample rate that can't be measured at.
    meters: Option<(EbuR128, TruePeakMeter)>,
}

impl LoudnessMeter {
    pub fn new(sample_rate: u32) -> Self {
        if sample_rate < LOWEST_SAMPLE_RATE {
            return Self { meters: None };
        }
        let integrated = EbuR128::new(2, sample_rate, Mode::I);
        let true_peak = TruePeakMeter::new(sample_rate);
        Self {
            meters: integrated.ok().zip(true_peak.ok()),
        }
    }

    /// Sets the rate of the samples from here on. The blocks that were measured still count. At a rate
    /// that can't be measured at, nothing is known about the song.
    pub fn set_rate(&mut self, sample_rate: u32) {
        self.meters = self.meters.take().and_then(|(mut integrated, true_peak)| {
            if sample_rate < LOWEST_SAMPLE_RATE {
                return None;
            }
            integrated.change_parameters(2, sample_rate).ok()?;
            Some((integrated, true_peak.at_rate(sample_rate).ok()?))
        });
    }

    /// Takes interleaved stereo.
    pub fn push(&mut self, stereo: &[f32]) {
        if let Some((integrated, true_peak)) = &mut self.meters {
            integrated.add_frames_f32(stereo).expect(STEREO);
            true_peak.push(stereo);
        }
    }

    pub fn finish(self) -> Loudness {
        let nothing = Loudness {
            integrated_lufs: None,
            true_peak_dbtp: None,
        };
        let Some((integrated, true_peak)) = self.meters else {
            return nothing;
        };
        let true_peak = 20.0 * true_peak.finish().log10();
        if !true_peak.is_finite() || true_peak > HIGHEST_TRUE_PEAK_DBTP {
            return nothing;
        }
        let integrated = integrated.loudness_global().expect("it measures loudness");
        Loudness {
            integrated_lufs: Some(integrated).filter(|lufs| lufs.is_finite()),
            true_peak_dbtp: Some(true_peak),
        }
    }
}

const STEREO: &str = "stereo samples in a stereo meter";

/// Finds the true peak without oversampling the whole song, which takes about as long as decoding
/// it. A block whose samples are too low to give a new peak is passed over, and most of them are.
struct TruePeakMeter {
    oversampler: EbuR128,
    largest_gain: f64,
    /// The last block that was handled, and the samples that wait for a full one.
    samples: Vec<f32>,
    /// The loudest sample of the last block that was handled.
    previous_loudest: f32,
    /// The oversampler has seen the last block that was handled.
    seen_previous: bool,
    highest: f64,
}

impl TruePeakMeter {
    fn new(sample_rate: u32) -> Result<Self, Error> {
        Ok(Self {
            oversampler: EbuR128::new(2, sample_rate, Mode::TRUE_PEAK)?,
            largest_gain: largest_gain(sample_rate),
            samples: vec![0.0; BLOCK_SAMPLES],
            previous_loudest: 0.0,
            seen_previous: true,
            highest: 0.0,
        })
    }

    /// For samples at another rate, which go on where the last ones end. So the first block of them
    /// doesn't come after silence, and only the block after it can be measured.
    fn at_rate(self, sample_rate: u32) -> Result<Self, Error> {
        Ok(Self {
            samples: Vec::new(),
            previous_loudest: f32::INFINITY,
            seen_previous: false,
            highest: self.highest,
            ..Self::new(sample_rate)?
        })
    }

    fn push(&mut self, stereo: &[f32]) {
        self.samples.extend_from_slice(stereo);
        let mut handled = 0;
        while self.samples.len() - handled >= 2 * BLOCK_SAMPLES {
            self.measure_block_after(handled);
            handled += BLOCK_SAMPLES;
        }
        self.samples.drain(..handled);
    }

    /// Measures the block that comes after the one at `previous` in the samples.
    fn measure_block_after(&mut self, previous: usize) {
        let (previous, block) =
            self.samples[previous..previous + 2 * BLOCK_SAMPLES].split_at(BLOCK_SAMPLES);
        let loudest = block
            .iter()
            .fold(0.0_f32, |loudest, sample| loudest.max(sample.abs()));
        let reach = f64::from(loudest.max(self.previous_loudest)) * self.largest_gain;
        self.previous_loudest = loudest;
        if reach <= self.highest {
            self.seen_previous = false;
            return;
        }
        if !self.seen_previous {
            self.oversampler.seed_frames_f32(previous).expect(STEREO);
            self.seen_previous = true;
        }
        self.oversampler.add_frames_f32(block).expect(STEREO);
        for channel in 0..2 {
            let peak = self.oversampler.true_peak(channel).expect(STEREO);
            self.highest = self.highest.max(peak);
        }
    }

    /// The true peak as a part of full scale, with silence after the song.
    fn finish(mut self) -> f64 {
        self.push(&[0.0; 2 * BLOCK_SAMPLES]);
        self.highest
    }
}

#[cfg(test)]
mod tests {
    use std::f64::consts::PI;

    use super::*;

    /// A tone in both channels, as the EBU describes its test signals.
    struct Tone {
        /// A part of the sample rate, or a frequency in Hz over it.
        cycles_per_frame: f64,
        amplitude: f64,
        phase_degrees: f64,
    }

    impl Tone {
        fn at(&self, frame: usize) -> f64 {
            let angle = 2.0 * PI * self.cycles_per_frame * frame as f64;
            self.amplitude * (angle + self.phase_degrees.to_radians()).sin()
        }
    }

    fn from_db(db: f64) -> f64 {
        10_f64.powf(db / 20.0)
    }

    fn in_both_channels(mono: impl IntoIterator<Item = f64>) -> Vec<f32> {
        mono.into_iter()
            .flat_map(|sample| [sample as f32, sample as f32])
            .collect()
    }

    /// The steps of a 1 kHz tone, each as `(seconds, dBFS)`.
    type Steps = [(f64, f64)];

    fn steps(sample_rate: u32, parts: &Steps) -> Vec<f32> {
        let mut stereo = Vec::new();
        for &(seconds, db) in parts {
            let tone = Tone {
                cycles_per_frame: 1_000.0 / f64::from(sample_rate),
                amplitude: from_db(db),
                phase_degrees: 0.0,
            };
            let frames = (seconds * f64::from(sample_rate)).round() as usize;
            stereo.extend(in_both_channels((0..frames).map(|frame| tone.at(frame))));
        }
        stereo
    }

    /// `signal` with a fade of 10 ms at both ends.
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

    fn measure(sample_rate: u32, stereo: &[f32]) -> Loudness {
        let mut meter = LoudnessMeter::new(sample_rate);
        for packet in stereo.chunks(2 * 1_152) {
            meter.push(packet);
        }
        meter.finish()
    }

    #[test]
    fn a_tone_is_as_loud_when_its_sample_rate_changes() {
        for rates in [[44_100, 48_000], [48_000, 22_050], [22_050, 96_000]] {
            let mut meter = LoudnessMeter::new(rates[0]);
            for sample_rate in rates {
                meter.set_rate(sample_rate);
                meter.push(&steps(sample_rate, &[(5.0, -23.0)]));
            }

            let loudness = meter.finish();

            let integrated = loudness.integrated_lufs.unwrap();
            assert!(
                (integrated + 23.0).abs() < 0.1,
                "{rates:?}: {integrated} LUFS"
            );
            let true_peak = loudness.true_peak_dbtp.unwrap();
            assert!(
                (true_peak + 23.0).abs() < 0.2,
                "{rates:?}: {true_peak} dBTP"
            );
        }
    }

    /// The signals of EBU Tech 3341 (2023), table 1, that give an integrated loudness and that a
    /// formula describes. 7 and 8 are recordings.
    #[test]
    fn the_loudness_is_that_of_the_ebu_test_signals() {
        let signals: [(u32, &Steps, f64); 5] = [
            (1, &[(20.0, -23.0)], -23.0),
            (2, &[(20.0, -33.0)], -33.0),
            (3, &[(10.0, -36.0), (60.0, -23.0), (10.0, -36.0)], -23.0),
            (
                4,
                &[
                    (10.0, -72.0),
                    (10.0, -36.0),
                    (60.0, -23.0),
                    (10.0, -36.0),
                    (10.0, -72.0),
                ],
                -23.0,
            ),
            (5, &[(20.0, -26.0), (20.1, -20.0), (20.0, -26.0)], -23.0),
        ];
        for sample_rate in [44_100, 48_000] {
            for (number, parts, expected) in signals {
                let lufs = measure(sample_rate, &steps(sample_rate, parts))
                    .integrated_lufs
                    .unwrap();

                assert!(
                    (lufs - expected).abs() <= 0.1,
                    "signal {number} at {sample_rate} Hz: {lufs} LUFS"
                );
            }
        }
    }

    /// ITU-R BS.1770: a 997 Hz sine at full scale in the left channel alone reads -3.01.
    #[test]
    fn a_full_scale_tone_in_one_channel_is_3_below_full_scale() {
        for sample_rate in [32_000, 44_100, 48_000, 96_000] {
            let tone = Tone {
                cycles_per_frame: 997.0 / f64::from(sample_rate),
                amplitude: 1.0,
                phase_degrees: 0.0,
            };
            let left_only: Vec<f32> = (0..5 * sample_rate as usize)
                .flat_map(|frame| [tone.at(frame) as f32, 0.0])
                .collect();

            let lufs = measure(sample_rate, &left_only).integrated_lufs.unwrap();

            assert!((lufs + 3.01).abs() <= 0.1, "{sample_rate} Hz: {lufs} LUFS");
        }
    }

    fn assert_true_peak(stereo: &[f32], expected: f64, signal: u32, sample_rate: u32) {
        let dbtp = measure(sample_rate, stereo).true_peak_dbtp.unwrap();

        // The tolerance of the EBU.
        assert!(
            (expected - 0.4..=expected + 0.2).contains(&dbtp),
            "signal {signal} at {sample_rate} Hz: {dbtp} dBTP"
        );
    }

    /// EBU Tech 3341 (2023), table 1, signals 15 to 19: tones whose samples miss their peak.
    #[test]
    fn the_true_peak_is_that_of_the_ebu_test_signals() {
        let signals = [
            (15, 4.0, 0.50, 0.0, -6.0),
            (16, 4.0, 0.50, 45.0, -6.0),
            (17, 6.0, 0.50, 60.0, -6.0),
            (18, 8.0, 0.50, 67.5, -6.0),
            (19, 4.0, 1.41, 45.0, 3.0),
        ];
        for sample_rate in [44_100, 48_000] {
            for (number, frames_per_cycle, amplitude, phase_degrees, expected) in signals {
                let tone = Tone {
                    cycles_per_frame: 1.0 / frames_per_cycle,
                    amplitude,
                    phase_degrees,
                };
                let frames = sample_rate as usize;
                let signal = tapered(sample_rate, (0..frames).map(|f| tone.at(f)).collect());

                let stereo = in_both_channels(signal);

                assert_true_peak(&stereo, expected, number, sample_rate);
            }
        }
    }

    /// EBU Tech 3341 (2023), table 1, signals 20 to 23: one loud cycle at a quarter of the sample
    /// rate in a tone at a sixth of it, made at four times the sample rate and taken down from
    /// there at each of the four offsets.
    #[test]
    fn the_true_peak_of_one_loud_cycle_is_found_at_every_offset() {
        const SAMPLE_RATE: u32 = 48_000;
        const FRAMES: usize = 24_000;
        let tone = Tone {
            cycles_per_frame: 1.0 / 24.0,
            amplitude: 0.5,
            phase_degrees: 0.0,
        };
        let loud_cycle = Tone {
            cycles_per_frame: 1.0 / 16.0,
            amplitude: 1.0,
            phase_degrees: 0.0,
        };
        // Both tones start a cycle here, and the loud one ends it 16 frames later.
        let loud_at = 24 * (2 * FRAMES / 24);
        let oversampled: Vec<f64> = (0..4 * FRAMES)
            .map(|frame| match frame.checked_sub(loud_at) {
                None => tone.at(frame),
                Some(into_loud) if into_loud < 16 => loud_cycle.at(into_loud),
                Some(into_loud) => tone.at(into_loud - 16),
            })
            .collect();
        let oversampled = tapered(4 * SAMPLE_RATE, oversampled);
        // A low-pass filter at half the sample rate: a sinc under a Hann window.
        let half_length = 256_i32;
        let low_pass: Vec<f64> = (-half_length..=half_length)
            .map(|tap| {
                let x = PI * f64::from(tap) / 4.0;
                let sinc = if tap == 0 { 1.0 } else { x.sin() / x };
                let window = 0.5 + 0.5 * (PI * f64::from(tap) / f64::from(half_length)).cos();
                0.25 * sinc * window
            })
            .collect();

        for (signal, offset) in (20..).zip(0..4) {
            let signal_frames = (offset..oversampled.len() - low_pass.len()).step_by(4);
            let stereo = in_both_channels(signal_frames.map(|start| {
                low_pass
                    .iter()
                    .zip(&oversampled[start..])
                    .map(|(tap, sample)| tap * sample)
                    .sum::<f64>()
            }));

            assert_true_peak(&stereo, 0.0, signal, SAMPLE_RATE);
        }
    }

    /// Random numbers from 0 to 1, the same ones for the same seed.
    fn random(seed: u32) -> impl FnMut() -> f32 {
        let mut state = seed;
        move || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as f32 / u32::MAX as f32
        }
    }

    /// Samples that go from plus to minus and back, so oversampling makes the highest peaks that
    /// it can wherever two in a row have the same sign. Every block has a level of its own.
    fn peaks_between_samples(seed: u32, frames: usize) -> Vec<f32> {
        let mut random = random(seed);
        let (mut level, mut sign) = (0.0, 1.0);
        (0..frames)
            .flat_map(|frame| {
                if frame % BLOCK_FRAMES == 0 {
                    level = random();
                }
                if random() > 0.1 {
                    sign = -sign;
                }
                [level * sign, 0.5 * level * sign]
            })
            .collect()
    }

    #[test]
    fn the_true_peak_is_the_same_as_when_every_block_is_oversampled() {
        for sample_rate in [44_100, 48_000, 96_000, 192_000] {
            for seed in 1..=300 {
                let song = peaks_between_samples(seed, 10 * seed as usize);
                let mut every_block = EbuR128::new(2, sample_rate, Mode::TRUE_PEAK).unwrap();
                every_block.add_frames_f32(&song).unwrap();
                every_block
                    .add_frames_f32(&[0.0; 2 * BLOCK_SAMPLES])
                    .unwrap();
                let highest = every_block.true_peak(0).unwrap();

                for packet_frames in [1, 50, 1_152] {
                    let mut meter = LoudnessMeter::new(sample_rate);
                    for packet in song.chunks(2 * packet_frames) {
                        meter.push(packet);
                    }

                    assert_eq!(
                        meter.finish().true_peak_dbtp,
                        Some(20.0 * highest.log10()),
                        "seed {seed} at {sample_rate} Hz in packets of {packet_frames}"
                    );
                }
            }
        }
    }

    #[test]
    fn silence_has_no_loudness_and_no_true_peak() {
        assert_eq!(
            measure(48_000, &vec![0.0; 2 * 48_000 * 5]),
            Loudness {
                integrated_lufs: None,
                true_peak_dbtp: None
            }
        );
    }

    #[test]
    fn a_song_below_the_gate_has_a_true_peak_and_no_loudness() {
        let loudness = measure(48_000, &steps(48_000, &[(5.0, -80.0)]));

        assert_eq!(loudness.integrated_lufs, None);
        assert!((loudness.true_peak_dbtp.unwrap() + 80.0).abs() < 0.1);
    }

    #[test]
    fn a_song_shorter_than_one_measurement_has_a_true_peak_and_no_loudness() {
        let short = measure(48_000, &steps(48_000, &[(0.399, -20.0)]));

        assert_eq!(short.integrated_lufs, None);
        assert!((short.true_peak_dbtp.unwrap() + 20.0).abs() < 0.2);
    }

    #[test]
    fn a_song_of_one_measurement_has_a_loudness() {
        for seconds in [0.4, 1.0, 2.9] {
            let lufs = measure(48_000, &steps(48_000, &[(seconds, -20.0)]))
                .integrated_lufs
                .unwrap();

            assert!((lufs + 20.0).abs() < 0.2, "{seconds} s: {lufs} LUFS");
        }
    }

    #[test]
    fn a_song_with_samples_that_are_no_numbers_gets_only_values_that_are() {
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::MAX] {
            let mut song = steps(48_000, &[(2.0, -20.0)]);
            song[48_000] = bad;

            let loudness = measure(48_000, &song);

            assert!(loudness.integrated_lufs.is_none_or(f64::is_finite));
            assert!(loudness.true_peak_dbtp.is_none_or(f64::is_finite));
        }
    }

    #[test]
    fn a_song_with_a_damaged_sample_has_no_loudness_and_no_true_peak() {
        for damaged in [1e30, -1e30, f32::MAX, 2_000.0, f32::INFINITY] {
            let mut song = steps(48_000, &[(2.0, -20.0)]);
            song[48_000] = damaged;

            assert_eq!(
                measure(48_000, &song),
                Loudness {
                    integrated_lufs: None,
                    true_peak_dbtp: None
                },
                "{damaged}"
            );
        }
    }

    #[test]
    fn a_float_song_far_above_full_scale_has_its_values() {
        let loudness = measure(48_000, &steps(48_000, &[(2.0, 50.0)]));

        assert!((loudness.integrated_lufs.unwrap() - 50.0).abs() < 0.1);
        assert!((loudness.true_peak_dbtp.unwrap() - 50.0).abs() < 0.1);
    }

    #[test]
    fn a_sample_rate_that_no_song_has_gives_only_values_that_are_numbers() {
        let song = peaks_between_samples(1, 20_000);
        for sample_rate in [
            1,
            16,
            3_364,
            3_999,
            4_000,
            8_005,
            768_000,
            4_000_000,
            u32::MAX,
        ] {
            let loudness = measure(sample_rate, &song);

            assert!(loudness.integrated_lufs.is_none_or(f64::is_finite));
            assert!(loudness.true_peak_dbtp.is_none_or(f64::is_finite));
        }
    }
}
