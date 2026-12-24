//! A launch's arguments are counted in the log and never shown, since one can hold a secret. This
//! is the only test in its binary: tracing caches which callsites are enabled, and tests that run
//! beside this one make that racy.

use std::ffi::OsString;
use std::fs;
use std::io;
use std::sync::{Arc, Mutex, PoisonError};

use streamline_core::launch::LaunchRequests;
use streamline_core::single_instance::Handover;

struct Capture(Arc<Mutex<Vec<u8>>>);

impl io::Write for Capture {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(buffer);
        Ok(buffer.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn the_log_counts_the_arguments_and_never_shows_them() {
    let folder = tempfile::tempdir().unwrap();
    let song = folder.path().join("hackme-in-a-file-name.mp3");
    fs::write(&song, b"x").unwrap();
    let logs = Arc::new(Mutex::new(Vec::new()));
    let writer = Arc::clone(&logs);
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(move || Capture(Arc::clone(&writer)))
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    LaunchRequests::default().receive(&Handover {
        arguments: [
            "/usr/bin/streamline",
            "--password=hackme-in-a-flag",
            song.to_str().unwrap(),
            "streamline://add-repo?key=hackme-in-a-link",
            "hackme-in-a-word",
        ]
        .map(OsString::from)
        .to_vec(),
        working_dir: folder.path().into(),
    });

    let logged = String::from_utf8(logs.lock().unwrap().clone()).unwrap();
    assert!(!logged.contains("hackme"), "{logged}");
    assert!(logged.contains("files=1"), "{logged}");
    assert!(logged.contains("links=1"), "{logged}");
    assert!(logged.contains("dropped=2"), "{logged}");
}
