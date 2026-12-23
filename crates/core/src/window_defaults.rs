//! The default of each window setting, per module. A window uses the default of its module unless
//! it has a value of its own, which the window keeps in its own settings. The webview decides
//! what a default means, so a module's defaults are one text, as the settings of a window are.
//! They live in the `settings` table, under a key that holds the module id, and outlast any
//! layout.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::Serialize;
use specta::Type;
use streamline_db::{Connection, Writer};

const KEY_PREFIX: &str = "windowDefaults.";

#[derive(Debug, PartialEq, thiserror::Error, Serialize, Type)]
#[serde(tag = "kind", content = "message", rename_all = "camelCase")]
pub enum WindowDefaultsError {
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

    /// Replaces the defaults of a module, and waits for the commit.
    pub fn set(&self, module_id: &str, settings_json: &str) -> Result<(), WindowDefaultsError> {
        let key = format!("{KEY_PREFIX}{module_id}");
        let settings_json = settings_json.to_owned();
        self.db_writer
            .write(move |conn| streamline_db::settings::set(conn, &key, &settings_json))?
            .blocking_recv()
            .map_err(|_| streamline_db::Error::WriterStopped)??;
        Ok(())
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use tempfile::TempDir;

    use super::*;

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

    #[test]
    fn it_stores_the_defaults_of_each_module_apart() {
        let (_dir, defaults) = fixture();

        defaults.set("library", r#"{"compact":true}"#).unwrap();
        defaults.set("streamline.encoders", "{}").unwrap();

        assert_eq!(
            defaults.all().unwrap(),
            HashMap::from([
                ("library".to_owned(), r#"{"compact":true}"#.to_owned()),
                ("streamline.encoders".to_owned(), "{}".to_owned()),
            ])
        );
    }

    #[test]
    fn a_new_set_replaces_the_defaults_of_that_module_only() {
        let (_dir, defaults) = fixture();
        defaults.set("library", r#"{"compact":true}"#).unwrap();
        defaults.set("deck", r#"{"tips":true}"#).unwrap();

        defaults.set("library", "{}").unwrap();

        let all = defaults.all().unwrap();
        assert_eq!(all["library"], "{}");
        assert_eq!(all["deck"], r#"{"tips":true}"#);
    }

    #[test]
    fn the_defaults_are_there_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("streamline.db");
        let defaults = open(&path);
        defaults.set("library", r#"{"compact":true}"#).unwrap();
        drop(defaults);

        let restarted = open(&path);

        assert_eq!(restarted.all().unwrap()["library"], r#"{"compact":true}"#);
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

        defaults.set("library", "{}").unwrap();

        assert_eq!(defaults.all().unwrap().len(), 1);
        let reader = lock(&defaults.db_reader);
        assert_eq!(
            streamline_db::settings::get(&reader, "ui.snapWindows")
                .unwrap()
                .as_deref(),
            Some("false")
        );
    }
}
