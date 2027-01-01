use audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Fft, FixedSync, Indexing, Resampler, WindowFunction};

use crate::ENGINE_SAMPLE_RATE;

const CHUNK_FRAMES: usize = 1_024;
/// The filter works on blocks, and the shorter a block lasts, the more treble it takes away. This
/// many frames is enough up to 48 kHz.
const BLOCK_FRAMES: usize = 256;
/// Above 48 kHz a block has this many frames for each time that 48 kHz goes into the rate, rounded
/// up. With 288 the middle of a block is a whole frame at all the usual rates, so the sound stays
/// in its place.
const HIGH_RATE_BLOCK_FRAMES: usize = 288;

/// 120 dB over full scale. The sums of the resampler stay far below what an `f32` can hold.
const LOUDEST_SAMPLE: f32 = 1e6;

/// Turns decoded audio into the engine format: 48 kHz interleaved stereo.
pub struct ToEngineFormat {
    /// `None` at the rate of the engine.
    resampler: Option<Resampling>,
    sample_rate: u32,
    /// Something went in.
    started: bool,
    /// How much longer what went in was than what came out, in frames of the engine, up to the last
    /// change of the rate. Less than one, so the sound doesn't get behind.
    owed: f64,
}

struct Resampling {
    resampler: Fft<f32>,
    source_rate: u32,
    /// Stereo at the source rate: the last frames that were handled, and the ones that wait for a full
    /// chunk.
    input: Vec<f32>,
    /// How many frames of `input` are handled.
    handled: usize,
    /// How many frames before and after a moment the sound at that moment is made of.
    reach: usize,
    /// There is sound at another rate before the first frame that goes in.
    goes_on: bool,
    chunk: Vec<f32>,
    delay_left: usize,
    frames_in: u64,
    frames_out: u64,
}

impl ToEngineFormat {
    pub(crate) fn new(sample_rate: u32) -> ToEngineFormat {
        ToEngineFormat::in_chunks_of(CHUNK_FRAMES, sample_rate)
    }

    /// Takes audio in once there are `chunk_frames` frames of it, so a small chunk gives its sound
    /// sooner. Below 256 the sound loses treble. Above 48 kHz a chunk has more frames, so that it
    /// lasts about as long. A rate that has little in common with 48,000 comes out in larger pieces
    /// than the chunk, of up to a second.
    ///
    /// A higher rate takes more memory, so the caller has to refuse one that no song has.
    pub fn in_chunks_of(chunk_frames: usize, sample_rate: u32) -> ToEngineFormat {
        if sample_rate == ENGINE_SAMPLE_RATE {
            return ToEngineFormat {
                resampler: None,
                sample_rate,
                started: false,
                owed: 0.0,
            };
        }
        let blocks = (chunk_frames / BLOCK_FRAMES).max(1);
        let ratio = sample_rate.div_ceil(ENGINE_SAMPLE_RATE) as usize;
        let chunk_frames = if ratio == 1 {
            chunk_frames
        } else {
            blocks * ratio * HIGH_RATE_BLOCK_FRAMES
        };
        let resampler = Fft::new_custom(
            sample_rate as usize,
            ENGINE_SAMPLE_RATE as usize,
            chunk_frames,
            blocks,
            2,
            WindowFunction::BlackmanHarris2,
            FixedSync::Input,
        )
        .expect("both rates are above zero");
        let chunk = vec![0.0; 2 * resampler.output_frames_max()];
        let delay_left = resampler.output_delay();
        let reach = (delay_left * sample_rate as usize).div_ceil(ENGINE_SAMPLE_RATE as usize);
        ToEngineFormat {
            resampler: Some(Resampling {
                resampler,
                source_rate: sample_rate,
                input: Vec::new(),
                handled: 0,
                reach,
                goes_on: false,
                chunk,
                delay_left,
                frames_in: 0,
                frames_out: 0,
            }),
            sample_rate,
            started: false,
            owed: 0.0,
        }
    }

    /// Takes interleaved samples with `channels` channels and appends what is ready to `out`. A sample
    /// that is not a number, or infinite, becomes silence, and one beyond `LOUDEST_SAMPLE` gets that
    /// loudness. So what comes out is always a number.
    pub fn push(&mut self, samples: &[f32], channels: usize, out: &mut Vec<f32>) {
        self.started |= !samples.is_empty();
        let Some(resampling) = &mut self.resampler else {
            append_playable(samples, channels, out);
            return;
        };
        append_playable(samples, channels, &mut resampling.input);
        resampling.frames_in += (samples.len() / channels) as u64;
        if resampling.goes_on && !resampling.input.is_empty() {
            resampling.goes_on = false;
            resampling.extend_start();
        }
        while resampling.waiting() >= resampling.resampler.input_frames_next() {
            resampling.process(None, out);
        }
        let not_needed = resampling.handled.saturating_sub(resampling.reach);
        resampling.input.drain(..2 * not_needed);
        resampling.handled -= not_needed;
    }

    /// Appends the rest at the end of the audio, so it comes out as long as it went in. Take a new
    /// one for what comes after that.
    pub fn finish(&mut self, out: &mut Vec<f32>) {
        if let Some(resampling) = &mut self.resampler {
            let end = self.owed + resampling.frames_due();
            resampling.finish(end.ceil() as u64, out);
        }
    }

    /// Sets the rate of what goes in next, which goes on where the audio so far ends. At another rate
    /// than before, the rest of that audio comes out first.
    pub(crate) fn set_rate(&mut self, sample_rate: u32, out: &mut Vec<f32>) {
        if sample_rate == self.sample_rate {
            return;
        }
        let mut owed = self.owed;
        if let Some(resampling) = &mut self.resampler {
            let end = owed + resampling.frames_due();
            let frames = end.round().max(0.0);
            resampling.extend_end();
            resampling.finish(frames as u64, out);
            owed = end - frames;
        }
        let goes_on = self.started;
        *self = ToEngineFormat::new(sample_rate);
        self.owed = owed;
        if let Some(resampling) = &mut self.resampler {
            resampling.goes_on = goes_on;
        }
    }
}

impl Resampling {
    /// How many frames wait for a full chunk.
    fn waiting(&self) -> usize {
        self.input.len() / 2 - self.handled
    }

    /// How many frames of the engine last as long as what went in.
    fn frames_due(&self) -> f64 {
        self.frames_in as f64 * f64::from(ENGINE_SAMPLE_RATE) / f64::from(self.source_rate)
    }

    /// Puts sound before the first frame. Without it, the sound would start from silence, and that is
    /// a click where it goes on from the sound before it. What it is made of is the mirror image of
    /// what comes after it, turned around that frame, so there is no bend either.
    fn extend_start(&mut self) {
        let (frames, _) = self.input.as_chunks::<2>();
        // Only a multiple of this takes a whole number of frames out.
        let step = self.source_rate / greatest_common_divisor(self.source_rate, ENGINE_SAMPLE_RATE);
        let count = self.reach.next_multiple_of(step as usize);
        let before = (1..=count).rev().flat_map(|distance| {
            let mirrored = frames[distance.min(frames.len() - 1)];
            [0, 1].map(|channel| 2.0 * frames[0][channel] - mirrored[channel])
        });
        let extended = before.chain(self.input.iter().copied()).collect();
        self.input = extended;
        self.delay_left += count * ENGINE_SAMPLE_RATE as usize / self.source_rate as usize;
    }

    /// The same after the last frame.
    fn extend_end(&mut self) {
        let (frames, _) = self.input.as_chunks::<2>();
        let Some(last) = frames.len().checked_sub(1) else {
            return;
        };
        let after: Vec<f32> = (1..=self.reach)
            .flat_map(|distance| {
                let mirrored = frames[last.saturating_sub(distance)];
                [0, 1].map(|channel| 2.0 * frames[last][channel] - mirrored[channel])
            })
            .collect();
        self.input.extend(after);
    }

    /// Appends the rest, so that `expected` frames have come out.
    fn finish(&mut self, expected: u64, out: &mut Vec<f32>) {
        while self.frames_out < expected {
            let waiting = self.waiting();
            let is_full_chunk = waiting >= self.resampler.input_frames_next();
            self.process((!is_full_chunk).then_some(waiting), out);
        }
        let extra = self.frames_out - expected;
        out.truncate(out.len() - 2 * extra as usize);
        self.frames_out = expected;
        self.input.clear();
        self.handled = 0;
    }

    /// Resamples the next chunk, or with `partial` a chunk of that many frames and silence.
    fn process(&mut self, partial: Option<usize>, out: &mut Vec<f32>) {
        let waiting = self.waiting();
        let input_frames = self.input.len() / 2;
        let input = InterleavedSlice::new(&self.input, 2, input_frames).expect("stereo input");
        let output_frames = self.chunk.len() / 2;
        let mut output =
            InterleavedSlice::new_mut(&mut self.chunk, 2, output_frames).expect("stereo output");
        let indexing = Indexing {
            input_offset: self.handled,
            partial_len: partial,
            ..Indexing::default()
        };
        let (frames_read, frames_written) = self
            .resampler
            .process_into_buffer(&input, &mut output, Some(&indexing))
            .expect("buffers sized for the resampler");
        self.handled += frames_read.min(waiting);
        let skipped = frames_written.min(self.delay_left);
        self.delay_left -= skipped;
        out.extend_from_slice(&self.chunk[2 * skipped..2 * frames_written]);
        self.frames_out += (frames_written - skipped) as u64;
    }
}

fn greatest_common_divisor(a: u32, b: u32) -> u32 {
    if b == 0 {
        a
    } else {
        greatest_common_divisor(b, a % b)
    }
}

/// Like `append_stereo`, without the samples that would break the resampler, which panics on them.
fn append_playable(samples: &[f32], channels: usize, out: &mut Vec<f32>) {
    let start = out.len();
    append_stereo(samples, channels, out);
    for sample in &mut out[start..] {
        *sample = if sample.is_finite() {
            sample.clamp(-LOUDEST_SAMPLE, LOUDEST_SAMPLE)
        } else {
            0.0
        };
    }
}

/// Appends the two channels that a deck plays of interleaved samples with `channels` channels.
pub(crate) fn append_stereo(samples: &[f32], channels: usize, out: &mut Vec<f32>) {
    match channels {
        2 => out.extend_from_slice(samples),
        1 => out.extend(samples.iter().flat_map(|value| [*value, *value])),
        _ => out.extend(
            samples
                .chunks_exact(channels)
                .flat_map(|frame| [frame[0], frame[1]]),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(sample_rate: u32, frequency: f32, frames: usize, channels: usize) -> Vec<f32> {
        (0..frames)
            .flat_map(|frame| {
                let phase = frame as f32 * frequency / sample_rate as f32;
                let value = (phase * std::f32::consts::TAU).sin() * 0.5;
                std::iter::repeat_n(value, channels)
            })
            .collect()
    }

    fn convert(sample_rate: u32, samples: &[f32], channels: usize, push_frames: usize) -> Vec<f32> {
        let mut converter = ToEngineFormat::new(sample_rate);
        let mut out = Vec::new();
        for chunk in samples.chunks(push_frames * channels) {
            converter.push(chunk, channels, &mut out);
        }
        converter.finish(&mut out);
        out
    }

    fn zero_crossings(left_channel: impl Iterator<Item = f32>) -> usize {
        let mut previous = 0.0_f32;
        let mut crossings = 0;
        for value in left_channel {
            if previous < 0.0 && value >= 0.0 {
                crossings += 1;
            }
            previous = value;
        }
        crossings
    }

    #[test]
    fn engine_rate_stereo_passes_through_unchanged() {
        let samples = sine(ENGINE_SAMPLE_RATE, 440.0, 10_000, 2);
        assert_eq!(convert(ENGINE_SAMPLE_RATE, &samples, 2, 1_152), samples);
    }

    #[test]
    fn a_smaller_chunk_gives_the_same_sound_sooner() {
        let samples = sine(44_100, 1_000.0, 5_000, 2);
        let mut converter = ToEngineFormat::in_chunks_of(256, 44_100);
        let mut out = Vec::new();

        converter.push(&samples[..2 * 512], 2, &mut out);
        assert_eq!(out.len(), 2 * (320 - 160));
        converter.push(&samples[2 * 512..], 2, &mut out);
        converter.finish(&mut out);

        assert_eq!(out, convert(44_100, &samples, 2, 1_152));
    }

    #[test]
    fn a_broken_sample_does_not_break_the_ones_after_it() {
        for sample_rate in [44_100, 45_423, ENGINE_SAMPLE_RATE] {
            let clean = sine(sample_rate, 1_000.0, 3 * sample_rate as usize, 2);
            for broken in [f32::NAN, f32::INFINITY, f32::MAX] {
                let mut samples = clean.clone();
                samples[2_000..2_006]
                    .copy_from_slice(&[broken, -broken, -broken, broken, 0.0, 0.0]);

                let heard = convert(sample_rate, &samples, 2, 1_152);

                assert!(heard.iter().all(|sample| sample.is_finite()));
                let expected = convert(sample_rate, &clean, 2, 1_152);
                // It takes in up to a second at a time.
                assert_eq!(heard[4 * 48_000..], expected[4 * 48_000..]);
            }
        }
    }

    #[test]
    fn mono_goes_to_both_channels() {
        let samples = sine(ENGINE_SAMPLE_RATE, 440.0, 1_000, 1);
        let out = convert(ENGINE_SAMPLE_RATE, &samples, 1, 256);
        assert_eq!(out.len(), 2_000);
        for (frame, value) in out.as_chunks::<2>().0.iter().zip(&samples) {
            assert_eq!(*frame, [*value, *value]);
        }
    }

    #[test]
    fn more_than_two_channels_keep_the_front_pair() {
        let samples: Vec<f32> = (0..600).map(|sample| (sample % 6) as f32).collect();
        let out = convert(ENGINE_SAMPLE_RATE, &samples, 6, 64);
        assert_eq!(out.len(), 200);
        assert!(
            out.as_chunks::<2>()
                .0
                .iter()
                .all(|frame| *frame == [0.0, 1.0])
        );
    }

    #[test]
    fn resamples_44_1_khz_to_48_khz_with_the_same_length_and_pitch() {
        let samples = sine(44_100, 1_000.0, 44_100, 2);
        let out = convert(44_100, &samples, 2, 1_152);
        assert_eq!(out.len(), 2 * 48_000);
        let crossings = zero_crossings(out.iter().step_by(2).copied());
        assert!((999..=1_001).contains(&crossings), "{crossings} cycles");
        let middle = &out[2 * 20_000..2 * 28_000];
        let peak = middle
            .iter()
            .fold(0.0_f32, |peak, value| peak.max(value.abs()));
        assert!((0.49..0.51).contains(&peak), "peak {peak}");
    }

    /// The song has a tone in it, and so does what the engine gets, as loud and in the same place. A
    /// tone that is too high for 48 kHz is gone, and doesn't come back as a lower one.
    fn assert_keeps_its_treble(sample_rate: u32) {
        let tones = [
            1_000.0, 15_000.0, 18_000.0, 20_000.0, 22_000.0, 25_000.0, 28_000.0, 30_000.0, 40_000.0,
        ];
        for tone in tones {
            for chunk_frames in [256, CHUNK_FRAMES] {
                let mut converter = ToEngineFormat::in_chunks_of(chunk_frames, sample_rate);
                let mut heard = Vec::new();
                converter.push(&exact_sine(sample_rate, tone), 2, &mut heard);
                converter.finish(&mut heard);

                let expected = exact_sine(ENGINE_SAMPLE_RATE, tone);
                assert_eq!(heard.len(), expected.len());
                for sample in 2 * 2_000..2 * 7_600 {
                    let expected = if tone < 24_000.0 {
                        expected[sample]
                    } else {
                        0.0
                    };
                    assert!(
                        (heard[sample] - expected).abs() < 0.0005,
                        "{tone} Hz in chunks of {chunk_frames}: {} in sample {sample}, not {expected}",
                        heard[sample]
                    );
                }
            }
        }
    }

    /// 200 ms in stereo. The phase is an `f64`, since an `f32` is too coarse for the high tones.
    fn exact_sine(sample_rate: u32, frequency: f64) -> Vec<f32> {
        (0..sample_rate / 5)
            .flat_map(|frame| {
                let phase = f64::from(frame) * frequency / f64::from(sample_rate);
                [((phase * std::f64::consts::TAU).sin() * 0.5) as f32; 2]
            })
            .collect()
    }

    #[test]
    fn a_song_of_64_khz_keeps_its_treble() {
        assert_keeps_its_treble(64_000);
    }

    #[test]
    fn a_song_of_88_2_khz_keeps_its_treble() {
        assert_keeps_its_treble(88_200);
    }

    #[test]
    fn a_song_of_96_khz_keeps_its_treble() {
        assert_keeps_its_treble(96_000);
    }

    #[test]
    fn a_song_of_176_4_khz_keeps_its_treble() {
        assert_keeps_its_treble(176_400);
    }

    #[test]
    fn a_song_of_192_khz_keeps_its_treble() {
        assert_keeps_its_treble(192_000);
    }

    #[test]
    fn a_song_of_352_8_khz_keeps_its_treble() {
        assert_keeps_its_treble(352_800);
    }

    #[test]
    fn a_song_of_384_khz_keeps_its_treble() {
        assert_keeps_its_treble(384_000);
    }

    #[test]
    fn a_tone_goes_on_without_a_click_when_the_rate_changes() {
        const TONE: f64 = 440.0;
        for rates in [
            [44_100, 48_000, 44_100],
            [48_000, 22_050, 48_000],
            [22_050, 96_000, 11_025],
            [32_000, 44_100, 8_000],
        ] {
            let mut converter = ToEngineFormat::new(rates[0]);
            let mut out = Vec::new();
            let mut seconds = 0.0;
            for (sample_rate, frames) in rates.into_iter().zip([10_007, 12_345, 9_001]) {
                let samples: Vec<f32> = (0..frames)
                    .map(|frame| {
                        let at = seconds + f64::from(frame) / f64::from(sample_rate);
                        (at * TONE * std::f64::consts::TAU).sin() as f32 * 0.5
                    })
                    .collect();
                converter.set_rate(sample_rate, &mut out);
                for packet in samples.chunks(1_152) {
                    converter.push(packet, 1, &mut out);
                }
                seconds += f64::from(frames) / f64::from(sample_rate);
            }
            converter.finish(&mut out);

            let length = seconds * f64::from(ENGINE_SAMPLE_RATE);
            let heard = out.len() / 2;
            assert!(
                (heard as f64 - length).abs() <= 1.0,
                "{rates:?}: {heard} frames of {length}"
            );
            // The sound starts and ends in silence, and the resampler rounds that off.
            for (frame, [left, _]) in out.as_chunks::<2>().0[..heard - 300].iter().enumerate() {
                let at = frame as f64 / f64::from(ENGINE_SAMPLE_RATE);
                let expected = (at * TONE * std::f64::consts::TAU).sin() as f32 * 0.5;
                assert!(
                    frame < 300 || (left - expected).abs() < 0.02,
                    "{rates:?}: {left} at {at} s, not {expected}"
                );
            }
        }
    }

    #[test]
    fn many_changes_of_the_rate_keep_the_sound_in_its_place() {
        let mut converter = ToEngineFormat::new(44_100);
        let mut out = Vec::new();
        let mut seconds = 0.0;
        for number in 0..300 {
            let sample_rate = [44_100, 48_000, 22_050][number % 3];
            converter.set_rate(sample_rate, &mut out);
            converter.push(&[0.1; 2 * 1_001], 2, &mut out);
            seconds += 1_001.0 / f64::from(sample_rate);
        }
        converter.finish(&mut out);

        let heard = out.len() as f64 / 2.0;
        let length = seconds * f64::from(ENGINE_SAMPLE_RATE);
        assert!((heard - length).abs() <= 1.0, "{heard} frames of {length}");
    }

    #[test]
    fn resampled_output_starts_without_the_resampler_delay() {
        let mut samples = vec![0.0; 2 * 4_410];
        samples.extend(std::iter::repeat_n(0.5, 2 * 4_410));
        let out = convert(44_100, &samples, 2, 1_024);
        let first_loud = out.iter().step_by(2).position(|left| *left > 0.25).unwrap();
        assert!(
            (4_790..=4_810).contains(&first_loud),
            "step at {first_loud}"
        );
    }
}
