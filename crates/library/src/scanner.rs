//! Scans a library folder: counts its supported files first, then reads the new and changed
//! ones and writes them in batches through the DB writer.

use std::collections::HashMap;
use std::fs;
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
use streamline_db::{Connection, Error, Writer, song_id};
use tokio::sync::oneshot;

use crate::{ReadGate, Shared, millis, now_millis};

/// The scan progress of one folder; the folder is the instance. `scanned` is live.
pub const SCAN_INTERFACE: &str = "streamline:library-scan@1";

/// The extensions the decoders play.
const SUPPORTED_EXTENSIONS: [&str; 7] = ["mp3", "aac", "m4a", "flac", "ogg", "opus", "wav"];

/// Songs per write. One write is one commit.
const BATCH_SIZE: usize = 200;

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
    let mut known = known_songs(shared, folder)?;

    let added_at = now_millis();
    let mut batch = Vec::new();
    let mut committed = Vec::new();
    for (index, file) in walk.files.into_iter().enumerate() {
        if cancel.is_cancelled() {
            return Ok(());
        }
        let unchanged = known
            .remove(&file.path)
            .is_some_and(|song| song == (file.size, file.mtime, false));
        if !unchanged {
            batch.push(song(file, added_at));
        }
        if batch.len() == BATCH_SIZE {
            committed.push(upsert(&shared.writer, cancel, mem::take(&mut batch))?);
        }
        publish(shared, folder, cancel, [("scanned", (index + 1).into())]);
    }
    if !batch.is_empty() {
        committed.push(upsert(&shared.writer, cancel, batch)?);
    }
    // A folder that couldn't be read is no proof that its files are gone.
    if walk.complete && !cancel.is_cancelled() {
        let gone: Vec<String> = known
            .into_iter()
            .filter(|(_, (_, _, missing))| !missing)
            .map(|(path, _)| path)
            .collect();
        for paths in gone.chunks(BATCH_SIZE) {
            committed.push(mark_missing(&shared.writer, cancel, paths.into())?);
        }
    }
    for receiver in committed {
        match receiver.blocking_recv() {
            Ok(Ok(())) => {}
            Ok(Err(err)) => tracing::warn!(%err, folder, "a library scan batch failed"),
            Err(_) => tracing::warn!(folder, "the DB writer dropped a library scan batch"),
        }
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
    /// False when a folder couldn't be read.
    complete: bool,
}

fn walk(folder: &Path, read_gate: &ReadGate, cancel: &CancelToken) -> Walk {
    let mut walk = Walk {
        files: Vec::new(),
        complete: true,
    };
    let mut folders = vec![folder.to_path_buf()];
    while let Some(folder) = folders.pop() {
        if cancel.is_cancelled() {
            break;
        }
        if let Err(err) = read_gate.read(|| list(&folder, &mut folders, &mut walk.files)) {
            tracing::warn!(%err, ?folder, "library scan skipped a folder it can't read");
            walk.complete = false;
        }
    }
    walk
}

/// Adds the subfolders and supported files of `folder`. Symlinks are skipped.
fn list(folder: &Path, folders: &mut Vec<PathBuf>, files: &mut Vec<FoundFile>) -> io::Result<()> {
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let path = entry.path();
        if file_type.is_dir() {
            folders.push(path);
        } else if file_type.is_file() && is_supported(&path) {
            let metadata = entry.metadata()?;
            let Ok(path) = path.into_os_string().into_string() else {
                tracing::warn!(?entry, "library scan skipped a path that isn't UTF-8");
                continue;
            };
            files.push(FoundFile {
                path,
                size: metadata.len() as i64,
                mtime: millis(metadata.modified()?),
            });
        }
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

/// Tags stay empty until the scanner reads them with the media crate (MED-04).
fn song(file: FoundFile, added_at: i64) -> Song {
    Song {
        id: song_id(&file.path, file.size, file.mtime),
        path: file.path,
        file_size: file.size,
        file_mtime: file.mtime,
        title: None,
        artist: None,
        album: None,
        duration_sec: None,
        sample_rate: None,
        channels: None,
        bitrate_kbps: None,
        codec: None,
        added_at,
        last_played_at: None,
        play_count: 0,
        missing: false,
    }
}

fn upsert(writer: &Writer, cancel: &CancelToken, batch: Vec<Song>) -> Result<Committed, Error> {
    let batch: Arc<[Song]> = batch.into();
    send(writer, cancel, || {
        let batch = Arc::clone(&batch);
        move |conn: &Connection| batch.iter().try_for_each(|song| songs::upsert(conn, song))
    })
}

fn mark_missing(
    writer: &Writer,
    cancel: &CancelToken,
    paths: Arc<[String]>,
) -> Result<Committed, Error> {
    send(writer, cancel, || {
        let paths = Arc::clone(&paths);
        move |conn: &Connection| {
            paths
                .iter()
                .try_for_each(|path| songs::mark_missing(conn, path))
        }
    })
}

/// Queues a write, and while the queue is full, tries again with a growing pause.
fn send<W>(writer: &Writer, cancel: &CancelToken, write: impl Fn() -> W) -> Result<Committed, Error>
where
    W: FnOnce(&Connection) -> Result<(), Error> + Send + 'static,
{
    let mut pause = FIRST_RETRY;
    loop {
        match writer.write(write()) {
            Err(Error::WriterFull) if !cancel.is_cancelled() => {
                thread::sleep(pause);
                pause = (pause * 2).min(LAST_RETRY);
            }
            queued => return queued,
        }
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
    use std::fs::{self, File};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::thread;
    use std::time::{Duration, UNIX_EPOCH};

    use serde_json::{Map, Value, json};
    use streamline_db::song_id;
    use streamline_db::songs::{self, Song};

    use super::BATCH_SIZE;
    use crate::millis;
    use crate::testing::TestLibrary;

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
    fn a_scan_publishes_the_counted_total_then_its_progress() {
        let test = TestLibrary::new();
        for i in 0..3 {
            test.create(&format!("{i}.mp3"), b"audio");
        }
        let subscription = test.subscribe();

        test.library.scan(test.folder());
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
        assert_ne!(after.title.as_deref(), Some("Edited"));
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
        assert!(commits.load(Ordering::SeqCst) <= 3);
    }

    #[test]
    fn a_scan_retries_while_the_writer_queue_is_full() {
        let test = TestLibrary::new();
        let song = test.create("a.mp3", b"audio");
        let (started, wait_for_start) = mpsc::channel();
        let (release, wait_for_release) = mpsc::channel::<()>();
        test.writer
            .write(move |_| {
                let _ = started.send(());
                let _ = wait_for_release.recv();
                Ok(())
            })
            .unwrap();
        wait_for_start.recv().unwrap();
        while test.writer.write(|_| Ok(())).is_ok() {}
        let subscription = test.subscribe();

        test.library.scan(test.folder());
        thread::sleep(Duration::from_millis(100));
        drop(release);
        test.wait_for_scan(&subscription);

        assert!(test.song(&song).is_some());
    }

    #[test]
    fn a_scan_waits_while_a_deck_loads() {
        let test = TestLibrary::new();
        let song = test.create("a.mp3", b"audio");
        let busy = test.read_gate.deck_busy();
        let subscription = test.subscribe();

        test.library.scan(test.folder());
        thread::sleep(Duration::from_millis(200));

        assert_eq!(test.scan_state().unwrap()["total"], Value::Null);
        drop(busy);
        test.wait_for_scan(&subscription);
        assert!(test.song(&song).is_some());
    }
}
