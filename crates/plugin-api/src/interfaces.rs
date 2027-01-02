//! The interfaces that the app has for modules. `docs/plugins/interfaces.md` says what every
//! command, field and event means, and their types are in `wit/interfaces`. A test compares those
//! with what is here.
//!
//! Within a major version they only grow: a command keeps its parameters and its result, a field
//! keeps its type, and none of them goes away.

use crate::{FieldType, InterfaceId, InterfaceSchema};

/// Plays one song at a time.
pub const DECK: &str = "streamline:deck@1";
/// Has a title for the listeners.
pub const NOW_PLAYING_SOURCE: &str = "streamline:now-playing-source@1";
/// The songs of the user, in lists.
pub const LIBRARY: &str = "streamline:library@1";
/// The one instance of [`LIBRARY`].
pub const LIBRARY_INSTANCE: &str = "library";
/// The mix of everything that plays, which goes to the listeners.
pub const MASTER: &str = "streamline:master@1";
/// The one instance of [`MASTER`].
pub const MASTER_INSTANCE: &str = "master";
/// Records what someone says for the listeners.
pub const MICROPHONE: &str = "streamline:microphone@1";

pub fn all() -> [(InterfaceId, InterfaceSchema); 5] {
    [
        (DECK, deck()),
        (NOW_PLAYING_SOURCE, now_playing_source()),
        (LIBRARY, library()),
        (MASTER, master()),
        (MICROPHONE, microphone()),
    ]
    .map(|(name, schema)| {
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

/// Its `read_command`s change nothing, so `read` is enough for them. The others need `control`.
pub fn library() -> InterfaceSchema {
    InterfaceSchema::new()
        .read_command("readList")
        .read_command("findSongs")
        .command("addFiles")
        .command("stopAdding")
        .command("removeSongs")
        .command("deleteFiles")
        .command("createFolder")
        .command("renameFolder")
        .command("moveFolder")
        .command("deleteFolder")
        .command("addEntries")
        .command("moveEntries")
        .command("removeEntries")
        .field("folders", FieldType::Json)
        .field("revision", FieldType::Number)
        .field("undoSortFolderId", FieldType::String)
        .field("undoFolders", FieldType::String)
        .field("undoSongs", FieldType::String)
        .field("imports", FieldType::Json)
        .event("listsChanged")
}

pub fn master() -> InterfaceSchema {
    InterfaceSchema::new().live_field("level", FieldType::Json)
}

pub fn microphone() -> InterfaceSchema {
    InterfaceSchema::new()
        .command("pttDown")
        .command("pttUp")
        .command("lock")
        .field("isLive", FieldType::Bool)
        .field("isLocked", FieldType::Bool)
        .field("status", FieldType::String)
        .field("inputDevice", FieldType::Json)
        .field("channel", FieldType::Json)
        .field("channelCount", FieldType::Number)
        .field("bufferFrames", FieldType::Number)
        .live_field("level", FieldType::Json)
}
