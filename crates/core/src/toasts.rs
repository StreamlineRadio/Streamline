//! Toasts: short notices that any thread except a real-time one can raise. The open toasts are
//! state on the `streamline:toasts@1` store interface, so a webview that subscribes late, or
//! reloads, still shows them. The webview closes a toast when its countdown ends or the user
//! dismisses it or clicks its action.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde::Serialize;
use serde_json::{Map, json};
use specta::Type;
use tokio::sync::oneshot;

use crate::store::{FieldType, InterfaceSchema, Store};

pub const INTERFACE: &str = "streamline:toasts@1";
pub const INSTANCE: &str = "host";
const FIELD: &str = "open";

/// Toasts kept open at most. Raising one more drops the oldest.
pub const MAX_OPEN: usize = 20;

pub type ToastId = u32;

/// Resolves when the user clicks the toast's action, or to an error when the toast closes
/// without a click.
pub type ToastAction = oneshot::Receiver<()>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[cfg_attr(test, derive(serde::Deserialize))]
#[serde(rename_all = "camelCase")]
pub enum ToastKind {
    Success,
    Info,
    Warning,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toast {
    kind: ToastKind,
    message: String,
    countdown: Option<Duration>,
}

impl Toast {
    pub fn new(kind: ToastKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            countdown: None,
        }
    }

    pub fn success(message: impl Into<String>) -> Self {
        Self::new(ToastKind::Success, message)
    }

    pub fn info(message: impl Into<String>) -> Self {
        Self::new(ToastKind::Info, message)
    }

    pub fn warning(message: impl Into<String>) -> Self {
        Self::new(ToastKind::Warning, message)
    }

    pub fn error(message: impl Into<String>) -> Self {
        Self::new(ToastKind::Error, message)
    }

    /// Closes the toast after this long. Without it, the toast stays until the user closes it.
    pub fn countdown(mut self, countdown: Duration) -> Self {
        self.countdown = Some(countdown);
        self
    }
}

/// A toast as the webview gets it, in the `open` list of the toasts interface.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
#[cfg_attr(test, derive(serde::Deserialize))]
#[serde(rename_all = "camelCase")]
pub struct OpenToast {
    pub id: ToastId,
    pub kind: ToastKind,
    pub message: String,
    pub countdown_ms: Option<u32>,
    /// The label of the action button, if the toast has one.
    pub action: Option<String>,
}

pub struct Toasts {
    store: Arc<Store>,
    inner: Mutex<ToastsInner>,
}

#[derive(Default)]
struct ToastsInner {
    next_id: ToastId,
    open: VecDeque<OpenToast>,
    actions: HashMap<ToastId, oneshot::Sender<()>>,
}

impl Toasts {
    pub fn new(store: Arc<Store>) -> Self {
        store.register_interface(
            INTERFACE,
            InterfaceSchema::new().field(FIELD, FieldType::Json),
        );
        Self {
            store,
            inner: Mutex::default(),
        }
    }

    pub fn raise(&self, toast: Toast) -> ToastId {
        self.open(toast, None, None)
    }

    /// Shows a button labelled `action` on the toast.
    pub fn raise_with_action(
        &self,
        toast: Toast,
        action: impl Into<String>,
    ) -> (ToastId, ToastAction) {
        let (clicked, receiver) = oneshot::channel();
        let toast_id = self.open(toast, Some(action.into()), Some(clicked));
        (toast_id, receiver)
    }

    /// The webview closed the toast. Returns false when no toast with this id is open.
    pub fn close(&self, toast_id: ToastId, action_clicked: bool) -> bool {
        let mut inner = self.lock();
        let Some(index) = inner.open.iter().position(|toast| toast.id == toast_id) else {
            return false;
        };
        inner.open.remove(index);
        if let Some(clicked) = inner.actions.remove(&toast_id)
            && action_clicked
        {
            let _ = clicked.send(());
        }
        self.publish(&inner);
        true
    }

    fn open(
        &self,
        toast: Toast,
        action: Option<String>,
        clicked: Option<oneshot::Sender<()>>,
    ) -> ToastId {
        let mut inner = self.lock();
        let toast_id = inner.next_id;
        inner.next_id = inner.next_id.wrapping_add(1);
        inner.open.push_back(OpenToast {
            id: toast_id,
            kind: toast.kind,
            message: toast.message,
            countdown_ms: toast
                .countdown
                .map(|countdown| countdown.as_millis().try_into().unwrap_or(u32::MAX)),
            action,
        });
        if let Some(clicked) = clicked {
            inner.actions.insert(toast_id, clicked);
        }
        while inner.open.len() > MAX_OPEN {
            if let Some(dropped) = inner.open.pop_front() {
                inner.actions.remove(&dropped.id);
            }
        }
        self.publish(&inner);
        toast_id
    }

    /// Runs under the lock, so the store gets the lists in the order they changed.
    fn publish(&self, inner: &ToastsInner) {
        let mut changes = Map::new();
        changes.insert(FIELD.to_owned(), json!(inner.open));
        self.store
            .publish(INSTANCE, INTERFACE, changes)
            .expect("the toasts interface is registered with an open field");
    }

    fn lock(&self) -> MutexGuard<'_, ToastsInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{QUEUE_CAPACITY, StoreMessage, StoreMirror, Subscription};
    use std::thread;

    fn toasts() -> (Arc<Store>, Toasts) {
        let store = Arc::new(Store::new(1));
        let toasts = Toasts::new(Arc::clone(&store));
        (store, toasts)
    }

    fn mirrored(store: &Store) -> (Subscription, StoreMirror) {
        (store.subscribe(QUEUE_CAPACITY), StoreMirror::default())
    }

    fn open_in(subscription: &Subscription, mirror: &mut StoreMirror) -> Vec<OpenToast> {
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
    fn a_raised_toast_reaches_the_store() {
        let (store, toasts) = toasts();
        let (subscription, mut mirror) = mirrored(&store);

        let toast_id =
            toasts.raise(Toast::error("Lost the stream").countdown(Duration::from_secs(8)));

        assert_eq!(
            open_in(&subscription, &mut mirror),
            [OpenToast {
                id: toast_id,
                kind: ToastKind::Error,
                message: "Lost the stream".into(),
                countdown_ms: Some(8000),
                action: None,
            }]
        );
    }

    #[test]
    fn the_webview_sees_camel_case_fields() {
        let (store, toasts) = toasts();
        let subscription = store.subscribe(QUEUE_CAPACITY);
        toasts.raise(Toast::success("Saved"));

        let messages = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(subscription.messages());
        let StoreMessage::Patch { changes, .. } = &messages[1] else {
            panic!("expected a patch, got {messages:?}");
        };
        assert_eq!(
            changes[FIELD],
            json!([{"id": 0, "kind": "success", "message": "Saved", "countdownMs": null, "action": null}])
        );
    }

    #[test]
    fn toasts_raised_before_a_webview_subscribes_are_in_its_snapshot() {
        let (store, toasts) = toasts();
        toasts.raise(Toast::warning("No audio device"));

        let (subscription, mut mirror) = mirrored(&store);

        assert_eq!(open_in(&subscription, &mut mirror).len(), 1);
    }

    #[test]
    fn closing_a_toast_removes_it() {
        let (store, toasts) = toasts();
        let (subscription, mut mirror) = mirrored(&store);
        let first = toasts.raise(Toast::info("One"));
        let second = toasts.raise(Toast::info("Two"));

        assert!(toasts.close(first, false));

        let open = open_in(&subscription, &mut mirror);
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].id, second);
        assert!(!toasts.close(first, false));
    }

    #[test]
    fn clicking_the_action_resolves_it() {
        let (_store, toasts) = toasts();
        let (toast_id, clicked) =
            toasts.raise_with_action(Toast::warning("Update ready"), "Restart");

        toasts.close(toast_id, true);

        assert_eq!(clicked.blocking_recv(), Ok(()));
    }

    #[test]
    fn closing_without_a_click_drops_the_action() {
        let (_store, toasts) = toasts();
        let (toast_id, clicked) =
            toasts.raise_with_action(Toast::warning("Update ready"), "Restart");

        toasts.close(toast_id, false);

        assert!(clicked.blocking_recv().is_err());
    }

    #[test]
    fn the_oldest_toast_goes_when_too_many_are_open() {
        let (store, toasts) = toasts();
        let (first_id, first_clicked) = toasts.raise_with_action(Toast::info("First"), "Open");
        for step in 0..MAX_OPEN {
            toasts.raise(Toast::info(format!("Toast {step}")));
        }

        let (subscription, mut mirror) = mirrored(&store);
        let open = open_in(&subscription, &mut mirror);
        assert_eq!(open.len(), MAX_OPEN);
        assert!(open.iter().all(|toast| toast.id != first_id));
        assert!(first_clicked.blocking_recv().is_err());
    }

    #[test]
    fn any_thread_can_raise_a_toast() {
        let (store, toasts) = toasts();
        let toasts = Arc::new(toasts);

        let raisers: Vec<_> = (0..4)
            .map(|thread_number| {
                let toasts = Arc::clone(&toasts);
                thread::spawn(move || toasts.raise(Toast::info(format!("From {thread_number}"))))
            })
            .collect();
        let mut raised: Vec<ToastId> = raisers
            .into_iter()
            .map(|raiser| raiser.join().unwrap())
            .collect();

        let (subscription, mut mirror) = mirrored(&store);
        let mut open: Vec<ToastId> = open_in(&subscription, &mut mirror)
            .iter()
            .map(|toast| toast.id)
            .collect();
        raised.sort_unstable();
        open.sort_unstable();
        assert_eq!(open, raised);
    }
}
