//! Whether the app is on air: at least one encoder is streaming to listeners.
//!
//! Whatever runs an encoder reports whether it is on air. Quitting asks first, and later the
//! update restart reads the same answer. The webview shows it as the `active` field of the
//! `streamline:on-air@1` store interface, which changes only when the app goes on or off air.
//!
//! A stream is on air while it is live or reconnecting after an outage. It is not while it makes
//! its first connection, once it has failed for good or stopped, and a file-only output is never
//! on air.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde_json::{Map, json};

use crate::store::{FieldType, InterfaceSchema, Store};

pub const INTERFACE: &str = "streamline:on-air@1";
pub const INSTANCE: &str = "host";
const FIELD: &str = "active";

pub struct OnAir {
    store: Arc<Store>,
    streaming: Mutex<BTreeSet<String>>,
}

impl OnAir {
    /// Registers the interface and publishes that the app is off air.
    pub fn new(store: Arc<Store>) -> Self {
        store.register_interface(
            INTERFACE,
            InterfaceSchema::new().field(FIELD, FieldType::Bool),
        );
        let on_air = Self {
            store,
            streaming: Mutex::default(),
        };
        on_air.publish(false);
        on_air
    }

    /// An encoder that stops, or is removed, reports `false`. A repeated report changes nothing.
    pub fn set(&self, encoder_id: &str, on_air: bool) {
        let mut streaming = self.lock();
        let was_on_air = !streaming.is_empty();
        if on_air {
            streaming.insert(encoder_id.to_owned());
        } else {
            streaming.remove(encoder_id);
        }
        let is_on_air = !streaming.is_empty();
        if is_on_air != was_on_air {
            self.publish(is_on_air);
        }
    }

    pub fn is_on_air(&self) -> bool {
        !self.lock().is_empty()
    }

    /// Runs under the lock, so the store gets the values in the order they changed.
    fn publish(&self, on_air: bool) {
        let mut changes = Map::new();
        changes.insert(FIELD.to_owned(), json!(on_air));
        self.store
            .publish(INSTANCE, INTERFACE, changes)
            .expect("the on-air interface is registered with an active field");
    }

    fn lock(&self) -> MutexGuard<'_, BTreeSet<String>> {
        self.streaming
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{QUEUE_CAPACITY, StoreMirror, Subscription};

    fn on_air() -> OnAir {
        OnAir::new(Arc::new(Store::new(1)))
    }

    /// What the store said after each message the subscription holds.
    fn said(subscription: &Subscription) -> Vec<bool> {
        let messages = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(subscription.messages());
        let mut mirror = StoreMirror::default();
        messages
            .iter()
            .map(|message| {
                mirror.apply(message).unwrap();
                mirror.state(INSTANCE, INTERFACE).unwrap()[FIELD]
                    .as_bool()
                    .unwrap()
            })
            .collect()
    }

    #[test]
    fn nothing_streams_at_first() {
        assert!(!on_air().is_on_air());
    }

    #[test]
    fn one_streaming_encoder_is_enough() {
        let on_air = on_air();

        on_air.set("main", true);

        assert!(on_air.is_on_air());
    }

    #[test]
    fn the_app_stays_on_air_until_the_last_encoder_stops() {
        let on_air = on_air();
        on_air.set("main", true);
        on_air.set("backup", true);

        on_air.set("main", false);
        assert!(on_air.is_on_air());

        on_air.set("backup", false);
        assert!(!on_air.is_on_air());
    }

    #[test]
    fn reporting_the_same_state_twice_counts_once() {
        let on_air = on_air();
        on_air.set("main", true);
        on_air.set("main", true);

        on_air.set("main", false);

        assert!(!on_air.is_on_air());
    }

    #[test]
    fn stopping_an_encoder_that_never_streamed_changes_nothing() {
        let on_air = on_air();
        on_air.set("main", true);

        on_air.set("other", false);

        assert!(on_air.is_on_air());
    }

    #[test]
    fn the_store_says_off_air_before_anything_streams() {
        let store = Arc::new(Store::new(1));
        let _on_air = OnAir::new(Arc::clone(&store));

        assert_eq!(said(&store.subscribe(QUEUE_CAPACITY)), [false]);
    }

    #[test]
    fn the_store_follows_the_app_on_and_off_air() {
        let store = Arc::new(Store::new(1));
        let on_air = OnAir::new(Arc::clone(&store));
        let subscription = store.subscribe(QUEUE_CAPACITY);

        on_air.set("main", true);
        on_air.set("main", false);

        assert_eq!(said(&subscription), [false, true, false]);
    }

    #[test]
    fn the_store_only_hears_when_the_app_goes_on_or_off_air() {
        let store = Arc::new(Store::new(1));
        let on_air = OnAir::new(Arc::clone(&store));
        let subscription = store.subscribe(QUEUE_CAPACITY);

        on_air.set("main", true);
        on_air.set("main", true);
        on_air.set("backup", true);
        on_air.set("main", false);
        on_air.set("other", false);
        on_air.set("backup", false);

        assert_eq!(said(&subscription), [false, true, false]);
    }
}
