//! Global settings (v1): a fixed list of typed keys, kept in the `settings` table.
//!
//! Every key has a type, a range and a default. A value that doesn't fit is refused when it is
//! set, and a stored one that doesn't fit is ignored in favour of the default. A change is
//! committed by the DB writer first and published to the store second, so the store never shows
//! a value that didn't reach the database. Rows under other keys are left alone.
//!
//! `secrets.fileFallback` is the user's answer to "there is no keychain". It is read-only here:
//! [`crate::secrets::Secrets::choose_fallback`] owns it, because the answer also clears the
//! stored passwords. Call [`Settings::reload`] after that changes it.
//!
//! `audio.outputDevice` and `audio.outputVolume` are read-only for [`Settings::set`] too: the
//! Local Output stores them with [`Settings::set_output_device`], once the device has opened, and
//! [`Settings::set_output_volume`].
//!
//! `ui.dmabufRenderer` has to be known before the app starts, so [`read_before_start`] reads it
//! from the database file on its own.
//!
//! Stream passwords never go into settings.

use std::ops::RangeInclusive;
use std::path::Path;
use std::str::FromStr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use specta::Type;
use streamline_db::{Connection, Writer};

use crate::store::{FieldType, InterfaceSchema, Store};

pub const INTERFACE: &str = "streamline:settings@1";
pub const INSTANCE: &str = "host";

/// How many frames the engine renders at a time.
const BUFFER_FRAMES: RangeInclusive<i32> = 64..=1024;
const DEFAULT_BUFFER_FRAMES: i32 = 256;
/// For `audio.clock` and `audio.outputDevice`, which hold device ids.
const MAX_DEVICE_ID_LENGTH: usize = 256;
/// The clock follows the Local Output device, and the timer takes over without one.
const DEFAULT_CLOCK: &str = "auto";
/// Linear gain, at most 0 dB.
const OUTPUT_VOLUME: RangeInclusive<f64> = 0.0..=1.0;
/// LUFS. The meter of the master shows no loudness under -70 LUFS.
const LOUDNESS_TARGET: RangeInclusive<f64> = -70.0..=-1.0;
/// What `ui.loudnessTarget` is while there is no target.
const NO_LOUDNESS_TARGET: i32 = 0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
pub enum SettingKey {
    /// `"auto"`, `"timer"`, or the id of the device that paces the engine.
    #[serde(rename = "audio.clock")]
    AudioClock,
    /// Frames per engine block, 64 to 1024.
    #[serde(rename = "audio.bufferFrames")]
    AudioBufferFrames,
    /// The audio host on Linux, one of the [`AudioHost`] values.
    #[serde(rename = "audio.host")]
    AudioHost,
    /// The id of the device the Local Output plays on, as the user picked it. Unset until they
    /// pick one: the output then opens the default device of the audio host. Read-only here.
    #[serde(rename = "audio.outputDevice")]
    AudioOutputDevice,
    /// The volume of the Local Output, as linear gain from 0 to 1. Read-only here.
    #[serde(rename = "audio.outputVolume")]
    AudioOutputVolume,
    /// `true` once the user opted in to the local file for stream passwords, `false` once they
    /// picked "Don't save". Unset until they're asked. Read-only here.
    #[serde(rename = "secrets.fileFallback")]
    SecretsFileFallback,
    #[serde(rename = "updates.autoCheck")]
    UpdatesAutoCheck,
    /// Whether module windows snap to each other, the workspace edges and the grid while they
    /// are dragged or resized.
    #[serde(rename = "ui.snapWindows")]
    UiSnapWindows,
    /// Whether closing a module window asks first. "Don't ask again" turns it off, and the View menu
    /// turns it back on. A window that stops something when it closes asks whatever this is.
    #[serde(rename = "ui.askBeforeClosingWindow")]
    UiAskBeforeClosingWindow,
    /// Whether WebKitGTK may use its DMABUF renderer on Linux. Off by default: it costs 35 to 40
    /// MiB per window and blanks the window on some graphics drivers. Read before the app starts,
    /// so a change applies at the next start.
    #[serde(rename = "ui.dmabufRenderer")]
    UiDmabufRenderer,
    /// Whether "Remove from this folder" in the Library asks first. "Don't ask again" turns it
    /// off, and the settings of a Library window turn it back on.
    #[serde(rename = "library.askBeforeRemovingFromFolder")]
    LibraryAskBeforeRemovingFromFolder,
    /// Whether the Library checks the file of every item when Streamline starts, and not only
    /// of the items in view and the ones that load.
    #[serde(rename = "library.checkAllMediaAtStart")]
    LibraryCheckAllMediaAtStart,
    /// The loudness in LUFS that the master is compared with, -70 to -1, and 0 for none. It only
    /// changes what the status bar shows, never the sound.
    #[serde(rename = "ui.loudnessTarget")]
    UiLoudnessTarget,
}

/// The values of `audio.host`. Auto is cpal's order: PipeWire when its daemon runs, then
/// PulseAudio, then ALSA. A host that isn't available gives way to the next one in that order,
/// and the setting stays as chosen.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum AudioHost {
    #[default]
    Auto,
    PipeWire,
    PulseAudio,
    Alsa,
}

impl AudioHost {
    pub const ALL: [AudioHost; 4] = [
        AudioHost::Auto,
        AudioHost::PipeWire,
        AudioHost::PulseAudio,
        AudioHost::Alsa,
    ];

    /// The value the setting has for this host.
    pub fn as_str(self) -> &'static str {
        match self {
            AudioHost::Auto => "auto",
            AudioHost::PipeWire => "pipewire",
            AudioHost::PulseAudio => "pulseaudio",
            AudioHost::Alsa => "alsa",
        }
    }
}

#[derive(Debug, PartialEq, thiserror::Error)]
#[error("{0:?} is not an audio host")]
pub struct UnknownAudioHost(String);

impl FromStr for AudioHost {
    type Err = UnknownAudioHost;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        AudioHost::ALL
            .into_iter()
            .find(|host| host.as_str() == value)
            .ok_or_else(|| UnknownAudioHost(value.to_owned()))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(untagged)]
pub enum SettingValue {
    Bool(bool),
    Integer(i32),
    /// Any other number, which `audio.outputVolume` and `ui.loudnessTarget` take. From the UI
    /// it also lets such a number reach the checks of the other keys, so it is refused with an
    /// `invalid` error instead of a failure to read the arguments.
    #[specta(skip)]
    Real(f64),
    Text(String),
}

#[derive(Debug, PartialEq, thiserror::Error, Serialize, Type)]
#[serde(tag = "kind", content = "message", rename_all = "camelCase")]
pub enum SettingsError {
    /// The value has the wrong type or is out of range.
    #[error("{0}")]
    Invalid(String),
    #[error("{0} is read-only here")]
    ReadOnly(String),
    #[error("the database failed: {0}")]
    Db(String),
}

impl From<streamline_db::Error> for SettingsError {
    fn from(err: streamline_db::Error) -> Self {
        SettingsError::Db(err.to_string())
    }
}

impl SettingKey {
    const ALL: [SettingKey; 13] = [
        SettingKey::AudioClock,
        SettingKey::AudioBufferFrames,
        SettingKey::AudioHost,
        SettingKey::AudioOutputDevice,
        SettingKey::AudioOutputVolume,
        SettingKey::SecretsFileFallback,
        SettingKey::UpdatesAutoCheck,
        SettingKey::UiSnapWindows,
        SettingKey::UiAskBeforeClosingWindow,
        SettingKey::UiDmabufRenderer,
        SettingKey::LibraryAskBeforeRemovingFromFolder,
        SettingKey::LibraryCheckAllMediaAtStart,
        SettingKey::UiLoudnessTarget,
    ];

    /// The name the key has in the database, the store and the UI.
    pub fn as_str(self) -> &'static str {
        match self {
            SettingKey::AudioClock => "audio.clock",
            SettingKey::AudioBufferFrames => "audio.bufferFrames",
            SettingKey::AudioHost => "audio.host",
            SettingKey::AudioOutputDevice => "audio.outputDevice",
            SettingKey::AudioOutputVolume => "audio.outputVolume",
            SettingKey::SecretsFileFallback => "secrets.fileFallback",
            SettingKey::UpdatesAutoCheck => "updates.autoCheck",
            SettingKey::UiSnapWindows => "ui.snapWindows",
            SettingKey::UiAskBeforeClosingWindow => "ui.askBeforeClosingWindow",
            SettingKey::UiDmabufRenderer => "ui.dmabufRenderer",
            SettingKey::LibraryAskBeforeRemovingFromFolder => "library.askBeforeRemovingFromFolder",
            SettingKey::LibraryCheckAllMediaAtStart => "library.checkAllMediaAtStart",
            SettingKey::UiLoudnessTarget => "ui.loudnessTarget",
        }
    }

    fn field_type(self) -> FieldType {
        match self {
            SettingKey::AudioClock | SettingKey::AudioHost | SettingKey::AudioOutputDevice => {
                FieldType::String
            }
            SettingKey::AudioBufferFrames
            | SettingKey::AudioOutputVolume
            | SettingKey::UiLoudnessTarget => FieldType::Number,
            SettingKey::SecretsFileFallback
            | SettingKey::UpdatesAutoCheck
            | SettingKey::UiSnapWindows
            | SettingKey::UiAskBeforeClosingWindow
            | SettingKey::UiDmabufRenderer
            | SettingKey::LibraryAskBeforeRemovingFromFolder
            | SettingKey::LibraryCheckAllMediaAtStart => FieldType::Bool,
        }
    }

    /// What the key is until it is set. `None` for the answer the user has not given yet.
    fn default_value(self) -> Option<SettingValue> {
        match self {
            SettingKey::AudioClock => Some(SettingValue::Text(DEFAULT_CLOCK.to_owned())),
            SettingKey::AudioBufferFrames => Some(SettingValue::Integer(DEFAULT_BUFFER_FRAMES)),
            SettingKey::AudioHost => {
                Some(SettingValue::Text(AudioHost::default().as_str().to_owned()))
            }
            SettingKey::AudioOutputVolume => Some(SettingValue::Real(*OUTPUT_VOLUME.end())),
            SettingKey::AudioOutputDevice | SettingKey::SecretsFileFallback => None,
            SettingKey::UpdatesAutoCheck
            | SettingKey::UiSnapWindows
            | SettingKey::UiAskBeforeClosingWindow
            | SettingKey::LibraryAskBeforeRemovingFromFolder => Some(SettingValue::Bool(true)),
            SettingKey::UiDmabufRenderer | SettingKey::LibraryCheckAllMediaAtStart => {
                Some(SettingValue::Bool(false))
            }
            SettingKey::UiLoudnessTarget => Some(SettingValue::Integer(NO_LOUDNESS_TARGET)),
        }
    }

    /// Whether `value` has this key's type and is within its range.
    fn check(self, value: &SettingValue) -> Result<(), SettingsError> {
        let invalid = |requirement: &str| {
            Err(SettingsError::Invalid(format!(
                "{} must be {requirement}",
                self.as_str()
            )))
        };
        match (self, value) {
            (
                SettingKey::AudioClock | SettingKey::AudioOutputDevice,
                SettingValue::Text(device_id),
            ) => {
                if (1..=MAX_DEVICE_ID_LENGTH).contains(&device_id.chars().count()) {
                    Ok(())
                } else {
                    invalid(&format!("1 to {MAX_DEVICE_ID_LENGTH} characters"))
                }
            }
            (SettingKey::AudioClock | SettingKey::AudioOutputDevice, _) => invalid("text"),
            (SettingKey::AudioBufferFrames, SettingValue::Integer(frames))
                if BUFFER_FRAMES.contains(frames) =>
            {
                Ok(())
            }
            (SettingKey::AudioBufferFrames, _) => invalid(&format!(
                "a whole number from {} to {}",
                BUFFER_FRAMES.start(),
                BUFFER_FRAMES.end()
            )),
            (SettingKey::AudioHost, SettingValue::Text(host))
                if host.parse::<AudioHost>().is_ok() =>
            {
                Ok(())
            }
            (SettingKey::AudioHost, _) => invalid("auto, pipewire, pulseaudio or alsa"),
            (SettingKey::AudioOutputVolume, SettingValue::Real(volume))
                if OUTPUT_VOLUME.contains(volume) =>
            {
                Ok(())
            }
            (SettingKey::AudioOutputVolume, _) => invalid("a number from 0 to 1"),
            (SettingKey::UiLoudnessTarget, SettingValue::Integer(NO_LOUDNESS_TARGET)) => Ok(()),
            (SettingKey::UiLoudnessTarget, SettingValue::Integer(lufs))
                if LOUDNESS_TARGET.contains(&f64::from(*lufs)) =>
            {
                Ok(())
            }
            (SettingKey::UiLoudnessTarget, SettingValue::Real(lufs))
                if LOUDNESS_TARGET.contains(lufs) =>
            {
                Ok(())
            }
            (SettingKey::UiLoudnessTarget, _) => invalid(&format!(
                "a number from {} to {}, or {NO_LOUDNESS_TARGET} for none",
                LOUDNESS_TARGET.start(),
                LOUDNESS_TARGET.end()
            )),
            (
                SettingKey::SecretsFileFallback
                | SettingKey::UpdatesAutoCheck
                | SettingKey::UiSnapWindows
                | SettingKey::UiAskBeforeClosingWindow
                | SettingKey::UiDmabufRenderer
                | SettingKey::LibraryAskBeforeRemovingFromFolder
                | SettingKey::LibraryCheckAllMediaAtStart,
                SettingValue::Bool(_),
            ) => Ok(()),
            (
                SettingKey::SecretsFileFallback
                | SettingKey::UpdatesAutoCheck
                | SettingKey::UiSnapWindows
                | SettingKey::UiAskBeforeClosingWindow
                | SettingKey::UiDmabufRenderer
                | SettingKey::LibraryAskBeforeRemovingFromFolder
                | SettingKey::LibraryCheckAllMediaAtStart,
                _,
            ) => invalid("true or false"),
        }
    }

    /// The value a stored text stands for, if it fits.
    fn parse(self, stored: &str) -> Option<SettingValue> {
        let value = match self {
            SettingKey::AudioClock | SettingKey::AudioHost | SettingKey::AudioOutputDevice => {
                SettingValue::Text(stored.to_owned())
            }
            SettingKey::AudioBufferFrames => SettingValue::Integer(stored.parse().ok()?),
            SettingKey::AudioOutputVolume => SettingValue::Real(stored.parse().ok()?),
            SettingKey::UiLoudnessTarget => match stored.parse() {
                Ok(whole) => SettingValue::Integer(whole),
                Err(_) => SettingValue::Real(stored.parse().ok()?),
            },
            SettingKey::SecretsFileFallback
            | SettingKey::UpdatesAutoCheck
            | SettingKey::UiSnapWindows
            | SettingKey::UiAskBeforeClosingWindow
            | SettingKey::UiDmabufRenderer
            | SettingKey::LibraryAskBeforeRemovingFromFolder
            | SettingKey::LibraryCheckAllMediaAtStart => SettingValue::Bool(stored.parse().ok()?),
        };
        self.check(&value).ok()?;
        Some(value)
    }
}

impl SettingValue {
    fn to_stored(&self) -> String {
        match self {
            SettingValue::Bool(value) => value.to_string(),
            SettingValue::Integer(value) => value.to_string(),
            SettingValue::Real(value) => value.to_string(),
            SettingValue::Text(value) => value.clone(),
        }
    }
}

/// The settings of this app. One per app, shared by the commands and later by the engine.
pub struct Settings {
    store: Arc<Store>,
    db_writer: Arc<Writer>,
    db_reader: Mutex<Connection>,
    /// Held from queueing a write until its value is published, so the store ends on the value
    /// the database ends on.
    change: Mutex<()>,
}

impl Settings {
    /// Registers the interface and publishes every setting, so a subscriber sees them all from
    /// its first snapshot. `db_reader` is a connection of its own; writes go through
    /// `db_writer`.
    pub fn open(
        store: Arc<Store>,
        db_writer: Arc<Writer>,
        db_reader: Connection,
    ) -> Result<Self, SettingsError> {
        let mut schema = InterfaceSchema::new();
        for key in SettingKey::ALL {
            schema = schema.field(key.as_str(), key.field_type());
        }
        store.register_interface(INTERFACE, schema);
        let settings = Settings {
            store,
            db_writer,
            db_reader: Mutex::new(db_reader),
            change: Mutex::new(()),
        };
        let mut current = Map::new();
        for key in SettingKey::ALL {
            current.insert(key.as_str().to_owned(), to_json(settings.get(key)?));
        }
        settings.publish(current);
        Ok(settings)
    }

    /// The value of `key`: its default until it is set, and for a stored value that does not
    /// fit. `None` for `secrets.fileFallback` until the user answered.
    pub fn get(&self, key: SettingKey) -> Result<Option<SettingValue>, SettingsError> {
        let stored = streamline_db::settings::get(&lock(&self.db_reader), key.as_str())?;
        let value = stored.and_then(|stored| {
            let value = key.parse(&stored);
            if value.is_none() {
                tracing::warn!(
                    key = key.as_str(),
                    "ignoring a stored setting that does not fit"
                );
            }
            value
        });
        Ok(value.or_else(|| key.default_value()))
    }

    /// The `audio.host` setting, or its default. `get` only returns values that pass `check`.
    pub fn audio_host(&self) -> Result<AudioHost, SettingsError> {
        match self.get(SettingKey::AudioHost)? {
            Some(SettingValue::Text(host)) => Ok(host.parse().expect("a checked audio host")),
            other => unreachable!("audio.host is text with a default, not {other:?}"),
        }
    }

    /// The `audio.outputDevice` setting: `None` until the user picked a device.
    pub fn audio_output_device(&self) -> Result<Option<String>, SettingsError> {
        match self.get(SettingKey::AudioOutputDevice)? {
            Some(SettingValue::Text(device_id)) => Ok(Some(device_id)),
            None => Ok(None),
            other => unreachable!("audio.outputDevice is text or unset, not {other:?}"),
        }
    }

    /// The `audio.outputVolume` setting, or full volume until the Local Output stored one.
    pub fn audio_output_volume(&self) -> Result<f32, SettingsError> {
        match self.get(SettingKey::AudioOutputVolume)? {
            Some(SettingValue::Real(volume)) => Ok(volume as f32),
            other => unreachable!("audio.outputVolume is a number with a default, not {other:?}"),
        }
    }

    /// Stores and publishes the value, and waits for the commit. A full writer queue refuses
    /// the change. Blocks on the writer, so it never runs on the main thread or an async worker.
    pub fn set(&self, key: SettingKey, value: SettingValue) -> Result<(), SettingsError> {
        if matches!(
            key,
            SettingKey::SecretsFileFallback
                | SettingKey::AudioOutputDevice
                | SettingKey::AudioOutputVolume
        ) {
            return Err(SettingsError::ReadOnly(key.as_str().to_owned()));
        }
        self.store(key, value)
    }

    /// Stores the device the Local Output plays on, like `set` does a value. Call it once the
    /// device has opened.
    pub fn set_output_device(&self, device_id: &str) -> Result<(), SettingsError> {
        self.store(
            SettingKey::AudioOutputDevice,
            SettingValue::Text(device_id.to_owned()),
        )
    }

    /// Stores the volume of the Local Output, like `set` does a value.
    pub fn set_output_volume(&self, volume: f32) -> Result<(), SettingsError> {
        self.store(
            SettingKey::AudioOutputVolume,
            SettingValue::Real(f64::from(volume)),
        )
    }

    fn store(&self, key: SettingKey, value: SettingValue) -> Result<(), SettingsError> {
        key.check(&value)?;
        let _change = lock(&self.change);
        let stored = value.to_stored();
        self.db_writer
            .write(move |conn| streamline_db::settings::set(conn, key.as_str(), &stored))?
            .blocking_recv()
            .map_err(|_| streamline_db::Error::WriterStopped)??;
        self.publish(Map::from_iter([(
            key.as_str().to_owned(),
            to_json(Some(value)),
        )]));
        Ok(())
    }

    /// Reads `key` from the database again and publishes it. For a value that someone else
    /// wrote, like the answer the secrets store.
    pub fn reload(&self, key: SettingKey) -> Result<(), SettingsError> {
        let _change = lock(&self.change);
        let value = self.get(key)?;
        self.publish(Map::from_iter([(key.as_str().to_owned(), to_json(value))]));
        Ok(())
    }

    fn publish(&self, changes: Map<String, Value>) {
        self.store
            .publish(INSTANCE, INTERFACE, changes)
            .expect("the settings interface is registered with every key");
    }
}

/// The value of `key`, read from the database file at `db_path` before the app opens it the
/// normal way: for a setting that has to be known before the app starts. Nothing is created,
/// migrated or written. A file that can't be read, and a value that doesn't fit, give the
/// default, as [`Settings::get`] does.
pub fn read_before_start(db_path: &Path, key: SettingKey) -> Option<SettingValue> {
    streamline_db::settings::get_from_file(db_path, key.as_str())
        .ok()
        .flatten()
        .and_then(|stored| key.parse(&stored))
        .or_else(|| key.default_value())
}

fn to_json(value: Option<SettingValue>) -> Value {
    serde_json::to_value(value).expect("a setting value is valid JSON")
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::mpsc;
    use std::thread;

    use serde_json::json;
    use tempfile::TempDir;

    use super::*;
    use crate::store::{QUEUE_CAPACITY, StoreMessage, StoreMirror};

    struct Fixture {
        _dir: TempDir,
        path: PathBuf,
        store: Arc<Store>,
        db_writer: Arc<Writer>,
        settings: Settings,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("streamline.db");
            let db_writer = Arc::new(Writer::spawn(streamline_db::open(&path).unwrap()));
            let (store, settings) = open_settings(&path, &db_writer);
            Fixture {
                _dir: dir,
                path,
                store,
                db_writer,
                settings,
            }
        }

        /// What an app start after this one sees.
        fn restart(&self) -> (Arc<Store>, Settings) {
            open_settings(&self.path, &self.db_writer)
        }

        /// A write that bypasses [`Settings`], like the secrets do.
        fn write_row(&self, key: &'static str, value: &'static str) {
            self.db_writer
                .write(move |conn| streamline_db::settings::set(conn, key, value))
                .unwrap()
                .blocking_recv()
                .unwrap()
                .unwrap();
        }

        fn stored(&self, key: &str) -> Option<String> {
            streamline_db::settings::get(&streamline_db::open(&self.path).unwrap(), key).unwrap()
        }

        /// Holds the writer until the returned sender is dropped, then fills its queue.
        fn stall_writer(&self) -> mpsc::Sender<()> {
            let (started, wait_for_start) = mpsc::channel();
            let (release, stalled) = mpsc::channel::<()>();
            self.db_writer
                .write(move |_| {
                    started.send(()).unwrap();
                    let _ = stalled.recv();
                    Ok(())
                })
                .unwrap();
            wait_for_start.recv().unwrap();
            while self.db_writer.write(|_| Ok(())).is_ok() {}
            release
        }
    }

    fn open_settings(path: &Path, db_writer: &Arc<Writer>) -> (Arc<Store>, Settings) {
        let store = Arc::new(Store::new(1));
        let settings = Settings::open(
            Arc::clone(&store),
            Arc::clone(db_writer),
            streamline_db::open(path).unwrap(),
        )
        .unwrap();
        (store, settings)
    }

    fn block_on<T>(future: impl Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(future)
    }

    /// The messages a webview that subscribes now gets.
    fn messages(store: &Store) -> Vec<StoreMessage> {
        block_on(store.subscribe(QUEUE_CAPACITY).messages())
    }

    /// The settings as a webview that subscribes now sees them.
    fn published(store: &Store) -> Map<String, Value> {
        let mut mirror = StoreMirror::default();
        for message in &messages(store) {
            mirror.apply(message).unwrap();
        }
        mirror.state(INSTANCE, INTERFACE).unwrap().clone()
    }

    fn text(value: &str) -> SettingValue {
        SettingValue::Text(value.to_owned())
    }

    #[test]
    fn a_fresh_install_shows_the_defaults_and_no_fallback_answer() {
        let Fixture {
            store, settings, ..
        } = Fixture::new();

        assert_eq!(
            published(&store),
            json!({
                "audio.clock": "auto",
                "audio.bufferFrames": 256,
                "audio.host": "auto",
                "audio.outputDevice": null,
                "audio.outputVolume": 1.0,
                "secrets.fileFallback": null,
                "updates.autoCheck": true,
                "ui.snapWindows": true,
                "ui.askBeforeClosingWindow": true,
                "ui.dmabufRenderer": false,
                "library.askBeforeRemovingFromFolder": true,
                "library.checkAllMediaAtStart": false,
                "ui.loudnessTarget": 0
            })
            .as_object()
            .unwrap()
            .clone()
        );
        assert_eq!(
            settings.get(SettingKey::AudioClock).unwrap(),
            Some(text("auto"))
        );
        assert_eq!(
            settings.get(SettingKey::AudioBufferFrames).unwrap(),
            Some(SettingValue::Integer(256))
        );
        assert_eq!(
            settings.get(SettingKey::UpdatesAutoCheck).unwrap(),
            Some(SettingValue::Bool(true))
        );
        assert_eq!(
            settings.get(SettingKey::UiSnapWindows).unwrap(),
            Some(SettingValue::Bool(true))
        );
        assert_eq!(settings.get(SettingKey::SecretsFileFallback).unwrap(), None);
        assert_eq!(settings.audio_output_device().unwrap(), None);
    }

    #[test]
    fn a_change_is_stored_and_published_as_a_patch_of_that_key_only() {
        let Fixture {
            store, settings, ..
        } = Fixture::new();
        let subscription = store.subscribe(QUEUE_CAPACITY);

        settings
            .set(SettingKey::AudioBufferFrames, SettingValue::Integer(512))
            .unwrap();
        settings.set(SettingKey::AudioClock, text("timer")).unwrap();

        let received = block_on(subscription.messages());
        let patches: Vec<_> = received
            .iter()
            .filter_map(|message| match message {
                StoreMessage::Patch { changes, .. } => Some(Value::Object(changes.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(
            patches,
            [
                json!({"audio.bufferFrames": 512}),
                json!({"audio.clock": "timer"})
            ]
        );
        assert_eq!(
            settings.get(SettingKey::AudioBufferFrames).unwrap(),
            Some(SettingValue::Integer(512))
        );
    }

    #[test]
    fn a_change_survives_a_restart() {
        let fixture = Fixture::new();
        fixture
            .settings
            .set(SettingKey::UpdatesAutoCheck, SettingValue::Bool(false))
            .unwrap();
        fixture
            .settings
            .set(SettingKey::AudioClock, text("alsa:usb-0"))
            .unwrap();
        fixture
            .settings
            .set(SettingKey::UiSnapWindows, SettingValue::Bool(false))
            .unwrap();
        fixture
            .settings
            .set(
                SettingKey::LibraryAskBeforeRemovingFromFolder,
                SettingValue::Bool(false),
            )
            .unwrap();
        fixture
            .settings
            .set(
                SettingKey::LibraryCheckAllMediaAtStart,
                SettingValue::Bool(true),
            )
            .unwrap();
        fixture
            .settings
            .set(SettingKey::UiDmabufRenderer, SettingValue::Bool(true))
            .unwrap();

        let (store, settings) = fixture.restart();

        assert_eq!(
            settings.get(SettingKey::UpdatesAutoCheck).unwrap(),
            Some(SettingValue::Bool(false))
        );
        assert_eq!(published(&store)["audio.clock"], json!("alsa:usb-0"));
        assert_eq!(
            settings.get(SettingKey::UiSnapWindows).unwrap(),
            Some(SettingValue::Bool(false))
        );
        assert_eq!(
            published(&store)["library.askBeforeRemovingFromFolder"],
            json!(false)
        );
        assert_eq!(
            settings
                .get(SettingKey::LibraryCheckAllMediaAtStart)
                .unwrap(),
            Some(SettingValue::Bool(true))
        );
        assert_eq!(
            settings.get(SettingKey::UiDmabufRenderer).unwrap(),
            Some(SettingValue::Bool(true))
        );
        assert_eq!(
            fixture.stored("updates.autoCheck").as_deref(),
            Some("false")
        );
    }

    #[test]
    fn a_value_that_does_not_fit_is_refused_and_changes_nothing() {
        let Fixture {
            store, settings, ..
        } = Fixture::new();
        let too_long = "x".repeat(MAX_DEVICE_ID_LENGTH + 1);
        let refused = [
            (SettingKey::AudioBufferFrames, SettingValue::Integer(63)),
            (SettingKey::AudioBufferFrames, SettingValue::Integer(1025)),
            (SettingKey::AudioBufferFrames, SettingValue::Real(2.5)),
            (SettingKey::AudioBufferFrames, SettingValue::Real(3e9)),
            (SettingKey::AudioBufferFrames, SettingValue::Bool(true)),
            (SettingKey::AudioBufferFrames, text("256")),
            (SettingKey::AudioClock, text("")),
            (SettingKey::AudioClock, text(&too_long)),
            (SettingKey::AudioClock, SettingValue::Integer(1)),
            (SettingKey::UpdatesAutoCheck, text("true")),
            (SettingKey::UpdatesAutoCheck, SettingValue::Integer(1)),
            (SettingKey::AudioHost, text("jack")),
            (SettingKey::AudioHost, text("PipeWire")),
            (SettingKey::AudioHost, text("")),
            (SettingKey::AudioHost, SettingValue::Integer(1)),
            (SettingKey::UiSnapWindows, text("true")),
            (SettingKey::UiSnapWindows, SettingValue::Integer(1)),
            (
                SettingKey::LibraryAskBeforeRemovingFromFolder,
                text("false"),
            ),
            (
                SettingKey::LibraryAskBeforeRemovingFromFolder,
                SettingValue::Integer(0),
            ),
            (SettingKey::LibraryCheckAllMediaAtStart, text("true")),
            (SettingKey::UiDmabufRenderer, text("true")),
            (SettingKey::UiDmabufRenderer, SettingValue::Integer(1)),
        ];

        for (key, value) in refused {
            let outcome = settings.set(key, value.clone());
            assert!(
                matches!(outcome, Err(SettingsError::Invalid(_))),
                "{key:?} = {value:?}: {outcome:?}"
            );
        }

        assert_eq!(messages(&store).len(), 1, "only the snapshot");
        assert_eq!(
            settings.get(SettingKey::AudioBufferFrames).unwrap(),
            Some(SettingValue::Integer(256))
        );
    }

    #[test]
    fn every_audio_host_is_stored_and_read_back() {
        let fixture = Fixture::new();
        assert_eq!(fixture.settings.audio_host().unwrap(), AudioHost::Auto);

        for host in AudioHost::ALL {
            fixture
                .settings
                .set(SettingKey::AudioHost, text(host.as_str()))
                .unwrap();

            let (store, settings) = fixture.restart();
            assert_eq!(settings.audio_host().unwrap(), host);
            assert_eq!(published(&store)["audio.host"], json!(host.as_str()));
        }
    }

    #[test]
    fn audio_hosts_go_over_the_wire_under_their_setting_values() {
        let values: Vec<_> = AudioHost::ALL.iter().map(|host| host.as_str()).collect();

        assert_eq!(values, ["auto", "pipewire", "pulseaudio", "alsa"]);
        for host in AudioHost::ALL {
            assert_eq!(serde_json::to_value(host).unwrap(), json!(host.as_str()));
            assert_eq!(host.as_str().parse::<AudioHost>(), Ok(host));
        }
        assert!("ALSA".parse::<AudioHost>().is_err());
    }

    #[test]
    fn the_ends_of_the_buffer_range_are_accepted() {
        let Fixture { settings, .. } = Fixture::new();

        for frames in [*BUFFER_FRAMES.start(), *BUFFER_FRAMES.end()] {
            settings
                .set(SettingKey::AudioBufferFrames, SettingValue::Integer(frames))
                .unwrap();
            assert_eq!(
                settings.get(SettingKey::AudioBufferFrames).unwrap(),
                Some(SettingValue::Integer(frames))
            );
        }
    }

    #[test]
    fn a_loudness_target_is_stored_and_read_back_and_0_turns_it_off() {
        let fixture = Fixture::new();

        for target in [
            SettingValue::Integer(-16),
            SettingValue::Real(-16.5),
            SettingValue::Integer(-70),
            SettingValue::Integer(-1),
            SettingValue::Integer(0),
        ] {
            fixture
                .settings
                .set(SettingKey::UiLoudnessTarget, target.clone())
                .unwrap();

            let (store, settings) = fixture.restart();
            assert_eq!(
                settings.get(SettingKey::UiLoudnessTarget).unwrap(),
                Some(target.clone())
            );
            assert_eq!(
                published(&store)["ui.loudnessTarget"],
                to_json(Some(target))
            );
        }
    }

    #[test]
    fn a_loudness_target_outside_its_range_is_refused_and_a_stored_one_is_ignored() {
        let fixture = Fixture::new();

        for target in [
            SettingValue::Integer(-71),
            SettingValue::Real(-70.1),
            SettingValue::Real(-0.5),
            SettingValue::Integer(1),
            SettingValue::Integer(16),
            SettingValue::Real(f64::NAN),
            SettingValue::Bool(false),
            text("-16"),
        ] {
            let outcome = fixture
                .settings
                .set(SettingKey::UiLoudnessTarget, target.clone());
            assert!(
                matches!(outcome, Err(SettingsError::Invalid(_))),
                "{target:?}: {outcome:?}"
            );
        }
        for stored in ["-100", "14", "loud", "NaN", "-inf", ""] {
            fixture.write_row("ui.loudnessTarget", stored);

            let (store, settings) = fixture.restart();
            assert_eq!(
                settings.get(SettingKey::UiLoudnessTarget).unwrap(),
                Some(SettingValue::Integer(0)),
                "{stored:?}"
            );
            assert_eq!(published(&store)["ui.loudnessTarget"], json!(0));
        }
    }

    #[test]
    fn the_file_fallback_cannot_be_set_here() {
        let Fixture {
            store, settings, ..
        } = Fixture::new();

        for value in [
            SettingValue::Bool(true),
            text("true"),
            SettingValue::Integer(1),
        ] {
            assert_eq!(
                settings.set(SettingKey::SecretsFileFallback, value),
                Err(SettingsError::ReadOnly("secrets.fileFallback".to_owned()))
            );
        }

        assert_eq!(published(&store)["secrets.fileFallback"], Value::Null);
    }

    #[test]
    fn the_output_device_is_only_set_by_the_local_output_and_survives_a_restart() {
        let fixture = Fixture::new();

        let through_set = fixture.settings.set(
            SettingKey::AudioOutputDevice,
            text("pipewire:alsa_output.usb-headset.analog-stereo"),
        );
        fixture
            .settings
            .set_output_device("pulseaudio:auto_null")
            .unwrap();

        assert_eq!(
            through_set,
            Err(SettingsError::ReadOnly("audio.outputDevice".to_owned()))
        );
        assert_eq!(
            published(&fixture.store)["audio.outputDevice"],
            json!("pulseaudio:auto_null")
        );
        let (_store, settings) = fixture.restart();
        assert_eq!(
            settings.audio_output_device().unwrap().as_deref(),
            Some("pulseaudio:auto_null")
        );
    }

    #[test]
    fn the_output_volume_is_only_set_by_the_local_output_and_survives_a_restart() {
        let fixture = Fixture::new();

        let through_set = fixture
            .settings
            .set(SettingKey::AudioOutputVolume, SettingValue::Real(0.5));
        fixture.settings.set_output_volume(0.25).unwrap();

        assert_eq!(
            through_set,
            Err(SettingsError::ReadOnly("audio.outputVolume".to_owned()))
        );
        assert_eq!(published(&fixture.store)["audio.outputVolume"], json!(0.25));
        let (_store, settings) = fixture.restart();
        assert_eq!(settings.audio_output_volume().unwrap(), 0.25);
    }

    #[test]
    fn an_output_volume_outside_0_to_1_is_refused_and_a_stored_one_is_ignored() {
        let fixture = Fixture::new();

        for volume in [-0.1, 1.5, f32::NAN] {
            assert!(
                matches!(
                    fixture.settings.set_output_volume(volume),
                    Err(SettingsError::Invalid(_))
                ),
                "{volume}"
            );
        }
        fixture.write_row("audio.outputVolume", "2");

        assert_eq!(fixture.settings.audio_output_volume().unwrap(), 1.0);
    }

    #[test]
    fn an_output_device_id_that_does_not_fit_is_refused_and_a_stored_one_is_ignored() {
        let fixture = Fixture::new();

        for device_id in [String::new(), "x".repeat(257)] {
            assert!(matches!(
                fixture.settings.set_output_device(&device_id),
                Err(SettingsError::Invalid(_))
            ));
        }
        fixture.write_row("audio.outputDevice", "");

        assert_eq!(fixture.settings.audio_output_device().unwrap(), None);
    }

    #[test]
    fn the_file_fallback_shows_the_answer_the_secrets_stored() {
        let fixture = Fixture::new();
        let subscription = fixture.store.subscribe(QUEUE_CAPACITY);

        fixture.write_row("secrets.fileFallback", "true");
        assert_eq!(
            fixture
                .settings
                .get(SettingKey::SecretsFileFallback)
                .unwrap(),
            Some(SettingValue::Bool(true))
        );
        fixture
            .settings
            .reload(SettingKey::SecretsFileFallback)
            .unwrap();

        let mut mirror = StoreMirror::default();
        for message in &block_on(subscription.messages()) {
            mirror.apply(message).unwrap();
        }
        assert_eq!(
            mirror.state(INSTANCE, INTERFACE).unwrap()["secrets.fileFallback"],
            json!(true)
        );
    }

    #[test]
    fn a_stored_value_that_does_not_fit_gives_way_to_the_default_and_is_left_alone() {
        let fixture = Fixture::new();
        fixture.write_row("audio.bufferFrames", "5000");
        fixture.write_row("updates.autoCheck", "maybe");
        fixture.write_row("ui.snapWindows", "2");
        fixture.write_row("library.askBeforeRemovingFromFolder", "no");
        fixture.write_row("library.checkAllMediaAtStart", "yes");
        fixture.write_row("ui.dmabufRenderer", "1");
        fixture.write_row("audio.clock", "");
        fixture.write_row("audio.host", "jack");
        fixture.write_row("audio.outputDevice", "");
        fixture.write_row("audio.outputVolume", "loud");
        fixture.write_row("secrets.fileFallback", "perhaps");
        fixture.write_row("firstRunComplete", "1");

        let (store, settings) = fixture.restart();

        assert_eq!(
            published(&store),
            json!({
                "audio.clock": "auto",
                "audio.bufferFrames": 256,
                "audio.host": "auto",
                "audio.outputDevice": null,
                "audio.outputVolume": 1.0,
                "secrets.fileFallback": null,
                "updates.autoCheck": true,
                "ui.snapWindows": true,
                "ui.askBeforeClosingWindow": true,
                "ui.dmabufRenderer": false,
                "library.askBeforeRemovingFromFolder": true,
                "library.checkAllMediaAtStart": false,
                "ui.loudnessTarget": 0
            })
            .as_object()
            .unwrap()
            .clone()
        );
        assert_eq!(
            settings.get(SettingKey::AudioBufferFrames).unwrap(),
            Some(SettingValue::Integer(256))
        );
        assert_eq!(settings.audio_host().unwrap(), AudioHost::Auto);
        assert_eq!(
            fixture.stored("audio.bufferFrames").as_deref(),
            Some("5000")
        );
        assert_eq!(fixture.stored("firstRunComplete").as_deref(), Some("1"));
    }

    #[test]
    fn a_full_writer_queue_refuses_the_change_and_publishes_nothing() {
        let fixture = Fixture::new();
        let release = fixture.stall_writer();
        let subscription = fixture.store.subscribe(QUEUE_CAPACITY);

        let outcome = fixture
            .settings
            .set(SettingKey::AudioBufferFrames, SettingValue::Integer(512));

        assert!(matches!(outcome, Err(SettingsError::Db(_))), "{outcome:?}");
        assert_eq!(
            fixture.settings.get(SettingKey::AudioBufferFrames).unwrap(),
            Some(SettingValue::Integer(256))
        );
        assert_eq!(
            block_on(subscription.messages()).len(),
            1,
            "only the snapshot"
        );
        drop(release);
    }

    #[test]
    fn changes_from_several_threads_leave_the_store_on_the_stored_value() {
        let fixture = Arc::new(Fixture::new());

        let threads: Vec<_> = (0..8)
            .map(|offset| {
                let fixture = Arc::clone(&fixture);
                thread::spawn(move || {
                    for step in 0..10 {
                        let frames = 64 + offset * 10 + step;
                        fixture
                            .settings
                            .set(SettingKey::AudioBufferFrames, SettingValue::Integer(frames))
                            .unwrap();
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }

        let stored: i64 = fixture
            .stored("audio.bufferFrames")
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(
            published(&fixture.store)["audio.bufferFrames"],
            json!(stored)
        );
    }

    #[test]
    fn before_start_a_setting_is_read_from_the_file_without_the_app_running() {
        let fixture = Fixture::new();
        let read = || read_before_start(&fixture.path, SettingKey::UiDmabufRenderer);
        assert_eq!(read(), Some(SettingValue::Bool(false)));

        fixture
            .settings
            .set(SettingKey::UiDmabufRenderer, SettingValue::Bool(true))
            .unwrap();

        assert_eq!(read(), Some(SettingValue::Bool(true)));
    }

    #[test]
    fn before_start_a_setting_that_cannot_be_read_is_its_default() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.db");
        let not_a_database = dir.path().join("not-a-database.db");
        std::fs::write(&not_a_database, "this is not SQLite, ".repeat(100)).unwrap();
        let fixture = Fixture::new();
        fixture.write_row("ui.dmabufRenderer", "maybe");

        for path in [&missing, &not_a_database, &fixture.path] {
            assert_eq!(
                read_before_start(path, SettingKey::UiDmabufRenderer),
                Some(SettingValue::Bool(false)),
                "{path:?}"
            );
        }
        assert_eq!(
            read_before_start(&missing, SettingKey::SecretsFileFallback),
            None
        );
        assert!(!missing.exists());
    }

    #[test]
    fn keys_go_over_the_wire_under_their_names() {
        for key in SettingKey::ALL {
            assert_eq!(serde_json::to_value(key).unwrap(), json!(key.as_str()));
            assert_eq!(
                serde_json::from_value::<SettingKey>(json!(key.as_str())).unwrap(),
                key
            );
        }
        assert!(serde_json::from_value::<SettingKey>(json!("firstRunComplete")).is_err());
    }

    #[test]
    fn values_come_in_as_a_boolean_a_number_or_text() {
        let parse = |json: Value| serde_json::from_value::<SettingValue>(json);

        assert_eq!(parse(json!(true)).unwrap(), SettingValue::Bool(true));
        assert_eq!(parse(json!(256)).unwrap(), SettingValue::Integer(256));
        assert_eq!(parse(json!(2.5)).unwrap(), SettingValue::Real(2.5));
        assert_eq!(
            parse(json!(3_000_000_000_i64)).unwrap(),
            SettingValue::Real(3e9)
        );
        assert_eq!(parse(json!("timer")).unwrap(), text("timer"));
        for refused in [json!(null), json!([1]), json!({"frames": 256})] {
            assert!(parse(refused.clone()).is_err(), "{refused}");
        }
    }
}
