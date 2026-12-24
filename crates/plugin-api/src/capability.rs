use std::fmt;

use serde::{Deserialize, Serialize};

/// A part of the host API that a module may only use when its manifest lists it. The user sees
/// the list before an install, and the host checks it at every call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Capability {
    /// Play and mix audio through nodes of the engine.
    #[serde(rename = "audio.nodes")]
    AudioNodes,
    /// List the audio devices and choose the one that plays.
    #[serde(rename = "audio.devices")]
    AudioDevices,
    /// Read the songs and folders of the library.
    #[serde(rename = "library.read")]
    LibraryRead,
    /// Add, move and remove songs and folders of the library.
    #[serde(rename = "library.write")]
    LibraryWrite,
    /// Keep data of its own.
    #[serde(rename = "storage")]
    Storage,
    /// Read the settings of the app.
    #[serde(rename = "settings.read")]
    SettingsRead,
    /// Read the layout: the windows in it and their modules.
    #[serde(rename = "layout.read")]
    LayoutRead,
    /// Add, change, start and stop encoders.
    #[serde(rename = "encoder.control")]
    EncoderControl,
    /// Name a stored password, without ever reading it.
    #[serde(rename = "secrets.ref")]
    SecretsRef,
    /// Open the files and folders that the user picks for it.
    #[serde(rename = "fs.user-picked")]
    FsUserPicked,
    /// Write to the folder of the recordings.
    #[serde(rename = "fs.recordings")]
    FsRecordings,
    /// Ask the user something in a dialog of the app.
    #[serde(rename = "dialogs")]
    Dialogs,
    /// Show messages.
    #[serde(rename = "notify")]
    Notify,
}

impl fmt::Display for Capability {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.serialize(formatter)
    }
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;
    use serde::de::IntoDeserializer;
    use serde::de::value::Error;

    use super::*;

    fn read(name: &str) -> Result<Capability, Error> {
        Capability::deserialize(name.into_deserializer())
    }

    #[test]
    fn every_capability_reads_and_shows_as_its_name() {
        for name in [
            "audio.nodes",
            "audio.devices",
            "library.read",
            "library.write",
            "storage",
            "settings.read",
            "layout.read",
            "encoder.control",
            "secrets.ref",
            "fs.user-picked",
            "fs.recordings",
            "dialogs",
            "notify",
        ] {
            assert_eq!(read(name).unwrap().to_string(), name);
        }
    }

    #[test]
    fn a_capability_this_host_api_does_not_have_is_refused_by_name() {
        for name in [
            "hotkeys",
            "audio.dsp",
            "audio.tap",
            "network",
            "Storage",
            "",
        ] {
            let message = read(name).unwrap_err().to_string();

            assert!(message.contains(&format!("`{name}`")), "{message}");
            assert!(message.contains("`library.read`"), "{message}");
        }
    }
}
