//! The interfaces that the app has for modules. `docs/plugins/interfaces.md` says what every
//! command, field and event means, and the types of the commands are in `wit/interfaces`.
//!
//! Within a major version they only grow: a command keeps its parameters and its result, a field
//! keeps its type, and none of them goes away.

use crate::{FieldType, InterfaceId, InterfaceSchema};

/// Plays one song at a time.
pub const DECK: &str = "streamline:deck@1";
/// Has a title for the listeners.
pub const NOW_PLAYING_SOURCE: &str = "streamline:now-playing-source@1";

pub fn all() -> [(InterfaceId, InterfaceSchema); 2] {
    [(DECK, deck()), (NOW_PLAYING_SOURCE, now_playing_source())].map(|(name, schema)| {
        (
            name.parse().expect("it is the name of an interface"),
            schema,
        )
    })
}

pub fn deck() -> InterfaceSchema {
    InterfaceSchema::new()
        .command("load")
        .command("loadIfIdle")
        .command("play")
        .command("pause")
        .command("stop")
        .command("eject")
        .command("seek")
        .command("setVolume")
        .command("fadeOut")
        .field("currentSong", FieldType::Json)
        .field("duration", FieldType::Number)
        .field("isReady", FieldType::Bool)
        .field("isPlaying", FieldType::Bool)
        .field("isBuffering", FieldType::Bool)
        .field("volume", FieldType::Number)
        .field("acceptsFromQueue", FieldType::Bool)
        .field("lastStartedAt", FieldType::Number)
        .field("loadId", FieldType::Number)
        .field("loadingFile", FieldType::String)
        .field("meter", FieldType::String)
        .field("startFailed", FieldType::Bool)
        .live_field("position", FieldType::Number)
        .live_field("level", FieldType::Json)
        .event("nearEnd")
        .event("ended")
        .event("loadFailed")
}

pub fn now_playing_source() -> InterfaceSchema {
    InterfaceSchema::new()
        .field("nowPlaying", FieldType::Json)
        .field("isPlaying", FieldType::Bool)
        .field("lastStartedAt", FieldType::Number)
        .field("sendMetadata", FieldType::Bool)
}
