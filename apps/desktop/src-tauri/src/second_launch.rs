//! The app's side of single instance, see `streamline_core::single_instance`: the first launch of
//! a data folder keeps it, a later one hands over its arguments, and the main window comes to the
//! front. The arguments go to `check` on a thread of their own, after the second launch has its
//! confirmation.

use std::io;
use std::sync::Arc;

use streamline_core::launch::LaunchIntake;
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
    check: impl Fn(Handover) + Send + 'static,
) -> io::Result<()> {
    let app_handle = app.clone();
    let intake = LaunchIntake::start(check)?;
    instance.listen(move |handover| {
        bring_to_front(&app_handle);
        intake.push(handover);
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
    use std::sync::mpsc;
    use std::thread;
    use std::time::{Duration, Instant};

    use streamline_core::launch::LaunchRequests;
    use streamline_core::lifecycle::Lifecycle;
    use streamline_core::single_instance::{self, Claim, ENDPOINT_FILE, Handover};
    use tauri::Manager;
    use tauri::test::MockRuntime;

    use super::*;

    const PROMPTLY: Duration = Duration::from_secs(1);

    struct RunningApp {
        app: tauri::App<MockRuntime>,
        _instance: Arc<Instance>,
        folder: tempfile::TempDir,
    }

    impl RunningApp {
        fn start(check: impl Fn(Handover) + Send + 'static) -> Self {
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
            listen(&instance, app.handle(), check).unwrap();
            Self {
                app,
                _instance: instance,
                folder,
            }
        }

        fn second_launch(&self, arguments: &[&str]) -> Claim {
            let second_launch = Handover {
                arguments: arguments
                    .iter()
                    .map(|argument| (*argument).to_owned())
                    .collect(),
                working_dir: self.folder.path().to_string_lossy().into_owned(),
            };
            single_instance::claim(self.folder.path(), &second_launch).unwrap()
        }
    }

    #[test]
    fn what_a_second_launch_hands_over_lands_in_the_launch_requests() {
        let requests = Arc::new(LaunchRequests::default());
        let running = RunningApp::start({
            let requests = Arc::clone(&requests);
            move |handover| requests.receive(&handover)
        });

        let claim = running.second_launch(&[
            "streamline",
            "streamline://add-repo?url=https://example.com/index.json",
            "--not-a-file",
        ]);

        assert!(matches!(claim, Claim::HandedOver));
        let started = Instant::now();
        while requests.pending().is_empty() {
            assert!(started.elapsed() < Duration::from_secs(5), "nothing landed");
            thread::sleep(Duration::from_millis(10));
        }
        let pending = requests.pending();
        assert_eq!(pending.len(), 1);
        assert_eq!(
            pending[0].links,
            ["streamline://add-repo?url=https://example.com/index.json"]
        );
        assert!(pending[0].files.is_empty());
    }

    #[test]
    fn a_check_that_hangs_holds_up_neither_the_second_launch_nor_the_shutdown() {
        let (release, released) = mpsc::channel::<()>();
        let (holding_sender, holding) = mpsc::channel();
        let running = RunningApp::start(move |_| {
            let _ = holding_sender.send(());
            let _ = released.recv_timeout(Duration::from_secs(5));
        });
        assert!(matches!(
            running.second_launch(&["streamline", "a.wav"]),
            Claim::HandedOver
        ));
        holding.recv_timeout(Duration::from_secs(5)).unwrap();

        let started = Instant::now();
        let claim = running.second_launch(&["streamline", "b.wav"]);
        running.app.state::<Lifecycle>().shutdown();

        assert!(matches!(claim, Claim::HandedOver));
        assert!(
            started.elapsed() < PROMPTLY,
            "something waited for the check"
        );
        let _ = release.send(());
    }

    #[test]
    fn the_start_of_the_shutdown_ends_the_listening() {
        let running = RunningApp::start(|_| {});
        assert!(running.folder.path().join(ENDPOINT_FILE).exists());

        running.app.state::<Lifecycle>().shutdown();

        assert!(!running.folder.path().join(ENDPOINT_FILE).exists());
    }
}
