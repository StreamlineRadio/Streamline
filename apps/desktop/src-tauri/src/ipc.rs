use tauri::Runtime;
use tauri_specta::{Builder, collect_commands};

#[tauri::command]
fn app_version() -> String {
    env!("CARGO_PKG_VERSION").to_owned()
}

/// Every Tauri command and event the UI can use. The TypeScript bindings are generated from it.
pub fn builder<R: Runtime>() -> Builder<R> {
    Builder::<R>::new().commands(collect_commands![
        app_version,
        crate::state::store_ack::<R>,
        crate::state::store_subscribe::<R>,
        crate::system::open_url::<R>,
        crate::system::reveal_path::<R>,
        crate::system::open_logs_folder::<R>,
        crate::system::os_info,
        crate::system::pick_files::<R>,
        crate::system::pick_folders::<R>
    ])
}

/// The origin the real webview reports. On Windows the webview serves the app over http.
#[cfg(test)]
pub(crate) const WEBVIEW_ORIGIN: &str = if cfg!(windows) {
    "http://tauri.localhost"
} else {
    "tauri://localhost"
};

#[cfg(test)]
mod tests {
    use super::WEBVIEW_ORIGIN;
    use specta_typescript::Typescript;
    use tauri::test::{INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder, mock_context};

    const BINDINGS_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../ui/src/lib/bindings.ts");

    /// Writes the UI bindings. `pnpm bindings` runs only this test.
    #[test]
    fn export_bindings() {
        super::builder::<MockRuntime>()
            .export(
                Typescript::default().header(
                    "// Source: apps/desktop/src-tauri/src/ipc.rs. Update with `pnpm bindings`.",
                ),
                BINDINGS_PATH,
            )
            .expect("bindings export");
    }

    #[test]
    fn app_version_round_trips_over_ipc() {
        let app = mock_builder()
            .invoke_handler(super::builder::<MockRuntime>().invoke_handler())
            .build(mock_context(tauri::test::noop_assets()))
            .expect("mock app builds");
        let webview = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .expect("mock webview builds");

        let response = get_ipc_response(
            &webview,
            tauri::webview::InvokeRequest {
                cmd: "app_version".into(),
                callback: tauri::ipc::CallbackFn(0),
                error: tauri::ipc::CallbackFn(1),
                url: WEBVIEW_ORIGIN.parse().expect("valid url"),
                body: tauri::ipc::InvokeBody::default(),
                headers: Default::default(),
                invoke_key: INVOKE_KEY.to_string(),
            },
        )
        .expect("command succeeds");

        assert_eq!(
            response.deserialize::<String>().expect("string response"),
            env!("CARGO_PKG_VERSION")
        );
    }
}
