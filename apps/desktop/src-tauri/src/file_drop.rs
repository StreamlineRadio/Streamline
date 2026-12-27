//! Files the user drops on a window from the file manager. A command that opens a file the webview
//! names only takes one of the last few drops, so the webview can't open a path the user didn't hand
//! it. The webview hears of a drop through the store, as a `dropped` event of the `host` instance,
//! and of the cursor while files are dragged over the window, as the live field `over`:
//! `{x, y, dragged}`, or null when no files are over the window. `dragged` is `{files, folders}`:
//! whether there are files and folders among them, or null until the disk has said so. Only drops
//! and drags on the main window count: the position is in that window, and the event reaches every
//! subscriber of the store, so a pop-out would hit-test it in the wrong window. The webview doesn't
//! hear of a plugin that is dropped, wherever that is: it goes to whoever installs it.

#[cfg(not(target_os = "windows"))]
mod native;
#[cfg(target_os = "linux")]
mod webkitgtk;
#[cfg(any(target_os = "windows", test))]
mod webview2;

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use serde::Deserialize;
use serde_json::{Map, json};
use streamline_core::store::{FieldType, InterfaceSchema, Store};
use streamline_plugin_host::is_package_file;

#[cfg(target_os = "macos")]
pub use native::on_window_event;
#[cfg(target_os = "linux")]
pub use webkitgtk::take_file_drags;
#[cfg(target_os = "windows")]
pub use webview2::listen;

use crate::system::is_network_path;

pub const INTERFACE: &str = "streamline:file-drop@1";

/// How many drops count. The user can drop again before the webview has taken the drop before, and
/// it can take one twice: the Library checks the paths, asks a question and then adds them.
const KEPT_DROPS: usize = 8;

pub struct DroppedFiles {
    store: Arc<Store>,
    /// The paths of the last [`KEPT_DROPS`] drops, the newest last.
    drops: Mutex<VecDeque<Vec<PathBuf>>>,
    /// Held while it is published, so the webview gets the changes in order.
    drag: Mutex<Drag>,
    install: OnceLock<Box<dyn Fn(PathBuf) + Send + Sync>>,
}

/// The files that are dragged over the window now.
#[derive(Default)]
struct Drag {
    /// Goes up at the start and the end of a drag, so what the disk says about an earlier one is
    /// not taken for this one.
    number: u64,
    /// The cursor in CSS pixels of the window, or `None` when no files are over it.
    at: Option<(f64, f64)>,
    /// `None` until the disk has said so.
    kinds: Option<Kinds>,
}

/// What is among the files that are dragged. A path that is not there or can't be read is neither.
/// On Windows the page says it, and goes by the extensions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
struct Kinds {
    files: bool,
    folders: bool,
}

impl DroppedFiles {
    pub fn new(store: Arc<Store>) -> Self {
        store.register_interface(
            INTERFACE,
            InterfaceSchema::new()
                .event("dropped")
                .live_field("over", FieldType::Json),
        );
        let this = Self {
            store,
            drops: Mutex::default(),
            drag: Mutex::new(Drag::default()),
            install: OnceLock::new(),
        };
        this.publish(&this.drag());
        this
    }

    /// `install` gets every plugin that the user drops on the window. It must not wait: a drop comes
    /// in on the main thread.
    pub fn install_with(&self, install: impl Fn(PathBuf) + Send + Sync + 'static) {
        let is_first = self.install.set(Box::new(install)).is_ok();
        debug_assert!(is_first, "one place installs plugins");
    }

    /// The user drags `paths` onto the window, at `x`, `y` in CSS pixels of it. Which of them are
    /// folders is looked up on another thread, as a slow drive can take long to say so.
    #[cfg_attr(
        all(target_os = "windows", not(debug_assertions)),
        expect(
            dead_code,
            reason = "the page says it there, and dev-inspect is not in a release"
        )
    )]
    pub fn enter(self: &Arc<Self>, paths: Vec<PathBuf>, x: f64, y: f64) {
        if paths.is_empty() {
            return;
        }
        let number = self.start_drag(x, y);
        let this = Arc::clone(self);
        tauri::async_runtime::spawn_blocking(move || {
            if let Some(kinds) = kinds_of(&paths, || this.drag().number == number) {
                this.found(number, kinds);
            }
        });
    }

    /// The files left the window, or were dropped.
    pub fn left(&self) {
        self.renew_drag(None);
    }

    /// Starts a drag, and returns its number.
    fn start_drag(&self, x: f64, y: f64) -> u64 {
        self.renew_drag(Some((x, y)))
    }

    fn renew_drag(&self, at: Option<(f64, f64)>) -> u64 {
        let mut drag = self.drag();
        *drag = Drag {
            number: drag.number + 1,
            at,
            kinds: None,
        };
        self.publish(&drag);
        drag.number
    }

    /// The disk said what is dragged, if that drag still goes on.
    fn found(&self, number: u64, kinds: Kinds) {
        let mut drag = self.drag();
        if drag.number == number {
            drag.kinds = Some(kinds);
            self.publish(&drag);
        }
    }

    fn drag(&self) -> MutexGuard<'_, Drag> {
        self.drag.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn publish(&self, drag: &Drag) {
        let dragged = drag
            .kinds
            .map(|kinds| json!({"files": kinds.files, "folders": kinds.folders}));
        let over = drag
            .at
            .map(|(x, y)| json!({"x": x, "y": y, "dragged": dragged}));
        let changes = Map::from_iter([("over".to_owned(), over.into())]);
        if let Err(err) = self.store.publish("host", INTERFACE, changes) {
            tracing::error!(?err, "the drag position did not reach the webview");
        }
    }

    /// Takes the files of a new drop, in place of the oldest one's when there are too many, without
    /// telling the webview.
    pub fn set(&self, paths: Vec<PathBuf>) {
        let mut drops = self.drops.lock().unwrap_or_else(PoisonError::into_inner);
        if drops.len() == KEPT_DROPS {
            drops.pop_front();
        }
        drops.push_back(paths);
    }

    /// The user dropped `paths` at `x`, `y` in CSS pixels of the window, with Shift held or not. A
    /// path that isn't UTF-8 can't come back as a command argument, so the webview doesn't get it.
    /// Without paths it only ends the drag.
    pub fn dropped(&self, paths: Vec<PathBuf>, x: f64, y: f64, shift: bool) {
        self.left();
        let (plugins, paths): (Vec<_>, Vec<_>) =
            paths.into_iter().partition(|path| is_package_file(path));
        if !paths.is_empty() {
            let names: Vec<&str> = paths.iter().filter_map(|path| path.to_str()).collect();
            let payload = json!({"paths": names, "x": x, "y": y, "shift": shift});
            self.set(paths);
            if let Err(err) = self.store.emit("host", INTERFACE, "dropped", payload) {
                tracing::error!(?err, "the drop did not reach the webview");
            }
        }
        // Last, as this can put a window over `x`, `y`. The webview looks at what is there as soon as
        // it hears of the drop, and it hears of everything in this order.
        if let Some(install) = self.install.get() {
            plugins.into_iter().for_each(install);
        }
    }

    pub fn contains(&self, path: &Path) -> bool {
        self.drops
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .flatten()
            .any(|dropped| dropped == path)
    }
}

/// The dragged items that are a file or a folder of the system. Any other URI, such as a link from a
/// browser, comes as if it were a path too, but only a real one is absolute.
fn files_and_folders(items: &[PathBuf]) -> Vec<PathBuf> {
    items
        .iter()
        .filter(|path| path.is_absolute())
        .cloned()
        .collect()
}

/// The paths without the ones inside a folder that is also among them, whose add holds them
/// already. One behind a link in that folder stays, as an add doesn't follow the link. This asks
/// the disk about links, so it is not for the main thread, nor for network paths.
pub fn outermost<P: AsRef<Path>>(paths: Vec<P>) -> Vec<P> {
    let all: HashSet<PathBuf> = paths
        .iter()
        .map(|path| path.as_ref().to_path_buf())
        .collect();
    let is_in_another = |path: &Path| {
        path.ancestors()
            .skip(1)
            .position(|folder| all.contains(folder))
            .is_some_and(|between| !path.ancestors().take(between + 1).any(Path::is_symlink))
    };
    paths
        .into_iter()
        .filter(|path| !is_in_another(path.as_ref()))
        .collect()
}

/// Asks the disk what is among the paths, until it knows there are both. `None` once they are not
/// dragged any more. A plugin is left out, as no window in there takes it. A network path is left out: opening one would send the user's Windows
/// credentials to its server, and an add refuses it. So is a path that isn't UTF-8, which the
/// webview doesn't get, and one that is in a dragged folder already.
fn kinds_of(paths: &[PathBuf], still_dragged: impl Fn() -> bool) -> Option<Kinds> {
    let mut kinds = Kinds::default();
    let readable = paths
        .iter()
        .filter(|path| !is_network_path(path) && path.to_str().is_some() && !is_package_file(path))
        .collect();
    for path in outermost::<&PathBuf>(readable) {
        if !still_dragged() {
            return None;
        }
        if let Ok(metadata) = path.metadata() {
            kinds.files |= metadata.is_file();
            kinds.folders |= metadata.is_dir();
        }
        if kinds.files && kinds.folders {
            break;
        }
    }
    Some(kinds)
}

#[cfg(test)]
mod tests {
    use std::thread;
    use std::time::{Duration, Instant};

    use serde_json::Value;
    use streamline_core::store::{QUEUE_CAPACITY, StoreMessage};

    use super::*;

    pub(super) fn dropped_payload(store: &Store, drop: impl FnOnce()) -> Option<Value> {
        let subscription = store.subscribe(QUEUE_CAPACITY);
        drop();
        let messages = tauri::async_runtime::block_on(subscription.messages());
        messages.into_iter().find_map(|message| match message {
            StoreMessage::Event {
                instance, payload, ..
            } if instance == "host" => Some(payload),
            _ => None,
        })
    }

    #[test]
    fn the_files_of_a_drop_still_count_after_the_next_one() {
        let dropped = DroppedFiles::new(Arc::new(Store::new(1)));
        let songs = ["/music/a.mp3", "/music/b.mp3"].map(PathBuf::from);
        assert!(!dropped.contains(&songs[0]));

        dropped.dropped(songs.to_vec(), 0.0, 0.0, false);
        dropped.dropped(vec!["/music/c.mp3".into()], 0.0, 0.0, false);

        assert!(songs.iter().all(|song| dropped.contains(song)));
        assert!(dropped.contains(Path::new("/music/c.mp3")));
        assert!(!dropped.contains(Path::new("/music/d.mp3")));
        assert!(!dropped.contains(Path::new("/music")));
    }

    #[test]
    fn the_oldest_drop_no_longer_counts_once_there_are_too_many() {
        let dropped = DroppedFiles::new(Arc::new(Store::new(1)));
        let song = |number: usize| PathBuf::from(format!("/music/{number}.mp3"));

        for number in 0..=KEPT_DROPS {
            dropped.dropped(vec![song(number)], 0.0, 0.0, false);
        }

        assert!(!dropped.contains(&song(0)));
        assert!((1..=KEPT_DROPS).all(|number| dropped.contains(&song(number))));
    }

    #[test]
    fn the_webview_hears_where_the_files_were_dropped() {
        let store = Arc::new(Store::new(1));
        let dropped = DroppedFiles::new(Arc::clone(&store));

        let payload = dropped_payload(&store, || {
            dropped.dropped(vec!["/music/a.mp3".into()], 120.5, 80.0, false);
        });

        assert_eq!(
            payload,
            Some(json!({"paths": ["/music/a.mp3"], "x": 120.5, "y": 80.0, "shift": false}))
        );
    }

    #[test]
    fn a_plugin_goes_to_whoever_installs_it_and_the_rest_of_the_drop_to_the_webview() {
        let store = Arc::new(Store::new(1));
        let dropped = DroppedFiles::new(Arc::clone(&store));
        let installed = Arc::new(Mutex::new(Vec::new()));
        dropped.install_with({
            let installed = Arc::clone(&installed);
            move |path| installed.lock().unwrap().push(path)
        });

        let of_both = dropped_payload(&store, || {
            let paths = ["/a.slplugin", "/music/a.mp3", "/B.SLPLUGIN"].map(PathBuf::from);
            dropped.dropped(paths.to_vec(), 1.0, 2.0, false);
        });
        let of_a_plugin = dropped_payload(&store, || {
            dropped.dropped(vec!["/c.slplugin".into()], 1.0, 2.0, false);
        });

        assert_eq!(of_both.unwrap()["paths"], json!(["/music/a.mp3"]));
        assert_eq!(of_a_plugin, None);
        assert_eq!(
            *installed.lock().unwrap(),
            ["/a.slplugin", "/B.SLPLUGIN", "/c.slplugin"].map(PathBuf::from)
        );
        assert!(!dropped.contains(Path::new("/a.slplugin")));
    }

    #[test]
    fn the_webview_hears_of_the_files_before_a_window_for_a_plugin_can_be_over_them() {
        const WINDOW: &str = "test:window@1";
        let store = Arc::new(Store::new(1));
        store.register_interface(
            WINDOW,
            InterfaceSchema::new().field("open", FieldType::Bool),
        );
        let dropped = DroppedFiles::new(Arc::clone(&store));
        dropped.install_with({
            let store = Arc::clone(&store);
            move |_| {
                let changes = Map::from_iter([("open".to_owned(), true.into())]);
                store.publish("host", WINDOW, changes).unwrap();
            }
        });
        let subscription = store.subscribe(QUEUE_CAPACITY);

        let paths = ["/a.slplugin", "/music/a.mp3"].map(PathBuf::from);
        dropped.dropped(paths.to_vec(), 1.0, 2.0, false);

        let messages = tauri::async_runtime::block_on(subscription.messages());
        let interfaces: Vec<_> = messages
            .into_iter()
            .filter_map(|message| match message {
                StoreMessage::Event { interface, .. } | StoreMessage::Patch { interface, .. } => {
                    Some(interface)
                }
                _ => None,
            })
            .collect();
        assert_eq!(interfaces, [INTERFACE, WINDOW]);
    }

    #[test]
    fn the_webview_hears_that_shift_was_held_at_the_drop() {
        let store = Arc::new(Store::new(1));
        let dropped = DroppedFiles::new(Arc::clone(&store));

        let payload = dropped_payload(&store, || {
            dropped.dropped(vec!["/music/a.mp3".into()], 1.0, 2.0, true);
        });

        assert_eq!(payload.unwrap()["shift"], true);
    }

    /// What the webview has as the latest cursor position, from the snapshot a new subscriber gets.
    pub(super) fn over_in_store(store: &Store) -> Value {
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let messages = tauri::async_runtime::block_on(subscription.messages());
        messages
            .into_iter()
            .find_map(|message| match message {
                StoreMessage::Snapshot { entries, .. } => entries
                    .into_iter()
                    .find(|entry| entry.instance == "host" && entry.interface == INTERFACE)
                    .map(|entry| entry.state["over"].clone()),
                _ => None,
            })
            .expect("the snapshot has the drop interface")
    }

    #[test]
    fn no_files_are_over_the_window_at_the_start() {
        let store = Arc::new(Store::new(1));
        let _dropped = DroppedFiles::new(Arc::clone(&store));

        assert_eq!(over_in_store(&store), Value::Null);
    }

    #[test]
    fn the_webview_hears_where_the_cursor_is_while_files_are_dragged_over_the_window() {
        let store = Arc::new(Store::new(1));
        let dropped = DroppedFiles::new(Arc::clone(&store));
        let subscription = store.subscribe(QUEUE_CAPACITY);

        dropped.start_drag(10.0, 20.0);
        dropped.start_drag(120.5, 80.0);

        let live = tauri::async_runtime::block_on(subscription.next(Instant::now())).live;
        assert_eq!(live.len(), 1, "only the latest position goes out");
        assert_eq!(live[0].field, "over");
        let over = json!({"x": 120.5, "y": 80.0, "dragged": null});
        assert_eq!(live[0].value, over);
        assert_eq!(over_in_store(&store), over);
    }

    /// Waits until the webview hears what is in the files that are dragged.
    pub(super) fn dragged_in_store(store: &Store) -> Value {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let dragged = over_in_store(store)["dragged"].clone();
            if !dragged.is_null() {
                return dragged;
            }
            assert!(Instant::now() < deadline, "nobody looked at the files");
            thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn the_webview_hears_whether_files_and_folders_are_dragged_over_the_window() {
        let dir = tempfile::tempdir().unwrap();
        let (song, folder) = (dir.path().join("a.mp3"), dir.path().join("Pop"));
        std::fs::write(&song, b"audio").unwrap();
        std::fs::create_dir(&folder).unwrap();
        let song_in_folder = folder.join("b.mp3");
        std::fs::write(&song_in_folder, b"audio").unwrap();
        let gone = dir.path().join("gone.mp3");
        let store = Arc::new(Store::new(1));
        let dropped = Arc::new(DroppedFiles::new(Arc::clone(&store)));

        for (paths, files, folders) in [
            (vec![song.clone()], true, false),
            (vec![folder.clone()], false, true),
            (vec![folder.clone(), song.clone()], true, true),
            (vec![gone.clone()], false, false),
            (vec![song_in_folder, folder], false, true),
            (vec![gone, song], true, false),
        ] {
            dropped.enter(paths, 10.0, 20.0);
            assert_eq!(
                dragged_in_store(&store),
                json!({"files": files, "folders": folders})
            );
        }
    }

    #[test]
    fn a_disk_that_answers_after_the_files_left_says_nothing_about_the_next_drag() {
        let store = Arc::new(Store::new(1));
        let dropped = Arc::new(DroppedFiles::new(Arc::clone(&store)));
        let slow = dropped.start_drag(10.0, 20.0);
        dropped.left();
        dropped.found(slow, Kinds::default());
        assert_eq!(over_in_store(&store), Value::Null);

        let next = dropped.start_drag(30.0, 40.0);
        dropped.found(slow, Kinds::default());
        assert_eq!(over_in_store(&store)["dragged"], Value::Null);

        let song_only = Kinds {
            files: true,
            folders: false,
        };
        dropped.found(next, song_only);
        assert_eq!(
            over_in_store(&store)["dragged"],
            json!({"files": true, "folders": false})
        );
    }

    #[test]
    fn the_files_are_only_looked_at_while_they_are_dragged() {
        let dir = tempfile::tempdir().unwrap();
        let paths = [dir.path().to_path_buf()];

        assert_eq!(kinds_of(&paths, || false), None);
        assert_eq!(
            kinds_of(&paths, || true),
            Some(Kinds {
                files: false,
                folders: true
            })
        );
    }

    #[test]
    fn paths_inside_another_of_the_paths_are_left_out() {
        let paths = |names: &[&str]| -> Vec<PathBuf> {
            names.iter().map(|name| Path::new(name).into()).collect()
        };

        assert_eq!(
            outermost(paths(&[
                "Pop/Live/Deeper",
                "Popular",
                "Pop",
                "Rock/a.mp3",
                "Pop/Live"
            ])),
            paths(&["Popular", "Pop", "Rock/a.mp3"])
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_path_behind_a_link_stays_because_an_add_of_the_folder_skips_the_link() {
        let dir = tempfile::tempdir().unwrap();
        let (pop, elsewhere) = (dir.path().join("Pop"), dir.path().join("elsewhere"));
        std::fs::create_dir(&pop).unwrap();
        std::fs::create_dir_all(elsewhere.join("Live")).unwrap();
        let link = pop.join("link");
        std::os::unix::fs::symlink(&elsewhere, &link).unwrap();
        let behind_link = link.join("Live");

        assert_eq!(
            outermost(vec![pop.clone(), link.clone()]),
            [pop.clone(), link.clone()]
        );
        assert_eq!(
            outermost(vec![behind_link.clone(), pop.clone()]),
            [behind_link.clone(), pop]
        );
        assert_eq!(outermost(vec![behind_link, link.clone()]), [link]);
    }

    #[cfg(windows)]
    #[test]
    fn a_network_path_is_not_looked_at_during_a_drag() {
        let share = [PathBuf::from(r"\\server\share\Pop")];

        assert_eq!(kinds_of(&share, || true), Some(Kinds::default()));
    }

    #[test]
    fn the_cursor_is_gone_once_the_files_leave_or_are_dropped() {
        let store = Arc::new(Store::new(1));
        let dropped = DroppedFiles::new(Arc::clone(&store));

        dropped.start_drag(10.0, 20.0);
        dropped.left();
        assert_eq!(over_in_store(&store), Value::Null);

        dropped.start_drag(10.0, 20.0);
        dropped.dropped(vec!["/music/a.mp3".into()], 10.0, 20.0, false);
        assert_eq!(over_in_store(&store), Value::Null);
    }

    #[cfg(unix)]
    #[test]
    fn a_path_that_is_not_utf8_stays_out_of_the_webview() {
        use std::os::unix::ffi::OsStrExt;

        let store = Arc::new(Store::new(1));
        let dropped = DroppedFiles::new(Arc::clone(&store));
        let not_utf8 = PathBuf::from(std::ffi::OsStr::from_bytes(b"/music/\xff.mp3"));

        let payload = dropped_payload(&store, || {
            dropped.dropped(vec![not_utf8, "/music/b.mp3".into()], 0.0, 0.0, false);
        });

        assert_eq!(payload.unwrap()["paths"], json!(["/music/b.mp3"]));
    }
}
