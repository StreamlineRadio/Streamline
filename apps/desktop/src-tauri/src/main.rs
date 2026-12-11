#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ipc;
mod lifecycle;
#[cfg(test)]
mod security_tests;

use streamline_core::lifecycle::Lifecycle;
use streamline_core::logging;
use streamline_core::paths::AppPaths;

fn main() {
    let context = tauri::generate_context!();
    let paths =
        AppPaths::resolve(&context.config().identifier).expect("no app data folder for this user");
    let log_guard = logging::init(&paths.logs())
        .inspect_err(|err| eprintln!("logging is off: {err}"))
        .ok();
    tracing::info!(version = env!("CARGO_PKG_VERSION"), "Streamline starting");

    let exit_code = tauri::Builder::default()
        .manage(Lifecycle::new())
        .invoke_handler(ipc::builder().invoke_handler())
        .manage(paths)
        .setup(lifecycle::start)
        .build(context)
        .expect("error while building Streamline")
        .run_return(lifecycle::on_run_event);

    drop(log_guard);
    std::process::exit(exit_code);
}
