//! The names of the audio devices that the app has seen, by their id. The settings of a window and
//! `audio.clock` hold only an id, so this is what a device that isn't there after a start is called. A
//! device is always found by its id, never by its name.
//!
//! One row in the `settings` table holds all of them. They are no part of a layout.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use streamline_db::{Connection, Writer};

const KEY: &str = "audio.deviceNames";

/// The default knows no device and keeps nothing, for tests that need no database.
#[derive(Default)]
pub struct DeviceNames {
    names: Mutex<BTreeMap<String, String>>,
    db_writer: Option<Arc<Writer>>,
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
        Self {
            names: Mutex::new(names.unwrap_or_default()),
            db_writer: Some(db_writer),
        }
    }

    /// The name that the device had when it was last seen.
    pub fn get(&self, device_id: &str) -> Option<String> {
        self.lock().get(device_id).cloned()
    }

    /// The device is there, under this name. Queues the write of a new name, and waits for nothing. A
    /// name whose write is refused stays unknown, so the next time that the device is there tries again.
    pub fn see(&self, device_id: &str, name: &str) {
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
                tracing::warn!(%err, "cannot keep the name of an audio device");
                return;
            }
        }
        *names = changed;
    }

    fn lock(&self) -> MutexGuard<'_, BTreeMap<String, String>> {
        self.names.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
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
            let written = self.db_writer.write(|_| Ok(())).unwrap();
            written.blocking_recv().unwrap().unwrap();
            let db_reader = streamline_db::open(&self.dir.path().join("streamline.db")).unwrap();
            DeviceNames::open(Arc::clone(&self.db_writer), &db_reader)
        }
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
