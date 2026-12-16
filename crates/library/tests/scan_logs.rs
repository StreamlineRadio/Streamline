//! The warnings of a scan end up in the logs a user sends along with a bug report, so they must
//! not name the user's folders and files. This is the only test in its binary: tracing caches
//! which callsites are enabled, and tests that run beside this one make that racy.

use std::fs;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use streamline_core::pool::BackgroundPool;
use streamline_core::store::{QUEUE_CAPACITY, Store, StoreMessage, Subscription};
use streamline_db::Writer;
use streamline_library::{Library, ReadGate};
use tempfile::NamedTempFile;

/// Waits until a scan says it is done.
async fn scan_done(subscription: &Subscription) {
    loop {
        for message in subscription.messages().await {
            if let StoreMessage::Patch { changes, .. } = message
                && changes.get("scanning") == Some(&Value::Bool(false))
            {
                return;
            }
        }
    }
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
    let store = Arc::new(Store::new(1));
    let library = Library::new(
        streamline_db::open(&db_path).unwrap(),
        Arc::new(Writer::spawn(connection)),
        Arc::clone(&store),
        BackgroundPool::new(),
        Arc::new(ReadGate::new()),
    )
    .unwrap();
    let music = dir.path().join("music");
    fs::create_dir(&music).unwrap();
    fs::write(music.join("a.mp3"), b"audio").unwrap();
    // APFS refuses a name that isn't UTF-8.
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
        fs::write(music.join(OsStr::from_bytes(b"\xff.mp3")), b"audio").unwrap();
    }

    for folder in [music.clone(), music.join("nowhere")] {
        let subscription = store.subscribe(QUEUE_CAPACITY);
        library.scan(folder.to_str().unwrap()).unwrap();
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
            .block_on(async {
                tokio::time::timeout(Duration::from_secs(10), scan_done(&subscription)).await
            })
            .expect("the scan is done");
    }

    let log = fs::read_to_string(log.path()).unwrap();
    assert!(log.contains("a library scan batch failed"), "{log}");
    assert!(log.contains("a folder it can't read"), "{log}");
    assert!(!log.contains("music"), "{log}");
}
