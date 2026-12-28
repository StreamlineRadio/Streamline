//! The analysis pass: one decode of a song that makes everything the UI and the deck want to know
//! about the file. For now that is its peaks and, for an MP3, its seek points. Loudness (MED-08)
//! and silence-trim cues (MED-09) join the same pass.
//!
//! The pass reads the file through the [`ReadGate`], so it waits while a deck loads or seeks, and
//! it takes no resampling or engine formatting: it works on the audio as decoded.

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::panic::{self, AssertUnwindSafe};
use std::path::Path;
use std::sync::Arc;

use streamline_core::media_protocol::{is_song_id, peaks_path};
use symphonia::core::io::MediaSource;
use tempfile::NamedTempFile;

use crate::peaks::{PEAK_LEVELS, PeaksBuilder};
use crate::seek_points::{SeekPointsBuilder, seek_points_path};
use crate::source::{Source, packet_error};
use crate::{LoadError, Peaks, ReadGate, SeekPoints};

/// What one pass learned about a song.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Analysis {
    pub peaks: Peaks,
    /// Empty unless the file is an MP3.
    pub seek_points: SeekPoints,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnalysisError {
    Cancelled,
    Failed(LoadError),
}

/// Analyses the file at `path`. `cancelled` is asked between packets, and the pass returns
/// [`AnalysisError::Cancelled`] as soon as it says yes.
pub fn analyze(
    path: &Path,
    read_gate: &Arc<ReadGate>,
    cancelled: impl Fn() -> bool,
) -> Result<Analysis, AnalysisError> {
    let file = File::open(path).map_err(|err| AnalysisError::Failed(LoadError::Io(err.kind())))?;
    let media = GatedFile {
        file,
        read_gate: Arc::clone(read_gate),
    };
    let extension = path.extension().and_then(|extension| extension.to_str());
    analyze_media(Box::new(media), extension, cancelled)
}

/// Analyses a stream. `extension` is a hint for the format, as in [`analyze`]. A panic in a decoder
/// fails the analysis like a corrupt file does.
pub(crate) fn analyze_media(
    media: Box<dyn MediaSource>,
    extension: Option<&str>,
    cancelled: impl Fn() -> bool,
) -> Result<Analysis, AnalysisError> {
    panic::catch_unwind(AssertUnwindSafe(|| decode(media, extension, cancelled)))
        .unwrap_or(Err(AnalysisError::Failed(LoadError::Corrupt)))
}

fn decode(
    media: Box<dyn MediaSource>,
    extension: Option<&str>,
    cancelled: impl Fn() -> bool,
) -> Result<Analysis, AnalysisError> {
    let mut source = Source::open_with_offsets(media, extension).map_err(AnalysisError::Failed)?;
    let mut peaks = PeaksBuilder::new(source.sample_rate);
    let mut seek_points = SeekPointsBuilder::new(source.sample_rate);
    let mut heard_audio = false;
    loop {
        if cancelled() {
            return Err(AnalysisError::Cancelled);
        }
        let packet = source
            .next_packet()
            .map_err(|err| AnalysisError::Failed(packet_error(err)))?;
        let Some(packet) = packet else { break };
        heard_audio = true;
        peaks.push(packet.samples, packet.channels);
        if let Some((offset, header)) = packet.location {
            seek_points.observe(packet.timestamp, offset, header);
        }
    }
    if !heard_audio {
        return Err(AnalysisError::Failed(LoadError::NoAudio));
    }
    Ok(Analysis {
        peaks: peaks.finish(),
        seek_points: seek_points.finish(),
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

fn write_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let directory = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(directory)?;
    let mut file = NamedTempFile::new_in(directory)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|err| err.error)?;
    Ok(())
}

/// A file whose every read waits for the [`ReadGate`], so the pass yields to decks.
struct GatedFile {
    file: File,
    read_gate: Arc<ReadGate>,
}

impl Read for GatedFile {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.read_gate.read(|| self.file.read(buffer))
    }
}

impl Seek for GatedFile {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.file.seek(to)
    }
}

impl MediaSource for GatedFile {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        self.file.metadata().ok().map(|metadata| metadata.len())
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use std::thread;
    use std::time::Duration;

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
        let polls = AtomicUsize::new(0);

        let result = analyze_media(media, Some("mp3"), || {
            polls.fetch_add(1, Ordering::SeqCst) > 50
        });

        assert_eq!(result, Err(AnalysisError::Cancelled));
        assert!(bytes_read.load(Ordering::SeqCst) < length / 10);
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
