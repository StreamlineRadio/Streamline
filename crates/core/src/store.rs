//! The state store: in-memory state the host owns, never persisted.
//!
//! Each `(instance, interface)` entry holds the fields of that interface's schema. Publishing is
//! validated against the schema, then `seq` is bumped, then the change is fanned out. A
//! subscriber gets a snapshot tagged `(epoch, seq)`, then every patch, removal and event in
//! order. Live fields (positions, levels) skip that stream: a subscriber only sees their latest
//! value, at most 30 times a second.
//!
//! A subscriber may be limited to some of the entries. Of the others it doesn't even see a gap,
//! because it gets a `seq` of its own that counts only what it sees.
//!
//! Real-time threads never publish. The meter fan-out thread and the tokio tasks do.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{Map, Value};
use specta::Type;
use specta_typescript::Unknown;
pub use streamline_plugin_api::{FieldType, InterfaceSchema};
use tokio::sync::Notify;

/// Live values reach a subscriber at most once per interval: 30 Hz at most.
pub const LIVE_INTERVAL: Duration = Duration::from_millis(34);

/// Messages a subscriber may fall behind by before it gets a fresh snapshot instead.
pub const QUEUE_CAPACITY: usize = 256;

/// How long those messages may be together, in bytes of JSON. A snapshot doesn't count, and one
/// message that is longer by itself still gets through.
pub const QUEUE_BYTES: usize = 4 << 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PublishError {
    UnknownInterface(String),
    UnknownField {
        interface: String,
        field: String,
    },
    WrongType {
        interface: String,
        field: String,
        expected: FieldType,
    },
    UnknownEvent {
        interface: String,
        event: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct StoreEntry {
    pub instance: String,
    pub interface: String,
    #[specta(type = BTreeMap<String, Unknown>)]
    pub state: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum StoreMessage {
    Snapshot {
        epoch: u32,
        seq: u32,
        entries: Vec<StoreEntry>,
    },
    Patch {
        epoch: u32,
        seq: u32,
        instance: String,
        interface: String,
        #[specta(type = BTreeMap<String, Unknown>)]
        changes: Map<String, Value>,
    },
    Removed {
        epoch: u32,
        seq: u32,
        instance: String,
        interface: String,
    },
    Event {
        epoch: u32,
        seq: u32,
        instance: String,
        interface: String,
        event: String,
        #[specta(type = Unknown)]
        payload: Value,
    },
}

impl StoreMessage {
    /// The same message as the next one of another stream.
    fn numbered(mut self, number: u32) -> Self {
        let (Self::Snapshot { seq, .. }
        | Self::Patch { seq, .. }
        | Self::Removed { seq, .. }
        | Self::Event { seq, .. }) = &mut self;
        *seq = number;
        self
    }

    /// About how long the values in it are.
    fn bytes(&self) -> usize {
        match self {
            Self::Snapshot { .. } | Self::Removed { .. } => 0,
            Self::Patch { changes, .. } => changes.values().map(bytes).sum(),
            Self::Event { payload, .. } => bytes(payload),
        }
    }

    #[cfg(test)]
    fn position(&self) -> (u32, u32) {
        match self {
            Self::Snapshot { epoch, seq, .. }
            | Self::Patch { epoch, seq, .. }
            | Self::Removed { epoch, seq, .. }
            | Self::Event { epoch, seq, .. } => (*epoch, *seq),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LiveValue {
    pub instance: String,
    pub interface: String,
    pub field: String,
    #[specta(type = Unknown)]
    pub value: Value,
}

/// About how long a value is as JSON. In memory it can take 8 times as much.
fn bytes(value: &Value) -> usize {
    4 + match value {
        Value::String(text) => text.len(),
        Value::Array(values) => values.iter().map(bytes).sum(),
        Value::Object(fields) => fields
            .iter()
            .map(|(name, value)| name.len() + bytes(value))
            .sum(),
        _ => 0,
    }
}

type EntryKey = (String, String);

/// Whether a subscriber sees the entry of this instance and interface.
type Sees = Box<dyn Fn(&str, &str) -> bool + Send + Sync>;

pub struct Store {
    epoch: u32,
    inner: Mutex<StoreInner>,
}

#[derive(Default)]
struct StoreInner {
    seq: u32,
    schemas: HashMap<String, InterfaceSchema>,
    entries: BTreeMap<EntryKey, Map<String, Value>>,
    subscribers: Vec<Weak<SubscriberQueue>>,
}

impl Store {
    /// A subscriber that sees a different epoch knows the store it mirrored is gone.
    pub fn new(epoch: u32) -> Self {
        Self {
            epoch,
            inner: Mutex::new(StoreInner::default()),
        }
    }

    pub fn register_interface(&self, interface: &str, schema: InterfaceSchema) {
        self.lock().schemas.insert(interface.to_owned(), schema);
    }

    /// Sequenced fields go out as one patch. Live fields only replace the latest value. A new
    /// instance always gets a patch, even an empty one, so its creation is ordered.
    pub fn publish(
        &self,
        instance: &str,
        interface: &str,
        changes: Map<String, Value>,
    ) -> Result<(), PublishError> {
        self.put(instance, interface, changes, false)
    }

    /// Publishes a new entry in place of the one that is there. Subscribers get both at once, so
    /// the entry never seems gone.
    pub fn replace(
        &self,
        instance: &str,
        interface: &str,
        state: Map<String, Value>,
    ) -> Result<(), PublishError> {
        self.put(instance, interface, state, true)
    }

    fn put(
        &self,
        instance: &str,
        interface: &str,
        changes: Map<String, Value>,
        replaces: bool,
    ) -> Result<(), PublishError> {
        let mut inner = self.lock();
        let schema = inner
            .schemas
            .get(interface)
            .ok_or_else(|| PublishError::UnknownInterface(interface.to_owned()))?;
        let mut sequenced = Map::new();
        let mut live = Vec::new();
        for (field, value) in changes {
            let Some(known) = schema.field_named(&field) else {
                return Err(PublishError::UnknownField {
                    interface: interface.to_owned(),
                    field,
                });
            };
            if !accepts(known.field_type, &value) {
                return Err(PublishError::WrongType {
                    interface: interface.to_owned(),
                    field,
                    expected: known.field_type,
                });
            }
            if known.live {
                live.push((field, value));
            } else {
                sequenced.insert(field, value);
            }
        }

        let key = (instance.to_owned(), interface.to_owned());
        let removed = replaces
            .then(|| inner.take_out(self.epoch, instance, interface))
            .flatten();
        let created = !inner.entries.contains_key(&key);
        let entry = inner.entries.entry(key).or_default();
        entry.extend(live.iter().cloned());
        entry.extend(sequenced.clone());
        // Before the live values: a subscriber drops those of an entry it doesn't know yet.
        let patch = (created || !sequenced.is_empty()).then(|| StoreMessage::Patch {
            epoch: self.epoch,
            seq: 0,
            instance: instance.to_owned(),
            interface: interface.to_owned(),
            changes: sequenced,
        });
        let messages: Vec<_> = removed.into_iter().chain(patch).collect();
        inner.fan_out(self.epoch, instance, interface, &messages);
        if !live.is_empty() {
            for queue in inner.subscribers_of(instance, interface) {
                let mut pending = queue.lock();
                for (field, value) in &live {
                    pending.live.insert(
                        (instance.to_owned(), interface.to_owned(), field.clone()),
                        value.clone(),
                    );
                }
            }
        }
        Ok(())
    }

    /// Publishes all that one instance has as that of another.
    pub fn copy(&self, from: &str, to: &str, interface: &str) -> Result<(), PublishError> {
        let key = (from.to_owned(), interface.to_owned());
        let state = self.lock().entries.get(&key).cloned();
        self.publish(to, interface, state.unwrap_or_default())
    }

    /// Goes to the subscribers connected right now, once. Snapshots never hold events.
    pub fn emit(
        &self,
        instance: &str,
        interface: &str,
        event: &str,
        payload: Value,
    ) -> Result<(), PublishError> {
        let mut inner = self.lock();
        let schema = inner
            .schemas
            .get(interface)
            .ok_or_else(|| PublishError::UnknownInterface(interface.to_owned()))?;
        if !schema.has_event(event) {
            return Err(PublishError::UnknownEvent {
                interface: interface.to_owned(),
                event: event.to_owned(),
            });
        }
        let event = StoreMessage::Event {
            epoch: self.epoch,
            seq: 0,
            instance: instance.to_owned(),
            interface: interface.to_owned(),
            event: event.to_owned(),
            payload,
        };
        inner.fan_out(self.epoch, instance, interface, &[event]);
        Ok(())
    }

    pub fn remove(&self, instance: &str, interface: &str) {
        let mut inner = self.lock();
        if let Some(removed) = inner.take_out(self.epoch, instance, interface) {
            inner.fan_out(self.epoch, instance, interface, &[removed]);
        }
    }

    /// The instance and the interface of every entry that `sees` says yes to.
    pub fn list(&self, sees: impl Fn(&str, &str) -> bool) -> Vec<(String, String)> {
        self.lock()
            .entries
            .keys()
            .filter(|(instance, interface)| sees(instance, interface))
            .cloned()
            .collect()
    }

    /// The subscription starts with a snapshot. Once it falls `queue_capacity` messages or
    /// [`QUEUE_BYTES`] behind, its queue is replaced with a fresh snapshot.
    pub fn subscribe(&self, queue_capacity: usize) -> Subscription {
        self.subscribe_to(queue_capacity, |_, _| true)
    }

    /// A subscription to the entries that `sees` says yes to, given an instance and an
    /// interface. It is asked for every change, while the store is locked, so it can't use the
    /// store and has to be quick.
    pub fn subscribe_to(
        &self,
        queue_capacity: usize,
        sees: impl Fn(&str, &str) -> bool + Send + Sync + 'static,
    ) -> Subscription {
        let mut inner = self.lock();
        let sees: Sees = Box::new(sees);
        let queue = Arc::new(SubscriberQueue {
            pending: Mutex::new(SubscriberState {
                seq: inner.seq,
                messages: VecDeque::from([inner.snapshot(self.epoch, inner.seq, &sees)]),
                message_bytes: 0,
                live: BTreeMap::new(),
            }),
            messages_ready: Notify::new(),
            capacity: queue_capacity,
            sees,
        });
        inner.subscribers.push(Arc::downgrade(&queue));
        Subscription { queue }
    }

    fn lock(&self) -> MutexGuard<'_, StoreInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl StoreInner {
    fn snapshot(&self, epoch: u32, seq: u32, sees: &Sees) -> StoreMessage {
        StoreMessage::Snapshot {
            epoch,
            seq,
            entries: self
                .entries
                .iter()
                .filter(|((instance, interface), _)| sees(instance, interface))
                .map(|((instance, interface), state)| StoreEntry {
                    instance: instance.clone(),
                    interface: interface.clone(),
                    state: state.clone(),
                })
                .collect(),
        }
    }

    /// Forgets dropped subscriptions, and returns the others that see the entry.
    fn subscribers_of(&mut self, instance: &str, interface: &str) -> Vec<Arc<SubscriberQueue>> {
        self.subscribers.retain(|queue| queue.strong_count() > 0);
        self.subscribers
            .iter()
            .filter_map(Weak::upgrade)
            .filter(|queue| (queue.sees)(instance, interface))
            .collect()
    }

    /// Takes the entry out, with its live values that wait, and gives the message about it for
    /// `fan_out`. `None` when there is no such entry.
    fn take_out(&mut self, epoch: u32, instance: &str, interface: &str) -> Option<StoreMessage> {
        let key = (instance.to_owned(), interface.to_owned());
        self.entries.remove(&key)?;
        for queue in self.subscribers_of(instance, interface) {
            queue
                .lock()
                .live
                .retain(|(live_instance, live_interface, _), _| {
                    live_instance != instance || live_interface != interface
                });
        }
        Some(StoreMessage::Removed {
            epoch,
            seq: 0,
            instance: key.0,
            interface: key.1,
        })
    }

    /// Every subscriber gets these messages at once, with the numbers of its own stream.
    fn fan_out(&mut self, epoch: u32, instance: &str, interface: &str, messages: &[StoreMessage]) {
        if messages.is_empty() {
            return;
        }
        self.seq = self.seq.wrapping_add(messages.len() as u32);
        for queue in self.subscribers_of(instance, interface) {
            let mut pending = queue.lock();
            for message in messages {
                pending.seq = pending.seq.wrapping_add(1);
                let seq = pending.seq;
                pending.message_bytes += message.bytes();
                let is_full =
                    pending.messages.len() >= queue.capacity || pending.message_bytes > QUEUE_BYTES;
                if is_full && !pending.messages.is_empty() {
                    pending.start_over(self.snapshot(epoch, seq, &queue.sees));
                } else {
                    pending.messages.push_back(message.clone().numbered(seq));
                }
            }
            drop(pending);
            queue.messages_ready.notify_one();
        }
    }
}

fn accepts(field_type: FieldType, value: &Value) -> bool {
    matches!(
        (field_type, value),
        (_, Value::Null)
            | (FieldType::Json, _)
            | (FieldType::Bool, Value::Bool(_))
            | (FieldType::Number, Value::Number(_))
            | (FieldType::String, Value::String(_))
    )
}

struct SubscriberQueue {
    pending: Mutex<SubscriberState>,
    messages_ready: Notify,
    capacity: usize,
    sees: Sees,
}

impl SubscriberQueue {
    fn lock(&self) -> MutexGuard<'_, SubscriberState> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

struct SubscriberState {
    /// Of the last message it got.
    seq: u32,
    messages: VecDeque<StoreMessage>,
    message_bytes: usize,
    live: BTreeMap<(String, String, String), Value>,
}

impl SubscriberState {
    fn take_messages(&mut self) -> Vec<StoreMessage> {
        self.message_bytes = 0;
        self.messages.drain(..).collect()
    }

    fn take_live(&mut self) -> Vec<LiveValue> {
        std::mem::take(&mut self.live)
            .into_iter()
            .map(|((instance, interface, field), value)| LiveValue {
                instance,
                interface,
                field,
                value,
            })
            .collect()
    }

    /// Replaces everything that waits. A snapshot has the live values too.
    fn start_over(&mut self, snapshot: StoreMessage) {
        self.message_bytes = 0;
        self.messages = VecDeque::from([snapshot]);
        self.live.clear();
    }
}

/// What a subscriber gets next. The live values are never older than the messages, so they are
/// applied last.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct StoreUpdate {
    pub messages: Vec<StoreMessage>,
    pub live: Vec<LiveValue>,
}

/// Dropping it unsubscribes.
pub struct Subscription {
    queue: Arc<SubscriberQueue>,
}

impl Subscription {
    /// Waits for messages, then returns all of them in order.
    pub async fn messages(&self) -> Vec<StoreMessage> {
        loop {
            let messages = self.queue.lock().take_messages();
            if !messages.is_empty() {
                return messages;
            }
            self.queue.messages_ready.notified().await;
        }
    }

    /// Waits for messages, and from `live_from` on for live values too. Whoever calls it has to
    /// leave `LIVE_INTERVAL` between live values.
    ///
    /// Live values come after all messages that were sent before them, so a snapshot or a removal
    /// that is older never undoes them. They come along with the messages that wait, so a steady
    /// stream of messages never holds them up. Nothing is lost when this is dropped while it waits.
    pub async fn next(&self, mut live_from: Instant) -> StoreUpdate {
        loop {
            let is_live_time = Instant::now() >= live_from;
            if let Some(update) = self.waiting_update(is_live_time) {
                return update;
            }
            if is_live_time {
                live_from = Instant::now() + LIVE_INTERVAL;
            }
            tokio::select! {
                () = self.queue.messages_ready.notified() => {}
                () = tokio::time::sleep_until(live_from.into()) => {}
            }
        }
    }

    fn waiting_update(&self, is_live_time: bool) -> Option<StoreUpdate> {
        let mut pending = self.queue.lock();
        let update = StoreUpdate {
            messages: pending.take_messages(),
            live: if is_live_time {
                pending.take_live()
            } else {
                Vec::new()
            },
        };
        (!update.messages.is_empty() || !update.live.is_empty()).then_some(update)
    }
}

/// Applying a message needs a fresh snapshot first: subscribe again.
#[cfg(test)]
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ResyncNeeded;

/// A subscriber's copy of the store, following the subscriber rules: a snapshot replaces
/// everything, and any other message must carry the same epoch and the next seq. The webview
/// keeps its own copy in TypeScript; this one pins down the rules in tests.
#[cfg(test)]
#[derive(Debug, Default)]
pub(crate) struct StoreMirror {
    position: Option<(u32, u32)>,
    entries: BTreeMap<EntryKey, Map<String, Value>>,
}

#[cfg(test)]
impl StoreMirror {
    pub(crate) fn apply(&mut self, message: &StoreMessage) -> Result<(), ResyncNeeded> {
        if let StoreMessage::Snapshot {
            epoch,
            seq,
            entries,
        } = message
        {
            self.position = Some((*epoch, *seq));
            self.entries = entries
                .iter()
                .map(|entry| {
                    (
                        (entry.instance.clone(), entry.interface.clone()),
                        entry.state.clone(),
                    )
                })
                .collect();
            return Ok(());
        }
        let (epoch, seq) = message.position();
        if self.position != Some((epoch, seq.wrapping_sub(1))) {
            return Err(ResyncNeeded);
        }
        self.position = Some((epoch, seq));
        match message {
            StoreMessage::Patch {
                instance,
                interface,
                changes,
                ..
            } => self
                .entries
                .entry((instance.clone(), interface.clone()))
                .or_default()
                .extend(changes.clone()),
            StoreMessage::Removed {
                instance,
                interface,
                ..
            } => {
                self.entries.remove(&(instance.clone(), interface.clone()));
            }
            StoreMessage::Event { .. } | StoreMessage::Snapshot { .. } => {}
        }
        Ok(())
    }

    fn apply_live(&mut self, values: &[LiveValue]) {
        for live in values {
            if let Some(state) = self
                .entries
                .get_mut(&(live.instance.clone(), live.interface.clone()))
            {
                state.insert(live.field.clone(), live.value.clone());
            }
        }
    }

    pub(crate) fn state(&self, instance: &str, interface: &str) -> Option<&Map<String, Value>> {
        self.entries
            .get(&(instance.to_owned(), interface.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const DECK: &str = "streamline:deck@1";

    fn block_on<T>(future: impl Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
            .block_on(future)
    }

    fn changes(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    fn deck_store() -> Store {
        let store = Store::new(7);
        store.register_interface(
            DECK,
            InterfaceSchema::new()
                .field("isPlaying", FieldType::Bool)
                .field("volume", FieldType::Number)
                .field("currentSong", FieldType::Json)
                .live_field("position", FieldType::Number)
                .event("ended"),
        );
        store
    }

    fn drain(subscription: &Subscription) -> Vec<StoreMessage> {
        block_on(subscription.messages())
    }

    /// The live values that come next. The messages that come along are dropped.
    fn next_live(subscription: &Subscription) -> Vec<LiveValue> {
        block_on(async {
            loop {
                let live = subscription.next(Instant::now()).await.live;
                if !live.is_empty() {
                    return live;
                }
            }
        })
    }

    #[test]
    fn snapshot_comes_first_then_patches_in_order() {
        let store = deck_store();
        store
            .publish("deck-a", DECK, changes(json!({"isPlaying": false})))
            .unwrap();
        let subscription = store.subscribe(QUEUE_CAPACITY);

        store
            .publish("deck-a", DECK, changes(json!({"isPlaying": true})))
            .unwrap();
        store
            .publish("deck-b", DECK, changes(json!({"volume": 0.5})))
            .unwrap();

        assert_eq!(
            drain(&subscription),
            [
                StoreMessage::Snapshot {
                    epoch: 7,
                    seq: 1,
                    entries: vec![StoreEntry {
                        instance: "deck-a".into(),
                        interface: DECK.into(),
                        state: changes(json!({"isPlaying": false})),
                    }],
                },
                StoreMessage::Patch {
                    epoch: 7,
                    seq: 2,
                    instance: "deck-a".into(),
                    interface: DECK.into(),
                    changes: changes(json!({"isPlaying": true})),
                },
                StoreMessage::Patch {
                    epoch: 7,
                    seq: 3,
                    instance: "deck-b".into(),
                    interface: DECK.into(),
                    changes: changes(json!({"volume": 0.5})),
                },
            ]
        );
    }

    #[test]
    fn invalid_publishes_are_rejected_without_a_seq_bump() {
        let store = deck_store();
        let subscription = store.subscribe(QUEUE_CAPACITY);
        drain(&subscription);

        assert_eq!(
            store.publish("deck-a", "streamline:nope@1", changes(json!({"volume": 1}))),
            Err(PublishError::UnknownInterface("streamline:nope@1".into()))
        );
        assert_eq!(
            store.publish("deck-a", DECK, changes(json!({"tempo": 1}))),
            Err(PublishError::UnknownField {
                interface: DECK.into(),
                field: "tempo".into()
            })
        );
        assert_eq!(
            store.publish(
                "deck-a",
                DECK,
                changes(json!({"volume": 1, "isPlaying": "yes"}))
            ),
            Err(PublishError::WrongType {
                interface: DECK.into(),
                field: "isPlaying".into(),
                expected: FieldType::Bool
            })
        );
        assert_eq!(
            store.emit("deck-a", DECK, "exploded", Value::Null),
            Err(PublishError::UnknownEvent {
                interface: DECK.into(),
                event: "exploded".into()
            })
        );
        store
            .publish("deck-a", DECK, changes(json!({"volume": null})))
            .unwrap();

        let messages = drain(&subscription);
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].position(), (7, 1));
    }

    #[test]
    fn mirror_follows_the_stream() {
        let store = deck_store();
        store
            .publish("deck-a", DECK, changes(json!({"volume": 1})))
            .unwrap();
        store
            .publish("deck-b", DECK, changes(json!({"volume": 1})))
            .unwrap();
        let subscription = store.subscribe(QUEUE_CAPACITY);
        store
            .publish("deck-a", DECK, changes(json!({"isPlaying": true})))
            .unwrap();
        store.remove("deck-b", DECK);
        store.emit("deck-a", DECK, "ended", Value::Null).unwrap();

        let mut mirror = StoreMirror::default();
        for message in drain(&subscription) {
            mirror.apply(&message).unwrap();
        }

        assert_eq!(
            mirror.state("deck-a", DECK),
            Some(&changes(json!({"volume": 1, "isPlaying": true})))
        );
        assert_eq!(mirror.state("deck-b", DECK), None);
    }

    #[test]
    fn mirror_needs_a_resync_after_a_gap() {
        let store = deck_store();
        let subscription = store.subscribe(QUEUE_CAPACITY);
        for volume in [0.1, 0.2, 0.3] {
            store
                .publish("deck-a", DECK, changes(json!({"volume": volume})))
                .unwrap();
        }
        let mut messages = drain(&subscription);
        messages.remove(2);

        let mut mirror = StoreMirror::default();
        mirror.apply(&messages[0]).unwrap();
        mirror.apply(&messages[1]).unwrap();
        assert_eq!(mirror.apply(&messages[2]), Err(ResyncNeeded));
    }

    #[test]
    fn mirror_needs_a_resync_after_a_new_epoch() {
        let first_store = deck_store();
        let first_subscription = first_store.subscribe(QUEUE_CAPACITY);
        let mut mirror = StoreMirror::default();
        for message in drain(&first_subscription) {
            mirror.apply(&message).unwrap();
        }

        let restarted_store = Store::new(8);
        restarted_store.register_interface(
            DECK,
            InterfaceSchema::new().field("volume", FieldType::Number),
        );
        let restarted_subscription = restarted_store.subscribe(QUEUE_CAPACITY);
        drain(&restarted_subscription);
        restarted_store
            .publish("deck-a", DECK, changes(json!({"volume": 1})))
            .unwrap();
        let patch = drain(&restarted_subscription).remove(0);

        assert_eq!(patch.position(), (8, 1));
        assert_eq!(mirror.apply(&patch), Err(ResyncNeeded));
    }

    #[test]
    fn a_mirror_without_a_snapshot_needs_a_resync() {
        let patch = StoreMessage::Removed {
            epoch: 7,
            seq: 1,
            instance: "deck-a".into(),
            interface: DECK.into(),
        };
        assert_eq!(StoreMirror::default().apply(&patch), Err(ResyncNeeded));
    }

    #[test]
    fn a_slow_subscriber_gets_a_fresh_snapshot_instead_of_holding_anyone_up() {
        let store = deck_store();
        let slow = store.subscribe(4);
        let fast = store.subscribe(QUEUE_CAPACITY);

        for step in 0..10 {
            store
                .publish("deck-a", DECK, changes(json!({"volume": step})))
                .unwrap();
        }
        store.emit("deck-a", DECK, "ended", Value::Null).unwrap();

        let slow_messages = drain(&slow);
        assert!(slow_messages.len() <= 4, "{slow_messages:?}");
        assert!(matches!(slow_messages[0], StoreMessage::Snapshot { .. }));
        let mut mirror = StoreMirror::default();
        for message in &slow_messages {
            mirror.apply(message).unwrap();
        }
        assert_eq!(
            mirror.state("deck-a", DECK),
            Some(&changes(json!({"volume": 9})))
        );
        assert_eq!(drain(&fast).len(), 12);
    }

    /// A few large messages take as much memory as many small ones.
    #[test]
    fn a_subscriber_that_is_many_bytes_behind_gets_a_fresh_snapshot_too() {
        let store = deck_store();
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let title = "a".repeat(QUEUE_BYTES / 3);
        let song = |number: usize| json!({"currentSong": {"title": title, "number": number}});

        for number in 0..3 {
            store
                .publish("deck-a", DECK, changes(song(number)))
                .unwrap();
        }

        let messages = drain(&subscription);
        let [
            StoreMessage::Snapshot {
                seq: 3, entries, ..
            },
        ] = &messages[..]
        else {
            panic!("{} messages", messages.len());
        };
        assert_eq!(entries[0].state, changes(song(2)));
        store.publish("deck-a", DECK, changes(song(3))).unwrap();
        assert!(matches!(
            drain(&subscription)[..],
            [StoreMessage::Patch { seq: 4, .. }]
        ));
    }

    /// It is nowhere else: a snapshot has no events.
    #[test]
    fn an_event_that_is_larger_than_the_queue_reaches_a_subscriber_that_keeps_up() {
        let store = deck_store();
        let subscription = store.subscribe(QUEUE_CAPACITY);
        drain(&subscription);

        let large = json!("a".repeat(QUEUE_BYTES + 1));
        store.emit("deck-a", DECK, "ended", large).unwrap();
        assert!(matches!(
            drain(&subscription)[..],
            [StoreMessage::Event { .. }]
        ));
    }

    #[test]
    fn live_values_come_after_the_messages_from_before_them() {
        let store = deck_store();
        let subscription = store.subscribe(2);
        let publish = |change: Value| store.publish("deck-a", DECK, changes(change)).unwrap();
        let next = || block_on(subscription.next(Instant::now()));

        publish(json!({"position": 1}));
        let update = next();
        assert_eq!(update.messages.len(), 2);
        assert_eq!(update.live[0].value, json!(1));

        // The snapshot that takes the place of these has the position too.
        publish(json!({"position": 2}));
        for volume in 0..3 {
            publish(json!({"volume": volume}));
        }
        let update = next();
        assert!(matches!(
            update.messages[..],
            [StoreMessage::Snapshot { .. }]
        ));
        assert_eq!(update.live, []);
        publish(json!({"position": 3}));
        let update = next();
        assert_eq!(update.messages, []);
        assert_eq!(update.live[0].value, json!(3));
    }

    /// `sees` runs while the store publishes, so it finds what a subscriber on another thread can.
    #[test]
    fn a_new_entry_is_announced_before_its_first_live_value() {
        let store = deck_store();
        let queue = Arc::new(std::sync::OnceLock::<Weak<SubscriberQueue>>::new());
        let taken = Arc::new(Mutex::new(Vec::new()));
        let take = |queue: &Arc<SubscriberQueue>| {
            let subscription = Subscription {
                queue: Arc::clone(queue),
            };
            subscription.waiting_update(true)
        };
        let subscription = store.subscribe_to(QUEUE_CAPACITY, {
            let (queue, taken) = (Arc::clone(&queue), Arc::clone(&taken));
            move |_, _| {
                if let Some(queue) = queue.get().and_then(Weak::upgrade) {
                    taken.lock().unwrap().extend(take(&queue));
                }
                true
            }
        });
        drain(&subscription);
        queue.set(Arc::downgrade(&subscription.queue)).unwrap();

        store
            .publish("deck-a", DECK, changes(json!({"position": 1})))
            .unwrap();

        let mut taken = std::mem::take(&mut *taken.lock().unwrap());
        taken.extend(take(&subscription.queue));
        let counts: Vec<_> = taken
            .iter()
            .map(|update| (update.messages.len(), update.live.len()))
            .collect();
        assert_eq!(counts, [(1, 0), (0, 1)], "{taken:?}");
    }

    #[test]
    fn a_copy_has_all_that_the_other_instance_has_also_the_live_values() {
        let store = deck_store();
        let state = changes(json!({"volume": 0.5, "isPlaying": true, "position": 12.5}));
        store.publish("deck-a", DECK, state.clone()).unwrap();
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let mut mirror = StoreMirror::default();

        store.copy("deck-a", "deck-b", DECK).unwrap();
        store.remove("deck-a", DECK);

        let live = next_live(&subscription);
        let messages = drain(&store.subscribe(QUEUE_CAPACITY));
        mirror.apply(&messages[0]).unwrap();
        assert_eq!(mirror.state("deck-b", DECK), Some(&state));
        assert_eq!(mirror.state("deck-a", DECK), None);
        assert_eq!(live.len(), 1);
        assert_eq!(
            (live[0].instance.as_str(), &live[0].value),
            ("deck-b", &json!(12.5))
        );
    }

    #[test]
    fn live_values_keep_coming_while_messages_do() {
        let store = deck_store();
        let subscription = store.subscribe(QUEUE_CAPACITY);
        for step in 0..5 {
            store
                .publish(
                    "deck-a",
                    DECK,
                    changes(json!({"volume": step, "position": step})),
                )
                .unwrap();
            let update = block_on(subscription.next(Instant::now()));
            assert!(!update.messages.is_empty());
            assert_eq!(update.live[0].value, json!(step));
        }
    }

    #[test]
    fn live_values_wait_for_their_time_and_messages_dont() {
        let store = deck_store();
        let subscription = store.subscribe(QUEUE_CAPACITY);
        drain(&subscription);
        let live_from = Instant::now() + LIVE_INTERVAL;
        for (field, value) in [("position", 1), ("volume", 1)] {
            store
                .publish("deck-a", DECK, changes(json!({field: value})))
                .unwrap();
        }

        let update = block_on(subscription.next(live_from));
        assert_eq!((update.messages.len(), update.live.len()), (2, 0));
        let update = block_on(subscription.next(live_from));
        assert_eq!((update.messages.len(), update.live.len()), (0, 1));
        assert!(Instant::now() >= live_from);
        // So live values come 30 times a second at most.
        assert!(LIVE_INTERVAL >= Duration::from_secs(1) / 30);
    }

    #[test]
    fn a_limited_subscriber_gets_its_entries_without_a_gap_for_the_others() {
        let store = deck_store();
        for deck in ["deck-a", "deck-b"] {
            store
                .publish(deck, DECK, changes(json!({"volume": 0})))
                .unwrap();
        }
        let only_a = |instance: &str, _: &str| instance == "deck-a";
        let subscription = store.subscribe_to(QUEUE_CAPACITY, only_a);

        for deck in ["deck-b", "deck-a", "deck-b", "deck-a"] {
            store
                .publish(deck, DECK, changes(json!({"volume": 1, "position": 2})))
                .unwrap();
            store.emit(deck, DECK, "ended", Value::Null).unwrap();
        }
        store.remove("deck-b", DECK);
        store.remove("deck-a", DECK);

        let messages = drain(&subscription);
        assert_eq!(messages.len(), 6);
        let mut mirror = StoreMirror::default();
        mirror.apply(&messages[0]).unwrap();
        assert!(mirror.state("deck-a", DECK).is_some());
        for message in &messages {
            assert_eq!(mirror.state("deck-b", DECK), None);
            mirror.apply(message).unwrap();
        }
        assert_eq!(mirror.state("deck-a", DECK), None);
    }

    #[test]
    fn a_limited_subscriber_gets_only_its_live_values() {
        let store = deck_store();
        let subscription = store.subscribe_to(QUEUE_CAPACITY, |instance, _| instance == "deck-a");

        for deck in ["deck-a", "deck-b"] {
            store
                .publish(deck, DECK, changes(json!({"position": 1})))
                .unwrap();
        }

        let live = next_live(&subscription);
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].instance, "deck-a");
    }

    #[test]
    fn a_limited_subscriber_that_is_slow_gets_a_snapshot_of_its_entries_only() {
        let store = deck_store();
        let subscription = store.subscribe_to(2, |instance, _| instance == "deck-a");

        for volume in 0..5 {
            for deck in ["deck-a", "deck-b"] {
                store
                    .publish(deck, DECK, changes(json!({"volume": volume})))
                    .unwrap();
            }
        }

        let mut mirror = StoreMirror::default();
        for message in &drain(&subscription) {
            mirror.apply(message).unwrap();
        }
        assert_eq!(
            mirror.state("deck-a", DECK),
            Some(&changes(json!({"volume": 4})))
        );
        assert_eq!(mirror.state("deck-b", DECK), None);
    }

    #[test]
    fn the_list_has_the_entries_that_may_be_seen() {
        let store = deck_store();
        for deck in ["deck-a", "deck-b"] {
            store.publish(deck, DECK, Map::new()).unwrap();
        }

        let all = store.list(|_, _| true);
        let some = store.list(|instance, interface| instance == "deck-b" && interface == DECK);

        let entry = |deck: &str| (deck.to_owned(), DECK.to_owned());
        assert_eq!(all, [entry("deck-a"), entry("deck-b")]);
        assert_eq!(some, [entry("deck-b")]);
    }

    #[test]
    fn a_new_instance_is_announced_by_a_patch_even_when_its_first_publish_is_live() {
        let store = deck_store();
        let subscription = store.subscribe(QUEUE_CAPACITY);
        drain(&subscription);

        store
            .publish("deck-a", DECK, changes(json!({"position": 1.0})))
            .unwrap();

        assert_eq!(
            Vec::from(subscription.queue.lock().messages.clone()),
            [StoreMessage::Patch {
                epoch: 7,
                seq: 1,
                instance: "deck-a".into(),
                interface: DECK.into(),
                changes: Map::new(),
            }]
        );
    }

    #[test]
    fn an_entry_that_is_replaced_never_seems_gone_and_keeps_nothing() {
        let store = Arc::new(deck_store());
        store
            .publish(
                "deck-a",
                DECK,
                changes(json!({"volume": 1, "position": 5.0})),
            )
            .unwrap();
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let mut mirror = StoreMirror::default();
        for message in drain(&subscription) {
            mirror.apply(&message).unwrap();
        }

        let writer = Arc::clone(&store);
        let replacing = std::thread::spawn(move || {
            for _ in 0..20_000 {
                writer
                    .replace("deck-a", DECK, changes(json!({"isPlaying": true})))
                    .unwrap();
            }
        });
        while !replacing.is_finished() {
            for message in subscription.queue.lock().take_messages() {
                mirror.apply(&message).unwrap();
            }
            let state = mirror.state("deck-a", DECK);
            assert!(state.is_some(), "it seems gone");
        }
        replacing.join().unwrap();

        store
            .replace("deck-a", DECK, changes(json!({"isPlaying": false})))
            .unwrap();
        for message in drain(&subscription) {
            mirror.apply(&message).unwrap();
        }
        let state = changes(json!({"isPlaying": false}));
        assert_eq!(mirror.state("deck-a", DECK), Some(&state));
    }

    #[test]
    fn a_stale_live_value_cannot_bring_back_a_removed_instance() {
        let store = deck_store();
        let subscription = store.subscribe(QUEUE_CAPACITY);
        store
            .publish("deck-a", DECK, changes(json!({"position": 1.0})))
            .unwrap();
        let before = block_on(subscription.next(Instant::now()));
        assert!(!before.live.is_empty());
        store.remove("deck-a", DECK);

        let mut mirror = StoreMirror::default();
        for message in before.messages.iter().chain(&drain(&subscription)) {
            mirror.apply(message).unwrap();
        }
        mirror.apply_live(&before.live);

        assert_eq!(mirror.state("deck-a", DECK), None);
    }

    #[test]
    fn seq_wraps_around_and_the_mirror_follows() {
        let store = deck_store();
        store.lock().seq = u32::MAX;
        let subscription = store.subscribe(QUEUE_CAPACITY);

        store
            .publish("deck-a", DECK, changes(json!({"volume": 1})))
            .unwrap();

        let mut mirror = StoreMirror::default();
        let messages = drain(&subscription);
        assert_eq!(messages[1].position(), (7, 0));
        for message in &messages {
            mirror.apply(message).unwrap();
        }
        assert_eq!(
            mirror.state("deck-a", DECK),
            Some(&changes(json!({"volume": 1})))
        );
    }

    #[test]
    fn events_reach_connected_subscribers_once() {
        let store = deck_store();
        store
            .emit("deck-a", DECK, "ended", json!({"at": 1}))
            .unwrap();
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let snapshot = drain(&subscription);
        assert_eq!(
            snapshot,
            [StoreMessage::Snapshot {
                epoch: 7,
                seq: 1,
                entries: Vec::new()
            }]
        );

        store
            .emit("deck-a", DECK, "ended", json!({"at": 2}))
            .unwrap();

        assert_eq!(
            drain(&subscription),
            [StoreMessage::Event {
                epoch: 7,
                seq: 2,
                instance: "deck-a".into(),
                interface: DECK.into(),
                event: "ended".into(),
                payload: json!({"at": 2}),
            }]
        );
        assert_eq!(
            store
                .subscribe(QUEUE_CAPACITY)
                .queue
                .pending
                .lock()
                .unwrap()
                .messages
                .len(),
            1
        );
    }

    #[test]
    fn live_fields_keep_only_the_latest_value() {
        let store = deck_store();
        store
            .publish("deck-a", DECK, changes(json!({"isPlaying": true})))
            .unwrap();
        let subscription = store.subscribe(QUEUE_CAPACITY);
        drain(&subscription);

        for position in [1.0, 2.0, 3.0] {
            store
                .publish("deck-a", DECK, changes(json!({"position": position})))
                .unwrap();
        }

        let update = block_on(subscription.next(Instant::now()));
        assert_eq!(
            update.live,
            [LiveValue {
                instance: "deck-a".into(),
                interface: DECK.into(),
                field: "position".into(),
                value: json!(3.0),
            }]
        );
        assert_eq!(update.messages, []);
        let late_subscriber = store.subscribe(QUEUE_CAPACITY);
        assert_eq!(
            drain(&late_subscriber),
            [StoreMessage::Snapshot {
                epoch: 7,
                seq: 1,
                entries: vec![StoreEntry {
                    instance: "deck-a".into(),
                    interface: DECK.into(),
                    state: changes(json!({"isPlaying": true, "position": 3.0})),
                }],
            }]
        );
    }

    #[test]
    fn dropped_subscriptions_are_forgotten() {
        let store = deck_store();
        drop(store.subscribe(QUEUE_CAPACITY));
        store
            .publish("deck-a", DECK, changes(json!({"volume": 1})))
            .unwrap();
        assert!(store.inner.lock().unwrap().subscribers.is_empty());
    }
}
