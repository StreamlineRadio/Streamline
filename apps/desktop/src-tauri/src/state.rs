//! The store reaches each webview over two channels: the sequenced stream (snapshot, patches,
//! events) and the latest live values, at most 30 times a second.
//!
//! Each channel sends one batch, then waits for the webview to acknowledge it with `store_ack`.
//! A webview that is slow, or stuck behind a stalled main thread, falls behind in the store's
//! bounded queue and gets a fresh snapshot, instead of a backlog piling up in the event loop.
//!
//! The main window gets all of the store. The window of a module gets what its instance may read.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::Deserialize;
use specta::Type;
use streamline_core::store::{LiveValue, QUEUE_CAPACITY, Store, StoreMessage, Subscription};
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
    messages_acknowledged: Arc<Notify>,
    live_acknowledged: Arc<Notify>,
    tasks: [JoinHandle<()>; 2],
}

impl Drop for WebviewSubscription {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

/// The channel a batch was sent on.
#[derive(Debug, Clone, Copy, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum StoreStream {
    Messages,
    Live,
}

/// Sends a snapshot and then every patch, removal and event over `on_message`, and the latest
/// live values over `on_live`. Each channel sends a batch and waits for `store_ack` on its stream
/// before it sends the next. Call it again after a gap or a new epoch to resync.
#[tauri::command]
pub async fn store_subscribe<R: Runtime>(
    webview: Webview<R>,
    on_message: Channel<Vec<StoreMessage>>,
    on_live: Channel<Vec<LiveValue>>,
) {
    subscribe(
        readable_state(
            webview.label(),
            &webview.state::<Arc<Store>>(),
            &webview.state::<Arc<Modules>>(),
        ),
        &webview.state::<StoreSubscriptions>(),
        webview.label(),
        on_message,
        on_live,
    );
}

/// Tells the store the webview applied the last batch it got on `stream`.
#[tauri::command]
pub async fn store_ack<R: Runtime>(webview: Webview<R>, stream: StoreStream) {
    webview
        .state::<StoreSubscriptions>()
        .acknowledge(webview.label(), stream);
}

impl StoreSubscriptions {
    fn acknowledge(&self, webview_label: &str, stream: StoreStream) {
        if let Some(subscription) = self.lock().get(webview_label) {
            match stream {
                StoreStream::Messages => subscription.messages_acknowledged.notify_one(),
                StoreStream::Live => subscription.live_acknowledged.notify_one(),
            }
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, WebviewSubscription>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A closed window can't resync, so its tasks stop with it.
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
    on_message: Channel<Vec<StoreMessage>>,
    on_live: Channel<Vec<LiveValue>>,
) {
    let subscription = Arc::new(subscription);
    let messages_acknowledged = Arc::new(Notify::new());
    let live_acknowledged = Arc::new(Notify::new());
    let message_task = tauri::async_runtime::spawn({
        let subscription = Arc::clone(&subscription);
        let acknowledged = Arc::clone(&messages_acknowledged);
        async move {
            while on_message.send(subscription.messages().await).is_ok() {
                acknowledged.notified().await;
            }
        }
    });
    let live_task = tauri::async_runtime::spawn({
        let acknowledged = Arc::clone(&live_acknowledged);
        async move {
            while on_live.send(subscription.live_values().await).is_ok() {
                acknowledged.notified().await;
            }
        }
    });

    subscriptions.lock().insert(
        webview_label.to_owned(),
        WebviewSubscription {
            messages_acknowledged,
            live_acknowledged,
            tasks: [message_task, live_task],
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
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

    fn everything(store: &Store) -> Subscription {
        store.subscribe(QUEUE_CAPACITY)
    }

    fn collecting_channel<T: tauri::ipc::IpcResponse>() -> (Channel<T>, mpsc::Receiver<Value>) {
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

    #[test]
    fn webview_gets_the_snapshot_patches_and_live_values() {
        let store = deck_store();
        let subscriptions = StoreSubscriptions::default();
        let (on_message, messages) = collecting_channel::<Vec<StoreMessage>>();
        let (on_live, live) = collecting_channel::<Vec<LiveValue>>();

        subscribe(
            everything(&store),
            &subscriptions,
            "main",
            on_message,
            on_live,
        );
        assert_eq!(
            messages.recv_timeout(WAIT).unwrap(),
            json!([{"kind": "snapshot", "epoch": 3, "seq": 0, "entries": []}])
        );
        subscriptions.acknowledge("main", StoreStream::Messages);
        store
            .publish("deck-a", DECK, change(json!({"isPlaying": true})))
            .unwrap();
        store
            .publish("deck-a", DECK, change(json!({"position": 12.5})))
            .unwrap();

        assert_eq!(
            messages.recv_timeout(WAIT).unwrap(),
            json!([{
                "kind": "patch", "epoch": 3, "seq": 1, "instance": "deck-a",
                "interface": DECK, "changes": {"isPlaying": true}
            }])
        );
        assert_eq!(
            live.recv_timeout(WAIT).unwrap(),
            json!([{"instance": "deck-a", "interface": DECK, "field": "position", "value": 12.5}])
        );
    }

    #[test]
    fn subscribing_again_replaces_the_old_subscription() {
        let store = deck_store();
        let subscriptions = StoreSubscriptions::default();
        let (first_on_message, first_messages) = collecting_channel::<Vec<StoreMessage>>();
        let (first_on_live, _) = collecting_channel::<Vec<LiveValue>>();
        subscribe(
            everything(&store),
            &subscriptions,
            "main",
            first_on_message,
            first_on_live,
        );
        first_messages.recv_timeout(WAIT).unwrap();

        let (second_on_message, second_messages) = collecting_channel::<Vec<StoreMessage>>();
        let (second_on_live, _) = collecting_channel::<Vec<LiveValue>>();
        subscribe(
            everything(&store),
            &subscriptions,
            "main",
            second_on_message,
            second_on_live,
        );
        second_messages.recv_timeout(WAIT).unwrap();
        subscriptions.acknowledge("main", StoreStream::Messages);
        store
            .publish("deck-a", DECK, change(json!({"isPlaying": true})))
            .unwrap();

        assert_eq!(second_messages.recv_timeout(WAIT).unwrap()[0]["seq"], 1);
        assert!(first_messages.recv_timeout(QUIET).is_err());
    }

    #[test]
    fn a_webview_that_never_acks_gets_a_snapshot_instead_of_a_backlog() {
        let store = deck_store();
        let subscriptions = StoreSubscriptions::default();
        let (on_message, messages) = collecting_channel::<Vec<StoreMessage>>();
        let (on_live, _) = collecting_channel::<Vec<LiveValue>>();
        subscribe(
            everything(&store),
            &subscriptions,
            "main",
            on_message,
            on_live,
        );
        messages.recv_timeout(WAIT).unwrap();

        for step in 0..=QUEUE_CAPACITY {
            store
                .publish("deck-a", DECK, change(json!({"isPlaying": step % 2 == 0})))
                .unwrap();
        }
        assert!(messages.recv_timeout(QUIET).is_err());

        subscriptions.acknowledge("main", StoreStream::Messages);
        assert_eq!(
            messages.recv_timeout(WAIT).unwrap(),
            json!([{
                "kind": "snapshot", "epoch": 3, "seq": QUEUE_CAPACITY + 1,
                "entries": [{"instance": "deck-a", "interface": DECK, "state": {"isPlaying": true}}]
            }])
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
        let (on_message, messages) = collecting_channel::<Vec<StoreMessage>>();
        let (on_live, _) = collecting_channel::<Vec<LiveValue>>();
        subscribe(
            everything(&store),
            &app.state::<StoreSubscriptions>(),
            "main",
            on_message,
            on_live,
        );
        messages.recv_timeout(WAIT).unwrap();

        on_window_event(&window.as_ref().window(), &WindowEvent::Destroyed);

        assert_eq!(
            messages.recv_timeout(WAIT),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
    }

    #[test]
    fn live_values_wait_for_the_ack_and_then_send_the_latest() {
        let store = deck_store();
        let subscriptions = StoreSubscriptions::default();
        let (on_message, _) = collecting_channel::<Vec<StoreMessage>>();
        let (on_live, live) = collecting_channel::<Vec<LiveValue>>();
        subscribe(
            everything(&store),
            &subscriptions,
            "main",
            on_message,
            on_live,
        );
        store
            .publish("deck-a", DECK, change(json!({"position": 1.0})))
            .unwrap();
        live.recv_timeout(WAIT).unwrap();

        for position in [2.0, 3.0] {
            store
                .publish("deck-a", DECK, change(json!({"position": position})))
                .unwrap();
        }
        assert!(live.recv_timeout(QUIET).is_err());

        subscriptions.acknowledge("main", StoreStream::Live);
        assert_eq!(
            live.recv_timeout(WAIT).unwrap(),
            json!([{"instance": "deck-a", "interface": DECK, "field": "position", "value": 3.0}])
        );
    }
}
