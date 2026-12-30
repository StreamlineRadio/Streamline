//! Keeps the devices that aren't the clock in step with the engine.
//!
//! Each of them has a ring of its own between its callback and the render thread. What is in a ring
//! when it is at its emptiest is its reserve, and a follower keeps that at a block, by a resampler
//! with a ratio that `DriftControl` steers. All of it runs on the render thread. The callbacks only
//! copy.
//!
//! Where a sound has to stop or start again, it fades: at the start, after a gap, and when so much
//! has piled up that it would take the resampler too long.

use std::mem;
use std::sync::Arc;

use crate::adaptive_resampler::AdaptiveResampler;
use crate::clock::{ClockState, EnginePace};
use crate::device::DeviceWriter;
use crate::drift::DriftControl;
use crate::input::InputReader;
use crate::player::{RAMP_DOWN_FRAMES, ramp_down_gain};
use crate::{BLOCK_FRAMES, Block, CHANNELS, SAMPLE_RATE, SILENCE};

const BLOCK: f64 = BLOCK_FRAMES as f64;
const FADE_FRAMES: i32 = RAMP_DOWN_FRAMES as i32;
/// A device that ran dry gets a block more in reserve, up to this.
const MOST_RESERVE: f64 = 8.0 * BLOCK;
/// What is further over the target than this is thrown away. The resampler would need more than 20
/// seconds for it.
const MOST_SURPLUS: f64 = 8.0 * BLOCK;
/// What can wait in a ring next to what the device takes or brings at once: the most reserve, the
/// most surplus, the block that the engine is at and what the resampler needs for its filter.
pub(crate) const MOST_WAITING_FRAMES: usize =
    (MOST_RESERVE + MOST_SURPLUS) as usize + 2 * BLOCK_FRAMES;

/// How far the ring of a device is from where it should be.
struct Reserve {
    pace: Arc<EnginePace>,
    drift: DriftControl,
    target: f64,
    /// Whether the last block went on from the one before it.
    is_in_step: bool,
    /// Of the device that it is in step with.
    generation: u64,
    /// How far the sound is in its fade-in. Below zero, the filter still gives what was before it.
    faded_frames: i32,
}

impl Reserve {
    fn new(pace: &Arc<EnginePace>) -> Self {
        Self {
            pace: Arc::clone(pace),
            drift: DriftControl::default(),
            target: BLOCK,
            is_in_step: false,
            generation: 0,
            faded_frames: FADE_FRAMES,
        }
    }

    /// Another device, or one that came back after a stall, starts over.
    fn meet(&mut self, clock: &ClockState) {
        let generation = clock.generation();
        if generation != self.generation {
            self.generation = generation;
            self.is_in_step = false;
        }
    }

    /// The device ran dry, and this much was missing until it went on. It gets more in reserve when
    /// one or two blocks would have been enough, and not when the engine or the device stood still.
    fn ran_dry(&mut self, missing_frames: f64) {
        self.is_in_step = false;
        if missing_frames <= 2.0 * BLOCK {
            self.target = (self.target + BLOCK).min(MOST_RESERVE);
        }
    }

    fn start(&mut self, filter_delay: usize) {
        self.is_in_step = true;
        self.drift.realigned();
        self.fade_in(filter_delay);
    }

    fn fade_in(&mut self, filter_delay: usize) {
        self.faded_frames = -(filter_delay as i32);
    }

    /// The gain of the next frame, while the sound fades in.
    fn next_gain(&mut self) -> Option<f32> {
        (self.faded_frames < FADE_FRAMES).then(|| {
            self.faded_frames += 1;
            self.faded_frames.max(0) as f32 / FADE_FRAMES as f32
        })
    }
}

/// Feeds the ring of an output device. It leaves the blocks as they are for as long as the device is
/// the clock. After that it resamples for good, also when the device becomes the clock again.
pub(crate) struct OutputFollower {
    reserve: Reserve,
    resampler: AdaptiveResampler,
    /// What came out of the resampler, interleaved.
    samples: Box<[f32]>,
    /// The last block that went to the device as it is, if any did.
    passed: Block,
    has_passed: bool,
    resamples: bool,
    missed_frames: u64,
}

impl OutputFollower {
    pub(crate) fn new(pace: &Arc<EnginePace>) -> Self {
        let resampler = AdaptiveResampler::for_output();
        Self {
            reserve: Reserve::new(pace),
            samples: vec![0.0; CHANNELS * resampler.output_frames_max()].into(),
            resampler,
            passed: SILENCE,
            has_passed: false,
            resamples: false,
            missed_frames: 0,
        }
    }

    pub(crate) fn resamples(&self) -> bool {
        self.resamples
    }

    /// For a block that goes to the clock device as it is.
    pub(crate) fn pass(
        &mut self,
        block: &Block,
        ring: &mut DeviceWriter,
        clock: &ClockState,
    ) -> bool {
        self.passed = *block;
        self.has_passed = true;
        self.reserve.meet(clock);
        self.reserve.is_in_step = true;
        self.missed_frames = clock.missed_frames();
        ring.push(block)
    }

    /// Puts a block in the ring of a device with a clock of its own. True when sound was thrown away,
    /// because the device has too much of it.
    pub(crate) fn push(
        &mut self,
        block: &Block,
        ring: &mut DeviceWriter,
        clock: &ClockState,
    ) -> bool {
        self.reserve.meet(clock);
        let mut skipped_frames = 0;
        if !self.resamples {
            self.resamples = true;
            if self.has_passed {
                skipped_frames = self.take_over();
            }
        }

        let missed_frames = clock.missed_frames();
        let missing_frames = missed_frames - self.missed_frames;
        self.missed_frames = missed_frames;
        if self.reserve.is_in_step && missing_frames > 0 {
            self.reserve.ran_dry(missing_frames as f64);
        }

        let reserve = clock
            .last_callback(|| ring.queued_frames())
            .map(|(last, queued)| queued as f64 - self.reserve.pace.frames_since(&last));
        let mut surplus = reserve.map(|reserve| reserve - self.reserve.target);
        if !self.reserve.is_in_step {
            let Some(off) = surplus.filter(|surplus| *surplus < BLOCK) else {
                return false;
            };
            ring.push_silence((-off).max(0.0) as usize);
            skipped_frames = off.max(0.0) as usize;
            surplus = Some(0.0);
            self.resampler.reset();
            self.reserve.start(self.resampler.delay_frames());
        }
        let is_too_full = surplus.is_some_and(|surplus| surplus > MOST_SURPLUS);

        self.resampler
            .correct(self.reserve.drift.correction(surplus));
        let written = self.resampler.resample_block(block, &mut self.samples);
        let samples = &mut self.samples[CHANNELS * skipped_frames.min(written)..CHANNELS * written];
        for frame in samples.as_chunks_mut::<CHANNELS>().0 {
            let Some(gain) = self.reserve.next_gain() else {
                break;
            };
            frame[0] *= gain;
            frame[1] *= gain;
        }
        if is_too_full {
            for (index, frame) in samples.as_chunks_mut::<CHANNELS>().0.iter_mut().enumerate() {
                frame[0] *= ramp_down_gain(index);
                frame[1] *= ramp_down_gain(index);
            }
        }
        let has_no_room = ring.push_samples(samples);
        if is_too_full || has_no_room {
            self.reserve.is_in_step = false;
        }
        is_too_full || has_no_room
    }

    /// The device is not the clock any more: the resampler goes on where the last block ended.
    /// Returns how many frames of what comes out next were played already.
    fn take_over(&mut self) -> usize {
        self.resampler.reset();
        self.reserve.drift.realigned();
        let written = self
            .resampler
            .resample_block(&self.passed, &mut self.samples);
        BLOCK_FRAMES + self.resampler.delay_frames() - written
    }

    /// The frames that the resampler holds back.
    pub(crate) fn held_frames(&self) -> usize {
        if self.resamples {
            self.resampler.delay_frames()
        } else {
            0
        }
    }
}

/// The channels of an input device that become left and right, counted from 0. One that the device
/// doesn't have is silent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputChannels {
    pub left: u16,
    pub right: u16,
}

impl InputChannels {
    /// The same channel on both sides, as for a microphone.
    pub const fn mono(channel: u16) -> Self {
        Self {
            left: channel,
            right: channel,
        }
    }
}

/// What went wrong in a block of an input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InputTrouble {
    RanDry,
    TooFull,
}

/// An input that has nothing to give until its device calls back again.
struct DrySpell {
    /// `ClockState::frames_consumed` when it began.
    device_frames: u64,
    missing_frames: f64,
}

/// Takes a block at a time from what an input device recorded.
pub(crate) struct InputFollower {
    reserve: Reserve,
    dry_spell: Option<DrySpell>,
    clock: Arc<ClockState>,
    reader: InputReader,
    /// Those of the last block.
    channels: InputChannels,
    resampler: AdaptiveResampler,
    /// Device frames with every channel, as they come from the ring.
    recorded: Box<[f32]>,
    /// The two that were picked.
    picked: Box<[f32]>,
}

impl InputFollower {
    pub(crate) fn new(
        pace: &Arc<EnginePace>,
        clock: &Arc<ClockState>,
        reader: InputReader,
    ) -> Self {
        let resampler = AdaptiveResampler::for_input(reader.sample_rate());
        let most_frames = resampler.input_frames_max();
        Self {
            reserve: Reserve::new(pace),
            dry_spell: None,
            clock: Arc::clone(clock),
            recorded: vec![0.0; reader.channels() * most_frames].into(),
            picked: vec![0.0; CHANNELS * most_frames].into(),
            reader,
            channels: InputChannels::mono(0),
            resampler,
        }
    }

    #[cfg(test)]
    pub(crate) fn reserve_target(&self) -> f64 {
        self.reserve.target
    }

    /// Whether the last block ended in silence, so another device can take over without a click.
    pub(crate) fn is_silent(&self) -> bool {
        !self.reserve.is_in_step
    }

    /// Fills `block` with what the device recorded next, or with silence while there is none. Other
    /// channels than those of the last block come in after those have faded out.
    pub(crate) fn fill(
        &mut self,
        channels: InputChannels,
        block: &mut Block,
    ) -> Option<InputTrouble> {
        *block = SILENCE;
        self.reserve.meet(&self.clock);
        let is_alive = self.clock.device_alive();
        let device_frames = self.clock.frames_consumed();
        if let Some(dry_spell) = &mut self.dry_spell {
            if is_alive && device_frames == dry_spell.device_frames {
                dry_spell.missing_frames += BLOCK;
                return None;
            }
            // Only now it is known how long the device kept its sound to itself.
            if is_alive {
                self.reserve.ran_dry(dry_spell.missing_frames);
            }
            self.dry_spell = None;
        }
        let mut surplus = is_alive.then(|| self.surplus()).flatten();
        if !self.reserve.is_in_step {
            self.resampler.reset();
            // The first block takes more, to fill the filter.
            let filled = self.engine_frames(self.resampler.input_frames_next()) - BLOCK;
            let off = surplus.map(|surplus| surplus - filled)?;
            if off < 0.0 {
                return None;
            }
            let device_rate = f64::from(self.reader.sample_rate());
            self.reader
                .skip((off * device_rate / f64::from(SAMPLE_RATE)) as usize);
            surplus = Some(0.0);
            self.reserve.start(self.resampler.delay_frames());
            self.channels = channels;
        }
        let is_too_full = surplus.is_some_and(|surplus| surplus > MOST_SURPLUS);
        let last_channels = mem::replace(&mut self.channels, channels);

        self.resampler
            .correct(self.reserve.drift.correction(surplus));
        let wanted = self.resampler.input_frames_next();
        let read = self.read(wanted, last_channels);
        self.resampler
            .fill_block(&self.picked[..CHANNELS * wanted], block);
        for index in 0..BLOCK_FRAMES {
            let Some(gain) = self.reserve.next_gain() else {
                break;
            };
            block[0][index] *= gain;
            block[1][index] *= gain;
        }

        if read < wanted {
            // The filter still has some of the sound, so there is always a little to fade.
            let left = self.resampler.delay_frames() + self.engine_frames(read) as usize;
            let left = left.min(RAMP_DOWN_FRAMES);
            fade_out(block, |index| {
                (left - 1).saturating_sub(index) as f32 / left as f32
            });
            self.reserve.is_in_step = false;
            self.dry_spell = Some(DrySpell {
                device_frames,
                missing_frames: self.engine_frames(wanted - read),
            });
            // A device that is gone is no underrun.
            return is_alive.then_some(InputTrouble::RanDry);
        }
        if is_too_full {
            fade_out(block, ramp_down_gain);
            self.reserve.is_in_step = false;
            return Some(InputTrouble::TooFull);
        }
        if channels != last_channels {
            fade_out(block, ramp_down_gain);
            // Until then the filter has some of both.
            self.reserve.fade_in(2 * self.resampler.delay_frames());
        }
        None
    }

    /// Reads up to `frames` frames and picks the channels. The rest is silence.
    fn read(&mut self, frames: usize, channels: InputChannels) -> usize {
        let device_channels = self.reader.channels();
        let read = self
            .reader
            .read(&mut self.recorded[..device_channels * frames]);
        let recorded = self.recorded.chunks_exact(device_channels).take(read);
        let [left, right] = [channels.left, channels.right].map(usize::from);
        for (picked, frame) in self
            .picked
            .as_chunks_mut::<CHANNELS>()
            .0
            .iter_mut()
            .zip(recorded)
        {
            picked[0] = frame.get(left).copied().unwrap_or_default();
            picked[1] = frame.get(right).copied().unwrap_or_default();
        }
        self.picked[CHANNELS * read..CHANNELS * frames].fill(0.0);
        read
    }

    /// The device brings its frames in bursts and the engine takes them in bursts. Both have to fit
    /// in what waits.
    fn surplus(&self) -> Option<f64> {
        let (last, queued) = self.clock.last_callback(|| self.reader.queued_frames())?;
        let pace = &self.reserve.pace;
        let bursts = (last.burst_frames + pace.burst_frames()) as f64;
        Some(self.engine_frames(queued) + pace.frames_since(&last) - bursts - self.reserve.target)
    }

    fn engine_frames(&self, device_frames: usize) -> f64 {
        device_frames as f64 * f64::from(SAMPLE_RATE) / f64::from(self.reader.sample_rate())
    }
}

fn fade_out(block: &mut Block, gain: impl Fn(usize) -> f32) {
    for channel in block {
        for (index, sample) in channel.iter_mut().enumerate() {
            *sample *= gain(index);
        }
    }
}
