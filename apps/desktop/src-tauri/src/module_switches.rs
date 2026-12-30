//! What runs goes by two things: the windows of the active layout, and the switches of the modules.
//!
//! Turning modules on and off, and hiding them: the lifecycle of the modules does it for the plugins.
//! The built-in modules have no package yet, so what turning one off takes is here:
//!
//! | Module | Off |
//! |---|---|
//! | Deck | the decks stop, with a ramp, and there are none |
//! | Encoders | every stream stops, and none starts |
//! | Local Output | its devices close, so this computer plays nothing, and the streams go on |
//! | Library | only its windows go, the library itself is part of the app |
//! | Microphone | its devices close, and with them goes the sign of the system that the app listens |
//!
//! Each Local Output window plays on a device of its own choice, so this computer also plays nothing
//! while the layout has no such window. A microphone goes by its window in the same way. The app can be
//! without the Microphone module, and then a window of it opens no device.

use std::sync::{Arc, Mutex as StdMutex, PoisonError};

use streamline_broadcast::audio::AudioEngine;
use streamline_broadcast::encoders::Encoders;
use streamline_broadcast::microphones::{MicrophoneSettings, MicrophoneWindow};
use streamline_broadcast::outputs::{OutputLayout, OutputSettings, OutputWindow};
use streamline_core::dialogs::{Dialog, Dialogs};
use streamline_core::layouts::{
    DECK_MODULE_ID, ENCODERS_MODULE_ID, LOCAL_OUTPUT_MODULE_ID, Layout, Layouts,
    MICROPHONE_MODULE_ID,
};
use streamline_core::onair::OnAir;
use streamline_core::quit::SHOWN_WITHIN;
use streamline_core::window_defaults::WindowDefaults;
use streamline_plugin_host::{ModuleLifecycle, ModuleWindow, SwitchError};
use tauri::{AppHandle, Manager, Runtime, WebviewWindow};
use tokio::sync::Mutex;

use crate::decks::Decks;
use crate::module_commands::popped_out_instance;

/// The choices of the question.
const TURN_OFF: &str = "turnOff";
const CANCEL: &str = "cancel";

pub struct ModuleSwitches {
    lifecycle: Arc<ModuleLifecycle>,
    decks: Option<Arc<Decks>>,
    encoders: Arc<Encoders>,
    audio_engine: Option<Arc<AudioEngine>>,
    on_air: Arc<OnAir>,
    dialogs: Arc<Dialogs>,
    layouts: Layouts,
    /// Held while the Local Outputs follow the layout, so what came last counts.
    following_outputs: StdMutex<()>,
    /// The same for the microphones.
    following_microphones: StdMutex<()>,
    /// Held for a whole change, the question too. So there is one question at a time, and the
    /// change that came last is the last one done.
    changing: Mutex<()>,
}

impl ModuleSwitches {
    /// The built-in modules go by the stored switches from here on.
    pub fn new(
        lifecycle: Arc<ModuleLifecycle>,
        decks: Option<Arc<Decks>>,
        encoders: Arc<Encoders>,
        audio_engine: Option<Arc<AudioEngine>>,
        on_air: Arc<OnAir>,
        dialogs: Arc<Dialogs>,
        layouts: Layouts,
    ) -> Self {
        let switches = ModuleSwitches {
            lifecycle,
            decks,
            encoders,
            audio_engine,
            on_air,
            dialogs,
            layouts,
            following_outputs: StdMutex::new(()),
            following_microphones: StdMutex::new(()),
            changing: Mutex::new(()),
        };
        for module_id in [
            DECK_MODULE_ID,
            ENCODERS_MODULE_ID,
            LOCAL_OUTPUT_MODULE_ID,
            MICROPHONE_MODULE_ID,
        ] {
            switches.switch_built_in(module_id, switches.lifecycle.is_enabled(module_id));
        }
        switches
    }

    /// Turns a module on or off. A Deck that plays, Encoders that are on air and a Local Output
    /// with a window and an open device ask first. False when the user kept the module on, or when
    /// nothing showed the question.
    pub async fn set_enabled(
        self: &Arc<Self>,
        module_id: String,
        enabled: bool,
    ) -> Result<bool, SwitchError> {
        let _changing = self.changing.lock().await;
        if !enabled && !self.may_turn_off(&module_id).await {
            return Ok(false);
        }
        let switches = Arc::clone(self);
        blocking(move || {
            switches.lifecycle.set_enabled(&module_id, enabled)?;
            switches.switch_built_in(&module_id, enabled);
            Ok(true)
        })
        .await
    }

    pub async fn set_hidden(
        self: &Arc<Self>,
        module_id: String,
        hidden: bool,
    ) -> Result<(), SwitchError> {
        let _changing = self.changing.lock().await;
        let lifecycle = Arc::clone(&self.lifecycle);
        blocking(move || lifecycle.set_hidden(&module_id, hidden)).await
    }

    async fn may_turn_off(&self, module_id: &str) -> bool {
        let deck_plays = || self.decks.as_ref().is_some_and(|decks| decks.is_playing());
        let would_go_silent = || {
            let audio_engine = self.audio_engine.as_ref();
            audio_engine.is_some_and(|audio_engine| audio_engine.outputs().may_play())
        };
        let (title_key, message_key) = match module_id {
            DECK_MODULE_ID if deck_plays() => ("module_off_deck_title", "module_off_deck_message"),
            ENCODERS_MODULE_ID if self.on_air.is_on_air() => {
                ("module_off_encoders_title", "module_off_encoders_message")
            }
            LOCAL_OUTPUT_MODULE_ID if would_go_silent() => (
                "module_off_local_output_title",
                "module_off_local_output_message",
            ),
            _ => return true,
        };
        let question = Dialog::new(title_key, message_key, CANCEL);
        let question = if module_id == LOCAL_OUTPUT_MODULE_ID {
            question.danger_button(TURN_OFF, "module_off_confirm")
        } else {
            question.button(TURN_OFF, "module_off_confirm")
        };
        let question = question.button(CANCEL, "module_off_cancel").warning();
        self.dialogs.ask(question, SHOWN_WITHIN).await.as_deref() == Some(TURN_OFF)
    }

    /// Blocks for as long as the decks take to go silent, or the encoders to send what they have.
    fn switch_built_in(&self, module_id: &str, enabled: bool) {
        match module_id {
            DECK_MODULE_ID => {
                if let Some(decks) = &self.decks {
                    decks.set_enabled(enabled);
                }
            }
            ENCODERS_MODULE_ID => self.encoders.set_enabled(enabled),
            LOCAL_OUTPUT_MODULE_ID => self.follow_outputs(),
            MICROPHONE_MODULE_ID => {
                self.follow_microphones();
                self.follow_decks();
            }
            _ => {}
        }
    }

    /// Has everything that has windows in the active layout go by the ones there are now. It blocks
    /// like [`Decks::follow`].
    pub fn follow_layout<R: Runtime>(&self, app: &AppHandle<R>) {
        follow_layout(&self.lifecycle, &self.layouts);
        close_pop_outs(app, &self.lifecycle);
        self.follow_microphones();
        self.follow_decks();
        self.follow_outputs();
    }

    /// Has the engine play what the active layout has, the microphones too.
    fn follow_decks(&self) {
        if let Some(decks) = &self.decks {
            decks.follow();
        }
    }

    /// Records from the devices of the Microphone windows of the active layout while the module is on.
    /// They open after this. What the user chose in a window counts at once, and a new microphone plays
    /// from the next time that the decks follow the layout.
    pub fn follow_microphones(&self) {
        let Some(audio_engine) = &self.audio_engine else {
            return;
        };
        let following = self.following_microphones.lock();
        let _following = following.unwrap_or_else(PoisonError::into_inner);
        let is_on = self.lifecycle.is_on(MICROPHONE_MODULE_ID);
        let layout = self.layouts.active().filter(|_| is_on);
        audio_engine
            .microphones()
            .follow(layout.as_ref().map(microphone_windows).unwrap_or_default());
    }

    /// Plays in the Local Output windows of the active layout while the module is on. The devices open
    /// after this.
    fn follow_outputs(&self) {
        let Some(audio_engine) = &self.audio_engine else {
            return;
        };
        let following = self.following_outputs.lock();
        let _following = following.unwrap_or_else(PoisonError::into_inner);
        let is_on = self.lifecycle.is_enabled(LOCAL_OUTPUT_MODULE_ID);
        let layout = self.layouts.active();
        audio_engine
            .outputs()
            .follow(layout.as_ref().map(output_layout), is_on);
    }
}

/// The Local Output windows of a layout, in its order.
pub fn output_layout(layout: &Layout) -> OutputLayout {
    let instances = layout.instances.iter();
    let windows = instances
        .filter(|instance| instance.module_id == LOCAL_OUTPUT_MODULE_ID)
        .map(|instance| OutputWindow {
            id: instance.id.clone(),
            settings: OutputSettings::from_json(&instance.settings_json),
        });
    OutputLayout {
        id: layout.id.clone(),
        windows: windows.collect(),
    }
}

/// The Microphone windows of a layout, in its order.
fn microphone_windows(layout: &Layout) -> Vec<MicrophoneWindow> {
    let instances = layout.instances.iter();
    instances
        .filter(|instance| instance.module_id == MICROPHONE_MODULE_ID)
        .map(|instance| MicrophoneWindow {
            id: instance.id.clone(),
            settings: MicrophoneSettings::from_json(&instance.settings_json),
        })
        .collect()
}

/// Has the modules go by the windows of the active layout.
pub fn follow_layout(lifecycle: &Arc<ModuleLifecycle>, layouts: &Layouts) {
    lifecycle.follow(|| {
        let instances = layouts.active().map(|layout| layout.instances);
        let windows = instances.unwrap_or_default().into_iter();
        windows
            .map(|instance| ModuleWindow {
                id: instance.id,
                module_id: instance.module_id,
                settings_json: instance.settings_json,
            })
            .collect()
    });
}

/// Has the modules go by what the user chose for all windows of each. Waits for the database.
pub fn follow_defaults(lifecycle: &Arc<ModuleLifecycle>, defaults: &WindowDefaults) {
    lifecycle.follow_defaults(|| {
        defaults
            .all()
            .inspect_err(|err| tracing::warn!(%err, "can't read the settings of the modules"))
            .ok()
    });
}

/// Closes the windows of modules that popped out and are away now: turned off, hidden, or no longer
/// in the layout. The page isn't asked, so a module can't keep its window open.
pub fn close_pop_outs<R: Runtime>(app: &AppHandle<R>, lifecycle: &ModuleLifecycle) {
    for window in pop_outs_to_close(app, lifecycle) {
        if let Err(err) = window.destroy() {
            let label = window.label();
            tracing::warn!(label, %err, "the window of a module can't be closed");
        }
    }
}

fn pop_outs_to_close<R: Runtime>(
    app: &AppHandle<R>,
    lifecycle: &ModuleLifecycle,
) -> Vec<WebviewWindow<R>> {
    let mut windows: Vec<_> = app.webview_windows().into_values().collect();
    windows.retain(|window| {
        popped_out_instance(window.label()).is_some_and(|id| !lifecycle.is_shown(id))
    });
    windows
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .expect("switching a module does not panic")
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::BTreeMap;
    use std::path::Path;
    use std::thread;
    use std::time::{Duration, Instant};

    use serde_json::{Value, json};
    use streamline_audio::backend::Backend;
    use streamline_audio::device_watch::DeviceWatch;
    use streamline_broadcast::local_output;
    #[cfg(debug_assertions)]
    use streamline_broadcast::microphones;
    #[cfg(debug_assertions)]
    use streamline_broadcast::test_devices::{CARD, TestDevices};
    use streamline_broadcast::test_host::{self, Host, config, host};
    use streamline_core::dialogs;
    use streamline_core::layouts::LIBRARY_MODULE_ID;
    #[cfg(debug_assertions)]
    use streamline_core::layouts::WindowPlace;
    use streamline_core::routing;
    #[cfg(debug_assertions)]
    use streamline_core::routing::{Endpoint, IN, NodeId};
    use streamline_core::settings::{AudioHost, Settings};
    use streamline_core::store::Store;
    use streamline_core::toasts::Toasts;
    use streamline_db::Writer;
    use streamline_plugin_host::{
        Bundled, CompileCache, LifecycleParts, MODULE_INTERFACE, ModuleUis, Modules, UnpackCache,
        test_hooks,
    };
    use tauri::ipc::{CallbackFn, InvokeBody};
    use tauri::test::{INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder, mock_context};
    use tauri::webview::InvokeRequest;
    use tauri::{App, WebviewWindowBuilder};

    use super::*;
    use crate::audio_buffer::AudioBuffer;
    use crate::deck;
    #[cfg(debug_assertions)]
    use crate::deck::tests::fixture;
    use crate::decks::tests::Rig;
    use crate::page_watch::OpeningWindows;
    use crate::ui_messages::{self, MESSAGE_FILES};

    const WAIT: Duration = Duration::from_secs(10);

    /// The lifecycle of an app with the built-in modules and no plugins, with its data in `folder`.
    pub(crate) fn lifecycle(store: &Arc<Store>, folder: &Path) -> Arc<ModuleLifecycle> {
        lifecycle_of(store, folder, Arc::new(Modules::new(Arc::clone(store), [])))
    }

    pub(crate) fn lifecycle_of(
        store: &Arc<Store>,
        folder: &Path,
        modules: Arc<Modules>,
    ) -> Arc<ModuleLifecycle> {
        lifecycle_with(store, folder, modules, crate::plugin_discovery::bundled())
    }

    fn lifecycle_with(
        store: &Arc<Store>,
        folder: &Path,
        modules: Arc<Modules>,
        built_ins: Bundled,
    ) -> Arc<ModuleLifecycle> {
        let database = folder.join("modules.db");
        let parts = LifecycleParts {
            store: Arc::clone(store),
            modules,
            uis: Arc::new(ModuleUis::default()),
            built_ins,
            unpack_cache: Arc::new(UnpackCache::new(folder.join("unpacked"))),
            compile_program: test_hooks::compile_program(),
            compile_cache: Arc::new(CompileCache::new(folder.join("compiled"))),
            tasks: tauri::async_runtime::handle().inner().clone(),
            db_writer: Arc::new(Writer::spawn(streamline_db::open(&database).unwrap())),
            language: "en".to_owned(),
            host_functions: Arc::new(|_| Ok(())),
        };
        let modules =
            ModuleLifecycle::new(parts, &streamline_db::open(&database).unwrap()).unwrap();
        modules.installed([]);
        modules
    }

    pub(crate) fn switches(
        host: &Host,
        modules: &Arc<ModuleLifecycle>,
        dialogs: &Arc<Dialogs>,
        layouts: &Layouts,
        decks: Option<Arc<Decks>>,
    ) -> Arc<ModuleSwitches> {
        Arc::new(ModuleSwitches::new(
            Arc::clone(modules),
            decks,
            Arc::clone(&host.encoders),
            host.audio_engine.as_deref().cloned(),
            Arc::clone(&host.on_air),
            Arc::clone(dialogs),
            layouts.clone(),
        ))
    }

    struct Fixture {
        folder: tempfile::TempDir,
        host: Host,
        decks: Rig,
        dialogs: Arc<Dialogs>,
        app: App<MockRuntime>,
        window: WebviewWindow<MockRuntime>,
    }

    impl Fixture {
        fn new() -> Self {
            Self::in_folder(tempfile::tempdir().unwrap())
        }

        fn in_folder(folder: tempfile::TempDir) -> Self {
            Self::of(folder, host())
        }

        /// The Local Outputs play on these devices, and the microphones record from them.
        #[cfg(debug_assertions)]
        fn on(devices: &TestDevices) -> Self {
            Self::of(tempfile::tempdir().unwrap(), host_on(devices))
        }

        /// The app has the Microphone module.
        #[cfg(debug_assertions)]
        fn with_microphones(devices: &TestDevices) -> Self {
            let built_ins = r#"modules = ["streamline.deck", "streamline.microphone"]"#;
            let folder = tempfile::tempdir().unwrap();
            Self::with(folder, host_on(devices), Bundled::parse(built_ins).unwrap())
        }

        fn of(folder: tempfile::TempDir, host: Host) -> Self {
            Self::with(folder, host, crate::plugin_discovery::bundled())
        }

        fn with(folder: tempfile::TempDir, host: Host, built_ins: Bundled) -> Self {
            let decks = Rig::new();
            let modules = Arc::new(Modules::new(Arc::clone(&host.store), []));
            let modules = lifecycle_with(&host.store, folder.path(), modules, built_ins);
            decks.save(&[("deck-a", "A")]).unwrap();
            follow_layout(&modules, &decks.layouts);
            let dialogs = Arc::new(Dialogs::new(Arc::clone(&host.store)));
            let switches = switches(
                &host,
                &modules,
                &dialogs,
                &decks.layouts,
                Some(Arc::clone(&decks.decks)),
            );
            let settings = Settings::open(
                Arc::clone(&host.store),
                Arc::clone(&host.db_writer),
                streamline_db::open(&host.db_path).unwrap(),
            );
            let settings = Arc::new(settings.unwrap());
            let audio_buffer = AudioBuffer::new(
                Arc::clone(&settings),
                host.audio_engine.as_deref().cloned(),
                Arc::clone(&host.on_air),
                Arc::clone(&dialogs),
            );
            let device_watch =
                DeviceWatch::start(Backend::Null, AudioHost::Auto, Arc::clone(&host.store));
            let app = mock_builder()
                .manage(audio_buffer)
                .manage(modules)
                .manage(switches)
                .manage(host.audio_engine.as_deref().cloned())
                .manage(settings)
                .manage(Arc::new(device_watch))
                .manage(Arc::new(Toasts::new(Arc::clone(&host.store))))
                .manage(decks.layouts.clone())
                .manage(OpeningWindows::default())
                .invoke_handler(crate::ipc::builder::<MockRuntime>().invoke_handler())
                .build(mock_context(tauri::test::noop_assets()))
                .expect("mock app builds");
            let window = open(&app, "main");
            Fixture {
                folder,
                host,
                decks,
                dialogs,
                app,
                window,
            }
        }

        fn set_enabled(&self, module_id: &str, enabled: bool) -> Value {
            let args = json!({"moduleId": module_id, "enabled": enabled});
            invoke(&self.window, "module_set_enabled", args)
        }

        /// Turns the module off, and answers the question that comes with one of its choices.
        fn turn_off_and_answer(&self, module_id: &str, choice: &str) -> Value {
            let (store, dialogs) = (&self.host.store, &self.dialogs);
            thread::scope(|scope| {
                let answer = scope.spawn(move || {
                    let question = wait_for_question(store);
                    assert_eq!(question["isWarning"], true);
                    assert_eq!(question["cancelChoice"], CANCEL);
                    let buttons = question["buttons"].as_array().unwrap().iter();
                    let red = buttons.filter(|button| button["isDanger"] == true);
                    assert_eq!(
                        red.count(),
                        usize::from(module_id == LOCAL_OUTPUT_MODULE_ID)
                    );
                    let dialog_id = question["id"].as_u64().unwrap() as u32;
                    assert!(dialogs.shown(dialog_id));
                    assert!(dialogs.answer(dialog_id, choice.to_owned()));
                });
                let reply = self.set_enabled(module_id, false);
                answer.join().unwrap();
                reply
            })
        }

        /// Whether the output of this Local Output window is there.
        fn has_output(&self, window_id: &str) -> bool {
            let store = &self.host.store;
            !test_host::snapshot_entry(store, window_id, local_output::INTERFACE).is_null()
        }

        /// What the store has of the microphone of this window.
        #[cfg(debug_assertions)]
        fn microphone(&self, window_id: &str) -> Value {
            test_host::snapshot_entry(&self.host.store, window_id, microphones::INTERFACE)
        }

        #[cfg(debug_assertions)]
        fn wait_for_microphones(&self, count: usize) {
            let microphones = self.host.audio_engine.as_ref().unwrap().microphones();
            let deadline = Instant::now() + WAIT;
            while microphones.devices().len() != count {
                assert!(Instant::now() < deadline, "never {count} microphones");
                thread::sleep(Duration::from_millis(5));
            }
        }

        fn add_window(&self, module_id: &str) -> String {
            let place = json!({"x": 0.0, "y": 0.0, "width": 480.0, "height": 168.0});
            let args = json!({"moduleId": module_id, "place": place});
            let added = invoke(&self.window, "layout_add_instance", args);
            added["id"].as_str().expect("the new window").to_owned()
        }

        fn remove_window(&self, window_id: &str) {
            let args = json!({"instanceId": window_id});
            assert_eq!(
                invoke(&self.window, "layout_remove_instance", args),
                Value::Null
            );
        }

        fn deck_state(&self) -> Value {
            test_host::snapshot_entry(&self.host.store, "deck-a", MODULE_INTERFACE)
        }

        fn has_deck(&self) -> bool {
            self.decks.decks.deck("deck-a").is_ok()
        }
    }

    #[cfg(debug_assertions)]
    fn host_on(devices: &TestDevices) -> Host {
        let mut host = host();
        let toasts = Arc::new(Toasts::new(Arc::clone(&host.store)));
        host.audio_engine = Some(devices.engine(&host.store, &toasts));
        host
    }

    fn wait_for_question(store: &Store) -> Value {
        let deadline = Instant::now() + WAIT;
        loop {
            let open = test_host::snapshot_entry(store, dialogs::INSTANCE, dialogs::INTERFACE);
            if let Some(question) = open["open"].as_array().and_then(|open| open.first()) {
                return question.clone();
            }
            assert!(Instant::now() < deadline, "nothing asks");
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn open(app: &App<MockRuntime>, label: &str) -> WebviewWindow<MockRuntime> {
        WebviewWindowBuilder::new(app, label, Default::default())
            .build()
            .expect("mock webview builds")
    }

    /// The reply as the webview gets it, success or error.
    fn invoke(window: &WebviewWindow<MockRuntime>, command: &str, args: Value) -> Value {
        let reply = get_ipc_response(
            window,
            InvokeRequest {
                cmd: command.into(),
                callback: CallbackFn(0),
                error: CallbackFn(1),
                url: crate::ipc::WEBVIEW_ORIGIN.parse().expect("valid url"),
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

    #[test]
    fn turning_off_a_deck_that_plays_asks_first_and_then_stops_it() {
        let fixture = Fixture::new();
        fixture.decks.play_long_song("deck-a", "on");

        let kept = fixture.turn_off_and_answer(DECK_MODULE_ID, CANCEL);

        assert_eq!(kept, json!(false));
        assert!(fixture.decks.decks.is_playing());
        assert_eq!(fixture.deck_state()["available"], true);

        let turned_off = fixture.turn_off_and_answer(DECK_MODULE_ID, TURN_OFF);

        assert_eq!(turned_off, json!(true));
        assert!(!fixture.has_deck());
        assert_eq!(fixture.deck_state()["available"], false);
        assert_eq!(fixture.deck_state()["status"], "off");
    }

    #[test]
    fn the_questions_exist_in_every_language() {
        let keys = [
            "module_off_deck_title",
            "module_off_deck_message",
            "module_off_encoders_title",
            "module_off_encoders_message",
            "module_off_local_output_title",
            "module_off_local_output_message",
            "module_off_confirm",
            "module_off_cancel",
        ];
        for (locale, _) in MESSAGE_FILES {
            for key in keys {
                assert!(!ui_messages::text(locale, key).is_empty());
            }
        }
    }

    #[test]
    fn a_quiet_deck_turns_off_and_on_without_a_question_and_stays_off_after_a_restart() {
        let fixture = Fixture::new();
        assert!(fixture.has_deck());

        assert_eq!(fixture.set_enabled(DECK_MODULE_ID, false), json!(true));
        assert!(!fixture.has_deck());

        let Fixture { folder, .. } = fixture;
        let restarted = Fixture::in_folder(folder);
        assert!(!restarted.has_deck());
        assert_eq!(restarted.deck_state()["status"], "off");
        assert_eq!(restarted.set_enabled(DECK_MODULE_ID, true), json!(true));
        assert!(restarted.has_deck());
        assert_eq!(restarted.deck_state()["status"], "running");
    }

    #[test]
    fn turning_off_the_encoders_asks_while_they_are_on_air_and_then_none_runs() {
        let fixture = Fixture::new();
        let host = &fixture.host;
        host.store_password(host.port, "hackme");
        host.start_and_wait(config(host.port, "/live"), None)
            .unwrap();
        host.next_head();
        let deadline = Instant::now() + WAIT;
        while !host.on_air.is_on_air() {
            assert!(Instant::now() < deadline, "it isn't on air");
            thread::sleep(Duration::from_millis(5));
        }

        let kept = fixture.turn_off_and_answer(ENCODERS_MODULE_ID, CANCEL);
        assert_eq!(kept, json!(false));
        assert!(host.on_air.is_on_air());

        let turned_off = fixture.turn_off_and_answer(ENCODERS_MODULE_ID, TURN_OFF);

        assert_eq!(turned_off, json!(true));
        assert!(!host.on_air.is_on_air());
        let start = || host.start_and_wait(config(host.port, "/live"), None);
        assert_eq!(start(), Ok(json!(false)));
        assert_eq!(fixture.set_enabled(ENCODERS_MODULE_ID, true), json!(true));
        assert_eq!(start(), Ok(json!(true)));
    }

    #[test]
    #[cfg(debug_assertions)]
    fn turning_off_the_local_output_asks_only_while_this_computer_would_go_silent() {
        let fixture = Fixture::new();
        let off = || fixture.set_enabled(LOCAL_OUTPUT_MODULE_ID, false);
        let is_on = || {
            let lifecycle = fixture.app.state::<Arc<ModuleLifecycle>>();
            lifecycle.is_enabled(LOCAL_OUTPUT_MODULE_ID)
        };
        let window = fixture.add_window(LOCAL_OUTPUT_MODULE_ID);
        assert_eq!(off(), json!(true), "no device is open");
        fixture.set_enabled(LOCAL_OUTPUT_MODULE_ID, true);
        let audio_engine = fixture.host.audio_engine.as_ref().unwrap();
        let plays = || audio_engine.outputs().open_fake_device("speakers").unwrap();
        plays();
        fixture.remove_window(&window);
        assert_eq!(off(), json!(true), "it is silent without a window");
        fixture.set_enabled(LOCAL_OUTPUT_MODULE_ID, true);
        fixture.add_window(LOCAL_OUTPUT_MODULE_ID);
        plays();

        let kept = fixture.turn_off_and_answer(LOCAL_OUTPUT_MODULE_ID, CANCEL);
        assert_eq!(kept, json!(false));
        assert!(is_on());

        let turned_off = fixture.turn_off_and_answer(LOCAL_OUTPUT_MODULE_ID, TURN_OFF);

        assert_eq!(turned_off, json!(true));
        assert!(!is_on());
        assert_eq!(off(), json!(true), "it is off already");
    }

    #[test]
    fn an_output_comes_and_goes_with_its_window_and_with_the_module() {
        let fixture = Fixture::new();
        let first = fixture.add_window(LOCAL_OUTPUT_MODULE_ID);
        let second = fixture.add_window(LOCAL_OUTPUT_MODULE_ID);
        let are_there = || [&first, &second].map(|window| fixture.has_output(window));
        assert_eq!(are_there(), [true, true]);

        fixture.remove_window(&first);
        assert_eq!(are_there(), [false, true]);
        fixture.set_enabled(LOCAL_OUTPUT_MODULE_ID, false);
        assert_eq!(are_there(), [false, false]);
        fixture.set_enabled(LOCAL_OUTPUT_MODULE_ID, true);
        assert_eq!(are_there(), [false, true]);
    }

    #[test]
    #[cfg(debug_assertions)]
    fn a_song_sounds_on_the_device_of_a_local_output_unless_nothing_goes_to_it() {
        let devices = TestDevices::new(&["speakers"]);
        let (rig, host) = (Rig::on(&devices), host());
        rig.save(&[("deck-a", "A")]).unwrap();
        let place = WindowPlace {
            x: 0.0,
            y: 0.0,
            width: 480.0,
            height: 168.0,
        };
        let window = rig
            .layouts
            .add_instance(LOCAL_OUTPUT_MODULE_ID, place, "Main");
        let connected = rig.layouts.active().unwrap();
        let mut unplugged = connected.clone();
        let input = Endpoint::new(NodeId::Module(window.id), IN);
        unplugged.routing.edges.retain(|edge| edge.to != input);
        unplugged.routing.manual_ports.push(input);
        rig.layouts.save(unplugged).unwrap();
        let folder = tempfile::tempdir().unwrap();
        let modules = lifecycle(&host.store, folder.path());
        follow_layout(&modules, &rig.layouts);
        let switches = ModuleSwitches::new(
            modules,
            Some(Arc::clone(&rig.decks)),
            Arc::clone(&host.encoders),
            Some(Arc::clone(&rig.engine)),
            Arc::clone(&host.on_air),
            Arc::new(Dialogs::new(Arc::clone(&host.store))),
            rig.layouts.clone(),
        );
        let deadline = Instant::now() + WAIT;
        while rig.engine.outputs().windows_and_devices().1.is_empty() {
            assert!(Instant::now() < deadline, "the device doesn't open");
            thread::sleep(Duration::from_millis(1));
        }

        rig.drop_file("deck-a", &fixture("wav.wav"), true).unwrap();
        rig.wait_for("deck-a", "the song", |state| {
            state["position"].as_f64() > Some(0.2)
        });
        assert_eq!(devices.loudest("speakers"), 0.0);

        rig.layouts.save(connected).unwrap();
        rig.decks.follow();
        switches.follow_outputs();
        while devices.loudest("speakers") == 0.0 {
            assert!(Instant::now() < deadline, "the song isn't on the device");
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// As a sound server that crashed halfway. The user has to be able to go on, and to leave it.
    #[test]
    #[cfg(debug_assertions)]
    fn a_host_that_never_answers_holds_up_no_window_no_volume_and_no_other_host() {
        let devices = TestDevices::new(&["speakers", CARD]);
        let app = Fixture::on(&devices);
        let [playing, waiting, output] = [(); 3].map(|()| app.add_window(LOCAL_OUTPUT_MODULE_ID));
        app.remove_window(&playing);
        devices.hang(AudioHost::PipeWire, true);
        let audio_engine = Arc::clone(app.host.audio_engine.as_deref().unwrap());
        let speakers = devices.id("speakers");
        let hanging_pick =
            thread::spawn(move || audio_engine.outputs().pick(&waiting, &speakers, || ()));
        let audio_engine = app.host.audio_engine.as_deref().unwrap();
        let deadline = Instant::now() + WAIT;
        while !audio_engine.outputs().may_play() {
            assert!(Instant::now() < deadline, "nothing opens");
            thread::sleep(Duration::from_millis(1));
        }
        let at_once = |command: &str, args: Value| {
            let started = Instant::now();
            let reply = invoke(&app.window, command, args);
            assert!(started.elapsed() < Duration::from_secs(1), "{command}");
            reply
        };

        let place = json!({"x": 0.0, "y": 0.0, "width": 480.0, "height": 168.0});
        let deck = at_once(
            "layout_add_instance",
            json!({"moduleId": DECK_MODULE_ID, "place": place}),
        );
        assert!(app.decks.decks.deck(deck["id"].as_str().unwrap()).is_ok());
        for (command, args) in [
            (
                "output_select",
                json!({"windowId": output, "deviceId": devices.id(CARD)}),
            ),
            (
                "settings_set",
                json!({"key": "audio.host", "value": "alsa"}),
            ),
            (
                "output_set_volume",
                json!({"windowId": output, "volume": 0.5}),
            ),
        ] {
            assert_eq!(at_once(command, args), Value::Null, "{command}");
        }

        assert_eq!(hanging_pick.join().unwrap(), Ok(()));
        let (_, open) = audio_engine.outputs().windows_and_devices();
        assert_eq!(open, [devices.id(CARD)]);
        devices.hang(AudioHost::PipeWire, false);
    }

    #[test]
    #[cfg(debug_assertions)]
    fn a_microphone_records_while_its_window_is_there_and_the_module_is_on() {
        let devices = TestDevices::with_microphones(&["speakers"], &["desk"]);
        let fixture = Fixture::with_microphones(&devices);

        let window_id = fixture.add_window(MICROPHONE_MODULE_ID);
        fixture.wait_for_microphones(1);
        assert_eq!(fixture.microphone(&window_id)["isTalking"], false);

        // What the user picks counts at once.
        let settings = json!({"bufferFrames": 64, "deviceId": devices.id("desk")}).to_string();
        let args = json!({"instanceId": window_id, "patch": {"settingsJson": settings}});
        assert_eq!(
            invoke(&fixture.window, "layout_update_instance", args),
            Value::Null
        );
        assert_eq!(fixture.microphone(&window_id)["status"], "opening");
        fixture.wait_for_microphones(1);
        assert_eq!(fixture.microphone(&window_id)["bufferFrames"], 64);

        assert_eq!(
            fixture.set_enabled(MICROPHONE_MODULE_ID, false),
            json!(true)
        );
        fixture.wait_for_microphones(0);
        assert_eq!(fixture.microphone(&window_id), Value::Null);
        assert_eq!(fixture.set_enabled(MICROPHONE_MODULE_ID, true), json!(true));
        fixture.wait_for_microphones(1);

        fixture.remove_window(&window_id);
        fixture.wait_for_microphones(0);
    }

    /// A layout can come from an app that has the module.
    #[test]
    #[cfg(debug_assertions)]
    fn a_microphone_window_opens_no_device_in_an_app_without_the_module() {
        let devices = TestDevices::with_microphones(&["speakers"], &["desk"]);
        let fixture = Fixture::on(&devices);

        let window_id = fixture.add_window(MICROPHONE_MODULE_ID);

        assert_eq!(fixture.microphone(&window_id), Value::Null);
        fixture.wait_for_microphones(0);
    }

    #[test]
    fn a_deck_comes_and_goes_with_its_window_and_the_others_play_on() {
        let fixture = Fixture::new();
        fixture.decks.play_long_song("deck-a", "on");

        let added = fixture.add_window(DECK_MODULE_ID);
        assert!(fixture.decks.decks.deck(&added).is_ok());
        fixture.remove_window(&added);

        assert!(fixture.decks.decks.deck(&added).is_err());
        assert!(fixture.decks.decks.is_playing());

        fixture.remove_window("deck-a");
        assert!(!fixture.has_deck());
        assert_eq!(fixture.deck_state(), Value::Null);
    }

    #[test]
    fn the_routing_in_the_store_follows_the_windows_and_a_module_that_is_off_keeps_its_connections()
    {
        let fixture = Fixture::new();
        let connections = || -> Vec<String> {
            let store = &fixture.decks.store;
            let routing = test_host::snapshot_entry(store, routing::INSTANCE, routing::INTERFACE);
            let edges = routing["edges"].as_array().unwrap().iter();
            let node = |end: &Value| end["node"].as_str().unwrap().to_owned();
            edges
                .map(|edge| format!("{} → {}", node(&edge["from"]), node(&edge["to"])))
                .collect()
        };
        let of_deck =
            |window_id: &str| ["master", "monitor"].map(|bus| format!("{window_id} → host:{bus}"));
        assert_eq!(connections(), of_deck("deck-a"));

        let added = fixture.add_window(DECK_MODULE_ID);
        let of_both = [of_deck("deck-a"), of_deck(&added)].concat();
        assert_eq!(connections(), of_both);
        fixture.set_enabled(DECK_MODULE_ID, false);
        assert_eq!(connections(), of_both);

        fixture.remove_window("deck-a");
        assert_eq!(connections(), of_deck(&added));
    }

    #[test]
    fn a_deck_takes_its_new_place_for_the_library_as_soon_as_its_window_is_renamed() {
        let fixture = Fixture::new();
        let deck_b = fixture.add_window(DECK_MODULE_ID);
        let song = fixture
            .decks
            .add_song(&deck::tests::fixture("wav.wav"), "Song");
        let args = json!({"instanceId": "deck-a", "title": " Studio "});

        let title = invoke(&fixture.window, "layout_rename_instance", args);
        fixture.decks.load_from_library(&song).unwrap();

        assert_eq!(title, "Studio");
        fixture.decks.wait_until_loaded(&deck_b, "Song");
        assert_eq!(fixture.deck_state()["currentSong"], Value::Null);
    }

    #[test]
    fn hiding_a_module_asks_nothing_and_it_plays_on() {
        let fixture = Fixture::new();
        fixture.decks.play_long_song("deck-a", "on");

        let args = json!({"moduleId": DECK_MODULE_ID, "hidden": true});
        let hidden = invoke(&fixture.window, "module_set_hidden", args);

        assert_eq!(hidden, Value::Null);
        assert!(fixture.decks.decks.is_playing());
        assert_eq!(fixture.deck_state()["available"], true);
    }

    #[test]
    fn a_module_that_the_app_doesnt_have_cant_be_switched() {
        let fixture = Fixture::new();
        let unknown = json!({"kind": "unknownModule"});

        assert_eq!(fixture.set_enabled("com.alice.gone", false), unknown);
        assert_eq!(fixture.set_enabled("", true), unknown);
        assert_eq!(fixture.set_enabled(LIBRARY_MODULE_ID, false), json!(true));
    }

    #[test]
    fn the_windows_of_modules_that_popped_out_close_when_the_module_goes_away() {
        let fixture = Fixture::new();
        for label in ["module-deck-a", "module-not-in-the-layout"] {
            open(&fixture.app, label);
        }
        let to_close = || {
            let lifecycle = fixture.app.state::<Arc<ModuleLifecycle>>();
            let mut labels: Vec<_> = pop_outs_to_close(fixture.app.handle(), &lifecycle)
                .iter()
                .map(|window| window.label().to_owned())
                .collect();
            labels.sort();
            labels
        };
        let hide = |hidden| {
            let args = json!({"moduleId": DECK_MODULE_ID, "hidden": hidden});
            invoke(&fixture.window, "module_set_hidden", args)
        };
        assert_eq!(to_close(), ["module-not-in-the-layout"]);

        hide(true);
        assert_eq!(to_close(), ["module-deck-a", "module-not-in-the-layout"]);
        hide(false);
        assert_eq!(to_close(), ["module-not-in-the-layout"]);
        fixture.set_enabled(DECK_MODULE_ID, false);
        assert_eq!(to_close(), ["module-deck-a", "module-not-in-the-layout"]);
    }

    #[test]
    fn a_page_only_tells_which_of_its_own_windows_opens() {
        let fixture = Fixture::new();
        let pop_out = open(&fixture.app, "module-deck-a");
        let opens = |window, id| invoke(window, "module_opening", json!({"windowId": id}));
        let turns = || BTreeMap::from_iter(fixture.app.state::<OpeningWindows>().take());
        let are = |main: &[&str], pop_out: &[&str]| {
            [("main", main), ("module-deck-a", pop_out)]
                .map(|(label, ids)| {
                    (
                        label.to_owned(),
                        ids.iter().map(|id| id.to_string()).collect(),
                    )
                })
                .into()
        };

        assert_eq!(opens(&fixture.window, Some("jingles-1")), Value::Null);
        assert_eq!(opens(&fixture.window, Some("jingles-2")), Value::Null);
        assert_eq!(opens(&pop_out, Some("deck-a")), Value::Null);
        assert_eq!(turns(), are(&["jingles-1", "jingles-2"], &["deck-a"]));
        assert_eq!(turns(), are(&["jingles-2"], &["deck-a"]), "they go on");

        opens(&pop_out, None);
        assert_eq!(turns(), are(&["jingles-2"], &["deck-a"]), "it just ended");
        assert_eq!(turns(), are(&["jingles-2"], &[]));
    }

    #[test]
    fn a_pop_out_loads_only_its_own_module_again() {
        let fixture = Fixture::new();
        let pop_out = open(&fixture.app, "module-deck-a");
        let load_again = |window, id| invoke(window, "module_load_again", json!({"windowId": id}));

        assert_eq!(load_again(&pop_out, "deck-a"), Value::Null);
        assert_eq!(load_again(&pop_out, "deck-b"), json!({"kind": "denied"}));
        assert_eq!(load_again(&fixture.window, "deck-b"), Value::Null);
    }
}
