//! Devices that run at another speed than the engine, in simulated time: hours go by in seconds, and
//! nothing depends on the scheduler of the machine.

use std::f64::consts::TAU;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use assert_no_alloc::assert_no_alloc;
use streamline_core::settings::AudioHost;

use crate::adaptive_resampler::tests::only_count;
use crate::backend::Backend;
use crate::clock::{
    ClockChoice, ClockSource, ClockState, EngineClock, EnginePace, Step, now_nanos,
};
use crate::collector::uncollected;
use crate::device::ManualOutput;
use crate::engine::{Clock, Engine};
use crate::follow::{InputChannels, InputFollower, InputTrouble};
use crate::graph::{GraphBuilder, Node};
use crate::input::{ManualInput, find_input};
use crate::levels::level_ring;
use crate::parameter::ParameterHandle;
use crate::realtime::violations;
use crate::sink::{SinkControl, SinkFeed, SinkWriter, sink_link};
use crate::tap::tap_ring;
use crate::test_nodes::{Gain, Sine, Tone, constant_graph};
use crate::utility::{self, Bus, GainHandle};
use crate::xruns::XrunCounters;
use crate::{BLOCK_FRAMES, CHANNELS, SAMPLE_RATE, SILENCE};

const RATE: f64 = SAMPLE_RATE as f64;
const FREQUENCY: f64 = 997.0;
const LEVEL: f64 = 0.5;
/// How often the render thread looks whether its clock device called back.
const POLL_NANOS: u64 = 500_000;
/// A fade over 5 ms bends the sine by less than this, and a click by much more.
const CLICK: f64 = 0.005;
/// What a test hears of a device at most.
const MOST_HEARD: usize = 48_000;

/// When a device calls back.
struct Timing {
    /// How much faster than the timer the device runs.
    ppm: f64,
    sample_rate: f64,
    frames: usize,
    /// Every callback is late by a random part of this.
    jitter_nanos: f64,
    start_nanos: f64,
    callbacks: u64,
    random: u32,
    next_nanos: u64,
}

impl Timing {
    fn new(ppm: f64, frames: usize) -> Self {
        Self {
            ppm,
            sample_rate: RATE,
            frames,
            jitter_nanos: 0.0,
            start_nanos: 0.0,
            callbacks: 0,
            random: 1,
            next_nanos: 0,
        }
    }

    fn with_jitter(mut self, milliseconds: f64) -> Self {
        self.jitter_nanos = milliseconds * 1e6;
        self
    }

    fn start(&mut self, now: u64) {
        self.start_nanos = now as f64;
        self.next_nanos = now;
        self.callbacks = 0;
        self.plan();
    }

    fn plan(&mut self) {
        self.random = self
            .random
            .wrapping_mul(1_664_525)
            .wrapping_add(1_013_904_223);
        let late = self.jitter_nanos * f64::from(self.random) / f64::from(u32::MAX);
        let frames = ((self.callbacks + 1) * self.frames as u64) as f64;
        let nanos = frames * 1e9 / (self.sample_rate * (1.0 + self.ppm * 1e-6));
        // Never before the last one.
        self.next_nanos = self
            .next_nanos
            .max((self.start_nanos + nanos + late) as u64);
        self.callbacks += 1;
    }
}

/// Listens to a sine of `FREQUENCY` that may be a little too high or too low.
#[derive(Default)]
struct Ear {
    before: [f64; 2],
    /// How far a sample was from where the two before it were going.
    worst_bend: f64,
    silent_frames: usize,
    /// The last sound, up to `MOST_HEARD`.
    heard: Vec<f32>,
}

impl Ear {
    fn hear(&mut self, sample: f32) {
        let next = f64::from(sample);
        let [first, second] = self.before;
        let expected = 2.0 * (TAU * FREQUENCY / RATE).cos() * second - first;
        self.worst_bend = self.worst_bend.max((next - expected).abs());
        self.before = [second, next];
        self.silent_frames += usize::from(sample == 0.0 && second == 0.0);
        if self.heard.len() == MOST_HEARD {
            self.heard.drain(..MOST_HEARD / 2);
        }
        self.heard.push(sample);
    }

    /// Starts over, without the sound that was heard until now.
    fn forget(&mut self) {
        self.worst_bend = 0.0;
        self.silent_frames = 0;
        self.heard.clear();
    }

    #[track_caller]
    fn assert_whole(&self) {
        assert_eq!(self.silent_frames, 0, "a gap");
        self.assert_no_click();
    }

    #[track_caller]
    fn assert_no_click(&self) {
        assert!(self.worst_bend < CLICK, "a click of {}", self.worst_bend);
    }
}

/// An output device with a sink of its own.
struct Speaker {
    timing: Timing,
    clock: Arc<ClockState>,
    callback: ManualOutput,
    xruns: XrunCounters,
    control: SinkControl,
    feed: SinkFeed,
    ear: Ear,
    is_plugged_in: bool,
}

/// An input device in a room with a sine.
struct Microphone {
    timing: Timing,
    /// The room is silent until then.
    sine_starts_nanos: u64,
    /// The gain of push-to-talk.
    talk: GainHandle,
    talk_node: utility::Gain,
    picked: InputChannels,
    clock: Arc<ClockState>,
    callback: ManualInput,
    channels: usize,
    recorded_frames: u64,
    follower: InputFollower,
    ear: Ear,
    troubles: Vec<InputTrouble>,
    is_plugged_in: bool,
}

/// An engine that plays a sine, and its devices.
struct Studio {
    nanos: Arc<AtomicU64>,
    clock: EngineClock,
    choice: ClockChoice,
    pace: Arc<EnginePace>,
    timer: Arc<ClockState>,
    wake_nanos: u64,
    /// A second of the sine, which is a whole number of its periods.
    sine: Vec<f32>,
    frame: usize,
    late_blocks: u32,
    speakers: Vec<Speaker>,
    microphones: Vec<Microphone>,
    /// The speakers play the first microphone in place of the sine.
    plays_the_microphone: bool,
}

impl Studio {
    /// On the timer.
    fn new() -> Self {
        let nanos = Arc::new(AtomicU64::new(0));
        let timer = ClockState::on_time(&nanos);
        let clock = EngineClock::new(Arc::clone(&timer));
        Self {
            choice: clock.choice(),
            pace: clock.pace(),
            clock,
            nanos,
            timer,
            wake_nanos: 0,
            sine: (0..SAMPLE_RATE)
                .map(|frame| (LEVEL * (TAU * FREQUENCY * f64::from(frame) / RATE).sin()) as f32)
                .collect(),
            frame: 0,
            late_blocks: 0,
            speakers: Vec::new(),
            microphones: Vec::new(),
            plays_the_microphone: false,
        }
    }

    fn now(&self) -> u64 {
        self.nanos.load(Ordering::Relaxed)
    }

    fn add_speaker(&mut self, timing: Timing) -> usize {
        let clock = ClockState::on_time(&self.nanos);
        let xruns = XrunCounters::default();
        let (callback, _) = ManualOutput::new(&clock, &xruns, timing.frames);
        let (control, feed) = sink_link(0, uncollected());
        self.speakers.push(Speaker {
            timing,
            clock,
            callback,
            xruns,
            control,
            feed,
            ear: Ear::default(),
            is_plugged_in: false,
        });
        let index = self.speakers.len() - 1;
        self.open_speaker(index);
        index
    }

    /// Opens the device, also after it was gone.
    fn open_speaker(&mut self, index: usize) {
        let now = self.now();
        let speaker = &mut self.speakers[index];
        let (callback, writer) =
            ManualOutput::new(&speaker.clock, &speaker.xruns, speaker.timing.frames);
        speaker.callback = callback;
        let writer = SinkWriter::new(writer, &speaker.clock, &self.pace);
        speaker.control.send(Some(writer));
        speaker.clock.attach();
        speaker.timing.start(now);
        speaker.is_plugged_in = true;
    }

    fn unplug(&mut self, index: usize) {
        self.speakers[index].is_plugged_in = false;
        self.speakers[index].clock.lose();
    }

    fn add_microphone(&mut self, channels: usize, sample_rate: u32, mut timing: Timing) -> usize {
        let clock = ClockState::on_time(&self.nanos);
        let (callback, reader) = ManualInput::new(&clock, channels, sample_rate, timing.frames);
        clock.attach();
        timing.sample_rate = f64::from(sample_rate);
        timing.start(self.now());
        let talk = GainHandle::default();
        self.microphones.push(Microphone {
            timing,
            sine_starts_nanos: 0,
            talk_node: talk.node(),
            talk,
            picked: InputChannels::mono(0),
            follower: InputFollower::new(&self.pace, &clock, reader),
            clock,
            callback,
            channels,
            recorded_frames: 0,
            ear: Ear::default(),
            troubles: Vec::new(),
            is_plugged_in: true,
        });
        self.microphones.len() - 1
    }

    fn choose_speaker(&mut self, index: usize) {
        self.choice.choose(&self.speakers[index].clock);
    }

    fn choose_timer(&mut self) {
        self.choice.choose(&self.timer);
    }

    /// The speaker that paces the engine now, or none on the timer.
    fn clock_speaker(&self) -> Option<usize> {
        self.speakers
            .iter()
            .position(|speaker| speaker.clock.source() == ClockSource::Device)
    }

    fn underruns(&self) -> u64 {
        let speakers = self.speakers.iter();
        speakers
            .map(|speaker| speaker.xruns.device_underruns())
            .sum()
    }

    /// What was heard until now doesn't count.
    fn forget(&mut self) {
        for speaker in &mut self.speakers {
            speaker.ear.forget();
        }
        for microphone in &mut self.microphones {
            microphone.ear.forget();
            microphone.troubles.clear();
        }
    }

    fn run(&mut self, seconds: f64) {
        self.run_and_look(seconds, |_| ());
    }

    /// Lets time go by, with a look at the studio after every block.
    fn run_and_look(&mut self, seconds: f64, mut look: impl FnMut(&Self)) {
        let end = self.now() + (seconds * 1e9) as u64;
        loop {
            let speakers = self.speakers.iter().filter(|speaker| speaker.is_plugged_in);
            let microphones = self.microphones.iter().filter(|input| input.is_plugged_in);
            let next = speakers
                .map(|speaker| speaker.timing.next_nanos)
                .chain(microphones.map(|input| input.timing.next_nanos))
                .fold(self.wake_nanos, u64::min);
            if next > end {
                self.nanos.store(end, Ordering::Relaxed);
                assert_eq!(violations(), 0, "real-time code allocated or freed");
                return;
            }
            self.nanos.store(next, Ordering::Relaxed);
            self.call_back(next);
            if self.wake_nanos == next {
                self.render(next, &mut look);
            }
        }
    }

    fn call_back(&mut self, now: u64) {
        for speaker in &mut self.speakers {
            if speaker.is_plugged_in && speaker.timing.next_nanos == now {
                let mut output = vec![0.0; CHANNELS * speaker.timing.frames];
                assert_no_alloc(|| speaker.callback.run(&mut output));
                for sample in output.iter().step_by(CHANNELS) {
                    speaker.ear.hear(*sample);
                }
                speaker.timing.plan();
            }
        }
        for input in &mut self.microphones {
            if input.is_plugged_in && input.timing.next_nanos == now {
                input.record();
            }
        }
    }

    fn render(&mut self, now: u64, look: &mut impl FnMut(&Self)) {
        loop {
            match assert_no_alloc(|| self.clock.step(now)) {
                Step::Due(blocks) => {
                    self.late_blocks += blocks - 1;
                    for _ in 1..blocks {
                        for speaker in &mut self.speakers {
                            speaker.feed.play(&SILENCE);
                        }
                        self.pace.pass_late_block();
                    }
                    self.render_block();
                    look(self);
                }
                Step::At(due_nanos) => {
                    self.wake_nanos = due_nanos;
                    return;
                }
                Step::OnDevice => {
                    self.wake_nanos = now + POLL_NANOS;
                    return;
                }
            }
        }
    }

    fn render_block(&mut self) {
        let mut block = SILENCE;
        for index in 0..BLOCK_FRAMES {
            block[0][index] = self.sine[(self.frame + index) % self.sine.len()];
        }
        block[1] = block[0];
        self.frame += BLOCK_FRAMES;
        for input in &mut self.microphones {
            let mut recorded = SILENCE;
            let mut heard = SILENCE;
            let trouble = assert_no_alloc(|| {
                let trouble = input.follower.fill(input.picked, &mut recorded);
                input.talk_node.process(&[recorded], &mut heard);
                trouble
            });
            input.troubles.extend(trouble);
            for sample in heard[0] {
                input.ear.hear(sample);
            }
            if self.plays_the_microphone {
                block = heard;
            }
        }
        for speaker in &mut self.speakers {
            assert_no_alloc(|| speaker.feed.play(&block));
        }
    }

    /// What the ring of a speaker has left at its emptiest moment, as if everybody took sound evenly.
    fn reserve(&self, index: usize) -> Option<f64> {
        let speaker = &self.speakers[index];
        let (last, queued) = speaker
            .clock
            .last_callback(|| speaker.callback.queued_frames())?;
        // The block that is due now is in there already.
        Some(queued as f64 - BLOCK_FRAMES as f64 - self.pace.frames_since(&last))
    }
}

impl Speaker {
    /// How often the sink threw sound away.
    fn thrown_away(&self) -> u64 {
        self.control.counters().dropped_blocks()
    }
}

impl Microphone {
    fn record(&mut self) {
        let frames = self.timing.frames;
        let device_rate = self.timing.sample_rate * (1.0 + self.timing.ppm * 1e-6);
        let sine_starts = (self.sine_starts_nanos as f64 - self.timing.start_nanos) / 1e9;
        let input: Vec<f32> = (0..frames)
            .flat_map(|index| {
                let time = (self.recorded_frames + index as u64) as f64 / device_rate;
                let sample = (LEVEL * (TAU * FREQUENCY * time).sin()) as f32;
                let sample = if time < sine_starts { 0.0 } else { sample };
                // Only the first channel has the sine.
                (0..self.channels).map(move |channel| if channel == 0 { sample } else { 9.0 })
            })
            .collect();
        self.recorded_frames += frames as u64;
        self.callback.run(&input);
        self.timing.plan();
    }
}

fn average(values: &[f64]) -> f64 {
    values.iter().sum::<f64>() / values.len() as f64
}

/// How far the side tones are below the sine, in dB, for a device that is this much too fast. The
/// pitch follows the jitter of the callbacks by some millionths, much slower than the 100 ms this
/// looks at, so it finds the pitch of each of them first.
fn side_tones_db(heard: &[f32], ppm: f64) -> f64 {
    let (windows, _) = heard.as_chunks::<4_800>();
    windows
        .iter()
        .map(|window| {
            let mut best = (f64::MAX, ppm);
            for step in [4.0, 0.4, 0.04, 0.004] {
                let middle = best.1;
                for offset in -10..=10 {
                    let ppm = middle + step * f64::from(offset);
                    let rest_db = Tone::find(window, FREQUENCY / (1.0 + ppm * 1e-6)).rest_db;
                    if rest_db < best.0 {
                        best = (rest_db, ppm);
                    }
                }
            }
            best.0
        })
        .fold(f64::MIN, f64::max)
}

#[test]
fn speakers_that_are_100_ppm_off_stay_in_step_for_30_minutes() {
    /// 0.1 % of the ring, which holds 8,192 frames.
    const ALLOWED: f64 = 8.192;
    const BLOCKS_PER_SECOND: usize = SAMPLE_RATE as usize / BLOCK_FRAMES;
    only_count();
    let mut studio = Studio::new();
    for (ppm, frames) in [(100.0, 1_024), (-100.0, 256)] {
        studio.add_speaker(Timing::new(ppm, frames).with_jitter(1.0));
    }
    studio.run(60.0);
    let mut seconds = [const { Vec::new() }; 2];

    studio.run_and_look(30.0 * 60.0, |studio| {
        for (index, second) in seconds.iter_mut().enumerate() {
            second.extend(studio.reserve(index));
        }
    });

    for (index, looks) in seconds.iter().enumerate() {
        let averages = looks
            .as_chunks::<BLOCKS_PER_SECOND>()
            .0
            .iter()
            .map(|second| average(second));
        let [least, most] = [
            averages.clone().fold(f64::MAX, f64::min),
            averages.fold(f64::MIN, f64::max),
        ];
        println!("speaker {index}: {least:.1} to {most:.1} frames in reserve");
        assert!(
            least > BLOCK_FRAMES as f64 - ALLOWED && most < BLOCK_FRAMES as f64 + ALLOWED,
            "{least} to {most}"
        );
        assert_eq!(studio.speakers[index].xruns.device_underruns(), 0);
        assert_eq!(studio.speakers[index].thrown_away(), 0);
    }
}

#[test]
fn two_speakers_stay_in_sync_for_30_minutes_whichever_is_the_clock() {
    /// 0.1 % of what the ring of a device had when this was asked for: 0.17 ms.
    const ALLOWED: f64 = 8.192;
    const BLOCKS_PER_SECOND: usize = SAMPLE_RATE as usize / BLOCK_FRAMES;
    only_count();
    for clock in [Some(0), None] {
        let mut studio = Studio::new();
        for (ppm, frames) in [(100.0, 1_024), (-100.0, 256)] {
            studio.add_speaker(Timing::new(ppm, frames).with_jitter(1.0));
        }
        if let Some(clock) = clock {
            studio.choose_speaker(clock);
        }
        studio.run(60.0);
        let mut offsets = Vec::new();

        studio.run_and_look(30.0 * 60.0, |studio| {
            let reserves = [studio.reserve(0), studio.reserve(1)];
            if let [Some(first), Some(second)] = reserves {
                offsets.push(first - second);
            }
        });

        let seconds: Vec<f64> = offsets
            .as_chunks::<BLOCKS_PER_SECOND>()
            .0
            .iter()
            .map(|second| average(second))
            .collect();
        let furthest = seconds
            .iter()
            .map(|offset| (offset - seconds[0]).abs())
            .fold(0.0, f64::max);
        println!(
            "clock {clock:?}: {:.1} frames apart at the start, {:.1} at the end, never more than {furthest:.1} from the start",
            seconds[0],
            seconds[seconds.len() - 1],
        );
        assert!(furthest < 2.0 * ALLOWED, "{furthest} frames");
        assert_eq!(studio.underruns(), 0);
        assert!(
            studio
                .speakers
                .iter()
                .all(|speaker| speaker.thrown_away() == 0)
        );
    }
}

#[test]
fn a_speaker_of_any_speed_plays_the_whole_sine_without_side_tones() {
    for (ppm, frames, jitter) in [
        (0.0, 256, 0.0),
        (100.0, 256, 0.0),
        (1_000.0, 256, 0.0),
        (100.0, 1_024, 1.0),
        (-1_000.0, 480, 1.0),
        (-100.0, 2_048, 1.0),
    ] {
        let mut studio = Studio::new();
        let speaker = studio.add_speaker(Timing::new(ppm, frames).with_jitter(jitter));
        studio.run(0.5);
        studio.speakers[speaker].ear.silent_frames = 0;

        let underruns = studio.speakers[speaker].xruns.device_underruns();

        studio.run(60.0);

        let speaker = &studio.speakers[speaker];
        speaker.ear.assert_whole();
        assert_eq!(speaker.xruns.device_underruns(), underruns);
        let side_tones = side_tones_db(&speaker.ear.heard[..24_000], ppm);
        println!("{ppm} ppm, {frames} frames, {jitter} ms: side tones at {side_tones:.0} dB");
        let allowed = if jitter == 0.0 { -100.0 } else { -65.0 };
        assert!(side_tones < allowed, "{side_tones} dB at {ppm} ppm");
    }
}

#[test]
fn another_clock_is_chosen_while_the_speakers_play_on() {
    let mut studio = Studio::new();
    let first = studio.add_speaker(Timing::new(50.0, 1_024).with_jitter(0.3));
    studio.choose_speaker(first);
    studio.run(0.1);
    let second = studio.add_speaker(Timing::new(-80.0, 512).with_jitter(0.3));
    let slow = studio.add_speaker(Timing::new(20.0, 2_048).with_jitter(0.3));
    studio.run(1.0);
    assert_eq!(studio.clock_speaker(), Some(first));
    studio.forget();
    // The first callback of the slow one takes more than what is in its ring at the start.
    let underruns = studio.underruns();

    let mut change = |chosen: Option<usize>| {
        match chosen {
            Some(speaker) => studio.choose_speaker(speaker),
            None => studio.choose_timer(),
        }
        studio.run(5.0);
        assert_eq!(studio.clock_speaker(), chosen);
        for speaker in &studio.speakers {
            speaker.ear.assert_whole();
            assert_eq!(speaker.thrown_away(), 0);
        }
        assert_eq!(studio.underruns(), underruns);
    };

    for chosen in [
        None,
        Some(second),
        Some(first),
        Some(slow),
        None,
        Some(first),
    ] {
        change(chosen);
    }
    // Back and forth, before anything has settled.
    for _ in 0..3 {
        studio.choose_speaker(second);
        studio.run(0.05);
        studio.choose_timer();
        studio.run(0.05);
    }
    assert_eq!(studio.late_blocks, 0);
    for speaker in &studio.speakers {
        speaker.ear.assert_whole();
    }
}

#[test]
fn the_other_speakers_play_on_when_the_clock_goes_and_when_it_comes_back() {
    let mut studio = Studio::new();
    let clock = studio.add_speaker(Timing::new(50.0, 1_024));
    let other = studio.add_speaker(Timing::new(-50.0, 512));
    studio.choose_speaker(clock);
    studio.run(5.0);
    studio.forget();

    studio.unplug(clock);
    studio.run(5.0);
    assert_eq!(studio.clock_speaker(), None);
    studio.open_speaker(clock);
    studio.run(5.0);

    assert_eq!(
        studio.clock_speaker(),
        Some(clock),
        "it is still the choice"
    );
    studio.speakers[other].ear.assert_whole();
    assert_eq!(studio.late_blocks, 0);
    // The clock device gets its sound as it is again.
    studio.forget();
    studio.run(1.0);
    studio.speakers[clock].ear.assert_whole();
    assert!(side_tones_db(&studio.speakers[clock].ear.heard, 0.0) < -120.0);
}

#[test]
fn a_clock_that_stops_without_a_word_is_a_short_gap_for_the_others() {
    let mut studio = Studio::new();
    let clock = studio.add_speaker(Timing::new(0.0, 256));
    let other = studio.add_speaker(Timing::new(0.0, 256));
    studio.choose_speaker(clock);
    studio.run(5.0);
    studio.forget();

    studio.speakers[clock].is_plugged_in = false;
    studio.run(5.0);

    let gap = studio.speakers[other].ear.silent_frames;
    assert!(gap > 0 && gap < 6_000, "{gap} frames");
    // More in reserve would not have helped, so it stays what it was.
    let reserve = studio.reserve(other).unwrap();
    assert!((reserve - BLOCK_FRAMES as f64).abs() < 16.0, "{reserve}");
}

#[test]
fn a_speaker_that_runs_dry_gets_a_block_more_in_reserve_up_to_a_limit() {
    const BLOCK_MILLISECONDS: f64 = 1_000.0 * BLOCK_FRAMES as f64 / RATE;
    let mut studio = Studio::new();
    let clock = studio.add_speaker(Timing::new(0.0, 256));
    let other = studio.add_speaker(Timing::new(0.0, 256));
    studio.choose_speaker(clock);
    studio.run(1.0);
    only_count();
    let mut hold_up_the_engine = |milliseconds: f64| {
        let before = studio.speakers[other].xruns.device_underruns();
        studio.speakers[clock].timing.next_nanos += (milliseconds * 1e6) as u64;
        // It starts again with too much, since the engine is behind just then.
        studio.run(120.0);
        let underruns = studio.speakers[other].xruns.device_underruns() - before;
        (underruns > 0, studio.reserve(other).unwrap().round())
    };

    // Both devices call back at the same time, which gives the follower a block more.
    for blocks in 1..8 {
        let too_long = (f64::from(blocks) + 1.2) * BLOCK_MILLISECONDS;
        let reserve = f64::from(blocks + 1) * BLOCK_FRAMES as f64;
        assert_eq!(hold_up_the_engine(too_long), (true, reserve));
        assert_eq!(hold_up_the_engine(too_long), (false, reserve));
    }
    assert_eq!(
        hold_up_the_engine(9.2 * BLOCK_MILLISECONDS),
        (true, 2_048.0)
    );
}

#[test]
fn what_piles_up_for_a_speaker_that_stood_still_is_thrown_away_with_a_fade() {
    let mut studio = Studio::new();
    let speaker = studio.add_speaker(Timing::new(0.0, 256));
    studio.run(5.0);
    studio.forget();

    // Short of what counts as a stall.
    studio.speakers[speaker].timing.start_nanos += 90e6;
    studio.speakers[speaker].timing.plan();
    studio.run(5.0);

    let speaker = &studio.speakers[speaker];
    assert_eq!(speaker.thrown_away(), 1);
    assert!(speaker.ear.worst_bend < CLICK, "{}", speaker.ear.worst_bend);
    assert!(speaker.clock.queued_frames() < 4 * BLOCK_FRAMES as u64);
}

#[test]
fn blocks_that_the_timer_was_late_for_are_silent_for_as_long_as_they_took() {
    for late_blocks in [3, 10, 15] {
        let mut studio = Studio::new();
        let speaker = studio.add_speaker(Timing::new(0.0, 256));
        studio.run(5.0);
        studio.forget();

        // A little more, since a block lasts no whole number of nanoseconds.
        studio.wake_nanos +=
            (f64::from(late_blocks) * BLOCK_FRAMES as f64 * 1e9 / RATE) as u64 + 100;
        studio.run(5.0);

        assert_eq!(studio.late_blocks, late_blocks);
        let speaker = &studio.speakers[speaker];
        let silent_blocks = speaker.ear.silent_frames as f64 / BLOCK_FRAMES as f64;
        println!(
            "{late_blocks} late blocks: {silent_blocks:.2} blocks of silence, thrown away {}",
            speaker.thrown_away()
        );
        assert!(
            silent_blocks < f64::from(late_blocks) + 1.0,
            "{silent_blocks} blocks of silence for {late_blocks} late ones"
        );
        assert_eq!(speaker.thrown_away(), 0, "after {late_blocks} late blocks");
    }
}

#[test]
fn a_speaker_that_takes_a_lot_at_once_has_room_for_it() {
    let mut studio = Studio::new();
    let speaker = studio.add_speaker(Timing::new(100.0, 8_192).with_jitter(1.0));
    studio.run(1.0);
    studio.forget();
    let underruns = studio.underruns();

    studio.run(60.0);

    studio.speakers[speaker].ear.assert_whole();
    assert_eq!(studio.underruns(), underruns);
    assert_eq!(studio.speakers[speaker].thrown_away(), 0);
}

#[test]
fn a_clock_that_takes_a_lot_at_once_leaves_the_other_devices_whole() {
    for clock_frames in [2_048, 4_096, 8_192] {
        let mut studio = Studio::new();
        let clock = studio.add_speaker(Timing::new(100.0, clock_frames).with_jitter(1.0));
        for frames in [256, 2_048, 8_192] {
            studio.add_speaker(Timing::new(-100.0, frames).with_jitter(1.0));
        }
        for (sample_rate, frames) in [(48_000, 256), (48_000, 8_192), (96_000, 512)] {
            let timing = Timing::new(-100.0, frames).with_jitter(1.0);
            studio.add_microphone(2, sample_rate, timing);
        }
        studio.choose_speaker(clock);
        studio.run(2.0);
        studio.forget();
        let underruns = studio.underruns();

        studio.run(60.0);

        for speaker in &studio.speakers {
            println!(
                "a clock of {clock_frames}, a speaker of {}: {} silent frames, thrown away {} times",
                speaker.timing.frames,
                speaker.ear.silent_frames,
                speaker.thrown_away()
            );
        }
        for speaker in &studio.speakers {
            speaker.ear.assert_whole();
            assert_eq!(speaker.thrown_away(), 0);
        }
        assert_eq!(studio.underruns(), underruns);
        for microphone in &studio.microphones {
            microphone.ear.assert_whole();
            assert_eq!(microphone.troubles, []);
        }
    }
}

#[test]
fn a_microphone_that_brings_a_lot_at_once_has_room_for_it() {
    for (sample_rate, frames) in [(48_000, 8_192), (44_100, 8_192), (96_000, 16_384)] {
        let mut studio = Studio::new();
        let timing = Timing::new(100.0, frames).with_jitter(1.0);
        let microphone = studio.add_microphone(2, sample_rate, timing);
        studio.run(1.0);
        studio.forget();

        studio.run(60.0);

        let microphone = &studio.microphones[microphone];
        microphone.ear.assert_whole();
        assert_eq!(microphone.troubles, [], "at {sample_rate} Hz");
    }
}

#[test]
fn a_microphone_gets_more_in_reserve_after_a_short_gap_and_not_after_a_long_one() {
    let reserve_after = |stands_still_ms: f64| {
        let mut studio = Studio::new();
        let microphone = studio.add_microphone(1, 48_000, Timing::new(0.0, 256));
        studio.run(5.0);
        studio.forget();
        for _ in 0..3 {
            // Short of what counts as a stall.
            let input = &mut studio.microphones[microphone];
            input.timing.start_nanos += stands_still_ms * 1e6;
            input.timing.plan();
            studio.run(5.0);
        }
        let microphone = &studio.microphones[microphone];
        assert!(microphone.troubles.contains(&InputTrouble::RanDry));
        microphone.follower.reserve_target()
    };

    assert_eq!(reserve_after(60.0), BLOCK_FRAMES as f64);
    assert_eq!(reserve_after(90.0), BLOCK_FRAMES as f64);
    let after_short_gaps = reserve_after(12.0);
    assert!(after_short_gaps > BLOCK_FRAMES as f64, "{after_short_gaps}");
}

#[test]
fn a_microphone_of_any_speed_and_rate_records_the_whole_sine() {
    for (ppm, channels, sample_rate, frames) in [
        (100.0, 1, 48_000, 256),
        (-300.0, 4, 44_100, 441),
        (50.0, 2, 48_000, 1_024),
        (0.0, 2, 192_000, 2_048),
        (0.0, 1, 16_000, 320),
    ] {
        let mut studio = Studio::new();
        let timing = Timing::new(ppm, frames).with_jitter(0.5);
        let microphone = studio.add_microphone(channels, sample_rate, timing);
        studio.run(0.5);
        studio.microphones[microphone].ear.silent_frames = 0;

        studio.run(20.0);

        let microphone = &studio.microphones[microphone];
        microphone.ear.assert_whole();
        assert_eq!(microphone.troubles, []);
        let side_tones = side_tones_db(&microphone.ear.heard[..24_000], 0.0);
        println!(
            "{ppm} ppm at {sample_rate} Hz, {frames} frames: side tones at {side_tones:.0} dB"
        );
        assert!(side_tones < -65.0, "{side_tones} dB at {sample_rate} Hz");
    }
}

#[test]
fn another_channel_comes_in_after_the_last_one_has_faded_out() {
    let mut studio = Studio::new();
    let microphone = studio.add_microphone(2, 48_000, Timing::new(100.0, 128));
    studio.run(1.0);
    studio.forget();

    studio.microphones[microphone].picked = InputChannels::mono(1);
    studio.run(0.1);

    let heard = &studio.microphones[microphone].ear.heard;
    assert!((heard[heard.len() - 1] - 9.0).abs() < 1e-3);
    let steps = heard.windows(2).map(|pair| (pair[1] - pair[0]).abs());
    let largest = steps.fold(0.0, f32::max);
    assert!(largest < 0.1, "a jump of {largest}");
}

/// The DJ presses the button and starts to talk at the same moment, wherever the engine and the device
/// are in their blocks. A microphone without the button is the one to compare with.
#[test]
fn the_first_syllable_is_there_and_nothing_before_the_button() {
    const SYLLABLE: usize = 4_800;
    for buffer_frames in [64, 128, 256] {
        for moment in 0..20 {
            let mut studio = Studio::new();
            let speaker = studio.add_speaker(Timing::new(100.0, 256));
            studio.choose_speaker(speaker);
            let [with_button, without] = [0, 1].map(|_| {
                let timing = Timing::new(-100.0, buffer_frames).with_jitter(0.5);
                studio.add_microphone(1, 48_000, timing)
            });
            studio.microphones[with_button].talk = GainHandle::silent();
            studio.microphones[with_button].talk_node = studio.microphones[with_button].talk.node();
            studio.run(1.0);
            assert!(
                studio.microphones[without]
                    .ear
                    .heard
                    .iter()
                    .any(|it| *it != 0.0)
            );
            assert!(
                studio.microphones[with_button]
                    .ear
                    .heard
                    .iter()
                    .all(|it| *it == 0.0)
            );
            studio
                .microphones
                .iter_mut()
                .for_each(|input| input.sine_starts_nanos = u64::MAX);
            studio.run(0.1 + f64::from(moment) * 0.0007);
            studio.forget();

            let now = studio.now();
            studio
                .microphones
                .iter_mut()
                .for_each(|input| input.sine_starts_nanos = now);
            studio.microphones[with_button].talk.set_gain_db(0.0);
            studio.run(0.2);

            let said = &studio.microphones[without].ear.heard;
            let start = said.iter().position(|sample| sample.abs() > 0.05).unwrap();
            let said = &said[start..][..SYLLABLE];
            let heard = &studio.microphones[with_button].ear.heard[start..][..SYLLABLE];
            let first = heard[0] / said[0];
            assert!(
                first > 0.8,
                "it starts at a gain of {first}, {buffer_frames} frames"
            );
            let whole = said.iter().zip(heard).skip(BLOCK_FRAMES);
            for (index, (said, heard)) in whole.enumerate() {
                assert_eq!(said, heard, "{index} frames after the first block");
            }
        }
    }
}

/// From the sound at the microphone until the block with it goes to the encoders, and until the
/// headphones play it, in ms. The headphones have a buffer of 256 frames that plays while the next one
/// fills.
fn delays_ms(buffer_frames: usize, headphones_are_the_clock: bool) -> (f64, f64) {
    const MOMENTS: u32 = 16;
    let (mut to_the_stream, mut to_the_ears) = (0.0, 0.0);
    for moment in 0..MOMENTS {
        let mut studio = Studio::new();
        studio.plays_the_microphone = true;
        let headphones = studio.add_speaker(Timing::new(100.0, 256));
        if headphones_are_the_clock {
            studio.choose_speaker(headphones);
        }
        let timing = Timing::new(-100.0, buffer_frames).with_jitter(0.5);
        let microphone = studio.add_microphone(1, 48_000, timing);
        studio.microphones[microphone].sine_starts_nanos = u64::MAX;
        studio.run(1.0 + f64::from(moment) * 0.0017);
        studio.forget();
        let starts = studio.now();
        studio.microphones[microphone].sine_starts_nanos = starts;

        let is_heard = |ear: &Ear| ear.heard.iter().position(|sample| sample.abs() > 0.05);
        let mut in_the_stream = None;
        let mut in_the_ears = None;
        while in_the_ears.is_none() {
            studio.run(0.0005);
            let since = (studio.now() - starts) as f64 / 1e6;
            if in_the_stream.is_none() && is_heard(&studio.microphones[microphone].ear).is_some() {
                in_the_stream = Some(since);
            }
            in_the_ears = is_heard(&studio.speakers[headphones].ear).map(|frame| {
                let after_the_callback = frame % 256 + 256;
                since + after_the_callback as f64 * 1e3 / RATE
            });
        }
        to_the_stream += in_the_stream.unwrap() / f64::from(MOMENTS);
        to_the_ears += in_the_ears.unwrap() / f64::from(MOMENTS);
    }
    (to_the_stream, to_the_ears)
}

#[test]
fn a_smaller_buffer_brings_the_microphone_sooner() {
    for headphones_are_the_clock in [true, false] {
        let delays = [64, 128, 256].map(|frames| delays_ms(frames, headphones_are_the_clock));
        println!("to the stream and to the ears in ms, at 64, 128 and 256 frames: {delays:.1?}");
        assert!(
            delays.is_sorted_by(|smaller, larger| smaller.0 < larger.0 && smaller.1 < larger.1)
        );
        assert!(delays[2].0 < 25.0 && delays[2].1 < 45.0);
    }
}

#[test]
fn a_microphone_can_be_the_clock_for_the_speakers() {
    let mut studio = Studio::new();
    let speaker = studio.add_speaker(Timing::new(-100.0, 512));
    let microphone = studio.add_microphone(1, 44_100, Timing::new(200.0, 512));
    studio.run(5.0);
    studio.forget();

    studio.choice.choose(&studio.microphones[microphone].clock);
    studio.run(20.0);

    assert_eq!(
        studio.microphones[microphone].clock.source(),
        ClockSource::Device
    );
    studio.speakers[speaker].ear.assert_whole();
    studio.microphones[microphone].ear.assert_no_click();
    assert_eq!(studio.late_blocks, 0);
}

#[test]
fn a_microphone_that_is_gone_fades_to_silence_and_comes_back() {
    let mut studio = Studio::new();
    let microphone = studio.add_microphone(2, 48_000, Timing::new(0.0, 256));
    studio.run(5.0);
    studio.forget();

    studio.microphones[microphone].is_plugged_in = false;
    studio.microphones[microphone].clock.lose();
    studio.run(1.0);
    let input = &mut studio.microphones[microphone];
    assert!(input.ear.silent_frames > 40_000);
    assert_eq!(input.troubles, [], "a device that is gone is no underrun");
    // The fade is as short as what the filter still had.
    assert!(
        input.ear.worst_bend < 2.0 * CLICK,
        "{}",
        input.ear.worst_bend
    );
    input.clock.attach();
    input.is_plugged_in = true;
    input
        .timing
        .start(1_000 + studio.nanos.load(Ordering::Relaxed));
    studio.run(1.0);
    studio.forget();
    studio.run(5.0);

    studio.microphones[microphone].ear.assert_whole();
}

/// Paces the engine at another speed than the devices of a sound server have.
struct OffTimer {
    ppm: f64,
    start_nanos: u64,
    blocks: u64,
    pace: Arc<EnginePace>,
}

impl Clock for OffTimer {
    fn wait(&mut self) -> u32 {
        let block_nanos = BLOCK_FRAMES as f64 * 1e9 / (RATE * (1.0 + self.ppm * 1e-6));
        let due_nanos = self.start_nanos + (self.blocks as f64 * block_nanos) as u64;
        thread::sleep(Duration::from_nanos(due_nanos.saturating_sub(now_nanos())));
        self.pace.set(due_nanos as i64, BLOCK_FRAMES as u64);
        self.blocks += 1;
        1
    }

    fn pace(&self) -> Arc<EnginePace> {
        Arc::clone(&self.pace)
    }
}

/// Plays a sine on `STREAMLINE_TEST_OUTPUT_DEVICE`, and on the input in `STREAMLINE_TEST_INPUT_DEVICE`
/// it records, for a minute, with an engine that is `STREAMLINE_TEST_PPM` too fast. It is meant for the
/// null sinks and test sources of a sound server of its own. See ADR 0009.
#[test]
#[ignore = "needs an audio device: run with --ignored --nocapture"]
fn real_device_follows_an_engine_of_another_speed() {
    let variable = |name| std::env::var(name).ok();
    let ppm = variable("STREAMLINE_TEST_PPM").map_or(100.0, |ppm| ppm.parse().unwrap());
    let output_id = variable("STREAMLINE_TEST_OUTPUT_DEVICE").expect("the id of an output");
    let input_id = variable("STREAMLINE_TEST_INPUT_DEVICE");
    let timer = OffTimer {
        ppm,
        start_nanos: now_nanos(),
        blocks: 0,
        pace: Arc::default(),
    };
    let (levels, _) = level_ring(1);
    let mut engine = Engine::start_without_output_ring(constant_graph(0.0), timer, levels).unwrap();
    let clock = ClockState::new();
    let mut sink = engine
        .output_sinks()
        .take(Backend::Device, Arc::clone(&clock))
        .unwrap();
    let inputs = engine.inputs();
    let mut input = inputs.port();

    let mut builder = GraphBuilder::new();
    let master = builder.add(Bus);
    let sine = builder.add(Sine {
        frequency: FREQUENCY,
        frame: 0,
    });
    let quiet = builder.add(Gain(LEVEL as f32));
    builder.connect(sine, quiet);
    builder.connect(quiet, master);
    let silent = builder.add(Gain(0.0));
    let (tap, mut recorded) = tap_ring(1_024);
    let microphone = builder.add(input.source().node());
    builder.tap(microphone, &tap);
    builder.connect(microphone, silent);
    builder.connect(silent, master);
    builder.send(master, sink.number(), &ParameterHandle::new(1.0), true);
    engine.send_graph(builder.compile(master).unwrap());
    sink.open(AudioHost::Auto, Some(&output_id)).unwrap();
    if let Some(input_id) = input_id {
        let found = find_input(Backend::Device, AudioHost::Auto, Some(&input_id)).unwrap();
        input.start(inputs.open(found, 256).unwrap());
    }

    for second in 1..=60 {
        let mut queued = Vec::new();
        for _ in 0..100 {
            thread::sleep(Duration::from_millis(10));
            queued.push(clock.queued_frames());
        }
        let mut loudest = 0.0_f32;
        while let Some(block) = recorded.pop() {
            loudest = block[0]
                .iter()
                .fold(loudest, |loudest, sample| loudest.max(sample.abs()));
        }
        let stats = engine.stats();
        if second % 5 == 0 {
            println!(
                "{second} s: {} to {} frames on their way to the output, latency {:?}, underruns {}, overruns {}, late blocks {}, input peak {loudest:.3}",
                queued.iter().min().unwrap(),
                queued.iter().max().unwrap(),
                clock.output_latency(),
                stats.device_underruns,
                stats.device_overruns + stats.sink_dropped_blocks,
                stats.late_blocks,
            );
        }
    }
    assert_eq!(clock.source(), ClockSource::Timer);
    assert_eq!(engine.stats().sink_dropped_blocks, 0);
}
