//! What happens around the program, with one that crashes and hangs on demand.

use std::env;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use streamline_encode::{
    AacCodec, AacError, AacProgram, Codec, CodecError, EncoderState, EncoderStatus, PcmFormat,
};
use streamline_test_ffmpeg::{Fake, fake_frames};
use tokio::runtime::Runtime;

use crate::support::{Playing, STEREO_48_KHZ, eventually, tone};

const SECOND: Duration = Duration::from_secs(1);

fn aac_error(status: &EncoderStatus) -> &AacError {
    match &status.last_error {
        Some(CodecError::Aac(error)) => error,
        other => panic!("{other:?}"),
    }
}

/// The frames in the output, as the number of each. Fails when anything else is in there.
fn numbers(bytes: &[u8]) -> Vec<u32> {
    fake_frames(bytes)
        .iter()
        .map(|frame| frame.number)
        .collect()
}

#[test]
fn all_of_the_audio_comes_out_at_a_stop() {
    let fake = Fake::new(&["encode"]);
    let mut playing = Playing::start(&fake.path());
    // Not a whole number of anything.
    playing.push(&tone(0, 70_003, 0.25));

    let stopped = playing.stop();

    let expected = 70_003_u32.div_ceil(1_024) + 1;
    assert_eq!(numbers(&stopped.bytes), Vec::from_iter(0..expected));
    assert_eq!(stopped.status.state, EncoderState::Stopped);
    assert_eq!(stopped.status.last_error, None);
    assert_eq!(stopped.status.dropouts.pcm, 0);
    assert_eq!(stopped.status.seconds_encoded, 70_003.0 / 48_000.0);
    assert!(!fake.starts()[0].is_running());
}

#[test]
fn the_program_gets_nothing_of_the_app_but_its_arguments() {
    let fake = Fake::new(&["encode"]);
    #[cfg(target_os = "linux")]
    let inheritable = inheritable_file();
    let format = PcmFormat {
        sample_rate: 44_100,
        channels: 1,
    };
    let mut playing = Playing::start_in(&fake.path(), 96, format);
    playing.push(&tone(0, 48_000, 0.25));
    playing.stop();
    #[cfg(target_os = "linux")]
    drop(inheritable);

    let start = &fake.starts()[0];
    assert_eq!(
        start.arguments,
        "-hide_banner -nostdin -loglevel error -probesize 32 -f f32le -ar 44100 -ac 1 -i pipe:0 \
         -c:a aac -b:a 96k -f adts pipe:1"
    );
    // macOS adds one of its own to every process.
    let environment: Vec<&String> = start
        .environment
        .iter()
        .filter(|name| !name.starts_with("__CF"))
        .collect();
    assert!(environment.is_empty(), "{environment:?}");
    assert_eq!(start.open_files, [""; 0]);
    assert_eq!(
        fs::canonicalize(&start.working_folder).unwrap(),
        fs::canonicalize(fake.path().parent().unwrap()).unwrap()
    );
}

/// A file that a process inherits, as a library in the app could open one.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn inheritable_file() -> std::os::fd::OwnedFd {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

    let file = fs::File::open("/dev/null").unwrap();
    // SAFETY: the file is open. The copy is new, so nothing else closes it.
    unsafe {
        let copy = libc::dup(file.as_raw_fd());
        assert!(copy > 2);
        OwnedFd::from_raw_fd(copy)
    }
}

#[test]
fn after_a_crash_the_next_program_goes_on_with_whole_frames() {
    let fake = Fake::new(&["crash-after 40", "encode"]);
    let mut playing = Playing::start(&fake.path());
    playing.play_until("the second one encodes", |playing| {
        numbers(&playing.bytes).len() > 100
    });
    assert_eq!(playing.state(), Some(EncoderState::Running));
    let stopped = playing.stop();

    let numbers = numbers(&stopped.bytes);
    let after_the_crash = numbers.len() as u32 - 40;
    assert_eq!(
        numbers,
        Vec::from_iter((0..40).chain(0..after_the_crash)),
        "every frame once, and half a frame nowhere"
    );
    let AacError::Ended(text) = aac_error(&stopped.status) else {
        panic!("{:?}", stopped.status);
    };
    assert!(text.contains('3'), "the exit status: {text}");
    assert!(text.ends_with("something broke in the encoder"), "{text}");

    // What isn't in the frames is counted.
    let lost = stopped.status.dropouts.pcm;
    assert!((1..96_000).contains(&lost), "{lost}");
    let audio_out = (39 + u64::from(after_the_crash) - 1) * 1_024;
    let audio_in = stopped.frames_in as u64;
    assert!(
        (audio_out + lost).abs_diff(audio_in) <= 1_024,
        "{audio_in} went in, {audio_out} came out and {lost} was lost"
    );
    let encoded = (stopped.status.seconds_encoded * 48_000.0).round() as u64;
    assert_eq!(encoded + lost, audio_in);
}

#[test]
fn a_program_that_hangs_is_replaced() {
    let fake = Fake::new(&["hang-after 40", "encode"]);
    let mut playing = Playing::start(&fake.path());
    playing.play_until("the second one encodes", |playing| {
        numbers(&playing.bytes).len() > 60
    });

    let starts = fake.starts();
    assert_eq!(starts.len(), 2);
    eventually("the first one ends", || !starts[0].is_running());
    let stopped = playing.stop();
    assert_eq!(aac_error(&stopped.status), &AacError::Hung);
    let numbers = numbers(&stopped.bytes);
    assert_eq!(numbers[..40], Vec::from_iter(0..40));
    assert_eq!(numbers[40..45], [0, 1, 2, 3, 4]);
    // It hung for 5 seconds. The newest 2 were still in the ring.
    let lost_seconds = stopped.status.dropouts.pcm as f64 / 48_000.0;
    assert!((2.0..20.0).contains(&lost_seconds), "{lost_seconds}");
}

#[test]
fn a_program_that_waits_for_audio_does_not_hang() {
    let fake = Fake::new(&["encode-slowly"]);
    let mut playing = Playing::start(&fake.path());
    playing.play_for(SECOND);
    thread::sleep(6 * SECOND);
    // Much at once, while its last frame is long ago.
    playing.push(&tone(0, 48_000, 0.25));
    playing.play_for(SECOND);

    let stopped = playing.stop();
    assert_eq!(stopped.status.last_error, None);
    assert_eq!(fake.starts().len(), 1);
}

/// The tries come after 0, 1, 2, 4, 8 and 8 seconds.
#[test]
fn a_program_that_keeps_crashing_gets_another_try_until_it_works() {
    const CRASHES: usize = 6;
    let mut script = ["crash-after 0"; CRASHES + 1];
    script[CRASHES] = "encode";
    let fake = Fake::new(&script);
    let mut playing = Playing::start(&fake.path());
    playing.play_until("the first crash", |playing| {
        playing.state() == Some(EncoderState::Recovering)
    });

    let started_at = Instant::now();
    playing.play_until("it works", |playing| {
        let is_recovering = playing.state() == Some(EncoderState::Recovering);
        assert!(
            is_recovering || !playing.bytes.is_empty(),
            "{:?}",
            playing.status
        );
        !is_recovering
    });
    let took = started_at.elapsed();
    assert!(took > 22 * SECOND, "{took:?}");
    assert_eq!(playing.state(), Some(EncoderState::Running));
    let starts = fake.starts();
    assert_eq!(starts.len(), CRASHES + 1);
    assert_eq!(starts.iter().filter(|start| start.is_running()).count(), 1);

    let stopped = playing.stop();
    assert!(matches!(aac_error(&stopped.status), AacError::Ended(_)));
    assert_eq!(numbers(&stopped.bytes)[..3], [0, 1, 2]);
}

#[test]
fn a_stop_does_not_wait_for_the_next_try() {
    let fake = Fake::new(&["crash-after 0"]);
    let mut playing = Playing::start(&fake.path());
    // Now it waits for 4 seconds.
    playing.play_until("the fourth start", |_| fake.starts().len() == 4);
    playing.play_for(SECOND);

    let stopped = playing.stop();

    assert!(stopped.took < SECOND, "{:?}", stopped.took);
    assert_eq!(stopped.status.state, EncoderState::Stopped);
    assert_eq!(fake.starts().len(), 4);
    let lost_seconds = stopped.status.dropouts.pcm as f64 / 48_000.0;
    let played_seconds = stopped.frames_in as f64 / 48_000.0;
    assert_eq!(lost_seconds, played_seconds, "all of it is counted");
}

#[test]
fn a_program_that_is_gone_after_a_crash_stops_the_encoder() {
    let fake = Fake::new(&["crash-after 0"]);
    let mut playing = Playing::start(&fake.path());
    playing.play_until("the first crash", |playing| {
        playing.state() == Some(EncoderState::Recovering)
    });

    // Windows refuses it while the program runs.
    playing.play_until("it is gone", |_| fs::remove_file(fake.path()).is_ok());
    playing.play_until("the encoder stops", |playing| {
        playing.state() == Some(EncoderState::Failed)
    });

    let status = playing.status.as_ref().unwrap();
    assert_eq!(aac_error(status), &AacError::Missing(fake.path()));
}

#[test]
fn a_program_that_is_not_there_stops_the_encoder_at_once() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("streamline-ffmpeg");
    let mut playing = Playing::start(&path);
    playing.push(&tone(0, 48_000, 0.25));

    let stopped = playing.stop();
    assert_eq!(stopped.status.state, EncoderState::Failed);
    assert_eq!(aac_error(&stopped.status), &AacError::Missing(path));
}

#[cfg(unix)]
#[test]
fn a_program_that_may_not_run_stops_the_encoder_at_once() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("streamline-ffmpeg");
    // A new file has no right to run.
    fs::write(&path, "#!/bin/sh\n").unwrap();
    let mut playing = Playing::start(&path);
    playing.push(&tone(0, 48_000, 0.25));

    let stopped = playing.stop();
    assert_eq!(stopped.status.state, EncoderState::Failed);
    assert!(matches!(aac_error(&stopped.status), AacError::Blocked(_)));
}

#[test]
fn a_program_that_writes_something_else_is_replaced() {
    for (action, said) in [
        ("garbage", "isn't AAC"),
        ("floods", "more than it got"),
        ("ends-after 10", "exit"),
    ] {
        let fake = Fake::new(&[action, "encode"]);
        let mut playing = Playing::start(&fake.path());
        playing.play_until("the second one encodes", |playing| {
            fake.starts().len() == 2 && numbers(&playing.bytes).len() > 30
        });

        let stopped = playing.stop();
        let text = aac_error(&stopped.status).to_string();
        assert!(text.contains(said), "{action}: {text}");
    }
}

#[test]
fn a_program_that_says_a_lot_is_not_held_up() {
    let fake = Fake::new(&["chatty"]);
    let mut playing = Playing::start(&fake.path());
    playing.push(&tone(0, 48_000, 0.25));
    playing.play_until("it encodes", |playing| numbers(&playing.bytes).len() > 40);

    let stopped = playing.stop();
    assert_eq!(stopped.status.last_error, None);
    assert_eq!(fake.starts().len(), 1);
}

#[test]
fn a_stop_does_not_wait_long_for_a_program_that_goes_on() {
    let fake = Fake::new(&["never-ends"]);
    let mut playing = Playing::start(&fake.path());
    playing.push(&tone(0, 48_000, 0.25));

    let stopped = playing.stop();

    assert!(stopped.took < 2 * SECOND, "{:?}", stopped.took);
    assert_eq!(stopped.status.state, EncoderState::Stopped);
    // All it wrote is there.
    assert_eq!(
        numbers(&stopped.bytes).len(),
        48_000_usize.div_ceil(1_024) + 1
    );
    let starts = fake.starts();
    eventually("the program ends", || !starts[0].is_running());
}

#[test]
fn samples_that_are_no_numbers_or_too_loud_are_cleaned() {
    let fake = Fake::new(&["encode"]);
    let mut playing = Playing::start(&fake.path());
    playing.push(&[f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.5].repeat(1_024));
    playing.push(&[1.5, -7.0].repeat(1_024));

    let stopped = playing.stop();

    assert_eq!(stopped.status.last_error, None);
    let peaks: Vec<f32> = fake_frames(&stopped.bytes)
        .iter()
        .map(|frame| frame.peak)
        .collect();
    assert_eq!(peaks, [0.0, 0.5, 0.5, 1.0]);
}

/// The app isn't ready for a failure before that.
#[test]
fn the_program_starts_with_the_first_audio() {
    let mut playing = Playing::start(Path::new("/nowhere/streamline-ffmpeg"));
    thread::sleep(Duration::from_millis(600));
    playing.read();
    assert_eq!(playing.state(), Some(EncoderState::Running));

    playing.play_until("it fails", |playing| {
        playing.state() == Some(EncoderState::Failed)
    });
}

#[test]
fn a_program_that_is_far_behind_gets_no_more_audio() {
    let fake = Fake::new(&["hang-after 0"]);
    let runtime = Runtime::new().unwrap();
    let mut codec = codec(&fake, &runtime);
    assert_eq!(codec.takes_audio(), Ok(true));

    codec
        .encode(&tone(0, 24_000, 0.25), &mut Vec::new())
        .unwrap();

    assert_eq!(codec.takes_audio(), Ok(false));
}

#[test]
fn a_codec_that_is_dropped_ends_its_program() {
    let fake = Fake::new(&["never-ends"]);
    let runtime = Runtime::new().unwrap();
    let mut codec = codec(&fake, &runtime);
    codec
        .encode(&tone(0, 4_096, 0.25), &mut Vec::new())
        .unwrap();
    eventually("it starts", || !fake.starts().is_empty());

    drop(codec);

    let starts = fake.starts();
    eventually("the program ends", || !starts[0].is_running());
}

fn codec(fake: &Fake, runtime: &Runtime) -> AacCodec {
    let program = AacProgram::at(fake.path());
    AacCodec::new(128, STEREO_48_KHZ, program, runtime.handle().clone()).unwrap()
}

const APP: &str = "STREAMLINE_TEST_APP";

/// Encodes like the app until the other test ends it, as a crash would.
#[test]
#[ignore = "it is the app in the test after this one"]
fn an_app_that_is_killed() {
    let Some(program) = env::var_os(APP) else {
        return;
    };
    let mut playing = Playing::start(program.as_ref());
    playing.play_for(30 * SECOND);
}

/// Also when the program hangs. On macOS only the end of its stdin tells it, so there it has to
/// listen.
#[test]
fn the_program_ends_when_the_app_is_killed() {
    let actions: &[&str] = if cfg!(target_os = "macos") {
        &["encode"]
    } else {
        &["encode", "hang-after 20"]
    };
    for action in actions {
        let fake = Fake::new(&[action]);
        let mut app = Command::new(env::current_exe().unwrap())
            .args(["an_app_that_is_killed", "--ignored"])
            .env(APP, fake.path())
            .spawn()
            .unwrap();
        eventually("it starts", || !fake.starts().is_empty());
        // By now it encodes, or hangs.
        thread::sleep(SECOND);
        let starts = fake.starts();
        assert!(starts[0].is_running());

        app.kill().unwrap();
        app.wait().unwrap();

        eventually("the program ends", || !starts[0].is_running());
    }
}
