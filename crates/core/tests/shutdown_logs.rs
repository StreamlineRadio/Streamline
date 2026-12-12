//! Shutdown logs the hooks each stage waits for, and the ones still running when a stage times
//! out. This is the only test in its binary: tracing caches which callsites are enabled, and
//! tests that run beside this one make that racy.

use std::io;
use std::sync::mpsc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use streamline_core::lifecycle::{Lifecycle, ShutdownStage};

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

fn line_with<'a>(logs: &'a str, text: &str) -> &'a str {
    logs.lines()
        .find(|line| line.contains(text))
        .unwrap_or_else(|| panic!("no log line has {text:?}: {logs}"))
}

#[test]
fn shutdown_logs_what_it_waited_for_and_what_timed_out() {
    let logs = Arc::new(Mutex::new(Vec::new()));
    let writer = Arc::clone(&logs);
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(move || Capture(Arc::clone(&writer)))
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);
    let lifecycle = Lifecycle::with_timeouts(|stage| match stage {
        ShutdownStage::Encoders | ShutdownStage::Db => Duration::from_millis(50),
        _ => Duration::from_secs(60),
    });
    let (release, released) = mpsc::channel::<()>();
    let (db_release, db_released) = mpsc::channel::<()>();
    lifecycle.on_shutdown(ShutdownStage::Jobs, "background pool", || {});
    lifecycle.on_shutdown(ShutdownStage::Encoders, "hung encoder", move || {
        let _ = released.recv();
    });
    lifecycle.on_shutdown(ShutdownStage::Encoders, "quick encoder", || {});
    lifecycle.on_shutdown(ShutdownStage::Db, "stalled writer", move || {
        let _ = db_released.recv();
    });

    lifecycle.shutdown();
    drop((release, db_release));

    let logs = String::from_utf8(logs.lock().unwrap().clone()).unwrap();
    let jobs_started = line_with(&logs, "stage=Jobs waiting_for=background pool");
    assert!(jobs_started.contains("shutting down"), "{logs}");
    assert!(line_with(&logs, "stage=Jobs elapsed=").contains("shutdown stage done"));
    let encoders_started = line_with(&logs, "stage=Encoders waiting_for=");
    assert!(encoders_started.contains("hung encoder"), "{logs}");
    assert!(encoders_started.contains("quick encoder"), "{logs}");
    let timed_out = line_with(&logs, "timed out, moving on stage=Encoders");
    assert!(timed_out.contains("WARN"), "{logs}");
    assert!(timed_out.contains("still_running=hung encoder"), "{logs}");
    let db_timed_out = line_with(&logs, "writes may be lost stage=Db");
    assert!(db_timed_out.contains("ERROR"), "{logs}");
    assert!(
        db_timed_out.contains("still_running=stalled writer"),
        "{logs}"
    );
}
