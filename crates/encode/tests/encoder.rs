use std::io;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use streamline_encode::{
    Codec, CodecError, Encoder, EncoderState, EncoderStatus, INPUT_SAMPLE_RATE, MakeCodec,
    PcmFormat, PcmWriter, Rotation, STATUS_INTERVAL, Setbacks,
};

/// Writes one byte per input frame, optionally slowly, with an error or with a panic.
struct FakeCodec {
    bitrate_kbps: u32,
    delay: Duration,
    fail: bool,
    panic: bool,
}

impl FakeCodec {
    fn new(bitrate_kbps: u32) -> Self {
        Self {
            bitrate_kbps,
            delay: Duration::ZERO,
            fail: false,
            panic: false,
        }
    }
}

impl Codec for FakeCodec {
    fn pcm_format(&self) -> PcmFormat {
        PcmFormat {
            sample_rate: INPUT_SAMPLE_RATE,
            channels: 2,
        }
    }

    fn bitrate_kbps(&self) -> u32 {
        self.bitrate_kbps
    }

    fn encode(&mut self, pcm: &[f32], out: &mut Vec<u8>) -> Result<(), CodecError> {
        if self.fail {
            return Err(CodecError::Failed("broken codec".into()));
        }
        assert!(!self.panic, "codec bug");
        thread::sleep(self.delay);
        out.resize(out.len() + pcm.len() / 2, 0);
        Ok(())
    }

    fn finish(&mut self, _out: &mut Vec<u8>) -> Result<(), CodecError> {
        Ok(())
    }
}

/// Gives nothing until it `works`.
struct BrokenCodec {
    setbacks: Setbacks,
    works: bool,
}

impl Codec for BrokenCodec {
    fn pcm_format(&self) -> PcmFormat {
        PcmFormat {
            sample_rate: INPUT_SAMPLE_RATE,
            channels: 2,
        }
    }

    fn bitrate_kbps(&self) -> u32 {
        128
    }

    fn encode(&mut self, _pcm: &[f32], out: &mut Vec<u8>) -> Result<(), CodecError> {
        if self.works {
            out.push(0);
        }
        Ok(())
    }

    fn finish(&mut self, _out: &mut Vec<u8>) -> Result<(), CodecError> {
        Ok(())
    }

    fn setbacks(&self) -> Setbacks {
        self.setbacks.clone()
    }
}

type Statuses = mpsc::Receiver<(Instant, EncoderStatus)>;

fn start(codec: FakeCodec) -> (Encoder, PcmWriter, streamline_encode::ByteReader, Statuses) {
    let (sender, receiver) = mpsc::channel();
    let (encoder, writer, reader) = Encoder::start(Box::new(codec), move |status| {
        sender.send((Instant::now(), status)).unwrap();
    })
    .unwrap();
    (encoder, writer, reader, receiver)
}

fn push_seconds(writer: &mut PcmWriter, seconds: f64) {
    let frames = (seconds * f64::from(INPUT_SAMPLE_RATE)) as usize;
    let block = vec![0.25_f32; 480 * 2];
    for _ in 0..frames / 480 {
        writer.push(&block);
    }
}

fn last_status(statuses: &Statuses) -> EncoderStatus {
    statuses.try_iter().last().unwrap().1
}

#[test]
fn seconds_encoded_counts_input_frames() {
    let (encoder, mut writer, _reader, statuses) = start(FakeCodec::new(128));
    push_seconds(&mut writer, 1.5);
    drop(encoder);

    let status = last_status(&statuses);
    assert_eq!(status.state, EncoderState::Stopped);
    assert_eq!(status.seconds_encoded, 1.5);
    assert_eq!(status.bytes, 72_000);
    assert_eq!(status.bitrate_kbps, 128);
    assert_eq!(status.dropouts.pcm, 0);
    assert_eq!(status.dropouts.net, 0);
}

#[test]
fn a_slow_sink_drops_the_oldest_bytes_and_counts_dropouts_net() {
    // 8 kbps gives a 30 s byte ring of 30,000 bytes, and the fake codec writes 48,000 bytes a second.
    let (encoder, mut writer, mut reader, statuses) = start(FakeCodec::new(8));
    push_seconds(&mut writer, 2.0);
    drop(encoder);

    let status = last_status(&statuses);
    let mut kept = 0;
    while let Some(chunk) = reader.pop() {
        kept += chunk.len() as u64;
    }
    assert!(status.dropouts.net > 0);
    assert!(kept <= 30_000);
    assert_eq!(kept + status.dropouts.net, status.bytes);
    let kept_seconds = kept as f64 / f64::from(INPUT_SAMPLE_RATE);
    assert!((status.buffered_seconds - kept_seconds).abs() < 0.000_1);
}

#[test]
fn starting_over_drops_the_oldest_audio_without_counting_dropouts_net() {
    let (encoder, mut writer, mut reader, statuses) = start(FakeCodec::new(128));
    push_seconds(&mut writer, 1.5);
    drop(encoder);

    let trimmed = reader.start_over(Duration::from_secs(1));

    let status = last_status(&statuses);
    let mut kept = 0;
    while let Some(chunk) = reader.pop() {
        kept += chunk.len();
    }
    // The fake codec writes 48,000 bytes a second, and the ring holds whole chunks of up to 4,096.
    assert!(kept <= 48_000, "{kept}");
    assert!(kept > 48_000 - 4_096, "{kept}");
    assert_eq!(kept + trimmed, status.bytes as usize);
    assert_eq!(status.dropouts.net, 0);
}

#[test]
fn the_status_counts_the_buffering_events_a_stream_reports() {
    let (encoder, _writer, reader, statuses) = start(FakeCodec::new(128));

    reader.record_buffering_event();
    reader.record_buffering_event();
    drop(encoder);

    assert_eq!(last_status(&statuses).buffering_events, 2);
}

#[test]
fn a_slow_codec_drops_the_oldest_pcm_and_counts_dropouts_pcm() {
    let codec = FakeCodec {
        delay: Duration::from_millis(20),
        ..FakeCodec::new(128)
    };
    let (encoder, mut writer, _reader, statuses) = start(codec);
    push_seconds(&mut writer, 5.0);
    drop(encoder);

    let status = last_status(&statuses);
    let encoded_frames = (status.seconds_encoded * f64::from(INPUT_SAMPLE_RATE)).round();
    assert!(status.dropouts.pcm > 0);
    assert_eq!(encoded_frames as u64 + status.dropouts.pcm, 5 * 48_000);
}

#[test]
fn status_is_sent_at_2_hz() {
    let (encoder, _writer, _reader, statuses) = start(FakeCodec::new(128));
    thread::sleep(Duration::from_millis(1_250));
    drop(encoder);

    let running: Vec<Instant> = statuses
        .try_iter()
        .filter(|(_, status)| status.state == EncoderState::Running)
        .map(|(sent_at, _)| sent_at)
        .collect();
    assert!(
        (2..=3).contains(&running.len()),
        "{} updates",
        running.len()
    );
    for pair in running.windows(2) {
        assert!(pair[1] - pair[0] >= STATUS_INTERVAL);
    }
}

#[test]
fn a_codec_error_fails_the_encoder() {
    let codec = FakeCodec {
        fail: true,
        ..FakeCodec::new(128)
    };
    let (encoder, mut writer, _reader, statuses) = start(codec);
    push_seconds(&mut writer, 0.1);

    let (_, status) = statuses
        .iter()
        .find(|(_, status)| status.state == EncoderState::Failed)
        .unwrap();
    assert_eq!(
        status.last_error,
        Some(CodecError::Failed("broken codec".into()))
    );

    // The input never blocks, even with the encoder thread gone.
    push_seconds(&mut writer, 3.0);
    drop(encoder);
}

#[test]
fn a_codec_panic_fails_the_encoder() {
    let codec = FakeCodec {
        panic: true,
        ..FakeCodec::new(128)
    };
    let (encoder, mut writer, _reader, statuses) = start(codec);
    push_seconds(&mut writer, 0.1);

    let (_, status) = statuses
        .iter()
        .find(|(_, status)| status.state == EncoderState::Failed)
        .expect("the status stays Running after a codec panic");
    assert_eq!(
        status.last_error,
        Some(CodecError::Failed("panicked: codec bug".into()))
    );
    drop(encoder);
}

/// The codec of the next file knows nothing of what went wrong in the one before.
#[test]
fn an_encoder_recovers_until_there_is_output_also_in_the_next_file() {
    let mut file = 0;
    let make_codec: MakeCodec = Box::new(move || {
        file += 1;
        Ok(Box::new(BrokenCodec {
            setbacks: Setbacks {
                is_recovering: file == 1,
                ..Setbacks::default()
            },
            works: file == 3,
        }))
    });
    let rotation = Rotation {
        every: Some(Duration::from_secs(1)),
        ..Rotation::default()
    };
    let (sender, statuses) = mpsc::channel();
    let (_encoder, mut writer, _reader) =
        Encoder::start_files(make_codec, rotation, move |status| {
            let _ = sender.send(status);
        })
        .unwrap();

    let mut seconds = 0.0;
    for (more, state) in [
        (0.5, EncoderState::Recovering),
        (1.0, EncoderState::Recovering),
        (1.0, EncoderState::Running),
    ] {
        push_seconds(&mut writer, more);
        seconds += more;
        let status = statuses
            .iter()
            .find(|status| status.seconds_encoded == seconds)
            .unwrap();
        assert_eq!(status.state, state, "at {seconds}");
    }
}

#[test]
fn listeners_reported_by_the_sink_show_in_the_status() {
    let (encoder, _writer, reader, statuses) = start(FakeCodec::new(128));
    reader.set_listeners(7);
    drop(encoder);

    assert_eq!(last_status(&statuses).listeners, Some(7));
}

#[test]
fn a_bitrate_of_zero_is_rejected() {
    let error = Encoder::start(Box::new(FakeCodec::new(0)), |_| {})
        .err()
        .expect("bitrate 0 starts an encoder");
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
}

#[derive(Default)]
struct Seen {
    thread: Option<String>,
    samples: usize,
}

/// Notes the thread it runs on and how many samples it is given.
struct RecordingCodec {
    format: PcmFormat,
    seen: Arc<Mutex<Seen>>,
}

impl Codec for RecordingCodec {
    fn pcm_format(&self) -> PcmFormat {
        self.format
    }

    fn bitrate_kbps(&self) -> u32 {
        128
    }

    fn encode(&mut self, pcm: &[f32], _out: &mut Vec<u8>) -> Result<(), CodecError> {
        let mut seen = self.seen.lock().unwrap();
        seen.thread = thread::current().name().map(str::to_string);
        seen.samples += pcm.len();
        Ok(())
    }

    fn finish(&mut self, _out: &mut Vec<u8>) -> Result<(), CodecError> {
        Ok(())
    }
}

fn samples_the_codec_gets(format: PcmFormat, seconds: f64) -> Seen {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let codec = RecordingCodec {
        format,
        seen: Arc::clone(&seen),
    };
    let (encoder, mut writer, _reader) = Encoder::start(Box::new(codec), |_| {}).unwrap();
    push_seconds(&mut writer, seconds);
    drop(encoder);
    Arc::into_inner(seen).unwrap().into_inner().unwrap()
}

#[test]
fn the_encoder_thread_resamples_and_downmixes_to_the_codec_format() {
    for (sample_rate, channels) in [(44_100, 2), (32_000, 1), (22_050, 2), (22_050, 1)] {
        let format = PcmFormat {
            sample_rate,
            channels,
        };
        let seen = samples_the_codec_gets(format, 1.5);
        assert_eq!(
            seen.samples,
            sample_rate as usize * 3 / 2 * channels,
            "{sample_rate} Hz, {channels} ch"
        );
        assert_eq!(seen.thread.as_deref(), Some("encoder"));
    }
}

#[test]
fn a_codec_format_the_encoder_cannot_make_is_rejected() {
    for (sample_rate, channels) in [(32_000, 3), (32_000, 0), (0, 2)] {
        let codec = RecordingCodec {
            format: PcmFormat {
                sample_rate,
                channels,
            },
            seen: Arc::default(),
        };
        let error = Encoder::start(Box::new(codec), |_| {})
            .err()
            .expect("the encoder starts");
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }
}
