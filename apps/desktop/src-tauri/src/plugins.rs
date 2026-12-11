//! The opener and dialog plugins do the OS work for the system commands. Their own commands stay
//! denied to every window, so the scripts they inject into each webview have to go: those scripts
//! call the denied commands.

use serde_json::Value;
use tauri::ipc::Invoke;
use tauri::plugin::{Plugin, TauriPlugin};
use tauri::{AppHandle, Runtime};

/// Without its link script, which cancels `target="_blank"` clicks and then calls a denied command.
pub fn opener<R: Runtime>() -> impl Plugin<R> {
    tauri_plugin_opener::Builder::new()
        .open_js_links_on_click(false)
        .build()
}

pub fn dialog<R: Runtime>() -> impl Plugin<R> {
    WithoutInitScript(tauri_plugin_dialog::init())
}

/// Debug builds only. Lets the Tauri MCP server drive the main window. The bridge binds to every
/// interface by default and has no auth, so it is pinned to localhost.
#[cfg(debug_assertions)]
pub fn mcp_bridge<R: Runtime>() -> TauriPlugin<R> {
    tauri_plugin_mcp_bridge::Builder::new()
        .bind_address("127.0.0.1")
        .build()
}

/// The dialog plugin always injects a script that replaces `window.alert` and `window.confirm`
/// with its message command. `confirm` then returns a Promise, which is truthy, so a guarded
/// action runs without asking. This keeps the plugin as it is and drops the script. The plugin
/// registers nothing but its name, its setup and its commands.
struct WithoutInitScript<R: Runtime>(TauriPlugin<R>);

impl<R: Runtime> Plugin<R> for WithoutInitScript<R> {
    fn name(&self) -> &'static str {
        self.0.name()
    }

    fn initialize(
        &mut self,
        app: &AppHandle<R>,
        config: Value,
    ) -> Result<(), Box<dyn std::error::Error>> {
        self.0.initialize(app, config)
    }

    fn extend_api(&mut self, invoke: Invoke<R>) -> bool {
        self.0.extend_api(invoke)
    }
}

#[cfg(test)]
mod tests {
    use tauri::test::MockRuntime;

    use super::*;

    #[test]
    fn the_dialog_plugin_injects_a_script_and_the_wrapper_drops_it() {
        assert!(
            tauri_plugin_dialog::init::<MockRuntime>()
                .initialization_script()
                .is_some()
        );
        assert!(dialog::<MockRuntime>().initialization_script().is_none());
    }

    #[test]
    fn the_opener_plugin_injects_no_script() {
        assert!(opener::<MockRuntime>().initialization_script().is_none());
    }
}
