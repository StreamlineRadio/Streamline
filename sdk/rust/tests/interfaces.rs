//! The SDK and the app have the same names for what is in the interfaces of the app.

use std::fmt::Debug;

use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use streamline_plugin_api::interfaces;
use streamline_plugin_api::{InterfaceId, InterfaceSchema};
use streamline_sdk::state::{self, Source};
use streamline_sdk::{deck, library, now_playing_source};

fn schema(interface: &str) -> InterfaceSchema {
    let interface: InterfaceId = interface.parse().unwrap();
    let mut all = interfaces::all().into_iter();
    all.find(|(name, _)| *name == interface)
        .expect("the app has it")
        .1
}

/// `shown` has another value than the default for every field, so each one counts.
fn assert_reads_every_field<T: DeserializeOwned + PartialEq + Debug>(
    interface: &str,
    shown: &Value,
) {
    let schema = schema(interface);
    let everything: T = serde_json::from_value(shown.clone()).unwrap();
    for name in shown.as_object().unwrap().keys() {
        assert!(schema.field_named(name).is_some(), "the app has no {name}");
        let mut without = shown.clone();
        without.as_object_mut().unwrap().remove(name);
        let without: T = serde_json::from_value(without).unwrap();
        assert_ne!(without, everything, "the SDK doesn't read {name}");
    }
}

fn event(interface: &str, name: &str, payload: Value) -> state::Event {
    assert!(schema(interface).has_event(name), "the app has no {name}");
    state::Event {
        source: Source {
            instance: "a".to_owned(),
            interface: interface.to_owned(),
        },
        name: name.to_owned(),
        payload: payload.to_string(),
    }
}

#[test]
fn a_deck_has_the_fields_and_the_events_of_the_app() {
    let shown = json!({
        "currentSong": {"id": null, "title": "Intro", "artist": "Alice", "album": null},
        "duration": 180.5,
        "isReady": true,
        "isPlaying": true,
        "isBuffering": true,
        "volume": 1,
        "acceptsFromQueue": true,
        "lastStartedAt": 1_800_000_000_000_u64,
        "loadId": 3,
        "loadingFile": "next.mp3",
        "startFailed": true,
        "position": 2.5,
        "level": {"peak": [0.5, 0.25], "rms": [0.1, 0]},
    });
    assert_reads_every_field::<deck::State>(deck::INTERFACE, &shown);

    let read = |name, payload| deck::Event::read(&event(deck::INTERFACE, name, payload));
    assert!(matches!(
        read("nearEnd", json!({"loadId": 3, "remaining": 9.5})),
        Some(deck::Event::NearEnd {
            load_id: 3,
            remaining: 9.5,
            ..
        })
    ));
    assert!(matches!(
        read("ended", json!({"loadId": 3, "isNew": true})),
        Some(deck::Event::Ended { load_id: 3, .. })
    ));
    assert!(matches!(
        read(
            "loadFailed",
            json!({"loadId": 3, "reason": "haunted", "file": "a.mp3", "byModule": true})
        ),
        Some(deck::Event::LoadFailed { load_id: 3, reason, file, by_module: true, .. })
            if reason == "haunted" && file == "a.mp3"
    ));
}

#[test]
fn a_library_has_the_fields_and_the_events_of_the_app() {
    let shown = json!({
        "folders": [{
            "id": "1",
            "name": "Rock",
            "children": [{"id": "2", "name": "Loud", "children": []}],
        }],
        "revision": 7,
        "imports": [{
            "id": 1,
            "state": "adding",
            "total": null,
            "done": 2,
            "alreadyThere": 1,
            "unreadable": ["/music/secret"],
        }],
    });
    assert_reads_every_field::<library::State>(library::INTERFACE, &shown);
    assert_eq!(library::INSTANCE, interfaces::LIBRARY_INSTANCE);

    let read = |payload| library::Event::read(&event(library::INTERFACE, "listsChanged", payload));
    assert!(matches!(
        read(json!({"revision": 7, "folderIds": ["1"]})),
        Some(library::Event::ListsChanged { revision: 7, folder_ids: Some(folder_ids), .. })
            if folder_ids == ["1"]
    ));
    assert!(matches!(
        read(json!({"revision": 7, "folderIds": null})),
        Some(library::Event::ListsChanged {
            folder_ids: None,
            ..
        })
    ));
}

#[test]
fn a_now_playing_source_has_the_fields_of_the_app() {
    let shown = json!({
        "nowPlaying": {"title": "Intro", "artist": "Alice", "album": null},
        "isPlaying": true,
        "lastStartedAt": 1_800_000_000_000_u64,
        "sendMetadata": true,
    });
    assert_reads_every_field::<now_playing_source::State>(now_playing_source::INTERFACE, &shown);

    let state: now_playing_source::State = serde_json::from_value(shown.clone()).unwrap();
    assert_eq!(serde_json::to_value(state).unwrap(), shown);
}

#[test]
fn an_event_that_the_sdk_does_not_know_is_no_event() {
    let mut unknown = event(deck::INTERFACE, "ended", json!({"loadId": 3}));
    unknown.name = "rewound".to_owned();
    assert_eq!(deck::Event::read(&unknown), None);

    let of_another = event(library::INTERFACE, "listsChanged", json!({"revision": 7}));
    assert_eq!(deck::Event::read(&of_another), None);
}
