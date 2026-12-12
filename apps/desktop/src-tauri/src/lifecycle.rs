use std::error::Error;

use streamline_core::lifecycle::Lifecycle;
use streamline_core::paths::AppPaths;
use tauri::{App, AppHandle, Manager, RunEvent, Runtime, WebviewWindowBuilder};

/// Opens the main window with its webview storage under the app paths, so a dev data dir
/// override isolates WebKit too.
pub fn start<R: Runtime>(app: &mut App<R>) -> Result<(), Box<dyn Error>> {
    let window_config = app
        .config()
        .app
        .windows
        .iter()
        .find(|window| window.label == "main")
        .ok_or("tauri.conf.json has no main window")?;
    WebviewWindowBuilder::from_config(app, window_config)?
        .data_directory(app.state::<AppPaths>().webview())
        .build()?;
    Ok(())
}

/// Runs on the main thread, so it only flips the phase. Shutdown waits for the event loop to
/// end: by then no window is left to freeze, and every stage has a timeout, so it returns.
pub fn on_run_event<R: Runtime>(app: &AppHandle<R>, event: RunEvent) {
    match event {
        RunEvent::Ready => app.state::<Lifecycle>().mark_ready(),
        RunEvent::Exit => app.state::<Lifecycle>().shutdown(),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use streamline_core::lifecycle::{Phase, ShutdownStage};

    #[test]
    fn ready_and_exit_drive_the_lifecycle() {
        let app = tauri::test::mock_builder()
            .manage(Lifecycle::new())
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
}
