//! With the FFmpeg that Streamline ships. The tests skip when it isn't built, and fail when
//! `STREAMLINE_FFMPEG=required`.

use std::f32::consts::TAU;
use std::io::Cursor;
use std::iter;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use streamline_encode::{
    AacCodec, AacProgram, Encoder, EncoderState, MakeCodec, PcmFormat, Rotation,
};
use streamline_test_ffmpeg::split_frames;
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use tokio::runtime::Runtime;

use crate::support::{Playing, STEREO_48_KHZ, tone};

const FRAME: usize = 1_024;

fn program() -> Option<PathBuf> {
    let program = AacProgram::bundled();
    streamline_test_ffmpeg::real(program.path()).map(Into::into)
}

/// The samples of the first channel. Fails on any decode error.
fn decode(aac: &[u8], format: PcmFormat) -> Vec<f32> {
    let source = MediaSourceStream::new(Box::new(Cursor::new(aac.to_vec())), Default::default());
    let mut hint = Hint::new();
    hint.with_extension("aac");
    let mut reader = symphonia::default::get_probe()
        .probe(
            &hint,
            source,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .unwrap();
    let track = reader.default_track(TrackType::Audio).unwrap();
    let params = track.codec_params.as_ref().unwrap().audio().unwrap();
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(params, &AudioDecoderOptions::default())
        .unwrap();
    let mut samples = Vec::new();
    while let Some(packet) = reader.next_packet().unwrap() {
        let audio = decoder.decode(&packet).unwrap();
        assert_eq!(audio.spec().rate(), format.sample_rate);
        assert_eq!(audio.spec().channels().count(), format.channels);
        let mut interleaved = Vec::new();
        audio.copy_to_vec_interleaved(&mut interleaved);
        samples.extend(interleaved.iter().step_by(format.channels));
    }
    samples
}

/// The root mean square of the samples.
fn level(samples: &[f32]) -> f32 {
    let sum: f32 = samples.iter().map(|sample| sample * sample).sum();
    (sum / samples.len() as f32).sqrt()
}

/// Everything that the program makes of `pcm`, which is 48 kHz stereo.
fn encode(pcm: &[f32], bitrate_kbps: u32, format: PcmFormat) -> Option<Vec<u8>> {
    let mut playing = Playing::start_in(&program()?, bitrate_kbps, format);
    // The encoder drops what doesn't fit in its 2 seconds.
    for (index, second) in pcm.chunks(2 * 48_000).enumerate() {
        let encoded = |playing: &Playing| {
            let status = playing.status.as_ref();
            status.map_or(0.0, |status| status.seconds_encoded)
        };
        playing.wait_until("it takes the audio", |playing| {
            encoded(playing) >= index as f64 - 1.0
        });
        playing.push(second);
    }
    let stopped = playing.stop();
    assert_eq!(stopped.status.state, EncoderState::Stopped);
    assert_eq!(stopped.status.last_error, None);
    assert_eq!(stopped.status.dropouts.pcm, 0);
    Some(stopped.bytes)
}

#[test]
fn a_tone_comes_back_at_every_sample_rate_and_channel_count() {
    let pcm = tone(0, 3 * 48_000, 0.5);
    for sample_rate in [22_050, 32_000, 44_100, 48_000] {
        for channels in [1, 2] {
            let format = PcmFormat {
                sample_rate,
                channels,
            };
            let Some(aac) = encode(&pcm, 64, format) else {
                return;
            };

            let samples = decode(&aac, format);

            // All of it, with one frame in front and the last one filled up.
            let expected = 3 * sample_rate as usize;
            assert!(
                (expected + FRAME..=expected + 2 * FRAME).contains(&samples.len()),
                "{format:?}: {} samples",
                samples.len()
            );
            let steady = &samples[sample_rate as usize..2 * sample_rate as usize];
            let error_db = 20.0 * (level(steady) / (0.5 / 2.0_f32.sqrt())).log10();
            assert!(error_db.abs() < 0.5, "{format:?}: {error_db} dB");
        }
    }
}

/// Every file has an FFmpeg of its own, which has to give all of its sound before the next one starts.
#[test]
fn no_sound_is_lost_between_two_files() {
    const FILE: usize = 24_000;
    let Some(program) = program() else {
        return;
    };
    let runtime = Runtime::new().unwrap();
    let handle = runtime.handle().clone();
    let make_codec: MakeCodec = Box::new(move || {
        let program = AacProgram::at(&program);
        let codec = AacCodec::new(256, STEREO_48_KHZ, program, handle.clone())?;
        Ok(Box::new(codec))
    });
    let rotation = Rotation {
        every: Some(Duration::from_millis(500)),
        ..Rotation::default()
    };
    // It gets higher all the time, so sound in the wrong place shows.
    let sweep: Vec<f32> = (0..3 * FILE)
        .map(|frame| frame as f32 / 48_000.0)
        .map(|seconds| 0.5 * (TAU * seconds * (300.0 + 400.0 * seconds)).sin())
        .collect();
    let (sender, statuses) = mpsc::channel();
    let (encoder, mut writer, mut reader) =
        Encoder::start_files(make_codec, rotation, move |status| {
            let _ = sender.send(status);
        })
        .unwrap();

    writer.push(
        &sweep
            .iter()
            .flat_map(|&sample| [sample; 2])
            .collect::<Vec<_>>(),
    );
    drop(encoder);

    let status = statuses.try_iter().last().unwrap();
    assert_eq!(status.last_error, None);
    assert_eq!(status.dropouts.pcm, 0);
    for (index, expected) in sweep.chunks(FILE).enumerate() {
        let file: Vec<u8> = iter::from_fn(|| reader.pop()).flatten().collect();
        // Behind the frame that FFmpeg puts in front.
        let played = &decode(&file, STEREO_48_KHZ)[FRAME..];
        assert!(played.len() >= FILE, "{index}: {} samples", played.len());
        let error: Vec<f32> = played.iter().zip(expected).map(|(a, b)| a - b).collect();
        let error_db = 20.0 * (level(&error) / level(expected)).log10();
        assert!(error_db < -40.0, "{index}: {error_db} dB");
        assert_eq!(reader.next_file(), index < 2);
    }
}

/// The encoder of FFmpeg gives its lowest or its highest for a bitrate that it doesn't have.
#[test]
fn the_limits_of_the_bitrate_come_out_as_asked() {
    let pcm = dense(6);
    for (sample_rate, lowest, highest) in [
        (22_050, 16, 112),
        (32_000, 20, 160),
        (44_100, 24, 224),
        (48_000, 24, 224),
    ] {
        for channels in [1, 2] {
            let format = PcmFormat {
                sample_rate,
                channels,
            };
            for asked in [lowest * channels as u32, highest * channels as u32] {
                let Some(aac) = encode(&pcm, asked, format) else {
                    return;
                };

                // It spends more on the first moments.
                let frames = split_frames(&aac)
                    .0
                    .split_off(2 * sample_rate as usize / FRAME);
                let seconds = (frames.len() * FRAME) as f64 / f64::from(sample_rate);
                let kbps = frames.concat().len() as f64 * 8.0 / 1_000.0 / seconds;
                let ratio = kbps / f64::from(asked);
                assert!(
                    (0.88..=1.12).contains(&ratio),
                    "{format:?}: {kbps:.1} kbps instead of {asked}"
                );
            }
        }
    }
}

/// Noise that changes in level, which takes a codec all of its bits as music does.
fn dense(seconds: usize) -> Vec<f32> {
    let mut seed = 1_u32;
    let mut noise = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as f32 / (1 << 24) as f32 - 0.5
    };
    (0..seconds * 48_000)
        .flat_map(|frame| {
            let beat = 1.0 - (frame % 24_000) as f32 / 30_000.0;
            [0.6 * beat * noise(), 0.6 * beat * noise()]
        })
        .collect()
}

#[test]
fn samples_that_are_no_numbers_do_not_stop_it() {
    let mut pcm = tone(0, 48_000, 0.5);
    for (index, sample) in pcm.iter_mut().enumerate().skip(20_000).take(300) {
        *sample = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1e30][index % 4];
    }

    let Some(aac) = encode(&pcm, 128, STEREO_48_KHZ) else {
        return;
    };

    assert!(decode(&aac, STEREO_48_KHZ).len() > 48_000);
}

/// Silence is 5 kbps, whatever the bitrate is.
#[test]
fn the_time_that_waits_is_counted_from_the_audio() {
    let Some(program) = program() else {
        return;
    };
    let mut playing = Playing::start(&program);
    playing.push(&vec![0.0; 2 * 48_000]);

    let stopped = playing.stop();

    let kbps = stopped.status.bytes as f64 * 8.0 / 1_000.0;
    assert!(kbps < 10.0, "{kbps}");
    let waits = stopped.status.buffered_seconds;
    assert!((0.95..=1.05).contains(&waits), "{waits}");
}

/// At the speed of the engine. The limits are wide, for a slow computer: 85 ms for the first bytes
/// and 60 ms behind is usual.
#[test]
fn it_starts_soon_and_stays_close_behind() {
    let Some(program) = program() else {
        return;
    };
    let started_at = Instant::now();
    let mut playing = Playing::start(&program);
    playing.play_until("the first frames", |playing| !playing.bytes.is_empty());
    let first_bytes = started_at.elapsed();
    playing.play_for(Duration::from_secs(3));

    let frames_out = (split_frames(&playing.bytes).0.len() - 1) * FRAME;
    let behind = playing.frames_in as f64 / 48_000.0 - frames_out as f64 / 48_000.0;
    eprintln!("the first bytes after {first_bytes:?}, then {behind:.3} s behind");
    assert!(first_bytes < Duration::from_secs(5), "{first_bytes:?}");
    assert!(behind < 1.0, "{behind}");
    assert_eq!(playing.stop().status.last_error, None);
}
