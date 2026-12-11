#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ipc;
mod lifecycle;

use streamline_core::lifecycle::Lifecycle;
use streamline_core::paths::AppPaths;

fn main() {
    let context = tauri::generate_context!();
    let paths =
        AppPaths::resolve(&context.config().identifier).expect("no app data folder for this user");

    tauri::Builder::default()
        .manage(Lifecycle::new())
        .invoke_handler(ipc::builder().invoke_handler())
        .manage(paths)
        .setup(lifecycle::start)
        .build(context)
        .expect("error while building Streamline")
        .run(lifecycle::on_run_event);
}
