//! The opener, dialog and clipboard plugins do the OS work for the system commands and the
//! library's "Copy". Their own commands stay denied to every window, so the scripts they inject
//! into each webview have to go: those scripts call the denied commands.

#[cfg(debug_assertions)]
use std::collections::HashMap;

use serde_json::Value;
use tauri::ipc::Invoke;
use tauri::plugin::{Plugin, TauriPlugin};
#[cfg(debug_assertions)]
use tauri::utils::config::{Config, Csp, CspDirectiveSources};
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

/// The two helper scripts the Tauri MCP server puts in the page for its everyday tools, as CSP
/// hashes: `resolve-ref.js` (every `webview_*` tool) and `aria-api.bundle.js` (`webview_find_element`
/// and accessibility snapshots), from `dist/driver/scripts/` of @hypothesi/tauri-mcp-server 0.13.3.
/// The server hands them to the bridge as inline `<script>` elements. A new server version needs
/// new hashes: CONTRIBUTING.md says how.
#[cfg(debug_assertions)]
const MCP_HELPER_SCRIPT_HASHES: [&str; 2] = [
    "'sha256-I2KxjlB5CwmlQpAHy3zK6NyrHfAaPWmXq7urP+/ohLg='",
    "'sha256-vXUd8s5GSSlU84IcKr7S7vffIvy5O4IE9H8gAMNa4mc='",
];

/// Debug builds only. A debug build with its UI built in (`tauri build --debug`, as the e2e tests
/// and click-throughs run it) serves the page under `csp`, the release policy, which blocks the
/// MCP server's inline helpers. This adds just their hashes to `script-src` of that policy. The
/// release policy in `tauri.conf.json` stays as it is, and `devCsp` isn't touched: nothing applies
/// it while the Vite dev server serves the page.
#[cfg(debug_assertions)]
pub fn allow_mcp_helper_scripts(config: &mut Config) {
    if let Some(csp) = &mut config.app.security.csp {
        let mut directives = HashMap::<String, CspDirectiveSources>::from(csp.clone());
        let script_sources = directives.entry("script-src".to_owned()).or_default();
        for hash in MCP_HELPER_SCRIPT_HASHES {
            script_sources.push(hash);
        }
        *csp = Csp::DirectiveMap(directives);
    }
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

/// The clipboard plugin writes the text of the library's "Copy". No window has a permission for
/// its own commands: only `library_copy` writes to the clipboard.
pub fn clipboard<R: Runtime>() -> TauriPlugin<R> {
    tauri_plugin_clipboard_manager::init()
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

    #[test]
    fn the_clipboard_plugin_injects_no_script() {
        assert!(clipboard::<MockRuntime>().initialization_script().is_none());
    }
}
