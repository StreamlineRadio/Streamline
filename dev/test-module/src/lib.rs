//! The logic of a module, for tests that need a real one. Its source is in `guest/`, and the
//! build script compiles that, so no binary is committed.

/// A WASM component that exports [`COMMANDS`] and imports [`GATE`].
pub const WASM: &[u8] = include_bytes!(env!("TEST_MODULE_WASM"));

/// The interface with the calls. `guest/wit/module.wit` says what each one does.
pub const COMMANDS: &str = "test:module/commands@1.0.0";

/// The interface that the host has to give.
pub const GATE: &str = "test:module/gate@1.0.0";
