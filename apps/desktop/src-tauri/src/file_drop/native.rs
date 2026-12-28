//! What the system says about file drags on Linux and macOS. On macOS it comes from Tauri's own
//! drag-drop events, on Linux from GTK, see `webkitgtk`. On Windows the page passes them on, see
//! `webview2`.

use std::sync::Arc;

use tauri::DragDropEvent;
#[cfg(any(target_os = "macos", test))]
use tauri::{Manager, Runtime, Window, WindowEvent};

use super::{DroppedFiles, files_and_folders};
#[cfg(any(target_os = "macos", test))]
use crate::lifecycle::MAIN_WINDOW;

impl DroppedFiles {
    /// What the system says about a drag over the main window. It calls the position physical, but
    /// GTK and AppKit have already taken the scale of the screen out, so it is in CSS pixels.
    pub(super) fn heard(self: &Arc<Self>, event: &DragDropEvent) {
        match event {
            DragDropEvent::Enter { paths, position } => {
                self.enter(files_and_folders(paths), position.x, position.y);
            }
            DragDropEvent::Over { position } => self.over(position.x, position.y),
            DragDropEvent::Leave => self.left(),
            DragDropEvent::Drop { paths, position } => {
                let paths = files_and_folders(paths);
                self.dropped(paths, position.x, position.y, shift_held());
            }
            _ => {}
        }
    }

    /// The files are dragged over the window, at `x`, `y` in CSS pixels of it. What is dragged
    /// without a file or a folder in it never started a drag, so it doesn't move one either.
    fn over(&self, x: f64, y: f64) {
        let mut drag = self.drag();
        if drag.at.is_some() {
            drag.at = Some((x, y));
            self.publish(&drag);
        }
    }
}

/// Tauri runs this on the main thread, before the webview can call back with one of the paths.
#[cfg(any(target_os = "macos", test))]
pub fn on_window_event<R: Runtime>(window: &Window<R>, event: &WindowEvent) {
    if window.label() != MAIN_WINDOW {
        return;
    }
    if let WindowEvent::DragDrop(event) = event {
        window.state::<Arc<DroppedFiles>>().heard(event);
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

#[cfg(target_os = "macos")]
fn shift_held() -> bool {
    use objc2_app_kit::{NSEvent, NSEventModifierFlags};

    NSEvent::modifierFlags_class().contains(NSEventModifierFlags::Shift)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use serde_json::{Value, json};
    use streamline_core::store::Store;
    use tauri::test::{MockRuntime, mock_builder, mock_context, noop_assets};
    use tauri::{App, PhysicalPosition, WebviewWindowBuilder};

    use super::super::tests::{dragged_in_store, dropped_payload, over_in_store};
    use super::*;

    const POPOUT: &str = "module-deck-1";
    const POSITION: PhysicalPosition<f64> = PhysicalPosition::new(10.0, 20.0);

    fn app_with_windows(dropped: &Arc<DroppedFiles>) -> App<MockRuntime> {
        let app = mock_builder()
            .manage(Arc::clone(dropped))
            .build(mock_context(noop_assets()))
            .expect("mock app builds");
        for label in [MAIN_WINDOW, POPOUT] {
            WebviewWindowBuilder::new(&app, label, Default::default())
                .build()
                .expect("mock window builds");
        }
        app
    }

    fn drag(app: &App<MockRuntime>, label: &str, event: DragDropEvent) {
        let window = app.get_webview_window(label).unwrap().as_ref().window();
        on_window_event(&window, &WindowEvent::DragDrop(event));
    }

    fn enter(paths: &[&str]) -> DragDropEvent {
        DragDropEvent::Enter {
            paths: paths.iter().map(Into::into).collect(),
            position: POSITION,
        }
    }

    fn drop_of(paths: &[&str]) -> DragDropEvent {
        DragDropEvent::Drop {
            paths: paths.iter().map(Into::into).collect(),
            position: POSITION,
        }
    }

    #[test]
    fn only_a_drag_over_the_main_window_has_a_cursor() {
        let store = Arc::new(Store::new(1));
        let dropped = Arc::new(DroppedFiles::new(Arc::clone(&store)));
        let app = app_with_windows(&dropped);
        let over = || DragDropEvent::Over { position: POSITION };

        drag(&app, POPOUT, enter(&["/music/a.mp3"]));
        drag(&app, POPOUT, over());
        assert_eq!(over_in_store(&store), Value::Null);

        for event in [enter(&["/music/a.mp3"]), over()] {
            drag(&app, MAIN_WINDOW, event);
            let over = over_in_store(&store);
            assert_eq!((&over["x"], &over["y"]), (&json!(10.0), &json!(20.0)));
        }
        drag(&app, MAIN_WINDOW, DragDropEvent::Leave);
        assert_eq!(over_in_store(&store), Value::Null);
    }

    #[test]
    fn what_is_dragged_stays_known_while_the_cursor_moves() {
        let folder = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::new(1));
        let dropped = Arc::new(DroppedFiles::new(Arc::clone(&store)));
        dropped.enter(vec![folder.path().into()], 10.0, 20.0);
        let dragged = dragged_in_store(&store);

        dropped.over(30.0, 40.0);

        assert_eq!(dragged, json!({"files": false, "folders": true}));
        assert_eq!(
            over_in_store(&store),
            json!({"x": 30.0, "y": 40.0, "dragged": dragged})
        );
    }

    #[test]
    fn a_drop_on_the_main_window_ends_the_drag() {
        let store = Arc::new(Store::new(1));
        let dropped = Arc::new(DroppedFiles::new(Arc::clone(&store)));
        let app = app_with_windows(&dropped);

        drag(&app, MAIN_WINDOW, enter(&["/music/a.mp3"]));
        drag(&app, MAIN_WINDOW, drop_of(&["/music/a.mp3"]));

        assert_eq!(over_in_store(&store), Value::Null);
    }

    #[test]
    fn only_a_drop_on_the_main_window_counts() {
        let store = Arc::new(Store::new(1));
        let dropped = Arc::new(DroppedFiles::new(Arc::clone(&store)));
        let app = app_with_windows(&dropped);

        let payload = dropped_payload(&store, || {
            drag(&app, POPOUT, drop_of(&["/music/popout.mp3"]));
        });
        assert_eq!(payload, None);
        assert!(!dropped.contains(Path::new("/music/popout.mp3")));

        let payload = dropped_payload(&store, || {
            drag(&app, MAIN_WINDOW, drop_of(&["/music/main.mp3"]));
        });
        assert_eq!(
            payload,
            Some(json!({"paths": ["/music/main.mp3"], "x": 10.0, "y": 20.0, "shift": false}))
        );
        assert!(dropped.contains(Path::new("/music/main.mp3")));
    }

    #[test]
    fn a_link_dragged_from_a_browser_is_no_file_drag_and_no_drop() {
        let store = Arc::new(Store::new(1));
        let dropped = Arc::new(DroppedFiles::new(Arc::clone(&store)));
        let app = app_with_windows(&dropped);
        dropped.set(vec!["/music/before.mp3".into()]);
        let links = ["https://example.com/a.mp3", "smb://server/share/a.mp3"];

        drag(&app, MAIN_WINDOW, enter(&links));
        drag(
            &app,
            MAIN_WINDOW,
            DragDropEvent::Over { position: POSITION },
        );
        assert_eq!(over_in_store(&store), Value::Null);

        let payload = dropped_payload(&store, || drag(&app, MAIN_WINDOW, drop_of(&links)));
        assert_eq!(payload, None);
        assert!(dropped.contains(Path::new("/music/before.mp3")));
    }

    #[test]
    fn a_drop_hands_over_the_files_and_folders_among_what_is_dropped() {
        let store = Arc::new(Store::new(1));
        let dropped = Arc::new(DroppedFiles::new(Arc::clone(&store)));
        let app = app_with_windows(&dropped);

        let payload = dropped_payload(&store, || {
            let mixed = ["https://example.com/b.mp3", "/music/a.mp3", "/music/Pop"];
            drag(&app, MAIN_WINDOW, drop_of(&mixed));
        });

        assert_eq!(
            payload.unwrap()["paths"],
            json!(["/music/a.mp3", "/music/Pop"])
        );
        assert!(!dropped.contains(Path::new("https://example.com/b.mp3")));
    }
}
