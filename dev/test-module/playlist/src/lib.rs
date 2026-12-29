#![cfg(target_family = "wasm")]

use std::cell::RefCell;

use com_alice::playlist::types::Song;
use exports::com_alice::playlist::commands as playlist;
use exports::com_alice::raw::commands as raw;
use streamline::host::state::{self, Field, StateError};
use streamline::host::types::CallError;

wit_bindgen::generate!({
    path: [
        "../../../crates/plugin-api/wit",
        "wit/playlist.wit",
        "wit/raw.wit",
        "wit/module.wit",
    ],
    world: "test:playlist/playlist",
    generate_all,
});

const PLAYLIST: &str = "com.alice:playlist@1";

struct Module;

thread_local! {
    /// As JSON.
    static SONGS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

impl playlist::Guest for Module {
    fn add_song(song: Song) -> Result<u32, CallError> {
        let song = as_json(&song);
        SONGS.with_borrow_mut(|songs| songs.push(song.clone()));
        show_songs()?;
        state::emit(PLAYLIST, "songAdded", &song).map_err(failed)?;
        Ok(SONGS.with_borrow(Vec::len) as u32)
    }

    fn clear() -> Result<(), CallError> {
        SONGS.take();
        show_songs()?;
        state::emit(PLAYLIST, "cleared", "null").map_err(failed)
    }
}

impl raw::Guest for Module {
    fn publish(field: String, value: String) -> Result<(), CallError> {
        state::publish(PLAYLIST, &[Field { name: field, value }]).map_err(failed)
    }

    fn emit(event: String, payload: String) -> Result<(), CallError> {
        state::emit(PLAYLIST, &event, &payload).map_err(failed)
    }
}

fn show_songs() -> Result<(), CallError> {
    let songs = Field {
        name: "songs".to_owned(),
        value: SONGS.with_borrow(|songs| format!("[{}]", songs.join(","))),
    };
    state::publish(PLAYLIST, &[songs]).map_err(failed)
}

/// The titles of the tests need no escapes.
fn as_json(song: &Song) -> String {
    let played_by = match &song.played_by {
        Some(name) => format!("\"{name}\""),
        None => "null".to_owned(),
    };
    format!(
        "{{\"title\":\"{}\",\"playedBy\":{played_by},\"seconds\":{}}}",
        song.title, song.seconds
    )
}

fn failed(error: StateError) -> CallError {
    CallError::Failed(format!("{error:?}"))
}

export!(Module);
