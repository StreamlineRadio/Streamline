use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use secrecy::SecretString;
use streamline_encode::{
    BitrateMode, ByteReader, Codec, CodecError, Encoder, EncoderState, EncoderStatus,
    INPUT_CHANNELS, INPUT_SAMPLE_RATE, Mp3Codec, PcmFormat, PcmWriter, StreamTags,
};
use streamline_stream::{IcecastConfig, StreamError, StreamStatus, stream_with_reconnect_trusting};
use tokio::sync::watch;
use tokio::task::JoinHandle;

pub const PASSWORD: &str = "s3cret-pass-1234";
/// The bitrate of the [`FrameNumbers`] codec: 4 bytes for each of the 48,000 frames a second.
pub const FRAME_NUMBERS_KBPS: u32 = 1_536;
pub const FRAME_NUMBERS_BYTES_PER_SECOND: usize = 192_000;
/// The bitrate of [`mp3_codec`].
pub const MP3_KBPS: u32 = 128;

pub fn icecast_config(port: u16, mount: &str, password: &str, bitrate_kbps: u32) -> IcecastConfig {
    IcecastConfig {
        host: "127.0.0.1".to_owned(),
        port,
        mount: mount.to_owned(),
        username: "source".to_owned(),
        password: SecretString::from(password),
        content_type: "audio/mpeg".to_owned(),
        stream_name: None,
        description: None,
        genre: None,
        url: None,
        public_listing: false,
        tls: false,
        bitrate_kbps,
        sample_rate: INPUT_SAMPLE_RATE,
        channels: 2,
        #[cfg(debug_assertions)]
        connect_address: None,
    }
}

/// MP3 at 128 kbps, as the app makes it.
pub fn mp3_codec() -> Mp3Codec {
    let format = PcmFormat {
        sample_rate: INPUT_SAMPLE_RATE,
        channels: 2,
    };
    Mp3Codec::new(MP3_KBPS, BitrateMode::Constant, format).unwrap()
}

/// Writes the number of each input frame as 4 big-endian bytes, so a test can tell which audio
/// reached the server.
pub struct FrameNumbers {
    next_frame: u32,
    /// The bitrate the codec tells the encoder. It sizes the byte ring, and a smaller one than the
    /// real 1,536 kbps makes the ring overflow sooner.
    reported_kbps: u32,
}

impl Default for FrameNumbers {
    fn default() -> Self {
        Self::reporting(FRAME_NUMBERS_KBPS)
    }
}

impl FrameNumbers {
    pub fn reporting(reported_kbps: u32) -> Self {
        Self {
            next_frame: 0,
            reported_kbps,
        }
    }
}

impl Codec for FrameNumbers {
    fn pcm_format(&self) -> PcmFormat {
        PcmFormat {
            sample_rate: INPUT_SAMPLE_RATE,
            channels: 2,
        }
    }

    fn bitrate_kbps(&self) -> u32 {
        self.reported_kbps
    }

    fn encode(&mut self, pcm: &[f32], out: &mut Vec<u8>) -> Result<(), CodecError> {
        for _ in 0..pcm.len() / INPUT_CHANNELS {
            out.extend_from_slice(&self.next_frame.to_be_bytes());
            self.next_frame += 1;
        }
        Ok(())
    }

    fn finish(&mut self, _out: &mut Vec<u8>) -> Result<(), CodecError> {
        Ok(())
    }
}

/// The frame numbers in bytes that [`FrameNumbers`] wrote.
pub fn frame_numbers(bytes: &[u8]) -> Vec<u32> {
    assert_eq!(bytes.len() % 4, 0, "the bytes end in the middle of a frame");
    let (numbers, _) = bytes.as_chunks::<4>();
    numbers.iter().copied().map(u32::from_be_bytes).collect()
}

/// A codec that counts the frames it has encoded.
struct Counting {
    inner: Box<dyn Codec>,
    frames: Arc<AtomicU64>,
}

impl Codec for Counting {
    fn pcm_format(&self) -> PcmFormat {
        self.inner.pcm_format()
    }

    fn bitrate_kbps(&self) -> u32 {
        self.inner.bitrate_kbps()
    }

    fn encode(&mut self, pcm: &[f32], out: &mut Vec<u8>) -> Result<(), CodecError> {
        self.inner.encode(pcm, out)?;
        self.frames
            .fetch_add((pcm.len() / INPUT_CHANNELS) as u64, Ordering::Release);
        Ok(())
    }

    fn finish(&mut self, out: &mut Vec<u8>) -> Result<(), CodecError> {
        self.inner.finish(out)
    }
}

/// An encoder with a hand-fed input. Dropping it stops the encoder.
pub struct Source {
    _encoder: Encoder,
    writer: PcmWriter,
    frames_fed: u64,
    /// Input frames the encoder thread has encoded so far.
    pub frames_encoded: Arc<AtomicU64>,
    /// The last status the encoder sent.
    pub status: Arc<Mutex<Option<EncoderStatus>>>,
}

impl Source {
    pub fn start(codec: impl Codec + 'static) -> (Source, ByteReader) {
        let frames_encoded = Arc::new(AtomicU64::new(0));
        let status = Arc::new(Mutex::new(None));
        let latest = Arc::clone(&status);
        let counting = Counting {
            inner: Box::new(codec),
            frames: Arc::clone(&frames_encoded),
        };
        let (encoder, writer, reader) = Encoder::start(Box::new(counting), move |encoder_status| {
            *latest.lock().unwrap_or_else(PoisonError::into_inner) = Some(encoder_status);
        })
        .unwrap();
        let source = Source {
            _encoder: encoder,
            writer,
            frames_fed: 0,
            frames_encoded,
            status,
        };
        (source, reader)
    }

    /// Feeds `seconds` of audio every 0.1 s, on a thread of its own, until the feeder is stopped.
    pub fn feed_continuously(mut self, seconds: f64) -> Feeder {
        let feeding = Arc::new(AtomicBool::new(true));
        let keep_feeding = Arc::clone(&feeding);
        let thread = thread::spawn(move || {
            while keep_feeding.load(Ordering::Acquire) {
                self.feed(seconds);
                thread::sleep(Duration::from_millis(100));
            }
            self
        });
        Feeder { feeding, thread }
    }

    /// Feeds audio and waits until the encoder thread has encoded all of it. Blocks the thread.
    pub fn feed(&mut self, seconds: f64) {
        let block = [0.25_f32; INPUT_CHANNELS * 4_800];
        let mut frames = (seconds * f64::from(INPUT_SAMPLE_RATE)) as usize;
        while frames > 0 {
            let count = frames.min(4_800);
            self.writer.push(&block[..count * INPUT_CHANNELS]);
            self.frames_fed += count as u64;
            frames -= count;
            let waiting_since = Instant::now();
            while self.frames_encoded.load(Ordering::Acquire) < self.frames_fed {
                assert!(
                    waiting_since.elapsed() < Duration::from_secs(5),
                    "the encoder did not take the audio"
                );
                thread::sleep(Duration::from_millis(1));
            }
        }
    }
}

pub struct Feeder {
    feeding: Arc<AtomicBool>,
    thread: thread::JoinHandle<Source>,
}

impl Feeder {
    /// Stops feeding. The encoder goes on running, until the returned source is dropped.
    pub fn stop(self) -> Source {
        self.feeding.store(false, Ordering::Release);
        self.thread.join().unwrap()
    }
}

/// Checks that the encoder takes more audio from the feeder and is still running, as it must when
/// the stream has ended. Stops the feeder.
pub async fn assert_the_encoder_runs_on(
    feeder: Feeder,
    frames_encoded: &AtomicU64,
    status: &Mutex<Option<EncoderStatus>>,
) {
    let encoded_before = frames_encoded.load(Ordering::Acquire);
    eventually(
        "the encoder to take more audio",
        Duration::from_secs(15),
        || frames_encoded.load(Ordering::Acquire) > encoded_before + INPUT_SAMPLE_RATE as u64,
    )
    .await;
    let _source = feeder.stop();
    let last = status
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    assert_eq!(last.unwrap().state, EncoderState::Running);
}

pub type Recorded = Arc<Mutex<Vec<(tokio::time::Instant, StreamStatus)>>>;

/// Runs the reconnecting stream, and records every status with the time it came.
pub fn spawn_stream(
    icecast_config: IcecastConfig,
    reader: ByteReader,
) -> (JoinHandle<StreamError>, Recorded) {
    spawn_stream_trusting(icecast_config, reader, Vec::new())
}

/// [`spawn_stream`] that also trusts the DER-encoded root certificates.
pub fn spawn_stream_trusting(
    icecast_config: IcecastConfig,
    reader: ByteReader,
    extra_roots: Vec<Vec<u8>>,
) -> (JoinHandle<StreamError>, Recorded) {
    let no_titles = watch::channel(StreamTags::default()).1;
    spawn_stream_with_titles(icecast_config, reader, no_titles, extra_roots)
}

pub fn spawn_stream_with_titles(
    icecast_config: IcecastConfig,
    mut reader: ByteReader,
    titles: watch::Receiver<StreamTags>,
    extra_roots: Vec<Vec<u8>>,
) -> (JoinHandle<StreamError>, Recorded) {
    let recorded = Recorded::default();
    let record = Arc::clone(&recorded);
    let handle = tokio::spawn(async move {
        let on_status = move |status| {
            record
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((tokio::time::Instant::now(), status));
        };
        stream_with_reconnect_trusting(
            &icecast_config,
            &mut reader,
            &titles,
            on_status,
            &extra_roots,
        )
        .await
    });
    (handle, recorded)
}

pub fn statuses(recorded: &Recorded) -> Vec<(tokio::time::Instant, StreamStatus)> {
    recorded
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

/// How often the stream reached `state`, counted by the statuses.
pub fn times_in(recorded: &Recorded, state: streamline_stream::StreamState) -> usize {
    statuses(recorded)
        .iter()
        .filter(|(_, status)| status.state == state)
        .count()
}

/// Waits until `condition` holds, for up to `limit`.
pub async fn eventually(what: &str, limit: Duration, mut condition: impl FnMut() -> bool) {
    let wait = async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(limit, wait)
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
}

// The next two are for tests on paused time, and they are what makes real sockets safe in them. A
// paused clock jumps ahead by itself whenever every task is waiting, and that includes waiting for
// a socket, so the client's own timeouts would fire while the server is still answering. A test
// must not `sleep`, `timeout` or `.await` I/O itself: it waits with these, and moves the clock
// with `tokio::time::advance`.

/// Waits until `condition` holds, without moving the clock. The task stays runnable, so the
/// runtime never jumps the clock. It gives up after 10 s of real time.
pub async fn until(what: &str, mut condition: impl FnMut() -> bool) {
    let started = Instant::now();
    while !condition() {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "timed out waiting for {what}"
        );
        tokio::task::yield_now().await;
    }
}

/// Gives the sockets and tasks real time to finish what they were doing, for a check that
/// something did not happen.
pub async fn settle() {
    thread::sleep(Duration::from_millis(100));
    for _ in 0..200 {
        tokio::task::yield_now().await;
    }
}
