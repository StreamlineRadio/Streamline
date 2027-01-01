// Source: crates/plugin-api/wit/interfaces. Update with `pnpm bindings`.
// This file is generated, so don't edit it.

pub mod deck {
    use serde::{Deserialize, Serialize};

    pub const INTERFACE: &str = "streamline:deck@1";

    /// Every field is there from the start, except in a deck that couldn't start.
    ///
    /// A field that isn't there is `None`, `false`, 0 or empty.
    #[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", default)]
    #[non_exhaustive]
    pub struct State {
        /// Nothing when the deck is empty.
        pub current_song: Option<Song>,
        /// The length of the song in seconds. Nothing when the deck is empty or the length isn't known.
        pub duration: Option<f64>,
        /// The deck has a song, and no load or seek is on its way.
        pub is_ready: bool,
        /// Also during a fade-out.
        pub is_playing: bool,
        /// The file is read too slowly, so the song waits.
        pub is_buffering: bool,
        /// The linear gain, from 0 to 1.4125.
        pub volume: f64,
        /// A queue fills this deck. The app has no queue yet, so it is always false.
        pub accepts_from_queue: bool,
        /// When the deck last started to play, in milliseconds since 1970.
        pub last_started_at: Option<u64>,
        /// The load that brought the song that is in the deck.
        pub load_id: Option<u64>,
        /// The name of the file that is loading now.
        pub loading_file: Option<String>,
        /// The deck couldn't start, so it can't play. The other fields may be missing then.
        pub start_failed: bool,
        /// Live. Where the song is, in seconds.
        pub position: f64,
        /// Live. After the volume of the deck.
        pub level: Level,
    }

    /// The events, each with its payload. A later Streamline can have more.
    #[derive(Debug, Clone, PartialEq, Deserialize)]
    #[serde(tag = "name", content = "payload", rename_all = "camelCase")]
    #[non_exhaustive]
    pub enum Event {
        /// A playing song has 10 seconds or less left. It comes once, and again when the song went back
        /// and gets there another time. It never comes for a song without a `duration`.
        NearEnd(NearEnd),
        /// The song played to its end, or was faded out. The deck is empty by then.
        Ended(Ended),
        /// A file couldn't be loaded. The song that was in the deck is still there.
        LoadFailed(LoadFailed),
    }

    impl Event {
        /// `None` for an event of another interface, and for one that this version of the SDK doesn't
        /// know.
        pub fn read(event: &crate::state::Event) -> Option<Self> {
            event.read_as(INTERFACE)
        }
    }

    #[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", default)]
    #[non_exhaustive]
    pub struct Song {
        /// Nothing for a file that isn't in the library.
        pub id: Option<String>,
        pub title: String,
        pub artist: Option<String>,
        pub album: Option<String>,
    }

    /// Of the left and the right channel, linear. 1 is 0 dBFS.
    #[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", default)]
    #[non_exhaustive]
    pub struct Level {
        pub peak: (f64, f64),
        pub rms: (f64, f64),
    }

    #[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", default)]
    #[non_exhaustive]
    pub struct NearEnd {
        pub load_id: u64,
        /// In seconds.
        pub remaining: f64,
    }

    #[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", default)]
    #[non_exhaustive]
    pub struct Ended {
        pub load_id: u64,
    }

    #[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", default)]
    #[non_exhaustive]
    pub struct LoadFailed {
        pub load_id: u64,
        /// `missing`, `unreadable`, `empty`, `truncated`, `unsupported`, `unsupported_codec`,
        /// `no_audio`, `corrupt` or `busy`. More can come.
        pub reason: String,
        /// The name of the file.
        pub file: String,
        /// `true` when a plugin asked for the load, and `false` when the user did.
        pub by_module: bool,
    }
}

pub mod now_playing_source {
    use serde::{Deserialize, Serialize};

    pub const INTERFACE: &str = "streamline:now-playing-source@1";

    /// Something with a title for the listeners. Every Deck window is one, with the id of the window. It
    /// has no commands and no events.
    ///
    /// A field that isn't there is `None`, `false`, 0 or empty.
    #[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", default)]
    pub struct State {
        pub now_playing: Option<Song>,
        /// Whether it can be heard now. A paused deck keeps its `now_playing`.
        pub is_playing: bool,
        /// When it last started, in milliseconds since 1970. The one that started last is the newest.
        pub last_started_at: Option<u64>,
        /// Whether the title may go to the listeners.
        pub send_metadata: bool,
    }

    #[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", default)]
    pub struct Song {
        pub title: String,
        pub artist: Option<String>,
        pub album: Option<String>,
    }
}

pub mod library {
    use serde::{Deserialize, Serialize};

    pub const INTERFACE: &str = "streamline:library@1";

    /// A field that isn't there is `None`, `false`, 0 or empty.
    #[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", default)]
    #[non_exhaustive]
    pub struct State {
        /// The folders at the top, in the order of the user.
        pub folders: Vec<Folder>,
        /// Goes up with every change of a folder or a list.
        pub revision: u64,
        /// The adds that run or wait, in the order in which they are done. Those of the user are here
        /// too. One that is done is no longer here.
        pub imports: Vec<Import>,
    }

    /// The events, each with its payload. A later Streamline can have more.
    #[derive(Debug, Clone, PartialEq, Deserialize)]
    #[serde(tag = "name", content = "payload", rename_all = "camelCase")]
    #[non_exhaustive]
    pub enum Event {
        /// Songs came into these lists, left them or got another place, or a song in them changed, such
        /// as one whose file is missing now. It comes after its `revision` is in the state.
        ListsChanged(ListsChanged),
    }

    impl Event {
        /// `None` for an event of another interface, and for one that this version of the SDK doesn't
        /// know.
        pub fn read(event: &crate::state::Event) -> Option<Self> {
            event.read_as(INTERFACE)
        }
    }

    /// A folder of the user.
    #[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", default)]
    #[non_exhaustive]
    pub struct Folder {
        /// What `folder_id` is in a command.
        pub id: String,
        pub name: String,
        /// The folders in it, in the order of the user.
        pub children: Vec<Folder>,
    }

    /// Songs that are being added.
    #[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", default)]
    #[non_exhaustive]
    pub struct Import {
        /// The `import_id` that `add_files` gives.
        pub id: u64,
        /// `waiting`, `adding`, `diskMissing` or `failed`. The app tries the last two again at its next
        /// start. More can come.
        pub state: String,
        /// Nothing until the files are counted.
        pub total: Option<u64>,
        pub done: u64,
        /// How many files were in the list before.
        pub already_there: u64,
        /// The folders that couldn't be read.
        pub unreadable: Vec<String>,
    }

    #[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", default)]
    #[non_exhaustive]
    pub struct ListsChanged {
        pub revision: u64,
        /// Nothing when more than 200 lists changed. It can be any of them then.
        pub folder_ids: Option<Vec<String>>,
    }
}

pub mod master {
    use serde::{Deserialize, Serialize};

    pub const INTERFACE: &str = "streamline:master@1";

    /// The mix that an encoder gets, unless the user picks another input for it. What this computer plays
    /// is another mix, the monitor. It has one instance, `master`, which is always there, and no commands
    /// and no events.
    ///
    /// A field that isn't there is `None`, `false`, 0 or empty.
    #[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", default)]
    #[non_exhaustive]
    pub struct State {
        /// Live.
        pub level: Level,
    }

    /// Of the left and the right channel, linear. 1 is 0 dBFS.
    #[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", default)]
    #[non_exhaustive]
    pub struct Level {
        pub peak: (f64, f64),
        pub rms: (f64, f64),
    }
}

pub mod microphone {
    use serde::{Deserialize, Serialize};

    pub const INTERFACE: &str = "streamline:microphone@1";

    /// Every field is there from the start.
    ///
    /// A field that isn't there is `None`, `false`, 0 or empty.
    #[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", default)]
    #[non_exhaustive]
    pub struct State {
        /// The microphone is on air: its button is held, or it is locked. It goes off air by itself when
        /// its device is gone for a second, and never comes back on air by itself.
        pub is_live: bool,
        /// It stays on air without anyone who holds a button.
        pub is_locked: bool,
        /// `opening`, `open`, `missing`, or `denied` when the system keeps the microphone from the app.
        /// More can come. It only records while this is `open`.
        pub status: String,
        /// The device that is open, or the one that is missing.
        pub input_device: InputDevice,
        pub channel: ChannelPick,
        /// How many channels the device has. Nothing while none is open.
        pub channel_count: Option<u32>,
        /// The buffer of the device. Nothing while none is open, or when the device doesn't tell.
        pub buffer_frames: Option<u32>,
        /// Live. After the gain of the microphone, whether it is on air or not.
        pub level: Level,
    }

    #[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", default)]
    #[non_exhaustive]
    pub struct InputDevice {
        /// Nothing when the microphone uses the default device and there is none.
        pub id: Option<String>,
        /// Nothing until the app has seen the device once.
        pub name: Option<String>,
    }

    /// The channels of the device that are heard on the left and on the right. They count from 0. One
    /// channel on both sides has the same number twice.
    #[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", default)]
    #[non_exhaustive]
    pub struct ChannelPick {
        pub left: u32,
        pub right: u32,
    }

    /// Of the left and the right channel, linear. 1 is 0 dBFS.
    #[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", default)]
    #[non_exhaustive]
    pub struct Level {
        pub peak: (f64, f64),
        pub rms: (f64, f64),
    }
}
