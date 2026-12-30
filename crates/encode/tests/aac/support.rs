use std::iter;
use std::path::Path;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use streamline_encode::{
    AacCodec, AacProgram, ByteReader, Encoder, EncoderState, EncoderStatus, INPUT_SAMPLE_RATE,
    PcmFormat, PcmWriter,
};
use tokio::runtime::Runtime;

pub const STEREO_48_KHZ: PcmFormat = PcmFormat {
    sample_rate: INPUT_SAMPLE_RATE,
    channels: 2,
};
/// 10 ms.
pub const BLOCK_FRAMES: usize = 480;
/// More than any test needs, also on a slow computer.
pub const SOON: Duration = Duration::from_secs(40);

/// An encoder that gets audio at the speed of the engine.
pub struct Playing {
    encoder: Encoder,
    writer: PcmWriter,
    reader: ByteReader,
    statuses: mpsc::Receiver<EncoderStatus>,
    pub status: Option<EncoderStatus>,
    /// Everything that came out so far.
    pub bytes: Vec<u8>,
    pub frames_in: usize,
    _runtime: Runtime,
}

/// What an encoder left when it stopped.
pub struct Stopped {
    pub bytes: Vec<u8>,
    pub status: EncoderStatus,
    pub frames_in: usize,
    /// How long the stop took.
    pub took: Duration,
}

impl Playing {
    pub fn start(program: &Path) -> Self {
        Self::start_in(program, 128, STEREO_48_KHZ)
    }

    pub fn start_in(program: &Path, bitrate_kbps: u32, format: PcmFormat) -> Self {
        let runtime = Runtime::new().unwrap();
        let codec = AacCodec::new(
            bitrate_kbps,
            format,
            AacProgram::at(program),
            runtime.handle().clone(),
        )
        .unwrap();
        let (sender, statuses) = mpsc::channel();
        let (encoder, writer, reader) = Encoder::start(Box::new(codec), move |status| {
            let _ = sender.send(status);
        })
        .unwrap();
        Self {
            encoder,
            writer,
            reader,
            statuses,
            status: None,
            bytes: Vec::new(),
            frames_in: 0,
            _runtime: runtime,
        }
    }

    /// Without waiting for anything.
    pub fn push(&mut self, pcm: &[f32]) {
        self.writer.push(pcm);
        self.frames_in += pcm.len() / 2;
    }

    pub fn read(&mut self) {
        // First, so the bytes that it tells about are there.
        if let Some(status) = self.statuses.try_iter().last() {
            self.status = Some(status);
        }
        self.bytes
            .extend(iter::from_fn(|| self.reader.pop()).flatten());
    }

    #[track_caller]
    pub fn wait_until(&mut self, what: &str, is_done: impl Fn(&Self) -> bool) {
        let started_at = Instant::now();
        while !is_done(self) {
            assert!(started_at.elapsed() < SOON, "{what}: {:?}", self.status);
            thread::sleep(Duration::from_millis(5));
            self.read();
        }
    }

    /// Plays a quiet tone until `is_done`, which is asked every 10 ms.
    #[track_caller]
    pub fn play_until(&mut self, what: &str, mut is_done: impl FnMut(&Self) -> bool) {
        let started_at = Instant::now();
        let first_frame = self.frames_in;
        while !is_done(self) {
            assert!(started_at.elapsed() < SOON, "{what}: {:?}", self.status);
            let due = started_at.elapsed().as_millis() as usize * 48;
            while self.frames_in - first_frame < due {
                self.push(&tone(self.frames_in, BLOCK_FRAMES, 0.25));
            }
            thread::sleep(Duration::from_millis(10));
            self.read();
        }
    }

    pub fn play_for(&mut self, time: Duration) {
        let started_at = Instant::now();
        self.play_until("it plays", |_| started_at.elapsed() >= time);
    }

    pub fn state(&self) -> Option<EncoderState> {
        self.status.as_ref().map(|status| status.state)
    }

    pub fn stop(self) -> Stopped {
        let started_at = Instant::now();
        drop(self.encoder);
        let took = started_at.elapsed();
        let mut reader = self.reader;
        let mut bytes = self.bytes;
        bytes.extend(iter::from_fn(|| reader.pop()).flatten());
        Stopped {
            bytes,
            status: self.statuses.try_iter().last().unwrap(),
            frames_in: self.frames_in,
            took,
        }
    }
}

/// A stereo tone of 1 kHz at 48 kHz, from `first_frame` on.
pub fn tone(first_frame: usize, frames: usize, amplitude: f32) -> Vec<f32> {
    (first_frame..first_frame + frames)
        .flat_map(|frame| {
            let turns = (frame % 48) as f32 / 48.0;
            [amplitude * (std::f32::consts::TAU * turns).sin(); 2]
        })
        .collect()
}

#[track_caller]
pub fn eventually(what: &str, mut is_done: impl FnMut() -> bool) {
    let started_at = Instant::now();
    while !is_done() {
        assert!(started_at.elapsed() < SOON, "{what}");
        thread::sleep(Duration::from_millis(20));
    }
}
