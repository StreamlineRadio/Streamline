//! Files the user drops on a window from the file manager. A command that opens a file the webview
//! names only takes one of the last drop, so the webview can't open a path the user didn't hand
//! it. The webview hears of a drop through the store, as a `dropped` event of the `host` instance,
//! and of the cursor while files are dragged over the window, as the live field `over`:
//! `{x, y, dragged}`, or null when no files are over the window. `dragged` is `{files, folders}`:
//! whether there are files and folders among them, or null until the disk has said so. Only drops
//! and drags on the main window count: the position is in that window, and the event reaches every
//! subscriber of the store, so a pop-out would hit-test it in the wrong window.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde_json::{Map, json};
use streamline_core::store::{FieldType, InterfaceSchema, Store};
use tauri::{
    DragDropEvent, LogicalPosition, Manager, PhysicalPosition, Runtime, Window, WindowEvent,
};

use crate::lifecycle::MAIN_WINDOW;
use crate::system::is_network_path;

pub const INTERFACE: &str = "streamline:file-drop@1";

pub struct DroppedFiles {
    store: Arc<Store>,
    paths: Mutex<Vec<PathBuf>>,
    /// Held while it is published, so the webview gets the changes in order.
    drag: Mutex<Drag>,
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
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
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
            paths: Mutex::new(Vec::new()),
            drag: Mutex::new(Drag::default()),
        };
        this.publish(&this.drag());
        this
    }

    /// The user drags `paths` onto the window, at `x`, `y` in CSS pixels of it. Which of them are
    /// folders is looked up on another thread, as a slow drive can take long to say so.
    pub fn enter(self: &Arc<Self>, paths: Vec<PathBuf>, x: f64, y: f64) {
        let number = self.start_drag(x, y);
        let this = Arc::clone(self);
        tauri::async_runtime::spawn_blocking(move || {
            if let Some(kinds) = kinds_of(&paths, || this.drag().number == number) {
                this.found(number, kinds);
            }
        });
    }

    /// The files are dragged over the window, at `x`, `y` in CSS pixels of it.
    pub fn over(&self, x: f64, y: f64) {
        let mut drag = self.drag();
        drag.at = Some((x, y));
        self.publish(&drag);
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

    /// Takes the files of a new drop in place of the last one's, without telling the webview.
    pub fn set(&self, paths: Vec<PathBuf>) {
        *self.paths.lock().unwrap_or_else(PoisonError::into_inner) = paths;
    }

    /// The user dropped `paths` at `x`, `y` in CSS pixels of the window, with Shift held or not. A
    /// path that isn't UTF-8 can't come back as a command argument, so the webview doesn't get it.
    pub fn dropped(&self, paths: Vec<PathBuf>, x: f64, y: f64, shift: bool) {
        let names: Vec<&str> = paths.iter().filter_map(|path| path.to_str()).collect();
        let payload = json!({"paths": names, "x": x, "y": y, "shift": shift});
        self.set(paths);
        self.left();
        if let Err(err) = self.store.emit("host", INTERFACE, "dropped", payload) {
            tracing::error!(?err, "the drop did not reach the webview");
        }
    }

    pub fn contains(&self, path: &Path) -> bool {
        self.paths
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .any(|dropped| dropped == path)
    }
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
/// dragged any more. A network path is left out: opening one would send the user's Windows
/// credentials to its server, and an add refuses it. So is a path that isn't UTF-8, which the
/// webview doesn't get, and one that is in a dragged folder already.
fn kinds_of(paths: &[PathBuf], still_dragged: impl Fn() -> bool) -> Option<Kinds> {
    let mut kinds = Kinds::default();
    let readable = paths
        .iter()
        .filter(|path| !is_network_path(path) && path.to_str().is_some())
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

/// Tauri runs this on the main thread, before the webview can call back with one of the paths.
pub fn on_window_event<R: Runtime>(window: &Window<R>, event: &WindowEvent) {
    if window.label() != MAIN_WINDOW {
        return;
    }
    let WindowEvent::DragDrop(event) = event else {
        return;
    };
    let dropped_files = window.state::<Arc<DroppedFiles>>();
    let scale_factor = window.scale_factor().unwrap_or(1.0);
    match event {
        DragDropEvent::Enter { paths, position } => {
            let position = css_position(*position, scale_factor);
            dropped_files.enter(paths.clone(), position.x, position.y);
        }
        DragDropEvent::Over { position } => {
            let position = css_position(*position, scale_factor);
            dropped_files.over(position.x, position.y);
        }
        DragDropEvent::Leave => dropped_files.left(),
        DragDropEvent::Drop { paths, position } => {
            let position = css_position(*position, scale_factor);
            dropped_files.dropped(paths.clone(), position.x, position.y, shift_held());
        }
        _ => {}
    }
}

/// Where in the webview a drop landed, in CSS pixels. wry hands on the position as the system gives
/// it, and tauri calls it physical everywhere. Only Windows gives screen pixels: GTK and AppKit
/// have already taken the scale out.
fn css_position(position: PhysicalPosition<f64>, scale_factor: f64) -> LogicalPosition<f64> {
    if cfg!(target_os = "windows") {
        position.to_logical(scale_factor)
    } else {
        LogicalPosition::new(position.x, position.y)
    }
}

/// Whether Shift is down right now. The drop event doesn't say, and the webview hears of no key
/// while the program the files come from holds the drag, so the keyboard is asked.
///
/// On Wayland, GDK only hears of modifier keys while the window has the keyboard focus, and during
/// a drag from another program that program has it. Shift then reads as it was when the window
/// lost the focus, which is nearly always up, so a drop with Shift held acts like a plain drop.
#[cfg(target_os = "linux")]
fn shift_held() -> bool {
    use gtk::gdk::{Display, Keymap, ModifierType};

    gtk::is_initialized_main_thread()
        && Display::default()
            .and_then(|display| Keymap::for_display(&display))
            .is_some_and(|keymap| keymap.modifier_state() & ModifierType::SHIFT_MASK.bits() != 0)
}

/// The key as it is now, not as the messages to this window last had it: during the drag they go
/// to the program the files come from.
#[cfg(target_os = "windows")]
fn shift_held() -> bool {
    winsafe::GetAsyncKeyState(winsafe::co::VK::SHIFT)
}

#[cfg(target_os = "macos")]
fn shift_held() -> bool {
    use objc2_app_kit::{NSEvent, NSEventModifierFlags};

    NSEvent::modifierFlags_class().contains(NSEventModifierFlags::Shift)
}

#[cfg(test)]
mod tests {
    use std::thread;
    use std::time::{Duration, Instant};

    use serde_json::Value;
    use streamline_core::store::{QUEUE_CAPACITY, StoreMessage};
    use tauri::WebviewWindowBuilder;
    use tauri::test::{mock_builder, mock_context, noop_assets};

    use super::*;

    fn dropped_payload(store: &Store, drop: impl FnOnce()) -> Option<Value> {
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
    fn only_the_files_of_the_last_drop_count() {
        let dropped = DroppedFiles::new(Arc::new(Store::new(1)));
        assert!(!dropped.contains(Path::new("/music/a.mp3")));

        dropped.dropped(
            vec!["/music/a.mp3".into(), "/music/b.mp3".into()],
            0.0,
            0.0,
            false,
        );
        assert!(dropped.contains(Path::new("/music/b.mp3")));

        dropped.set(vec!["/music/c.mp3".into()]);
        assert!(!dropped.contains(Path::new("/music/a.mp3")));
        assert!(dropped.contains(Path::new("/music/c.mp3")));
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
    fn the_webview_hears_that_shift_was_held_at_the_drop() {
        let store = Arc::new(Store::new(1));
        let dropped = DroppedFiles::new(Arc::clone(&store));

        let payload = dropped_payload(&store, || {
            dropped.dropped(vec!["/music/a.mp3".into()], 1.0, 2.0, true);
        });

        assert_eq!(payload.unwrap()["shift"], true);
    }

    /// What the webview has as the latest cursor position, from the snapshot a new subscriber gets.
    fn over_in_store(store: &Store) -> Value {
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

        dropped.over(10.0, 20.0);
        dropped.over(120.5, 80.0);

        let live = tauri::async_runtime::block_on(subscription.live_values());
        assert_eq!(live.len(), 1, "only the latest position goes out");
        assert_eq!(live[0].field, "over");
        let over = json!({"x": 120.5, "y": 80.0, "dragged": null});
        assert_eq!(live[0].value, over);
        assert_eq!(over_in_store(&store), over);
    }

    /// Waits until the webview hears what is in the files that are dragged.
    fn dragged_in_store(store: &Store) -> Value {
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

        dropped.over(30.0, 40.0);
        assert_eq!(
            over_in_store(&store),
            json!({"x": 30.0, "y": 40.0, "dragged": {"files": true, "folders": false}})
        );
        dropped.left();
        dropped.over(1.0, 2.0);
        assert_eq!(over_in_store(&store)["dragged"], Value::Null);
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

        dropped.over(10.0, 20.0);
        dropped.left();
        assert_eq!(over_in_store(&store), Value::Null);

        dropped.over(10.0, 20.0);
        dropped.dropped(vec!["/music/a.mp3".into()], 10.0, 20.0, false);
        assert_eq!(over_in_store(&store), Value::Null);
    }

    #[test]
    fn only_a_drag_over_the_main_window_has_a_cursor() {
        let store = Arc::new(Store::new(1));
        let dropped = Arc::new(DroppedFiles::new(Arc::clone(&store)));
        let app = mock_builder()
            .manage(Arc::clone(&dropped))
            .build(mock_context(noop_assets()))
            .expect("mock app builds");
        for label in [MAIN_WINDOW, "module-deck-1"] {
            WebviewWindowBuilder::new(&app, label, Default::default())
                .build()
                .expect("mock window builds");
        }
        let window = |label: &str| app.get_webview_window(label).unwrap().as_ref().window();
        let position = PhysicalPosition::new(10.0, 20.0);

        on_window_event(
            &window("module-deck-1"),
            &WindowEvent::DragDrop(DragDropEvent::Over { position }),
        );
        assert_eq!(over_in_store(&store), Value::Null);

        for event in [
            DragDropEvent::Enter {
                paths: vec!["/music/a.mp3".into()],
                position,
            },
            DragDropEvent::Over { position },
        ] {
            on_window_event(&window(MAIN_WINDOW), &WindowEvent::DragDrop(event));
            let over = over_in_store(&store);
            assert_eq!((&over["x"], &over["y"]), (&json!(10.0), &json!(20.0)));
        }
        on_window_event(
            &window(MAIN_WINDOW),
            &WindowEvent::DragDrop(DragDropEvent::Leave),
        );
        assert_eq!(over_in_store(&store), Value::Null);
    }

    #[test]
    fn a_drop_on_the_main_window_ends_the_drag() {
        let store = Arc::new(Store::new(1));
        let dropped = Arc::new(DroppedFiles::new(Arc::clone(&store)));
        let app = mock_builder()
            .manage(Arc::clone(&dropped))
            .build(mock_context(noop_assets()))
            .expect("mock app builds");
        let window = WebviewWindowBuilder::new(&app, MAIN_WINDOW, Default::default())
            .build()
            .expect("mock window builds");
        let window = window.as_ref().window();
        let position = PhysicalPosition::new(10.0, 20.0);
        on_window_event(
            &window,
            &WindowEvent::DragDrop(DragDropEvent::Over { position }),
        );

        on_window_event(
            &window,
            &WindowEvent::DragDrop(DragDropEvent::Drop {
                paths: vec!["/music/a.mp3".into()],
                position,
            }),
        );

        assert_eq!(over_in_store(&store), Value::Null);
    }

    #[test]
    fn the_screen_scale_is_taken_out_of_the_position_on_windows_only() {
        let position = PhysicalPosition::new(120.0, 80.0);

        assert_eq!(
            css_position(position, 1.0),
            LogicalPosition::new(120.0, 80.0)
        );
        let at_scale_2 = if cfg!(target_os = "windows") {
            LogicalPosition::new(60.0, 40.0)
        } else {
            LogicalPosition::new(120.0, 80.0)
        };
        assert_eq!(css_position(position, 2.0), at_scale_2);
    }

    #[test]
    fn only_a_drop_on_the_main_window_counts() {
        let store = Arc::new(Store::new(1));
        let dropped = Arc::new(DroppedFiles::new(Arc::clone(&store)));
        let app = mock_builder()
            .manage(Arc::clone(&dropped))
            .build(mock_context(noop_assets()))
            .expect("mock app builds");
        for label in [MAIN_WINDOW, "module-deck-1"] {
            WebviewWindowBuilder::new(&app, label, Default::default())
                .build()
                .expect("mock window builds");
        }
        let drop_on = |label: &str, path: &str| {
            let event = WindowEvent::DragDrop(DragDropEvent::Drop {
                paths: vec![path.into()],
                position: PhysicalPosition::new(10.0, 20.0),
            });
            let window = app.get_webview_window(label).unwrap().as_ref().window();
            dropped_payload(&store, || on_window_event(&window, &event))
        };

        assert_eq!(drop_on("module-deck-1", "/music/popout.mp3"), None);
        assert!(!dropped.contains(Path::new("/music/popout.mp3")));

        let payload = drop_on(MAIN_WINDOW, "/music/main.mp3").unwrap();
        assert_eq!(payload["paths"], json!(["/music/main.mp3"]));
        assert_eq!(payload["shift"], false);
        assert!(dropped.contains(Path::new("/music/main.mp3")));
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
