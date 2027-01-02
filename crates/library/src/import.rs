//! Adding files and folders: a one-off import of the paths the user picked into a list, at a
//! spot. It collects their supported files in path order, reads the tags on the background pool
//! and writes batches through the DB writer. Each batch also saves how far the add has come, so
//! an add that a quit cut off goes on at the next start.
//!
//! Adds run one at a time: those of the user first, and then the oldest first. An add of a module
//! that runs makes way when the user adds something. It stops between two files, the adds of the user
//! run in its place, and then it goes on with the files that it had found.

use std::cmp::Ordering;
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, DirEntry, Metadata};
use std::io;
use std::iter;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{self, AtomicBool};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};
use streamline_core::pool::{CancelToken, Lane, QueueFull, QueuePlace};
use streamline_db::folders::{self, ALL_MEDIA, Folder, NameSortKey};
use streamline_db::pending_imports::{
    self, FolderChoice, ImportedFolder, PendingImport, PickedPath,
};
use streamline_db::songs::{self, Song};
use streamline_db::{Connection, Error, folder_entries, merged_adds, song_id};
use streamline_media::read_metadata;
use tokio::sync::oneshot;
use uuid::Uuid;

use crate::files::{open_file, until_written};
use crate::folders::{FolderLine, free_name, trimmed_name};
use crate::{
    Changed, LIBRARY_INSTANCE, LIBRARY_INTERFACE, Library, ReadGate, Shared, UndoChange, millis,
    next_commit, now_millis,
};

/// The extensions the decoders play.
const SUPPORTED_EXTENSIONS: [&str; 7] = ["mp3", "aac", "m4a", "flac", "ogg", "opus", "wav"];

/// Files per write. One write is one transaction.
const BATCH_SIZE: usize = 200;

/// Writes of one add that wait in the writer queue. The add reads on once one is committed.
const BATCHES_IN_FLIGHT: usize = 2;

/// How often an add publishes the folder tree at most. It is published whole, so with every batch
/// what goes to the window grows with the square of the number of folders.
const TREE_PAUSE: Duration = Duration::from_secs(1);

pub(crate) const FIRST_RETRY: Duration = Duration::from_millis(10);
pub(crate) const LAST_RETRY: Duration = Duration::from_secs(1);

/// The pool key of the job that runs the adds.
const RUNNER_KEY: &str = "library-imports";

/// The most adds that run or wait. A new add past it is refused with [`QueueFull`].
const QUEUED_IMPORTS_LIMIT: usize = 256;

type Committed = oneshot::Receiver<Result<(), Error>>;

/// An add by the user or a module: the files and folders they picked, and where they land.
#[derive(Debug, Clone)]
pub struct ImportRequest {
    /// A module asked for it, and not the user, whose adds go first.
    pub by_module: bool,
    /// The list the items land in: All media, or a folder. Items that land in a folder also go
    /// to the bottom of All media.
    pub target_folder_id: String,
    /// The entry below the line the user dropped at, or `None` for the bottom, as the add
    /// buttons do. An entry that is no longer in the list also means the bottom.
    pub before_entry_id: Option<i64>,
    /// The checkbox "Keep the subfolders as folders".
    pub keep_subfolders: bool,
    /// Each picked folder becomes a folder, as a drop in the folder tree does, also without the
    /// checkbox: it then holds the items of its subfolders too.
    pub as_folders: bool,
    /// With `as_folders`: the line between the folders in the target that the picked folders land
    /// at, in the order given. A folder there that one of them merges into moves to the line too.
    /// Without a line the new ones go to the bottom, and that one keeps its place.
    pub folder_line: Option<FolderLine>,
    /// With a choice for each picked folder that [`Library::folder_clashes`] listed.
    pub paths: Vec<PickedPath>,
}

/// A picked folder whose name a folder in the target already has, or an earlier picked folder
/// gets, ignoring capitals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderClash {
    pub path: String,
    /// The name of the folder that is there, or of the earlier picked folder.
    pub name: String,
    /// The first free numbered name, such as `Pop (1)`.
    pub new_name: String,
    /// False when the folder that is there is All media, which is never merged into.
    pub can_merge: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    #[error(transparent)]
    Db(#[from] Error),
    #[error(transparent)]
    QueueFull(#[from] QueueFull),
    /// A picked file or folder can't be read. The message leaves the path out, so it never
    /// ends up in a log.
    #[error("a picked file or folder can't be read: {reason}")]
    Unreadable { path: String, reason: String },
}

/// The adds that run or wait, and the job that runs them.
#[derive(Default)]
pub(crate) struct Imports {
    /// In the order they run.
    queue: Vec<Progress>,
    /// Whether the job that runs the adds is queued or runs.
    runner: bool,
}

struct Progress {
    import_id: i64,
    by_module: bool,
    state: State,
    /// "Stop" sets it, for an add that has begun.
    stop: Arc<AtomicBool>,
    total: Option<usize>,
    done: usize,
    already_there: usize,
    /// The folders under the picked paths that couldn't be read, so none of their files are added.
    unreadable: Vec<String>,
    /// It was dropped after it had begun, so it may finish but not wait for the next start.
    dropped: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Waiting,
    Adding,
    /// It has begun, and waits for the adds of the user.
    MadeWay,
    /// A picked path wasn't there. The next start tries again.
    DiskMissing,
    /// A batch couldn't be written. The next start tries again.
    Failed,
}

impl State {
    fn name(self) -> &'static str {
        match self {
            State::Waiting | State::MadeWay => "waiting",
            State::Adding => "adding",
            State::DiskMissing => "diskMissing",
            State::Failed => "failed",
        }
    }
}

impl Imports {
    pub(crate) fn is_running(&self) -> bool {
        self.runner
    }

    #[cfg(test)]
    pub(crate) fn set_running(&mut self, running: bool) {
        self.runner = running;
    }

    fn progress(&mut self, import_id: i64) -> Option<&mut Progress> {
        self.queue
            .iter_mut()
            .find(|progress| progress.import_id == import_id)
    }

    fn waits_of_the_user(&self) -> bool {
        self.queue
            .iter()
            .any(|progress| progress.state == State::Waiting && !progress.by_module)
    }

    fn json(&self) -> Value {
        self.queue
            .iter()
            .map(|progress| {
                json!({
                    "id": progress.import_id,
                    "state": progress.state.name(),
                    "total": progress.total,
                    "done": progress.done,
                    "alreadyThere": progress.already_there,
                    "unreadable": progress.unreadable,
                })
            })
            .collect()
    }
}

/// Publishes `fields` with the adds as they are now.
pub(crate) fn publish(shared: &Shared, imports: &Imports, mut fields: Map<String, Value>) {
    fields.insert("imports".to_owned(), imports.json());
    shared
        .store
        .publish(LIBRARY_INSTANCE, LIBRARY_INTERFACE, fields)
        .expect("the library fields match the library interface");
}

impl Library {
    /// The picked folders whose name a folder in the target has already, or an earlier picked
    /// folder has, for the question "Merge" or a new numbered name. Folders from the target All
    /// media land at the top of the tree, where All media itself has its name. Paths that are
    /// not folders are left out.
    pub fn folder_clashes(
        &self,
        target_folder_id: &str,
        paths: &[String],
    ) -> Result<Vec<FolderClash>, Error> {
        // Before the reader is taken, so a slow disk doesn't hold up pages and searches.
        let picked_folders: Vec<(&String, String)> = paths
            .iter()
            .filter(|path| Path::new(path).is_dir())
            .filter_map(|path| Some((path, folder_name(Path::new(path))?)))
            .collect();
        let reader = self.reader();
        let parent_id = parent_of(target_folder_id);
        let mut new_names = HashSet::new();
        let mut first_names: HashMap<String, String> = HashMap::new();
        let mut clashes = Vec::new();
        for (path, name) in picked_folders {
            new_names.insert(folders::name_key(&name));
            let earlier_name = match first_names.entry(folders::name_key(&name)) {
                Entry::Occupied(first) => Some(first.get().clone()),
                Entry::Vacant(slot) => {
                    slot.insert(name.clone());
                    None
                }
            };
            let (name_there, can_merge) = match (
                folders::find_child(&reader, parent_id, &name)?,
                earlier_name,
            ) {
                (Some(existing), _) => (existing.name, existing.id != ALL_MEDIA),
                (None, Some(earlier_name)) => (earlier_name, true),
                (None, None) => continue,
            };
            clashes.push(FolderClash {
                path: path.clone(),
                new_name: free_name(&reader, parent_id, &name, &mut new_names)?,
                can_merge,
                name: name_there,
            });
        }
        Ok(clashes)
    }

    /// Adds the picked files and folders on the background pool, and returns the id of the
    /// add. Its progress is in the store under `imports`. With the checkbox, each picked folder
    /// becomes a folder, as do its subfolders with audio; a clash (a folder in the target with
    /// its name, or an earlier pick of it) without a choice gets the first free numbered name.
    /// The choices are saved with the add, so it never asks again. With `as_folders` the folders
    /// of the picked ones are there when this returns, also when they hold no audio.
    ///
    /// A picked path that can't be read refuses the whole add with
    /// [`ImportError::Unreadable`], and merging into All media is refused with
    /// [`Error::FolderNameOfAllMedia`]. A full writer queue refuses it with
    /// [`Error::WriterFull`], and a full background queue or 256 adds that run or wait with
    /// [`QueueFull`]; then nothing is saved.
    pub fn import(&self, request: ImportRequest) -> Result<i64, ImportError> {
        let by_module = request.by_module;
        let is_folder = request
            .paths
            .iter()
            .map(|picked| {
                readable(&picked.path).map_err(|err| ImportError::Unreadable {
                    path: picked.path.clone(),
                    reason: err.to_string(),
                })
            })
            .collect::<Result<Vec<bool>, _>>()?;
        if self.shared.imports().queue.len() >= QUEUED_IMPORTS_LIMIT {
            return Err(QueueFull.into());
        }
        let place = self.pool.reserve(Lane::Bulk)?;
        let import_id = self.change(move |conn| {
            let ImportRequest {
                by_module,
                target_folder_id,
                before_entry_id,
                keep_subfolders,
                as_folders,
                folder_line,
                paths,
            } = request;
            folders::get(conn, &target_folder_id)?.ok_or(Error::FolderNotFound)?;
            let parent_id = parent_of(&target_folder_id);
            let mut taken_names = HashSet::new();
            let mut saved = Vec::with_capacity(paths.len());
            for (picked, &is_folder) in paths.into_iter().zip(&is_folder) {
                let choice = if (keep_subfolders || as_folders) && is_folder {
                    saved_choice(conn, parent_id, &picked, &mut taken_names)?
                } else {
                    None
                };
                saved.push(PickedPath {
                    path: picked.path,
                    choice,
                });
            }
            merge_into_earlier_picks(&mut saved);
            let before_entry_id = match before_entry_id {
                Some(entry_id) if is_entry_of(conn, &target_folder_id, entry_id)? => Some(entry_id),
                _ => None,
            };
            let import_id = pending_imports::create(
                conn,
                &target_folder_id,
                keep_subfolders,
                before_entry_id,
                &saved,
            )?;
            if by_module {
                pending_imports::mark_by_module(conn, import_id)?;
            }
            if !as_folders {
                return Ok(Changed::lists(import_id, Vec::new()));
            }
            let mut folder_ids = Vec::new();
            for (picked, _) in saved
                .iter()
                .zip(&is_folder)
                .filter(|(_, is_folder)| **is_folder)
            {
                folder_ids.extend(make_picked_folder(conn, import_id, parent_id, picked)?);
            }
            if let Some(line) = folder_line {
                let mut before_folder_id = line.before_folder_id;
                for folder_id in folder_ids.into_iter().rev() {
                    folders::place(conn, &folder_id, parent_id, before_folder_id.as_deref())?;
                    before_folder_id = Some(folder_id);
                }
            }
            Changed::tree(conn, import_id, Vec::new())
        })?;
        self.enqueue([(import_id, by_module)], place);
        Ok(import_id)
    }

    /// Goes on with the adds that a quit cut off. Call it once after the start. They run after
    /// the adds made before them.
    pub fn continue_imports(&self) -> Result<(), ImportError> {
        let place = self.pool.reserve(Lane::Bulk)?;
        let imports: Vec<(i64, bool)> = pending_imports::list(&self.reader())?
            .into_iter()
            .map(|import| (import.id, import.by_module))
            .collect();
        self.enqueue(imports, place);
        Ok(())
    }

    /// "Stop": forgets the add, also one that waits for its disk. What it already added stays.
    /// One that has begun writes nothing after this. A full writer queue refuses it with
    /// [`Error::WriterFull`], and the add goes on.
    pub fn stop_import(&self, import_id: i64) -> Result<(), Error> {
        forget(&self.shared, import_id)?;
        let mut imports = self.shared.imports();
        if let Some(progress) = imports.progress(import_id) {
            progress.stop.store(true, atomic::Ordering::Release);
        }
        imports
            .queue
            .retain(|progress| progress.import_id != import_id);
        publish(&self.shared, &imports, Map::new());
        Ok(())
    }

    /// Forgets the add when it waits, also for its disk or the next start, so it never begins. One
    /// that has begun goes on, also when it made way for the user, and is forgotten if it would have
    /// to wait for the next start after that. Only a quit that cuts it off leaves it for the next
    /// start. Waits while the writer queue is full, about 3 seconds. If it stays full the add comes
    /// back at the next start.
    pub fn drop_waiting_import(&self, import_id: i64) -> Result<(), Error> {
        {
            let mut imports = self.shared.imports();
            let Some(progress) = imports.progress(import_id) else {
                return Ok(());
            };
            if matches!(progress.state, State::Adding | State::MadeWay) {
                progress.dropped = true;
                return Ok(());
            }
            // Before the write, so the job that runs the adds doesn't get to it in the meantime.
            imports
                .queue
                .retain(|progress| progress.import_id != import_id);
            publish(&self.shared, &imports, Map::new());
        }
        until_written(|| self.stop_import(import_id))
    }

    /// Whether the add runs or waits, also for its disk or the next start.
    pub fn has_import(&self, import_id: i64) -> bool {
        self.shared.imports().progress(import_id).is_some()
    }

    /// Puts the adds in the queue as waiting, each as its id and whether it is by a module, and
    /// starts the job that runs them on `place` unless it runs already.
    fn enqueue(&self, adds: impl IntoIterator<Item = (i64, bool)>, place: QueuePlace<'_>) {
        let mut imports = self.shared.imports();
        for (import_id, by_module) in adds {
            if imports.progress(import_id).is_none() {
                let index = imports.queue.partition_point(|progress| {
                    (progress.by_module, progress.import_id) < (by_module, import_id)
                });
                imports.queue.insert(
                    index,
                    Progress {
                        import_id,
                        by_module,
                        state: State::Waiting,
                        stop: Arc::default(),
                        total: None,
                        done: 0,
                        already_there: 0,
                        unreadable: Vec::new(),
                        dropped: false,
                    },
                );
            }
        }
        let waiting = imports
            .queue
            .iter()
            .any(|progress| progress.state == State::Waiting);
        if waiting && !imports.runner {
            imports.runner = true;
            let shared = Arc::clone(&self.shared);
            place.submit(RUNNER_KEY, move |cancel| run_imports(&shared, cancel));
        }
        publish(&self.shared, &imports, Map::new());
    }
}

/// Where folders made for the target go: into it, or at the top of the tree for All media.
fn parent_of(target_folder_id: &str) -> Option<&str> {
    (target_folder_id != ALL_MEDIA).then_some(target_folder_id)
}

/// The name a folder on disk gets as a folder: its own, without spaces at its ends. `None` when
/// nothing is left.
fn folder_name(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?.trim();
    (!name.is_empty()).then(|| name.to_owned())
}

/// The choice saved for a picked folder: the one given, or for a clash without one the first
/// free numbered name. A clash is a folder in the parent with its name, or an earlier pick that
/// takes it, as `taken_names` lists. Merging into All media is refused.
fn saved_choice(
    conn: &Connection,
    parent_id: Option<&str>,
    picked: &PickedPath,
    taken_names: &mut HashSet<String>,
) -> Result<Option<FolderChoice>, Error> {
    let Some(name) = folder_name(Path::new(&picked.path)) else {
        return Ok(None);
    };
    let existing = folders::find_child(conn, parent_id, &name)?;
    let taken = taken_names.contains(&folders::name_key(&name));
    let choice = match &picked.choice {
        Some(FolderChoice::Merge)
            if existing
                .as_ref()
                .is_some_and(|folder| folder.id == ALL_MEDIA) =>
        {
            return Err(Error::FolderNameOfAllMedia);
        }
        Some(FolderChoice::Merge) => Some(FolderChoice::Merge),
        Some(FolderChoice::Name(chosen)) => Some(FolderChoice::Name(trimmed_name(chosen)?)),
        None if existing.is_some() || taken => Some(FolderChoice::Name(free_name(
            conn,
            parent_id,
            &name,
            taken_names,
        )?)),
        None => None,
    };
    let takes = match &choice {
        Some(FolderChoice::Name(chosen)) => chosen,
        _ => &name,
    };
    taken_names.insert(folders::name_key(takes));
    Ok(choice)
}

/// A pick without a choice merges when a later pick of its name merges into it, so the two end
/// up in one folder whichever of them gets its folder first.
fn merge_into_earlier_picks(saved: &mut [PickedPath]) {
    let merged: HashSet<String> = saved
        .iter()
        .filter(|picked| picked.choice == Some(FolderChoice::Merge))
        .filter_map(|picked| folder_name(Path::new(&picked.path)))
        .map(|name| folders::name_key(&name))
        .collect();
    for picked in saved.iter_mut().filter(|picked| picked.choice.is_none()) {
        let name = folder_name(Path::new(&picked.path)).map(|name| folders::name_key(&name));
        if name.is_some_and(|name| merged.contains(&name)) {
            picked.choice = Some(FolderChoice::Merge);
        }
    }
}

/// Whether the picked path is a folder. A path that can't be read fails with the reason.
fn readable(path: &str) -> io::Result<bool> {
    let metadata = fs::metadata(path)?;
    if metadata.is_dir() {
        fs::read_dir(path)?;
    } else {
        fs::File::open(path)?;
    }
    Ok(metadata.is_dir())
}

fn is_entry_of(conn: &Connection, folder_id: &str, entry_id: i64) -> Result<bool, Error> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM folder_entries WHERE id = ?1 AND folder_id = ?2)",
        (entry_id, folder_id),
        |row| row.get(0),
    )?)
}

/// Whether the folder's list holds the song.
fn holds(conn: &Connection, folder_id: &str, song_id: &str) -> Result<bool, Error> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM folder_entries WHERE song_id = ?1 AND folder_id = ?2)",
        [song_id, folder_id],
        |row| row.get(0),
    )?)
}

/// What ends an add early: the pool shutting down, or "Stop".
struct Halt<'a> {
    cancel: &'a CancelToken,
    stop: &'a AtomicBool,
}

impl Halt<'_> {
    fn is_set(&self) -> bool {
        self.cancel.is_cancelled() || self.stop.load(atomic::Ordering::Acquire)
    }
}

/// How a run of an add ended.
enum Outcome {
    /// It added everything, or it is gone: stopped, or its target folder was deleted.
    Done,
    DiskMissing,
    Failed,
    /// The pool shuts down. The next start goes on with it.
    Interrupted,
}

/// Runs the waiting adds one at a time, in the order of the queue, until none waits.
fn run_imports(shared: &Shared, cancel: &CancelToken) {
    loop {
        let (import_id, stop) = {
            let mut imports = shared.imports();
            let Some(next) = begin_next(&mut imports, cancel) else {
                imports.runner = false;
                return;
            };
            publish(shared, &imports, Map::new());
            next
        };
        run(shared, cancel, import_id, &stop);
    }
}

/// Runs the adds of the user that wait in the place of the add of a module that runs, which goes on
/// after them.
fn make_way(shared: &Shared, cancel: &CancelToken, for_import_id: i64) {
    loop {
        let (import_id, stop) = {
            let mut imports = shared.imports();
            // They are the first in the queue.
            let next = if imports.waits_of_the_user() {
                begin_next(&mut imports, cancel)
            } else {
                None
            };
            if let Some(progress) = imports.progress(for_import_id) {
                progress.state = if next.is_some() {
                    State::MadeWay
                } else {
                    State::Adding
                };
            }
            publish(shared, &imports, Map::new());
            let Some(next) = next else { return };
            next
        };
        run(shared, cancel, import_id, &stop);
    }
}

/// The first add in the queue that waits, with its flag for "Stop". It is `adding` from now on.
fn begin_next(imports: &mut Imports, cancel: &CancelToken) -> Option<(i64, Arc<AtomicBool>)> {
    let next = imports
        .queue
        .iter_mut()
        .find(|progress| progress.state == State::Waiting)
        .filter(|_| !cancel.is_cancelled())?;
    next.state = State::Adding;
    Some((next.import_id, Arc::clone(&next.stop)))
}

/// Runs an add that has begun, until it is done or has to wait for the next start.
fn run(shared: &Shared, cancel: &CancelToken, import_id: i64, stop: &AtomicBool) {
    let halt = Halt { cancel, stop };
    let outcome = add(shared, import_id, &halt).unwrap_or_else(|err| {
        tracing::warn!(%err, "adding files stopped");
        Outcome::Failed
    });
    let mut imports = shared.imports();
    let state = match outcome {
        Outcome::Done => {
            imports
                .queue
                .retain(|progress| progress.import_id != import_id);
            None
        }
        Outcome::DiskMissing => Some(State::DiskMissing),
        Outcome::Failed => Some(State::Failed),
        Outcome::Interrupted => None,
    };
    let mut is_dropped = false;
    if let Some(state) = state
        && let Some(progress) = imports.progress(import_id)
    {
        progress.state = state;
        is_dropped = progress.dropped;
    }
    if is_dropped {
        imports
            .queue
            .retain(|progress| progress.import_id != import_id);
    }
    publish(shared, &imports, Map::new());
    drop(imports);
    if is_dropped && let Err(err) = until_written(|| forget(shared, import_id)) {
        tracing::warn!(%err, "an add that was dropped comes back at the next start");
    }
}

/// Deletes what is saved of the add.
fn forget(shared: &Shared, import_id: i64) -> Result<(), Error> {
    shared.change(move |conn| {
        pending_imports::delete(conn, import_id)?;
        Ok(Changed::lists((), Vec::new()))
    })
}

/// Adds the files of the add that are not added yet, after `done_through`.
fn add(shared: &Shared, import_id: i64, halt: &Halt<'_>) -> Result<Outcome, Error> {
    let Some(import) = pending_imports::get(&shared.reader(), import_id)? else {
        return Ok(Outcome::Done);
    };
    let mut batches = Batches::new(shared, halt, &import);
    let found = collect(&import.paths, &shared.read_gate, || batches.may_go_on());
    let (files, unreadable) = match found {
        Ok(found) => found,
        Err(err) => {
            tracing::warn!(%err, "a disk with files to add isn't there");
            return Ok(Outcome::DiskMissing);
        }
    };
    let done_through = import.done_through.as_deref().map(Path::new);
    let done = files.partition_point(|file| {
        done_through
            .is_some_and(|done_through| path_order(Path::new(&file.path), done_through).is_le())
    });
    update(shared, import_id, |progress| {
        progress.total = Some(files.len());
        progress.done = done;
        progress.unreadable = unreadable;
    });
    let queued = batches.queue_all(&files[done..]);
    // The batches in the queue commit also when a later one fails, so their progress counts.
    batches.wait_for_commits();
    queued?;
    Ok(batches.outcome())
}

fn update(shared: &Shared, import_id: i64, change: impl FnOnce(&mut Progress)) {
    let mut imports = shared.imports();
    if let Some(progress) = imports.progress(import_id) {
        change(progress);
    }
    publish(shared, &imports, Map::new());
}

struct FoundFile {
    path: String,
    size: i64,
    mtime: i64,
    /// The index of the picked path it was found under.
    root: usize,
}

/// The supported files of the picked paths, each once, in path order, and the folders under them
/// that can't be read, whose files are skipped. Fails when a picked path isn't there. A file
/// under it that can't be read is skipped.
fn collect(
    paths: &[PickedPath],
    read_gate: &ReadGate,
    mut may_go_on: impl FnMut() -> bool,
) -> io::Result<(Vec<FoundFile>, Vec<String>)> {
    let mut files = Vec::new();
    let mut unreadable = Vec::new();
    'picked: for (root, picked) in paths.iter().enumerate() {
        let mut folders = Vec::new();
        read_gate.read(|| add_picked(&picked.path, root, &mut folders, &mut files))?;
        while let Some(folder) = folders.pop() {
            if !may_go_on() {
                break 'picked;
            }
            if let Err(err) = read_gate.read(|| list(&folder, root, &mut folders, &mut files)) {
                tracing::warn!(%err, "adding files skipped a folder it can't read");
                if err.kind() != io::ErrorKind::NotFound {
                    unreadable.push(folder.to_string_lossy().into_owned());
                }
            }
        }
    }
    files.sort_by(|file, other| path_order(Path::new(&file.path), Path::new(&other.path)));
    files.dedup_by(|file, kept| file.path == kept.path);
    unreadable.sort_by(|folder, other| path_order(Path::new(folder), Path::new(other)));
    unreadable.dedup();
    Ok((files, unreadable))
}

/// The order files are added in: part by part, each part in [`NameSortKey`] order as the tree
/// lists names, so "Track 2" comes before "Track 10". Parts that only differ in capitals or
/// accent forms go by their bytes.
fn path_order(path: &Path, other: &Path) -> Ordering {
    let mut parts = path.components();
    let mut other_parts = other.components();
    loop {
        match (parts.next(), other_parts.next()) {
            (Some(part), Some(other_part)) if part == other_part => {}
            (Some(part), Some(other_part)) => {
                let key = NameSortKey::new(&part.as_os_str().to_string_lossy());
                let other_key = NameSortKey::new(&other_part.as_os_str().to_string_lossy());
                return key.cmp(&other_key).then_with(|| part.cmp(&other_part));
            }
            (part, other_part) => return part.is_some().cmp(&other_part.is_some()),
        }
    }
}

/// Adds the picked path: a folder to list, or a supported file.
fn add_picked(
    path: &str,
    root: usize,
    folders: &mut Vec<PathBuf>,
    files: &mut Vec<FoundFile>,
) -> io::Result<()> {
    let metadata = fs::metadata(path)?;
    if metadata.is_dir() {
        folders.push(PathBuf::from(path));
    } else if metadata.is_file() && is_supported(Path::new(path)) {
        files.push(found(path.to_owned(), root, &metadata)?);
    }
    Ok(())
}

/// Adds the subfolders and supported files of `folder`. Symlinks are skipped.
fn list(
    folder: &Path,
    root: usize,
    folders: &mut Vec<PathBuf>,
    files: &mut Vec<FoundFile>,
) -> io::Result<()> {
    add_entries(fs::read_dir(folder)?, root, folders, files);
    Ok(())
}

/// An entry that vanished while listing is skipped. Any other entry that can't be read is
/// skipped with a warning, and the entries after it are still listed.
fn add_entries(
    entries: impl Iterator<Item = io::Result<DirEntry>>,
    root: usize,
    folders: &mut Vec<PathBuf>,
    files: &mut Vec<FoundFile>,
) {
    for entry in entries {
        if let Err(err) = entry.and_then(|entry| add_entry(&entry, root, folders, files))
            && err.kind() != io::ErrorKind::NotFound
        {
            tracing::warn!(%err, "adding files skipped an entry it can't read");
        }
    }
}

fn add_entry(
    entry: &DirEntry,
    root: usize,
    folders: &mut Vec<PathBuf>,
    files: &mut Vec<FoundFile>,
) -> io::Result<()> {
    let file_type = entry.file_type()?;
    let path = entry.path();
    if file_type.is_dir() {
        folders.push(path);
    } else if file_type.is_file() && is_supported(&path) {
        let metadata = entry.metadata()?;
        let Ok(path) = path.into_os_string().into_string() else {
            tracing::warn!("adding files skipped a path that isn't UTF-8");
            return Ok(());
        };
        files.push(found(path, root, &metadata)?);
    }
    Ok(())
}

fn found(path: String, root: usize, metadata: &Metadata) -> io::Result<FoundFile> {
    Ok(FoundFile {
        path,
        size: metadata.len() as i64,
        mtime: millis(metadata.modified()?),
        root,
    })
}

pub(crate) fn is_supported(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            SUPPORTED_EXTENSIONS
                .iter()
                .any(|supported| extension.eq_ignore_ascii_case(supported))
        })
}

/// Size, mtime and missing of the songs at these paths, by path.
fn known_songs(
    shared: &Shared,
    files: &[FoundFile],
) -> Result<HashMap<String, (i64, i64, bool)>, Error> {
    let paths: Vec<&str> = files.iter().map(|file| file.path.as_str()).collect();
    let reader = shared.reader();
    let mut statement = reader.prepare(
        "SELECT path, file_size, file_mtime, missing FROM songs
         WHERE path IN (SELECT value FROM json_each(?1))",
    )?;
    let songs = statement
        .query_map([json!(paths).to_string()], |row| {
            Ok((row.get(0)?, (row.get(1)?, row.get(2)?, row.get(3)?)))
        })?
        .collect::<Result<_, _>>()?;
    Ok(songs)
}

/// A file of a batch, with its song as it is on disk now.
struct BatchFile {
    path: String,
    root: usize,
    song_id: String,
    /// `None` when the song stays as it is saved: the file didn't change, or it is gone.
    song: Option<Song>,
}

/// The files of `chunk` until it `has_to_stop`, with the tags read of those that are new or changed
/// since they were added. `look_again` is for files that were found too long ago to go by the size
/// and mtime they had.
fn read(
    shared: &Shared,
    chunk: &[FoundFile],
    added_at: i64,
    look_again: bool,
    has_to_stop: impl Fn() -> bool,
) -> Result<Vec<BatchFile>, Error> {
    let known = known_songs(shared, chunk)?;
    let mut files = Vec::with_capacity(chunk.len());
    for file in chunk {
        if has_to_stop() {
            break;
        }
        let known = known.get(&file.path).copied();
        let on_disk = if look_again {
            shared.read_gate.read(|| open_file(&file.path)).ok()
        } else {
            Some((file.size, file.mtime))
        };
        let (size, mtime, unchanged) = match (on_disk, known) {
            (Some((size, mtime)), _) => (size, mtime, known == Some((size, mtime, false))),
            // Also one that is missing already: there are no tags to read.
            (None, Some((size, mtime, _))) => (size, mtime, true),
            (None, None) => (file.size, file.mtime, false),
        };
        let song = (!unchanged).then(|| {
            let read_gate = &shared.read_gate;
            read_song(&file.path, size, mtime, added_at, read_gate, &has_to_stop)
        });
        // The read for its length can have been cut off, so the file is read again the next time.
        if song
            .as_ref()
            .is_some_and(|song| song.duration_sec.is_none())
            && has_to_stop()
        {
            break;
        }
        files.push(BatchFile {
            path: file.path.clone(),
            root: file.root,
            song_id: song_id(&file.path, size, mtime),
            song,
        });
    }
    Ok(files)
}

/// The song for the file as it is on disk: its tags and audio properties are read now. Once
/// `cancelled`, it can be without its duration.
pub(crate) fn read_song(
    path: &str,
    size: i64,
    mtime: i64,
    added_at: i64,
    read_gate: &Arc<ReadGate>,
    cancelled: impl Fn() -> bool,
) -> Song {
    let metadata = read_metadata(Path::new(path), read_gate, cancelled);
    Song {
        id: song_id(path, size, mtime),
        path: path.to_owned(),
        file_size: size,
        file_mtime: mtime,
        title: Some(metadata.title),
        artist: metadata.artist,
        album: metadata.album,
        duration_sec: metadata.duration_sec,
        sample_rate: metadata.sample_rate,
        channels: metadata.channels.map(u16::from),
        bitrate_kbps: metadata.bitrate_kbps,
        codec: metadata.codec.map(str::to_owned),
        added_at,
        last_played_at: None,
        play_count: 0,
        missing: false,
        peaks_key: None,
        analyzed_at: None,
        analysis_failed_key: None,
        analysis_failed_version: None,
        artwork_key: None,
    }
}

/// One write of an add.
struct Batch {
    import_id: i64,
    /// The `done_through` the add has once the batches before this one are written.
    after: Option<String>,
    files: Vec<BatchFile>,
    /// The last batch also forgets the add.
    last: bool,
}

enum Written {
    /// The add is gone: stopped, or its target folder was deleted.
    Gone,
    /// A batch before this one was not written.
    Behind,
    Added {
        lists: Vec<String>,
        made_folders: bool,
        files: usize,
        already_there: usize,
    },
}

/// Saves the batch's songs, entries, folders, spot and `done_through` in one transaction, or
/// nothing when the add is gone or a batch before it was not written. A file that its list
/// holds already stays where it is.
fn write(conn: &Connection, batch: &Batch) -> Result<Written, Error> {
    let Some(import) = pending_imports::get(conn, batch.import_id)? else {
        return Ok(Written::Gone);
    };
    if import.done_through != batch.after {
        return Ok(Written::Behind);
    }
    for song in batch.files.iter().filter_map(|file| file.song.as_ref()) {
        songs::upsert(conn, song)?;
    }
    let target = import.target_folder_id.as_str();
    let mut destinations = Destinations {
        conn,
        import: &import,
        known: HashMap::new(),
        made: false,
    };
    let mut at_spot = Vec::new();
    let mut to_all_media = Vec::new();
    let mut to_folders: Vec<(String, Vec<String>)> = Vec::new();
    let mut already_there = 0;
    for file in &batch.files {
        let in_library = holds(conn, ALL_MEDIA, &file.song_id)?;
        if !in_library {
            if target == ALL_MEDIA {
                at_spot.push(file.song_id.clone());
            } else {
                to_all_media.push(file.song_id.clone());
            }
        }
        match destinations.list_for(file)? {
            Some(Destination {
                folder_id,
                disk_path,
            }) if folder_id != ALL_MEDIA => {
                let disk_path = disk_path.as_deref();
                merged_adds::note_song(conn, import.id, disk_path, &folder_id, &file.song_id)?;
                if holds(conn, &folder_id, &file.song_id)? {
                    already_there += 1;
                } else if folder_id == target {
                    at_spot.push(file.song_id.clone());
                } else if let Some((_, song_ids)) =
                    to_folders.iter_mut().find(|(id, _)| *id == folder_id)
                {
                    song_ids.push(file.song_id.clone());
                } else {
                    to_folders.push((folder_id, vec![file.song_id.clone()]));
                }
            }
            _ if in_library => already_there += 1,
            _ => {}
        }
    }
    let mut lists = Vec::new();
    let mut last_entry_id = None;
    if !at_spot.is_empty() {
        let position = pending_imports::spot_position(conn, &import)?;
        let entry_ids = folder_entries::insert(conn, target, position, &at_spot)?;
        merged_adds::note_entries(conn, target, &entry_ids, false)?;
        last_entry_id = entry_ids.last().copied();
        lists.push(target.to_owned());
    }
    for (folder_id, song_ids) in iter::once((ALL_MEDIA.to_owned(), to_all_media)).chain(to_folders)
    {
        if !song_ids.is_empty() {
            let bottom = folder_entries::count(conn, &folder_id)?;
            let entry_ids = folder_entries::insert(conn, &folder_id, bottom, &song_ids)?;
            merged_adds::note_entries(conn, &folder_id, &entry_ids, false)?;
            lists.push(folder_id);
        }
    }
    if batch.last {
        pending_imports::delete(conn, import.id)?;
    } else if let Some(file) = batch.files.last() {
        pending_imports::save_progress(conn, import.id, &file.path, last_entry_id)?;
    }
    Ok(Written::Added {
        lists,
        made_folders: destinations.made,
        files: batch.files.len(),
        already_there,
    })
}

/// Makes the folder for a picked folder, unless the add has one for it, and returns its id. A
/// folder on disk without a name gets none, so its files go into the target.
fn make_picked_folder(
    conn: &Connection,
    import_id: i64,
    parent_id: Option<&str>,
    picked: &PickedPath,
) -> Result<Option<String>, Error> {
    let Some(name) = folder_name(Path::new(&picked.path)) else {
        return Ok(None);
    };
    if pending_imports::imported_folder(conn, import_id, &picked.path)?.is_some() {
        return Ok(None);
    }
    let (folder_id, _) = folder_for(conn, parent_id, &name, picked.choice.as_ref(), true)?;
    pending_imports::set_imported_folder(conn, import_id, &picked.path, &folder_id)?;
    Ok(Some(folder_id))
}

/// The folder that `name` becomes in `parent_id`, and whether it is new. A subfolder, or a picked
/// folder the user chose to merge, goes into the folder there with that name. Any other gets a new
/// folder, with the chosen name, or numbered when the name is taken by now.
fn folder_for(
    conn: &Connection,
    parent_id: Option<&str>,
    name: &str,
    choice: Option<&FolderChoice>,
    is_picked: bool,
) -> Result<(String, bool), Error> {
    let merge = !is_picked || choice == Some(&FolderChoice::Merge);
    let existing =
        folders::find_child(conn, parent_id, name)?.filter(|folder| folder.id != ALL_MEDIA);
    if merge && let Some(existing) = existing {
        return Ok((existing.id, false));
    }
    let wanted = match choice {
        Some(FolderChoice::Name(chosen)) => chosen.as_str(),
        _ => name,
    };
    let name = match folders::find_child(conn, parent_id, wanted)? {
        Some(_) => free_name(conn, parent_id, name, &mut HashSet::new())?,
        None => wanted.to_owned(),
    };
    let folder = Folder {
        id: Uuid::new_v4().to_string(),
        parent_id: parent_id.map(str::to_owned),
        name,
        created_at: now_millis(),
    };
    folders::create(conn, &folder)?;
    Ok((folder.id, true))
}

/// The folders that the folders on disk became, made as their files come.
struct Destinations<'a> {
    conn: &'a Connection,
    import: &'a PendingImport,
    /// What the folders on disk became, by folder on disk. `None` for one that became nothing yet.
    known: HashMap<String, Option<ImportedFolder>>,
    made: bool,
}

/// The list a file lands in.
struct Destination {
    folder_id: String,
    /// The folder on disk that became this list, or `None` for the target of the add.
    disk_path: Option<String>,
}

impl Destinations<'_> {
    /// The list the file lands in next to All media: the target, or the folder that the picked
    /// folder became, or with the checkbox the one that its own folder on disk became. `None` when
    /// the user deleted that folder, so the file only goes to All media.
    fn list_for(&mut self, file: &BatchFile) -> Result<Option<Destination>, Error> {
        let picked = &self.import.paths[file.root];
        let root = Path::new(&picked.path);
        let target = &self.import.target_folder_id;
        if Path::new(&file.path) == root {
            return Ok(Some(Destination {
                folder_id: target.clone(),
                disk_path: None,
            }));
        }
        let relative = Path::new(&file.path)
            .parent()
            .filter(|_| self.import.keep_subfolders)
            .and_then(|folder| folder.strip_prefix(root).ok())
            .unwrap_or(Path::new(""));
        // The folders on disk from the picked one down to the file's, with their depth. A
        // folder on disk without a name keeps its files in the folder above it.
        let mut levels = Vec::new();
        let mut disk_folder = root.to_path_buf();
        for (depth, part) in iter::once(None)
            .chain(relative.components().map(Some))
            .enumerate()
        {
            if let Some(part) = part {
                disk_folder.push(part);
            }
            if let Some(name) = folder_name(&disk_folder) {
                levels.push((depth, disk_folder.to_string_lossy().into_owned(), name));
            }
        }
        // The deepest one that became a folder decides, so a made folder that the user moved
        // out of a deleted one keeps getting its files.
        let mut parent_id = parent_of(target).map(str::to_owned);
        let mut parent_disk_path = None;
        let mut first_to_make = 0;
        for (index, (_, disk_path, _)) in levels.iter().enumerate().rev() {
            match self.made_folder(disk_path)? {
                Some(ImportedFolder::Folder(folder_id)) => {
                    parent_id = Some(folder_id);
                    parent_disk_path = Some(disk_path.clone());
                    first_to_make = index + 1;
                    break;
                }
                Some(ImportedFolder::Gone) => return Ok(None),
                None => {}
            }
        }
        let to_make = if self.import.keep_subfolders {
            &levels[first_to_make..]
        } else {
            &[]
        };
        for (depth, disk_path, name) in to_make {
            merged_adds::note_addition(self.conn, self.import.id, parent_disk_path.as_deref())?;
            let choice = picked.choice.as_ref().filter(|_| *depth == 0);
            let (folder_id, is_new) =
                folder_for(self.conn, parent_id.as_deref(), name, choice, *depth == 0)?;
            self.made |= is_new;
            pending_imports::set_imported_folder(self.conn, self.import.id, disk_path, &folder_id)?;
            self.known.insert(
                disk_path.clone(),
                Some(ImportedFolder::Folder(folder_id.clone())),
            );
            parent_id = Some(folder_id);
            parent_disk_path = Some(disk_path.clone());
        }
        Ok(Some(Destination {
            folder_id: parent_id.unwrap_or_else(|| ALL_MEDIA.to_owned()),
            disk_path: parent_disk_path,
        }))
    }

    /// What the folder on disk became, or `None` when it has not become a folder yet.
    fn made_folder(&mut self, disk_path: &str) -> Result<Option<ImportedFolder>, Error> {
        if let Some(known) = self.known.get(disk_path) {
            return Ok(known.clone());
        }
        let made = pending_imports::imported_folder(self.conn, self.import.id, disk_path)?;
        self.known.insert(disk_path.to_owned(), made.clone());
        Ok(made)
    }
}

/// The writes of one run of an add. At most [`BATCHES_IN_FLIGHT`] wait in the writer queue.
struct Batches<'a> {
    shared: &'a Shared,
    import_id: i64,
    by_module: bool,
    /// The user can have changed its files and songs since they were found.
    made_way: bool,
    halt: &'a Halt<'a>,
    in_flight: VecDeque<InFlight>,
    /// What `done_through` is once every queued batch is written.
    done_through: Option<String>,
    /// False once a batch was not written.
    all_written: bool,
    /// The add is gone: stopped, or its target folder was deleted.
    gone: bool,
    /// The last batch is written, and the add forgotten.
    finished: bool,
    /// The last commit that made folders, until the tree with them is published.
    made_folders: Option<u64>,
    tree_published: Option<Instant>,
}

struct InFlight {
    committed: Committed,
    written: oneshot::Receiver<(u64, Written)>,
    last: bool,
}

impl<'a> Batches<'a> {
    fn new(shared: &'a Shared, halt: &'a Halt<'a>, import: &PendingImport) -> Self {
        Self {
            shared,
            import_id: import.id,
            by_module: import.by_module,
            made_way: false,
            halt,
            in_flight: VecDeque::new(),
            done_through: import.done_through.clone(),
            all_written: true,
            gone: false,
            finished: false,
            made_folders: None,
            tree_published: None,
        }
    }

    fn going(&self) -> bool {
        self.all_written && !self.gone
    }

    /// False once the add halts. An add of a module makes way here for those of the user, once what it
    /// read is written, so its songs show and count meanwhile.
    fn may_go_on(&mut self) -> bool {
        if self.has_to_make_way() {
            self.wait_for_commits();
            make_way(self.shared, self.halt.cancel, self.import_id);
            self.made_way = true;
        }
        !self.halt.is_set()
    }

    fn has_to_make_way(&self) -> bool {
        self.by_module && !self.halt.is_set() && self.shared.imports().waits_of_the_user()
    }

    fn outcome(&self) -> Outcome {
        if self.finished || self.gone || self.halt.stop.load(atomic::Ordering::Acquire) {
            Outcome::Done
        } else if self.halt.cancel.is_cancelled() {
            Outcome::Interrupted
        } else {
            Outcome::Failed
        }
    }

    /// Reads the files and queues them in batches, until the add halts or a batch was not
    /// written. A batch ends early when the add has to make way, so what it read is written before the
    /// user changes it.
    fn queue_all(&mut self, mut files: &[FoundFile]) -> Result<(), Error> {
        let added_at = now_millis();
        while self.may_go_on() && self.going() {
            let chunk = &files[..files.len().min(BATCH_SIZE)];
            let batch_files = read(self.shared, chunk, added_at, self.made_way, || {
                self.halt.is_set() || self.has_to_make_way()
            })?;
            if self.halt.is_set() {
                break;
            }
            files = &files[batch_files.len()..];
            // The last batch also forgets the add, so there is one when nothing is left.
            let last = files.is_empty();
            if last || !batch_files.is_empty() {
                self.add(batch_files, last)?;
            }
            if last {
                break;
            }
        }
        Ok(())
    }

    /// Queues a batch of files. The last one also forgets the add.
    fn add(&mut self, files: Vec<BatchFile>, last: bool) -> Result<(), Error> {
        let after = self.done_through.clone();
        if let Some(file) = files.last() {
            self.done_through = Some(file.path.clone());
        }
        let batch = Arc::new(Batch {
            import_id: self.import_id,
            after,
            files,
            last,
        });
        self.queue(&batch)
    }

    fn wait_for_commits(&mut self) {
        while let Some(in_flight) = self.in_flight.pop_front() {
            self.wait_for(in_flight);
        }
        if let Some(commit) = self.made_folders {
            let mut changes = self.shared.changes();
            let tree = self.new_tree();
            let fields = changes.record(commit, UndoChange::Keep, &[], tree.as_deref());
            publish(self.shared, &self.shared.imports(), fields);
        }
    }

    /// The tree with the folders that were not published yet. Call it with the changes held, so it
    /// is not older than the one that is published.
    fn new_tree(&mut self) -> Option<Vec<Folder>> {
        self.made_folders.take()?;
        self.tree_published = Some(Instant::now());
        folders::list(&self.shared.reader())
            .inspect_err(|err| tracing::warn!(%err, "the folders of an add can't be read"))
            .ok()
    }

    fn wait_for(&mut self, in_flight: InFlight) {
        let written = match in_flight.committed.blocking_recv() {
            Ok(Ok(())) => in_flight.written.blocking_recv().ok(),
            Ok(Err(err)) => {
                tracing::warn!(%err, "a batch of added files failed");
                None
            }
            Err(_) => {
                tracing::warn!("the DB writer dropped a batch of added files");
                None
            }
        };
        match written {
            Some((
                commit,
                Written::Added {
                    lists,
                    made_folders,
                    files,
                    already_there,
                },
            )) => {
                self.finished |= in_flight.last;
                let mut changes = self.shared.changes();
                if made_folders {
                    self.made_folders = Some(commit);
                }
                let is_time = self
                    .tree_published
                    .is_none_or(|published| published.elapsed() >= TREE_PAUSE);
                let tree = if is_time { self.new_tree() } else { None };
                let fields = changes.record(commit, UndoChange::Keep, &lists, tree.as_deref());
                let mut imports = self.shared.imports();
                if let Some(progress) = imports.progress(self.import_id) {
                    progress.done += files;
                    progress.already_there += already_there;
                }
                publish(self.shared, &imports, fields);
                drop(imports);
                self.shared.say_which_changed(&changes, lists);
            }
            Some((_, Written::Gone)) => self.gone = true,
            Some((_, Written::Behind)) | None => self.all_written = false,
        }
    }

    /// Queues the batch once fewer than [`BATCHES_IN_FLIGHT`] wait. While the writer queue is
    /// full, tries again with a growing pause. Does nothing once the add halts.
    fn queue(&mut self, batch: &Arc<Batch>) -> Result<(), Error> {
        if self.in_flight.len() == BATCHES_IN_FLIGHT
            && let Some(oldest) = self.in_flight.pop_front()
        {
            self.wait_for(oldest);
        }
        let mut pause = FIRST_RETRY;
        while !self.halt.is_set() {
            let (sender, written) = oneshot::channel();
            let queued = Arc::clone(batch);
            let commits = Arc::clone(&self.shared.commits);
            let write = move |conn: &Connection| {
                let commit = next_commit(&commits);
                let _ = sender.send((commit, write(conn, &queued)?));
                Ok(())
            };
            match self.shared.writer.write(write) {
                Ok(committed) => {
                    self.in_flight.push_back(InFlight {
                        committed,
                        written,
                        last: batch.last,
                    });
                    return Ok(());
                }
                Err(Error::WriterFull) => {
                    thread::sleep(pause);
                    pause = (pause * 2).min(LAST_RETRY);
                }
                Err(err) => return Err(err),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::slice;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, mpsc};
    use std::thread;
    use std::time::{Duration, Instant};

    use lofty::config::WriteOptions;
    use lofty::tag::{Accessor, Tag, TagExt, TagType};
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
    use serde_json::{Value, json};
    use streamline_core::pool::{BackgroundPool, CancelToken, Lane, QueueFull};
    use streamline_core::store::{StoreMessage, Subscription};
    use streamline_db::folders::{self, ALL_MEDIA, Folder};
    use streamline_db::pending_imports::{self, FolderChoice, PendingImport, PickedPath};
    use streamline_db::{Error, GoBackProblem, song_id, songs};
    use streamline_media::DeckBusy;

    use super::{
        BATCH_SIZE, BatchFile, Batches, FoundFile, Halt, ImportError, ImportRequest,
        QUEUED_IMPORTS_LIMIT, found, path_order, read,
    };
    use crate::testing::{TestLibrary, block_on, wait};
    use crate::{
        FolderClash, FolderLine, LIBRARY_INSTANCE, OnNameClash, SortDirection, SortField, millis,
        tree_json,
    };

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/audio")
            .join(name)
    }

    fn picked(path: String, choice: Option<FolderChoice>) -> PickedPath {
        PickedPath { path, choice }
    }

    fn pending(test: &TestLibrary) -> Vec<PendingImport> {
        pending_imports::list(&test.reader).unwrap()
    }

    /// An add into the target that nothing has added from yet.
    fn pending_import(target_folder_id: &str, paths: Vec<PickedPath>) -> PendingImport {
        PendingImport {
            id: 0,
            target_folder_id: target_folder_id.to_owned(),
            by_module: false,
            keep_subfolders: false,
            done_through: None,
            before_entry_id: None,
            last_entry_id: None,
            paths,
        }
    }

    /// Saves an add as a quit leaves it, and returns its id.
    fn save_pending(test: &TestLibrary, import: PendingImport) -> i64 {
        let (sender, receiver) = mpsc::channel();
        test.write(move |conn| {
            let import_id = pending_imports::create(
                conn,
                &import.target_folder_id,
                import.keep_subfolders,
                import.before_entry_id,
                &import.paths,
            )?;
            if import.by_module {
                pending_imports::mark_by_module(conn, import_id)?;
            }
            if let Some(done_through) = &import.done_through {
                pending_imports::save_progress(
                    conn,
                    import_id,
                    done_through,
                    import.last_entry_id,
                )?;
            }
            sender.send(import_id).unwrap();
            Ok(())
        });
        receiver.recv().unwrap()
    }

    /// Saves that the add made `folder_id` for the folder on disk.
    fn save_made_folder(test: &TestLibrary, import_id: i64, disk_path: String, folder_id: &str) {
        let folder_id = folder_id.to_owned();
        test.write(move |conn| {
            pending_imports::set_imported_folder(conn, import_id, &disk_path, &folder_id)
        });
    }

    fn folder_named(test: &TestLibrary, parent_id: Option<&str>, name: &str) -> Folder {
        folders::find_child(&test.reader, parent_id, name)
            .unwrap()
            .unwrap_or_else(|| panic!("there is no folder {name}"))
    }

    /// Each folder of the tree as the names from the top down to it, such as `Pop/Live`.
    fn tree(test: &TestLibrary) -> Vec<String> {
        let all = folders::list(&test.reader).unwrap();
        let mut paths: Vec<String> = all
            .iter()
            .map(|folder| {
                let mut names = vec![folder.name.clone()];
                let mut parent_id = folder.parent_id.clone();
                while let Some(id) = parent_id {
                    let parent = all.iter().find(|folder| folder.id == id).unwrap();
                    names.push(parent.name.clone());
                    parent_id = parent.parent_id.clone();
                }
                names.reverse();
                names.join("/")
            })
            .collect();
        paths.sort();
        paths
    }

    /// Creates `count` files, named by number so that their path order is their number order.
    fn numbered_files(test: &TestLibrary, count: usize) -> Vec<String> {
        (0..count)
            .map(|number| test.create(&format!("{number:04}.mp3"), b"audio"))
            .collect()
    }

    fn cancel_token() -> CancelToken {
        let job = BackgroundPool::new()
            .submit(Lane::Bulk, "test", |cancel| cancel.clone())
            .unwrap();
        block_on(job.join()).unwrap()
    }

    fn file(test: &TestLibrary, path: &str) -> BatchFile {
        BatchFile {
            path: path.to_owned(),
            root: 0,
            song_id: song_id(path, 5, 1),
            song: Some(super::read_song(path, 5, 1, 1, &test.read_gate, || false)),
        }
    }

    fn has_done(imports: &[Value], done: usize) -> bool {
        imports
            .first()
            .is_some_and(|progress| progress["done"].as_u64() >= Some(done as u64))
    }

    fn in_state(imports: &[Value], state: &str) -> bool {
        imports
            .first()
            .is_some_and(|progress| progress["state"] == state)
    }

    #[test]
    fn an_add_takes_every_supported_file_and_only_those() {
        let test = TestLibrary::new();
        let supported: Vec<String> = [
            "a.mp3",
            "b.m4a",
            "c.aac",
            "d.FLAC",
            "e.ogg",
            "rock/f.opus",
            "rock/live/g.wav",
        ]
        .iter()
        .map(|name| test.create(name, b"audio"))
        .collect();
        test.create("cover.jpg", b"image");
        test.create("notes.txt", b"text");
        test.create("rock/mp3", b"no extension");

        test.import_music();

        assert_eq!(test.paths_of(ALL_MEDIA), supported);
        let path = &supported[0];
        let mtime = millis(fs::metadata(path).unwrap().modified().unwrap());
        let song = test.song(path).unwrap();
        assert_eq!(song.id, song_id(path, 5, mtime));
        assert_eq!((song.file_size, song.file_mtime), (5, mtime));
        assert!(!song.missing);
        assert_eq!(pending(&test), []);
    }

    #[test]
    fn an_add_finds_out_how_long_a_song_is_that_does_not_say_it() {
        let test = TestLibrary::new();
        let songs = [
            ("silence/gap.aac", "gap.aac", 24.03),
            ("mp3-vbr-notoc.mp3", "vbr.mp3", 3.03),
        ]
        .map(|(name, copy, seconds)| {
            (
                test.create(copy, &fs::read(fixture(name)).unwrap()),
                seconds,
            )
        });

        test.import_music();

        for (path, seconds) in songs {
            let duration = test.song(&path).unwrap().duration_sec.unwrap();
            assert!((duration - seconds).abs() < 0.05, "{path}: {duration} s");
        }
    }

    #[test]
    fn a_song_whose_length_is_not_found_before_the_stop_is_left_for_the_next_time() {
        let test = TestLibrary::new();
        let song = fs::read(fixture("silence/gap.aac")).unwrap();
        let files = ["a.aac", "b.aac"].map(|name| {
            let path = test.create(name, &song);
            let metadata = fs::metadata(&path).unwrap();
            found(path, 0, &metadata).unwrap()
        });
        // The stop comes while the second song is read.
        let asked = Cell::new(0);
        let packets = 1_036;

        let read = read(&test.library.shared, &files, 0, false, || {
            asked.set(asked.get() + 1);
            asked.get() > packets + 100
        })
        .unwrap();

        let paths: Vec<&str> = read.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(paths, [files[0].path.as_str()]);
        assert!(read[0].song.as_ref().unwrap().duration_sec.is_some());
    }

    #[test]
    fn an_add_reads_the_tags_and_audio_properties() {
        let test = TestLibrary::new();
        let path = test.create("tagged.mp3", &fs::read(fixture("mp3-cbr.mp3")).unwrap());
        let mut tag = Tag::new(TagType::Id3v2);
        tag.set_title("Test Title".to_owned());
        tag.set_artist("Test Artist".to_owned());
        tag.set_album("Test Album".to_owned());
        tag.save_to_path(&path, WriteOptions::default()).unwrap();
        let untagged = test.create("untagged.mp3", &fs::read(fixture("mp3-cbr.mp3")).unwrap());

        test.import_music();

        let song = test.song(&path).unwrap();
        assert_eq!(song.title.as_deref(), Some("Test Title"));
        assert_eq!(song.artist.as_deref(), Some("Test Artist"));
        assert_eq!(song.album.as_deref(), Some("Test Album"));
        assert_eq!(song.codec.as_deref(), Some("MP3"));
        assert_eq!((song.sample_rate, song.channels), (Some(44_100), Some(2)));
        assert!((2.9..3.1).contains(&song.duration_sec.unwrap()));
        assert!(song.bitrate_kbps.is_some());
        assert_eq!(
            test.song(&untagged).unwrap().title.as_deref(),
            Some("untagged")
        );
    }

    #[test]
    fn picked_files_and_folders_land_in_path_order_and_a_second_add_adds_nothing() {
        let test = TestLibrary::new();
        for name in ["b/2.mp3", "b/1.mp3", "a.mp3", "c.mp3"] {
            test.create(name, b"audio");
        }
        let request = test.request(ALL_MEDIA, &["c.mp3", "b", "a.mp3"]);

        test.import(request.clone());
        let entry_ids = test.entry_ids_of(ALL_MEDIA);
        let progress = test.import(request);

        let expected = ["a.mp3", "b/1.mp3", "b/2.mp3", "c.mp3"].map(|name| test.path(name));
        assert_eq!(test.paths_of(ALL_MEDIA), expected);
        assert_eq!(test.entry_ids_of(ALL_MEDIA), entry_ids);
        assert_eq!(progress["alreadyThere"], 4);
        assert_eq!(test.library_state()["folders"], json!([]));
    }

    #[test]
    fn files_land_in_the_order_the_tree_lists_names() {
        let test = TestLibrary::new();
        for name in [
            "Track 10.mp3",
            "Track 2.mp3",
            "c.mp3",
            "B.mp3",
            "Live/x.mp3",
            "a.mp3",
        ] {
            test.create(name, b"audio");
        }

        test.import_music();

        let expected = [
            "a.mp3",
            "B.mp3",
            "c.mp3",
            "Live/x.mp3",
            "Track 2.mp3",
            "Track 10.mp3",
        ]
        .map(|name| test.path(name));
        assert_eq!(test.paths_of(ALL_MEDIA), expected);
    }

    #[test]
    fn parts_that_only_differ_in_capitals_are_ordered_by_their_bytes() {
        assert_eq!(
            path_order(Path::new("/m/Pop/b.mp3"), Path::new("/m/pop/a.mp3")),
            std::cmp::Ordering::Less
        );
        assert_eq!(
            path_order(Path::new("/m/pop/a.mp3"), Path::new("/m/Pop/b.mp3")),
            std::cmp::Ordering::Greater
        );
    }

    #[test]
    fn an_add_cut_off_after_track_2_goes_on_with_track_10() {
        let test = TestLibrary::new();
        test.create("Track 1.mp3", b"audio");
        let two = test.create("Track 2.mp3", b"audio");
        let ten = test.create("Track 10.mp3", b"audio");
        save_pending(
            &test,
            PendingImport {
                done_through: Some(two),
                ..pending_import(ALL_MEDIA, vec![picked(test.path(""), None)])
            },
        );

        test.continue_imports();

        assert_eq!(test.paths_of(ALL_MEDIA), [ten]);
    }

    #[test]
    fn adding_again_reads_only_a_changed_file_and_it_keeps_its_place() {
        let test = TestLibrary::new();
        let unchanged = test.create("unchanged.mp3", b"audio");
        let changed = test.create("changed.mp3", b"audio");
        test.import_music();
        let before = test.song(&changed).unwrap();
        let entry_ids = test.entry_ids_of(ALL_MEDIA);
        test.write(|conn| {
            conn.execute("UPDATE songs SET title = 'Edited'", [])?;
            Ok(())
        });
        fs::write(&changed, b"new audio").unwrap();

        test.import_music();

        assert_eq!(
            test.song(&unchanged).unwrap().title.as_deref(),
            Some("Edited")
        );
        let after = test.song(&changed).unwrap();
        assert_eq!(after.title.as_deref(), Some("changed"));
        assert_eq!(after.file_size, 9);
        assert_ne!(after.id, before.id);
        assert_eq!(test.entry_ids_of(ALL_MEDIA), entry_ids);
    }

    #[test]
    fn an_item_removed_from_the_library_comes_back_with_its_play_count() {
        let test = TestLibrary::new();
        let path = test.create("a.mp3", b"audio");
        test.import_music();
        test.write(|conn| {
            conn.execute("UPDATE songs SET play_count = 7", [])?;
            Ok(())
        });
        let removed = test.song(&path).unwrap().id;
        test.library.remove_from_library(&[removed]).unwrap();
        assert_eq!(test.paths_of(ALL_MEDIA), Vec::<String>::new());

        test.import_music();

        assert_eq!(test.paths_of(ALL_MEDIA), slice::from_ref(&path));
        assert_eq!(test.song(&path).unwrap().play_count, 7);
    }

    #[test]
    fn an_add_into_a_folder_lands_at_the_line_there_and_at_the_bottom_of_all_media() {
        let test = TestLibrary::new();
        let (x, y) = ("/m/x.mp3".to_owned(), "/m/y.mp3".to_owned());
        let songs = test.add_to_library(&[&x, &y]);
        let pop = test.library.create_folder(None, "Pop").unwrap();
        let entry_ids = test.library.add_entries(&pop, 0, &songs).unwrap();
        let a = test.create("a.mp3", b"audio");
        let b = test.create("b.mp3", b"audio");

        test.import(ImportRequest {
            before_entry_id: Some(entry_ids[1]),
            ..test.request(&pop, &["b.mp3", "a.mp3"])
        });

        assert_eq!(
            test.paths_of(&pop),
            [x.clone(), a.clone(), b.clone(), y.clone()]
        );
        assert_eq!(test.paths_of(ALL_MEDIA), [x, y, a, b]);
    }

    #[test]
    fn a_line_at_an_item_of_another_list_adds_at_the_bottom() {
        let test = TestLibrary::new();
        let songs = test.add_to_library(&["/m/x.mp3"]);
        let pop = test.library.create_folder(None, "Pop").unwrap();
        let in_pop = test.library.add_entries(&pop, 0, &songs).unwrap();
        let a = test.create("a.mp3", b"audio");

        test.import(ImportRequest {
            before_entry_id: Some(in_pop[0]),
            ..test.request(ALL_MEDIA, &["a.mp3"])
        });

        assert_eq!(test.paths_of(ALL_MEDIA), ["/m/x.mp3".to_owned(), a]);
    }

    #[test]
    fn a_file_already_in_the_list_stays_where_it_is_and_counts_as_already_there() {
        let test = TestLibrary::new();
        let a = test.create("a.mp3", b"audio");
        let b = test.create("b.mp3", b"audio");
        test.import_music();
        let c = test.create("c.mp3", b"audio");
        let top = test.entry_ids_of(ALL_MEDIA)[0];

        let progress = test.import(ImportRequest {
            before_entry_id: Some(top),
            ..test.request(ALL_MEDIA, &[""])
        });

        assert_eq!(test.paths_of(ALL_MEDIA), [c, a, b]);
        assert_eq!(progress["alreadyThere"], 2);
        assert_eq!(progress["done"], 3);
    }

    #[test]
    fn the_progress_shows_the_count_then_what_is_done_together_with_the_list_change() {
        let test = TestLibrary::new();
        for number in 0..3 {
            test.create(&format!("{number}.mp3"), b"audio");
        }
        let subscription = test.subscribe();

        let import_id = test.library.import(test.request(ALL_MEDIA, &[""])).unwrap();
        let mut patches = Vec::new();
        block_on(async {
            loop {
                for message in subscription.messages().await {
                    if let StoreMessage::Patch {
                        instance, changes, ..
                    } = message
                        && instance == LIBRARY_INSTANCE
                    {
                        let done = changes.get("imports") == Some(&json!([]));
                        patches.push(changes);
                        if done {
                            return;
                        }
                    }
                }
            }
        });

        let progress = |state: &str, total: Value, done: usize| {
            json!([{
                "id": import_id,
                "state": state,
                "total": total,
                "done": done,
                "alreadyThere": 0,
                "unreadable": [],
            }])
        };
        let imports: Vec<&Value> = patches
            .iter()
            .filter_map(|patch| patch.get("imports"))
            .collect();
        assert_eq!(
            imports,
            [
                &progress("waiting", Value::Null, 0),
                &progress("adding", Value::Null, 0),
                &progress("adding", json!(3), 0),
                &progress("adding", json!(3), 3),
                &json!([]),
            ]
        );
        let added = patches
            .iter()
            .find(|patch| patch.get("imports") == Some(&progress("adding", json!(3), 3)))
            .unwrap();
        assert!(added.contains_key("revision"), "{added:?}");
    }

    #[test]
    fn with_the_checkbox_the_picked_folder_and_its_subfolders_with_audio_become_folders() {
        let test = TestLibrary::new();
        let a = test.create("Pop/a.mp3", b"audio");
        let b = test.create("Pop/Live/b.mp3", b"audio");
        let c = test.create("Pop/Deep/Deeper/c.mp3", b"audio");
        test.create("Pop/Empty/notes.txt", b"text");
        let loose = test.create("loose.mp3", b"audio");
        let show = test.library.create_folder(None, "Show").unwrap();

        test.import(ImportRequest {
            keep_subfolders: true,
            ..test.request(&show, &["Pop", "loose.mp3"])
        });

        assert_eq!(
            tree(&test),
            [
                "Show",
                "Show/Pop",
                "Show/Pop/Deep",
                "Show/Pop/Deep/Deeper",
                "Show/Pop/Live"
            ]
        );
        let pop = folder_named(&test, Some(&show), "Pop").id;
        let deep = folder_named(&test, Some(&pop), "Deep").id;
        assert_eq!(test.paths_of(&show), slice::from_ref(&loose));
        assert_eq!(test.paths_of(&pop), slice::from_ref(&a));
        assert_eq!(
            test.paths_of(&folder_named(&test, Some(&pop), "Live").id),
            slice::from_ref(&b)
        );
        assert_eq!(test.paths_of(&deep), Vec::<String>::new());
        assert_eq!(
            test.paths_of(&folder_named(&test, Some(&deep), "Deeper").id),
            slice::from_ref(&c)
        );
        assert_eq!(test.paths_of(ALL_MEDIA), [loose, a, c, b]);
    }

    /// Starts an add with the checkbox of `batches` batches, with a folder for every 20 files.
    fn add_many_folders(test: &TestLibrary, batches: usize) -> i64 {
        for number in 0..batches * BATCH_SIZE {
            test.create(&format!("{:04}/{number:04}.mp3", number / 20), b"audio");
        }
        let import = test.library.import(ImportRequest {
            keep_subfolders: true,
            ..test.request(ALL_MEDIA, &[""])
        });
        import.unwrap()
    }

    /// The tree in the store is the one in the database.
    fn assert_every_folder_is_published(test: &TestLibrary) {
        let tree = tree_json(&folders::list(&test.reader).unwrap());
        assert!(test.library_state()["folders"] == tree);
    }

    /// With the tree in every batch, what goes to the window grows with the square of the number of
    /// folders.
    #[test]
    fn an_add_that_makes_many_folders_publishes_the_tree_at_most_once_a_second_and_at_the_end() {
        let test = TestLibrary::new();
        let subscription = test.subscribe();
        let started = Instant::now();
        add_many_folders(&test, 8);

        let (mut trees, mut has_begun, mut has_ended) = (0, false, false);
        while !has_ended {
            for message in block_on(subscription.messages()) {
                let StoreMessage::Patch { changes, .. } = message else {
                    continue;
                };
                trees += u64::from(changes.contains_key("folders"));
                if let Some(Value::Array(imports)) = changes.get("imports") {
                    has_ended = has_begun && imports.is_empty();
                    has_begun = true;
                }
            }
        }

        let most = 2 + started.elapsed().as_secs();
        assert!(trees <= most, "{trees} trees, and {most} at most");
        assert_every_folder_is_published(&test);
    }

    #[test]
    fn the_folders_that_an_add_made_before_stop_are_all_published() {
        let test = TestLibrary::new();
        let subscription = test.subscribe();
        let import_id = add_many_folders(&test, 8);
        test.wait_for_imports(&subscription, |imports| has_done(imports, 3 * BATCH_SIZE));

        test.library.stop_import(import_id).unwrap();
        test.pool.shutdown();

        assert_every_folder_is_published(&test);
    }

    /// An add from a drop in the folder tree: each folder becomes a folder.
    fn as_folders(request: ImportRequest) -> ImportRequest {
        ImportRequest {
            as_folders: true,
            ..request
        }
    }

    #[test]
    fn a_folder_dropped_in_the_tree_becomes_one_folder_that_holds_the_songs_of_its_subfolders() {
        let test = TestLibrary::new();
        let a = test.create("Pop/a.mp3", b"audio");
        let b = test.create("Pop/Live/b.mp3", b"audio");
        let c = test.create("Pop/Live/Deeper/c.mp3", b"audio");
        let d = test.create("Rock/d.mp3", b"audio");
        let loose = test.create("loose.mp3", b"audio");
        let show = test.library.create_folder(None, "Show").unwrap();

        test.import(as_folders(
            test.request(&show, &["Pop", "Rock", "loose.mp3"]),
        ));

        assert_eq!(tree(&test), ["Show", "Show/Pop", "Show/Rock"]);
        assert_eq!(test.paths_of(&show), slice::from_ref(&loose));
        assert_eq!(
            test.paths_of(&folder_named(&test, Some(&show), "Pop").id),
            [a.clone(), b.clone(), c.clone()]
        );
        assert_eq!(
            test.paths_of(&folder_named(&test, Some(&show), "Rock").id),
            slice::from_ref(&d)
        );
        assert_eq!(test.paths_of(ALL_MEDIA), [loose, a, b, c, d]);
    }

    #[test]
    fn dropped_folders_go_to_the_top_level_and_the_loose_files_with_them_to_all_media_only() {
        let test = TestLibrary::new();
        let a = test.create("Pop/a.mp3", b"audio");
        let loose = test.create("loose.mp3", b"audio");

        test.import(as_folders(test.request(ALL_MEDIA, &["Pop", "loose.mp3"])));

        assert_eq!(tree(&test), ["Pop"]);
        assert_eq!(
            test.paths_of(&folder_named(&test, None, "Pop").id),
            slice::from_ref(&a)
        );
        assert_eq!(test.paths_of(ALL_MEDIA), [loose, a]);
    }

    /// The line above the folder.
    fn above(folder_id: &str) -> Option<FolderLine> {
        Some(FolderLine {
            before_folder_id: Some(folder_id.to_owned()),
        })
    }

    /// The names of the folders directly in `parent_id`, in the order of the tree.
    fn level_names(test: &TestLibrary, parent_id: Option<&str>) -> Vec<String> {
        folders::list(&test.reader)
            .unwrap()
            .into_iter()
            .filter(|folder| folder.parent_id.as_deref() == parent_id)
            .map(|folder| folder.name)
            .collect()
    }

    #[test]
    fn dropped_folders_land_at_the_line_and_a_new_one_at_the_bottom_without_one() {
        let test = TestLibrary::new();
        test.create("Fresh/a.mp3", b"audio");
        test.create("Other/b.mp3", b"audio");
        test.create("Last/c.mp3", b"audio");
        let pop = test.library.create_folder(None, "Pop").unwrap();
        test.library.create_folder(None, "Rock").unwrap();
        test.library.create_folder(None, "Jazz").unwrap();

        test.import(ImportRequest {
            folder_line: above(&pop),
            ..as_folders(test.request(ALL_MEDIA, &["Fresh", "Other"]))
        });
        test.import(as_folders(test.request(ALL_MEDIA, &["Last"])));

        assert_eq!(
            level_names(&test, None),
            ["Fresh", "Other", "Pop", "Rock", "Jazz", "Last"]
        );
    }

    #[test]
    fn dropped_folders_land_at_a_line_of_a_subfolder_level() {
        let test = TestLibrary::new();
        test.create("Fresh/a.mp3", b"audio");
        let show = test.library.create_folder(None, "Show").unwrap();
        test.library.create_folder(Some(&show), "One").unwrap();
        let two = test.library.create_folder(Some(&show), "Two").unwrap();

        test.import(ImportRequest {
            folder_line: above(&two),
            ..as_folders(test.request(&show, &["Fresh"]))
        });

        assert_eq!(level_names(&test, Some(&show)), ["One", "Fresh", "Two"]);
        assert_eq!(level_names(&test, None), ["Show"]);
    }

    #[test]
    fn a_stale_line_means_the_bottom_and_a_merge_without_a_line_leaves_the_folder_in_its_place() {
        let test = TestLibrary::new();
        test.create("Pop/a.mp3", b"audio");
        test.create("New/b.mp3", b"audio");
        test.library.create_folder(None, "Pop").unwrap();
        test.library.create_folder(None, "Rock").unwrap();
        let mut merging = as_folders(test.request(ALL_MEDIA, &["Pop"]));
        merging.paths[0].choice = Some(FolderChoice::Merge);

        test.import(merging);
        test.import(ImportRequest {
            folder_line: above("gone"),
            ..as_folders(test.request(ALL_MEDIA, &["New"]))
        });

        assert_eq!(level_names(&test, None), ["Pop", "Rock", "New"]);
    }

    #[test]
    fn a_folder_that_dropped_ones_merge_into_moves_to_the_line_and_they_keep_their_order() {
        let test = TestLibrary::new();
        for file in ["Aaa/a.mp3", "Pop/b.mp3", "Zzz/c.mp3"] {
            test.create(file, b"audio");
        }
        let pop = test.library.create_folder(None, "Pop").unwrap();
        let rock = test.library.create_folder(None, "Rock").unwrap();
        test.library.create_folder(None, "Jazz").unwrap();
        let drop_at = |folder_line| {
            let mut request = as_folders(test.request(ALL_MEDIA, &["Aaa", "Pop", "Zzz"]));
            for picked in &mut request.paths {
                picked.choice = Some(FolderChoice::Merge);
            }
            test.import(ImportRequest {
                folder_line,
                ..request
            });
            level_names(&test, None)
        };

        assert_eq!(drop_at(above(&pop)), ["Aaa", "Pop", "Zzz", "Rock", "Jazz"]);
        assert_eq!(
            drop_at(Some(FolderLine {
                before_folder_id: None
            })),
            ["Rock", "Jazz", "Aaa", "Pop", "Zzz"]
        );
        assert_eq!(drop_at(above(&rock)), ["Aaa", "Pop", "Zzz", "Rock", "Jazz"]);
        assert_eq!(folder_named(&test, None, "Pop").id, pop);
    }

    #[test]
    fn a_folder_dropped_in_the_tree_keeps_its_subfolders_with_the_checkbox() {
        let test = TestLibrary::new();
        let a = test.create("Pop/a.mp3", b"audio");
        let b = test.create("Pop/Live/b.mp3", b"audio");

        test.import(as_folders(ImportRequest {
            keep_subfolders: true,
            ..test.request(ALL_MEDIA, &["Pop"])
        }));

        assert_eq!(tree(&test), ["Pop", "Pop/Live"]);
        let pop = folder_named(&test, None, "Pop").id;
        assert_eq!(test.paths_of(&pop), [a]);
        assert_eq!(
            test.paths_of(&folder_named(&test, Some(&pop), "Live").id),
            [b]
        );
    }

    #[test]
    fn a_folder_dropped_in_the_tree_shows_at_once_and_also_without_audio() {
        let test = TestLibrary::new();
        test.create("Empty/notes.txt", b"text");
        let busy = test.read_gate.deck_busy();
        let subscription = test.subscribe();

        test.library
            .import(as_folders(test.request(ALL_MEDIA, &["Empty"])))
            .unwrap();

        assert_eq!(tree(&test), ["Empty"]);
        assert_eq!(test.library_state()["folders"][0]["name"], "Empty");
        drop(busy);
        test.wait_until_imports_done(&subscription);
        assert_eq!(tree(&test), ["Empty"]);
    }

    #[test]
    fn a_folder_dropped_in_the_tree_with_a_taken_name_merges_or_gets_the_chosen_or_a_free_name() {
        let test = TestLibrary::new();
        let x = "/m/x.mp3".to_owned();
        let songs = test.add_to_library(&[&x]);
        let pop = test.library.create_folder(None, "Pop").unwrap();
        test.library.add_entries(&pop, 0, &songs).unwrap();
        let a = test.create("Pop/a.mp3", b"audio");
        let b = test.create("Pop/Live/b.mp3", b"audio");
        let request = |choice: Option<FolderChoice>| {
            let mut request = as_folders(test.request(ALL_MEDIA, &["Pop"]));
            request.paths[0].choice = choice;
            request
        };

        test.import(request(Some(FolderChoice::Merge)));

        assert_eq!(tree(&test), ["Pop"]);
        assert_eq!(test.paths_of(&pop), [x, a.clone(), b.clone()]);

        test.import(request(Some(FolderChoice::Name("Mine".to_owned()))));
        test.import(request(None));

        assert_eq!(tree(&test), ["Mine", "Pop", "Pop (1)"]);
        for name in ["Mine", "Pop (1)"] {
            assert_eq!(
                test.paths_of(&folder_named(&test, None, name).id),
                [a.clone(), b.clone()]
            );
        }
    }

    #[test]
    fn two_dropped_folders_with_one_name_merge_into_one_folder() {
        let test = TestLibrary::new();
        let first = test.create("z/Pop/a.mp3", b"audio");
        let second = test.create("a/Pop/b.mp3", b"audio");
        let mut request = as_folders(test.request(ALL_MEDIA, &["z/Pop", "a/Pop"]));
        request.paths[1].choice = Some(FolderChoice::Merge);

        test.import(request);

        assert_eq!(tree(&test), ["Pop"]);
        assert_eq!(
            test.paths_of(&folder_named(&test, None, "Pop").id),
            [second, first]
        );
    }

    #[test]
    fn a_folder_dropped_in_the_tree_goes_on_in_its_folder_after_a_quit_and_a_rename() {
        let mut test = TestLibrary::new();
        let a = test.create("Pop/a.mp3", b"audio");
        let b = test.create("Pop/Live/b.mp3", b"audio");
        let busy = test.read_gate.deck_busy();
        test.library
            .import(as_folders(test.request(ALL_MEDIA, &["Pop"])))
            .unwrap();
        let pop = folder_named(&test, None, "Pop").id;
        test.library
            .rename_folder(&pop, "Mine", OnNameClash::Refuse)
            .unwrap();
        let pool = test.pool.clone();
        let quit = thread::spawn(move || pool.shutdown());
        while !test.pool.is_shutting_down() {
            thread::sleep(Duration::from_millis(1));
        }
        drop(busy);
        quit.join().unwrap();
        assert_eq!(pending(&test).len(), 1, "the quit cut the add off");

        test.restart();
        test.continue_imports();

        assert_eq!(tree(&test), ["Mine"]);
        assert_eq!(test.paths_of(&pop), [a, b]);
    }

    #[test]
    fn songs_of_a_dropped_folder_the_user_deleted_meanwhile_only_go_to_all_media() {
        let test = TestLibrary::new();
        let a = test.create("Pop/a.mp3", b"audio");
        let show = test.library.create_folder(None, "Show").unwrap();
        let busy = test.read_gate.deck_busy();
        let subscription = test.subscribe();
        test.library
            .import(as_folders(test.request(&show, &["Pop"])))
            .unwrap();
        let pop = folder_named(&test, Some(&show), "Pop").id;
        test.library.delete_folder(&pop).unwrap();

        drop(busy);
        test.wait_until_imports_done(&subscription);

        assert_eq!(tree(&test), ["Show"]);
        assert_eq!(test.paths_of(&show), Vec::<String>::new());
        assert_eq!(test.paths_of(ALL_MEDIA), [a]);
    }

    #[test]
    fn clashing_folders_are_listed_with_a_free_name_and_all_media_is_never_offered_to_merge() {
        let test = TestLibrary::new();
        test.library.create_folder(None, "Pop").unwrap();
        test.library.create_folder(None, "Pop (1)").unwrap();
        for name in [
            "Pop/a.mp3",
            "other/pop/b.mp3",
            "All Media/c.mp3",
            "Rock/d.mp3",
            "e.mp3",
        ] {
            test.create(name, b"audio");
        }
        let paths = ["Pop", "other/pop", "All Media", "Rock", "e.mp3", "nowhere"]
            .map(|name| test.path(name));

        let clashes = test.library.folder_clashes(ALL_MEDIA, &paths).unwrap();

        let clash = |path: &String, name: &str, new_name: &str, can_merge| FolderClash {
            path: path.clone(),
            name: name.to_owned(),
            new_name: new_name.to_owned(),
            can_merge,
        };
        assert_eq!(
            clashes,
            [
                clash(&paths[0], "Pop", "Pop (2)", true),
                clash(&paths[1], "Pop", "pop (3)", true),
                clash(&paths[2], "All media", "All Media (1)", false),
            ]
        );
        let show = test.library.create_folder(None, "Show").unwrap();
        assert_eq!(
            test.library.folder_clashes(&show, &paths).unwrap(),
            [clash(&paths[1], "Pop", "pop (1)", true)]
        );
    }

    #[test]
    fn a_picked_folder_with_the_name_of_an_earlier_pick_is_listed_when_the_target_has_none() {
        let test = TestLibrary::new();
        for name in [
            "one/Pop/a.mp3",
            "two/pop/b.mp3",
            "three/Pop/c.mp3",
            "Rock/d.mp3",
        ] {
            test.create(name, b"audio");
        }
        let paths = ["one/Pop", "two/pop", "three/Pop", "Rock"].map(|name| test.path(name));

        let clashes = test.library.folder_clashes(ALL_MEDIA, &paths).unwrap();

        let clash = |path: &String, new_name: &str| FolderClash {
            path: path.clone(),
            name: "Pop".to_owned(),
            new_name: new_name.to_owned(),
            can_merge: true,
        };
        assert_eq!(
            clashes,
            [clash(&paths[1], "pop (1)"), clash(&paths[2], "Pop (2)")]
        );
    }

    #[test]
    fn a_suggested_name_is_never_the_name_another_pick_takes() {
        let test = TestLibrary::new();
        for name in ["z/Pop (1)/a.mp3", "a/Pop/b.mp3", "b/Pop/c.mp3"] {
            test.create(name, b"audio");
        }
        let paths = ["z/Pop (1)", "a/Pop", "b/Pop"].map(|name| test.path(name));

        let clashes = test.library.folder_clashes(ALL_MEDIA, &paths).unwrap();

        assert_eq!(
            clashes,
            [FolderClash {
                path: paths[2].clone(),
                name: "Pop".to_owned(),
                new_name: "Pop (2)".to_owned(),
                can_merge: true,
            }]
        );
    }

    #[test]
    fn merging_into_all_media_is_refused_and_a_new_name_is_added() {
        let test = TestLibrary::new();
        test.create("All Media/a.mp3", b"audio");
        let mut request = ImportRequest {
            keep_subfolders: true,
            ..test.request(ALL_MEDIA, &["All Media"])
        };
        request.paths[0].choice = Some(FolderChoice::Merge);

        let refused = test.library.import(request.clone());

        assert!(
            matches!(refused, Err(ImportError::Db(Error::FolderNameOfAllMedia))),
            "{refused:?}"
        );
        assert_eq!(pending(&test), []);
        request.paths[0].choice = Some(FolderChoice::Name("All Media (1)".to_owned()));
        test.import(request);
        assert_eq!(tree(&test), ["All Media (1)"]);
    }

    #[test]
    fn a_clashing_folder_merges_with_its_subfolders_or_gets_the_chosen_name() {
        let test = TestLibrary::new();
        let x = "/m/x.mp3".to_owned();
        let songs = test.add_to_library(&[&x]);
        let pop = test.library.create_folder(None, "Pop").unwrap();
        let live = test.library.create_folder(Some(&pop), "live").unwrap();
        test.library.add_entries(&pop, 0, &songs).unwrap();
        let a = test.create("Pop/a.mp3", b"audio");
        let b = test.create("Pop/Live/b.mp3", b"audio");
        let c = test.create("Pop/New/c.mp3", b"audio");
        let mut merge = ImportRequest {
            keep_subfolders: true,
            ..test.request(ALL_MEDIA, &["Pop"])
        };
        merge.paths[0].choice = Some(FolderChoice::Merge);
        let mut numbered = merge.clone();
        numbered.paths[0].choice = Some(FolderChoice::Name("Pop (1)".to_owned()));

        test.import(merge);

        assert_eq!(tree(&test), ["Pop", "Pop/New", "Pop/live"]);
        assert_eq!(test.paths_of(&pop), [x, a.clone()]);
        assert_eq!(test.paths_of(&live), [b]);
        assert_eq!(
            test.paths_of(&folder_named(&test, Some(&pop), "New").id),
            [c]
        );

        test.import(numbered);

        assert_eq!(
            tree(&test),
            [
                "Pop",
                "Pop (1)",
                "Pop (1)/Live",
                "Pop (1)/New",
                "Pop/New",
                "Pop/live"
            ]
        );
        assert_eq!(test.paths_of(&folder_named(&test, None, "Pop (1)").id), [a]);
    }

    #[test]
    fn a_clash_without_a_choice_saves_the_first_free_number() {
        let test = TestLibrary::new();
        test.library.create_folder(None, "Pop").unwrap();
        test.create("Pop/a.mp3", b"audio");
        test.create("b.mp3", b"audio");
        let busy = test.read_gate.deck_busy();
        let subscription = test.subscribe();

        test.library
            .import(ImportRequest {
                keep_subfolders: true,
                ..test.request(ALL_MEDIA, &["Pop", "b.mp3"])
            })
            .unwrap();
        let mut saved = pending(&test);
        drop(busy);
        test.wait_until_imports_done(&subscription);

        assert_eq!(saved.len(), 1, "one add is one pending import");
        assert_eq!(
            saved.remove(0).paths,
            [
                picked(
                    test.path("Pop"),
                    Some(FolderChoice::Name("Pop (1)".to_owned()))
                ),
                picked(test.path("b.mp3"), None),
            ]
        );
        assert_eq!(tree(&test), ["Pop", "Pop (1)"]);
    }

    #[test]
    fn a_second_pick_with_the_same_name_saves_the_first_free_number_without_a_choice() {
        let test = TestLibrary::new();
        test.create("one/Pop/a.mp3", b"audio");
        test.create("two/Pop/b.mp3", b"audio");
        let busy = test.read_gate.deck_busy();
        let subscription = test.subscribe();

        test.library
            .import(ImportRequest {
                keep_subfolders: true,
                ..test.request(ALL_MEDIA, &["one/Pop", "two/Pop"])
            })
            .unwrap();
        let mut saved = pending(&test);
        drop(busy);
        test.wait_until_imports_done(&subscription);

        assert_eq!(
            saved.remove(0).paths,
            [
                picked(test.path("one/Pop"), None),
                picked(
                    test.path("two/Pop"),
                    Some(FolderChoice::Name("Pop (1)".to_owned()))
                ),
            ]
        );
        assert_eq!(tree(&test), ["Pop", "Pop (1)"]);
    }

    #[test]
    fn a_second_pick_that_merges_joins_the_first_whichever_gets_its_folder_first() {
        let test = TestLibrary::new();
        let first = test.create("z/Pop/a.mp3", b"audio");
        let second = test.create("a/Pop/b.mp3", b"audio");
        let mut request = ImportRequest {
            keep_subfolders: true,
            ..test.request(ALL_MEDIA, &["z/Pop", "a/Pop"])
        };
        request.paths[1].choice = Some(FolderChoice::Merge);

        test.import(request);

        assert_eq!(tree(&test), ["Pop"]);
        assert_eq!(
            test.paths_of(&folder_named(&test, None, "Pop").id),
            [second, first]
        );
    }

    #[test]
    fn a_restart_never_asks_again_and_never_makes_a_second_numbered_folder() {
        let mut test = TestLibrary::new();
        test.library.create_folder(None, "Pop").unwrap();
        let a = test.create("Pop/a.mp3", b"audio");
        let b = test.create("Pop/b.mp3", b"audio");
        let numbered = test.library.create_folder(None, "Pop (1)").unwrap();
        let choice = Some(FolderChoice::Name("Pop (1)".to_owned()));
        let import_id = save_pending(
            &test,
            PendingImport {
                keep_subfolders: true,
                done_through: Some(a),
                ..pending_import(ALL_MEDIA, vec![picked(test.path("Pop"), choice)])
            },
        );
        save_made_folder(&test, import_id, test.path("Pop"), &numbered);

        test.restart();
        test.continue_imports();

        assert_eq!(tree(&test), ["Pop", "Pop (1)"]);
        assert_eq!(test.paths_of(&numbered), [b]);
    }

    #[test]
    fn a_made_folder_keeps_getting_files_after_a_rename_or_move_and_none_after_a_delete() {
        let test = TestLibrary::new();
        let a = test.create("Pop/a.mp3", b"audio");
        let b = test.create("Pop/b.mp3", b"audio");
        let c = test.create("Rock/c.mp3", b"audio");
        let d = test.create("Rock/Live/d.mp3", b"audio");
        let pop = test.library.create_folder(None, "Pop").unwrap();
        let rock = test.library.create_folder(None, "Rock").unwrap();
        let import_id = save_pending(
            &test,
            PendingImport {
                keep_subfolders: true,
                done_through: Some(a),
                ..pending_import(
                    ALL_MEDIA,
                    vec![
                        picked(test.path("Pop"), None),
                        picked(test.path("Rock"), None),
                    ],
                )
            },
        );
        save_made_folder(&test, import_id, test.path("Pop"), &pop);
        save_made_folder(&test, import_id, test.path("Rock"), &rock);
        let show = test.library.create_folder(None, "Show").unwrap();
        test.library
            .rename_folder(&pop, "Mine", OnNameClash::Refuse)
            .unwrap();
        test.library
            .move_folder(&pop, Some(&show), None, OnNameClash::Refuse)
            .unwrap();
        test.library.delete_folder(&rock).unwrap();

        test.continue_imports();

        assert_eq!(tree(&test), ["Show", "Show/Mine"]);
        assert_eq!(test.paths_of(&pop), slice::from_ref(&b));
        assert_eq!(test.paths_of(ALL_MEDIA), [b, c, d]);
    }

    #[test]
    fn a_made_subfolder_moved_out_keeps_getting_files_after_its_made_parent_is_deleted() {
        let test = TestLibrary::new();
        let a = test.create("Pop/Live/a.mp3", b"audio");
        let b = test.create("Pop/Live/b.mp3", b"audio");
        let c = test.create("Pop/Live/deep/c.mp3", b"audio");
        test.create("Pop/d.mp3", b"audio");
        let pop = test.library.create_folder(None, "Pop").unwrap();
        let live = test.library.create_folder(Some(&pop), "Live").unwrap();
        let import_id = save_pending(
            &test,
            PendingImport {
                keep_subfolders: true,
                done_through: Some(a),
                ..pending_import(ALL_MEDIA, vec![picked(test.path("Pop"), None)])
            },
        );
        save_made_folder(&test, import_id, test.path("Pop"), &pop);
        save_made_folder(&test, import_id, test.path("Pop/Live"), &live);
        test.library
            .move_folder(&live, None, None, OnNameClash::Refuse)
            .unwrap();
        test.library.delete_folder(&pop).unwrap();

        test.continue_imports();

        assert_eq!(tree(&test), ["Live", "Live/deep"]);
        assert_eq!(test.paths_of(&live), slice::from_ref(&b));
        assert_eq!(
            test.paths_of(&folder_named(&test, Some(&live), "deep").id),
            slice::from_ref(&c)
        );
    }

    #[test]
    fn an_add_into_a_folder_that_merges_into_another_goes_on_there() {
        let test = TestLibrary::new();
        let a = test.create("a.mp3", b"audio");
        let b = test.create("b.mp3", b"audio");
        let pop = test.library.create_folder(None, "Pop").unwrap();
        let rock = test.library.create_folder(None, "Rock").unwrap();
        test.import(test.request(&pop, &["a.mp3"]));
        save_pending(
            &test,
            PendingImport {
                done_through: Some(a.clone()),
                ..pending_import(&pop, vec![picked(test.path(""), None)])
            },
        );

        test.library
            .rename_folder(&pop, "Rock", OnNameClash::Merge)
            .unwrap();
        test.continue_imports();

        assert_eq!(test.paths_of(&rock), [a, b]);
        assert_eq!(tree(&test), ["Rock"]);
    }

    /// Show, and the folder Show in Old that merges into it.
    fn twins(test: &TestLibrary) -> [String; 2] {
        let show = test.library.create_folder(None, "Show").unwrap();
        let old = test.library.create_folder(None, "Old").unwrap();
        let old_show = test.library.create_folder(Some(&old), "Show").unwrap();
        [show, old_show]
    }

    fn merge_into_the_top_level(test: &TestLibrary, folder_id: &str) {
        test.library
            .move_folder(folder_id, None, None, OnNameClash::Merge)
            .unwrap();
    }

    /// Writes the files as the next batch of the add.
    fn write_batch(test: &TestLibrary, import_id: i64, paths: &[&String], last: bool) {
        write_batch_and_change(test, import_id, paths, last, || {});
    }

    /// Writes the files as the next batch of the add. `change` runs once that batch is in the
    /// writer queue, so it commits after the batch, but is counted before it.
    fn write_batch_and_change(
        test: &TestLibrary,
        import_id: i64,
        paths: &[&String],
        last: bool,
        change: impl FnOnce(),
    ) {
        let import = pending_imports::get(&test.reader, import_id)
            .unwrap()
            .unwrap();
        let (cancel, stop) = (cancel_token(), AtomicBool::new(false));
        let halt = Halt {
            cancel: &cancel,
            stop: &stop,
        };
        let root_of = |path: &str| {
            let is_root = |picked: &PickedPath| Path::new(path).starts_with(&picked.path);
            import.paths.iter().position(is_root).unwrap()
        };
        let files = paths
            .iter()
            .map(|path| BatchFile {
                root: root_of(path),
                ..file(test, path)
            })
            .collect();
        let mut batches = Batches::new(&test.library.shared, &halt, &import);
        batches.add(files, last).unwrap();
        change();
        batches.wait_for_commits();
        assert!(batches.all_written && !batches.gone);
    }

    /// Adds the files to the bottom of the list, in one batch.
    fn add_files(test: &TestLibrary, folder_id: &str, paths: &[&String]) {
        let picks = paths.iter().map(|path| picked((*path).clone(), None));
        let import_id = save_pending(test, pending_import(folder_id, picks.collect()));
        write_batch(test, import_id, paths, true);
    }

    #[test]
    fn a_song_added_to_a_merged_folder_that_had_it_from_the_other_one_is_in_both_after_undo() {
        let test = TestLibrary::new();
        let [a, b, c] = ["a.mp3", "b.mp3", "c.mp3"].map(|name| test.create(name, b"audio"));
        let [show, old_show] = twins(&test);
        add_files(&test, &show, &[&b]);
        add_files(&test, &old_show, &[&a]);
        let old_entries = test.entry_ids_of(&old_show);
        merge_into_the_top_level(&test, &old_show);

        let picks = vec![picked(a.clone(), None), picked(c.clone(), None)];
        let import_id = save_pending(&test, pending_import(&show, picks));
        write_batch(&test, import_id, &[&a], false);
        assert_eq!(test.paths_of(&show), [b.clone(), a.clone()]);
        test.library.undo_folders().unwrap();
        assert_eq!(test.paths_of(&show), [b.clone(), a.clone()]);
        write_batch(&test, import_id, &[&c], true);

        assert_eq!(test.paths_of(&show), [b, a.clone(), c]);
        assert_eq!(test.paths_of(&old_show), [a]);
        assert_eq!(test.entry_ids_of(&old_show), old_entries);
    }

    #[test]
    fn a_song_added_to_a_merged_folder_that_has_it_itself_is_there_once_after_undo() {
        let test = TestLibrary::new();
        let a = test.create("a.mp3", b"audio");
        let [show, old_show] = twins(&test);
        add_files(&test, &show, &[&a]);
        add_files(&test, &old_show, &[&a]);
        merge_into_the_top_level(&test, &old_show);

        add_files(&test, &show, &[&a]);
        test.library.undo_folders().unwrap();

        assert_eq!(test.paths_of(&show), slice::from_ref(&a));
        assert_eq!(test.paths_of(&old_show), [a]);
    }

    #[test]
    fn what_adds_do_with_the_subfolders_that_merged_counts_too() {
        let test = TestLibrary::new();
        let [a, b] = ["a.mp3", "b.mp3"].map(|name| test.create(name, b"audio"));
        let [show, old_show] = twins(&test);
        let [jingles, old_jingles] = [&show, &old_show].map(|parent_id| {
            test.library
                .create_folder(Some(parent_id), "Jingles")
                .unwrap()
        });
        add_files(&test, &old_jingles, &[&a]);

        merge_into_the_top_level(&test, &old_show);
        add_files(&test, &jingles, &[&a]);
        test.library.undo_folders().unwrap();
        assert_eq!(test.paths_of(&jingles), slice::from_ref(&a));
        assert_eq!(test.paths_of(&old_jingles), slice::from_ref(&a));

        let import_id = save_pending(
            &test,
            pending_import(&old_jingles, vec![picked(b.clone(), None)]),
        );
        merge_into_the_top_level(&test, &old_show);
        write_batch(&test, import_id, &[&b], true);
        assert!(matches!(
            test.library.undo_folders(),
            Err(Error::FolderCannotGoBack {
                problem: GoBackProblem::StillAdding,
                ..
            })
        ));
        assert_eq!(test.paths_of(&jingles), [a.clone(), a, b]);
    }

    #[test]
    fn an_add_goes_on_where_it_would_after_undo_gave_its_last_song_the_old_place_back() {
        let test = TestLibrary::new();
        let paths = ["a.mp3", "b.mp3", "c.mp3"].map(|name| test.create(name, b"audio"));
        let [a, b, c] = &paths;
        let pop = test.library.create_folder(None, "Pop").unwrap();
        add_files(&test, &pop, &[a, b]);
        let before = test.entry_ids_of(&pop);
        test.library.remove_entries(&pop, &before[..1]).unwrap();
        let picks = vec![picked(a.clone(), None), picked(c.clone(), None)];
        let import_id = save_pending(&test, pending_import(&pop, picks));
        write_batch(&test, import_id, &[a], false);

        test.library.undo_songs().unwrap();
        assert_eq!(test.entry_ids_of(&pop), before);
        write_batch(&test, import_id, &[c], true);

        assert_eq!(test.paths_of(&pop), paths);
    }

    /// An add of the folders Show and Later on disk to Old, that made Old/Show of the first and
    /// has added show/a.mp3. Returns Show, Old/Show and the add.
    fn add_that_made_a_twin(test: &TestLibrary) -> ([String; 2], i64) {
        let twins = twins(test);
        let old = folder_named(test, None, "Old").id;
        let a = test.create("Show/a.mp3", b"audio");
        let picks = ["Show", "Later"].map(|name| picked(test.path(name), None));
        let import_id = save_pending(
            test,
            PendingImport {
                keep_subfolders: true,
                ..pending_import(&old, picks.to_vec())
            },
        );
        save_made_folder(test, import_id, test.path("Show"), &twins[1]);
        write_batch(test, import_id, &[&a], false);
        assert_eq!(test.paths_of(&twins[1]), [a]);
        (twins, import_id)
    }

    #[test]
    fn an_add_that_only_went_on_elsewhere_or_ended_since_the_merge_leaves_the_undo() {
        for goes_on in [
            |test: &TestLibrary, import_id| {
                let b = test.create("Later/b.mp3", b"audio");
                write_batch(test, import_id, &[&b], false);
            },
            |test: &TestLibrary, import_id| {
                let b = test.create("Later/b.mp3", b"audio");
                write_batch(test, import_id, &[&b], true);
            },
            // The merged folder has it from the folder that this add made, so nothing came in.
            |test: &TestLibrary, import_id| {
                let a = test.path("Show/a.mp3");
                write_batch(test, import_id, &[&a], false);
            },
            |test: &TestLibrary, import_id| test.library.stop_import(import_id).unwrap(),
        ] {
            let test = TestLibrary::new();
            let ([show, old_show], import_id) = add_that_made_a_twin(&test);
            merge_into_the_top_level(&test, &old_show);

            goes_on(&test, import_id);
            test.library.undo_folders().unwrap();

            assert_eq!(test.paths_of(&show), Vec::<String>::new());
            assert_eq!(test.paths_of(&old_show), [test.path("Show/a.mp3")]);
        }
    }

    #[test]
    fn an_add_that_put_songs_in_its_merged_folder_since_keeps_it_whole() {
        let new_song = |test: &TestLibrary, import_id, last| {
            let b = test.create("Show/b.mp3", b"audio");
            write_batch(test, import_id, &[&b], last);
        };
        for goes_on in [
            &|test: &TestLibrary, import_id, _: &str| new_song(test, import_id, false),
            &|test: &TestLibrary, import_id, _: &str| new_song(test, import_id, true),
            &|test: &TestLibrary, import_id, _: &str| {
                new_song(test, import_id, false);
                test.library.stop_import(import_id).unwrap();
            },
            // The other folder has the song itself, so only that one would have it after Undo.
            &|test: &TestLibrary, import_id, show: &str| {
                let b = test.create("Show/b.mp3", b"audio");
                add_files(test, show, &[&b]);
                write_batch(test, import_id, &[&b], false);
            },
            // A new folder inside the merged one.
            &|test: &TestLibrary, import_id, _: &str| {
                let b = test.create("Show/New/b.mp3", b"audio");
                write_batch(test, import_id, &[&b], false);
            },
            // A change of no songs since doesn't make the undo forget it.
            &|test: &TestLibrary, import_id, show: &str| {
                new_song(test, import_id, false);
                test.library
                    .move_entries(ALL_MEDIA, &[-1], show, 0)
                    .unwrap();
            },
        ] as [&dyn Fn(&TestLibrary, i64, &str); 6]
        {
            let test = TestLibrary::new();
            let ([show, old_show], import_id) = add_that_made_a_twin(&test);
            merge_into_the_top_level(&test, &old_show);
            goes_on(&test, import_id, &show);
            let merged = test.paths_of(&show);

            assert!(matches!(
                test.library.undo_folders(),
                Err(Error::FolderCannotGoBack {
                    problem: GoBackProblem::StillAdding,
                    ..
                })
            ));
            assert_eq!(test.paths_of(&show), merged);
        }
    }

    /// Old/Show with x and y, and f0 between them from an add at the line above y that waits to go
    /// on with f1.
    fn twin_with_an_add_above_y(test: &TestLibrary) -> ([String; 2], i64, [String; 4]) {
        let paths = ["x.mp3", "y.mp3", "f0.mp3", "f1.mp3"].map(|name| test.create(name, b"audio"));
        let [x, y, f0, f1] = &paths;
        let twins = twins(test);
        add_files(test, &twins[1], &[x, y]);
        let line = test.entry_ids_of(&twins[1])[1];
        let picks = vec![picked(f0.clone(), None), picked(f1.clone(), None)];
        let import_id = save_pending(
            test,
            PendingImport {
                before_entry_id: Some(line),
                ..pending_import(&twins[1], picks)
            },
        );
        write_batch(test, import_id, &[f0], false);
        (twins, import_id, paths)
    }

    #[test]
    fn a_waiting_add_keeps_its_spot_in_the_folder_that_its_own_merged_into() {
        let test = TestLibrary::new();
        let ([show, old_show], import_id, [x, y, f0, f1]) = twin_with_an_add_above_y(&test);

        merge_into_the_top_level(&test, &old_show);
        write_batch(&test, import_id, &[&f1], true);

        assert_eq!(test.paths_of(&show), [x, f0, f1, y]);
    }

    #[test]
    fn a_waiting_add_gets_its_spot_back_with_the_folder_that_splits_off() {
        let test = TestLibrary::new();
        let (twins, import_id, [x, y, f0, f1]) = twin_with_an_add_above_y(&test);
        let [_, old_show] = &twins;
        let waiting = pending(&test);

        merge_into_the_top_level(&test, old_show);
        test.library.undo_folders().unwrap();

        assert_eq!(pending(&test), waiting);
        write_batch(&test, import_id, &[&f1], true);
        assert_eq!(test.paths_of(old_show), [x, f0, f1, y]);
    }

    #[test]
    fn undo_of_a_merge_without_a_line_leaves_the_other_folder_where_it_was_dropped_since() {
        let test = TestLibrary::new();
        let rock = test.library.create_folder(None, "Rock").unwrap();
        let [_, old_show] = twins(&test);
        test.create("Show/a.mp3", b"audio");
        merge_into_the_top_level(&test, &old_show);

        let mut request = as_folders(test.request(ALL_MEDIA, &["Show"]));
        request.folder_line = above(&rock);
        request.paths[0].choice = Some(FolderChoice::Merge);
        test.import(request);
        assert_eq!(level_names(&test, None), ["Show", "Rock", "Old"]);
        test.library.undo_folders().unwrap();

        assert_eq!(level_names(&test, None), ["Show", "Rock", "Old"]);
        assert_eq!(tree(&test), ["Old", "Old/Show", "Rock", "Show"]);
    }

    #[test]
    fn a_quit_halfway_goes_on_after_the_last_added_item_without_doubles_or_removed_items() {
        let test = TestLibrary::new();
        test.create("a.mp3", b"audio");
        let b = test.create("b.mp3", b"audio");
        test.import_music();
        test.add_to_library(&["/z.mp3"]);
        let c = test.create("c.mp3", b"audio");
        let d = test.create("d.mp3", b"audio");
        let [a_entry, b_entry, _] = test.entry_ids_of(ALL_MEDIA)[..] else {
            panic!("three entries");
        };
        save_pending(
            &test,
            PendingImport {
                done_through: Some(b.clone()),
                last_entry_id: Some(b_entry),
                ..pending_import(ALL_MEDIA, vec![picked(test.path(""), None)])
            },
        );
        test.library.remove_entries(ALL_MEDIA, &[a_entry]).unwrap();

        test.continue_imports();

        assert_eq!(test.paths_of(ALL_MEDIA), [b, c, d, "/z.mp3".to_owned()]);
        assert_eq!(pending(&test), []);
    }

    #[test]
    fn an_add_cut_off_by_a_quit_goes_on_at_the_next_start() {
        let mut test = TestLibrary::new();
        let files = numbered_files(&test, 2 * BATCH_SIZE + 1);
        let busy = test.read_gate.deck_busy();
        test.library.import(test.request(ALL_MEDIA, &[""])).unwrap();
        let release = test.stall_writer();
        drop(busy);
        thread::sleep(Duration::from_millis(100));
        let pool = test.pool.clone();
        let quit = thread::spawn(move || pool.shutdown());
        while !test.pool.is_shutting_down() {
            thread::sleep(Duration::from_millis(1));
        }
        drop(release);
        quit.join().unwrap();
        assert_eq!(pending(&test).len(), 1, "the quit cut the add off");

        test.restart();
        test.continue_imports();

        assert_eq!(test.paths_of(ALL_MEDIA), files);
        assert_eq!(pending(&test), []);
    }

    #[test]
    fn a_sort_that_commits_after_a_batch_keeps_its_undo_when_the_batch_is_counted_later() {
        let test = TestLibrary::new();
        test.add_to_library(&["/m/a.mp3", "/m/b.mp3", "/m/c.mp3"]);
        let d = test.create("d.mp3", b"audio");
        let import_id = save_pending(
            &test,
            pending_import(ALL_MEDIA, vec![picked(d.clone(), None)]),
        );

        write_batch_and_change(&test, import_id, &[&d], true, || {
            test.library.shuffle(ALL_MEDIA).unwrap();
        });

        assert_eq!(test.library_state()["undoSortFolderId"], json!(ALL_MEDIA));
        test.library.undo_sort(ALL_MEDIA).unwrap();
    }

    #[test]
    fn a_folder_sort_that_commits_after_a_batch_keeps_its_undo_and_its_tree_when_the_batch_is_counted_later()
     {
        let test = TestLibrary::new();
        test.library.create_folder(None, "Beta").unwrap();
        test.library.create_folder(None, "Alpha").unwrap();
        let a = test.create("Rock/a.mp3", b"audio");
        let import_id = save_pending(
            &test,
            PendingImport {
                keep_subfolders: true,
                ..pending_import(ALL_MEDIA, vec![picked(test.path("Rock"), None)])
            },
        );

        write_batch_and_change(&test, import_id, &[&a], true, || {
            test.library.sort_folders(None).unwrap();
        });

        let state = test.library_state();
        assert_eq!(state["undoFolders"], json!("sort"));
        let names: Vec<&Value> = state["folders"]
            .as_array()
            .unwrap()
            .iter()
            .map(|folder| &folder["name"])
            .collect();
        assert_eq!(names, ["Alpha", "Beta", "Rock"]);
        test.library.undo_folders().unwrap();
    }

    #[test]
    fn stop_keeps_what_was_added_and_forgets_the_add() {
        let test = TestLibrary::new();
        let files = numbered_files(&test, 5 * BATCH_SIZE + 1);
        let subscription = test.subscribe();
        let import_id = test.library.import(test.request(ALL_MEDIA, &[""])).unwrap();
        test.wait_for_imports(&subscription, |imports| has_done(imports, BATCH_SIZE));

        test.library.stop_import(import_id).unwrap();
        test.write(|_| Ok(()));

        let added = test.paths_of(ALL_MEDIA);
        assert!(
            added.len().is_multiple_of(BATCH_SIZE) && added.len() < files.len(),
            "{} added",
            added.len()
        );
        assert_eq!(added, files[..added.len()]);
        assert_eq!(pending(&test), []);
        assert_eq!(test.library_state()["imports"], json!([]));
    }

    #[test]
    fn stop_before_anything_was_read_adds_nothing() {
        let test = TestLibrary::new();
        test.create("a.mp3", b"audio");
        let busy = test.read_gate.deck_busy();
        let subscription = test.subscribe();
        let import_id = test.library.import(test.request(ALL_MEDIA, &[""])).unwrap();
        test.wait_for_imports(&subscription, |imports| in_state(imports, "adding"));

        test.library.stop_import(import_id).unwrap();
        drop(busy);
        test.wait_for_imports(&subscription, |imports| imports.is_empty());
        test.write(|_| Ok(()));

        assert_eq!(test.paths_of(ALL_MEDIA), Vec::<String>::new());
        assert_eq!(pending(&test), []);
    }

    #[test]
    fn dropping_adds_leaves_the_one_that_runs_and_forgets_those_that_wait() {
        let test = TestLibrary::new();
        let running = test.create("a/running.mp3", b"audio");
        test.create("b/waiting.mp3", b"audio");
        let kept = test.create("c/kept.mp3", b"audio");
        let busy = test.read_gate.deck_busy();
        let subscription = test.subscribe();
        let [first, second, third] = ["a", "b", "c"].map(|folder| {
            let request = test.request(ALL_MEDIA, &[folder]);
            test.library.import(request).unwrap()
        });
        test.wait_for_imports(&subscription, |imports| {
            imports.len() == 3 && in_state(imports, "adding")
        });

        for import_id in [first, second, second] {
            test.library.drop_waiting_import(import_id).unwrap();
        }

        assert_eq!(pending(&test).len(), 2);
        assert!(test.library.has_import(first) && test.library.has_import(third));
        assert!(!test.library.has_import(second));
        drop(busy);
        test.wait_until_imports_done(&subscription);
        assert_eq!(test.paths_of(ALL_MEDIA), [running, kept]);
    }

    #[test]
    fn an_add_that_is_dropped_while_it_runs_is_forgotten_when_it_has_to_wait() {
        let ends: [fn(&TestLibrary); 2] = [
            |test| fs::remove_dir_all(test.path("a")).unwrap(),
            |test| {
                let mut reader = test.library.shared.reader();
                let deny = |context: AuthContext<'_>| match context.action {
                    AuthAction::Read {
                        table_name: "songs",
                        ..
                    } => Authorization::Deny,
                    _ => Authorization::Allow,
                };
                reader.authorizer(Some(deny)).unwrap();
            },
        ];
        for (end, state) in ends.into_iter().zip(["diskMissing", "failed"]) {
            for dropped in [false, true] {
                let test = TestLibrary::new();
                test.create("a/a.mp3", b"audio");
                let busy = test.read_gate.deck_busy();
                let subscription = test.subscribe();
                let request = test.request(ALL_MEDIA, &["a"]);
                let import_id = test.library.import(request).unwrap();
                test.wait_for_imports(&subscription, |imports| in_state(imports, "adding"));

                if dropped {
                    test.library.drop_waiting_import(import_id).unwrap();
                }
                end(&test);
                drop(busy);

                test.wait_for_imports(&subscription, |imports| {
                    imports.is_empty() || in_state(imports, state)
                });
                assert_eq!(test.library.has_import(import_id), !dropped, "{state}");
                // The row goes after the line.
                test.pool.shutdown();
                assert_eq!(pending(&test).len(), usize::from(!dropped), "{state}");
            }
        }
    }

    #[test]
    fn an_add_that_is_dropped_while_it_runs_goes_on_after_a_quit() {
        let test = TestLibrary::new();
        test.create("a.mp3", b"audio");
        let busy = test.read_gate.deck_busy();
        let subscription = test.subscribe();
        let import_id = test.library.import(test.request(ALL_MEDIA, &[""])).unwrap();
        test.wait_for_imports(&subscription, |imports| in_state(imports, "adding"));

        test.library.drop_waiting_import(import_id).unwrap();
        let pool = test.pool.clone();
        let quit = thread::spawn(move || pool.shutdown());
        while !test.pool.is_shutting_down() {
            thread::sleep(Duration::from_millis(1));
        }
        drop(busy);
        quit.join().unwrap();

        assert_eq!(pending(&test).len(), 1);
    }

    #[test]
    fn an_add_that_is_dropped_while_the_writer_queue_is_full_doesnt_come_back() {
        let test = TestLibrary::new();
        test.create("a.mp3", b"audio");
        let busy = test.read_gate.deck_busy();
        let subscription = test.subscribe();
        let import_ids = [0, 1].map(|_| {
            let request = test.request(ALL_MEDIA, &["a.mp3"]);
            test.library.import(request).unwrap()
        });
        test.wait_for_imports(&subscription, |imports| {
            imports.len() == 2 && in_state(imports, "adding")
        });
        let full = test.fill_writer_queue();

        thread::scope(|scope| {
            let dropped = scope.spawn(|| test.library.drop_waiting_import(import_ids[1]));
            test.wait_for_imports(&subscription, |imports| imports.len() == 1);
            assert!(!dropped.is_finished());
            full.release();
            dropped.join().unwrap().unwrap();
        });

        assert_eq!(pending(&test).len(), 1);
        drop(busy);
        test.pool.shutdown();
    }

    #[test]
    fn a_batch_that_waits_for_the_writer_is_not_written_once_the_add_is_stopped() {
        let test = TestLibrary::new();
        let path = test.create("a.mp3", b"audio");
        let import_id = save_pending(
            &test,
            pending_import(ALL_MEDIA, vec![picked(path.clone(), None)]),
        );
        let (cancel, stop) = (cancel_token(), AtomicBool::new(false));
        let halt = Halt {
            cancel: &cancel,
            stop: &stop,
        };
        let import = pending(&test).remove(0);
        let mut batches = Batches::new(&test.library.shared, &halt, &import);
        let release = test.stall_writer();
        let stopped = test
            .writer
            .write(move |conn| pending_imports::delete(conn, import_id).map(drop))
            .unwrap();

        batches.add(vec![file(&test, &path)], false).unwrap();
        drop(release);
        batches.wait_for_commits();
        wait(stopped).unwrap();

        assert!(batches.gone);
        assert_eq!(test.paths_of(ALL_MEDIA), Vec::<String>::new());
        assert!(test.song(&path).is_none());
    }

    #[test]
    fn deleting_the_target_folder_stops_the_add_and_what_was_added_stays_in_all_media() {
        let test = TestLibrary::new();
        let files = numbered_files(&test, 5 * BATCH_SIZE + 1);
        let pop = test.library.create_folder(None, "Pop").unwrap();
        let subscription = test.subscribe();
        test.library.import(test.request(&pop, &[""])).unwrap();
        test.wait_for_imports(&subscription, |imports| has_done(imports, BATCH_SIZE));

        test.library.delete_folder(&pop).unwrap();
        test.wait_for_imports(&subscription, |imports| imports.is_empty());

        let added = test.paths_of(ALL_MEDIA);
        assert!(
            added.len().is_multiple_of(BATCH_SIZE) && added.len() < files.len(),
            "{} added",
            added.len()
        );
        assert_eq!(added, files[..added.len()]);
        assert_eq!(pending(&test), []);
    }

    #[test]
    fn a_disk_that_is_not_there_waits_for_the_next_start_and_stop_ends_that() {
        let mut test = TestLibrary::new();
        save_pending(
            &test,
            pending_import(ALL_MEDIA, vec![picked(test.path("usb"), None)]),
        );
        let subscription = test.subscribe();
        test.library.continue_imports().unwrap();
        test.wait_for_imports(&subscription, |imports| in_state(imports, "diskMissing"));
        assert_eq!(pending(&test).len(), 1);

        let a = test.create("usb/a.mp3", b"audio");
        test.restart();
        test.continue_imports();

        assert_eq!(test.paths_of(ALL_MEDIA), [a]);
        let import_id = save_pending(
            &test,
            pending_import(ALL_MEDIA, vec![picked(test.path("gone"), None)]),
        );
        let subscription = test.subscribe();
        test.library.continue_imports().unwrap();
        test.wait_for_imports(&subscription, |imports| in_state(imports, "diskMissing"));
        test.library.stop_import(import_id).unwrap();
        assert_eq!(pending(&test), []);
        assert_eq!(test.library_state()["imports"], json!([]));
    }

    #[test]
    fn a_picked_path_that_cannot_be_read_refuses_the_add_with_the_reason() {
        let test = TestLibrary::new();
        test.create("a.mp3", b"audio");

        let refused = test
            .library
            .import(test.request(ALL_MEDIA, &["a.mp3", "nowhere"]));

        let Err(ImportError::Unreadable { path, reason }) = &refused else {
            panic!("{refused:?}");
        };
        assert_eq!(*path, test.path("nowhere"));
        assert!(!reason.is_empty());
        assert!(!refused.unwrap_err().to_string().contains("nowhere"));
        assert_eq!(pending(&test), []);
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_cannot_be_read_is_refused_and_a_subfolder_that_cannot_be_read_is_skipped() {
        use std::os::unix::fs::PermissionsExt;

        let test = TestLibrary::new();
        let kept = test.create("open/a.mp3", b"audio");
        test.create("open/locked/b.mp3", b"audio");
        test.create("locked/c.mp3", b"audio");
        let locked = ["open/locked", "locked"].map(|name| test.music.join(name));
        for folder in &locked {
            fs::set_permissions(folder, fs::Permissions::from_mode(0o000)).unwrap();
        }

        let refused = test.library.import(test.request(ALL_MEDIA, &["locked"]));
        test.import(test.request(ALL_MEDIA, &["open"]));
        for folder in &locked {
            fs::set_permissions(folder, fs::Permissions::from_mode(0o755)).unwrap();
        }

        assert!(
            matches!(refused, Err(ImportError::Unreadable { .. })),
            "{refused:?}"
        );
        assert_eq!(test.paths_of(ALL_MEDIA), [kept]);
    }

    #[cfg(unix)]
    #[test]
    fn a_subfolder_that_cannot_be_read_is_named_in_the_progress_of_the_add() {
        use std::os::unix::fs::PermissionsExt;

        let test = TestLibrary::new();
        let kept = test.create("open/a.mp3", b"audio");
        test.create("open/locked/b.mp3", b"audio");
        test.create("open/fine/deeper/c.mp3", b"audio");
        let locked = test.music.join("open/locked");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();

        let progress = test.import(test.request(ALL_MEDIA, &["open"]));
        let clean = test.import(test.request(ALL_MEDIA, &["open/fine"]));
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();

        assert_eq!(progress["unreadable"], json!([test.path("open/locked")]));
        assert_eq!(clean["unreadable"], json!([]));
        assert_eq!(
            test.paths_of(ALL_MEDIA),
            [kept, test.path("open/fine/deeper/c.mp3")]
        );
    }

    #[test]
    fn a_full_writer_queue_refuses_the_click_and_the_add_retries() {
        let test = TestLibrary::new();
        let song = test.create("a.mp3", b"audio");
        let full = test.fill_writer_queue();
        let refused = test.library.import(test.request(ALL_MEDIA, &[""]));
        full.release();
        assert!(
            matches!(refused, Err(ImportError::Db(Error::WriterFull))),
            "{refused:?}"
        );
        assert_eq!(pending(&test), []);

        let busy = test.read_gate.deck_busy();
        let subscription = test.subscribe();
        test.library.import(test.request(ALL_MEDIA, &[""])).unwrap();
        let full = test.fill_writer_queue();
        drop(busy);
        thread::sleep(Duration::from_millis(100));
        full.release();
        test.wait_until_imports_done(&subscription);

        assert_eq!(test.paths_of(ALL_MEDIA), [song]);
    }

    #[test]
    fn a_full_background_queue_refuses_the_add_and_saves_nothing() {
        let test = TestLibrary::new();
        test.create("a.mp3", b"audio");
        let places: Vec<_> = (0..Lane::Bulk.queue_limit())
            .map(|_| test.pool.reserve(Lane::Bulk).unwrap())
            .collect();

        let refused = test.library.import(test.request(ALL_MEDIA, &[""]));

        drop(places);
        assert!(
            matches!(refused, Err(ImportError::QueueFull(QueueFull))),
            "{refused:?}"
        );
        assert_eq!(pending(&test), []);
    }

    #[test]
    fn past_256_adds_that_run_or_wait_a_new_add_is_refused_and_saves_nothing() {
        let test = TestLibrary::new();
        test.create("a.mp3", b"audio");
        let busy = test.read_gate.deck_busy();
        let import_ids: Vec<i64> = (0..QUEUED_IMPORTS_LIMIT)
            .map(|_| test.library.import(test.request(ALL_MEDIA, &[""])).unwrap())
            .collect();

        let refused = test.library.import(test.request(ALL_MEDIA, &[""]));

        assert!(
            matches!(refused, Err(ImportError::QueueFull(QueueFull))),
            "{refused:?}"
        );
        assert_eq!(pending(&test).len(), QUEUED_IMPORTS_LIMIT);
        test.library.stop_import(import_ids[1]).unwrap();
        test.library.import(test.request(ALL_MEDIA, &[""])).unwrap();
        // No wait for them all: at the lowest priority, a busy machine can take minutes.
        drop(busy);
        test.pool.shutdown();
    }

    #[test]
    fn an_add_waits_while_a_deck_loads() {
        let test = TestLibrary::new();
        let song = test.create("a.mp3", b"audio");
        let busy = test.read_gate.deck_busy();
        let subscription = test.subscribe();

        test.library.import(test.request(ALL_MEDIA, &[""])).unwrap();
        test.wait_for_imports(&subscription, |imports| in_state(imports, "adding"));
        thread::sleep(Duration::from_millis(200));

        assert_eq!(test.library_state()["imports"][0]["total"], Value::Null);
        drop(busy);
        test.wait_until_imports_done(&subscription);
        assert_eq!(test.paths_of(ALL_MEDIA), [song]);
    }

    #[test]
    fn adds_run_one_at_a_time_in_the_order_they_were_made() {
        let test = TestLibrary::new();
        let late = test.create("a/late.mp3", b"audio");
        let early = test.create("b/early.mp3", b"audio");
        let busy = test.read_gate.deck_busy();
        let subscription = test.subscribe();

        let first = test
            .library
            .import(test.request(ALL_MEDIA, &["b"]))
            .unwrap();
        let second = test
            .library
            .import(test.request(ALL_MEDIA, &["a"]))
            .unwrap();
        let imports = test.wait_for_imports(&subscription, |imports| {
            imports.len() == 2 && in_state(imports, "adding")
        });
        drop(busy);
        test.wait_until_imports_done(&subscription);

        assert_eq!(imports[0]["id"], first);
        assert_eq!(imports[1]["id"], second);
        assert_eq!(imports[1]["state"], "waiting");
        assert_eq!(test.paths_of(ALL_MEDIA), [early, late]);
    }

    /// An add of a module of more than 10 batches that is on its way, and that reads nothing more until
    /// `busy` is dropped.
    struct ModuleAdd {
        test: TestLibrary,
        import_id: i64,
        files: Vec<String>,
        subscription: Subscription,
        busy: DeckBusy,
    }

    impl ModuleAdd {
        fn start() -> Self {
            Self::with_songs_of_the_user(&[])
        }

        /// The user has the files with these numbers already.
        fn with_songs_of_the_user(numbers: &[usize]) -> Self {
            let test = TestLibrary::new();
            let files: Vec<String> = (0..=10 * BATCH_SIZE)
                .map(|number| test.create(&format!("module/{number:04}.mp3"), b"audio"))
                .collect();
            if !numbers.is_empty() {
                let paths: Vec<String> = numbers
                    .iter()
                    .map(|number| format!("module/{number:04}.mp3"))
                    .collect();
                let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
                test.import(test.request(ALL_MEDIA, &paths));
            }
            let subscription = test.subscribe();
            let import_id = import_by_module(&test, "module");
            test.wait_for_imports(&subscription, |imports| has_done(imports, BATCH_SIZE));
            let busy = test.read_gate.deck_busy();
            Self {
                test,
                import_id,
                files,
                subscription,
                busy,
            }
        }

        /// Starts a large add of the user, and returns its files once this one has made way for it.
        fn make_way(self) -> (Self, Vec<String>) {
            let user_files: Vec<String> = (0..=10 * BATCH_SIZE)
                .map(|number| self.test.create(&format!("user/{number:04}.mp3"), b"audio"))
                .collect();
            let request = self.test.request(ALL_MEDIA, &["user"]);
            self.test.library.import(request).unwrap();
            drop(self.busy);
            let imports = self.test.wait_for_imports(&self.subscription, |imports| {
                imports.len() == 2 && has_done(imports, BATCH_SIZE)
            });
            assert_eq!(imports[1]["id"], self.import_id);
            assert_eq!(imports[1]["state"], "waiting");
            let busy = self.test.read_gate.deck_busy();
            (Self { busy, ..self }, user_files)
        }

        /// The files of the module that are in the library, which have to be the first ones.
        fn added(&self) -> usize {
            let added = self.test.paths_of(ALL_MEDIA);
            let count = added
                .iter()
                .filter(|path| self.files.contains(path))
                .count();
            assert_eq!(added[..count], self.files[..count]);
            count
        }
    }

    fn import_by_module(test: &TestLibrary, relative_path: &str) -> i64 {
        let request = ImportRequest {
            by_module: true,
            ..test.request(ALL_MEDIA, &[relative_path])
        };
        test.library.import(request).unwrap()
    }

    #[test]
    fn an_add_of_a_module_makes_way_for_one_of_the_user_and_goes_on_where_it_was() {
        let ModuleAdd {
            test,
            import_id,
            files,
            subscription,
            busy,
        } = ModuleAdd::start();
        // One that the module is still to add.
        let last = files.last().unwrap();
        let own = test.create("own.mp3", b"audio");
        let request = test.request(ALL_MEDIA, &["own.mp3", "module/2000.mp3"]);
        let user_add = test.library.import(request).unwrap();

        let mut seen: Vec<Vec<Value>> = Vec::new();
        drop(busy);
        test.wait_for_imports(&subscription, |imports| {
            seen.push(imports.to_vec());
            imports.is_empty()
        });

        let of_the_user: Vec<&Vec<Value>> = seen
            .iter()
            .filter(|imports| imports.len() == 2 && in_state(imports, "adding"))
            .collect();
        assert!(!of_the_user.is_empty());
        let done = &of_the_user[0][1]["done"];
        assert!(done.as_u64() < Some(files.len() as u64), "{done}");
        for imports in of_the_user {
            assert_eq!(imports[0]["id"], user_add);
            assert_eq!(imports[1]["id"], import_id);
            assert_eq!(imports[1]["state"], "waiting");
            assert_eq!(imports[1]["total"], files.len());
            assert_eq!(&imports[1]["done"], done);
        }
        let after: Vec<&Value> = seen
            .iter()
            .filter(|imports| imports.len() == 1 && imports[0]["done"].as_u64() > done.as_u64())
            .map(|imports| &imports[0])
            .collect();
        assert!(after.iter().all(|progress| progress["state"] == "adding"));
        assert_eq!(after.last().unwrap()["alreadyThere"], 1);
        // The songs of an add stay together.
        let mut expected = files[..files.len() - 1].to_vec();
        expected.extend([last.clone(), own]);
        expected.sort_by(|path, other| path_order(Path::new(path), Path::new(other)));
        let mut added = test.paths_of(ALL_MEDIA);
        assert_eq!(added[..files.len() - 1], files[..files.len() - 1]);
        added.sort_by(|path, other| path_order(Path::new(path), Path::new(other)));
        assert_eq!(added, expected);
        assert_eq!(pending(&test), []);
    }

    /// The add makes way in the middle of a batch: it stops at a file that is new, and has read at
    /// least one before it that the user has already, or that is new too.
    #[test]
    fn songs_that_change_while_an_add_waits_stay_as_the_user_added_them() {
        let half: Vec<usize> = (0..=10 * BATCH_SIZE).step_by(2).collect();
        for of_the_user in [&[], &half[..]] {
            let ModuleAdd {
                test,
                files,
                subscription,
                busy,
                ..
            } = ModuleAdd::with_songs_of_the_user(of_the_user);

            for path in &files {
                fs::write(path, b"other audio").unwrap();
            }
            let request = test.request(ALL_MEDIA, &["module"]);
            test.library.import(request).unwrap();
            drop(busy);
            test.wait_for_imports(&subscription, |imports| {
                assert!(!in_state(imports, "failed"), "{imports:?}");
                imports.is_empty()
            });

            let mut added = test.paths_of(ALL_MEDIA);
            added.sort_by(|path, other| path_order(Path::new(path), Path::new(other)));
            assert_eq!(added, files);
            for path in &files {
                let song = songs::get_by_path(&test.reader, path).unwrap().unwrap();
                assert_eq!(song.file_size, b"other audio".len() as i64, "{path}");
                assert_eq!(song.id, song_id(path, song.file_size, song.file_mtime));
            }
        }
    }

    #[test]
    fn a_file_that_changes_while_an_add_waits_is_added_as_it_is_then() {
        let (module_add, _) = ModuleAdd::start().make_way();
        let ModuleAdd {
            test,
            files,
            subscription,
            busy,
            ..
        } = module_add;
        let last = files.last().unwrap();

        fs::write(last, b"other audio").unwrap();
        drop(busy);
        test.wait_for_imports(&subscription, |imports| imports.is_empty());

        let song = songs::get_by_path(&test.reader, last).unwrap().unwrap();
        assert_eq!(song.file_size, b"other audio".len() as i64);
    }

    #[test]
    fn a_song_whose_file_is_gone_when_the_add_looks_again_stays_as_the_library_has_it() {
        for missing in [false, true] {
            let test = TestLibrary::new();
            let path = test.create("a.mp3", b"audio");
            test.import(test.request(ALL_MEDIA, &["a.mp3"]));
            let song = songs::get_by_path(&test.reader, &path).unwrap().unwrap();
            let id = song.id.clone();
            let set = test
                .writer
                .write(move |conn| songs::set_missing(conn, &id, missing).map(drop));
            wait(set.unwrap()).unwrap();
            fs::remove_file(&path).unwrap();
            let before = FoundFile {
                path,
                size: song.file_size + 1,
                mtime: song.file_mtime,
                root: 0,
            };

            let files = read(&test.library.shared, &[before], 0, true, || false).unwrap();

            assert_eq!(files[0].song_id, song.id);
            assert!(files[0].song.is_none(), "missing: {missing}");
        }
    }

    /// No file of an add is left out, so it is there when its disk comes back.
    #[test]
    fn a_new_file_that_is_gone_when_it_is_read_is_added_also_when_the_add_looks_again() {
        let test = TestLibrary::new();
        for look_again in [false, true] {
            let gone = FoundFile {
                path: test.path("gone.mp3"),
                size: 5,
                mtime: 7,
                root: 0,
            };

            let files = read(&test.library.shared, &[gone], 0, look_again, || false).unwrap();

            let song = files[0].song.as_ref().unwrap();
            assert_eq!(song.title.as_deref(), Some("gone"));
            assert_eq!((song.file_size, song.file_mtime), (5, 7));
        }
    }

    #[test]
    fn stop_ends_an_add_that_made_way_and_the_one_of_the_user_goes_on() {
        let (module_add, user_files) = ModuleAdd::start().make_way();

        module_add
            .test
            .library
            .stop_import(module_add.import_id)
            .unwrap();

        let imports = &module_add.test.library_state()["imports"];
        assert_eq!(imports.as_array().unwrap().len(), 1, "{imports}");
        let added = module_add.added();
        let ModuleAdd {
            test,
            files,
            subscription,
            busy,
            ..
        } = module_add;
        drop(busy);
        test.wait_for_imports(&subscription, |imports| imports.is_empty());
        test.pool.shutdown();
        assert!(added < files.len(), "{added} added");
        let all = [&files[..added], &user_files[..]].concat();
        assert_eq!(test.paths_of(ALL_MEDIA), all);
        assert_eq!(pending(&test), []);
    }

    #[test]
    fn an_add_that_made_way_has_begun_so_dropping_it_lets_it_finish() {
        let (module_add, user_files) = ModuleAdd::start().make_way();
        let ModuleAdd {
            test,
            import_id,
            files,
            subscription,
            busy,
        } = module_add;

        test.library.drop_waiting_import(import_id).unwrap();

        assert!(test.library.has_import(import_id));
        drop(busy);
        test.wait_for_imports(&subscription, |imports| imports.is_empty());
        assert_eq!(test.paths_of(ALL_MEDIA), [files, user_files].concat());
        assert_eq!(pending(&test), []);
    }

    #[test]
    fn after_a_quit_the_add_of_the_user_goes_on_before_the_one_that_made_way() {
        let (module_add, user_files) = ModuleAdd::start().make_way();
        let ModuleAdd {
            mut test,
            import_id,
            files,
            busy,
            ..
        } = module_add;
        let pool = test.pool.clone();
        let quit = thread::spawn(move || pool.shutdown());
        while !test.pool.is_shutting_down() {
            thread::sleep(Duration::from_millis(1));
        }
        drop(busy);
        quit.join().unwrap();
        assert_eq!(pending(&test).len(), 2);

        test.restart();
        let subscription = test.subscribe();
        test.library.continue_imports().unwrap();

        let imports = test.wait_for_imports(&subscription, |imports| in_state(imports, "adding"));
        assert_eq!(imports.len(), 2);
        assert_eq!(imports[1]["id"], import_id);
        test.wait_until_imports_done(&subscription);
        assert_eq!(test.paths_of(ALL_MEDIA), [files, user_files].concat());
        assert_eq!(pending(&test), []);
    }

    #[test]
    fn adds_of_the_user_go_before_every_add_of_a_module_and_both_the_oldest_first() {
        let test = TestLibrary::new();
        let files = ["a", "b", "c", "d"]
            .map(|folder| test.create(&format!("{folder}/{folder}.mp3"), b"audio"));
        let busy = test.read_gate.deck_busy();
        let subscription = test.subscribe();
        let of_modules = ["d", "c"].map(|folder| import_by_module(&test, folder));
        test.wait_for_imports(&subscription, |imports| in_state(imports, "adding"));
        let of_the_user = ["b", "a"].map(|folder| {
            let request = test.request(ALL_MEDIA, &[folder]);
            test.library.import(request).unwrap()
        });

        let imports = test.library_state()["imports"].clone();
        let import_ids: Vec<&Value> = imports
            .as_array()
            .unwrap()
            .iter()
            .map(|progress| &progress["id"])
            .collect();
        assert_eq!(
            json!(import_ids),
            json!([of_the_user[0], of_the_user[1], of_modules[0], of_modules[1]])
        );
        drop(busy);
        test.wait_for_imports(&subscription, |imports| imports.is_empty());

        let [a, b, c, d] = files;
        assert_eq!(test.paths_of(ALL_MEDIA), [b, a, d, c]);
    }

    #[test]
    fn a_dropped_block_stays_together_at_its_spot_across_batches() {
        let test = TestLibrary::new();
        test.add_to_library(&["/m/x.mp3", "/m/y.mp3"]);
        let y = test.entry_ids_of(ALL_MEDIA)[1];
        let files = numbered_files(&test, 2 * BATCH_SIZE + 1);

        test.import(ImportRequest {
            before_entry_id: Some(y),
            ..test.request(ALL_MEDIA, &[""])
        });

        let mut expected = vec!["/m/x.mp3".to_owned()];
        expected.extend(files);
        expected.push("/m/y.mp3".to_owned());
        assert_eq!(test.paths_of(ALL_MEDIA), expected);
    }

    /// x and y in All media, and f0 between them from an add at the line above y that a quit
    /// cut off before f1 and f2. Returns the entries of x, f0 and y, and the paths of f0 to f2.
    fn cut_off_above_y(test: &TestLibrary) -> ([i64; 3], [String; 3]) {
        test.add_to_library(&["/m/x.mp3", "/m/y.mp3"]);
        let files = ["f0.mp3", "f1.mp3", "f2.mp3"].map(|name| test.create(name, b"audio"));
        let y = test.entry_ids_of(ALL_MEDIA)[1];
        test.import(ImportRequest {
            before_entry_id: Some(y),
            ..test.request(ALL_MEDIA, &["f0.mp3"])
        });
        let [x, f0, y] = test.entry_ids_of(ALL_MEDIA)[..] else {
            panic!("three entries");
        };
        save_pending(
            test,
            PendingImport {
                before_entry_id: Some(y),
                last_entry_id: Some(f0),
                done_through: Some(files[0].clone()),
                ..pending_import(ALL_MEDIA, vec![picked(test.path(""), None)])
            },
        );
        ([x, f0, y], files)
    }

    #[test]
    fn the_rest_of_a_cut_off_add_follows_its_last_item_after_a_restart_and_a_drag() {
        let mut test = TestLibrary::new();
        let ([_, f0, _], [f0_path, f1, f2]) = cut_off_above_y(&test);
        test.library
            .move_entries(ALL_MEDIA, &[f0], ALL_MEDIA, 0)
            .unwrap();

        test.restart();
        test.continue_imports();

        assert_eq!(
            test.paths_of(ALL_MEDIA),
            [
                f0_path,
                f1,
                f2,
                "/m/x.mp3".to_owned(),
                "/m/y.mp3".to_owned()
            ]
        );
    }

    #[test]
    fn the_rest_goes_above_the_line_once_the_last_added_item_is_removed() {
        let test = TestLibrary::new();
        let ([_, f0, _], [_, f1, f2]) = cut_off_above_y(&test);
        test.library.remove_entries(ALL_MEDIA, &[f0]).unwrap();

        test.continue_imports();

        assert_eq!(
            test.paths_of(ALL_MEDIA),
            ["/m/x.mp3".to_owned(), f1, f2, "/m/y.mp3".to_owned()]
        );
    }

    #[test]
    fn the_rest_goes_to_the_bottom_once_both_items_of_the_spot_are_removed() {
        let test = TestLibrary::new();
        let ([_, f0, y], [_, f1, f2]) = cut_off_above_y(&test);
        test.add_to_library(&["/m/z.mp3"]);
        test.library.remove_entries(ALL_MEDIA, &[f0, y]).unwrap();

        test.continue_imports();

        assert_eq!(
            test.paths_of(ALL_MEDIA),
            ["/m/x.mp3".to_owned(), "/m/z.mp3".to_owned(), f1, f2]
        );
    }

    #[test]
    fn a_sort_of_the_list_sends_the_rest_of_the_add_to_the_bottom() {
        let test = TestLibrary::new();
        let (_, [f0, f1, f2]) = cut_off_above_y(&test);

        test.library
            .sort(ALL_MEDIA, SortField::Title, SortDirection::Descending)
            .unwrap();
        test.continue_imports();

        assert_eq!(
            test.paths_of(ALL_MEDIA),
            ["/m/y.mp3".to_owned(), "/m/x.mp3".to_owned(), f0, f1, f2]
        );
    }

    #[test]
    fn a_read_that_fails_after_a_batch_was_queued_still_publishes_that_batch() {
        let test = TestLibrary::new();
        let files = numbered_files(&test, BATCH_SIZE + 1);
        let reads = AtomicUsize::new(0);
        // The look-up of the songs of the second batch fails.
        test.library
            .shared
            .reader()
            .authorizer(Some(move |context: AuthContext<'_>| match context.action {
                AuthAction::Read {
                    table_name: "songs",
                    column_name: "file_mtime",
                } if reads.fetch_add(1, Ordering::SeqCst) == 1 => Authorization::Deny,
                _ => Authorization::Allow,
            }))
            .unwrap();
        let subscription = test.subscribe();

        test.library.import(test.request(ALL_MEDIA, &[""])).unwrap();
        let imports = test.wait_for_imports(&subscription, |imports| in_state(imports, "failed"));

        assert_eq!(imports[0]["done"], BATCH_SIZE);
        assert_eq!(test.paths_of(ALL_MEDIA), files[..BATCH_SIZE]);
    }

    #[test]
    fn songs_are_written_in_batches() {
        let commits = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&commits);
        let test = TestLibrary::with_writer_connection(move |conn| {
            conn.commit_hook(Some(move || {
                counted.fetch_add(1, Ordering::SeqCst);
                false
            }))
            .unwrap();
        });
        let files = numbered_files(&test, 2 * BATCH_SIZE + 1);

        test.import_music();

        assert_eq!(test.paths_of(ALL_MEDIA), files);
        // One to save the add, and three batches.
        assert!(commits.load(Ordering::SeqCst) <= 4);
    }

    #[test]
    fn only_two_batches_wait_in_the_writer_queue() {
        let test = TestLibrary::new();
        save_pending(&test, pending_import(ALL_MEDIA, Vec::new()));
        let import = pending(&test).remove(0);
        let (cancel, stop) = (cancel_token(), AtomicBool::new(false));
        let release = test.stall_writer();
        let (queued, wait_for_queued) = mpsc::channel();
        thread::scope(|scope| {
            scope.spawn(|| {
                let halt = Halt {
                    cancel: &cancel,
                    stop: &stop,
                };
                let mut batches = Batches::new(&test.library.shared, &halt, &import);
                for _ in 0..3 {
                    batches.add(Vec::new(), false).unwrap();
                    queued.send(()).unwrap();
                }
                batches.wait_for_commits();
            });
            for _ in 0..2 {
                wait_for_queued
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap();
            }

            assert!(
                wait_for_queued
                    .recv_timeout(Duration::from_millis(200))
                    .is_err()
            );
            drop(release);
            wait_for_queued
                .recv_timeout(Duration::from_secs(5))
                .unwrap();
        });
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_vanishes_while_listing_does_not_cut_the_listing_short() {
        use super::add_entries;

        let test = TestLibrary::new();
        for name in ["a.mp3", "b.mp3", "c.mp3"] {
            test.create(name, b"audio");
        }
        let mut entries = fs::read_dir(&test.music).unwrap();
        let first = entries.next().unwrap().unwrap();
        fs::remove_file(first.path()).unwrap();
        let mut files = Vec::new();

        add_entries(
            std::iter::once(Ok(first)).chain(entries),
            0,
            &mut Vec::new(),
            &mut files,
        );

        assert_eq!(files.len(), 2);
    }
}
