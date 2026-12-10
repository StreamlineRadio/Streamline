//! The store reaches each webview over two channels: the sequenced stream (snapshot, patches,
//! events) and the latest live values, at most 30 times a second.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use streamline_core::store::{LiveValue, QUEUE_CAPACITY, Store, StoreMessage};
use tauri::async_runtime::JoinHandle;
use tauri::ipc::Channel;
use tauri::{Manager, Runtime, Webview};

/// One subscription per webview. A reload, or a resync, subscribes again and replaces it.
#[derive(Default)]
pub struct StoreSubscriptions(Mutex<HashMap<String, [JoinHandle<()>; 2]>>);

/// Sends a snapshot and then every patch, removal and event over `on_message`, and the latest
/// live values over `on_live`. Call it again after a gap or a new epoch to resync.
#[tauri::command]
pub async fn store_subscribe<R: Runtime>(
    webview: Webview<R>,
    on_message: Channel<StoreMessage>,
    on_live: Channel<Vec<LiveValue>>,
) {
    subscribe(
        &webview.state::<Arc<Store>>(),
        &webview.state::<StoreSubscriptions>(),
        webview.label(),
        on_message,
        on_live,
    );
}

fn subscribe(
    store: &Store,
    subscriptions: &StoreSubscriptions,
    webview_label: &str,
    on_message: Channel<StoreMessage>,
    on_live: Channel<Vec<LiveValue>>,
) {
    let subscription = Arc::new(store.subscribe(QUEUE_CAPACITY));
    let message_task = tauri::async_runtime::spawn({
        let subscription = Arc::clone(&subscription);
        async move {
            loop {
                for message in subscription.messages().await {
                    if on_message.send(message).is_err() {
                        return;
                    }
                }
            }
        }
    });
    let live_task = tauri::async_runtime::spawn(async move {
        while on_live.send(subscription.live_values().await).is_ok() {}
    });

    let replaced = subscriptions
        .0
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(webview_label.to_owned(), [message_task, live_task]);
    for task in replaced.into_iter().flatten() {
        task.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::sync::mpsc;
    use std::time::Duration;
    use streamline_core::store::{FieldType, InterfaceSchema};
    use tauri::ipc::InvokeResponseBody;

    const DECK: &str = "streamline:deck@1";
    const WAIT: Duration = Duration::from_secs(5);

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
    fn webview_gets_the_snapshot_patches_and_live_values() {
        let store = deck_store();
        let subscriptions = StoreSubscriptions::default();
        let (on_message, messages) = collecting_channel::<StoreMessage>();
        let (on_live, live) = collecting_channel::<Vec<LiveValue>>();

        subscribe(&store, &subscriptions, "main", on_message, on_live);
        store
            .publish("deck-a", DECK, change(json!({"isPlaying": true})))
            .unwrap();
        store
            .publish("deck-a", DECK, change(json!({"position": 12.5})))
            .unwrap();

        assert_eq!(
            messages.recv_timeout(WAIT).unwrap(),
            json!({"kind": "snapshot", "epoch": 3, "seq": 0, "entries": []})
        );
        assert_eq!(
            messages.recv_timeout(WAIT).unwrap(),
            json!({
                "kind": "patch", "epoch": 3, "seq": 1, "instance": "deck-a",
                "interface": DECK, "changes": {"isPlaying": true}
            })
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
        let (first_on_message, first_messages) = collecting_channel::<StoreMessage>();
        let (first_on_live, _) = collecting_channel::<Vec<LiveValue>>();
        subscribe(
            &store,
            &subscriptions,
            "main",
            first_on_message,
            first_on_live,
        );
        first_messages.recv_timeout(WAIT).unwrap();

        let (second_on_message, second_messages) = collecting_channel::<StoreMessage>();
        let (second_on_live, _) = collecting_channel::<Vec<LiveValue>>();
        subscribe(
            &store,
            &subscriptions,
            "main",
            second_on_message,
            second_on_live,
        );
        second_messages.recv_timeout(WAIT).unwrap();
        store
            .publish("deck-a", DECK, change(json!({"isPlaying": true})))
            .unwrap();

        assert_eq!(second_messages.recv_timeout(WAIT).unwrap()["seq"], 1);
        assert!(
            first_messages
                .recv_timeout(Duration::from_millis(200))
                .is_err()
        );
    }
}
