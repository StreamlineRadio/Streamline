//! Tells the user once about each new file in the plugin folder, in a message with a button that
//! opens the install window. A message stays until the user does something with it. After that the
//! file gets no other one, unless it changes.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use streamline_core::pool::JobHandle;
use streamline_core::toasts::{Toast, ToastOutcome, Toasts};
use streamline_db::{Connection, Writer, settings};
use streamline_plugin_host::{Candidate, Discovery, PluginSource, one_line};
use tokio::runtime::Handle;

use crate::plugin_installs::{PluginInstalls, isolated};

/// In the `settings` table.
const SEEN_KEY: &str = "pluginFolder.seen";

/// The files by name, each with what tells it from a later one with that name.
type Files = BTreeMap<String, String>;

pub struct PluginFolder {
    pub installs: Arc<PluginInstalls>,
    pub toasts: Arc<Toasts>,
    pub db_writer: Arc<Writer>,
    pub tasks: Handle,
}

impl PluginFolder {
    /// Waits for the scan, and then shows the messages.
    pub async fn announce_found(
        self: Arc<Self>,
        scan: JobHandle<Option<Discovery>>,
        database: PathBuf,
    ) {
        let Ok(Some(found)) = scan.join().await else {
            return;
        };
        let announced =
            tauri::async_runtime::spawn_blocking(move || match streamline_db::open(&database) {
                Ok(conn) => self.announce(&found, &conn),
                Err(err) => tracing::warn!(%err, "can't tell which plugins are new"),
            });
        announced.await.expect("showing messages does not panic");
    }

    /// Shows a message for every file that a scan found and the user never had one about. It asks the
    /// disk about each, so it is work for a background thread.
    fn announce(self: &Arc<Self>, found: &Discovery, conn: &Connection) {
        let seen = seen(conn).unwrap_or_else(|err| {
            tracing::warn!(%err, "can't read which files of the plugin folder the user saw");
            Files::new()
        });
        let files: Vec<_> = found
            .candidates
            .iter()
            .filter_map(|candidate| Some((candidate, name(&candidate.path)?)))
            .filter_map(|(candidate, name)| Some((candidate, name, stamp(&candidate.path)?)))
            .collect();
        let here: Arc<Files> = Arc::new(
            files
                .iter()
                .map(|(_, name, stamp)| (name.clone(), stamp.clone()))
                .collect(),
        );
        for (candidate, name, stamp) in files {
            if seen.get(&name) != Some(&stamp) && !is_installed(candidate, found) {
                self.announce_file(&candidate.path, name, Arc::clone(&here));
            }
        }
    }

    /// Has the files of a plugin that the user removed count as seen, once the scan found them. They
    /// stay in the folder, and none asks to install it again.
    pub async fn leave_out(self: Arc<Self>, scan: JobHandle<Option<Discovery>>, module_id: String) {
        if let Ok(Some(found)) = scan.join().await {
            let left_out = tauri::async_runtime::spawn_blocking(move || {
                self.remember(files_of(&module_id, &found), |_, _| true);
            });
            left_out.await.expect("asking for files does not panic");
        }
    }

    /// Adds files that the user saw to those that are kept, which are the ones that `stays` says so of.
    fn remember(&self, files: Files, stays: impl Fn(&str, &str) -> bool + Send + 'static) {
        let written = self.db_writer.write(move |conn| {
            let mut seen = seen(conn)?;
            seen.retain(|name, stamp| stays(name, stamp));
            seen.extend(files);
            let stored = serde_json::to_string(&seen).expect("names and stamps are JSON");
            settings::set(conn, SEEN_KEY, &stored)
        });
        if let Err(err) = written {
            tracing::warn!(%err, "can't save which files of the plugin folder the user saw");
        }
    }

    fn announce_file(self: &Arc<Self>, path: &Path, name: String, here: Arc<Files>) {
        let message = Toast::info("plugin_folder_new").param("file", isolated(&one_line(&name)));
        let (_, answer) = self
            .toasts
            .raise_with_action(message, "plugin_folder_install");
        let folder = Arc::clone(self);
        let path = path.to_owned();
        self.tasks.spawn(async move {
            // One that nobody closed comes again at the next start.
            let Ok(outcome @ (ToastOutcome::Clicked | ToastOutcome::Dismissed)) = answer.await
            else {
                return;
            };
            let file = here.get(&name).map(|stamp| (name, stamp.clone()));
            folder.remember(file.into_iter().collect(), move |other, stamp| {
                here.get(other).is_some_and(|it| it == stamp)
            });
            if outcome == ToastOutcome::Clicked {
                folder.installs.open(path, PluginSource::DropIn);
            }
        });
    }
}

fn seen(conn: &Connection) -> Result<Files, streamline_db::Error> {
    let stored = settings::get(conn, SEEN_KEY)?;
    Ok(stored
        .and_then(|stored| serde_json::from_str(&stored).ok())
        .unwrap_or_default())
}

/// Whether this very package is installed already, as it is after the user installed it from here.
fn is_installed(candidate: &Candidate, found: &Discovery) -> bool {
    candidate.outcome.as_ref().is_ok_and(|offer| {
        let mut installed = found.installed.iter();
        installed.any(|it| it.id == offer.manifest.id && it.sha256 == offer.sha256)
    })
}

/// Every version of the plugin that the scan found in the folder.
fn files_of(module_id: &str, found: &Discovery) -> Files {
    let candidates = found.candidates.iter().filter(|candidate| {
        let offer = candidate.outcome.as_ref();
        offer.is_ok_and(|offer| offer.manifest.id.as_str() == module_id)
    });
    candidates
        .filter_map(|it| Some((name(&it.path)?, stamp(&it.path)?)))
        .collect()
}

fn name(path: &Path) -> Option<String> {
    Some(path.file_name()?.to_string_lossy().into_owned())
}

/// Changes when the file does. Most files that can't be installed have no checksum to go by.
fn stamp(path: &Path) -> Option<String> {
    let metadata = path.metadata().ok()?;
    let changed = metadata.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some(format!("{}-{}", metadata.len(), changed.as_millis()))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::thread;
    use std::time::{Duration, Instant};

    use serde_json::Value;
    use streamline_core::toasts;
    use streamline_db::plugins;
    use streamline_plugin_host::discover;

    use super::*;
    use crate::plugin_installs::tests::{JINGLES, Rig, write_package};

    /// The app with a plugin folder.
    struct App {
        rig: Rig,
        folder: Arc<PluginFolder>,
        database: PathBuf,
        drop_in: PathBuf,
    }

    impl App {
        fn new() -> Self {
            let rig = Rig::new();
            let database = rig.folder.path().join("modules.db");
            let drop_in = rig.folder.path().join("drop-in");
            fs::create_dir(&drop_in).unwrap();
            let folder = Arc::new(PluginFolder {
                installs: Arc::clone(&rig.installs),
                toasts: Arc::clone(&rig.toasts),
                db_writer: Arc::new(Writer::spawn(streamline_db::open(&database).unwrap())),
                tasks: tauri::async_runtime::handle().inner().clone(),
            });
            App {
                rig,
                folder,
                database,
                drop_in,
            }
        }

        fn scan(&self, conn: &Connection) -> Discovery {
            let installed = plugins::list(conn).unwrap();
            let bundled = crate::plugin_discovery::bundled();
            let plugins = self.rig.folder.path().join("plugins");
            discover(&self.drop_in, &plugins, installed, &bundled, || false).unwrap()
        }

        /// What a start of the app does. Gives the files that there are new messages about.
        fn start(&self) -> Vec<String> {
            let before = self.open().len();
            let conn = streamline_db::open(&self.database).unwrap();
            self.folder.announce(&self.scan(&conn), &conn);
            let open = self.open().into_iter().skip(before);
            open.map(|toast| {
                let file = toast["params"]["file"].as_str().unwrap();
                file.trim_matches(['\u{2068}', '\u{2069}']).to_owned()
            })
            .collect()
        }

        fn open(&self) -> Vec<Value> {
            self.rig
                .field(toasts::INTERFACE)
                .as_array()
                .unwrap()
                .clone()
        }

        /// The user answers the only message, and the app has remembered it.
        fn answer(&self, clicks: bool) {
            let [toast] = &self.open()[..] else {
                panic!("there is one message");
            };
            assert_eq!(toast["countdownMs"], Value::Null);
            let before = self.remembered();
            let id = toast["id"].as_u64().unwrap() as toasts::ToastId;
            assert!(self.rig.toasts.close(id, clicks));
            self.until_other_than(&before);
        }

        fn remembered(&self) -> Option<String> {
            let conn = streamline_db::open(&self.database).unwrap();
            settings::get(&conn, SEEN_KEY).unwrap()
        }

        fn until_other_than(&self, before: &Option<String>) {
            let deadline = Instant::now() + Duration::from_secs(10);
            while self.remembered() == *before {
                assert!(Instant::now() < deadline, "it is not remembered");
                thread::sleep(Duration::from_millis(5));
            }
        }
    }

    #[test]
    fn a_new_file_gets_one_message_and_another_once_it_changes() {
        let app = App::new();
        assert_eq!(app.start(), [""; 0]);
        let file = app.drop_in.join("jingles.slplugin");
        fs::write(&file, "half copied").unwrap();

        assert_eq!(app.start(), ["jingles.slplugin"]);
        app.answer(false);
        assert_eq!(app.start(), [""; 0]);

        write_package(&file, JINGLES, "1.0.0");
        assert_eq!(app.start(), ["jingles.slplugin"]);
        app.answer(false);
        assert_eq!(app.start(), [""; 0]);
        assert_eq!(
            app.rig.field(crate::plugin_installs::INTERFACE),
            Value::Null
        );
    }

    #[test]
    fn a_file_of_a_plugin_that_was_removed_does_not_ask_again() {
        let app = App::new();
        app.rig.install("1.0.0");
        let file = app.drop_in.join("jingles.slplugin");
        write_package(&file, JINGLES, "1.0.0");
        write_package(
            &app.drop_in.join("other.slplugin"),
            "com.alice.other",
            "1.0.0",
        );
        app.rig.installs.remove(JINGLES, true).unwrap();
        let conn = streamline_db::open(&app.database).unwrap();
        let pool = streamline_core::pool::BackgroundPool::new();
        let found = app.scan(&conn);
        let lane = streamline_core::pool::Lane::Bulk;
        let scan = pool.submit(lane, "scan", move |_| Some(found)).unwrap();

        let folder = Arc::clone(&app.folder);
        tauri::async_runtime::block_on(folder.leave_out(scan, JINGLES.to_owned()));
        app.until_other_than(&None);

        assert_eq!(app.start(), ["other.slplugin"]);
        write_package(&file, JINGLES, "2.0.0");
        assert_eq!(app.start(), ["jingles.slplugin", "other.slplugin"]);
    }

    #[test]
    fn a_message_that_nobody_answered_comes_again_at_the_next_start() {
        let app = App::new();
        write_package(&app.drop_in.join("a.slplugin"), JINGLES, "1.0.0");

        assert_eq!(app.start(), ["a.slplugin"]);
        assert_eq!(app.start(), ["a.slplugin"]);
    }

    #[test]
    fn the_button_opens_the_window_and_an_installed_file_gets_no_message() {
        let app = App::new();
        let file = app.drop_in.join("a.slplugin");
        write_package(&file, JINGLES, "1.0.0");
        app.start();

        app.answer(true);
        let asking = app.rig.until("a.slplugin", "asking");
        app.rig
            .installs
            .confirm(asking["id"].as_u64().unwrap() as u32);
        app.rig.until("a.slplugin", "installed");

        assert_eq!(app.rig.installed()[0].source, PluginSource::DropIn);
        fs::rename(&file, app.drop_in.join("under-another-name.slplugin")).unwrap();
        assert_eq!(app.start(), [""; 0]);
    }
}
