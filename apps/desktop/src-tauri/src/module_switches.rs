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
//! A module that is hidden runs on, but a microphone that is on air goes off: nothing would show that it
//! is, and there is no button to let go of.
//!
//! Each Local Output window plays on a device of its own choice, so this computer also plays nothing
//! while the layout has no such window. A microphone goes by its window in the same way. The app can be
//! without the Microphone module, and then a window of it opens no device.
//!
//! When another layout takes over, the decks that it has too go along with their songs (see `decks`). All
//! else that ran in the windows of the old one stops. While the app is on air or records, the user is
//! asked first when a song would stop, or a microphone that is on air.

use std::sync::{Arc, Mutex as StdMutex, PoisonError};

use streamline_broadcast::audio::AudioEngine;
use streamline_broadcast::encoders::Encoders;
use streamline_broadcast::local_output::DeviceOfWindow;
use streamline_broadcast::microphones::{MicrophoneSettings, MicrophoneWindow};
use streamline_broadcast::outputs::{OutputLayout, OutputSettings, OutputWindow};
use streamline_core::dialogs::{Dialog, Dialogs};
use streamline_core::layouts::{
    DECK_MODULE_ID, ENCODERS_MODULE_ID, LOCAL_OUTPUT_MODULE_ID, Layout, LayoutError, Layouts,
    MICROPHONE_MODULE_ID, ModuleInstance,
};
use streamline_core::onair::OnAir;
use streamline_core::quit::SHOWN_WITHIN;
use streamline_core::window_defaults::WindowDefaults;
use streamline_plugin_host::{ModuleLifecycle, ModuleWindow, SwitchError};
use tauri::{AppHandle, Manager, Runtime, WebviewWindow};
use tokio::sync::Mutex;

use crate::decks::Decks;
use crate::module_commands::popped_out_instance;
use crate::ui_messages;

/// The choices of the questions.
const TURN_OFF: &str = "turnOff";
const SWITCH: &str = "switch";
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
    /// Held for a whole change, also of the layout, the question too. So there is one question at a
    /// time, and the change that came last is the last one done.
    changing: Mutex<()>,
}

impl ModuleSwitches {
    /// The built-in modules go by the stored switches from here on. An encoder can start on its own
    /// input after this: what the layout has is in the engine then.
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
            LOCAL_OUTPUT_MODULE_ID,
            MICROPHONE_MODULE_ID,
            // Last, or an encoder that starts would miss the nodes that have yet to come.
            ENCODERS_MODULE_ID,
        ] {
            switches.switch_built_in(module_id, switches.lifecycle.is_enabled(module_id));
        }
        switches
    }

    /// Turns a module on or off. A Deck that plays, Encoders that are on air, a Local Output with a
    /// window and an open device and a Microphone that is on air ask first. False when the user kept
    /// the module on, or when nothing showed the question.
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
        let switches = Arc::clone(self);
        blocking(move || {
            switches.lifecycle.set_hidden(&module_id, hidden)?;
            if hidden
                && module_id == MICROPHONE_MODULE_ID
                && let Some(audio_engine) = &switches.audio_engine
            {
                audio_engine.microphones().end_all_turns();
            }
            Ok(())
        })
        .await
    }

    /// Has this layout take over as the open one, unless it is that already. The streams and recordings go
    /// on, and so does a song on a deck that the new layout has too. Any other fades out, and a microphone
    /// on air goes silent at once. This asks first when that is while the app is on air or records. An encoder whose input isn't in the new layout gets
    /// the master. False when the user kept the layout that is open, or when nothing showed the question.
    pub async fn switch_layout<R: Runtime>(
        self: &Arc<Self>,
        app: AppHandle<R>,
        layout_id: String,
    ) -> Result<bool, LayoutError> {
        let _changing = self.changing.lock().await;
        let (layouts, opened_id) = (self.layouts.clone(), layout_id.clone());
        let opens = blocking(move || layouts.load(&opened_id)).await?;
        let windows = opens.map(|layout| layout.instances).unwrap_or_default();
        if !self.may_open(&layout_id, Some(&windows)).await {
            return Ok(false);
        }
        let switch = move |layouts: &Layouts| layouts.switch_to(&layout_id);
        self.save_and_follow(app, switch).await
    }

    /// Does `save`, after which the layout with this id is the open one, with the windows `opens`, or
    /// isn't. When it takes over from another one or closes, this goes like `switch_layout`, and nothing
    /// is saved when the user says no.
    pub async fn save_layout<R: Runtime>(
        self: &Arc<Self>,
        app: AppHandle<R>,
        layout_id: &str,
        opens: Option<Vec<ModuleInstance>>,
        save: impl FnOnce(&Layouts) -> Result<(), LayoutError> + Send + 'static,
    ) -> Result<bool, LayoutError> {
        let _changing = self.changing.lock().await;
        if !self.may_open(layout_id, opens.as_deref()).await {
            return Ok(false);
        }
        self.save_and_follow(app, save).await
    }

    /// The decks follow the layout that is open after `save`. When that fails it is the one from before.
    async fn save_and_follow<R: Runtime>(
        self: &Arc<Self>,
        app: AppHandle<R>,
        save: impl FnOnce(&Layouts) -> Result<(), LayoutError> + Send + 'static,
    ) -> Result<bool, LayoutError> {
        let switches = Arc::clone(self);
        blocking(move || {
            let switch = || {
                let saved = save(&switches.layouts);
                switches.follow_layout(&app);
                saved.map(|()| true)
            };
            match &switches.decks {
                Some(decks) => decks.while_switching(switch),
                None => switch(),
            }
        })
        .await
    }

    /// Whether the layout with this id may take over with the windows `opens`, or close without any.
    async fn may_open(&self, layout_id: &str, opens: Option<&[ModuleInstance]>) -> bool {
        let is_open = self
            .layouts
            .active()
            .is_some_and(|open| open.id == layout_id);
        if is_open == opens.is_some() {
            return true;
        }
        let goes_on = match (self.on_air.is_on_air(), self.encoders.is_recording()) {
            (false, false) => return true,
            (true, false) => GoesOn::Stream,
            (false, true) => GoesOn::Recording,
            (true, true) => GoesOn::Both,
        };
        let windows = opens.unwrap_or_default();
        let decks = self.decks.as_ref();
        let stops_a_song = decks.is_some_and(|decks| decks.would_stop(windows));
        let microphones = self.microphones_on_air();
        if !stops_a_song && microphones.is_empty() {
            return true;
        }
        let message_key = switch_message(goes_on, stops_a_song, !microphones.is_empty());
        let question = Dialog::new("layout_switch_title", message_key, CANCEL)
            .param("microphones", microphones.join(", "))
            .button(SWITCH, "layout_switch_confirm")
            .button(CANCEL, "layout_switch_cancel")
            .warning();
        self.dialogs.ask(question, SHOWN_WITHIN).await.as_deref() == Some(SWITCH)
    }

    /// The titles of their windows. They all go with the layout that is open.
    fn microphones_on_air(&self) -> Vec<String> {
        let (Some(audio_engine), Some(layout)) = (&self.audio_engine, self.layouts.active()) else {
            return Vec::new();
        };
        let microphones = audio_engine.microphones();
        let language = ui_messages::language();
        let name = ui_messages::text(language, "module_microphone");
        let on_air = microphones.on_air().into_iter();
        on_air
            .map(|window_id| {
                let window = layout.instances.iter().find(|it| it.id == window_id);
                let own_title = window.map(|window| window.title.clone());
                let title = own_title.filter(|title| !title.is_empty());
                let title = title.or_else(|| match microphones.device_of(&window_id)? {
                    DeviceOfWindow::Named(device) => Some(device),
                    DeviceOfWindow::Opens | DeviceOfWindow::NoDevice => None,
                });
                ui_messages::window_title(language, &name, &title.unwrap_or_default())
            })
            .collect()
    }

    fn deck_plays(&self) -> bool {
        self.decks.as_ref().is_some_and(|decks| decks.is_playing())
    }

    async fn may_turn_off(&self, module_id: &str) -> bool {
        let would_go_silent = || {
            let audio_engine = self.audio_engine.as_ref();
            audio_engine.is_some_and(|audio_engine| audio_engine.outputs().may_play())
        };
        let microphones = self.microphones_on_air();
        let (title_key, message_key) = match module_id {
            DECK_MODULE_ID if self.deck_plays() => {
                ("module_off_deck_title", "module_off_deck_message")
            }
            ENCODERS_MODULE_ID if self.on_air.is_on_air() => {
                ("module_off_encoders_title", "module_off_encoders_message")
            }
            LOCAL_OUTPUT_MODULE_ID if would_go_silent() => (
                "module_off_local_output_title",
                "module_off_local_output_message",
            ),
            MICROPHONE_MODULE_ID if !microphones.is_empty() => (
                "module_off_microphone_title",
                "module_off_microphone_message",
            ),
            _ => return true,
        };
        let question = Dialog::new(title_key, message_key, CANCEL)
            .param("microphones", microphones.join(", "));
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

    /// Has the engine play what the active layout has, the microphones too. It blocks like
    /// [`Decks::follow`].
    pub fn follow_decks(&self) {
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

/// What goes on over a layout switch.
enum GoesOn {
    Stream,
    Recording,
    Both,
}

/// The message of the question before a switch, by what stops with it.
fn switch_message(goes_on: GoesOn, song: bool, microphone: bool) -> &'static str {
    match (goes_on, song, microphone) {
        (GoesOn::Stream, _, false) => "layout_switch_message",
        (GoesOn::Recording, _, false) => "layout_switch_recording_message",
        (GoesOn::Both, _, false) => "layout_switch_both_message",
        (GoesOn::Stream, false, true) => "layout_switch_microphone_message",
        (GoesOn::Recording, false, true) => "layout_switch_microphone_recording_message",
        (GoesOn::Both, false, true) => "layout_switch_microphone_both_message",
        (GoesOn::Stream, true, true) => "layout_switch_song_microphone_message",
        (GoesOn::Recording, true, true) => "layout_switch_song_microphone_recording_message",
        (GoesOn::Both, true, true) => "layout_switch_song_microphone_both_message",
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
        .expect("switching a module or a layout does not panic")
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
    #[cfg(debug_assertions)]
    use streamline_audio::device_watch::SeenDevices;
    use streamline_broadcast::encoders::StreamConfig;
    use streamline_broadcast::encoders::recording::{RecordingConfig, RecordingFormat};
    use streamline_broadcast::local_output;
    #[cfg(debug_assertions)]
    use streamline_broadcast::microphones::Microphones;
    #[cfg(debug_assertions)]
    use streamline_broadcast::test_devices::{CARD, TestDevices};
    use streamline_broadcast::test_host::{self, Host, config, host};
    #[cfg(debug_assertions)]
    use streamline_core::autoconnect::{PluginPort, PluginPorts, Plugins};
    use streamline_core::dialogs;
    use streamline_core::health::Health;
    use streamline_core::layouts::LIBRARY_MODULE_ID;
    #[cfg(debug_assertions)]
    use streamline_core::layouts::WindowPlace;
    use streamline_core::routing;
    #[cfg(debug_assertions)]
    use streamline_core::routing::IN;
    use streamline_core::routing::{Endpoint, NodeId, OUT};
    use streamline_core::settings::{AudioHost, Settings};
    use streamline_core::store::Store;
    use streamline_core::toasts::Toasts;
    use streamline_db::Writer;
    #[cfg(debug_assertions)]
    use streamline_plugin_api::interfaces::MICROPHONE;
    #[cfg(debug_assertions)]
    use streamline_plugin_api::{Connect, PortKind};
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
    use crate::deck::DeckControl;
    #[cfg(debug_assertions)]
    use crate::deck::tests::fixture;
    use crate::decks::tests::{Rig, layout};
    use crate::page_watch::OpeningWindows;
    use crate::ui_messages::MESSAGE_FILES;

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

        fn of(folder: tempfile::TempDir, host: Host) -> Self {
            Self::with(folder, host, crate::plugin_discovery::bundled())
        }

        fn with(folder: tempfile::TempDir, mut host: Host, built_ins: Bundled) -> Self {
            let decks = Rig::new();
            host.encoders = encoders_on(&host, &decks.engine);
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
            let device_watch = DeviceWatch::start(
                Backend::Null,
                AudioHost::Auto,
                Arc::clone(&host.store),
                Arc::default(),
                || None,
            );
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
            let turn_off = || self.set_enabled(module_id, false);
            let (reply, question) = self.answer(turn_off, choice);
            let buttons = question["buttons"].as_array().unwrap().iter();
            let red = buttons.filter(|button| button["isDanger"] == true);
            assert_eq!(
                red.count(),
                usize::from(module_id == LOCAL_OUTPUT_MODULE_ID)
            );
            reply
        }

        /// The reply to `ask`, and the question that came first. It is answered with one of its choices.
        fn answer(&self, ask: impl FnOnce() -> Value, choice: &str) -> (Value, Value) {
            let (store, dialogs) = (&self.host.store, &self.dialogs);
            thread::scope(|scope| {
                let answer = scope.spawn(move || answer_question(store, dialogs, choice));
                let reply = ask();
                (reply, answer.join().unwrap())
            })
        }

        fn switch_to(&self, layout_id: &str) -> Value {
            let args = json!({"layoutId": layout_id});
            invoke(&self.window, "layout_switch", args)
        }

        fn start_switch_to(&self, layout_id: &str) -> Switching {
            let switches = Arc::clone(&self.app.state::<Arc<ModuleSwitches>>());
            let (app, layout_id) = (self.app.handle().clone(), layout_id.to_owned());
            tauri::async_runtime::spawn(async move { switches.switch_layout(app, layout_id).await })
        }

        /// The layout `main` that is open has the deck `deck-a`. This one has another one, `deck-b`.
        fn with_another_layout(self) -> Self {
            self.with_layout("other", &[("deck-b", "B")])
        }

        fn with_layout(self, id: &str, deck_windows: &[(&str, &str)]) -> Self {
            let closed = Layout {
                is_active: false,
                ..layout(id, deck_windows)
            };
            self.decks.layouts.save(closed).unwrap();
            self
        }

        /// A switch to `other` that is under way: the song in `deck-a` fades out until the test ends it.
        fn hold_a_switch(&self) -> HeldSwitch {
            self.decks.play_long_song("deck-a", "on");
            self.decks.hold_layout_fades();
            let leaving = self.decks.decks.deck("deck-a").unwrap();
            let switching = self.start_switch_to("other");
            self.wait_until("the fade", || self.decks_there().is_empty());
            assert_eq!(self.open_layout(), "other");
            HeldSwitch { switching, leaving }
        }

        fn recording_state(&self) -> Value {
            test_host::status(&self.host.store, "recording")["state"].clone()
        }

        fn open_layout(&self) -> String {
            self.decks.layouts.active().unwrap().id
        }

        /// The ids of the decks that are there, of those of both layouts.
        fn decks_there(&self) -> Vec<&'static str> {
            let decks = &self.decks.decks;
            let mut there = vec!["deck-a", "deck-b"];
            there.retain(|deck| decks.deck(deck).is_ok());
            there
        }

        /// The encoder `main` streams this deck to a server that takes everything.
        fn stream(&self, deck: &str) -> test_host::Source {
            let host = &self.host;
            host.store_password(host.port, "hackme");
            let stream = StreamConfig {
                input: Endpoint::new(NodeId::Module(deck.to_owned()), OUT),
                ..config(host.port, "/live")
            };
            host.start_and_wait(stream, None).unwrap();
            let source = host.next_source();
            self.wait_until("on air", || host.on_air.is_on_air());
            source
        }

        #[track_caller]
        fn wait_until(&self, what: &str, reached: impl Fn() -> bool) {
            let deadline = Instant::now() + WAIT;
            while !reached() {
                assert!(Instant::now() < deadline, "never {what}");
                thread::sleep(Duration::from_millis(5));
            }
        }

        /// Whether the output of this Local Output window is there.
        fn has_output(&self, window_id: &str) -> bool {
            let store = &self.host.store;
            !test_host::snapshot_entry(store, window_id, local_output::INTERFACE).is_null()
        }

        /// What the store has of the microphone of this window.
        #[cfg(debug_assertions)]
        fn microphone(&self, window_id: &str) -> Value {
            test_host::snapshot_entry(&self.host.store, window_id, MICROPHONE)
        }

        #[cfg(debug_assertions)]
        fn microphones(&self) -> &Arc<Microphones> {
            self.host.audio_engine.as_ref().unwrap().microphones()
        }

        #[cfg(debug_assertions)]
        fn talk(&self, command: &str, args: Value) {
            assert_eq!(invoke(&self.window, command, args), Value::Null);
        }

        #[cfg(debug_assertions)]
        fn wait_for_microphones(&self, count: usize) {
            let microphones = self.microphones();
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

    type Switching = tauri::async_runtime::JoinHandle<Result<bool, LayoutError>>;

    struct HeldSwitch {
        switching: Switching,
        leaving: Arc<DeckControl>,
    }

    impl HeldSwitch {
        fn end(self) {
            self.leaving.pause();
            let switched = tauri::async_runtime::block_on(self.switching).unwrap();
            assert_eq!(switched, Ok(true));
        }
    }

    fn recording(folder: &Path) -> RecordingConfig {
        RecordingConfig {
            encoder_id: "recording".to_owned(),
            name: "Recording".to_owned(),
            input: Endpoint::master(),
            format: RecordingFormat::Flac,
            bitrate_kbps: 128,
            sample_rate: 48_000,
            channels: 2,
            path_template: folder.join("show.{format}").to_str().unwrap().to_owned(),
            rotate_every_minutes: None,
            rotate_every_megabytes: None,
        }
    }

    /// Encoders that hear this engine, with all else of the host.
    fn encoders_on(host: &Host, audio_engine: &Arc<AudioEngine>) -> Arc<Encoders> {
        Arc::new(Encoders::new(
            Some(Arc::clone(audio_engine)),
            Arc::clone(&host.secrets),
            Arc::new(Health::new(Arc::clone(&host.store))),
            Arc::new(Toasts::new(Arc::clone(&host.store))),
            Arc::clone(&host.on_air),
            Arc::clone(&host.store),
            host.runtime.handle().clone(),
        ))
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

    /// Waits for the question, and answers it with one of its choices.
    fn answer_question(store: &Store, dialogs: &Dialogs, choice: &str) -> Value {
        let question = wait_for_question(store);
        assert_eq!(question["isWarning"], true);
        assert_eq!(question["cancelChoice"], CANCEL);
        let dialog_id = question["id"].as_u64().unwrap() as u32;
        assert!(dialogs.shown(dialog_id));
        assert!(dialogs.answer(dialog_id, choice.to_owned()));
        question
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
    fn on_air_another_layout_opens_once_the_user_says_so() {
        let fixture = Fixture::new().with_another_layout();
        fixture.host.on_air.set("main", true);
        fixture.decks.play_long_song("deck-a", "on");
        let switch = || fixture.switch_to("other");

        let (reply, question) = fixture.answer(switch, CANCEL);

        assert_eq!(reply, false);
        assert_eq!(question["messageKey"], "layout_switch_message");
        assert_eq!(fixture.open_layout(), "main");
        assert!(fixture.decks.decks.is_playing());
        assert_eq!(fixture.decks_there(), ["deck-a"]);

        let (reply, _) = fixture.answer(switch, SWITCH);

        assert_eq!(reply, true);
        assert_eq!(fixture.open_layout(), "other");
        assert_eq!(fixture.decks_there(), ["deck-b"]);
        assert_eq!(fixture.deck_state(), Value::Null);
        assert_eq!(fixture.switch_to("main"), true, "nothing plays");
    }

    #[test]
    fn on_air_and_while_recording_a_song_goes_along_without_a_question() {
        let fixture = Fixture::new()
            .with_layout("evening", &[("evening-b", "B"), ("evening-a", "A")])
            .with_layout("night", &[("night-c", "C")]);
        let folder = tempfile::tempdir().unwrap();
        let encoders = &fixture.host.encoders;
        encoders.start_recording(recording(folder.path())).unwrap();
        fixture.wait_until("the file", || fixture.recording_state() == "live");
        fixture.host.on_air.set("main", true);
        fixture.decks.play_long_song("deck-a", "on");

        assert_eq!(fixture.switch_to("evening"), true);

        let song_on = |deck: &str| {
            let state = fixture.decks.state(deck);
            assert_eq!(state["isPlaying"], true);
            state["currentSong"]["title"].clone()
        };
        assert_eq!(song_on("evening-a"), "on");
        fixture.decks.play_long_song("evening-b", "off");
        let (kept, question) = fixture.answer(|| fixture.switch_to("main"), CANCEL);
        assert_eq!(kept, false, "B isn't there");
        assert_eq!(question["messageKey"], "layout_switch_both_message");
        fixture.decks.decks.deck("evening-b").unwrap().pause();
        fixture.wait_until("the pause", || {
            fixture.decks.state("evening-b")["isPlaying"] == false
        });
        assert_eq!(fixture.switch_to("main"), true, "what rests is no reason");
        assert_eq!(song_on("deck-a"), "on");
        let (kept, _) = fixture.answer(|| fixture.switch_to("night"), CANCEL);
        assert_eq!(kept, false);
    }

    #[test]
    fn a_recording_asks_too_and_the_question_says_what_goes_on() {
        let fixture = Fixture::new().with_another_layout();
        let (encoders, on_air) = (&fixture.host.encoders, &fixture.host.on_air);
        let folder = tempfile::tempdir().unwrap();
        let asks = || {
            let (reply, question) = fixture.answer(|| fixture.switch_to("other"), CANCEL);
            assert_eq!(reply, false);
            assert_eq!(fixture.open_layout(), "main");
            question["messageKey"].as_str().unwrap().to_owned()
        };
        encoders.start_recording(recording(folder.path())).unwrap();
        fixture.wait_until("the file", || fixture.recording_state() == "live");
        fixture.decks.play_long_song("deck-a", "on");

        assert_eq!(asks(), "layout_switch_recording_message");
        on_air.set("main", true);
        assert_eq!(asks(), "layout_switch_both_message");
        on_air.set("main", false);
        assert!(fixture.decks.decks.is_playing());

        let (reply, _) = fixture.answer(|| fixture.switch_to("other"), SWITCH);

        assert_eq!(reply, true);
        assert_eq!(fixture.open_layout(), "other");
        assert_eq!(fixture.recording_state(), "live");
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_recording_that_stopped_or_failed_asks_nothing() {
        let fixture = Fixture::new().with_another_layout();
        let encoders = &fixture.host.encoders;
        let folder = tempfile::tempdir().unwrap();

        encoders.start_recording(recording(folder.path())).unwrap();
        encoders.stop("recording");
        fixture.decks.play_long_song("deck-a", "on");
        assert_eq!(fixture.switch_to("other"), true);

        // The folder of the recording can't be made, as there is a file with that name.
        let taken = folder.path().join("taken");
        std::fs::write(&taken, "").unwrap();
        let recording = recording(&taken);
        encoders.start_recording(recording).unwrap();
        fixture.wait_until("the error", || fixture.recording_state() == "failed");
        fixture.decks.play_long_song("deck-b", "on");
        assert_eq!(fixture.switch_to("main"), true);
    }

    #[test]
    fn a_layout_opens_without_a_question_off_air_and_the_open_one_always() {
        let fixture = Fixture::new().with_another_layout();
        fixture.decks.play_long_song("deck-a", "on");

        fixture.host.on_air.set("main", true);
        assert_eq!(fixture.switch_to("main"), true);
        assert!(fixture.decks.decks.is_playing());
        fixture.host.on_air.set("main", false);

        assert_eq!(fixture.switch_to("other"), true);
        assert_eq!(fixture.decks_there(), ["deck-b"]);
    }

    #[test]
    fn a_save_asks_only_when_it_opens_another_layout_or_closes_the_open_one() {
        let fixture = Fixture::new().with_another_layout();
        let save = |id: &str, deck: (&str, &str), is_active: bool| {
            let mut layout = json!(layout(id, &[deck]));
            layout["isActive"] = json!(is_active);
            invoke(&fixture.window, "layout_save", json!({"layout": layout}))
        };
        fixture.host.on_air.set("main", true);
        fixture.decks.play_long_song("deck-a", "on");

        assert_eq!(save("main", ("deck-a", "A"), true), true);
        assert_eq!(save("other", ("deck-b", "B"), false), true);
        for (id, deck, is_active) in [
            ("third", ("deck-c", "C"), true),
            ("main", ("deck-a", "A"), false),
        ] {
            let (kept, _) = fixture.answer(|| save(id, deck, is_active), CANCEL);
            assert_eq!(kept, false);
            assert_eq!(fixture.open_layout(), "main");
        }
        assert_eq!(fixture.decks.layouts.list().unwrap().len(), 2);

        // It gets the letter A, as it is the first deck without a title.
        assert_eq!(save("third", ("deck-c", ""), true), true);
        assert_eq!(fixture.open_layout(), "third");
        assert_eq!(fixture.decks.state("deck-c")["isPlaying"], true);
        let (saved, _) = fixture.answer(|| save("other", ("deck-b", "B"), true), SWITCH);
        assert_eq!(saved, true);
        assert_eq!(fixture.open_layout(), "other");
        fixture.decks.play_long_song("deck-b", "on");
        let (saved, _) = fixture.answer(|| save("other", ("deck-b", "B"), false), SWITCH);
        assert_eq!(saved, true);
        assert_eq!(fixture.decks.layouts.active(), None);
        assert!(fixture.decks_there().is_empty());
        assert_eq!(fixture.switch_to("main"), true, "none was open");
    }

    #[test]
    fn of_two_quick_switches_the_last_one_counts() {
        let fixture = Fixture::new().with_another_layout();
        fixture.decks.play_long_song("deck-a", "on");
        fixture.host.on_air.set("main", true);
        let (store, dialogs) = (&fixture.host.store, &fixture.dialogs);

        let first = fixture.start_switch_to("other");
        wait_for_question(store);
        let second = fixture.start_switch_to("main");
        answer_question(store, dialogs, SWITCH);
        fixture.wait_until("the first switch", || fixture.open_layout() == "other");
        assert!(fixture.decks.decks.deck("deck-b").is_err(), "it fades out");
        for switch in [first, second] {
            let switched = tauri::async_runtime::block_on(switch).unwrap();
            assert_eq!(switched, Ok(true));
        }

        assert_eq!(fixture.open_layout(), "main");
        assert_eq!(fixture.decks_there(), ["deck-a"]);
        assert!(!fixture.decks.decks.is_playing(), "the deck is a new one");
    }

    #[test]
    fn a_song_is_on_the_deck_of_the_last_of_two_quick_switches_and_its_encoder_never_lost_it() {
        let fixture = Fixture::new()
            .with_layout("evening", &[("evening-a", "A")])
            .with_layout("night", &[("night-b", "B"), ("night-a", "A")]);
        let store = &fixture.host.store;
        let mut source = fixture.stream("deck-a");
        fixture.decks.play_long_song("deck-a", "on");

        let switches = ["evening", "night"].map(|id| fixture.start_switch_to(id));
        for switch in switches {
            let switched = tauri::async_runtime::block_on(switch).unwrap();
            assert_eq!(switched, Ok(true));
        }

        assert_eq!(fixture.open_layout(), "night");
        let state = fixture.decks.state("night-a");
        assert_eq!(state["currentSong"]["title"], "on");
        assert_eq!(state["isPlaying"], true);
        for left in ["deck-a", "evening-a"] {
            assert!(fixture.decks.state(left).is_empty(), "{left}");
        }
        source.read(1_000);
        let status = test_host::status(store, "main");
        assert_eq!(status["input"]["node"], "deck-a");
        assert_eq!(status["hasFallenBack"], false);
        assert_eq!(
            (&status["dropoutsPcm"], &status["dropoutsNet"]),
            (&json!(0), &json!(0))
        );
        assert_eq!(test_host::open_toasts(store), json!([]));

        // One that starts here has the deck that the user chose in the other layout too.
        fixture.host.encoders.stop("main");
        let _source = fixture.stream("deck-a");
        let status = test_host::status(store, "main");
        assert_eq!(status["input"]["node"], "deck-a");
        assert_eq!(status["hasFallenBack"], false);
    }

    #[test]
    fn an_encoder_streams_on_over_a_switch_and_gets_its_own_input_back() {
        let fixture = Fixture::new().with_another_layout();
        let host = &fixture.host;
        let mut source = fixture.stream("deck-a");
        let status = || test_host::status(&host.store, "main");
        let hears = |node: &str, has_fallen_back: bool| {
            status()["input"]["node"] == node && status()["hasFallenBack"] == has_fallen_back
        };
        assert!(hears("deck-a", false));
        fixture.decks.play_long_song("deck-a", "on");

        fixture.answer(|| fixture.switch_to("other"), SWITCH);

        fixture.wait_until("the master", || hears("host:master", true));
        let toasts = test_host::open_toasts(&host.store);
        assert_eq!(toasts.as_array().unwrap().len(), 1);
        assert_eq!(toasts[0]["messageKey"], "encoder_input_missing");
        fixture.decks.play_long_song("deck-b", "next");

        fixture.answer(|| fixture.switch_to("main"), SWITCH);

        fixture.wait_until("its own deck", || hears("deck-a", false));
        source.read(1_000);
        assert!(
            host.no_source_within(Duration::from_millis(100)),
            "one login"
        );
        let status = status();
        assert_eq!(status["state"], "live");
        assert_eq!(
            (&status["dropoutsPcm"], &status["dropoutsNet"]),
            (&json!(0), &json!(0))
        );
    }

    /// The windows of the old layout stay on screen while its sound fades out.
    #[test]
    fn a_window_that_changes_during_a_switch_keeps_that_in_its_own_layout() {
        let fixture = Fixture::new();
        let windows = [("deck-a", "A"), ("deck-c", "B"), ("deck-d", "C")];
        fixture.decks.save(&windows).unwrap();
        let fixture = fixture.with_another_layout();
        let layouts = &fixture.decks.layouts;
        let decks_of = |layout_id: &str| {
            let mut windows = layouts.load(layout_id).unwrap().unwrap().instances;
            windows.retain(|window| window.module_id == DECK_MODULE_ID);
            windows
        };
        let ids = |layout_id: &str| {
            let decks = decks_of(layout_id).into_iter();
            decks.map(|window| window.id).collect::<Vec<_>>()
        };
        // These answer once the decks have followed.
        let start = |command: &'static str, args: Value| {
            let window = fixture.window.clone();
            thread::spawn(move || invoke(&window, command, args))
        };
        let switch = fixture.hold_a_switch();

        let patch = json!({"x": 99.0, "settingsJson": r#"{"volume":0.5}"#});
        let moved = json!({"instanceId": "deck-a", "patch": patch});
        invoke(&fixture.window, "layout_update_instance", moved);
        let renaming = start(
            "layout_rename_instance",
            json!({"instanceId": "deck-c", "title": "FX"}),
        );
        let removing = start("layout_remove_instance", json!({"instanceId": "deck-d"}));
        let place = json!({"x": 0.0, "y": 0.0, "width": 480.0, "height": 168.0});
        let adding = start(
            "layout_add_instance",
            json!({"moduleId": DECK_MODULE_ID, "place": place}),
        );
        fixture.wait_until("the changes", || {
            let main = decks_of("main");
            main.len() == 2 && main[1].title == "FX" && ids("other").len() == 2
        });
        assert!(fixture.decks_there().is_empty(), "it still fades out");
        switch.end();

        assert_eq!(renaming.join().unwrap(), "FX");
        assert_eq!(removing.join().unwrap(), Value::Null);
        let added = adding.join().unwrap();
        let added = added["id"].as_str().unwrap();
        assert_eq!(ids("other"), ["deck-b", added]);
        assert!(fixture.decks.decks.deck(added).is_ok());
        assert_eq!(fixture.switch_to("main"), true);
        assert_eq!(ids("main"), ["deck-a", "deck-c"]);
        let main = decks_of("main");
        assert_eq!(main[0].x, 99.0);
        assert_eq!(main[0].settings_json, r#"{"volume":0.5}"#);
        assert_eq!(main[1].title, "FX");
    }

    #[test]
    #[cfg(debug_assertions)]
    fn a_device_picked_late_in_a_switch_opens_when_the_layout_comes_back() {
        let devices = TestDevices::new(&["speakers", "booth"]);
        let fixture = Fixture::on(&devices).with_another_layout();
        let outputs = Arc::clone(fixture.host.audio_engine.as_ref().unwrap().outputs());
        let [playing, output] = [(); 2].map(|()| fixture.add_window(LOCAL_OUTPUT_MODULE_ID));
        fixture.remove_window(&playing);
        assert!(!outputs.may_play(), "the other one waits for a pick");
        devices.hang(AudioHost::PipeWire, true);
        let switch = fixture.hold_a_switch();

        let window = fixture.window.clone();
        let pick = json!({"windowId": output, "deviceId": devices.id("booth")});
        let picking = thread::spawn(move || invoke(&window, "output_select", pick));
        fixture.wait_until("the pick", || outputs.may_play());
        switch.end();

        assert_eq!(picking.join().unwrap(), Value::Null);
        assert!(!fixture.has_output(&output));
        devices.hang(AudioHost::PipeWire, false);
        assert_eq!(fixture.switch_to("main"), true);
        fixture.wait_until("the booth", || {
            outputs.windows_and_devices().1 == [devices.id("booth")]
        });
    }

    #[test]
    fn an_encoder_that_starts_during_a_switch_gets_its_input_after_it_and_says_nothing() {
        let fixture = Fixture::new().with_another_layout();
        let store = &fixture.host.store;
        let switch = fixture.hold_a_switch();

        let mut source = fixture.stream("deck-b");
        source.read(1_000);
        // The encoder does this too, at a moment of its own.
        fixture.decks.engine.connect_taps();

        assert!(fixture.decks_there().is_empty(), "it still fades out");
        assert_eq!(test_host::status(store, "main")["hasFallenBack"], false);
        switch.end();
        fixture.wait_until("its own deck", || {
            test_host::status(store, "main")["input"]["node"] == "deck-b"
        });
        assert_eq!(test_host::open_toasts(store), json!([]));
    }

    #[test]
    fn an_encoder_that_starts_during_a_switch_says_once_after_it_that_its_input_is_not_there() {
        for deck in ["deck-a", "gone"] {
            let fixture = Fixture::new().with_another_layout();
            let store = &fixture.host.store;
            let switch = fixture.hold_a_switch();

            let _source = fixture.stream(deck);
            fixture.decks.engine.connect_taps();

            assert_eq!(test_host::open_toasts(store), json!([]), "{deck}");
            switch.end();
            fixture.wait_until("the master", || {
                test_host::status(store, "main")["hasFallenBack"] == true
            });
            let toasts = test_host::open_toasts(store);
            assert_eq!(toasts.as_array().unwrap().len(), 1, "{deck}");
            assert_eq!(toasts[0]["messageKey"], "encoder_input_missing");
        }
    }

    /// As in an app that starts its encoders itself.
    #[test]
    fn an_encoder_that_starts_as_soon_as_the_modules_run_hears_its_own_input_and_says_nothing() {
        let mut host = host();
        let rig = Rig::new();
        host.encoders = encoders_on(&host, &rig.engine);
        rig.layouts
            .save(layout("main", &[("deck-a", "A")]))
            .unwrap();
        let folder = tempfile::tempdir().unwrap();
        host.store_password(host.port, "hackme");

        ModuleSwitches::new(
            lifecycle(&host.store, folder.path()),
            Some(Arc::clone(&rig.decks)),
            Arc::clone(&host.encoders),
            Some(Arc::clone(&rig.engine)),
            Arc::clone(&host.on_air),
            Arc::new(Dialogs::new(Arc::clone(&host.store))),
            rig.layouts.clone(),
        );
        let input = Endpoint::new(NodeId::Module("deck-a".to_owned()), OUT);
        let stream = StreamConfig {
            input,
            ..config(host.port, "/live")
        };
        host.start_and_wait(stream, None).unwrap();
        host.next_source().read(1_000);

        let status = test_host::status(&host.store, "main");
        assert_eq!(status["input"]["node"], "deck-a");
        assert_eq!(status["hasFallenBack"], false);
        assert_eq!(test_host::open_toasts(&host.store), json!([]));
    }

    /// The layouts have a device each, the other one also one that is gone, and no device answers.
    #[test]
    #[cfg(debug_assertions)]
    fn a_switch_waits_for_no_device_and_the_ones_that_are_there_open_in_the_end() {
        let devices = TestDevices::new(&["speakers", "booth"]);
        let fixture = Fixture::on(&devices);
        let add_output = |device: &str| {
            let window = fixture.add_window(LOCAL_OUTPUT_MODULE_ID);
            let args = json!({"windowId": window, "deviceId": devices.id(device)});
            invoke(&fixture.window, "output_select", args);
            window
        };
        let audio_engine = fixture.host.audio_engine.as_ref().unwrap();
        let open_devices = || audio_engine.outputs().windows_and_devices().1;
        add_output("speakers");
        fixture.wait_until("the speakers", || {
            open_devices() == [devices.id("speakers")]
        });
        let mut other = layout("other", &[("deck-b", "A")]);
        other.is_active = false;
        for device in ["booth", "gone"] {
            other.instances.push(ModuleInstance {
                id: format!("{device}-window"),
                module_id: LOCAL_OUTPUT_MODULE_ID.to_owned(),
                settings_json: json!({"deviceId": devices.id(device)}).to_string(),
                ..other.instances[0].clone()
            });
        }
        fixture.decks.layouts.save(other).unwrap();
        devices.hang(AudioHost::PipeWire, true);

        // No device opens or closes until after the last one.
        for layout_id in ["other", "main", "other"] {
            assert_eq!(fixture.switch_to(layout_id), true);
        }

        assert!(fixture.has_output("booth-window") && fixture.has_output("gone-window"));
        devices.hang(AudioHost::PipeWire, false);
        fixture.wait_until("the booth", || open_devices() == [devices.id("booth")]);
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
            "module_off_microphone_title",
            "module_off_microphone_message",
            "module_off_confirm",
            "module_off_cancel",
            "layout_switch_title",
            "layout_switch_message",
            "layout_switch_recording_message",
            "layout_switch_both_message",
            "layout_switch_microphone_message",
            "layout_switch_microphone_recording_message",
            "layout_switch_microphone_both_message",
            "layout_switch_song_microphone_message",
            "layout_switch_song_microphone_recording_message",
            "layout_switch_song_microphone_both_message",
            "layout_switch_confirm",
            "layout_switch_cancel",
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

    /// The decks follow the layout before the outputs do, and the device opens later still.
    #[test]
    #[cfg(debug_assertions)]
    fn a_message_about_a_new_local_output_has_the_name_of_its_device() {
        const JINGLES: &str = "com.alice.jingles";
        let devices = TestDevices::new(&["speakers", "booth"]);
        let (rig, host) = (Rig::on(&devices), host());
        let out = PluginPort {
            name: OUT.to_owned(),
            kind: PortKind::Output,
            connect: Some(Connect::All(vec![LOCAL_OUTPUT_MODULE_ID.parse().unwrap()])),
        };
        let jingles = PluginPorts {
            has_window: true,
            implements: Vec::new(),
            ports: vec![out],
        };
        rig.layouts.set_plugins(Arc::new(Plugins {
            read: [(JINGLES.to_owned(), jingles)].into(),
            installed: [JINGLES.to_owned()].into(),
        }));
        let folder = tempfile::tempdir().unwrap();
        let switches = ModuleSwitches::new(
            lifecycle(&host.store, folder.path()),
            Some(Arc::clone(&rig.decks)),
            Arc::clone(&host.encoders),
            Some(Arc::clone(&rig.engine)),
            Arc::clone(&host.on_air),
            Arc::new(Dialogs::new(Arc::clone(&host.store))),
            rig.layouts.clone(),
        );
        let app = mock_builder()
            .build(mock_context(tauri::test::noop_assets()))
            .unwrap();
        let output = |title: &str, name: Option<&str>| ModuleInstance {
            module_id: LOCAL_OUTPUT_MODULE_ID.to_owned(),
            title: title.to_owned(),
            settings_json: json!({"deviceId": name.map(|name| devices.id(name))}).to_string(),
            ..layout("main", &[("output", "")]).instances[0].clone()
        };
        let follow = |output: Option<ModuleInstance>| {
            let mut layout = layout("main", &[("jingles", "")]);
            layout.instances[0].module_id = JINGLES.to_owned();
            layout.instances.extend(output);
            rig.layouts.save(layout).unwrap();
            switches.follow_layout(app.handle());
        };
        rig.on_air.set("encoder", true);

        // Each test calls its devices something else.
        let on = |name: &str| {
            let device_id = devices.id(name);
            format!("Local Output: {}", device_id.split_once(':').unwrap().1)
        };
        for (output, name) in [
            (output("", None), on("speakers")),
            (output("", Some("booth")), on("booth")),
            (output("DJ", None), "Local Output: DJ".to_owned()),
        ] {
            follow(None);
            let before = test_host::open_toasts(&rig.store);
            let before = before.as_array().map_or(0, Vec::len);
            follow(Some(output));

            let deadline = Instant::now() + WAIT;
            let toast = loop {
                let open = test_host::open_toasts(&rig.store);
                let newest = open.as_array().and_then(|open| open.get(before));
                if let Some(toast) = newest {
                    break toast.clone();
                }
                assert!(Instant::now() < deadline, "no message about {name}");
                thread::sleep(Duration::from_millis(1));
            };
            assert_eq!(toast["messageKey"], "connection_moved_output");
            assert_eq!(toast["params"], json!({"name": JINGLES, "others": name}));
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
            (
                "output_set_delay",
                json!({"windowId": output, "delayMs": 20}),
            ),
            (
                "output_try_delay",
                json!({"windowId": output, "delayMs": null}),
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
        let fixture = Fixture::on(&devices);

        let window_id = fixture.add_window(MICROPHONE_MODULE_ID);
        fixture.wait_for_microphones(1);
        assert_eq!(fixture.microphone(&window_id)["isLive"], false);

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

    /// A second layout with its own microphone. The song and the microphone of the first one don't go
    /// along.
    #[cfg(debug_assertions)]
    fn with_a_microphone_on_air(devices: &TestDevices) -> (Fixture, String) {
        let fixture = Fixture::on(devices).with_another_layout();
        let window_id = fixture.add_window(MICROPHONE_MODULE_ID);
        fixture.wait_until("the device", || {
            let microphones = fixture.microphones();
            microphones.check(&SeenDevices::default(), Instant::now());
            fixture.microphone(&window_id)["status"] == "open"
        });
        fixture.talk(
            "microphone_lock",
            json!({"windowId": window_id, "locked": true}),
        );
        (fixture, window_id)
    }

    #[test]
    #[cfg(debug_assertions)]
    fn a_microphone_is_off_air_and_stays_off_after_its_window_its_module_or_its_layout_was_gone() {
        let devices = TestDevices::with_microphones(&["speakers"], &["desk"]);
        let (fixture, window_id) = with_a_microphone_on_air(&devices);

        assert_eq!(fixture.switch_to("other"), true, "no question off air");
        assert_eq!(fixture.microphone(&window_id), Value::Null);
        assert_eq!(fixture.microphones().on_air(), [""; 0]);
        assert_eq!(fixture.switch_to("main"), true);
        assert_eq!(fixture.microphone(&window_id)["isLive"], false);

        fixture.wait_for_microphones(1);
        fixture.microphones().lock_on_air(&window_id).unwrap();
        fixture.turn_off_and_answer(MICROPHONE_MODULE_ID, TURN_OFF);
        fixture.set_enabled(MICROPHONE_MODULE_ID, true);
        assert_eq!(fixture.microphone(&window_id)["isLive"], false);

        fixture.wait_for_microphones(1);
        for (command, is_live) in [
            ("microphone_ptt_down", true),
            ("microphone_ptt_up", false),
            ("microphone_ptt_down", true),
        ] {
            fixture.talk(command, json!({"windowId": window_id}));
            assert_eq!(fixture.microphone(&window_id)["isLive"], is_live);
        }
        fixture.remove_window(&window_id);
        assert_eq!(fixture.microphones().on_air(), [""; 0]);
        let of_new_window = fixture.add_window(MICROPHONE_MODULE_ID);
        assert_eq!(fixture.microphone(&of_new_window)["isLive"], false);
    }

    #[test]
    #[cfg(debug_assertions)]
    fn the_question_before_a_switch_names_the_microphones_that_are_on_air() {
        let devices = TestDevices::with_microphones(&["speakers"], &["desk"]);
        let (fixture, window_id) = with_a_microphone_on_air(&devices);
        let asks = || {
            let (reply, question) = fixture.answer(|| fixture.switch_to("other"), CANCEL);
            assert_eq!(reply, false);
            assert_eq!(fixture.microphone(&window_id)["isLive"], true, "it goes on");
            let named = question["params"]["microphones"]
                .as_str()
                .unwrap()
                .to_owned();
            (question["messageKey"].as_str().unwrap().to_owned(), named)
        };
        let microphone = ui_messages::text(ui_messages::language(), "module_microphone");
        let device = fixture.microphone(&window_id)["inputDevice"]["name"].clone();
        let of_device = format!("{microphone}: {}", device.as_str().unwrap());

        fixture.host.on_air.set("main", true);
        let only_the_microphone = "layout_switch_microphone_message".to_owned();
        assert_eq!(asks(), (only_the_microphone.clone(), of_device.clone()));

        fixture.decks.play_long_song("deck-a", "on");
        let both = "layout_switch_song_microphone_message".to_owned();
        assert_eq!(asks(), (both, of_device));
        fixture.decks.decks.deck("deck-a").unwrap().pause();
        fixture.wait_until("the pause", || {
            fixture.decks.state("deck-a")["isPlaying"] == false
        });

        let args = json!({"instanceId": window_id, "title": "Studio"});
        invoke(&fixture.window, "layout_rename_instance", args);
        assert_eq!(
            asks(),
            (only_the_microphone, format!("{microphone}: Studio"))
        );

        let (reply, _) = fixture.answer(|| fixture.switch_to("other"), SWITCH);
        assert_eq!(reply, true);
        assert_eq!(fixture.microphones().on_air(), [""; 0]);
        assert_eq!(fixture.switch_to("main"), true);
        fixture.wait_for_microphones(1);
        assert_eq!(fixture.switch_to("other"), true, "it rests");
    }

    #[test]
    #[cfg(debug_assertions)]
    fn turning_off_the_microphones_asks_only_while_one_is_on_air_and_names_it() {
        let devices = TestDevices::with_microphones(&["speakers"], &["desk"]);
        let (fixture, window_id) = with_a_microphone_on_air(&devices);
        let args = json!({"instanceId": window_id, "title": "Studio"});
        invoke(&fixture.window, "layout_rename_instance", args);
        let turn_off = || fixture.set_enabled(MICROPHONE_MODULE_ID, false);

        let (kept, question) = fixture.answer(turn_off, CANCEL);

        assert_eq!(kept, json!(false));
        assert_eq!(question["messageKey"], "module_off_microphone_message");
        let module = ui_messages::text(ui_messages::language(), "module_microphone");
        let named = json!({"microphones": format!("{module}: Studio")});
        assert_eq!(question["params"], named);
        assert_eq!(fixture.microphone(&window_id)["isLive"], true, "it goes on");

        let turned_off = fixture.turn_off_and_answer(MICROPHONE_MODULE_ID, TURN_OFF);

        assert_eq!(turned_off, json!(true));
        assert_eq!(fixture.microphones().on_air(), [""; 0]);
        fixture.wait_for_microphones(0);
        fixture.set_enabled(MICROPHONE_MODULE_ID, true);
        fixture.wait_for_microphones(1);
        assert_eq!(turn_off(), json!(true), "it is off air");
    }

    #[test]
    #[cfg(debug_assertions)]
    fn a_dj_hears_his_microphone_in_the_local_output_that_he_picks_from_then_on() {
        let devices = TestDevices::with_microphones(&["speakers"], &["desk"]);
        let fixture = Fixture::on(&devices);
        let [_, second] = [(); 2].map(|()| fixture.add_window(LOCAL_OUTPUT_MODULE_ID));
        let window_id = fixture.add_window(MICROPHONE_MODULE_ID);
        let heard_in = || {
            // The engine has it when the store does.
            let store = &fixture.decks.store;
            let routing = test_host::snapshot_entry(store, routing::INSTANCE, routing::INTERFACE);
            let mut edges = routing["edges"].as_array().unwrap().iter();
            let edge = edges.find(|edge| edge["from"]["port"] == routing::SELF_MONITOR);
            edge.map(|edge| edge["to"]["node"].as_str().unwrap().to_owned())
        };
        assert_ne!(heard_in(), Some(second.clone()));

        let settings = json!({"monitorOutput": second}).to_string();
        let args = json!({"instanceId": window_id, "patch": {"settingsJson": settings}});
        invoke(&fixture.window, "layout_update_instance", args);

        assert_eq!(heard_in(), Some(second));
    }

    /// A layout can come from an app that has the module.
    #[test]
    #[cfg(debug_assertions)]
    fn a_microphone_window_opens_no_device_in_an_app_without_the_module() {
        let devices = TestDevices::with_microphones(&["speakers"], &["desk"]);
        let built_ins = Bundled::parse(r#"modules = ["streamline.deck"]"#).unwrap();
        let folder = tempfile::tempdir().unwrap();
        let fixture = Fixture::with(folder, host_on(&devices), built_ins);

        let window_id = fixture.add_window(MICROPHONE_MODULE_ID);

        assert_eq!(fixture.microphone(&window_id), Value::Null);
        fixture.wait_for_microphones(0);
        let refused = invoke(
            &fixture.window,
            "microphone_ptt_down",
            json!({"windowId": window_id}),
        );
        assert_eq!(refused, json!({"kind": "noMicrophone"}));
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
    #[cfg(debug_assertions)]
    fn hiding_the_microphones_takes_them_off_air_and_they_stay_off_when_they_show_again() {
        let devices = TestDevices::with_microphones(&["speakers"], &["desk"]);
        let (fixture, window_id) = with_a_microphone_on_air(&devices);
        let set_hidden = |module_id: &str, hidden: bool| {
            let args = json!({"moduleId": module_id, "hidden": hidden});
            assert_eq!(
                invoke(&fixture.window, "module_set_hidden", args),
                Value::Null
            );
        };

        set_hidden(DECK_MODULE_ID, true);
        set_hidden(MICROPHONE_MODULE_ID, false);
        assert_eq!(fixture.microphone(&window_id)["isLive"], true);

        for hidden in [true, false] {
            set_hidden(MICROPHONE_MODULE_ID, hidden);
            let state = fixture.microphone(&window_id);
            assert_eq!(
                (&state["isLive"], &state["isLocked"], &state["status"]),
                (&json!(false), &json!(false), &json!("open"))
            );
        }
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
