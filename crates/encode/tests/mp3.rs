use std::f32::consts::TAU;
use std::io::Cursor;

use streamline_encode::{BitrateMode, Codec, INPUT_SAMPLE_RATE, Mp3Codec};
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

const TONE_HZ: f32 = 1_000.0;
const TONE_AMPLITUDE: f32 = 0.5;
const SECONDS: usize = 3;

fn tone(seconds: usize) -> Vec<f32> {
    let frames = seconds * INPUT_SAMPLE_RATE as usize;
    (0..frames)
        .flat_map(|frame| {
            let sample =
                TONE_AMPLITUDE * (TAU * TONE_HZ * frame as f32 / INPUT_SAMPLE_RATE as f32).sin();
            [sample, sample]
        })
        .collect()
}

/// Deterministic white noise. ABR spends fewer bits than its target on a plain tone.
fn noise(seconds: usize) -> Vec<f32> {
    let mut seed = 1_u32;
    (0..seconds * INPUT_SAMPLE_RATE as usize * 2)
        .map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1 << 24) as f32 * 0.5 - 0.25
        })
        .collect()
}

fn encode(mut codec: Mp3Codec, pcm: &[f32]) -> Vec<u8> {
    let mut mp3 = Vec::new();
    for block in pcm.chunks(4_096 * 2) {
        codec.encode(block, &mut mp3).unwrap();
    }
    codec.finish(&mut mp3).unwrap();
    mp3
}

struct Decoded {
    sample_rate: u32,
    channels: usize,
    samples: Vec<f32>,
    packet_sizes: Vec<usize>,
}

impl Decoded {
    fn seconds(&self) -> f64 {
        (self.samples.len() / self.channels) as f64 / f64::from(self.sample_rate)
    }

    /// The first channel of one second from the middle, away from the encoder delay and padding.
    fn middle_second(&self) -> Vec<f32> {
        let rate = self.sample_rate as usize;
        self.samples
            .chunks(self.channels)
            .skip(rate)
            .take(rate)
            .map(|frame| frame[0])
            .collect()
    }
}

/// Decodes with symphonia, failing on any decode error.
fn decode(mp3: Vec<u8>) -> Decoded {
    let source = MediaSourceStream::new(Box::new(Cursor::new(mp3)), Default::default());
    let mut hint = Hint::new();
    hint.with_extension("mp3");
    let mut format = symphonia::default::get_probe()
        .probe(
            &hint,
            source,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .unwrap();
    let track = format.default_track(TrackType::Audio).unwrap();
    let codec_params = track.codec_params.as_ref().unwrap().audio().unwrap();
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(codec_params, &AudioDecoderOptions::default())
        .unwrap();

    let mut decoded = Decoded {
        sample_rate: 0,
        channels: 0,
        samples: Vec::new(),
        packet_sizes: Vec::new(),
    };
    let mut block = Vec::new();
    while let Some(packet) = format.next_packet().unwrap() {
        decoded.packet_sizes.push(packet.data.len());
        let audio = decoder.decode(&packet).unwrap();
        decoded.sample_rate = audio.spec().rate();
        decoded.channels = audio.spec().channels().count();
        audio.copy_to_vec_interleaved(&mut block);
        decoded.samples.extend_from_slice(&block);
    }
    decoded
}

fn frequency(samples: &[f32], sample_rate: u32) -> f64 {
    let crossings = samples
        .windows(2)
        .filter(|pair| (pair[0] < 0.0) != (pair[1] < 0.0))
        .count();
    crossings as f64 / 2.0 * f64::from(sample_rate) / samples.len() as f64
}

fn rms_level(samples: &[f32]) -> f32 {
    (samples.iter().map(|sample| sample * sample).sum::<f32>() / samples.len() as f32).sqrt()
}

fn bitrate_kbps(mp3: &[u8], seconds: usize) -> f64 {
    mp3.len() as f64 * 8.0 / seconds as f64 / 1_000.0
}

fn assert_the_tone_survives(decoded: &Decoded) {
    assert_eq!(decoded.sample_rate, 48_000);
    assert_eq!(decoded.channels, 2);
    // LAME adds its encoder delay and pads the last frame.
    let seconds = decoded.seconds();
    assert!((3.0..3.1).contains(&seconds), "{seconds} s");

    let middle = decoded.middle_second();
    let frequency = frequency(&middle, decoded.sample_rate);
    assert!((frequency - 1_000.0).abs() < 10.0, "{frequency} Hz");
    let rms_level = rms_level(&middle);
    let expected_rms_level = TONE_AMPLITUDE / 2.0_f32.sqrt();
    assert!(
        (rms_level - expected_rms_level).abs() < 0.02,
        "RMS {rms_level}"
    );
}

#[test]
fn cbr_decodes_to_the_tone_at_the_configured_bitrate() {
    let codec = Mp3Codec::new(128, BitrateMode::Constant).unwrap();
    assert_eq!(codec.bitrate_kbps(), 128);
    let mp3 = encode(codec, &tone(SECONDS));

    let bitrate = bitrate_kbps(&mp3, SECONDS);
    assert!((bitrate - 128.0).abs() < 3.0, "{bitrate} kbps");
    let decoded = decode(mp3);
    assert_the_tone_survives(&decoded);
    let smallest = decoded.packet_sizes.iter().min().unwrap();
    let largest = decoded.packet_sizes.iter().max().unwrap();
    assert!(
        largest - smallest <= 1,
        "frames of {smallest} to {largest} bytes"
    );
}

#[test]
fn vbr_decodes_to_the_tone_with_frames_of_varying_size() {
    let codec = Mp3Codec::new(96, BitrateMode::Variable).unwrap();
    assert_eq!(codec.bitrate_kbps(), 96);
    let decoded = decode(encode(codec, &tone(SECONDS)));
    assert_the_tone_survives(&decoded);
    let smallest = decoded.packet_sizes.iter().min().unwrap();
    let largest = decoded.packet_sizes.iter().max().unwrap();
    assert!(largest - smallest > 1, "every frame is {smallest} bytes");
}

#[test]
fn vbr_averages_the_configured_bitrate() {
    for target in [64, 192] {
        let codec = Mp3Codec::new(target, BitrateMode::Variable).unwrap();
        let bitrate = bitrate_kbps(&encode(codec, &noise(SECONDS)), SECONDS);
        let target = f64::from(target);
        assert!(
            (bitrate - target).abs() < target * 0.1,
            "{bitrate} kbps for {target}"
        );
    }
}

#[test]
fn rejects_a_bitrate_mp3_does_not_have() {
    assert!(Mp3Codec::new(100, BitrateMode::Constant).is_err());
}

#[test]
fn rejects_bitrates_below_what_48_khz_allows() {
    for bitrate in [8, 16, 24] {
        assert!(Mp3Codec::new(bitrate, BitrateMode::Constant).is_err());
        assert!(Mp3Codec::new(bitrate, BitrateMode::Variable).is_err());
    }
    assert!(Mp3Codec::new(32, BitrateMode::Constant).is_ok());
}

#[test]
fn chunks_keep_no_spare_capacity() {
    let mut codec = Mp3Codec::new(128, BitrateMode::Constant).unwrap();
    let mut chunks = Vec::new();
    for block in tone(SECONDS).chunks(480 * 2) {
        let mut chunk = Vec::new();
        codec.encode(block, &mut chunk).unwrap();
        chunks.push(chunk);
    }
    let mut last = Vec::new();
    codec.finish(&mut last).unwrap();
    chunks.push(last);

    let filled: Vec<_> = chunks.iter().filter(|chunk| !chunk.is_empty()).collect();
    assert!(filled.len() > 100, "{} chunks", filled.len());
    for chunk in filled {
        assert!(
            chunk.capacity() <= chunk.len() * 2,
            "{} bytes in {} of capacity",
            chunk.len(),
            chunk.capacity()
        );
    }
}
