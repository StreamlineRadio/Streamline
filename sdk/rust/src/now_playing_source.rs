//! `streamline:now-playing-source@1`: has a title for the listeners. Every Deck shows it, and a module
//! that plays something itself can too. It has no commands and no events.
//!
//! `docs/plugins/interfaces.md` says what the fields mean.

use serde::{Deserialize, Serialize};

pub const INTERFACE: &str = "streamline:now-playing-source@1";

/// To follow others, and to [`publish`](crate::state::publish).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct State {
    pub now_playing: Option<NowPlaying>,
    /// Whether it can be heard now.
    pub is_playing: bool,
    /// In milliseconds since 1970.
    pub last_started_at: Option<u64>,
    /// Whether the title may go to the listeners.
    pub send_metadata: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct NowPlaying {
    pub title: String,
    pub artist: Option<String>,
    pub album: Option<String>,
}
