//! Music library: folders and their lists, adding files, checking, locating and deleting their
//! files, and search.

use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};
use streamline_core::pool::BackgroundPool;
use streamline_core::store::Store;
use streamline_db::folder_entries::Sorted;
use streamline_db::folders::{ALL_MEDIA, Folder};
use streamline_db::{Connection, Error, Writer};
use streamline_plugin_api::interfaces;
use tokio::sync::oneshot;

mod add_undo;
mod analyzer;
mod cover_turns;
mod entries;
mod files;
mod folder_undo;
mod folders;
mod import;
mod song_undo;

use add_undo::AddUndo;
use folder_undo::FolderUndo;
use song_undo::SongUndo;

pub use analyzer::{AnalyzeError, Analyzer};
pub use entries::{Spot, Transfer, read_page};
pub use files::{DeleteFailure, DeleteMode, DeleteReport, LocateError, Located};
pub use folder_undo::MissingSongs;
pub use folders::{FolderLine, NameClash, OnNameClash};
pub use import::{FolderClash, ImportError, ImportRequest};
pub use song_undo::UndoneSongs;
pub use streamline_db::GoBackProblem;
pub use streamline_db::folder_entries::{SortDirection, SortField};
pub use streamline_db::pending_imports::{FolderChoice, PickedPath};
pub use streamline_db::song_search::{Item, PAGE_SIZE, SearchPage, SearchQuery};
pub use streamline_media::ReadGate;

/// The library in the store, which plugins read too (`docs/plugins/interfaces.md`): `folders`, the tree without All media, as a list of
/// `{ id, name, children }`, each level in the order the user gave it; `revision`, which goes up
/// on every change of a folder or a list; `undoSortFolderId`, the list whose sort can be undone,
/// if any; `undoFolders`, the last change of folders when that is what can be undone, `sort` or
/// `move`; `undoSongs`, the last change to what is in a list when that is what can be undone:
/// `order`, `move` (to another list), `add`, `remove` or `import`, for files that the user added (at
/// most one of these three is set: there is one Undo, for the last change of any kind); and
/// `imports`, the adds that run or wait, in the order they run, as `{ id, state, total, done, alreadyThere, unreadable }`. Those of the user come
/// before those of modules. `state` is `waiting` (also when it made way for the user, and then it
/// keeps its counts), `adding`, `diskMissing` (tried again at the next start) or `failed` (also
/// tried again at the next start). `total` is null until the files are counted, `alreadyThere` counts
/// the files that were in their list already, and `unreadable` lists the folders under the picked
/// paths that couldn't be read, once the files are counted. The items of the lists are never in
/// the store: read them per page with [`Library::page`]. The event `listsChanged` says which
/// lists changed, as `{ revision, folderIds }`. It comes after the revision that it is about.
/// `folderIds` is null when more than [`MAX_NAMED_LISTS`] changed at once.
pub use streamline_plugin_api::interfaces::LIBRARY as LIBRARY_INTERFACE;

pub use streamline_plugin_api::interfaces::LIBRARY_INSTANCE;

/// The most lists that `listsChanged` names. A song can be in every folder, so removing one can
/// change thousands.
const MAX_NAMED_LISTS: usize = 200;

/// The folders, their lists, and adding files.
///
/// Every change blocks until it is committed, so call it off the async runtime.
pub struct Library {
    shared: Arc<Shared>,
    pool: BackgroundPool,
}

struct Shared {
    reader: Mutex<Connection>,
    writer: Arc<Writer>,
    store: Arc<Store>,
    read_gate: Arc<ReadGate>,
    /// Held from queueing a change until it is published, so changes are counted and published
    /// in the order they commit. Taken before `imports` when both are held. The batches of an add
    /// are queued without it and counted later, so they come with a number from `commits`.
    changes: Mutex<Changes>,
    /// Counts the writes of changes as the writer runs them, which is the order they commit in.
    commits: Arc<AtomicU64>,
    /// The adds that run or wait. Their progress is published while holding this lock, so it
    /// reaches the store in order.
    imports: Mutex<import::Imports>,
    /// The checks of files that wait. Never held while taking another lock.
    checks: Mutex<files::Checks>,
}

impl Shared {
    fn imports(&self) -> MutexGuard<'_, import::Imports> {
        self.imports.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn checks(&self) -> MutexGuard<'_, files::Checks> {
        self.checks.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn reader(&self) -> MutexGuard<'_, Connection> {
        self.reader.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn changes(&self) -> MutexGuard<'_, Changes> {
        self.changes.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// See [`Library::change`].
    fn change<T: Send + 'static>(
        &self,
        write: impl FnOnce(&Connection) -> Result<Changed<T>, Error> + Send + 'static,
    ) -> Result<T, Error> {
        self.change_in(&mut self.changes(), write)
    }

    /// As [`Library::change`], for a caller that holds the changes: no other change comes between
    /// what it read of them and this one.
    fn change_in<T: Send + 'static>(
        &self,
        changes: &mut Changes,
        write: impl FnOnce(&Connection) -> Result<Changed<T>, Error> + Send + 'static,
    ) -> Result<T, Error> {
        let (sender, written) = oneshot::channel();
        let commits = Arc::clone(&self.commits);
        let committed = self.writer.write(move |conn| {
            let commit = next_commit(&commits);
            let _ = sender.send((commit, write(conn)?));
            Ok(())
        })?;
        committed
            .blocking_recv()
            .map_err(|_| Error::WriterStopped)??;
        let (
            commit,
            Changed {
                value,
                lists,
                tree,
                undo,
            },
        ) = written.blocking_recv().map_err(|_| Error::WriterStopped)?;
        let fields = changes.record(commit, undo, &lists, tree.as_deref());
        if !fields.is_empty() {
            self.store
                .publish(LIBRARY_INSTANCE, LIBRARY_INTERFACE, fields)
                .expect("the library fields match the library interface");
        }
        self.say_which_changed(changes, lists);
        Ok(value)
    }

    /// Call it after the fields of the change are published, with the changes still held.
    fn say_which_changed(&self, changes: &Changes, mut lists: Vec<String>) {
        lists.sort_unstable();
        lists.dedup();
        if lists.is_empty() {
            return;
        }
        let folder_ids = (lists.len() <= MAX_NAMED_LISTS).then_some(lists);
        let payload = json!({"revision": changes.revision, "folderIds": folder_ids});
        self.store
            .emit(LIBRARY_INSTANCE, LIBRARY_INTERFACE, "listsChanged", payload)
            .expect("the library interface has the event");
    }
}

/// The number of the write that runs now. Call it on the writer thread.
fn next_commit(commits: &AtomicU64) -> u64 {
    commits.fetch_add(1, Ordering::Relaxed) + 1
}

#[derive(Default)]
struct Changes {
    revision: u64,
    sort_undo: Option<SortUndo>,
    /// The commit that set `sort_undo`.
    sort_undo_commit: u64,
    /// Set only while `sort_undo` is not: there is one Undo.
    folder_undo: Option<Arc<FolderUndo>>,
    /// Set only while the other two are not.
    song_undo: Option<Arc<SongUndo>>,
    /// Set only while the other three are not.
    add_undo: Option<Arc<AddUndo>>,
    /// The adds of the user that take the Undo once they bring something: those since the last change
    /// that can be undone. A change after them keeps the Undo, also when they go on.
    adds_to_undo: BTreeSet<i64>,
    /// The commit of the newest tree that was counted.
    tree_commit: u64,
}

/// The order of the last sorted list before and after the sort.
struct SortUndo {
    folder_id: String,
    sorted: Arc<Sorted>,
}

/// What a change did, next to its result.
struct Changed<T> {
    value: T,
    /// The folders whose lists changed.
    lists: Vec<String>,
    /// The folder tree after the change, when the change made a new one.
    tree: Option<Vec<Folder>>,
    undo: UndoChange,
}

enum UndoChange {
    Keep,
    /// The lists hold the same items in the same order, and only what they show of an item
    /// changed, so the undo of a sort stays.
    Stay,
    Set(SortUndo),
    /// Forgets this sort, unless another sort came after it.
    Clear(Arc<Sorted>),
    /// A change of folders, which replaces the change that could be undone.
    SetFolders(Arc<FolderUndo>),
    /// Forgets the last change of folders.
    ClearFolders,
    /// A change to what is in a list, which replaces the change that could be undone, or goes on with
    /// it when both are of one row of key presses.
    SetSongs(SongUndo),
    /// Forgets the last change to what is in a list.
    ClearSongs,
    /// The user asked for this add.
    AddAsked(i64),
    /// This add brought something. When it is one of the user, it replaces the change that could be
    /// undone.
    AddBrought(i64),
    /// An add that made or moved folders right away, which replaces the change that could be undone.
    SetAdd(AddUndo),
    /// Forgets the last add.
    ClearAdd,
}

impl<T> Changed<T> {
    fn lists(value: T, lists: Vec<String>) -> Self {
        Self {
            value,
            lists,
            tree: None,
            undo: UndoChange::Keep,
        }
    }

    /// A change of what the lists show of their items: the items and their order stay.
    fn details(value: T, lists: Vec<String>) -> Self {
        Self {
            undo: UndoChange::Stay,
            ..Self::lists(value, lists)
        }
    }

    /// Reads the tree after the change, on the writer's connection.
    fn tree(conn: &Connection, value: T, lists: Vec<String>) -> Result<Self, Error> {
        Ok(Self {
            tree: Some(streamline_db::folders::list(conn)?),
            ..Self::lists(value, lists)
        })
    }
}

impl Changes {
    /// Counts a committed change, and returns the store fields it changed. A change is counted
    /// in the order of its `commit`, but the batch of an add can be counted after a change that
    /// committed behind it. That batch can't have changed what the later change set: it leaves
    /// that sort's undo alone, and its tree is older than the one that is counted already.
    fn record(
        &mut self,
        commit: u64,
        undo_change: UndoChange,
        lists: &[String],
        tree: Option<&[Folder]>,
    ) -> Map<String, Value> {
        let tree = tree.filter(|_| commit > self.tree_commit);
        if tree.is_some() {
            self.tree_commit = commit;
        }
        let undo_before = (
            self.undo_folder_id(),
            self.undo_folders(),
            self.undo_songs(),
        );
        if let Some(FolderUndo::Sort { parent_id, sorted }) = self.folder_undo.as_deref()
            && tree.is_some_and(|tree| !level_is(tree, parent_id.as_deref(), &sorted.after))
        {
            self.folder_undo = None;
        }
        if let Some(undo) = &self.sort_undo {
            let list_changed = commit > self.sort_undo_commit
                && !matches!(undo_change, UndoChange::Stay)
                && lists.contains(&undo.folder_id);
            let folder_gone = tree.is_some_and(|tree| {
                undo.folder_id != ALL_MEDIA
                    && !tree.iter().any(|folder| folder.id == undo.folder_id)
            });
            if list_changed || folder_gone {
                self.sort_undo = None;
            }
        }
        match undo_change {
            UndoChange::Keep | UndoChange::Stay => {}
            UndoChange::Set(undo) => {
                self.forget_undo();
                self.sort_undo = Some(undo);
                self.sort_undo_commit = commit;
            }
            UndoChange::SetFolders(undo) => {
                self.forget_undo();
                self.folder_undo = Some(undo);
            }
            UndoChange::ClearFolders => self.folder_undo = None,
            UndoChange::SetSongs(undo) => {
                let undo = undo.going_on_from(self.song_undo.as_deref());
                self.forget_undo();
                self.song_undo = Some(Arc::new(undo));
            }
            UndoChange::ClearSongs => self.song_undo = None,
            UndoChange::AddAsked(import_id) => {
                self.adds_to_undo.insert(import_id);
            }
            UndoChange::AddBrought(import_id) => {
                if self.adds_to_undo.contains(&import_id) {
                    let later_adds = self.adds_to_undo.split_off(&(import_id + 1));
                    self.forget_undo();
                    self.add_undo = Some(Arc::new(AddUndo::new(import_id)));
                    self.adds_to_undo = later_adds;
                }
            }
            UndoChange::SetAdd(undo) => {
                self.forget_undo();
                self.add_undo = Some(Arc::new(undo));
            }
            UndoChange::ClearAdd => self.add_undo = None,
            UndoChange::Clear(sorted) => {
                if self
                    .sort_undo
                    .as_ref()
                    .is_some_and(|undo| Arc::ptr_eq(&undo.sorted, &sorted))
                {
                    self.sort_undo = None;
                }
            }
        }
        let mut fields = Map::new();
        if !lists.is_empty() || tree.is_some() {
            self.revision += 1;
            fields.insert("revision".to_owned(), self.revision.into());
        }
        if let Some(tree) = tree {
            fields.insert("folders".to_owned(), tree_json(tree));
        }
        let undo_after = (
            self.undo_folder_id(),
            self.undo_folders(),
            self.undo_songs(),
        );
        if undo_after.0 != undo_before.0 {
            fields.insert("undoSortFolderId".to_owned(), undo_after.0.into());
        }
        if undo_after.1 != undo_before.1 {
            fields.insert("undoFolders".to_owned(), undo_after.1.into());
        }
        if undo_after.2 != undo_before.2 {
            fields.insert("undoSongs".to_owned(), undo_after.2.into());
        }
        fields
    }

    /// For the change that comes in its place.
    fn forget_undo(&mut self) {
        self.sort_undo = None;
        self.folder_undo = None;
        self.song_undo = None;
        self.add_undo = None;
        self.adds_to_undo.clear();
    }

    fn undo_folder_id(&self) -> Option<String> {
        self.sort_undo.as_ref().map(|undo| undo.folder_id.clone())
    }

    fn undo_folders(&self) -> Option<&'static str> {
        self.folder_undo.as_ref().map(|undo| undo.name())
    }

    fn undo_songs(&self) -> Option<&'static str> {
        let add = self.add_undo.as_ref().map(|_| "import");
        self.song_undo.as_ref().map(|undo| undo.name()).or(add)
    }

    /// The adds that Undo is for, or can be for later.
    fn undoable_adds(&self) -> Vec<i64> {
        let last_add = self.add_undo.as_ref().map(|undo| undo.import_id);
        self.adds_to_undo.iter().copied().chain(last_add).collect()
    }
}

/// Whether the folders directly in `parent_id` are these, in this order.
fn level_is(folders: &[Folder], parent_id: Option<&str>, order: &[String]) -> bool {
    folders
        .iter()
        .filter(|folder| folder.parent_id.as_deref() == parent_id)
        .map(|folder| &folder.id)
        .eq(order)
}

/// The folders as nested `{ id, name, children }`, each level in the order of `folders`.
fn tree_json(folders: &[Folder]) -> Value {
    let mut children: HashMap<Option<&str>, Vec<&Folder>> = HashMap::new();
    for folder in folders {
        children
            .entry(folder.parent_id.as_deref())
            .or_default()
            .push(folder);
    }
    fn nodes(children: &HashMap<Option<&str>, Vec<&Folder>>, parent_id: Option<&str>) -> Value {
        children
            .get(&parent_id)
            .into_iter()
            .flatten()
            .map(|folder| {
                json!({
                    "id": folder.id,
                    "name": folder.name,
                    "children": nodes(children, Some(&folder.id)),
                })
            })
            .collect()
    }
    nodes(&children, None)
}

impl Library {
    /// `reader` is a connection of its own to the database the writer writes to. Nothing is in the
    /// store until [`Library::publish`]. Adds that a quit cut off wait for
    /// [`Library::continue_imports`].
    pub fn new(
        reader: Connection,
        writer: Arc<Writer>,
        store: Arc<Store>,
        pool: BackgroundPool,
        read_gate: Arc<ReadGate>,
    ) -> Self {
        store.register_interface(LIBRARY_INTERFACE, interfaces::library());
        Self {
            shared: Arc::new(Shared {
                reader: Mutex::new(reader),
                writer,
                store,
                read_gate,
                changes: Mutex::new(Changes::default()),
                imports: Mutex::new(import::Imports::default()),
                checks: Mutex::new(files::Checks::default()),
                commits: Arc::default(),
            }),
            pool,
        }
    }

    /// Puts the library in the store. Call it once, when others can send it commands: they wait for
    /// this. A command can still come in just before it, so this has what changed until now.
    pub fn publish(&self) -> Result<(), Error> {
        let changes = self.shared.changes();
        let tree = streamline_db::folders::list(&self.reader())?;
        let mut fields = Map::new();
        fields.insert("folders".to_owned(), tree_json(&tree));
        fields.insert("revision".to_owned(), changes.revision.into());
        let undo = (
            changes.undo_folder_id(),
            changes.undo_folders(),
            changes.undo_songs(),
        );
        fields.insert("undoSortFolderId".to_owned(), undo.0.into());
        fields.insert("undoFolders".to_owned(), undo.1.into());
        fields.insert("undoSongs".to_owned(), undo.2.into());
        import::publish(&self.shared, &self.shared.imports(), fields);
        Ok(())
    }

    /// Runs one write on the writer and waits until it is committed. Then counts the change in
    /// the revision, forgets the sort its list had, and publishes it. A full writer queue
    /// refuses it with [`Error::WriterFull`], and a failed write changes nothing.
    fn change<T: Send + 'static>(
        &self,
        write: impl FnOnce(&Connection) -> Result<Changed<T>, Error> + Send + 'static,
    ) -> Result<T, Error> {
        self.shared.change(write)
    }

    fn reader(&self) -> MutexGuard<'_, Connection> {
        self.shared.reader()
    }
}

/// Search terms past this many are left out, so the query stays within what SQLite accepts.
const MAX_SEARCH_TERMS: usize = 20;

/// Search terms are cut to this many characters.
const MAX_SEARCH_TERM_CHARS: usize = 100;

fn now_millis() -> i64 {
    millis(SystemTime::now())
}

fn millis(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as i64)
}

#[cfg(test)]
mod testing {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::mpsc;
    use std::thread;
    use std::time::{Duration, Instant};

    use serde_json::{Map, Value};
    use streamline_core::pool::BackgroundPool;
    use streamline_core::store::{QUEUE_CAPACITY, Store, StoreMessage, Subscription};
    use streamline_db::folders::ALL_MEDIA;
    use streamline_db::{Connection, Error, Writer, folder_entries, songs};
    use tempfile::TempDir;
    use tokio::sync::oneshot;

    use crate::{
        ImportRequest, LIBRARY_INSTANCE, LIBRARY_INTERFACE, Library, PickedPath, ReadGate,
    };

    /// Only for what hangs. Adds run at low priority, so on a busy machine they take a while.
    const WAIT: Duration = Duration::from_secs(60);

    /// The state of `interface` for `instance` as the subscription sees it: its snapshot, then
    /// every patch that came after.
    pub fn state_seen_by(
        subscription: &Subscription,
        instance: &str,
        interface: &str,
    ) -> Option<Map<String, Value>> {
        let mut state = None;
        for message in block_on(subscription.messages()) {
            match message {
                StoreMessage::Snapshot { entries, .. } => {
                    state = entries
                        .into_iter()
                        .find(|entry| entry.instance == instance && entry.interface == interface)
                        .map(|entry| entry.state);
                }
                StoreMessage::Patch {
                    instance: patched,
                    interface: patched_interface,
                    changes,
                    ..
                } if patched == instance && patched_interface == interface => {
                    state.get_or_insert_default().extend(changes);
                }
                StoreMessage::Removed {
                    instance: removed,
                    interface: removed_interface,
                    ..
                } if removed == instance && removed_interface == interface => state = None,
                _ => {}
            }
        }
        state
    }

    pub struct TestLibrary {
        pub library: Library,
        pub pool: BackgroundPool,
        pub writer: Arc<Writer>,
        pub store: Arc<Store>,
        pub read_gate: Arc<ReadGate>,
        pub reader: Connection,
        pub music: PathBuf,
        dir: TempDir,
    }

    struct Started {
        library: Library,
        pool: BackgroundPool,
        writer: Arc<Writer>,
        store: Arc<Store>,
        read_gate: Arc<ReadGate>,
    }

    /// `prepare` gets the writer's connection before the writer starts.
    fn start(db_path: &Path, prepare: impl FnOnce(&mut Connection)) -> Started {
        let mut writer_connection = streamline_db::open(db_path).unwrap();
        prepare(&mut writer_connection);
        let writer = Arc::new(Writer::spawn(writer_connection));
        let store = Arc::new(Store::new(1));
        let read_gate = Arc::new(ReadGate::new());
        let pool = BackgroundPool::new();
        let library = Library::new(
            streamline_db::open(db_path).unwrap(),
            Arc::clone(&writer),
            Arc::clone(&store),
            pool.clone(),
            Arc::clone(&read_gate),
        );
        library.publish().unwrap();
        Started {
            library,
            pool,
            writer,
            store,
            read_gate,
        }
    }

    impl TestLibrary {
        pub fn new() -> Self {
            Self::with_writer_connection(|_| {})
        }

        /// `prepare` gets the writer's connection before the writer starts.
        pub fn with_writer_connection(prepare: impl FnOnce(&mut Connection)) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let db_path = dir.path().join("streamline.db");
            let started = start(&db_path, prepare);
            let music = dir.path().join("music");
            fs::create_dir(&music).unwrap();
            Self {
                library: started.library,
                pool: started.pool,
                writer: started.writer,
                store: started.store,
                read_gate: started.read_gate,
                reader: streamline_db::open(&db_path).unwrap(),
                music,
                dir,
            }
        }

        /// Quits as the app does, with its background jobs first, and starts again on the same
        /// database.
        pub fn restart(&mut self) {
            self.pool.shutdown();
            let started = start(&self.dir.path().join("streamline.db"), |_| {});
            self.library = started.library;
            self.pool = started.pool;
            self.writer = started.writer;
            self.store = started.store;
            self.read_gate = started.read_gate;
        }

        /// The path of `relative_path`, parts split by `/`, under the music folder. Joined part
        /// by part, so on Windows it has no `/` in it, as the paths from listing a folder.
        pub fn path(&self, relative_path: &str) -> String {
            relative_path
                .split('/')
                .fold(self.music.clone(), |path, part| path.join(part))
                .into_os_string()
                .into_string()
                .unwrap()
        }

        /// Creates a file under the music folder, with any folders it is in.
        pub fn create(&self, relative_path: &str, contents: &[u8]) -> String {
            let path = self.path(relative_path);
            fs::create_dir_all(Path::new(&path).parent().unwrap()).unwrap();
            fs::write(&path, contents).unwrap();
            path
        }

        /// Waits until no check of files runs or waits.
        pub fn wait_until_checks_done(&self) {
            let deadline = Instant::now() + WAIT;
            while !self.library.shared.checks().is_idle() {
                assert!(Instant::now() < deadline, "the checks did not finish");
                thread::sleep(Duration::from_millis(2));
            }
        }

        pub fn subscribe(&self) -> Subscription {
            self.store.subscribe(QUEUE_CAPACITY)
        }

        /// An add of these paths under the music folder to the bottom of the list, without
        /// the checkbox and without choices.
        pub fn request(&self, target_folder_id: &str, relative_paths: &[&str]) -> ImportRequest {
            ImportRequest {
                by_module: false,
                target_folder_id: target_folder_id.to_owned(),
                before_entry_id: None,
                keep_subfolders: false,
                as_folders: false,
                folder_line: None,
                paths: relative_paths
                    .iter()
                    .map(|relative_path| PickedPath {
                        path: self.path(relative_path),
                        choice: None,
                    })
                    .collect(),
            }
        }

        /// As [`TestLibrary::request`], for an add that leaves the undo alone.
        pub fn request_by_module(
            &self,
            target_folder_id: &str,
            relative_paths: &[&str],
        ) -> ImportRequest {
            ImportRequest {
                by_module: true,
                ..self.request(target_folder_id, relative_paths)
            }
        }

        /// Adds the files and returns once every add is done, with the last progress the add
        /// published.
        pub fn import(&self, request: ImportRequest) -> Value {
            let subscription = self.subscribe();
            let import_id = self.library.import(request).unwrap();
            self.wait_until_imports_done(&subscription)
                .into_iter()
                .find(|progress| progress["id"] == import_id)
                .expect("the add published its progress")
        }

        /// Adds the whole music folder to the bottom of All media, and returns once it is done.
        pub fn import_music(&self) -> Value {
            self.import(self.request(ALL_MEDIA, &[""]))
        }

        /// Goes on with the adds a quit cut off, and returns once every add is done.
        pub fn continue_imports(&self) {
            let subscription = self.subscribe();
            self.library.continue_imports().unwrap();
            self.wait_until_imports_done(&subscription);
        }

        /// Waits until the list of adds in the store was not empty and then is, and returns the
        /// last progress of each add.
        pub fn wait_until_imports_done(&self, subscription: &Subscription) -> Vec<Value> {
            let mut last: Vec<Value> = Vec::new();
            self.wait_for_imports(subscription, |imports| {
                if imports.is_empty() {
                    return !last.is_empty();
                }
                for progress in imports {
                    last.retain(|seen| seen["id"] != progress["id"]);
                    last.push(progress.clone());
                }
                false
            });
            last
        }

        /// Waits until the library publishes a list of adds for which `reached` holds, and
        /// returns that list. The snapshot a subscription starts with counts too.
        pub fn wait_for_imports(
            &self,
            subscription: &Subscription,
            mut reached: impl FnMut(&[Value]) -> bool,
        ) -> Vec<Value> {
            block_on(async {
                loop {
                    for message in subscription.messages().await {
                        let imports = match message {
                            StoreMessage::Patch {
                                instance,
                                mut changes,
                                ..
                            } if instance == LIBRARY_INSTANCE => changes.remove("imports"),
                            StoreMessage::Snapshot { entries, .. } => entries
                                .into_iter()
                                .find(|entry| entry.instance == LIBRARY_INSTANCE)
                                .and_then(|mut entry| entry.state.remove("imports")),
                            _ => None,
                        };
                        if let Some(Value::Array(imports)) = imports
                            && reached(&imports)
                        {
                            return imports;
                        }
                    }
                }
            })
        }

        /// Stalls the writer until the returned sender is dropped.
        pub fn stall_writer(&self) -> mpsc::Sender<()> {
            let (started, wait_for_start) = mpsc::channel();
            let (release, wait_for_release) = mpsc::channel();
            self.writer
                .write(move |_| {
                    let _ = started.send(());
                    let _ = wait_for_release.recv();
                    Ok(())
                })
                .unwrap();
            wait_for_start.recv().unwrap();
            release
        }

        /// Fills the writer queue behind a stalled writer, until [`FullQueue::release`].
        pub fn fill_writer_queue(&self) -> FullQueue {
            let stall = self.stall_writer();
            let mut last = None;
            while let Ok(committed) = self.writer.write(|_| Ok(())) {
                last = Some(committed);
            }
            FullQueue {
                stall,
                last: last.expect("the queue has room for a write"),
            }
        }

        /// The state of `interface` for `instance` in the store.
        pub fn state(&self, instance: &str, interface: &str) -> Option<Map<String, Value>> {
            state_seen_by(&self.subscribe(), instance, interface)
        }

        /// The library state in the store.
        pub fn library_state(&self) -> Map<String, Value> {
            self.state(LIBRARY_INSTANCE, LIBRARY_INTERFACE)
                .expect("the library publishes its state")
        }

        /// Adds a song for each path, titled after its file name, to the bottom of All media,
        /// and returns their ids.
        pub fn add_to_library(&self, paths: &[&str]) -> Vec<String> {
            let song_ids: Vec<String> = paths
                .iter()
                .map(|path| {
                    let title = path.rsplit('/').next().unwrap();
                    self.add_song(path, title);
                    streamline_db::song_id(path, 1, 1)
                })
                .collect();
            let added = song_ids.clone();
            self.write(move |conn| {
                let length = folder_entries::count(conn, ALL_MEDIA)?;
                folder_entries::insert(conn, ALL_MEDIA, length, &added).map(drop)
            });
            song_ids
        }

        /// The paths of the songs in the folder's list, in order.
        pub fn paths_of(&self, folder_id: &str) -> Vec<String> {
            self.reader
                .prepare(
                    "SELECT songs.path FROM folder_entries JOIN songs ON songs.id = song_id
                     WHERE folder_id = ?1 ORDER BY position",
                )
                .unwrap()
                .query_map([folder_id], |row| row.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap()
        }

        /// The entry ids of the folder's list, in order.
        pub fn entry_ids_of(&self, folder_id: &str) -> Vec<i64> {
            folder_entries::list(&self.reader, folder_id, 0, u32::MAX)
                .unwrap()
                .into_iter()
                .map(|entry| entry.id)
                .collect()
        }

        /// Adds a song with a title and no other tags, as adding a tagged file would.
        pub fn add_song(&self, path: &str, title: &str) {
            let song = songs::Song {
                id: streamline_db::song_id(path, 1, 1),
                path: path.to_owned(),
                file_size: 1,
                file_mtime: 1,
                title: Some(title.to_owned()),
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
            self.write(move |conn| songs::upsert(conn, &song));
        }

        pub fn song(&self, path: &str) -> Option<songs::Song> {
            songs::get_by_path(&self.reader, path).unwrap()
        }

        pub fn song_count(&self) -> usize {
            self.reader
                .query_row("SELECT COUNT(*) FROM songs", [], |row| row.get::<_, i64>(0))
                .unwrap() as usize
        }

        /// Runs a write on the writer and waits until it is committed.
        pub fn write(&self, write: impl FnOnce(&Connection) -> Result<(), Error> + Send + 'static) {
            wait(self.writer.write(write).unwrap()).unwrap();
        }
    }

    pub struct FullQueue {
        stall: mpsc::Sender<()>,
        last: oneshot::Receiver<Result<(), Error>>,
    }

    impl FullQueue {
        /// Lets the writer go on, and waits until the queue is empty.
        pub fn release(self) {
            drop(self.stall);
            wait(self.last).unwrap();
        }
    }

    pub fn wait(receiver: oneshot::Receiver<Result<(), Error>>) -> Result<(), Error> {
        receiver.blocking_recv().unwrap()
    }

    pub fn block_on<T>(future: impl Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
            .block_on(async { tokio::time::timeout(WAIT, future).await })
            .expect("timed out")
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use streamline_core::store::{StoreMessage, Subscription};
    use streamline_db::folders::ALL_MEDIA;

    use crate::testing::{TestLibrary, block_on, state_seen_by};
    use crate::{
        LIBRARY_INSTANCE, LIBRARY_INTERFACE, MAX_NAMED_LISTS, OnNameClash, SortDirection, SortField,
    };

    #[test]
    fn a_new_library_publishes_its_tree_at_revision_0() {
        let test = TestLibrary::new();

        let state = test.library_state();

        assert_eq!(state["folders"], json!([]));
        assert_eq!(state["revision"], json!(0));
        assert_eq!(state["undoSortFolderId"], Value::Null);
        assert_eq!(state["undoFolders"], Value::Null);
        assert_eq!(state["undoSongs"], Value::Null);
        assert_eq!(state["imports"], json!([]));
    }

    #[test]
    fn the_tree_is_nested_and_each_level_is_in_the_order_the_folders_were_made() {
        let test = TestLibrary::new();
        let shows = test.library.create_folder(None, "Shows").unwrap();
        let hour_10 = test.library.create_folder(Some(&shows), "Hour 10").unwrap();
        let hour_2 = test.library.create_folder(Some(&shows), "Hour 2").unwrap();
        let jingles = test
            .library
            .create_folder(Some(&hour_2), "Jingles")
            .unwrap();
        let ads = test.library.create_folder(None, "Ads").unwrap();

        let state = test.library_state();

        assert_eq!(
            state["folders"],
            json!([
                { "id": shows, "name": "Shows", "children": [
                    { "id": hour_10, "name": "Hour 10", "children": [] },
                    { "id": hour_2, "name": "Hour 2", "children": [
                        { "id": jingles, "name": "Jingles", "children": [] },
                    ] },
                ] },
                { "id": ads, "name": "Ads", "children": [] },
            ])
        );
    }

    #[test]
    fn the_revision_goes_up_on_every_change_and_not_on_a_refused_one() {
        let test = TestLibrary::new();
        let songs = test.add_to_library(&["/m/a.mp3"]);
        let revision = || test.library_state()["revision"].as_u64().unwrap();

        let pop = test.library.create_folder(None, "Pop").unwrap();
        assert_eq!(revision(), 1);
        test.library.add_entries(&pop, 0, &songs).unwrap();
        assert_eq!(revision(), 2);
        assert!(test.library.create_folder(None, "pop").is_err());
        assert_eq!(revision(), 2);
        test.library.delete_folder(&pop).unwrap();
        assert_eq!(revision(), 3);
    }

    /// The payloads of `listsChanged`, each with the revision that the state had before it.
    fn list_changes(subscription: &Subscription) -> Vec<(Value, Value)> {
        let mut revision = Value::Null;
        let mut changes = Vec::new();
        for message in block_on(subscription.messages()) {
            match message {
                StoreMessage::Patch { changes, .. } => {
                    revision = changes.get("revision").cloned().unwrap_or(revision);
                }
                StoreMessage::Event { event, payload, .. } if event == "listsChanged" => {
                    changes.push((revision.clone(), payload));
                }
                _ => {}
            }
        }
        changes
    }

    /// Commands can come in just before it.
    #[test]
    fn publishing_the_library_keeps_what_changed_before() {
        let test = TestLibrary::new();
        test.create("a.mp3", b"audio");
        let songs = test.add_to_library(&["/m/a.mp3", "/m/b.mp3"]);
        let pop = test.library.create_folder(None, "Pop").unwrap();
        test.library.add_entries(&pop, 0, &songs).unwrap();
        let (title, descending) = (SortField::Title, SortDirection::Descending);
        test.library.sort(&pop, title, descending).unwrap();
        let _busy = test.read_gate.deck_busy();
        let subscription = test.subscribe();
        let request = test.request(ALL_MEDIA, &["a.mp3"]);
        let import_id = test.library.import(request).unwrap();
        test.wait_for_imports(&subscription, |imports| {
            imports.iter().any(|import| import["state"] == "adding")
        });
        let before = test.library_state();

        test.library.publish().unwrap();

        assert_eq!(test.library_state(), before);
        assert_eq!(before["undoSortFolderId"], json!(pop));
        assert_eq!(before["imports"][0]["id"], json!(import_id));
        assert!(before["revision"].as_u64() > Some(0));
    }

    #[test]
    fn an_event_names_the_lists_that_changed_after_their_revision_is_in_the_state() {
        let test = TestLibrary::new();
        let songs = test.add_to_library(&["/m/a.mp3", "/m/b.mp3"]);
        let pop = test.library.create_folder(None, "Pop").unwrap();
        let rock = test.library.create_folder(None, "Rock").unwrap();
        let subscription = test.subscribe();

        // A folder that comes, goes or gets another name changes no list.
        test.library
            .rename_folder(&rock, "Metal", OnNameClash::Refuse)
            .unwrap();
        test.library.add_entries(&pop, 0, &songs).unwrap();
        test.library.remove_from_library(&songs[..1]).unwrap();
        test.library.remove_from_library(&songs[..1]).unwrap();

        let mut both = [pop.clone(), ALL_MEDIA.to_owned()];
        both.sort();
        assert_eq!(
            list_changes(&subscription),
            [
                (json!(4), json!({"revision": 4, "folderIds": [pop]})),
                (json!(5), json!({"revision": 5, "folderIds": both})),
            ]
        );
    }

    #[test]
    fn an_add_names_the_lists_that_its_songs_go_to() {
        let test = TestLibrary::new();
        test.create("a.mp3", b"not really audio");
        let pop = test.library.create_folder(None, "Pop").unwrap();
        let subscription = test.subscribe();

        test.import(test.request(&pop, &["a.mp3"]));

        let changes = list_changes(&subscription);
        let mut both = [pop, ALL_MEDIA.to_owned()];
        both.sort();
        assert_eq!(changes.len(), 1, "{changes:?}");
        assert_eq!(changes[0].1["folderIds"], json!(both));
        assert_eq!(changes[0].0, changes[0].1["revision"]);
    }

    #[test]
    fn an_event_names_no_lists_when_there_are_too_many() {
        let test = TestLibrary::new();
        let songs = test.add_to_library(&["/m/a.mp3"]);
        for number in 0..MAX_NAMED_LISTS {
            let folder = test.library.create_folder(None, &number.to_string());
            test.library
                .add_entries(&folder.unwrap(), 0, &songs)
                .unwrap();
        }
        let subscription = test.subscribe();

        test.library.remove_from_library(&songs).unwrap();

        let changes = list_changes(&subscription);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].1["folderIds"], Value::Null);
    }

    #[test]
    fn the_state_includes_the_patches_that_came_after_the_snapshot() {
        let test = TestLibrary::new();
        let subscription = test.subscribe();
        test.library.create_folder(None, "Pop").unwrap();

        let state = state_seen_by(&subscription, LIBRARY_INSTANCE, LIBRARY_INTERFACE).unwrap();

        assert_eq!(state["revision"], json!(1));
    }
}
