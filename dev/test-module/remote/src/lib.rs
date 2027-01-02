#![cfg(target_family = "wasm")]

use std::cell::RefCell;
use std::collections::BTreeMap;

use exports::streamline::host::subscriber;
use exports::test::remote::commands;
use streamline::deck::client;
use streamline::host::engine;
use streamline::host::state::{self, Entry, Message, Source};
use streamline::host::types::CallError;

wit_bindgen::generate!({
    path: [
        "../../../crates/plugin-api/wit",
        "../../../crates/plugin-api/wit/interfaces/deck.wit",
        "wit/remote.wit",
    ],
    world: "test:remote/remote",
    generate_all,
});

struct Module;

/// The fields that each source shows, by its instance and its interface.
type Shown = BTreeMap<(String, String), BTreeMap<String, String>>;

thread_local! {
    static SHOWN: RefCell<Shown> = const { RefCell::new(BTreeMap::new()) };
    static EVENTS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

impl commands::Guest for Module {
    fn load(deck: String, song: String) -> Result<u64, CallError> {
        client::load(&deck, &song)
    }

    fn load_if_idle(deck: String, song: String) -> Result<Option<u64>, CallError> {
        client::load_if_idle(&deck, &song)
    }

    fn play(deck: String) -> Result<(), CallError> {
        client::play(&deck)
    }

    fn pause(deck: String) -> Result<(), CallError> {
        client::pause(&deck)
    }

    fn stop(deck: String) -> Result<(), CallError> {
        client::stop(&deck)
    }

    fn eject(deck: String) -> Result<(), CallError> {
        client::eject(&deck)
    }

    fn seek(deck: String, seconds: f64) -> Result<(), CallError> {
        client::seek(&deck, seconds)
    }

    fn set_volume(deck: String, volume: f64) -> Result<(), CallError> {
        client::set_volume(&deck, volume)
    }

    fn fade_out(deck: String, duration_ms: u32) -> Result<(), CallError> {
        client::fade_out(&deck, duration_ms)
    }

    fn play_at(deck: String, frame: u64) -> Result<u64, CallError> {
        client::play_at(&deck, frame)
    }

    fn stop_at(deck: String, frame: u64, fade_ms: u32) -> Result<u64, CallError> {
        client::stop_at(&deck, frame, fade_ms)
    }

    fn cancel_plan(deck: String, plan: u64) -> Result<bool, CallError> {
        client::cancel_plan(&deck, plan)
    }

    fn now() -> Result<u64, CallError> {
        engine::now().map_err(|error| CallError::Failed(format!("{error:?}")))
    }

    fn follow(interfaces: Vec<String>) -> Result<(), CallError> {
        state::subscribe(&interfaces).map_err(|error| CallError::Failed(format!("{error:?}")))
    }

    fn shown(instance: String, interface: String) -> Result<Option<String>, CallError> {
        Ok(SHOWN.with_borrow(|shown| shown.get(&(instance, interface)).map(as_json)))
    }

    fn events() -> Result<Vec<String>, CallError> {
        Ok(EVENTS.take())
    }

    fn crash() -> Result<(), CallError> {
        core::arch::wasm32::unreachable()
    }
}

impl subscriber::Guest for Module {
    fn receive(messages: Vec<Message>) {
        for message in messages {
            match message {
                Message::Snapshot(entries) => {
                    SHOWN.take();
                    entries.into_iter().for_each(show);
                }
                Message::Patch(entry) | Message::Live(entry) => show(entry),
                Message::Removed(source) => {
                    SHOWN.with_borrow_mut(|shown| shown.remove(&name(source)));
                }
                Message::Event(event) => EVENTS.with_borrow_mut(|events| {
                    let (instance, _) = name(event.source);
                    events.push(format!("{instance} {} {}", event.name, event.payload));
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
    SHOWN.with_borrow_mut(|shown| shown.entry(name(entry.source)).or_default().extend(fields));
}

fn name(source: Source) -> (String, String) {
    (source.instance, source.interface)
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
