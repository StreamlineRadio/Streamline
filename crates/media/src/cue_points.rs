//! The cue points of a song: where its audio starts and ends, without the silence before and after
//! it. Found while the analysis pass decodes the song.

/// -50 dBFS. A frame with both samples below this is silent.
const SILENCE_BELOW: f32 = 0.003_162_277_7;

/// Silence at the start or the end that is shorter than this stays in the song.
const SHORTEST_SILENCE_MS: u64 = 100;

/// Where a song's audio starts and ends, in milliseconds from the start of the file. The whole
/// song when it is silent all through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CuePoints {
    pub in_ms: i64,
    pub out_ms: i64,
}

/// Finds [`CuePoints`] in decoded audio, packet by packet.
pub(crate) struct CueFinder {
    sample_rate: u32,
    frames: u64,
    /// The first frame that can be heard, and the one after the last.
    heard: Option<(u64, u64)>,
}

impl CueFinder {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate,
            frames: 0,
            heard: None,
        }
    }

    /// Takes interleaved stereo.
    pub fn push(&mut self, stereo: &[f32]) {
        let is_heard = |frame: &[f32; 2]| frame.iter().any(|sample| sample.abs() >= SILENCE_BELOW);
        let (packet, _) = stereo.as_chunks::<2>();
        let packet_start = self.frames;
        self.frames += packet.len() as u64;
        let Some(last) = packet.iter().rposition(is_heard) else {
            return;
        };
        let end = packet_start + last as u64 + 1;
        let start = match self.heard {
            Some((start, _)) => start,
            None => packet_start + packet.iter().position(is_heard).unwrap_or(last) as u64,
        };
        self.heard = Some((start, end));
    }

    pub fn finish(self) -> CuePoints {
        let rate = u64::from(self.sample_rate);
        let is_short = |silent_frames: u64| silent_frames * 1_000 < SHORTEST_SILENCE_MS * rate;
        let (mut start, mut end) = self.heard.unwrap_or((0, self.frames));
        if is_short(start) {
            start = 0;
        }
        if is_short(self.frames - end) {
            end = self.frames;
        }
        // Rounded away from the audio, so none of it is cut off.
        CuePoints {
            in_ms: (start * 1_000 / rate) as i64,
            out_ms: (end * 1_000).div_ceil(rate) as i64,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SILENT: f32 = 0.003;
    const AUDIBLE: f32 = 0.0033;

    /// The cue points of a song of `(milliseconds, level)` parts at 48 kHz.
    fn cue_points(parts: &[(usize, f32)]) -> (i64, i64) {
        let mut song = Vec::new();
        for &(milliseconds, level) in parts {
            song.extend((0..48 * milliseconds).flat_map(|_| [level, -level]));
        }
        cue_points_of(48_000, &song)
    }

    fn cue_points_of(sample_rate: u32, song: &[f32]) -> (i64, i64) {
        let mut finder = CueFinder::new(sample_rate);
        for packet in song.chunks(2 * 1_152) {
            finder.push(packet);
        }
        let CuePoints { in_ms, out_ms } = finder.finish();
        (in_ms, out_ms)
    }

    #[test]
    fn the_silence_before_and_after_the_audio_is_left_out() {
        assert_eq!(
            cue_points(&[(700, 0.0), (2_000, 0.5), (1_300, 0.0)]),
            (700, 2_700)
        );
    }

    #[test]
    fn sound_below_minus_50_dbfs_is_silence() {
        assert_eq!(
            cue_points(&[(500, SILENT), (1_000, AUDIBLE), (500, SILENT)]),
            (500, 1_500)
        );
    }

    #[test]
    fn a_song_without_silence_is_whole() {
        assert_eq!(cue_points(&[(1_234, 0.5)]), (0, 1_234));
    }

    #[test]
    fn a_song_that_is_silent_all_through_is_whole() {
        for level in [0.0, SILENT] {
            assert_eq!(cue_points(&[(3_000, level)]), (0, 3_000));
        }
    }

    #[test]
    fn silence_shorter_than_100_ms_stays_in_the_song() {
        assert_eq!(
            cue_points(&[(99, 0.0), (1_000, 0.5), (99, 0.0)]),
            (0, 1_198)
        );
        assert_eq!(
            cue_points(&[(100, 0.0), (1_000, 0.5), (100, 0.0)]),
            (100, 1_100)
        );
    }

    #[test]
    fn silence_inside_the_song_stays_in_it_however_long() {
        assert_eq!(
            cue_points(&[(200, 0.0), (10, 0.5), (5_000, 0.0), (10, 0.5), (200, 0.0)]),
            (200, 5_220)
        );
    }

    #[test]
    fn a_fade_out_ends_where_it_becomes_silent() {
        // From full scale to nothing in 10 s: it is at -50 dBFS 31.6 ms before the end.
        let fade_out: Vec<f32> = (0..480_000)
            .flat_map(|frame| [1.0 - frame as f32 / 480_000.0; 2])
            .chain(vec![0.0; 2 * 48_000])
            .collect();

        assert_eq!(cue_points_of(48_000, &fade_out), (0, 9_969));
    }

    #[test]
    fn one_channel_is_enough_to_hear_the_song() {
        for channel in 0..2 {
            let mut song = vec![0.0; 2 * 48_000];
            for sample in song[2 * 12_000 + channel..2 * 36_000].iter_mut().step_by(2) {
                *sample = 0.5;
            }

            assert_eq!(cue_points_of(48_000, &song), (250, 750));
        }
    }

    #[test]
    fn a_part_of_a_millisecond_with_audio_in_it_is_in_the_song() {
        let frame_at = |milliseconds: f64| 2 * (milliseconds * 44.1) as usize;
        let mut song = vec![0.0; frame_at(3_000.0)];
        song[frame_at(500.7)..frame_at(2_000.2)].fill(0.5);

        assert_eq!(cue_points_of(44_100, &song), (500, 2_001));
    }

    #[test]
    fn where_packets_end_does_not_matter() {
        let song: Vec<f32> = [(400, 0.0), (300, 0.5), (300, 0.0), (300, 0.5), (400, 0.0)]
            .iter()
            .flat_map(|&(milliseconds, level)| vec![level; 2 * 48 * milliseconds])
            .collect();
        for packet_frames in [1, 100, 19_200, 100_000] {
            let mut finder = CueFinder::new(48_000);
            for packet in song.chunks(2 * packet_frames) {
                finder.push(packet);
            }

            assert_eq!(
                finder.finish(),
                CuePoints {
                    in_ms: 400,
                    out_ms: 1_300
                },
                "packets of {packet_frames} frames"
            );
        }
    }
}
