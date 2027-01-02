//! The names of the audio devices that the app has seen, by their id. The settings of a window and
//! `audio.clock` hold only an id, so this is what a device that isn't there after a start is called. A
//! device is always found by its id, never by its name.
//!
//! One row in the `settings` table holds all of them. They are no part of a layout.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use streamline_db::{Connection, Writer};

const KEY: &str = "audio.deviceNames";

/// The default knows no device and keeps nothing, for tests that need no database.
#[derive(Default)]
pub struct DeviceNames {
    names: Mutex<BTreeMap<String, String>>,
    db_writer: Option<Arc<Writer>>,
    /// Whether the last write was refused. The clock tries again every 100 ms, so only the first one is
    /// logged.
    is_refused: AtomicBool,
}

impl DeviceNames {
    /// With no names when the kept ones can't be read.
    pub fn open(db_writer: Arc<Writer>, db_reader: &Connection) -> Self {
        let stored = streamline_db::settings::get(db_reader, KEY).unwrap_or_else(|err| {
            tracing::warn!(%err, "cannot read the names of the audio devices");
            None
        });
        let names = stored.and_then(|text| {
            serde_json::from_str(&text)
                .inspect_err(|err| tracing::warn!(%err, "the kept device names are damaged"))
                .ok()
        });
        let mut names: BTreeMap<String, String> = names.unwrap_or_default();
        names.retain(|_, name| !is_blank(name));
        Self {
            names: Mutex::new(names),
            db_writer: Some(db_writer),
            is_refused: AtomicBool::new(false),
        }
    }

    /// The name that the device had when it was last seen.
    pub fn get(&self, device_id: &str) -> Option<String> {
        self.lock().get(device_id).cloned()
    }

    /// The device is there, under this name. Queues the write of a new name, and waits for nothing. A
    /// name whose write is refused stays unknown, so the next time that the device is there tries again.
    /// An empty name says nothing, so the last one stays.
    pub fn see(&self, device_id: &str, name: &str) {
        if is_blank(name) {
            return;
        }
        let mut names = self.lock();
        if names.get(device_id).is_some_and(|known| known == name) {
            return;
        }
        let mut changed = names.clone();
        changed.insert(device_id.to_owned(), name.to_owned());
        if let Some(db_writer) = &self.db_writer {
            let text = serde_json::to_string(&changed).expect("names are valid JSON");
            let write = move |conn: &Connection| streamline_db::settings::set(conn, KEY, &text);
            if let Err(err) = db_writer.write(write) {
                if !self.is_refused.swap(true, Ordering::Relaxed) {
                    tracing::warn!(%err, "cannot keep the name of an audio device");
                }
                return;
            }
            self.is_refused.store(false, Ordering::Relaxed);
        }
        *names = changed;
    }

    fn lock(&self) -> MutexGuard<'_, BTreeMap<String, String>> {
        self.names.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn is_blank(name: &str) -> bool {
    name.trim().is_empty()
}

#[cfg(test)]
mod tests {
    use std::io::{self, Write};
    use std::sync::mpsc;
    use std::thread;

    use tempfile::TempDir;

    use super::*;

    const HEADPHONES: &str = "pipewire:headphones";

    struct Fixture {
        dir: TempDir,
        db_writer: Arc<Writer>,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let db_writer = Arc::new(Writer::spawn(
                streamline_db::open(&dir.path().join("streamline.db")).unwrap(),
            ));
            Self { dir, db_writer }
        }

        /// What a start of the app sees, once everything is written.
        fn start(&self) -> DeviceNames {
            self.wait_for_writer();
            let db_reader = streamline_db::open(&self.dir.path().join("streamline.db")).unwrap();
            DeviceNames::open(Arc::clone(&self.db_writer), &db_reader)
        }

        fn wait_for_writer(&self) {
            let written = loop {
                match self.db_writer.write(|_| Ok(())) {
                    Ok(written) => break written,
                    Err(_) => thread::yield_now(),
                }
            };
            written.blocking_recv().unwrap().unwrap();
        }

        /// Holds the writer until the returned sender is dropped, then fills its queue.
        fn stall_writer(&self) -> mpsc::Sender<()> {
            let (started, wait_for_start) = mpsc::channel();
            let (release, stalled) = mpsc::channel::<()>();
            self.db_writer
                .write(move |_| {
                    started.send(()).unwrap();
                    let _ = stalled.recv();
                    Ok(())
                })
                .unwrap();
            wait_for_start.recv().unwrap();
            while self.db_writer.write(|_| Ok(())).is_ok() {}
            release
        }
    }

    #[derive(Clone, Default)]
    struct Log(Arc<Mutex<Vec<u8>>>);

    impl Write for Log {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().write(bytes)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// How many lines the log gets while `act` runs.
    fn lines_logged_during(act: impl FnOnce()) -> usize {
        let log = Log::default();
        let writer = log.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .finish();
        tracing::subscriber::with_default(subscriber, act);
        let log = log.0.lock().unwrap();
        String::from_utf8_lossy(&log).lines().count()
    }

    #[test]
    fn a_name_is_still_known_after_a_start_and_the_last_one_counts() {
        let fixture = Fixture::new();
        let names = fixture.start();
        assert_eq!(names.get(HEADPHONES), None);

        names.see(HEADPHONES, "Headphones");
        names.see("pipewire:speakers", "Speakers");
        names.see(HEADPHONES, "Desk headphones");

        let names = fixture.start();
        assert_eq!(names.get(HEADPHONES).as_deref(), Some("Desk headphones"));
        assert_eq!(names.get("pipewire:speakers").as_deref(), Some("Speakers"));
        assert_eq!(names.get("Headphones"), None, "a name is not an id");
    }

    #[test]
    fn a_name_that_is_known_is_not_written_again() {
        let fixture = Fixture::new();
        let names = fixture.start();
        names.see(HEADPHONES, "Headphones");
        fixture
            .db_writer
            .write(|conn| streamline_db::settings::set(conn, KEY, "{}"))
            .unwrap();

        names.see(HEADPHONES, "Headphones");

        assert_eq!(fixture.start().get(HEADPHONES), None);
    }

    #[test]
    fn an_empty_or_blank_name_is_never_kept_and_a_stored_one_counts_as_none() {
        let fixture = Fixture::new();
        let stored =
            r#"{"pipewire:headphones":"","pipewire:desk":" \t","pipewire:speakers":"Speakers"}"#;
        fixture
            .db_writer
            .write(move |conn| streamline_db::settings::set(conn, KEY, stored))
            .unwrap();
        let names = fixture.start();
        assert_eq!(names.get(HEADPHONES), None);
        assert_eq!(names.get("pipewire:desk"), None);

        names.see(HEADPHONES, "");
        names.see("pipewire:speakers", "  ");

        for names in [names, fixture.start()] {
            assert_eq!(names.get(HEADPHONES), None);
            assert_eq!(names.get("pipewire:speakers").as_deref(), Some("Speakers"));
        }
    }

    #[test]
    fn a_name_that_is_refused_is_tried_again_and_logged_once_until_a_write_gets_in() {
        let fixture = Fixture::new();
        let names = fixture.start();

        for name in ["Headphones", "Desk headphones"] {
            let release = fixture.stall_writer();
            let lines = lines_logged_during(|| (0..5).for_each(|_| names.see(HEADPHONES, name)));
            assert_eq!(lines, 1, "{name}");
            assert_ne!(names.get(HEADPHONES).as_deref(), Some(name));

            drop(release);
            fixture.wait_for_writer();
            let lines = lines_logged_during(|| names.see(HEADPHONES, name));
            assert_eq!(names.get(HEADPHONES).as_deref(), Some(name));
            assert_eq!(lines, 0, "{name}");
        }
        assert_eq!(
            fixture.start().get(HEADPHONES).as_deref(),
            Some("Desk headphones")
        );
    }

    #[test]
    fn a_damaged_row_counts_as_no_names_and_the_next_name_replaces_it() {
        let fixture = Fixture::new();
        fixture
            .db_writer
            .write(|conn| streamline_db::settings::set(conn, KEY, "[broken"))
            .unwrap();

        let names = fixture.start();
        assert_eq!(names.get(HEADPHONES), None);
        names.see(HEADPHONES, "Headphones");

        assert_eq!(
            fixture.start().get(HEADPHONES).as_deref(),
            Some("Headphones")
        );
    }
}
