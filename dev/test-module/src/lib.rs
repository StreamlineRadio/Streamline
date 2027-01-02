//! The logic of modules, for tests that need a real one. The sources of seven are in the folders next to
//! this one, and the other two are examples of the SDK. The build script compiles them, so no binary is
//! committed.

/// A WASM component that exports [`COMMANDS`] and imports [`GATE`].
pub const WASM: &[u8] = include_bytes!(env!("TEST_MODULE_WASM"));

/// The interface with the calls. `guest/wit/module.wit` says what each one does.
pub const COMMANDS: &str = "test:module/commands@1.0.0";

/// The interface that the host has to give.
pub const GATE: &str = "test:module/gate@1.0.0";

/// A WASM component that talks with other modules. It implements `test:notes@1` and
/// `test:relay@1`, calls the second one of others, and imports [`PEER_GATE`] and the host API.
/// `peer/wit` says what its commands do. It is built for host API 1.0.0, as a plugin from then is.
pub const PEER_WASM: &[u8] = include_bytes!(env!("TEST_PEER_WASM"));

/// The interface that the tests have to give to the peer.
pub const PEER_GATE: &str = "test:peer/gate@1.0.0";

/// A WASM component that reads and controls decks. It implements `test:remote@1`, calls
/// `streamline:deck@1`, and imports only the host API. `remote/wit` says what its commands do.
pub const REMOTE_WASM: &[u8] = include_bytes!(env!("TEST_REMOTE_WASM"));

/// A WASM component that reads and changes the library. It implements `test:librarian@1`, calls
/// `streamline:library@1` with the SDK, and imports only the host API. `librarian/wit` says what its
/// commands do.
pub const LIBRARIAN_WASM: &[u8] = include_bytes!(env!("TEST_LIBRARIAN_WASM"));

/// A WASM component that brings an interface of its own, `com.alice:playlist@1`, which
/// [`PLAYLIST_WIT`] describes. It also has [`RAW_WIT`], and imports only the host API.
pub const PLAYLIST_WASM: &[u8] = include_bytes!(env!("TEST_PLAYLIST_WASM"));

/// What a package with that component has in `interfaces/`.
pub const PLAYLIST_WIT: &str = include_str!("../playlist/wit/playlist.wit");

/// The same for `com.alice:raw@1`, with which the tests have it show and send anything.
pub const RAW_WIT: &str = include_str!("../playlist/wit/raw.wit");

/// A WASM component of another maker that reads and controls every `com.alice:playlist@1`. It brings
/// `com.bob:wall@1`, which [`WALL_WIT`] describes, and imports only the host API.
pub const WALL_WASM: &[u8] = include_bytes!(env!("TEST_WALL_WASM"));

/// What a package with that component has in `interfaces/`.
pub const WALL_WIT: &str = include_str!("../wall/wit/wall.wit");

/// A WASM component that uses what the host gives a module for itself, such as the log, the timers and
/// background work. It implements `test:background@1`, has the SDK and imports only the host API. The
/// match in `background/src/lib.rs` says what its one command does.
pub const BACKGROUND_WASM: &[u8] = include_bytes!(env!("TEST_BACKGROUND_WASM"));

/// A WASM component that sends commands to others, itself and in background work. It implements
/// `test:caller@1` and controls it, has the SDK and imports only the host API. `caller/wit` says what
/// its commands do.
pub const CALLER_WASM: &[u8] = include_bytes!(env!("TEST_CALLER_WASM"));

/// The example of the SDK, `sdk/examples/hello-module`.
pub const HELLO_WASM: &[u8] = include_bytes!(env!("HELLO_MODULE_WASM"));

pub const HELLO_MANIFEST: &str = include_str!("../../../sdk/examples/hello-module/manifest.toml");

/// What its package has in `interfaces/`.
pub const HELLO_WIT: &str = include_str!("../../../sdk/examples/hello-module/interfaces/hello.wit");

/// The files that its package has in `ui/messages/`.
pub const HELLO_MESSAGES: [(&str, &str); 2] = [
    (
        "en.json",
        include_str!("../../../sdk/examples/hello-module/ui/messages/en.json"),
    ),
    (
        "nl.json",
        include_str!("../../../sdk/examples/hello-module/ui/messages/nl.json"),
    ),
];

/// The example of the SDK without an interface, `sdk/examples/song-list`.
pub const SONG_LIST_WASM: &[u8] = include_bytes!(env!("SONG_LIST_WASM"));

pub const SONG_LIST_MANIFEST: &str = include_str!("../../../sdk/examples/song-list/manifest.toml");

/// The files that its package has in `ui/messages/`.
pub const SONG_LIST_MESSAGES: [(&str, &str); 2] = [
    (
        "en.json",
        include_str!("../../../sdk/examples/song-list/ui/messages/en.json"),
    ),
    (
        "nl.json",
        include_str!("../../../sdk/examples/song-list/ui/messages/nl.json"),
    ),
];
