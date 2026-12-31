//! Runs the analysis pass over songs on the background pool and records the result.

use std::collections::{HashSet, VecDeque};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use streamline_core::pool::{BackgroundPool, CancelToken, JobHandle, Lane, QueueFull};
use streamline_core::priority::lower_to_lowest;
use streamline_db::songs::{self, Song, SongAnalysis};
use streamline_db::{Connection, Error, Writer, song_id};
use streamline_media::{
    Analysis, AnalysisError, CoverArt, CoverArtError, LoadError, ReadGate, read_cover_picture,
};

use crate::cover_turns::CoverTurns;
use crate::{millis, now_millis};

const FIRST_RETRY: Duration = Duration::from_millis(10);
const LAST_RETRY: Duration = Duration::from_secs(1);

/// How long the thread that waits for room in the pool's bulk queue sleeps between its checks.
const QUEUE_FULL_PAUSE: Duration = Duration::from_millis(250);

const RETRY_THREAD: &str = "streamline-analyzer-retry";

/// [`streamline_media::analyze`], in whose place the tests put a pass over a file that breaks.
type AnalyzeFile = Arc<
    dyn Fn(&Path, &Arc<ReadGate>, &dyn Fn() -> bool) -> Result<Analysis, AnalysisError>
        + Send
        + Sync,
>;

#[derive(Debug, thiserror::Error)]
pub enum AnalyzeError {
    #[error("the analysis was cancelled")]
    Cancelled,
    #[error("cannot read the file: {0}")]
    Unreadable(io::ErrorKind),
    #[error("the file changed after it was scanned")]
    Changed,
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
/// instead, and no pass reads it again. A file that can't be read is tried again.
///
/// A song with a new file (a changed size or modification time has a new id) needs another pass,
/// and the cache entries of its old id stay behind.
#[derive(Clone)]
pub struct Analyzer {
    writer: Arc<Writer>,
    read_gate: Arc<ReadGate>,
    pool: BackgroundPool,
    cache_dir: PathBuf,
    pending: Arc<Mutex<Pending>>,
    /// Every clone of the analyzer shares them.
    cover_turns: Arc<CoverTurns>,
    analyze_file: AnalyzeFile,
}

/// What [`Analyzer::analyze_pending`] has still to do. Every clone of the analyzer shares it.
#[derive(Default)]
struct Pending {
    waiting: VecDeque<Song>,
    /// The ids of the songs that are waiting or have a job.
    claimed: HashSet<String>,
    /// The jobs that are queued or running.
    jobs: usize,
    /// A thread is waiting for room in the pool's queue to start the songs again.
    retrying: bool,
}

/// Held by the job of a pending song. Whatever ends the job (it ran, it was cancelled before it
/// started, or it panicked) drops this, and the job's slot goes to the next song.
struct JobDone {
    analyzer: Analyzer,
    song_id: String,
}

impl Drop for JobDone {
    fn drop(&mut self) {
        {
            let mut pending = self.analyzer.pending();
            pending.claimed.remove(&self.song_id);
            pending.jobs -= 1;
        }
        self.analyzer.start_jobs();
    }
}

/// Held by the job of [`Analyzer::analyze`] for a song that was waiting in
/// [`Analyzer::analyze_pending`]. When the job is cancelled, whether it had started or not, the
/// song goes back to waiting.
struct Requeue {
    analyzer: Analyzer,
    song: Option<Song>,
}

impl Requeue {
    fn ended_without_a_cancel(&mut self) {
        self.song = None;
    }
}

impl Drop for Requeue {
    fn drop(&mut self) {
        let Some(song) = self.song.take() else {
            return;
        };
        {
            let mut pending = self.analyzer.pending();
            if pending.claimed.insert(song.id.clone()) {
                pending.waiting.push_back(song);
            }
        }
        self.analyzer.start_jobs();
    }
}

impl Analyzer {
    pub fn new(
        writer: Arc<Writer>,
        read_gate: Arc<ReadGate>,
        pool: BackgroundPool,
        cache_dir: PathBuf,
    ) -> Self {
        Self {
            writer,
            read_gate,
            pool,
            cache_dir,
            pending: Arc::default(),
            cover_turns: Arc::default(),
            analyze_file: Arc::new(|path, read_gate, cancelled| {
                streamline_media::analyze(path, read_gate, cancelled)
            }),
        }
    }

    /// Analyses one song on `lane`: [`Lane::Interactive`] for the song that plays next, which
    /// never waits for bulk work. Does nothing for a song that has been analysed, or that failed
    /// to decode, as its file is now. The job's key is the song id, so
    /// `BackgroundPool::cancel_key` stops it. A song that still waits in
    /// [`Analyzer::analyze_pending`] leaves it, so it isn't analysed twice, and goes back to
    /// waiting when this job is cancelled.
    ///
    /// A full queue on the lane refuses the job with [`QueueFull`]. Nothing changes then, so the
    /// caller can ask again later.
    pub fn analyze(
        &self,
        song: &Song,
        lane: Lane,
    ) -> Result<JobHandle<Result<(), AnalyzeError>>, QueueFull> {
        let place = self.pool.reserve(lane)?;
        let was_waiting = self.take_from_waiting(&song.id);
        let analyzer = self.clone();
        let mut requeue = Requeue {
            analyzer: self.clone(),
            song: was_waiting.then(|| song.clone()),
        };
        let song = song.clone();
        let key = song.id.clone();
        Ok(place.submit(&key, move |cancel| {
            let outcome = analyzer.run(&song, lane, cancel);
            if !matches!(outcome, Err(AnalyzeError::Cancelled)) {
                requeue.ended_without_a_cancel();
            }
            outcome
        }))
    }

    /// Analyses the songs that need it on the bulk lane, one job per song with the song id as its
    /// key. Only as many jobs are queued or running as the lane has threads, however many calls
    /// there are: each job starts the next song when it ends, so a whole library never sits in
    /// the pool's queue. A song that is already waiting or running from an earlier call is left
    /// out. While the pool's bulk queue is full of other jobs, the songs wait, and start once the
    /// queue has room.
    pub fn analyze_pending(&self, songs: Vec<Song>) {
        {
            let mut pending = self.pending();
            for song in songs.into_iter().filter(Song::needs_analysis) {
                if pending.claimed.insert(song.id.clone()) {
                    pending.waiting.push_back(song);
                }
            }
        }
        self.start_jobs();
    }

    fn start_jobs(&self) {
        // A pool that is shutting down runs no jobs, so the waiting songs are let go instead of
        // being passed through one no-op job each.
        if self.pool.is_shutting_down() {
            let mut pending = self.pending();
            pending.waiting.clear();
            pending.claimed.clear();
            return;
        }
        let limit = self.pool.thread_count(Lane::Bulk);
        while let Some(song) = self.take_waiting(limit) {
            let Ok(place) = self.pool.reserve(Lane::Bulk) else {
                self.put_back(song);
                self.start_again_later();
                return;
            };
            let analyzer = self.clone();
            let done = JobDone {
                analyzer: self.clone(),
                song_id: song.id.clone(),
            };
            let key = song.id.clone();
            // Dropping the handle only drops the result: the job runs, and the pool still
            // cancels it.
            drop(place.submit(&key, move |cancel| {
                let _done = done;
                match analyzer.run(&song, Lane::Bulk, cancel) {
                    Ok(()) | Err(AnalyzeError::Cancelled) => {}
                    // Logged where the song was marked.
                    Err(AnalyzeError::Decode(reason)) if fails_until_the_file_changes(&reason) => {}
                    Err(err) => tracing::warn!(%err, path = song.path, "cannot analyse a song"),
                }
            }));
        }
    }

    /// Puts a song the pool had no place for back at the front of the waiting ones.
    fn put_back(&self, song: Song) {
        let mut pending = self.pending();
        pending.jobs -= 1;
        pending.waiting.push_front(song);
    }

    /// The waiting songs start again once the pool's bulk queue has room. Jobs of other callers
    /// fill it, so no job of ours may end to start them. One thread at the lowest priority checks
    /// after every pause without asking for a place, so the wait adds nothing to the pool's
    /// refused jobs.
    fn start_again_later(&self) {
        {
            let mut pending = self.pending();
            if pending.retrying {
                return;
            }
            pending.retrying = true;
        }
        let analyzer = self.clone();
        thread::Builder::new()
            .name(RETRY_THREAD.to_owned())
            .spawn(move || {
                lower_to_lowest(RETRY_THREAD);
                analyzer.wait_for_room();
                analyzer.pending().retrying = false;
                analyzer.start_jobs();
            })
            .expect("the retry thread starts");
    }

    /// Returns when the bulk queue has a place, or the pool is shutting down and `start_jobs`
    /// lets the waiting songs go.
    fn wait_for_room(&self) {
        loop {
            thread::sleep(QUEUE_FULL_PAUSE);
            if self.pool.is_shutting_down() || self.pool.has_room(Lane::Bulk) {
                return;
            }
        }
    }

    /// Takes the song out of the waiting ones. False when it wasn't waiting.
    fn take_from_waiting(&self, song_id: &str) -> bool {
        let mut pending = self.pending();
        let Some(index) = pending
            .waiting
            .iter()
            .position(|waiting| waiting.id == song_id)
        else {
            return false;
        };
        pending.waiting.remove(index);
        pending.claimed.remove(song_id);
        true
    }

    /// The next waiting song, counted as having a job. `None` when the lane has its jobs.
    fn take_waiting(&self, limit: usize) -> Option<Song> {
        let mut pending = self.pending();
        if pending.jobs >= limit {
            return None;
        }
        let song = pending.waiting.pop_front()?;
        pending.jobs += 1;
        Some(song)
    }

    fn pending(&self) -> MutexGuard<'_, Pending> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn run(&self, song: &Song, lane: Lane, cancel: &CancelToken) -> Result<(), AnalyzeError> {
        if !song.needs_analysis() {
            return Ok(());
        }
        check_unchanged(song)?;
        let analyzed = (self.analyze_file)(Path::new(&song.path), &self.read_gate, &|| {
            cancel.is_cancelled()
        });
        let analysis = match analyzed {
            Ok(analysis) => analysis,
            Err(AnalysisError::Cancelled) => return Err(AnalyzeError::Cancelled),
            Err(AnalysisError::Failed(reason)) => {
                if fails_until_the_file_changes(&reason) {
                    self.mark_failed(song, &reason, cancel)?;
                }
                return Err(AnalyzeError::Decode(reason));
            }
        };
        let cover_art = self.make_cover_art(song, lane, cancel)?;
        analysis
            .store(&self.cache_dir, &song.id)
            .map_err(|err| AnalyzeError::Cache(err.kind()))?;
        let has_cover_art =
            cover_art.is_some_and(|cover_art| self.store_cover_art(song, &cover_art));
        self.record(song, &analysis, has_cover_art, cancel)
    }

    /// The cover of the song. `None` when it has none, or none that can be used: that is logged,
    /// and the rest of the analysis stands. A read that fails ends the pass, as it does for the
    /// audio, so the next pass tries again.
    fn make_cover_art(
        &self,
        song: &Song,
        lane: Lane,
        cancel: &CancelToken,
    ) -> Result<Option<CoverArt>, AnalyzeError> {
        let cover_art = match read_cover_picture(Path::new(&song.path), &self.read_gate) {
            Ok(None) => return Ok(None),
            Ok(Some(picture)) => {
                let _turn = self
                    .cover_turns
                    .take(lane, || cancel.is_cancelled())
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
        };
        let analyzed_at = now_millis();
        let id = song.id.clone();
        self.write(cancel, move |conn| {
            songs::set_analysis(conn, &id, &measured, analyzed_at).map(drop)
        })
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
        let marked = Arc::new(AtomicBool::new(false));
        let marked_by_writer = Arc::clone(&marked);
        self.write(cancel, move |conn| {
            let updated = songs::set_analysis_failed(conn, &id)?;
            marked_by_writer.store(updated, Ordering::Relaxed);
            Ok(())
        })?;
        if marked.load(Ordering::Relaxed) {
            tracing::warn!(
                ?reason,
                path = song.path,
                "cannot decode a song, leaving it until its file changes"
            );
        }
        Ok(())
    }

    /// Makes `change` on the writer, again after a pause while its queue is full, and returns
    /// once it is committed. A cancelled pass writes nothing.
    fn write(
        &self,
        cancel: &CancelToken,
        change: impl Fn(&Connection) -> Result<(), Error> + Clone + Send + 'static,
    ) -> Result<(), AnalyzeError> {
        let mut pause = FIRST_RETRY;
        let committed = loop {
            if cancel.is_cancelled() {
                return Err(AnalyzeError::Cancelled);
            }
            match self.writer.write(change.clone()) {
                Ok(committed) => break committed,
                Err(Error::WriterFull) => {
                    thread::sleep(pause);
                    pause = (pause * 2).min(LAST_RETRY);
                }
                Err(err) => return Err(err.into()),
            }
        };
        committed
            .blocking_recv()
            .map_err(|_| Error::WriterStopped)??;
        Ok(())
    }
}

/// Whether another pass over the same file would fail in the same way. A read that failed can
/// work later: a share comes back, or a permission is restored.
fn fails_until_the_file_changes(reason: &LoadError) -> bool {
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
    use std::sync::mpsc;
    use std::time::SystemTime;

    use lofty::config::WriteOptions;
    use lofty::file::TaggedFileExt;
    use lofty::picture::Picture;
    use lofty::tag::{Tag, TagExt};
    use streamline_core::media_protocol::{ART_SIZES, art_path, peaks_path};
    use streamline_core::pool::{JobError, QueuePlace};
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
                    pool.clone(),
                    cache.clone(),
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

        fn add_songs(&self, count: usize) -> Vec<Song> {
            (0..count)
                .map(|index| self.add_song("flac.flac", &format!("{index}.flac")))
                .collect()
        }

        /// The jobs of the pending songs, and the songs that wait for one.
        fn pending_counts(&self) -> (usize, usize) {
            let pending = self.analyzer.pending();
            (pending.jobs, pending.waiting.len())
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
            ART_SIZES.map(|size| art_path(&self.cache, &song.id, size).is_file())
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

        fn run(&self, song: &Song, lane: Lane) -> Result<(), AnalyzeError> {
            block_on(self.analyzer.analyze(song, lane).unwrap().join()).unwrap()
        }

        /// Analyses the pending songs, and returns once none waits or has a job.
        fn run_pending(&self, songs: Vec<Song>) {
            self.analyzer.analyze_pending(songs);
            self.wait_until(
                || self.pending_counts() == (0, 0),
                "the pending songs were not let go",
            );
        }

        /// Every read of the pass fails or panics once `broken_after` bytes are read.
        fn break_reads(&mut self, broken_after: u64, panics: bool) {
            self.analyzer.analyze_file = Arc::new(move |path, read_gate, cancelled| {
                analyze_broken_file(path, broken_after, panics, read_gate, cancelled)
            });
        }

        /// The pass reads the file as it is again.
        fn mend_reads(&mut self) {
            self.analyzer.analyze_file = Arc::new(|path, read_gate, cancelled| {
                streamline_media::analyze(path, read_gate, cancelled)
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
                streamline_media::analyze(path, read_gate, cancelled)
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

        /// Takes every place in the lane's queue, so the pool refuses the next job.
        fn fill_queue(&self, lane: Lane) -> Vec<QueuePlace<'_>> {
            (0..lane.queue_limit())
                .map(|_| self.pool.reserve(lane).unwrap())
                .collect()
        }

        fn wait_until(&self, condition: impl Fn() -> bool, failure: &str) {
            let deadline = std::time::Instant::now() + WAIT;
            while !condition() {
                assert!(std::time::Instant::now() < deadline, "{failure}");
                thread::sleep(Duration::from_millis(5));
            }
        }
    }

    #[test]
    fn an_analysis_stores_the_peaks_and_seek_points_and_marks_the_song() {
        let setup = Setup::new();
        let song = setup.add_song("mp3-cbr.mp3", "a.mp3");
        assert!(song.needs_analysis());

        let outcome = block_on(setup.analyzer.analyze(&song, Lane::Bulk).unwrap().join());

        assert!(matches!(outcome, Ok(Ok(()))), "{outcome:?}");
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
        for (fixture_name, name) in [
            ("mp3-cbr.mp3", "a.mp3"),
            ("flac.flac", "a.flac"),
            ("aac-faststart.m4a", "a.m4a"),
        ] {
            let song = setup.add_song_with_cover(fixture_name, name, &cover());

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
            let analysis = streamline_media::analyze(path, read_gate, cancelled);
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
        setup.run_pending(vec![setup.song(&song.path)]);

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
        let cancelled = setup.analyzer.analyze(&first, Lane::Bulk).unwrap();
        let waiting = setup.analyzer.analyze(&second, Lane::Interactive).unwrap();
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
        block_on(setup.analyzer.analyze(&song, Lane::Bulk).unwrap().join())
            .unwrap()
            .unwrap();
        let analyzed = setup.song(&song.path);
        // A second pass would fail on the missing file.
        fs::remove_file(&song.path).unwrap();

        let outcome = block_on(
            setup
                .analyzer
                .analyze(&analyzed, Lane::Bulk)
                .unwrap()
                .join(),
        );

        assert!(matches!(outcome, Ok(Ok(()))), "{outcome:?}");
    }

    #[test]
    fn a_changed_modification_time_invalidates_the_analysis() {
        let setup = Setup::new();
        let song = setup.add_song("flac.flac", "a.flac");
        block_on(setup.analyzer.analyze(&song, Lane::Bulk).unwrap().join())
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
        block_on(
            setup
                .analyzer
                .analyze(&rescanned, Lane::Bulk)
                .unwrap()
                .join(),
        )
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

        let outcome = block_on(setup.analyzer.analyze(&song, Lane::Bulk).unwrap().join());

        assert!(
            matches!(outcome, Ok(Err(AnalyzeError::Changed))),
            "{outcome:?}"
        );
        assert!(!peaks_path(&setup.cache, &song.id, 0).exists());
        assert!(setup.song(&song.path).needs_analysis());
    }

    #[test]
    fn a_file_that_fails_to_decode_is_marked_and_gets_no_job_again() {
        let setup = Setup::new();
        let song = setup.add_song("bad/zero-channels.wav", "a.wav");

        setup.run_pending(vec![song.clone()]);

        assert!(setup.marked(&song));
        assert!(!setup.analyzed(&song));
        let release = setup.occupy_bulk_lane();
        setup.analyzer.analyze_pending(vec![setup.song(&song.path)]);
        assert_eq!(setup.pending_counts(), (0, 0));
        drop(release);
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
        setup.run_pending(vec![song.clone()]);
        setup.analyzer.analyze_file = Arc::new(|path, _, _| panic!("{path:?} was read again"));

        let outcome = setup.run(&setup.song(&song.path), Lane::Interactive);

        assert!(matches!(outcome, Ok(())), "{outcome:?}");
    }

    /// An analyzer over the library of the test, which caches in `cache`.
    fn analyzer_of(test: &TestLibrary, cache: &TempDir) -> Analyzer {
        Analyzer::new(
            Arc::clone(&test.writer),
            Arc::clone(&test.read_gate),
            test.pool.clone(),
            cache.path().to_owned(),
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
        let outcome = block_on(analyzer.analyze(&failed, Lane::Bulk).unwrap().join());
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
        let outcome = block_on(analyzer.analyze(&changed, Lane::Bulk).unwrap().join());
        assert!(matches!(outcome, Ok(Ok(()))), "{outcome:?}");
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
        let handle = setup.analyzer.analyze(&song, Lane::Bulk).unwrap();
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
        setup.analyzer.analyze_pending(vec![song.clone()]);
        arrived.recv_timeout(WAIT).expect("the pass started");

        setup.pool.cancel_key(&song.id);
        release.send(()).unwrap();
        setup.wait_until(
            || setup.pending_counts() == (0, 0),
            "the cancelled job did not end",
        );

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
            setup.run_pending(vec![row]);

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
        setup.run_pending(vec![setup.song(&song.path)]);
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
        setup.run_pending(vec![setup.song(&song.path)]);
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

        setup.run_pending(vec![song.clone()]);
        setup.run_pending(vec![setup.song(&song.path)]);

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

        let outcome = block_on(
            setup
                .analyzer
                .analyze(&song, Lane::Interactive)
                .unwrap()
                .join(),
        );

        assert!(matches!(outcome, Ok(Ok(()))), "{outcome:?}");
        assert!(setup.analyzed(&song));
        drop(release);
    }

    #[test]
    fn a_pass_waits_while_a_deck_loads_or_seeks() {
        let setup = Setup::new();
        let song = setup.add_song("flac.flac", "a.flac");
        let deck_busy = setup.read_gate.deck_busy();

        let handle = setup.analyzer.analyze(&song, Lane::Bulk).unwrap();
        thread::sleep(Duration::from_millis(300));
        assert!(!setup.analyzed(&song));
        drop(deck_busy);

        assert!(matches!(block_on(handle.join()), Ok(Ok(()))));
        assert!(setup.analyzed(&song));
    }

    #[test]
    fn cancelling_a_songs_key_stops_its_analysis() {
        let setup = Setup::new();
        let song = setup.add_song("flac.flac", "a.flac");
        let deck_busy = setup.read_gate.deck_busy();

        let handle = setup.analyzer.analyze(&song, Lane::Bulk).unwrap();
        thread::sleep(Duration::from_millis(100));
        setup.pool.cancel_key(&song.id);
        drop(deck_busy);

        assert!(
            matches!(block_on(handle.join()), Err(JobError::Cancelled)),
            "the cancelled job delivered a result"
        );
        assert!(setup.song(&song.path).needs_analysis());
    }

    #[test]
    fn pending_songs_are_analysed_a_few_jobs_at_a_time() {
        let setup = Setup::new();
        let threads = setup.pool.thread_count(Lane::Bulk);
        let songs = setup.add_songs(threads + 5);
        let release = setup.occupy_bulk_lane();

        setup.analyzer.analyze_pending(songs.clone());

        assert_eq!(setup.pending_counts(), (threads, 5));
        drop(release);
        setup.wait_until(
            || songs.iter().all(|song| setup.analyzed(song)),
            "not every song was analysed",
        );
        setup.wait_until(
            || setup.pending_counts() == (0, 0),
            "the pending songs were not let go",
        );
    }

    #[test]
    fn calls_that_overlap_share_one_set_of_jobs_and_analyse_a_song_once() {
        let setup = Setup::new();
        let threads = setup.pool.thread_count(Lane::Bulk);
        let songs = setup.add_songs(threads + 3);
        let release = setup.occupy_bulk_lane();

        setup.analyzer.analyze_pending(songs.clone());
        setup.analyzer.analyze_pending(songs.clone());

        assert_eq!(setup.pending_counts(), (threads, 3));
        drop(release);
        setup.wait_until(
            || songs.iter().all(|song| setup.analyzed(song)),
            "not every song was analysed",
        );
    }

    #[test]
    fn a_song_that_becomes_next_leaves_the_pending_ones() {
        let setup = Setup::new();
        let threads = setup.pool.thread_count(Lane::Bulk);
        let songs = setup.add_songs(threads + 3);
        let release = setup.occupy_bulk_lane();
        setup.analyzer.analyze_pending(songs.clone());
        let next = songs.last().unwrap();

        let outcome = block_on(
            setup
                .analyzer
                .analyze(next, Lane::Interactive)
                .unwrap()
                .join(),
        );

        assert!(matches!(outcome, Ok(Ok(()))), "{outcome:?}");
        assert!(setup.analyzed(next));
        assert_eq!(setup.pending_counts(), (threads, 2));
        drop(release);
        setup.wait_until(
            || songs.iter().all(|song| setup.analyzed(song)),
            "not every song was analysed",
        );
    }

    #[test]
    fn a_full_queue_refuses_an_analysis_and_changes_nothing() {
        let setup = Setup::new();
        let threads = setup.pool.thread_count(Lane::Bulk);
        let songs = setup.add_songs(threads + 3);
        let release = setup.occupy_bulk_lane();
        setup.analyzer.analyze_pending(songs.clone());
        let next = songs.last().unwrap();
        let places = setup.fill_queue(Lane::Interactive);

        let refused = setup.analyzer.analyze(next, Lane::Interactive);

        assert_eq!(refused.err(), Some(QueueFull));
        assert_eq!(setup.pending_counts(), (threads, 3));
        drop(places);
        let outcome = block_on(
            setup
                .analyzer
                .analyze(next, Lane::Interactive)
                .unwrap()
                .join(),
        );
        assert!(matches!(outcome, Ok(Ok(()))), "{outcome:?}");
        drop(release);
        setup.wait_until(
            || songs.iter().all(|song| setup.analyzed(song)),
            "not every song was analysed",
        );
    }

    #[test]
    fn pending_songs_wait_while_the_bulk_queue_is_full_and_start_once_it_has_room() {
        let setup = Setup::new();
        let songs = setup.add_songs(3);
        let places = setup.fill_queue(Lane::Bulk);

        setup.analyzer.analyze_pending(songs.clone());
        setup.analyzer.analyze_pending(songs.clone());

        assert_eq!(setup.pending_counts(), (0, 3));
        assert!(setup.pool.refused_jobs() > 0);
        drop(places);
        setup.wait_until(
            || songs.iter().all(|song| setup.analyzed(song)),
            "the waiting songs were not analysed once the queue had room",
        );
    }

    #[test]
    fn a_bulk_queue_that_stays_full_counts_one_refusal_however_long_it_lasts() {
        let setup = Setup::new();
        let songs = setup.add_songs(3);
        let places = setup.fill_queue(Lane::Bulk);

        setup.analyzer.analyze_pending(songs.clone());
        thread::sleep(QUEUE_FULL_PAUSE * 3 + Duration::from_millis(100));

        assert_eq!(setup.pool.refused_jobs(), 1);
        drop(places);
        setup.wait_until(
            || songs.iter().all(|song| setup.analyzed(song)),
            "the waiting songs were not analysed once the queue had room",
        );
    }

    #[test]
    fn cancelling_the_queued_jobs_leaves_the_other_songs_to_analyse() {
        let setup = Setup::new();
        let threads = setup.pool.thread_count(Lane::Bulk);
        let songs = setup.add_songs(threads + 4);
        let release = setup.occupy_bulk_lane();
        setup.analyzer.analyze_pending(songs.clone());

        for song in &songs[..threads] {
            setup.pool.cancel_key(&song.id);
        }
        drop(release);

        setup.wait_until(
            || songs[threads..].iter().all(|song| setup.analyzed(song)),
            "the other songs were not analysed",
        );
        assert!(songs[..threads].iter().all(|song| !setup.analyzed(song)));
    }

    #[test]
    fn a_cancelled_analysis_of_a_waiting_song_puts_it_back_to_wait() {
        let setup = Setup::new();
        let threads = setup.pool.thread_count(Lane::Bulk);
        let songs = setup.add_songs(threads + 3);
        let release = setup.occupy_bulk_lane();
        setup.analyzer.analyze_pending(songs.clone());
        let next = songs.last().unwrap();
        let deck_busy = setup.read_gate.deck_busy();

        let handle = setup.analyzer.analyze(next, Lane::Interactive).unwrap();
        assert_eq!(setup.pending_counts(), (threads, 2));
        handle.cancel();
        drop(deck_busy);

        setup.wait_until(
            || setup.pending_counts() == (threads, 3),
            "the song did not go back to waiting",
        );
        drop(release);
        setup.wait_until(
            || songs.iter().all(|song| setup.analyzed(song)),
            "not every song was analysed",
        );
    }

    #[test]
    fn a_failed_analysis_of_a_waiting_song_does_not_put_it_back() {
        let setup = Setup::new();
        let threads = setup.pool.thread_count(Lane::Bulk);
        let mut songs = setup.add_songs(threads + 2);
        let path = setup.music.join("notes.mp3");
        fs::write(&path, b"this is not audio").unwrap();
        songs.push(setup.scan(&path));
        let release = setup.occupy_bulk_lane();
        setup.analyzer.analyze_pending(songs.clone());

        let outcome = block_on(
            setup
                .analyzer
                .analyze(songs.last().unwrap(), Lane::Interactive)
                .unwrap()
                .join(),
        );

        assert!(
            matches!(outcome, Ok(Err(AnalyzeError::Decode(_)))),
            "{outcome:?}"
        );
        assert_eq!(setup.pending_counts(), (threads, 2));
        drop(release);
    }

    #[test]
    fn a_pool_that_is_shut_down_starts_no_jobs_and_keeps_no_songs() {
        let setup = Setup::new();
        let songs = setup.add_songs(4);
        setup.pool.shutdown();

        setup.analyzer.analyze_pending(songs.clone());

        assert_eq!(setup.pending_counts(), (0, 0));
        assert!(songs.iter().all(|song| !setup.analyzed(song)));
    }

    #[test]
    fn a_shutdown_lets_go_of_the_waiting_songs_without_a_job_for_each() {
        let setup = Setup::new();
        let threads = setup.pool.thread_count(Lane::Bulk);
        let songs = setup.add_songs(threads + 3);
        let release = setup.occupy_bulk_lane();
        setup.analyzer.analyze_pending(songs.clone());
        assert_eq!(setup.pending_counts(), (threads, 3));
        let pool = setup.pool.clone();
        let shutdown = thread::spawn(move || pool.shutdown());
        setup.wait_until(
            || setup.pool.is_shutting_down(),
            "the shutdown did not start",
        );

        drop(release);
        shutdown.join().unwrap();

        assert_eq!(setup.pending_counts(), (0, 0));
        assert!(songs.iter().all(|song| !setup.analyzed(song)));
    }

    #[test]
    fn songs_that_are_analysed_are_left_out_of_the_pending_ones() {
        let setup = Setup::new();
        let done = setup.add_song("flac.flac", "done.flac");
        block_on(setup.analyzer.analyze(&done, Lane::Bulk).unwrap().join())
            .unwrap()
            .unwrap();
        let done = setup.song(&done.path);
        let todo = setup.add_song("flac.flac", "todo.flac");
        // A second pass over the finished song would fail on the missing file and warn.
        fs::remove_file(&done.path).unwrap();

        setup.analyzer.analyze_pending(vec![done, todo.clone()]);

        setup.wait_until(|| setup.analyzed(&todo), "the song was not analysed");
    }
}
