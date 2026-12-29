#![cfg(target_family = "wasm")]

use com_alice::playlist::client;
use com_alice::playlist::types::Song;
use exports::com_bob::wall::commands;
use streamline_sdk::state::{self, Entry, Message, Source};
use streamline_sdk::{CallError, Module};

streamline_sdk::generate!({
    path: ["../playlist/wit/playlist.wit", "wit/wall.wit", "wit/module.wit"],
    world: "test:wall/wall",
    generate_all,
});

#[derive(Default)]
struct Wall {
    seen: Vec<String>,
}

impl Module for Wall {
    /// It follows the playlists from its start, whether there are any or not.
    fn start() -> Self {
        state::subscribe(&["com.alice:playlist@1"]).unwrap();
        Wall::default()
    }

    fn receive(&mut self, message: Message) {
        self.seen.push(in_words(&message));
    }
}

impl commands::Guest for Wall {
    fn ask_for(playlist: String, title: String) -> Result<u32, CallError> {
        let song = Song {
            title,
            played_by: None,
            seconds: 180.0,
        };
        client::add_song(&playlist, &song)
    }

    fn seen() -> Result<Vec<String>, CallError> {
        Ok(Wall::with(|wall| std::mem::take(&mut wall.seen)))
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

streamline_sdk::module!(Wall);
export!(Wall);
