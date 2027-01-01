//! The cue points of a song: where its audio starts and ends, without the silence before and after
//! it. Found while the analysis pass decodes the song.

use std::time::Duration;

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

    /// Sets the rate of the samples from here on.
    pub fn set_rate(&mut self, sample_rate: u32) {
        let (before, now) = (u64::from(self.sample_rate), u64::from(sample_rate));
        let at_new_rate = |frames: u64| frames * now / before;
        self.frames = at_new_rate(self.frames);
        self.heard = self
            .heard
            .map(|(start, end)| (at_new_rate(start), at_new_rate(end)));
        self.sample_rate = sample_rate;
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

    /// `duration` is what the file says it is, if it does. Without one, the song is as long as what
    /// was decoded.
    pub fn finish(self, duration: Option<Duration>) -> CuePoints {
        let rate = u64::from(self.sample_rate);
        let song_ms = match duration {
            Some(duration) => duration.as_millis() as u64,
            None => self.frames * 1_000 / rate,
        };
        let (mut in_ms, mut out_ms) = (0, song_ms);
        if let Some((start, end)) = self.heard {
            // Rounded away from the audio, so none of it is cut off.
            let start_ms = start * 1_000 / rate;
            let end_ms = (end * 1_000).div_ceil(rate);
            if start_ms >= SHORTEST_SILENCE_MS {
                in_ms = start_ms;
            }
            // Sound right after the duration is what the last packet was filled up with. Sound
            // long after it means that the duration is wrong.
            if end_ms.abs_diff(song_ms) >= SHORTEST_SILENCE_MS {
                out_ms = end_ms;
            }
        }
        // All that was heard came after the end of the song.
        if in_ms >= out_ms {
            in_ms = 0;
        }
        CuePoints {
            in_ms: in_ms as i64,
            out_ms: out_ms as i64,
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
        let CuePoints { in_ms, out_ms } = finder.finish(None);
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
    fn the_sample_rate_can_change_halfway() {
        let mut finder = CueFinder::new(44_100);
        finder.push(&vec![0.0; 2 * 22_050]);
        finder.push(&vec![0.5; 2 * 44_100]);
        finder.set_rate(48_000);
        finder.push(&vec![0.5; 2 * 24_000]);
        finder.set_rate(22_050);
        finder.push(&vec![0.0; 2 * 22_050]);

        let CuePoints { in_ms, out_ms } = finder.finish(None);

        assert_eq!((in_ms, out_ms), (500, 2_000));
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

    /// The cue points of 3 s of a song that decodes to 42 ms more, with audio from `heard_ms.0` to
    /// `heard_ms.1`.
    fn cue_points_past_the_duration(heard_ms: (usize, usize), duration_ms: f64) -> (i64, i64) {
        let mut song = vec![0.0; 2 * 48 * 3_042];
        song[2 * 48 * heard_ms.0..2 * 48 * heard_ms.1].fill(0.5);
        let mut finder = CueFinder::new(48_000);
        finder.push(&song);
        let CuePoints { in_ms, out_ms } =
            finder.finish(Some(Duration::from_secs_f64(duration_ms / 1_000.0)));
        (in_ms, out_ms)
    }

    #[test]
    fn a_whole_song_ends_at_its_duration_rounded_down() {
        for heard_ms in [(0, 0), (0, 2_950), (0, 3_000), (0, 3_042)] {
            for duration_ms in [3_000.0, 3_000.02, 3_000.9] {
                assert_eq!(
                    cue_points_past_the_duration(heard_ms, duration_ms),
                    (0, 3_000),
                    "heard {heard_ms:?} of {duration_ms} ms"
                );
            }
        }
    }

    #[test]
    fn a_duration_that_is_wrong_cuts_no_audio_off_and_adds_no_silence() {
        for duration_ms in [500.0, 2_900.0, 10_000.0] {
            assert_eq!(
                cue_points_past_the_duration((200, 3_042), duration_ms),
                (200, 3_042),
                "{duration_ms} ms"
            );
        }
    }

    #[test]
    fn a_song_with_sound_only_after_its_end_is_whole() {
        assert_eq!(
            cue_points_past_the_duration((3_010, 3_042), 3_000.0),
            (0, 3_000)
        );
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
                finder.finish(None),
                CuePoints {
                    in_ms: 400,
                    out_ms: 1_300
                },
                "packets of {packet_frames} frames"
            );
        }
    }
}
