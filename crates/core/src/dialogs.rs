//! Dialogs are webview modals. Rust opens one, emits its id to the webview and awaits the
//! answer, so nothing ever blocks on a native dialog.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use tokio::sync::oneshot;

pub type DialogId = u64;

/// Resolves to the button the user picked, or to an error when the dialog was dismissed
/// without an answer.
pub type DialogAnswer = oneshot::Receiver<String>;

#[derive(Default)]
pub struct Dialogs {
    next_id: AtomicU64,
    pending: Mutex<HashMap<DialogId, oneshot::Sender<String>>>,
}

impl Dialogs {
    pub fn open(&self) -> (DialogId, DialogAnswer) {
        let dialog_id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (sender, receiver) = oneshot::channel();
        self.pending().insert(dialog_id, sender);
        (dialog_id, receiver)
    }

    /// Returns false when no dialog with this id is waiting for an answer.
    pub fn answer(&self, dialog_id: DialogId, choice: String) -> bool {
        let Some(sender) = self.pending().remove(&dialog_id) else {
            return false;
        };
        sender.send(choice).is_ok()
    }

    fn pending(&self) -> MutexGuard<'_, HashMap<DialogId, oneshot::Sender<String>>> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answer_resolves_the_dialog() {
        let dialogs = Dialogs::default();
        let (dialog_id, answer) = dialogs.open();

        assert!(dialogs.answer(dialog_id, "quit".into()));

        assert_eq!(answer.blocking_recv().unwrap(), "quit");
    }

    #[test]
    fn each_dialog_gets_its_own_answer() {
        let dialogs = Dialogs::default();
        let (first_id, first_answer) = dialogs.open();
        let (second_id, second_answer) = dialogs.open();
        assert_ne!(first_id, second_id);

        dialogs.answer(second_id, "cancel".into());
        dialogs.answer(first_id, "quit".into());

        assert_eq!(first_answer.blocking_recv().unwrap(), "quit");
        assert_eq!(second_answer.blocking_recv().unwrap(), "cancel");
    }

    #[test]
    fn a_dialog_is_answered_once() {
        let dialogs = Dialogs::default();
        let (dialog_id, _answer) = dialogs.open();

        assert!(dialogs.answer(dialog_id, "quit".into()));
        assert!(!dialogs.answer(dialog_id, "cancel".into()));
    }

    #[test]
    fn unknown_dialog_is_rejected() {
        let dialogs = Dialogs::default();
        assert!(!dialogs.answer(42, "quit".into()));
    }

    #[test]
    fn open_dialog_waits_without_blocking() {
        let dialogs = Dialogs::default();
        let (_dialog_id, mut answer) = dialogs.open();

        assert_eq!(answer.try_recv(), Err(oneshot::error::TryRecvError::Empty));
    }
}
