//! One run of FFmpeg, with the pumps to it and from it.

use std::future;
use std::mem;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::runtime::Handle;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use crate::convert::PcmFormat;

use super::adts::FrameReader;
use super::{AacError, AacProgram, FRAME};

/// Audio that FFmpeg may keep for as long as it wants. It needs up to 5 frames to look ahead, and
/// doesn't give them while no more audio comes.
const KEEPS: u64 = 8 * FRAME;
/// With more audio than that in it, FFmpeg writes a frame within a few milliseconds, and its first
/// one within 0.2 s. The rest is for a computer that is very busy.
const HANG_LIMIT: Duration = Duration::from_secs(5);
/// Of what FFmpeg says when something goes wrong with it.
const MAX_LAST_WORDS: usize = 1_000;
/// How long FFmpeg may take to end once it has closed its output.
const END_LIMIT: Duration = Duration::from_secs(1);

pub(super) struct Running {
    /// To the pump. What waits in here is in [`Running::in_flight`] too, and that is what bounds it.
    pcm: Option<UnboundedSender<Vec<u8>>>,
    output: Arc<Output>,
    pump: JoinHandle<()>,
    pub started_at: Instant,
    /// When there was more audio in it than it may keep for the last time.
    busy_since: Instant,
}

#[derive(Default)]
struct Output {
    state: Mutex<State>,
    ended: Condvar,
}

#[derive(Default)]
struct State {
    /// The audio that it got, in samples per channel.
    given: u64,
    /// Whole frames that nobody took yet.
    frames: Vec<u8>,
    /// All frames that it wrote.
    frame_count: u64,
    last_frame_at: Option<Instant>,
    /// Once it has ended. An error when nobody asked it to, or when it said that something is wrong.
    end: Option<Result<(), AacError>>,
}

impl State {
    /// The audio that went in and didn't come out yet. FFmpeg puts one frame in front.
    fn in_flight(&self) -> u64 {
        self.given
            .saturating_sub(self.frame_count.saturating_sub(1) * FRAME)
    }
}

impl Output {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Adds frames for `encode` to take. Refuses more than the audio can have made, so what waits
    /// here has a limit too.
    fn add(&self, frame_count: u64, frames: &mut Vec<u8>) -> Result<(), AacError> {
        let mut state = self.lock();
        state.frame_count += frame_count;
        state.last_frame_at = Some(Instant::now());
        if state.frame_count > state.given / FRAME + 2 {
            return Err(AacError::Ended("it wrote more than it got".to_owned()));
        }
        state.frames.append(frames);
        Ok(())
    }
}

impl Running {
    pub fn start(
        program: &AacProgram,
        bitrate_kbps: u32,
        format: PcmFormat,
        runtime: &Handle,
    ) -> Result<Self, AacError> {
        let _entered = runtime.enter();
        let (mut process, leash) = program.start(bitrate_kbps, format)?;
        let (pcm, received) = unbounded_channel();
        let output = Arc::new(Output::default());
        let pump_output = Arc::clone(&output);
        let pump = runtime.spawn(async move {
            let _leash = leash;
            let end = pump(&mut process, received, &pump_output, format).await;
            // It fails when the program has ended by itself.
            let _ = process.kill().await;
            pump_output.lock().end = Some(end);
            pump_output.ended.notify_all();
        });
        let now = Instant::now();
        Ok(Self {
            pcm: Some(pcm),
            output,
            pump,
            started_at: now,
            busy_since: now,
        })
    }

    /// Why it has to be replaced, if it has to.
    pub fn problem(&self) -> Option<AacError> {
        let state = self.output.lock();
        match &state.end {
            Some(Err(error)) => Some(error.clone()),
            Some(Ok(())) => Some(AacError::Ended("nobody asked it to".to_owned())),
            None => {
                let last_sign = state
                    .last_frame_at
                    .map_or(self.busy_since, |at| at.max(self.busy_since));
                (state.in_flight() > KEEPS && last_sign.elapsed() > HANG_LIMIT)
                    .then_some(AacError::Hung)
            }
        }
    }

    pub fn in_flight(&self) -> u64 {
        self.output.lock().in_flight()
    }

    pub fn take_frames(&self) -> Vec<u8> {
        mem::take(&mut self.output.lock().frames)
    }

    /// Never waits for the program.
    pub fn give(&mut self, pcm: &[f32], channels: usize) {
        let mut state = self.output.lock();
        if state.in_flight() <= KEEPS {
            self.busy_since = Instant::now();
        }
        state.given += (pcm.len() / channels) as u64;
        drop(state);
        let bytes = pcm
            .iter()
            .flat_map(|&sample| clean(sample).to_le_bytes())
            .collect();
        if let Some(sender) = &self.pcm {
            // It fails when the program has ended, and `problem` says so next.
            let _ = sender.send(bytes);
        }
    }

    /// Lets the program write its last frames, and waits for its end.
    pub fn finish(&mut self, limit: Duration) -> Result<(), AacError> {
        self.pcm = None;
        let (state, _) = self
            .output
            .ended
            .wait_timeout_while(self.output.lock(), limit, |state| state.end.is_none())
            .unwrap_or_else(PoisonError::into_inner);
        state.end.clone().unwrap_or(Err(AacError::Hung))
    }
}

/// Ends the program too, when it still runs.
impl Drop for Running {
    fn drop(&mut self) {
        self.pump.abort();
    }
}

/// FFmpeg stops at the first sample that isn't a number. The limiter keeps the sound under full
/// scale, but resampling can bring it a bit above.
fn clean(sample: f32) -> f32 {
    if sample.is_finite() {
        sample.clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

/// Pumps until the program ends.
async fn pump(
    process: &mut Child,
    mut pcm: UnboundedReceiver<Vec<u8>>,
    output: &Output,
    format: PcmFormat,
) -> Result<(), AacError> {
    let stdin = process.stdin.take().expect("it is piped");
    let stdout = process.stdout.take().expect("it is piped");
    let stderr = process.stderr.take().expect("it is piped");
    let mut last_words = Vec::new();
    tokio::select! {
        closed = async {
            tokio::try_join!(read_frames(stdout, output, format), listen(stderr, &mut last_words))
        } => closed?,
        () = write_pcm(stdin, &mut pcm) => unreachable!("it waits for the output to close"),
    };
    let status = timeout(END_LIMIT, process.wait())
        .await
        .map_err(|_| AacError::Hung)?
        .map_err(|err| AacError::Ended(err.to_string()))?;
    let last_words = one_line(&last_words);
    let was_asked_to = pcm.is_closed();
    if status.success() && was_asked_to {
        if !last_words.is_empty() {
            tracing::warn!(last_words, "the FFmpeg that encodes AAC complained");
        }
        return Ok(());
    }
    Err(AacError::Ended(format!("{status}: {last_words}")))
}

/// Closes stdin once there is no more audio, which is how the program knows that it has to end.
async fn write_pcm(mut stdin: ChildStdin, pcm: &mut UnboundedReceiver<Vec<u8>>) {
    while let Some(bytes) = pcm.recv().await {
        // It fails when the program ends, and then its output closes too.
        if stdin.write_all(&bytes).await.is_err() {
            break;
        }
    }
    let _ = stdin.shutdown().await;
    drop(stdin);
    future::pending().await
}

async fn read_frames(
    mut stdout: ChildStdout,
    output: &Output,
    format: PcmFormat,
) -> Result<(), AacError> {
    let mut reader = FrameReader::new(format);
    let mut bytes = vec![0; 8 * 1_024];
    let mut frames = Vec::new();
    loop {
        // When reading fails, the end of the program says why.
        let count = stdout.read(&mut bytes).await.unwrap_or(0);
        if count == 0 {
            return Ok(());
        }
        let frame_count = reader
            .read(&bytes[..count], &mut frames)
            .map_err(|_| AacError::Ended("it wrote something that isn't AAC".to_owned()))?;
        output.add(frame_count, &mut frames)?;
    }
}

/// Reads everything, because a full pipe would hold the program up, and keeps the end of it.
async fn listen(
    mut stderr: impl AsyncRead + Unpin,
    last_words: &mut Vec<u8>,
) -> Result<(), AacError> {
    let mut bytes = [0; 1_024];
    loop {
        let count = stderr.read(&mut bytes).await.unwrap_or(0);
        if count == 0 {
            return Ok(());
        }
        last_words.extend_from_slice(&bytes[..count]);
        let too_many = last_words.len().saturating_sub(MAX_LAST_WORDS);
        last_words.drain(..too_many);
    }
}

fn one_line(text: &[u8]) -> String {
    let words = String::from_utf8_lossy(text).replace(char::is_control, " ");
    words.trim().to_owned()
}
