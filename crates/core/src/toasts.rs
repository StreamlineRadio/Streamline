//! Toasts: short notices that any thread except a real-time one can raise. The open toasts are
//! state on the `streamline:toasts@1` store interface, so a webview that subscribes late, or
//! reloads, still shows them. The webview closes a toast when its countdown ends or the user
//! dismisses it or clicks its action. The countdown follows from the kind of the toast, so no
//! caller sets it.
//!
//! A toast carries a Paraglide message key and its params, never display text: the webview
//! resolves the key in the user's language, and so does the action label's key.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::Serialize;
use serde_json::Value;
use serde_json::{Map, json};
use specta::Type;
use specta_typescript::Unknown;
use tokio::sync::oneshot;

use crate::store::{FieldType, InterfaceSchema, Store};

pub const INTERFACE: &str = "streamline:toasts@1";
pub const INSTANCE: &str = "host";
const FIELD: &str = "open";

/// Toasts kept open at most. Raising one more drops the oldest.
pub const MAX_OPEN: usize = 20;

/// Information and success toasts count down from this.
const SHORT_COUNTDOWN_MS: u32 = 8_000;

/// Warnings and errors take longer to read, and to act on.
const LONG_COUNTDOWN_MS: u32 = 15_000;

pub type ToastId = u32;

/// The id of the next toast. The messages of modules take theirs here too, so the webview can show
/// both in the order they came.
pub fn next_toast_id() -> ToastId {
    static NEXT_ID: AtomicU32 = AtomicU32::new(0);
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

/// How a toast with an action ended. The receiver only errors when the host shuts down.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastOutcome {
    Clicked,
    Dismissed,
    /// Newer toasts pushed it out, so the user never got to decide.
    Evicted,
}

pub type ToastAction = oneshot::Receiver<ToastOutcome>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[cfg_attr(test, derive(serde::Deserialize))]
#[serde(rename_all = "camelCase")]
pub enum ToastKind {
    Success,
    Info,
    Warning,
    Error,
}

impl ToastKind {
    /// How long a message of this kind shows, unless it stays until the user does something.
    pub fn countdown_ms(self) -> u32 {
        match self {
            Self::Success | Self::Info => SHORT_COUNTDOWN_MS,
            Self::Warning | Self::Error => LONG_COUNTDOWN_MS,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toast {
    kind: ToastKind,
    message_key: String,
    params: Map<String, Value>,
}

impl Toast {
    /// `message_key` is a Paraglide message key, not text to show.
    pub fn new(kind: ToastKind, message_key: impl Into<String>) -> Self {
        Self {
            kind,
            message_key: message_key.into(),
            params: Map::new(),
        }
    }

    pub fn success(message_key: impl Into<String>) -> Self {
        Self::new(ToastKind::Success, message_key)
    }

    pub fn info(message_key: impl Into<String>) -> Self {
        Self::new(ToastKind::Info, message_key)
    }

    pub fn warning(message_key: impl Into<String>) -> Self {
        Self::new(ToastKind::Warning, message_key)
    }

    pub fn error(message_key: impl Into<String>) -> Self {
        Self::new(ToastKind::Error, message_key)
    }

    /// Sets a value the message takes, such as a server name or an OS error reason.
    pub fn param(mut self, name: impl Into<String>, value: impl Into<Value>) -> Self {
        self.params.insert(name.into(), value.into());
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
    /// A Paraglide message key.
    pub message_key: String,
    /// The values the message takes.
    #[specta(type = BTreeMap<String, Unknown>)]
    pub params: Map<String, Value>,
    /// How long the webview shows the toast before it closes it. Without one, the toast stays
    /// until the user closes it or clicks its action.
    pub countdown_ms: Option<u32>,
    /// The Paraglide message key of the action button's label, if the toast has one.
    pub action_key: Option<String>,
}

pub struct Toasts {
    store: Arc<Store>,
    inner: Mutex<ToastsInner>,
}

#[derive(Default)]
struct ToastsInner {
    open: VecDeque<OpenToast>,
    actions: HashMap<ToastId, oneshot::Sender<ToastOutcome>>,
}

impl Toasts {
    pub fn new(store: Arc<Store>) -> Self {
        store.register_interface(
            INTERFACE,
            InterfaceSchema::new().field(FIELD, FieldType::Json),
        );
        let toasts = Self {
            store,
            inner: Mutex::default(),
        };
        toasts.publish(&toasts.lock());
        toasts
    }

    pub fn raise(&self, toast: Toast) -> ToastId {
        self.open(toast, None, None)
    }

    /// Shows a button on the toast, labelled by the Paraglide message `action_key`.
    pub fn raise_with_action(
        &self,
        toast: Toast,
        action_key: impl Into<String>,
    ) -> (ToastId, ToastAction) {
        let (outcome_sender, outcome) = oneshot::channel();
        let toast_id = self.open(toast, Some(action_key.into()), Some(outcome_sender));
        (toast_id, outcome)
    }

    pub fn is_open(&self, toast_id: ToastId) -> bool {
        self.lock().open.iter().any(|toast| toast.id == toast_id)
    }

    /// The webview closed the toast. Returns false when no toast with this id is open.
    pub fn close(&self, toast_id: ToastId, action_clicked: bool) -> bool {
        let mut inner = self.lock();
        let Some(index) = inner.open.iter().position(|toast| toast.id == toast_id) else {
            return false;
        };
        inner.open.remove(index);
        if let Some(outcome) = inner.actions.remove(&toast_id) {
            let _ = outcome.send(if action_clicked {
                ToastOutcome::Clicked
            } else {
                ToastOutcome::Dismissed
            });
        }
        self.publish(&inner);
        true
    }

    fn open(
        &self,
        toast: Toast,
        action_key: Option<String>,
        outcome: Option<oneshot::Sender<ToastOutcome>>,
    ) -> ToastId {
        let mut inner = self.lock();
        let toast_id = next_toast_id();
        inner.open.push_back(OpenToast {
            id: toast_id,
            kind: toast.kind,
            message_key: toast.message_key,
            params: toast.params,
            countdown_ms: action_key.is_none().then(|| toast.kind.countdown_ms()),
            action_key,
        });
        if let Some(outcome) = outcome {
            inner.actions.insert(toast_id, outcome);
        }
        while inner.open.len() > MAX_OPEN {
            if let Some(dropped) = inner.open.pop_front()
                && let Some(outcome) = inner.actions.remove(&dropped.id)
            {
                let _ = outcome.send(ToastOutcome::Evicted);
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
    fn the_toasts_entry_starts_empty() {
        let (store, _toasts) = toasts();
        let (subscription, mut mirror) = mirrored(&store);

        assert_eq!(open_in(&subscription, &mut mirror), []);
    }

    #[test]
    fn a_raised_toast_reaches_the_store_as_a_key_with_params() {
        let (store, toasts) = toasts();
        let (subscription, mut mirror) = mirrored(&store);

        let toast_id = toasts.raise(
            Toast::error("stream_lost")
                .param("server", "Main")
                .param("attempt", 3),
        );

        assert_eq!(
            open_in(&subscription, &mut mirror),
            [OpenToast {
                id: toast_id,
                kind: ToastKind::Error,
                message_key: "stream_lost".into(),
                params: json!({"server": "Main", "attempt": 3})
                    .as_object()
                    .cloned()
                    .unwrap(),
                countdown_ms: Some(15_000),
                action_key: None,
            }]
        );
    }

    #[test]
    fn information_and_success_toasts_count_down_from_8_seconds() {
        let (store, toasts) = toasts();
        let (subscription, mut mirror) = mirrored(&store);

        toasts.raise(Toast::info("one"));
        toasts.raise(Toast::success("two"));

        let countdowns: Vec<_> = open_in(&subscription, &mut mirror)
            .iter()
            .map(|toast| toast.countdown_ms)
            .collect();
        assert_eq!(countdowns, [Some(8000), Some(8000)]);
    }

    #[test]
    fn warning_and_error_toasts_count_down_from_15_seconds() {
        let (store, toasts) = toasts();
        let (subscription, mut mirror) = mirrored(&store);

        toasts.raise(Toast::warning("one"));
        toasts.raise(Toast::error("two"));

        let countdowns: Vec<_> = open_in(&subscription, &mut mirror)
            .iter()
            .map(|toast| toast.countdown_ms)
            .collect();
        assert_eq!(countdowns, [Some(15_000), Some(15_000)]);
    }

    #[test]
    fn a_toast_with_an_action_has_no_countdown_whatever_its_kind() {
        let (store, toasts) = toasts();
        let (subscription, mut mirror) = mirrored(&store);

        toasts.raise_with_action(Toast::info("one"), "open");
        toasts.raise_with_action(Toast::success("two"), "open");
        toasts.raise_with_action(Toast::warning("three"), "open");
        toasts.raise_with_action(Toast::error("four"), "open");

        let countdowns: Vec<_> = open_in(&subscription, &mut mirror)
            .iter()
            .map(|toast| toast.countdown_ms)
            .collect();
        assert_eq!(countdowns, [None, None, None, None]);
    }

    #[test]
    fn the_action_is_published_as_a_key() {
        let (store, toasts) = toasts();
        let (subscription, mut mirror) = mirrored(&store);

        toasts.raise_with_action(Toast::warning("update_ready"), "restart");

        assert_eq!(
            open_in(&subscription, &mut mirror)[0].action_key.as_deref(),
            Some("restart")
        );
    }

    #[test]
    fn the_webview_sees_camel_case_fields() {
        let (store, toasts) = toasts();
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let toast_id = toasts.raise(Toast::success("saved").param("count", 2));

        let messages = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(subscription.messages());
        let StoreMessage::Patch { changes, .. } = &messages[1] else {
            panic!("expected a patch, got {messages:?}");
        };
        assert_eq!(
            changes[FIELD],
            json!([{"id": toast_id, "kind": "success", "messageKey": "saved", "params": {"count": 2}, "countdownMs": 8000, "actionKey": null}])
        );
    }

    #[test]
    fn toasts_raised_before_a_webview_subscribes_are_in_its_snapshot() {
        let (store, toasts) = toasts();
        toasts.raise(Toast::warning("no_audio_device"));

        let (subscription, mut mirror) = mirrored(&store);

        assert_eq!(open_in(&subscription, &mut mirror).len(), 1);
    }

    #[test]
    fn a_toast_has_a_higher_id_than_whatever_took_one_before_it() {
        let (_store, toasts) = toasts();

        let first = toasts.raise(Toast::info("one"));
        let of_a_module = next_toast_id();
        let second = toasts.raise(Toast::info("two"));

        assert!(first < of_a_module && of_a_module < second);
    }

    #[test]
    fn closing_a_toast_removes_it() {
        let (store, toasts) = toasts();
        let (subscription, mut mirror) = mirrored(&store);
        let first = toasts.raise(Toast::info("one"));
        let second = toasts.raise(Toast::info("two"));

        assert!(toasts.close(first, false));

        let open = open_in(&subscription, &mut mirror);
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].id, second);
        assert!(!toasts.close(first, false));
    }

    #[test]
    fn clicking_the_action_resolves_it() {
        let (_store, toasts) = toasts();
        let (toast_id, outcome) =
            toasts.raise_with_action(Toast::warning("update_ready"), "restart");

        toasts.close(toast_id, true);

        assert_eq!(outcome.blocking_recv(), Ok(ToastOutcome::Clicked));
    }

    #[test]
    fn closing_without_a_click_dismisses_the_action() {
        let (_store, toasts) = toasts();
        let (toast_id, outcome) =
            toasts.raise_with_action(Toast::warning("update_ready"), "restart");

        toasts.close(toast_id, false);

        assert_eq!(outcome.blocking_recv(), Ok(ToastOutcome::Dismissed));
    }

    #[test]
    fn the_oldest_toast_goes_when_too_many_are_open() {
        let (store, toasts) = toasts();
        let (first_id, first_outcome) = toasts.raise_with_action(Toast::info("first"), "open");
        for _ in 0..MAX_OPEN {
            toasts.raise(Toast::info("filler"));
        }

        let (subscription, mut mirror) = mirrored(&store);
        let open = open_in(&subscription, &mut mirror);
        assert_eq!(open.len(), MAX_OPEN);
        assert!(open.iter().all(|toast| toast.id != first_id));
        assert_eq!(first_outcome.blocking_recv(), Ok(ToastOutcome::Evicted));
    }

    #[test]
    fn any_thread_can_raise_a_toast() {
        let (store, toasts) = toasts();
        let toasts = Arc::new(toasts);

        let raisers: Vec<_> = (0..4)
            .map(|thread_number| {
                let toasts = Arc::clone(&toasts);
                thread::spawn(move || {
                    toasts.raise(Toast::info("from_thread").param("thread", thread_number))
                })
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
