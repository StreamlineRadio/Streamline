//! Within a major version an interface only grows. So these tests have every command, field and
//! event of it, and one that fails without a new one in it is a change that breaks modules.

use std::collections::BTreeMap;

use streamline_plugin_api::{Field, FieldType, InterfaceSchema, interfaces};

const DECK_WIT: &str = include_str!("../wit/interfaces/deck.wit");

/// The functions of an interface of the WIT package of the deck, with their types.
fn functions(interface: &str) -> BTreeMap<&'static str, &'static str> {
    let (_, from) = DECK_WIT
        .split_once(&format!("\ninterface {interface} {{"))
        .unwrap();
    let (body, _) = from.split_once("\n}").unwrap();
    body.lines()
        .filter_map(|line| line.trim().split_once(": func"))
        .collect()
}

fn camel_case(name: &str) -> String {
    let mut words = name.split('-');
    let first = words.next().unwrap().to_owned();
    words.fold(first, |name, word| {
        name + &word[..1].to_uppercase() + &word[1..]
    })
}

fn assert_fields(schema: &InterfaceSchema, live: bool, fields: &[(&str, FieldType)]) {
    for (name, field_type) in fields {
        let field = Field {
            field_type: *field_type,
            live,
        };
        assert_eq!(schema.field_named(name), Some(field), "{name}");
    }
}

#[test]
fn a_deck_has_these_commands_with_these_types() {
    let commands = [
        ("load", "(song: string) -> result<u64, call-error>;"),
        (
            "load-if-idle",
            "(song: string) -> result<option<u64>, call-error>;",
        ),
        ("play", "() -> result<_, call-error>;"),
        ("pause", "() -> result<_, call-error>;"),
        ("stop", "() -> result<_, call-error>;"),
        ("eject", "() -> result<_, call-error>;"),
        ("seek", "(seconds: f64) -> result<_, call-error>;"),
        ("set-volume", "(volume: f64) -> result<_, call-error>;"),
        ("fade-out", "(duration-ms: u32) -> result<_, call-error>;"),
    ];

    assert_eq!(functions("commands"), BTreeMap::from(commands));
    let mut names = commands.map(|(name, _)| camel_case(name));
    names.sort();
    assert_eq!(interfaces::deck().commands().collect::<Vec<_>>(), names);
}

#[test]
fn a_client_calls_the_same_commands_on_an_instance() {
    let client: BTreeMap<_, _> = functions("client")
        .into_iter()
        .map(|(name, types)| {
            let types = types.strip_prefix("(instance: string").unwrap();
            (name, format!("({}", types.trim_start_matches(", ")))
        })
        .collect();

    let commands: BTreeMap<_, _> = functions("commands")
        .into_iter()
        .map(|(name, types)| (name, types.to_owned()))
        .collect();
    assert_eq!(client, commands);
}

#[test]
fn a_deck_shows_this_state() {
    let deck = interfaces::deck();

    assert_fields(
        &deck,
        false,
        &[
            ("currentSong", FieldType::Json),
            ("duration", FieldType::Number),
            ("isReady", FieldType::Bool),
            ("isPlaying", FieldType::Bool),
            ("isBuffering", FieldType::Bool),
            ("volume", FieldType::Number),
            ("acceptsFromQueue", FieldType::Bool),
            ("lastStartedAt", FieldType::Number),
            ("loadId", FieldType::Number),
            ("loadingFile", FieldType::String),
            ("meter", FieldType::String),
            ("startFailed", FieldType::Bool),
        ],
    );
    assert_fields(
        &deck,
        true,
        &[("position", FieldType::Number), ("level", FieldType::Json)],
    );
    for event in ["nearEnd", "ended", "loadFailed"] {
        assert!(deck.has_event(event), "{event}");
    }
}

#[test]
fn a_now_playing_source_only_shows_state() {
    let source = interfaces::now_playing_source();

    assert_eq!(source.commands().count(), 0);
    assert_fields(
        &source,
        false,
        &[
            ("nowPlaying", FieldType::Json),
            ("isPlaying", FieldType::Bool),
            ("lastStartedAt", FieldType::Number),
            ("sendMetadata", FieldType::Bool),
        ],
    );
}

#[test]
fn the_app_has_both_under_the_names_in_a_manifest() {
    let all = interfaces::all().map(|(interface, _)| interface.to_string());

    assert_eq!(all, [interfaces::DECK, interfaces::NOW_PLAYING_SOURCE]);
    assert_eq!(
        all,
        ["streamline:deck@1", "streamline:now-playing-source@1"]
    );
    let package = DECK_WIT.lines().next().unwrap();
    assert_eq!(package, "package streamline:deck@1.0.0;");
}
