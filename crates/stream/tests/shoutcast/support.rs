use std::f32::consts::TAU;
use std::process;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use secrecy::SecretString;
use streamline_encode::{
    AacCodec, AacProgram, BitrateMode, ByteReader, Codec, CodecError, Encoder, INPUT_CHANNELS,
    INPUT_SAMPLE_RATE, Mp3Codec, PcmFormat, StreamTags,
};
use streamline_stream::{
    ShoutcastConfig, ShoutcastFormat, StreamError, StreamState, StreamStatus,
    stream_to_shoutcast_with_reconnect, stream_to_ultravox_with_reconnect,
};
use tokio::runtime::Handle;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::deck;

/// The tone of [`Playing`].
const TONE_HZ: f32 = 440.0;
const TONE_LEVEL: f32 = 0.25;

pub const PASSWORD: &str = "s3cret-pass-1234";

/// Half a second of audio, in bytes. Tests wait for an amount of audio and not for a time, because a slow
/// computer needs longer for it.
pub const ENOUGH_AUDIO: usize = 8_000;
/// For a test that plays the audio.
pub const ONE_SECOND: usize = 2 * ENOUGH_AUDIO;

/// A source for the port, with nothing filled in that can be left out.
pub fn shoutcast_config(source_port: u16) -> ShoutcastConfig {
    ShoutcastConfig {
        host: "127.0.0.1".to_owned(),
        port: 1,
        source_port,
        password: SecretString::from(PASSWORD),
        stream_id: None,
        format: ShoutcastFormat::Mp3,
        stream_name: None,
        genre: None,
        url: None,
        public_listing: false,
        bitrate_kbps: 128,
    }
}

pub fn title(text: &str) -> StreamTags {
    StreamTags {
        title: Some(text.to_owned()),
        artist: None,
    }
}

/// A word that no run before this one had in its titles. The server keeps the last sound and titles of a
/// stream after its source is gone, and a new listener gets those first.
pub fn word_of_this_run() -> String {
    let since_epoch = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    format!("run{}", since_epoch.as_millis())
}

/// A stream number that no run before this one had, for a test that plays the sound.
pub fn stream_of_this_run(stream_id: u32) -> u32 {
    process::id() % 1_000_000 * 1_000 + stream_id
}

/// For a stream that keeps one title.
pub fn one_title(text: &str) -> watch::Receiver<StreamTags> {
    watch::channel(title(text)).1
}

pub fn mp3_codec() -> Mp3Codec {
    let format = PcmFormat {
        sample_rate: INPUT_SAMPLE_RATE,
        channels: 2,
    };
    Mp3Codec::new(128, BitrateMode::Constant, format).unwrap()
}

/// AAC from the FFmpeg that Streamline ships, or `None` when it isn't built.
pub fn aac_codec() -> Option<AacCodec> {
    let program = AacProgram::bundled();
    streamline_test_ffmpeg::real(program.path())?;
    let format = PcmFormat {
        sample_rate: INPUT_SAMPLE_RATE,
        channels: 2,
    };
    Some(AacCodec::new(128, format, program, Handle::current()).unwrap())
}

/// Stands in for the AAC encoder: writes AAC frames in ADTS, whatever the input is. The frames are
/// silence and 16 bytes each, so there are more of them than the audio needs. That makes the bitrate
/// a normal one, and the server doesn't take long to recognize the format.
#[derive(Default)]
pub struct SilentAac {
    frames: usize,
}

const AAC_FRAMES: usize = 1_024;
/// One frame of AAC-LC silence at 44.1 kHz stereo, behind its ADTS header.
const SILENT_AAC_FRAME: [u8; 16] = [
    0xFF, 0xF1, 0x50, 0x80, 0x02, 0x1F, 0xFC, 0x21, 0x00, 0x49, 0x90, 0x02, 0x19, 0x00, 0x23, 0x80,
];

impl Codec for SilentAac {
    fn pcm_format(&self) -> PcmFormat {
        PcmFormat {
            sample_rate: 44_100,
            channels: 2,
        }
    }

    fn bitrate_kbps(&self) -> u32 {
        128
    }

    fn encode(&mut self, pcm: &[f32], out: &mut Vec<u8>) -> Result<(), CodecError> {
        self.frames += pcm.len() / 2;
        while self.frames >= AAC_FRAMES {
            self.frames -= AAC_FRAMES;
            out.extend_from_slice(&SILENT_AAC_FRAME.repeat(23));
        }
        Ok(())
    }

    fn finish(&mut self, _out: &mut Vec<u8>) -> Result<(), CodecError> {
        Ok(())
    }
}

/// An encoder that gets a tone in real time until it is dropped.
pub struct Playing {
    _encoder: Encoder,
    keeps_playing: Arc<AtomicBool>,
}

impl Playing {
    pub fn start(codec: impl Codec + 'static) -> (Self, ByteReader) {
        let (encoder, mut writer, reader) = Encoder::start(Box::new(codec), |_| {}).unwrap();
        let keeps_playing = Arc::new(AtomicBool::new(true));
        let playing = Arc::clone(&keeps_playing);
        // 440 periods fit in a second, so 44 fit in a tenth of it and the tone has no seams.
        let tone: Vec<f32> = (0..INPUT_SAMPLE_RATE / 10)
            .flat_map(|frame| {
                let phase = TAU * TONE_HZ * frame as f32 / INPUT_SAMPLE_RATE as f32;
                [TONE_LEVEL * phase.sin(); INPUT_CHANNELS]
            })
            .collect();
        thread::spawn(move || {
            while playing.load(Ordering::Acquire) {
                writer.push(&tone);
                thread::sleep(Duration::from_millis(100));
            }
        });
        let playing = Self {
            _encoder: encoder,
            keeps_playing,
        };
        (playing, reader)
    }
}

impl Drop for Playing {
    fn drop(&mut self) {
        self.keeps_playing.store(false, Ordering::Release);
    }
}

/// Checks that the sound that a listener got is the tone of [`Playing`]. It may miss a moment, because the
/// server hangs up on AAC after 6 seconds.
pub fn assert_is_the_tone(audio: &[u8], extension: &str) {
    let mut levels: Vec<f32> = deck::play(audio, extension)
        .as_chunks::<2_400>()
        .0
        .iter()
        .map(|block| deck::tone(block, TONE_HZ).0)
        .collect();
    assert!(levels.len() >= 10, "only {} blocks", levels.len());
    levels.sort_by(f32::total_cmp);
    let level = levels[levels.len() / 2];
    assert!((level / TONE_LEVEL - 1.0).abs() < 0.1, "{levels:?}");
}

/// A running stream with everything it said about itself. Dropping it stops the stream.
pub struct Stream {
    pub task: JoinHandle<StreamError>,
    statuses: Statuses,
    _playing: Playing,
}

type Statuses = Arc<Mutex<Vec<StreamStatus>>>;

fn record_in(statuses: &Statuses) -> impl FnMut(StreamStatus) + Send + 'static {
    let statuses = Arc::clone(statuses);
    move |status| {
        statuses
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(status);
    }
}

impl Stream {
    pub fn start(
        shoutcast_config: ShoutcastConfig,
        codec: impl Codec + 'static,
        titles: watch::Receiver<StreamTags>,
    ) -> Self {
        let (playing, mut reader) = Playing::start(codec);
        let statuses = Statuses::default();
        let on_status = record_in(&statuses);
        let task = tokio::spawn(async move {
            stream_to_shoutcast_with_reconnect(&shoutcast_config, &mut reader, &titles, on_status)
                .await
        });
        Self {
            task,
            statuses,
            _playing: playing,
        }
    }

    /// The same over Ultravox.
    pub fn start_ultravox(
        shoutcast_config: ShoutcastConfig,
        codec: impl Codec + 'static,
        titles: watch::Receiver<StreamTags>,
    ) -> Self {
        let (playing, mut reader) = Playing::start(codec);
        let statuses = Statuses::default();
        let on_status = record_in(&statuses);
        let task = tokio::spawn(async move {
            stream_to_ultravox_with_reconnect(&shoutcast_config, &mut reader, &titles, on_status)
                .await
        });
        Self {
            task,
            statuses,
            _playing: playing,
        }
    }

    pub fn statuses(&self) -> Vec<StreamStatus> {
        self.statuses
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn states(&self) -> Vec<StreamState> {
        self.statuses().iter().map(|status| status.state).collect()
    }

    /// Waits until the stream has said `state` for the `count`th time.
    pub async fn until(&self, state: StreamState, count: usize) {
        eventually(&format!("{state:?} number {count}"), || {
            let states = self.states();
            states.iter().filter(|seen| **seen == state).count() >= count
        })
        .await;
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Waits up to 15 seconds for `condition`.
pub async fn eventually(what: &str, mut condition: impl FnMut() -> bool) {
    let wait = async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(15), wait)
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
}
