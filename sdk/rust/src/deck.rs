//! `streamline:deck@1`: plays one song at a time. Every Deck window is an instance, and the functions
//! take its id first.
//!
//! `docs/plugins/interfaces.md` says what the commands, the fields and the events mean, and with which
//! reasons a command can fail.

use serde::Deserialize;

pub use crate::bindings::streamline::deck::client::{
    eject, fade_out, load, load_if_idle, pause, play, seek, set_volume, stop,
};
use crate::state;

pub const INTERFACE: &str = "streamline:deck@1";

/// What a deck shows. A field that it doesn't show is `None`, `false` or 0.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
#[non_exhaustive]
pub struct State {
    pub current_song: Option<Song>,
    /// In seconds.
    pub duration: Option<f64>,
    pub is_ready: bool,
    pub is_playing: bool,
    pub is_buffering: bool,
    /// The linear gain.
    pub volume: f64,
    pub accepts_from_queue: bool,
    /// In milliseconds since 1970.
    pub last_started_at: Option<u64>,
    /// The load that brought `current_song`.
    pub load_id: Option<u64>,
    pub loading_file: Option<String>,
    /// The deck can't play, and shows nothing else.
    pub start_failed: bool,
    /// Live, in seconds.
    pub position: f64,
    /// Live.
    pub level: Option<Level>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[non_exhaustive]
pub struct Song {
    /// `None` for a file that isn't in the library.
    pub id: Option<String>,
    pub title: String,
    pub artist: Option<String>,
    pub album: Option<String>,
}

/// Linear, of the left and the right channel.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[non_exhaustive]
pub struct Level {
    pub peak: [f64; 2],
    pub rms: [f64; 2],
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(
    tag = "name",
    content = "payload",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
#[non_exhaustive]
pub enum Event {
    #[non_exhaustive]
    NearEnd {
        load_id: u64,
        /// In seconds.
        remaining: f64,
    },
    #[non_exhaustive]
    Ended { load_id: u64 },
    #[non_exhaustive]
    LoadFailed {
        load_id: u64,
        /// Such as `missing`. More can come.
        reason: String,
        file: String,
        /// `true` when a plugin asked for the load, and `false` when the user did.
        by_module: bool,
    },
}

impl Event {
    /// `None` for an event of another interface, and for one that this version of the SDK doesn't
    /// know.
    pub fn read(event: &state::Event) -> Option<Self> {
        event.read_as(INTERFACE)
    }
}
