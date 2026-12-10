// Listing the app commands turns on the ACL for them: a window can only call the ones its
// capability grants. A command missing here can't be called from any window.
const APP_COMMANDS: &[&str] = &["app_version", "store_subscribe", "toast_close"];

fn main() {
    tauri_build::try_build(
        tauri_build::Attributes::new()
            .app_manifest(tauri_build::AppManifest::new().commands(APP_COMMANDS)),
    )
    .expect("tauri-build failed");
}
