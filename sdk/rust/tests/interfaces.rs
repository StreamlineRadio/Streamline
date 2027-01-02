//! What a plugin gets of the interfaces of the app. The tests of the app itself compare these types
//! with what it really sends.

use serde_json::{Value, json};
use streamline_plugin_api::interfaces;
use streamline_sdk::state::{self, Followed, Message, Source};
use streamline_sdk::{deck, library, master, microphone, now_playing_source};

fn source(interface: &str) -> Source {
    Source {
        instance: "a".to_owned(),
        interface: interface.to_owned(),
    }
}

fn event(interface: &str, name: &str, payload: Value) -> state::Event {
    state::Event {
        source: source(interface),
        name: name.to_owned(),
        payload: payload.to_string(),
    }
}

/// What a deck becomes for a plugin that follows it.
fn followed(shown: Value) -> deck::State {
    let Value::Object(shown) = shown else {
        panic!("{shown} has no fields");
    };
    let fields = shown.into_iter().map(|(name, value)| state::Field {
        name,
        value: value.to_string(),
    });
    let mut decks = Followed::<deck::State>::new(deck::INTERFACE);
    let snapshot = Message::Snapshot(vec![state::Entry {
        source: source(deck::INTERFACE),
        fields: fields.collect(),
    }]);
    decks.apply(&snapshot).unwrap();
    decks.all().unwrap()["a"].clone()
}

#[test]
fn the_interfaces_and_their_instances_have_the_names_of_the_app() {
    let of_the_sdk = [
        deck::INTERFACE,
        now_playing_source::INTERFACE,
        library::INTERFACE,
        master::INTERFACE,
        microphone::INTERFACE,
    ];
    let of_the_app = interfaces::all().map(|(name, _)| name.to_string());
    assert_eq!(of_the_sdk, of_the_app.each_ref().map(String::as_str));
    assert_eq!(library::INSTANCE, interfaces::LIBRARY_INSTANCE);
    assert_eq!(master::INSTANCE, interfaces::MASTER_INSTANCE);
}

#[test]
fn a_field_that_a_deck_does_not_show_has_its_default() {
    let deck = followed(json!({"startFailed": true}));

    let mut expected = deck::State::default();
    expected.start_failed = true;
    assert_eq!(deck, expected);
    assert_eq!(deck.current_song, None);
    assert_eq!(deck.level.peak, (0.0, 0.0));
}

#[test]
fn a_plugin_goes_on_with_what_it_knows_when_a_later_app_shows_more() {
    let deck = followed(json!({
        "currentSong": {"id": "1", "title": "Intro", "artist": null, "album": null, "genre": "Pop"},
        "level": {"peak": [0.5, 0.25], "rms": [0.1, 0], "loudness": -23},
        "isPlaying": true,
        "tempo": {"bpm": 120},
    }));
    assert_eq!(deck.current_song.unwrap().title, "Intro");
    assert_eq!(deck.level.peak, (0.5, 0.25));
    assert!(deck.is_playing);

    let payload =
        json!({"loadId": 3, "reason": "haunted", "file": "a.mp3", "byModule": true, "tries": 2});
    let event = event(deck::INTERFACE, "loadFailed", payload);
    let Some(deck::Event::LoadFailed(failed)) = deck::Event::read(&event) else {
        panic!("it is no loadFailed");
    };
    let problem = match &*failed.reason {
        "missing" => "is gone",
        _ => "can't be played",
    };
    assert_eq!((failed.load_id, problem), (3, "can't be played"));
    assert!(failed.by_module);

    let import =
        json!({"id": 1, "state": "paused", "done": 2, "alreadyThere": 0, "unreadable": []});
    let import: library::Import = serde_json::from_value(import).unwrap();
    assert_eq!(import.state, "paused");
}

#[test]
fn an_event_that_the_sdk_does_not_know_is_no_event() {
    let unknown = event(deck::INTERFACE, "rewound", json!({"loadId": 3}));
    assert_eq!(deck::Event::read(&unknown), None);

    let of_another = event(library::INTERFACE, "listsChanged", json!({"revision": 7}));
    assert_eq!(deck::Event::read(&of_another), None);
}

/// A plugin that has a title for the listeners itself fills in what it knows.
#[test]
fn a_plugin_can_show_a_title_of_its_own() {
    let state = now_playing_source::State {
        now_playing: Some(now_playing_source::Song {
            title: "News".to_owned(),
            ..Default::default()
        }),
        is_playing: true,
        ..Default::default()
    };

    assert_eq!(
        serde_json::to_value(state).unwrap(),
        json!({
            "nowPlaying": {"title": "News", "artist": null, "album": null},
            "isPlaying": true,
            "lastStartedAt": null,
            "sendMetadata": false,
        })
    );
}
