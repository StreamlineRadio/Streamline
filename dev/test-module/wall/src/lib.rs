#![cfg(target_family = "wasm")]

use std::cell::RefCell;

use com_alice::playlist::client;
use com_alice::playlist::types::Song;
use exports::com_bob::wall::commands;
use exports::streamline::host::subscriber;
use streamline::host::state::{self, Entry, Message, Source};
use streamline::host::types::CallError;

wit_bindgen::generate!({
    path: [
        "../../../crates/plugin-api/wit",
        "../playlist/wit/playlist.wit",
        "wit/wall.wit",
        "wit/module.wit",
    ],
    world: "test:wall/wall",
    generate_all,
});

struct Module;

thread_local! {
    static SEEN: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// It follows the playlists from its start, whether there are any or not.
#[used]
#[unsafe(link_section = ".init_array")]
static AT_START: extern "C" fn() = {
    extern "C" fn at_start() {
        state::subscribe(&["com.alice:playlist@1".to_owned()]).unwrap();
    }
    at_start
};

impl commands::Guest for Module {
    fn ask_for(playlist: String, title: String) -> Result<u32, CallError> {
        let song = Song {
            title,
            played_by: None,
            seconds: 180.0,
        };
        client::add_song(&playlist, &song)
    }

    fn seen() -> Result<Vec<String>, CallError> {
        Ok(SEEN.take())
    }
}

impl subscriber::Guest for Module {
    fn receive(messages: Vec<Message>) {
        for message in &messages {
            SEEN.with_borrow_mut(|seen| seen.push(in_words(message)));
        }
    }
}

/// Such as `patch playlist-1 songs=[]`.
fn in_words(message: &Message) -> String {
    match message {
        Message::Snapshot(entries) => {
            let entries: Vec<_> = entries.iter().map(entry).collect();
            format!("snapshot [{}]", entries.join(", "))
        }
        Message::Patch(patch) => format!("patch {}", entry(patch)),
        Message::Live(live) => format!("live {}", entry(live)),
        Message::Removed(Source { instance, .. }) => format!("removed {instance}"),
        Message::Event(event) => {
            format!(
                "event {} {} {}",
                event.source.instance, event.name, event.payload
            )
        }
    }
}

fn entry(entry: &Entry) -> String {
    let fields = entry
        .fields
        .iter()
        .map(|field| format!(" {}={}", field.name, field.value));
    entry.source.instance.clone() + &fields.collect::<String>()
}

export!(Module);
