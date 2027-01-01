//! AAC-LC in ADTS, through the FFmpeg that comes with Streamline (ADR 0008). It is a program of its
//! own, so a crash of it can't take the app along.
//!
//! The samples go to its stdin and the frames come back from its stdout, both on the tokio runtime.
//! The encoder thread never waits for either of them. When the program is too far behind, the codec
//! takes no more audio, and the PCM ring of the encoder drops the oldest and counts it.

use std::ops::RangeInclusive;
use std::time::{Duration, Instant};

use tokio::runtime::Handle;

use crate::convert::PcmFormat;
use crate::encoder::{Codec, CodecError, Setbacks};

mod adts;
mod program;
mod running;

pub use program::{AacError, AacProgram};
use running::Running;

/// The content type of the streams from [`AacCodec`]. Shoutcast wants another one, which
/// `streamline-stream` knows.
pub const AAC_CONTENT_TYPE: &str = "audio/aac";

/// The audio in a frame of AAC-LC, in samples per channel.
const FRAME: u64 = 1_024;

/// How long to wait before each new start in a row. The last one is for all that come after it too.
const RESTART_DELAYS: [Duration; 5] = [
    Duration::ZERO,
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
];
/// When the program ran this long, its next crash is the first one in a row.
const HEALTHY_AFTER: Duration = Duration::from_secs(60);
/// The most audio that is on its way through the program. It is 0.1 s when all is well.
const MAX_IN_FLIGHT: Duration = Duration::from_millis(500);
/// How long the program may take for its last frames at a stop. They take a few milliseconds. A
/// quit gives all the encoders 4 seconds, and 2 of those are for the files.
const FINISH_LIMIT: Duration = Duration::from_secs(1);

/// The bitrates that come out as asked, for music within 6%. The encoder of FFmpeg takes others too, but then
/// gives its lowest or its highest without a word. `None` for a sample rate or a channel count that
/// we don't offer.
pub(crate) fn aac_kbps(sample_rate: u32, channels: u16) -> Option<RangeInclusive<u32>> {
    if !matches!(channels, 1 | 2) {
        return None;
    }
    let per_channel = match sample_rate {
        22_050 => 16..=112,
        32_000 => 20..=160,
        44_100 | 48_000 => 24..=224,
        _ => return None,
    };
    let channels = u32::from(channels);
    Some(per_channel.start() * channels..=per_channel.end() * channels)
}

/// It starts the program with the first audio. When the program crashes or hangs, it starts a new
/// one: at once, then after 1, 2, 4 and 8 seconds, and every 8 seconds after that. The codec only
/// fails when the program isn't there or may not start. [`Codec::setbacks`] has the audio that was
/// lost, and says when nothing comes out.
///
/// Every chunk of output is whole frames, also around a crash. ADTS has no start or end, so a stream
/// or a file goes on with the frames of the next program, and what is lost is a gap in the sound.
pub struct AacCodec {
    program: AacProgram,
    runtime: Handle,
    format: PcmFormat,
    bitrate_kbps: u32,
    running: Option<Running>,
    /// What the program that ended had written.
    frames: Vec<u8>,
    /// Without running well in between.
    crashes_in_a_row: usize,
    next_start: Instant,
    setbacks: Setbacks,
}

/// How long to wait before the next start after this many tries in a row.
fn restart_delay(tries: usize) -> Duration {
    RESTART_DELAYS[tries.min(RESTART_DELAYS.len() - 1)]
}

impl AacCodec {
    /// An encoder for PCM in `format`, which has to have a sample rate and a bitrate that
    /// [`validate_config`](crate::validate_config) takes. Whether the program is there shows once
    /// there is audio. The pumps run on `runtime`.
    pub fn new(
        bitrate_kbps: u32,
        format: PcmFormat,
        program: AacProgram,
        runtime: Handle,
    ) -> Result<Self, CodecError> {
        let is_supported = aac_kbps(format.sample_rate, format.channels as u16)
            .is_some_and(|range| range.contains(&bitrate_kbps));
        if !is_supported {
            return Err(CodecError::Failed(format!(
                "AAC doesn't take {bitrate_kbps} kbps at {} Hz with {} channels",
                format.sample_rate, format.channels
            )));
        }
        Ok(Self {
            program,
            runtime,
            format,
            bitrate_kbps,
            running: None,
            frames: Vec::new(),
            crashes_in_a_row: 0,
            next_start: Instant::now(),
            setbacks: Setbacks::default(),
        })
    }

    /// Lets go of a program that crashed or hangs.
    fn check(&mut self) -> Result<(), CodecError> {
        let Some(running) = &self.running else {
            return Ok(());
        };
        if self.crashes_in_a_row > 0 && running.started_at.elapsed() >= HEALTHY_AFTER {
            tracing::info!(
                crashes = self.crashes_in_a_row,
                "the FFmpeg that encodes AAC has run well for a minute again"
            );
            self.crashes_in_a_row = 0;
        }
        match running.problem() {
            Some(error) => self.recover_from(error),
            None => Ok(()),
        }
    }

    fn start(&mut self) -> Result<(), CodecError> {
        match Running::start(&self.program, self.bitrate_kbps, self.format, &self.runtime) {
            Ok(running) => self.running = Some(running),
            Err(error) => self.recover_from(error)?,
        }
        Ok(())
    }

    /// Plans the next start, or fails when another try would give the same.
    fn recover_from(&mut self, error: AacError) -> Result<(), CodecError> {
        self.let_go();
        if matches!(error, AacError::Missing(_) | AacError::Blocked(_)) {
            return Err(error.into());
        }
        // Only once, because the tries can go on for hours.
        if self.crashes_in_a_row == 0 {
            tracing::warn!(%error, "the AAC encoder goes on with a new FFmpeg, and keeps trying");
        }
        self.next_start = Instant::now() + restart_delay(self.crashes_in_a_row);
        self.crashes_in_a_row += 1;
        self.setbacks.last_error = Some(error.into());
        self.setbacks.is_recovering = true;
        Ok(())
    }

    fn take_frames(&mut self) {
        let Some(running) = &self.running else {
            return;
        };
        let mut frames = running.take_frames();
        if !frames.is_empty() {
            self.setbacks.is_recovering = false;
        }
        self.frames.append(&mut frames);
    }

    /// Keeps what the program wrote, and counts what it didn't.
    fn let_go(&mut self) {
        self.take_frames();
        if let Some(running) = self.running.take() {
            self.setbacks.lost_frames += running.in_flight();
        }
    }
}

impl Codec for AacCodec {
    fn pcm_format(&self) -> PcmFormat {
        self.format
    }

    fn takes_audio(&mut self) -> Result<bool, CodecError> {
        self.check()?;
        let most = u64::from(self.format.sample_rate) * MAX_IN_FLIGHT.as_millis() as u64 / 1_000;
        Ok(match &self.running {
            Some(running) => running.in_flight() < most,
            // `encode` starts it.
            None => Instant::now() >= self.next_start,
        })
    }

    fn bitrate_kbps(&self) -> u32 {
        self.bitrate_kbps
    }

    /// Gives the frames that are ready. Those of `pcm` come with a later call.
    fn encode(&mut self, pcm: &[f32], out: &mut Vec<u8>) -> Result<(), CodecError> {
        self.check()?;
        if self.running.is_none() && Instant::now() >= self.next_start {
            self.start()?;
        }
        if let Some(running) = &mut self.running {
            running.give(pcm, self.format.channels);
            self.take_frames();
        } else {
            self.setbacks.lost_frames += (pcm.len() / self.format.channels) as u64;
        }
        out.append(&mut self.frames);
        Ok(())
    }

    /// Never fails: everything but the last moment is there already.
    fn finish(&mut self, out: &mut Vec<u8>) -> Result<(), CodecError> {
        if let Some(running) = &mut self.running
            && let Err(error) = running.finish(FINISH_LIMIT)
        {
            tracing::warn!(%error, "the end of the AAC is missing");
            self.setbacks.last_error = Some(error.into());
        }
        self.let_go();
        out.append(&mut self.frames);
        Ok(())
    }

    fn setbacks(&self) -> Setbacks {
        self.setbacks.clone()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::{io, thread};

    use streamline_test_ffmpeg::Fake;
    use tokio::runtime::Runtime;

    use super::*;

    #[derive(Clone, Default)]
    struct CapturedLogs(Arc<Mutex<Vec<u8>>>);

    impl CapturedLogs {
        fn lines(&self) -> Vec<String> {
            let text = String::from_utf8(self.0.lock().unwrap().clone()).unwrap();
            text.lines().map(str::to_owned).collect()
        }
    }

    impl io::Write for CapturedLogs {
        fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buffer);
            Ok(buffer.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn after_the_quick_tries_there_is_one_every_8_seconds() {
        let delays: Vec<u64> = (0..8).map(|tries| restart_delay(tries).as_secs()).collect();
        assert_eq!(delays, [0, 1, 2, 4, 8, 8, 8, 8]);
    }

    #[test]
    fn the_log_has_one_line_for_a_row_of_crashes_and_one_when_it_runs_well() {
        let fake = Fake::new(&["crash-after 0", "crash-after 1", "crash-after 0", "encode"]);
        let runtime = Runtime::new().unwrap();
        let format = PcmFormat {
            sample_rate: 48_000,
            channels: 2,
        };
        let program = AacProgram::at(fake.path());
        let mut codec = AacCodec::new(128, format, program, runtime.handle().clone()).unwrap();
        let logs = CapturedLogs::default();
        let writer = logs.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(move || writer.clone())
            .finish();
        let _guard = tracing::subscriber::set_default(subscriber);

        let deadline = Instant::now() + Duration::from_secs(40);
        while fake.starts().len() < 4 || codec.setbacks().is_recovering {
            assert!(Instant::now() < deadline, "{:?}", codec.setbacks());
            if codec.takes_audio().unwrap() {
                codec.encode(&[0.0; 2 * 480], &mut Vec::new()).unwrap();
            }
            thread::sleep(Duration::from_millis(10));
        }
        let lines = logs.lines();
        assert_eq!(lines.len(), 1, "{lines:#?}");
        assert!(lines[0].contains("something broke"), "{lines:#?}");

        // As if a minute goes by.
        codec.running.as_mut().unwrap().started_at -= HEALTHY_AFTER;
        for _ in 0..3 {
            codec.takes_audio().unwrap();
        }
        let lines = logs.lines();
        assert_eq!(lines.len(), 2, "{lines:#?}");
        assert!(lines[1].contains("INFO"), "{lines:#?}");
        // The next crash is the first one in a row.
        assert_eq!(codec.crashes_in_a_row, 0);
    }
}
