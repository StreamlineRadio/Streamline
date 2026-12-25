//! The store reaches each webview over one channel: the sequenced stream (snapshot, patches,
//! events), and with it the latest live values, at most 30 times a second. On one channel the two
//! stay in order, so an old value never takes the place of a newer one.
//!
//! It sends one update, then waits for the webview to acknowledge it with `store_ack`. A webview
//! that is slow, or stuck behind a stalled main thread, falls behind in the store's bounded queue
//! and gets a fresh snapshot, instead of a backlog piling up in the event loop.
//!
//! The main window gets all of the store. The window of a module that popped out gets how that
//! module does. What the module itself follows goes to its UI in the same way, docked or popped
//! out: each subscription of a UI is one here, with its own channel and acknowledgements.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use streamline_core::store::{LIVE_INTERVAL, QUEUE_CAPACITY, Store, StoreUpdate, Subscription};
use tauri::async_runtime::JoinHandle;
use tauri::ipc::Channel;
use tauri::{Manager, Runtime, Webview, Window, WindowEvent};
use tokio::sync::Notify;

use crate::module_commands::popped_out_instance;

#[derive(Default)]
pub struct StoreSubscriptions(Mutex<HashMap<Subscriber, WebviewSubscription>>);

#[derive(PartialEq, Eq, Hash)]
struct Subscriber {
    webview_label: String,
    /// The number that the page gave to a subscription of a module. Its own has none.
    of_module: Option<u32>,
}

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
///
/// A page that calls it is new or missed something, so what the modules in it followed ends too.
/// They subscribe again after this.
#[tauri::command]
pub async fn store_subscribe<R: Runtime>(webview: Webview<R>, on_update: Channel<StoreUpdate>) {
    webview.state::<StoreSubscriptions>().start_page(
        webview.label(),
        &webview.state::<Arc<Store>>(),
        on_update,
    );
}

/// Tells the store the webview applied the last update it got.
#[tauri::command]
pub async fn store_ack<R: Runtime>(webview: Webview<R>) {
    webview
        .state::<StoreSubscriptions>()
        .acknowledge(webview.label(), None);
}

impl StoreSubscriptions {
    fn start_page(&self, webview_label: &str, store: &Store, on_update: Channel<StoreUpdate>) {
        let subscription = match popped_out_instance(webview_label) {
            Some(window_id) => {
                let window_id = window_id.to_owned();
                store.subscribe_to(QUEUE_CAPACITY, move |instance, _| instance == window_id)
            }
            None => store.subscribe(QUEUE_CAPACITY),
        };
        self.forget(webview_label);
        self.start(webview_label, None, |acknowledged| {
            send_updates(subscription, on_update, acknowledged)
        });
    }

    /// Follows the state for a module, until its instance ends. One with the same number in this
    /// webview ends.
    pub fn start_of_module(
        &self,
        webview_label: &str,
        number: u32,
        subscription: Subscription,
        instance_ended: impl Future<Output = ()> + Send + 'static,
        on_update: Channel<StoreUpdate>,
    ) {
        self.start(webview_label, Some(number), |acknowledged| async move {
            tokio::select! {
                () = instance_ended => {}
                () = send_updates(subscription, on_update, acknowledged) => {}
            }
        });
    }

    pub fn stop_of_module(&self, webview_label: &str, number: u32) {
        self.lock()
            .remove(&Subscriber::new(webview_label, Some(number)));
    }

    /// `of_module` is the number of a subscription of a module.
    pub fn acknowledge(&self, webview_label: &str, of_module: Option<u32>) {
        let subscriber = Subscriber::new(webview_label, of_module);
        if let Some(subscription) = self.lock().get(&subscriber) {
            subscription.acknowledged.notify_one();
        }
    }

    fn start<F: Future<Output = ()> + Send + 'static>(
        &self,
        webview_label: &str,
        of_module: Option<u32>,
        sending: impl FnOnce(Arc<Notify>) -> F,
    ) {
        let acknowledged = Arc::new(Notify::new());
        // Locked first, so the page can't acknowledge an update of a subscription that isn't in yet.
        let mut subscriptions = self.lock();
        let task = tauri::async_runtime::spawn(sending(Arc::clone(&acknowledged)));
        subscriptions.insert(
            Subscriber::new(webview_label, of_module),
            WebviewSubscription { acknowledged, task },
        );
    }

    /// Ends all that go to this webview.
    fn forget(&self, webview_label: &str) {
        self.lock()
            .retain(|subscriber, _| subscriber.webview_label != webview_label);
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<Subscriber, WebviewSubscription>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A closed window can't resync, so its task stops with it.
pub fn on_window_event<R: Runtime>(window: &Window<R>, event: &WindowEvent) {
    if matches!(event, WindowEvent::Destroyed) {
        window.state::<StoreSubscriptions>().forget(window.label());
    }
}

impl Subscriber {
    fn new(webview_label: &str, of_module: Option<u32>) -> Self {
        Subscriber {
            webview_label: webview_label.to_owned(),
            of_module,
        }
    }
}

async fn send_updates(
    subscription: Subscription,
    on_update: Channel<StoreUpdate>,
    acknowledged: Arc<Notify>,
) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::future::pending;
    use std::sync::mpsc;
    use std::time::Duration;
    use streamline_core::store::{FieldType, InterfaceSchema};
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
    fn a_popout_reads_only_the_state_of_its_own_window() {
        let store = deck_store();
        for instance in ["deck-a", "deck-b"] {
            store
                .publish(instance, DECK, change(json!({"isPlaying": true})))
                .unwrap();
        }
        let instances = |webview_label: &str| {
            let (on_update, updates) = collecting_channel();
            let subscriptions = StoreSubscriptions::default();
            subscriptions.start_page(webview_label, &store, on_update);
            let update = updates.recv_timeout(WAIT).unwrap();
            let entries = update["messages"][0]["entries"].as_array().unwrap();
            let instances = entries.iter().map(|entry| entry["instance"].clone());
            instances.collect::<Vec<_>>()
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
            subscriptions.start_page("main", &store, on_update);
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
            self.subscriptions.acknowledge("main", None);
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
        bridge
            .subscriptions
            .start_page("main", &bridge.store, on_update);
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
        let subscriptions = app.state::<StoreSubscriptions>();
        subscriptions.start_page("main", &store, on_update);
        let (on_update, updates_of_module) = collecting_channel();
        follow_for_module(&subscriptions, 1, &store, pending(), on_update);
        for updates in [&updates, &updates_of_module] {
            updates.recv_timeout(WAIT).unwrap();
        }

        on_window_event(&window.as_ref().window(), &WindowEvent::Destroyed);

        assert_ended(&updates);
        assert_ended(&updates_of_module);
    }

    fn follow_for_module(
        subscriptions: &StoreSubscriptions,
        number: u32,
        store: &Store,
        instance_ended: impl Future<Output = ()> + Send + 'static,
        on_update: Channel<StoreUpdate>,
    ) {
        let subscription = store.subscribe(QUEUE_CAPACITY);
        subscriptions.start_of_module("main", number, subscription, instance_ended, on_update);
    }

    fn assert_ended(updates: &mpsc::Receiver<Value>) {
        let next = updates.recv_timeout(WAIT);
        assert_eq!(next, Err(mpsc::RecvTimeoutError::Disconnected));
    }

    /// Whatever the page and the other modules in it do.
    #[test]
    fn each_subscription_of_a_module_waits_for_its_own_acknowledgements() {
        let bridge = Bridge::new();
        let [first, second] = [1, 2].map(|number| {
            let (on_update, updates) = collecting_channel();
            follow_for_module(
                &bridge.subscriptions,
                number,
                &bridge.store,
                pending(),
                on_update,
            );
            assert_eq!(
                updates.recv_timeout(WAIT).unwrap()["messages"],
                snapshot(1, json!({}))
            );
            updates
        });

        bridge.publish(json!({"isPlaying": true}));
        bridge.acknowledge();
        bridge.subscriptions.acknowledge("main", Some(2));
        bridge.subscriptions.acknowledge("module-a", Some(1));

        assert_eq!(bridge.next_update()["messages"][0]["seq"], 2);
        let update = second.recv_timeout(WAIT).unwrap();
        assert_eq!(update["messages"][0]["seq"], 2);
        assert!(first.recv_timeout(QUIET).is_err());

        bridge.subscriptions.stop_of_module("main", 1);
        assert_ended(&first);
        bridge.publish(json!({"isPlaying": false}));
        bridge.subscriptions.acknowledge("main", Some(2));
        assert!(second.recv_timeout(WAIT).is_ok());
    }

    #[test]
    fn what_a_module_follows_ends_with_its_instance_and_when_the_page_starts_over() {
        let bridge = Bridge::new();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let (on_update, updates) = collecting_channel();
        let ended = async move { drop(stopped.await) };
        follow_for_module(&bridge.subscriptions, 1, &bridge.store, ended, on_update);
        let (on_update, other_updates) = collecting_channel();
        follow_for_module(
            &bridge.subscriptions,
            2,
            &bridge.store,
            pending(),
            on_update,
        );
        for updates in [&updates, &other_updates] {
            updates.recv_timeout(WAIT).unwrap();
        }

        stop.send(()).unwrap();
        assert_ended(&updates);
        assert!(other_updates.recv_timeout(QUIET).is_err());

        let (on_update, _updates) = collecting_channel();
        bridge
            .subscriptions
            .start_page("main", &bridge.store, on_update);
        assert_ended(&other_updates);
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
