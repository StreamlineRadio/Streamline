//! The app's side of single instance, see `streamline_core::single_instance`: the first launch of
//! a data folder keeps it, a later one hands over its arguments, which land in `LaunchRequests`,
//! and the main window comes to the front.

use std::io;
use std::sync::Arc;

use streamline_core::launch::LaunchRequests;
use streamline_core::lifecycle::{Lifecycle, ShutdownStage};
use streamline_core::paths::AppPaths;
use streamline_core::single_instance::{self, Claim, Handover, Instance};
use tauri::{AppHandle, Manager, Runtime};

use crate::lifecycle::{self, MAIN_WINDOW};

/// Runs first in `main`, before anything in the data folder is opened. A launch that finds the app
/// running on the folder ends here, the process exit included: with 0 when the arguments are
/// handed over, and with 1 when the app doesn't take them.
pub fn claim_data_folder(paths: &AppPaths) -> Arc<Instance> {
    match single_instance::claim(paths.root(), &Handover::of_this_process()) {
        Ok(Claim::First(instance)) => Arc::new(instance),
        Ok(Claim::HandedOver) => {
            eprintln!(
                "Streamline is already running on this data folder, its window comes to the front"
            );
            std::process::exit(0);
        }
        Err(err) => {
            eprintln!("{err}");
            std::process::exit(1);
        }
    }
}

/// Starts taking the arguments of later launches, and stops at the start of the shutdown. The
/// data folder stays locked until the process is gone.
pub fn listen<R: Runtime>(
    instance: &Arc<Instance>,
    app: &AppHandle<R>,
    requests: &Arc<LaunchRequests>,
) -> io::Result<()> {
    let app_handle = app.clone();
    let requests = Arc::clone(requests);
    instance.listen(move |handover| {
        requests.receive(&handover);
        bring_to_front(&app_handle);
    })?;
    app.state::<Lifecycle>()
        .on_shutdown(ShutdownStage::Jobs, "single instance", {
            let instance = Arc::clone(instance);
            move || instance.stop_listening()
        });
    Ok(())
}

/// A window manager may only mark the window as wanting attention: Wayland compositors, and
/// KWin's focus stealing prevention, give the focus to an app only when the user's last input was
/// to it. An app an agent started in the background never asks.
fn bring_to_front<R: Runtime>(app: &AppHandle<R>) {
    if lifecycle::starts_in_background() {
        return;
    }
    let app_handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(window) = app_handle.get_webview_window(MAIN_WINDOW) {
            let _ = window.unminimize();
            let _ = window.show();
            let _ = window.set_focus();
        }
    });
}

#[cfg(test)]
mod tests {
    use streamline_core::lifecycle::Lifecycle;
    use streamline_core::single_instance::{self, Claim, ENDPOINT_FILE, Handover};
    use tauri::Manager;
    use tauri::test::MockRuntime;

    use super::*;

    struct RunningApp {
        app: tauri::App<MockRuntime>,
        _instance: Arc<Instance>,
        requests: Arc<LaunchRequests>,
        folder: tempfile::TempDir,
    }

    impl RunningApp {
        fn start() -> Self {
            let folder = tempfile::tempdir().unwrap();
            let app = tauri::test::mock_builder()
                .manage(Lifecycle::new())
                .build(tauri::test::mock_context(tauri::test::noop_assets()))
                .expect("mock app builds");
            let instance = match single_instance::claim(folder.path(), &Handover::of_this_process())
                .unwrap()
            {
                Claim::First(instance) => Arc::new(instance),
                Claim::HandedOver => panic!("the folder was empty"),
            };
            let requests = Arc::new(LaunchRequests::default());
            listen(&instance, app.handle(), &requests).unwrap();
            Self {
                app,
                _instance: instance,
                requests,
                folder,
            }
        }
    }

    #[test]
    fn what_a_second_launch_hands_over_lands_in_the_launch_requests() {
        let running = RunningApp::start();
        let second_launch = Handover {
            arguments: vec![
                "streamline".to_owned(),
                "streamline://add-repo?url=https://example.com/index.json".to_owned(),
                "--not-a-file".to_owned(),
            ],
            working_dir: running.folder.path().to_string_lossy().into_owned(),
        };

        let claim = single_instance::claim(running.folder.path(), &second_launch).unwrap();

        assert!(matches!(claim, Claim::HandedOver));
        let pending = running.requests.pending();
        assert_eq!(pending.len(), 1);
        assert_eq!(
            pending[0].links,
            ["streamline://add-repo?url=https://example.com/index.json"]
        );
        assert!(pending[0].files.is_empty());
    }

    #[test]
    fn the_start_of_the_shutdown_ends_the_listening() {
        let running = RunningApp::start();
        assert!(running.folder.path().join(ENDPOINT_FILE).exists());

        running.app.state::<Lifecycle>().shutdown();

        assert!(!running.folder.path().join(ENDPOINT_FILE).exists());
    }
}
