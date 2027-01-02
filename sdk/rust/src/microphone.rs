//! `streamline:microphone@1`: puts what someone says on air. Every Microphone window is an instance, and
//! the functions take its id first.
//!
//! `docs/plugins/interfaces.md` says what the commands and the fields mean, and with which reasons a
//! command can fail.

pub use crate::bindings::streamline::microphone::client::{lock, ptt_down, ptt_up};
pub use crate::interfaces::microphone::*;
