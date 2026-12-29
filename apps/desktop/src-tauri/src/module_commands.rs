//! The commands of the modules. `module_rpc` is the way from the UI of a module to its logic, and to
//! that of others: `hostApi.rpc`. `module_subscribe` is the way back: `hostApi.state.subscribe`. The
//! others turn modules on and off, load one again that stopped, tell which one opens its page, and
//! close the messages of those without a window.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use specta::Type;
use specta_typescript::Unknown;
use streamline_core::store::StoreUpdate;
use streamline_library::Library;
use streamline_plugin_api::interfaces;
use streamline_plugin_host::{CommandError, ModuleLifecycle, Modules, SwitchError};
use tauri::ipc::Channel;
use tauri::{Manager, Runtime, Webview};
use tokio::sync::oneshot;

use crate::library::title_of;
use crate::module_switches::{self, ModuleSwitches};
use crate::page_watch::OpeningWindows;
use crate::state::StoreSubscriptions;
use crate::system_input::{self, HeldKeys, PointerPlace};

/// The window of a module that popped out has this and the id of its instance as its label.
const POPOUT_LABEL: &str = "module-";

pub fn pop_out_label(instance_id: &str) -> String {
    format!("{POPOUT_LABEL}{instance_id}")
}

/// The instance whose UI is alone in the window with this label.
pub fn popped_out_instance(webview_label: &str) -> Option<&str> {
    webview_label.strip_prefix(POPOUT_LABEL)
}

/// The instance in the window `window_id`, for a page that has that window. The main window has the
/// UIs of all docked modules, so there the shell says which one asks. A pop-out only has its own.
fn instance_in<R: Runtime>(webview: &Webview<R>, window_id: &str) -> Result<String, CommandError> {
    if popped_out_instance(webview.label()).is_some_and(|own_id| own_id != window_id) {
        return Err(CommandError::Denied);
    }
    let lifecycle = webview.state::<Arc<ModuleLifecycle>>();
    Ok(lifecycle.instance_in(window_id))
}

/// Any JSON value.
#[derive(Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(transparent)]
pub struct Json(#[specta(type = Unknown)] Value);

/// Sends a command to the instance `instance_id` for the UI in the window `window_id`. The payload
/// has the arguments by their names, and the answer comes once the module is done.
///
/// An instance does its commands in the order in which they arrive here. Like any two commands of
/// a webview, two that are sent without waiting for the first answer can arrive in either order.
#[tauri::command]
pub async fn module_rpc<R: Runtime>(
    webview: Webview<R>,
    window_id: String,
    instance_id: String,
    interface: String,
    method: String,
    payload: Json,
) -> Result<Json, CommandError> {
    let answer = webview.state::<Arc<Modules>>().send(
        &instance_in(&webview, &window_id)?,
        &instance_id,
        &interface,
        &method,
        &payload.0,
    );
    // It can be large, and the command may have to wait.
    drop(payload);
    answer.await.map(Json)
}

/// Follows these interfaces for the UI in the window `window_id`, as far as its module may read
/// them. `on_update` gets a snapshot, then every patch, removal and event, and the latest live
/// values, until the module stops. Each update waits for the `module_ack` of the one before it.
///
/// The page chooses the number `subscription`. With one that it has already, this one takes the
/// place of the other, which is how it resyncs after a gap.
#[tauri::command]
pub async fn module_subscribe<R: Runtime>(
    webview: Webview<R>,
    window_id: String,
    subscription: u32,
    interfaces: Vec<String>,
    on_update: Channel<StoreUpdate>,
) -> Result<(), CommandError> {
    let instance_id = instance_in(&webview, &window_id)?;
    let (updates, instance) = webview
        .state::<Arc<Modules>>()
        .subscribe(&instance_id, interfaces)?;
    webview.state::<StoreSubscriptions>().start_of_module(
        webview.label(),
        subscription,
        updates,
        instance.ended(),
        on_update,
    );
    Ok(())
}

/// Tells that the module has applied the last update of this subscription.
#[tauri::command]
pub async fn module_ack<R: Runtime>(webview: Webview<R>, subscription: u32) {
    webview
        .state::<StoreSubscriptions>()
        .acknowledge(webview.label(), Some(subscription));
}

#[tauri::command]
pub async fn module_unsubscribe<R: Runtime>(webview: Webview<R>, subscription: u32) {
    webview
        .state::<StoreSubscriptions>()
        .stop_of_module(webview.label(), subscription);
}

/// Whether the UI in the window `window_id` may take songs that the user drags, and have its own
/// dragged. That is for modules that may read the library.
#[tauri::command]
pub async fn module_may_drag_songs<R: Runtime>(
    webview: Webview<R>,
    window_id: String,
) -> Result<(), CommandError> {
    check_may_drag_songs(&webview, &window_id)
}

fn check_may_drag_songs<R: Runtime>(
    webview: &Webview<R>,
    window_id: &str,
) -> Result<(), CommandError> {
    let instance_id = instance_in(webview, window_id)?;
    webview
        .state::<Arc<Modules>>()
        .check_read(&instance_id, interfaces::LIBRARY)
}

/// What the system says about the mouse and the keys right now.
#[derive(Debug, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DragInput {
    /// Where the pointer is in the window that asks, while the main mouse button is down for a press
    /// in it. Always null on Linux and macOS, where the webview shows it.
    pressed_at: Option<PointerPlace>,
    /// Null where the system can't tell, as under Wayland.
    keys: Option<HeldKeys>,
}

/// What the page of the app has to know to check a drag of songs out of the window `window_id`. The
/// page of the module itself is never told. Refused when that module may not drag songs.
#[tauri::command]
pub async fn module_drag_input<R: Runtime>(
    webview: Webview<R>,
    window_id: String,
) -> Result<DragInput, CommandError> {
    check_may_drag_songs(&webview, &window_id)?;
    let window = webview.window();
    let (answer, asked) = oneshot::channel();
    // GTK only answers there.
    let sent = webview.run_on_main_thread(move || {
        let _ = answer.send(DragInput {
            pressed_at: system_input::pressed_at(&window),
            keys: system_input::knows_held_keys().then(system_input::held_keys),
        });
    });
    sent.map_err(|_| CommandError::Unavailable)?;
    asked.await.map_err(|_| CommandError::Unavailable)
}

/// The title of a song that the user drags out of the UI in the window `window_id`, for the label at
/// the pointer. None for one that isn't in the library. The page of the module itself is never told.
/// Refused when that module may not drag songs.
#[tauri::command]
pub async fn module_song_title<R: Runtime>(
    webview: Webview<R>,
    window_id: String,
    song_id: String,
) -> Result<Option<String>, CommandError> {
    check_may_drag_songs(&webview, &window_id)?;
    let library = Arc::clone(&webview.state::<Arc<Library>>());
    let songs = tauri::async_runtime::spawn_blocking(move || library.items(&[song_id]))
        .await
        .map_err(|err| err.to_string())
        .and_then(|found| found.map_err(|err| err.to_string()))
        .map_err(|reason| CommandError::Failed { reason })?;
    Ok(songs.first().map(title_of))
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

/// Closes a message of a module without a window. The main window shows them, and does this when the
/// user closes one or when its time is over.
#[tauri::command]
pub async fn module_message_close<R: Runtime>(
    webview: Webview<R>,
    module_id: String,
    message_id: u32,
) {
    webview
        .state::<Arc<Modules>>()
        .close_message(&module_id, message_id);
}
