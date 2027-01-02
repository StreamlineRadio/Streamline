//! Quitting while on air asks first. The question is a webview dialog, so the audio, encode and
//! network threads, and the stream itself, run on while it is open. When the webview does not
//! show it, a native dialog asks instead, and the question is just as async.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::sync::oneshot;
use tokio::time::timeout;

use crate::dialogs::{Dialog, DialogAnswer, DialogId, DialogShown, Dialogs};
use crate::onair::OnAir;

/// The choices of the quit dialog's buttons.
pub const QUIT: &str = "quit";
pub const CANCEL: &str = "cancel";

/// The Paraglide message keys of the quit dialog.
pub const TITLE_KEY: &str = "quit_on_air_title";
pub const MESSAGE_KEY: &str = "quit_on_air_message";
pub const QUIT_KEY: &str = "quit_on_air_quit";
pub const CANCEL_KEY: &str = "quit_on_air_cancel";

/// How long the webview has to say it shows the dialog before a native one asks instead: its
/// page may have crashed, or never subscribed to the store.
pub const SHOWN_WITHIN: Duration = Duration::from_secs(3);

/// What to do with a request to quit: closing the main window, or the app's own quit.
pub enum QuitRequest {
    /// Not on air: quit now.
    Proceed,
    /// A dialog is already open, or a confirmed quit is under way: do nothing.
    Ignore,
    /// On air: hold the quit back and wait for the user's answer.
    Ask(Question),
}

pub struct Question {
    dialog_id: DialogId,
    answer: DialogAnswer,
    shown: DialogShown,
    dialogs: Arc<Dialogs>,
    asking: Arc<AtomicBool>,
}

impl Question {
    /// True when the user picked Quit. Anything else, including a dialog that closed without an
    /// answer, cancels the quit and lets the next request ask again.
    ///
    /// The webview has `shown_within` to say it shows the dialog. If it doesn't, the dialog is
    /// closed and `ask_natively` asks instead: it must show a dialog without waiting for it, and
    /// resolve to whether the user picked Quit.
    pub async fn confirmed(
        mut self,
        shown_within: Duration,
        ask_natively: impl FnOnce() -> oneshot::Receiver<bool>,
    ) -> bool {
        let confirmed = match timeout(shown_within, &mut self.shown).await {
            // The report and the answer are separate commands, and can land in either order. The
            // report may also fail. Closing the dialog ends both waits, so that still cancels.
            Ok(_) => matches!(self.answer.await.as_deref(), Ok(QUIT)),
            Err(_) => {
                tracing::warn!(
                    ?shown_within,
                    "the webview did not show the quit dialog, asking natively"
                );
                self.dialogs.close(self.dialog_id);
                ask_natively().await.unwrap_or(false)
            }
        };
        if !confirmed {
            self.asking.store(false, Ordering::Release);
        }
        confirmed
    }
}

pub struct QuitConfirmation {
    on_air: Arc<OnAir>,
    dialogs: Arc<Dialogs>,
    asking: Arc<AtomicBool>,
}

impl QuitConfirmation {
    pub fn new(on_air: Arc<OnAir>, dialogs: Arc<Dialogs>) -> Self {
        Self {
            on_air,
            dialogs,
            asking: Arc::default(),
        }
    }

    /// Never waits: it opens the dialog and returns, so it is safe on the main thread.
    pub fn request(&self) -> QuitRequest {
        if self.asking.load(Ordering::Acquire) {
            return QuitRequest::Ignore;
        }
        if !self.on_air.is_on_air() {
            return QuitRequest::Proceed;
        }
        if self.asking.swap(true, Ordering::AcqRel) {
            return QuitRequest::Ignore;
        }
        let dialog = Dialog::new(TITLE_KEY, MESSAGE_KEY, CANCEL)
            .button(QUIT, QUIT_KEY)
            .button(CANCEL, CANCEL_KEY);
        let (dialog_id, answer, shown) = self.dialogs.open(dialog);
        QuitRequest::Ask(Question {
            dialog_id,
            answer,
            shown,
            dialogs: Arc::clone(&self.dialogs),
            asking: Arc::clone(&self.asking),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{QUEUE_CAPACITY, Store, StoreMirror};
    use serde_json::json;
    use std::future::Future;
    use std::sync::mpsc;
    use std::thread;

    struct Fixture {
        store: Arc<Store>,
        on_air: Arc<OnAir>,
        dialogs: Arc<Dialogs>,
        quit: QuitConfirmation,
    }

    fn fixture() -> Fixture {
        let store = Arc::new(Store::new(1));
        let on_air = Arc::new(OnAir::new(Arc::clone(&store)));
        let dialogs = Arc::new(Dialogs::new(Arc::clone(&store)));
        let quit = QuitConfirmation::new(Arc::clone(&on_air), Arc::clone(&dialogs));
        Fixture {
            store,
            on_air,
            dialogs,
            quit,
        }
    }

    impl Fixture {
        fn open_dialogs(&self) -> Vec<serde_json::Value> {
            let subscription = self.store.subscribe(QUEUE_CAPACITY);
            let messages = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap()
                .block_on(subscription.messages());
            let mut mirror = StoreMirror::default();
            for message in &messages {
                mirror.apply(message).unwrap();
            }
            let state = mirror
                .state(crate::dialogs::INSTANCE, crate::dialogs::INTERFACE)
                .unwrap();
            state["open"].as_array().unwrap().clone()
        }

        fn ask_while_on_air(&self) -> Question {
            self.on_air.set("main", true);
            let QuitRequest::Ask(question) = self.quit.request() else {
                panic!("expected a question while on air");
            };
            question
        }

        fn dialog_id(&self) -> u32 {
            self.open_dialogs()[0]["id"].as_u64().unwrap() as u32
        }

        /// The webview shows the dialog, then the user picks a button.
        fn answer(&self, choice: &str) {
            let dialog_id = self.dialog_id();
            assert!(self.dialogs.shown(dialog_id));
            assert!(self.dialogs.answer(dialog_id, choice.into()));
        }
    }

    const LONG_ENOUGH: Duration = Duration::from_secs(30);
    const SHORT: Duration = Duration::from_millis(50);

    fn block_on<T>(future: impl Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
            .block_on(future)
    }

    /// For a webview that shows the dialog: the native dialog must stay out of it.
    fn confirmed(question: Question) -> bool {
        block_on(question.confirmed(LONG_ENOUGH, || panic!("the webview shows the dialog")))
    }

    /// For a webview that never shows the dialog, and a native dialog the user answers.
    fn confirmed_natively(question: Question, quit: bool) -> bool {
        block_on(question.confirmed(SHORT, || {
            let (sender, receiver) = oneshot::channel();
            sender.send(quit).unwrap();
            receiver
        }))
    }

    #[test]
    fn quitting_off_air_asks_nothing() {
        let fixture = fixture();

        assert!(matches!(fixture.quit.request(), QuitRequest::Proceed));
        assert_eq!(fixture.open_dialogs(), Vec::<serde_json::Value>::new());
    }

    #[test]
    fn quitting_on_air_opens_the_quit_dialog_and_leaves_the_stream_alone() {
        let fixture = fixture();

        let _question = fixture.ask_while_on_air();

        assert_eq!(
            fixture.open_dialogs(),
            [json!({
                "id": 0,
                "titleKey": "quit_on_air_title",
                "messageKey": "quit_on_air_message",
                "params": {},
                "buttons": [
                    {"choice": "quit", "labelKey": "quit_on_air_quit", "isDanger": false},
                    {"choice": "cancel", "labelKey": "quit_on_air_cancel", "isDanger": false}
                ],
                "cancelChoice": "cancel",
                "isWarning": false
            })]
        );
        assert!(fixture.on_air.is_on_air());
    }

    #[test]
    fn choosing_quit_confirms() {
        let fixture = fixture();
        let question = fixture.ask_while_on_air();

        fixture.answer("quit");

        assert!(confirmed(question));
    }

    #[test]
    fn choosing_cancel_keeps_the_app_running_and_the_next_quit_asks_again() {
        let fixture = fixture();
        let question = fixture.ask_while_on_air();

        fixture.answer("cancel");

        assert!(!confirmed(question));
        assert!(matches!(fixture.quit.request(), QuitRequest::Ask(_)));
    }

    #[test]
    fn a_dialog_that_closes_without_an_answer_cancels() {
        let fixture = fixture();
        let question = fixture.ask_while_on_air();

        fixture.dialogs.close_all();

        assert!(!confirmed(question));
        assert!(matches!(fixture.quit.request(), QuitRequest::Ask(_)));
    }

    #[test]
    fn a_second_quit_while_the_dialog_is_open_is_ignored() {
        let fixture = fixture();
        let _question = fixture.ask_while_on_air();

        assert!(matches!(fixture.quit.request(), QuitRequest::Ignore));
        assert_eq!(fixture.open_dialogs().len(), 1);
    }

    #[test]
    fn a_stream_that_ends_while_the_dialog_is_open_leaves_the_dialog_open() {
        let fixture = fixture();
        let question = fixture.ask_while_on_air();

        fixture.on_air.set("main", false);

        assert!(matches!(fixture.quit.request(), QuitRequest::Ignore));
        assert_eq!(fixture.open_dialogs().len(), 1);
        fixture.answer("quit");
        assert!(confirmed(question));
    }

    #[test]
    fn once_quit_is_confirmed_further_requests_are_ignored() {
        let fixture = fixture();
        let question = fixture.ask_while_on_air();
        fixture.answer("quit");
        assert!(confirmed(question));

        assert!(matches!(fixture.quit.request(), QuitRequest::Ignore));
        assert_eq!(fixture.open_dialogs(), Vec::<serde_json::Value>::new());
    }

    #[test]
    fn quitting_after_the_last_stream_stopped_proceeds() {
        let fixture = fixture();
        let question = fixture.ask_while_on_air();
        fixture.answer("cancel");
        assert!(!confirmed(question));

        fixture.on_air.set("main", false);

        assert!(matches!(fixture.quit.request(), QuitRequest::Proceed));
    }

    #[test]
    fn an_answer_that_lands_before_the_report_that_the_dialog_is_shown_still_counts() {
        let fixture = fixture();
        let question = fixture.ask_while_on_air();

        assert!(fixture.dialogs.answer(fixture.dialog_id(), "quit".into()));

        assert!(confirmed(question));
    }

    #[test]
    fn a_dialog_the_webview_never_shows_is_asked_natively_instead() {
        let fixture = fixture();
        let question = fixture.ask_while_on_air();

        assert!(confirmed_natively(question, true));

        assert_eq!(fixture.open_dialogs(), Vec::<serde_json::Value>::new());
        assert!(fixture.on_air.is_on_air());
    }

    #[test]
    fn cancelling_the_native_dialog_cancels_the_quit_and_the_next_one_asks_again() {
        let fixture = fixture();
        let question = fixture.ask_while_on_air();

        assert!(!confirmed_natively(question, false));

        assert!(matches!(fixture.quit.request(), QuitRequest::Ask(_)));
    }

    #[test]
    fn a_native_dialog_that_closes_without_an_answer_cancels() {
        let fixture = fixture();
        let question = fixture.ask_while_on_air();

        let confirmed = block_on(question.confirmed(SHORT, || oneshot::channel().1));

        assert!(!confirmed);
        assert!(matches!(fixture.quit.request(), QuitRequest::Ask(_)));
    }

    #[test]
    fn a_dialog_closed_before_the_webview_showed_it_cancels_without_a_native_dialog() {
        let fixture = fixture();
        let question = fixture.ask_while_on_air();

        fixture.dialogs.close_all();

        assert!(!confirmed(question));
    }

    #[test]
    fn a_second_quit_while_the_native_dialog_is_open_is_ignored() {
        let fixture = fixture();
        let question = fixture.ask_while_on_air();
        let (asked_sender, asked) = mpsc::channel();
        let (answer_sender, native_answer) = oneshot::channel();
        let waiting = thread::spawn(move || {
            block_on(question.confirmed(SHORT, move || {
                asked_sender.send(()).unwrap();
                native_answer
            }))
        });
        asked.recv().unwrap();

        assert!(matches!(fixture.quit.request(), QuitRequest::Ignore));
        answer_sender.send(true).unwrap();

        assert!(waiting.join().unwrap());
    }
}
