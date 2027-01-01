//! The analysis pass: one decode of a song that makes everything the UI and the deck want to know
//! about the file: its peaks, its loudness, its cue points and, for an MP3, its seek points.
//!
//! The pass reads the file through the [`ReadGate`], so it waits while a deck loads or seeks, and
//! it doesn't resample: it works at the sample rate of the file. The peaks, the loudness and the
//! cue points are those of the two channels that a deck plays: a mono song is in both of them, and
//! of a surround song only the front left and right are.

use std::fs;
use std::io;
use std::panic::{self, AssertUnwindSafe};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use streamline_core::media_protocol::{is_song_id, peaks_path};
use symphonia::core::io::MediaSource;

#[cfg(any(test, feature = "test-hooks"))]
use crate::broken_file::BrokenFile;
use crate::cache_file::write_file;
use crate::cue_points::CueFinder;
use crate::early_end::{Decoded, ReadPosition};
use crate::engine_format::append_stereo;
use crate::gated_file::GatedFile;
use crate::loudness::LoudnessMeter;
use crate::peaks::{PEAK_LEVELS, PeaksBuilder};
use crate::seek_points::{SeekPointsBuilder, seek_points_path};
use crate::source::{ReadError, Source, packet_error};
use crate::stoppable_file::StoppableFile;
use crate::{CuePoints, LoadError, Loudness, Peaks, ReadGate, SeekPoints};

/// What one pass learned about a song.
#[derive(Debug, Clone, PartialEq)]
pub struct Analysis {
    /// How long the song is: what its file says, or else how much audio is in it.
    pub duration: Duration,
    pub peaks: Peaks,
    pub loudness: Loudness,
    pub cue_points: CuePoints,
    /// Empty unless the file is an MP3.
    pub seek_points: SeekPoints,
    /// The file is damaged, and the song stops before its end. The rest is about what plays.
    pub stops_early: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnalysisError {
    Cancelled,
    Failed(LoadError),
}

impl From<io::Error> for AnalysisError {
    fn from(err: io::Error) -> Self {
        AnalysisError::Failed(LoadError::Io(err.kind()))
    }
}

/// Analyses the file at `path`. `cancelled` is asked before every read and between packets, and the pass
/// returns [`AnalysisError::Cancelled`] as soon as it says yes.
pub fn analyze(
    path: &Path,
    read_gate: &Arc<ReadGate>,
    cancelled: impl Fn() -> bool + Clone + Send + Sync + 'static,
) -> Result<Analysis, AnalysisError> {
    let media = GatedFile::open(path, read_gate)?;
    analyze_media(Box::new(media), extension_of(path), cancelled)
}

/// Like [`analyze`], of a file that breaks once `broken_after` bytes of it are read: its reads
/// fail like a share that drops, or with `panics` they panic, as a decoder bug would.
#[cfg(any(test, feature = "test-hooks"))]
pub fn analyze_broken_file(
    path: &Path,
    broken_after: u64,
    panics: bool,
    read_gate: &Arc<ReadGate>,
    cancelled: impl Fn() -> bool + Clone + Send + Sync + 'static,
) -> Result<Analysis, AnalysisError> {
    let media = BrokenFile::new(GatedFile::open(path, read_gate)?, broken_after, panics);
    analyze_media(Box::new(media), extension_of(path), cancelled)
}

fn extension_of(path: &Path) -> Option<&str> {
    path.extension().and_then(|extension| extension.to_str())
}

/// Analyses a stream. `extension` is a hint for the format, as in [`analyze`]. A panic in a decoder
/// fails the analysis like a corrupt file does. A read that fails fails it with [`LoadError::Io`].
pub(crate) fn analyze_media(
    media: Box<dyn MediaSource>,
    extension: Option<&str>,
    cancelled: impl Fn() -> bool + Clone + Send + Sync + 'static,
) -> Result<Analysis, AnalysisError> {
    let read_error = ReadError::default();
    let media = read_error.watch(Box::new(StoppableFile::new(media, cancelled.clone())));
    let outcome = panic::catch_unwind(AssertUnwindSafe(|| decode(media, extension, &cancelled)))
        .unwrap_or(Err(AnalysisError::Failed(LoadError::Corrupt)));
    // A reader can take a read that fails for the end of the audio, or for damage in it, so
    // what it made of the file then says nothing about the file.
    match read_error.first() {
        Some(_) if cancelled() => Err(AnalysisError::Cancelled),
        Some(kind) if outcome != Err(AnalysisError::Cancelled) => {
            Err(AnalysisError::Failed(LoadError::Io(kind)))
        }
        _ => outcome,
    }
}

fn decode(
    media: Box<dyn MediaSource>,
    extension: Option<&str>,
    cancelled: impl Fn() -> bool,
) -> Result<Analysis, AnalysisError> {
    let position = ReadPosition::default();
    let mut source =
        Source::open(position.follow(media), extension).map_err(AnalysisError::Failed)?;
    let mut peaks = PeaksBuilder::new(source.sample_rate);
    let mut loudness = LoudnessMeter::new(source.sample_rate);
    let mut cue_points = CueFinder::new(source.sample_rate);
    let mut seek_points = SeekPointsBuilder::new(source.sample_rate);
    let mut sample_rate = source.sample_rate;
    let mut frames = 0;
    let mut seconds_before = 0.0;
    let mut decoded = Decoded::default();
    let mut stereo = Vec::new();
    let error = loop {
        if cancelled() {
            return Err(AnalysisError::Cancelled);
        }
        let packet = match source.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break None,
            Err(err) => break Some(err),
        };
        if packet.sample_rate != sample_rate {
            seconds_before += frames as f64 / f64::from(sample_rate);
            frames = 0;
            sample_rate = packet.sample_rate;
            peaks.set_rate(sample_rate);
            loudness.set_rate(sample_rate);
            cue_points.set_rate(sample_rate);
        }
        frames += (packet.samples.len() / packet.channels) as u64;
        decoded.push(&packet, &position);
        stereo.clear();
        append_stereo(packet.samples, packet.channels, &mut stereo);
        peaks.push(&stereo);
        loudness.push(&stereo);
        cue_points.push(&stereo);
        if let Some(frame) = packet.seek_point {
            seek_points.observe(frame);
        }
    };
    // A packet without samples never gets here.
    if frames == 0 {
        let reason = error.map_or(LoadError::NoAudio, packet_error);
        return Err(AnalysisError::Failed(reason));
    }
    let played = Duration::from_secs_f64(seconds_before + frames as f64 / f64::from(sample_rate));
    let stated = source.duration;
    let stops_early = decoded
        .stops_early(source, error.as_ref(), cancelled)
        .ok_or(AnalysisError::Cancelled)?;
    Ok(Analysis {
        duration: stated.unwrap_or(played),
        peaks: peaks.finish(),
        loudness: loudness.finish(),
        cue_points: cue_points.finish(stated),
        seek_points: seek_points.finish(),
        stops_early,
    })
}

impl Analysis {
    /// Writes the peaks of every level and the seek points to the cache, under the song's id.
    /// A song id that isn't one (such as `../x`) is refused, so nothing is written outside the
    /// cache. Each file is complete or absent: a reader never sees half of one.
    pub fn store(&self, cache_dir: &Path, song_id: &str) -> io::Result<()> {
        if !is_song_id(song_id) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        for level in 0..PEAK_LEVELS {
            write_file(
                &peaks_path(cache_dir, song_id, level as u8),
                &self.peaks.level_bytes(level),
            )?;
        }
        if !self.seek_points.is_empty() {
            let path = seek_points_path(cache_dir, song_id).ok_or(io::ErrorKind::InvalidInput)?;
            write_file(&path, &self.seek_points.to_bytes())?;
        }
        Ok(())
    }
}

/// The seek points the analysis pass stored for the song. `None` when there are none or the file
/// can't be read, and the deck seeks without them.
pub fn read_seek_points(cache_dir: &Path, song_id: &str) -> Option<SeekPoints> {
    let bytes = fs::read(seek_points_path(cache_dir, song_id)?).ok()?;
    SeekPoints::from_bytes(&bytes)
}

#[cfg(test)]
mod tests {
    use std::f32::consts::PI;
    use std::fs::File;
    use std::io::{Cursor, Read, Seek, SeekFrom};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use std::thread;

    use super::*;

    const FORMATS: [&str; 13] = [
        "mp3-cbr.mp3",
        "mp3-cbr-art.mp3",
        "mp3-vbr-xing.mp3",
        "mp3-vbr-notoc.mp3",
        "aac-faststart.m4a",
        "aac-moov-end.m4a",
        "flac.flac",
        "vorbis.ogg",
        "opus.opus",
        "opus-mono.opus",
        "opus.m4a",
        "opus-5.1.opus",
        "wav.wav",
    ];

    const MP3S: [&str; 4] = [
        "mp3-cbr.mp3",
        "mp3-cbr-art.mp3",
        "mp3-vbr-xing.mp3",
        "mp3-vbr-notoc.mp3",
    ];

    const SONG_ID: &str = "d2cb26a4358f79c069d3542f5dfec22b";

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/audio")
            .join(name)
    }

    fn analyze_fixture(name: &str) -> Analysis {
        analyze(&fixture(name), &Arc::new(ReadGate::new()), || false).unwrap()
    }

    /// An MP3 of the 3 s CBR fixture's frames repeated, without the ID3v2 tag and the Info frame
    /// that holds its length. 100 repeats are 5 minutes.
    fn long_mp3(repeats: usize) -> Vec<u8> {
        let cbr = fs::read(fixture("mp3-cbr.mp3")).unwrap();
        cbr[20 + 626..].repeat(repeats)
    }

    /// A stream that counts the bytes read from it.
    struct CountingStream {
        inner: Cursor<Vec<u8>>,
        bytes_read: Arc<AtomicU64>,
    }

    impl Read for CountingStream {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            let read = self.inner.read(buffer)?;
            self.bytes_read.fetch_add(read as u64, Ordering::SeqCst);
            Ok(read)
        }
    }

    impl Seek for CountingStream {
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            self.inner.seek(to)
        }
    }

    impl MediaSource for CountingStream {
        fn is_seekable(&self) -> bool {
            true
        }

        fn byte_len(&self) -> Option<u64> {
            Some(self.inner.get_ref().len() as u64)
        }
    }

    /// A 48 kHz WAV file of 32-bit float samples.
    fn wav(channels: u16, samples: &[f32]) -> Vec<u8> {
        const SAMPLE_RATE: u32 = 48_000;
        let data_bytes = 4 * samples.len() as u32;
        let mut wav = Vec::new();
        wav.extend(b"RIFF");
        wav.extend((36 + data_bytes).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16_u32.to_le_bytes());
        wav.extend(3_u16.to_le_bytes());
        wav.extend(channels.to_le_bytes());
        wav.extend(SAMPLE_RATE.to_le_bytes());
        wav.extend((SAMPLE_RATE * u32::from(channels) * 4).to_le_bytes());
        wav.extend((channels * 4).to_le_bytes());
        wav.extend(32_u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend(data_bytes.to_le_bytes());
        wav.extend(samples.iter().flat_map(|sample| sample.to_le_bytes()));
        wav
    }

    /// The analysis of 20 s of 1 kHz with a level in dBFS for each channel, after 1 s of silence.
    fn analyze_tone(levels: &[f32]) -> Analysis {
        let samples: Vec<f32> = (0..21 * 48_000)
            .flat_map(|frame| {
                let tone = (2.0 * PI * (frame % 48) as f32 / 48.0).sin();
                let audible = if frame < 48_000 { 0.0 } else { tone };
                levels
                    .iter()
                    .map(move |level| audible * 10_f32.powf(level / 20.0))
            })
            .collect();
        let file = wav(levels.len() as u16, &samples);
        analyze_media(Box::new(Cursor::new(file)), Some("wav"), || false).unwrap()
    }

    fn counting(bytes: Vec<u8>) -> (Box<dyn MediaSource>, Arc<AtomicU64>) {
        let bytes_read = Arc::new(AtomicU64::new(0));
        let stream = CountingStream {
            inner: Cursor::new(bytes),
            bytes_read: Arc::clone(&bytes_read),
        };
        (Box::new(stream), bytes_read)
    }

    #[test]
    fn every_format_gets_peaks_at_three_levels() {
        for name in FORMATS {
            let analysis = analyze_fixture(name);

            // The fixtures are 3 s long, AAC a little longer.
            let peaks = &analysis.peaks;
            let lengths = [
                peaks.level(0).len(),
                peaks.level(1).len(),
                peaks.level(2).len(),
            ];
            assert!((14..=16).contains(&lengths[0]), "{name}: {lengths:?}");
            assert!((73..=78).contains(&lengths[1]), "{name}: {lengths:?}");
            assert!((369..=388).contains(&lengths[2]), "{name}: {lengths:?}");
            let loudest = peaks.level(0).iter().max().copied().unwrap();
            assert!(loudest > 1_000, "{name}: peaks up to {loudest}");
        }
    }

    /// The levels are those that FFmpeg's `ebur128` filter measures, which rounds to 0.1.
    #[test]
    fn every_format_gets_a_loudness_and_a_true_peak() {
        for name in FORMATS {
            let loudness = analyze_fixture(name).loudness;

            let (expected_lufs, expected_dbtp) = match name {
                "opus-mono.opus" => (-14.3, -7.7),
                "mp3-cbr.mp3" | "mp3-cbr-art.mp3" => (-13.6, -6.9),
                _ => (-13.3, -6.6),
            };
            let lufs = loudness.integrated_lufs.unwrap();
            let dbtp = loudness.true_peak_dbtp.unwrap();
            assert!((lufs - expected_lufs).abs() < 0.1, "{name}: {lufs} LUFS");
            assert!((dbtp - expected_dbtp).abs() < 0.2, "{name}: {dbtp} dBTP");
        }
    }

    /// The files of `fixtures/audio/silence`, with the cues of its README.
    #[test]
    fn the_cue_points_are_within_10_ms_of_the_silence_in_the_silence_fixtures() {
        for (name, in_ms, out_ms) in [
            ("silence/edges.flac", 500, 2_500),
            ("silence/edges.mp3", 500, 2_500),
            ("silence/silent.flac", 0, 3_000),
        ] {
            let cue_points = analyze_fixture(name).cue_points;

            assert!(
                cue_points.in_ms.abs_diff(in_ms) <= 10 && cue_points.out_ms.abs_diff(out_ms) <= 10,
                "{name}: {cue_points:?}"
            );
        }
    }

    fn open_fixture(name: &str) -> Source {
        let path = fixture(name);
        let file = File::open(&path).unwrap();
        Source::open(Box::new(file), extension_of(&path)).unwrap()
    }

    /// The AAC files decode to 19 ms more than their duration, because the last packet is filled up.
    #[test]
    fn a_song_without_silence_at_its_end_has_its_duration_as_the_cue_out() {
        for (name, out_ms) in [
            ("aac-faststart.m4a", 3_023),
            ("aac-moov-end.m4a", 3_023),
            ("mp3-cbr.mp3", 3_000),
            ("vorbis.ogg", 3_000),
            ("wav.wav", 3_000),
        ] {
            let cue_points = analyze_fixture(name).cue_points;

            assert_eq!(cue_points, CuePoints { in_ms: 0, out_ms }, "{name}");
            let duration = open_fixture(name).duration.unwrap();
            assert!(Duration::from_millis(out_ms as u64) <= duration, "{name}");
        }
    }

    #[test]
    fn a_part_of_a_millisecond_at_the_end_is_not_in_the_cue_out() {
        for level in [0.0, 0.5] {
            // 3000.02 ms.
            let file = wav(1, &vec![level; 144_001]);

            let analysis = analyze_media(Box::new(Cursor::new(file)), Some("wav"), || false);

            let cue_points = analysis.unwrap().cue_points;
            assert_eq!((cue_points.in_ms, cue_points.out_ms), (0, 3_000));
        }
    }

    #[test]
    fn a_guess_of_the_length_cuts_no_audio_off() {
        assert_eq!(open_fixture("mp3-vbr-notoc.mp3").duration, None);
        let vbr = analyze_fixture("mp3-vbr-notoc.mp3").cue_points;
        assert!((3_000..=3_031).contains(&vbr.out_ms), "{vbr:?}");

        // 24 s, of which the last two can be heard.
        assert_eq!(open_fixture("silence/gap.aac").duration, None);
        let raw_aac = analyze_fixture("silence/gap.aac").cue_points;
        assert!((24_000..=24_050).contains(&raw_aac.out_ms), "{raw_aac:?}");
    }

    #[test]
    fn the_duration_is_what_the_file_says_or_else_how_much_audio_it_has() {
        for name in FORMATS {
            let duration = analyze_fixture(name).duration.as_secs_f64();
            assert!((2.99..3.04).contains(&duration), "{name}: {duration} s");
            if let Some(stated) = open_fixture(name).duration {
                assert_eq!(duration, stated.as_secs_f64(), "{name}");
            }
        }
        let raw_aac = analyze_fixture("silence/gap.aac").duration.as_secs_f64();
        assert!((24.0..24.05).contains(&raw_aac), "{raw_aac} s");
    }

    #[test]
    fn a_silent_song_has_no_loudness_and_plays_whole() {
        let analysis = analyze_fixture("silence/silent.flac");

        assert_eq!(
            analysis.loudness,
            Loudness {
                integrated_lufs: None,
                true_peak_dbtp: None
            }
        );
        assert_eq!(
            analysis.cue_points,
            CuePoints {
                in_ms: 0,
                out_ms: 3_000
            }
        );
    }

    #[test]
    fn a_mono_song_is_as_loud_as_the_same_song_in_both_channels() {
        let mono = analyze_tone(&[-23.0]);

        assert_eq!(mono.loudness, analyze_tone(&[-23.0, -23.0]).loudness);
        assert!((mono.loudness.integrated_lufs.unwrap() + 23.0).abs() < 0.1);
        assert_eq!(mono.cue_points.in_ms, 1_000);
    }

    /// The levels are those of signal 6 of EBU Tech 3341, in the order of a WAV file: the front
    /// left and right, the centre and the surrounds. All five are -23 LUFS, and a deck plays two.
    #[test]
    fn a_surround_song_is_as_loud_as_the_front_pair_that_a_deck_plays() {
        let surround = analyze_tone(&[-28.0, -28.0, -24.0, -30.0, -30.0]);

        assert_eq!(surround.loudness, analyze_tone(&[-28.0, -28.0]).loudness);
        assert!((surround.loudness.integrated_lufs.unwrap() + 28.0).abs() < 0.1);
    }

    /// The loudest peak of the song.
    fn loudest_peak(analysis: &Analysis) -> i16 {
        analysis.peaks.level(0).iter().copied().max().unwrap()
    }

    #[test]
    fn the_peaks_of_a_surround_song_are_those_of_the_front_pair_that_a_deck_plays() {
        for channels in 3..=8 {
            let mut levels = [0.0; 8];
            levels[..2].copy_from_slice(&[-20.0, -10.0]);

            let surround = analyze_tone(&levels[..channels]);

            let front_pair = analyze_tone(&[-20.0, -10.0]);
            assert_eq!(surround.peaks, front_pair.peaks, "{channels} channels");
        }
    }

    /// Each format has an order of its own for the channels.
    #[test]
    fn a_surround_song_with_sound_only_outside_the_front_pair_has_peaks_of_0() {
        for name in [
            "silent-front-3.0.ogg",
            "silent-front-5.1.ogg",
            "silent-front-7.1.ogg",
            "silent-front-4.0.flac",
            "silent-front-5.1.flac",
            "silent-front-5.1.opus",
        ] {
            let analysis = analyze_fixture(&format!("surround/{name}"));

            assert_eq!(loudest_peak(&analysis), 0, "{name}");
            assert_eq!(analysis.peaks.level(2).len(), 32, "{name}");
            assert_eq!(analysis.loudness.integrated_lufs, None, "{name}");
        }
    }

    #[test]
    fn the_peaks_of_a_mono_song_are_those_of_the_same_song_in_both_channels() {
        let mono = analyze_tone(&[-20.0]);

        assert_eq!(mono.peaks, analyze_tone(&[-20.0, -20.0]).peaks);
        // A tenth of full scale.
        assert_eq!(loudest_peak(&mono), 3_277);
    }

    #[test]
    fn a_song_is_read_once() {
        let mp3 = long_mp3(100);
        let length = mp3.len() as u64;
        let (media, bytes_read) = counting(mp3);

        let analysis = analyze_media(media, Some("mp3"), || false).unwrap();

        let seconds = analysis.peaks.level(0).len() / 5;
        assert!(seconds > 290, "{seconds} s of peaks");
        // The probe reads the start of the file twice, to see where the audio starts.
        let read = bytes_read.load(Ordering::SeqCst);
        assert!(read < length + 128 * 1024, "{read} bytes of {length}");
    }

    #[test]
    fn the_peaks_cover_a_song_whose_length_the_decoder_guesses_too_short() {
        let cbr = fs::read(fixture("mp3-cbr.mp3")).unwrap();
        let vbr = fs::read(fixture("mp3-vbr-notoc.mp3")).unwrap();
        let mut mp3 = cbr[20 + 626..].to_vec();
        mp3.extend_from_slice(&vbr[20..]);

        let analysis = analyze_media(Box::new(Cursor::new(mp3)), Some("mp3"), || false).unwrap();

        // 6 s of audio; Symphonia guesses about 4 s.
        assert!(analysis.peaks.level(0).len() >= 29);
    }

    #[test]
    fn a_cancelled_pass_stops_early() {
        let mp3 = long_mp3(100);
        let length = mp3.len() as u64;
        let (media, bytes_read) = counting(mp3);
        let polls = Arc::new(AtomicUsize::new(0));

        let result = analyze_media(media, Some("mp3"), move || {
            polls.fetch_add(1, Ordering::SeqCst) > 50
        });

        assert_eq!(result, Err(AnalysisError::Cancelled));
        assert!(bytes_read.load(Ordering::SeqCst) < length / 10);
    }

    /// The part after the song is looked through for tags. A read that doesn't ask whether it is
    /// cancelled counts as one that hangs.
    #[test]
    fn a_pass_asks_whether_it_is_cancelled_in_its_second_read_too() {
        let song = fs::read(fixture("mp3-vbr-notoc.mp3")).unwrap();
        let mp3 = [&song[20..], &vec![0; 2_000_000]].concat();
        let length = mp3.len() as u64;
        let (media, bytes_read) = counting(mp3.clone());
        let analysis = analyze_media(media, Some("mp3"), || false).unwrap();
        assert!(analysis.stops_early);
        let all = bytes_read.load(Ordering::SeqCst);
        // The probe reads the start of the file twice.
        let second_read = length + 128 * 1024;
        assert!(all > second_read + length / 2, "{all} bytes of {length}");

        for cancel_at in (second_read..all - 64 * 1024).step_by(200_000) {
            let (media, bytes_read) = counting(mp3.clone());
            let read = Arc::clone(&bytes_read);

            let result = analyze_media(media, Some("mp3"), move || {
                read.load(Ordering::SeqCst) >= cancel_at
            });

            assert!(result == Err(AnalysisError::Cancelled), "at {cancel_at}");
            let read = bytes_read.load(Ordering::SeqCst);
            assert!(read < cancel_at + 64 * 1024, "{read} after {cancel_at}");
        }
    }

    /// The next packet can come after a long damaged part.
    #[test]
    fn a_pass_asks_whether_it_is_cancelled_inside_a_damaged_part_too() {
        const DAMAGED: usize = 2_000_000;
        const MOST_IN_ONE_READ: u64 = 64 * 1024;
        for name in [
            "mp3-vbr-notoc.mp3",
            "silence/gap.aac",
            "flac.flac",
            "opus.opus",
        ] {
            let song = fs::read(fixture(name)).unwrap();
            let extension = extension_of(Path::new(name));
            let (start, end) = song.split_at(song.len() / 2);
            let file = [start, &vec![0x41; DAMAGED], end].concat();
            let (media, bytes_read) = counting(file.clone());
            let longest = Arc::new(AtomicU64::new(0));
            let note_longest = {
                let longest = Arc::clone(&longest);
                let asked_at = Arc::new(AtomicU64::new(0));
                move || {
                    let read = bytes_read.load(Ordering::SeqCst);
                    let before = asked_at.swap(read, Ordering::SeqCst);
                    longest.fetch_max(read - before, Ordering::SeqCst);
                    false
                }
            };

            analyze_media(media, extension, note_longest).unwrap();

            let longest = longest.load(Ordering::SeqCst);
            assert!(longest <= MOST_IN_ONE_READ, "{name}: {longest} bytes");

            let cancel_at = (start.len() + DAMAGED / 2) as u64;
            let (media, bytes_read) = counting(file);
            let read = Arc::clone(&bytes_read);
            let result = analyze_media(media, extension, move || {
                read.load(Ordering::SeqCst) >= cancel_at
            });

            assert!(result == Err(AnalysisError::Cancelled), "{name}");
            let read = bytes_read.load(Ordering::SeqCst);
            assert!(read < cancel_at + MOST_IN_ONE_READ, "{name}: {read} bytes");
        }
    }

    #[test]
    fn a_file_without_audio_fails() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("notes.mp3");
        fs::write(&path, b"this is not audio").unwrap();

        let result = analyze(&path, &Arc::new(ReadGate::new()), || false);

        assert!(
            matches!(result, Err(AnalysisError::Failed(_))),
            "{result:?}"
        );
    }

    /// A stream whose reads panic once `panic_after` bytes are read, like a decoder bug would.
    struct PanickingStream {
        inner: Cursor<Vec<u8>>,
        panic_after: u64,
    }

    impl Read for PanickingStream {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            assert!(
                self.inner.position() < self.panic_after,
                "a bug in the decoder"
            );
            self.inner.read(buffer)
        }
    }

    impl Seek for PanickingStream {
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            self.inner.seek(to)
        }
    }

    impl MediaSource for PanickingStream {
        fn is_seekable(&self) -> bool {
            true
        }

        fn byte_len(&self) -> Option<u64> {
            Some(self.inner.get_ref().len() as u64)
        }
    }

    #[test]
    fn a_panic_while_decoding_fails_the_analysis() {
        let stream = PanickingStream {
            inner: Cursor::new(long_mp3(10)),
            panic_after: 200_000,
        };

        let result = analyze_media(Box::new(stream), Some("mp3"), || false);

        assert_eq!(result, Err(AnalysisError::Failed(LoadError::Corrupt)));
    }

    /// A file with one read that fails with `kind` and then works again, like a share that drops
    /// for a moment.
    struct OneBadRead {
        inner: Cursor<Vec<u8>>,
        reads: Arc<AtomicUsize>,
        fails_at: usize,
        kind: io::ErrorKind,
    }

    impl Read for OneBadRead {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            if self.reads.fetch_add(1, Ordering::SeqCst) == self.fails_at {
                return Err(self.kind.into());
            }
            self.inner.read(buffer)
        }
    }

    impl Seek for OneBadRead {
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            self.inner.seek(to)
        }
    }

    impl MediaSource for OneBadRead {
        fn is_seekable(&self) -> bool {
            true
        }

        fn byte_len(&self) -> Option<u64> {
            Some(self.inner.get_ref().len() as u64)
        }
    }

    const DROPPED: Result<Analysis, AnalysisError> = Err(AnalysisError::Failed(LoadError::Io(
        io::ErrorKind::ConnectionReset,
    )));

    #[test]
    fn a_share_that_drops_fails_the_pass_with_the_read_error_however_far_it_was() {
        let read_gate = Arc::new(ReadGate::new());
        for name in FORMATS {
            let path = fixture(name);
            let length = fs::metadata(&path).unwrap().len();
            // An eighth of the file more each time, until a share that drops there gives audio
            // first. The index at the end of an M4A takes a while.
            let after_audio = (1..=16)
                .map(|eighths| length * eighths / 8)
                .find(|&broken_after| {
                    let file = BrokenFile::new(File::open(&path).unwrap(), broken_after, false);
                    Source::open(Box::new(file), extension_of(&path))
                        .is_ok_and(|mut source| matches!(source.next_packet(), Ok(Some(_))))
                })
                .expect(name);

            // At 100 bytes the probe isn't finished.
            for broken_after in [0, 100, after_audio] {
                let result = analyze_broken_file(&path, broken_after, false, &read_gate, || false);

                assert_eq!(result, DROPPED, "{name} broken after {broken_after} bytes");
            }
        }
    }

    /// Analyses the fixture with one read at a time failing with `kind`, and gives each result to
    /// `check` with the analysis of a run without a failure.
    fn with_one_bad_read(
        name: &str,
        kind: io::ErrorKind,
        check: impl Fn(Result<Analysis, AnalysisError>, &Analysis, usize),
    ) {
        let path = fixture(name);
        let bytes = fs::read(&path).unwrap();
        let run = |fails_at| {
            let reads = Arc::new(AtomicUsize::new(0));
            let media = OneBadRead {
                inner: Cursor::new(bytes.clone()),
                reads: Arc::clone(&reads),
                fails_at,
                kind,
            };
            let result = analyze_media(Box::new(media), extension_of(&path), || false);
            (result, reads.load(Ordering::SeqCst))
        };
        let (whole, reads) = run(usize::MAX);
        let whole = whole.unwrap();

        for fails_at in 0..reads {
            check(run(fails_at).0, &whole, fails_at);
        }
    }

    #[test]
    fn a_read_that_fails_fails_the_pass_even_when_the_decoder_goes_on() {
        for name in FORMATS {
            with_one_bad_read(
                name,
                io::ErrorKind::ConnectionReset,
                |result, _, fails_at| {
                    assert_eq!(result, DROPPED, "{name}: read {fails_at}");
                },
            );
        }
    }

    #[test]
    fn an_interrupted_read_is_tried_again() {
        for name in FORMATS {
            with_one_bad_read(
                name,
                io::ErrorKind::Interrupted,
                |result, whole, fails_at| {
                    assert_eq!(result.as_ref(), Ok(whole), "{name}: read {fails_at}");
                },
            );
        }
    }

    /// The fixture with the footer of an APEv2 tag that says the tag is longer than the file.
    fn with_an_ape_footer_too_long(name: &str) -> Vec<u8> {
        let mut bytes = fs::read(fixture(name)).unwrap();
        let tag_length = u32::try_from(bytes.len()).unwrap() + 1_000;
        bytes.extend_from_slice(b"APETAGEX");
        // Version 2, the length, one item, no flags and 8 reserved bytes.
        for field in [2_000, tag_length, 1, 0, 0, 0] {
            bytes.extend_from_slice(&u32::to_le_bytes(field));
        }
        bytes
    }

    #[test]
    fn an_ape_footer_that_says_its_tag_is_longer_than_the_file_changes_nothing() {
        let directory = tempfile::tempdir().unwrap();
        let analyze_with_footer = |name: &str| {
            let path = directory.path().join(name);
            fs::write(&path, with_an_ape_footer_too_long(name)).unwrap();
            analyze(&path, &Arc::new(ReadGate::new()), || false)
        };

        for name in ["mp3-cbr.mp3", "vorbis.ogg", "wav.wav", "flac.flac"] {
            let result = analyze_with_footer(name);

            assert_eq!(result, Ok(analyze_fixture(name)), "{name}");
        }
    }

    /// A file on a drive that fails one seek.
    struct OneBadSeek {
        inner: Cursor<Vec<u8>>,
        seeks: Arc<AtomicUsize>,
        fails_at: usize,
    }

    impl Read for OneBadSeek {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            self.inner.read(buffer)
        }
    }

    impl Seek for OneBadSeek {
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            if self.seeks.fetch_add(1, Ordering::SeqCst) == self.fails_at {
                return Err(io::ErrorKind::ConnectionReset.into());
            }
            self.inner.seek(to)
        }
    }

    impl MediaSource for OneBadSeek {
        fn is_seekable(&self) -> bool {
            true
        }

        fn byte_len(&self) -> Option<u64> {
            Some(self.inner.get_ref().len() as u64)
        }
    }

    #[test]
    fn a_seek_that_the_drive_fails_fails_the_pass_even_when_the_decoder_goes_on() {
        for name in FORMATS {
            let path = fixture(name);
            let run = |fails_at| {
                let seeks = Arc::new(AtomicUsize::new(0));
                let media = OneBadSeek {
                    inner: Cursor::new(fs::read(&path).unwrap()),
                    seeks: Arc::clone(&seeks),
                    fails_at,
                };
                let result = analyze_media(Box::new(media), extension_of(&path), || false);
                (result, seeks.load(Ordering::SeqCst))
            };
            let (whole, seeks) = run(usize::MAX);
            assert!(whole.is_ok() && seeks > 0, "{name}");

            for fails_at in 0..seeks {
                assert_eq!(run(fails_at).0, DROPPED, "{name}: seek {fails_at}");
            }
        }
    }

    #[test]
    fn a_missing_file_fails() {
        let result = analyze(
            Path::new("/nonexistent/song.mp3"),
            &Arc::new(ReadGate::new()),
            || false,
        );

        assert_eq!(
            result,
            Err(AnalysisError::Failed(LoadError::Io(
                io::ErrorKind::NotFound
            )))
        );
    }

    #[test]
    fn the_pass_waits_while_a_deck_loads_or_seeks() {
        let read_gate = Arc::new(ReadGate::new());
        let deck_busy = read_gate.deck_busy();
        let (done_sender, done) = std::sync::mpsc::channel();
        let pass_gate = Arc::clone(&read_gate);
        let pass = thread::spawn(move || {
            let result = analyze(&fixture("mp3-cbr.mp3"), &pass_gate, || false);
            done_sender.send(()).unwrap();
            result
        });

        assert!(done.recv_timeout(Duration::from_millis(300)).is_err());
        drop(deck_busy);

        assert!(done.recv_timeout(Duration::from_secs(10)).is_ok());
        assert!(pass.join().unwrap().is_ok());
    }

    #[test]
    fn an_mp3_has_a_seek_point_every_second_that_starts_on_a_frame() {
        for name in MP3S {
            let path = fixture(name);
            let file = fs::read(&path).unwrap();

            let points = analyze_fixture(name).seek_points;

            assert!(points.len() >= 2, "{name}: {} points", points.len());
            for point in points.points() {
                let start = point.byte_offset as usize;
                assert_eq!(file[start..start + 4], point.header, "{name}");
                assert_eq!(point.header[0], 0xFF, "{name}");
            }
            let seconds: Vec<i64> = points
                .points()
                .iter()
                .map(|point| point.timestamp / 44_100)
                .collect();
            assert_eq!(
                seconds,
                (1..=seconds.len() as i64).collect::<Vec<_>>(),
                "{name}"
            );
        }
    }

    #[test]
    fn seek_points_stay_on_frames_across_frames_that_fail_to_decode() {
        let mp3 = long_mp3(3);
        let (media, _) = counting(mp3.clone());

        let points = analyze_media(media, Some("mp3"), || false)
            .unwrap()
            .seek_points;

        assert!(points.len() >= 8);
        for point in points.points() {
            let start = point.byte_offset as usize;
            assert_eq!(mp3[start..start + 4], point.header);
        }
    }

    #[test]
    fn other_formats_have_no_seek_points() {
        for name in ["flac.flac", "vorbis.ogg", "wav.wav", "aac-faststart.m4a"] {
            assert!(analyze_fixture(name).seek_points.is_empty(), "{name}");
        }
    }

    #[test]
    fn stored_peaks_are_served_by_the_media_protocol() {
        let cache = tempfile::tempdir().unwrap();
        let analysis = analyze_fixture("flac.flac");

        analysis.store(cache.path(), SONG_ID).unwrap();

        for level in 0..PEAK_LEVELS {
            let request = http::Request::get(format!(
                "streamline-media://localhost/peaks/{SONG_ID}?level={level}"
            ))
            .body(Vec::new())
            .unwrap();
            let response = streamline_core::media_protocol::respond(cache.path(), &[], &request);
            assert_eq!(response.status(), 200, "level {level}");
            assert_eq!(response.body(), &analysis.peaks.level_bytes(level));
        }
    }

    #[test]
    fn stored_seek_points_are_read_back() {
        let cache = tempfile::tempdir().unwrap();
        let analysis = analyze_fixture("mp3-cbr.mp3");

        analysis.store(cache.path(), SONG_ID).unwrap();

        assert_eq!(
            read_seek_points(cache.path(), SONG_ID),
            Some(analysis.seek_points)
        );
        assert_eq!(
            read_seek_points(cache.path(), &SONG_ID.replace('d', "e")),
            None
        );
    }

    #[test]
    fn a_song_id_that_climbs_out_of_the_cache_is_refused() {
        let outer = tempfile::tempdir().unwrap();
        let cache = outer.path().join("cache");
        fs::create_dir(&cache).unwrap();
        let analysis = analyze_fixture("mp3-cbr.mp3");

        for song_id in [
            "../../escape",
            "..",
            "a/../../b",
            "",
            "D2CB26A4358F79C069D3542F5DFEC22B",
        ] {
            let error = analysis.store(&cache, song_id).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{song_id}");
        }

        assert_eq!(fs::read_dir(&cache).unwrap().count(), 0);
        assert_eq!(fs::read_dir(outer.path()).unwrap().count(), 1);
        assert_eq!(read_seek_points(&cache, "../../escape"), None);
    }
}
