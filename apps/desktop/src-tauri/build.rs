// Listing the app commands turns on the ACL for them: a window can only call the ones its
// capability grants. A command missing here can't be called from any window.
const APP_COMMANDS: &[&str] = &[
    "app_version",
    "store_ack",
    "store_subscribe",
    "toast_close",
    "dialog_answer",
    "dialog_shown",
    "encoder_list",
    "encoder_save",
    "encoder_delete",
    "deck_load",
    "deck_load_file",
    "deck_play",
    "deck_pause",
    "deck_seek",
    "deck_set_volume",
    "deck_fade_out",
    "encoder_start",
    "encoder_stop",
    "layout_list",
    "layout_load",
    "layout_active",
    "layout_save",
    "layout_update_instance",
    "layout_export",
    "layout_import",
    "library_page",
    "library_add",
    "library_stop_import",
    "library_entry_ids",
    "library_move",
    "library_sort",
    "library_undo_sort",
    "library_remove",
    "open_url",
    "open_help_link",
    "reveal_path",
    "open_logs_folder",
    "os_info",
    "pick_files",
    "pick_folders",
    "secret_store",
    "secret_choose_fallback",
    "secret_keep_in_memory",
    "secret_delete",
    "audio_hosts",
    "settings_get",
    "settings_set",
];

fn main() {
    tauri_build::try_build(
        tauri_build::Attributes::new()
            .app_manifest(tauri_build::AppManifest::new().commands(APP_COMMANDS)),
    )
    .expect("tauri-build failed");
}
