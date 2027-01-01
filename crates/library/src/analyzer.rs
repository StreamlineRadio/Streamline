//! Runs the analysis pass over one song and records the result.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError, RwLock};
use std::thread;
use std::time::Duration;

use streamline_core::pool::{CancelToken, Lane};
use streamline_db::songs::{self, Song, SongAnalysis};
use streamline_db::{Connection, Error, Writer, song_id};
use streamline_media::{
    Analysis, AnalysisError, CoverArt, CoverArtError, LoadError, ReadGate, read_cover_picture,
};

use tokio::sync::oneshot;

use crate::cover_turns::CoverTurns;
use crate::song_reads::{CanStop, NoAnswer, ReadLeftBehind, read_apart};
use crate::{millis, now_millis};

const FIRST_RETRY: Duration = Duration::from_millis(10);
const LAST_RETRY: Duration = Duration::from_secs(1);

/// A song whose reads don't get on for this long hangs. A deck holds them up for 10 seconds at most,
/// and a drive that sleeps takes about as long to start.
pub(crate) const HANG_LIMIT: Duration = Duration::from_secs(30);

/// [`streamline_media::analyze`], in whose place the tests put a pass over a file that breaks.
pub(crate) type AnalyzeFile =
    Arc<dyn Fn(&Path, &Arc<ReadGate>, CanStop) -> Result<Analysis, AnalysisError> + Send + Sync>;

#[derive(Debug, thiserror::Error)]
pub(crate) enum AnalyzeError {
    #[error("the analysis was cancelled")]
    Cancelled,
    #[error("cannot read the file: {0}")]
    Unreadable(io::ErrorKind),
    #[error("the file changed after it was scanned")]
    Changed,
    #[error("the file does not answer")]
    Hangs(ReadLeftBehind),
    #[error("the analysis panicked")]
    Panicked,
    #[error("cannot decode the file: {0:?}")]
    Decode(LoadError),
    #[error("cannot write to the cache: {0}")]
    Cache(io::ErrorKind),
    #[error(transparent)]
    Database(#[from] Error),
}

/// Analyses songs: one decode of the file makes its peaks and seek points, which go to the cache
/// under the song id, and its loudness and cue points, which go in the song row. The cover in its
/// tags goes to the cache too, as thumbnails. For a file that can't be decoded the row records that
/// instead, and for one that stops before the end of the song it records that too. No pass reads
/// either again until the app is updated. A file that can't be read is tried again.
///
/// A song with a new file (a changed size or modification time has a new id) needs another pass,
/// and the cache entries of its old id stay behind for the sweep of the cache.
#[derive(Clone)]
pub(crate) struct Analyzer {
    writer: Arc<Writer>,
    read_gate: Arc<ReadGate>,
    cache_dir: PathBuf,
    /// Read while the files of a song go into the cache, until its row says so. Whoever deletes
    /// files from the cache writes it.
    cache_lock: Arc<RwLock<()>>,
    /// Every clone of the analyzer shares them.
    cover_turns: Arc<CoverTurns>,
    pub(crate) analyze_file: AnalyzeFile,
    pub(crate) hang_limit: Duration,
}

/// What an analysis says about a song in the lists.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Analyzed {
    pub length: Duration,
    pub stops_early: bool,
}

/// What the reads of a song found out.
struct SongRead {
    analysis: Analysis,
    cover_art: Option<CoverArt>,
}

impl Analyzer {
    pub(crate) fn new(
        writer: Arc<Writer>,
        read_gate: Arc<ReadGate>,
        cache_dir: PathBuf,
        cache_lock: Arc<RwLock<()>>,
    ) -> Self {
        Self {
            writer,
            read_gate,
            cache_dir,
            cache_lock,
            cover_turns: Arc::default(),
            analyze_file: Arc::new(|path, read_gate, cancelled| {
                streamline_media::analyze(path, read_gate, move || cancelled())
            }),
            hang_limit: HANG_LIMIT,
        }
    }

    /// Analyses one song on a thread of the pool. `None` for a song that needs no analysis: nothing is
    /// done then.
    pub(crate) fn run(
        &self,
        song: &Song,
        lane: Lane,
        cancel: &CancelToken,
    ) -> Result<Option<Analyzed>, AnalyzeError> {
        if !song.needs_analysis() {
            return Ok(None);
        }
        let read = {
            let analyzer = self.clone();
            let song = song.clone();
            move |cancelled: CanStop| analyzer.read(&song, lane, &cancelled)
        };
        let read = read_apart(lane, cancel, self.hang_limit, read, || {}).map_err(|no_answer| {
            match no_answer {
                NoAnswer::Cancelled => AnalyzeError::Cancelled,
                NoAnswer::Hangs(read) => AnalyzeError::Hangs(read),
                NoAnswer::Panicked => AnalyzeError::Panicked,
                NoAnswer::NotStarted(kind) => AnalyzeError::Unreadable(kind),
            }
        })?;
        let SongRead {
            analysis,
            cover_art,
        } = match read {
            Err(AnalyzeError::Decode(reason)) if fails_until_the_file_changes(&reason) => {
                self.mark_failed(song, &reason, cancel)?;
                return Err(AnalyzeError::Decode(reason));
            }
            read => read?,
        };
        let _cache_lock = self
            .cache_lock
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        analysis
            .store(&self.cache_dir, &song.id)
            .map_err(|err| AnalyzeError::Cache(err.kind()))?;
        let has_cover_art =
            cover_art.is_some_and(|cover_art| self.store_cover_art(song, &cover_art));
        self.record(song, &analysis, has_cover_art, cancel)?;
        Ok(Some(Analyzed {
            length: analysis.duration,
            stops_early: analysis.stops_early,
        }))
    }

    /// Everything that reads the file of the song.
    fn read(&self, song: &Song, lane: Lane, cancelled: &CanStop) -> Result<SongRead, AnalyzeError> {
        self.read_gate.read(|| check_unchanged(song))?;
        let path = Path::new(&song.path);
        let analysis =
            (self.analyze_file)(path, &self.read_gate, Arc::clone(cancelled)).map_err(|err| {
                match err {
                    AnalysisError::Cancelled => AnalyzeError::Cancelled,
                    AnalysisError::Failed(reason) => AnalyzeError::Decode(reason),
                }
            })?;
        let cover_art = self.make_cover_art(song, lane, cancelled)?;
        Ok(SongRead {
            analysis,
            cover_art,
        })
    }

    /// The cover of the song. `None` when it has none, or none that can be used: that is logged,
    /// and the rest of the analysis stands. A read that fails ends the pass, as it does for the
    /// audio, so the next pass tries again.
    fn make_cover_art(
        &self,
        song: &Song,
        lane: Lane,
        cancelled: &CanStop,
    ) -> Result<Option<CoverArt>, AnalyzeError> {
        let cover_art = match read_cover_picture(Path::new(&song.path), &self.read_gate) {
            Ok(None) => return Ok(None),
            Ok(Some(picture)) => {
                let _turn = self
                    .cover_turns
                    .take(lane, || cancelled())
                    .ok_or(AnalyzeError::Cancelled)?;
                picture.to_cover_art()
            }
            Err(CoverArtError::Io(kind)) => return Err(AnalyzeError::Decode(LoadError::Io(kind))),
            Err(err) => Err(err),
        };
        Ok(cover_art
            .inspect_err(|reason| {
                tracing::warn!(
                    ?reason,
                    path = song.path,
                    "a song has a cover that cannot be used"
                );
            })
            .ok())
    }

    /// Puts the cover of the song in the cache. When that fails it is logged, and the song has no
    /// cover until its file changes.
    fn store_cover_art(&self, song: &Song, cover_art: &CoverArt) -> bool {
        cover_art
            .store(&self.cache_dir, &song.id)
            .inspect_err(|err| {
                tracing::warn!(%err, path = song.path, "cannot write the cover of a song to the cache");
            })
            .is_ok()
    }

    /// Writes what the pass found out about the song, and returns once that is committed. A song
    /// whose file changed meanwhile has a new id by now, so nothing is written for it.
    fn record(
        &self,
        song: &Song,
        analysis: &Analysis,
        has_cover_art: bool,
        cancel: &CancelToken,
    ) -> Result<(), AnalyzeError> {
        let measured = SongAnalysis {
            duration_sec: Some(analysis.duration.as_secs_f64()),
            loudness_lufs: analysis.loudness.integrated_lufs,
            true_peak_dbtp: analysis.loudness.true_peak_dbtp,
            cue_in_ms: analysis.cue_points.in_ms,
            cue_out_ms: analysis.cue_points.out_ms,
            has_cover_art,
            stops_early: analysis.stops_early,
        };
        let analyzed_at = now_millis();
        let id = song.id.clone();
        let recorded = self.write(cancel, move |conn| {
            songs::set_analysis(conn, &id, &measured, analyzed_at)
        })?;
        if recorded && analysis.stops_early {
            tracing::warn!(
                path = song.path,
                "a song is damaged and stops before its end"
            );
        }
        Ok(())
    }

    /// Writes that the song's file can't be decoded, and logs why once that is committed. Like
    /// [`Analyzer::record`], it writes nothing for a song whose file changed meanwhile.
    fn mark_failed(
        &self,
        song: &Song,
        reason: &LoadError,
        cancel: &CancelToken,
    ) -> Result<(), AnalyzeError> {
        let id = song.id.clone();
        let marked = self.write(cancel, move |conn| songs::set_analysis_failed(conn, &id))?;
        if marked {
            tracing::warn!(
                ?reason,
                path = song.path,
                "cannot decode a song, leaving it until its file changes or the app is updated"
            );
        }
        Ok(())
    }

    fn write<T: Send + 'static>(
        &self,
        cancel: &CancelToken,
        change: impl Fn(&Connection) -> Result<T, Error> + Clone + Send + 'static,
    ) -> Result<T, AnalyzeError> {
        write_committed(&self.writer, cancel, change)?.ok_or(AnalyzeError::Cancelled)
    }
}

/// Makes `change` on the writer, again after a pause while its queue is full, and returns what it
/// returned once that is committed. `None` when it is cancelled before the writer has it, and then
/// nothing is written.
pub(crate) fn write_committed<T: Send + 'static>(
    writer: &Writer,
    cancel: &CancelToken,
    change: impl Fn(&Connection) -> Result<T, Error> + Clone + Send + 'static,
) -> Result<Option<T>, Error> {
    let mut pause = FIRST_RETRY;
    while !cancel.is_cancelled() {
        let change = change.clone();
        let (sender, written) = oneshot::channel();
        let queued = writer.write(move |conn| {
            let _ = sender.send(change(conn)?);
            Ok(())
        });
        match queued {
            Ok(committed) => {
                committed
                    .blocking_recv()
                    .map_err(|_| Error::WriterStopped)??;
                return written
                    .blocking_recv()
                    .map(Some)
                    .map_err(|_| Error::WriterStopped);
            }
            Err(Error::WriterFull) => {
                thread::sleep(pause);
                pause = (pause * 2).min(LAST_RETRY);
            }
            Err(err) => return Err(err),
        }
    }
    Ok(None)
}

/// Whether another pass of this version over the same file would fail in the same way. A read that
/// failed can work later: a share comes back, or a permission is restored.
pub(crate) fn fails_until_the_file_changes(reason: &LoadError) -> bool {
    match reason {
        LoadError::Empty
        | LoadError::Truncated
        | LoadError::Unsupported
        | LoadError::UnsupportedCodec
        | LoadError::NoAudio
        | LoadError::Corrupt => true,
        LoadError::Io(_) | LoadError::Busy => false,
    }
}

/// The file must still be the one the song's id was made from, or its peaks would be cached
/// under the id of other audio.
fn check_unchanged(song: &Song) -> Result<(), AnalyzeError> {
    let unreadable = |err: io::Error| AnalyzeError::Unreadable(err.kind());
    let metadata = fs::metadata(&song.path).map_err(unreadable)?;
    let modified = metadata.modified().map_err(unreadable)?;
    let id = song_id(&song.path, metadata.len() as i64, millis(modified));
    if id == song.id {
        Ok(())
    } else {
        Err(AnalyzeError::Changed)
    }
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    #[cfg(unix)]
    use std::fs::Permissions;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    use std::sync::{Mutex, mpsc};
    use std::time::SystemTime;

    use lofty::config::WriteOptions;
    use lofty::file::TaggedFileExt;
    use lofty::picture::Picture;
    use lofty::tag::{Tag, TagExt};
    use streamline_core::media_protocol::{ART_SIZES, ArtFormat, art_path, peaks_path};
    use streamline_core::pool::{BackgroundPool, JobError, JobHandle};
    use streamline_db::Connection;
    use streamline_media::{PEAK_LEVELS, analyze_broken_file, read_seek_points};
    use tempfile::TempDir;

    use super::*;
    use crate::testing::TestLibrary;

    const WAIT: Duration = Duration::from_secs(10);

    fn block_on<T>(future: impl Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(future)
    }

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/audio")
            .join(name)
    }

    fn set_cover(path: &Path, cover: &[u8]) {
        let mut tag = Tag::new(lofty::read_from_path(path).unwrap().primary_tag_type());
        tag.push_picture(Picture::unchecked(cover.to_vec()).build());
        tag.save_to_path(path, WriteOptions::default()).unwrap();
    }

    /// Two halves, 64 x 32 pixels.
    fn cover() -> Vec<u8> {
        fs::read(fixture("../pictures/progressive.jpg")).unwrap()
    }

    type Outcome = Result<Option<Analyzed>, AnalyzeError>;

    fn submit(
        pool: &BackgroundPool,
        analyzer: &Analyzer,
        song: &Song,
        lane: Lane,
    ) -> JobHandle<Outcome> {
        let analyzer = analyzer.clone();
        let song = song.clone();
        pool.submit(lane, &song.id.clone(), move |cancel| {
            analyzer.run(&song, lane, cancel)
        })
        .unwrap()
    }

    struct Setup {
        analyzer: Analyzer,
        pool: BackgroundPool,
        writer: Arc<Writer>,
        read_gate: Arc<ReadGate>,
        reader: Connection,
        music: PathBuf,
        cache: PathBuf,
        _dir: TempDir,
    }

    impl Setup {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let db_path = dir.path().join("streamline.db");
            let writer = Arc::new(Writer::spawn(streamline_db::open(&db_path).unwrap()));
            let read_gate = Arc::new(ReadGate::new());
            let pool = BackgroundPool::new();
            let music = dir.path().join("music");
            let cache = dir.path().join("cache");
            fs::create_dir(&music).unwrap();
            Self {
                analyzer: Analyzer::new(
                    Arc::clone(&writer),
                    Arc::clone(&read_gate),
                    cache.clone(),
                    Arc::default(),
                ),
                pool,
                writer,
                read_gate,
                reader: streamline_db::open(&db_path).unwrap(),
                music,
                cache,
                _dir: dir,
            }
        }

        /// Copies a fixture into the music folder and adds it to the library the way a scan
        /// does.
        fn add_song(&self, fixture_name: &str, name: &str) -> Song {
            let path = self.music.join(name);
            fs::copy(fixture(fixture_name), &path).unwrap();
            self.scan(&path)
        }

        /// Upserts the song for the file as it is now.
        fn scan(&self, path: &Path) -> Song {
            let metadata = fs::metadata(path).unwrap();
            let path = path.to_str().unwrap().to_owned();
            let size = metadata.len() as i64;
            let mtime = millis(metadata.modified().unwrap());
            let song = Song {
                id: song_id(&path, size, mtime),
                path,
                file_size: size,
                file_mtime: mtime,
                title: None,
                artist: None,
                album: None,
                duration_sec: None,
                sample_rate: None,
                channels: None,
                bitrate_kbps: None,
                codec: None,
                added_at: 1,
                last_played_at: None,
                play_count: 0,
                missing: false,
                peaks_key: None,
                analyzed_at: None,
                analysis_failed_key: None,
                analysis_failed_version: None,
                artwork_key: None,
            };
            let to_write = song.clone();
            block_on(async {
                self.writer
                    .write(move |conn| songs::upsert(conn, &to_write))
                    .unwrap()
                    .await
                    .unwrap()
                    .unwrap();
            });
            self.song(&song.path)
        }

        /// Like [`Setup::add_song`], for a file with these bytes as its cover.
        fn add_song_with_cover(&self, fixture_name: &str, name: &str, cover: &[u8]) -> Song {
            let path = self.music.join(name);
            fs::copy(fixture(fixture_name), &path).unwrap();
            set_cover(&path, cover);
            self.scan(&path)
        }

        /// Which of the thumbnails of the song the cache has.
        fn stored_art(&self, song: &Song) -> [bool; ART_SIZES.len()] {
            ART_SIZES.map(|size| {
                ArtFormat::ALL
                    .iter()
                    .any(|format| art_path(&self.cache, &song.id, size, *format).is_file())
            })
        }

        fn song(&self, path: &str) -> Song {
            songs::get_by_path(&self.reader, path).unwrap().unwrap()
        }

        fn analyzed(&self, song: &Song) -> bool {
            let row = self.song(&song.path);
            row.analyzed_at.is_some() && row.peaks_key.as_deref() == Some(row.id.as_str())
        }

        /// The row of the song is marked as one that failed to decode.
        fn marked(&self, song: &Song) -> bool {
            let row = self.song(&song.path);
            row.analysis_failed_key.as_deref() == Some(row.id.as_str())
        }

        fn analyze(&self, song: &Song, lane: Lane) -> JobHandle<Outcome> {
            submit(&self.pool, &self.analyzer, song, lane)
        }

        fn run(&self, song: &Song, lane: Lane) -> Outcome {
            block_on(self.analyze(song, lane).join()).unwrap()
        }

        /// Every read of the pass fails or panics once `broken_after` bytes are read.
        fn break_reads(&mut self, broken_after: u64, panics: bool) {
            self.analyzer.analyze_file = Arc::new(move |path, read_gate, cancelled| {
                analyze_broken_file(path, broken_after, panics, read_gate, move || cancelled())
            });
        }

        /// The pass reads the file as it is again.
        fn mend_reads(&mut self) {
            self.analyzer.analyze_file = Arc::new(|path, read_gate, cancelled| {
                streamline_media::analyze(path, read_gate, move || cancelled())
            });
        }

        /// Holds a pass back before it opens the file: the receiver hears that it got there, and
        /// the sender lets it go on.
        fn pause_the_pass(&mut self) -> (mpsc::Receiver<()>, mpsc::Sender<()>) {
            let (arrived_sender, arrived) = mpsc::channel();
            let (release, released) = mpsc::channel::<()>();
            let released = Mutex::new(released);
            self.analyzer.analyze_file = Arc::new(move |path, read_gate, cancelled| {
                arrived_sender.send(()).unwrap();
                released.lock().unwrap().recv().unwrap();
                streamline_media::analyze(path, read_gate, move || cancelled())
            });
            (arrived, release)
        }

        /// Fills every thread of the bulk lane with a job that waits until the sender is dropped.
        fn occupy_bulk_lane(&self) -> mpsc::Sender<()> {
            let (release, released) = mpsc::channel::<()>();
            let released = Arc::new(Mutex::new(released));
            let (started_sender, started) = mpsc::channel();
            let threads = self.pool.thread_count(Lane::Bulk);
            for index in 0..threads {
                let released = Arc::clone(&released);
                let started_sender = started_sender.clone();
                drop(
                    self.pool
                        .submit(Lane::Bulk, &format!("occupied-{index}"), move |_| {
                            started_sender.send(()).unwrap();
                            let _ = released.lock().unwrap().recv();
                        })
                        .unwrap(),
                );
            }
            for _ in 0..threads {
                started.recv_timeout(WAIT).expect("a bulk thread started");
            }
            release
        }
    }

    #[test]
    fn an_analysis_stores_the_peaks_and_seek_points_and_marks_the_song() {
        let setup = Setup::new();
        let song = setup.add_song("mp3-cbr.mp3", "a.mp3");
        assert!(song.needs_analysis());

        let outcome = block_on(setup.analyze(&song, Lane::Bulk).join());

        assert!(matches!(outcome, Ok(Ok(_))), "{outcome:?}");
        let analyzed = setup.song(&song.path);
        assert!(!analyzed.needs_analysis());
        assert_eq!(analyzed.peaks_key.as_deref(), Some(song.id.as_str()));
        assert!(analyzed.analyzed_at.is_some());
        for level in 0..PEAK_LEVELS {
            let peaks = fs::read(peaks_path(&setup.cache, &song.id, level as u8)).unwrap();
            assert!(
                !peaks.is_empty() && peaks.len().is_multiple_of(2),
                "level {level}"
            );
        }
        let seek_points = read_seek_points(&setup.cache, &song.id).unwrap();
        assert!(!seek_points.is_empty());
    }

    #[test]
    fn an_analysis_stores_the_loudness_the_true_peak_and_the_cue_points() {
        let setup = Setup::new();
        for (fixture_name, name) in [
            ("silence/edges.flac", "edges.flac"),
            ("silence/silent.flac", "silent.flac"),
        ] {
            let song = setup.add_song(fixture_name, name);

            setup.run(&song, Lane::Bulk).unwrap();

            let read_gate = Arc::new(ReadGate::new());
            let measured =
                streamline_media::analyze(&fixture(fixture_name), &read_gate, || false).unwrap();
            assert_eq!(
                songs::get_analysis(&setup.reader, &song.id).unwrap(),
                Some(SongAnalysis {
                    duration_sec: Some(measured.duration.as_secs_f64()),
                    loudness_lufs: measured.loudness.integrated_lufs,
                    true_peak_dbtp: measured.loudness.true_peak_dbtp,
                    cue_in_ms: measured.cue_points.in_ms,
                    cue_out_ms: measured.cue_points.out_ms,
                    has_cover_art: false,
                    stops_early: false,
                }),
                "{name}"
            );
        }
    }

    #[test]
    fn an_analysis_gives_a_song_that_does_not_say_how_long_it_is_its_real_duration() {
        let setup = Setup::new();
        for (fixture_name, seconds) in [("silence/gap.aac", 24.03), ("mp3-vbr-notoc.mp3", 3.03)] {
            let song = setup.add_song(fixture_name, fixture_name.rsplit('/').next().unwrap());
            assert_eq!(song.duration_sec, None);

            setup.run(&song, Lane::Bulk).unwrap();

            let duration = setup.song(&song.path).duration_sec.unwrap();
            assert!(
                (duration - seconds).abs() < 0.05,
                "{fixture_name}: {duration} s"
            );
        }
    }

    #[test]
    fn an_analysis_stores_the_cover_and_sets_the_artwork_key() {
        let setup = Setup::new();
        let see_through = fs::read(fixture("../pictures/palette.png")).unwrap();
        for (fixture_name, name, cover) in [
            ("mp3-cbr.mp3", "a.mp3", cover()),
            ("flac.flac", "a.flac", cover()),
            ("aac-faststart.m4a", "a.m4a", cover()),
            ("flac.flac", "see-through.flac", see_through),
        ] {
            let song = setup.add_song_with_cover(fixture_name, name, &cover);

            setup.run(&song, Lane::Bulk).unwrap();

            let analyzed = setup.song(&song.path);
            assert_eq!(analyzed.artwork_key.as_deref(), Some(song.id.as_str()));
            assert!(setup.analyzed(&song), "{name}");
            assert_eq!(setup.stored_art(&song), [true; _], "{name}");
        }
    }

    #[test]
    fn a_song_without_a_cover_is_analysed_and_has_no_artwork_key() {
        let setup = Setup::new();
        let song = setup.add_song("mp3-cbr.mp3", "a.mp3");

        setup.run(&song, Lane::Bulk).unwrap();

        assert!(setup.analyzed(&song));
        assert_eq!(setup.song(&song.path).artwork_key, None);
        assert_eq!(setup.stored_art(&song), [false; _]);
    }

    #[test]
    fn a_cover_that_cannot_be_used_does_not_fail_the_analysis() {
        let setup = Setup::new();
        let cut_off = &cover()[..200];
        for (name, bytes) in [("cut-off.flac", cut_off), ("text.flac", b"not a picture")] {
            let song = setup.add_song_with_cover("flac.flac", name, bytes);

            setup.run(&song, Lane::Bulk).unwrap();

            assert!(setup.analyzed(&song), "{name}");
            assert!(!setup.marked(&song), "{name}");
            assert_eq!(setup.song(&song.path).artwork_key, None, "{name}");
            assert_eq!(setup.stored_art(&song), [false; _], "{name}");
        }
    }

    #[test]
    fn a_cover_that_cannot_be_stored_does_not_fail_the_analysis() {
        let setup = Setup::new();
        fs::create_dir(&setup.cache).unwrap();
        fs::write(setup.cache.join("art"), "a file where the folder goes").unwrap();
        let song = setup.add_song_with_cover("flac.flac", "a.flac", &cover());

        setup.run(&song, Lane::Bulk).unwrap();

        assert!(setup.analyzed(&song));
        assert_eq!(setup.song(&song.path).artwork_key, None);
    }

    #[test]
    fn a_share_that_drops_before_the_cover_is_read_ends_the_pass_and_the_next_tries_again() {
        let mut setup = Setup::new();
        let song = setup.add_song_with_cover("flac.flac", "a.flac", &cover());
        let elsewhere = setup.music.join("elsewhere");
        let dropped_to = elsewhere.clone();
        setup.analyzer.analyze_file = Arc::new(move |path, read_gate, cancelled| {
            let analysis = streamline_media::analyze(path, read_gate, move || cancelled());
            fs::rename(path, &dropped_to).unwrap();
            analysis
        });

        let outcome = setup.run(&song, Lane::Bulk);

        assert!(
            matches!(
                outcome,
                Err(AnalyzeError::Decode(LoadError::Io(io::ErrorKind::NotFound)))
            ),
            "{outcome:?}"
        );
        assert!(!setup.marked(&song));
        assert!(setup.song(&song.path).needs_analysis());
        assert!(!setup.cache.exists(), "something is stored");

        fs::rename(&elsewhere, &song.path).unwrap();
        setup.mend_reads();
        setup.run(&setup.song(&song.path), Lane::Bulk).unwrap();

        assert!(setup.analyzed(&song));
        assert_eq!(setup.stored_art(&song), [true; _]);
    }

    #[test]
    fn a_cover_waits_for_its_turn_until_the_job_is_cancelled() {
        let setup = Setup::new();
        let first = setup.add_song_with_cover("flac.flac", "a.flac", &cover());
        let second = setup.add_song_with_cover("flac.flac", "b.flac", &cover());
        let without_cover = setup.add_song("flac.flac", "c.flac");
        let turn = setup.analyzer.cover_turns.take(Lane::Bulk, || false);

        setup.run(&without_cover, Lane::Bulk).unwrap();
        let cancelled = setup.analyze(&first, Lane::Bulk);
        let waiting = setup.analyze(&second, Lane::Interactive);
        thread::sleep(Duration::from_millis(500));
        assert!(!setup.analyzed(&first) && !setup.analyzed(&second));
        cancelled.cancel();
        assert!(matches!(
            block_on(cancelled.join()),
            Err(JobError::Cancelled)
        ));
        assert!(!peaks_path(&setup.cache, &first.id, 0).exists());

        drop(turn);

        block_on(waiting.join()).unwrap().unwrap();
        assert_eq!(setup.stored_art(&second), [true; _]);
    }

    #[test]
    fn a_song_that_loses_its_cover_loses_its_artwork_key() {
        let setup = Setup::new();
        let song = setup.add_song_with_cover("flac.flac", "a.flac", &cover());
        setup.run(&song, Lane::Bulk).unwrap();

        let without_cover = setup.add_song("flac.flac", "a.flac");
        assert_ne!(without_cover.id, song.id);
        setup.run(&without_cover, Lane::Bulk).unwrap();

        assert!(setup.analyzed(&without_cover));
        assert_eq!(setup.song(&song.path).artwork_key, None);
        assert_eq!(setup.stored_art(&without_cover), [false; _]);
    }

    #[test]
    fn a_song_that_is_analysed_is_not_decoded_again() {
        let setup = Setup::new();
        let song = setup.add_song("flac.flac", "a.flac");
        block_on(setup.analyze(&song, Lane::Bulk).join())
            .unwrap()
            .unwrap();
        let analyzed = setup.song(&song.path);
        // A second pass would fail on the missing file.
        fs::remove_file(&song.path).unwrap();

        let outcome = block_on(setup.analyze(&analyzed, Lane::Bulk).join());

        assert!(matches!(outcome, Ok(Ok(_))), "{outcome:?}");
    }

    #[test]
    fn a_changed_modification_time_invalidates_the_analysis() {
        let setup = Setup::new();
        let song = setup.add_song("flac.flac", "a.flac");
        block_on(setup.analyze(&song, Lane::Bulk).join())
            .unwrap()
            .unwrap();
        assert!(setup.analyzed(&song));

        let touched = File::options().write(true).open(&song.path).unwrap();
        touched
            .set_modified(SystemTime::now() + Duration::from_secs(60))
            .unwrap();
        let rescanned = setup.scan(Path::new(&song.path));

        assert_ne!(rescanned.id, song.id);
        assert!(rescanned.needs_analysis());
        block_on(setup.analyze(&rescanned, Lane::Bulk).join())
            .unwrap()
            .unwrap();
        let analyzed = setup.song(&song.path);
        assert!(!analyzed.needs_analysis());
        assert_eq!(analyzed.peaks_key.as_deref(), Some(rescanned.id.as_str()));
        assert!(peaks_path(&setup.cache, &rescanned.id, 0).exists());
    }

    #[test]
    fn a_file_that_changed_since_the_scan_is_not_analysed() {
        let setup = Setup::new();
        let song = setup.add_song("flac.flac", "a.flac");
        let touched = File::options().write(true).open(&song.path).unwrap();
        touched
            .set_modified(SystemTime::now() + Duration::from_secs(60))
            .unwrap();

        let outcome = block_on(setup.analyze(&song, Lane::Bulk).join());

        assert!(
            matches!(outcome, Ok(Err(AnalyzeError::Changed))),
            "{outcome:?}"
        );
        assert!(!peaks_path(&setup.cache, &song.id, 0).exists());
        assert!(setup.song(&song.path).needs_analysis());
    }

    #[test]
    fn a_file_that_fails_to_decode_is_marked() {
        let setup = Setup::new();
        let song = setup.add_song("bad/zero-channels.wav", "a.wav");

        setup.run(&song, Lane::Bulk).unwrap_err();

        assert!(setup.marked(&song));
        assert!(!setup.analyzed(&song));
        assert!(!setup.song(&song.path).needs_analysis());
    }

    /// The header of a WAV file, and no samples.
    fn wav_without_samples() -> Vec<u8> {
        let mut wav = b"RIFF\x24\0\0\0WAVEfmt \x10\0\0\0".to_vec();
        // PCM, mono, 8000 Hz, 16 bits.
        wav.extend_from_slice(b"\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0");
        wav.extend_from_slice(b"data\0\0\0\0");
        wav
    }

    #[test]
    fn every_reason_that_says_the_file_is_bad_marks_the_song() {
        let setup = Setup::new();
        let silent = setup.music.join("no-samples.wav");
        fs::write(&silent, wav_without_samples()).unwrap();
        let songs = [
            (
                setup.add_song("bad/empty.mp3", "empty.mp3"),
                LoadError::Empty,
            ),
            (
                setup.add_song("bad/truncated.flac", "truncated.flac"),
                LoadError::Truncated,
            ),
            (
                setup.add_song("bad/not-audio.mp3", "not-audio.mp3"),
                LoadError::Unsupported,
            ),
            (
                setup.add_song("bad/alac.m4a", "alac.m4a"),
                LoadError::UnsupportedCodec,
            ),
            (setup.scan(&silent), LoadError::NoAudio),
            (
                setup.add_song("bad/zero-channels.wav", "corrupt.wav"),
                LoadError::Corrupt,
            ),
        ];

        for (song, reason) in songs {
            let outcome = setup.run(&song, Lane::Bulk);

            assert!(
                matches!(&outcome, Err(AnalyzeError::Decode(found)) if *found == reason),
                "{reason:?}: {outcome:?}"
            );
            assert!(setup.marked(&song), "{reason:?}");
            assert!(!setup.song(&song.path).needs_analysis(), "{reason:?}");
        }
    }

    #[test]
    fn a_song_that_is_cut_off_is_marked_and_has_the_waveform_of_what_plays() {
        let setup = Setup::new();
        let path = setup.music.join("cut-off.flac");
        let file = fs::read(fixture("flac.flac")).unwrap();
        fs::write(&path, &file[..file.len() / 2]).unwrap();
        let song = setup.scan(&path);

        setup.run(&song, Lane::Bulk).unwrap();

        let analyzed = setup.song(&song.path);
        assert!(analyzed.is_unplayable() && analyzed.stops_early());
        assert!(!analyzed.needs_analysis());
        assert!(peaks_path(&setup.cache, &song.id, 0).is_file());
    }

    #[test]
    fn a_panic_in_a_decoder_marks_the_song() {
        let mut setup = Setup::new();
        let song = setup.add_song("flac.flac", "a.flac");
        setup.break_reads(100, true);

        let outcome = setup.run(&song, Lane::Bulk);

        assert!(
            matches!(outcome, Err(AnalyzeError::Decode(LoadError::Corrupt))),
            "{outcome:?}"
        );
        assert!(setup.marked(&song));
    }

    #[test]
    fn a_marked_song_that_becomes_next_is_not_read_again() {
        let mut setup = Setup::new();
        let song = setup.add_song("bad/not-audio.mp3", "a.mp3");
        setup.run(&song, Lane::Bulk).unwrap_err();
        setup.analyzer.analyze_file = Arc::new(|path, _, _| panic!("{path:?} was read again"));

        let outcome = setup.run(&setup.song(&song.path), Lane::Interactive);

        assert!(matches!(outcome, Ok(None)), "{outcome:?}");
    }

    /// An analyzer over the library of the test, which caches in `cache`.
    fn analyzer_of(test: &TestLibrary, cache: &TempDir) -> Analyzer {
        Analyzer::new(
            Arc::clone(&test.writer),
            Arc::clone(&test.read_gate),
            cache.path().to_owned(),
            Arc::default(),
        )
    }

    /// The pass fails on `broken`, the file check sees the file turn into `flac.flac`, and the
    /// pass after it stores the peaks.
    fn assert_a_mended_file_is_analysed_again(broken: &[u8]) {
        let test = TestLibrary::new();
        let cache = tempfile::tempdir().unwrap();
        let analyzer = analyzer_of(&test, &cache);
        let path = test.create("a.flac", broken);
        test.import_music();
        let failed = test.song(&path).unwrap();
        let outcome = block_on(submit(&test.pool, &analyzer, &failed, Lane::Bulk).join());
        assert!(
            matches!(outcome, Ok(Err(AnalyzeError::Decode(_)))),
            "{outcome:?}"
        );
        assert!(!test.song(&path).unwrap().needs_analysis());

        fs::write(&path, fs::read(fixture("flac.flac")).unwrap()).unwrap();
        // A time of its own, so the check sees a change also when the size is the same.
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(SystemTime::now() + Duration::from_secs(60))
            .unwrap();
        test.library
            .check_files(std::slice::from_ref(&failed.id))
            .unwrap();
        test.wait_until_checks_done();

        let changed = test.song(&path).unwrap();
        assert_ne!(changed.id, failed.id);
        assert!(changed.needs_analysis());
        let outcome = block_on(submit(&test.pool, &analyzer, &changed, Lane::Bulk).join());
        assert!(matches!(outcome, Ok(Ok(_))), "{outcome:?}");
        assert_eq!(
            test.song(&path).unwrap().peaks_key.as_deref(),
            Some(changed.id.as_str())
        );
        assert!(peaks_path(cache.path(), &changed.id, 0).exists());
    }

    #[test]
    fn a_marked_song_whose_file_changes_size_is_analysed_again() {
        assert_a_mended_file_is_analysed_again(b"this is not audio");
    }

    #[test]
    fn a_marked_song_whose_file_changes_only_its_time_is_analysed_again() {
        let size = fs::metadata(fixture("flac.flac")).unwrap().len();
        assert_a_mended_file_is_analysed_again(&vec![b'x'; size as usize]);
    }

    #[test]
    fn a_file_that_changes_during_a_pass_that_fails_leaves_the_song_unmarked() {
        let mut setup = Setup::new();
        let song = setup.add_song("bad/not-audio.mp3", "a.mp3");
        let (arrived, release) = setup.pause_the_pass();
        let handle = setup.analyze(&song, Lane::Bulk);
        arrived.recv_timeout(WAIT).expect("the pass started");

        let touched = File::options().write(true).open(&song.path).unwrap();
        touched
            .set_modified(SystemTime::now() + Duration::from_secs(60))
            .unwrap();
        let rescanned = setup.scan(Path::new(&song.path));
        release.send(()).unwrap();

        let outcome = block_on(handle.join());
        assert!(
            matches!(outcome, Ok(Err(AnalyzeError::Decode(_)))),
            "{outcome:?}"
        );
        assert_eq!(setup.song(&song.path).analysis_failed_key, None);
        assert!(rescanned.needs_analysis());
        assert!(setup.song(&song.path).needs_analysis());
    }

    #[test]
    fn a_cancelled_pass_marks_no_song() {
        let mut setup = Setup::new();
        let song = setup.add_song("bad/not-audio.mp3", "a.mp3");
        let (arrived, release) = setup.pause_the_pass();
        let handle = setup.analyze(&song, Lane::Bulk);
        arrived.recv_timeout(WAIT).expect("the pass started");

        handle.cancel();
        assert!(matches!(block_on(handle.join()), Err(JobError::Cancelled)));
        release.send(()).unwrap();
        setup.pool.shutdown();

        assert_eq!(setup.song(&song.path).analysis_failed_key, None);
        assert!(!setup.analyzed(&song));
    }

    #[test]
    fn a_share_that_drops_marks_no_song_and_the_next_pass_tries_it_again() {
        let size = fs::metadata(fixture("flac.flac")).unwrap().len();
        // Before the probe is finished, and after audio was decoded.
        for broken_after in [100, size * 3 / 4] {
            let mut setup = Setup::new();
            let song = setup.add_song("flac.flac", "a.flac");
            setup.break_reads(broken_after, false);

            let outcome = setup.run(&song, Lane::Bulk);

            assert!(
                matches!(
                    outcome,
                    Err(AnalyzeError::Decode(LoadError::Io(
                        io::ErrorKind::ConnectionReset
                    )))
                ),
                "after {broken_after} bytes: {outcome:?}"
            );
            let row = setup.song(&song.path);
            assert_eq!(row.analysis_failed_key, None);
            assert!(row.needs_analysis());

            setup.mend_reads();
            setup.run(&row, Lane::Bulk).unwrap();

            assert!(setup.analyzed(&song));
            assert_eq!(setup.song(&song.path).analysis_failed_key, None);
        }
    }

    #[test]
    fn a_file_that_is_not_there_is_not_marked_and_is_analysed_once_it_is_back() {
        let setup = Setup::new();
        let song = setup.add_song("flac.flac", "a.flac");
        let elsewhere = setup.music.join("elsewhere");
        fs::rename(&song.path, &elsewhere).unwrap();

        let outcome = setup.run(&song, Lane::Bulk);

        assert!(
            matches!(
                outcome,
                Err(AnalyzeError::Unreadable(io::ErrorKind::NotFound))
            ),
            "{outcome:?}"
        );
        assert_eq!(setup.song(&song.path).analysis_failed_key, None);
        fs::rename(&elsewhere, &song.path).unwrap();
        setup.run(&setup.song(&song.path), Lane::Bulk).unwrap();
        assert!(setup.analyzed(&song));
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_may_not_be_opened_is_not_marked_and_is_analysed_once_it_may() {
        let setup = Setup::new();
        let song = setup.add_song("flac.flac", "a.flac");
        fs::set_permissions(&song.path, Permissions::from_mode(0o000)).unwrap();

        let outcome = setup.run(&song, Lane::Bulk);

        assert!(
            matches!(
                outcome,
                Err(AnalyzeError::Decode(LoadError::Io(
                    io::ErrorKind::PermissionDenied
                )))
            ),
            "{outcome:?}"
        );
        assert_eq!(setup.song(&song.path).analysis_failed_key, None);
        fs::set_permissions(&song.path, Permissions::from_mode(0o644)).unwrap();
        setup.run(&setup.song(&song.path), Lane::Bulk).unwrap();
        assert!(setup.analyzed(&song));
    }

    /// What the whole test run logs.
    #[derive(Clone, Default)]
    struct Logs(Arc<Mutex<Vec<u8>>>);

    impl io::Write for Logs {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_song_that_fails_to_decode_is_logged_once() {
        let logs = Logs::default();
        let writer = logs.clone();
        // Global, because the pass runs on a thread of the pool.
        tracing::subscriber::set_global_default(
            tracing_subscriber::fmt()
                .with_ansi(false)
                .with_writer(move || writer.clone())
                .finish(),
        )
        .unwrap();
        let setup = Setup::new();
        let song = setup.add_song("bad/not-audio.mp3", "logged-once.mp3");

        setup.run(&song, Lane::Bulk).unwrap_err();
        setup.run(&setup.song(&song.path), Lane::Bulk).unwrap();

        let logged = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
        // By the file name: the log writes the path quoted, which doubles each `\` of Windows.
        let about_the_song: Vec<&str> = logged
            .lines()
            .filter(|line| line.contains("logged-once.mp3"))
            .collect();
        assert_eq!(about_the_song.len(), 1, "{about_the_song:?}");
        assert!(
            about_the_song[0].contains("Unsupported"),
            "{about_the_song:?}"
        );
    }

    #[test]
    fn the_interactive_lane_analyses_while_every_bulk_thread_is_busy() {
        let setup = Setup::new();
        let song = setup.add_song("vorbis.ogg", "next.ogg");
        let release = setup.occupy_bulk_lane();

        let outcome = block_on(setup.analyze(&song, Lane::Interactive).join());

        assert!(matches!(outcome, Ok(Ok(_))), "{outcome:?}");
        assert!(setup.analyzed(&song));
        drop(release);
    }

    #[test]
    fn a_pass_waits_while_a_deck_loads_or_seeks() {
        let setup = Setup::new();
        let song = setup.add_song("flac.flac", "a.flac");
        let deck_busy = setup.read_gate.deck_busy();

        let handle = setup.analyze(&song, Lane::Bulk);
        thread::sleep(Duration::from_millis(300));
        assert!(!setup.analyzed(&song));
        drop(deck_busy);

        assert!(matches!(block_on(handle.join()), Ok(Ok(_))));
        assert!(setup.analyzed(&song));
    }

    #[test]
    fn cancelling_a_songs_key_stops_its_analysis() {
        let setup = Setup::new();
        let song = setup.add_song("flac.flac", "a.flac");
        let deck_busy = setup.read_gate.deck_busy();

        let handle = setup.analyze(&song, Lane::Bulk);
        thread::sleep(Duration::from_millis(100));
        setup.pool.cancel_key(&song.id);
        drop(deck_busy);

        assert!(
            matches!(block_on(handle.join()), Err(JobError::Cancelled)),
            "the cancelled job delivered a result"
        );
        assert!(setup.song(&song.path).needs_analysis());
    }
}
