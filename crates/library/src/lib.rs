//! Music library: folders and their lists, adding files, and search.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};
use streamline_core::pool::{BackgroundPool, JobHandle, Lane, QueueFull};
use streamline_core::store::{FieldType, InterfaceSchema, Store};
use streamline_db::folder_entries::Sorted;
use streamline_db::folders::{ALL_MEDIA, Folder};
use streamline_db::{Connection, Error, Writer};
use tokio::sync::oneshot;

mod analyzer;
mod entries;
mod folders;
mod scanner;

pub use analyzer::{AnalyzeError, Analyzer};
pub use folders::OnNameClash;
pub use scanner::SCAN_INTERFACE;
pub use streamline_db::folder_entries::{SortDirection, SortField};
pub use streamline_db::song_search::{Item, PAGE_SIZE, SearchPage, SearchQuery};
pub use streamline_media::ReadGate;

/// The library in the store: `folders`, the tree without All media, as a list of
/// `{ id, name, children }` in name order; `revision`, which goes up on every change of a folder
/// or a list; and `undoSortFolderId`, the list whose sort can be undone, if any. The items of the
/// lists are never in the store: read them per page with [`Library::page`].
pub const LIBRARY_INTERFACE: &str = "streamline:library@1";

/// The one instance of [`LIBRARY_INTERFACE`].
pub const LIBRARY_INSTANCE: &str = "library";

/// The folders, their lists and the scans.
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
    /// The scan of each folder. Scans publish their progress while holding this lock, so a
    /// cancelled scan never publishes after the cancel.
    scans: Mutex<HashMap<String, JobHandle<()>>>,
    /// Held from queueing a change until it is published, so changes are counted and published
    /// in the order they commit.
    changes: Mutex<Changes>,
}

impl Shared {
    fn scans(&self) -> MutexGuard<'_, HashMap<String, JobHandle<()>>> {
        self.scans.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn changes(&self) -> MutexGuard<'_, Changes> {
        self.changes.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Default)]
struct Changes {
    revision: u64,
    sort_undo: Option<SortUndo>,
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
    Set(SortUndo),
    /// Forgets this sort, unless another sort came after it.
    Clear(Arc<Sorted>),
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

    /// Reads the tree after the change, on the writer's connection.
    fn tree(conn: &Connection, value: T, lists: Vec<String>) -> Result<Self, Error> {
        Ok(Self {
            tree: Some(streamline_db::folders::list(conn)?),
            ..Self::lists(value, lists)
        })
    }
}

impl Changes {
    /// Counts a committed change, and returns the store fields it changed.
    fn record(
        &mut self,
        undo: UndoChange,
        lists: &[String],
        tree: Option<&[Folder]>,
    ) -> Map<String, Value> {
        let undo_before = self.undo_folder_id();
        if let Some(undo) = &self.sort_undo {
            let list_changed = lists.contains(&undo.folder_id);
            let folder_gone = tree.is_some_and(|tree| {
                undo.folder_id != ALL_MEDIA
                    && !tree.iter().any(|folder| folder.id == undo.folder_id)
            });
            if list_changed || folder_gone {
                self.sort_undo = None;
            }
        }
        match undo {
            UndoChange::Keep => {}
            UndoChange::Set(undo) => self.sort_undo = Some(undo),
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
        let undo_after = self.undo_folder_id();
        if undo_after != undo_before {
            fields.insert("undoSortFolderId".to_owned(), undo_after.into());
        }
        fields
    }

    fn undo_folder_id(&self) -> Option<String> {
        self.sort_undo.as_ref().map(|undo| undo.folder_id.clone())
    }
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

fn schema() -> InterfaceSchema {
    InterfaceSchema::new()
        .field("folders", FieldType::Json)
        .field("revision", FieldType::Number)
        .field("undoSortFolderId", FieldType::String)
}

impl Library {
    /// `reader` is a connection of its own to the database the writer writes to. Publishes the
    /// folder tree.
    pub fn new(
        reader: Connection,
        writer: Arc<Writer>,
        store: Arc<Store>,
        pool: BackgroundPool,
        read_gate: Arc<ReadGate>,
    ) -> Result<Self, Error> {
        store.register_interface(SCAN_INTERFACE, scanner::schema());
        store.register_interface(LIBRARY_INTERFACE, schema());
        let tree = streamline_db::folders::list(&reader)?;
        let mut fields = Map::new();
        fields.insert("folders".to_owned(), tree_json(&tree));
        fields.insert("revision".to_owned(), 0.into());
        fields.insert("undoSortFolderId".to_owned(), Value::Null);
        store
            .publish(LIBRARY_INSTANCE, LIBRARY_INTERFACE, fields)
            .expect("the library fields match the library interface");
        Ok(Self {
            shared: Arc::new(Shared {
                reader: Mutex::new(reader),
                writer,
                store,
                read_gate,
                scans: Mutex::new(HashMap::new()),
                changes: Mutex::new(Changes::default()),
            }),
            pool,
        })
    }

    /// Scans the folder on the background pool, with its progress in the store under
    /// [`SCAN_INTERFACE`] and the folder as the instance. A running scan of the same folder
    /// is cancelled once the new one has a place in the queue. When the queue is full the scan
    /// is refused with [`QueueFull`], and the running scan carries on.
    pub fn scan(&self, folder: &str) -> Result<(), QueueFull> {
        let mut scans = self.shared.scans();
        let place = self.pool.reserve(Lane::Bulk)?;
        if let Some(running) = scans.remove(folder) {
            running.cancel();
        }
        let shared = Arc::clone(&self.shared);
        let job_folder = folder.to_owned();
        let job = place.submit(folder, move |cancel| {
            scanner::scan(&shared, &job_folder, cancel)
        });
        scans.insert(folder.to_owned(), job);
        Ok(())
    }

    /// Runs one write on the writer and waits until it is committed. Then counts the change in
    /// the revision, forgets the sort its list had, and publishes it. A full writer queue
    /// refuses it with [`Error::WriterFull`], and a failed write changes nothing.
    fn change<T: Send + 'static>(
        &self,
        write: impl FnOnce(&Connection) -> Result<Changed<T>, Error> + Send + 'static,
    ) -> Result<T, Error> {
        let mut changes = self.shared.changes();
        let (sender, written) = oneshot::channel();
        let committed = self.shared.writer.write(move |conn| {
            let _ = sender.send(write(conn)?);
            Ok(())
        })?;
        committed
            .blocking_recv()
            .map_err(|_| Error::WriterStopped)??;
        let Changed {
            value,
            lists,
            tree,
            undo,
        } = written.blocking_recv().map_err(|_| Error::WriterStopped)?;
        let fields = changes.record(undo, &lists, tree.as_deref());
        if !fields.is_empty() {
            self.shared
                .store
                .publish(LIBRARY_INSTANCE, LIBRARY_INTERFACE, fields)
                .expect("the library fields match the library interface");
        }
        Ok(value)
    }

    fn reader(&self) -> MutexGuard<'_, Connection> {
        self.shared
            .reader
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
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
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::mpsc;
    use std::time::Duration;

    use serde_json::{Map, Value};
    use streamline_core::pool::BackgroundPool;
    use streamline_core::store::{QUEUE_CAPACITY, Store, StoreMessage, Subscription};
    use streamline_db::folders::ALL_MEDIA;
    use streamline_db::{Connection, Error, Writer, folder_entries, songs};
    use tempfile::TempDir;
    use tokio::sync::oneshot;

    use crate::{LIBRARY_INSTANCE, LIBRARY_INTERFACE, Library, ReadGate, SCAN_INTERFACE};

    const WAIT: Duration = Duration::from_secs(10);

    pub struct TestLibrary {
        pub library: Library,
        pub pool: BackgroundPool,
        pub writer: Arc<Writer>,
        pub store: Arc<Store>,
        pub read_gate: Arc<ReadGate>,
        pub reader: Connection,
        pub music: PathBuf,
        _dir: TempDir,
    }

    impl TestLibrary {
        pub fn new() -> Self {
            Self::with_writer_connection(|_| {})
        }

        /// `prepare` gets the writer's connection before the writer starts.
        pub fn with_writer_connection(prepare: impl FnOnce(&mut Connection)) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let db_path = dir.path().join("streamline.db");
            let mut writer_connection = streamline_db::open(&db_path).unwrap();
            prepare(&mut writer_connection);
            let writer = Arc::new(Writer::spawn(writer_connection));
            let store = Arc::new(Store::new(1));
            let read_gate = Arc::new(ReadGate::new());
            let pool = BackgroundPool::new();
            let library = Library::new(
                streamline_db::open(&db_path).unwrap(),
                Arc::clone(&writer),
                Arc::clone(&store),
                pool.clone(),
                Arc::clone(&read_gate),
            )
            .unwrap();
            let music = dir.path().join("music");
            fs::create_dir(&music).unwrap();
            Self {
                library,
                pool,
                writer,
                store,
                read_gate,
                reader: streamline_db::open(&db_path).unwrap(),
                music,
                _dir: dir,
            }
        }

        pub fn folder(&self) -> &str {
            self.music.to_str().unwrap()
        }

        /// Creates a file under the music folder, with any folders it is in.
        pub fn create(&self, relative_path: &str, contents: &[u8]) -> String {
            let path = self.music.join(relative_path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, contents).unwrap();
            path.into_os_string().into_string().unwrap()
        }

        pub fn subscribe(&self) -> Subscription {
            self.store.subscribe(QUEUE_CAPACITY)
        }

        /// Scans the music folder and returns once the scan is done.
        pub fn scan(&self) {
            let subscription = self.subscribe();
            self.library.scan(self.folder()).unwrap();
            self.wait_for_scan(&subscription);
        }

        /// Waits until the scan of the music folder publishes that it is done, and returns
        /// the patches it published.
        pub fn wait_for_scan(&self, subscription: &Subscription) -> Vec<Map<String, Value>> {
            self.wait_for_scanning(subscription, false)
        }

        /// Waits until the scan of the music folder publishes `scanning`, and returns the
        /// patches it published.
        pub fn wait_for_scanning(
            &self,
            subscription: &Subscription,
            scanning: bool,
        ) -> Vec<Map<String, Value>> {
            let folder = self.folder();
            let mut patches = Vec::new();
            block_on(async {
                loop {
                    for message in subscription.messages().await {
                        if let StoreMessage::Patch {
                            instance, changes, ..
                        } = message
                            && instance == folder
                        {
                            let reached = changes.get("scanning") == Some(&Value::Bool(scanning));
                            patches.push(changes);
                            if reached {
                                return;
                            }
                        }
                    }
                }
            });
            patches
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
            let subscription = self.subscribe();
            let mut messages = block_on(subscription.messages());
            let Some(StoreMessage::Snapshot { entries, .. }) = messages.pop() else {
                panic!("a new subscription starts with a snapshot");
            };
            entries
                .into_iter()
                .find(|entry| entry.instance == instance && entry.interface == interface)
                .map(|entry| entry.state)
        }

        /// The scan state of the music folder in the store.
        pub fn scan_state(&self) -> Option<Map<String, Value>> {
            self.state(self.folder(), SCAN_INTERFACE)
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

        /// Adds a song with a title and no other tags, as a scan of a tagged file would.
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
    use streamline_core::pool::{Lane, QueueFull};

    use crate::testing::TestLibrary;

    #[test]
    fn scanning_a_folder_adds_its_songs() {
        let test = TestLibrary::new();
        let song = test.create("a.mp3", b"not really audio");
        let subscription = test.subscribe();

        test.library.scan(test.folder()).unwrap();
        test.wait_for_scan(&subscription);

        assert!(test.song(&song).is_some());
    }

    #[test]
    fn a_full_queue_refuses_a_scan_and_the_running_scan_of_the_folder_carries_on() {
        let test = TestLibrary::new();
        let song = test.create("a.mp3", b"audio");
        // The scan waits for the deck before it reads the folder.
        let busy = test.read_gate.deck_busy();
        let subscription = test.subscribe();
        test.library.scan(test.folder()).unwrap();
        test.wait_for_scanning(&subscription, true);
        let places: Vec<_> = (0..Lane::Bulk.queue_limit())
            .map(|_| test.pool.reserve(Lane::Bulk).unwrap())
            .collect();

        let refused = test.library.scan(test.folder());

        assert_eq!(refused, Err(QueueFull));
        drop(places);
        drop(busy);
        test.wait_for_scan(&subscription);
        assert!(test.song(&song).is_some());
    }

    #[test]
    fn a_new_library_publishes_its_tree_at_revision_0() {
        let test = TestLibrary::new();

        let state = test.library_state();

        assert_eq!(state["folders"], json!([]));
        assert_eq!(state["revision"], json!(0));
        assert_eq!(state["undoSortFolderId"], Value::Null);
    }

    #[test]
    fn the_tree_is_nested_and_each_level_is_in_name_order() {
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
                { "id": ads, "name": "Ads", "children": [] },
                { "id": shows, "name": "Shows", "children": [
                    { "id": hour_2, "name": "Hour 2", "children": [
                        { "id": jingles, "name": "Jingles", "children": [] },
                    ] },
                    { "id": hour_10, "name": "Hour 10", "children": [] },
                ] },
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
}
