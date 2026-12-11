use streamline_core::lifecycle::Lifecycle;
use tauri::{AppHandle, Manager, RunEvent, Runtime};

/// Runs on the main thread, so it only flips the phase. Shutdown waits for the event loop to
/// end: by then no window is left to freeze.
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
            .on_shutdown(ShutdownStage::Db, move || {
                hook_flag.store(true, Ordering::SeqCst)
            });

        on_run_event(handle, RunEvent::Ready);
        assert_eq!(handle.state::<Lifecycle>().phase(), Phase::Running);

        on_run_event(handle, RunEvent::Exit);
        assert_eq!(handle.state::<Lifecycle>().phase(), Phase::Stopped);
        assert!(hook_ran.load(Ordering::SeqCst));
    }
}
