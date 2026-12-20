//! Files the user drops on a window from the file manager. A command that opens a file the webview
//! names only takes one of the last drop, so the webview can't open a path the user didn't hand
//! it. The webview hears of a drop through the store, as a `dropped` event of the `host` instance,
//! and of the cursor while files are dragged over the window, as the live field `over`: `{x, y}`,
//! or null when no files are over the window. Only drops and drags on the main window count: the
//! position is in that window, and the event reaches every subscriber of the store, so a pop-out
//! would hit-test it in the wrong window.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::{Map, Value, json};
use streamline_core::store::{FieldType, InterfaceSchema, Store};
use tauri::{
    DragDropEvent, LogicalPosition, Manager, PhysicalPosition, Runtime, Window, WindowEvent,
};

use crate::lifecycle::MAIN_WINDOW;

pub const INTERFACE: &str = "streamline:file-drop@1";

pub struct DroppedFiles {
    store: Arc<Store>,
    paths: Mutex<Vec<PathBuf>>,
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
        };
        this.publish_over(Value::Null);
        this
    }

    /// Files are dragged over the window, at `x`, `y` in CSS pixels of it.
    pub fn over(&self, x: f64, y: f64) {
        self.publish_over(json!({"x": x, "y": y}));
    }

    /// The files left the window, or were dropped.
    pub fn left(&self) {
        self.publish_over(Value::Null);
    }

    fn publish_over(&self, over: Value) {
        let changes = Map::from_iter([("over".to_owned(), over)]);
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
        DragDropEvent::Enter { position, .. } | DragDropEvent::Over { position } => {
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
        assert_eq!(live[0].value, json!({"x": 120.5, "y": 80.0}));
        assert_eq!(over_in_store(&store), json!({"x": 120.5, "y": 80.0}));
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
            assert_eq!(over_in_store(&store), json!({"x": 10.0, "y": 20.0}));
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
