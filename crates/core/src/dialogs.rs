//! Dialogs are webview modals. Rust opens one and awaits the answer, so nothing ever blocks on a
//! native dialog. The open dialogs are state on the `streamline:dialogs@1` store interface, so a
//! webview that subscribes late, or reloads, still shows them. The webview answers with the
//! `choice` of the button the user picked.
//!
//! A dialog carries Paraglide message keys, never display text: the webview resolves them in the
//! user's language.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::Serialize;
use serde_json::{Map, json};
use specta::Type;
use tokio::sync::oneshot;

use crate::store::{FieldType, InterfaceSchema, Store};

pub const INTERFACE: &str = "streamline:dialogs@1";
pub const INSTANCE: &str = "host";
const FIELD: &str = "open";

pub type DialogId = u32;

/// Resolves to the choice of the button the user picked, or to an error when the dialog was
/// closed without an answer.
pub type DialogAnswer = oneshot::Receiver<String>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
#[cfg_attr(test, derive(serde::Deserialize))]
#[serde(rename_all = "camelCase")]
pub struct DialogButton {
    /// What the answer carries when the user picks this button.
    pub choice: String,
    /// A Paraglide message key.
    pub label_key: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dialog {
    title_key: String,
    message_key: String,
    buttons: Vec<DialogButton>,
    cancel_choice: String,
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
            buttons: Vec::new(),
            cancel_choice: cancel_choice.into(),
        }
    }

    /// `label_key` is a Paraglide message key.
    pub fn button(mut self, choice: impl Into<String>, label_key: impl Into<String>) -> Self {
        self.buttons.push(DialogButton {
            choice: choice.into(),
            label_key: label_key.into(),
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
    pub buttons: Vec<DialogButton>,
    pub cancel_choice: String,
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

    pub fn open(&self, dialog: Dialog) -> (DialogId, DialogAnswer) {
        let (sender, receiver) = oneshot::channel();
        let mut inner = self.lock();
        let dialog_id = inner.next_id;
        inner.next_id = inner.next_id.wrapping_add(1);
        inner.open.push(OpenDialog {
            id: dialog_id,
            title_key: dialog.title_key,
            message_key: dialog.message_key,
            buttons: dialog.buttons,
            cancel_choice: dialog.cancel_choice,
        });
        inner.answers.insert(dialog_id, sender);
        self.publish(&inner);
        (dialog_id, receiver)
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
        let sender = inner.answers.remove(&dialog_id);
        self.publish(&inner);
        sender.is_some_and(|sender| sender.send(choice).is_ok())
    }

    /// Ends every open dialog without an answer: the webview that showed them is gone.
    pub fn close_all(&self) {
        let mut inner = self.lock();
        inner.open.clear();
        inner.answers.clear();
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
        let (dialog_id, answer) = dialogs.open(quit_dialog());

        assert!(dialogs.answer(dialog_id, "quit".into()));

        assert_eq!(answer.blocking_recv().unwrap(), "quit");
    }

    #[test]
    fn each_dialog_gets_its_own_answer() {
        let (_store, dialogs) = dialogs();
        let (first_id, first_answer) = dialogs.open(quit_dialog());
        let (second_id, second_answer) = dialogs.open(quit_dialog());
        assert_ne!(first_id, second_id);

        dialogs.answer(second_id, "cancel".into());
        dialogs.answer(first_id, "quit".into());

        assert_eq!(first_answer.blocking_recv().unwrap(), "quit");
        assert_eq!(second_answer.blocking_recv().unwrap(), "cancel");
    }

    #[test]
    fn a_dialog_is_answered_once() {
        let (_store, dialogs) = dialogs();
        let (dialog_id, _answer) = dialogs.open(quit_dialog());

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
        let (_dialog_id, mut answer) = dialogs.open(quit_dialog());

        assert_eq!(answer.try_recv(), Err(oneshot::error::TryRecvError::Empty));
    }

    #[test]
    fn a_choice_that_is_not_a_button_leaves_the_dialog_open() {
        let (_store, dialogs) = dialogs();
        let (dialog_id, mut answer) = dialogs.open(quit_dialog());

        assert!(!dialogs.answer(dialog_id, "delete everything".into()));

        assert_eq!(answer.try_recv(), Err(oneshot::error::TryRecvError::Empty));
        assert!(dialogs.answer(dialog_id, "cancel".into()));
    }

    #[test]
    fn closing_all_dialogs_ends_every_wait_without_an_answer() {
        let (_store, dialogs) = dialogs();
        let (dialog_id, answer) = dialogs.open(quit_dialog());

        dialogs.close_all();

        assert!(answer.blocking_recv().is_err());
        assert!(!dialogs.answer(dialog_id, "quit".into()));
    }

    #[test]
    fn an_open_dialog_reaches_the_store_as_keys_and_buttons() {
        let (store, dialogs) = dialogs();
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let mut mirror = StoreMirror::default();

        let (dialog_id, _answer) = dialogs.open(quit_dialog());

        assert_eq!(
            open_in(&subscription, &mut mirror),
            [OpenDialog {
                id: dialog_id,
                title_key: "quit_title".into(),
                message_key: "quit_message".into(),
                buttons: vec![
                    DialogButton {
                        choice: "quit".into(),
                        label_key: "quit_button".into()
                    },
                    DialogButton {
                        choice: "cancel".into(),
                        label_key: "cancel_button".into()
                    },
                ],
                cancel_choice: "cancel".into(),
            }]
        );
    }

    #[test]
    fn an_answered_or_closed_dialog_leaves_the_store() {
        let (store, dialogs) = dialogs();
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let mut mirror = StoreMirror::default();
        let (answered_id, _answer) = dialogs.open(quit_dialog());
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
        let (dialog_id, _answer) = dialogs.open(quit_dialog());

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
                "buttons": [
                    {"choice": "quit", "labelKey": "quit_button"},
                    {"choice": "cancel", "labelKey": "cancel_button"}
                ],
                "cancelChoice": "cancel"
            }])
        );
    }
}
