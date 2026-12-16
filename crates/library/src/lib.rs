//! Music library: folders, scanning and search.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};
use streamline_core::pool::{BackgroundPool, JobHandle, Lane, QueueFull};
use streamline_core::store::{FieldType, InterfaceSchema, Store};
use streamline_db::song_search::{self, SearchPage, SearchQuery};
use streamline_db::{Connection, Error, Writer, library_folders};
use tokio::sync::oneshot;

mod analyzer;
mod scanner;

pub use analyzer::{AnalyzeError, Analyzer};
pub use scanner::SCAN_INTERFACE;
pub use streamline_media::ReadGate;

/// The library of the `host` instance: `folders` has the paths it scans, in the order they were
/// added, and `revision` changes whenever a search may find other songs than before.
pub const LIBRARY_INTERFACE: &str = "streamline:library@1";

/// Why [`Library::add_folder`] or [`Library::rescan`] failed.
#[derive(Debug, thiserror::Error)]
pub enum FolderError {
    #[error(transparent)]
    Database(#[from] Error),
    /// The folder is saved. Its scan can be started with [`Library::scan`], and starts by itself
    /// the next time the library opens.
    #[error("the folder is saved, but its scan cannot start: {0}")]
    ScanRefused(#[from] QueueFull),
}

/// The library folders and their scans.
pub struct Library {
    shared: Arc<Shared>,
    pool: BackgroundPool,
    /// The `library_folders` table. Locked while a folder is added, scanned again or removed, so
    /// the list that is published last is the one the table has, and no scan starts for a folder
    /// that is on its way out.
    folders: tokio::sync::Mutex<Vec<String>>,
}

struct Shared {
    reader: Mutex<Connection>,
    writer: Arc<Writer>,
    store: Arc<Store>,
    read_gate: Arc<ReadGate>,
    /// The scan of each folder. Scans publish their progress while holding this lock, so a
    /// cancelled scan never publishes after the cancel.
    scans: Mutex<HashMap<String, JobHandle<()>>>,
    revision: AtomicU64,
}

impl Shared {
    fn publish(&self, field: &str, value: Value) {
        self.store
            .publish(
                "host",
                LIBRARY_INTERFACE,
                Map::from_iter([(field.to_owned(), value)]),
            )
            .expect("the fields match the library interface");
    }

    fn songs_changed(&self) {
        let revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
        self.publish("revision", revision.into());
    }

    fn scans(&self) -> MutexGuard<'_, HashMap<String, JobHandle<()>>> {
        self.scans.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Library {
    /// Publishes the saved folders, and scans the ones whose last scan didn't get to its end, such
    /// as when the app quit. `reader` is a connection of its own to the database the writer writes
    /// to.
    pub fn new(
        reader: Connection,
        writer: Arc<Writer>,
        store: Arc<Store>,
        pool: BackgroundPool,
        read_gate: Arc<ReadGate>,
    ) -> Result<Self, Error> {
        store.register_interface(SCAN_INTERFACE, scanner::schema());
        store.register_interface(
            LIBRARY_INTERFACE,
            InterfaceSchema::new()
                .field("folders", FieldType::Json)
                .field("revision", FieldType::Number),
        );
        let folders = library_folders::list(&reader)?;
        let unfinished = library_folders::list_unfinished(&reader)?;
        let shared = Arc::new(Shared {
            reader: Mutex::new(reader),
            writer,
            store,
            read_gate,
            scans: Mutex::new(HashMap::new()),
            revision: AtomicU64::new(0),
        });
        shared.publish("folders", json!(folders));
        shared.publish("revision", json!(0));
        let library = Self {
            shared,
            pool,
            folders: tokio::sync::Mutex::new(folders),
        };
        for folder in unfinished {
            if let Err(err) = library.scan(&folder) {
                tracing::warn!(%err, "an unfinished library scan cannot start");
            }
        }
        Ok(library)
    }

    /// Saves the folder, and once that is committed, starts scanning it. A folder that is already
    /// there is only scanned again.
    pub async fn add_folder(&self, folder: &str) -> Result<(), FolderError> {
        let mut folders = self.folders.lock().await;
        let path = folder.to_owned();
        let added_at = now_millis();
        let saved = self
            .shared
            .writer
            .write(move |conn| library_folders::add(conn, &path, added_at))?;
        committed(saved).await?;
        if !folders.iter().any(|known| known == folder) {
            folders.push(folder.to_owned());
            self.shared.publish("folders", json!(*folders));
        }
        self.scan(folder)?;
        Ok(())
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

    /// Scans a folder of the library again, see [`Library::scan`]. False when it isn't one, which
    /// it no longer is while it is being removed.
    pub async fn rescan(&self, folder: &str) -> Result<bool, FolderError> {
        let folders = self.folders.lock().await;
        if !folders.iter().any(|known| known == folder) {
            return Ok(false);
        }
        let path = folder.to_owned();
        let saved = self
            .shared
            .writer
            .write(move |conn| library_folders::set_scan_finished(conn, &path, false))?;
        committed(saved).await?;
        self.scan(folder)?;
        Ok(true)
    }

    /// Cancels the folder's scan and forgets the folder. Search no longer finds its songs, see
    /// [`library_folders::remove`].
    pub async fn remove_folder(&self, folder: &str) -> Result<(), Error> {
        let mut folders = self.folders.lock().await;
        {
            let mut scans = self.shared.scans();
            if let Some(running) = scans.remove(folder) {
                running.cancel();
            }
            self.shared.store.remove(folder, SCAN_INTERFACE);
        }
        let path = folder.to_owned();
        let removed = self
            .shared
            .writer
            .write(move |conn| library_folders::remove(conn, &path))?;
        committed(removed).await?;
        folders.retain(|known| known != folder);
        self.shared.publish("folders", json!(*folders));
        self.shared.songs_changed();
        Ok(())
    }

    /// The songs that match the query, as [`song_search::search`] finds them. It reads on the
    /// library's read connection, never the writer's, so it works while a scan runs and while
    /// the writer is busy.
    ///
    /// Text past [`MAX_SEARCH_TERMS`] terms of [`MAX_SEARCH_TERM_CHARS`] characters is left out.
    pub fn search(&self, query: &SearchQuery) -> Result<SearchPage, Error> {
        let text = query
            .text
            .split_whitespace()
            .take(MAX_SEARCH_TERMS)
            .map(|term| term.chars().take(MAX_SEARCH_TERM_CHARS).collect::<String>())
            .collect::<Vec<_>>()
            .join(" ");
        let query = SearchQuery {
            text,
            ..query.clone()
        };
        let reader = self
            .shared
            .reader
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        song_search::search(&reader, &query)
    }
}

/// Search terms past this many are left out, so the query stays within what SQLite accepts.
const MAX_SEARCH_TERMS: usize = 20;

/// Search terms are cut to this many characters.
const MAX_SEARCH_TERM_CHARS: usize = 100;

async fn committed(write: oneshot::Receiver<Result<(), Error>>) -> Result<(), Error> {
    write.await.map_err(|_| Error::WriterStopped)?
}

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
    use streamline_db::{Connection, Error, Writer, songs};
    use tempfile::TempDir;
    use tokio::sync::oneshot;

    use crate::{LIBRARY_INTERFACE, Library, ReadGate, SCAN_INTERFACE};

    const WAIT: Duration = Duration::from_secs(10);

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
                dir,
            }
        }

        /// Quits and starts the app again, on the same database. The subscription is from before
        /// the library opened.
        pub fn restart(&mut self) -> Subscription {
            self.pool.shutdown();
            self.pool = BackgroundPool::new();
            self.store = Arc::new(Store::new(1));
            let subscription = self.subscribe();
            self.library = Library::new(
                streamline_db::open(&self.dir.path().join("streamline.db")).unwrap(),
                Arc::clone(&self.writer),
                Arc::clone(&self.store),
                self.pool.clone(),
                Arc::clone(&self.read_gate),
            )
            .unwrap();
            subscription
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

        /// The scan state of the music folder in the store.
        pub fn scan_state(&self) -> Option<Map<String, Value>> {
            self.state(self.folder(), SCAN_INTERFACE)
        }

        /// The state of the library in the store: its folders and the revision of its songs.
        pub fn library_state(&self) -> Map<String, Value> {
            self.state("host", LIBRARY_INTERFACE).unwrap()
        }

        fn state(&self, instance: &str, interface: &str) -> Option<Map<String, Value>> {
            let subscription = self.subscribe();
            // A scan that runs may have sent more messages since.
            let first = block_on(subscription.messages()).into_iter().next();
            let Some(StoreMessage::Snapshot { entries, .. }) = first else {
                panic!("a new subscription starts with a snapshot");
            };
            entries
                .into_iter()
                .find(|entry| entry.instance == instance && entry.interface == interface)
                .map(|entry| entry.state)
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
    use std::fs;
    use std::path::Path;
    use std::thread;
    use std::time::Duration;

    use serde_json::{Value, json};
    use streamline_core::pool::{Lane, QueueFull};
    use streamline_core::store::StoreMessage;
    use streamline_db::library_folders;
    use streamline_db::song_search::{SearchPage, SearchQuery, SortDirection, SortField};

    use crate::testing::{TestLibrary, block_on, wait};
    use crate::{FolderError, LIBRARY_INTERFACE, MAX_SEARCH_TERMS};

    fn search_all() -> SearchQuery {
        SearchQuery {
            text: String::new(),
            sort: SortField::Title,
            direction: SortDirection::Ascending,
            offset: 0,
            limit: 100,
        }
    }

    fn titles(page: &SearchPage) -> Vec<&str> {
        page.songs
            .iter()
            .map(|song| song.title.as_deref().unwrap())
            .collect()
    }

    #[test]
    fn adding_a_folder_saves_it_and_scans_it() {
        let test = TestLibrary::new();
        let song = test.create("a.mp3", b"not really audio");
        let subscription = test.subscribe();

        block_on(test.library.add_folder(test.folder())).unwrap();
        test.wait_for_scan(&subscription);

        assert_eq!(
            library_folders::list(&test.reader).unwrap(),
            [test.folder()]
        );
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
    fn a_folder_is_saved_when_its_scan_is_refused() {
        let test = TestLibrary::new();
        let places: Vec<_> = (0..Lane::Bulk.queue_limit())
            .map(|_| test.pool.reserve(Lane::Bulk).unwrap())
            .collect();

        let added = block_on(test.library.add_folder(test.folder()));

        assert!(matches!(added, Err(FolderError::ScanRefused(QueueFull))));
        assert_eq!(
            library_folders::list(&test.reader).unwrap(),
            [test.folder()]
        );
        assert_eq!(test.scan_state(), None);
        drop(places);
        let subscription = test.subscribe();
        test.library.scan(test.folder()).unwrap();
        test.wait_for_scan(&subscription);
    }

    #[test]
    fn a_folder_that_fails_to_save_is_reported_and_not_scanned() {
        let test = TestLibrary::with_writer_connection(|conn| {
            conn.execute_batch(
                "CREATE TRIGGER no_folders BEFORE INSERT ON library_folders
                 BEGIN SELECT RAISE(ABORT, 'no folders'); END",
            )
            .unwrap();
        });
        test.create("a.mp3", b"audio");

        let added = block_on(test.library.add_folder(test.folder()));
        // Long enough for a scan that was started anyway to publish its state.
        thread::sleep(Duration::from_millis(200));

        assert!(added.is_err());
        assert_eq!(test.scan_state(), None);
        assert_eq!(test.song_count(), 0);
    }

    #[test]
    fn removing_a_folder_mid_scan_cancels_the_scan() {
        let test = TestLibrary::new();
        test.create("a.mp3", b"a");
        test.create("rock/b.flac", b"b");
        // The scan waits for the deck before it reads the folder.
        let busy = test.read_gate.deck_busy();
        block_on(test.library.add_folder(test.folder())).unwrap();

        block_on(test.library.remove_folder(test.folder())).unwrap();
        drop(busy);
        wait(test.writer.write(|_| Ok(())).unwrap()).unwrap();
        // Long enough for a scan of two files that was not cancelled to finish.
        thread::sleep(Duration::from_millis(300));

        assert_eq!(test.song_count(), 0);
        assert!(library_folders::list(&test.reader).unwrap().is_empty());
        assert_eq!(test.scan_state(), None);
    }

    #[test]
    fn the_store_lists_the_folders_in_the_order_they_were_added() {
        let test = TestLibrary::new();
        let other = test.music.join("other");
        let other = other.to_str().unwrap();
        assert_eq!(test.library_state()["folders"], json!([]));

        block_on(test.library.add_folder(test.folder())).unwrap();
        block_on(test.library.add_folder(other)).unwrap();
        block_on(test.library.add_folder(test.folder())).unwrap();
        assert_eq!(
            test.library_state()["folders"],
            json!([test.folder(), other])
        );

        block_on(test.library.remove_folder(test.folder())).unwrap();
        assert_eq!(test.library_state()["folders"], json!([other]));
    }

    #[test]
    fn the_library_opens_with_the_folders_of_last_time() {
        let test = TestLibrary::with_writer_connection(|conn| {
            library_folders::add(conn, "/music", 1).unwrap();
        });

        assert_eq!(test.library_state()["folders"], json!(["/music"]));
    }

    #[test]
    fn only_a_folder_of_the_library_is_scanned_again() {
        let test = TestLibrary::new();
        let subscription = test.subscribe();
        block_on(test.library.add_folder(test.folder())).unwrap();
        test.wait_for_scan(&subscription);
        let song = test.create("new.mp3", b"audio");

        let subscription = test.subscribe();
        assert!(block_on(test.library.rescan(test.folder())).unwrap());
        test.wait_for_scan(&subscription);
        assert!(test.song(&song).is_some());

        assert!(!block_on(test.library.rescan("/elsewhere")).unwrap());
        block_on(test.library.remove_folder(test.folder())).unwrap();
        assert!(!block_on(test.library.rescan(test.folder())).unwrap());
        assert_eq!(test.scan_state(), None);
    }

    #[test]
    fn a_scan_the_app_quits_on_finishes_at_the_next_start() {
        let mut test = TestLibrary::new();
        let song = test.create("a.mp3", b"audio");
        // The scan waits for the deck before it reads the folder.
        let busy = test.read_gate.deck_busy();
        let subscription = test.subscribe();
        block_on(test.library.add_folder(test.folder())).unwrap();
        test.wait_for_scanning(&subscription, true);
        thread::scope(|scope| {
            scope.spawn(|| test.pool.shutdown());
            while !test.pool.is_shutting_down() {
                thread::yield_now();
            }
            drop(busy);
        });
        assert!(test.song(&song).is_none());

        let subscription = test.restart();

        test.wait_for_scan(&subscription);
        assert!(test.song(&song).is_some());
    }

    #[test]
    fn a_folder_that_waits_to_be_scanned_again_when_the_app_quits_is_scanned_at_the_next_start() {
        let mut test = TestLibrary::new();
        let subscription = test.subscribe();
        block_on(test.library.add_folder(test.folder())).unwrap();
        test.wait_for_scan(&subscription);
        let song = test.create("new.mp3", b"audio");
        test.pool.shutdown();
        assert!(block_on(test.library.rescan(test.folder())).unwrap());

        let subscription = test.restart();

        test.wait_for_scan(&subscription);
        assert!(test.song(&song).is_some());
    }

    #[test]
    fn a_folder_whose_scan_finished_is_left_alone_at_the_next_start() {
        let mut test = TestLibrary::new();
        let subscription = test.subscribe();
        block_on(test.library.add_folder(test.folder())).unwrap();
        test.wait_for_scan(&subscription);
        let song = test.create("new.mp3", b"audio");

        test.restart();
        // Long enough for a scan that was started anyway to add the song.
        thread::sleep(Duration::from_millis(200));

        assert_eq!(test.scan_state(), None);
        assert!(test.song(&song).is_none());
        assert_eq!(test.library_state()["folders"], json!([test.folder()]));
    }

    #[test]
    fn a_folder_that_could_not_be_read_is_scanned_at_the_next_start() {
        let mut test = TestLibrary::new();
        fs::remove_dir(&test.music).unwrap();
        let subscription = test.subscribe();
        block_on(test.library.add_folder(test.folder())).unwrap();
        test.wait_for_scan(&subscription);
        let song = test.create("a.mp3", b"audio");

        let subscription = test.restart();

        test.wait_for_scan(&subscription);
        assert!(test.song(&song).is_some());
    }

    #[test]
    fn songs_that_could_not_be_saved_are_scanned_at_the_next_start() {
        let mut test = TestLibrary::with_writer_connection(|conn| {
            conn.execute_batch(
                "CREATE TRIGGER no_songs BEFORE INSERT ON songs
                 BEGIN SELECT RAISE(ABORT, 'no songs'); END",
            )
            .unwrap();
        });
        let song = test.create("a.mp3", b"audio");
        let subscription = test.subscribe();
        block_on(test.library.add_folder(test.folder())).unwrap();
        test.wait_for_scan(&subscription);
        test.write(|conn| Ok(conn.execute_batch("DROP TRIGGER no_songs")?));
        assert!(test.song(&song).is_none());

        let subscription = test.restart();

        test.wait_for_scan(&subscription);
        assert!(test.song(&song).is_some());
    }

    #[test]
    fn the_revision_changes_after_a_scan_and_after_a_removal() {
        let test = TestLibrary::new();
        let revision = || test.library_state()["revision"].clone();
        let at_start = revision();

        test.scan();
        let after_a_scan = revision();
        block_on(test.library.remove_folder(test.folder())).unwrap();

        assert_ne!(after_a_scan, at_start);
        assert_ne!(revision(), after_a_scan);
    }

    #[test]
    fn a_scan_that_says_it_is_done_has_already_said_that_the_songs_changed() {
        let test = TestLibrary::new();
        let subscription = test.subscribe();

        test.library.scan(test.folder()).unwrap();

        let has_new_revision = block_on(async {
            let mut has_new_revision = false;
            loop {
                for message in subscription.messages().await {
                    let StoreMessage::Patch {
                        interface, changes, ..
                    } = message
                    else {
                        continue;
                    };
                    has_new_revision |= interface == LIBRARY_INTERFACE;
                    if changes.get("scanning") == Some(&Value::Bool(false)) {
                        return has_new_revision;
                    }
                }
            }
        });
        assert!(has_new_revision);
    }

    #[test]
    fn the_songs_of_a_removed_folder_are_gone_from_search_until_the_folder_is_back() {
        let test = TestLibrary::new();
        let song = test.create("a.mp3", b"audio");
        let subscription = test.subscribe();
        block_on(test.library.add_folder(test.folder())).unwrap();
        test.wait_for_scan(&subscription);
        assert_eq!(test.library.search(&search_all()).unwrap().total, 1);

        block_on(test.library.remove_folder(test.folder())).unwrap();

        assert_eq!(test.library.search(&search_all()).unwrap().total, 0);
        assert!(Path::new(&song).exists());

        let subscription = test.subscribe();
        block_on(test.library.add_folder(test.folder())).unwrap();
        test.wait_for_scan(&subscription);
        assert_eq!(test.library.search(&search_all()).unwrap().total, 1);
    }

    #[test]
    fn search_works_while_a_scan_is_running_and_the_writer_is_busy() {
        let test = TestLibrary::new();
        test.add_song("/old/a.mp3", "Old Song");
        test.create("new.mp3", b"audio");
        // The scan waits for the deck before it reads the folder.
        let busy = test.read_gate.deck_busy();
        let subscription = test.subscribe();
        block_on(test.library.add_folder(test.folder())).unwrap();
        test.wait_for_scanning(&subscription, true);
        let stalled = test.stall_writer();

        let during = test.library.search(&search_all()).unwrap();

        assert_eq!(test.scan_state().unwrap()["scanning"], Value::Bool(true));
        assert_eq!(titles(&during), ["Old Song"]);
        drop(stalled);
        drop(busy);
        test.wait_for_scan(&subscription);
        let after = test.library.search(&search_all()).unwrap();
        assert_eq!(after.total, 2);
        assert_eq!(titles(&after), ["new", "Old Song"]);
    }

    #[test]
    fn search_text_that_is_too_long_is_cut_instead_of_refused() {
        let test = TestLibrary::new();
        test.add_song("/a.mp3", "Song");
        let many_terms = SearchQuery {
            text: "song ".repeat(2_000),
            ..search_all()
        };
        let long_term = SearchQuery {
            text: "x".repeat(100_000),
            ..search_all()
        };
        let late_term = SearchQuery {
            text: format!("{} nothing", "song ".repeat(MAX_SEARCH_TERMS)),
            ..search_all()
        };

        assert_eq!(test.library.search(&many_terms).unwrap().total, 1);
        assert_eq!(test.library.search(&long_term).unwrap().total, 0);
        // The terms past the limit are left out.
        assert_eq!(test.library.search(&late_term).unwrap().total, 1);
    }
}
