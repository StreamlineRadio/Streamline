# Logic in Rust

`streamline-sdk` is the crate to write the logic of a plugin with. It has the calls of the host in Rust types, and the commands and the state of the [interfaces of the app](./interfaces.md).

[`streamline-plugin new`](./getting-started.md) makes a plugin with a window that uses this crate. `sdk/examples/hello-module` is an example without a window. It counts the songs that the decks play, answers a command, pauses the decks, has two settings, and speaks English and Dutch. `sdk/examples/song-list` is a shorter one that reads and writes files.

## Building

[`streamline-plugin pack`](./getting-started.md#building-and-packing) builds the logic and makes the package. It uses Cargo with the target `wasm32-wasip2`, which you add once:

```bash
rustup target add wasm32-wasip2
```

The crate isn't on crates.io yet, so a new plugin has the path of your clone of Streamline in its `Cargo.toml`:

```toml
[dependencies]
serde = { version = "1", features = ["derive"] }
streamline-sdk = { path = "/home/alice/Streamline/sdk/rust" }

[profile.release]
opt-level = "s"
lto = true
codegen-units = 1
strip = true
```

The profile only makes the file smaller: the hello-module is 230 KB with it.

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

There is one `Hello` for each instance, so for each window. `start` makes it, and can already do everything: follow others, show state and send commands. `receive` gets one message at a time of what you subscribed to. `settings_changed`, `timer_rang`, `background_sent` and `background_ended` are the other functions that you can write, see below.

An instance does one thing at a time. While a command waits for the answer of another module, the next command and the next message wait too. What takes long can run [in the background](#background-work).

`streamline_sdk::instance_id()` gives the id of the instance: that of its window. A singleton and a plugin without a window have one instance, with the id of the plugin.

## Reading others

`Followed` keeps the state of every instance with an interface. Give it each message, and `all()` gives a map with the state of each instance by its id:

```rust
let playing = self.decks.all()?.values().filter(|deck| deck.is_playing).count();
```

A command can come before the first snapshot, just after the start. Your plugin doesn't know then which decks there are. So `all()` fails with `NotReady` until the snapshot is there, and with `?` the sender of the command gets the reason `notReady` and can try again. In `receive` it is there once `apply` had the first message.

`deck::State`, `library::State`, `master::State` and `now_playing_source::State` have the fields of the app. They have the same names as [in TypeScript](./js-sdk.md#the-types-of-the-interfaces), with a module in place of the prefix: `DeckSong` is `deck::Song`. A field that an instance doesn't show is `None`, `false`, 0 or empty.

For an interface of another plugin, write a struct with `#[derive(Default, Deserialize)]` and `#[serde(rename_all = "camelCase", default)]`.

`apply` fails when an instance shows something that the struct can't have. That instance is left out until it fits again, and the others go on. While you write a struct of your own, look at that error first when an instance seems to be missing.

An event comes once, as a message:

```rust
if let Message::Event(event) = &message
    && let Some(deck::Event::Ended(ended)) = deck::Event::read(event)
{
    // `event.source.instance` says which deck, and `ended.load_id` which load.
}
```

For an event of another plugin, `event.name` and `event.read::<T>()` give the name and the payload.

### Values that you don't know

A later Streamline can have more fields, events and values than the SDK that you built with. Your plugin keeps working then: it doesn't see a new field, and `Event::read` gives `None` for a new event.

A new value of a text does reach you, such as another `reason` of `loadFailed` or another `state` of an import. These are a `String` with the text as the app sends it. Match on that, and Rust asks for a branch for all others:

```rust
if let Some(deck::Event::LoadFailed(failed)) = deck::Event::read(event) {
    let problem = match &*failed.reason {
        "missing" => "is gone",
        "unsupported" | "unsupported_codec" => "is of a kind that doesn't play",
        _ => "can't be played",
    };
    log::warn(format_args!("{} {problem}", failed.file));
}
```

Put in that branch what is true for every reason, also for one that comes later. The values of now are in the documentation of the field, and in [interfaces.md](./interfaces.md).

## Sending commands

The commands of the app are functions with the id of the instance in front:

```rust
deck::load(deck_id, song_id)?;
let page = library::read_list(library::INSTANCE, &query)?;
let jingles = library::create_folder(library::INSTANCE, "Jingles", None)?;
```

The manifest needs `access = "control"` for that. `library::read_list` and `library::find_songs` change nothing, so `access = "read"` is enough for them. A plugin only asks for the interfaces whose functions it uses, so the rest of the SDK doesn't have to be in your manifest.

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

A plugin with a title for the listeners can show `streamline:now-playing-source@1` itself. Fill in `now_playing_source::State` for that, and end with `..Default::default()`. Your code then still builds with a later SDK that has more fields.

`publish` sends every field of that struct, also the ones that you didn't fill in. When your SDK has a field that an older Streamline doesn't know, `publish` fails there with `UnknownField` and shows nothing. You can ask for a newer Streamline with [`hostApi`](./manifest.md#host-api-versions) in your manifest. Or publish a struct of your own, with only the fields that you use.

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

`std::time` works. `SystemTime::now()` is the time in UTC, and `Instant::now()` counts from the start of the instance. `std::thread::sleep` works too, but the instance does nothing else in the meantime. Set a timer instead:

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

## The audio engine

`engine::now()` gives the first frame that the audio engine hasn't made yet. It makes 48,000 a second. With that you can have a deck play or stop in exactly the frame that you say:

```rust
let frame = engine::now()? + 2 * engine::FRAMES_PER_SECOND;
let plan = deck::play_at(deck_id, frame)?;
```

To have the next song follow without a gap, plan it in the frame that the one before it is over at:

```rust
if let Some(ends_at) = self.decks.all()?.get(playing).and_then(|deck| deck.ends_at) {
    self.plan = Some(deck::play_at(next, ends_at)?);
}
```

When `ends_at` changes, take that plan back with `deck::cancel_plan` and make a new one. [Planning on a frame](./interfaces.md#planning-on-a-frame) has the rest, such as what a late plan does and how many you can have.

- A frame is a `u64`. It starts at 0 with Streamline and only goes up, so don't save it for the next time.
- Don't use a timer or `std::time` for what has to fit exactly. They follow the clock of the computer, and the engine that of the sound device.
- [Background work](#background-work) can call `engine::now()` too.
- It fails with `EngineError::Unavailable` when Streamline runs without an audio engine, or is closing. There is no other engine until Streamline starts again.

## Files and connections

`std::fs` and `std::net` work as in every other program. Your logic can open, change and delete what the user can:

```rust
let text = std::fs::read_to_string(folders::own().join("requests.txt"))?;
let server = std::net::TcpStream::connect("192.168.1.20:1234")?;
```

Always use the full path of a file, such as one that begins with [a folder that you ask for](#folders). There is no current folder, so `list.txt` fails with `InvalidInput`, and the log says why. Without this SDK it doesn't fail on Linux and macOS: `list.txt` is `/list.txt` there.

- On Linux and macOS a full path starts with `/`. A link opens what it points to, also when that is on another disk.
- On Windows `C:\Users\alice\a.mp3` and `C:/Users/alice/a.mp3` both open, on every drive. A network folder starts with two backslashes: `\\server\music` or `\\server/music`.
- `read_dir` leaves out a name that isn't valid text.

What goes wrong is a `std::io::Error`, and your plugin goes on. A file that isn't there is `NotFound`. One without the rights is `PermissionDenied`, and so is one that another program uses on Windows. When the disk is full, a write fails with "I/O error", and the error doesn't say that it was the disk.

An instance has 128 MiB of memory. Reading a larger file whole ends the instance, so read one that can be large in parts:

```rust
let mut file = std::fs::File::open(path)?;
let mut part = vec![0; 64 * 1024];
loop {
    let length = file.read(&mut part)?;
    if length == 0 {
        break;
    }
    self.add(&part[..length]);
}
```

Your logic stops at once when the user quits, turns your plugin off or closes the window, also in the middle of a file. So to replace a file, write a new one next to it and rename that. The old one is whole until then:

```rust
let folder = folders::own();
std::fs::write(folder.join("requests.new"), text)?;
std::fs::rename(folder.join("requests.new"), folder.join("requests.txt"))?;
```

A network disk or a server can take long to answer. Only your instance waits for it, but its other commands, messages and timers wait too. So keep it short, or do it [in the background](#background-work):

- `TcpStream::connect_timeout` and `set_read_timeout` say how long you wait for a server. Without them that can be forever.
- A command, a message or a timer may compute for 10 seconds. Waiting doesn't count. After that the app stops the instance, and the log says that it took too long.
- A plugin can have 16 file calls at the same time, with all its windows together. All plugins can have 64. More of them wait for their turn. Looking up the name of a server is one too, and so is agreeing on the encryption for HTTPS. A call that waits for a dead disk still counts when its window is closed.
- An instance can have 256 files and connections open, a plugin with all its windows 512, and all plugins together 1,024. After that opening a file fails with `QuotaExceeded`, and a connection with "No file descriptors available". The log has a line about it the first time. A `File` or `TcpStream` closes when you drop it.

`std::net` has no encryption. For HTTPS there is a call of the host.

## Folders

`folders` says where things are on the computer of the user:

```rust
use streamline_sdk::folders;

std::fs::write(folders::own().join("seen.json"), seen)?;
if let Some(documents) = folders::documents() {
    std::fs::write(documents.join("songs.txt"), songs)?;
}
```

| Call          | What it gives                                               |
| ------------- | ----------------------------------------------------------- |
| `own()`       | The folder of your plugin itself                            |
| `home()`      | The home folder, such as `/home/alice` or `C:/Users/alice`  |
| `music()`     | Where the user has music, also when that is on another disk |
| `documents()` | Where the user has documents                                |
| `downloads()` | Where the browser puts what the user downloads              |

`own` is for what your plugin remembers, such as a cache or a list that is too large for a setting. The app makes the folder when you ask for it, or when the user opens it from the list of plugins. The user can't move it with a link: the app deletes the link, makes a new folder in its place, and writes in the log where the link pointed. No other plugin has the same one, but all windows of yours do, so two of them can write the same file at the same time.

It stays when the user updates your plugin or goes back to an older version. When they remove your plugin they choose whether to keep its settings and what it stored, and this folder goes with those. If the app can't make the folder, what you write there fails, and the log says why.

The other four are `None` when the system has no such folder, or when it isn't there. A Linux server without a desktop often only has a home folder. They are also `None` when the path isn't valid text, and then the log has a line about it.

macOS can ask the user whether Streamline may use a folder, such as the documents or another disk. Your call waits for the answer. After a "no" it fails with `PermissionDenied`.

`sdk/examples/song-list` writes the songs in the music folder to a file in the documents. It also finds those on another disk that the music folder has a link to.

### Paths on Windows

The `Path` of your logic only splits at `/`, also on Windows. `C:\Music\a.mp3` is one name to it: `file_name` gives all of it and `parent` gives an empty path. `create_dir_all` can't find the folders above a new one either, so it fails with `NotFound` when one of them isn't there.

The folders above have a `/` on every system, so all of this works with them. For a song there is `file()`, and for any other text `folders::path_from`:

```rust
let lyrics = song.file().with_extension("txt");
let recordings = folders::path_from(&self.settings.folder).join("2026");
std::fs::create_dir_all(&recordings)?;
```

`path_from` makes `C:/Music/a.mp3` of `C:\Music\a.mp3`, and `\\server/music` of `\\server\music`. A path that starts with `/` stays as it is, because on Linux and macOS a name can have a `\` in it. The commands of the library take a path in either way.

`is_absolute` is `false` for every path of Windows.

## Pages and streams from a server

`http::get` gets what is at an address, with `https://` or `http://`:

```rust
use streamline_sdk::http;

let page = http::get("https://example.org/now.json")?.text()?;
```

The app does the request, with the certificates that the system trusts. `http::request` has a method, headers, a body and a time of your own:

```rust
let answer = http::request("POST", "https://example.org/songs")
    .header("Content-Type", "application/json")
    .body(song)
    .timeout(Duration::from_secs(5))
    .send()?;
if answer.status() != 201 {
    log::warn(format_args!("the song isn't there: {}", answer.status()));
}
```

An answer with a status such as 404 is no error. `answer.header("content-type")` gives a header, and `answer.headers()` all of them.

`answer.url()` is the address that the answer came from. After a redirect that is the last one, and otherwise the one that you asked for, written out in full. The addresses in a playlist or a page can be relative to it. It never has a user name or password in it, but a key after the `?` is still there.

You read an answer like a file, so it can also be a stream that never ends. `text()` reads all of it into memory, and a letter that isn't UTF-8 becomes `�`. Read something large in parts:

```rust
let mut stream = http::get("https://example.org/live.mp3")?;
let mut part = vec![0; 64 * 1024];
let length = stream.read(&mut part)?;
```

- The answer has to start within 30 seconds. Looking up the server, connecting, sending the body and all redirects are in that time. After that every `read` waits 30 seconds at most. `timeout` changes both.
- Your instance waits for the server, and its other commands, messages and timers wait too. Other plugins go on. Read a stream [in the background](#background-work).
- The app follows 10 redirects at most, also from HTTPS to HTTP. After a 303, and after a 301 or 302 of a `POST`, the next request is a `GET` without the body. After the other ones it is the same request again, with its body.
- `Authorization`, `Cookie`, `Proxy-Authorization` and `Host` don't go along to another server or port. All other headers do, so also a key in a header with a name of its own.
- From HTTPS to HTTP only `Accept`, `Accept-Encoding`, `Accept-Language`, `Icy-MetaData`, `Range`, `User-Agent` and the conditions go along. Those are `If-Match`, `If-Modified-Since`, `If-None-Match`, `If-Range` and `If-Unmodified-Since`. A user name and password in the address of the redirect aren't sent. A request that would send its body again fails with `PermissionDenied`. When you do want that, send it to the `http://` address yourself.
- What stayed behind isn't sent after a later redirect either, also not over HTTPS.
- The app adds `User-Agent`, `Accept` and `Host` when you don't. It always decides about `Content-Length`, `Transfer-Encoding` and `Connection` itself.
- A user name and password in the address, as in `https://alice:secret@example.org/`, go to the server as `Authorization`.
- The app doesn't unpack anything. Only when you ask for it with `Accept-Encoding` can an answer be compressed, and then you unpack it.
- Very old Shoutcast servers start their answer with `ICY 200 OK` where HTTP has `HTTP/1.0 200 OK`. You get the status, the headers and the body as from any other server.
- The app keeps no cookies, and every request has a connection of its own.
- An address can be 64 KiB. A request has 100 headers at most, and they can be 64 KiB together. The same goes for the headers of an answer.
- The body of a request can be 15 MiB. The requests of your plugin that are open, in all its windows, can have bodies of 32 MiB together, and those of all plugins 64 MiB. After that a request with a body fails with `QuotaExceeded`, and the log has a line about it the first time. A body counts until you read all of the answer or drop it.
- An answer counts as an open file until you read all of it or drop it.

What goes wrong is a `std::io::Error`. Its text says what it was and with which server, and has nothing else of the address, so you can show it or put it in the log:

| `kind()`           | What it means                                                                                                    |
| ------------------ | ---------------------------------------------------------------------------------------------------------------- |
| `InvalidInput`     | The request isn't right, such as an address without `https://`, or it is over a limit.                           |
| `HostUnreachable`  | There is no server with that name, it refuses the connection, or there is no network.                            |
| `PermissionDenied` | The certificate of the server isn't right, it doesn't do HTTPS, or it redirects a request with its body to HTTP. |
| `TimedOut`         | It took too long. After a `read` you can read on.                                                                |
| `UnexpectedEof`    | The connection broke before the end of the answer.                                                               |
| `InvalidData`      | The answer isn't HTTP, has too many headers, or has too many redirects or one to something else than HTTP.       |
| `QuotaExceeded`    | Too many files and connections are open, or the open requests have too much in their bodies.                     |

A certificate that you made yourself only works when the system of the user trusts it.

The page of a plugin has no network. It sends a command to the logic, which asks the server.

## Background work

Work that takes long can run next to your plugin. Your plugin still gets its commands, messages and timers then. This one records a stream until someone stops it:

```rust
use streamline_sdk::background::{self, Background};

struct Recorder {
    recording: Option<Background>,
}

impl Recorder {
    fn record(&mut self, url: String) {
        self.recording = Some(background::start(record, url));
    }

    fn stop(&mut self) {
        self.recording = None;
    }
}

fn record(url: String) -> io::Result<()> {
    let mut stream = http::get(url)?;
    let mut file = File::create(folders::own().join("recording.mp3"))?;
    io::copy(&mut stream, &mut file)?;
    Ok(())
}
```

Dropping the `Background` stops the work at once, also while it waits for a server or a file. What it was writing just then can still go to the file. When you open that file again, or start work that does, the app waits for that first, a second at most.

The work runs in a second copy of your plugin, with a memory of its own. It doesn't see your variables, also not a `static`. It gets the value that you give to `start`, and it can send you something back:

```rust
fn measure(folder: PathBuf) -> io::Result<()> {
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        let bytes = entry.metadata()?.len();
        background::send(&(entry.file_name().to_string_lossy(), bytes)).map_err(io::Error::other)?;
    }
    Ok(())
}

impl Module for Sizes {
    fn background_sent(&mut self, _work: u32, value: Sent) {
        let (name, bytes): (String, u64) = value.read().expect("the work sends these");
        self.sizes.insert(name, bytes);
    }

    fn background_ended(&mut self, _work: u32, outcome: Result<(), String>) {
        if let Err(reason) = outcome {
            log::warn(format_args!("not all sizes are known: {reason}"));
        }
    }
}
```

All that the work sends arrives, and in that order. `background_ended` comes last, with the error of your function if it gave one. When you drop the work yourself, you hear nothing of it after that. `work` is the `id()` of the `Background`, for when you have more than one.

It is good practice to drop the `Background` when its work ended. When you have a list of them, take it out in `background_ended`:

```rust
self.works.retain(|one| one.id() != work);
```

Both values go over as JSON, so a struct needs `#[derive(Serialize, Deserialize)]`. An open file or a connection can't go along. Open it in the work, and it closes when the work ends. The function can be a closure, but only one that uses nothing except its argument.

The work can do what your plugin can: files, connections, `http`, the log, your settings, show state, and send commands to others. It can also send a command to your plugin itself. A few things end the instance, and the log says why:

- `timers` and `state::subscribe`. Nobody would tell the work that a timer rang. Use `std::thread::sleep`.
- `background::start`. Work can't start other work.
- `Recorder::with`. The copy has no `Recorder`. Send what you want to tell it.
- A panic, as everywhere else in your plugin.

The other way around, only work can call `background::send`. When your plugin itself does, that ends the instance too.

These are the limits:

- An instance can have 8 pieces of work at once. One more doesn't start, and `background_ended` says so. Work counts until you heard that it ended, or until you drop it. In `self.recording = Some(background::start(...))` Rust starts the new one before it drops the old one. So with 8 of them, set it to `None` first.
- Starting over 65,536 pieces in one call ends the instance.
- The 128 MiB of memory are for the instance and its work together. Every piece takes what your plugin has when it starts, which is a little over 1 MiB for most plugins. When there is too little left, the work doesn't start and `background_ended` says so.
- A piece of work gets half a processor core. When it computes more, it waits for its next turn. All plugins share one core, so 8 pieces that compute all the time get less than that.
- It can go on for as long as you like. But when it computes for 10 seconds without calling the app, the app stops your instance, as it does with a command that takes too long. Reading the clock and printing count as a call too.
- When your plugin is busy, 64 values or 1 MiB of them wait for it. After that `send` waits until there is room. One value can be 1 MiB. The value for `start` can be 15 MiB, and more ends the instance.
- What you can have open, write in the log and show is for the instance and its work together.

The work stops when your instance stops: when the user quits, turns your plugin off or closes the window, and when it crashes.

In another programming language you get this from `streamline:host/background` in `crates/plugin-api/wit/host.wit`.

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

## The name of your window

The title of a window has [two parts](./manifest.md#the-title-of-a-window), such as "Player: Headphones". The first one is in the manifest. Your logic can give the second one:

```rust
window_name::set(&device.name)?;
```

It shows until the user gives the window a name of their own, and it is back once they empty that. Call `set` again whenever the name changes. An empty text takes it off, and then the window has the `windowName` of the manifest again.

`set_first_free` gives the window the first name that no other window of your plugin in the layout has:

```rust
let letter = window_name::set_first_free(('A'..='Z').map(String::from))?;
```

A window that has one of the names already keeps it, so you can do this in `start`. Windows that open at the same moment pick in any order. The names that the user gave count too. So does yours in a window that the user named, because it comes back when they empty theirs.

- Give the name in the [language](#languages) of the user. It is shown on one line, as text.
- A name over 100 characters is cut off, and characters that nobody sees are left out.
- Streamline keeps the name with the window. So the title is right as soon as Streamline starts, also when your plugin doesn't.
- With `singleton = true` the name is for all your windows.
- A window gets 10 names at once, and one more every second after that. The same name again doesn't count. When you `set` more, only the last one waits, and the window has it within a second or so. That one is gone when you call `set_first_free`, when your plugin stops or when the window is closed.

Both can fail with a `NameError`:

- `NoWindow`: your plugin has no window.
- `AllTaken`: only of `set_first_free`. The other windows have all of the names. The window keeps the one it has.
- `Busy`: only of `set_first_free`. The window had its 10 names, so try again a second later.
- `NotRunning`: the user turns your plugin off.

## Errors

A command gives a `CallError`:

| Error            | What it means                                                                           |
| ---------------- | --------------------------------------------------------------------------------------- |
| `Unavailable`    | The instance isn't there, or it was stopped.                                            |
| `Busy`           | Too many calls wait for it. Try again later.                                            |
| `Circular`       | The other instance waits for yours.                                                     |
| `Denied`         | Your manifest doesn't give the access that the command needs.                           |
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

A plugin that you built keeps working with every later Streamline of the same major host API. What it does with [values that you don't know](#values-that-you-dont-know) is up to you.

In a WIT file, always write `streamline:host/types@1.0.0`. The package keeps that version in every 1.x of the host API, so your files, and those of other makers, also build with a later SDK. Say in `hostApi` of the manifest which version your plugin needs.

When you update the SDK, your code can need a small change: a record that you fill in for a command, such as `ListQuery`, can have a new optional field then.

The log, the settings, the languages, the timers and the messages are new in host API 1.1. Files, connections, `folders`, `http`, `background`, `window_name` and `engine` are new in 1.2, and so are 128 MiB of memory and 10 seconds for a call. This SDK needs 1.2 itself, so a plugin that uses it has `hostApi = "^1.2.0"`. Without that an older Streamline still tries to load it, and fails.

## What there isn't

Your logic runs on WASI 0.2. These work differently there:

- `std::env::vars` is empty, so there is no `HOME` either. [`folders`](#folders) has the home folder.
- `std::env::temp_dir` panics.
- `std::thread::spawn` panics, and `thread::Builder` gives an error. Use [background work](#background-work).
- `std::process::exit` ends the instance like a crash.
- `std::io::stdin` is empty.
- `std::fs::canonicalize` doesn't work with a path of Windows.
- A named pipe can be opened, but not read.

A plugin that asks for another part of WASI doesn't load, and the log says which part it was. `wasi:http` is one of those. For that the SDK has [`http`](#pages-and-streams-from-a-server).

The host has no call yet for the time zone of the user.
