//! The store reaches each webview over one channel: the sequenced stream (snapshot, patches,
//! events), and with it the latest live values, at most 30 times a second. On one channel the two
//! stay in order, so an old value never takes the place of a newer one.
//!
//! It sends one update, then waits for the webview to acknowledge it with `store_ack`. A webview
//! that is slow, or stuck behind a stalled main thread, falls behind in the store's bounded queue
//! and gets a fresh snapshot, instead of a backlog piling up in the event loop.
//!
//! The main window gets all of the store. The window of a module gets what its instance may read.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use streamline_core::store::{LIVE_INTERVAL, QUEUE_CAPACITY, Store, StoreUpdate, Subscription};
use streamline_plugin_host::Modules;
use tauri::async_runtime::JoinHandle;
use tauri::ipc::Channel;
use tauri::{Manager, Runtime, Webview, Window, WindowEvent};
use tokio::sync::Notify;

use crate::module_commands::popped_out_instance;

/// One subscription per webview. A reload, or a resync, subscribes again and replaces it.
#[derive(Default)]
pub struct StoreSubscriptions(Mutex<HashMap<String, WebviewSubscription>>);

struct WebviewSubscription {
    acknowledged: Arc<Notify>,
    task: JoinHandle<()>,
}

impl Drop for WebviewSubscription {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Sends a snapshot and then every patch, removal and event over `on_update`, with the latest
/// live values. It waits for `store_ack` after each update before it sends the next. Call it
/// again after a gap or a new epoch to resync.
#[tauri::command]
pub async fn store_subscribe<R: Runtime>(webview: Webview<R>, on_update: Channel<StoreUpdate>) {
    subscribe(
        readable_state(
            webview.label(),
            &webview.state::<Arc<Store>>(),
            &webview.state::<Arc<Modules>>(),
        ),
        &webview.state::<StoreSubscriptions>(),
        webview.label(),
        on_update,
    );
}

/// Tells the store the webview applied the last update it got.
#[tauri::command]
pub async fn store_ack<R: Runtime>(webview: Webview<R>) {
    webview
        .state::<StoreSubscriptions>()
        .acknowledge(webview.label());
}

impl StoreSubscriptions {
    fn acknowledge(&self, webview_label: &str) {
        if let Some(subscription) = self.lock().get(webview_label) {
            subscription.acknowledged.notify_one();
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, WebviewSubscription>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A closed window can't resync, so its task stops with it.
pub fn on_window_event<R: Runtime>(window: &Window<R>, event: &WindowEvent) {
    if matches!(event, WindowEvent::Destroyed) {
        window
            .state::<StoreSubscriptions>()
            .lock()
            .remove(window.label());
    }
}

fn readable_state(webview_label: &str, store: &Store, modules: &Modules) -> Subscription {
    match popped_out_instance(webview_label) {
        Some(instance_id) => modules.subscribe(instance_id),
        None => store.subscribe(QUEUE_CAPACITY),
    }
}

fn subscribe(
    subscription: Subscription,
    subscriptions: &StoreSubscriptions,
    webview_label: &str,
    on_update: Channel<StoreUpdate>,
) {
    let acknowledged = Arc::new(Notify::new());
    let task = tauri::async_runtime::spawn({
        let acknowledged = Arc::clone(&acknowledged);
        async move {
            let mut next_live = Instant::now();
            loop {
                let update = subscription.next(next_live).await;
                if !update.live.is_empty() {
                    next_live = Instant::now() + LIVE_INTERVAL;
                }
                if on_update.send(update).is_err() {
                    return;
                }
                acknowledged.notified().await;
            }
        }
    });

    subscriptions.lock().insert(
        webview_label.to_owned(),
        WebviewSubscription { acknowledged, task },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::sync::mpsc;
    use std::time::Duration;
    use streamline_core::store::{FieldType, InterfaceSchema, StoreMessage};
    use tauri::ipc::InvokeResponseBody;
    use tauri::test::{mock_builder, mock_context, noop_assets};

    const DECK: &str = "streamline:deck@1";
    const WAIT: Duration = Duration::from_secs(5);
    const QUIET: Duration = Duration::from_millis(200);

    fn deck_store() -> Store {
        let store = Store::new(3);
        store.register_interface(
            DECK,
            InterfaceSchema::new()
                .field("isPlaying", FieldType::Bool)
                .live_field("position", FieldType::Number),
        );
        store
    }

    fn everything(store: &Store) -> Subscription {
        store.subscribe(QUEUE_CAPACITY)
    }

    fn collecting_channel() -> (Channel<StoreUpdate>, mpsc::Receiver<Value>) {
        let (sender, received) = mpsc::channel();
        let channel = Channel::new(move |body| {
            let InvokeResponseBody::Json(json) = body else {
                panic!("channel sent raw bytes");
            };
            sender.send(serde_json::from_str(&json).unwrap()).unwrap();
            Ok(())
        });
        (channel, received)
    }

    fn change(value: Value) -> serde_json::Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn a_popout_reads_only_the_state_of_its_own_instance() {
        let store = Arc::new(deck_store());
        for instance in ["deck-a", "deck-b"] {
            store
                .publish(instance, DECK, change(json!({"isPlaying": true})))
                .unwrap();
        }
        let modules = Modules::new(Arc::clone(&store), []);
        let instances = |webview_label: &str| {
            let subscription = readable_state(webview_label, &store, &modules);
            let messages = tauri::async_runtime::block_on(subscription.messages());
            let [StoreMessage::Snapshot { entries, .. }] = &messages[..] else {
                panic!("{messages:?} is not a snapshot");
            };
            entries
                .iter()
                .map(|entry| entry.instance.clone())
                .collect::<Vec<_>>()
        };

        assert_eq!(instances("module-deck-a"), ["deck-a"]);
        assert_eq!(instances("main"), ["deck-a", "deck-b"]);
    }

    /// A store with one deck, and a webview that has its snapshot and still has to acknowledge it.
    struct Bridge {
        store: Store,
        subscriptions: StoreSubscriptions,
        updates: mpsc::Receiver<Value>,
    }

    impl Bridge {
        fn new() -> Self {
            let store = deck_store();
            store.publish("deck-a", DECK, change(json!({}))).unwrap();
            let subscriptions = StoreSubscriptions::default();
            let (on_update, updates) = collecting_channel();
            subscribe(everything(&store), &subscriptions, "main", on_update);
            let bridge = Self {
                store,
                subscriptions,
                updates,
            };
            assert_eq!(
                bridge.next_update(),
                json!({"messages": snapshot(1, json!({})), "live": []})
            );
            bridge
        }

        fn publish(&self, changes: Value) {
            self.store.publish("deck-a", DECK, change(changes)).unwrap();
        }

        /// More changes than the queue takes, so that a snapshot takes their place.
        fn overflow(&self) {
            for step in 0..=QUEUE_CAPACITY {
                self.publish(json!({"isPlaying": step % 2 == 0}));
            }
        }

        fn acknowledge(&self) {
            self.subscriptions.acknowledge("main");
        }

        fn next_update(&self) -> Value {
            self.updates.recv_timeout(WAIT).unwrap()
        }
    }

    fn live_position(position: f64) -> Value {
        json!([{"instance": "deck-a", "interface": DECK, "field": "position", "value": position}])
    }

    fn snapshot(seq: usize, state: Value) -> Value {
        json!([{
            "kind": "snapshot", "epoch": 3, "seq": seq,
            "entries": [{"instance": "deck-a", "interface": DECK, "state": state}]
        }])
    }

    #[test]
    fn webview_gets_the_snapshot_patches_and_live_values() {
        let bridge = Bridge::new();

        bridge.publish(json!({"isPlaying": true, "position": 12.5}));
        bridge.acknowledge();

        assert_eq!(
            bridge.next_update(),
            json!({
                "messages": [{
                    "kind": "patch", "epoch": 3, "seq": 2, "instance": "deck-a",
                    "interface": DECK, "changes": {"isPlaying": true}
                }],
                "live": live_position(12.5)
            })
        );
    }

    #[test]
    fn a_live_value_reaches_the_webview_after_the_older_snapshot_that_waits() {
        let bridge = Bridge::new();
        bridge.publish(json!({"position": 5.0}));
        bridge.overflow();
        bridge.publish(json!({"position": 6.0}));

        bridge.acknowledge();

        assert_eq!(
            bridge.next_update(),
            json!({
                "messages": snapshot(QUEUE_CAPACITY + 2, json!({"isPlaying": true, "position": 5.0})),
                "live": live_position(6.0)
            })
        );
    }

    #[test]
    fn a_snapshot_reaches_the_webview_after_the_older_live_value() {
        let bridge = Bridge::new();
        bridge.publish(json!({"position": 5.0}));
        bridge.acknowledge();
        assert_eq!(bridge.next_update()["live"], live_position(5.0));

        bridge.publish(json!({"position": 6.0}));
        bridge.overflow();
        bridge.acknowledge();

        assert_eq!(
            bridge.next_update(),
            json!({
                "messages": snapshot(QUEUE_CAPACITY + 2, json!({"isPlaying": true, "position": 6.0})),
                "live": []
            })
        );
    }

    #[test]
    fn subscribing_again_replaces_the_old_subscription() {
        let bridge = Bridge::new();

        let (on_update, second_updates) = collecting_channel();
        subscribe(
            everything(&bridge.store),
            &bridge.subscriptions,
            "main",
            on_update,
        );
        second_updates.recv_timeout(WAIT).unwrap();
        bridge.acknowledge();
        bridge.publish(json!({"isPlaying": true}));

        let update = second_updates.recv_timeout(WAIT).unwrap();
        assert_eq!(update["messages"][0]["seq"], 2);
        assert!(bridge.updates.recv_timeout(QUIET).is_err());
    }

    #[test]
    fn a_webview_that_never_acks_gets_a_snapshot_instead_of_a_backlog() {
        let bridge = Bridge::new();

        bridge.overflow();
        assert!(bridge.updates.recv_timeout(QUIET).is_err());

        bridge.acknowledge();
        assert_eq!(
            bridge.next_update()["messages"],
            snapshot(QUEUE_CAPACITY + 2, json!({"isPlaying": true}))
        );
    }

    #[test]
    fn a_destroyed_window_loses_its_subscription() {
        let store = Arc::new(deck_store());
        let app = mock_builder()
            .manage(Arc::clone(&store))
            .manage(StoreSubscriptions::default())
            .on_window_event(on_window_event)
            .build(mock_context(noop_assets()))
            .expect("mock app builds");
        let window = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .expect("mock window builds");
        let (on_update, updates) = collecting_channel();
        subscribe(
            everything(&store),
            &app.state::<StoreSubscriptions>(),
            "main",
            on_update,
        );
        updates.recv_timeout(WAIT).unwrap();

        on_window_event(&window.as_ref().window(), &WindowEvent::Destroyed);

        assert_eq!(
            updates.recv_timeout(WAIT),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
    }

    #[test]
    fn a_slow_webview_gets_only_the_latest_live_value() {
        let bridge = Bridge::new();
        bridge.publish(json!({"position": 1.0}));
        bridge.acknowledge();
        bridge.next_update();

        for position in [2.0, 3.0] {
            bridge.publish(json!({"position": position}));
        }
        assert!(bridge.updates.recv_timeout(QUIET).is_err());

        bridge.acknowledge();
        assert_eq!(
            bridge.next_update(),
            json!({"messages": [], "live": live_position(3.0)})
        );
    }

    #[test]
    fn a_webview_that_acks_at_once_gets_live_values_at_most_30_times_a_second() {
        let bridge = Bridge::new();
        let started = Instant::now();
        bridge.acknowledge();

        let mut live_updates = 0;
        while live_updates < 5 {
            bridge.publish(json!({"isPlaying": true, "position": 1.0}));
            live_updates += usize::from(bridge.next_update()["live"] != json!([]));
            bridge.acknowledge();
        }

        assert!(started.elapsed() >= LIVE_INTERVAL * 4);
    }
}
