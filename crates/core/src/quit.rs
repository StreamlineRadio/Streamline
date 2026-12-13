//! Quitting while on air asks first. The question is a webview dialog, so the audio, encode and
//! network threads, and the stream itself, run on while it is open.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::dialogs::{Dialog, DialogAnswer, Dialogs};
use crate::onair::OnAir;

/// The choices of the quit dialog's buttons.
pub const QUIT: &str = "quit";
pub const CANCEL: &str = "cancel";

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
    answer: DialogAnswer,
    asking: Arc<AtomicBool>,
}

impl Question {
    /// True when the user picked Quit. Anything else, including a dialog that closed without an
    /// answer, cancels the quit and lets the next request ask again.
    pub async fn confirmed(self) -> bool {
        let confirmed = matches!(self.answer.await.as_deref(), Ok(QUIT));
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
        let dialog = Dialog::new("quit_on_air_title", "quit_on_air_message", CANCEL)
            .button(QUIT, "quit_on_air_quit")
            .button(CANCEL, "quit_on_air_cancel");
        let (_, answer) = self.dialogs.open(dialog);
        QuitRequest::Ask(Question {
            answer,
            asking: Arc::clone(&self.asking),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{QUEUE_CAPACITY, Store, StoreMirror};
    use serde_json::json;

    struct Fixture {
        store: Arc<Store>,
        on_air: Arc<OnAir>,
        dialogs: Arc<Dialogs>,
        quit: QuitConfirmation,
    }

    fn fixture() -> Fixture {
        let store = Arc::new(Store::new(1));
        let on_air = Arc::new(OnAir::default());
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

        fn answer(&self, choice: &str) {
            let dialog_id = self.open_dialogs()[0]["id"].as_u64().unwrap() as u32;
            assert!(self.dialogs.answer(dialog_id, choice.into()));
        }
    }

    fn confirmed(question: Question) -> bool {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(question.confirmed())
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
                "buttons": [
                    {"choice": "quit", "labelKey": "quit_on_air_quit"},
                    {"choice": "cancel", "labelKey": "quit_on_air_cancel"}
                ],
                "cancelChoice": "cancel"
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
}
