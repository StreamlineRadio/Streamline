//! Runs the analysis pass over songs on the background pool and records the result.

use std::collections::{HashSet, VecDeque};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use streamline_core::pool::{BackgroundPool, CancelToken, JobHandle, Lane, QueueFull};
use streamline_core::priority::lower_to_lowest;
use streamline_db::songs::{self, Song};
use streamline_db::{Error, Writer, song_id};
use streamline_media::{AnalysisError, LoadError, ReadGate};

use crate::{millis, now_millis};

const FIRST_RETRY: Duration = Duration::from_millis(10);
const LAST_RETRY: Duration = Duration::from_secs(1);

/// How long the thread that waits for room in the pool's bulk queue sleeps between its checks.
const QUEUE_FULL_PAUSE: Duration = Duration::from_millis(250);

const RETRY_THREAD: &str = "streamline-analyzer-retry";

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
/// under the song id, and the song row records that it is done.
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
        }
    }

    /// Analyses one song on `lane`: [`Lane::Interactive`] for the song that plays next, which
    /// never waits for bulk work. Does nothing for a song that has been analysed as its file is
    /// now. The job's key is the song id, so `BackgroundPool::cancel_key` stops it. A song that
    /// still waits in [`Analyzer::analyze_pending`] leaves it, so it isn't analysed twice, and
    /// goes back to waiting when this job is cancelled.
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
            let outcome = analyzer.run(&song, cancel);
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
                match analyzer.run(&song, cancel) {
                    Ok(()) | Err(AnalyzeError::Cancelled) => {}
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

    fn run(&self, song: &Song, cancel: &CancelToken) -> Result<(), AnalyzeError> {
        if !song.needs_analysis() {
            return Ok(());
        }
        check_unchanged(song)?;
        let analysis = streamline_media::analyze(Path::new(&song.path), &self.read_gate, || {
            cancel.is_cancelled()
        })
        .map_err(|err| match err {
            AnalysisError::Cancelled => AnalyzeError::Cancelled,
            AnalysisError::Failed(reason) => AnalyzeError::Decode(reason),
        })?;
        analysis
            .store(&self.cache_dir, &song.id)
            .map_err(|err| AnalyzeError::Cache(err.kind()))?;
        self.record(song, cancel)
    }

    /// Writes that the song is analysed, and returns once that is committed. A song whose file
    /// changed meanwhile has a new id by now, so nothing is written for it.
    fn record(&self, song: &Song, cancel: &CancelToken) -> Result<(), AnalyzeError> {
        let analyzed_at = now_millis();
        let mut pause = FIRST_RETRY;
        let committed = loop {
            if cancel.is_cancelled() {
                return Err(AnalyzeError::Cancelled);
            }
            let id = song.id.clone();
            let written = self
                .writer
                .write(move |conn| songs::set_analysis(conn, &id, analyzed_at).map(drop));
            match written {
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
    use std::sync::mpsc;
    use std::time::SystemTime;

    use streamline_core::media_protocol::peaks_path;
    use streamline_core::pool::{JobError, QueuePlace};
    use streamline_db::Connection;
    use streamline_media::{PEAK_LEVELS, read_seek_points};
    use tempfile::TempDir;

    use super::*;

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

        fn song(&self, path: &str) -> Song {
            songs::get_by_path(&self.reader, path).unwrap().unwrap()
        }

        fn analyzed(&self, song: &Song) -> bool {
            !self.song(&song.path).needs_analysis()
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
    fn a_file_that_cannot_be_decoded_stays_unanalysed() {
        let setup = Setup::new();
        let path = setup.music.join("notes.mp3");
        fs::write(&path, b"this is not audio").unwrap();
        let song = setup.scan(&path);

        let outcome = block_on(setup.analyzer.analyze(&song, Lane::Bulk).unwrap().join());

        assert!(
            matches!(outcome, Ok(Err(AnalyzeError::Decode(_)))),
            "{outcome:?}"
        );
        assert!(setup.song(&song.path).needs_analysis());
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
