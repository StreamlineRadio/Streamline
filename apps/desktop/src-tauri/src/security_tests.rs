//! The webview gets only what the shell needs: the capabilities in `capabilities/` and the CSP in
//! `tauri.conf.json`.

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::json;
use streamline_core::store::Store;
use streamline_plugin_host::Modules;
use tauri::ipc::{CallbackFn, InvokeBody, InvokeResponseBody};
use tauri::test::{INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder};
use tauri::utils::config::{Config, Csp, CspDirectiveSources};
use tauri::webview::InvokeRequest;
use tauri::{App, Context, Manager, WebviewWindow, WebviewWindowBuilder};

use crate::module_switches;
use crate::state::StoreSubscriptions;

fn app() -> App<MockRuntime> {
    mock_builder()
        .plugin(crate::plugins::opener())
        .plugin(crate::plugins::dialog())
        .plugin(crate::plugins::clipboard())
        .invoke_handler(crate::ipc::builder::<MockRuntime>().invoke_handler())
        .build(tauri::generate_context!(test = true))
        .expect("mock app builds")
}

fn invoke_from(window_label: &str, command: &str) -> Result<InvokeResponseBody, serde_json::Value> {
    invoke_from_url(window_label, crate::ipc::WEBVIEW_ORIGIN, command)
}

fn invoke_from_url(
    window_label: &str,
    url: &str,
    command: &str,
) -> Result<InvokeResponseBody, serde_json::Value> {
    invoke_in(&app(), window_label, url, command, InvokeBody::default())
}

fn invoke_in(
    app: &App<MockRuntime>,
    window_label: &str,
    url: &str,
    command: &str,
    body: InvokeBody,
) -> Result<InvokeResponseBody, serde_json::Value> {
    let webview = WebviewWindowBuilder::new(app, window_label, Default::default())
        .build()
        .expect("mock webview builds");
    send_from(&webview, url, command, body)
}

fn send_from(
    webview: &WebviewWindow<MockRuntime>,
    url: &str,
    command: &str,
    body: InvokeBody,
) -> Result<InvokeResponseBody, serde_json::Value> {
    get_ipc_response(
        webview,
        InvokeRequest {
            cmd: command.into(),
            callback: CallbackFn(0),
            error: CallbackFn(1),
            url: url.parse().expect("valid url"),
            body,
            headers: Default::default(),
            invoke_key: INVOKE_KEY.to_string(),
        },
    )
}

#[test]
fn main_window_calls_the_shell_commands() {
    assert!(invoke_from("main", "app_version").is_ok());
}

#[test]
fn main_window_calls_the_system_commands() {
    assert!(invoke_from("main", "os_info").is_ok());
}

#[test]
fn main_window_may_open_a_help_link() {
    let refused = invoke_from("main", "open_help_link").expect_err("no link is named");
    assert!(
        !refused.to_string().contains("not allowed"),
        "the main window is not granted open_help_link: {refused}"
    );
}

#[test]
fn popout_window_cannot_call_shell_commands() {
    assert!(invoke_from("module-deck-1", "app_version").is_err());
}

#[test]
fn popout_window_cannot_call_system_commands() {
    for command in [
        "open_url",
        "open_help_link",
        "reveal_path",
        "open_logs_folder",
        "os_info",
        "pick_files",
        "pick_folders",
    ] {
        let denied = invoke_from("module-deck-1", command).expect_err(command);
        assert!(
            denied.to_string().contains("not allowed"),
            "{command}: {denied}"
        );
    }
}

#[test]
fn popout_window_cannot_reach_the_secrets() {
    for command in [
        "secret_store",
        "secret_server",
        "secret_use_for_server",
        "secret_cancel_use_for_server",
        "secret_choose_fallback",
        "secret_keep_in_memory",
        "secret_delete",
    ] {
        let denied = invoke_from("module-deck-1", command).expect_err(command);
        assert!(
            denied.to_string().contains("not allowed"),
            "{command}: {denied}"
        );
    }
}

#[test]
fn popout_window_cannot_reach_the_encoders() {
    for command in [
        "encoder_list",
        "encoder_save",
        "encoder_delete",
        "encoder_start",
        "encoder_stop",
    ] {
        let denied = invoke_from("module-deck-1", command).expect_err(command);
        assert!(
            denied.to_string().contains("not allowed"),
            "{command}: {denied}"
        );
    }
}

#[test]
fn popout_window_cannot_reach_the_settings() {
    for command in ["settings_get", "settings_set", "audio_hosts"] {
        let denied = invoke_from("module-deck-1", command).expect_err(command);
        assert!(
            denied.to_string().contains("not allowed"),
            "{command}: {denied}"
        );
    }
}

#[test]
fn popout_window_cannot_reach_the_layouts() {
    for command in [
        "layout_list",
        "layout_load",
        "layout_active",
        "layout_save",
        "layout_add_instance",
        "layout_remove_instance",
        "layout_rename_instance",
        "layout_update_instance",
        "layout_export",
        "layout_import",
        "window_defaults",
        "window_defaults_merge",
    ] {
        let denied = invoke_from("module-deck-1", command).expect_err(command);
        assert!(
            denied.to_string().contains("not allowed"),
            "{command}: {denied}"
        );
    }
}

const DECK_COMMANDS: [&str; 10] = [
    "deck_load",
    "deck_load_file",
    "deck_load_song",
    "deck_play",
    "deck_pause",
    "deck_stop",
    "deck_eject",
    "deck_seek",
    "deck_set_volume",
    "deck_fade_out",
];

#[test]
fn main_window_drives_the_deck() {
    for command in DECK_COMMANDS {
        // The mock app has no deck state, so the command itself fails, but the ACL lets it in.
        let refused = invoke_from("main", command).expect_err(command);
        assert!(!refused.to_string().contains("not allowed"), "{refused}");
    }
}

#[test]
fn popout_window_cannot_drive_the_deck_yet() {
    for command in DECK_COMMANDS {
        let denied = invoke_from("module-deck-1", command).expect_err(command);
        assert!(
            denied.to_string().contains("not allowed"),
            "{command}: {denied}"
        );
    }
}

const OUTPUT_COMMANDS: [&str; 3] = ["output_devices", "output_select", "output_set_volume"];

#[test]
fn main_window_drives_the_local_output() {
    for command in OUTPUT_COMMANDS {
        // The mock app has no engine, so the command itself fails, but the ACL lets it in.
        let refused = invoke_from("main", command).expect_err(command);
        assert!(!refused.to_string().contains("not allowed"), "{refused}");
    }
}

#[test]
fn popout_window_cannot_drive_the_local_output_yet() {
    for command in OUTPUT_COMMANDS {
        let denied = invoke_from("module-deck-1", command).expect_err(command);
        assert!(
            denied.to_string().contains("not allowed"),
            "{command}: {denied}"
        );
    }
}

#[test]
fn only_the_main_window_reaches_the_library() {
    for command in [
        "library_page",
        "library_add",
        "library_stop_import",
        "library_entry_ids",
        "library_move",
        "library_move_by_keys",
        "library_sort",
        "library_shuffle",
        "library_undo_sort",
        "library_undo_songs",
        "library_remove",
        "library_check_add",
        "library_add_to",
        "library_remove_from_library",
        "library_create_folder",
        "library_rename_folder",
        "library_move_folder",
        "library_sort_folders",
        "library_undo_folders",
        "library_delete_folder",
        "library_check",
        "library_locate",
        "library_delete_from_device",
        "library_copy",
        "library_song_ids",
    ] {
        // The mock app has no library, so the command itself fails, but the ACL lets it in.
        let refused = invoke_from("main", command).expect_err(command);
        assert!(!refused.to_string().contains("not allowed"), "{refused}");
        let denied = invoke_from("module-library-1", command).expect_err(command);
        assert!(
            denied.to_string().contains("not allowed"),
            "{command}: {denied}"
        );
    }
}

#[test]
fn only_the_main_window_closes_toasts() {
    let denied = invoke_from("module-deck-1", "toast_close").expect_err("pop-out closed a toast");
    assert!(denied.to_string().contains("not allowed"), "{denied}");
}

#[test]
fn only_the_main_window_installs_plugins() {
    for command in [
        "plugin_folder_install",
        "plugin_install_confirm",
        "plugin_install_close",
    ] {
        // No arguments, so the command itself refuses it, but the ACL does not.
        let refused = invoke_from("main", command).expect_err("it has no arguments");
        assert!(!refused.to_string().contains("not allowed"), "{refused}");
    }
    for command in [
        "plugin_folder_files",
        "plugin_folder_install",
        "plugin_folder_open",
        "plugin_install_pick",
        "plugin_install_confirm",
        "plugin_install_close",
    ] {
        let denied = invoke_from("module-wall-1", command).expect_err("a pop-out may install");
        assert!(denied.to_string().contains("not allowed"), "{denied}");
    }
}

/// Those of the modules without a window.
#[test]
fn only_the_main_window_closes_the_messages_of_modules() {
    let command = "module_message_close";
    // No arguments, so the command itself refuses it, but the ACL does not.
    let refused = invoke_from("main", command).expect_err("it has no arguments");
    assert!(!refused.to_string().contains("not allowed"), "{refused}");
    let denied = invoke_from("module-wall-1", command).expect_err("a pop-out closed a message");
    assert!(denied.to_string().contains("not allowed"), "{denied}");
}

#[test]
fn main_window_may_answer_dialogs() {
    for command in ["dialog_answer", "dialog_shown"] {
        // No arguments, so the command itself refuses it, but the ACL does not.
        let refused = invoke_from("main", command).expect_err(command);
        assert!(!refused.to_string().contains("not allowed"), "{refused}");
    }
}

#[test]
fn only_the_main_window_answers_dialogs() {
    for command in ["dialog_answer", "dialog_shown"] {
        let denied = invoke_from("module-deck-1", command).expect_err(command);
        assert!(denied.to_string().contains("not allowed"), "{denied}");
    }
}

/// What these commands for the UI in the window `window_id` come to, in an app without plugins.
fn ask_for(webview_label: &str, window_id: &str) -> [serde_json::Value; 4] {
    let data_dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::new(1));
    let app = app();
    app.manage(Arc::new(Modules::new(Arc::clone(&store), [])));
    app.manage(module_switches::tests::lifecycle(&store, data_dir.path()));
    app.manage(StoreSubscriptions::default());
    let rpc = json!({
        "windowId": window_id,
        "instanceId": "deck-2",
        "interface": "test:notes@1",
        "method": "count",
        "payload": {},
    });
    let subscribe = json!({
        "windowId": window_id,
        "subscription": 1,
        "interfaces": [],
        "onUpdate": "__CHANNEL__:1",
    });
    let drag = json!({ "windowId": window_id });
    let webview = WebviewWindowBuilder::new(&app, webview_label, Default::default())
        .build()
        .expect("mock webview builds");
    [
        ("module_rpc", rpc),
        ("module_subscribe", subscribe),
        ("module_may_drag_songs", drag.clone()),
        ("module_drag_input", drag),
    ]
    .map(|(command, body)| {
        send_from(&webview, crate::ipc::WEBVIEW_ORIGIN, command, body.into())
            .expect_err("no module is running")
    })
}

#[test]
fn popout_window_asks_only_for_its_own_module() {
    for own in ask_for("module-deck-1", "deck-1") {
        assert_eq!(own["kind"], "unavailable", "{own}");
    }

    for other in ["deck-2", "module-deck-1", ""] {
        for denied in ask_for("module-deck-1", other) {
            assert_eq!(denied["kind"], "denied", "{denied}");
        }
    }
}

#[test]
fn main_window_asks_for_every_module_in_it() {
    for window_id in ["deck-1", "deck-2"] {
        for answer in ask_for("main", window_id) {
            assert_eq!(answer["kind"], "unavailable", "{answer}");
        }
    }
}

#[test]
fn only_a_page_of_the_app_asks_about_the_pointer_and_the_keys() {
    let from_elsewhere = ["main", "module-deck-1"].into_iter().flat_map(|window| {
        ["https://example.com", "about:srcdoc"]
            .map(|url| invoke_from_url(window, url, "module_drag_input"))
    });
    for answer in from_elsewhere.chain([invoke_from("injected", "module_drag_input")]) {
        let denied = answer.expect_err("the system was asked");
        assert!(denied.to_string().contains("not allowed"), "{denied}");
    }
}

#[test]
fn unknown_window_gets_no_commands() {
    assert!(invoke_from("injected", "app_version").is_err());
}

#[test]
fn remote_pages_get_no_commands() {
    assert!(invoke_from_url("main", "https://example.com", "app_version").is_err());
}

#[test]
fn main_window_cannot_open_windows_or_reach_core_plugins() {
    assert!(invoke_from("main", "plugin:webview|create_webview_window").is_err());
    assert!(invoke_from("main", "plugin:path|resolve_directory").is_err());
    assert!(invoke_from("main", "plugin:event|listen").is_err());
}

#[test]
fn no_window_reaches_the_opener_dialog_and_clipboard_plugins_except_through_app_commands() {
    for window in ["main", "module-deck-1"] {
        for command in [
            "plugin:opener|open_url",
            "plugin:opener|open_path",
            "plugin:opener|reveal_item_in_dir",
            "plugin:dialog|open",
            "plugin:dialog|save",
            "plugin:dialog|message",
            "plugin:clipboard-manager|write_text",
            "plugin:clipboard-manager|read_text",
            "plugin:clipboard-manager|write_html",
            "plugin:clipboard-manager|write_image",
            "plugin:clipboard-manager|read_image",
            "plugin:clipboard-manager|clear",
            "plugin:clipboard-manager|write_secret",
        ] {
            let denied = invoke_from(window, command).expect_err(command);
            assert!(
                denied.to_string().contains("not allowed"),
                "{window} {command}: {denied}"
            );
        }
    }
}

const MEDIA_SCHEME: &str = "streamline-media:";
const MEDIA_ORIGIN: &str = "http://streamline-media.localhost";
const MODULE_SCHEME: &str = "streamline-module:";
const MODULE_ORIGIN: &str = "http://streamline-module.localhost";

fn config() -> Config {
    let context: Context<MockRuntime> = tauri::generate_context!(test = true);
    context.config().clone()
}

fn directives(csp: Option<Csp>) -> HashMap<String, Vec<String>> {
    HashMap::<String, CspDirectiveSources>::from(csp.expect("a CSP is set"))
        .into_iter()
        .map(|(directive, sources)| (directive, Vec::from(sources)))
        .collect()
}

fn assert_only_local_sources(directives: &HashMap<String, Vec<String>>, extra_allowed: &[&str]) {
    let allowed = [
        "'self'",
        "'none'",
        "data:",
        "ipc:",
        "http://ipc.localhost",
        MEDIA_SCHEME,
        MEDIA_ORIGIN,
        MODULE_SCHEME,
        MODULE_ORIGIN,
    ];
    for (directive, sources) in directives {
        for source in sources.iter().filter(|source| !source.is_empty()) {
            assert!(
                allowed.contains(&source.as_str()) || extra_allowed.contains(&source.as_str()),
                "{directive} allows {source}"
            );
        }
    }
}

#[test]
fn the_release_csp_is_exactly_the_shipped_policy() {
    let shipped: [(&str, &[&str]); 10] = [
        ("default-src", &["'self'"]),
        ("script-src", &["'self'"]),
        ("style-src", &["'self'"]),
        ("img-src", &["'self'", "data:", MEDIA_SCHEME, MEDIA_ORIGIN]),
        ("font-src", &["'self'", "data:"]),
        (
            "connect-src",
            &["ipc:", "http://ipc.localhost", MEDIA_SCHEME, MEDIA_ORIGIN],
        ),
        ("frame-src", &[MODULE_SCHEME, MODULE_ORIGIN]),
        ("object-src", &["'none'"]),
        ("base-uri", &["'none'"]),
        ("form-action", &["'none'"]),
    ];
    let release = directives(config().app.security.csp);

    assert_eq!(release.len(), shipped.len(), "{release:?}");
    for (directive, sources) in shipped {
        assert_eq!(release[directive], sources, "{directive}");
    }
}

#[test]
#[cfg(debug_assertions)]
fn debug_builds_run_the_mcp_helper_scripts_by_hash_and_no_other_inline_script() {
    let mut debug_config = config();
    crate::plugins::allow_mcp_helper_scripts(&mut debug_config);
    let mut debug = directives(debug_config.app.security.csp);
    let mut release = directives(config().app.security.csp);

    assert_eq!(
        debug.remove("script-src").expect("script-src is set"),
        [
            "'self'",
            "'sha256-I2KxjlB5CwmlQpAHy3zK6NyrHfAaPWmXq7urP+/ohLg='",
            "'sha256-vXUd8s5GSSlU84IcKr7S7vffIvy5O4IE9H8gAMNa4mc='"
        ]
    );
    release.remove("script-src");
    assert_eq!(debug, release);
}

#[test]
fn only_images_and_fetch_may_load_media() {
    for csp in [config().app.security.csp, config().app.security.dev_csp] {
        for (directive, sources) in directives(csp) {
            if !["img-src", "connect-src"].contains(&directive.as_str()) {
                assert!(!sources.contains(&MEDIA_SCHEME.to_owned()), "{directive}");
                assert!(!sources.contains(&MEDIA_ORIGIN.to_owned()), "{directive}");
            }
        }
    }
}

/// Nothing of a module runs in a page of the app, and a frame of a module can't open the app.
#[test]
fn modules_are_in_frames_and_nothing_else_is() {
    for csp in [config().app.security.csp, config().app.security.dev_csp] {
        let mut directives = directives(csp);
        let frames = directives.remove("frame-src").expect("frame-src is set");
        assert_eq!(frames, [MODULE_SCHEME, MODULE_ORIGIN]);
        for (directive, sources) in directives {
            assert!(!sources.contains(&MODULE_SCHEME.to_owned()), "{directive}");
            assert!(!sources.contains(&MODULE_ORIGIN.to_owned()), "{directive}");
        }
    }
}

#[test]
fn webview_cannot_read_files_through_the_asset_protocol() {
    assert!(!config().app.security.asset_protocol.enable);
}

#[test]
fn dev_csp_only_adds_the_dev_server() {
    let dev_csp = directives(config().app.security.dev_csp);

    assert_eq!(dev_csp["script-src"], ["'self'"]);
    assert_eq!(
        dev_csp["img-src"],
        ["'self'", "data:", MEDIA_SCHEME, MEDIA_ORIGIN]
    );
    assert_eq!(
        dev_csp["connect-src"],
        [
            "ipc:",
            "http://ipc.localhost",
            MEDIA_SCHEME,
            MEDIA_ORIGIN,
            "ws://localhost:1420"
        ]
    );
    assert_only_local_sources(&dev_csp, &["'unsafe-inline'", "ws://localhost:1420"]);
    assert!(dev_csp["style-src"].contains(&"'unsafe-inline'".to_owned()));
}

/// What the dev-inspect bridge answers to `rpc` for `command`, with the real capabilities.
#[cfg(debug_assertions)]
fn bridge_rpc(command: &str) -> serde_json::Value {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpStream;

    let app = app();
    let _main_window = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("mock webview builds");
    let data_dir = tempfile::tempdir().expect("temp dir");
    let db_writer = std::sync::Arc::new(streamline_db::Writer::spawn(
        streamline_db::open(&data_dir.path().join("streamline.db")).expect("the database opens"),
    ));
    streamline_dev_inspect::start(
        app.handle().clone(),
        data_dir.path(),
        db_writer,
        streamline_dev_inspect::Hooks::default(),
    )
    .expect("the bridge starts");
    let discovery: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(data_dir.path().join(streamline_dev_inspect::DISCOVERY_FILE))
            .expect("discovery file"),
    )
    .expect("discovery json");
    let mut socket = TcpStream::connect(("127.0.0.1", discovery["port"].as_u64().unwrap() as u16))
        .expect("bridge accepts");
    let request = serde_json::json!({
        "token": discovery["token"],
        "id": 1,
        "method": "rpc",
        "params": {"command": command}
    });
    writeln!(socket, "{request}").expect("request goes out");
    let mut answer = String::new();
    BufReader::new(socket)
        .read_line(&mut answer)
        .expect("bridge answers");
    serde_json::from_str(&answer).expect("answer is json")
}

#[test]
#[cfg(debug_assertions)]
fn bridge_rpc_calls_what_the_main_window_may_call() {
    let answer = bridge_rpc("app_version");

    assert_eq!(answer["result"], env!("CARGO_PKG_VERSION"));
}

#[test]
#[cfg(debug_assertions)]
fn bridge_rpc_cannot_call_more_than_the_main_window_may() {
    let answer = bridge_rpc("plugin:opener|open_url");

    assert!(
        answer["error"].as_str().unwrap().contains("not allowed"),
        "{answer}"
    );
}
