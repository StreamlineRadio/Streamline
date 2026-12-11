#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ipc;
mod lifecycle;
mod plugins;
#[cfg(test)]
mod security_tests;
mod state;
mod system;

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use streamline_core::lifecycle::{Lifecycle, ShutdownStage};
use streamline_core::logging;
use streamline_core::paths::AppPaths;
use streamline_core::pool::{self, BackgroundPool};
use streamline_core::store::Store;
use streamline_core::toasts::Toasts;
#[cfg(debug_assertions)]
use tauri::Manager;

fn main() {
    let context = tauri::generate_context!();
    let paths =
        AppPaths::resolve(&context.config().identifier).expect("no app data folder for this user");
    let log_guard = logging::init(&paths.logs())
        .inspect_err(|err| eprintln!("logging is off: {err}"))
        .ok();
    tracing::info!(version = env!("CARGO_PKG_VERSION"), "Streamline starting");

    let runtime = pool::tokio_runtime().expect("tokio runtime starts");
    tauri::async_runtime::set(runtime.handle().clone());
    let background_pool = BackgroundPool::new();
    let lifecycle = Lifecycle::new();
    lifecycle.on_shutdown(ShutdownStage::Jobs, {
        let background_pool = background_pool.clone();
        move || background_pool.shutdown()
    });

    let store = Arc::new(Store::new(store_epoch()));
    let toasts = Arc::new(Toasts::new(Arc::clone(&store)));

    let builder = tauri::Builder::default()
        .plugin(plugins::opener())
        .plugin(plugins::dialog());
    #[cfg(debug_assertions)]
    let builder = builder.plugin(plugins::mcp_bridge());
    let exit_code = builder
        .manage(lifecycle)
        .invoke_handler(ipc::builder().invoke_handler())
        .manage(background_pool)
        .manage(store)
        .manage(toasts)
        .manage(state::StoreSubscriptions::default())
        .manage(paths)
        .on_window_event(state::on_window_event)
        .setup(|app| {
            #[cfg(debug_assertions)]
            app.add_capability(include_str!("../debug-capabilities/mcp-bridge.json"))?;
            lifecycle::start(app)?;
            #[cfg(debug_assertions)]
            streamline_dev_inspect::start(app.handle().clone(), app.state::<AppPaths>().root())?;
            Ok(())
        })
        .build(context)
        .expect("error while building Streamline")
        .run_return(lifecycle::on_run_event);

    drop(log_guard);
    std::process::exit(exit_code);
}

/// Differs from run to run, so a subscriber can tell a restarted store apart.
fn store_epoch() -> u32 {
    let since_unix_epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    since_unix_epoch.as_secs() as u32
}
