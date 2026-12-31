//! `streamline:deck@1`: plays one song at a time. Every Deck window is an instance, and the functions
//! take its id first.
//!
//! `docs/plugins/interfaces.md` says what the commands, the fields and the events mean, and with which
//! reasons a command can fail.

pub use crate::bindings::streamline::deck::client::{
    eject, fade_out, load, load_if_idle, pause, play, seek, set_volume, stop,
};
pub use crate::interfaces::deck::*;
