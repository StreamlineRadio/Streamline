mod stats;

use std::{
    collections::{BTreeSet, HashMap},
    str::FromStr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use cpal::{
    BufferSize, Data, Device, DeviceId, Host, HostId, InputCallbackInfo, OutputCallbackInfo,
    SampleFormat, StreamConfig, SupportedBufferSize, SupportedStreamConfigRange,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};

use stats::{CallbackRecord, Direction, Percentiles};

const USAGE: &str = "usage:
  spk-02-cpal-io hosts
  spk-02-cpal-io list   [--host <id>]
  spk-02-cpal-io output [--host <id>] [--device <device-id>|default] [--rate 48000]
                        [--channels <n>] [--format f32|i16|i32] [--buffer <frames>|default]
                        [--seconds 10] [--timeout-ms <ms>] [--tone-channel <n>]
  spk-02-cpal-io input  (same options as output, without --tone-channel)
  output and input also take --dump <file.csv> to write every callback record.

Output plays silence. --tone-channel writes a -12 dBFS 440 Hz sine into one channel
(f32 only); point it at a virtual sink, never at speakers.
  spk-02-cpal-io watch  [--host <id>] [--seconds 30] [--poll-ms 250] [--fresh-host true]";

const WARMUP_NS: u64 = 500_000_000;
const TONE_HZ: f32 = 440.0;
const TONE_AMPLITUDE: f32 = 0.25;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some((command, rest)) = args.split_first() else {
        eprintln!("{USAGE}");
        std::process::exit(2);
    };
    let outcome = Options::parse(rest).and_then(|options| match command.as_str() {
        "hosts" => list_hosts(),
        "list" => list_devices(&options),
        "output" => run_stream(&options, Direction::Output),
        "input" => run_stream(&options, Direction::Input),
        "watch" => watch_devices(&options),
        _ => Err(USAGE.to_string()),
    });
    if let Err(message) = outcome {
        eprintln!("error: {message}");
        std::process::exit(1);
    }
}

struct Options(HashMap<String, String>);

impl Options {
    fn parse(args: &[String]) -> Result<Self, String> {
        let mut values = HashMap::new();
        let mut remaining = args.iter();
        while let Some(flag) = remaining.next() {
            let key = flag
                .strip_prefix("--")
                .ok_or_else(|| format!("unexpected argument {flag}\n{USAGE}"))?;
            let value = remaining
                .next()
                .ok_or_else(|| format!("--{key} needs a value"))?;
            values.insert(key.to_string(), value.clone());
        }
        Ok(Self(values))
    }

    fn text(&self, key: &str) -> Option<&str> {
        self.0.get(key).map(String::as_str)
    }

    fn number<T: FromStr>(&self, key: &str, default: T) -> Result<T, String> {
        match self.text(key) {
            Some(value) => value
                .parse()
                .map_err(|_| format!("--{key} {value} is not a number")),
            None => Ok(default),
        }
    }
}

fn select_host(options: &Options) -> Result<Host, String> {
    match options.text("host") {
        Some(name) => {
            let host_id = HostId::from_str(name).map_err(|err| err.to_string())?;
            cpal::host_from_id(host_id).map_err(|err| format!("{name}: {err}"))
        }
        None => Ok(cpal::default_host()),
    }
}

fn select_device(options: &Options, direction: Direction) -> Result<(Host, Device), String> {
    match options.text("device") {
        Some(text) if text != "default" => {
            let device_id = DeviceId::from_str(text).map_err(|err| err.to_string())?;
            let host = cpal::host_from_id(device_id.host()).map_err(|err| err.to_string())?;
            let device = host
                .device_by_id(&device_id)
                .ok_or_else(|| format!("no device {text}"))?;
            Ok((host, device))
        }
        _ => {
            let host = select_host(options)?;
            let device = match direction {
                Direction::Output => host.default_output_device(),
                Direction::Input => host.default_input_device(),
            }
            .ok_or("host has no default device")?;
            Ok((host, device))
        }
    }
}

fn list_hosts() -> Result<(), String> {
    for host_id in cpal::available_hosts() {
        println!("{host_id}");
    }
    Ok(())
}

fn list_devices(options: &Options) -> Result<(), String> {
    let host_ids = match options.text("host") {
        Some(name) => vec![HostId::from_str(name).map_err(|err| err.to_string())?],
        None => cpal::available_hosts(),
    };
    for host_id in host_ids {
        let host = cpal::host_from_id(host_id).map_err(|err| err.to_string())?;
        let started = Instant::now();
        let devices: Vec<Device> = host.devices().map_err(|err| err.to_string())?.collect();
        println!(
            "## host {host_id}: {} devices, enumerated in {:.1} ms",
            devices.len(),
            started.elapsed().as_secs_f64() * 1e3
        );
        for device in devices {
            print_device(&device);
        }
    }
    Ok(())
}

fn print_device(device: &Device) {
    let device_id = device
        .id()
        .map_or_else(|err| format!("<{err}>"), |id| id.to_string());
    println!("\n### {device_id}");
    match device.description() {
        Ok(description) => {
            println!("name: {}", description.name());
            println!(
                "type: {:?} / {:?}, driver: {:?}",
                description.device_type(),
                description.interface_type(),
                description.driver()
            );
            for line in description.extended() {
                println!("extended: {line}");
            }
        }
        Err(err) => println!("description: <{err}>"),
    }
    match device.default_output_config() {
        Ok(config) => println!(
            "default output: {} ch, {} Hz, {}, buffer {}",
            config.channels(),
            config.sample_rate(),
            config.sample_format(),
            describe_buffer_range(config.buffer_size())
        ),
        Err(err) => println!("default output: <{:?}: {err}>", err.kind()),
    }
    match device.default_input_config() {
        Ok(config) => println!(
            "default input: {} ch, {} Hz, {}, buffer {}",
            config.channels(),
            config.sample_rate(),
            config.sample_format(),
            describe_buffer_range(config.buffer_size())
        ),
        Err(err) => println!("default input: <{:?}: {err}>", err.kind()),
    }
    match device.supported_output_configs() {
        Ok(ranges) => println!("output ranges: {}", describe_ranges(ranges.collect())),
        Err(err) => println!("output ranges: <{:?}: {err}>", err.kind()),
    }
    match device.supported_input_configs() {
        Ok(ranges) => println!("input ranges: {}", describe_ranges(ranges.collect())),
        Err(err) => println!("input ranges: <{:?}: {err}>", err.kind()),
    }
}

fn describe_buffer_range(buffer_size: &SupportedBufferSize) -> String {
    match buffer_size {
        SupportedBufferSize::Range { min, max } => format!("{min}..={max}"),
        SupportedBufferSize::Unknown => "unknown".to_string(),
    }
}

/// Collapses the config ranges into channel sets per format, rate and buffer range, so a
/// device with 32 channel counts prints on one line.
fn describe_ranges(ranges: Vec<SupportedStreamConfigRange>) -> String {
    let mut groups: Vec<(String, BTreeSet<u16>)> = Vec::new();
    for range in &ranges {
        let key = format!(
            "{} {}-{} Hz buffer {}",
            range.sample_format(),
            range.min_sample_rate(),
            range.max_sample_rate(),
            describe_buffer_range(range.buffer_size())
        );
        match groups.iter_mut().find(|(existing, _)| *existing == key) {
            Some((_, channels)) => {
                channels.insert(range.channels());
            }
            None => groups.push((key, BTreeSet::from([range.channels()]))),
        }
    }
    if groups.is_empty() {
        return "none".to_string();
    }
    groups
        .into_iter()
        .map(|(key, channels)| {
            let first = channels.first().copied().unwrap_or_default();
            let last = channels.last().copied().unwrap_or_default();
            if channels.len() == usize::from(last - first) + 1 && first != last {
                format!("[{key} ch {first}..={last}]")
            } else {
                let list: Vec<String> = channels.iter().map(u16::to_string).collect();
                format!("[{key} ch {}]", list.join(","))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

struct Recorder {
    origin: Instant,
    sender: mpsc::SyncSender<CallbackRecord>,
    dropped: Arc<AtomicU64>,
}

impl Recorder {
    fn record(&self, frames: u32, callback_ns: u128, device_ns: u128) {
        let record = CallbackRecord {
            frames,
            callback_ns: callback_ns as u64,
            device_ns: device_ns as u64,
            wall_ns: self.origin.elapsed().as_nanos() as u64,
        };
        if self.sender.try_send(record).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Per-channel absolute peak, kept as f32 bits: for non-negative floats the bit patterns
/// order the same way as the values, so `fetch_max` works.
fn track_peaks(data: &Data, channels: usize, peaks: &[AtomicU32]) {
    fn update<T: Copy>(samples: &[T], channels: usize, peaks: &[AtomicU32], scale: fn(T) -> f32) {
        for frame in samples.chunks_exact(channels) {
            for (channel, sample) in frame.iter().enumerate() {
                peaks[channel].fetch_max(scale(*sample).abs().to_bits(), Ordering::Relaxed);
            }
        }
    }
    match data.sample_format() {
        SampleFormat::F32 => {
            if let Some(samples) = data.as_slice::<f32>() {
                update(samples, channels, peaks, |sample| sample);
            }
        }
        SampleFormat::I16 => {
            if let Some(samples) = data.as_slice::<i16>() {
                update(samples, channels, peaks, |sample| {
                    f32::from(sample) / 32_768.0
                });
            }
        }
        SampleFormat::I32 => {
            if let Some(samples) = data.as_slice::<i32>() {
                update(samples, channels, peaks, |sample| {
                    sample as f32 / 2_147_483_648.0
                });
            }
        }
        _ => {}
    }
}

fn run_stream(options: &Options, direction: Direction) -> Result<(), String> {
    let (host, device) = select_device(options, direction)?;
    let default_config = match direction {
        Direction::Output => device.default_output_config(),
        Direction::Input => device.default_input_config(),
    }
    .map_err(|err| format!("default config: {:?}: {err}", err.kind()))?;

    let sample_rate: u32 = options.number("rate", 48_000)?;
    let channels: u16 = options.number("channels", default_config.channels())?;
    let sample_format = match options.text("format") {
        Some("f32") => SampleFormat::F32,
        Some("i16") => SampleFormat::I16,
        Some("i32") => SampleFormat::I32,
        Some(other) => return Err(format!("unsupported --format {other}")),
        None => default_config.sample_format(),
    };
    let buffer_size = match options.text("buffer") {
        None | Some("default") => BufferSize::Default,
        Some(frames) => BufferSize::Fixed(
            frames
                .parse()
                .map_err(|_| format!("--buffer {frames} is not a number"))?,
        ),
    };
    let seconds: f64 = options.number("seconds", 10.0)?;
    let timeout = match options.text("timeout-ms") {
        Some(_) => Some(Duration::from_millis(options.number("timeout-ms", 0)?)),
        None => None,
    };
    let config = StreamConfig {
        channels,
        sample_rate,
        buffer_size,
    };

    let device_id = device
        .id()
        .map_or_else(|err| format!("<{err}>"), |id| id.to_string());
    println!("host: {}", host.id());
    println!("device: {device_id}");
    println!(
        "default config: {} ch, {} Hz, {}",
        default_config.channels(),
        default_config.sample_rate(),
        default_config.sample_format()
    );
    println!(
        "requested: {:?} {channels} ch, {sample_rate} Hz, {sample_format}, buffer {buffer_size:?}",
        direction
    );

    let capacity = (seconds * f64::from(sample_rate) / 8.0) as usize + 1_024;
    let (sender, receiver) = mpsc::sync_channel(capacity);
    let dropped = Arc::new(AtomicU64::new(0));
    let errors: Arc<Mutex<Vec<(u64, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let peaks: Arc<Vec<AtomicU32>> = Arc::new((0..channels).map(|_| AtomicU32::new(0)).collect());
    let origin = Instant::now();
    let recorder = Recorder {
        origin,
        sender,
        dropped: dropped.clone(),
    };
    let error_log = errors.clone();
    let error_callback = move |err: cpal::Error| {
        let wall_ns = origin.elapsed().as_nanos() as u64;
        if let Ok(mut log) = error_log.lock() {
            log.push((wall_ns, format!("{:?}: {err}", err.kind())));
        }
    };
    let channel_count = usize::from(channels);
    let tone_channel = match options.text("tone-channel") {
        Some(_) => {
            let channel: usize = options.number("tone-channel", 0)?;
            if channel == 0 || channel > channel_count || sample_format != SampleFormat::F32 {
                return Err("--tone-channel needs 1..=channels and --format f32".to_string());
            }
            Some(channel - 1)
        }
        None => None,
    };
    let phase_step = std::f32::consts::TAU * TONE_HZ / sample_rate as f32;
    let mut phase = 0.0_f32;

    let stream = match direction {
        Direction::Output => device.build_output_stream_raw(
            config,
            sample_format,
            move |data: &mut Data, info: &OutputCallbackInfo| {
                if let (Some(channel), Some(samples)) = (tone_channel, data.as_slice_mut::<f32>()) {
                    for frame in samples.chunks_exact_mut(channel_count) {
                        frame[channel] = TONE_AMPLITUDE * phase.sin();
                        phase = (phase + phase_step) % std::f32::consts::TAU;
                    }
                }
                let timestamp = info.timestamp();
                recorder.record(
                    (data.len() / channel_count) as u32,
                    timestamp.callback.as_nanos(),
                    timestamp.playback.as_nanos(),
                );
            },
            error_callback,
            timeout,
        ),
        Direction::Input => {
            let peaks = peaks.clone();
            device.build_input_stream_raw(
                config,
                sample_format,
                move |data: &Data, info: &InputCallbackInfo| {
                    let timestamp = info.timestamp();
                    track_peaks(data, channel_count, &peaks);
                    recorder.record(
                        (data.len() / channel_count) as u32,
                        timestamp.callback.as_nanos(),
                        timestamp.capture.as_nanos(),
                    );
                },
                error_callback,
                timeout,
            )
        }
    }
    .map_err(|err| format!("build: {:?}: {err}", err.kind()))?;
    let build_ms = origin.elapsed().as_secs_f64() * 1e3;
    let reported_buffer = stream.buffer_size().map_or_else(
        |err| format!("<{:?}>", err.kind()),
        |frames| frames.to_string(),
    );

    let play_ns = origin.elapsed().as_nanos() as u64;
    stream
        .play()
        .map_err(|err| format!("play: {:?}: {err}", err.kind()))?;
    std::thread::sleep(Duration::from_secs_f64(seconds));
    let end_ns = origin.elapsed().as_nanos() as u64;
    drop(stream);

    let records: Vec<CallbackRecord> = receiver.try_iter().collect();
    let summary = stats::summarize(&records, direction, sample_rate, WARMUP_NS);
    if let Some(path) = options.text("dump") {
        let mut csv = String::from("frames,callback_ns,device_ns,wall_ns\n");
        for record in &records {
            csv.push_str(&format!(
                "{},{},{},{}\n",
                record.frames, record.callback_ns, record.device_ns, record.wall_ns
            ));
        }
        std::fs::write(path, csv).map_err(|err| format!("--dump {path}: {err}"))?;
    }

    println!("build: {build_ms:.1} ms");
    println!("stream.buffer_size(): {reported_buffer}");
    println!("callbacks: {}", summary.callbacks);
    let sizes: Vec<String> = summary
        .frame_sizes
        .iter()
        .map(|(frames, count)| format!("{frames}x{count}"))
        .collect();
    println!("frames per callback: {}", sizes.join(" "));
    if let Some(first) = records.first() {
        println!(
            "first callback after play(): {:.1} ms",
            (first.wall_ns.saturating_sub(play_ns)) as f64 / 1e6
        );
    }
    if let Some(last) = records.last() {
        println!(
            "last callback before end: {:.1} ms",
            (end_ns.saturating_sub(last.wall_ns)) as f64 / 1e6
        );
    }
    println!("interval ms: {}", describe(summary.interval_ms));
    let latency_label = match direction {
        Direction::Output => "playback - callback ms",
        Direction::Input => "callback - capture ms",
    };
    println!("{latency_label}: {}", describe(summary.latency_ms));
    match summary.rate_ppm {
        Some(ppm) => println!("device rate vs stream clock: {ppm:+.1} ppm"),
        None => println!("device rate vs stream clock: n/a"),
    }
    if direction == Direction::Input {
        let levels: Vec<String> = peaks
            .iter()
            .map(|peak| {
                let value = f32::from_bits(peak.load(Ordering::Relaxed));
                if value > 0.0 {
                    format!("{:.1}", 20.0 * value.log10())
                } else {
                    "-inf".to_string()
                }
            })
            .collect();
        println!("peak dBFS per channel: {}", levels.join(" "));
    }
    println!("records dropped: {}", dropped.load(Ordering::Relaxed));
    let errors = errors.lock().map_err(|_| "error log poisoned")?;
    if errors.is_empty() {
        println!("errors: none");
    }
    let mut grouped: Vec<(&str, u64, u64, usize)> = Vec::new();
    for (wall_ns, message) in errors.iter() {
        match grouped
            .iter_mut()
            .find(|(existing, ..)| existing == message)
        {
            Some((_, _, last_ns, count)) => {
                *last_ns = *wall_ns;
                *count += 1;
            }
            None => grouped.push((message, *wall_ns, *wall_ns, 1)),
        }
    }
    for (message, first_ns, last_ns, count) in grouped {
        println!(
            "error x{count} from {:.1} to {:.1} ms: {message}",
            first_ns as f64 / 1e6,
            last_ns as f64 / 1e6
        );
    }
    Ok(())
}

fn describe(percentiles: Option<Percentiles>) -> String {
    match percentiles {
        Some(values) => format!(
            "min {:.2} p50 {:.2} p99 {:.2} max {:.2}",
            values.min, values.p50, values.p99, values.max
        ),
        None => "n/a".to_string(),
    }
}

fn device_ids(host: &Host) -> Result<BTreeSet<String>, String> {
    let devices = host.devices().map_err(|err| err.to_string())?;
    Ok(devices
        .map(|device| {
            device
                .id()
                .map_or_else(|err| format!("<{err}>"), |id| id.to_string())
        })
        .collect())
}

fn watch_devices(options: &Options) -> Result<(), String> {
    let host = select_host(options)?;
    let seconds: f64 = options.number("seconds", 30.0)?;
    let poll = Duration::from_millis(options.number("poll-ms", 250)?);
    let origin = Instant::now();
    let fresh_host = options.text("fresh-host") == Some("true");
    let mut known = device_ids(&host)?;
    let mut slowest = Duration::ZERO;
    println!(
        "host: {}, {} devices at start, fresh host per poll: {fresh_host}",
        host.id(),
        known.len()
    );
    while origin.elapsed().as_secs_f64() < seconds {
        std::thread::sleep(poll);
        let started = Instant::now();
        let current = if fresh_host {
            let polled_host = cpal::host_from_id(host.id()).map_err(|err| err.to_string())?;
            device_ids(&polled_host)?
        } else {
            device_ids(&host)?
        };
        slowest = slowest.max(started.elapsed());
        let at_ms = origin.elapsed().as_secs_f64() * 1e3;
        for added in current.difference(&known) {
            println!("{at_ms:.0} ms added: {added}");
        }
        for removed in known.difference(&current) {
            println!("{at_ms:.0} ms removed: {removed}");
        }
        known = current;
    }
    println!("slowest enumeration: {:.1} ms", slowest.as_secs_f64() * 1e3);
    Ok(())
}
