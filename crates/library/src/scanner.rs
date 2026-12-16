//! Scans a library folder: counts its supported files first, then reads the new and changed
//! ones and writes them in batches through the DB writer.

use std::collections::{HashMap, VecDeque};
use std::fs::{self, DirEntry};
use std::io;
use std::mem;
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError};
use std::thread;
use std::time::Duration;

use serde_json::Value;
use streamline_core::pool::CancelToken;
use streamline_core::store::{FieldType, InterfaceSchema};
use streamline_db::songs::{self, Song};
use streamline_db::{Connection, Error, Writer, library_folders, song_id};
use streamline_media::read_metadata;
use tokio::sync::oneshot;

use crate::{ReadGate, Shared, millis, now_millis};

/// The scan progress of one folder; the folder is the instance. `scanned` is live.
pub const SCAN_INTERFACE: &str = "streamline:library-scan@1";

/// The extensions the decoders play.
const SUPPORTED_EXTENSIONS: [&str; 7] = ["mp3", "aac", "m4a", "flac", "ogg", "opus", "wav"];

/// Songs per write. One write is one commit.
const BATCH_SIZE: usize = 200;

/// Writes of one scan that wait in the writer queue. The scan reads on once one is committed.
const BATCHES_IN_FLIGHT: usize = 2;

const FIRST_RETRY: Duration = Duration::from_millis(10);
const LAST_RETRY: Duration = Duration::from_secs(1);

type Committed = oneshot::Receiver<Result<(), Error>>;

pub(crate) fn schema() -> InterfaceSchema {
    InterfaceSchema::new()
        .field("scanning", FieldType::Bool)
        .field("total", FieldType::Number)
        .live_field("scanned", FieldType::Number)
}

pub(crate) fn scan(shared: &Shared, folder: &str, cancel: &CancelToken) {
    if let Err(err) = run(shared, folder, cancel) {
        tracing::warn!(%err, folder, "library scan stopped");
    }
    // Before `scanning` is false, so whoever sees that the scan is done also knows of its songs.
    if !cancel.is_cancelled() {
        shared.songs_changed();
    }
    publish(shared, folder, cancel, [("scanning", false.into())]);
}

/// Returns early once cancelled. Publishing is a no-op from then on.
fn run(shared: &Shared, folder: &str, cancel: &CancelToken) -> Result<(), Error> {
    publish(
        shared,
        folder,
        cancel,
        [
            ("scanning", true.into()),
            ("total", Value::Null),
            ("scanned", 0.into()),
        ],
    );
    let walk = walk(Path::new(folder), &shared.read_gate, cancel);
    publish(shared, folder, cancel, [("total", walk.files.len().into())]);
    let mut batches = Batches {
        writer: &shared.writer,
        cancel,
        folder,
        in_flight: VecDeque::new(),
        all_committed: true,
    };
    // The writes of a scan that was cancelled for this one must be committed before reading.
    batches.flush()?;
    let mut known = known_songs(shared, folder)?;

    let added_at = now_millis();
    let mut batch = Vec::new();
    for (index, file) in walk.files.into_iter().enumerate() {
        if cancel.is_cancelled() {
            return Ok(());
        }
        let unchanged = known
            .remove(&file.path)
            .is_some_and(|song| song == (file.size, file.mtime, false));
        if !unchanged {
            batch.push(song(file, added_at, &shared.read_gate));
        }
        if batch.len() == BATCH_SIZE {
            batches.upsert(mem::take(&mut batch))?;
        }
        publish(shared, folder, cancel, [("scanned", (index + 1).into())]);
    }
    if !batch.is_empty() {
        batches.upsert(batch)?;
    }
    // A folder that couldn't be read is no proof that its files are gone.
    if walk.complete && !cancel.is_cancelled() {
        let gone: Vec<String> = known
            .into_iter()
            .filter(|(_, (_, _, missing))| !missing)
            .map(|(path, _)| path)
            .collect();
        for paths in gone.chunks(BATCH_SIZE) {
            batches.mark_missing(paths.into())?;
        }
    }
    batches.wait_for_commits();
    // A folder that isn't there, such as one on a disk that isn't plugged in, or songs that
    // couldn't be saved are for the next start to try again.
    if walk.is_folder_read && batches.all_committed {
        batches.finish()?;
    }
    Ok(())
}

struct FoundFile {
    path: String,
    size: i64,
    mtime: i64,
}

struct Walk {
    files: Vec<FoundFile>,
    /// False when the scanned folder itself couldn't be read.
    is_folder_read: bool,
    /// False when a folder couldn't be read.
    complete: bool,
}

fn walk(folder: &Path, read_gate: &ReadGate, cancel: &CancelToken) -> Walk {
    let mut walk = Walk {
        files: Vec::new(),
        is_folder_read: false,
        complete: true,
    };
    let mut folders = vec![folder.to_path_buf()];
    while let Some(folder) = folders.pop() {
        if cancel.is_cancelled() {
            break;
        }
        match read_gate.read(|| list(&folder, &mut folders, &mut walk)) {
            // The scanned folder comes first, and the others are only known from reading it.
            Ok(()) => walk.is_folder_read = true,
            Err(err) => {
                tracing::warn!(%err, ?folder, "library scan skipped a folder it can't read");
                walk.complete = false;
            }
        }
    }
    walk
}

/// Adds the subfolders and supported files of `folder`. Symlinks are skipped.
fn list(folder: &Path, folders: &mut Vec<PathBuf>, walk: &mut Walk) -> io::Result<()> {
    add_entries(fs::read_dir(folder)?, folders, walk);
    Ok(())
}

/// An entry that vanished while listing is skipped. Any other entry that can't be read leaves
/// the walk incomplete, and the entries after it are still listed.
fn add_entries(
    entries: impl Iterator<Item = io::Result<DirEntry>>,
    folders: &mut Vec<PathBuf>,
    walk: &mut Walk,
) {
    for entry in entries {
        if let Err(err) = entry.and_then(|entry| add_entry(&entry, folders, &mut walk.files))
            && err.kind() != io::ErrorKind::NotFound
        {
            tracing::warn!(%err, "library scan skipped an entry it can't read");
            walk.complete = false;
        }
    }
}

fn add_entry(
    entry: &DirEntry,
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
            tracing::warn!(?entry, "library scan skipped a path that isn't UTF-8");
            return Ok(());
        };
        files.push(FoundFile {
            path,
            size: metadata.len() as i64,
            mtime: millis(metadata.modified()?),
        });
    }
    Ok(())
}

fn is_supported(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            SUPPORTED_EXTENSIONS
                .iter()
                .any(|supported| extension.eq_ignore_ascii_case(supported))
        })
}

/// Size, mtime and missing of each song under `folder`, by path.
fn known_songs(shared: &Shared, folder: &str) -> Result<HashMap<String, (i64, i64, bool)>, Error> {
    let prefix = Path::new(folder)
        .join("")
        .into_os_string()
        .into_string()
        .unwrap_or_default();
    let reader = shared.reader.lock().unwrap_or_else(PoisonError::into_inner);
    let mut statement = reader.prepare(
        "SELECT path, file_size, file_mtime, missing FROM songs
         WHERE substr(path, 1, length(?1)) = ?1",
    )?;
    let songs = statement
        .query_map([prefix], |row| {
            Ok((row.get(0)?, (row.get(1)?, row.get(2)?, row.get(3)?)))
        })?
        .collect::<Result<_, _>>()?;
    Ok(songs)
}

fn song(file: FoundFile, added_at: i64, read_gate: &ReadGate) -> Song {
    let metadata = read_gate.read(|| read_metadata(Path::new(&file.path)));
    Song {
        id: song_id(&file.path, file.size, file.mtime),
        path: file.path,
        file_size: file.size,
        file_mtime: file.mtime,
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
    }
}

/// The writes of one scan. At most [`BATCHES_IN_FLIGHT`] wait in the writer queue.
struct Batches<'a> {
    writer: &'a Writer,
    cancel: &'a CancelToken,
    folder: &'a str,
    in_flight: VecDeque<Committed>,
    /// False once a write failed.
    all_committed: bool,
}

impl Batches<'_> {
    fn upsert(&mut self, batch: Vec<Song>) -> Result<(), Error> {
        let batch: Arc<[Song]> = batch.into();
        self.queue(|| {
            let batch = Arc::clone(&batch);
            move |conn: &Connection| batch.iter().try_for_each(|song| songs::upsert(conn, song))
        })
    }

    fn mark_missing(&mut self, paths: Arc<[String]>) -> Result<(), Error> {
        self.queue(|| {
            let paths = Arc::clone(&paths);
            move |conn: &Connection| {
                paths
                    .iter()
                    .try_for_each(|path| songs::mark_missing(conn, path))
            }
        })
    }

    /// Saves that the scan got to its end.
    fn finish(&mut self) -> Result<(), Error> {
        let folder = self.folder;
        self.queue(|| {
            let folder = folder.to_owned();
            move |conn: &Connection| library_folders::set_scan_finished(conn, &folder, true)
        })?;
        self.wait_for_commits();
        Ok(())
    }

    /// Returns once every write queued before this call is committed.
    fn flush(&mut self) -> Result<(), Error> {
        self.queue(|| |_: &Connection| Ok(()))?;
        self.wait_for_commits();
        Ok(())
    }

    fn wait_for_commits(&mut self) {
        while let Some(committed) = self.in_flight.pop_front() {
            self.wait_for(committed);
        }
    }

    fn wait_for(&mut self, committed: Committed) {
        match committed.blocking_recv() {
            Ok(Ok(())) => return,
            Ok(Err(err)) => {
                tracing::warn!(%err, folder = self.folder, "a library scan batch failed")
            }
            Err(_) => tracing::warn!(
                folder = self.folder,
                "the DB writer dropped a library scan batch"
            ),
        }
        self.all_committed = false;
    }

    /// Queues a write once fewer than [`BATCHES_IN_FLIGHT`] are waiting. While the writer
    /// queue is full, tries again with a growing pause. Does nothing once cancelled, also when the
    /// cancel comes while the write waits in the queue: removing a folder hides its songs, and a
    /// batch that came after that would bring them back.
    fn queue<W>(&mut self, write: impl Fn() -> W) -> Result<(), Error>
    where
        W: FnOnce(&Connection) -> Result<(), Error> + Send + 'static,
    {
        if self.in_flight.len() == BATCHES_IN_FLIGHT
            && let Some(oldest) = self.in_flight.pop_front()
        {
            self.wait_for(oldest);
        }
        let mut pause = FIRST_RETRY;
        while !self.cancel.is_cancelled() {
            let write = write();
            let cancel = self.cancel.clone();
            let unless_cancelled = move |conn: &Connection| {
                if cancel.is_cancelled() {
                    return Ok(());
                }
                write(conn)
            };
            match self.writer.write(unless_cancelled) {
                Ok(committed) => {
                    self.in_flight.push_back(committed);
                    break;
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

/// Publishes the folder's scan progress, unless the scan was cancelled.
fn publish<const N: usize>(
    shared: &Shared,
    folder: &str,
    cancel: &CancelToken,
    changes: [(&str, Value); N],
) {
    let _scans = shared.scans();
    if cancel.is_cancelled() {
        return;
    }
    let changes = changes
        .into_iter()
        .map(|(field, value)| (field.to_owned(), value))
        .collect();
    shared
        .store
        .publish(folder, SCAN_INTERFACE, changes)
        .expect("the scan fields match the scan interface");
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::fs::{self, File};
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::thread;
    use std::time::{Duration, UNIX_EPOCH};

    use lofty::config::WriteOptions;
    use lofty::tag::{Accessor, Tag, TagExt, TagType};
    use serde_json::{Map, Value, json};
    use streamline_core::pool::{BackgroundPool, Lane};
    use streamline_db::song_id;
    use streamline_db::songs::{self, Song};

    use super::{BATCH_SIZE, Batches, FoundFile};
    use crate::millis;
    use crate::testing::{TestLibrary, block_on};

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/audio")
            .join(name)
    }

    fn object(value: Value) -> Map<String, Value> {
        match value {
            Value::Object(map) => map,
            _ => panic!("not an object"),
        }
    }

    #[test]
    fn a_scan_adds_every_supported_file_and_only_those() {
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

        test.scan();

        assert_eq!(test.song_count(), supported.len());
        let path = &supported[0];
        let mtime = millis(fs::metadata(path).unwrap().modified().unwrap());
        let song = test.song(path).unwrap();
        assert_eq!(song.id, song_id(path, 5, mtime));
        assert_eq!((song.file_size, song.file_mtime), (5, mtime));
        assert!(!song.missing);
    }

    #[test]
    fn a_scan_reads_the_tags_and_audio_properties() {
        let test = TestLibrary::new();
        let path = test.create("tagged.mp3", &fs::read(fixture("mp3-cbr.mp3")).unwrap());
        let mut tag = Tag::new(TagType::Id3v2);
        tag.set_title("Test Title".to_owned());
        tag.set_artist("Test Artist".to_owned());
        tag.set_album("Test Album".to_owned());
        tag.save_to_path(&path, WriteOptions::default()).unwrap();
        let untagged = test.create("untagged.mp3", &fs::read(fixture("mp3-cbr.mp3")).unwrap());

        test.scan();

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
    fn a_scan_publishes_the_counted_total_then_its_progress() {
        let test = TestLibrary::new();
        for i in 0..3 {
            test.create(&format!("{i}.mp3"), b"audio");
        }
        let subscription = test.subscribe();

        test.library.scan(test.folder()).unwrap();
        let patches = test.wait_for_scan(&subscription);

        assert_eq!(
            patches,
            [
                object(json!({ "scanning": true, "total": null })),
                object(json!({ "total": 3 })),
                object(json!({ "scanning": false })),
            ]
        );
        assert_eq!(
            test.scan_state(),
            Some(object(
                json!({ "scanning": false, "total": 3, "scanned": 3 })
            ))
        );
    }

    #[test]
    fn a_rescan_skips_unchanged_files_and_reads_changed_ones() {
        let test = TestLibrary::new();
        let unchanged = test.create("unchanged.mp3", b"audio");
        let changed = test.create("changed.mp3", b"audio");
        test.scan();
        let before = test.song(&changed).unwrap();
        test.write(|conn| {
            conn.execute("UPDATE songs SET title = 'Edited'", [])?;
            Ok(())
        });
        fs::write(&changed, b"new audio").unwrap();

        test.scan();

        assert_eq!(
            test.song(&unchanged).unwrap().title.as_deref(),
            Some("Edited")
        );
        let after = test.song(&changed).unwrap();
        assert_eq!(after.title.as_deref(), Some("changed"));
        assert_eq!(after.file_size, 9);
        assert_ne!(after.id, before.id);
    }

    #[test]
    fn files_that_disappear_are_marked_missing_and_come_back() {
        let test = TestLibrary::new();
        let kept = test.create("kept.mp3", b"audio");
        let gone = test.create("gone.mp3", b"audio");
        let sibling = format!("{}-old/a.mp3", test.folder());
        let sibling_song = Song {
            id: song_id(&sibling, 1, 1),
            path: sibling.clone(),
            file_size: 1,
            file_mtime: 1,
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
        test.write(move |conn| songs::upsert(conn, &sibling_song));
        test.scan();
        let mtime = test.song(&gone).unwrap().file_mtime;
        fs::remove_file(&gone).unwrap();

        test.scan();

        assert!(test.song(&gone).unwrap().missing);
        assert!(!test.song(&kept).unwrap().missing);
        assert!(!test.song(&sibling).unwrap().missing);

        fs::write(&gone, b"audio").unwrap();
        let modified = UNIX_EPOCH + Duration::from_millis(mtime as u64);
        File::options()
            .write(true)
            .open(&gone)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        test.scan();

        assert!(!test.song(&gone).unwrap().missing);
    }

    #[cfg(unix)]
    #[test]
    fn songs_in_a_folder_the_scan_cannot_read_are_not_marked_missing() {
        use std::os::unix::fs::PermissionsExt;

        let test = TestLibrary::new();
        let song = test.create("locked/a.mp3", b"audio");
        test.scan();
        let locked = test.music.join("locked");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();

        test.scan();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();

        assert!(!test.song(&song).unwrap().missing);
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
        let files = 2 * BATCH_SIZE + 1;
        for i in 0..files {
            test.create(&format!("{i}.mp3"), b"audio");
        }

        test.scan();

        assert_eq!(test.song_count(), files);
        // Three batches, and one to save that the scan finished.
        assert!(commits.load(Ordering::SeqCst) <= 4);
    }

    #[test]
    fn a_scan_retries_while_the_writer_queue_is_full() {
        let test = TestLibrary::new();
        let song = test.create("a.mp3", b"audio");
        let release = test.stall_writer();
        while test.writer.write(|_| Ok(())).is_ok() {}
        let subscription = test.subscribe();

        test.library.scan(test.folder()).unwrap();
        thread::sleep(Duration::from_millis(100));
        drop(release);
        test.wait_for_scan(&subscription);

        assert!(test.song(&song).is_some());
    }

    #[test]
    fn a_scan_waits_for_the_writes_queued_before_it() {
        let test = TestLibrary::new();
        test.create("a.mp3", b"audio");
        test.scan();
        let release = test.stall_writer();
        let subscription = test.subscribe();

        test.library.scan(test.folder()).unwrap();
        test.wait_for_scanning(&subscription, true);
        thread::sleep(Duration::from_millis(200));

        assert_eq!(test.scan_state().unwrap()["scanning"], Value::Bool(true));
        drop(release);
        test.wait_for_scan(&subscription);
    }

    #[test]
    fn only_two_batches_wait_in_the_writer_queue() {
        let test = TestLibrary::new();
        let cancel = BackgroundPool::new()
            .submit(Lane::Bulk, "folder", |cancel| cancel.clone())
            .unwrap()
            .join();
        let cancel = block_on(cancel).unwrap();
        let release = test.stall_writer();
        let writer = Arc::clone(&test.writer);
        let (queued, wait_for_queued) = mpsc::channel();
        thread::spawn(move || {
            let mut batches = Batches {
                writer: &writer,
                cancel: &cancel,
                folder: "",
                in_flight: VecDeque::new(),
                all_committed: true,
            };
            for _ in 0..3 {
                batches.mark_missing(Vec::new().into()).unwrap();
                queued.send(()).unwrap();
            }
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
    }

    #[test]
    fn a_batch_that_waits_for_the_writer_is_dropped_once_the_scan_is_cancelled() {
        let test = TestLibrary::new();
        let path = test.create("a.mp3", b"audio");
        let (send_token, token) = mpsc::channel();
        let scan = test
            .pool
            .submit(Lane::Bulk, "folder", move |cancel| {
                send_token.send(cancel.clone()).unwrap();
            })
            .unwrap();
        let cancel = token.recv().unwrap();
        let mut batches = Batches {
            writer: &test.writer,
            cancel: &cancel,
            folder: "",
            in_flight: VecDeque::new(),
            all_committed: true,
        };
        let file = FoundFile {
            path: path.clone(),
            size: 5,
            mtime: 1,
        };
        let release = test.stall_writer();
        batches
            .upsert(vec![super::song(file, 1, &test.read_gate)])
            .unwrap();

        // A removal hides the songs of its folder in a write that comes after this batch.
        scan.cancel();
        drop(release);
        test.write(|_| Ok(()));

        assert!(test.song(&path).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_vanishes_while_listing_does_not_cut_the_listing_short() {
        use super::{Walk, add_entries};

        let test = TestLibrary::new();
        for name in ["a.mp3", "b.mp3", "c.mp3"] {
            test.create(name, b"audio");
        }
        let mut entries = fs::read_dir(&test.music).unwrap();
        let first = entries.next().unwrap().unwrap();
        fs::remove_file(first.path()).unwrap();
        let mut walk = Walk {
            files: Vec::new(),
            is_folder_read: true,
            complete: true,
        };

        add_entries(
            std::iter::once(Ok(first)).chain(entries),
            &mut Vec::new(),
            &mut walk,
        );

        assert_eq!(walk.files.len(), 2);
        assert!(walk.complete);
    }

    #[test]
    fn a_scan_waits_while_a_deck_loads() {
        let test = TestLibrary::new();
        let song = test.create("a.mp3", b"audio");
        let busy = test.read_gate.deck_busy();
        let subscription = test.subscribe();

        test.library.scan(test.folder()).unwrap();
        test.wait_for_scanning(&subscription, true);
        thread::sleep(Duration::from_millis(200));

        assert_eq!(test.scan_state().unwrap()["total"], Value::Null);
        drop(busy);
        test.wait_for_scan(&subscription);
        assert!(test.song(&song).is_some());
    }
}
