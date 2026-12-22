//! The system clipboard. Only app commands write to it: the clipboard plugin has no permission in
//! any capability, so no window can call its commands, to read the clipboard or to write it.

use tauri::{AppHandle, Runtime};
use tauri_plugin_clipboard_manager::ClipboardExt;

/// Where the text of a copy goes. A trait so a test can catch the text.
pub trait TextClipboard: Send + Sync {
    fn write_text(&self, text: String) -> Result<(), String>;
}

/// The clipboard of the system. It blocks while it writes, so call it off the main thread.
pub struct SystemClipboard<R: Runtime>(pub AppHandle<R>);

impl<R: Runtime> TextClipboard for SystemClipboard<R> {
    fn write_text(&self, text: String) -> Result<(), String> {
        self.0
            .clipboard()
            .write_text(text)
            .map_err(|err| err.to_string())
    }
}
