//! The app's side of single instance, see `streamline_core::single_instance`: the first launch of
//! a data folder keeps it, a later one hands over its arguments, and the main window comes to the
//! front. The arguments go to `check` on a thread of their own, after the second launch has its
//! confirmation.

use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use rfd::{MessageButtons, MessageDialog, MessageDialogResult, MessageLevel};
use streamline_core::launch::LaunchIntake;
use streamline_core::lifecycle::{Lifecycle, ShutdownStage};
use streamline_core::paths::AppPaths;
use streamline_core::single_instance::{
    self, Claim, ClaimError, EndError, Ended, Handover, Instance, NotAnswering, WaitingForTheWindow,
};
use tauri::{AppHandle, Manager, Runtime};

use crate::lifecycle::{self, MAIN_WINDOW};
use crate::ui_messages;

/// How long a message box stays before the launch exits anyway. A scheduled task, an SSH session
/// or CI that started the launch doesn't wait for a click nobody can give, and on Linux GTK may
/// never come up on a display that doesn't work.
const MESSAGE_STAYS: Duration = Duration::from_secs(60);

/// How long the exit gets once the last stage of the shutdown is over.
const EXIT_TAKES: Duration = Duration::from_secs(5);

/// Runs first in `main`, before anything in the data folder is opened. A launch that finds the app
/// running on the folder ends here, the process exit included: with 0 when the arguments are
/// handed over, and with 1 when the app doesn't take them. When the app or its window hangs, the
/// user can end the app in a message box, and then the launch starts again.
pub fn claim_data_folder(paths: &AppPaths) -> Arc<Instance> {
    let handover = Handover::of_this_process();
    match single_instance::claim(paths.root(), &handover) {
        Ok(Claim::First(instance)) => Arc::new(instance),
        Ok(Claim::HandedOver) => exit_handed_over(),
        Ok(Claim::WindowHangs(app)) => {
            eprintln!(
                "Streamline is already running on this data folder and has the arguments, but its \
                 window does not answer"
            );
            end_and_start_again(app, paths.root(), &handover, |texts| &texts.window_hangs);
            std::process::exit(0);
        }
        Err(err) => {
            eprintln!("{err}");
            if let ClaimError::NotAnswering(app) = err {
                end_and_start_again(app, paths.root(), &handover, |texts| &texts.not_answering);
            }
            std::process::exit(1);
        }
    }
}

/// Only comes back when the app is left alone.
fn end_and_start_again(
    app: NotAnswering,
    root: &Path,
    handover: &Handover,
    question: impl FnOnce(&Texts) -> &String,
) {
    let texts = Texts::of_the_user();
    let ask = || {
        let answer = show_message(MessageLevel::Warning, question(&texts), texts.buttons());
        texts.says_to_end_it(&answer)
    };
    let Some(ended) = end_if_the_user_says_so(has_a_user(), ask, || app.end(root, handover)) else {
        return;
    };
    let problem = match ended {
        Ok(Ended::Answered) => exit_handed_over(),
        Ok(Ended::Gone) => {
            eprintln!("cannot start again: {}", start_again());
            &texts.cannot_start
        }
        Err(err) => {
            eprintln!("{err}");
            &texts.cannot_end
        }
    };
    show_message(MessageLevel::Error, problem, MessageButtons::Ok);
    std::process::exit(1);
}

fn exit_handed_over() -> ! {
    eprintln!("Streamline is already running on this data folder, its window comes to the front");
    std::process::exit(0);
}

/// Without a user who can answer, nothing is asked and nothing is ended.
fn end_if_the_user_says_so(
    has_a_user: bool,
    ask: impl FnOnce() -> bool,
    end: impl FnOnce() -> Result<Ended, EndError>,
) -> Option<Result<Ended, EndError>> {
    (has_a_user && ask()).then(end)
}

/// False when an agent starts the app in the background, and when there is no display to show a
/// message box on: then nobody reads it, and the launch would wait for them.
fn has_a_user() -> bool {
    !lifecycle::starts_in_background() && has_display()
}

/// Starts the app anew, with the same arguments. The message box leaves things behind that the app
/// can't start with in the same process: a GTK that belongs to another thread on Linux, and an
/// application object that isn't Tauri's on macOS. Only returns when it fails.
fn start_again() -> io::Error {
    let program = match std::env::current_exe() {
        Ok(program) => program,
        Err(err) => return err,
    };
    let mut command = Command::new(program_to_start(program));
    command.args(std::env::args_os().skip(1));
    // The process stays the same one, so a terminal or a service that started it keeps it.
    #[cfg(target_os = "linux")]
    return std::os::unix::process::CommandExt::exec(&mut command);
    #[cfg(not(target_os = "linux"))]
    match command.spawn() {
        Ok(_) => std::process::exit(0),
        Err(err) => err,
    }
}

/// Linux puts ` (deleted)` after the path of a program whose file is gone. After an update there is
/// a new file at that path, and that is the one to start.
fn program_to_start(running: PathBuf) -> PathBuf {
    #[cfg(target_os = "linux")]
    {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let updated = running
            .as_os_str()
            .as_bytes()
            .strip_suffix(b" (deleted)")
            .map(|path| Path::new(OsStr::from_bytes(path)))
            .filter(|path| path.is_file() && !running.exists());
        if let Some(updated) = updated {
            return updated.to_owned();
        }
    }
    running
}

#[derive(Debug)]
struct Texts {
    not_answering: String,
    window_hangs: String,
    end: String,
    cancel: String,
    cannot_end: String,
    cannot_start: String,
}

impl Texts {
    /// `preferred` is the user's languages, best first.
    fn in_language(preferred: &[String]) -> Self {
        let text = |key| ui_messages::text(preferred, key);
        Self {
            not_answering: text("already_running_not_answering"),
            window_hangs: text("already_running_window_hangs"),
            end: text("already_running_end"),
            cancel: text("already_running_cancel"),
            cannot_end: text("already_running_cannot_end"),
            cannot_start: text("already_running_cannot_start"),
        }
    }

    fn of_the_user() -> Self {
        Self::in_language(&sys_locale::get_locales().collect::<Vec<_>>())
    }

    /// The first button is the default one on every OS, so that is Cancel: a key the user meant
    /// for another window doesn't end a broadcast. Closing the box is no choice for a button.
    fn buttons(&self) -> MessageButtons {
        MessageButtons::OkCancelCustom(self.cancel.clone(), self.end.clone())
    }

    fn says_to_end_it(&self, answer: &MessageDialogResult) -> bool {
        *answer == MessageDialogResult::Custom(self.end.clone())
    }
}

/// The message box is the host's own, as there is no window or webview yet. A launch from a
/// double-click has no console, so the line on stderr is not seen.
fn show_message(
    level: MessageLevel,
    message: &str,
    buttons: MessageButtons,
) -> MessageDialogResult {
    let message_box = MessageDialog::new()
        .set_level(level)
        .set_title("Streamline")
        .set_description(message)
        .set_buttons(buttons);
    show_for_at_most(
        MESSAGE_STAYS,
        || message_box.show(),
        || std::process::exit(1),
    )
}

/// Calls `give_up` when `show` takes longer than `stays`. `show` runs on this thread, as macOS
/// wants a message box on the main thread.
fn show_for_at_most<T>(
    stays: Duration,
    show: impl FnOnce() -> T,
    give_up: impl FnOnce() + Send + 'static,
) -> T {
    let (showing, shown) = mpsc::channel::<()>();
    thread::spawn(move || {
        if shown.recv_timeout(stays) == Err(RecvTimeoutError::Timeout) {
            give_up();
        }
    });
    let answer = show();
    drop(showing);
    answer
}

fn has_display() -> bool {
    !cfg!(target_os = "linux")
        || ["DISPLAY", "WAYLAND_DISPLAY"]
            .iter()
            .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
}

/// Starts taking the arguments of later launches, and stops at the start of the shutdown. The
/// data folder stays locked until the process is gone. A launch, or the system, can also ask the
/// app to stop: it then quits in order, and doesn't ask the user about being on air. When it can't
/// quit, because its main thread hangs, it is ended after `stops_within`.
pub fn listen<R: Runtime>(
    instance: &Arc<Instance>,
    app: &AppHandle<R>,
    check: impl Fn(Handover) + Send + 'static,
) -> io::Result<()> {
    let intake = LaunchIntake::start(check)?;
    let app_handle = app.clone();
    if let Err(err) = instance.listen(
        move |handover| intake.push(handover),
        move |waiting| bring_to_front(&app_handle, waiting),
    ) {
        tracing::warn!(%err, "later launches cannot reach this app");
    }
    let app_handle = app.clone();
    single_instance::on_stop_request(stops_within(), move || {
        tracing::info!("asked to stop, quitting");
        app_handle.exit(0);
    })?;
    app.state::<Lifecycle>()
        .on_shutdown(ShutdownStage::Jobs, "single instance", {
            let instance = Arc::clone(instance);
            move || instance.stop_listening()
        });
    Ok(())
}

/// The longest an app takes that quits in order.
fn stops_within() -> Duration {
    ShutdownStage::ALL
        .into_iter()
        .map(ShutdownStage::timeout)
        .sum::<Duration>()
        + EXIT_TAKES
}

/// A window manager may only mark the window as wanting attention: Wayland compositors, and
/// KWin's focus stealing prevention, give the focus to an app only when the user's last input was
/// to it. An app an agent started in the background never asks, but its main thread still answers.
fn bring_to_front<R: Runtime>(app: &AppHandle<R>, waiting: WaitingForTheWindow) {
    let app_handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        if !lifecycle::starts_in_background()
            && let Some(window) = app_handle.get_webview_window(MAIN_WINDOW)
        {
            let _ = window.unminimize();
            let _ = window.show();
            let _ = window.set_focus();
        }
        waiting.window_is_shown();
    });
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::fs::TryLockError;
    use std::sync::mpsc;
    use std::thread;
    use std::time::{Duration, Instant};

    use streamline_core::launch::LaunchRequests;
    use streamline_core::lifecycle::Lifecycle;
    use streamline_core::single_instance::{self, Claim, ENDPOINT_FILE, Handover, LOCK_FILE};
    use tauri::Manager;
    use tauri::test::MockRuntime;

    use super::*;

    const PROMPTLY: Duration = Duration::from_secs(1);

    struct RunningApp {
        app: tauri::App<MockRuntime>,
        instance: Arc<Instance>,
        folder: tempfile::TempDir,
    }

    impl RunningApp {
        fn start(check: impl Fn(Handover) + Send + 'static) -> Self {
            let running = Self::before_it_listens();
            listen(&running.instance, running.app.handle(), check).unwrap();
            running
        }

        fn before_it_listens() -> Self {
            let folder = tempfile::tempdir().unwrap();
            let app = tauri::test::mock_builder()
                .manage(Lifecycle::new())
                .build(tauri::test::mock_context(tauri::test::noop_assets()))
                .expect("mock app builds");
            let instance = match single_instance::claim(folder.path(), &Handover::of_this_process())
                .unwrap()
            {
                Claim::First(instance) => Arc::new(instance),
                _ => panic!("the folder was empty"),
            };
            Self {
                app,
                instance,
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
    fn every_locale_has_the_texts_of_the_message_boxes() {
        for (locale, _) in crate::ui_messages::MESSAGE_FILES {
            let texts = Texts::in_language(&languages(&[locale]));

            for text in [
                &texts.not_answering,
                &texts.window_hangs,
                &texts.end,
                &texts.cancel,
                &texts.cannot_end,
                &texts.cannot_start,
            ] {
                assert!(!text.is_empty(), "{locale}");
                assert!(!text.contains('{'), "{locale}: {text}");
            }
        }
    }

    #[test]
    fn the_message_is_in_the_language_of_the_user_and_says_what_stops() {
        let english = Texts::in_language(&languages(&["en-US"]));
        let dutch = Texts::in_language(&languages(&["nl-NL"]));

        assert_eq!(
            [
                english.not_answering,
                english.window_hangs,
                english.end,
                english.cancel
            ],
            [
                "Streamline is already running, but this launch can't reach it. It may still be working normally, so look for its window first. If you end it, what is on air stops.",
                "Streamline is already running, but its window doesn't answer. The stream may still be on air. If you end Streamline, the stream stops.",
                "End it and start again",
                "Cancel"
            ]
        );
        assert_eq!(
            [
                dutch.not_answering,
                dutch.window_hangs,
                dutch.end,
                dutch.cancel
            ],
            [
                "Streamline draait al, maar is van hieruit niet te bereiken. Misschien werkt het nog gewoon, dus zoek eerst het venster ervan. Als je het afsluit, stopt wat wordt uitgezonden.",
                "Streamline draait al, maar het venster reageert niet. Misschien wordt er nog uitgezonden. Als je Streamline afsluit, stopt de uitzending.",
                "Afsluiten en opnieuw starten",
                "Annuleren"
            ]
        );
    }

    #[test]
    fn cancel_is_the_default_button_and_only_the_other_one_ends_the_app() {
        let texts = Texts::in_language(&languages(&["en"]));

        let MessageButtons::OkCancelCustom(first, second) = texts.buttons() else {
            panic!("the message box has other buttons");
        };
        let answers = |answer| texts.says_to_end_it(&answer);

        assert_eq!([&first, &second], ["Cancel", "End it and start again"]);
        assert!(answers(MessageDialogResult::Custom(second)));
        assert!(!answers(MessageDialogResult::Custom(first)));
        assert!(!answers(MessageDialogResult::Cancel), "the box was closed");
        assert!(!answers(MessageDialogResult::Ok));
    }

    #[test]
    fn a_launch_without_a_user_asks_nothing_and_ends_nothing() {
        let ended = end_if_the_user_says_so(
            false,
            || panic!("nobody can answer"),
            || panic!("nobody said so"),
        );

        assert!(ended.is_none());
    }

    #[test]
    fn a_user_who_cancels_ends_nothing() {
        let ended = end_if_the_user_says_so(true, || false, || panic!("the user cancelled"));

        assert!(ended.is_none());
    }

    #[test]
    fn a_user_who_says_so_ends_the_app() {
        let ended = end_if_the_user_says_so(true, || true, || Ok(Ended::Gone));

        assert!(matches!(ended, Some(Ok(Ended::Gone))));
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

    /// Otherwise the launch would exit halfway through ending the app.
    #[test]
    fn the_time_limit_of_a_message_box_ends_with_the_answer() {
        let (gave_up_sender, gave_up) = mpsc::channel::<()>();

        let answer = show_for_at_most(
            Duration::from_millis(50),
            || "end it",
            move || {
                let _ = gave_up_sender.send(());
            },
        );

        assert_eq!(answer, "end it");
        assert_eq!(
            gave_up.recv_timeout(Duration::from_secs(5)),
            Err(RecvTimeoutError::Disconnected),
            "the limit still ran"
        );
    }

    #[test]
    fn an_app_that_is_asked_to_stop_gets_time_for_every_stage_of_the_shutdown() {
        assert_eq!(stops_within(), Duration::from_secs(22) + EXIT_TAKES);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_program_that_was_replaced_starts_from_its_new_file() {
        let folder = tempfile::tempdir().unwrap();
        let program = folder.path().join("streamline");
        let named_by_linux = folder.path().join("streamline (deleted)");

        assert_eq!(program_to_start(program.clone()), program);
        assert_eq!(
            program_to_start(named_by_linux.clone()),
            named_by_linux,
            "there is no new file"
        );

        std::fs::write(&program, "").unwrap();
        assert_eq!(program_to_start(named_by_linux.clone()), program);

        std::fs::write(&named_by_linux, "").unwrap();
        assert_eq!(
            program_to_start(named_by_linux.clone()),
            named_by_linux,
            "that is its real name"
        );
    }

    #[test]
    fn an_app_starts_when_its_endpoint_file_cannot_be_written() {
        let running = RunningApp::before_it_listens();
        std::fs::create_dir(running.folder.path().join(ENDPOINT_FILE)).unwrap();

        let listening = listen(&running.instance, running.app.handle(), |_| {});

        assert!(listening.is_ok(), "{listening:?}");
        let lock = std::fs::File::open(running.folder.path().join(LOCK_FILE)).unwrap();
        assert!(
            matches!(lock.try_lock(), Err(TryLockError::WouldBlock)),
            "another launch can have the folder"
        );
    }

    #[test]
    fn the_start_of_the_shutdown_ends_the_listening() {
        let running = RunningApp::start(|_| {});
        assert!(running.folder.path().join(ENDPOINT_FILE).exists());

        running.app.state::<Lifecycle>().shutdown();

        assert!(!running.folder.path().join(ENDPOINT_FILE).exists());
    }
}
