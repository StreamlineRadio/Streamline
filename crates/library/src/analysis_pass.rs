//! Runs the analysis over the songs of the library, and keeps the cache in step with it.
//!
//! One thread goes through the library in path order, a lap, and gives the songs that need an
//! analysis to the bulk lane, a few at a time. A change of the library brings another lap. What has
//! still to be done is in the database, so a pass that a quit cut off goes on at the next start. A
//! song that loads into a deck goes first, on the interactive lane.

use std::collections::{HashMap, HashSet, VecDeque};
use std::mem;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use streamline_core::pool::{CancelToken, Lane};
use streamline_core::priority::lower_to_lowest;
use streamline_db::songs::{self, Damage, Song};
use streamline_db::{Connection, Error, folder_entries};

use crate::analyzer::{AnalyzeError, Analyzed, Analyzer, fails_until_the_file_changes};
use crate::cache_sweep::{CacheSweep, Swept};
use crate::song_reads::ReadLeftBehind;
use crate::{Changed, Library};

const PASS_THREAD: &str = "streamline-analysis";

/// The pool key of the sweep of the cache.
const SWEEP_KEY: &str = "cache-sweep";

/// Songs of a lap that are read from the database at a time.
const PAGE_SIZE: u32 = 32;

/// Songs that loaded into a deck and wait for the interactive lane. The oldest is dropped past it:
/// the lap gets to it anyway.
const NEXT_LIMIT: usize = 16;

/// How long the thread sleeps while there is nothing it can do. A job that ends and a song that
/// loads wake it.
const IDLE_PAUSE: Duration = Duration::from_millis(250);

/// The parts that the folders of two files that hang must share at least, to count as one drive:
/// `/mnt/a` and `/media/b` share only `/`, and two drives of Windows share nothing.
const SHARED_PARTS: usize = 2;

/// Between two times that the lists hear of songs that were analysed. They hear of all songs of that
/// time at once, because each time they read their pages again.
const TELL_PAUSE: Duration = Duration::from_secs(2);

/// When the pass does what.
#[derive(Debug, Clone)]
struct Pace {
    /// From the start of the app to the first lap, so the app is there first.
    first_lap: Duration,
    /// Between two laps, so an add, which changes the library all the time, brings few.
    between_laps: Duration,
    /// Until songs that failed on a read are tried again.
    retry: Duration,
    /// From the start of the app to the first sweep of the cache.
    first_sweep: Duration,
    between_sweeps: Duration,
}

const PACE: Pace = Pace {
    first_lap: Duration::from_secs(10),
    between_laps: Duration::from_secs(2),
    retry: Duration::from_secs(10 * 60),
    first_sweep: Duration::from_secs(5 * 60),
    between_sweeps: Duration::from_secs(24 * 60 * 60),
};

/// The analysis of the library. It ends when this is dropped, or when the pool shuts down.
pub struct AnalysisPass {
    pass: Arc<Pass>,
}

struct Pass {
    library: Library,
    /// A connection of its own, so a lap never holds up a list that the user looks at.
    reader: Mutex<Connection>,
    analyzer: Analyzer,
    cache_dir: PathBuf,
    cache_lock: Arc<RwLock<()>>,
    pace: Pace,
    state: Mutex<State>,
    woken: Condvar,
}

#[derive(Default)]
struct State {
    stopped: bool,
    /// Something happened that the thread has not looked at.
    woken: bool,
    /// Songs can need an analysis that no lap has passed since.
    lap_needed: bool,
    /// The songs that loaded into a deck, by id.
    next: VecDeque<String>,
    /// The songs that have a job, by id.
    running: HashMap<String, Lane>,
    /// The paths of the songs that failed on something that can pass. Laps skip them until
    /// `retry_at`.
    set_aside: HashSet<String>,
    /// Set while songs are set aside or the bulk lane pauses.
    retry_at: Option<Instant>,
    /// The cache or the database failed, so no song of a lap starts before `retry_at`.
    paused: bool,
    hanging: Vec<HangingFolder>,
    /// Songs that the lists show as they were before their analysis.
    changed_songs: Vec<String>,
}

/// A folder on disk with files that hang. Laps skip the songs in it until none does.
struct HangingFolder {
    path: PathBuf,
    reads: Vec<ReadLeftBehind>,
}

impl AnalysisPass {
    /// `reader` is a connection of its own to the database of the library. Nothing runs until
    /// [`AnalysisPass::start`].
    pub fn new(library: &Library, reader: Connection, cache_dir: PathBuf) -> Self {
        Self::with(library, reader, cache_dir, PACE, |_| {})
    }

    fn with(
        library: &Library,
        reader: Connection,
        cache_dir: PathBuf,
        pace: Pace,
        prepare: impl FnOnce(&mut Analyzer),
    ) -> Self {
        let shared = &library.shared;
        let cache_lock = Arc::new(RwLock::new(()));
        let mut analyzer = Analyzer::new(
            Arc::clone(&shared.writer),
            Arc::clone(&shared.read_gate),
            cache_dir.clone(),
            Arc::clone(&cache_lock),
        );
        prepare(&mut analyzer);
        let pass = Arc::new(Pass {
            library: Library {
                shared: Arc::clone(shared),
                pool: library.pool.clone(),
            },
            reader: Mutex::new(reader),
            analyzer,
            cache_dir,
            cache_lock,
            pace,
            state: Mutex::new(State {
                lap_needed: true,
                ..State::default()
            }),
            woken: Condvar::new(),
        });
        let changed = Arc::downgrade(&pass);
        shared.on_change(move || {
            if let Some(pass) = changed.upgrade() {
                pass.state().lap_needed = true;
            }
        });
        Self { pass }
    }

    /// Starts the thread of the pass. Call it once, when the app has started.
    pub fn start(&self) {
        let runner = Runner::new(Arc::clone(&self.pass));
        thread::Builder::new()
            .name(PASS_THREAD.to_owned())
            .spawn(move || {
                lower_to_lowest(PASS_THREAD);
                runner.run();
            })
            .expect("the analysis thread starts");
    }

    /// Analyses this song before the others, when it needs it: it is what plays next. It only takes
    /// a note, so a deck can call it while it loads the song.
    pub fn analyze_next(&self, song_id: &str) {
        let mut state = self.pass.state();
        state.next.retain(|waiting| waiting != song_id);
        if state.next.len() == NEXT_LIMIT {
            state.next.pop_front();
        }
        state.next.push_back(song_id.to_owned());
        self.pass.wake(state);
    }
}

impl Drop for AnalysisPass {
    fn drop(&mut self) {
        let mut state = self.pass.state();
        state.stopped = true;
        self.pass.wake(state);
    }
}

impl Pass {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn reader(&self) -> MutexGuard<'_, Connection> {
        self.reader.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wake(&self, mut state: MutexGuard<'_, State>) {
        state.woken = true;
        drop(state);
        self.woken.notify_all();
    }

    /// Returns after [`IDLE_PAUSE`], or once something woke it.
    fn wait(&self) {
        let mut state = self.state();
        if !state.woken {
            (state, _) = self
                .woken
                .wait_timeout(state, IDLE_PAUSE)
                .unwrap_or_else(PoisonError::into_inner);
        }
        state.woken = false;
    }

    /// The songs of a lap that run at once: all threads of the lane but one, which stays free for an
    /// add or a check of files.
    fn bulk_limit(&self) -> usize {
        (self.library.pool.thread_count(Lane::Bulk) - 1).max(1)
    }

    /// Gives the song to the pool, as it is in the database now. False when the lane has no room.
    fn start(self: &Arc<Self>, song_id: &str, lane: Lane) -> bool {
        let song = match songs::get_many(&self.reader(), &[song_id.to_owned()]) {
            Ok(mut found) => found.pop().filter(Song::needs_analysis),
            Err(err) => {
                tracing::warn!(%err, "cannot read a song to analyse");
                None
            }
        };
        let Some(song) = song else { return true };
        if self.state().hangs(&song.path) {
            return true;
        }
        if !self.library.pool.has_room(lane) {
            return false;
        }
        let Ok(place) = self.library.pool.reserve(lane) else {
            return false;
        };
        self.state().running.insert(song.id.clone(), lane);
        let key = song.id.clone();
        let job = Job {
            pass: Arc::clone(self),
            song,
            outcome: Err(AnalyzeError::Cancelled),
        };
        // Dropping the handle only drops the result: the job runs, and the pool still cancels it.
        drop(place.submit(&key, move |cancel| job.run(lane, cancel)));
        true
    }

    fn ended(&self, song: &Song, outcome: Result<Option<Analyzed>, AnalyzeError>) {
        let mut state = self.state();
        state.running.remove(&song.id);
        let changed = matches!(outcome, Err(AnalyzeError::Changed));
        // Not `is_unplayable`: a song can come back while its analysis runs, and the lists then show
        // its old mark.
        let old_damage = song.damage();
        match outcome {
            Ok(analyzed) => {
                state.set_aside.remove(&song.path);
                let has_changed = analyzed.is_some_and(|analyzed| {
                    let shown = song.duration_sec.map(f64::round);
                    let damage = analyzed.stops_early.then_some(Damage::StopsEarly);
                    shown != Some(analyzed.length.as_secs_f64().round()) || damage != old_damage
                });
                if has_changed {
                    state.changed_songs.push(song.id.clone());
                }
            }
            Err(AnalyzeError::Cancelled) => {}
            // Logged where the song was marked.
            Err(AnalyzeError::Decode(reason)) if fails_until_the_file_changes(&reason) => {
                if old_damage != Some(Damage::NothingPlays) {
                    state.changed_songs.push(song.id.clone());
                }
            }
            Err(err) => {
                let stops_the_laps =
                    matches!(err, AnalyzeError::Cache(_) | AnalyzeError::Database(_));
                // One line for all of them: a drive that is away can have thousands of songs.
                if state.retry_at.is_none() || stops_the_laps {
                    tracing::warn!(%err, path = song.path, "cannot analyse a song, trying again later");
                }
                state
                    .retry_at
                    .get_or_insert(Instant::now() + self.pace.retry);
                state.paused |= stops_the_laps;
                state.set_aside.insert(song.path.clone());
                if let AnalyzeError::Hangs(read) = err {
                    state.add_hanging(Path::new(&song.path), read);
                }
            }
        }
        self.wake(state);
        if changed {
            // The check gives the song its new file. When there is no room for it now, the next try
            // asks again.
            let _ = self.library.check_files(std::slice::from_ref(&song.id));
        }
    }

    fn sweep(&self, cancel: &CancelToken) {
        let sweep = CacheSweep {
            reader: &self.reader,
            writer: &self.library.shared.writer,
            cache_dir: &self.cache_dir,
            cache_lock: &self.cache_lock,
            cancel,
        };
        match sweep.run() {
            Ok(swept) if swept == Swept::default() => {}
            Ok(swept) => {
                tracing::info!(?swept, "swept the cache");
                if swept.forgotten > 0 {
                    self.state().lap_needed = true;
                }
            }
            Err(err) => tracing::warn!(%err, "the sweep of the cache stopped"),
        }
    }
}

impl State {
    /// Whether a lap starts this song.
    fn takes(&self, song: &Song) -> bool {
        !self.running.contains_key(&song.id) && !self.set_aside.contains(&song.path)
    }

    fn hangs(&self, path: &str) -> bool {
        self.hanging
            .iter()
            .any(|folder| Path::new(path).starts_with(&folder.path))
    }

    /// The files next to one that hangs most likely hang too, so laps skip its folder. The folders of
    /// two files that hang become the folder that both are in, which soon is the whole drive.
    fn add_hanging(&mut self, path: &Path, read: ReadLeftBehind) {
        let folder = path.parent().unwrap_or(path);
        for hanging in &mut self.hanging {
            let shared: PathBuf = hanging
                .path
                .components()
                .zip(folder.components())
                .take_while(|(one, other)| one == other)
                .map(|(part, _)| part)
                .collect();
            if shared.components().count() >= SHARED_PARTS {
                hanging.path = shared;
                hanging.reads.push(read);
                return;
            }
        }
        self.hanging.push(HangingFolder {
            path: folder.to_owned(),
            reads: vec![read],
        });
    }

    /// Lets the songs go again that waited for a drive that answers now, or for the time to try again.
    /// A song that hung itself waits for that time too: its read can end just after the limit every
    /// time, and would start again without end.
    fn let_go(&mut self, now: Instant) {
        let count = self.hanging.len();
        for folder in &mut self.hanging {
            folder.reads.retain(ReadLeftBehind::still_hangs);
        }
        self.hanging.retain(|folder| !folder.reads.is_empty());
        if self.hanging.len() < count {
            self.lap_needed = true;
        }
        if self.retry_at.is_some_and(|retry_at| now >= retry_at) {
            self.set_aside.clear();
            self.retry_at = None;
            self.paused = false;
            self.lap_needed = true;
        }
    }
}

/// Held by the job of a song. Whatever ends the job (it ran, it was cancelled before it started, or
/// it panicked) drops this, and the thread of the pass starts the next one.
struct Job {
    pass: Arc<Pass>,
    song: Song,
    outcome: Result<Option<Analyzed>, AnalyzeError>,
}

impl Job {
    fn run(mut self, lane: Lane, cancel: &CancelToken) {
        self.outcome = Err(AnalyzeError::Panicked);
        self.outcome = self.pass.analyzer.run(&self.song, lane, cancel);
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        let outcome = mem::replace(&mut self.outcome, Ok(None));
        self.pass.ended(&self.song, outcome);
    }
}

/// What the thread of the pass keeps.
struct Runner {
    pass: Arc<Pass>,
    lap: Option<Lap>,
    next_lap_at: Instant,
    next_sweep_at: Instant,
    next_tell_at: Instant,
}

#[derive(Default)]
struct Lap {
    /// The path of the last song that was read from the database.
    after: Option<String>,
    /// The songs that were read and have not started.
    songs: VecDeque<Song>,
    read_all: bool,
}

impl Runner {
    fn new(pass: Arc<Pass>) -> Self {
        let now = Instant::now();
        Self {
            lap: None,
            next_lap_at: now + pass.pace.first_lap,
            next_sweep_at: now + pass.pace.first_sweep,
            next_tell_at: now,
            pass,
        }
    }

    fn run(mut self) {
        loop {
            let now = Instant::now();
            {
                let mut state = self.pass.state();
                if state.stopped || self.pass.library.pool.is_shutting_down() {
                    return;
                }
                state.let_go(now);
            }
            if !(self.start_next() || self.go_on_with_the_lap(now) || self.sweep(now)) {
                self.tell_the_lists(now);
                self.pass.wait();
            }
        }
    }

    /// Starts the oldest song that loaded into a deck. False when there is none, or no room for it.
    fn start_next(&self) -> bool {
        let song_id = {
            let mut state = self.pass.state();
            let Some(song_id) = state.next.pop_front() else {
                return false;
            };
            if state.running.contains_key(&song_id) {
                return true;
            }
            song_id
        };
        let started = self.pass.start(&song_id, Lane::Interactive);
        if !started {
            self.pass.state().next.push_front(song_id);
        }
        started
    }

    /// Starts the next song of the lap, or reads on in the library. False when there is nothing to
    /// do now.
    fn go_on_with_the_lap(&mut self, now: Instant) -> bool {
        let Some(lap) = &mut self.lap else {
            if now < self.next_lap_at || !mem::take(&mut self.pass.state().lap_needed) {
                return false;
            }
            self.lap = Some(Lap::default());
            return true;
        };
        // The user waits for an add, so it has the drive for itself.
        if self.pass.library.shared.is_adding() {
            return false;
        }
        if let Some(song) = lap.songs.front() {
            {
                let state = self.pass.state();
                let running = state.running.values().filter(|lane| **lane == Lane::Bulk);
                if state.paused || running.count() >= self.pass.bulk_limit() {
                    return false;
                }
                if !state.takes(song) {
                    lap.songs.pop_front();
                    return true;
                }
            }
            let started = self.pass.start(&song.id, Lane::Bulk);
            if started {
                lap.songs.pop_front();
            }
            return started;
        }
        if lap.read_all {
            self.lap = None;
            self.next_lap_at = now + self.pass.pace.between_laps;
            return true;
        }
        let page = songs::library_to_analyze(&self.pass.reader(), lap.after.as_deref(), PAGE_SIZE);
        match page {
            Ok(page) => {
                lap.read_all = page.len() < PAGE_SIZE as usize;
                lap.after = page.last().map(|song| song.path.clone());
                lap.songs = page.into();
            }
            Err(err) => {
                tracing::warn!(%err, "cannot read the songs to analyse");
                lap.read_all = true;
            }
        }
        true
    }

    /// Starts the sweep of the cache when it is time for it.
    fn sweep(&mut self, now: Instant) -> bool {
        let Library { shared, pool } = &self.pass.library;
        if now < self.next_sweep_at || shared.is_adding() || !pool.has_room(Lane::Bulk) {
            return false;
        }
        let pass = Arc::clone(&self.pass);
        let submitted = pool.submit(Lane::Bulk, SWEEP_KEY, move |cancel| pass.sweep(cancel));
        if submitted.is_err() {
            return false;
        }
        self.next_sweep_at = now + self.pass.pace.between_sweeps;
        true
    }

    /// Has the lists read again that show a song whose length turned out to be another one, or that
    /// can't be played, or can be now.
    fn tell_the_lists(&mut self, now: Instant) {
        if now < self.next_tell_at {
            return;
        }
        let song_ids = mem::take(&mut self.pass.state().changed_songs);
        if song_ids.is_empty() {
            return;
        }
        self.next_tell_at = now + TELL_PAUSE;
        let told = self.pass.library.change({
            let song_ids = song_ids.clone();
            move |conn| {
                let lists = folder_entries::folders_holding(conn, &song_ids)?;
                Ok(Changed::details((), lists))
            }
        });
        match told {
            Ok(()) => {}
            Err(Error::WriterFull) => self.pass.state().changed_songs.extend(song_ids),
            Err(err) => {
                tracing::warn!(%err, "the lists show the analysed songs as they were before");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs::{self, File};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::time::SystemTime;

    use streamline_core::media_protocol::peaks_path;
    use streamline_db::folders::ALL_MEDIA;
    use streamline_media::AnalysisError;

    use super::*;
    use crate::testing::TestLibrary;

    /// Only for what hangs: the pass runs at the lowest priority.
    const WAIT: Duration = Duration::from_secs(60);
    const NEVER: Duration = Duration::from_secs(60 * 60);
    /// Long enough for the pass to do what it must not.
    const A_WHILE: Duration = Duration::from_millis(500);

    const FAST: Pace = Pace {
        first_lap: Duration::ZERO,
        between_laps: Duration::from_millis(20),
        retry: NEVER,
        first_sweep: NEVER,
        between_sweeps: NEVER,
    };

    fn wait_until(condition: impl Fn() -> bool, failure: &str) {
        let deadline = Instant::now() + WAIT;
        while !condition() {
            assert!(Instant::now() < deadline, "{failure}");
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn started(test: &TestLibrary) -> AnalysisPass {
        started_with(test, FAST, |_| {})
    }

    fn started_with(
        test: &TestLibrary,
        pace: Pace,
        prepare: impl FnOnce(&mut Analyzer),
    ) -> AnalysisPass {
        let pass = AnalysisPass::with(
            &test.library,
            test.open_database(),
            test.cache(),
            pace,
            prepare,
        );
        pass.start();
        pass
    }

    /// Makes the analyzer do this before it reads a file.
    fn before_each_read(
        before: impl Fn(&Path) -> Result<(), AnalysisError> + Send + Sync + 'static,
    ) -> impl FnOnce(&mut Analyzer) {
        move |analyzer| {
            analyzer.analyze_file = Arc::new(move |path, read_gate, cancelled| {
                before(path)?;
                streamline_media::analyze(path, read_gate, cancelled)
            });
        }
    }

    /// Counts the files that the pass reads.
    fn counted() -> (Arc<AtomicUsize>, impl FnOnce(&mut Analyzer)) {
        let reads = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&reads);
        let count = before_each_read(move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
            Ok(())
        });
        (reads, count)
    }

    /// Adds this many songs of 3 s, in the folder `folder` of the music.
    fn add_songs(test: &TestLibrary, folder: &str, count: usize) -> Vec<String> {
        let paths = (0..count)
            .map(|index| test.copy_fixture("flac.flac", &format!("{folder}/{index:02}.flac")))
            .collect();
        test.import(test.request(ALL_MEDIA, &[folder]));
        paths
    }

    fn is_analysed(test: &TestLibrary, path: &str) -> bool {
        let song = test.song(path).unwrap();
        song.peaks_key.as_ref() == Some(&song.id)
            && peaks_path(&test.cache(), &song.id, 0).is_file()
    }

    fn wait_until_analysed(test: &TestLibrary, paths: &[String]) {
        wait_until(
            || paths.iter().all(|path| is_analysed(test, path)),
            "not every song was analysed",
        );
    }

    /// Lets the time to try again come now.
    fn try_again_now(pass: &AnalysisPass) {
        pass.pass.state().retry_at = Some(Instant::now());
    }

    fn touch(path: &str) {
        let file = File::options().write(true).open(path).unwrap();
        file.set_modified(SystemTime::now() + Duration::from_secs(60))
            .unwrap();
    }

    #[test]
    fn the_songs_of_the_library_are_analysed_after_the_start() {
        let test = TestLibrary::new();
        let paths = add_songs(&test, "a", PAGE_SIZE as usize + 3);

        let _pass = started(&test);

        wait_until_analysed(&test, &paths);
        assert_eq!(test.pool.refused_jobs(), 0);
    }

    #[test]
    fn nothing_is_analysed_before_the_app_has_started() {
        let test = TestLibrary::new();
        let paths = add_songs(&test, "a", 1);
        let later = Pace {
            first_lap: NEVER,
            ..FAST
        };

        let _pass = started_with(&test, later, |_| {});

        thread::sleep(A_WHILE);
        assert!(!is_analysed(&test, &paths[0]));
    }

    #[test]
    fn new_and_changed_songs_are_analysed_too() {
        let test = TestLibrary::new();
        let _pass = started(&test);

        let paths = add_songs(&test, "a", 2);
        wait_until_analysed(&test, &paths);

        let before = test.song(&paths[0]).unwrap();
        touch(&paths[0]);
        test.library
            .check_files(std::slice::from_ref(&before.id))
            .unwrap();
        wait_until(
            || test.song(&paths[0]).unwrap().id != before.id,
            "the check did not see the change",
        );
        wait_until_analysed(&test, &paths);
    }

    #[test]
    fn a_file_that_changed_before_its_analysis_is_checked_and_analysed() {
        let test = TestLibrary::new();
        let paths = add_songs(&test, "a", 1);
        let before = test.song(&paths[0]).unwrap();
        touch(&paths[0]);
        let pace = Pace {
            retry: Duration::from_millis(200),
            ..FAST
        };

        let _pass = started_with(&test, pace, |_| {});

        wait_until_analysed(&test, &paths);
        assert_ne!(test.song(&paths[0]).unwrap().id, before.id);
    }

    #[test]
    fn a_pass_that_a_quit_cut_off_goes_on_after_the_restart() {
        let mut test = TestLibrary::new();
        let count = 2 * test.pool.thread_count(Lane::Bulk) + 5;
        let paths = add_songs(&test, "a", count);
        let (go_on, wait_to_go_on) = mpsc::channel::<()>();
        let wait_to_go_on = Mutex::new(wait_to_go_on);
        // Three songs get through before the quit.
        for _ in 0..3 {
            go_on.send(()).unwrap();
        }
        let pass = started_with(
            &test,
            FAST,
            before_each_read(move |_| {
                let _ = wait_to_go_on.lock().unwrap().recv();
                Ok(())
            }),
        );
        let analysed = |test: &TestLibrary| {
            let is_analysed = |path: &&String| is_analysed(test, path);
            paths.iter().filter(is_analysed).count()
        };
        wait_until(|| analysed(&test) == 3, "three songs were not analysed");

        let quit = Instant::now();
        test.pool.shutdown();
        assert!(quit.elapsed() < Duration::from_secs(1));
        drop(pass);
        test.restart();
        assert_eq!(analysed(&test), 3);
        let (reads, count_reads) = counted();
        let _pass = started_with(&test, FAST, count_reads);

        wait_until_analysed(&test, &paths);
        assert_eq!(reads.load(Ordering::SeqCst), count - 3);
    }

    #[test]
    fn a_lap_leaves_a_thread_of_the_lane_free_and_the_song_on_a_deck_goes_first() {
        let test = TestLibrary::new();
        let threads = test.pool.thread_count(Lane::Bulk);
        let paths = add_songs(&test, "a", threads + 3);
        let (go_on, wait_to_go_on) = mpsc::channel::<()>();
        let wait_to_go_on = Mutex::new(wait_to_go_on);
        let on_deck = paths.last().unwrap().clone();
        let pass = started_with(
            &test,
            FAST,
            before_each_read({
                let on_deck = on_deck.clone();
                move |path| {
                    if path != Path::new(&on_deck) {
                        let _ = wait_to_go_on.lock().unwrap().recv();
                    }
                    Ok(())
                }
            }),
        );
        let running = || pass.pass.state().running.len();
        let limit = (threads - 1).max(1);
        wait_until(|| running() == limit, "the lap did not start its songs");

        pass.analyze_next(&test.song(&on_deck).unwrap().id);

        wait_until(|| is_analysed(&test, &on_deck), "it waited for the others");
        thread::sleep(A_WHILE);
        assert_eq!(running(), limit);
        drop(go_on);
        wait_until_analysed(&test, &paths);
    }

    #[test]
    fn a_song_on_a_deck_waits_for_room_in_its_lane() {
        let test = TestLibrary::new();
        let paths = add_songs(&test, "a", 1);
        let later = Pace {
            first_lap: NEVER,
            ..FAST
        };
        let pass = started_with(&test, later, |_| {});
        let places: Vec<_> = (0..Lane::Interactive.queue_limit())
            .map(|_| test.pool.reserve(Lane::Interactive).unwrap())
            .collect();

        pass.analyze_next(&test.song(&paths[0]).unwrap().id);
        thread::sleep(A_WHILE);
        assert!(!is_analysed(&test, &paths[0]));
        assert_eq!(test.pool.refused_jobs(), 0);
        drop(places);

        wait_until_analysed(&test, &paths);
    }

    #[test]
    fn the_oldest_of_too_many_songs_for_the_decks_is_left_to_the_lap() {
        let test = TestLibrary::new();
        let pass = AnalysisPass::new(&test.library, test.open_database(), test.cache());

        for song in 0..=NEXT_LIMIT {
            pass.analyze_next(&song.to_string());
        }
        pass.analyze_next("3");

        let next: Vec<String> = pass.pass.state().next.iter().cloned().collect();
        assert_eq!(next.len(), NEXT_LIMIT);
        assert_eq!((next[0].as_str(), next[1].as_str()), ("1", "2"));
        assert_eq!(next[NEXT_LIMIT - 1], "3");
    }

    #[test]
    fn a_lap_waits_for_room_in_the_bulk_queue_without_a_refusal() {
        let test = TestLibrary::new();
        let paths = add_songs(&test, "a", 3);
        let places: Vec<_> = (0..Lane::Bulk.queue_limit())
            .map(|_| test.pool.reserve(Lane::Bulk).unwrap())
            .collect();

        let _pass = started(&test);

        thread::sleep(A_WHILE);
        assert!(!paths.iter().any(|path| is_analysed(&test, path)));
        assert_eq!(test.pool.refused_jobs(), 0);
        drop(places);
        wait_until_analysed(&test, &paths);
    }

    #[test]
    fn a_lap_waits_while_files_are_added() {
        let test = TestLibrary::new();
        let paths = add_songs(&test, "a", 2);
        test.library.shared.imports().set_running(true);

        let _pass = started(&test);

        thread::sleep(A_WHILE);
        assert!(!paths.iter().any(|path| is_analysed(&test, path)));
        test.library.shared.imports().set_running(false);
        wait_until_analysed(&test, &paths);
    }

    #[test]
    fn a_drive_that_hangs_does_not_hold_up_the_other_songs() {
        let test = TestLibrary::new();
        let limit = (test.pool.thread_count(Lane::Bulk) - 1).max(1);
        // The songs of the drive come first, in many more folders than there are jobs.
        let on_drive: Vec<String> = (0..3 * limit)
            .map(|album| test.copy_fixture("flac.flac", &format!("drive/{album:02}/a.flac")))
            .collect();
        test.import(test.request(ALL_MEDIA, &["drive"]));
        let others = add_songs(&test, "music", 3);
        let drive = PathBuf::from(test.path("drive"));
        let (answer, answers) = mpsc::channel::<()>();
        let answers = Mutex::new(answers);
        let hangs = Arc::new(AtomicUsize::new(0));
        let pass = started_with(&test, FAST, {
            let hangs = Arc::clone(&hangs);
            move |analyzer: &mut Analyzer| {
                analyzer.hang_limit = Duration::from_millis(100);
                before_each_read(move |path| {
                    if path.starts_with(&drive) {
                        hangs.fetch_add(1, Ordering::SeqCst);
                        let _ = answers.lock().unwrap().recv();
                    }
                    Ok(())
                })(analyzer);
            }
        });

        wait_until_analysed(&test, &others);
        let hung = hangs.load(Ordering::SeqCst);
        assert!(hung <= 2 * limit, "{hung} of {} hang", on_drive.len());
        assert!(!on_drive.iter().any(|path| is_analysed(&test, path)));
        pass.analyze_next(&test.song(&on_drive[0]).unwrap().id);
        thread::sleep(A_WHILE);
        assert_eq!(hangs.load(Ordering::SeqCst), hung, "a deck song hangs too");
        wait_until(
            || pass.pass.state().set_aside.len() == hung,
            "a read that hangs was not left behind",
        );

        drop(answer);
        let (tried, waited): (Vec<_>, Vec<_>) = on_drive
            .into_iter()
            .partition(|path| pass.pass.state().set_aside.contains(path));
        wait_until_analysed(&test, &waited);
        assert!(!tried.iter().any(|path| is_analysed(&test, path)));
        try_again_now(&pass);
        wait_until_analysed(&test, &tried);
    }

    #[test]
    fn a_read_that_always_ends_just_after_the_limit_waits_for_the_next_try() {
        let test = TestLibrary::new();
        let paths = add_songs(&test, "a", 4);
        let slow = PathBuf::from(&paths[1]);
        let reads = Arc::new(AtomicUsize::new(0));
        let pass = started_with(&test, FAST, {
            let reads = Arc::clone(&reads);
            move |analyzer: &mut Analyzer| {
                analyzer.hang_limit = Duration::from_millis(100);
                before_each_read(move |path| {
                    if path == slow {
                        reads.fetch_add(1, Ordering::SeqCst);
                        thread::sleep(Duration::from_millis(300));
                    }
                    Ok(())
                })(analyzer);
            }
        });

        // The others in its folder go on once it ends.
        wait_until_analysed(&test, &[&paths[..1], &paths[2..]].concat());
        thread::sleep(3 * A_WHILE);
        assert_eq!(reads.load(Ordering::SeqCst), 1);

        try_again_now(&pass);
        wait_until(
            || reads.load(Ordering::SeqCst) == 2,
            "it was not tried again",
        );
    }

    #[test]
    fn an_answer_of_a_drive_lets_go_only_what_waited_for_it() {
        let now = Instant::now();
        let mut state = State {
            set_aside: HashSet::from(["/media/disk/1.mp3".to_owned()]),
            retry_at: Some(now + NEVER),
            paused: true,
            ..State::default()
        };
        let running = Arc::new(());
        state.add_hanging(Path::new("/mnt/nas/1.mp3"), ReadLeftBehind::of(&running));
        state.let_go(now);
        assert!(state.hangs("/mnt/nas/2.mp3") && !state.lap_needed);

        drop(running);
        state.let_go(now);

        assert!(!state.hangs("/mnt/nas/2.mp3") && state.lap_needed);
        assert!(state.set_aside.contains("/media/disk/1.mp3") && state.paused);
        state.let_go(now + NEVER);
        assert!(state.set_aside.is_empty() && !state.paused);
    }

    #[test]
    fn a_quit_does_not_wait_for_a_drive_that_hangs() {
        let test = TestLibrary::new();
        add_songs(&test, "a", 3);
        let (_answer, answers) = mpsc::channel::<()>();
        let answers = Mutex::new(answers);
        let pass = started_with(
            &test,
            FAST,
            before_each_read(move |_| {
                let _ = answers.lock().unwrap().recv();
                Ok(())
            }),
        );
        wait_until(|| !pass.pass.state().running.is_empty(), "nothing hangs");

        let quit = Instant::now();
        test.pool.shutdown();

        assert!(quit.elapsed() < Duration::from_secs(1), "{quit:?}");
    }

    #[test]
    fn a_song_that_cannot_be_read_waits_for_the_next_try() {
        let test = TestLibrary::new();
        let paths = add_songs(&test, "a", 2);
        let elsewhere = test.path("elsewhere");
        fs::rename(&paths[0], &elsewhere).unwrap();
        let pace = Pace {
            retry: Duration::from_secs(2),
            ..FAST
        };
        let pass = started_with(&test, pace, |_| {});
        wait_until_analysed(&test, &paths[1..]);
        wait_until(
            || pass.pass.state().set_aside.contains(&paths[0]),
            "the song that is away was not tried",
        );
        fs::rename(&elsewhere, &paths[0]).unwrap();

        // More songs bring another lap, which leaves it alone.
        let more = add_songs(&test, "b", 1);
        wait_until_analysed(&test, &more);
        assert!(!is_analysed(&test, &paths[0]));

        wait_until_analysed(&test, &paths);
    }

    #[test]
    fn a_song_that_loads_into_a_deck_does_not_wait_for_the_next_try() {
        let test = TestLibrary::new();
        let paths = add_songs(&test, "a", 1);
        let elsewhere = test.path("elsewhere");
        fs::rename(&paths[0], &elsewhere).unwrap();
        let pass = started(&test);
        wait_until(
            || pass.pass.state().set_aside.contains(&paths[0]),
            "the song that is away was not tried",
        );
        fs::rename(&elsewhere, &paths[0]).unwrap();

        pass.analyze_next(&test.song(&paths[0]).unwrap().id);

        wait_until_analysed(&test, &paths);
        wait_until(
            || pass.pass.state().set_aside.is_empty(),
            "it is still set aside",
        );
    }

    #[test]
    fn a_cache_that_cannot_be_written_pauses_the_laps() {
        let test = TestLibrary::new();
        let limit = (test.pool.thread_count(Lane::Bulk) - 1).max(1);
        let paths = add_songs(&test, "a", 2 * limit + 5);
        fs::write(test.cache(), "a file in the place of the folder").unwrap();
        let (reads, count_reads) = counted();
        let pace = Pace {
            retry: Duration::from_secs(2),
            ..FAST
        };
        let pass = started_with(&test, pace, count_reads);
        wait_until(|| pass.pass.state().paused, "the pass goes on");
        thread::sleep(A_WHILE);
        let tried = reads.load(Ordering::SeqCst);
        assert!(tried <= 2 * limit, "{tried} songs were decoded for nothing");

        fs::remove_file(test.cache()).unwrap();

        wait_until_analysed(&test, &paths);
    }

    #[test]
    fn a_song_that_fails_to_decode_is_read_once() {
        let test = TestLibrary::new();
        test.copy_fixture("bad/zero-channels.wav", "a/bad.wav");
        test.import(test.request(ALL_MEDIA, &["a"]));
        let (reads, count_reads) = counted();
        let _pass = started_with(&test, FAST, count_reads);

        let more = add_songs(&test, "b", 1);
        wait_until_analysed(&test, &more);
        thread::sleep(A_WHILE);

        assert_eq!(reads.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_panic_ends_neither_the_pass_nor_the_other_songs() {
        let test = TestLibrary::new();
        let paths = add_songs(&test, "a", 3);
        let bad = paths[0].clone();

        let _pass = started_with(
            &test,
            FAST,
            before_each_read(move |path| {
                assert_ne!(path, Path::new(&bad), "a bug");
                Ok(())
            }),
        );

        wait_until_analysed(&test, &paths[1..]);
        assert!(!is_analysed(&test, &paths[0]));
    }

    #[test]
    fn the_lists_hear_of_a_length_that_the_analysis_found_and_of_no_other() {
        for is_known in [true, false] {
            let test = TestLibrary::new();
            let paths = add_songs(&test, "a", 1);
            assert!(test.song(&paths[0]).unwrap().duration_sec.is_some());
            if !is_known {
                test.write(|conn| {
                    conn.execute("UPDATE songs SET duration_sec = NULL", [])?;
                    Ok(())
                });
            }
            let before = revision(&test);

            let _pass = started(&test);

            wait_until_analysed(&test, &paths);
            if !is_known {
                wait_until(|| revision(&test) > before, "the lists were not told");
                assert!(test.song(&paths[0]).unwrap().duration_sec.is_some());
            }
            thread::sleep(A_WHILE);
            assert_eq!(revision(&test), before + u64::from(!is_known));
        }
    }

    /// Adds this many songs that no deck can play, in the folder `folder` of the music.
    fn add_damaged_songs(test: &TestLibrary, folder: &str, count: usize) -> Vec<String> {
        let paths = (0..count)
            .map(|index| {
                test.copy_fixture("bad/not-audio.mp3", &format!("{folder}/{index:02}.mp3"))
            })
            .collect();
        test.import(test.request(ALL_MEDIA, &[folder]));
        paths
    }

    fn add_a_song_that_stops_early(test: &TestLibrary) -> String {
        let path = test.copy_fixture("flac.flac", "a/cut-off.flac");
        let file = fs::read(&path).unwrap();
        fs::write(&path, &file[..file.len() / 2]).unwrap();
        test.import(test.request(ALL_MEDIA, &["a"]));
        path
    }

    fn is_unplayable(test: &TestLibrary, path: &str) -> bool {
        test.song(path).unwrap().is_unplayable()
    }

    fn revision(test: &TestLibrary) -> u64 {
        test.library_state()["revision"].as_u64().unwrap()
    }

    /// As if the version of the app before this one could not decode the songs.
    fn mark_in_another_version(test: &TestLibrary) {
        test.write(|conn| {
            conn.execute(
                "UPDATE songs SET analysis_failed_key = id, analysis_failed_version = '0.0.0'",
                [],
            )?;
            Ok(())
        });
    }

    #[test]
    fn the_lists_hear_of_a_song_that_turns_out_to_be_unplayable() {
        let test = TestLibrary::new();
        let paths = add_damaged_songs(&test, "a", 1);
        let before = revision(&test);

        let _pass = started(&test);

        wait_until(|| is_unplayable(&test, &paths[0]), "it was not marked");
        wait_until(|| revision(&test) > before, "the lists were not told");
        thread::sleep(A_WHILE);
        assert_eq!(revision(&test), before + 1);
    }

    #[test]
    fn many_songs_that_turn_out_to_be_unplayable_change_the_lists_only_now_and_then() {
        let test = TestLibrary::new();
        let paths = add_damaged_songs(&test, "a", 60);
        let before = revision(&test);

        let start = Instant::now();
        let pass = started(&test);

        wait_until(
            || paths.iter().all(|path| is_unplayable(&test, path)),
            "not every song was marked",
        );
        let is_told = || {
            let state = pass.pass.state();
            state.running.is_empty() && state.changed_songs.is_empty()
        };
        wait_until(
            || is_told() && revision(&test) > before,
            "the lists were not told of every song",
        );
        let told = revision(&test) - before;
        let most = 2 + start.elapsed().as_secs() / TELL_PAUSE.as_secs();
        assert!(told <= most, "the lists were told {told} times");
    }

    #[test]
    fn the_lists_hear_of_a_song_later_when_the_writer_has_no_room() {
        let test = TestLibrary::new();
        let paths = add_songs(&test, "a", 1);
        let pass = AnalysisPass::new(&test.library, test.open_database(), test.cache());
        let song_id = test.song(&paths[0]).unwrap().id;
        pass.pass.state().changed_songs.push(song_id);
        let mut runner = Runner::new(Arc::clone(&pass.pass));
        let before = revision(&test);

        let full = test.fill_writer_queue();
        runner.tell_the_lists(Instant::now());
        full.release();
        runner.tell_the_lists(Instant::now() + TELL_PAUSE);

        assert_eq!(revision(&test), before + 1);
        assert!(pass.pass.state().changed_songs.is_empty());
    }

    #[test]
    fn a_song_that_stays_unplayable_after_an_update_is_read_once_and_the_lists_stay_as_they_are() {
        let test = TestLibrary::new();
        let paths = add_damaged_songs(&test, "a", 1);
        mark_in_another_version(&test);
        let before = revision(&test);
        let (reads, count_reads) = counted();

        let pass = started_with(&test, FAST, count_reads);

        wait_until(
            || !test.song(&paths[0]).unwrap().needs_analysis(),
            "this version did not look at it",
        );
        drop(pass);
        let (reads_after_a_restart, count_reads) = counted();
        let _pass = started_with(&test, FAST, count_reads);
        thread::sleep(A_WHILE);
        assert!(is_unplayable(&test, &paths[0]));
        assert_eq!(reads.load(Ordering::SeqCst), 1);
        assert_eq!(reads_after_a_restart.load(Ordering::SeqCst), 0);
        assert_eq!(revision(&test), before);
    }

    #[test]
    fn a_song_that_can_be_played_after_an_update_loses_the_mark_and_the_lists_hear_of_it() {
        let test = TestLibrary::new();
        let paths = add_songs(&test, "a", 1);
        mark_in_another_version(&test);
        assert!(is_unplayable(&test, &paths[0]));
        let before = revision(&test);

        let _pass = started(&test);

        wait_until_analysed(&test, &paths);
        assert!(!is_unplayable(&test, &paths[0]));
        wait_until(|| revision(&test) > before, "the lists were not told");
    }

    #[test]
    fn the_lists_hear_of_a_song_that_stops_early_also_when_it_was_marked_as_one_that_cannot_play() {
        for was_marked in [false, true] {
            let test = TestLibrary::new();
            let path = add_a_song_that_stops_early(&test);
            if was_marked {
                mark_in_another_version(&test);
            }
            let before = revision(&test);

            let _pass = started(&test);

            wait_until(
                || test.song(&path).unwrap().stops_early(),
                "it was not marked",
            );
            wait_until(|| revision(&test) > before, "the lists were not told");
        }
    }

    #[test]
    fn a_song_that_still_stops_early_after_an_update_leaves_the_lists_as_they_are() {
        let test = TestLibrary::new();
        let path = add_a_song_that_stops_early(&test);
        let song = || test.song(&path).unwrap();
        let pass = started(&test);
        wait_until(|| song().stops_early(), "it was not marked");
        let is_told = || {
            let state = pass.pass.state();
            state.running.is_empty() && state.changed_songs.is_empty()
        };
        wait_until(is_told, "the lists were not told");
        drop(pass);
        test.write(|conn| {
            conn.execute("UPDATE songs SET analysis_failed_version = '0.0.0'", [])?;
            Ok(())
        });
        let before = revision(&test);

        let _pass = started(&test);

        wait_until(
            || !song().needs_analysis(),
            "this version did not look at it",
        );
        thread::sleep(A_WHILE);
        assert!(song().stops_early());
        assert_eq!(revision(&test), before);
    }

    #[test]
    fn the_lists_hear_whether_a_song_lost_its_mark_also_when_it_still_counted_as_missing() {
        for can_be_played in [true, false] {
            let test = TestLibrary::new();
            let paths = if can_be_played {
                add_songs(&test, "a", 1)
            } else {
                add_damaged_songs(&test, "a", 1)
            };
            mark_in_another_version(&test);
            // Its drive is back, and no check has seen that yet.
            test.write(|conn| {
                conn.execute("UPDATE songs SET missing = 1", [])?;
                Ok(())
            });
            let song = || test.song(&paths[0]).unwrap();
            let before = revision(&test);

            let pass = started(&test);
            pass.analyze_next(&song().id);

            wait_until(|| !song().needs_analysis(), "it was not analysed");
            if can_be_played {
                wait_until(|| revision(&test) > before, "the lists were not told");
            }
            thread::sleep(A_WHILE);
            assert_eq!(revision(&test), before + u64::from(can_be_played));
        }
    }

    #[test]
    fn an_unplayable_song_keeps_its_mark_while_its_drive_is_away_after_an_update() {
        let test = TestLibrary::new();
        let paths = add_damaged_songs(&test, "a", 1);
        mark_in_another_version(&test);
        fs::rename(&paths[0], test.path("elsewhere")).unwrap();

        let pass = started(&test);

        wait_until(
            || pass.pass.state().set_aside.contains(&paths[0]),
            "the song that is away was not tried",
        );
        let song = test.song(&paths[0]).unwrap();
        assert!(song.is_unplayable() && song.needs_analysis());
    }

    #[test]
    fn nothing_starts_once_the_pass_is_dropped() {
        let test = TestLibrary::new();
        let pass = started(&test);
        drop(pass);

        let paths = add_songs(&test, "a", 1);

        thread::sleep(A_WHILE);
        assert!(!is_analysed(&test, &paths[0]));
    }

    #[test]
    fn the_cache_is_swept_and_a_song_that_lost_its_files_is_analysed_again() {
        let test = TestLibrary::new();
        let paths = add_songs(&test, "a", 2);
        let pass = started(&test);
        wait_until_analysed(&test, &paths);
        drop(pass);
        let [removed, lost] = [&paths[0], &paths[1]].map(|path| test.song(path).unwrap().id);
        test.library
            .remove_from_library(std::slice::from_ref(&removed))
            .unwrap();
        fs::remove_file(peaks_path(&test.cache(), &lost, 1)).unwrap();
        let sweeps_soon = Pace {
            first_sweep: Duration::from_millis(100),
            ..FAST
        };

        let _pass = started_with(&test, sweeps_soon, |_| {});

        wait_until(
            || !peaks_path(&test.cache(), &removed, 0).exists(),
            "the files of the removed song are still there",
        );
        wait_until(
            || peaks_path(&test.cache(), &lost, 1).exists(),
            "the song that lost its files was not analysed again",
        );
    }

    #[test]
    fn files_that_hang_in_two_folders_count_for_the_folder_that_both_are_in() {
        let folders = |paths: &[&str]| {
            let running = Arc::new(());
            let mut state = State::default();
            for path in paths {
                state.add_hanging(Path::new(path), ReadLeftBehind::of(&running));
            }
            let folders: Vec<_> = state
                .hanging
                .iter()
                .map(|folder| folder.path.clone())
                .collect();
            folders
        };

        assert_eq!(folders(&["/mnt/nas/a/1.mp3"]), [Path::new("/mnt/nas/a")]);
        assert_eq!(
            folders(&["/mnt/nas/a/1.mp3", "/mnt/nas/a/b/2.mp3"]),
            [Path::new("/mnt/nas/a")]
        );
        assert_eq!(
            folders(&["/mnt/nas/a/1.mp3", "/mnt/nas/b/2.mp3", "/mnt/nas/c/3.mp3"]),
            [Path::new("/mnt/nas")]
        );
        assert_eq!(
            folders(&["/mnt/nas/a/1.mp3", "/media/disk/b/2.mp3"]),
            [Path::new("/mnt/nas/a"), Path::new("/media/disk/b")]
        );
    }
}
