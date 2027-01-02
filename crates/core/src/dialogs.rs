//! Dialogs are webview modals. Rust opens one and awaits the answer, so nothing ever blocks on a
//! native dialog. The open dialogs are state on the `streamline:dialogs@1` store interface, so a
//! webview that subscribes late still shows them. The webview says it shows a dialog with
//! `shown`, and answers with the `choice` of the button the user picked.
//!
//! A webview that reloads has lost its modal for good, so the host closes every dialog when the
//! page starts loading: the wait ends without an answer, which counts as cancelling. A dialog the
//! webview never shows is closed the same way by whoever waits on it.
//!
//! A dialog carries Paraglide message keys and the params of its message, never display text: the
//! webview resolves them in the user's language.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde::Serialize;
use serde_json::{Map, Value, json};
use specta::Type;
use specta_typescript::Unknown;
use tokio::sync::oneshot;
use tokio::time::timeout;

use crate::store::{FieldType, InterfaceSchema, Store};

pub const INTERFACE: &str = "streamline:dialogs@1";
pub const INSTANCE: &str = "host";
const FIELD: &str = "open";

pub type DialogId = u32;

/// Resolves to the choice of the button the user picked, or to an error when the dialog was
/// closed without an answer.
pub type DialogAnswer = oneshot::Receiver<String>;

/// Resolves when the webview says it shows the dialog, or to an error when the dialog was closed
/// before that.
pub type DialogShown = oneshot::Receiver<()>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
#[cfg_attr(test, derive(serde::Deserialize))]
#[serde(rename_all = "camelCase")]
pub struct DialogButton {
    /// What the answer carries when the user picks this button.
    pub choice: String,
    /// A Paraglide message key.
    pub label_key: String,
    /// The button is red.
    pub is_danger: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dialog {
    title_key: String,
    message_key: String,
    params: Map<String, Value>,
    buttons: Vec<DialogButton>,
    cancel_choice: String,
    is_warning: bool,
}

impl Dialog {
    /// `title_key` and `message_key` are Paraglide message keys, not text to show.
    /// `cancel_choice` is the button that has focus first, and that Escape and the close button
    /// pick. Give the dialog its buttons with [`Dialog::button`].
    pub fn new(
        title_key: impl Into<String>,
        message_key: impl Into<String>,
        cancel_choice: impl Into<String>,
    ) -> Self {
        Self {
            title_key: title_key.into(),
            message_key: message_key.into(),
            params: Map::new(),
            buttons: Vec::new(),
            cancel_choice: cancel_choice.into(),
            is_warning: false,
        }
    }

    /// A value the message takes, under the name it has there.
    pub fn param(mut self, name: impl Into<String>, value: impl Into<Value>) -> Self {
        self.params.insert(name.into(), value.into());
        self
    }

    /// Has the message in red, for a choice that takes something away at once.
    pub fn warning(mut self) -> Self {
        self.is_warning = true;
        self
    }

    /// `label_key` is a Paraglide message key.
    pub fn button(self, choice: impl Into<String>, label_key: impl Into<String>) -> Self {
        self.add_button(choice.into(), label_key.into(), false)
    }

    /// A [`Dialog::button`] in red, for the choice that takes something away.
    pub fn danger_button(self, choice: impl Into<String>, label_key: impl Into<String>) -> Self {
        self.add_button(choice.into(), label_key.into(), true)
    }

    fn add_button(mut self, choice: String, label_key: String, is_danger: bool) -> Self {
        self.buttons.push(DialogButton {
            choice,
            label_key,
            is_danger,
        });
        self
    }
}

/// A dialog as the webview gets it, in the `open` list of the dialogs interface.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
#[cfg_attr(test, derive(serde::Deserialize))]
#[serde(rename_all = "camelCase")]
pub struct OpenDialog {
    pub id: DialogId,
    pub title_key: String,
    pub message_key: String,
    /// The values the message takes.
    #[specta(type = BTreeMap<String, Unknown>)]
    pub params: Map<String, Value>,
    pub buttons: Vec<DialogButton>,
    pub cancel_choice: String,
    /// The message is in red.
    pub is_warning: bool,
}

pub struct Dialogs {
    store: Arc<Store>,
    inner: Mutex<DialogsInner>,
}

#[derive(Default)]
struct DialogsInner {
    next_id: DialogId,
    open: Vec<OpenDialog>,
    answers: HashMap<DialogId, oneshot::Sender<String>>,
    shown: HashMap<DialogId, oneshot::Sender<()>>,
}

impl Dialogs {
    pub fn new(store: Arc<Store>) -> Self {
        store.register_interface(
            INTERFACE,
            InterfaceSchema::new().field(FIELD, FieldType::Json),
        );
        let dialogs = Self {
            store,
            inner: Mutex::default(),
        };
        dialogs.publish(&dialogs.lock());
        dialogs
    }

    pub fn open(&self, dialog: Dialog) -> (DialogId, DialogAnswer, DialogShown) {
        let (answer_sender, answer) = oneshot::channel();
        let (shown_sender, shown) = oneshot::channel();
        let mut inner = self.lock();
        let dialog_id = inner.next_id;
        inner.next_id = inner.next_id.wrapping_add(1);
        inner.open.push(OpenDialog {
            id: dialog_id,
            title_key: dialog.title_key,
            message_key: dialog.message_key,
            params: dialog.params,
            buttons: dialog.buttons,
            cancel_choice: dialog.cancel_choice,
            is_warning: dialog.is_warning,
        });
        inner.answers.insert(dialog_id, answer_sender);
        inner.shown.insert(dialog_id, shown_sender);
        self.publish(&inner);
        (dialog_id, answer, shown)
    }

    /// Opens a dialog and gives the choice of the user. `None` when the dialog was closed without
    /// one, or when the webview didn't say within `shown_within` that it shows it.
    pub async fn ask(&self, dialog: Dialog, shown_within: Duration) -> Option<String> {
        let (dialog_id, answer, shown) = self.open(dialog);
        if timeout(shown_within, shown).await.is_err() {
            tracing::warn!(?shown_within, "the webview did not show a dialog");
            self.close(dialog_id);
        }
        answer.await.ok()
    }

    /// The webview shows the dialog. Returns false when no such dialog is open.
    pub fn shown(&self, dialog_id: DialogId) -> bool {
        let mut inner = self.lock();
        if !inner.open.iter().any(|open| open.id == dialog_id) {
            return false;
        }
        if let Some(shown) = inner.shown.remove(&dialog_id) {
            let _ = shown.send(());
        }
        true
    }

    /// Returns false when no dialog with this id is waiting for an answer, or when `choice` is
    /// not one of its buttons. The dialog stays open then.
    pub fn answer(&self, dialog_id: DialogId, choice: String) -> bool {
        let mut inner = self.lock();
        let Some(index) = inner.open.iter().position(|open| open.id == dialog_id) else {
            return false;
        };
        if !inner.open[index]
            .buttons
            .iter()
            .any(|button| button.choice == choice)
        {
            return false;
        }
        inner.open.remove(index);
        inner.shown.remove(&dialog_id);
        let sender = inner.answers.remove(&dialog_id);
        self.publish(&inner);
        sender.is_some_and(|sender| sender.send(choice).is_ok())
    }

    /// Ends one open dialog without an answer.
    pub fn close(&self, dialog_id: DialogId) {
        let mut inner = self.lock();
        inner.open.retain(|open| open.id != dialog_id);
        inner.answers.remove(&dialog_id);
        inner.shown.remove(&dialog_id);
        self.publish(&inner);
    }

    /// Ends every open dialog without an answer: the webview that showed them is gone, or has
    /// reloaded and lost them.
    pub fn close_all(&self) {
        let mut inner = self.lock();
        inner.open.clear();
        inner.answers.clear();
        inner.shown.clear();
        self.publish(&inner);
    }

    /// Runs under the lock, so the store gets the lists in the order they changed.
    fn publish(&self, inner: &DialogsInner) {
        let mut changes = Map::new();
        changes.insert(FIELD.to_owned(), json!(inner.open));
        self.store
            .publish(INSTANCE, INTERFACE, changes)
            .expect("the dialogs interface is registered with an open field");
    }

    fn lock(&self) -> MutexGuard<'_, DialogsInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{QUEUE_CAPACITY, StoreMessage, StoreMirror, Subscription};

    fn quit_dialog() -> Dialog {
        Dialog::new("quit_title", "quit_message", "cancel")
            .button("quit", "quit_button")
            .button("cancel", "cancel_button")
    }

    fn dialogs() -> (Arc<Store>, Dialogs) {
        let store = Arc::new(Store::new(1));
        let dialogs = Dialogs::new(Arc::clone(&store));
        (store, dialogs)
    }

    fn open_in(subscription: &Subscription, mirror: &mut StoreMirror) -> Vec<OpenDialog> {
        let messages = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(subscription.messages());
        for message in &messages {
            mirror.apply(message).unwrap();
        }
        let open = &mirror.state(INSTANCE, INTERFACE).unwrap()[FIELD];
        serde_json::from_value(open.clone()).unwrap()
    }

    #[test]
    fn answer_resolves_the_dialog() {
        let (_store, dialogs) = dialogs();
        let (dialog_id, answer, _) = dialogs.open(quit_dialog());

        assert!(dialogs.answer(dialog_id, "quit".into()));

        assert_eq!(answer.blocking_recv().unwrap(), "quit");
    }

    #[test]
    fn a_question_that_the_webview_doesnt_show_is_closed_without_an_answer() {
        let (store, dialogs) = dialogs();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let shown_within = Duration::from_millis(50);

        let unseen = runtime.block_on(dialogs.ask(quit_dialog(), shown_within));

        assert_eq!(unseen, None);
        let subscription = store.subscribe(QUEUE_CAPACITY);
        assert_eq!(open_in(&subscription, &mut StoreMirror::default()), []);
        let answered = runtime.block_on(async {
            let ask = dialogs.ask(quit_dialog().warning(), shown_within);
            let answer = async {
                let dialog_id = dialogs.lock().open[0].id;
                assert!(dialogs.lock().open[0].is_warning);
                assert!(dialogs.shown(dialog_id));
                tokio::time::sleep(2 * shown_within).await;
                assert!(dialogs.answer(dialog_id, "quit".into()));
            };
            tokio::join!(ask, answer).0
        });
        assert_eq!(answered.as_deref(), Some("quit"));
    }

    #[test]
    fn each_dialog_gets_its_own_answer() {
        let (_store, dialogs) = dialogs();
        let (first_id, first_answer, _) = dialogs.open(quit_dialog());
        let (second_id, second_answer, _) = dialogs.open(quit_dialog());
        assert_ne!(first_id, second_id);

        dialogs.answer(second_id, "cancel".into());
        dialogs.answer(first_id, "quit".into());

        assert_eq!(first_answer.blocking_recv().unwrap(), "quit");
        assert_eq!(second_answer.blocking_recv().unwrap(), "cancel");
    }

    #[test]
    fn a_dialog_is_answered_once() {
        let (_store, dialogs) = dialogs();
        let (dialog_id, _answer, _) = dialogs.open(quit_dialog());

        assert!(dialogs.answer(dialog_id, "quit".into()));
        assert!(!dialogs.answer(dialog_id, "cancel".into()));
    }

    #[test]
    fn unknown_dialog_is_rejected() {
        let (_store, dialogs) = dialogs();
        assert!(!dialogs.answer(42, "quit".into()));
    }

    #[test]
    fn open_dialog_waits_without_blocking() {
        let (_store, dialogs) = dialogs();
        let (_dialog_id, mut answer, _) = dialogs.open(quit_dialog());

        assert_eq!(answer.try_recv(), Err(oneshot::error::TryRecvError::Empty));
    }

    #[test]
    fn a_choice_that_is_not_a_button_leaves_the_dialog_open() {
        let (_store, dialogs) = dialogs();
        let (dialog_id, mut answer, _) = dialogs.open(quit_dialog());

        assert!(!dialogs.answer(dialog_id, "delete everything".into()));

        assert_eq!(answer.try_recv(), Err(oneshot::error::TryRecvError::Empty));
        assert!(dialogs.answer(dialog_id, "cancel".into()));
    }

    #[test]
    fn the_webview_reports_that_it_shows_a_dialog() {
        let (_store, dialogs) = dialogs();
        let (dialog_id, _answer, mut shown) = dialogs.open(quit_dialog());
        assert_eq!(shown.try_recv(), Err(oneshot::error::TryRecvError::Empty));

        assert!(dialogs.shown(dialog_id));
        assert!(dialogs.shown(dialog_id), "once more changes nothing");

        assert_eq!(shown.try_recv(), Ok(()));
    }

    #[test]
    fn a_dialog_that_is_not_open_is_not_shown() {
        let (_store, dialogs) = dialogs();
        let (dialog_id, _answer, _shown) = dialogs.open(quit_dialog());
        dialogs.close(dialog_id);

        assert!(!dialogs.shown(dialog_id));
        assert!(!dialogs.shown(42));
    }

    #[test]
    fn closing_one_dialog_leaves_the_others_and_ends_its_waits() {
        let (store, dialogs) = dialogs();
        let (closed_id, answer, shown) = dialogs.open(quit_dialog());
        let (other_id, _other_answer, _other_shown) = dialogs.open(quit_dialog());

        dialogs.close(closed_id);

        assert!(answer.blocking_recv().is_err());
        assert!(shown.blocking_recv().is_err());
        assert!(!dialogs.answer(closed_id, "quit".into()));
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let open = open_in(&subscription, &mut StoreMirror::default());
        assert_eq!(
            open.iter().map(|dialog| dialog.id).collect::<Vec<_>>(),
            [other_id]
        );
    }

    #[test]
    fn closing_all_dialogs_ends_every_wait_without_an_answer() {
        let (_store, dialogs) = dialogs();
        let (dialog_id, answer, shown) = dialogs.open(quit_dialog());

        dialogs.close_all();

        assert!(answer.blocking_recv().is_err());
        assert!(shown.blocking_recv().is_err());
        assert!(!dialogs.answer(dialog_id, "quit".into()));
    }

    #[test]
    fn an_open_dialog_reaches_the_store_as_keys_and_buttons() {
        let (store, dialogs) = dialogs();
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let mut mirror = StoreMirror::default();

        let (dialog_id, _answer, _) = dialogs.open(quit_dialog().param("server", "Main"));

        assert_eq!(
            open_in(&subscription, &mut mirror),
            [OpenDialog {
                id: dialog_id,
                title_key: "quit_title".into(),
                message_key: "quit_message".into(),
                params: Map::from_iter([("server".to_owned(), json!("Main"))]),
                buttons: vec![
                    DialogButton {
                        choice: "quit".into(),
                        label_key: "quit_button".into(),
                        is_danger: false
                    },
                    DialogButton {
                        choice: "cancel".into(),
                        label_key: "cancel_button".into(),
                        is_danger: false
                    },
                ],
                cancel_choice: "cancel".into(),
                is_warning: false,
            }]
        );
    }

    #[test]
    fn an_answered_or_closed_dialog_leaves_the_store() {
        let (store, dialogs) = dialogs();
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let mut mirror = StoreMirror::default();
        let (answered_id, _answer, _) = dialogs.open(quit_dialog());
        dialogs.open(quit_dialog());

        dialogs.answer(answered_id, "quit".into());
        assert_eq!(open_in(&subscription, &mut mirror).len(), 1);

        dialogs.close_all();
        assert_eq!(open_in(&subscription, &mut mirror), []);
    }

    #[test]
    fn a_webview_that_subscribes_late_still_gets_the_open_dialog() {
        let (store, dialogs) = dialogs();
        dialogs.open(quit_dialog());

        let subscription = store.subscribe(QUEUE_CAPACITY);

        assert_eq!(open_in(&subscription, &mut StoreMirror::default()).len(), 1);
    }

    #[test]
    fn the_webview_sees_camel_case_fields() {
        let (store, dialogs) = dialogs();
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let (dialog_id, _answer, _) = dialogs.open(quit_dialog());

        let messages = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(subscription.messages());
        let StoreMessage::Patch { changes, .. } = &messages[1] else {
            panic!("expected a patch, got {messages:?}");
        };
        assert_eq!(
            changes[FIELD],
            json!([{
                "id": dialog_id,
                "titleKey": "quit_title",
                "messageKey": "quit_message",
                "params": {},
                "buttons": [
                    {"choice": "quit", "labelKey": "quit_button", "isDanger": false},
                    {"choice": "cancel", "labelKey": "cancel_button", "isDanger": false}
                ],
                "cancelChoice": "cancel",
                "isWarning": false
            }])
        );
    }
}
