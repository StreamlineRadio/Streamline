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

/// How long to wait before each new start in a row. After the last one the codec gives up.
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
/// quit gives all the encoders 3 seconds.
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
/// one: at once, then after 1, 2, 4 and 8 seconds. After that, or when the program isn't there or
/// may not start, the codec fails. [`Codec::setbacks`] has the audio that was lost.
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
    restarts: Restarts,
    next_start: Instant,
    setbacks: Setbacks,
}

/// How often the program had to start again without running well in between.
#[derive(Default)]
struct Restarts {
    in_a_row: usize,
}

impl Restarts {
    /// How long to wait before the next start of a program that ran for `ran_for`, or `None` when it
    /// has had all its chances.
    fn delay_after(&mut self, ran_for: Duration) -> Option<Duration> {
        if ran_for >= HEALTHY_AFTER {
            self.in_a_row = 0;
        }
        let delay = RESTART_DELAYS.get(self.in_a_row).copied();
        self.in_a_row += 1;
        delay
    }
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
            restarts: Restarts::default(),
            next_start: Instant::now(),
            setbacks: Setbacks::default(),
        })
    }

    /// Lets go of a program that crashed or hangs.
    fn check(&mut self) -> Result<(), CodecError> {
        match self.running.as_ref().and_then(Running::problem) {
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

    /// Plans the next start, or gives up.
    fn recover_from(&mut self, error: AacError) -> Result<(), CodecError> {
        let ran_for = self.running.take().map_or(Duration::ZERO, |running| {
            self.let_go(&running);
            running.started_at.elapsed()
        });
        let delay = match error {
            // Another try gives the same.
            AacError::Missing(_) | AacError::Blocked(_) => None,
            AacError::Ended(_) | AacError::Hung => self.restarts.delay_after(ran_for),
        };
        let Some(delay) = delay else {
            return Err(error.into());
        };
        tracing::warn!(%error, ?delay, "the AAC encoder goes on with a new FFmpeg");
        self.next_start = Instant::now() + delay;
        self.setbacks.last_error = Some(error.into());
        Ok(())
    }

    /// Keeps what the program wrote, and counts what it didn't.
    fn let_go(&mut self, running: &Running) {
        self.frames.append(&mut running.take_frames());
        self.setbacks.lost_frames += running.in_flight();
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
            self.frames.append(&mut running.take_frames());
        } else {
            self.setbacks.lost_frames += (pcm.len() / self.format.channels) as u64;
        }
        out.append(&mut self.frames);
        Ok(())
    }

    /// Never fails: everything but the last moment is there already.
    fn finish(&mut self, out: &mut Vec<u8>) -> Result<(), CodecError> {
        if let Some(mut running) = self.running.take() {
            if let Err(error) = running.finish(FINISH_LIMIT) {
                tracing::warn!(%error, "the end of the AAC is missing");
                self.setbacks.last_error = Some(error.into());
            }
            self.let_go(&running);
        }
        out.append(&mut self.frames);
        Ok(())
    }

    fn setbacks(&self) -> Setbacks {
        self.setbacks.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    #[test]
    fn the_program_gets_five_more_chances() {
        let mut restarts = Restarts::default();
        let delays: Vec<_> = (0..7).map(|_| restarts.delay_after(SECOND)).collect();
        let seconds = |seconds| Some(seconds * SECOND);
        let expected = [
            seconds(0),
            seconds(1),
            seconds(2),
            seconds(4),
            seconds(8),
            None,
            None,
        ];
        assert_eq!(delays, expected);
    }

    #[test]
    fn a_program_that_ran_for_a_minute_gets_all_its_chances_again() {
        let mut restarts = Restarts::default();
        for _ in 0..4 {
            restarts.delay_after(59 * SECOND);
        }
        assert_eq!(restarts.delay_after(60 * SECOND), Some(Duration::ZERO));
        assert_eq!(restarts.delay_after(SECOND), Some(SECOND));
    }
}
