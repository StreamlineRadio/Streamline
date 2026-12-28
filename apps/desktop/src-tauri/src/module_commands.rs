//! The commands of the modules. One is the way from the UI of a module to its logic, and to that of
//! others: `hostApi.rpc`. The others turn modules on and off, load one again that stopped, and tell
//! which one opens its page.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use specta::Type;
use specta_typescript::Unknown;
use streamline_plugin_host::{CommandError, ModuleLifecycle, Modules, SwitchError};
use tauri::{Manager, Runtime, Webview};

use crate::module_switches::{self, ModuleSwitches};
use crate::page_watch::OpeningWindows;

/// The window of a module that popped out has this and the id of its instance as its label.
const POPOUT_LABEL: &str = "module-";

pub fn pop_out_label(instance_id: &str) -> String {
    format!("{POPOUT_LABEL}{instance_id}")
}

/// The instance whose UI is alone in the window with this label.
pub fn popped_out_instance(webview_label: &str) -> Option<&str> {
    webview_label.strip_prefix(POPOUT_LABEL)
}

/// Any JSON value.
#[derive(Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(transparent)]
pub struct Json(#[specta(type = Unknown)] Value);

/// Sends a command to the instance `instance_id` for the UI of the instance `sender_id`. The
/// payload has the arguments by their names, and the answer comes once the module is done.
///
/// The main window holds the UIs of all docked modules, so there the shell says which instance
/// asks. A pop-out can only ask for its own.
///
/// An instance does its commands in the order in which they arrive here. Like any two commands of
/// a webview, two that are sent without waiting for the first answer can arrive in either order.
#[tauri::command]
pub async fn module_rpc<R: Runtime>(
    webview: Webview<R>,
    sender_id: String,
    instance_id: String,
    interface: String,
    method: String,
    payload: Json,
) -> Result<Json, CommandError> {
    if popped_out_instance(webview.label()).is_some_and(|own_id| own_id != sender_id) {
        return Err(CommandError::Denied);
    }
    let answer = webview.state::<Arc<Modules>>().send(
        &sender_id,
        &instance_id,
        &interface,
        &method,
        &payload.0,
    );
    // It can be large, and the command may have to wait.
    drop(payload);
    answer.await.map(Json)
}

/// Turns a module on or off. Its windows go away and come back in their place. Returns false when
/// the module stays on, because the user said no: turning off a Deck that plays or Encoders that
/// are on air asks first.
#[tauri::command]
pub async fn module_set_enabled<R: Runtime>(
    webview: Webview<R>,
    module_id: String,
    enabled: bool,
) -> Result<bool, SwitchError> {
    let switches = Arc::clone(&webview.state::<Arc<ModuleSwitches>>());
    let is_done = switches.set_enabled(module_id, enabled).await?;
    module_switches::close_pop_outs(
        webview.app_handle(),
        &webview.state::<Arc<ModuleLifecycle>>(),
    );
    Ok(is_done)
}

/// Hides the windows of a module, which runs on, or shows them in their place again.
#[tauri::command]
pub async fn module_set_hidden<R: Runtime>(
    webview: Webview<R>,
    module_id: String,
    hidden: bool,
) -> Result<(), SwitchError> {
    let switches = Arc::clone(&webview.state::<Arc<ModuleSwitches>>());
    switches.set_hidden(module_id, hidden).await?;
    module_switches::close_pop_outs(
        webview.app_handle(),
        &webview.state::<Arc<ModuleLifecycle>>(),
    );
    Ok(())
}

/// Starts the module in this window again after it stopped. `window_id` can also be the id of a
/// headless module. A pop-out can only do this for its own window.
#[tauri::command]
pub async fn module_load_again<R: Runtime>(
    webview: Webview<R>,
    window_id: String,
) -> Result<(), CommandError> {
    if popped_out_instance(webview.label()).is_some_and(|own_id| own_id != window_id) {
        return Err(CommandError::Denied);
    }
    webview
        .state::<Arc<ModuleLifecycle>>()
        .load_again(&window_id);
    Ok(())
}

/// The page tells which of its windows opens the page of its module, before it does, and `None` when
/// the last one has loaded. A page that hangs in between can't tell it any more (page_watch.rs).
#[tauri::command]
pub async fn module_opening<R: Runtime>(
    webview: Webview<R>,
    window_id: Option<String>,
) -> Result<(), CommandError> {
    let opening = webview.state::<OpeningWindows>();
    opening.set(webview.label(), window_id);
    Ok(())
}
