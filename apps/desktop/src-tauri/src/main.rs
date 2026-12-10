#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod lifecycle;

use streamline_core::lifecycle::Lifecycle;

fn main() {
    tauri::Builder::default()
        .manage(Lifecycle::new())
        .build(tauri::generate_context!())
        .expect("error while building Streamline")
        .run(lifecycle::on_run_event);
}
