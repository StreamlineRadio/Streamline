//! The files of the items: checking that they can be opened, locating a file that moved, and
//! deleting files from the device.
//!
//! A check opens the file. Checks run one at a time on the background pool, and only the
//! disk reads happen there: no database reader is held while a file is opened. The files are read
//! on a thread apart, as for the analysis, so a drive that hangs is left behind. "Check all" takes
//! long, so between its pages it lets the jobs that wait for its thread run. Locating and deleting
//! are what a user waits for, so they run on the caller's thread: call them off the async runtime.

use std::collections::{BTreeSet, HashSet, VecDeque};
use std::fs;
use std::io;
use std::mem;
use std::path::{Component, Path};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};
use streamline_core::pool::{self, BackgroundPool, CancelToken, Lane, QueueFull, QueuePlace};
use streamline_db::folders::ALL_MEDIA;
use streamline_db::songs::{self, FileSet, Song};
use streamline_db::{Connection, Error, folder_entries};

use crate::analyzer::HANG_LIMIT;
use crate::import::{FIRST_RETRY, LAST_RETRY, is_supported, read_song};
use crate::song_reads::{CanStop, Hanging, NoAnswer, read_apart};
use crate::{
    Changed, LIBRARY_INSTANCE, LIBRARY_INTERFACE, Library, ReadGate, Shared, millis, now_millis,
};

/// Items per check, and per write of what a check found.
const CHECK_BATCH: usize = 200;

/// The most items that wait for a check. A call that would pass it is refused with
/// [`QueueFull`].
const WAITING_LIMIT: usize = 1_000;

/// Writes of one locate. The fixed items go to the writer in groups, so a moved tree of 100,000
/// items doesn't hold it for long.
const LOCATE_BATCH: usize = 200;

/// The pool key of the job that runs the checks.
const RUNNER_KEY: &str = "library-checks";

/// How often a change that may not get lost is tried while the writer queue is full.
const WRITE_ATTEMPTS: usize = 10;

/// How often "Check all" tells the lists what it found. On a drive that is not connected every
/// item is gone, and a list that hears of each one would be reading again all the time.
const TELL_PAUSE: Duration = Duration::from_secs(1);

/// The checks that wait.
#[derive(Default)]
pub(crate) struct Checks {
    /// Items waiting for a check, in the order asked, each once.
    waiting: VecDeque<String>,
    /// "Check all" has not reached the last item.
    all: bool,
    /// The path of the last item "Check all" checked.
    all_after: Option<String>,
    /// The items "Check all" has been through, and those the library had when it started.
    all_done: u32,
    all_total: u32,
    /// Whether the job that runs the checks is queued or runs.
    runner: bool,
    /// The items that "Check all" changed and has not told the lists about.
    untold: HashSet<String>,
    /// When "Check all" may tell the lists again.
    next_tell: Option<Instant>,
    /// No check reads in these folders while a read in them hangs.
    hanging: Hanging,
    reading: Reading,
}

/// [`open_file`], or what a test has it do.
type OpenFile = dyn Fn(&str) -> io::Result<(i64, i64)> + Send + Sync;

/// How a check reads a file. Tests make it hang.
#[derive(Clone)]
struct Reading {
    open: Arc<OpenFile>,
    /// A read that doesn't get on for this long hangs.
    hang_limit: Duration,
}

impl Default for Reading {
    fn default() -> Self {
        Self {
            open: Arc::new(open_file),
            hang_limit: HANG_LIMIT,
        }
    }
}

enum Work {
    Items(Vec<String>),
    All { after: Option<String> },
}

impl Checks {
    /// The next work: the items asked for first, so what is in view doesn't wait for "Check all".
    fn next(&mut self) -> Option<Work> {
        if !self.waiting.is_empty() {
            let count = self.waiting.len().min(CHECK_BATCH);
            return Some(Work::Items(self.waiting.drain(..count).collect()));
        }
        self.all.then(|| Work::All {
            after: self.all_after.clone(),
        })
    }

    #[cfg(test)]
    pub(crate) fn is_idle(&self) -> bool {
        !self.runner && !self.all && self.waiting.is_empty()
    }
}

/// What a check found out about the file of an item.
struct Update {
    song_id: String,
    path: String,
    change: FileChange,
}

enum FileChange {
    /// The file can't be opened any more.
    Gone,
    /// The file of a missing item can be opened again.
    Back,
    /// The file has another size or modification time: its tags were read again.
    Changed(Box<Song>),
}

impl Library {
    /// Checks the files of these items on the background pool, one check at a time: each file is
    /// opened. An item whose file can't be opened is marked missing, one whose file can be
    /// opened again is marked back, and one whose file has another size or modification time
    /// gets its tags read again and keeps its places and play count. When an item changes like
    /// that, the other items in the same folder on disk are checked too, so the items of a
    /// folder that went away turn missing together, and turn back together.
    ///
    /// Items that were asked for already and wait are left out. Ids that are not items of the
    /// library are skipped. The revision goes up when a check found something, and the lists
    /// read again. A full queue, or [`WAITING_LIMIT`] waiting items, refuses the call with
    /// [`QueueFull`]. Nothing changes then, so the caller can ask again later.
    pub fn check_files(&self, song_ids: &[String]) -> Result<(), QueueFull> {
        let place = self.pool.reserve(Lane::Bulk)?;
        let mut checks = self.shared.checks();
        let mut fresh: Vec<&String> = Vec::new();
        for song_id in song_ids {
            if !checks.waiting.contains(song_id) && !fresh.contains(&song_id) {
                fresh.push(song_id);
            }
        }
        if checks.waiting.len() + fresh.len() > WAITING_LIMIT {
            return Err(QueueFull);
        }
        let fresh: Vec<String> = fresh.into_iter().cloned().collect();
        checks.waiting.extend(fresh);
        self.start_checks(&mut checks, place);
        Ok(())
    }

    /// Checks the files of every item of the library, in path order, as [`Library::check_files`]
    /// does, but without checking neighbours: every item is checked anyway. Items asked for with
    /// [`Library::check_files`] go first. Does nothing while a "Check all" runs.
    ///
    /// The store says how far it is, in `fileCheckDone` and `fileCheckTotal`. What it finds is
    /// written as it goes. The lists are told at most once a second, and at its end.
    pub fn check_all_files(&self) -> Result<(), QueueFull> {
        let place = self.pool.reserve(Lane::Bulk)?;
        let total = folder_entries::count(&self.shared.reader(), ALL_MEDIA).unwrap_or_else(|err| {
            tracing::warn!(%err, "a check of all files could not count the library");
            0
        });
        let mut checks = self.shared.checks();
        if !checks.all {
            checks.all = true;
            checks.all_after = None;
            checks.all_done = 0;
            checks.all_total = u32::try_from(total).unwrap_or(u32::MAX);
            publish(&self.shared, &checks, Map::new());
        }
        self.start_checks(&mut checks, place);
        Ok(())
    }

    /// Starts the job that runs the checks, on `place`, unless it runs already.
    fn start_checks(&self, checks: &mut Checks, place: QueuePlace<'_>) {
        if checks.runner {
            return;
        }
        checks.runner = true;
        let shared = Arc::clone(&self.shared);
        let pool = self.pool.clone();
        // Dropping the handle only drops the result: the job runs, and the pool still cancels it.
        drop(place.submit(RUNNER_KEY, move |cancel| {
            run_checks(&shared, &pool, cancel);
        }));
    }
}

/// Runs the checks one at a time until none waits.
fn run_checks(shared: &Shared, pool: &BackgroundPool, cancel: &CancelToken) {
    loop {
        let work = {
            let mut checks = shared.checks();
            let work = if cancel.is_cancelled() {
                None
            } else {
                checks.next()
            };
            let Some(work) = work else {
                checks.runner = false;
                return;
            };
            work
        };
        match work {
            Work::Items(song_ids) => {
                // The reader is let go before any file is opened.
                let found = songs::get_many(&shared.reader(), &song_ids);
                match found {
                    Ok(found) => check_songs(shared, &found, cancel),
                    Err(err) => tracing::warn!(%err, "a file check could not read its items"),
                }
            }
            Work::All { after } => {
                check_all_page(shared, after.as_deref(), cancel);
                if pool.has_waiting(Lane::Bulk) {
                    // The job it steps aside for can take long.
                    tell_all(shared);
                    if !step_aside(shared) {
                        return;
                    }
                }
            }
        }
    }
}

/// Lets a job that waits for this thread run, such as an add, which "Check all" would otherwise
/// hold up until its end. What is asked for meanwhile gets a job of its own. False when such a job
/// came, which goes on with the checks.
fn step_aside(shared: &Shared) -> bool {
    shared.checks().runner = false;
    pool::run_a_waiting_job();
    !mem::replace(&mut shared.checks().runner, true)
}

/// Checks the next page of the library, and moves "Check all" on.
fn check_all_page(shared: &Shared, after: Option<&str>, cancel: &CancelToken) {
    let page = songs::library_after(&shared.reader(), after, CHECK_BATCH as u32);
    let page = page.unwrap_or_else(|err| {
        tracing::warn!(%err, "a check of all files could not read the library");
        Vec::new()
    });
    let last = page.last().filter(|_| page.len() == CHECK_BATCH);
    let last = last.map(|song| song.path.clone());
    check_each(shared, &page, cancel, |found| {
        let changed = apply_untold(shared, found);
        shared.checks().untold.extend(changed);
    });
    if last.is_none() {
        tell_all(shared);
    }
    let mut checks = shared.checks();
    checks.all = last.is_some();
    checks.all_after = last;
    checks.all_done = checks
        .all_total
        .min(checks.all_done.saturating_add(page.len() as u32));
    publish(shared, &checks, Map::new());
}

/// Publishes `fields` with how far "Check all" is, both null while none runs. Call it with the
/// checks held, so what is published arrives in order.
pub(crate) fn publish(shared: &Shared, checks: &Checks, mut fields: Map<String, Value>) {
    let done = checks.all.then_some(checks.all_done);
    let total = checks.all.then_some(checks.all_total);
    fields.insert("fileCheckDone".to_owned(), json!(done));
    fields.insert("fileCheckTotal".to_owned(), json!(total));
    shared
        .store
        .publish(LIBRARY_INSTANCE, LIBRARY_INTERFACE, fields)
        .expect("the library fields match the library interface");
}

/// Tells the lists of the items that "Check all" changed. When that fails they are kept: they are
/// saved as they are now, so no later check would tell of them.
fn tell(shared: &Shared) -> Result<(), Error> {
    let song_ids: Vec<String> = {
        let mut checks = shared.checks();
        if checks.untold.is_empty() {
            return Ok(());
        }
        checks.next_tell = Some(Instant::now() + TELL_PAUSE);
        checks.untold.drain().collect()
    };
    let told = shared.change({
        let song_ids = song_ids.clone();
        move |conn| {
            let lists = folder_entries::folders_holding(conn, &song_ids)?;
            Ok(Changed::details((), lists))
        }
    });
    told.inspect_err(|_| shared.checks().untold.extend(song_ids))
}

/// [`tell`], when it has not done so for [`TELL_PAUSE`].
fn tell_when_due(shared: &Shared) {
    let next_tell = shared.checks().next_tell;
    if next_tell.is_none_or(|next_tell| Instant::now() >= next_tell)
        && let Err(err) = tell(shared)
    {
        tracing::warn!(%err, "the lists are not told yet what a file check found");
    }
}

/// [`tell`] now, and again while the writer queue is full. What is left then goes with the next.
fn tell_all(shared: &Shared) {
    let told = until_written(|| tell(shared));
    // A batch can fail for another write in it, so it gets one more go.
    if let Err(err) = told.or_else(|_| until_written(|| tell(shared))) {
        tracing::warn!(%err, "the lists are not told yet what a file check found");
    }
}

/// Checks the files of `songs`, and writes what changed. Also checks the other songs of the
/// library in the folders on disk of the songs that changed.
fn check_songs(shared: &Shared, songs: &[Song], cancel: &CancelToken) {
    let mut checked: HashSet<String> = songs.iter().map(|song| song.id.clone()).collect();
    let updates = updates_of(shared, songs, cancel);
    let directories: BTreeSet<&Path> = updates
        .iter()
        .filter_map(|update| Path::new(&update.path).parent())
        .collect();
    let mut others = Vec::new();
    for directory in directories
        .iter()
        .filter_map(|directory| directory.to_str())
    {
        let found = songs::library_in_directory(&shared.reader(), directory);
        match found {
            Ok(found) => others.extend(found),
            Err(err) => tracing::warn!(%err, "a file check could not read the neighbours"),
        }
    }
    others.retain(|song| checked.insert(song.id.clone()));
    apply(shared, updates);
    for chunk in others.chunks(CHECK_BATCH) {
        apply(shared, updates_of(shared, chunk, cancel));
    }
}

/// What opening the file of each song found, for the songs where that is not what is saved.
fn updates_of(shared: &Shared, songs: &[Song], cancel: &CancelToken) -> Vec<Update> {
    let mut updates = Vec::new();
    check_each(shared, songs, cancel, |found| updates.extend(found));
    updates
}

/// How far the thread that looks at files is.
#[derive(Default)]
struct Looked {
    /// The song it is at.
    at: usize,
    found: Vec<Update>,
}

/// Looks at the file of each song, and hands `take` those where that is not what is saved, as it
/// goes. A file that hangs is left behind, and its folder is left alone, so nothing is known of the
/// songs in it. Tells the lists meanwhile what "Check all" changed, when that is due.
fn check_each(
    shared: &Shared,
    songs: &[Song],
    cancel: &CancelToken,
    mut take: impl FnMut(Vec<Update>),
) {
    // One thread looks at all of them, until a file hangs: a thread each is slow for a whole library.
    let mut left = songs.to_vec();
    while !cancel.is_cancelled() {
        let reading = {
            let mut checks = shared.checks();
            checks.hanging.let_go();
            left.retain(|song| !checks.hanging.holds(&song.path));
            checks.reading.clone()
        };
        if left.is_empty() {
            return;
        }
        let songs = Arc::new(mem::take(&mut left));
        let looked = Arc::new(Mutex::new(Looked::default()));
        let hang_limit = reading.hang_limit;
        let look = {
            let songs = Arc::clone(&songs);
            let looked = Arc::clone(&looked);
            let read_gate = Arc::clone(&shared.read_gate);
            move |can_stop: CanStop| {
                for (at, song) in songs.iter().enumerate() {
                    if can_stop() {
                        break;
                    }
                    looked.lock().unwrap_or_else(PoisonError::into_inner).at = at;
                    if let Some(change) = look_at(song, &read_gate, &reading, &*can_stop) {
                        let update = Update {
                            song_id: song.id.clone(),
                            path: song.path.clone(),
                            change,
                        };
                        let mut looked = looked.lock().unwrap_or_else(PoisonError::into_inner);
                        looked.found.push(update);
                    }
                }
            }
        };
        let mut hand_over = || {
            let found = mem::take(&mut looked.lock().unwrap_or_else(PoisonError::into_inner).found);
            take(found);
            tell_when_due(shared);
        };
        let answer = read_apart(Lane::Bulk, cancel, hang_limit, look, &mut hand_over);
        hand_over();
        let at = looked.lock().unwrap_or_else(PoisonError::into_inner).at;
        match answer {
            Ok(()) | Err(NoAnswer::Cancelled) => return,
            Err(NoAnswer::NotStarted(kind)) => return tracing::warn!(%kind, "cannot check files"),
            Err(NoAnswer::Hangs(read)) => {
                let path = &songs[at].path;
                tracing::warn!(path, "a file hangs, leaving its folder for now");
                shared.checks().hanging.add(Path::new(path), read);
            }
            Err(NoAnswer::Panicked) => tracing::warn!(path = songs[at].path, "cannot check a file"),
        }
        left = songs[at + 1..].to_vec();
    }
}

/// What the file of `song` is now, when that is not what is saved.
fn look_at(
    song: &Song,
    read_gate: &Arc<ReadGate>,
    reading: &Reading,
    can_stop: &dyn Fn() -> bool,
) -> Option<FileChange> {
    match read_gate.read(|| (reading.open)(&song.path)) {
        Err(_) => (!song.missing).then_some(FileChange::Gone),
        Ok(file) if file != (song.file_size, song.file_mtime) => {
            let (size, mtime) = file;
            let tags = read_song(&song.path, size, mtime, now_millis(), read_gate, can_stop);
            // The read for its length can have been cut off.
            if tags.duration_sec.is_none() && can_stop() {
                return None;
            }
            Some(FileChange::Changed(Box::new(tags)))
        }
        Ok(_) => song.missing.then_some(FileChange::Back),
    }
}

/// Opens the file, and returns its size and modification time. A path that is not a file, such as
/// a folder, fails like a file that is not there.
pub(crate) fn open_file(path: &str) -> io::Result<(i64, i64)> {
    // The metadata comes first: opening a pipe would wait for the other end.
    let metadata = fs::metadata(path)?;
    if !metadata.is_file() {
        return Err(if metadata.is_dir() {
            io::ErrorKind::IsADirectory.into()
        } else {
            io::ErrorKind::InvalidInput.into()
        });
    }
    fs::File::open(path)?;
    Ok((metadata.len() as i64, millis(metadata.modified()?)))
}

/// Writes what the checks found, and counts it in the revision of the lists that hold the items.
/// The items and their order stay, so the undo of a sort stays too.
fn apply(shared: &Shared, updates: Vec<Update>) {
    if updates.is_empty() {
        return;
    }
    let saved = shared.change(move |conn| {
        let song_ids = write_found(conn, updates)?;
        let lists = folder_entries::folders_holding(conn, &song_ids)?;
        Ok(Changed::details((), lists))
    });
    if let Err(err) = saved {
        tracing::warn!(%err, "what a file check found was not saved");
    }
}

/// As [`apply`], but without telling the lists. Returns the items that changed, for [`tell`]. What
/// can't be written is dropped: kept for later, it could undo what is found or added meanwhile.
fn apply_untold(shared: &Shared, updates: Vec<Update>) -> Vec<String> {
    if updates.is_empty() {
        return Vec::new();
    }
    let saved =
        shared.change(move |conn| Ok(Changed::details(write_found(conn, updates)?, Vec::new())));
    saved.unwrap_or_else(|err| {
        tracing::warn!(%err, "what a file check found was not saved");
        Vec::new()
    })
}

/// Returns the ids of the items that changed.
fn write_found(conn: &Connection, updates: Vec<Update>) -> Result<Vec<String>, Error> {
    let mut song_ids = Vec::with_capacity(updates.len());
    for update in updates {
        match update.change {
            FileChange::Gone | FileChange::Back => {
                let missing = matches!(update.change, FileChange::Gone);
                if songs::set_missing(conn, &update.song_id, missing)? {
                    song_ids.push(update.song_id);
                }
            }
            FileChange::Changed(file) => {
                if songs::set_file(conn, &update.song_id, &file)? != FileSet::UnknownSong {
                    song_ids.push(file.id);
                }
            }
        }
    }
    Ok(song_ids)
}

/// Where the files of deleted items go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteMode {
    /// The system's trash.
    Trash,
    /// Gone for good.
    Permanent,
}

/// Why the file of an item was not deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteFailure {
    /// The item is in a deck, or loading into one.
    InDeck,
    /// The file is not there any more, or something else is in its place, so there is nothing
    /// to delete.
    Gone,
    /// Another program has the file open (Windows).
    InUse,
    /// The drive has no trash. Deleting permanently works there.
    NoTrash,
    /// The system refused for another reason.
    Failed,
}

/// What [`Library::delete_from_device`] did.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DeleteReport {
    /// The items whose file is deleted. They are no longer in the library, unless
    /// `removal_failed`.
    pub deleted: Vec<String>,
    /// The items whose file stays, each with its reason. They are still in the library.
    pub failed: Vec<(String, DeleteFailure)>,
    /// The files in `deleted` are gone, but taking their items out of the library failed, because
    /// the writer queue stayed full or the database failed. The items are still in the library
    /// with a file that is not there. [`Library::remove_from_library`] takes them out, and a
    /// check marks them missing.
    pub removal_failed: bool,
}

/// What [`Library::locate`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Located {
    /// How many items have a new file.
    pub fixed: usize,
}

#[derive(Debug, thiserror::Error)]
pub enum LocateError {
    #[error("the item is not in the library")]
    UnknownItem,
    #[error("a file on a network path can't be used")]
    NetworkPath,
    #[error("the file is not an audio file")]
    NotAudio,
    #[error("the file can't be opened: {0}")]
    Unreadable(io::ErrorKind),
    #[error(transparent)]
    Database(#[from] Error),
}

impl Library {
    /// Gives the item the file at `new_path`, and fixes the other items that moved along with it.
    ///
    /// The part of the old and the new path that is the same at the end is stripped, which leaves
    /// an old and a new root: for `D:\Music\Pop\a.mp3` found at `E:\Backup\Music\Pop\a.mp3`
    /// they are `D:\` and `E:\Backup`. Each item under the old root is opened first. Only those
    /// that can't be opened and have a file under the new root get a new path, so an item whose
    /// old file still works is never changed. A file that is not the old one, because its size or
    /// modification time differ, is read for its tags. The items keep their places and play
    /// counts. If another item has the new path, the two become one with the places of both, and
    /// the play counts added up. An item whose new file doesn't say its length has none, unless an
    /// item has it for that same file.
    ///
    /// A path on the network (`\\server\share`), a file that is not audio and one that can't
    /// be opened are refused with the reason. It reads the disk, so call it off the async
    /// runtime.
    pub fn locate(&self, song_id: &str, new_path: &str) -> Result<Located, LocateError> {
        if is_network_path(new_path) {
            return Err(LocateError::NetworkPath);
        }
        if !is_supported(Path::new(new_path)) {
            return Err(LocateError::NotAudio);
        }
        self.shared
            .read_gate
            .read(|| open_file(new_path))
            .map_err(|err| LocateError::Unreadable(err.kind()))?;
        let item = songs::get_many(&self.reader(), &[song_id.to_owned()])?
            .pop()
            .ok_or(LocateError::UnknownItem)?;
        let (old_root, new_root) = roots(Path::new(&item.path), Path::new(new_path));
        let candidates = songs::library_under(&self.reader(), as_str(old_root))?;
        let mut moves = Vec::new();
        for candidate in candidates {
            if self.opens(&candidate.path) {
                continue;
            }
            let rest = Path::new(&candidate.path)
                .strip_prefix(old_root)
                .expect("the items found are under the old root");
            let new_file = if rest.as_os_str().is_empty() {
                new_root.to_owned()
            } else {
                new_root.join(rest)
            };
            let Ok(new_file) = new_file.into_os_string().into_string() else {
                continue;
            };
            let Ok((size, mtime)) = self.shared.read_gate.read(|| open_file(&new_file)) else {
                continue;
            };
            let file = if (size, mtime) == (candidate.file_size, candidate.file_mtime) {
                Song {
                    id: streamline_db::song_id(&new_file, size, mtime),
                    path: new_file,
                    missing: false,
                    ..candidate.clone()
                }
            } else {
                let read_gate = &self.shared.read_gate;
                let added_at = candidate.added_at;
                // Not to its end, which a file that doesn't say its length would take: nothing can
                // stop this.
                read_song(&new_file, size, mtime, added_at, read_gate, || true)
            };
            let file = self.with_known_length(file, &candidate)?;
            moves.push((candidate.id, file));
        }
        let mut fixed = 0;
        while !moves.is_empty() {
            let group: Vec<_> = moves.drain(..moves.len().min(LOCATE_BATCH)).collect();
            fixed += self.change(move |conn| {
                let mut fixed = 0;
                let mut new_ids = Vec::with_capacity(group.len());
                for (old_id, file) in group {
                    if songs::set_file(conn, &old_id, &file)? != FileSet::UnknownSong {
                        fixed += 1;
                        new_ids.push(file.id);
                    }
                }
                let lists = folder_entries::folders_holding(conn, &new_ids)?;
                Ok(Changed::lists(fixed, lists))
            })?;
        }
        Ok(Located { fixed })
    }

    /// `file` with its length, when that is known: from the item that has its path and is for this
    /// same file, from `file` itself, or from `old` when only the tags or the modification time of
    /// that changed.
    fn with_known_length(&self, file: Song, old: &Song) -> Result<Song, Error> {
        let at_its_path = songs::get_by_path(&self.reader(), &file.path)?
            .filter(|song| (song.file_size, song.file_mtime) == (file.file_size, file.file_mtime));
        let old = Some(old).filter(|old| old.file_size == file.file_size);
        let known = [at_its_path.as_ref(), Some(&file), old]
            .into_iter()
            .flatten()
            .find(|song| song.duration_sec.is_some())
            .unwrap_or(&file);
        Ok(Song {
            duration_sec: known.duration_sec,
            bitrate_kbps: known.bitrate_kbps.or(file.bitrate_kbps),
            sample_rate: known.sample_rate.or(file.sample_rate),
            channels: known.channels.or(file.channels),
            ..file.clone()
        })
    }

    fn opens(&self, path: &str) -> bool {
        self.shared.read_gate.read(|| open_file(path)).is_ok()
    }

    /// Deletes the files of the items: to the system's trash, or for good. An item whose file is
    /// deleted leaves the library, and keeps its row, so it comes back with its play count when
    /// its file is added again. An item whose file stays is still in the library, with its
    /// reason in the report. Only items of the library are looked at, so a stale id never
    /// deletes the file of an item the user can't see.
    ///
    /// `in_decks` holds the ids of the items that are in a deck or loading into one, which the
    /// library can't know: they are refused. It does not check that a deck still has the item
    /// when the file goes, so a deck that starts to load it just now fails to load.
    ///
    /// `by_module` says that a module asked for it, so the Undo of the user goes when it is for one of
    /// the items.
    ///
    /// It reads and deletes on the caller's thread: call it off the async runtime. Once a file is
    /// deleted this always returns the report. A full writer queue is waited for, about 3 seconds,
    /// and if it stays full or the write fails, the report says `removal_failed`.
    pub fn delete_from_device(
        &self,
        song_ids: &[String],
        mode: DeleteMode,
        in_decks: &[String],
        by_module: bool,
    ) -> Result<DeleteReport, Error> {
        self.delete_with(song_ids, mode, in_decks, by_module, &move_to_trash)
    }

    fn delete_with(
        &self,
        song_ids: &[String],
        mode: DeleteMode,
        in_decks: &[String],
        by_module: bool,
        trash: &dyn Fn(&Path) -> Result<(), DeleteFailure>,
    ) -> Result<DeleteReport, Error> {
        let mut once = HashSet::new();
        let song_ids: Vec<String> = song_ids
            .iter()
            .filter(|song_id| once.insert(*song_id))
            .cloned()
            .collect();
        let items = songs::get_many(&self.reader(), &song_ids)?;
        let mut report = DeleteReport::default();
        for item in items {
            let outcome = if in_decks.contains(&item.id) {
                Err(DeleteFailure::InDeck)
            } else {
                delete_file(&item.path, mode, trash)
            };
            match outcome {
                Ok(()) => report.deleted.push(item.id),
                Err(failure) => report.failed.push((item.id, failure)),
            }
        }
        if !report.deleted.is_empty()
            && let Err(err) = self.remove_deleted(&report.deleted, by_module)
        {
            tracing::warn!(%err, "deleted files were not taken out of the library");
            report.removal_failed = true;
        }
        Ok(report)
    }

    /// Takes the items out of the library. Waits while the writer queue is full, so a file that
    /// is gone doesn't keep its item.
    fn remove_deleted(&self, song_ids: &[String], by_module: bool) -> Result<(), Error> {
        until_written(|| {
            if by_module {
                self.remove_from_library_for_module(song_ids)
            } else {
                self.remove_from_library(song_ids)
            }
        })
    }
}

/// Tries a change again while the writer queue is full, for about 3 seconds.
pub(crate) fn until_written(change: impl Fn() -> Result<(), Error>) -> Result<(), Error> {
    let mut pause = FIRST_RETRY;
    for _ in 1..WRITE_ATTEMPTS {
        match change() {
            Err(Error::WriterFull) => {
                thread::sleep(pause);
                pause = (pause * 2).min(LAST_RETRY);
            }
            result => return result,
        }
    }
    change()
}

fn as_str(path: &Path) -> &str {
    path.to_str()
        .expect("a part of a path that was a string is a string")
}

/// The old and the new root of a file that moved: the paths without the names they share at the
/// end, compared by whole names. A path that only changed its file name has both paths whole.
fn roots<'a>(old: &'a Path, new: &'a Path) -> (&'a Path, &'a Path) {
    let shared = old
        .components()
        .rev()
        .zip(new.components().rev())
        .take_while(|(old_part, new_part)| {
            old_part == new_part && matches!(old_part, Component::Normal(_))
        })
        .count();
    let strip = |path: &'a Path| path.ancestors().nth(shared).unwrap_or(Path::new(""));
    (strip(old), strip(new))
}

/// A Windows network path: `\\server\share`, also as `\\?\UNC\server\share`. A path with `\\?\` or
/// `\\.\` and a drive is local. On Windows a `/` counts as a `\`.
fn is_network_path(path: &str) -> bool {
    let path = if cfg!(windows) {
        path.replace('/', "\\")
    } else {
        path.to_owned()
    };
    let Some(rest) = path.strip_prefix("\\\\") else {
        return false;
    };
    match rest
        .strip_prefix("?\\")
        .or_else(|| rest.strip_prefix(".\\"))
    {
        Some(device) => device
            .get(..4)
            .is_some_and(|start| start.eq_ignore_ascii_case("UNC\\")),
        None => true,
    }
}

fn delete_file(
    path: &str,
    mode: DeleteMode,
    trash: &dyn Fn(&Path) -> Result<(), DeleteFailure>,
) -> Result<(), DeleteFailure> {
    // Only a file goes: the trash takes a folder too, and a folder in the place of the file is
    // not the item's file. A link to a file counts as a file, and it is the link that goes.
    match fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => return Err(DeleteFailure::Gone),
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Err(DeleteFailure::Gone),
        Err(_) => return Err(DeleteFailure::Failed),
    }
    match mode {
        DeleteMode::Trash => trash(Path::new(path)),
        DeleteMode::Permanent => fs::remove_file(path).map_err(|err| match err.kind() {
            io::ErrorKind::NotFound => DeleteFailure::Gone,
            // ERROR_SHARING_VIOLATION and ERROR_LOCK_VIOLATION.
            _ if cfg!(windows) && matches!(err.raw_os_error(), Some(32 | 33)) => {
                DeleteFailure::InUse
            }
            _ => DeleteFailure::Failed,
        }),
    }
}

/// The one place that uses the system's trash.
fn move_to_trash(path: &Path) -> Result<(), DeleteFailure> {
    trash::delete(path).map_err(|err| delete_failure(&err))
}

/// What the trash crate reports, as a reason. Its Windows errors are `HRESULT`s: the shell's copy
/// engine says a drive has no recycle bin, and a file that another program has open comes back
/// as the copy engine's sharing violation or as a Win32 one. Other systems have no code that
/// means "no trash" yet, and their errors are `Failed`.
fn delete_failure(err: &trash::Error) -> DeleteFailure {
    /// `COPYENGINE_E_RECYCLE_FORCE_NUKE` and `COPYENGINE_E_RECYCLE_BIN_NOT_FOUND`.
    const NO_RECYCLE_BIN: [u32; 2] = [0x8027_0036, 0x8027_003A];
    /// `COPYENGINE_E_SHARING_VIOLATION_SRC`, and `ERROR_SHARING_VIOLATION` and
    /// `ERROR_LOCK_VIOLATION` as `HRESULT`s.
    const OPEN_ELSEWHERE: [u32; 3] = [0x8027_0027, 0x8007_0020, 0x8007_0021];

    match err {
        trash::Error::Os { code, .. } if NO_RECYCLE_BIN.contains(&(*code as u32)) => {
            DeleteFailure::NoTrash
        }
        trash::Error::Os { code, .. } if OPEN_ELSEWHERE.contains(&(*code as u32)) => {
            DeleteFailure::InUse
        }
        _ => DeleteFailure::Failed,
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex, mpsc};
    use std::thread;
    use std::time::{Duration, Instant, UNIX_EPOCH};

    use lofty::config::WriteOptions;
    use lofty::tag::{Accessor, Tag, TagExt, TagType};
    use serde_json::{Value, json};
    use streamline_core::pool::{Lane, QueueFull};
    use streamline_core::store::StoreMessage;
    use streamline_db::folder_entries::{SortDirection, SortField};
    use streamline_db::folders::ALL_MEDIA;
    use streamline_db::settings;
    use streamline_db::song_id;

    use super::{
        Checks, DeleteFailure, DeleteMode, DeleteReport, LocateError, Located, Work,
        delete_failure, is_network_path, open_file,
    };
    use crate::SearchQuery;
    use crate::testing::{TestLibrary, block_on, wait};

    fn fixture(name: &str) -> Vec<u8> {
        fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../fixtures/audio")
                .join(name),
        )
        .unwrap()
    }

    /// The item's id for the file at `name` under the music folder.
    fn item(test: &TestLibrary, name: &str) -> String {
        test.song(&test.path(name)).unwrap().id
    }

    fn is_missing(test: &TestLibrary, name: &str) -> bool {
        test.song(&test.path(name)).unwrap().missing
    }

    fn check(test: &TestLibrary, names: &[&str]) {
        let song_ids: Vec<String> = names.iter().map(|name| item(test, name)).collect();
        test.library.check_files(&song_ids).unwrap();
        test.wait_until_checks_done();
    }

    fn revision(test: &TestLibrary) -> u64 {
        test.library_state()["revision"].as_u64().unwrap()
    }

    /// Adds the files, and returns the test.
    fn with_files(names: &[&str]) -> TestLibrary {
        let test = TestLibrary::new();
        for name in names {
            test.create(name, b"audio");
        }
        test.import_music();
        test
    }

    #[test]
    fn a_file_that_is_gone_is_a_change_of_the_lists_with_its_item() {
        let test = with_files(&["a.mp3", "b.mp3"]);
        fs::remove_file(test.path("a.mp3")).unwrap();
        let subscription = test.subscribe();

        check(&test, &["a.mp3", "b.mp3"]);

        let messages = block_on(subscription.messages());
        let changed: Vec<_> = messages
            .iter()
            .filter_map(|message| match message {
                StoreMessage::Event { event, payload, .. } => Some((event.as_str(), payload)),
                _ => None,
            })
            .collect();
        let payload = json!({"revision": revision(&test), "folderIds": [ALL_MEDIA]});
        assert_eq!(changed, [("listsChanged", &payload)]);
    }

    #[test]
    fn a_file_that_is_gone_makes_its_item_missing_and_the_item_stays_in_the_list() {
        let test = with_files(&["a.mp3", "b.mp3"]);
        fs::remove_file(test.path("a.mp3")).unwrap();

        check(&test, &["a.mp3", "b.mp3"]);

        assert!(is_missing(&test, "a.mp3"));
        assert!(!is_missing(&test, "b.mp3"));
        let page = test
            .library
            .page(&SearchQuery {
                folder_id: ALL_MEDIA.to_owned(),
                text: String::new(),
                offset: 0,
                limit: 10,
                only_marked: false,
            })
            .unwrap();
        let listed: Vec<(&str, bool)> = page
            .items
            .iter()
            .map(|item| (item.song.title.as_deref().unwrap(), item.song.missing))
            .collect();
        assert_eq!(listed, [("a", true), ("b", false)]);
    }

    #[test]
    fn a_file_that_cannot_be_opened_makes_its_item_missing() {
        let test = with_files(&["folder.mp3", "locked.mp3"]);
        fs::remove_file(test.path("folder.mp3")).unwrap();
        fs::create_dir(test.path("folder.mp3")).unwrap();
        #[cfg(unix)]
        let locked = {
            use std::os::unix::fs::PermissionsExt;
            let path = test.path("locked.mp3");
            fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
            // A superuser opens it anyway.
            fs::File::open(&path).is_err()
        };

        check(&test, &["folder.mp3", "locked.mp3"]);

        assert!(is_missing(&test, "folder.mp3"));
        #[cfg(unix)]
        assert_eq!(is_missing(&test, "locked.mp3"), locked);
    }

    #[test]
    fn a_file_that_is_back_makes_its_item_normal_again() {
        let test = with_files(&["a.mp3"]);
        let path = test.path("a.mp3");
        let moved = test.path("away.tmp");
        fs::rename(&path, &moved).unwrap();
        check(&test, &["a.mp3"]);
        assert!(is_missing(&test, "a.mp3"));

        fs::rename(&moved, &path).unwrap();
        check(&test, &["a.mp3"]);

        assert!(!is_missing(&test, "a.mp3"));
    }

    #[test]
    fn an_item_that_goes_missing_takes_the_items_in_its_folder_on_disk_along() {
        let test = with_files(&[
            "pop/a.mp3",
            "pop/b.mp3",
            "pop/c.mp3",
            "pop/live/d.mp3",
            "rock/e.mp3",
        ]);
        for name in ["a", "b", "c"] {
            fs::remove_file(test.path(&format!("pop/{name}.mp3"))).unwrap();
        }
        fs::remove_file(test.path("pop/live/d.mp3")).unwrap();
        fs::remove_file(test.path("rock/e.mp3")).unwrap();

        check(&test, &["pop/a.mp3"]);

        assert!(is_missing(&test, "pop/a.mp3"));
        assert!(is_missing(&test, "pop/b.mp3"));
        assert!(is_missing(&test, "pop/c.mp3"));
        // Another folder, also a folder inside it, is left until it is in view.
        assert!(!is_missing(&test, "pop/live/d.mp3"));
        assert!(!is_missing(&test, "rock/e.mp3"));
    }

    #[test]
    fn an_item_that_comes_back_takes_the_items_in_its_folder_on_disk_along() {
        let test = with_files(&["pop/a.mp3", "pop/b.mp3", "rock/c.mp3"]);
        let away = test.path("away");
        fs::rename(test.path("pop"), &away).unwrap();
        fs::remove_dir_all(test.path("rock")).unwrap();
        check(&test, &["pop/a.mp3", "pop/b.mp3", "rock/c.mp3"]);
        assert!(is_missing(&test, "pop/b.mp3") && is_missing(&test, "rock/c.mp3"));
        fs::rename(&away, test.path("pop")).unwrap();
        fs::create_dir(test.path("rock")).unwrap();
        fs::write(test.path("rock/c.mp3"), b"audio").unwrap();

        check(&test, &["pop/a.mp3"]);

        assert!(!is_missing(&test, "pop/a.mp3"));
        assert!(!is_missing(&test, "pop/b.mp3"));
        assert!(is_missing(&test, "rock/c.mp3"));
    }

    #[test]
    fn an_item_that_stays_as_it_is_leaves_the_others_in_its_folder_unchecked() {
        let test = with_files(&["a.mp3", "b.mp3"]);
        fs::remove_file(test.path("b.mp3")).unwrap();

        check(&test, &["a.mp3"]);

        assert!(!is_missing(&test, "b.mp3"));
    }

    #[test]
    fn a_changed_file_gets_new_tags_and_keeps_its_places_and_play_count() {
        let test = with_files(&["a.mp3", "b.mp3"]);
        let folder = test.library.create_folder(None, "Pop").unwrap();
        let before = test.song(&test.path("a.mp3")).unwrap();
        test.library
            .add_entries(&folder, 0, std::slice::from_ref(&before.id))
            .unwrap();
        test.write(|conn| {
            conn.execute("UPDATE songs SET play_count = 5", [])?;
            Ok(())
        });
        let all_media = test.entry_ids_of(ALL_MEDIA);
        let in_folder = test.entry_ids_of(&folder);
        let path = test.path("a.mp3");
        fs::write(&path, fixture("mp3-cbr.mp3")).unwrap();
        let mut tag = Tag::new(TagType::Id3v2);
        tag.set_title("New Title".to_owned());
        tag.set_artist("New Artist".to_owned());
        tag.save_to_path(&path, WriteOptions::default()).unwrap();

        check(&test, &["a.mp3"]);

        let after = test.song(&path).unwrap();
        assert_eq!(after.title.as_deref(), Some("New Title"));
        assert_eq!(after.artist.as_deref(), Some("New Artist"));
        assert_eq!(after.codec.as_deref(), Some("MP3"));
        assert_ne!(after.id, before.id);
        assert_eq!(after.id, song_id(&path, after.file_size, after.file_mtime));
        assert_eq!(after.play_count, 5);
        assert!(!after.missing);
        assert_eq!(test.entry_ids_of(ALL_MEDIA), all_media);
        assert_eq!(test.entry_ids_of(&folder), in_folder);
        assert_eq!(test.paths_of(&folder), [path]);
    }

    #[test]
    fn a_file_that_changed_while_missing_is_back_with_new_tags() {
        let test = with_files(&["a.mp3"]);
        let path = test.path("a.mp3");
        fs::remove_file(&path).unwrap();
        check(&test, &["a.mp3"]);
        assert!(is_missing(&test, "a.mp3"));

        fs::write(&path, b"other audio").unwrap();
        check(&test, &["a.mp3"]);

        let song = test.song(&path).unwrap();
        assert!(!song.missing);
        assert_eq!(song.file_size, 11);
    }

    #[test]
    fn a_check_keeps_the_undo_of_a_sort_of_the_list_it_found_something_in() {
        let test = with_files(&["a.mp3", "b.mp3", "c.mp3"]);
        let before = test.paths_of(ALL_MEDIA);
        test.library
            .sort(ALL_MEDIA, SortField::Title, SortDirection::Descending)
            .unwrap();
        let start = revision(&test);

        fs::remove_file(test.path("b.mp3")).unwrap();
        check(&test, &["b.mp3"]);
        fs::write(test.path("b.mp3"), b"other audio").unwrap();
        check(&test, &["b.mp3"]);

        assert_eq!(revision(&test), start + 2);
        assert_eq!(test.library_state()["undoSortFolderId"], json!(ALL_MEDIA));
        test.library.undo_sort(ALL_MEDIA).unwrap();
        assert_eq!(test.paths_of(ALL_MEDIA), before);
    }

    #[test]
    fn a_changed_file_checks_the_items_in_its_folder_too() {
        let test = with_files(&["a.mp3", "b.mp3"]);
        fs::write(test.path("a.mp3"), b"other audio").unwrap();
        fs::remove_file(test.path("b.mp3")).unwrap();

        check(&test, &["a.mp3"]);

        assert!(is_missing(&test, "b.mp3"));
    }

    #[test]
    fn only_a_check_that_found_something_counts_in_the_revision() {
        let test = with_files(&["a.mp3", "b.mp3"]);
        let start = revision(&test);

        check(&test, &["a.mp3", "b.mp3"]);
        assert_eq!(revision(&test), start);

        fs::remove_file(test.path("a.mp3")).unwrap();
        check(&test, &["a.mp3"]);
        assert_eq!(revision(&test), start + 1);

        check(&test, &["a.mp3"]);
        assert_eq!(revision(&test), start + 1);
    }

    #[test]
    fn ids_that_are_not_items_of_the_library_are_skipped() {
        let test = with_files(&["a.mp3", "b.mp3"]);
        let removed = item(&test, "b.mp3");
        test.library
            .remove_from_library(std::slice::from_ref(&removed))
            .unwrap();
        fs::remove_file(test.path("b.mp3")).unwrap();

        test.library
            .check_files(&["unknown".to_owned(), removed])
            .unwrap();
        test.wait_until_checks_done();

        assert!(!is_missing(&test, "b.mp3"));
    }

    #[test]
    fn check_all_checks_every_item_of_the_library_in_pages() {
        let names: Vec<String> = (0..450).map(|number| format!("{number:03}.mp3")).collect();
        let test = TestLibrary::new();
        for name in &names {
            test.create(name, b"audio");
        }
        test.import_music();
        for number in [0, 199, 200, 201, 399, 400, 449] {
            fs::remove_file(test.path(&names[number])).unwrap();
        }
        let removed = item(&test, "300.mp3");
        test.library.remove_from_library(&[removed]).unwrap();
        fs::remove_file(test.path("300.mp3")).unwrap();

        test.library.check_all_files().unwrap();
        test.wait_until_checks_done();

        let missing: Vec<&str> = names
            .iter()
            .filter(|name| is_missing(&test, name))
            .map(String::as_str)
            .collect();
        assert_eq!(
            missing,
            [
                "000.mp3", "199.mp3", "200.mp3", "201.mp3", "399.mp3", "400.mp3", "449.mp3"
            ]
        );
    }

    #[test]
    fn check_all_goes_through_the_library_again_when_asked_again() {
        let test = with_files(&["a.mp3"]);
        test.library.check_all_files().unwrap();
        test.wait_until_checks_done();
        fs::remove_file(test.path("a.mp3")).unwrap();

        test.library.check_all_files().unwrap();
        test.wait_until_checks_done();

        assert!(is_missing(&test, "a.mp3"));
    }

    /// 450 items, which are three pages of "Check all".
    fn three_pages() -> (TestLibrary, Vec<String>) {
        let names: Vec<String> = (0..450).map(|number| format!("{number:03}.mp3")).collect();
        let test = TestLibrary::new();
        for name in &names {
            test.create(name, b"audio");
        }
        test.import_music();
        (test, names)
    }

    /// `fileCheckDone` and `fileCheckTotal` of the state.
    fn progress(test: &TestLibrary) -> (Option<u64>, Option<u64>) {
        let state = test.library_state();
        (
            state["fileCheckDone"].as_u64(),
            state["fileCheckTotal"].as_u64(),
        )
    }

    #[test]
    fn check_all_says_how_far_it_is_until_it_is_done() {
        let (test, _names) = three_pages();
        test.library.publish().unwrap();
        assert_eq!(progress(&test), (None, None));
        let subscription = test.subscribe();
        let deck = test.read_gate.deck_busy();

        test.library.check_all_files().unwrap();

        assert_eq!(progress(&test), (Some(0), Some(450)));
        drop(deck);
        test.wait_until_checks_done();
        assert_eq!(progress(&test), (None, None));
        let told: Vec<Option<u64>> = block_on(subscription.messages())
            .iter()
            .filter_map(|message| match message {
                StoreMessage::Patch { changes, .. } => changes.get("fileCheckDone"),
                _ => None,
            })
            .map(Value::as_u64)
            .collect();
        assert_eq!(told, [Some(0), Some(200), Some(400), None]);
    }

    #[test]
    fn a_full_background_queue_leaves_no_check_in_the_state() {
        let test = with_files(&["a.mp3"]);
        test.library.publish().unwrap();
        let _places: Vec<_> = (0..Lane::Bulk.queue_limit())
            .map(|_| test.pool.reserve(Lane::Bulk).unwrap())
            .collect();

        assert_eq!(test.library.check_all_files(), Err(QueueFull));

        assert_eq!(progress(&test), (None, None));
    }

    #[test]
    fn check_all_tells_the_lists_what_it_found_within_a_pause_at_once() {
        let (test, names) = three_pages();
        for number in [0, 200, 449] {
            fs::remove_file(test.path(&names[number])).unwrap();
        }
        // As after a check that told the lists just now.
        test.library.shared.checks().next_tell = Some(Instant::now() + Duration::from_secs(60));
        let before = revision(&test);

        test.library.check_all_files().unwrap();
        test.wait_until_checks_done();

        // What the three pages found is one change.
        assert_eq!(revision(&test), before + 1);
        assert!(
            [0, 200, 449]
                .iter()
                .all(|&number| is_missing(&test, &names[number]))
        );
    }

    #[test]
    fn check_all_lets_a_job_that_waits_run_between_its_pages() {
        let (test, _names) = three_pages();
        let (release, released) = mpsc::channel::<()>();
        let released = Arc::new(Mutex::new(released));
        let (started_sender, started) = mpsc::channel();
        for _ in 1..test.pool.thread_count(Lane::Bulk) {
            let released = Arc::clone(&released);
            let started_sender = started_sender.clone();
            let _occupy = test
                .pool
                .submit(Lane::Bulk, "occupy", move |_| {
                    started_sender.send(()).unwrap();
                    let _ = released.lock().unwrap().recv();
                })
                .unwrap();
        }
        for _ in 1..test.pool.thread_count(Lane::Bulk) {
            started.recv_timeout(Duration::from_secs(10)).unwrap();
        }
        let deck = test.read_gate.deck_busy();
        test.library.check_all_files().unwrap();
        let shared = Arc::clone(&test.library.shared);
        let (seen_sender, seen) = mpsc::channel();
        let _add = test
            .pool
            .submit(Lane::Bulk, "an add", move |_| {
                let checks = shared.checks();
                seen_sender.send((checks.all, checks.runner)).unwrap();
            })
            .unwrap();

        drop(deck);

        // It runs while "Check all" has pages left, and what is asked for meanwhile would get a
        // job of its own.
        assert_eq!(
            seen.recv_timeout(Duration::from_secs(10)).unwrap(),
            (true, false)
        );
        test.wait_until_checks_done();
        drop(release);
    }

    fn check_all(test: &TestLibrary) {
        test.library.check_all_files().unwrap();
        test.wait_until_checks_done();
    }

    fn wait_until(mut condition: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !condition() {
            assert!(Instant::now() < deadline, "it did not happen");
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Has every check call `before` with the path before it looks at the file.
    fn before_each_check(test: &TestLibrary, before: impl Fn(&str) + Send + Sync + 'static) {
        test.library.shared.checks().reading.open = Arc::new(move |path| {
            before(path);
            open_file(path)
        });
    }

    /// Has every look at a file under `folder` hang until the returned sender is dropped, as on a
    /// drive that is away, and counts those that did.
    fn hang(test: &TestLibrary, folder: &str) -> (mpsc::Sender<()>, Arc<AtomicUsize>) {
        let folder = test.path(folder);
        let (answer, answers) = mpsc::channel::<()>();
        let answers = Mutex::new(answers);
        let hangs = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&hangs);
        before_each_check(test, move |path| {
            if Path::new(path).starts_with(&folder) {
                counted.fetch_add(1, Ordering::SeqCst);
                let _ = answers.lock().unwrap().recv();
            }
        });
        test.library.shared.checks().reading.hang_limit = Duration::from_millis(100);
        (answer, hangs)
    }

    #[test]
    fn a_drive_that_hangs_is_left_behind_and_its_folders_skipped_until_it_answers() {
        // The drive comes first in the order of the paths.
        let test = with_files(&[
            "drive/a/1.mp3",
            "drive/a/2.mp3",
            "drive/b/3.mp3",
            "drive/c/4.mp3",
            "music/5.mp3",
            "music/6.mp3",
        ]);
        fs::remove_file(test.path("drive/a/2.mp3")).unwrap();
        fs::remove_file(test.path("music/5.mp3")).unwrap();
        let (answer, hangs) = hang(&test, "drive");

        check_all(&test);

        assert!(is_missing(&test, "music/5.mp3"));
        // Nobody knows whether a file on it is gone.
        assert!(!is_missing(&test, "drive/a/2.mp3"));
        // One in `drive/a`, and one in `drive/b`, which makes it the whole drive.
        assert_eq!(hangs.load(Ordering::SeqCst), 2);
        assert_eq!(progress(&test), (None, None));

        // Files in view are still checked, and asking again leaves no more reads behind.
        fs::remove_file(test.path("music/6.mp3")).unwrap();
        check(&test, &["drive/a/2.mp3", "music/6.mp3"]);
        check_all(&test);
        assert!(is_missing(&test, "music/6.mp3"));
        assert_eq!(hangs.load(Ordering::SeqCst), 2);

        drop(answer);
        wait_until(|| {
            check_all(&test);
            is_missing(&test, "drive/a/2.mp3")
        });
    }

    #[test]
    fn what_is_found_is_told_while_a_later_file_is_slow() {
        let test = with_files(&["a.mp3", "z.mp3"]);
        fs::remove_file(test.path("a.mp3")).unwrap();
        let (release, released) = mpsc::channel::<()>();
        let released = Mutex::new(released);
        before_each_check(&test, move |path| {
            if path.ends_with("z.mp3") {
                let _ = released.lock().unwrap().recv();
            }
        });
        // As after a check that told the lists just now.
        test.library.shared.checks().next_tell = Some(Instant::now() + Duration::from_millis(200));
        let before = revision(&test);

        test.library.check_all_files().unwrap();

        wait_until(|| revision(&test) == before + 1);
        assert!(is_missing(&test, "a.mp3"));
        drop(release);
        test.wait_until_checks_done();
    }

    #[test]
    fn what_is_found_is_told_before_check_all_steps_aside() {
        let (test, names) = three_pages();
        fs::remove_file(test.path(&names[0])).unwrap();
        let (release, released) = mpsc::channel::<()>();
        let released = Arc::new(Mutex::new(released));
        let (started_sender, started) = mpsc::channel();
        for _ in 1..test.pool.thread_count(Lane::Bulk) {
            let released = Arc::clone(&released);
            let started_sender = started_sender.clone();
            let _occupy = test
                .pool
                .submit(Lane::Bulk, "occupy", move |_| {
                    started_sender.send(()).unwrap();
                    let _ = released.lock().unwrap().recv();
                })
                .unwrap();
        }
        for _ in 1..test.pool.thread_count(Lane::Bulk) {
            started.recv_timeout(Duration::from_secs(10)).unwrap();
        }
        test.library.shared.checks().next_tell = Some(Instant::now() + Duration::from_secs(60));
        let before = revision(&test);
        let deck = test.read_gate.deck_busy();
        test.library.check_all_files().unwrap();
        let (end_add, add_ends) = mpsc::channel::<()>();
        let _add = test
            .pool
            .submit(Lane::Bulk, "a long add", move |_| {
                let _ = add_ends.recv_timeout(Duration::from_secs(20));
            })
            .unwrap();

        drop(deck);

        wait_until(|| revision(&test) == before + 1);
        assert!(is_missing(&test, &names[0]));
        drop(end_add);
        test.wait_until_checks_done();
        drop(release);
    }

    /// Starts "Check all" over `a.mp3`, which is gone, and `z.mp3`, which takes until the returned
    /// sender is dropped. Returns once `a.mp3` is marked, before the lists are told.
    fn check_all_up_to_a_slow_file(test: &TestLibrary) -> mpsc::Sender<()> {
        fs::remove_file(test.path("a.mp3")).unwrap();
        let (release, released) = mpsc::channel::<()>();
        let released = Mutex::new(released);
        before_each_check(test, move |path| {
            if path.ends_with("z.mp3") {
                let _ = released.lock().unwrap().recv();
            }
        });
        test.library.shared.checks().next_tell = Some(Instant::now() + Duration::from_secs(60));
        test.library.check_all_files().unwrap();
        wait_until(|| is_missing(test, "a.mp3"));
        release
    }

    /// A library that fails every commit while the returned flag is set.
    fn with_failing_commits() -> (TestLibrary, Arc<AtomicBool>) {
        let fail = Arc::new(AtomicBool::new(false));
        let failing = Arc::clone(&fail);
        let test = TestLibrary::with_writer_connection(move |conn| {
            conn.commit_hook(Some(move || failing.load(Ordering::SeqCst)))
                .unwrap();
        });
        test.create("a.mp3", b"audio");
        test.create("z.mp3", b"audio");
        test.import_music();
        (test, fail)
    }

    #[test]
    fn what_the_lists_could_not_be_told_while_the_writer_was_full_is_told_later() {
        let test = with_files(&["a.mp3", "z.mp3"]);
        let before = revision(&test);
        let release = check_all_up_to_a_slow_file(&test);
        let full = test.fill_writer_queue();

        drop(release);
        thread::sleep(Duration::from_millis(200));
        full.release();
        test.wait_until_checks_done();

        assert_eq!(revision(&test), before + 1);
    }

    #[test]
    fn what_the_lists_were_not_told_in_a_batch_that_failed_is_told_again() {
        let (test, fail) = with_failing_commits();
        let before = revision(&test);
        let release = check_all_up_to_a_slow_file(&test);
        let stall = test.stall_writer();
        fail.store(true, Ordering::SeqCst);
        // Its change of data makes the batch that it shares with the tell commit, which fails.
        let other = test
            .writer
            .write(|conn| settings::set(conn, "audio.clock", "timer"))
            .unwrap();

        drop(release);
        thread::sleep(Duration::from_millis(200));
        drop(stall);

        assert!(wait(other).is_err());
        test.wait_until_checks_done();
        assert_eq!(revision(&test), before + 1);
    }

    #[test]
    fn what_a_check_could_not_save_never_goes_over_what_is_found_later() {
        let (test, fail) = with_failing_commits();
        let away = test.path("a.away");
        fs::rename(test.path("a.mp3"), &away).unwrap();
        fail.store(true, Ordering::SeqCst);
        check_all(&test);
        assert!(!is_missing(&test, "a.mp3"));

        // The drive is back, and a check in view finds the file fine.
        fs::rename(&away, test.path("a.mp3")).unwrap();
        fail.store(false, Ordering::SeqCst);
        test.library.shared.checks().next_tell = None;
        check(&test, &["a.mp3"]);

        assert!(!is_missing(&test, "a.mp3"));
    }

    #[test]
    fn a_file_that_is_added_again_while_check_all_runs_is_not_marked_gone_after_all() {
        let (test, names) = three_pages();
        let away = test.path("first.away");
        fs::rename(test.path(&names[0]), &away).unwrap();
        let (reached_sender, reached) = mpsc::channel();
        let (release, released) = mpsc::channel::<()>();
        let released = Mutex::new(released);
        let second_page = test.path(&names[200]);
        before_each_check(&test, move |path| {
            if path == second_page {
                reached_sender.send(()).unwrap();
                let _ = released.lock().unwrap().recv();
            }
        });
        // As after a check that told the lists just now.
        test.library.shared.checks().next_tell = Some(Instant::now() + Duration::from_secs(60));
        test.library.check_all_files().unwrap();
        reached.recv_timeout(Duration::from_secs(10)).unwrap();

        fs::rename(&away, test.path(&names[0])).unwrap();
        test.import_music();
        drop(release);
        test.wait_until_checks_done();

        assert!(!is_missing(&test, &names[0]));
    }

    #[test]
    fn items_asked_for_are_checked_before_the_rest_of_check_all() {
        let test = with_files(&["a.mp3", "b.mp3"]);
        fs::remove_file(test.path("b.mp3")).unwrap();
        let deck = test.read_gate.deck_busy();
        test.library.check_files(&[item(&test, "a.mp3")]).unwrap();
        wait_until_taken(&test);
        test.library.check_all_files().unwrap();
        let asked = [item(&test, "b.mp3")];

        test.library.check_files(&asked).unwrap();

        {
            let checks = test.library.shared.checks();
            assert_eq!(checks.waiting.len(), 1);
            assert!(checks.all);
        }
        drop(deck);
        test.wait_until_checks_done();
        assert!(is_missing(&test, "b.mp3"));
    }

    #[test]
    fn checks_run_one_at_a_time_and_the_list_stays_readable_on_a_slow_disk() {
        let test = with_files(&["a.mp3", "b.mp3"]);
        fs::remove_file(test.path("a.mp3")).unwrap();
        // A deck that loads holds every read, as a slow disk does.
        let deck = test.read_gate.deck_busy();
        test.library.check_files(&[item(&test, "a.mp3")]).unwrap();
        wait_until_taken(&test);
        test.library.check_files(&[item(&test, "b.mp3")]).unwrap();

        let page = test
            .library
            .page(&SearchQuery {
                folder_id: ALL_MEDIA.to_owned(),
                text: String::new(),
                offset: 0,
                limit: 10,
                only_marked: false,
            })
            .unwrap();

        assert_eq!(page.total, 2);
        {
            let checks = test.library.shared.checks();
            assert!(checks.runner);
            // The first check waits for the disk, and the second waits behind it.
            assert_eq!(checks.waiting.len(), 1);
        }
        drop(deck);
        test.wait_until_checks_done();
        assert!(is_missing(&test, "a.mp3"));
    }

    #[test]
    fn too_many_waiting_items_refuse_the_call_and_nothing_changes() {
        let test = with_files(&["a.mp3"]);
        let deck = test.read_gate.deck_busy();
        test.library.check_files(&[item(&test, "a.mp3")]).unwrap();
        wait_until_taken(&test);
        let ids: Vec<String> = (0..super::WAITING_LIMIT)
            .map(|number| format!("id{number}"))
            .collect();
        test.library.check_files(&ids).unwrap();

        let refused = test.library.check_files(&["one more".to_owned()]);

        assert!(refused.is_err());
        assert_eq!(
            test.library.shared.checks().waiting.len(),
            super::WAITING_LIMIT
        );
        // An id that waits already is not a new one.
        test.library.check_files(&ids[..10]).unwrap();
        drop(deck);
        test.wait_until_checks_done();
    }

    #[test]
    fn an_item_asked_for_twice_waits_once() {
        let test = with_files(&["a.mp3", "b.mp3"]);
        let deck = test.read_gate.deck_busy();
        test.library.check_files(&[item(&test, "a.mp3")]).unwrap();
        wait_until_taken(&test);
        let b = item(&test, "b.mp3");

        test.library.check_files(&[b.clone(), b.clone()]).unwrap();
        test.library.check_files(&[b]).unwrap();

        assert_eq!(test.library.shared.checks().waiting.len(), 1);
        drop(deck);
        test.wait_until_checks_done();
    }

    #[test]
    fn items_asked_for_come_before_check_all() {
        let mut checks = Checks {
            waiting: ["b".to_owned()].into(),
            all: true,
            ..Checks::default()
        };

        assert!(matches!(checks.next(), Some(Work::Items(ids)) if ids == ["b"]));
        assert!(matches!(checks.next(), Some(Work::All { after: None })));
    }

    /// Waits until the runner took the waiting item and blocks on the busy deck.
    fn wait_until_taken(test: &TestLibrary) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !test.library.shared.checks().waiting.is_empty() {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn a_full_background_queue_refuses_the_call_and_nothing_waits() {
        let test = with_files(&["a.mp3"]);
        let places: Vec<_> = (0..Lane::Bulk.queue_limit())
            .map(|_| test.pool.reserve(Lane::Bulk).unwrap())
            .collect();

        let refused = test.library.check_files(&[item(&test, "a.mp3")]);
        let refused_all = test.library.check_all_files();

        drop(places);
        assert_eq!(refused, Err(QueueFull));
        assert_eq!(refused_all, Err(QueueFull));
        let checks = test.library.shared.checks();
        assert!(checks.waiting.is_empty() && !checks.all && !checks.runner);
    }

    /// Moves a file or folder to another place, and keeps its size and modification time.
    fn move_to(test: &TestLibrary, from: &str, to: &str) {
        fs::create_dir_all(Path::new(&test.path(to)).parent().unwrap()).unwrap();
        fs::rename(test.path(from), test.path(to)).unwrap();
    }

    fn locate(test: &TestLibrary, name: &str, new_name: &str) -> Located {
        test.library
            .locate(&item(test, name), &test.path(new_name))
            .unwrap()
    }

    fn path_of(test: &TestLibrary, song_id: &str) -> Option<String> {
        test.reader
            .query_row("SELECT path FROM songs WHERE id = ?1", [song_id], |row| {
                row.get(0)
            })
            .ok()
    }

    #[test]
    fn locating_gives_the_item_its_new_file_and_it_keeps_its_places_and_play_count() {
        let test = with_files(&["old/a.mp3", "old/b.mp3"]);
        let pop = test.library.create_folder(None, "Pop").unwrap();
        let a = item(&test, "old/a.mp3");
        test.library
            .add_entries(&pop, 0, std::slice::from_ref(&a))
            .unwrap();
        test.write(|conn| {
            conn.execute("UPDATE songs SET play_count = 3, title = 'Edited'", [])?;
            Ok(())
        });
        let all_media = test.entry_ids_of(ALL_MEDIA);
        let in_pop = test.entry_ids_of(&pop);
        move_to(&test, "old/a.mp3", "elsewhere/song.mp3");

        let located = locate(&test, "old/a.mp3", "elsewhere/song.mp3");

        assert_eq!(located, Located { fixed: 1 });
        let path = test.path("elsewhere/song.mp3");
        let song = test.song(&path).unwrap();
        assert_eq!(song.id, song_id(&path, song.file_size, song.file_mtime));
        assert_ne!(song.id, a);
        assert!(!song.missing);
        // The file only moved, so its tags were not read again.
        assert_eq!(
            (song.play_count, song.title.as_deref()),
            (3, Some("Edited"))
        );
        assert_eq!(test.entry_ids_of(ALL_MEDIA), all_media);
        assert_eq!(test.entry_ids_of(&pop), in_pop);
        assert_eq!(test.paths_of(&pop), [path]);
        assert!(test.song(&test.path("old/a.mp3")).is_none());
        assert_eq!(test.song_count(), 2);
    }

    #[test]
    fn locating_a_file_of_a_moved_folder_fixes_the_other_items_of_that_folder() {
        let test = with_files(&[
            "old/pop/a.mp3",
            "old/pop/b.mp3",
            "old/pop/c.mp3",
            "old/rock/x.mp3",
        ]);
        move_to(&test, "old/pop", "new/pop");

        let located = locate(&test, "old/pop/a.mp3", "new/pop/a.mp3");

        assert_eq!(located.fixed, 3);
        for name in ["a", "b", "c"] {
            let song = test.song(&test.path(&format!("new/pop/{name}.mp3")));
            assert!(song.is_some_and(|song| !song.missing), "{name}");
        }
        // Its file works where it is.
        assert!(test.song(&test.path("old/rock/x.mp3")).is_some());
    }

    #[test]
    fn locating_a_file_of_a_moved_tree_fixes_every_broken_item_that_is_in_the_new_tree() {
        let test = with_files(&[
            "Music/pop/a.mp3",
            "Music/pop/b.mp3",
            "Music/rock/c.mp3",
            "Music/rock/live/d.mp3",
            "Music/rock/lost.mp3",
        ]);
        move_to(&test, "Music", "moved/Music");
        fs::remove_file(test.path("moved/Music/rock/lost.mp3")).unwrap();

        let located = locate(&test, "Music/pop/a.mp3", "moved/Music/pop/a.mp3");

        assert_eq!(located.fixed, 4);
        for name in ["pop/a", "pop/b", "rock/c", "rock/live/d"] {
            assert!(
                test.song(&test.path(&format!("moved/Music/{name}.mp3")))
                    .is_some(),
                "{name}"
            );
        }
        // The file is nowhere in the new tree: the item keeps its old path.
        assert!(test.song(&test.path("Music/rock/lost.mp3")).is_some());
    }

    #[test]
    fn items_whose_old_file_still_works_are_never_changed() {
        let test = with_files(&["Music/pop/a.mp3", "Music/pop/b.mp3"]);
        fs::create_dir_all(test.path("copy/Music/pop")).unwrap();
        for name in ["a", "b"] {
            fs::copy(
                test.path(&format!("Music/pop/{name}.mp3")),
                test.path(&format!("copy/Music/pop/{name}.mp3")),
            )
            .unwrap();
        }
        fs::remove_file(test.path("Music/pop/a.mp3")).unwrap();

        let located = locate(&test, "Music/pop/a.mp3", "copy/Music/pop/a.mp3");

        assert_eq!(located.fixed, 1);
        assert!(test.song(&test.path("copy/Music/pop/a.mp3")).is_some());
        assert!(test.song(&test.path("Music/pop/b.mp3")).is_some());
        assert!(test.song(&test.path("copy/Music/pop/b.mp3")).is_none());
    }

    #[test]
    fn a_located_file_that_is_not_the_old_one_gets_its_tags_read() {
        let test = with_files(&["a.mp3"]);
        let old = item(&test, "a.mp3");
        fs::remove_file(test.path("a.mp3")).unwrap();
        let new = test.path("new.mp3");
        fs::write(&new, fixture("mp3-cbr.mp3")).unwrap();
        let mut tag = Tag::new(TagType::Id3v2);
        tag.set_title("Found".to_owned());
        tag.save_to_path(&new, WriteOptions::default()).unwrap();

        test.library.locate(&old, &new).unwrap();

        let song = test.song(&new).unwrap();
        assert_eq!(song.title.as_deref(), Some("Found"));
        assert_eq!(song.codec.as_deref(), Some("MP3"));
    }

    /// The length, bitrate, sample rate and channels of the song at `path`.
    fn audio_properties(
        test: &TestLibrary,
        path: &str,
    ) -> (Option<f64>, Option<u32>, Option<u32>, Option<u16>) {
        let song = test.song(path).unwrap();
        (
            song.duration_sec,
            song.bitrate_kbps,
            song.sample_rate,
            song.channels,
        )
    }

    /// The file is a raw AAC file. To find out its length takes a read of the whole file, and nothing
    /// can stop a locate.
    #[test]
    fn a_located_file_that_does_not_say_its_length_only_gets_the_one_of_the_same_file() {
        let file = fixture("silence/gap.aac");
        let test = TestLibrary::new();
        let path = test.create("a.aac", &file);
        test.import_music();
        let its_own = audio_properties(&test, &path);
        assert!((its_own.0.unwrap() - 24.03).abs() < 0.05);
        let of_the_old_file = (Some(5.0), Some(6), Some(7), Some(8));
        let unknown = (None, None, None, None);

        let cases = [
            (
                "other tags of the same size",
                file.len(),
                None,
                of_the_old_file,
            ),
            ("another size", file.len() - 1, None, unknown),
            ("in the library", file.len() - 1, Some(&file[..]), its_own),
            (
                "in the library and of the same size",
                file.len(),
                Some(&file[..]),
                its_own,
            ),
            (
                "in the library, and changed since",
                file.len() - 1,
                Some(&file[..20_000]),
                unknown,
            ),
        ];
        for ((what, old_size, in_library, expected), seconds_later) in
            cases.into_iter().flat_map(|case| [(case, 0), (case, 60)])
        {
            let test = TestLibrary::new();
            let old = test.create("old.aac", &vec![0; old_size]);
            let new = test.path("new.aac");
            let set_modified = |path: &str, seconds: u64| {
                let modified = UNIX_EPOCH + Duration::from_secs(1_700_000_000 + seconds);
                let file = fs::File::options().write(true).open(path).unwrap();
                file.set_modified(modified).unwrap();
            };
            set_modified(&old, 0);
            if let Some(in_library) = in_library {
                fs::write(&new, in_library).unwrap();
                set_modified(&new, seconds_later);
            }
            test.import_music();
            let old_id = item(&test, "old.aac");
            let id = old_id.clone();
            test.write(move |conn| {
                conn.execute(
                    "UPDATE songs SET duration_sec = 5, bitrate_kbps = 6, sample_rate = 7,
                         channels = 8
                     WHERE id = ?1",
                    [&id],
                )?;
                Ok(())
            });
            fs::remove_file(&old).unwrap();
            fs::write(&new, &file).unwrap();
            set_modified(&new, seconds_later);

            test.library.locate(&old_id, &new).unwrap();

            let found = audio_properties(&test, &new);
            assert_eq!(found, expected, "{what}, {seconds_later} s later");
        }
    }

    #[test]
    fn a_located_file_says_what_the_item_with_its_length_does_not_know() {
        let file = fixture("mp3-vbr-notoc.mp3");
        let test = TestLibrary::new();
        let old = test.create("old.mp3", &vec![0; file.len()]);
        test.import_music();
        let old_id = item(&test, "old.mp3");
        test.write(|conn| {
            conn.execute("UPDATE songs SET duration_sec = 5", [])?;
            Ok(())
        });
        fs::remove_file(&old).unwrap();
        let new = test.path("new.mp3");
        fs::write(&new, &file).unwrap();

        test.library.locate(&old_id, &new).unwrap();

        let song = test.song(&new).unwrap();
        assert_eq!(song.duration_sec, Some(5.0));
        assert!(song.sample_rate.is_some() && song.channels.is_some());
    }

    #[test]
    fn a_located_file_that_is_in_the_library_already_becomes_one_item_with_all_places() {
        let test = with_files(&["old/a.mp3", "x.mp3", "new/a.mp3", "y.mp3"]);
        let (old, new) = (item(&test, "old/a.mp3"), item(&test, "new/a.mp3"));
        let pop = test.library.create_folder(None, "Pop").unwrap();
        let rock = test.library.create_folder(None, "Rock").unwrap();
        test.library
            .add_entries(&pop, 0, std::slice::from_ref(&old))
            .unwrap();
        test.library
            .add_entries(&rock, 0, &[new.clone(), new.clone()])
            .unwrap();
        let (old_id, new_id) = (old.clone(), new.clone());
        test.write(move |conn| {
            conn.execute(
                "UPDATE songs SET play_count = 2 WHERE id = ?1",
                [old_id.as_str()],
            )?;
            conn.execute(
                "UPDATE songs SET play_count = 3 WHERE id = ?1",
                [new_id.as_str()],
            )?;
            Ok(())
        });
        fs::remove_file(test.path("old/a.mp3")).unwrap();

        let located = locate(&test, "old/a.mp3", "new/a.mp3");

        assert_eq!(located.fixed, 1);
        let path = test.path("new/a.mp3");
        let merged = test.song(&path).unwrap();
        assert_eq!(merged.play_count, 5);
        assert_eq!(test.song_count(), 3);
        // The item keeps the place the located one had in All media.
        let in_all_media = test.paths_of(ALL_MEDIA);
        assert_eq!(
            in_all_media,
            [path.clone(), test.path("x.mp3"), test.path("y.mp3")]
        );
        assert_eq!(test.paths_of(&pop), std::slice::from_ref(&path));
        assert_eq!(test.paths_of(&rock), [path.clone(), path]);
    }

    #[test]
    fn locating_is_refused_with_the_reason_and_changes_nothing() {
        let test = with_files(&["a.mp3", "b.mp3"]);
        let a = item(&test, "a.mp3");
        fs::write(test.path("notes.txt"), b"text").unwrap();
        fs::create_dir(test.path("folder.mp3")).unwrap();
        let removed = item(&test, "b.mp3");
        test.library
            .remove_from_library(std::slice::from_ref(&removed))
            .unwrap();
        let refuse = |song_id: &str, path: String| test.library.locate(song_id, &path).unwrap_err();

        assert!(matches!(
            refuse(&a, r"\\server\share\a.mp3".to_owned()),
            LocateError::NetworkPath
        ));
        assert!(matches!(
            refuse(&a, test.path("notes.txt")),
            LocateError::NotAudio
        ));
        assert!(matches!(
            refuse(&a, test.path("missing.mp3")),
            LocateError::Unreadable(io::ErrorKind::NotFound)
        ));
        assert!(matches!(
            refuse(&a, test.path("folder.mp3")),
            LocateError::Unreadable(io::ErrorKind::IsADirectory)
        ));
        assert!(matches!(
            refuse("unknown", test.path("a.mp3")),
            LocateError::UnknownItem
        ));
        assert!(matches!(
            refuse(&removed, test.path("a.mp3")),
            LocateError::UnknownItem
        ));
        assert_eq!(path_of(&test, &a), Some(test.path("a.mp3")));
    }

    #[test]
    fn locating_counts_in_the_revision_only_when_an_item_was_fixed() {
        let test = with_files(&["a.mp3", "b.mp3"]);
        let start = revision(&test);
        fs::copy(test.path("b.mp3"), test.path("copy.mp3")).unwrap();

        // The old file of "a.mp3" works, so nothing is fixed.
        let located = locate(&test, "a.mp3", "copy.mp3");
        assert_eq!(located.fixed, 0);
        assert_eq!(revision(&test), start);

        fs::remove_file(test.path("a.mp3")).unwrap();
        let located = locate(&test, "a.mp3", "copy.mp3");
        assert_eq!(located.fixed, 1);
        assert_eq!(revision(&test), start + 1);
    }

    #[test]
    fn a_big_moved_tree_is_fixed_in_groups() {
        let names: Vec<String> = (0..450)
            .map(|number| format!("Music/{number:03}.mp3"))
            .collect();
        let test = TestLibrary::new();
        for name in &names {
            test.create(name, b"audio");
        }
        test.import_music();
        move_to(&test, "Music", "moved/Music");

        let located = locate(&test, &names[0], &format!("moved/{}", names[0]));

        assert_eq!(located.fixed, 450);
        assert!(
            names
                .iter()
                .all(|name| test.song(&test.path(&format!("moved/{name}"))).is_some())
        );
    }

    #[test]
    fn the_shared_end_of_two_paths_is_stripped_by_whole_names() {
        let roots = |old: &str, new: &str| {
            let (old_root, new_root) = super::roots(Path::new(old), Path::new(new));
            (old_root.to_owned(), new_root.to_owned())
        };
        let paths = |old: &str, new: &str| (Path::new(old).to_owned(), Path::new(new).to_owned());

        assert_eq!(
            roots("/a/old/Music/pop/a.mp3", "/b/Music/pop/a.mp3"),
            paths("/a/old", "/b")
        );
        // Only the file name is shared: "xMusic" and "Music" are two names.
        assert_eq!(
            roots("/a/xMusic/a.mp3", "/b/Music/a.mp3"),
            paths("/a/xMusic", "/b/Music")
        );
        assert_eq!(
            roots("/a/old.mp3", "/b/new.mp3"),
            paths("/a/old.mp3", "/b/new.mp3")
        );
        assert_eq!(roots("/m/a.mp3", "/m/a.mp3"), paths("/", "/"));
    }

    #[test]
    fn network_paths_are_told_from_local_ones() {
        assert!(is_network_path(r"\\server\share\a.mp3"));
        assert!(is_network_path(r"\\?\UNC\server\share\a.mp3"));
        assert!(is_network_path(r"\\.\unc\server\share\a.mp3"));
        assert!(!is_network_path(r"\\?\C:\Music\a.mp3"));
        assert!(!is_network_path(r"C:\Music\a.mp3"));
        assert!(!is_network_path("/home/me/a.mp3"));
        assert_eq!(is_network_path("//server/share/a.mp3"), cfg!(windows));
    }

    /// A trash that moves files into a folder, as the system's does.
    fn trash_into(trash: &Path) -> impl Fn(&Path) -> Result<(), DeleteFailure> + use<> {
        let trash = trash.to_owned();
        move |path| {
            fs::create_dir_all(&trash).unwrap();
            fs::rename(path, trash.join(path.file_name().unwrap())).unwrap();
            Ok(())
        }
    }

    fn delete(
        test: &TestLibrary,
        names: &[&str],
        mode: DeleteMode,
        in_decks: &[&str],
        trash: &dyn Fn(&Path) -> Result<(), DeleteFailure>,
    ) -> DeleteReport {
        let song_ids: Vec<String> = names.iter().map(|name| item(test, name)).collect();
        let in_decks: Vec<String> = in_decks.iter().map(|name| item(test, name)).collect();
        test.library
            .delete_with(&song_ids, mode, &in_decks, false, trash)
            .unwrap()
    }

    fn no_trash_call(path: &Path) -> Result<(), DeleteFailure> {
        panic!("the trash was used for {path:?}");
    }

    #[test]
    fn deleted_files_land_in_the_trash_and_their_items_leave_the_library_with_their_play_counts() {
        let test = with_files(&["a.mp3", "b.mp3"]);
        let pop = test.library.create_folder(None, "Pop").unwrap();
        let a = item(&test, "a.mp3");
        test.library
            .add_entries(&pop, 0, std::slice::from_ref(&a))
            .unwrap();
        test.write(|conn| {
            conn.execute("UPDATE songs SET play_count = 4", [])?;
            Ok(())
        });
        let start = revision(&test);
        let trash = test.music.join("trash");

        let report = delete(
            &test,
            &["a.mp3"],
            DeleteMode::Trash,
            &[],
            &trash_into(&trash),
        );

        assert_eq!(
            report,
            DeleteReport {
                deleted: vec![a.clone()],
                failed: vec![],
                removal_failed: false
            }
        );
        assert!(!Path::new(&test.path("a.mp3")).exists());
        assert!(trash.join("a.mp3").exists());
        assert_eq!(test.paths_of(ALL_MEDIA), [test.path("b.mp3")]);
        assert_eq!(test.paths_of(&pop), Vec::<String>::new());
        assert_eq!(test.song(&test.path("a.mp3")).unwrap().play_count, 4);
        assert_eq!(revision(&test), start + 1);
    }

    #[test]
    fn a_drive_without_a_trash_keeps_the_file_and_the_item_with_the_reason() {
        let test = with_files(&["a.mp3"]);
        let a = item(&test, "a.mp3");
        let start = revision(&test);

        let report = delete(&test, &["a.mp3"], DeleteMode::Trash, &[], &|_| {
            Err(DeleteFailure::NoTrash)
        });

        assert_eq!(report.deleted, Vec::<String>::new());
        assert_eq!(report.failed, [(a, DeleteFailure::NoTrash)]);
        assert!(Path::new(&test.path("a.mp3")).exists());
        assert_eq!(test.paths_of(ALL_MEDIA), [test.path("a.mp3")]);
        assert_eq!(revision(&test), start);
    }

    #[test]
    fn a_file_that_is_in_use_keeps_its_item_and_the_other_files_are_still_deleted() {
        let test = with_files(&["a.mp3", "b.mp3", "c.mp3"]);
        let (a, b, c) = (
            item(&test, "a.mp3"),
            item(&test, "b.mp3"),
            item(&test, "c.mp3"),
        );
        let trash = test.music.join("trash");
        let into_trash = trash_into(&trash);

        let report = delete(
            &test,
            &["a.mp3", "b.mp3", "c.mp3"],
            DeleteMode::Trash,
            &[],
            &|path| {
                if path.ends_with("b.mp3") {
                    Err(DeleteFailure::InUse)
                } else {
                    into_trash(path)
                }
            },
        );

        assert_eq!(report.deleted, [a, c]);
        assert_eq!(report.failed, [(b, DeleteFailure::InUse)]);
        assert_eq!(test.paths_of(ALL_MEDIA), [test.path("b.mp3")]);
        assert!(Path::new(&test.path("b.mp3")).exists());
    }

    #[test]
    fn a_folder_in_the_place_of_the_file_is_left_alone_in_both_modes() {
        for mode in [DeleteMode::Trash, DeleteMode::Permanent] {
            let test = with_files(&["a.mp3", "b.mp3"]);
            let a = item(&test, "a.mp3");
            fs::remove_file(test.path("a.mp3")).unwrap();
            fs::create_dir(test.path("a.mp3")).unwrap();
            fs::write(test.path("a.mp3/inside.txt"), b"text").unwrap();
            let trash = test.music.join("trash");

            let report = delete(&test, &["a.mp3"], mode, &[], &trash_into(&trash));

            assert_eq!(report.deleted, Vec::<String>::new(), "{mode:?}");
            assert_eq!(report.failed, [(a, DeleteFailure::Gone)], "{mode:?}");
            assert!(
                Path::new(&test.path("a.mp3/inside.txt")).exists(),
                "{mode:?}"
            );
            assert!(!trash.exists(), "{mode:?}");
            assert_eq!(
                test.paths_of(ALL_MEDIA),
                [test.path("a.mp3"), test.path("b.mp3")],
                "{mode:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_a_file_is_deleted_and_the_file_it_points_to_stays() {
        let test = with_files(&["a.mp3", "b.mp3"]);
        let a = item(&test, "a.mp3");
        fs::remove_file(test.path("a.mp3")).unwrap();
        std::os::unix::fs::symlink(test.path("b.mp3"), test.path("a.mp3")).unwrap();

        let report = delete(
            &test,
            &["a.mp3"],
            DeleteMode::Permanent,
            &[],
            &no_trash_call,
        );

        assert_eq!(report.deleted, [a]);
        assert!(fs::symlink_metadata(test.path("a.mp3")).is_err());
        assert!(Path::new(&test.path("b.mp3")).exists());
    }

    #[test]
    fn files_that_are_deleted_are_reported_when_the_writer_stays_full() {
        let test = with_files(&["a.mp3", "b.mp3"]);
        let a = item(&test, "a.mp3");
        let full = test.fill_writer_queue();

        let report = delete(
            &test,
            &["a.mp3"],
            DeleteMode::Permanent,
            &[],
            &no_trash_call,
        );

        assert_eq!(
            report,
            DeleteReport {
                deleted: vec![a.clone()],
                failed: vec![],
                removal_failed: true
            }
        );
        assert!(!Path::new(&test.path("a.mp3")).exists());
        full.release();
        // The items stay until something takes them out.
        assert_eq!(
            test.paths_of(ALL_MEDIA),
            [test.path("a.mp3"), test.path("b.mp3")]
        );
        test.library.remove_from_library(&[a]).unwrap();
        assert_eq!(test.paths_of(ALL_MEDIA), [test.path("b.mp3")]);
    }

    #[test]
    fn permanent_deletion_removes_the_files_without_using_the_trash() {
        let test = with_files(&["a.mp3", "b.mp3"]);
        let a = item(&test, "a.mp3");

        let report = delete(
            &test,
            &["a.mp3"],
            DeleteMode::Permanent,
            &[],
            &no_trash_call,
        );

        assert_eq!(report.deleted, [a]);
        assert!(!Path::new(&test.path("a.mp3")).exists());
        assert_eq!(test.paths_of(ALL_MEDIA), [test.path("b.mp3")]);
    }

    #[test]
    fn an_item_in_a_deck_is_refused_in_both_modes_and_its_file_stays() {
        let test = with_files(&["a.mp3", "b.mp3"]);
        let a = item(&test, "a.mp3");

        for mode in [DeleteMode::Trash, DeleteMode::Permanent] {
            let report = delete(&test, &["a.mp3"], mode, &["a.mp3"], &no_trash_call);

            assert_eq!(report.deleted, Vec::<String>::new());
            assert_eq!(report.failed, [(a.clone(), DeleteFailure::InDeck)]);
        }
        assert!(Path::new(&test.path("a.mp3")).exists());
        assert_eq!(test.paths_of(ALL_MEDIA).len(), 2);
    }

    #[test]
    fn an_item_whose_file_is_gone_has_nothing_to_delete_and_stays_in_the_library() {
        let test = with_files(&["a.mp3"]);
        let a = item(&test, "a.mp3");
        fs::remove_file(test.path("a.mp3")).unwrap();

        for mode in [DeleteMode::Trash, DeleteMode::Permanent] {
            let report = delete(&test, &["a.mp3"], mode, &[], &no_trash_call);

            assert_eq!(report.failed, [(a.clone(), DeleteFailure::Gone)]);
        }
        assert_eq!(test.paths_of(ALL_MEDIA), [test.path("a.mp3")]);
    }

    #[test]
    fn an_item_asked_for_twice_is_deleted_once() {
        let test = with_files(&["a.mp3"]);
        let a = item(&test, "a.mp3");

        let report = test
            .library
            .delete_with(
                &[a.clone(), a.clone()],
                DeleteMode::Permanent,
                &[],
                false,
                &no_trash_call,
            )
            .unwrap();

        assert_eq!(
            report,
            DeleteReport {
                deleted: vec![a],
                failed: vec![],
                removal_failed: false
            }
        );
    }

    #[test]
    fn ids_that_are_not_items_of_the_library_are_skipped_and_their_files_stay() {
        let test = with_files(&["a.mp3", "b.mp3"]);
        let removed = item(&test, "b.mp3");
        test.library
            .remove_from_library(std::slice::from_ref(&removed))
            .unwrap();

        let report = test
            .library
            .delete_with(
                &["unknown".to_owned(), removed],
                DeleteMode::Permanent,
                &[],
                false,
                &no_trash_call,
            )
            .unwrap();

        assert_eq!(report, DeleteReport::default());
        assert!(Path::new(&test.path("b.mp3")).exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_cannot_be_deleted_for_good_keeps_its_item() {
        use std::os::unix::fs::PermissionsExt;

        let test = with_files(&["locked/a.mp3"]);
        let a = item(&test, "locked/a.mp3");
        let folder = test.path("locked");
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).unwrap();
        let is_superuser = fs::File::create(test.path("locked/probe")).is_ok();

        let report = delete(
            &test,
            &["locked/a.mp3"],
            DeleteMode::Permanent,
            &[],
            &no_trash_call,
        );

        fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
        if !is_superuser {
            assert_eq!(report.failed, [(a, DeleteFailure::Failed)]);
            assert_eq!(test.paths_of(ALL_MEDIA), [test.path("locked/a.mp3")]);
        }
    }

    #[test]
    fn what_the_trash_reports_is_told_apart() {
        let windows = |code: u32| trash::Error::Os {
            code: code as i32,
            description: String::new(),
        };

        // COPYENGINE_E_RECYCLE_FORCE_NUKE and COPYENGINE_E_RECYCLE_BIN_NOT_FOUND.
        assert_eq!(
            delete_failure(&windows(0x8027_0036)),
            DeleteFailure::NoTrash
        );
        assert_eq!(
            delete_failure(&windows(0x8027_003A)),
            DeleteFailure::NoTrash
        );
        // COPYENGINE_E_SHARING_VIOLATION_SRC, and the sharing and lock violations of Win32.
        assert_eq!(delete_failure(&windows(0x8027_0027)), DeleteFailure::InUse);
        assert_eq!(delete_failure(&windows(0x8007_0020)), DeleteFailure::InUse);
        assert_eq!(delete_failure(&windows(0x8007_0021)), DeleteFailure::InUse);
        // Too large for the bin, or access denied: not "no trash".
        assert_eq!(delete_failure(&windows(0x8027_0037)), DeleteFailure::Failed);
        assert_eq!(delete_failure(&windows(0x8007_0005)), DeleteFailure::Failed);
        assert_eq!(
            delete_failure(&trash::Error::TargetedRoot),
            DeleteFailure::Failed
        );
    }
}
