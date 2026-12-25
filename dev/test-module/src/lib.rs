//! The logic of three modules, for tests that need a real one. Their sources are in `guest/`,
//! `peer/` and `remote/`, and the build script compiles those, so no binary is committed.

/// A WASM component that exports [`COMMANDS`] and imports [`GATE`].
pub const WASM: &[u8] = include_bytes!(env!("TEST_MODULE_WASM"));

/// The interface with the calls. `guest/wit/module.wit` says what each one does.
pub const COMMANDS: &str = "test:module/commands@1.0.0";

/// The interface that the host has to give.
pub const GATE: &str = "test:module/gate@1.0.0";

/// A WASM component that talks with other modules. It implements `test:notes@1` and
/// `test:relay@1`, calls the second one of others, and imports [`PEER_GATE`] and the host API.
/// `peer/wit` says what its commands do.
pub const PEER_WASM: &[u8] = include_bytes!(env!("TEST_PEER_WASM"));

/// The interface that the tests have to give to the peer.
pub const PEER_GATE: &str = "test:peer/gate@1.0.0";

/// A WASM component that reads and controls decks. It implements `test:remote@1`, calls
/// `streamline:deck@1`, and imports only the host API. `remote/wit` says what its commands do.
pub const REMOTE_WASM: &[u8] = include_bytes!(env!("TEST_REMOTE_WASM"));
