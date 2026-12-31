//! The default of each window setting, per module. A window uses the default of its module unless
//! it has a value of its own, which the window keeps in its own settings. The webview decides
//! what a default means, so a module's defaults are one JSON object as text, as the settings of a
//! window are. They live in the `settings` table, under a key that holds the module id, and
//! outlast any layout.
//!
//! A save changes the keys it names and leaves the others as they are. The merge happens in one
//! write on the writer thread, so a webview that never read the stored defaults, or that read
//! them before another save, can't lose any of them.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::Serialize;
use serde_json::{Map, Value};
use specta::Type;
use streamline_db::{Connection, Writer};

const KEY_PREFIX: &str = "windowDefaults.";

#[derive(Debug, PartialEq, thiserror::Error, Serialize, Type)]
#[serde(tag = "kind", content = "message", rename_all = "camelCase")]
pub enum WindowDefaultsError {
    /// The changes are not a JSON object.
    #[error("not a JSON object: {0}")]
    Invalid(String),
    #[error("the database failed: {0}")]
    Db(String),
}

impl From<streamline_db::Error> for WindowDefaultsError {
    fn from(err: streamline_db::Error) -> Self {
        WindowDefaultsError::Db(err.to_string())
    }
}

/// The defaults of the module windows. Cheap to clone: every clone shares the same connections.
#[derive(Clone)]
pub struct WindowDefaults {
    db_writer: Arc<Writer>,
    db_reader: Arc<Mutex<Connection>>,
}

impl WindowDefaults {
    /// `db_reader` is a connection of its own; writes go through `db_writer`.
    pub fn new(db_writer: Arc<Writer>, db_reader: Connection) -> WindowDefaults {
        WindowDefaults {
            db_writer,
            db_reader: Arc::new(Mutex::new(db_reader)),
        }
    }

    /// The defaults of every module that has any, by module id.
    pub fn all(&self) -> Result<HashMap<String, String>, WindowDefaultsError> {
        let rows = streamline_db::settings::list_with_prefix(&lock(&self.db_reader), KEY_PREFIX)?;
        Ok(rows
            .into_iter()
            .filter_map(|(key, settings_json)| {
                key.strip_prefix(KEY_PREFIX)
                    .map(|module_id| (module_id.to_owned(), settings_json))
            })
            .collect())
    }

    /// Sets the keys of `changes_json`, a JSON object, in the defaults of a module and leaves its
    /// other keys alone. Stored defaults that are not a JSON object count as none. Waits for the
    /// commit.
    pub fn merge(&self, module_id: &str, changes_json: &str) -> Result<(), WindowDefaultsError> {
        let changes = match serde_json::from_str::<Value>(changes_json) {
            Ok(Value::Object(changes)) => changes,
            _ => return Err(WindowDefaultsError::Invalid(changes_json.to_owned())),
        };
        let key = format!("{KEY_PREFIX}{module_id}");
        self.db_writer
            .write(move |conn| {
                let mut defaults = match streamline_db::settings::get(conn, &key)?
                    .and_then(|stored| serde_json::from_str::<Value>(&stored).ok())
                {
                    Some(Value::Object(defaults)) => defaults,
                    _ => Map::new(),
                };
                defaults.extend(changes);
                streamline_db::settings::set(conn, &key, &Value::Object(defaults).to_string())
            })?
            .blocking_recv()
            .map_err(|_| streamline_db::Error::WriterStopped)??;
        Ok(())
    }
}

/// Forgets the defaults of a module. For the thread that writes.
pub fn forget(conn: &Connection, module_id: &str) -> Result<(), streamline_db::Error> {
    streamline_db::settings::remove(conn, &format!("{KEY_PREFIX}{module_id}"))
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use tempfile::TempDir;

    use super::*;

    /// The version of the schema before the migration that renames the Deck and the Library.
    const SCHEMA_BEFORE_MODULE_IDS: i32 = 5;

    fn open(path: &Path) -> WindowDefaults {
        WindowDefaults::new(
            Arc::new(Writer::spawn(streamline_db::open(path).unwrap())),
            streamline_db::open(path).unwrap(),
        )
    }

    fn fixture() -> (TempDir, WindowDefaults) {
        let dir = tempfile::tempdir().unwrap();
        let defaults = open(&dir.path().join("streamline.db"));
        (dir, defaults)
    }

    #[test]
    fn a_profile_without_defaults_has_none() {
        let (_dir, defaults) = fixture();

        assert_eq!(defaults.all().unwrap(), HashMap::new());
    }

    fn json(text: &str) -> Value {
        serde_json::from_str(text).unwrap()
    }

    fn stored(defaults: &WindowDefaults, module_id: &str) -> Value {
        json(&defaults.all().unwrap()[module_id])
    }

    #[test]
    fn it_stores_the_defaults_of_each_module_apart() {
        let (_dir, defaults) = fixture();

        defaults
            .merge("streamline.library", r#"{"compact":true}"#)
            .unwrap();
        defaults
            .merge("streamline.encoders", r#"{"meters":false}"#)
            .unwrap();

        assert_eq!(
            stored(&defaults, "streamline.library"),
            json(r#"{"compact":true}"#)
        );
        assert_eq!(
            stored(&defaults, "streamline.encoders"),
            json(r#"{"meters":false}"#)
        );
        assert_eq!(defaults.all().unwrap().len(), 2);
    }

    #[test]
    fn a_merge_sets_the_keys_it_names_and_keeps_the_other_keys_of_the_module() {
        let (_dir, defaults) = fixture();
        defaults
            .merge("streamline.library", r#"{"compact":true,"tips":false}"#)
            .unwrap();
        defaults
            .merge("streamline.deck", r#"{"tips":true}"#)
            .unwrap();

        defaults
            .merge("streamline.library", r#"{"compact":false,"sort":true}"#)
            .unwrap();

        assert_eq!(
            stored(&defaults, "streamline.library"),
            json(r#"{"compact":false,"tips":false,"sort":true}"#)
        );
        assert_eq!(
            stored(&defaults, "streamline.deck"),
            json(r#"{"tips":true}"#)
        );
    }

    #[test]
    fn a_merge_of_nothing_leaves_the_defaults_as_they_are() {
        let (_dir, defaults) = fixture();
        defaults
            .merge("streamline.library", r#"{"compact":true}"#)
            .unwrap();

        defaults.merge("streamline.library", "{}").unwrap();

        assert_eq!(
            stored(&defaults, "streamline.library"),
            json(r#"{"compact":true}"#)
        );
    }

    #[test]
    fn stored_defaults_that_are_not_an_object_count_as_none() {
        let (_dir, defaults) = fixture();
        let db_writer = Arc::clone(&defaults.db_writer);
        for broken in ["not json", "[1]", "null"] {
            db_writer
                .write(move |conn| {
                    streamline_db::settings::set(conn, "windowDefaults.streamline.library", broken)
                })
                .unwrap()
                .blocking_recv()
                .unwrap()
                .unwrap();

            defaults
                .merge("streamline.library", r#"{"compact":true}"#)
                .unwrap();

            assert_eq!(
                stored(&defaults, "streamline.library"),
                json(r#"{"compact":true}"#)
            );
        }
    }

    #[test]
    fn changes_that_are_not_an_object_are_refused_and_change_nothing() {
        let (_dir, defaults) = fixture();
        defaults
            .merge("streamline.library", r#"{"compact":true}"#)
            .unwrap();

        for refused in ["not json", "[1]", "null", "true", ""] {
            assert_eq!(
                defaults.merge("streamline.library", refused),
                Err(WindowDefaultsError::Invalid(refused.to_owned()))
            );
        }

        assert_eq!(
            stored(&defaults, "streamline.library"),
            json(r#"{"compact":true}"#)
        );
    }

    #[test]
    fn merges_that_race_each_lose_none_of_their_keys() {
        let (_dir, defaults) = fixture();

        let threads: Vec<_> = (0..8)
            .map(|index| {
                let defaults = defaults.clone();
                std::thread::spawn(move || {
                    defaults
                        .merge("streamline.library", &format!(r#"{{"key{index}":true}}"#))
                        .unwrap();
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }

        let Value::Object(merged) = stored(&defaults, "streamline.library") else {
            panic!("the defaults are an object");
        };
        assert_eq!(merged.len(), 8);
    }

    #[test]
    fn the_defaults_are_there_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("streamline.db");
        let defaults = open(&path);
        defaults
            .merge("streamline.library", r#"{"compact":true}"#)
            .unwrap();
        drop(defaults);

        let restarted = open(&path);
        restarted
            .merge("streamline.library", r#"{"tips":false}"#)
            .unwrap();

        assert_eq!(
            stored(&restarted, "streamline.library"),
            json(r#"{"compact":true,"tips":false}"#)
        );
    }

    #[test]
    fn it_leaves_the_other_settings_alone_and_does_not_list_them() {
        let (_dir, defaults) = fixture();
        let db_writer = Arc::clone(&defaults.db_writer);
        db_writer
            .write(|conn| streamline_db::settings::set(conn, "ui.snapWindows", "false"))
            .unwrap()
            .blocking_recv()
            .unwrap()
            .unwrap();

        defaults.merge("streamline.library", "{}").unwrap();

        assert_eq!(defaults.all().unwrap().len(), 1);
        let reader = lock(&defaults.db_reader);
        assert_eq!(
            streamline_db::settings::get(&reader, "ui.snapWindows")
                .unwrap()
                .as_deref(),
            Some("false")
        );
    }

    #[test]
    fn defaults_saved_before_the_new_module_ids_are_found_under_them_and_merge_with_new_ones() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("streamline.db");
        let before = streamline_db::open_at_version(&path, SCHEMA_BEFORE_MODULE_IDS).unwrap();
        before
            .execute_batch(
                r#"INSERT INTO settings (key, value) VALUES
                       ('windowDefaults.library', '{"compact":true}'),
                       ('windowDefaults.deck', '{"tips":false}'),
                       ('windowDefaults.streamline.encoders', '{"meters":false}'),
                       ('windowDefaults.acme.thing', '{"deck":"deck"}');"#,
            )
            .unwrap();
        drop(before);

        let defaults = open(&path);

        let mut modules: Vec<_> = defaults.all().unwrap().into_keys().collect();
        modules.sort();
        assert_eq!(
            modules,
            [
                "acme.thing",
                "streamline.deck",
                "streamline.encoders",
                "streamline.library"
            ]
        );
        defaults
            .merge("streamline.library", r#"{"tips":false}"#)
            .unwrap();
        assert_eq!(
            stored(&defaults, "streamline.library"),
            json(r#"{"compact":true,"tips":false}"#)
        );
        assert_eq!(stored(&defaults, "acme.thing"), json(r#"{"deck":"deck"}"#));
    }
}
