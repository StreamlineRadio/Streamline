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
/// The ratio of 768 kHz. Only a broken file has more, and its chunks would take too much memory.
const HIGHEST_RATIO: u32 = 16;

/// 120 dB over full scale. The sums of the resampler stay far below what an `f32` can hold.
const LOUDEST_SAMPLE: f32 = 1e6;

/// Turns decoded audio into the engine format: 48 kHz interleaved stereo.
pub struct ToEngineFormat {
    resampler: Option<Resampling>,
}

struct Resampling {
    resampler: Fft<f32>,
    source_rate: u32,
    /// Stereo at the source rate, waiting for a full chunk.
    input: Vec<f32>,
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
    pub fn in_chunks_of(chunk_frames: usize, sample_rate: u32) -> ToEngineFormat {
        if sample_rate == ENGINE_SAMPLE_RATE {
            return ToEngineFormat { resampler: None };
        }
        let blocks = (chunk_frames / BLOCK_FRAMES).max(1);
        let ratio = sample_rate.div_ceil(ENGINE_SAMPLE_RATE).min(HIGHEST_RATIO) as usize;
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
        ToEngineFormat {
            resampler: Some(Resampling {
                resampler,
                source_rate: sample_rate,
                input: Vec::new(),
                chunk,
                delay_left,
                frames_in: 0,
                frames_out: 0,
            }),
        }
    }

    /// Takes interleaved samples with `channels` channels and appends what is ready to `out`. A sample
    /// that is not a number, or infinite, becomes silence, and one beyond `LOUDEST_SAMPLE` gets that
    /// loudness. So what comes out is always a number.
    pub fn push(&mut self, samples: &[f32], channels: usize, out: &mut Vec<f32>) {
        let Some(resampling) = &mut self.resampler else {
            append_playable(samples, channels, out);
            return;
        };
        append_playable(samples, channels, &mut resampling.input);
        resampling.frames_in += (samples.len() / channels) as u64;
        let chunk_frames = resampling.resampler.input_frames_next();
        let mut offset = 0;
        while resampling.input.len() / 2 - offset >= chunk_frames {
            offset += resampling.process(offset, None, out);
        }
        resampling.input.drain(..2 * offset);
    }

    /// Appends the rest at the end of the audio, so it comes out as long as it went in. Take a new
    /// one for what comes after that.
    pub fn finish(&mut self, out: &mut Vec<f32>) {
        let Some(resampling) = &mut self.resampler else {
            return;
        };
        let expected = (resampling.frames_in * u64::from(ENGINE_SAMPLE_RATE))
            .div_ceil(u64::from(resampling.source_rate));
        let mut left = resampling.input.len() / 2;
        while resampling.frames_out < expected {
            resampling.process(0, Some(left), out);
            left = 0;
        }
        let extra = resampling.frames_out - expected;
        out.truncate(out.len() - 2 * extra as usize);
        resampling.frames_out = expected;
        resampling.input.clear();
    }
}

impl Resampling {
    /// Resamples one chunk from `offset` frames into the input. Returns the input frames used.
    fn process(&mut self, offset: usize, partial: Option<usize>, out: &mut Vec<f32>) -> usize {
        let input_frames = self.input.len() / 2;
        let input = InterleavedSlice::new(&self.input, 2, input_frames).expect("stereo input");
        let output_frames = self.chunk.len() / 2;
        let mut output =
            InterleavedSlice::new_mut(&mut self.chunk, 2, output_frames).expect("stereo output");
        let indexing = Indexing {
            input_offset: offset,
            partial_len: partial,
            ..Indexing::default()
        };
        let (frames_read, frames_written) = self
            .resampler
            .process_into_buffer(&input, &mut output, Some(&indexing))
            .expect("buffers sized for the resampler");
        let skipped = frames_written.min(self.delay_left);
        self.delay_left -= skipped;
        out.extend_from_slice(&self.chunk[2 * skipped..2 * frames_written]);
        self.frames_out += (frames_written - skipped) as u64;
        frames_read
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
    fn a_rate_that_no_song_has_does_not_take_more_and_more_memory() {
        let converter = ToEngineFormat::new(48_000_000);
        let chunk_frames = converter.resampler.unwrap().resampler.input_frames_next();
        assert!(chunk_frames < 20_000, "{chunk_frames} frames");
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
