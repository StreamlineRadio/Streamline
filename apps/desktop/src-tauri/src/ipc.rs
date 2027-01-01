use std::sync::Arc;

use streamline_core::autoconnect::WaitingPort;
use streamline_core::dialogs::{DialogId, Dialogs, OpenDialog};
use streamline_core::health::HealthFrame;
use streamline_core::toasts::{OpenToast, ToastId, Toasts};
use streamline_plugin_host::{ModuleMessages, ModuleState, ModuleSwitch, SettingsForm};
use tauri::{Manager, Runtime, Webview};
use tauri_specta::{Builder, collect_commands};

use crate::plugin_installs::OpenInstall;

#[tauri::command]
fn app_version() -> String {
    env!("CARGO_PKG_VERSION").to_owned()
}

/// The toast's countdown ended, or the user dismissed it or clicked its action.
#[tauri::command]
async fn toast_close<R: Runtime>(webview: Webview<R>, toast_id: ToastId, action_clicked: bool) {
    webview
        .state::<Arc<Toasts>>()
        .close(toast_id, action_clicked);
}

/// The user picked a button of an open dialog. Returns false when no such dialog is waiting, or
/// when `choice` is not one of its buttons.
#[tauri::command]
async fn dialog_answer<R: Runtime>(
    webview: Webview<R>,
    dialog_id: DialogId,
    choice: String,
) -> bool {
    webview.state::<Arc<Dialogs>>().answer(dialog_id, choice)
}

/// The webview shows an open dialog. Without this, the host asks with a native dialog instead.
/// Returns false when no such dialog is open.
#[tauri::command]
async fn dialog_shown<R: Runtime>(webview: Webview<R>, dialog_id: DialogId) -> bool {
    webview.state::<Arc<Dialogs>>().shown(dialog_id)
}

/// Every Tauri command and event the UI can use. The TypeScript bindings are generated from it.
pub fn builder<R: Runtime>() -> Builder<R> {
    Builder::<R>::new()
        .commands(collect_commands![
            app_version,
            dialog_answer::<R>,
            dialog_shown::<R>,
            crate::encoder_configs::encoder_list,
            crate::encoder_configs::encoder_save,
            crate::encoder_configs::encoder_delete,
            crate::deck::deck_load,
            crate::deck::deck_load_file,
            crate::deck::deck_load_song,
            crate::deck::deck_play,
            crate::deck::deck_pause,
            crate::deck::deck_stop,
            crate::deck::deck_eject,
            crate::deck::deck_seek,
            crate::deck::deck_set_volume,
            crate::deck::deck_fade_out,
            crate::encoder_commands::encoder_start,
            crate::encoder_commands::encoder_stop::<R>,
            crate::layouts::layout_list,
            crate::layouts::layout_load,
            crate::layouts::layout_active::<R>,
            crate::layouts::layout_save::<R>,
            crate::layouts::layout_switch::<R>,
            crate::layouts::layout_add_instance::<R>,
            crate::layouts::layout_remove_instance::<R>,
            crate::layouts::layout_rename_instance::<R>,
            crate::layouts::layout_update_instance::<R>,
            crate::layouts::layout_export,
            crate::layouts::layout_import,
            crate::layouts::window_defaults,
            crate::layouts::window_defaults_merge,
            crate::microphone_commands::microphone_ptt_down,
            crate::microphone_commands::microphone_ptt_up,
            crate::microphone_commands::microphone_lock,
            crate::output_commands::output_select,
            crate::output_commands::output_set_volume,
            crate::output_commands::output_set_delay,
            crate::output_commands::output_try_delay,
            crate::library::library_page,
            crate::library::library_add,
            crate::library::library_stop_import,
            crate::library::library_entry_ids,
            crate::library::library_move,
            crate::library::library_move_by_keys,
            crate::library::library_sort,
            crate::library::library_shuffle,
            crate::library::library_copy,
            crate::library::library_song_ids,
            crate::library::library_undo_sort,
            crate::library::library_undo_songs,
            crate::library::library_remove,
            crate::library::library_check_add,
            crate::library::library_add_to,
            crate::library::library_remove_from_library,
            crate::library::library_create_folder,
            crate::library::library_rename_folder,
            crate::library::library_move_folder,
            crate::library::library_sort_folders,
            crate::library::library_undo_folders,
            crate::library::library_delete_folder,
            crate::library::library_check,
            crate::library::library_locate,
            crate::library::library_delete_from_device,
            crate::module_commands::module_rpc::<R>,
            crate::module_commands::module_subscribe::<R>,
            crate::module_commands::module_ack::<R>,
            crate::module_commands::module_unsubscribe::<R>,
            crate::module_commands::module_may_drag_songs::<R>,
            crate::module_commands::module_drag_input::<R>,
            crate::module_commands::module_set_enabled::<R>,
            crate::module_commands::module_set_hidden::<R>,
            crate::module_commands::module_load_again::<R>,
            crate::module_commands::module_message_close::<R>,
            crate::module_commands::module_opening::<R>,
            crate::plugin_installs::plugin_install_pick::<R>,
            crate::plugin_installs::plugin_install_confirm,
            crate::plugin_installs::plugin_install_close,
            crate::plugin_removal::plugin_needed_by,
            crate::plugin_removal::plugin_remove::<R>,
            crate::secrets::secret_store,
            crate::secrets::secret_server,
            crate::secrets::secret_use_for_server,
            crate::secrets::secret_cancel_use_for_server,
            crate::secrets::secret_choose_fallback,
            crate::secrets::secret_keep_in_memory,
            crate::secrets::secret_delete,
            crate::settings::audio_hosts,
            crate::settings::settings_get,
            crate::settings::settings_set,
            crate::state::store_ack::<R>,
            crate::state::store_subscribe::<R>,
            crate::system::open_url,
            crate::system::open_help_link,
            crate::system::reveal_path::<R>,
            crate::system::open_logs_folder,
            crate::system::os_info,
            crate::system::pick_files::<R>,
            crate::system::pick_folders::<R>,
            toast_close::<R>
        ])
        .typ::<streamline_broadcast::encoders::EncoderStatusView>()
        .typ::<HealthFrame>()
        .typ::<OpenDialog>()
        .typ::<OpenToast>()
        .typ::<ModuleMessages>()
        .typ::<ModuleState>()
        .typ::<ModuleSwitch>()
        .typ::<SettingsForm>()
        .typ::<OpenInstall>()
        .typ::<WaitingPort>()
        .constant(
            "LONGEST_OUTPUT_DELAY_MS",
            streamline_broadcast::outputs::LONGEST_DELAY_MS,
        )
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

    #[test]
    fn the_webview_closes_a_toast_and_clicks_its_action() {
        use std::sync::Arc;
        use streamline_core::store::Store;
        use streamline_core::toasts::{Toast, ToastOutcome, Toasts};

        let toasts = Arc::new(Toasts::new(Arc::new(Store::new(1))));
        let (toast_id, outcome) = toasts.raise_with_action(Toast::info("update_ready"), "restart");
        let app = mock_builder()
            .manage(Arc::clone(&toasts))
            .invoke_handler(super::builder::<MockRuntime>().invoke_handler())
            .build(mock_context(tauri::test::noop_assets()))
            .expect("mock app builds");
        let webview = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .expect("mock webview builds");

        get_ipc_response(
            &webview,
            tauri::webview::InvokeRequest {
                cmd: "toast_close".into(),
                callback: tauri::ipc::CallbackFn(0),
                error: tauri::ipc::CallbackFn(1),
                url: WEBVIEW_ORIGIN.parse().expect("valid url"),
                body: tauri::ipc::InvokeBody::Json(
                    serde_json::json!({"toastId": toast_id, "actionClicked": true}),
                ),
                headers: Default::default(),
                invoke_key: INVOKE_KEY.to_string(),
            },
        )
        .expect("command succeeds");

        assert_eq!(outcome.blocking_recv(), Ok(ToastOutcome::Clicked));
        assert!(!toasts.close(toast_id, false));
    }

    #[test]
    fn the_webview_answers_an_open_dialog_with_one_of_its_buttons() {
        use std::sync::Arc;
        use streamline_core::dialogs::{Dialog, Dialogs};
        use streamline_core::store::Store;

        let dialogs = Arc::new(Dialogs::new(Arc::new(Store::new(1))));
        let (dialog_id, answer, _) = dialogs.open(
            Dialog::new("title", "message", "cancel")
                .button("quit", "quit_label")
                .button("cancel", "cancel_label"),
        );
        let app = mock_builder()
            .manage(Arc::clone(&dialogs))
            .invoke_handler(super::builder::<MockRuntime>().invoke_handler())
            .build(mock_context(tauri::test::noop_assets()))
            .expect("mock app builds");
        let webview = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .expect("mock webview builds");
        let answer_with = |choice: &str| {
            get_ipc_response(
                &webview,
                tauri::webview::InvokeRequest {
                    cmd: "dialog_answer".into(),
                    callback: tauri::ipc::CallbackFn(0),
                    error: tauri::ipc::CallbackFn(1),
                    url: WEBVIEW_ORIGIN.parse().expect("valid url"),
                    body: tauri::ipc::InvokeBody::Json(
                        serde_json::json!({"dialogId": dialog_id, "choice": choice}),
                    ),
                    headers: Default::default(),
                    invoke_key: INVOKE_KEY.to_string(),
                },
            )
            .expect("command succeeds")
            .deserialize::<bool>()
            .expect("bool response")
        };

        assert!(!answer_with("not a button"));
        assert!(answer_with("quit"));
        assert_eq!(answer.blocking_recv().as_deref(), Ok("quit"));
    }

    #[test]
    fn the_webview_reports_that_it_shows_a_dialog() {
        use std::sync::Arc;
        use streamline_core::dialogs::{Dialog, Dialogs};
        use streamline_core::store::Store;

        let dialogs = Arc::new(Dialogs::new(Arc::new(Store::new(1))));
        let (dialog_id, _answer, shown) = dialogs
            .open(Dialog::new("title", "message", "cancel").button("cancel", "cancel_label"));
        let app = mock_builder()
            .manage(Arc::clone(&dialogs))
            .invoke_handler(super::builder::<MockRuntime>().invoke_handler())
            .build(mock_context(tauri::test::noop_assets()))
            .expect("mock app builds");
        let webview = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .expect("mock webview builds");
        let report_shown = |dialog_id: u32| {
            get_ipc_response(
                &webview,
                tauri::webview::InvokeRequest {
                    cmd: "dialog_shown".into(),
                    callback: tauri::ipc::CallbackFn(0),
                    error: tauri::ipc::CallbackFn(1),
                    url: WEBVIEW_ORIGIN.parse().expect("valid url"),
                    body: tauri::ipc::InvokeBody::Json(serde_json::json!({"dialogId": dialog_id})),
                    headers: Default::default(),
                    invoke_key: INVOKE_KEY.to_string(),
                },
            )
            .expect("command succeeds")
            .deserialize::<bool>()
            .expect("bool response")
        };

        assert!(!report_shown(dialog_id + 1));
        assert!(report_shown(dialog_id));
        assert_eq!(shown.blocking_recv(), Ok(()));
    }
}
