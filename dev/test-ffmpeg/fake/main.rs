//! Stands in for the FFmpeg that encodes AAC. It takes the same arguments and writes frames of the
//! same length, but there is no sound in them.
//!
//! It finds what to do in the file `script` in its working folder: a line for each time it starts,
//! and the last line for all the times after that. What it was started with goes to `start-<n>`.
//! `streamline_test_ffmpeg::Fake` has what the lines can say.

use std::env;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Write};
use std::mem;
use std::process;
use std::thread;
use std::time::Duration;

const FRAME_SAMPLES: usize = 1_024;
const SAMPLE_RATES: [u32; 8] = [
    96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050,
];
/// It never outlives a test for longer than this, whatever goes wrong.
const LIFETIME: Duration = Duration::from_secs(60);

fn main() {
    thread::spawn(|| {
        thread::sleep(LIFETIME);
        process::exit(99);
    });
    // First, so it leaves nothing in a folder that isn't its own.
    let script = fs::read_to_string("script").expect("there is a script");
    let start = write_start();
    let line = script.lines().nth(start).or(script.lines().last());
    let line = line.expect("the script has a line");
    let (action, number) = line.split_once(' ').unwrap_or((line, "0"));
    let number: u64 = number.parse().expect("a number of frames");

    match action {
        "encode" => encode(u64::MAX),
        "encode-slowly" => encode_slowly(u64::MAX, Duration::from_millis(2)),
        "crash-after" => {
            encode(number);
            // Half a frame, like a program that is killed while it writes.
            write_out(&Encoder::from_arguments().frame(0, 0.0)[..20]);
            eprintln!("something broke\nin the encoder");
            process::exit(3);
        }
        "hang-after" => {
            encode(number);
            hang();
        }
        "never-ends" => {
            encode(u64::MAX);
            hang();
        }
        "ends-after" => encode(number),
        "chatty" => {
            // More than any pipe holds.
            for _ in 0..20_000 {
                eprintln!("a line that says that something is a bit strange here");
            }
            encode(u64::MAX);
        }
        "garbage" => {
            write_out(b"this is no AAC at all, but it does look like something");
            hang();
        }
        "floods" => {
            let frame = Encoder::from_arguments().frame(0, 0.0);
            loop {
                write_out(&frame);
            }
        }
        _ => panic!("unknown action {action}"),
    }
}

/// Returns how many times it started before.
fn write_start() -> usize {
    for start in 0.. {
        // The number is taken as long as this file is there, and it stays.
        match File::create_new(format!("start-{start}.new")) {
            Ok(mut file) => {
                let running = File::create(format!("start-{start}.running")).unwrap();
                running.try_lock().unwrap();
                // So the system lets go of the lock when the process ends, and not before.
                mem::forget(running);
                writeln!(file, "{}", env::current_dir().unwrap().display()).unwrap();
                writeln!(file, "{}", open_files().join(" ")).unwrap();
                let names: Vec<String> = env::vars().map(|(name, _)| name).collect();
                writeln!(file, "{}", names.join(" ")).unwrap();
                let arguments: Vec<String> = env::args().skip(1).collect();
                writeln!(file, "{}", arguments.join(" ")).unwrap();
                drop(file);
                // So nobody reads half of it.
                fs::hard_link(format!("start-{start}.new"), format!("start-{start}")).unwrap();
                return start;
            }
            Err(err) if err.kind() == ErrorKind::AlreadyExists => {}
            Err(err) => panic!("{err}"),
        }
    }
    unreachable!("it returns from the loop");
}

/// What it has open besides stdin, stdout and stderr.
fn open_files() -> Vec<String> {
    let Ok(entries) = fs::read_dir("/proc/self/fd") else {
        return Vec::new();
    };
    entries
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let number: u32 = entry.file_name().to_str()?.parse().ok()?;
            let target = fs::read_link(entry.path()).ok()?.display().to_string();
            // The folder that is being read, and the file that this goes to.
            let is_its_own = target.starts_with("/proc/") || target.contains("start-");
            (number > 2 && !is_its_own).then_some(target)
        })
        .collect()
}

fn hang() -> ! {
    loop {
        thread::park();
    }
}

fn write_out(bytes: &[u8]) {
    let mut stdout = io::stdout().lock();
    // The app is gone, or doesn't want any more.
    if stdout.write_all(bytes).and_then(|()| stdout.flush()).is_err() {
        process::exit(1);
    }
}

/// Encodes until the end of stdin, or until it wrote `most` frames.
fn encode(most: u64) {
    encode_slowly(most, Duration::ZERO);
}

/// Takes `pause` for every frame.
fn encode_slowly(most: u64, pause: Duration) {
    let encoder = Encoder::from_arguments();
    let mut stdin = io::stdin().lock();
    let mut pcm = vec![0; FRAME_SAMPLES * encoder.channels * 4];
    // Like the real one, which has one frame more than the audio that goes in.
    let mut number = 0;
    let mut peak = 0.0;
    while number < most {
        write_out(&encoder.frame(number, peak));
        number += 1;
        let mut filled = 0;
        while filled < pcm.len() {
            let count = stdin.read(&mut pcm[filled..]).unwrap();
            if count == 0 {
                break;
            }
            filled += count;
        }
        thread::sleep(pause);
        if filled == 0 {
            return;
        }
        peak = pcm[..filled]
            .as_chunks()
            .0
            .iter()
            .map(|sample| f32::from_le_bytes(*sample))
            .fold(0.0, |peak: f32, sample| {
                if !sample.is_finite() {
                    eprintln!("Input contains (near) NaN/+-Inf");
                    process::exit(234);
                }
                peak.max(sample.abs())
            });
    }
}

struct Encoder {
    sample_rate: u32,
    channels: usize,
    bits_per_second: u32,
}

impl Encoder {
    fn from_arguments() -> Self {
        let value = |name: &str| {
            let mut arguments = env::args().skip_while(|argument| argument != name);
            arguments.nth(1).unwrap_or_else(|| panic!("no {name}"))
        };
        Encoder {
            sample_rate: value("-ar").parse().unwrap(),
            channels: value("-ac").parse().unwrap(),
            bits_per_second: value("-b:a").replace('k', "000").parse().unwrap(),
        }
    }

    /// A header of ADTS, the number of the frame and the peak of its audio, and zeros up to the
    /// length that a frame has at this bitrate.
    fn frame(&self, number: u64, peak: f32) -> Vec<u8> {
        let bytes_per_second = self.bits_per_second as usize / 8;
        let length = bytes_per_second * FRAME_SAMPLES / self.sample_rate as usize;
        let rate_index = SAMPLE_RATES
            .iter()
            .position(|rate| *rate == self.sample_rate)
            .expect("a sample rate of AAC") as u8;
        let mut frame = vec![
            0xFF,
            0xF1,
            1 << 6 | rate_index << 2,
            (self.channels as u8) << 6 | (length >> 11) as u8,
            (length >> 3) as u8,
            (length << 5) as u8 | 0x1F,
            0xFC,
        ];
        frame.extend((number as u32).to_le_bytes());
        frame.extend(peak.to_le_bytes());
        frame.resize(length, 0);
        frame
    }
}
