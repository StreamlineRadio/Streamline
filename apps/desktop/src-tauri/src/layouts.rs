//! The window manager reads and changes the layouts through these commands. Geometry changes go
//! to `layout_update_instance`, which writes to the database after a debounce.

use std::collections::HashMap;
use std::sync::Arc;

use serde::Deserialize;
use specta::Type;
use specta_typescript::Number;
use streamline_core::layouts::{
    InstancePatch, Layout, LayoutError, LayoutSummary, Layouts, ModuleInstance, WindowPlace,
    letter_decks,
};
use streamline_core::routing::Routing;
use streamline_core::window_defaults::{WindowDefaults, WindowDefaultsError};
use streamline_plugin_host::ModuleLifecycle;
use tauri::{AppHandle, Manager, Runtime, State, Webview};

use crate::first_run;
use crate::module_switches::{self, ModuleSwitches};
use crate::ui_messages;

/// A layout as the webview saves it.
#[derive(Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LayoutToSave {
    id: String,
    name: String,
    is_active: bool,
    #[specta(type = Number)]
    created_at: i64,
    #[specta(type = Number)]
    updated_at: i64,
    instances: Vec<ModuleInstance>,
    /// Replaces the stored one. Left out, the layout keeps the one it has, so a caller that knows
    /// nothing of it can't undo the connections by hand. A new layout then gets the connections
    /// that the app makes.
    routing: Option<Routing>,
}

impl LayoutToSave {
    fn save(self, layouts: &Layouts) -> Result<(), LayoutError> {
        let routing = match self.routing {
            Some(routing) => routing,
            None => layouts
                .load(&self.id)?
                .map(|stored| stored.routing)
                .unwrap_or_default(),
        };
        layouts.save(Layout {
            id: self.id,
            name: self.name,
            is_active: self.is_active,
            created_at: self.created_at,
            updated_at: self.updated_at,
            instances: self.instances,
            routing,
        })
    }
}

#[tauri::command]
pub async fn layout_list(layouts: State<'_, Layouts>) -> Result<Vec<LayoutSummary>, LayoutError> {
    let layouts = layouts.inner().clone();
    blocking(move || layouts.list()).await
}

/// The layout with its module windows. `null` when there is no such layout.
#[tauri::command]
pub async fn layout_load(
    layouts: State<'_, Layouts>,
    layout_id: String,
) -> Result<Option<Layout>, LayoutError> {
    let layouts = layouts.inner().clone();
    blocking(move || layouts.load(&layout_id)).await
}

/// The layout the app restored at startup, or the last one saved as active. A first run starts
/// with the first-run layout. `null` when no layout is active.
#[tauri::command]
pub async fn layout_active<R: Runtime>(webview: Webview<R>) -> Option<Layout> {
    webview.state::<Layouts>().active()
}

/// Saves the layout and replaces its module windows, and its routing when there is one in
/// `layout`. An active layout becomes the active one.
/// The modules and the decks follow the layout that is active then. After a failed save that is the
/// one from before. A save that has another layout take over, or the active one close, asks like
/// `layout_switch`, and answers `false` when nothing was saved.
#[tauri::command]
pub async fn layout_save<R: Runtime>(
    app: AppHandle<R>,
    switches: State<'_, Arc<ModuleSwitches>>,
    layout: LayoutToSave,
) -> Result<bool, LayoutError> {
    let layout_id = layout.id.clone();
    let opens = layout.is_active.then(|| {
        let mut windows = layout.instances.clone();
        letter_decks(&mut windows);
        windows
    });
    let save = move |layouts: &Layouts| layout.save(layouts);
    switches.save_layout(app, &layout_id, opens, save).await
}

/// Has another layout take over as the active one. The decks that it has too go along with their songs.
/// What plays on another deck fades out first, which takes a second, and what the new layout has runs by
/// the time that this answers. While the app is on air or records the user is asked before a song fades
/// out: `false` when he kept the layout that is open.
#[tauri::command]
pub async fn layout_switch<R: Runtime>(
    app: AppHandle<R>,
    switches: State<'_, Arc<ModuleSwitches>>,
    layout_id: String,
) -> Result<bool, LayoutError> {
    switches.switch_layout(app, layout_id).await
}

/// Adds an empty window of a module to the active layout, in front of the others, and returns it.
/// The module or the deck of it runs by then, or says in its window why not.
#[tauri::command]
pub async fn layout_add_instance<R: Runtime>(
    app: AppHandle<R>,
    layouts: State<'_, Layouts>,
    switches: State<'_, Arc<ModuleSwitches>>,
    module_id: String,
    place: WindowPlace,
) -> Result<ModuleInstance, ()> {
    let layouts = layouts.inner().clone();
    let switches = Arc::clone(&switches);
    Ok(blocking(move || {
        let layout_name = first_run::layout_name(ui_messages::language());
        let added = layouts.add_instance(&module_id, place, &layout_name);
        switches.follow_layout(&app);
        added
    })
    .await)
}

/// Gives a window another title, which the messages about it and the order of the decks for the
/// Library follow at once. An empty one takes the title off, and a Deck then gets
/// a letter again. Returns the title the window has now, or `null` when there is no such window.
#[tauri::command]
pub async fn layout_rename_instance<R: Runtime>(
    app: AppHandle<R>,
    layouts: State<'_, Layouts>,
    switches: State<'_, Arc<ModuleSwitches>>,
    instance_id: String,
    title: String,
) -> Result<Option<String>, ()> {
    let layouts = layouts.inner().clone();
    let switches = Arc::clone(&switches);
    Ok(blocking(move || {
        let renamed = layouts.rename_instance(&instance_id, &title);
        switches.follow_layout(&app);
        renamed
    })
    .await)
}

/// Takes a window out of its layout. What it ran stops: a deck that plays with a ramp, and
/// with the last Local Output window the sound on this computer.
#[tauri::command]
pub async fn layout_remove_instance<R: Runtime>(
    app: AppHandle<R>,
    layouts: State<'_, Layouts>,
    switches: State<'_, Arc<ModuleSwitches>>,
    instance_id: String,
) -> Result<(), ()> {
    let layouts = layouts.inner().clone();
    let switches = Arc::clone(&switches);
    blocking(move || {
        layouts.remove_instance(&instance_id);
        switches.follow_layout(&app);
    })
    .await;
    Ok(())
}

/// Changes one module window, such as its position, size or settings, which the module in it hears of.
/// The database follows once nothing has changed for half a second. It can be a window of the layout
/// that was active before too: the page still shows those while a switch is under way. The Local Output
/// in which a DJ hears his microphone is such a setting, and the engine follows that one too.
#[tauri::command]
pub async fn layout_update_instance<R: Runtime>(
    webview: Webview<R>,
    instance_id: String,
    patch: InstancePatch,
) {
    let layouts = webview.state::<Layouts>();
    let has_other_settings = patch.settings_json.is_some();
    let has_other_connections = layouts.update_instance(&instance_id, patch);
    let switches = webview.state::<Arc<ModuleSwitches>>();
    if has_other_settings {
        module_switches::follow_layout(&webview.state::<Arc<ModuleLifecycle>>(), &layouts);
        switches.follow_microphones();
    }
    if has_other_connections {
        let switches = Arc::clone(&switches);
        blocking(move || switches.follow_decks()).await;
    }
}

/// What the user made the default of each window setting, by module id. A module's defaults are
/// the settings of a window as JSON text, and a module without any is not listed.
#[tauri::command]
pub async fn window_defaults(
    defaults: State<'_, WindowDefaults>,
) -> Result<HashMap<String, String>, WindowDefaultsError> {
    let defaults = defaults.inner().clone();
    blocking(move || defaults.all()).await
}

/// Sets the keys of `changes_json`, a JSON object, in the defaults of a module and leaves its
/// other keys as they are, and answers when they are saved. They count for every window of the
/// module, in every layout.
#[tauri::command]
pub async fn window_defaults_merge(
    defaults: State<'_, WindowDefaults>,
    modules: State<'_, Arc<ModuleLifecycle>>,
    module_id: String,
    changes_json: String,
) -> Result<(), WindowDefaultsError> {
    let defaults = defaults.inner().clone();
    let modules = Arc::clone(&modules);
    blocking(move || {
        defaults.merge(&module_id, &changes_json)?;
        module_switches::follow_defaults(&modules, &defaults);
        Ok(())
    })
    .await
}

/// The layout as JSON text, to write to a file.
#[tauri::command]
pub async fn layout_export(
    layouts: State<'_, Layouts>,
    layout_id: String,
) -> Result<String, LayoutError> {
    let layouts = layouts.inner().clone();
    blocking(move || layouts.export(&layout_id)).await
}

/// Reads an exported layout. The copy has new ids and is not saved yet.
#[tauri::command]
pub async fn layout_import(json: String) -> Result<Layout, LayoutError> {
    Layout::import(&json)
}

/// The database reads wait for the reader connection, and saving waits for the DB writer.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .expect("the layout work does not panic")
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::io::Write;
    use std::path::Path;
    use std::thread;
    use std::time::{Duration, Instant};

    use serde_json::{Value, json};
    use streamline_broadcast::test_host::host;
    use streamline_core::dialogs::Dialogs;
    use streamline_core::layouts::SAVE_DEBOUNCE;
    use streamline_core::store::{InterfaceSchema, Store};
    use streamline_db::Writer;
    use streamline_plugin_host::{InstalledPackage, Modules, Package};
    use streamline_test_module::BACKGROUND_WASM;
    use tauri::ipc::{CallbackFn, InvokeBody};
    use tauri::test::{INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder, mock_context};
    use tauri::webview::InvokeRequest;
    use tauri::{WebviewWindow, WebviewWindowBuilder};
    use tempfile::TempDir;

    use super::*;
    use crate::decks::Decks;
    use crate::ipc::WEBVIEW_ORIGIN;

    struct Fixture {
        dir: TempDir,
        runtime: tokio::runtime::Runtime,
        layouts: Layouts,
        window: WebviewWindow<MockRuntime>,
    }

    fn open_layouts(dir: &TempDir, runtime: &tokio::runtime::Runtime) -> Layouts {
        let path = dir.path().join("streamline.db");
        Layouts::open(
            Arc::new(Writer::spawn(streamline_db::open(&path).unwrap())),
            streamline_db::open(&path).unwrap(),
            runtime.handle().clone(),
            SAVE_DEBOUNCE,
        )
        .unwrap()
    }

    fn open_defaults(dir: &TempDir) -> WindowDefaults {
        let path = dir.path().join("streamline.db");
        WindowDefaults::new(
            Arc::new(Writer::spawn(streamline_db::open(&path).unwrap())),
            streamline_db::open(&path).unwrap(),
        )
    }

    fn main_window(layouts: &Layouts, defaults: &WindowDefaults) -> WebviewWindow<MockRuntime> {
        main_window_with_decks(layouts, defaults, None)
    }

    fn main_window_with_decks(
        layouts: &Layouts,
        defaults: &WindowDefaults,
        decks: Option<Arc<Decks>>,
    ) -> WebviewWindow<MockRuntime> {
        let folder = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::new(1));
        let modules = module_switches::tests::lifecycle(&store, folder.path());
        let dialogs = Arc::new(Dialogs::new(store));
        let switches =
            module_switches::tests::switches(&host(), &modules, &dialogs, layouts, decks);
        let app = mock_builder()
            .manage(layouts.clone())
            .manage(defaults.clone())
            .manage(switches)
            .manage(modules)
            .invoke_handler(crate::ipc::builder::<MockRuntime>().invoke_handler())
            .build(mock_context(tauri::test::noop_assets()))
            .expect("mock app builds");
        WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .expect("mock webview builds")
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let layouts = open_layouts(&dir, &runtime);
        let window = main_window(&layouts, &open_defaults(&dir));
        Fixture {
            dir,
            runtime,
            layouts,
            window,
        }
    }

    /// The reply as the webview gets it, success or error.
    fn invoke(window: &WebviewWindow<MockRuntime>, command: &str, args: Value) -> Value {
        let reply = get_ipc_response(
            window,
            InvokeRequest {
                cmd: command.into(),
                callback: CallbackFn(0),
                error: CallbackFn(1),
                url: WEBVIEW_ORIGIN.parse().expect("valid url"),
                body: InvokeBody::Json(args),
                headers: Default::default(),
                invoke_key: INVOKE_KEY.to_string(),
            },
        );
        match reply {
            Ok(body) => body.deserialize().expect("a JSON reply"),
            Err(err) => err,
        }
    }

    fn deck_layout(is_active: bool) -> Value {
        json!({
            "id": "main",
            "name": "Main",
            "isActive": is_active,
            "createdAt": 1000,
            "updatedAt": 1000,
            "instances": [{
                "id": "deck-a", "moduleId": "streamline.deck", "title": "A",
                "x": 20.0, "y": 60.0, "width": 420.0, "height": 280.0,
                "zIndex": 1, "minimized": false, "settingsJson": "{\"sendMetadata\":true}"
            }],
            "routing": {"buses": [], "nodes": [], "edges": [], "manualPorts": []}
        })
    }

    #[test]
    fn a_layout_that_is_saved_without_a_routing_keeps_the_one_that_is_stored() {
        for is_active in [true, false] {
            let Fixture { window, .. } = fixture();
            let save = |layout: &Value| {
                let saved = invoke(&window, "layout_save", json!({"layout": layout}));
                assert_eq!(saved, true);
            };
            let routing = || {
                let loaded = invoke(&window, "layout_load", json!({"layoutId": "main"}));
                assert_eq!(loaded["name"], "Main");
                let edges = loaded["routing"]["edges"].as_array().unwrap().iter();
                let targets = edges.map(|edge| edge["to"]["node"].as_str().unwrap().to_owned());
                let manual_ports = loaded["routing"]["manualPorts"].as_array().unwrap().len();
                (targets.collect::<Vec<_>>(), manual_ports)
            };
            let of_the_app = (
                ["host:master", "host:monitor"].map(str::to_owned).to_vec(),
                0,
            );
            let mut left_out = deck_layout(is_active);
            left_out.as_object_mut().unwrap().remove("routing");
            let by_hand = |target: &str| {
                let out = json!({"node": "deck-a", "port": "out"});
                let mut layout = deck_layout(is_active);
                layout["routing"]["edges"] = json!([{
                    "from": out, "to": {"node": target, "port": "in"},
                    "origin": "manual", "targetKind": "input"
                }]);
                layout["routing"]["manualPorts"] = json!([out]);
                layout
            };

            save(&left_out);
            assert_eq!(routing(), of_the_app, "a new layout");

            save(&by_hand("host:monitor"));
            save(&left_out);
            assert_eq!(routing(), (vec!["host:monitor".to_owned()], 1));

            save(&by_hand("host:master"));
            assert_eq!(routing(), (vec!["host:master".to_owned()], 1));

            save(&deck_layout(is_active));
            assert_eq!(routing(), of_the_app, "an empty one");
        }
    }

    #[test]
    fn the_webview_saves_a_layout_and_gets_it_back() {
        let Fixture { window, .. } = fixture();

        let saved = invoke(&window, "layout_save", json!({"layout": deck_layout(true)}));
        let loaded = invoke(&window, "layout_load", json!({"layoutId": "main"}));
        let unknown = invoke(&window, "layout_load", json!({"layoutId": "other"}));
        let listed = invoke(&window, "layout_list", json!({}));
        let active = invoke(&window, "layout_active", json!({}));

        assert_eq!(saved, true);
        assert_eq!(loaded["instances"], deck_layout(true)["instances"]);
        assert_eq!(loaded["name"], "Main");
        assert_eq!(unknown, Value::Null);
        assert_eq!(listed.as_array().unwrap().len(), 1);
        assert_eq!(listed[0]["isActive"], true);
        assert!(listed[0].get("instances").is_none());
        assert_eq!(active["id"], "main");
    }

    #[test]
    fn the_webview_moves_a_window_and_the_layout_follows() {
        let Fixture {
            window,
            layouts,
            dir,
            runtime,
        } = fixture();
        invoke(&window, "layout_save", json!({"layout": deck_layout(true)}));

        invoke(
            &window,
            "layout_update_instance",
            json!({"instanceId": "deck-a", "patch": {"x": 99.5, "zIndex": 7}}),
        );

        let active = invoke(&window, "layout_active", json!({}));
        assert_eq!(active["instances"][0]["x"], 99.5);
        assert_eq!(active["instances"][0]["zIndex"], 7);
        assert_eq!(active["instances"][0]["y"], 60.0);
        layouts.flush();
        drop((layouts, window));
        let restarted = open_layouts(&dir, &runtime);
        assert_eq!(restarted.active().unwrap().instances[0].x, 99.5);
    }

    #[test]
    fn the_webview_adds_a_window_and_removes_it() {
        let Fixture { window, .. } = fixture();
        let place = json!({"x": 16.0, "y": 240.0, "width": 480.0, "height": 208.0});
        let add = json!({"moduleId": "streamline.deck", "place": place});

        let first = invoke(&window, "layout_add_instance", add.clone());
        let second = invoke(&window, "layout_add_instance", add);
        let removed = invoke(
            &window,
            "layout_remove_instance",
            json!({"instanceId": first["id"]}),
        );

        assert_eq!(
            (&first["title"], &second["title"]),
            (&json!("A"), &json!("B"))
        );
        assert_eq!(
            (&first["y"], &first["width"]),
            (&json!(240.0), &json!(480.0))
        );
        assert_eq!(removed, Value::Null);
        let active = invoke(&window, "layout_active", json!({}));
        assert_eq!(active["instances"], json!([second]));
        assert_ne!(active["name"], "");
    }

    #[test]
    fn the_webview_exports_a_layout_and_imports_it_as_a_copy() {
        let Fixture { window, .. } = fixture();
        invoke(&window, "layout_save", json!({"layout": deck_layout(true)}));

        let exported = invoke(&window, "layout_export", json!({"layoutId": "main"}));
        let imported = invoke(&window, "layout_import", json!({"json": exported}));
        let saved = invoke(&window, "layout_save", json!({"layout": imported}));

        assert_eq!(saved, true);
        assert_ne!(imported["id"], "main");
        assert_ne!(imported["instances"][0]["id"], "deck-a");
        assert_eq!(imported["isActive"], false);
        let listed = invoke(&window, "layout_list", json!({}));
        assert_eq!(listed.as_array().unwrap().len(), 2);
    }

    #[test]
    fn the_webview_gets_errors_it_can_tell_apart() {
        let Fixture { window, .. } = fixture();

        let not_found = invoke(&window, "layout_export", json!({"layoutId": "L1"}));
        let not_a_layout = invoke(&window, "layout_import", json!({"json": "[]"}));
        let unknown = invoke(&window, "layout_switch", json!({"layoutId": "L1"}));
        invoke(&window, "layout_save", json!({"layout": deck_layout(true)}));
        let mut copy = deck_layout(false);
        copy["id"] = json!("copy");
        let reused_id = invoke(&window, "layout_save", json!({"layout": copy}));

        assert_eq!(not_found, json!({"kind": "notFound", "message": "L1"}));
        assert_eq!(unknown, not_found);
        assert_eq!(not_a_layout["kind"], "invalidJson");
        assert_eq!(
            reused_id,
            json!({"kind": "instanceIdTaken", "message": "deck-a"})
        );
    }

    #[test]
    fn the_webview_merges_the_defaults_of_a_module_and_gets_them_back() {
        let Fixture { window, .. } = fixture();
        assert_eq!(invoke(&window, "window_defaults", json!({})), json!({}));

        let merged = invoke(
            &window,
            "window_defaults_merge",
            json!({"moduleId": "streamline.library", "changesJson": "{\"compact\":true}"}),
        );
        invoke(
            &window,
            "window_defaults_merge",
            json!({"moduleId": "streamline.library", "changesJson": "{\"tips\":false}"}),
        );
        invoke(
            &window,
            "window_defaults_merge",
            json!({"moduleId": "streamline.deck", "changesJson": "{}"}),
        );

        assert_eq!(merged, Value::Null);
        let defaults = invoke(&window, "window_defaults", json!({}));
        assert_eq!(
            serde_json::from_str::<Value>(defaults["streamline.library"].as_str().unwrap())
                .unwrap(),
            json!({"compact": true, "tips": false})
        );
        assert_eq!(defaults["streamline.deck"], "{}");
    }

    #[test]
    fn the_webview_gets_an_error_it_can_tell_for_changes_that_are_not_an_object() {
        let Fixture { window, .. } = fixture();

        let refused = invoke(
            &window,
            "window_defaults_merge",
            json!({"moduleId": "streamline.library", "changesJson": "[1]"}),
        );

        assert_eq!(refused, json!({"kind": "invalid", "message": "[1]"}));
        assert_eq!(invoke(&window, "window_defaults", json!({})), json!({}));
    }

    #[test]
    fn the_decks_follow_the_layout_that_is_active_after_a_save_also_a_failed_one() {
        let rig = crate::decks::tests::Rig::new();
        let dir = tempfile::tempdir().unwrap();
        let window = main_window_with_decks(
            &rig.layouts,
            &open_defaults(&dir),
            Some(Arc::clone(&rig.decks)),
        );
        invoke(&window, "layout_save", json!({"layout": deck_layout(true)}));
        rig.wait_for("deck-a", "the deck", |state| !state.is_empty());
        let other = crate::decks::tests::layout("other", &[("deck-b", "B")]);
        rig.layouts.save(other).unwrap();

        let mut reused_id = deck_layout(true);
        reused_id["id"] = json!("third");
        let refused = invoke(&window, "layout_save", json!({"layout": reused_id}));

        assert_eq!(refused["kind"], "instanceIdTaken");
        rig.wait_for("deck-b", "the deck", |state| !state.is_empty());
        assert!(rig.state("deck-a").is_empty());
    }

    #[test]
    fn a_module_has_the_settings_that_the_webview_saves() {
        const BACKGROUND: &str = "test:background@1";
        const MODULE_ID: &str = "com.alice.background";
        let dir = tempfile::tempdir().unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let store = Arc::new(Store::new(1));
        let commands = InterfaceSchema::new().command("act");
        let interface = (BACKGROUND.parse().unwrap(), commands);
        let modules = Arc::new(Modules::new(Arc::clone(&store), [interface]));
        let lifecycle =
            module_switches::tests::lifecycle_of(&store, dir.path(), Arc::clone(&modules));
        lifecycle.installed([background_package(dir.path(), MODULE_ID, BACKGROUND)]);
        let layouts = open_layouts(&dir, &runtime);
        let dialogs = Arc::new(Dialogs::new(Arc::clone(&store)));
        let switches =
            module_switches::tests::switches(&host(), &lifecycle, &dialogs, &layouts, None);
        let app = mock_builder()
            .manage(layouts)
            .manage(open_defaults(&dir))
            .manage(switches)
            .manage(lifecycle)
            .invoke_handler(crate::ipc::builder::<MockRuntime>().invoke_handler())
            .build(mock_context(tauri::test::noop_assets()))
            .expect("mock app builds");
        let window = WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .expect("mock webview builds");
        let settings = || {
            let payload = json!({"what": "settings", "text": ""});
            let answer = modules.send("window-1", "window-1", BACKGROUND, "act", &payload);
            let settings = runtime.block_on(answer).ok()?;
            serde_json::from_str::<Value>(settings.as_str().unwrap()).ok()
        };

        let mut layout = deck_layout(true);
        layout["instances"][0]["id"] = json!("window-1");
        layout["instances"][0]["moduleId"] = json!(MODULE_ID);
        layout["instances"][0]["settingsJson"] = json!(r#"{"fade":2}"#);
        invoke(&window, "layout_save", json!({"layout": layout}));
        let deadline = Instant::now() + Duration::from_secs(20);
        while settings().is_none() {
            assert!(Instant::now() < deadline, "the module doesn't run");
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(settings(), Some(json!({"fade": 2, "wait": 1})));

        let changes = json!({"moduleId": MODULE_ID, "changesJson": r#"{"fade":3,"wait":3}"#});
        invoke(&window, "window_defaults_merge", changes);
        assert_eq!(settings(), Some(json!({"fade": 2, "wait": 3})));

        let patch = json!({"settingsJson": r#"{"wait":4}"#});
        let change = json!({"instanceId": "window-1", "patch": patch});
        invoke(&window, "layout_update_instance", change);
        assert_eq!(settings(), Some(json!({"fade": 3, "wait": 4})));
    }

    fn background_package(folder: &Path, module_id: &str, interface: &str) -> InstalledPackage {
        let setting = |key| {
            format!(
                "[[settings]]\nkey = \"{key}\"\nlabel = \"{key}\"\ntype = \"number\"\n\
                 default = 1\nminimum = 0\nmaximum = 10\nstep = 1\n"
            )
        };
        let manifest = format!(
            "id = \"{module_id}\"\nname = \"Background\"\nversion = \"1.0.0\"\nauthor = \"Alice\"\n\
             hostApi = \"^1.1.0\"\nkind = \"window\"\nimplements = [\"{interface}\"]\n\
             ui = {{ defaultSize = {{ width = 400, height = 300 }} }}\n{}{}",
            setting("fade"),
            setting("wait")
        );
        let path = folder.join("background.slplugin");
        let mut zip = zip::ZipWriter::new(File::create(&path).unwrap());
        let stored = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for (name, content) in [
            ("manifest.toml", manifest.as_bytes()),
            ("logic.wasm", BACKGROUND_WASM),
            ("ui/index.js", b"the window"),
        ] {
            zip.start_file(name, stored).unwrap();
            zip.write_all(content).unwrap();
        }
        zip.finish().unwrap();
        let package = Package::read(&path).unwrap();
        InstalledPackage {
            id: package.manifest().id.clone(),
            sha256: package.sha256().to_owned(),
            path,
        }
    }

    #[test]
    fn without_a_layout_none_is_active() {
        let Fixture { window, .. } = fixture();

        assert_eq!(invoke(&window, "layout_active", json!({})), Value::Null);
    }
}
