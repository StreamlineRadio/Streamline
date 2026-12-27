#![cfg(target_family = "wasm")]

use std::collections::BTreeMap;

use exports::test::librarian::commands;
use streamline_sdk::library::{
    self, AddEntriesRequest, AddOutcome, AddRequest, DeleteOutcome, Folder, INSTANCE, ListQuery,
    MoveEntriesRequest, MoveFolderRequest, Page, Song, SongRef,
};
use streamline_sdk::state::{self, Entry, Followed, Message};
use streamline_sdk::{CallError, Module};

// The commands of this module have the types of the library in them, and those have to be the ones of
// the SDK.
wit_bindgen::generate!({
    path: [
        "../../../crates/plugin-api/wit",
        "../../../crates/plugin-api/wit/interfaces/library.wit",
        "wit/librarian.wit",
    ],
    world: "test:librarian/librarian",
    with: {
        "streamline:host/types@1.0.0": streamline_sdk::bindings::streamline::host::types,
        "streamline:library/types@1.0.0": streamline_sdk::bindings::streamline::library::types,
    },
});

#[derive(Default)]
struct Librarian {
    shown: BTreeMap<String, String>,
    events: Vec<String>,
    watched: Option<Watched>,
    /// The library as a plugin has it that uses the SDK for that.
    followed: Option<Followed<library::State>>,
}

/// A folder of which this keeps the titles, as a list on the screen would.
struct Watched {
    folder_id: String,
    titles: Result<Vec<String>, CallError>,
}

impl Module for Librarian {
    fn start() -> Self {
        Librarian::default()
    }

    fn receive(&mut self, message: Message) {
        if let Some(followed) = &mut self.followed {
            followed.apply(&message).expect("the SDK has its type");
            return;
        }
        match &message {
            Message::Snapshot(entries) => {
                entries.iter().for_each(|entry| self.show(entry));
                self.read_again(None);
            }
            Message::Patch(entry) | Message::Live(entry) => {
                let has_folders = entry.fields.iter().any(|field| field.name == "folders");
                self.show(entry);
                // A folder that is gone has no event.
                if has_folders {
                    self.read_again(None);
                }
            }
            Message::Removed(_) => self.shown.clear(),
            Message::Event(event) => {
                self.events
                    .push(format!("{} {}", event.name, event.payload));
                if let Some(library::Event::ListsChanged(changed)) = library::Event::read(event) {
                    self.read_again(changed.folder_ids);
                }
            }
        }
    }
}

impl Librarian {
    fn show(&mut self, entry: &Entry) {
        let fields = entry.fields.iter();
        self.shown
            .extend(fields.map(|field| (field.name.clone(), field.value.clone())));
    }

    /// Reads the watched folder when it is one of these, which are all of them for `None`.
    fn read_again(&mut self, changed: Option<Vec<String>>) {
        if let Some(watched) = &mut self.watched
            && changed.is_none_or(|folder_ids| folder_ids.contains(&watched.folder_id))
        {
            watched.titles = titles(&watched.folder_id);
        }
    }
}

fn titles(folder_id: &str) -> Result<Vec<String>, CallError> {
    let mut titles = Vec::new();
    loop {
        let query = ListQuery {
            folder_id: folder_id.to_owned(),
            text: None,
            offset: titles.len() as u32,
            limit: None,
        };
        let page = library::read_list(INSTANCE, &query)?;
        if page.entries.is_empty() {
            return Ok(titles);
        }
        titles.extend(page.entries.into_iter().map(|entry| entry.song.title));
    }
}

impl commands::Guest for Librarian {
    fn read_list(query: ListQuery) -> Result<Page, CallError> {
        library::read_list(INSTANCE, &query)
    }

    fn find_songs(songs: Vec<SongRef>) -> Result<Vec<Option<Song>>, CallError> {
        library::find_songs(INSTANCE, &songs)
    }

    fn add_files(request: AddRequest) -> Result<AddOutcome, CallError> {
        library::add_files(INSTANCE, &request)
    }

    fn stop_adding(import_id: u64) -> Result<(), CallError> {
        library::stop_adding(INSTANCE, import_id)
    }

    fn remove_songs(songs: Vec<String>) -> Result<(), CallError> {
        library::remove_songs(INSTANCE, &songs)
    }

    fn delete_files(songs: Vec<String>, permanently: bool) -> Result<DeleteOutcome, CallError> {
        library::delete_files(INSTANCE, &songs, permanently)
    }

    fn create_folder(name: String, parent_id: Option<String>) -> Result<String, CallError> {
        library::create_folder(INSTANCE, &name, parent_id.as_deref())
    }

    fn rename_folder(folder_id: String, name: String) -> Result<(), CallError> {
        library::rename_folder(INSTANCE, &folder_id, &name)
    }

    fn move_folder(request: MoveFolderRequest) -> Result<(), CallError> {
        library::move_folder(INSTANCE, &request)
    }

    fn delete_folder(folder_id: String) -> Result<(), CallError> {
        library::delete_folder(INSTANCE, &folder_id)
    }

    fn add_entries(request: AddEntriesRequest) -> Result<Vec<Option<u64>>, CallError> {
        library::add_entries(INSTANCE, &request)
    }

    fn move_entries(request: MoveEntriesRequest) -> Result<Vec<Option<u64>>, CallError> {
        library::move_entries(INSTANCE, &request)
    }

    fn remove_entries(folder_id: String, entries: Vec<u64>) -> Result<(), CallError> {
        library::remove_entries(INSTANCE, &folder_id, &entries)
    }

    fn titles(folder_id: String) -> Result<Vec<String>, CallError> {
        titles(&folder_id)
    }

    fn follow() -> Result<(), CallError> {
        Ok(state::subscribe(&[library::INTERFACE])?)
    }

    fn shown() -> Result<String, CallError> {
        Ok(Librarian::with(|librarian| as_json(&librarian.shown)))
    }

    fn events() -> Result<Vec<String>, CallError> {
        Ok(Librarian::with(|librarian| {
            std::mem::take(&mut librarian.events)
        }))
    }

    fn watch(folder_id: String) -> Result<(), CallError> {
        Librarian::with(|librarian| {
            let titles = titles(&folder_id);
            librarian.watched = Some(Watched { folder_id, titles });
        });
        Ok(state::subscribe(&[library::INTERFACE])?)
    }

    fn watched() -> Result<Vec<String>, CallError> {
        Librarian::with(|librarian| match &librarian.watched {
            Some(watched) => watched.titles.clone(),
            None => Err(CallError::Failed("nothing".to_owned())),
        })
    }

    fn follow_with_the_sdk() -> Result<(), CallError> {
        Librarian::with(|librarian| {
            librarian.followed = Some(Followed::new(library::INTERFACE));
        });
        Ok(state::subscribe(&[library::INTERFACE])?)
    }

    fn folder_count() -> Result<Option<u32>, CallError> {
        Ok(Librarian::with(|librarian| {
            let all = librarian.followed.as_ref()?.all().ok()?;
            Some(count(&all.get(INSTANCE)?.folders))
        }))
    }
}

fn count(folders: &[Folder]) -> u32 {
    folders
        .iter()
        .map(|folder| 1 + count(&folder.children))
        .sum()
}

/// The values are JSON already, and the names need no escapes.
fn as_json(fields: &BTreeMap<String, String>) -> String {
    let fields: Vec<_> = fields
        .iter()
        .map(|(name, value)| format!("\"{name}\":{value}"))
        .collect();
    format!("{{{}}}", fields.join(","))
}

streamline_sdk::module!(Librarian);
export!(Librarian);
