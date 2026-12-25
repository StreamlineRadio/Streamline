#![cfg(target_family = "wasm")]

use std::cell::RefCell;
use std::collections::BTreeMap;

use exports::streamline::host::subscriber;
use exports::test::librarian::commands;
use streamline::host::state::{self, Entry, Message};
use streamline::host::types::CallError;
use streamline::library::client;
use streamline::library::types::{
    AddOutcome, AddRequest, DeleteOutcome, ListQuery, Page, Song, SongRef,
};

wit_bindgen::generate!({
    path: [
        "../../../crates/plugin-api/wit",
        "../../../crates/plugin-api/wit/interfaces/library.wit",
        "wit/librarian.wit",
    ],
    world: "test:librarian/librarian",
    generate_all,
});

/// The one instance of `streamline:library@1`.
const LIBRARY: &str = "library";

struct Module;

thread_local! {
    static SHOWN: RefCell<BTreeMap<String, String>> = const { RefCell::new(BTreeMap::new()) };
    static EVENTS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

impl commands::Guest for Module {
    fn read_list(query: ListQuery) -> Result<Page, CallError> {
        client::read_list(LIBRARY, &query)
    }

    fn find_songs(songs: Vec<SongRef>) -> Result<Vec<Option<Song>>, CallError> {
        client::find_songs(LIBRARY, &songs)
    }

    fn add_files(request: AddRequest) -> Result<AddOutcome, CallError> {
        client::add_files(LIBRARY, &request)
    }

    fn stop_adding(import_id: u64) -> Result<(), CallError> {
        client::stop_adding(LIBRARY, import_id)
    }

    fn remove_songs(songs: Vec<String>) -> Result<(), CallError> {
        client::remove_songs(LIBRARY, &songs)
    }

    fn delete_files(songs: Vec<String>, permanently: bool) -> Result<DeleteOutcome, CallError> {
        client::delete_files(LIBRARY, &songs, permanently)
    }

    fn titles(folder_id: String) -> Result<Vec<String>, CallError> {
        let mut titles = Vec::new();
        loop {
            let query = ListQuery {
                folder_id: folder_id.clone(),
                text: None,
                offset: titles.len() as u32,
                limit: None,
            };
            let page = client::read_list(LIBRARY, &query)?;
            if page.entries.is_empty() {
                return Ok(titles);
            }
            titles.extend(page.entries.into_iter().map(|entry| entry.song.title));
        }
    }

    fn follow() -> Result<(), CallError> {
        state::subscribe(&["streamline:library@1".to_owned()])
            .map_err(|error| CallError::Failed(format!("{error:?}")))
    }

    fn shown() -> Result<String, CallError> {
        Ok(SHOWN.with_borrow(as_json))
    }

    fn events() -> Result<Vec<String>, CallError> {
        Ok(EVENTS.take())
    }
}

impl subscriber::Guest for Module {
    fn receive(messages: Vec<Message>) {
        for message in messages {
            match message {
                Message::Snapshot(entries) => entries.into_iter().for_each(show),
                Message::Patch(entry) | Message::Live(entry) => show(entry),
                Message::Removed(_) => drop(SHOWN.take()),
                Message::Event(event) => EVENTS.with_borrow_mut(|events| {
                    events.push(format!("{} {}", event.name, event.payload));
                }),
            }
        }
    }
}

fn show(entry: Entry) {
    let fields = entry
        .fields
        .into_iter()
        .map(|field| (field.name, field.value));
    SHOWN.with_borrow_mut(|shown| shown.extend(fields));
}

/// The values are JSON already, and the names need no escapes.
fn as_json(fields: &BTreeMap<String, String>) -> String {
    let fields: Vec<_> = fields
        .iter()
        .map(|(name, value)| format!("\"{name}\":{value}"))
        .collect();
    format!("{{{}}}", fields.join(","))
}

export!(Module);
