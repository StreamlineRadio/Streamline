//! The AGC on the fixtures in `fixtures/audio/agc`, through the offline render. Their README says
//! what is in them.

use std::fs::File;
use std::ops::Range;
use std::path::Path;
use std::time::Duration;

use streamline_audio::agc::AgcHandle;
use streamline_audio::graph::{GraphBuilder, Node};
use streamline_audio::limiter::{CEILING, LOOKAHEAD_FRAMES};
use streamline_audio::master::{MasterHandle, add_master_bus};
use streamline_audio::offline::{Script, render};
use streamline_audio::{BLOCK_FRAMES, Block, CHANNELS, SAMPLE_RATE, SILENCE};
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

const TARGET_DB: f64 = -18.0;
const ATTACK_SECONDS: usize = 1;
const RELEASE_SECONDS: usize = 3;
/// How long the AGC measures the level over.
const WINDOW_SECONDS: f64 = 0.4;

type Frames = Vec<[f32; CHANNELS]>;

fn fixture(name: &str) -> Frames {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/audio/agc")
        .join(name);
    let stream = MediaSourceStream::new(Box::new(File::open(path).unwrap()), Default::default());
    let mut format = symphonia::default::get_probe()
        .probe(
            Hint::new().with_extension("flac"),
            stream,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .unwrap();
    let track = format.default_track(TrackType::Audio).unwrap();
    let params = track.codec_params.as_ref().unwrap().audio().unwrap();
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(params, &AudioDecoderOptions::default())
        .unwrap();
    let mut frames = Frames::new();
    let mut packet_samples = Vec::new();
    while let Some(packet) = format.next_packet().unwrap() {
        let buffer = decoder.decode(&packet).unwrap();
        assert_eq!(buffer.spec().rate(), SAMPLE_RATE);
        buffer.copy_to_vec_interleaved::<f32>(&mut packet_samples);
        frames.extend_from_slice(packet_samples.as_chunks().0);
    }
    frames
}

/// A 500 Hz sine, as in the fixtures.
fn tone(level_db: f64, seconds: usize) -> Frames {
    let amplitude = 2.0_f64.sqrt() * 10.0_f64.powf(level_db / 20.0);
    (0..seconds * SAMPLE_RATE as usize)
        .map(|frame| {
            let phase = std::f64::consts::TAU * 500.0 * frame as f64 / f64::from(SAMPLE_RATE);
            [(amplitude * phase.sin()) as f32; CHANNELS]
        })
        .collect()
}

fn frame_at(seconds: f64) -> usize {
    (seconds * f64::from(SAMPLE_RATE)).round() as usize
}

/// The RMS over both channels, in dBFS.
fn level_db(frames: &[[f32; CHANNELS]]) -> f64 {
    let sum: f64 = frames
        .as_flattened()
        .iter()
        .map(|&sample| f64::from(sample).powi(2))
        .sum();
    10.0 * (sum / (frames.len() * CHANNELS) as f64).log10()
}

struct Playback {
    frames: Frames,
    next_frame: usize,
}

impl Node for Playback {
    fn process(&mut self, _inputs: &[Block], output: &mut Block) {
        *output = SILENCE;
        for (index, frame) in self.frames[self.next_frame..]
            .iter()
            .take(BLOCK_FRAMES)
            .enumerate()
        {
            for (channel, sample) in output.iter_mut().zip(frame) {
                channel[index] = *sample;
            }
        }
        self.next_frame = (self.next_frame + BLOCK_FRAMES).min(self.frames.len());
    }
}

/// What went into an AGC, and what came out.
struct Leveled {
    input: Frames,
    output: Frames,
}

impl Leveled {
    /// The gain in each frame between two times in seconds that is not at a zero crossing.
    fn gains_db(&self, seconds: Range<f64>) -> Vec<f64> {
        let frames = frame_at(seconds.start)..frame_at(seconds.end);
        self.input[frames.clone()]
            .iter()
            .zip(&self.output[frames])
            .filter(|(input, _)| input[0].abs() > 1e-4)
            .map(|(input, output)| 20.0 * f64::from(output[0] / input[0]).log10())
            .collect()
    }

    /// The gain right before a time in seconds.
    fn gain_db_at(&self, seconds: f64) -> f64 {
        *self.gains_db(seconds - 0.01..seconds).last().unwrap()
    }

    /// The level that came out in the 400 ms before a time in seconds.
    fn output_db_at(&self, seconds: f64) -> f64 {
        level_db(&self.output[frame_at(seconds - WINDOW_SECONDS)..frame_at(seconds)])
    }
}

/// Renders `input` through an AGC, which `script` can change on the way.
fn level(agc: &AgcHandle, input: Frames, script: Script<'_>) -> Leveled {
    let mut builder = GraphBuilder::new();
    let source = builder.add(Playback {
        frames: input.clone(),
        next_frame: 0,
    });
    let output_node = builder.add(agc.node());
    builder.connect(source, output_node);
    let mut graph = builder.compile(output_node).unwrap();
    let duration = Duration::from_secs_f64(input.len() as f64 / f64::from(SAMPLE_RATE));
    let rendered = render(&mut graph, duration, script).unwrap();
    let output: Frames = rendered
        .channel(0)
        .iter()
        .zip(rendered.channel(1))
        .map(|(left, right)| [*left, *right])
        .collect();
    assert_eq!(output.len(), input.len());
    Leveled { input, output }
}

fn assert_near(actual: f64, expected: f64, tolerance: f64) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "{actual} is not {expected} +-{tolerance}"
    );
}

/// The highest minus the lowest.
fn spread(values: &[f64]) -> f64 {
    let highest = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let lowest = values.iter().copied().fold(f64::INFINITY, f64::min);
    highest - lowest
}

#[test]
fn the_fixtures_have_the_levels_in_their_readme() {
    for (name, level) in [
        ("tone-minus-36.flac", -36.0),
        ("tone-minus-24.flac", -24.0),
        ("tone-minus-12.flac", -12.0),
    ] {
        let tone = fixture(name);
        assert_eq!(tone.len(), frame_at(1.0), "{name}");
        assert_near(level_db(&tone), level, 0.01);
    }
    let step = fixture("step-minus-30-to-minus-10.flac");
    assert_eq!(step.len(), frame_at(2.0));
    assert_near(level_db(&step[..frame_at(1.0)]), -30.0, 0.01);
    assert_near(level_db(&step[frame_at(1.0)..]), -10.0, 0.01);
    let speech = fixture("speech.flac");
    assert_eq!(speech.len(), frame_at(4.0));
    for burst in SPEECH_BURSTS {
        assert_near(level_db(&speech[frames_of(burst)]), -21.0, 0.1);
    }
    for gap in SPEECH_GAPS {
        assert_near(level_db(&speech[frames_of(gap)]), -60.0, 0.1);
    }
}

/// The seconds of `speech.flac` that have a voice, and those that have only the hum.
const SPEECH_BURSTS: [Range<f64>; 2] = [0.0..1.5, 2.25..3.25];
const SPEECH_GAPS: [Range<f64>; 2] = [1.5..2.25, 3.25..4.0];

fn frames_of(seconds: Range<f64>) -> Range<usize> {
    frame_at(seconds.start)..frame_at(seconds.end)
}

#[test]
fn a_quiet_tone_comes_up_to_the_target() {
    // It takes 18 dB, more than a new AGC may boost.
    let agc = AgcHandle::default();
    agc.set_max_gain_db(24.0);
    let settled = (5 * RELEASE_SECONDS) as f64;

    let leveled = level(
        &agc,
        fixture("tone-minus-36.flac").repeat(5 * RELEASE_SECONDS + 5),
        Script::new(),
    );

    assert_near(leveled.output_db_at(settled), TARGET_DB, 0.5);
    let end = leveled.gain_db_at(settled + 5.0);
    for gain in leveled.gains_db(settled..settled + 5.0) {
        assert_near(gain, end, 0.2);
    }
}

#[test]
fn a_tone_that_needs_more_than_the_most_gain_gets_that() {
    let agc = AgcHandle::default();
    let settled = (5 * RELEASE_SECONDS) as f64;

    let leveled = level(
        &agc,
        fixture("tone-minus-36.flac").repeat(5 * RELEASE_SECONDS + 5),
        Script::new(),
    );

    assert_near(leveled.output_db_at(settled), -24.0, 0.5);
    let most = 12.0 + 1e-5;
    assert!(
        leveled
            .gains_db(0.0..settled + 5.0)
            .iter()
            .all(|&gain| gain <= most)
    );
}

#[test]
fn a_loud_tone_comes_down_to_the_target() {
    let settled = (5 * ATTACK_SECONDS) as f64;

    let leveled = level(
        &AgcHandle::default(),
        tone(-6.0, 5 * ATTACK_SECONDS),
        Script::new(),
    );

    assert_near(leveled.output_db_at(settled), TARGET_DB, 0.5);
}

#[test]
fn tones_on_both_sides_of_the_target_come_out_as_loud() {
    for name in ["tone-minus-24.flac", "tone-minus-12.flac"] {
        let leveled = level(
            &AgcHandle::default(),
            fixture(name).repeat(15),
            Script::new(),
        );

        assert_near(leveled.output_db_at(15.0), TARGET_DB, 0.1);
    }
}

#[test]
fn a_step_settles_without_an_overshoot_at_the_attack_rate_down_and_the_release_rate_up() {
    let step = fixture("step-minus-30-to-minus-10.flac");
    let (quiet, loud) = step.split_at(frame_at(1.0));
    let input = [quiet.repeat(15), loud.repeat(10), quiet.repeat(15)].concat();

    let leveled = level(&AgcHandle::default(), input, Script::new());

    let (goes_down, goes_up) = (15.0, 25.0);
    assert_near(leveled.output_db_at(goes_down), TARGET_DB, 0.5);
    let mut seconds = goes_down + (5 * ATTACK_SECONDS) as f64;
    while seconds <= goes_up {
        let output = leveled.output_db_at(seconds);
        assert!(output <= TARGET_DB + 1.0, "{output} dBFS at {seconds} s");
        seconds += 0.1;
    }
    assert_near(leveled.output_db_at(goes_up), TARGET_DB, 0.5);
    assert_near(
        leveled.output_db_at(goes_up + (5 * RELEASE_SECONDS) as f64),
        TARGET_DB,
        0.5,
    );
    // The level is steady after the window, so what is left of the way shrinks by a factor e in
    // each time constant.
    let time_constant = |from: f64, to: f64, end: f64| {
        let left = |seconds| (leveled.gain_db_at(seconds) - end).abs();
        (to - from) / (left(from) / left(to)).ln()
    };
    let down = time_constant(goes_down + 0.5, goes_down + 1.5, -8.0);
    let up = time_constant(goes_up + 0.5, goes_up + 3.5, 12.0);
    assert_near(down, ATTACK_SECONDS as f64, 0.01);
    assert_near(up, RELEASE_SECONDS as f64, 0.01);
}

#[test]
fn the_gain_does_not_creep_up_in_the_gaps_of_speech() {
    let (repeats, settling_repeats) = (8, 4);

    let leveled = level(
        &AgcHandle::default(),
        fixture("speech.flac").repeat(repeats),
        Script::new(),
    );

    for repeat in settling_repeats..repeats {
        for gap in SPEECH_GAPS {
            let start = (4 * repeat) as f64;
            let before = leveled.gain_db_at(start + gap.start);
            let gains = leveled.gains_db(start + gap.start..start + gap.end);
            assert!(gains.len() > 10_000);
            for &gain in &gains {
                assert_near(gain, before, 0.5);
            }
            // The window holds nothing but the hum by now.
            let gated = leveled.gains_db(start + gap.start + WINDOW_SECONDS..start + gap.end);
            assert!(spread(&gated) < 1e-5, "{}", spread(&gated));
        }
    }
}

#[test]
fn the_gain_stays_where_it_was_in_silence() {
    let agc = AgcHandle::default();
    let (gain_db, is_gated) = (agc.gain_db(), agc.is_gated());
    let mut input = fixture("tone-minus-24.flac").repeat(5);
    input.extend(vec![[0.0; CHANNELS]; frame_at(60.0)]);
    let after_the_window = Duration::from_secs_f64(5.0 + WINDOW_SECONDS + 0.01);
    let mut frozen = None;

    level(
        &agc,
        input,
        Script::new().at(after_the_window, || {
            frozen = Some((gain_db.get(), is_gated.get()));
        }),
    );

    let (gain, was_gated) = frozen.unwrap();
    assert!(was_gated);
    assert!(gain > 4.0, "{gain}");
    assert_eq!((gain_db.get(), is_gated.get()), (gain, true));
}

#[test]
fn a_constant_full_scale_signal_gets_24_db_less_and_no_more() {
    let constant = |sample: f32| vec![[sample; CHANNELS]; frame_at(10.0)];

    // Full scale is 0 dBFS, so the default target of -18 takes 18 dB.
    let leveled = level(&AgcHandle::default(), constant(1.0), Script::new());
    assert_near(leveled.gain_db_at(10.0), -18.0, 0.01);

    for (target, sample) in [(-30.0, 1.0), (-30.0, -1.0), (-24.0, 1.0), (-18.0, 4.0)] {
        let agc = AgcHandle::default();
        agc.set_target_db(target);

        let leveled = level(&agc, constant(sample), Script::new());

        assert_near(leveled.gain_db_at(10.0), -24.0, 0.01);
        assert!(
            leveled
                .gains_db(0.0..10.0)
                .iter()
                .all(|&gain| gain >= -24.0 - 1e-5)
        );
    }
}

#[test]
fn both_channels_get_the_same_gain() {
    let input = fixture("speech.flac")
        .iter()
        .zip(tone(-12.0, 4))
        .map(|([speech, _], [tone, _])| [*speech, tone])
        .collect();

    let leveled = level(&AgcHandle::default(), input, Script::new());

    let mut compared = 0;
    for (input, output) in leveled.input.iter().zip(&leveled.output) {
        if input.iter().all(|sample| sample.abs() > 1e-2) {
            let [left, right] = [0, 1].map(|channel| output[channel] / input[channel]);
            assert!((left / right - 1.0).abs() < 1e-6, "{left} and {right}");
            compared += 1;
        }
    }
    assert!(compared > 10_000, "{compared}");
}

#[test]
fn with_no_gain_allowed_it_only_attenuates() {
    let agc = AgcHandle::default();
    agc.set_max_gain_db(0.0);
    let quiet = fixture("tone-minus-36.flac").repeat(5);
    let quiet_frames = quiet.len();
    let input = [quiet, tone(-6.0, 5)].concat();

    let leveled = level(&agc, input, Script::new());

    assert!(leveled.output[..quiet_frames] == leveled.input[..quiet_frames]);
    assert_near(leveled.output_db_at(10.0), TARGET_DB, 0.5);
    assert!(leveled.gains_db(5.0..10.0).iter().all(|&gain| gain <= 1e-5));
}

#[test]
fn the_limiter_catches_a_loud_passage_until_the_gain_is_down() {
    let master = MasterHandle::default();
    let mut builder = GraphBuilder::new();
    let bus = add_master_bus(&mut builder, &master);
    let source = builder.add(Playback {
        frames: [fixture("tone-minus-36.flac").repeat(15), tone(-6.0, 5)].concat(),
        next_frame: 0,
    });
    let agc = AgcHandle::default();
    let agc_node = builder.add(agc.node());
    builder.connect(source, agc_node);
    builder.connect(agc_node, bus.input);
    let mut graph = builder.compile(bus.output).unwrap();
    let gain_db = agc.gain_db();
    let mut gains = Vec::new();

    let rendered = render(
        &mut graph,
        Duration::from_secs(20),
        Script::new().at(Duration::from_secs(15), || gains.push(gain_db.get())),
    )
    .unwrap();

    assert_near(gains[0].into(), 12.0, 0.1);
    let loud = &rendered.channel(0)[frame_at(15.0) + LOOKAHEAD_FRAMES..];
    let peak = |samples: &[f32]| {
        samples
            .iter()
            .fold(0.0, |peak, sample| f32::max(peak, sample.abs()))
    };
    let first_moment = peak(&loud[..frame_at(0.1)]);
    assert!(first_moment > 0.99 * CEILING, "{first_moment}");
    assert!(peak(loud) <= CEILING * (1.0 + f32::EPSILON));
    assert_near(gain_db.get().into(), -12.0, 0.2);
    let end = peak(&loud[frame_at(4.5)..]);
    assert!(end < 0.3 * CEILING, "{end}");
}
