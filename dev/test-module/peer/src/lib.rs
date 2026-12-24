#![cfg(target_family = "wasm")]

use std::cell::{Cell, RefCell};

use exports::streamline::host::subscriber;
use exports::test::notes::commands::{self as notes, Note};
use exports::test::relay::commands as relay;
use streamline::host::state::{self, Entry, Field, Message, Source, StateError};
use streamline::host::types::CallError;
use test::peer::gate;
use test::relay::client;

wit_bindgen::generate!({
    path: ["../../../crates/plugin-api/wit", "wit/notes.wit", "wit/relay.wit", "wit/peer.wit"],
    world: "test:peer/peer",
    generate_all,
});

struct Module;

thread_local! {
    static CALLS: Cell<u32> = const { Cell::new(0) };
    static RECEIVED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static FOLLOWS_FROM_START: Cell<bool> = const { Cell::new(false) };
}

#[used]
#[unsafe(link_section = ".init_array")]
static AT_START: extern "C" fn() = {
    extern "C" fn at_start() {
        if let Some(interface) = gate::follow_at_start() {
            state::subscribe(&[interface]).unwrap();
            FOLLOWS_FROM_START.set(true);
        }
    }
    at_start
};

impl notes::Guest for Module {
    fn shout_note(note: Note) -> Result<Note, CallError> {
        if note.text.is_empty() {
            return Err(CallError::Failed(format!("note {} is empty", note.note_id)));
        }
        Ok(Note {
            text: note.text.to_uppercase(),
            ..note
        })
    }

    fn count() -> Result<u32, CallError> {
        CALLS.set(CALLS.get() + 1);
        Ok(CALLS.get())
    }

    fn count_notes(notes: Vec<Option<Note>>) -> Result<u32, CallError> {
        Ok(notes.len() as u32)
    }

    fn fill(bytes: u32) -> Result<String, CallError> {
        Ok("a".repeat(bytes as usize))
    }

    fn wait() -> Result<(), CallError> {
        gate::wait();
        Ok(())
    }

    fn trap() -> Result<(), CallError> {
        core::arch::wasm32::unreachable()
    }

    fn publish(interface: String, field: String, value: String) -> Result<(), CallError> {
        state::publish(&interface, &[Field { name: field, value }]).map_err(failed)
    }

    fn emit(interface: String, event: String, payload: String) -> Result<(), CallError> {
        state::emit(&interface, &event, &payload).map_err(failed)
    }

    fn subscribe(interfaces: Vec<String>) -> Result<(), CallError> {
        state::subscribe(&interfaces).map_err(failed)
    }

    fn list() -> Result<Vec<String>, CallError> {
        Ok(state::list().iter().map(name).collect())
    }

    fn received() -> Result<Vec<String>, CallError> {
        Ok(RECEIVED.take())
    }
}

impl relay::Guest for Module {
    fn pass(mut route: Vec<String>, mut text: String) -> Result<String, CallError> {
        while !route.is_empty() {
            match route.remove(0).as_str() {
                "gate" => gate::wait(),
                "grow" => text += &"a".repeat(2 << 20),
                next => return client::pass(next, &route, &text),
            }
        }
        Ok(text)
    }

    fn newest() -> Result<String, CallError> {
        Ok("1.1.0".to_owned())
    }

    fn ask_newest(target: String) -> Result<String, CallError> {
        client::newest(&target)
    }
}

impl subscriber::Guest for Module {
    fn receive(messages: Vec<Message>) {
        for message in &messages {
            RECEIVED.with_borrow_mut(|received| received.push(in_words(message)));
            if let (true, Message::Snapshot(entries)) = (FOLLOWS_FROM_START.get(), message) {
                let number = Field {
                    name: "number".to_owned(),
                    value: entries.len().to_string(),
                };
                if let Err(error) = state::publish("test:notes@1", &[number]) {
                    RECEIVED.with_borrow_mut(|received| received.push(format!("{error:?}")));
                }
            }
        }
    }
}

fn failed(error: StateError) -> CallError {
    CallError::Failed(format!("{error:?}"))
}

/// Such as `patch player test:notes@1 title="Intro"`. A long value is only its length.
fn in_words(message: &Message) -> String {
    match message {
        Message::Snapshot(entries) => {
            let entries: Vec<_> = entries.iter().map(entry).collect();
            format!("snapshot [{}]", entries.join(", "))
        }
        Message::Patch(patch) => format!("patch {}", entry(patch)),
        Message::Removed(source) => format!("removed {}", name(source)),
        Message::Event(event) => {
            format!(
                "event {} {} {}",
                name(&event.source),
                event.name,
                event.payload
            )
        }
        Message::Live(live) => format!("live {}", entry(live)),
    }
}

fn entry(entry: &Entry) -> String {
    let fields = entry.fields.iter().map(|field| match field.value.len() {
        0..100 => format!(" {}={}", field.name, field.value),
        bytes => format!(" {}={bytes} bytes", field.name),
    });
    name(&entry.source) + &fields.collect::<String>()
}

fn name(source: &Source) -> String {
    format!("{} {}", source.instance, source.interface)
}

export!(Module);
