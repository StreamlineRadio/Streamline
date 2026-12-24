//! The app's side of single instance, see `streamline_core::single_instance`: the first launch of
//! a data folder keeps it, a later one hands over its arguments, and the main window comes to the
//! front. The arguments go to `check` on a thread of their own, after the second launch has its
//! confirmation.

use std::io;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use rfd::{MessageButtons, MessageDialog, MessageLevel};
use streamline_core::launch::LaunchIntake;
use streamline_core::lifecycle::{Lifecycle, ShutdownStage};
use streamline_core::paths::AppPaths;
use streamline_core::single_instance::{self, Claim, ClaimError, Handover, Instance};
use tauri::{AppHandle, Manager, Runtime};

use crate::lifecycle::{self, MAIN_WINDOW};
use crate::ui_messages;

const NOT_ANSWERING_KEY: &str = "already_running_not_answering";

/// How long the message box stays before the launch exits anyway. A scheduled task, an SSH session
/// or CI that started the launch doesn't wait for a click nobody can give, and on Linux GTK may
/// never come up on a display that doesn't work.
const MESSAGE_STAYS: Duration = Duration::from_secs(60);

/// Runs first in `main`, before anything in the data folder is opened. A launch that finds the app
/// running on the folder ends here, the process exit included: with 0 when the arguments are
/// handed over, and with 1 when the app doesn't take them, which is also said in a message box.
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
            if matches!(err, ClaimError::NotAnswering) {
                tell_the_user_the_app_does_not_answer(
                    &sys_locale::get_locales().collect::<Vec<_>>(),
                );
            }
            std::process::exit(1);
        }
    }
}

/// `preferred` is the user's languages, best first.
fn not_answering_message(preferred: &[String]) -> String {
    ui_messages::text(preferred, NOT_ANSWERING_KEY)
}

/// A launch from a double-click has no console, so the line on stderr is not seen. The message box
/// is the host's own, as there is no window or webview yet. It stays out when an agent starts the
/// app in the background, and when there is no display to show it on: then nobody reads it, and
/// the launch would wait for them.
fn tell_the_user_the_app_does_not_answer(preferred: &[String]) {
    if lifecycle::starts_in_background() || !has_display() {
        return;
    }
    let message = not_answering_message(preferred);
    show_for_at_most(
        MESSAGE_STAYS,
        || show_message(&message),
        || std::process::exit(1),
    );
}

/// Calls `give_up` once `stays` is over, however long `show` takes. `show` runs on this thread,
/// as macOS wants a message box on the main thread.
fn show_for_at_most(stays: Duration, show: impl FnOnce(), give_up: impl FnOnce() + Send + 'static) {
    thread::spawn(move || {
        thread::sleep(stays);
        give_up();
    });
    show();
}

fn show_message(message: &str) {
    MessageDialog::new()
        .set_level(MessageLevel::Error)
        .set_title("Streamline")
        .set_description(message)
        .set_buttons(MessageButtons::Ok)
        .show();
}

fn has_display() -> bool {
    !cfg!(target_os = "linux")
        || ["DISPLAY", "WAYLAND_DISPLAY"]
            .iter()
            .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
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
    use std::ffi::OsString;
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
                arguments: arguments.iter().map(OsString::from).collect(),
                working_dir: self.folder.path().into(),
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

    fn languages(tags: &[&str]) -> Vec<String> {
        tags.iter().map(|tag| (*tag).to_owned()).collect()
    }

    #[test]
    fn every_locale_has_the_message_for_an_app_that_does_not_answer() {
        for (locale, _) in crate::ui_messages::MESSAGE_FILES {
            let message = not_answering_message(&languages(&[locale]));

            assert!(!message.is_empty(), "{locale}");
            assert!(!message.contains('{'), "{locale}: {message}");
        }
    }

    #[test]
    fn the_message_is_in_the_language_of_the_user() {
        assert_eq!(
            not_answering_message(&languages(&["en-US"])),
            "Streamline is already running, but it doesn't answer. End it in the task manager and start Streamline again."
        );
        assert_eq!(
            not_answering_message(&languages(&["nl-NL"])),
            "Streamline draait al, maar reageert niet. Sluit het af in de taakbeheerder en start Streamline opnieuw."
        );
    }

    #[test]
    fn a_message_box_that_stays_too_long_ends_the_launch_on_every_os() {
        let (release, released) = mpsc::channel::<()>();
        let (gave_up_sender, gave_up) = mpsc::channel();
        let showing = thread::spawn(move || {
            show_for_at_most(
                Duration::from_millis(100),
                move || {
                    let _ = released.recv_timeout(Duration::from_secs(5));
                },
                move || {
                    let _ = gave_up_sender.send(());
                },
            );
        });

        let result = gave_up.recv_timeout(Duration::from_secs(2));

        let _ = release.send(());
        showing.join().unwrap();
        result.expect("the launch did not give up while the box was shown");
    }

    #[test]
    fn the_start_of_the_shutdown_ends_the_listening() {
        let running = RunningApp::start(|_| {});
        assert!(running.folder.path().join(ENDPOINT_FILE).exists());

        running.app.state::<Lifecycle>().shutdown();

        assert!(!running.folder.path().join(ENDPOINT_FILE).exists());
    }
}
