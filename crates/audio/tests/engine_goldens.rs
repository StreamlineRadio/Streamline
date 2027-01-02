//! Engine goldens: a fixed set of graphs is rendered offline and compared sample by sample with
//! the WAV files in `tests/goldens/`. A change in what the graph, the master bus or the limiter
//! do to a signal shows up here as a failing test.
//!
//! The sources are synthetic and generated here. A graph with a player node would depend on the
//! deck's read-ahead, which offline render does not wait for.
//!
//! After a change that is meant to alter the output, rewrite the references. The WAV files have no
//! diff in a PR, so the run prints the largest change per file:
//! `STREAMLINE_UPDATE_GOLDENS=1 cargo test -p streamline-audio --test engine_goldens -- --nocapture`

use std::cell::RefCell;
use std::env;
use std::f64::consts::TAU;
use std::fs;
use std::ops::Range;
use std::path::PathBuf;
use std::time::Duration;

use streamline_audio::agc::AgcHandle;
use streamline_audio::buses::Buses;
use streamline_audio::crossfader::{CrossfaderHandle, Curve, INPUT_A, INPUT_B};
use streamline_audio::delay::DelayHandle;
use streamline_audio::ducker::{DuckerHandle, SIDECHAIN};
use streamline_audio::eq::{Band, EqHandle};
use streamline_audio::graph::{Graph, GraphBuilder, Node, NodeId};
use streamline_audio::master::{MasterHandle, add_master_bus};
use streamline_audio::offline::{Rendered, Script, render, render_on_timeline};
use streamline_audio::pipe::{OutputFormat, OutputPipe, PipeWriter, Pipes};
use streamline_audio::scheduler::timeline;
use streamline_audio::tap::{TapHandle, TapReader, tap_ring};
use streamline_audio::utility::{Bus, GainHandle, add_meter};
use streamline_audio::xruns::XrunCounters;
use streamline_audio::{BLOCK_FRAMES, Block, CHANNELS, SAMPLE_RATE};

/// The largest difference allowed between a rendered sample and its reference, about -80 dBFS.
/// The limiter's release rate comes from `f32::exp`, which each platform's math library computes,
/// and a rate one step in the last place off moves a rendered sample by up to 6.2e-5. Nothing
/// else varies between platforms in a way that matters: the graph and the master only add,
/// multiply and divide, a step in the last place of the crossfader's `f32::sin` or of the
/// `f32::powf` of the AGC, the Ducker and the EQ is about 1e-7, and another math library's `f64`
/// sine or tangent differs in the 16th digit, which the cast to `f32` drops.
const TOLERANCE: f32 = 1e-4;
const UPDATE_VARIABLE: &str = "STREAMLINE_UPDATE_GOLDENS";
/// The bytes `Rendered::write_wav` writes before the samples.
const WAV_HEADER_BYTES: usize = 58;
const BYTES_PER_FRAME: usize = CHANNELS * size_of::<f32>();
const FRAMES_PER_MILLISECOND: u64 = SAMPLE_RATE as u64 / 1_000;

fn at_millisecond(count: u64) -> u64 {
    count * FRAMES_PER_MILLISECOND
}

/// A sine with its own amplitude per channel, silent outside the frames it is heard in.
struct Tone {
    frequency: f64,
    amplitude: [f32; CHANNELS],
    heard: Range<u64>,
    frame: u64,
}

impl Tone {
    fn new(frequency: f64, amplitude: [f32; CHANNELS]) -> Self {
        Self {
            frequency,
            amplitude,
            heard: 0..u64::MAX,
            frame: 0,
        }
    }

    fn heard_between(mut self, milliseconds: Range<u64>) -> Self {
        self.heard = at_millisecond(milliseconds.start)..at_millisecond(milliseconds.end);
        self
    }
}

impl Node for Tone {
    fn process(&mut self, _inputs: &[Block], output: &mut Block) {
        for index in 0..BLOCK_FRAMES {
            let sample = if self.heard.contains(&self.frame) {
                (TAU * self.frequency * self.frame as f64 / f64::from(SAMPLE_RATE)).sin() as f32
            } else {
                0.0
            };
            for (channel, amplitude) in output.iter_mut().zip(self.amplitude) {
                channel[index] = amplitude * sample;
            }
            self.frame += 1;
        }
    }
}

/// Single-frame spikes, the same on both channels, as `(frame, value)`.
struct Impulses {
    spikes: Vec<(u64, f32)>,
    frame: u64,
}

impl Impulses {
    fn new(spikes: &[(u64, f32)]) -> Self {
        Self {
            spikes: spikes.to_vec(),
            frame: 0,
        }
    }
}

impl Node for Impulses {
    fn process(&mut self, _inputs: &[Block], output: &mut Block) {
        for index in 0..BLOCK_FRAMES {
            let value = self
                .spikes
                .iter()
                .find(|(frame, _)| *frame == self.frame)
                .map_or(0.0, |(_, value)| *value);
            for channel in output.iter_mut() {
                channel[index] = value;
            }
            self.frame += 1;
        }
    }
}

struct Gain(f32);

impl Node for Gain {
    fn process(&mut self, inputs: &[Block], output: &mut Block) {
        for (output_channel, input_channel) in output.iter_mut().zip(&inputs[0]) {
            for (output_sample, input_sample) in output_channel.iter_mut().zip(input_channel) {
                *output_sample = input_sample * self.0;
            }
        }
    }
}

fn bits(samples: &[f32]) -> Vec<u32> {
    samples.iter().map(|sample| sample.to_bits()).collect()
}

fn golden_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/goldens")
        .join(format!("{name}.wav"))
}

/// The bytes `Rendered::write_wav` gives for `rendered`.
fn wav_bytes(rendered: &Rendered) -> Vec<u8> {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rendered.wav");
    rendered.write_wav(&path).unwrap();
    fs::read(path).unwrap()
}

fn samples_of(sample_bytes: &[u8]) -> Vec<f32> {
    sample_bytes
        .as_chunks::<{ size_of::<f32>() }>()
        .0
        .iter()
        .map(|sample| f32::from_le_bytes(*sample))
        .collect()
}

/// What an update did to a reference, for the person who reviews it: the PR shows no diff of a
/// WAV file.
fn describe_update(old_reference: &[u8], rendered: &Rendered) -> String {
    let Some(old_samples) = old_reference.get(WAV_HEADER_BYTES..) else {
        return "replaced a file too short to be a reference".to_string();
    };
    let old_samples = samples_of(old_samples);
    if old_samples.len() != rendered.frames() * CHANNELS {
        return format!(
            "{} frames before, {} now",
            old_samples.len() / CHANNELS,
            rendered.frames()
        );
    }
    let mut largest_change = 0.0_f32;
    for frame in 0..rendered.frames() {
        for channel in 0..CHANNELS {
            let old_sample = old_samples[frame * CHANNELS + channel];
            let change = (rendered.channel(channel)[frame] - old_sample).abs();
            largest_change = largest_change.max(change);
        }
    }
    if largest_change == 0.0 {
        "unchanged".to_string()
    } else {
        format!("largest change of a sample {largest_change:e}")
    }
}

fn assert_matches_golden(name: &str, rendered: &Rendered) {
    let path = golden_path(name);
    if env::var(UPDATE_VARIABLE).is_ok_and(|value| value == "1") {
        let change = match fs::read(&path) {
            Ok(old_reference) => describe_update(&old_reference, rendered),
            Err(_) => "new file".to_string(),
        };
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        rendered.write_wav(&path).unwrap();
        eprintln!("{name}: {change}");
        return;
    }

    let bytes = fs::read(&path).unwrap_or_else(|err| {
        panic!(
            "no reference {}: {err}. Write it with {UPDATE_VARIABLE}=1",
            path.display()
        )
    });
    let expected_bytes = WAV_HEADER_BYTES + rendered.frames() * BYTES_PER_FRAME;
    assert_eq!(
        bytes.len(),
        expected_bytes,
        "{name}: the reference is {} bytes, and a render of {} frames makes a WAV file of \
         {expected_bytes}",
        bytes.len(),
        rendered.frames()
    );
    assert!(
        bytes[..WAV_HEADER_BYTES] == wav_bytes(rendered)[..WAV_HEADER_BYTES],
        "{name}: the header of the reference is not the one a render of this graph gets (format, \
         channels, sample rate or length)"
    );
    let reference = samples_of(&bytes[WAV_HEADER_BYTES..]);

    let mut mismatches = Vec::new();
    for frame in 0..rendered.frames() {
        for channel in 0..CHANNELS {
            let expected = reference[frame * CHANNELS + channel];
            let actual = rendered.channel(channel)[frame];
            let within_tolerance = (actual - expected).abs() <= TOLERANCE;
            if !within_tolerance {
                mismatches.push((frame, channel, expected, actual));
            }
        }
    }
    assert!(
        mismatches.is_empty(),
        "{name}: {} samples are more than {TOLERANCE} from the reference. The first, as \
         (frame, channel, reference, rendered): {:?}. If the change is meant, rewrite the \
         references with {UPDATE_VARIABLE}=1",
        mismatches.len(),
        mismatches[0]
    );
}

/// Fan-in and fan-out: a tone feeds the bus directly and through a gain, a second tone with
/// unequal channels feeds it too, and the bus halves the sum.
fn render_bus_sum() -> Rendered {
    let mut builder = GraphBuilder::new();
    let bus = builder.add(Gain(0.5));
    let low = builder.add(Tone::new(330.0, [0.4, 0.4]));
    let low_halved = builder.add(Gain(0.5));
    let high = builder.add(Tone::new(1_000.0, [0.3, 0.1]));
    builder.connect(low, bus);
    builder.connect(low, low_halved);
    builder.connect(low_halved, bus);
    builder.connect(high, bus);
    let mut graph = builder.compile(bus).unwrap();

    render(&mut graph, Duration::from_millis(40), Script::new()).unwrap()
}

/// A tone under the ceiling through the master bus while the level drops and the master is muted
/// and unmuted. Each change ramps over 10 ms.
fn render_master_level_and_mute() -> Rendered {
    let master = MasterHandle::default();
    let mut builder = GraphBuilder::new();
    let bus = add_master_bus(&mut builder, &master);
    let tone = builder.add(Tone::new(440.0, [0.5, 0.25]));
    builder.connect(tone, bus.input);
    let mut graph = builder.compile(bus.output).unwrap();

    render(
        &mut graph,
        Duration::from_millis(100),
        Script::new()
            .at(Duration::from_millis(10), || master.set_level(0.5))
            .at(Duration::from_millis(40), || master.set_muted(true))
            .at(Duration::from_millis(70), || master.set_muted(false)),
    )
    .unwrap()
}

/// A quiet tone, then a hot one for 30 ms, then quiet again: the limiter's attack, its hold and
/// the start of its release.
fn render_limiter_hot_tone() -> Rendered {
    let master = MasterHandle::default();
    let mut builder = GraphBuilder::new();
    let bus = add_master_bus(&mut builder, &master);
    let quiet = builder.add(Tone::new(220.0, [0.2, 0.2]));
    let hot = builder.add(Tone::new(997.0, [4.0, 2.0]).heard_between(20..50));
    builder.connect(quiet, bus.input);
    builder.connect(hot, bus.input);
    let mut graph = builder.compile(bus.output).unwrap();

    render(&mut graph, Duration::from_millis(120), Script::new()).unwrap()
}

/// Spikes of both polarities over a quiet tone, one just over the ceiling and two close together.
fn render_limiter_transients() -> Rendered {
    let master = MasterHandle::default();
    let mut builder = GraphBuilder::new();
    let bus = add_master_bus(&mut builder, &master);
    let quiet = builder.add(Tone::new(220.0, [0.3, 0.3]));
    let spikes = builder.add(Impulses::new(&[
        (at_millisecond(20), 2.0),
        (at_millisecond(40), -3.0),
        (at_millisecond(60), 0.95),
        (at_millisecond(80), 1.5),
        (at_millisecond(80) + 50, 1.5),
    ]));
    builder.connect(quiet, bus.input);
    builder.connect(spikes, bus.input);
    let mut graph = builder.compile(bus.output).unwrap();

    render(&mut graph, Duration::from_millis(100), Script::new()).unwrap()
}

/// Three sources in a mix, loud enough together to reach the limiter.
fn add_mix(builder: &mut GraphBuilder) -> NodeId {
    let mix = builder.add(Gain(1.0));
    let low = builder.add(Tone::new(330.0, [0.7, 0.7]));
    let low_trimmed = builder.add(Gain(0.8));
    let high = builder.add(Tone::new(1_000.0, [0.6, 0.3]).heard_between(30..120));
    let spikes = builder.add(Impulses::new(&[
        (at_millisecond(10), 1.0),
        (at_millisecond(50), -1.0),
    ]));
    builder.connect(low, mix);
    builder.connect(low, low_trimmed);
    builder.connect(low_trimmed, mix);
    builder.connect(high, mix);
    builder.connect(spikes, mix);
    mix
}

/// The mix through the master bus. The level comes down below the ceiling and goes back, then the
/// master is muted. `tap` hangs off the out.
fn render_master_bus_mix(tap: Option<&TapHandle>) -> Rendered {
    let master = MasterHandle::default();
    let mut builder = GraphBuilder::new();
    let bus = add_master_bus(&mut builder, &master);
    let mix = add_mix(&mut builder);
    builder.connect(mix, bus.input);
    if let Some(tap) = tap {
        builder.tap(bus.output, tap);
    }
    let mut graph = builder.compile(bus.output).unwrap();

    render(
        &mut graph,
        Duration::from_millis(120),
        Script::new()
            .at(Duration::from_millis(60), || master.set_level(0.4))
            .at(Duration::from_millis(90), || master.set_level(1.0))
            .at(Duration::from_millis(105), || master.set_muted(true)),
    )
    .unwrap()
}

/// The same mix and changes on the master and on the monitor, which `outputs` hangs off.
fn render_mix_on_the_master_and_the_monitor(outputs: &TapHandle) -> Rendered {
    let buses = Buses::new(MasterHandle::default());
    let mut builder = GraphBuilder::new();
    let nodes = buses.add_to(&mut builder);
    let mix = add_mix(&mut builder);
    builder.connect(mix, nodes.master.input);
    builder.connect(mix, nodes.monitor.input);
    builder.tap(nodes.monitor.output, outputs);
    let mut graph = builder.compile(nodes.master.output).unwrap();

    render(
        &mut graph,
        Duration::from_millis(120),
        Script::new()
            .at(Duration::from_millis(60), || buses.set_level(0.4))
            .at(Duration::from_millis(90), || buses.set_level(1.0))
            .at(Duration::from_millis(105), || buses.set_muted(true)),
    )
    .unwrap()
}

/// A tone through a gain node, with `script` changing the gain.
fn render_through_gain(gain: &GainHandle, script: Script<'_>) -> Rendered {
    let mut builder = GraphBuilder::new();
    let tone = builder.add(Tone::new(440.0, [0.4, 0.2]));
    let output_node = builder.add(gain.node());
    builder.connect(tone, output_node);
    let mut graph = builder.compile(output_node).unwrap();

    render(&mut graph, Duration::from_millis(100), script).unwrap()
}

/// Down 12 dB, then to silence, then up 6 dB, each with time to settle.
fn render_gain_steps() -> Rendered {
    let gain = GainHandle::default();
    render_through_gain(
        &gain,
        Script::new()
            .at(Duration::from_millis(10), || gain.set_gain_db(-12.0))
            .at(Duration::from_millis(40), || {
                gain.set_gain_db(f32::NEG_INFINITY)
            })
            .at(Duration::from_millis(70), || gain.set_gain_db(6.0)),
    )
}

/// The gain turns around in the middle of a ramp, twice.
fn render_gain_change_during_ramp() -> Rendered {
    let gain = GainHandle::default();
    render_through_gain(
        &gain,
        Script::new()
            .at(Duration::from_millis(16), || {
                gain.set_gain_db(f32::NEG_INFINITY)
            })
            .at(Duration::from_millis(21), || gain.set_gain_db(6.0))
            .at(Duration::from_millis(26), || gain.set_gain_db(-20.0)),
    )
}

/// Three tones, each through its own gain, into a bus with a meter behind it. One of them goes
/// down on the way.
fn render_utility_bus() -> Rendered {
    let mut builder = GraphBuilder::new();
    let bus = builder.add(Bus);
    let meter = add_meter(&mut builder, 1);
    let output_node = builder.add(Bus);
    let gains: [GainHandle; 3] = Default::default();
    let tones = [
        (330.0, [0.4, 0.4], -6.0),
        (1_000.0, [0.3, 0.1], 0.0),
        (2_500.0, [0.1, 0.2], 3.0),
    ];
    for ((frequency, amplitude, gain_db), gain) in tones.into_iter().zip(&gains) {
        let tone = builder.add(Tone::new(frequency, amplitude));
        gain.set_gain_db(gain_db);
        let gain_node = builder.add(gain.node());
        builder.connect(tone, gain_node);
        builder.connect(gain_node, bus);
    }
    builder.connect(bus, meter);
    builder.connect(meter, output_node);
    let mut graph = builder.compile(output_node).unwrap();

    render(
        &mut graph,
        Duration::from_millis(60),
        Script::new().at(Duration::from_millis(30), || gains[1].set_gain_db(-12.0)),
    )
    .unwrap()
}

/// Two tones into a crossfader.
fn crossfader_graph(crossfader: &CrossfaderHandle) -> Graph {
    let mut builder = GraphBuilder::new();
    let output_node = builder.add(crossfader.node());
    let tone_a = builder.add(Tone::new(440.0, [0.4, 0.2]));
    let tone_b = builder.add(Tone::new(1_000.0, [0.1, 0.3]));
    builder.connect_to_input(tone_a, output_node, INPUT_A);
    builder.connect_to_input(tone_b, output_node, INPUT_B);
    builder.compile(output_node).unwrap()
}

/// From A to B along `curve` in 60 ms, scheduled for a frame in the middle of a block.
fn render_scheduled_crossfade(curve: Curve) -> Rendered {
    let crossfader = CrossfaderHandle::default();
    crossfader.set_curve(curve);
    crossfader.set_position(-1.0);
    let (mut scheduler, mut timeline) = timeline(&XrunCounters::default());
    scheduler
        .ramp_at(&crossfader, 1_000, 1.0, Duration::from_millis(60))
        .unwrap();

    render_on_timeline(
        &mut crossfader_graph(&crossfader),
        &mut timeline,
        Duration::from_millis(100),
        Script::new(),
    )
    .unwrap()
}

/// To B, back to A in the middle of that, another curve, and a ramp whose start has passed.
fn render_crossfader_changes() -> Rendered {
    let crossfader = CrossfaderHandle::default();
    let (mut scheduler, mut timeline) = timeline(&XrunCounters::default());

    render_on_timeline(
        &mut crossfader_graph(&crossfader),
        &mut timeline,
        Duration::from_millis(100),
        Script::new()
            .at(Duration::from_millis(10), || crossfader.set_position(1.0))
            .at(Duration::from_millis(16), || crossfader.set_position(-0.5))
            .at(Duration::from_millis(40), || {
                crossfader.set_curve(Curve::Linear)
            })
            .at(Duration::from_millis(60), || {
                let length = Duration::from_millis(20);
                scheduler.ramp_at(&crossfader, 0, 1.0, length).unwrap();
            }),
    )
    .unwrap()
}

/// A tone that goes down for a short sound on the sidechain, stays down for the hold, and goes down
/// again on its way back.
fn render_ducker() -> Rendered {
    let ducker = DuckerHandle::default();
    ducker.set_hold(Duration::from_millis(50));
    ducker.set_release(Duration::from_millis(50));
    let mut builder = GraphBuilder::new();
    let output_node = builder.add(ducker.node());
    let tone = builder.add(Tone::new(440.0, [0.8, 0.4]));
    let voice = builder.add(Tone::new(200.0, [0.0, 0.5]).heard_between(5..10));
    let late_voice = builder.add(Tone::new(200.0, [0.5, 0.0]).heard_between(85..100));
    builder.connect(tone, output_node);
    builder.connect_sidechain(voice, output_node, SIDECHAIN);
    builder.connect_sidechain(late_voice, output_node, SIDECHAIN);
    let mut graph = builder.compile(output_node).unwrap();

    render(&mut graph, Duration::from_millis(100), Script::new()).unwrap()
}

/// A tone in each band. The bands go to the ends of the range one after the other, and all back.
fn render_eq() -> Rendered {
    let eq = EqHandle::default();
    let mut builder = GraphBuilder::new();
    let output_node = builder.add(eq.node());
    for (frequency, amplitude) in [
        (60.0, [0.2, 0.1]),
        (1_000.0, [0.1, 0.1]),
        (12_000.0, [0.1, 0.2]),
    ] {
        let tone = builder.add(Tone::new(frequency, amplitude));
        builder.connect(tone, output_node);
    }
    let mut graph = builder.compile(output_node).unwrap();

    render(
        &mut graph,
        Duration::from_millis(100),
        Script::new()
            .at(Duration::from_millis(10), || {
                eq.set_gain_db(Band::Low, 12.0)
            })
            .at(Duration::from_millis(30), || {
                eq.set_gain_db(Band::Mid, -24.0)
            })
            .at(Duration::from_millis(50), || {
                eq.set_gain_db(Band::High, 6.0)
            })
            .at(Duration::from_millis(75), || {
                for band in [Band::Low, Band::Mid, Band::High] {
                    eq.set_gain_db(band, 0.0);
                }
            }),
    )
    .unwrap()
}

/// A short tone that comes back every 15 ms, and later every 10 ms.
fn render_delay() -> Rendered {
    let delay = DelayHandle::default();
    delay.set_time(Duration::from_millis(15));
    delay.set_feedback(0.7);
    let mut builder = GraphBuilder::new();
    let tone = builder.add(Tone::new(440.0, [0.8, 0.4]).heard_between(0..7));
    let output_node = builder.add(delay.node());
    builder.connect(tone, output_node);
    let mut graph = builder.compile(output_node).unwrap();

    render(
        &mut graph,
        Duration::from_millis(100),
        Script::new()
            .at(Duration::from_millis(50), || {
                delay.set_time(Duration::from_millis(10))
            })
            .at(Duration::from_millis(80), || delay.set_feedback(0.0)),
    )
    .unwrap()
}

/// A loud tone into a fast AGC. The window starts out empty, so the gain stands still at first, then
/// comes up and goes down again. On the way down the target rises.
fn render_agc() -> Rendered {
    let agc = AgcHandle::default();
    agc.set_attack(Duration::from_millis(50));
    agc.set_release(Duration::from_millis(100));
    let mut builder = GraphBuilder::new();
    let tone = builder.add(Tone::new(440.0, [0.8, 0.4]));
    let output_node = builder.add(agc.node());
    builder.connect(tone, output_node);
    let mut graph = builder.compile(output_node).unwrap();

    render(
        &mut graph,
        Duration::from_millis(100),
        Script::new().at(Duration::from_millis(80), || agc.set_target_db(-6.0)),
    )
    .unwrap()
}

fn pipe_graph(port: &OutputPipe) -> Graph {
    let mut builder = GraphBuilder::new();
    let output_node = builder.add(port.node());
    builder.compile(output_node).unwrap()
}

/// Opens a pipe with 20 ms in stock, the least there is.
fn open_pipe(port: &OutputPipe, sample_rate: u32, channels: usize) -> PipeWriter {
    let format = OutputFormat {
        sample_rate,
        channels,
        stock: Duration::from_millis(20),
    };
    port.open(format).unwrap()
}

/// Puts these frames of a 48 kHz tone in stock. All of them have to fit.
fn put_tone(writer: &mut PipeWriter, frequency: f64, frames: Range<u32>) {
    let samples: Vec<f32> = frames
        .map(|frame| (TAU * frequency * f64::from(frame) / f64::from(SAMPLE_RATE)).sin() as f32)
        .flat_map(|sample| [0.4 * sample, 0.2 * sample])
        .collect();
    assert!(writer.try_write(&mut &samples[..]).unwrap(), "no room");
}

/// Starts when the stock is full, runs dry, waits until the stock is full again, and is finished with
/// less than that in stock.
fn render_pipe_that_is_late() -> Rendered {
    let port = Pipes::default().output();
    let writer = RefCell::new(open_pipe(&port, SAMPLE_RATE, CHANNELS));
    let put = |frames| put_tone(&mut writer.borrow_mut(), 440.0, frames);

    render(
        &mut pipe_graph(&port),
        Duration::from_millis(100),
        Script::new()
            .at(Duration::ZERO, || put(0..600))
            .at(Duration::from_millis(10), || put(600..1_200))
            .at(Duration::from_millis(50), || put(1_200..1_700))
            .at(Duration::from_millis(60), || put(1_700..2_200))
            .at(Duration::from_millis(70), || put(2_200..2_500))
            .at(Duration::from_millis(75), || {
                assert!(!writer.borrow_mut().try_finish().unwrap());
            }),
    )
    .unwrap()
}

/// A jump in the sound, a pipe that takes over, and one that stops.
fn render_pipe_changes() -> Rendered {
    let port = Pipes::default().output();
    let first = RefCell::new(open_pipe(&port, SAMPLE_RATE, CHANNELS));
    let second = RefCell::new(None);
    let put = |frequency| put_tone(&mut first.borrow_mut(), frequency, 0..1_100);

    render(
        &mut pipe_graph(&port),
        Duration::from_millis(80),
        Script::new()
            .at(Duration::ZERO, || put(440.0))
            .at(Duration::from_millis(10), || first.borrow_mut().clear())
            .at(Duration::from_millis(20), || put(1_000.0))
            .at(Duration::from_millis(30), || {
                let mut writer = open_pipe(&port, SAMPLE_RATE, CHANNELS);
                put_tone(&mut writer, 330.0, 0..1_100);
                *second.borrow_mut() = Some(writer);
            })
            .at(Duration::from_millis(45), || {
                second.borrow_mut().take();
            }),
    )
    .unwrap()
}

/// 50 ms of a tone at 44.1 kHz, in mono, written while there is room.
fn render_pipe_at_another_rate() -> Rendered {
    let port = Pipes::default().output();
    let mut writer = open_pipe(&port, 44_100, 1);
    let samples: Vec<f32> = (0..2_205)
        .map(|frame| 0.4 * (TAU * 1_000.0 * f64::from(frame) / 44_100.0).cos() as f32)
        .collect();
    let mut rest = &samples[..];
    let feeds = RefCell::new(|| {
        if writer.try_write(&mut rest).unwrap() {
            writer.try_finish().unwrap();
        }
    });
    let script = (0..12).fold(Script::new(), |script, step| {
        script.at(5 * step * Duration::from_millis(1), || feeds.borrow_mut()())
    });

    render(&mut pipe_graph(&port), Duration::from_millis(60), script).unwrap()
}

#[test]
fn a_pipe_that_is_late_and_goes_on_matches_its_golden() {
    assert_matches_golden("pipe_late", &render_pipe_that_is_late());
}

#[test]
fn a_clear_a_take_over_and_a_stop_of_a_pipe_match_their_golden() {
    assert_matches_golden("pipe_changes", &render_pipe_changes());
}

#[test]
fn a_mono_pipe_at_another_rate_matches_its_golden() {
    assert_matches_golden("pipe_44100_mono", &render_pipe_at_another_rate());
}

#[test]
fn the_agc_matches_its_golden() {
    assert_matches_golden("agc", &render_agc());
}

#[test]
fn the_ducker_matches_its_golden() {
    assert_matches_golden("ducker", &render_ducker());
}

#[test]
fn the_eq_matches_its_golden() {
    assert_matches_golden("eq", &render_eq());
}

#[test]
fn the_delay_matches_its_golden() {
    assert_matches_golden("delay", &render_delay());
}

#[test]
fn a_scheduled_crossfade_matches_the_golden_of_its_curve() {
    for (curve, name) in [
        (Curve::Linear, "crossfader_linear"),
        (Curve::EqualPower, "crossfader_equal_power"),
        (Curve::Cut, "crossfader_cut"),
    ] {
        assert_matches_golden(name, &render_scheduled_crossfade(curve));
    }
}

#[test]
fn the_changes_of_a_crossfader_match_their_golden() {
    assert_matches_golden("crossfader_changes", &render_crossfader_changes());
}

#[test]
fn the_steps_of_a_gain_match_their_golden() {
    assert_matches_golden("gain_steps", &render_gain_steps());
}

#[test]
fn a_gain_change_during_a_ramp_matches_its_golden() {
    assert_matches_golden("gain_change_during_ramp", &render_gain_change_during_ramp());
}

#[test]
fn a_bus_of_gains_matches_its_golden() {
    assert_matches_golden("utility_bus", &render_utility_bus());
}

#[test]
fn the_bus_sum_matches_its_golden() {
    assert_matches_golden("bus_sum", &render_bus_sum());
}

#[test]
fn the_master_level_and_mute_match_their_golden() {
    assert_matches_golden("master_level_and_mute", &render_master_level_and_mute());
}

#[test]
fn the_limiter_on_a_hot_tone_matches_its_golden() {
    assert_matches_golden("limiter_hot_tone", &render_limiter_hot_tone());
}

#[test]
fn the_limiter_on_transients_matches_its_golden() {
    assert_matches_golden("limiter_transients", &render_limiter_transients());
}

#[test]
fn the_master_bus_mix_matches_its_golden() {
    assert_matches_golden("master_bus_mix", &render_master_bus_mix(None));
}

#[test]
fn a_tap_on_the_out_changes_no_sample_of_the_master_bus_mix_and_holds_a_copy_of_it() {
    let untapped = render_master_bus_mix(None);
    let (tap, mut reader) = tap_ring(64);

    let tapped = render_master_bus_mix(Some(&tap));

    assert_matches_golden("master_bus_mix", &tapped);
    assert_same_bits(&tapped, &untapped);
    assert_tap_has(&mut reader, &tapped);
}

#[test]
fn the_mix_on_the_master_and_the_monitor_is_on_both_what_it_was_on_the_master_alone() {
    let on_the_master_alone = render_master_bus_mix(None);
    let (outputs, mut heard) = tap_ring(64);

    let streamed = render_mix_on_the_master_and_the_monitor(&outputs);

    assert_matches_golden("master_bus_mix", &streamed);
    assert_same_bits(&streamed, &on_the_master_alone);
    assert_tap_has(&mut heard, &on_the_master_alone);
}

fn assert_same_bits(rendered: &Rendered, expected: &Rendered) {
    for channel in 0..CHANNELS {
        assert_eq!(
            bits(rendered.channel(channel)),
            bits(expected.channel(channel))
        );
    }
}

fn assert_tap_has(reader: &mut TapReader, rendered: &Rendered) {
    let mut copy = [Vec::new(), Vec::new()];
    while let Some(block) = reader.pop() {
        for (samples, block_samples) in copy.iter_mut().zip(block) {
            samples.extend_from_slice(&block_samples);
        }
    }
    assert_eq!(reader.dropped_blocks(), 0);
    for (channel, samples) in copy.iter().enumerate() {
        // The render cuts its last block where the duration ends; the tap holds it whole.
        assert_eq!(
            bits(&samples[..rendered.frames()]),
            bits(rendered.channel(channel))
        );
    }
}
