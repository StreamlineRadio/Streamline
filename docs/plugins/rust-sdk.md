# Logic in Rust

`streamline-sdk` is the crate to write the logic of a plugin with. It has the calls of the host in Rust types, and the commands and the state of the [interfaces of the app](./interfaces.md).

`sdk/examples/hello-module` is a whole plugin without a window. It counts the songs that the decks play, answers a command, pauses the decks, has two settings, and speaks English and Dutch. Copy that folder to start your own.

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

The profile only makes the file smaller: the hello-module is 210 KB with it.

```bash
cargo build --release --target wasm32-wasip2
```

That gives `target/wasm32-wasip2/release/hello_module.wasm`. In the package it is `logic.wasm`, next to `manifest.toml` and the folders `interfaces/` and `ui/`. A plugin without a window only has a `ui/` when it has [texts](#languages).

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

There is one `Hello` for each instance, so for each window. `start` makes it, and can already do everything: follow others, show state and send commands. `receive` gets one message at a time of what you subscribed to. `settings_changed` and `timer_rang` are the other functions that you can write, see below.

An instance does one thing at a time. While a command waits for the answer of another module, the next command and the next message wait too.

`streamline_sdk::instance_id()` gives the id of the instance: that of its window. A singleton and a plugin without a window have one instance, with the id of the plugin.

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

## Settings

`settings::read` gives the [settings of your manifest](./manifest.md) in a struct of your own:

```rust
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Settings {
    greeting: String,
    message_every: u32,
}

let settings: Settings = settings::read().expect("the struct has what the manifest has");
```

The values always fit the manifest. A setting that the user didn't touch has its `default`. In a window you get the value of that window, unless all windows share the setting.

When the user changes a setting, the app calls `settings_changed` of your module. Read them again there:

```rust
fn settings_changed(&mut self) {
    self.settings = settings::read().expect("the struct has what the manifest has");
}
```

## Languages

`text` gives a text of your plugin in the language of Streamline. It comes from the files that the page of your plugin uses, `ui/messages/<language>.json` in the package. A plugin without a window can have them too. This is `ui/messages/nl.json` of the hello-module:

```json
{
	"songsPlayed": "Tot nu toe {count} nummers gespeeld."
}
```

```rust
use streamline_sdk::text;

let message = text("songsPlayed", &[("count", &self.songs_played)]);
```

A value can be anything that `format!` can print. Without values, give `&[]`.

The rules are those of [`hostApi.text`](./ui.md#languages). A text that the language doesn't have is in English, and when `en.json` doesn't have it either you get the key. A `{name}` without a value stays as it is. A file that is broken, or larger than 1 MiB, counts as missing. The log of the app says so when it loads your plugin.

The logic refuses a few files that the page can still use: with half a character such as `"\ud83d"`, a number that is too large such as `1e999`, or 128 or more levels of `{` and `[`.

`streamline_sdk::language()` is the language itself, such as `nl`, also when you have no file for it. It is the same as `hostApi.language` on the page. Use it for a library of your own, such as one that writes numbers and dates.

The app reads the files, so they take no room in your `logic.wasm` and no memory of your instance. In another programming language you get the same from `streamline:host/language`. Its `text` gives the text as it is in the file, or nothing when neither file has it. The values and the key are then up to you.

The language is that of the computer, and it stays the same until the user closes Streamline. On Linux it is the one that other apps show their messages in: `LANGUAGE`, else `LC_ALL`, `LC_MESSAGES` or `LANG`. There is no way to pick another one in Streamline yet.

## The log

`log::error`, `log::warn`, `log::info` and `log::debug` write a line to the log of the app, with the id of your plugin and of the instance. Help > Open logs folder shows the file. What `println!` and `eprintln!` print is in there too, as `info`.

```rust
log::warn(format_args!("{deck_id} doesn't answer: {error}"));
```

- `debug` lines are only in the log of a debug build of Streamline.
- A text over 1000 characters is cut off.
- An instance can write 100 lines at once, and one more every second after that. The log says how many lines were left out.
- All instances of a plugin together can write 1 MB at once, and about 2 MB a day after that. All plugins together have 5 MB and about 9 MB a day. When yours is over that, the log says so once, and leaves its lines out.
- A printed line over 4000 bytes is cut off too, at the start of a word.

## The time and timers

`std::time` works. `SystemTime::now()` is the time in UTC, and `Instant::now()` counts from the start of the instance. `std::thread::sleep` crashes the instance, because nothing else could happen in the meantime. Set a timer instead:

```rust
const REFRESH: u32 = 1;

fn start() -> Self {
    timers::every(REFRESH, Duration::from_secs(60)).expect("it is the only one");
    Hello::default()
}

fn timer_rang(&mut self, timer: u32) {
    if timer == REFRESH {
        self.refresh();
    }
}
```

You choose the id. `timers::once` rings once and `timers::cancel` stops one. Setting a timer again starts it over.

- An instance has 16 timers at most.
- The shortest time is 10 milliseconds, and the longest is 49 days.
- A timer never interrupts your code. When it should have rung several times while the instance was busy, it rings once.
- Timers stop with the instance.

## Messages to the user

A plugin without a window can show a message in the main window, with the name and the id of the plugin above it:

```rust
messages::show(Kind::Warning, "The playlist is empty.")?;
```

`Info` and `Success` close after 8 seconds, `Warning` and `Error` after 15. The same text again is one message, which starts its time again. The user sees the 3 newest ones of your plugin, and the others wait behind a "+N".

- A text over 1000 characters is cut off.
- You can show 10 at once, and one more every second after that. Then `show` fails with `Busy`.
- 20 are open at most. One more closes the oldest.
- They close when the plugin stops.
- While the user points at a message, nothing in the list moves and new messages wait.

A plugin with a window gets `HasWindow`. It shows its messages in that window, from its page.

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

When the user turns your plugin off while it works, `publish` and `emit` fail with `NotRunning`. Ignore that one, as `show` in the hello-module does. With an `expect` on it the log says that your plugin crashed.

A panic ends the instance. The app then says that it crashed, and has a button to load it again. The log of the app has the text of the panic under `printed`, and the names of the functions that led there when you build without `strip`.

## How large it can be

The app compiles your `logic.wasm` to machine code in a process of its own. These are the limits:

| What                     | Limit     | What a real one takes          |
| ------------------------ | --------- | ------------------------------ |
| `logic.wasm`             | 8 MB      | 50 KB to a few MB for Rust     |
| The memory to compile it | 1 GB      | 0.4 GB for a file of 4.7 MB    |
| The time to compile it   | 2 minutes | 1.6 seconds for the same file  |
| The machine code         | 128 MB    | 1 to 6 times as large as yours |

Above a limit the window of your plugin says that it couldn't be loaded, and the log of the app has the reason. The app first estimates the memory, so it can also refuse a file before it compiles it. A small file can take a lot too: a function with thousands of branches and as many variables does.

The app keeps the machine code. So the first start of a new version takes longer than the ones after it, and that is most of a second for 2 MB.

## Later versions

A plugin that you built keeps working with every later Streamline of the same major host API. It doesn't see new fields, and `Event::read` gives `None` for a new event.

In a WIT file, always write `streamline:host/types@1.0.0`. The package keeps that version in every 1.x of the host API, so your files, and those of other makers, also build with a later SDK. Say in `hostApi` of the manifest which version your plugin needs.

When you update the SDK, your code can need a small change: a record that you fill in for a command, such as `ListQuery`, can have a new optional field then.

The log, the settings, the languages, the timers and the messages are new in host API 1.1. A plugin that uses them needs `hostApi = "^1.1.0"`. Without that an older Streamline still tries to load it, and fails.

## What there isn't

Your logic runs without WASI, apart from printing, the time and what a `HashMap` needs. These compile, but the instance crashes when it uses one, and the log says which function it was:

- files (`std::fs`) and connections (`std::net`)
- `std::thread::sleep`, `std::process::exit` and reading from `std::io::stdin`

There are no environment variables: `std::env::vars` is empty.

The host has no call yet for the time zone of the user.
