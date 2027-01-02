use std::error::Error;
use std::ffi::OsString;
use std::sync::Arc;

#[cfg(target_os = "macos")]
use crate::plugin_installs::PluginInstalls;
#[cfg(target_os = "linux")]
use crate::{module_ui, page_start};
use crate::{native_quit, navigation, ui_messages, window_place};
use streamline_broadcast::audio::AudioEngine;
use streamline_core::dialogs::Dialogs;
use streamline_core::lifecycle::Lifecycle;
use streamline_core::paths::AppPaths;
use streamline_core::quit::{Question, QuitConfirmation, QuitRequest, SHOWN_WITHIN};
use streamline_core::window_place::WindowPlace;
#[cfg(target_os = "macos")]
use streamline_plugin_host::{PluginSource, is_package_file};
use tauri::webview::PageLoadEvent;
use tauri::{
    App, AppHandle, Manager, RunEvent, Runtime, WebviewWindow, WebviewWindowBuilder, WindowEvent,
};

pub(crate) const MAIN_WINDOW: &str = "main";

/// Set to `1` and debug builds open the main window behind the active window, without focus, so
/// an agent that starts the app doesn't take the keyboard from the user. Only debug builds read
/// it, release builds ignore it. The window is deliberately not minimized: WebKitGTK throttles the
/// timers of a minimized page, stops `requestAnimationFrame` and doesn't answer a WebDriver
/// screenshot.
const START_IN_BACKGROUND_ENV: &str = "STREAMLINE_START_IN_BACKGROUND";

/// True when a debug build has `START_IN_BACKGROUND_ENV` set to `1`. Always false in release
/// builds.
pub fn starts_in_background() -> bool {
    switch_is_on(
        cfg!(debug_assertions),
        std::env::var_os(START_IN_BACKGROUND_ENV),
    )
}

fn switch_is_on(allow_override: bool, switch_value: Option<OsString>) -> bool {
    allow_override && switch_value.is_some_and(|text| text == "1")
}

/// Opens the main window where it was last, with its webview storage under the app paths, so a dev
/// data dir override isolates WebKit too. A page that starts loading has lost its dialogs, so they
/// close.
pub fn start<R: Runtime>(app: &mut App<R>, in_background: bool) -> Result<(), Box<dyn Error>> {
    let window_config = app
        .config()
        .app
        .windows
        .iter()
        .find(|window| window.label == MAIN_WINDOW)
        .ok_or("tauri.conf.json has no main window")?;
    let builder = WebviewWindowBuilder::from_config(app, window_config)?
        .data_directory(app.state::<AppPaths>().webview())
        .on_page_load(|window, payload| on_main_page_load(window.app_handle(), payload.event()));
    open(
        builder,
        in_background,
        window_place::opening(app.handle()).as_ref(),
    )?;
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    forget_the_page_when_the_web_process_ends(app)?;
    #[cfg(target_os = "windows")]
    crate::file_drop::listen(
        &app.get_webview_window(MAIN_WINDOW)
            .ok_or("the main window is gone")?,
        Arc::clone(&app.state::<Arc<crate::file_drop::DroppedFiles>>()),
        crate::app_origins(app.config().build.dev_url.as_ref()),
    )?;
    #[cfg(not(target_os = "windows"))]
    {
        let window = app
            .get_webview_window(MAIN_WINDOW)
            .ok_or("the main window is gone")?;
        #[cfg(target_os = "linux")]
        crate::select_popup::watch(&window)?;
        crate::last_press::watch(&window)?;
    }
    Ok(())
}

/// Opens a window that shows the page of the app, and modules in it. With a `place` it shows
/// there from the start.
pub(crate) fn open<R: Runtime, M: Manager<R>>(
    builder: WebviewWindowBuilder<'_, R, M>,
    in_background: bool,
    place: Option<&WindowPlace>,
) -> tauri::Result<WebviewWindow<R>> {
    // F5, Ctrl+P, Ctrl+F, the zoom and the like, on Windows. The page of a module could let them
    // through again if only our own page refused them. The keys that edit text stay. Those of the
    // developer tools go too: a debug build has them in the context menu.
    let builder = builder
        .on_new_window(navigation::refuse_new_window)
        .initialization_script_for_all_frames(ui_messages::language_script())
        .browser_accelerator_keys(false);
    // Tauri's handler keeps a dragged link from the page, see `file_drop`.
    let builder = builder.disable_drag_drop_handler();
    let window = if in_background || place.is_some() {
        build_then_show(builder, in_background, place)?
    } else {
        builder.build()?
    };
    #[cfg(target_os = "linux")]
    {
        page_start::guard(&window)?;
        module_ui::keep_modules_in_frames(&window)?;
        module_ui::turn_off_link_hints(&window)?;
        module_ui::take_no_messages(&window)?;
        crate::lost_release::watch(&window)?;
    }
    #[cfg(not(target_os = "windows"))]
    crate::file_drop::take_file_drags(&window)?;
    Ok(window)
}

/// The window is built hidden, so that it doesn't show at its default size and jump. In the
/// background, KWin and other X11 window managers activate a new window that has no user time,
/// whatever its input hint says. Focus-on-map off maps it with user time 0, which they open behind
/// the active window. It has to be set before the window maps.
#[cfg(target_os = "linux")]
fn build_then_show<R: Runtime, M: Manager<R>>(
    builder: WebviewWindowBuilder<'_, R, M>,
    in_background: bool,
    place: Option<&WindowPlace>,
) -> tauri::Result<WebviewWindow<R>> {
    use gtk::prelude::GtkWindowExt;

    let builder = if in_background {
        builder.focused(false)
    } else {
        builder
    };
    let window = builder.visible(false).build()?;
    if let Some(place) = place {
        window_place::apply(&window, place)?;
    }
    if in_background {
        window.gtk_window()?.set_focus_on_map(false);
    }
    window.show()?;
    Ok(window)
}

/// Showing a hidden window takes focus on macOS, so in the background the window opens shown, just
/// not focused. On macOS `main` also passes `activate_ignoring_other_apps(false)`, so at launch the
/// app activates only if no other app is active. A later focus request still activates it.
#[cfg(not(target_os = "linux"))]
fn build_then_show<R: Runtime, M: Manager<R>>(
    builder: WebviewWindowBuilder<'_, R, M>,
    in_background: bool,
    place: Option<&WindowPlace>,
) -> tauri::Result<WebviewWindow<R>> {
    let builder = if in_background {
        builder.focused(false)
    } else {
        builder.visible(false)
    };
    let window = builder.build()?;
    if let Some(place) = place {
        window_place::apply(&window, place)?;
    }
    if !in_background {
        window.show()?;
    }
    Ok(window)
}

/// What the user had under his hand on the main page went with it. The dialogs count as cancelled. Every
/// microphone goes off air: nobody can let go of its button any more, or see that it is on.
fn forget_the_page<R: Runtime>(app: &AppHandle<R>) {
    app.state::<Arc<Dialogs>>().close_all();
    take_microphones_off_air(app);
}

fn take_microphones_off_air<R: Runtime>(app: &AppHandle<R>) {
    if let Some(audio_engine) = app.state::<Option<Arc<AudioEngine>>>().inner() {
        audio_engine.microphones().end_all_turns();
    }
}

/// A web process that crashes takes its page with it, and starts no page load, so the page load event
/// doesn't tell. WebKitGTK is hooked here, WebView2 below and macOS in
/// `on_web_content_process_terminate`.
#[cfg(target_os = "linux")]
fn forget_the_page_when_the_web_process_ends<R: Runtime>(
    app: &App<R>,
) -> Result<(), Box<dyn Error>> {
    use webkit2gtk::WebViewExt;

    let handle = app.handle().clone();
    app.get_webview_window(MAIN_WINDOW)
        .ok_or("the main window is gone")?
        .with_webview(move |platform_webview| {
            platform_webview
                .inner()
                .connect_web_process_terminated(move |_, reason| {
                    tracing::warn!(?reason, "the web process ended, and its page with it");
                    forget_the_page(&handle);
                });
        })?;
    Ok(())
}

/// The WebView2 side of the same crash, see `watch_process_failures` for which failures count.
#[cfg(target_os = "windows")]
fn forget_the_page_when_the_web_process_ends<R: Runtime>(
    app: &App<R>,
) -> Result<(), Box<dyn Error>> {
    let handle = app.handle().clone();
    app.get_webview_window(MAIN_WINDOW)
        .ok_or("the main window is gone")?
        .with_webview(move |platform_webview| {
            if let Err(err) = watch_process_failures(&platform_webview, handle) {
                tracing::error!(%err, "cannot watch the web process, a crash leaves the dialogs open and the microphones on air");
            }
        })?;
    Ok(())
}

/// WebView2 reports every process it runs, so only the failures that take the main page with
/// them count: a crashed GPU or utility process leaves the page standing.
#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
fn watch_process_failures<R: Runtime>(
    platform_webview: &tauri::webview::PlatformWebview,
    handle: AppHandle<R>,
) -> webview2_com::Result<()> {
    use webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_PROCESS_FAILED_KIND;
    use webview2_com::ProcessFailedEventHandler;

    let handler = ProcessFailedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else {
            return Ok(());
        };
        let mut failed_kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
        // SAFETY: `args` is the live event argument WebView2 passes in, and `failed_kind` is a
        // local that outlives the call.
        unsafe { args.ProcessFailedKind(&mut failed_kind) }?;
        if webview2_failure::takes_the_page_with_it(failed_kind.0) {
            tracing::warn!(?failed_kind, "the web process ended, and its page with it");
            forget_the_page(&handle);
        }
        Ok(())
    }));
    let mut registration_token = 0;
    // SAFETY: the controller is live, WebView2 keeps its own reference to the handler, and the
    // token is a local that outlives the call. The registration lasts as long as the webview.
    unsafe {
        platform_webview
            .controller()
            .CoreWebView2()?
            .add_ProcessFailed(&handler, &mut registration_token)
    }?;
    Ok(())
}

/// The `COREWEBVIEW2_PROCESS_FAILED_KIND` values that take the main page with them: the browser
/// process exiting and the render process exiting. A frame-only render process exiting leaves the
/// main frame standing. A render process that hangs is no failure here: WebView2 reports it every
/// few seconds for as long as the page hangs, which would cancel the quit dialog before the
/// native fallback can ask.
#[cfg(any(target_os = "windows", test))]
mod webview2_failure {
    const BROWSER_PROCESS_EXITED: i32 = 0;
    const RENDER_PROCESS_EXITED: i32 = 1;

    #[cfg(target_os = "windows")]
    const _: () = {
        use webview2_com::Microsoft::Web::WebView2::Win32::*;

        assert!(
            COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED.0 == BROWSER_PROCESS_EXITED
        );
        assert!(COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED.0 == RENDER_PROCESS_EXITED);
    };

    pub fn takes_the_page_with_it(failed_kind: i32) -> bool {
        matches!(failed_kind, BROWSER_PROCESS_EXITED | RENDER_PROCESS_EXITED)
    }
}

#[cfg(target_os = "macos")]
pub fn on_web_content_process_terminate<R: Runtime>(webview: &tauri::Webview<R>) {
    if webview.label() == MAIN_WINDOW {
        forget_the_page(webview.app_handle());
    }
}

fn on_main_page_load<R: Runtime>(app: &AppHandle<R>, event: PageLoadEvent) {
    if matches!(event, PageLoadEvent::Started) {
        forget_the_page(app);
    }
}

/// Runs on the main thread, so it waits for nothing: it flips the phase, queues the write of where
/// the main window is, or opens the quit dialog and moves on. Shutdown waits for the event loop to
/// end: by then no window is left to freeze, and every stage has a timeout, so it returns.
///
/// Closing the main window, or quitting the app, while on air asks first. Closing any other
/// window never does.
pub fn on_run_event<R: Runtime>(app: &AppHandle<R>, event: RunEvent) {
    match event {
        RunEvent::Ready => app.state::<Lifecycle>().mark_ready(),
        RunEvent::WindowEvent { label, event, .. } if label == MAIN_WINDOW => {
            on_main_window_event(app, event);
        }
        RunEvent::ExitRequested { code, api, .. } => {
            window_place::read(app);
            if code.is_none() && app.get_webview_window(MAIN_WINDOW).is_some() && hold_back(app) {
                api.prevent_exit();
            }
        }
        // A quit of macOS's own menu asks for no exit first.
        RunEvent::Exit => {
            // The encoders stop after stages that can take seconds.
            take_microphones_off_air(app);
            window_place::read(app);
            app.state::<Lifecycle>().shutdown();
        }
        // Linux and Windows start the app with the file as an argument.
        #[cfg(target_os = "macos")]
        RunEvent::Opened { urls } => {
            let installs = app.state::<Arc<PluginInstalls>>();
            let files = urls.iter().filter_map(|url| url.to_file_path().ok());
            for file in files.filter(|file| is_package_file(file)) {
                installs.open(file, PluginSource::File);
            }
        }
        _ => {}
    }
}

fn on_main_window_event<R: Runtime>(app: &AppHandle<R>, event: WindowEvent) {
    match event {
        WindowEvent::Moved(_) | WindowEvent::Resized(_) => window_place::changed(app),
        WindowEvent::CloseRequested { api, .. } => {
            window_place::read(app);
            if hold_back(app) {
                api.prevent_close();
            }
        }
        WindowEvent::Destroyed => forget_the_page(app),
        _ => {}
    }
}

/// True when the quit has to wait: for the user's answer, or because one is already being asked.
fn hold_back<R: Runtime>(app: &AppHandle<R>) -> bool {
    match app.state::<QuitConfirmation>().request() {
        QuitRequest::Proceed => false,
        QuitRequest::Ignore => true,
        QuitRequest::Ask(question) => {
            ask(app.clone(), question);
            true
        }
    }
}

/// The dialog is a webview modal, so nothing waits for it here: a task does, and the streams run
/// on meanwhile. Quitting leaves the event loop, which runs the shutdown stages.
fn ask<R: Runtime>(app: AppHandle<R>, question: Question) {
    tauri::async_runtime::spawn(async move {
        if question
            .confirmed(SHOWN_WITHIN, || native_quit::ask(&app))
            .await
        {
            app.exit(0);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::panic::resume_unwind;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    #[cfg(debug_assertions)]
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;
    #[cfg(debug_assertions)]
    use streamline_broadcast::audio::RunningEngine;
    #[cfg(debug_assertions)]
    use streamline_broadcast::microphones::{MicrophoneSettings, MicrophoneWindow};
    #[cfg(debug_assertions)]
    use streamline_broadcast::test_devices::TestDevices;
    use streamline_core::dialogs::{self, Dialog};
    use streamline_core::lifecycle::{Phase, ShutdownStage};
    use streamline_core::onair::OnAir;
    use streamline_core::store::{QUEUE_CAPACITY, Store, StoreMessage};
    #[cfg(debug_assertions)]
    use streamline_core::toasts::Toasts;
    use tauri::test::MockRuntime;

    #[test]
    fn ready_and_exit_drive_the_lifecycle() {
        let app = tauri::test::mock_builder()
            .manage(Lifecycle::new())
            .manage(None::<Arc<AudioEngine>>)
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .expect("mock app builds");
        let handle = app.handle();
        let hook_ran = Arc::new(AtomicBool::new(false));
        let hook_flag = Arc::clone(&hook_ran);
        handle
            .state::<Lifecycle>()
            .on_shutdown(ShutdownStage::Db, "db", move || {
                hook_flag.store(true, Ordering::SeqCst)
            });

        on_run_event(handle, RunEvent::Ready);
        assert_eq!(handle.state::<Lifecycle>().phase(), Phase::Running);

        on_run_event(handle, RunEvent::Exit);
        assert_eq!(handle.state::<Lifecycle>().phase(), Phase::Stopped);
        assert!(hook_ran.load(Ordering::SeqCst));
    }

    struct QuittingApp {
        app: App<MockRuntime>,
        on_air: Arc<OnAir>,
        dialogs: Arc<Dialogs>,
        store: Arc<Store>,
    }

    impl QuittingApp {
        fn new() -> Self {
            let store = Arc::new(Store::new(1));
            let on_air = Arc::new(OnAir::new(Arc::clone(&store)));
            let dialogs = Arc::new(Dialogs::new(Arc::clone(&store)));
            let app = tauri::test::mock_builder()
                .manage(Lifecycle::new())
                .manage(QuitConfirmation::new(
                    Arc::clone(&on_air),
                    Arc::clone(&dialogs),
                ))
                .manage(Arc::clone(&dialogs))
                .manage(None::<Arc<AudioEngine>>)
                .build(tauri::test::mock_context(tauri::test::noop_assets()))
                .expect("mock app builds");
            for label in [MAIN_WINDOW, "module-deck-1"] {
                tauri::WebviewWindowBuilder::new(&app, label, Default::default())
                    .build()
                    .expect("mock window builds");
            }
            Self {
                app,
                on_air,
                dialogs,
                store,
            }
        }

        /// Runs the event loop until the app exits, while `driver` plays the user. The mock loop
        /// handles one window message a second. It can't be told to exit, and on air the app holds
        /// a quit back, so a driver that fails panics the loop: the test then fails instead of
        /// hanging.
        fn run(self, driver: impl FnOnce(&Driver) + Send + 'static) -> Phase {
            let exited = Arc::new(AtomicBool::new(false));
            let loop_passes = Arc::new(AtomicU32::new(0));
            let store = Arc::clone(&self.store);
            let dialogs = Arc::clone(&self.dialogs);
            let driver_side = Driver {
                main: self.app.get_webview_window(MAIN_WINDOW).unwrap(),
                popout: self.app.get_webview_window("module-deck-1").unwrap(),
                on_air: self.on_air,
                dialogs: self.dialogs,
                store: self.store,
                exited: Arc::clone(&exited),
                loop_passes: Arc::clone(&loop_passes),
            };
            let handle = self.app.handle().clone();
            let driver = Arc::new(thread::spawn(move || {
                // The mock runtime sends no event for a window that closes before its loop runs,
                // and then never exits.
                wait_until("the loop running", || {
                    driver_side.main.state::<Lifecycle>().phase() == Phase::Running
                });
                driver(&driver_side);
            }));
            let running_driver = Arc::clone(&driver);
            self.app.run_return(move |app, event| {
                match event {
                    RunEvent::MainEventsCleared => {
                        assert!(
                            !running_driver.is_finished(),
                            "the driver ended before the app did"
                        );
                        loop_passes.fetch_add(1, Ordering::SeqCst);
                    }
                    RunEvent::Exit => exited.store(true, Ordering::SeqCst),
                    _ => {}
                }
                on_run_event(app, event);
                show_open_dialogs(&store, &dialogs);
            });
            let driver = Arc::into_inner(driver).expect("the loop dropped its handle");
            if let Err(failure) = driver.join() {
                resume_unwind(failure);
            }
            handle.state::<Lifecycle>().phase()
        }
    }

    fn open_dialog_ids(store: &Store) -> Vec<u32> {
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let messages = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(subscription.messages());
        let StoreMessage::Snapshot { entries, .. } = &messages[0] else {
            panic!("a subscription starts with a snapshot");
        };
        entries
            .iter()
            .filter(|entry| entry.interface == dialogs::INTERFACE)
            .flat_map(|entry| entry.state["open"].as_array().unwrap())
            .map(|dialog| dialog["id"].as_u64().unwrap() as u32)
            .collect()
    }

    /// What the webview does as soon as a dialog opens. It is called where the dialog opens, so
    /// that no stall can use up `SHOWN_WITHIN` in between and let the native dialog ask.
    fn show_open_dialogs(store: &Store, dialogs: &Dialogs) {
        for dialog_id in open_dialog_ids(store) {
            dialogs.shown(dialog_id);
        }
    }

    /// Counts its checks and reads no clock, so a stall of the whole test process costs one check
    /// and not the whole wait.
    fn wait_until(what: &str, done: impl Fn() -> bool) {
        for _ in 0..200 {
            if done() {
                return;
            }
            thread::sleep(Duration::from_millis(50));
        }
        panic!("{what} did not happen");
    }

    struct Driver {
        main: tauri::WebviewWindow<MockRuntime>,
        popout: tauri::WebviewWindow<MockRuntime>,
        on_air: Arc<OnAir>,
        dialogs: Arc<Dialogs>,
        store: Arc<Store>,
        exited: Arc<AtomicBool>,
        loop_passes: Arc<AtomicU32>,
    }

    impl Driver {
        fn open_dialog_ids(&self) -> Vec<u32> {
            open_dialog_ids(&self.store)
        }

        fn wait_for_dialog(&self) -> u32 {
            wait_until("a dialog opening", || !self.open_dialog_ids().is_empty());
            self.open_dialog_ids()[0]
        }

        fn wait_for_exit(&self) {
            wait_until("the app exiting", || self.exited.load(Ordering::SeqCst));
        }

        /// Returns once the loop has handled the message sent before. The pass under way may have
        /// looked for one already, so it takes two.
        fn let_the_loop_run(&self) {
            let handled = self.loop_passes.load(Ordering::SeqCst) + 2;
            wait_until("the loop going on", || {
                self.loop_passes.load(Ordering::SeqCst) >= handled
            });
        }

        /// A cancel lands on the task that waits for the answer, and until then a close is
        /// ignored. Only a request to quit tells when it has, and off air it opens no dialog, so
        /// the stream is off air while this waits.
        fn wait_for_the_cancel(&self) {
            let quit = self.main.state::<QuitConfirmation>();
            self.on_air.set("main", false);
            wait_until("the cancel landing", || {
                matches!(quit.request(), QuitRequest::Proceed)
            });
            self.on_air.set("main", true);
        }
    }

    #[test]
    #[should_panic(expected = "the driver ended before the app did")]
    fn a_driver_that_fails_on_air_fails_its_test() {
        QuittingApp::new().run(|driver| {
            driver.on_air.set("main", true);
            panic!("the driver fails");
        });
    }

    #[test]
    fn closing_the_main_window_off_air_quits_without_asking() {
        let phase = QuittingApp::new().run(|driver| {
            driver.popout.close().unwrap();
            driver.main.close().unwrap();
            driver.wait_for_exit();
            assert_eq!(driver.open_dialog_ids(), Vec::<u32>::new());
        });

        assert_eq!(phase, Phase::Stopped);
    }

    #[test]
    fn closing_the_main_window_on_air_asks_and_cancel_keeps_the_app_running() {
        let phase = QuittingApp::new().run(|driver| {
            driver.on_air.set("main", true);
            driver.main.close().unwrap();
            let dialog_id = driver.wait_for_dialog();

            driver.main.close().unwrap();
            driver.let_the_loop_run();
            assert_eq!(driver.open_dialog_ids(), [dialog_id], "one dialog only");

            assert!(driver.dialogs.answer(dialog_id, "cancel".into()));
            driver.wait_for_the_cancel();
            driver.main.close().unwrap();
            let second_dialog_id = driver.wait_for_dialog();
            assert_ne!(second_dialog_id, dialog_id, "the next quit asks again");
            assert!(!driver.exited.load(Ordering::SeqCst));

            assert!(driver.dialogs.answer(second_dialog_id, "cancel".into()));
            driver.wait_for_the_cancel();
            driver.on_air.set("main", false);
            driver.popout.close().unwrap();
            driver.main.close().unwrap();
            driver.wait_for_exit();
        });

        assert_eq!(phase, Phase::Stopped);
    }

    #[test]
    fn a_reload_cancels_the_quit_and_the_next_close_asks_again() {
        let phase = QuittingApp::new().run(|driver| {
            driver.on_air.set("main", true);
            driver.main.close().unwrap();
            let dialog_id = driver.wait_for_dialog();

            on_main_page_load(driver.main.app_handle(), PageLoadEvent::Started);
            assert_eq!(driver.open_dialog_ids(), Vec::<u32>::new());
            driver.wait_for_the_cancel();
            driver.main.close().unwrap();
            let second_dialog_id = driver.wait_for_dialog();
            assert_ne!(second_dialog_id, dialog_id);

            assert!(driver.dialogs.answer(second_dialog_id, "cancel".into()));
            driver.wait_for_the_cancel();
            driver.on_air.set("main", false);
            driver.popout.close().unwrap();
            driver.main.close().unwrap();
            driver.wait_for_exit();
        });

        assert_eq!(phase, Phase::Stopped);
    }

    #[test]
    fn a_page_that_starts_loading_has_lost_its_dialogs_but_one_that_finished_has_not() {
        let quitting = QuittingApp::new();
        let (dialog_id, mut answer, _) = quitting.dialogs.open(
            Dialog::new("title", "message", "cancel")
                .button("quit", "quit_label")
                .button("cancel", "cancel_label"),
        );

        on_main_page_load(quitting.app.handle(), PageLoadEvent::Finished);
        assert_eq!(
            answer.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        );

        on_main_page_load(quitting.app.handle(), PageLoadEvent::Started);
        assert!(!quitting.dialogs.answer(dialog_id, "quit".into()));
        assert!(answer.blocking_recv().is_err());
    }

    #[test]
    fn asking_to_quit_opens_the_dialog_and_returns_without_waiting_for_it() {
        let quitting = QuittingApp::new();
        quitting.on_air.set("main", true);
        let handle = quitting.app.handle().clone();

        let store = Arc::clone(&quitting.store);
        let dialogs = Arc::clone(&quitting.dialogs);
        let asking = thread::spawn(move || {
            let held_back = hold_back(&handle);
            show_open_dialogs(&store, &dialogs);
            held_back
        });
        wait_until("asking to quit returning", || asking.is_finished());

        assert!(asking.join().unwrap());
        let [dialog_id] = open_dialog_ids(&quitting.store)[..] else {
            panic!("one dialog is open");
        };
        assert!(quitting.dialogs.shown(dialog_id));
        assert!(quitting.dialogs.answer(dialog_id, "cancel".into()));
    }

    #[test]
    fn closing_a_pop_out_window_on_air_never_asks() {
        let phase = QuittingApp::new().run(|driver| {
            driver.on_air.set("main", true);
            driver.popout.close().unwrap();
            driver.let_the_loop_run();
            assert_eq!(driver.open_dialog_ids(), Vec::<u32>::new());

            driver.on_air.set("main", false);
            driver.main.close().unwrap();
            driver.wait_for_exit();
        });

        assert_eq!(phase, Phase::Stopped);
    }

    #[test]
    fn a_window_that_is_gone_takes_its_open_dialogs_with_it() {
        let quitting = QuittingApp::new();
        quitting.on_air.set("main", true);
        let (dialog_id, answer, _) = quitting.dialogs.open(
            Dialog::new("title", "message", "cancel")
                .button("quit", "quit_label")
                .button("cancel", "cancel_label"),
        );
        on_main_window_event(quitting.app.handle(), WindowEvent::Destroyed);

        assert!(!quitting.dialogs.answer(dialog_id, "quit".into()));
        assert!(answer.blocking_recv().is_err());
    }

    /// An app with the Microphone windows `desk` and `headset`. The engine stops when it is dropped.
    #[cfg(debug_assertions)]
    fn app_with_microphones() -> (App<MockRuntime>, RunningEngine) {
        let store = Arc::new(Store::new(1));
        let toasts = Arc::new(Toasts::new(Arc::clone(&store)));
        let devices = TestDevices::with_microphones(&["speakers"], &["desk", "headset"]);
        let audio_engine = devices.engine(&store, &toasts);
        let windows = ["desk", "headset"].map(|name| MicrophoneWindow {
            id: name.to_owned(),
            settings: MicrophoneSettings {
                device_id: Some(devices.id(name)),
                ..MicrophoneSettings::default()
            },
        });
        audio_engine.microphones().follow(windows.to_vec());
        let app = tauri::test::mock_builder()
            .manage(Lifecycle::new())
            .manage(Arc::new(Dialogs::new(store)))
            .manage(Some(Arc::clone(&audio_engine)))
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .expect("mock app builds");
        (app, audio_engine)
    }

    #[test]
    #[cfg(debug_assertions)]
    fn a_page_that_is_gone_leaves_no_microphone_on_air() {
        let (app, audio_engine) = app_with_microphones();
        let (app, microphones) = (app.handle(), audio_engine.microphones());
        // A web process that crashes does the same as these, without an event to fake here.
        let ends: [fn(&AppHandle<MockRuntime>); 2] = [
            |app| on_main_page_load(app, PageLoadEvent::Started),
            |app| on_main_window_event(app, WindowEvent::Destroyed),
        ];

        for end in ends {
            microphones.ptt_down("desk").unwrap();
            microphones.lock_on_air("headset").unwrap();
            on_main_page_load(app, PageLoadEvent::Finished);
            assert_eq!(microphones.on_air(), ["desk", "headset"]);

            end(app);

            assert_eq!(microphones.on_air(), [""; 0]);
        }
    }

    /// The streams go on until the stages before theirs are done, and those can hang for seconds.
    #[test]
    #[cfg(debug_assertions)]
    fn a_quit_takes_every_microphone_off_air_before_its_first_stage() {
        let (app, audio_engine) = app_with_microphones();
        let microphones = Arc::clone(audio_engine.microphones());
        microphones.ptt_down("desk").unwrap();
        microphones.lock_on_air("headset").unwrap();
        let (sender, on_air_in_first_stage) = mpsc::channel();
        app.state::<Lifecycle>()
            .on_shutdown(ShutdownStage::Jobs, "jobs", move || {
                sender.send(microphones.on_air()).unwrap();
            });

        on_run_event(app.handle(), RunEvent::Exit);

        assert_eq!(on_air_in_first_stage.recv().unwrap(), [""; 0]);
    }

    #[test]
    fn the_main_window_opens_in_the_background_colour_of_the_app() {
        let tauri_config: tauri::utils::config::Config =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let main_window = tauri_config
            .app
            .windows
            .iter()
            .find(|window| window.label == MAIN_WINDOW)
            .expect("tauri.conf.json has no main window");
        let theme = include_str!("../../../../sdk/js/components/src/theme.css");
        let background_hex = theme
            .lines()
            .find_map(|line| line.trim().strip_prefix("--color-primary-950:"))
            .expect("theme.css has no --color-primary-950")
            .trim()
            .trim_end_matches(';');

        assert_eq!(
            main_window.background_color,
            Some(background_hex.parse().unwrap())
        );
    }

    #[test]
    fn only_a_debug_build_with_the_switch_at_1_starts_in_the_background() {
        let set_to = |text: &str| Some(OsString::from(text));

        assert!(switch_is_on(true, set_to("1")));
        assert!(!switch_is_on(true, set_to("0")));
        assert!(!switch_is_on(true, set_to("")));
        assert!(!switch_is_on(true, set_to("yes")));
        assert!(!switch_is_on(true, None));
        assert!(!switch_is_on(false, set_to("1")));
    }

    #[test]
    fn only_a_webview2_failure_that_takes_the_main_page_closes_the_dialogs() {
        let kinds = [
            ("browser process exited", 0, true),
            ("render process exited", 1, true),
            ("render process unresponsive", 2, false),
            ("frame render process exited", 3, false),
            ("utility process exited", 4, false),
            ("sandbox helper process exited", 5, false),
            ("GPU process exited", 6, false),
            ("PPAPI plugin process exited", 7, false),
            ("PPAPI broker process exited", 8, false),
            ("unknown process exited", 9, false),
        ];
        for (name, failed_kind, takes_the_page) in kinds {
            assert_eq!(
                webview2_failure::takes_the_page_with_it(failed_kind),
                takes_the_page,
                "{name}"
            );
        }
        assert!(!webview2_failure::takes_the_page_with_it(10));
    }
}
