//! Removes a plugin, wherever in the app the user asks for it. The webview asks the question, with
//! what [`plugin_needed_by`] tells.

use std::sync::Arc;

use streamline_core::layouts::Layouts;
use streamline_core::window_defaults::WindowDefaults;
use streamline_plugin_host::{ModuleLifecycle, Name, RemoveError};
use tauri::{AppHandle, Manager, Runtime, State};

use crate::module_switches::{follow_defaults, follow_layout};
use crate::plugin_discovery::PluginDiscovery;
use crate::plugin_folder::PluginFolder;
use crate::plugin_installs::PluginInstalls;

/// The names of the plugins that stop when this one is removed, by language.
#[tauri::command]
pub async fn plugin_needed_by(
    lifecycle: State<'_, Arc<ModuleLifecycle>>,
    module_id: String,
) -> Result<Vec<Name>, ()> {
    Ok(lifecycle.stopped_without(&module_id))
}

/// Removes a plugin. Its windows stay as placeholders. What the user set and what it stored goes too,
/// unless `keeps_data` says to keep that for when it is installed again.
#[tauri::command]
pub async fn plugin_remove<R: Runtime>(
    app: AppHandle<R>,
    module_id: String,
    keeps_data: bool,
) -> Result<(), RemoveError> {
    let removal = {
        let (app, module_id) = (app.clone(), module_id.clone());
        move || remove(&app, &module_id, keeps_data)
    };
    tauri::async_runtime::spawn_blocking(removal)
        .await
        .expect("removing a plugin does not panic")?;
    match app.state::<Arc<PluginDiscovery>>().scan() {
        Ok(scan) => {
            let folder = Arc::clone(&app.state::<Arc<PluginFolder>>());
            tauri::async_runtime::spawn(folder.leave_out(scan, module_id));
        }
        Err(err) => tracing::warn!(%err, "can't look for the files of a plugin that is gone"),
    }
    Ok(())
}

/// Waits for the database.
fn remove<R: Runtime>(
    app: &AppHandle<R>,
    module_id: &str,
    keeps_data: bool,
) -> Result<(), RemoveError> {
    app.state::<Arc<PluginInstalls>>()
        .remove(module_id, keeps_data)?;
    if !keeps_data {
        let lifecycle = app.state::<Arc<ModuleLifecycle>>();
        let layouts = app.state::<Layouts>();
        layouts.forget_settings(module_id);
        follow_layout(&lifecycle, &layouts);
        follow_defaults(&lifecycle, &app.state::<WindowDefaults>());
    }
    Ok(())
}
