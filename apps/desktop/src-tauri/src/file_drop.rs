//! Files the user drops on a window from the file manager. A command that opens a file the webview
//! names only takes one of the last drop, so the webview can't open a path the user didn't hand
//! it. The webview hears of a drop through the store, as a `dropped` event of the `host` instance.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::json;
use streamline_core::store::{InterfaceSchema, Store};
use tauri::{DragDropEvent, Manager, Runtime, Window, WindowEvent};

pub const INTERFACE: &str = "streamline:file-drop@1";

pub struct DroppedFiles {
    store: Arc<Store>,
    paths: Mutex<Vec<PathBuf>>,
}

impl DroppedFiles {
    pub fn new(store: Arc<Store>) -> Self {
        store.register_interface(INTERFACE, InterfaceSchema::new().event("dropped"));
        Self {
            store,
            paths: Mutex::new(Vec::new()),
        }
    }

    /// Takes the files of a new drop in place of the last one's, without telling the webview.
    pub fn set(&self, paths: Vec<PathBuf>) {
        *self.paths.lock().unwrap_or_else(PoisonError::into_inner) = paths;
    }

    /// The user dropped `paths` at `x`, `y` in CSS pixels of the window. A path that isn't UTF-8
    /// can't come back as a command argument, so the webview doesn't get it.
    pub fn dropped(&self, paths: Vec<PathBuf>, x: f64, y: f64) {
        let names: Vec<&str> = paths.iter().filter_map(|path| path.to_str()).collect();
        let payload = json!({"paths": names, "x": x, "y": y});
        self.set(paths);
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
    if let WindowEvent::DragDrop(DragDropEvent::Drop { paths, position }) = event {
        let position = position.to_logical::<f64>(window.scale_factor().unwrap_or(1.0));
        window
            .state::<Arc<DroppedFiles>>()
            .dropped(paths.clone(), position.x, position.y);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;
    use streamline_core::store::{QUEUE_CAPACITY, StoreMessage};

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

        dropped.dropped(vec!["/music/a.mp3".into(), "/music/b.mp3".into()], 0.0, 0.0);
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
            dropped.dropped(vec!["/music/a.mp3".into()], 120.5, 80.0);
        });

        assert_eq!(
            payload,
            Some(json!({"paths": ["/music/a.mp3"], "x": 120.5, "y": 80.0}))
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_path_that_is_not_utf8_stays_out_of_the_webview() {
        use std::os::unix::ffi::OsStrExt;

        let store = Arc::new(Store::new(1));
        let dropped = DroppedFiles::new(Arc::clone(&store));
        let not_utf8 = PathBuf::from(std::ffi::OsStr::from_bytes(b"/music/\xff.mp3"));

        let payload = dropped_payload(&store, || {
            dropped.dropped(vec![not_utf8, "/music/b.mp3".into()], 0.0, 0.0);
        });

        assert_eq!(payload.unwrap()["paths"], json!(["/music/b.mp3"]));
    }
}
