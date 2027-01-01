//! Waveform peaks at three resolutions, made while the analysis pass decodes a song.
//!
//! A peak is the loudest sample over the two channels that a deck plays in a stretch of the song, as
//! a non-negative `i16`. The Electron waveform worker took it over all channels, which is the same
//! for a song with one or two. The stretches are fixed lengths of time, so every song has the same
//! zoom levels whatever its length, and the UI picks the level that is nearest to its width.

/// Peaks per second at each level. Level 0 is the overview, level 2 the most detailed.
///
/// Each level has a whole number of peaks in each peak of the level below it, so every level is
/// exactly the maximum of the one after it.
pub(crate) const PEAKS_PER_SECOND: [u32; 3] = [5, 25, 125];

pub const PEAK_LEVELS: usize = PEAKS_PER_SECOND.len();

const MOST_DETAILED: u32 = PEAKS_PER_SECOND[PEAK_LEVELS - 1];

/// The peaks of one song: `PEAK_LEVELS` lists, coarsest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peaks {
    levels: [Vec<i16>; PEAK_LEVELS],
}

impl Peaks {
    pub fn level(&self, level: usize) -> &[i16] {
        &self.levels[level]
    }

    /// The bytes of a level as they are cached and served: little-endian `i16`s, one per peak.
    pub fn level_bytes(&self, level: usize) -> Vec<u8> {
        self.levels[level]
            .iter()
            .flat_map(|peak| peak.to_le_bytes())
            .collect()
    }
}

/// Builds [`Peaks`] from decoded audio, packet by packet.
pub(crate) struct PeaksBuilder {
    sample_rate: u32,
    most_detailed: Vec<i16>,
    /// The loudest sample so far of the peak that is being filled.
    loudest: f32,
    /// The peak that is being filled has at least one frame.
    frames_in_peak: bool,
    /// Where the current frame falls in the peak, in `1 / sample_rate` of a peak.
    progress: u64,
}

impl PeaksBuilder {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate,
            most_detailed: Vec::new(),
            loudest: 0.0,
            frames_in_peak: false,
            progress: 0,
        }
    }

    /// Sets the rate of the samples from here on.
    pub fn set_rate(&mut self, sample_rate: u32) {
        self.progress = self.progress * u64::from(sample_rate) / u64::from(self.sample_rate);
        self.sample_rate = sample_rate;
    }

    /// Takes interleaved stereo.
    pub fn push(&mut self, stereo: &[f32]) {
        for [left, right] in stereo.as_chunks::<2>().0 {
            self.loudest = self.loudest.max(left.abs()).max(right.abs());
            self.frames_in_peak = true;
            self.progress += u64::from(MOST_DETAILED);
            while self.progress >= u64::from(self.sample_rate) {
                self.progress -= u64::from(self.sample_rate);
                self.close_peak();
            }
        }
    }

    pub fn finish(mut self) -> Peaks {
        if self.frames_in_peak {
            self.close_peak();
        }
        let most_detailed = self.most_detailed;
        let levels = PEAKS_PER_SECOND.map(|peaks_per_second| {
            let group = (MOST_DETAILED / peaks_per_second) as usize;
            most_detailed
                .chunks(group)
                .map(|peaks| peaks.iter().copied().max().unwrap_or(0))
                .collect()
        });
        Peaks { levels }
    }

    fn close_peak(&mut self) {
        let scaled = (self.loudest.min(1.0) * f32::from(i16::MAX)).round();
        self.most_detailed.push(scaled as i16);
        self.loudest = 0.0;
        self.frames_in_peak = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine_format::append_stereo;

    fn peaks_of(sample_rate: u32, channels: usize, samples: &[f32]) -> Peaks {
        let mut stereo = Vec::new();
        append_stereo(samples, channels, &mut stereo);
        let mut builder = PeaksBuilder::new(sample_rate);
        builder.push(&stereo);
        builder.finish()
    }

    /// The Electron waveform worker test: 4 samples, 2 peaks, the loudest sample of each half.
    #[test]
    fn a_peak_is_the_loudest_sample_of_its_stretch() {
        let peaks = peaks_of(250, 1, &[0.5, -0.5, 0.25, -0.25]);

        assert_eq!(peaks.level(2), [16_384, 8_192]);
    }

    #[test]
    fn a_peak_takes_the_loudest_channel() {
        let peaks = peaks_of(125, 2, &[0.1, -0.7, 0.4, 0.2]);

        assert_eq!(peaks.level(2), [22_937, 13_107]);
    }

    #[test]
    fn a_sample_past_full_scale_peaks_at_the_maximum() {
        let peaks = peaks_of(125, 1, &[1.5, -3.0]);

        assert_eq!(peaks.level(2), [i16::MAX, i16::MAX]);
    }

    #[test]
    fn each_level_has_its_peaks_per_second() {
        let silence = vec![0.0; 2 * 48_000 * 10];

        let peaks = peaks_of(48_000, 2, &silence);

        assert_eq!(peaks.level(0).len(), 50);
        assert_eq!(peaks.level(1).len(), 250);
        assert_eq!(peaks.level(2).len(), 1_250);
    }

    #[test]
    fn a_partial_last_peak_is_kept() {
        let samples = vec![0.5; 44_100 + 100];

        let peaks = peaks_of(44_100, 1, &samples);

        assert_eq!(peaks.level(0).len(), 6);
        assert_eq!(peaks.level(2).len(), 126);
        assert_eq!(peaks.level(2)[125], 16_384);
    }

    #[test]
    fn every_level_is_the_maximum_of_the_one_after_it() {
        let samples: Vec<f32> = (0..44_100 * 3 + 17)
            .map(|index| ((index * 7919) % 1_000) as f32 / 1_000.0)
            .collect();

        let peaks = peaks_of(44_100, 1, &samples);

        for (coarse, fine, group) in [(0, 1, 5), (1, 2, 5)] {
            let expected: Vec<i16> = peaks
                .level(fine)
                .chunks(group)
                .map(|peaks| *peaks.iter().max().unwrap())
                .collect();
            assert_eq!(peaks.level(coarse), expected);
        }
    }

    #[test]
    fn where_packets_end_does_not_matter() {
        let samples: Vec<f32> = (0..2 * 44_100)
            .map(|index| ((index * 31) % 200) as f32 / 200.0 - 0.5)
            .collect();
        let whole = peaks_of(44_100, 2, &samples);

        let mut builder = PeaksBuilder::new(44_100);
        for packet in samples.chunks(2 * 1_152) {
            builder.push(packet);
        }

        assert_eq!(builder.finish(), whole);
    }

    #[test]
    fn a_song_without_audio_has_no_peaks() {
        let peaks = PeaksBuilder::new(44_100).finish();

        for level in 0..PEAK_LEVELS {
            assert!(peaks.level(level).is_empty());
        }
    }

    #[test]
    fn level_bytes_are_little_endian_i16s() {
        let peaks = peaks_of(125, 1, &[0.5, 1.0]);

        assert_eq!(peaks.level_bytes(2), [0x00, 0x40, 0xFF, 0x7F]);
    }
}
