//! The warnings of adding files end up in the logs a user sends along with a bug report, so they
//! must not name the user's folders and files. This is the only test in its binary: tracing
//! caches which callsites are enabled, and tests that run beside this one make that racy.

use std::fs;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use streamline_core::pool::BackgroundPool;
use streamline_core::store::{QUEUE_CAPACITY, Store, StoreMessage, Subscription};
use streamline_db::Writer;
use streamline_db::folders::ALL_MEDIA;
use streamline_db::pending_imports::{self, PickedPath};
use streamline_library::{ImportRequest, LIBRARY_INSTANCE, Library, ReadGate};
use tempfile::NamedTempFile;

/// Waits until an add in the store is in `state`.
fn wait_for_state(subscription: &Subscription, state: &str) {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap()
        .block_on(async {
            tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    for message in subscription.messages().await {
                        if let StoreMessage::Patch {
                            instance, changes, ..
                        } = message
                            && instance == LIBRARY_INSTANCE
                            && let Some(Value::Array(imports)) = changes.get("imports")
                            && imports.iter().any(|progress| progress["state"] == state)
                        {
                            return;
                        }
                    }
                }
            })
            .await
        })
        .unwrap_or_else(|_| panic!("no add is {state}"));
}

#[test]
fn warnings_have_no_path_of_the_user() {
    let log = NamedTempFile::new().unwrap();
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::WARN)
        .with_ansi(false)
        .with_writer(log.reopen().unwrap())
        .init();
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("streamline.db");
    let connection = streamline_db::open(&db_path).unwrap();
    connection
        .execute_batch(
            "CREATE TRIGGER no_songs BEFORE INSERT ON songs
             BEGIN SELECT RAISE(ABORT, 'no songs'); END",
        )
        .unwrap();
    let writer = Arc::new(Writer::spawn(connection));
    let store = Arc::new(Store::new(1));
    let library = Library::new(
        streamline_db::open(&db_path).unwrap(),
        Arc::clone(&writer),
        Arc::clone(&store),
        BackgroundPool::new(),
        Arc::new(ReadGate::new()),
    );
    library.publish().unwrap();
    let music = dir.path().join("music");
    fs::create_dir(&music).unwrap();
    fs::write(music.join("a.mp3"), b"audio").unwrap();
    // APFS refuses a name that isn't UTF-8.
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
        fs::write(music.join(OsStr::from_bytes(b"\xff.mp3")), b"audio").unwrap();
    }
    let picked = |path: &std::path::Path| PickedPath {
        path: path.to_str().unwrap().to_owned(),
        choice: None,
    };
    let subscription = store.subscribe(QUEUE_CAPACITY);
    library
        .import(ImportRequest {
            by_module: false,
            target_folder_id: ALL_MEDIA.to_owned(),
            before_entry_id: None,
            keep_subfolders: false,
            as_folders: false,
            folder_line: None,
            paths: vec![picked(&music)],
        })
        .unwrap();
    wait_for_state(&subscription, "failed");
    let gone = music.join("usb");
    writer
        .write(move |conn| {
            pending_imports::create(conn, ALL_MEDIA, false, None, &[picked(&gone)])?;
            Ok(())
        })
        .unwrap()
        .blocking_recv()
        .unwrap()
        .unwrap();
    let subscription = store.subscribe(QUEUE_CAPACITY);
    library.continue_imports().unwrap();
    let not_there = library.import(ImportRequest {
        by_module: false,
        target_folder_id: ALL_MEDIA.to_owned(),
        before_entry_id: None,
        keep_subfolders: false,
        as_folders: false,
        folder_line: None,
        paths: vec![picked(&music.join("nowhere"))],
    });
    wait_for_state(&subscription, "diskMissing");

    let log = fs::read_to_string(log.path()).unwrap();
    assert!(log.contains("a batch of added files failed"), "{log}");
    #[cfg(all(unix, not(target_os = "macos")))]
    assert!(log.contains("a path that isn't UTF-8"), "{log}");
    assert!(
        log.contains("a disk with files to add isn't there"),
        "{log}"
    );
    assert!(!log.contains("music"), "{log}");
    assert!(!not_there.unwrap_err().to_string().contains("music"));
}
