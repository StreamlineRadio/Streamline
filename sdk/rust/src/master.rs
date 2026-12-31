//! `streamline:master@1`: the mix of all decks, which every encoder and the local output get. There is
//! one instance, [`INSTANCE`], which is always there. It has no commands and no events.
//!
//! `docs/plugins/interfaces.md` says what its level means.

pub use crate::interfaces::master::*;

pub const INSTANCE: &str = "master";
