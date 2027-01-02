//! `audio.bufferFrames`, the buffer of the devices that play. For another one they open again, and then
//! the sound on this computer stops for a moment. While the app is on air, the user is asked first. The
//! streams go on: the timer paces the engine meanwhile.

use std::sync::Arc;

use streamline_broadcast::audio::AudioEngine;
use streamline_core::dialogs::{Dialog, Dialogs};
use streamline_core::onair::OnAir;
use streamline_core::quit::SHOWN_WITHIN;
use streamline_core::settings::{
    SettingKey, SettingValue, Settings, SettingsError, buffer_frames_of,
};
use tokio::sync::Mutex;

use crate::settings::blocking;

const CHANGE: &str = "change";
const CANCEL: &str = "cancel";

pub struct AudioBuffer {
    settings: Arc<Settings>,
    audio_engine: Option<Arc<AudioEngine>>,
    on_air: Arc<OnAir>,
    dialogs: Arc<Dialogs>,
    /// Held for a whole change, so there is one question at a time, and the outputs get the buffers in
    /// the order that they were stored.
    changing: Mutex<()>,
}

impl AudioBuffer {
    pub fn new(
        settings: Arc<Settings>,
        audio_engine: Option<Arc<AudioEngine>>,
        on_air: Arc<OnAir>,
        dialogs: Arc<Dialogs>,
    ) -> Self {
        Self {
            settings,
            audio_engine,
            on_air,
            dialogs,
            changing: Mutex::new(()),
        }
    }

    /// Stores the buffer and has the outputs run with it. Everything stays as it was when the user says
    /// no, or when nothing showed the question.
    pub async fn pick(&self, value: SettingValue) -> Result<(), SettingsError> {
        let buffer_frames = buffer_frames_of(&value)?;
        let _changing = self.changing.lock().await;
        if !self.may_change(buffer_frames).await {
            return Ok(());
        }
        let settings = Arc::clone(&self.settings);
        let audio_engine = self.audio_engine.clone();
        blocking(move || {
            settings.set(SettingKey::AudioBufferFrames, value)?;
            if let Some(audio_engine) = audio_engine {
                audio_engine.outputs().set_buffer_frames(buffer_frames);
            }
            Ok(())
        })
        .await
    }

    async fn may_change(&self, buffer_frames: u32) -> bool {
        let audio_engine = self.audio_engine.as_ref();
        let would_reopen =
            audio_engine.is_some_and(|engine| engine.outputs().would_reopen(buffer_frames));
        if !would_reopen || !self.on_air.is_on_air() {
            return true;
        }
        let question = Dialog::new("audio_buffer_title", "audio_buffer_message", CANCEL)
            .button(CHANGE, "audio_buffer_confirm")
            .button(CANCEL, "audio_buffer_cancel")
            .warning();
        self.dialogs.ask(question, SHOWN_WITHIN).await.as_deref() == Some(CHANGE)
    }
}

#[cfg(all(test, debug_assertions))]
mod tests {
    use std::time::{Duration, Instant};

    use serde_json::Value;
    use streamline_audio::clock::{ClockDevice, clock_devices};
    use streamline_broadcast::audio::RunningEngine;
    use streamline_broadcast::outputs::{OutputLayout, OutputSettings, OutputWindow};
    use streamline_broadcast::test_devices::TestDevices;
    use streamline_broadcast::test_host::snapshot_entry;
    use streamline_core::dialogs;
    use streamline_core::settings::AudioHost;
    use streamline_core::store::Store;
    use streamline_core::toasts::Toasts;
    use streamline_db::Writer;
    use tempfile::TempDir;
    use tokio::time::sleep;

    use super::*;
    use crate::ui_messages::{self, MESSAGE_FILES};

    const LIMIT: Duration = Duration::from_secs(5);

    struct Rig {
        _folder: TempDir,
        store: Arc<Store>,
        settings: Arc<Settings>,
        devices: TestDevices,
        engine: RunningEngine,
        on_air: Arc<OnAir>,
        dialogs: Arc<Dialogs>,
        audio_buffer: AudioBuffer,
    }

    impl Rig {
        fn new() -> Self {
            let folder = tempfile::tempdir().unwrap();
            let path = folder.path().join("streamline.db");
            let store = Arc::new(Store::new(1));
            let writer = Arc::new(Writer::spawn(streamline_db::open(&path).unwrap()));
            let reader = streamline_db::open(&path).unwrap();
            let settings = Arc::new(Settings::open(Arc::clone(&store), writer, reader).unwrap());
            let devices = TestDevices::new(&["speakers"]);
            let engine = devices.engine(&store, &Arc::new(Toasts::new(Arc::clone(&store))));
            let on_air = Arc::new(OnAir::new(Arc::clone(&store)));
            let dialogs = Arc::new(Dialogs::new(Arc::clone(&store)));
            let audio_buffer = AudioBuffer::new(
                Arc::clone(&settings),
                Some(Arc::clone(&engine)),
                Arc::clone(&on_air),
                Arc::clone(&dialogs),
            );
            Self {
                _folder: folder,
                store,
                settings,
                devices,
                engine,
                on_air,
                dialogs,
                audio_buffer,
            }
        }

        /// On the default device.
        async fn play(&self) {
            let windows = vec![OutputWindow {
                id: "a".to_owned(),
                settings: OutputSettings {
                    device_id: None,
                    volume: 1.0,
                },
            }];
            let id = "main".to_owned();
            self.engine
                .outputs()
                .follow(Some(OutputLayout { id, windows }), true);
            self.wait_for("the device", || {
                self.engine.outputs().windows_and_devices().1.len() == 1
            })
            .await;
        }

        async fn wait_for(&self, what: &str, reached: impl Fn() -> bool) {
            let deadline = Instant::now() + LIMIT;
            while !reached() {
                assert!(Instant::now() < deadline, "timed out waiting for {what}");
                sleep(Duration::from_millis(2)).await;
            }
        }

        async fn pick(&self, frames: i32) -> Result<(), SettingsError> {
            let pick = self.audio_buffer.pick(SettingValue::Integer(frames));
            let picked = tokio::time::timeout(LIMIT, pick).await;
            picked.expect("no question is open")
        }

        fn question(&self) -> Option<Value> {
            let dialogs = tokio::task::block_in_place(|| {
                snapshot_entry(&self.store, dialogs::INSTANCE, dialogs::INTERFACE)
            });
            dialogs["open"].as_array()?.first().cloned()
        }

        async fn pick_and_answer(&self, frames: i32, choice: &str) -> Value {
            let before = self.stored();
            let answer = async {
                self.wait_for("the question", || self.question().is_some())
                    .await;
                let question = self.question().unwrap();
                assert_eq!(self.stored(), before, "it waits for the answer");
                let dialog_id = question["id"].as_u64().unwrap() as u32;
                assert!(self.dialogs.shown(dialog_id));
                assert!(self.dialogs.answer(dialog_id, choice.to_owned()));
                question
            };
            let (picked, question) = tokio::join!(self.pick(frames), answer);
            assert_eq!(picked, Ok(()));
            question
        }

        fn stored(&self) -> u32 {
            self.settings.audio_buffer_frames().unwrap()
        }

        /// Waits until the device takes this many frames at once.
        async fn runs_at(&self, frames: u32) {
            let device_id = self.devices.id("speakers");
            self.wait_for("the new buffer", || {
                let is_at = |open: &ClockDevice| {
                    open.id == device_id && open.clock.buffer_frames() == Some(frames)
                };
                clock_devices().iter().any(is_at)
            })
            .await;
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn on_air_the_buffer_changes_once_the_user_says_so() {
        let rig = Rig::new();
        rig.play().await;
        rig.on_air.set("encoder", true);

        let question = rig.pick_and_answer(512, CANCEL).await;
        assert_eq!(question["cancelChoice"], CANCEL);
        assert_eq!(question["isWarning"], true);
        assert_eq!(rig.stored(), 256);
        assert!(
            rig.engine.outputs().would_reopen(512),
            "it plays on as it did"
        );

        rig.pick_and_answer(512, CHANGE).await;
        assert_eq!(rig.stored(), 512);
        rig.runs_at(512).await;
        assert_eq!(rig.question(), None);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn on_air_it_asks_again_to_undo_a_change_that_is_under_way() {
        let rig = Rig::new();
        rig.play().await;
        rig.on_air.set("encoder", true);
        rig.devices.hang(AudioHost::PipeWire, true);
        rig.pick_and_answer(512, CHANGE).await;
        rig.wait_for("the audio host to be asked", || {
            rig.engine.outputs().would_reopen(256)
        })
        .await;

        rig.pick(512).await.unwrap();
        rig.pick_and_answer(256, CANCEL).await;
        assert_eq!(rig.stored(), 512);
        rig.pick_and_answer(256, CHANGE).await;
        assert_eq!(rig.stored(), 256);
        rig.devices.hang(AudioHost::PipeWire, false);
        rig.runs_at(256).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn nothing_asks_when_no_stream_is_live_or_no_device_opens_again() {
        let rig = Rig::new();
        rig.on_air.set("encoder", true);
        rig.pick(1024).await.unwrap();
        assert_eq!(rig.stored(), 1024, "nothing plays here");

        rig.devices.takes_at_least("speakers", 480);
        rig.play().await;
        rig.on_air.set("encoder", false);
        rig.pick(256).await.unwrap();
        assert_eq!(rig.stored(), 256, "off air");
        rig.runs_at(480).await;
        rig.on_air.set("encoder", true);
        rig.pick(64).await.unwrap();
        assert_eq!(rig.stored(), 64, "both are 480 frames on this device");
    }

    #[test]
    fn the_question_exists_in_every_language() {
        let keys = ["title", "message", "confirm", "cancel"];
        for (locale, _) in MESSAGE_FILES {
            for key in keys.map(|key| format!("audio_buffer_{key}")) {
                assert!(!ui_messages::text(locale, &key).is_empty());
            }
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_buffer_that_does_not_exist_is_refused_without_a_question() {
        let rig = Rig::new();
        rig.play().await;
        rig.on_air.set("encoder", true);

        for frames in [0, 63, 300, 2048, -64] {
            let refused = rig.pick(frames).await;
            assert!(matches!(refused, Err(SettingsError::Invalid(_))));
        }
        assert_eq!(rig.stored(), 256);
    }
}
