//! The state store (v1): in-memory state the host owns, never persisted.
//!
//! Each `(instance, interface)` entry holds the fields of that interface's schema. Publishing is
//! validated against the schema, then `seq` is bumped, then the change is fanned out. A
//! subscriber gets a snapshot tagged `(epoch, seq)`, then every patch, removal and event in
//! order. Live fields (positions, levels) skip that stream: a subscriber only sees their latest
//! value, at most 30 times a second.
//!
//! Real-time threads never publish. The meter fan-out thread and the tokio tasks do.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use serde::Serialize;
use serde_json::{Map, Value};
use specta::Type;
use specta_typescript::Unknown;
use tokio::sync::Notify;

/// Live values reach a subscriber at most once per interval: 30 Hz at most.
pub const LIVE_INTERVAL: Duration = Duration::from_millis(34);

/// Messages a subscriber may fall behind by before it gets a fresh snapshot instead.
pub const QUEUE_CAPACITY: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldType {
    Bool,
    Number,
    String,
    /// Any JSON value: lists, objects.
    Json,
}

/// The fields and events of one interface, like `streamline:deck@1`. Every field may be null.
#[derive(Debug, Clone, Default)]
pub struct InterfaceSchema {
    fields: BTreeMap<&'static str, (FieldType, bool)>,
    events: BTreeSet<&'static str>,
}

impl InterfaceSchema {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn field(mut self, name: &'static str, field_type: FieldType) -> Self {
        self.fields.insert(name, (field_type, false));
        self
    }

    /// Only the latest value counts, so it skips the sequenced stream.
    pub fn live_field(mut self, name: &'static str, field_type: FieldType) -> Self {
        self.fields.insert(name, (field_type, true));
        self
    }

    pub fn event(mut self, name: &'static str) -> Self {
        self.events.insert(name);
        self
    }
}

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

#[cfg(test)]
impl StoreMessage {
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

type EntryKey = (String, String);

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
        let mut inner = self.lock();
        let schema = inner
            .schemas
            .get(interface)
            .ok_or_else(|| PublishError::UnknownInterface(interface.to_owned()))?;
        let mut sequenced = Map::new();
        let mut live = Vec::new();
        for (field, value) in changes {
            let Some(&(field_type, is_live)) = schema.fields.get(field.as_str()) else {
                return Err(PublishError::UnknownField {
                    interface: interface.to_owned(),
                    field,
                });
            };
            if !field_type.accepts(&value) {
                return Err(PublishError::WrongType {
                    interface: interface.to_owned(),
                    field,
                    expected: field_type,
                });
            }
            if is_live {
                live.push((field, value));
            } else {
                sequenced.insert(field, value);
            }
        }

        let key = (instance.to_owned(), interface.to_owned());
        let created = !inner.entries.contains_key(&key);
        let entry = inner.entries.entry(key).or_default();
        entry.extend(live.iter().cloned());
        entry.extend(sequenced.clone());
        if !live.is_empty() {
            for queue in inner.subscribers() {
                let mut pending = queue.lock();
                for (field, value) in &live {
                    pending.live.insert(
                        (instance.to_owned(), interface.to_owned(), field.clone()),
                        value.clone(),
                    );
                }
            }
        }
        if created || !sequenced.is_empty() {
            inner.seq = inner.seq.wrapping_add(1);
            let message = StoreMessage::Patch {
                epoch: self.epoch,
                seq: inner.seq,
                instance: instance.to_owned(),
                interface: interface.to_owned(),
                changes: sequenced,
            };
            inner.fan_out(self.epoch, message);
        }
        Ok(())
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
        if !schema.events.contains(event) {
            return Err(PublishError::UnknownEvent {
                interface: interface.to_owned(),
                event: event.to_owned(),
            });
        }
        inner.seq = inner.seq.wrapping_add(1);
        let message = StoreMessage::Event {
            epoch: self.epoch,
            seq: inner.seq,
            instance: instance.to_owned(),
            interface: interface.to_owned(),
            event: event.to_owned(),
            payload,
        };
        inner.fan_out(self.epoch, message);
        Ok(())
    }

    pub fn remove(&self, instance: &str, interface: &str) {
        let mut inner = self.lock();
        let key = (instance.to_owned(), interface.to_owned());
        if inner.entries.remove(&key).is_none() {
            return;
        }
        for queue in inner.subscribers() {
            queue
                .lock()
                .live
                .retain(|(live_instance, live_interface, _), _| {
                    live_instance != instance || live_interface != interface
                });
        }
        inner.seq = inner.seq.wrapping_add(1);
        let message = StoreMessage::Removed {
            epoch: self.epoch,
            seq: inner.seq,
            instance: key.0,
            interface: key.1,
        };
        inner.fan_out(self.epoch, message);
    }

    /// The subscription starts with a snapshot. Once it falls `queue_capacity` messages
    /// behind, its queue is replaced with a fresh snapshot.
    pub fn subscribe(&self, queue_capacity: usize) -> Subscription {
        let mut inner = self.lock();
        let queue = Arc::new(SubscriberQueue {
            pending: Mutex::new(SubscriberState {
                messages: VecDeque::from([inner.snapshot(self.epoch)]),
                live: BTreeMap::new(),
            }),
            messages_ready: Notify::new(),
            capacity: queue_capacity,
        });
        inner.subscribers.push(Arc::downgrade(&queue));
        Subscription { queue }
    }

    fn lock(&self) -> MutexGuard<'_, StoreInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl StoreInner {
    fn snapshot(&self, epoch: u32) -> StoreMessage {
        StoreMessage::Snapshot {
            epoch,
            seq: self.seq,
            entries: self
                .entries
                .iter()
                .map(|((instance, interface), state)| StoreEntry {
                    instance: instance.clone(),
                    interface: interface.clone(),
                    state: state.clone(),
                })
                .collect(),
        }
    }

    /// Forgets dropped subscriptions and returns the live ones.
    fn subscribers(&mut self) -> Vec<Arc<SubscriberQueue>> {
        self.subscribers.retain(|queue| queue.strong_count() > 0);
        self.subscribers.iter().filter_map(Weak::upgrade).collect()
    }

    fn fan_out(&mut self, epoch: u32, message: StoreMessage) {
        let mut resync = None;
        for queue in self.subscribers() {
            let mut pending = queue.lock();
            if pending.messages.len() >= queue.capacity {
                pending.messages.clear();
                let snapshot = resync.get_or_insert_with(|| self.snapshot(epoch));
                pending.messages.push_back(snapshot.clone());
            } else {
                pending.messages.push_back(message.clone());
            }
            drop(pending);
            queue.messages_ready.notify_one();
        }
    }
}

impl FieldType {
    fn accepts(self, value: &Value) -> bool {
        matches!(
            (self, value),
            (_, Value::Null)
                | (Self::Json, _)
                | (Self::Bool, Value::Bool(_))
                | (Self::Number, Value::Number(_))
                | (Self::String, Value::String(_))
        )
    }
}

struct SubscriberQueue {
    pending: Mutex<SubscriberState>,
    messages_ready: Notify,
    capacity: usize,
}

impl SubscriberQueue {
    fn lock(&self) -> MutexGuard<'_, SubscriberState> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Default)]
struct SubscriberState {
    messages: VecDeque<StoreMessage>,
    live: BTreeMap<(String, String, String), Value>,
}

/// Dropping it unsubscribes.
pub struct Subscription {
    queue: Arc<SubscriberQueue>,
}

impl Subscription {
    /// Waits for messages, then returns all of them in order.
    pub async fn messages(&self) -> Vec<StoreMessage> {
        loop {
            let messages: Vec<_> = self.queue.lock().messages.drain(..).collect();
            if !messages.is_empty() {
                return messages;
            }
            self.queue.messages_ready.notified().await;
        }
    }

    /// Waits at least `LIVE_INTERVAL`, then until a live value changed, and returns the latest
    /// value of each live field that changed.
    pub async fn live_values(&self) -> Vec<LiveValue> {
        loop {
            tokio::time::sleep(LIVE_INTERVAL).await;
            let live = std::mem::take(&mut self.queue.lock().live);
            if !live.is_empty() {
                return live
                    .into_iter()
                    .map(|((instance, interface, field), value)| LiveValue {
                        instance,
                        interface,
                        field,
                        value,
                    })
                    .collect();
            }
        }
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
    use std::time::Instant;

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
    fn a_stale_live_value_cannot_bring_back_a_removed_instance() {
        let store = deck_store();
        let subscription = store.subscribe(QUEUE_CAPACITY);
        store
            .publish("deck-a", DECK, changes(json!({"position": 1.0})))
            .unwrap();
        let stale_live_values = block_on(subscription.live_values());
        store.remove("deck-a", DECK);

        let mut mirror = StoreMirror::default();
        for message in drain(&subscription) {
            mirror.apply(&message).unwrap();
        }
        mirror.apply_live(&stale_live_values);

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

        assert_eq!(
            block_on(subscription.live_values()),
            [LiveValue {
                instance: "deck-a".into(),
                interface: DECK.into(),
                field: "position".into(),
                value: json!(3.0),
            }]
        );
        assert!(
            subscription
                .queue
                .pending
                .lock()
                .unwrap()
                .messages
                .is_empty()
        );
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
    fn live_values_arrive_at_most_30_times_a_second() {
        let store = deck_store();
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let started = Instant::now();

        for position in [1.0, 2.0] {
            store
                .publish("deck-a", DECK, changes(json!({"position": position})))
                .unwrap();
            block_on(subscription.live_values());
        }

        assert!(started.elapsed() >= LIVE_INTERVAL * 2);
        assert!(LIVE_INTERVAL >= Duration::from_secs(1) / 30);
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
