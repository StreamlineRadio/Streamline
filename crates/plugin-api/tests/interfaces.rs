//! Within a major version an interface only grows. So these tests have every command, field and
//! event of it, and one that fails without a new one in it is a change that breaks modules.

use std::collections::BTreeMap;

use streamline_plugin_api::{Field, FieldType, InterfaceSchema, interfaces};

const DECK_WIT: &str = include_str!("../wit/interfaces/deck.wit");
const LIBRARY_WIT: &str = include_str!("../wit/interfaces/library.wit");

fn interface<'a>(wit: &'a str, name: &str) -> &'a str {
    let (_, from) = wit.split_once(&format!("\ninterface {name} {{")).unwrap();
    let (body, _) = from.split_once("\n}").unwrap();
    body
}

/// The functions of an interface in a WIT package, with their types.
fn functions<'a>(wit: &'a str, name: &str) -> BTreeMap<&'a str, &'a str> {
    interface(wit, name)
        .lines()
        .filter_map(|line| line.trim().split_once(": func"))
        .collect()
}

/// The types of a WIT package, such as `record song`, with the lines in them.
fn types(wit: &str) -> BTreeMap<&str, Vec<&str>> {
    let mut types = BTreeMap::new();
    let mut lines = interface(wit, "types")
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("///"));
    while let Some(line) = lines.next() {
        let name = line.strip_suffix(" {").unwrap();
        types.insert(
            name,
            lines.by_ref().take_while(|line| *line != "}").collect(),
        );
    }
    types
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

    assert_commands(DECK_WIT, &interfaces::deck(), commands);
}

fn assert_commands<const COUNT: usize>(
    wit: &str,
    schema: &InterfaceSchema,
    commands: [(&str, &str); COUNT],
) {
    assert_eq!(functions(wit, "commands"), BTreeMap::from(commands));
    let mut names = commands.map(|(name, _)| camel_case(name));
    names.sort();
    assert_eq!(schema.commands().collect::<Vec<_>>(), names);
}

#[test]
fn a_client_calls_the_same_commands_on_an_instance() {
    for wit in [DECK_WIT, LIBRARY_WIT] {
        let client: BTreeMap<_, _> = functions(wit, "client")
            .into_iter()
            .map(|(name, types)| {
                let types = types.strip_prefix("(instance: string").unwrap();
                (name, format!("({}", types.trim_start_matches(", ")))
            })
            .collect();

        let commands: BTreeMap<_, _> = functions(wit, "commands")
            .into_iter()
            .map(|(name, types)| (name, types.to_owned()))
            .collect();
        assert_eq!(client, commands);
    }
}

#[test]
fn the_library_has_these_commands_with_these_types() {
    let commands = [
        (
            "read-list",
            "(query: list-query) -> result<page, call-error>;",
        ),
        (
            "find-songs",
            "(songs: list<song-ref>) -> result<list<option<song>>, call-error>;",
        ),
        (
            "add-files",
            "(request: add-request) -> result<add-outcome, call-error>;",
        ),
        ("stop-adding", "(import-id: u64) -> result<_, call-error>;"),
        (
            "remove-songs",
            "(songs: list<string>) -> result<_, call-error>;",
        ),
        (
            "delete-files",
            "(songs: list<string>, permanently: bool) -> result<delete-outcome, call-error>;",
        ),
    ];

    assert_commands(LIBRARY_WIT, &interfaces::library(), commands);
}

/// A new field goes at the end and is an `option`, and `song-ref` can get new cases. The rest stays
/// as it is here, because plugins are built for it.
#[test]
fn the_values_of_the_library_have_these_types() {
    let expected = BTreeMap::from([
        (
            "record song",
            vec![
                "id: string,",
                "title: string,",
                "artist: option<string>,",
                "album: option<string>,",
                "duration: option<f64>,",
                "path: string,",
                "missing: bool,",
            ],
        ),
        ("record entry", vec!["id: u64,", "song: song,"]),
        (
            "record list-query",
            vec![
                "folder-id: string,",
                "text: option<string>,",
                "offset: u32,",
                "limit: option<u32>,",
            ],
        ),
        ("record page", vec!["entries: list<entry>,", "total: u32,"]),
        ("variant song-ref", vec!["id(string),", "path(string),"]),
        (
            "record add-request",
            vec!["paths: list<string>,", "folder-id: string,"],
        ),
        (
            "record add-outcome",
            vec!["import-id: option<u64>,", "refused: list<refused-path>,"],
        ),
        (
            "record refused-path",
            vec!["path: string,", "reason: string,"],
        ),
        (
            "record delete-outcome",
            vec![
                "deleted: list<string>,",
                "failed: list<failed-delete>,",
                "removal-failed: bool,",
            ],
        ),
        (
            "record failed-delete",
            vec!["song: string,", "reason: string,"],
        ),
    ]);

    assert_eq!(types(LIBRARY_WIT), expected);
}

#[test]
fn the_library_shows_this_state() {
    let library = interfaces::library();

    assert_fields(
        &library,
        false,
        &[
            ("folders", FieldType::Json),
            ("revision", FieldType::Number),
            ("undoSortFolderId", FieldType::String),
            ("undoFolders", FieldType::String),
            ("undoSongs", FieldType::String),
            ("imports", FieldType::Json),
        ],
    );
    assert!(library.has_event("listsChanged"));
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
fn the_master_only_shows_its_level() {
    let master = interfaces::master();

    assert_eq!(master.commands().count(), 0);
    assert_fields(&master, true, &[("level", FieldType::Json)]);
    assert_eq!(interfaces::MASTER_INSTANCE, "master");
}

#[test]
fn the_app_has_these_under_the_names_in_a_manifest() {
    let all = interfaces::all().map(|(interface, _)| interface.to_string());

    assert_eq!(
        all,
        [
            interfaces::DECK,
            interfaces::NOW_PLAYING_SOURCE,
            interfaces::LIBRARY,
            interfaces::MASTER
        ]
    );
    assert_eq!(
        all,
        [
            "streamline:deck@1",
            "streamline:now-playing-source@1",
            "streamline:library@1",
            "streamline:master@1"
        ]
    );
    let package = |wit: &'static str| wit.lines().next().unwrap();
    assert_eq!(package(DECK_WIT), "package streamline:deck@1.0.0;");
    assert_eq!(package(LIBRARY_WIT), "package streamline:library@1.0.0;");
}
