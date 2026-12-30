//! Real input devices. Ignored by default, and CI's `--ignored` run skips the names that start with
//! `real_device`, like those of `device_output.rs`. Run them by hand:
//!
//! ```sh
//! cargo test -p streamline-audio --test device_input -- --ignored --nocapture --test-threads=1
//! ```
//!
//! No test picks a microphone itself: only the one whose id is in `STREAMLINE_TEST_INPUT_DEVICE`
//! opens. The first test prints the ids, and opens nothing. `STREAMLINE_TEST_AUDIO_HOST` picks
//! another host than cpal's first: `pipewire`, `pulseaudio` or `alsa`.

use std::thread;
use std::time::{Duration, Instant};

use streamline_audio::backend::Backend;
use streamline_audio::clock::ClockState;
use streamline_audio::device_list::list_devices;
use streamline_audio::input::{DeviceInput, find_input};
use streamline_audio::xruns::XrunCounters;
use streamline_core::settings::AudioHost;

const DEVICE_ENV: &str = "STREAMLINE_TEST_INPUT_DEVICE";
const HOST_ENV: &str = "STREAMLINE_TEST_AUDIO_HOST";

fn chosen_host() -> AudioHost {
    std::env::var(HOST_ENV)
        .ok()
        .filter(|host| !host.is_empty())
        .map_or(AudioHost::Auto, |host| host.parse().unwrap())
}

#[test]
#[ignore = "needs an audio device: run with --ignored --nocapture"]
fn real_device_list_has_inputs_and_at_most_one_default() {
    let inputs = list_devices(Backend::Device, chosen_host()).unwrap().inputs;
    for input in &inputs {
        println!(
            "{}  {:?}  {:?} channels{}",
            input.id,
            input.name,
            input.channels,
            if input.is_default { "  (default)" } else { "" }
        );
    }

    assert!(!inputs.is_empty(), "no input devices");
    assert!(inputs.iter().filter(|input| input.is_default).count() <= 1);
}

#[test]
#[ignore = "opens the microphone in STREAMLINE_TEST_INPUT_DEVICE: run with --ignored --nocapture"]
fn real_device_records_every_channel_for_two_seconds() {
    const RECORDED: Duration = Duration::from_secs(2);
    let device_id = std::env::var(DEVICE_ENV).expect("the id of an input in the variable");
    let clock = ClockState::new();
    let xruns = XrunCounters::default();
    let found = find_input(Backend::Device, chosen_host(), Some(&device_id)).unwrap();

    let (input, mut reader) = DeviceInput::open(found, 256, clock.clone(), &xruns).unwrap();
    let mut peaks = vec![0.0_f32; reader.channels()];
    let mut samples = vec![0.0; 1024 * reader.channels()];
    let mut frames = 0;
    let started = Instant::now();
    while started.elapsed() < RECORDED {
        let read = reader.read(&mut samples);
        frames += read;
        for frame in samples.chunks(peaks.len()).take(read) {
            for (peak, sample) in peaks.iter_mut().zip(frame) {
                *peak = peak.max(sample.abs());
            }
        }
        thread::sleep(Duration::from_millis(10));
    }
    println!(
        "{}: {frames} frames at {} Hz, buffer {:?}, dropped {}, peak of each channel {peaks:?}",
        input.device_name(),
        reader.sample_rate(),
        input.buffer_frames(),
        input.dropped_frames()
    );

    assert!(!input.is_lost());
    // A device that was suspended takes a while to start.
    assert!(
        frames as f64 > f64::from(reader.sample_rate()),
        "{frames} frames"
    );
    assert!(clock.frames_consumed() > 0);
}
