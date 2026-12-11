//! Turns the engine's 48 kHz stereo into the format a codec takes. Runs on the encoder thread.

use std::io;

use audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Fft, FixedSync, Indexing, Resampler, WindowFunction};

use crate::encoder::{INPUT_CHANNELS, INPUT_SAMPLE_RATE};

const CHUNK_FRAMES: usize = 4_096;

/// The interleaved f32 PCM a codec takes in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PcmFormat {
    pub sample_rate: u32,
    /// 1 or 2.
    pub channels: usize,
}

/// Downmixes to mono when asked to, then resamples. Stereo at 48 kHz passes through.
pub(crate) struct Converter {
    channels: usize,
    resampling: Option<Resampling>,
}

struct Resampling {
    resampler: Fft<f32>,
    output_rate: u32,
    /// Downmixed audio at 48 kHz, waiting for a full chunk.
    input: Vec<f32>,
    chunk: Vec<f32>,
    delay_left: usize,
    frames_in: u64,
    frames_out: u64,
}

impl Converter {
    pub fn new(format: PcmFormat) -> io::Result<Converter> {
        if !(1..=INPUT_CHANNELS).contains(&format.channels) {
            return Err(invalid_input(format!(
                "{} channels is not supported, use 1 or 2",
                format.channels
            )));
        }
        let resampling = if format.sample_rate == INPUT_SAMPLE_RATE {
            None
        } else {
            // One FFT block per chunk (the `1`). `Fft::new` cuts a chunk into blocks of about 256
            // frames, and the anti-aliasing filter of a block that small is already 3.7 dB down at
            // 90% of the new Nyquist frequency at 22.05 kHz. A block of 4,098 to 4,160 frames stays
            // flat to 98%.
            let resampler = Fft::new_custom(
                INPUT_SAMPLE_RATE as usize,
                format.sample_rate as usize,
                CHUNK_FRAMES,
                1,
                format.channels,
                WindowFunction::BlackmanHarris2,
                FixedSync::Input,
            )
            .map_err(|err| invalid_input(format!("{} Hz: {err}", format.sample_rate)))?;
            Some(Resampling {
                chunk: vec![0.0; format.channels * resampler.output_frames_max()],
                delay_left: resampler.output_delay(),
                resampler,
                output_rate: format.sample_rate,
                input: Vec::new(),
                frames_in: 0,
                frames_out: 0,
            })
        };
        Ok(Converter {
            channels: format.channels,
            resampling,
        })
    }

    /// Takes 48 kHz interleaved stereo and appends what is ready in the output format to `out`.
    pub fn convert(&mut self, pcm: &[f32], out: &mut Vec<f32>) {
        let Some(resampling) = &mut self.resampling else {
            append_downmixed(pcm, self.channels, out);
            return;
        };
        append_downmixed(pcm, self.channels, &mut resampling.input);
        resampling.frames_in += (pcm.len() / INPUT_CHANNELS) as u64;
        let chunk_frames = resampling.resampler.input_frames_next();
        let mut offset = 0;
        while resampling.input.len() / self.channels - offset >= chunk_frames {
            offset += resampling.process(self.channels, offset, None, out);
        }
        resampling.input.drain(..self.channels * offset);
    }

    /// Appends the audio the resampler still holds, so the output is as long as the input was.
    pub fn finish(&mut self, out: &mut Vec<f32>) {
        let Some(resampling) = &mut self.resampling else {
            return;
        };
        let expected = (resampling.frames_in * u64::from(resampling.output_rate))
            .div_ceil(u64::from(INPUT_SAMPLE_RATE));
        let mut frames_left = resampling.input.len() / self.channels;
        while resampling.frames_out < expected {
            resampling.process(self.channels, 0, Some(frames_left), out);
            frames_left = 0;
        }
        let extra = resampling.frames_out - expected;
        out.truncate(out.len() - self.channels * extra as usize);
        resampling.frames_out = expected;
        resampling.input.clear();
    }
}

impl Resampling {
    /// Resamples one chunk from `offset` frames into the input. Returns the input frames used.
    fn process(
        &mut self,
        channels: usize,
        offset: usize,
        partial: Option<usize>,
        out: &mut Vec<f32>,
    ) -> usize {
        let input_frames = self.input.len() / channels;
        let input =
            InterleavedSlice::new(&self.input, channels, input_frames).expect("whole frames");
        let output_frames = self.chunk.len() / channels;
        let mut output = InterleavedSlice::new_mut(&mut self.chunk, channels, output_frames)
            .expect("whole frames");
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
        out.extend_from_slice(&self.chunk[channels * skipped..channels * frames_written]);
        self.frames_out += (frames_written - skipped) as u64;
        frames_read
    }
}

fn append_downmixed(pcm: &[f32], channels: usize, out: &mut Vec<f32>) {
    if channels == INPUT_CHANNELS {
        out.extend_from_slice(pcm);
    } else {
        out.extend(
            pcm.as_chunks::<INPUT_CHANNELS>()
                .0
                .iter()
                .map(|[left, right]| (left + right) * 0.5),
        );
    }
}

fn invalid_input(message: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

#[cfg(test)]
mod tests {
    use std::f64::consts::TAU;

    use super::*;
    use crate::encoder::INPUT_SAMPLE_RATE;

    const AMPLITUDE: f64 = 0.5;
    const SECONDS: usize = 3;
    const RATES: [u32; 3] = [22_050, 32_000, 44_100];

    fn format(sample_rate: u32, channels: usize) -> PcmFormat {
        PcmFormat {
            sample_rate,
            channels,
        }
    }

    fn stereo_sine(frequency: f64, seconds: usize) -> Vec<f32> {
        (0..seconds * INPUT_SAMPLE_RATE as usize)
            .flat_map(|frame| {
                let phase = frame as f64 * frequency / f64::from(INPUT_SAMPLE_RATE);
                let sample = (AMPLITUDE * (TAU * phase).sin()) as f32;
                [sample, sample]
            })
            .collect()
    }

    fn convert(format: PcmFormat, pcm: &[f32], push_frames: usize) -> Vec<f32> {
        let mut converter = Converter::new(format).unwrap();
        let mut out = Vec::new();
        for block in pcm.chunks(push_frames * INPUT_CHANNELS) {
            converter.convert(block, &mut out);
        }
        converter.finish(&mut out);
        out
    }

    /// The first channel of the second in the middle, away from the start and the end.
    fn middle_second(out: &[f32], format: PcmFormat) -> Vec<f32> {
        out.chunks(format.channels)
            .skip(format.sample_rate as usize)
            .take(format.sample_rate as usize)
            .map(|frame| frame[0])
            .collect()
    }

    /// Fits a sine of `frequency` to one second of samples. A whole number of Hz is a whole
    /// number of cycles, so the sine and cosine are orthogonal. Returns the amplitude and the
    /// power left after taking the fit away, in dB below the power of the tone.
    fn fit(samples: &[f32], frequency: f64) -> (f64, f64) {
        let count = samples.len() as f64;
        let phase = |index: usize| TAU * frequency * index as f64 / count;
        let (mut sine_sum, mut cosine_sum) = (0.0, 0.0);
        for (index, sample) in samples.iter().enumerate() {
            sine_sum += f64::from(*sample) * phase(index).sin();
            cosine_sum += f64::from(*sample) * phase(index).cos();
        }
        let (sine_part, cosine_part) = (2.0 * sine_sum / count, 2.0 * cosine_sum / count);
        let residual_power = samples
            .iter()
            .enumerate()
            .map(|(index, sample)| {
                let fitted = sine_part * phase(index).sin() + cosine_part * phase(index).cos();
                (f64::from(*sample) - fitted).powi(2)
            })
            .sum::<f64>()
            / count;
        let amplitude = sine_part.hypot(cosine_part);
        (amplitude, power_db(residual_power, amplitude.powi(2) / 2.0))
    }

    fn rms_db(samples: &[f32]) -> f64 {
        let power =
            samples.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>() / samples.len() as f64;
        power_db(power, AMPLITUDE * AMPLITUDE / 2.0)
    }

    fn power_db(power: f64, reference: f64) -> f64 {
        10.0 * (power.max(1e-30) / reference).log10()
    }

    #[test]
    fn the_engine_format_passes_through_unchanged() {
        let pcm = stereo_sine(1_000.0, 1);
        assert_eq!(convert(format(48_000, 2), &pcm, 1_152), pcm);
    }

    #[test]
    fn tones_come_through_with_their_level_and_without_distortion() {
        for sample_rate in RATES {
            // 5% under the new Nyquist frequency, to check the filter is flat up to the band edge.
            let edge = f64::from(sample_rate / 2 * 95 / 100);
            for frequency in [1_000.0, edge] {
                let pcm = stereo_sine(frequency, SECONDS);
                for channels in [1, 2] {
                    let format = format(sample_rate, channels);
                    let out = convert(format, &pcm, 4_096);

                    let (amplitude, residual_db) = fit(&middle_second(&out, format), frequency);
                    let case = format!("{frequency} Hz at {sample_rate} Hz, {channels} ch");
                    assert!(
                        (amplitude - AMPLITUDE).abs() < 0.001,
                        "{case}: amplitude {amplitude}"
                    );
                    assert!(residual_db < -100.0, "{case}: residual {residual_db} dB");
                }
            }
        }
    }

    #[test]
    fn tones_above_the_new_nyquist_frequency_do_not_alias_back_in() {
        for (sample_rate, frequency) in [(22_050, 13_000.0), (32_000, 18_000.0), (44_100, 23_000.0)]
        {
            let format = format(sample_rate, 2);
            let out = convert(format, &stereo_sine(frequency, SECONDS), 4_096);
            let level = rms_db(&middle_second(&out, format));
            assert!(
                level < -100.0,
                "{frequency} Hz leaves {level} dB at {sample_rate} Hz"
            );
        }
    }

    #[test]
    fn the_output_is_as_long_as_the_input_down_to_the_frame() {
        let pcm: Vec<f32> = stereo_sine(1_000.0, 2)
            .into_iter()
            .take(2 * 50_001)
            .collect();
        for (sample_rate, frames) in [(22_050, 22_970), (32_000, 33_334), (44_100, 45_939)] {
            let out = convert(format(sample_rate, 2), &pcm, 4_096);
            assert_eq!(out.len(), 2 * frames, "{sample_rate} Hz");
        }
    }

    #[test]
    fn mono_is_the_average_of_the_channels() {
        let pcm = [0.25, 0.75, -0.5, 0.5, 1.0, 1.0];
        assert_eq!(convert(format(48_000, 1), &pcm, 3), [0.5, 0.0, 1.0]);
    }

    #[test]
    fn out_of_phase_channels_cancel_in_mono() {
        let pcm: Vec<f32> = stereo_sine(1_000.0, 1)
            .chunks(2)
            .flat_map(|frame| [frame[0], -frame[1]])
            .collect();
        let out = convert(format(32_000, 1), &pcm, 1_024);
        assert!(out.iter().all(|sample| sample.abs() < 1e-6));
    }

    #[test]
    fn the_pieces_the_audio_comes_in_do_not_change_the_output() {
        let pcm = stereo_sine(440.0, 1);
        let whole = convert(format(44_100, 2), &pcm, 48_000);
        for push_frames in [1, 100, 1_024, 4_096] {
            assert_eq!(convert(format(44_100, 2), &pcm, push_frames), whole);
        }
    }

    #[test]
    fn the_output_starts_without_the_resampler_delay() {
        let mut pcm = vec![0.0; 2 * 4_800];
        pcm.extend(std::iter::repeat_n(0.5, 2 * 4_800));
        let out = convert(format(32_000, 1), &pcm, 1_024);
        let first_loud = out.iter().position(|sample| *sample > 0.25).unwrap();
        assert!(
            (3_190..=3_210).contains(&first_loud),
            "step at {first_loud}"
        );
    }

    #[test]
    fn a_format_it_cannot_make_is_refused() {
        for format in [format(32_000, 0), format(32_000, 3), format(0, 2)] {
            assert_eq!(
                Converter::new(format).err().map(|err| err.kind()),
                Some(io::ErrorKind::InvalidInput),
                "{format:?}"
            );
        }
    }
}
