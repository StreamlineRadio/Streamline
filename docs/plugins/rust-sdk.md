# Logic in Rust

`streamline-sdk` is the crate to write the logic of a plugin with. It has the calls of the host in Rust types, and the commands and the state of the [interfaces of the app](./interfaces.md).

`sdk/examples/hello-module` is a whole plugin without a window. It counts the songs that the decks play, answers a command and pauses the decks. Copy that folder to start your own.

## Building

Add the WASM target once:

```bash
rustup target add wasm32-wasip2
```

The crate isn't on crates.io yet, so take it from the repository. Outside of the repository this goes in the `Cargo.toml` of the copy, in place of the `path`:

```toml
[dependencies]
serde = { version = "1", features = ["derive"] }
streamline-sdk = { git = "https://github.com/StreamlineRadio/Streamline" }

[profile.release]
opt-level = "s"
lto = true
codegen-units = 1
strip = true
```

The profile only makes the file smaller: the hello-module is 190 KB with it.

```bash
cargo build --release --target wasm32-wasip2
```

That gives `target/wasm32-wasip2/release/hello_module.wasm`. In the package it is `logic.wasm`, next to `manifest.toml` and the folder `interfaces/`.

## The module

```rust
use streamline_sdk::state::{self, Followed, Message};
use streamline_sdk::{Module, deck};

struct Hello {
    decks: Followed<deck::State>,
}

impl Module for Hello {
    fn start() -> Self {
        state::subscribe(&[deck::INTERFACE]).expect("the manifest requires the decks");
        Hello { decks: Followed::new(deck::INTERFACE) }
    }

    fn receive(&mut self, message: Message) {
        let _ = self.decks.apply(&message);
    }
}

streamline_sdk::module!(Hello);
```

There is one `Hello` for each instance, so for each window. `start` makes it, and can already do everything: follow others, show state and send commands. `receive` gets one message at a time of what you subscribed to.

An instance does one thing at a time. While a command waits for the answer of another module, the next command and the next message wait too.

## Reading others

`Followed` keeps the state of every instance with an interface. Give it each message, and `all()` gives a map with the state of each instance by its id:

```rust
let playing = self.decks.all()?.values().filter(|deck| deck.is_playing).count();
```

A command can come before the first snapshot, just after the start. Your plugin doesn't know then which decks there are. So `all()` fails with `NotReady` until the snapshot is there, and with `?` the sender of the command gets the reason `notReady` and can try again. In `receive` it is there once `apply` had the first message.

`deck::State`, `library::State` and `now_playing_source::State` have the fields of the app. For an interface of another plugin, write a struct with `#[derive(Default, Deserialize)]` and `#[serde(rename_all = "camelCase", default)]`.

`apply` fails when an instance shows something that the struct can't have. That instance is left out until it fits again, and the others go on. While you write a struct of your own, look at that error first when an instance seems to be missing.

An event comes once, as a message:

```rust
if let Message::Event(event) = &message
    && let Some(deck::Event::Ended { load_id, .. }) = deck::Event::read(event)
{
    // `event.source.instance` says which deck.
}
```

For an event of another plugin, `event.name` and `event.read::<T>()` give the name and the payload.

## Sending commands

The commands of the app are functions with the id of the instance in front:

```rust
deck::load(deck_id, song_id)?;
let page = library::read_list(library::INSTANCE, &query)?;
```

The manifest needs `access = "control"` for that. A plugin only asks for the interfaces whose functions it uses, so the rest of the SDK doesn't have to be in your manifest.

## Commands and state of your own

Describe the interface in a WIT file, as [own-interfaces.md](./own-interfaces.md) says. `generate!` makes a trait of it:

```rust
use exports::com_example::hello::commands;

streamline_sdk::generate!({
    path: ["interfaces/hello.wit"],
    inline: "
        package com-example:hello-logic;
        world logic {
            export com-example:hello/commands@1.0.0;
        }
    ",
});

impl commands::Guest for Hello {
    fn greet(name: String) -> Result<String, CallError> {
        Hello::with(|hello| hello.greet(&name))
    }
}

export!(Hello);
```

The functions of the trait have no `self`. `Hello::with` gives the instance, and comes from `module!`.

To call a plugin of another maker, put its WIT file in `path`, import its `client` in the world, and add `generate_all` as an option. `dev/test-module/wall` does that.

`state::publish` shows fields, from a struct with `#[derive(Serialize)]`. A field that the struct doesn't have stays as it is. `state::emit` sends an event.

## Errors

A command gives a `CallError`:

| Error            | What it means                                                                           |
| ---------------- | --------------------------------------------------------------------------------------- |
| `Unavailable`    | The instance isn't there, or it was stopped.                                            |
| `Busy`           | Too many calls wait for it. Try again later.                                            |
| `Circular`       | The other instance waits for yours.                                                     |
| `Denied`         | Your manifest doesn't have `control` over the interface.                                |
| `Unsupported`    | This version of the app, or of the other plugin, doesn't have the command.              |
| `TooLarge`       | The arguments or the result are over 1 MiB.                                             |
| `Failed(reason)` | The other side refused. The reasons of the app are in [interfaces.md](./interfaces.md). |

Always have a branch for a reason that you don't know, because more can come.

`subscribe`, `publish` and `emit` give a `StateError`, which says what in your manifest or your WIT file doesn't fit. It turns into a `CallError` with `?`.

When the user turns your plugin off while it works, `publish` and `emit` fail with `NotRunning`, or with `UnknownInterface` for an interface of your own. Ignore those two, as `show` in the hello-module does. With an `expect` on them the log says that your plugin crashed.

A panic ends the instance. The app then says that it crashed, and has a button to load it again. The log of the app has the functions that led there when you build without `strip`, but not the text of the panic.

## Later versions

A plugin that you built keeps working with every later Streamline of the same major host API. It doesn't see new fields, and `Event::read` gives `None` for a new event.

In a WIT file, always write `streamline:host/types@1.0.0`. The package keeps that version in every 1.x of the host API, so your files, and those of other makers, also build with a later SDK. Say in `hostApi` of the manifest which version your plugin needs.

When you update the SDK, your code can need a small change: a record that you fill in for a command, such as `ListQuery`, can have a new optional field then.

## What there isn't yet

The host has no calls for these, so the SDK doesn't either:

- reading the settings of your plugin
- writing to the log
- the id of your own instance
- the time, and doing something later

There is no WASI either. `println!`, `std::time`, `std::fs` and a `HashMap` compile, but the instance ends when it uses one. Take a `BTreeMap` in place of a `HashMap`, which asks for a random number when you make it.
