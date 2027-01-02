//! The state that modules show each other: `streamline:host/state`, and what goes to the
//! `subscriber` of a module.

use std::collections::HashSet;
use std::sync::{Arc, PoisonError};

use serde_json::{Map, Value};
use streamline_core::store::{
    LiveValue, PublishError, QUEUE_CAPACITY, StoreEntry, StoreMessage, StoreUpdate, Subscription,
};
use wasmtime::component::Linker;

use crate::background::Role;
use crate::host_api::streamline::host::state::{Entry, Event, Field, Message, Source, StateError};
use crate::logic::InstanceState;
use crate::modules::{Contract, Interface, Modules};
use crate::payload::PayloadError;

/// The most that an instance may show, under all its interfaces together, in bytes of JSON. The
/// payload of an event has the same limit.
pub const MAX_STATE_BYTES: usize = 1 << 20;

/// The most that a module gets in one call. All that the instances show together can be more
/// than fits in its memory.
const MAX_BATCH_BYTES: usize = 2 << 20;

const STATE: &str = "streamline:host/state@1.0.0";
pub(crate) const SUBSCRIBER: &str = "streamline:host/subscriber@1.0.0";

/// Gives a module the functions for state. What an instance reads and shows depends on the
/// interfaces in its manifest.
pub(crate) fn link(
    linker: &mut Linker<InstanceState>,
    modules: &Arc<Modules>,
    contract: &Arc<Contract>,
) -> wasmtime::Result<()> {
    let mut state = linker.instance(STATE)?;
    let shared = || (Arc::clone(modules), Arc::clone(contract));

    let (modules, contract) = shared();
    state.func_wrap("list", move |store, ()| {
        Ok((modules.list(store.data(), &contract),))
    })?;
    let (modules, contract) = shared();
    state.func_wrap(
        "subscribe",
        move |mut store, (interfaces,): (Vec<String>,)| {
            let caller = store.data_mut();
            // Every copy of a module in Rust asks for nothing when it starts.
            if interfaces.is_empty() && matches!(caller.role, Role::BackgroundWork(_)) {
                return Ok((Ok(()),));
            }
            caller.must_be_the_instance("background work can't subscribe to state")?;
            Ok((modules.follow(caller, &contract, interfaces),))
        },
    )?;
    let (modules, contract) = shared();
    state.func_wrap("publish", move |store, (interface, changes)| {
        Ok((modules.publish(store.data(), &contract, interface, changes),))
    })?;
    let (modules, contract) = shared();
    state.func_wrap("emit", move |store, (interface, event, payload)| {
        Ok((modules.emit(store.data(), &contract, interface, event, payload),))
    })
}

impl Modules {
    fn list(&self, caller: &InstanceState, contract: &Contract) -> Vec<Source> {
        let own_id = caller.instance_id();
        self.store()
            .list(|instance, interface| contract.may_read(own_id, instance, interface))
            .into_iter()
            .map(|(instance, interface)| Source {
                instance,
                interface,
            })
            .collect()
    }

    fn follow(
        &self,
        caller: &mut InstanceState,
        contract: &Arc<Contract>,
        interfaces: Vec<String>,
    ) -> Result<(), StateError> {
        let subscription = self.read(caller.instance_id(), contract, interfaces)?;
        caller.subscription = Some(subscription);
        Ok(())
    }

    /// A subscription to these interfaces, for the instance `own_id`, which has this contract.
    pub(crate) fn read(
        &self,
        own_id: &str,
        contract: &Arc<Contract>,
        interfaces: Vec<String>,
    ) -> Result<Subscription, StateError> {
        for interface in &interfaces {
            // A plugin that brings it may come later.
            if !contract.implements(interface) && !contract.reads(interface) {
                self.known(interface)?;
                return Err(StateError::Denied(interface.clone()));
            }
        }
        let own_id = own_id.to_owned();
        let contract = Arc::clone(contract);
        let interfaces: HashSet<_> = interfaces.into_iter().collect();
        let sees = move |instance: &str, interface: &str| {
            interfaces.contains(interface) && contract.may_read(&own_id, instance, interface)
        };
        Ok(self.store().subscribe_to(QUEUE_CAPACITY, sees))
    }

    fn publish(
        &self,
        caller: &InstanceState,
        contract: &Contract,
        interface: String,
        fields: Vec<Field>,
    ) -> Result<(), StateError> {
        let known = self.own(contract, &interface)?;
        let mut published_now = caller
            .published
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut published = published_now.clone();
        let mut changes = Map::new();
        for field in &fields {
            published.insert((interface.clone(), field.name.clone()), field.value.len());
        }
        if published.values().sum::<usize>() > MAX_STATE_BYTES {
            return Err(StateError::TooLarge);
        }
        for Field { name, value } in fields {
            let Ok(value) = serde_json::from_str(&value) else {
                return Err(StateError::WrongType(name));
            };
            known
                .check_field(&name, &value)
                .map_err(|error| state_error(error, &name))?;
            changes.insert(name, value);
        }
        self.while_running(&caller.key, |store| {
            store.publish(&caller.key.id, &interface, changes)
        })
        .ok_or(StateError::NotRunning)??;
        *published_now = published;
        Ok(())
    }

    fn emit(
        &self,
        caller: &InstanceState,
        contract: &Contract,
        interface: String,
        event: String,
        payload: String,
    ) -> Result<(), StateError> {
        let known = self.own(contract, &interface)?;
        if payload.len() > MAX_STATE_BYTES {
            return Err(StateError::TooLarge);
        }
        let Ok(payload) = serde_json::from_str(&payload) else {
            return Err(StateError::WrongType(event));
        };
        known
            .check_event(&event, &payload)
            .map_err(|error| state_error(error, &event))?;
        self.while_running(&caller.key, |store| {
            store.emit(&caller.key.id, &interface, &event, payload)
        })
        .ok_or(StateError::NotRunning)??;
        Ok(())
    }

    /// The interface, when a module may show something under it.
    fn own(&self, contract: &Contract, interface: &str) -> Result<Interface<'_>, StateError> {
        match self.known(interface) {
            Ok(known) if contract.implements(interface) => Ok(known),
            Ok(_) => Err(StateError::Denied(interface.to_owned())),
            // The interfaces of a plugin go a moment before its instances do.
            Err(_) if contract.implements(interface) => Err(StateError::NotRunning),
            Err(error) => Err(error),
        }
    }

    fn known(&self, interface: &str) -> Result<Interface<'_>, StateError> {
        self.interface(interface)
            .map_err(|_| StateError::UnknownInterface(interface.to_owned()))
    }
}

/// `name` is that of the field or the event.
fn state_error(error: PayloadError, name: &str) -> StateError {
    match error {
        PayloadError::TooLarge => StateError::TooLarge,
        PayloadError::Wrong(_) => StateError::WrongType(name.to_owned()),
    }
}

impl From<PublishError> for StateError {
    fn from(error: PublishError) -> Self {
        match error {
            PublishError::UnknownInterface(interface) => StateError::UnknownInterface(interface),
            PublishError::UnknownField { field, .. } => StateError::UnknownField(field),
            PublishError::WrongType { field, .. } => StateError::WrongType(field),
            PublishError::UnknownEvent { event, .. } => StateError::UnknownEvent(event),
        }
    }
}

pub(crate) fn messages(update: StoreUpdate) -> Vec<Message> {
    let messages = update.messages.into_iter().map(Message::from);
    let live = update.live.into_iter().map(Message::from);
    messages.chain(live).collect()
}

impl From<LiveValue> for Message {
    fn from(live: LiveValue) -> Self {
        let changes = Map::from_iter([(live.field, live.value)]);
        Message::Live(entry(live.instance, live.interface, changes))
    }
}

impl From<StoreMessage> for Message {
    fn from(message: StoreMessage) -> Self {
        match message {
            StoreMessage::Snapshot { entries, .. } => Message::Snapshot(
                entries
                    .into_iter()
                    .map(
                        |StoreEntry {
                             instance,
                             interface,
                             state,
                         }| entry(instance, interface, state),
                    )
                    .collect(),
            ),
            StoreMessage::Patch {
                instance,
                interface,
                changes,
                ..
            } => Message::Patch(entry(instance, interface, changes)),
            StoreMessage::Removed {
                instance,
                interface,
                ..
            } => Message::Removed(Source {
                instance,
                interface,
            }),
            StoreMessage::Event {
                instance,
                interface,
                event,
                payload,
                ..
            } => Message::Event(Event {
                source: Source {
                    instance,
                    interface,
                },
                name: event,
                payload: payload.to_string(),
            }),
        }
    }
}

fn entry(instance: String, interface: String, state: Map<String, Value>) -> Entry {
    Entry {
        source: Source {
            instance,
            interface,
        },
        fields: state
            .into_iter()
            .map(|(name, value)| Field {
                name,
                value: value.to_string(),
            })
            .collect(),
    }
}

/// Divides messages over calls that a module can take.
pub(crate) fn batches(messages: Vec<Message>) -> Vec<Vec<Message>> {
    let mut batches = vec![Vec::new()];
    let mut batch_bytes = 0;
    for message in messages.into_iter().flat_map(split) {
        let message_bytes = bytes(&message);
        if batch_bytes + message_bytes > MAX_BATCH_BYTES {
            batches.push(Vec::new());
            batch_bytes = 0;
        }
        batch_bytes += message_bytes;
        batches.last_mut().expect("there is one").push(message);
    }
    batches.retain(|batch| !batch.is_empty());
    batches
}

/// A snapshot that is too large for one call becomes an empty one and a patch for each entry.
fn split(message: Message) -> Vec<Message> {
    match message {
        Message::Snapshot(entries)
            if entries.iter().map(entry_bytes).sum::<usize>() > MAX_BATCH_BYTES =>
        {
            let patches = entries.into_iter().map(Message::Patch);
            std::iter::once(Message::Snapshot(Vec::new()))
                .chain(patches)
                .collect()
        }
        other => vec![other],
    }
}

fn bytes(message: &Message) -> usize {
    match message {
        Message::Snapshot(entries) => entries.iter().map(entry_bytes).sum(),
        Message::Patch(entry) | Message::Live(entry) => entry_bytes(entry),
        Message::Event(event) => event.payload.len(),
        Message::Removed(_) => 0,
    }
}

fn entry_bytes(entry: &Entry) -> usize {
    entry
        .fields
        .iter()
        .map(|field| field.name.len() + field.value.len())
        .sum()
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use streamline_core::store::{InterfaceSchema, Store};
    use streamline_plugin_api::Manifest;
    use tokio::runtime::Builder;

    use super::*;

    const NOTES: &str = "test:notes@1";

    /// The interfaces that it brings are gone then, a moment before the instance is.
    #[test]
    fn a_module_that_is_being_turned_off_hears_that_it_isnt_running() {
        let modules = Modules::new(Arc::new(Store::new(1)), []);
        let manifest = Manifest::parse(
            r#"
            id = "com.alice.wall"
            name = "Wall"
            version = "1.0.0"
            author = "Alice"
            hostApi = "^1.0.0"
            kind = "headless"
            implements = ["com.alice:wall@1"]
            "#,
        );
        let contract = modules.contract(&manifest.unwrap());
        let refused = |interface| modules.own(&contract, interface).err();

        assert!(matches!(
            refused("com.alice:wall@1"),
            Some(StateError::NotRunning)
        ));
        assert!(matches!(
            refused("com.bob:notes@1"),
            Some(StateError::UnknownInterface(_))
        ));
    }

    /// An event is nowhere else, so one that is refused here is better than one that nobody gets.
    #[test]
    fn a_subscriber_that_keeps_up_gets_every_event_that_a_module_may_send() {
        let store = Store::new(1);
        store.register_interface(NOTES, InterfaceSchema::new().event("rang"));
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let next = || {
            let runtime = Builder::new_current_thread().build().unwrap();
            runtime.block_on(subscription.messages())
        };
        next();

        for item in [
            "0,",
            "\"\",",
            "[0],",
            "{},",
            "[[0,0]],",
            "{\"a\":0},",
            "1e9,",
        ] {
            let items = item.repeat((MAX_STATE_BYTES - 3) / item.len());
            let text = format!("[{items}0]");
            assert!(text.len() <= MAX_STATE_BYTES);
            let payload: Value = serde_json::from_str(&text).unwrap();

            store.emit("a", NOTES, "rang", payload).unwrap();
            store.emit("a", NOTES, "rang", json!(1)).unwrap();

            let messages = next();
            let [StoreMessage::Event { .. }, StoreMessage::Event { .. }] = &messages[..] else {
                panic!("{item} gives {} messages without the event", messages.len());
            };
        }
    }
}
