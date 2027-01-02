//! The FLAC encoder, checked with the decoder of symphonia, which shares no code with it and checks
//! the MD5 sum too, and with the deck that plays songs.

use std::f32::consts::TAU;
use std::fs;
use std::io::{Cursor, ErrorKind};
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use flac_codec::decode::FlacSampleReader;
use flac_codec::stream::FrameIterator;
use streamline_encode::{
    ByteReader, Codec, CodecError, Dropouts, Encoder, FlacCodec, FlacDepth, PcmFormat,
};
use streamline_media::{Deck, DeckEvent};
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::errors::Error;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

const SAMPLE_RATES: [u32; 4] = [22_050, 32_000, 44_100, 48_000];
const STEREO_48_KHZ: PcmFormat = PcmFormat {
    sample_rate: 48_000,
    channels: 2,
};
/// The samples a channel in a FLAC frame.
const BLOCK_FRAMES: usize = 4_096;
/// The marker, and the block with what is in the file.
const HEADER_BYTES: usize = 42;
/// Not the length of a FLAC frame, like the blocks that come out of the resampler.
const UNEVEN_FRAMES: usize = 3_763;
/// 24-bit samples are this many steps from 0 to full scale.
const STEPS: f32 = 8_388_608.0;

/// The nearest sample that 24 bits have room for. An `f32` holds it exactly, so it has to come back
/// as the same `f32`.
fn in_24_bits(sample: f32) -> f32 {
    ((sample * STEPS).round() / STEPS).clamp(-1.0, 1.0 - 1.0 / STEPS)
}

/// The steps that 16 bits have from 0 to full scale.
const STEPS_16: f32 = 32_768.0;

/// The same for 16 bits, by plain rounding.
fn in_16_bits(pcm: &[f32]) -> Vec<f32> {
    pcm.iter()
        .map(|sample| ((sample * STEPS_16).round() / STEPS_16).clamp(-1.0, 1.0 - 1.0 / STEPS_16))
        .collect()
}

fn formats() -> impl Iterator<Item = PcmFormat> {
    SAMPLE_RATES.into_iter().flat_map(|sample_rate| {
        [1, 2].map(|channels| PcmFormat {
            sample_rate,
            channels,
        })
    })
}

/// Another tone on each channel, so a swap of the channels shows.
fn tone(format: PcmFormat, frames: usize) -> Vec<f32> {
    (0..frames)
        .flat_map(|frame| {
            let phase = TAU * 1_000.0 * frame as f32 / format.sample_rate as f32;
            [0.5 * phase.sin(), 0.3 * (1.5 * phase).sin()]
                .map(in_24_bits)
                .into_iter()
                .take(format.channels)
        })
        .collect()
}

/// Deterministic white noise up to full scale.
fn noise(samples: usize) -> Vec<f32> {
    let mut seed = 1_u32;
    (0..samples)
        .map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((seed >> 8) as f32 - STEPS) / STEPS
        })
        .collect()
}

/// Full scale up and down, and the channels the other way round: no two samples can be further
/// apart. The difference between the channels takes 25 bits.
fn square(format: PcmFormat, frames: usize) -> Vec<f32> {
    let (high, low) = (1.0 - 1.0 / STEPS, -1.0);
    (0..frames)
        .flat_map(|frame| {
            let samples = if frame / 37 % 2 == 0 {
                [high, low]
            } else {
                [low, high]
            };
            samples.into_iter().take(format.channels)
        })
        .collect()
}

/// What each call to the codec wrote, the last one from `finish`.
fn encode_chunks(codec: &mut FlacCodec, pcm: &[f32], block_frames: usize) -> Vec<Vec<u8>> {
    let mut chunks = Vec::new();
    for block in pcm.chunks(block_frames * codec.pcm_format().channels) {
        let mut chunk = Vec::new();
        codec.encode(block, &mut chunk).unwrap();
        chunks.push(chunk);
    }
    let mut last = Vec::new();
    codec.finish(&mut last).unwrap();
    chunks.push(last);
    chunks
}

/// The file as it is when nothing goes back to its start.
fn encode(format: PcmFormat, pcm: &[f32]) -> Vec<u8> {
    encode_chunks(&mut FlacCodec::new(format).unwrap(), pcm, UNEVEN_FRAMES).concat()
}

/// The file with the final header over its start.
fn encode_complete(format: PcmFormat, pcm: &[f32]) -> Vec<u8> {
    encode_with_depth(FlacDepth::Bits24, format, pcm)
}

fn encode_with_depth(depth: FlacDepth, format: PcmFormat, pcm: &[f32]) -> Vec<u8> {
    let mut codec = FlacCodec::with_depth(format, depth).unwrap();
    let mut file = encode_chunks(&mut codec, pcm, UNEVEN_FRAMES).concat();
    let header = codec.final_header().unwrap();
    assert_eq!(header.len(), HEADER_BYTES);
    file[..header.len()].copy_from_slice(&header);
    file
}

struct Decoded {
    format: PcmFormat,
    bits_per_sample: Option<u32>,
    samples: Vec<f32>,
    /// What the header says.
    frames: Option<u64>,
    /// `None` when the header has no MD5 sum.
    md5_is_right: Option<bool>,
}

/// Decodes with symphonia, failing on any error.
fn decode(file: &[u8]) -> Decoded {
    let source = MediaSourceStream::new(Box::new(Cursor::new(file.to_vec())), Default::default());
    let mut hint = Hint::new();
    hint.with_extension("flac");
    let mut reader = symphonia::default::get_probe()
        .probe(
            &hint,
            source,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .unwrap();
    let track = reader.default_track(TrackType::Audio).unwrap();
    let frames = track.num_frames;
    let codec_params = track.codec_params.as_ref().unwrap().audio().unwrap();
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(codec_params, &AudioDecoderOptions::default().verify(true))
        .unwrap();
    let mut decoded = Decoded {
        format: PcmFormat {
            sample_rate: 0,
            channels: 0,
        },
        bits_per_sample: codec_params.bits_per_sample,
        samples: Vec::new(),
        frames,
        md5_is_right: None,
    };
    let mut block = Vec::new();
    loop {
        let packet = match reader.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            Err(Error::IoError(err)) if err.kind() == ErrorKind::UnexpectedEof => break,
            Err(err) => panic!("{err}"),
        };
        let audio = decoder.decode(&packet).unwrap();
        decoded.format = PcmFormat {
            sample_rate: audio.spec().rate(),
            channels: audio.spec().channels().count(),
        };
        audio.copy_to_vec_interleaved(&mut block);
        decoded.samples.extend_from_slice(&block);
    }
    decoded.md5_is_right = decoder.finalize().verify_ok;
    decoded
}

#[test]
fn every_sample_comes_back_in_every_format() {
    // Three frames and a short one.
    const FRAMES: usize = 3 * BLOCK_FRAMES + 1_234;
    for format in formats() {
        let samples = FRAMES * format.channels;
        let quiet = tone(format, FRAMES)
            .iter()
            .map(|sample| in_24_bits(sample / 10_000.0))
            .collect();
        for (name, pcm) in [
            ("tone", tone(format, FRAMES)),
            ("quiet tone", quiet),
            ("noise", noise(samples)),
            ("silence", vec![0.0; samples]),
            ("full scale", square(format, FRAMES)),
        ] {
            for (depth, bits, pcm) in [
                (FlacDepth::Bits16, 16, in_16_bits(&pcm)),
                (FlacDepth::Bits24, 24, pcm),
            ] {
                let decoded = decode(&encode_with_depth(depth, format, &pcm));

                let case = format!("{name}, {format:?}, {bits} bits");
                assert_eq!(decoded.format, format, "{case}");
                assert_eq!(decoded.bits_per_sample, Some(bits), "{case}");
                assert_eq!(decoded.frames, Some(FRAMES as u64), "{case}");
                assert!(decoded.samples == pcm, "{case}");
                assert_eq!(decoded.md5_is_right, Some(true), "{case}");
            }
        }
    }
}

/// Decodes with the decoder of the crate that encodes, for a second opinion. `steps` is how many
/// there are from 0 to full scale.
fn decode_with_flac_codec(file: &[u8], steps: f32) -> Result<Vec<f32>, flac_codec::Error> {
    let mut samples = Vec::new();
    FlacSampleReader::new(file)?.read_to_end(&mut samples)?;
    Ok(samples
        .iter()
        .map(|&sample| sample as f32 / steps)
        .collect())
}

/// One channel each. In a short frame they make the encoder choose between all of its predictors.
fn signals(frames: usize) -> Vec<(String, Vec<f32>)> {
    let samples = |sample: &dyn Fn(usize) -> f32| -> Vec<f32> {
        (0..frames).map(|frame| in_24_bits(sample(frame))).collect()
    };
    let mut signals = Vec::new();
    for level in [1.0, 0.01, 0.000_1] {
        let noise = noise(frames);
        let quieter = samples(&|frame| level * noise[frame]);
        signals.push((format!("noise at {level}"), quieter));
    }
    for half_period in [1, 2, 3, 7] {
        let square = |frame| {
            if frame / half_period % 2 == 0 {
                1.0
            } else {
                -1.0
            }
        };
        signals.push((format!("square of {half_period}"), samples(&square)));
    }
    for quarter in 1..4 {
        let step = |frame| {
            if 4 * frame < quarter * frames {
                0.3
            } else {
                -0.2
            }
        };
        signals.push((format!("step at {quarter}/4"), samples(&step)));
    }
    // A predictor of the order 2 has nothing left of the line, and one of the order 4 nothing of
    // the curve, until the last sample.
    for (name, power) in [("line", 1), ("curve", 3)] {
        for kink in [1.0, 100.0, 10_000.0] {
            let bent = |frame: usize| {
                let last = if frame + 1 == frames { kink } else { 0.0 };
                (2.0 * (frame as f32).powi(power) + last) / STEPS
            };
            signals.push((format!("{name} with a kink of {kink}"), samples(&bent)));
        }
    }
    signals
}

#[test]
fn the_last_frame_can_have_any_length() {
    let around_powers_of_2 = (7..=12).flat_map(|power| {
        let length = 1 << power;
        [length - 1, length, length + 1]
    });
    for frames in (1..=66).chain(around_powers_of_2) {
        let signals = signals(frames);
        for (index, (name, left)) in signals.iter().enumerate() {
            let (other_name, right) = &signals[(index + 5) % signals.len()];
            let stereo: Vec<f32> = left.iter().zip(right).flat_map(|(&l, &r)| [l, r]).collect();
            for (channels, pcm) in [(1, left), (2, &stereo)] {
                let format = PcmFormat {
                    channels,
                    ..STEREO_48_KHZ
                };
                for (depth, steps, pcm) in [
                    (FlacDepth::Bits16, STEPS_16, in_16_bits(pcm)),
                    (FlacDepth::Bits24, STEPS, pcm.clone()),
                ] {
                    let file = encode_with_depth(depth, format, &pcm);

                    let decoded = decode(&file);

                    let case =
                        format!("{frames} frames, {channels} ch, {name}, {other_name}, {depth:?}");
                    assert!(decoded.samples == pcm, "{case}");
                    assert_eq!(decoded.md5_is_right, Some(true), "{case}");
                    assert!(
                        decode_with_flac_codec(&file, steps).unwrap() == pcm,
                        "{case}"
                    );
                }
            }
        }
    }
}

#[test]
fn a_short_last_frame_comes_after_the_others() {
    // More than 127, so its number takes two bytes.
    const WHOLE: usize = 130;
    for last in [1, 4, 8, 64, 65] {
        let mut pcm = vec![0.0; 2 * WHOLE * BLOCK_FRAMES];
        pcm.extend(tone(STEREO_48_KHZ, last));
        let file = encode_complete(STEREO_48_KHZ, &pcm);

        let numbers: Vec<u64> = FrameIterator::new(&*file)
            .unwrap()
            .map(|frame| frame.unwrap().0.header.frame_number.0)
            .collect();

        assert!(numbers.into_iter().eq(0..=WHOLE as u64), "{last} frames");
        let decoded = decode(&file);
        assert!(decoded.samples == pcm, "{last} frames");
        assert_eq!(decoded.md5_is_right, Some(true), "{last} frames");
    }
}

#[test]
fn audio_that_24_bits_have_no_room_for_is_rounded_and_clipped() {
    let step = 1.0 / STEPS;
    let highest = 1.0 - step;
    for (sample, expected) in [
        (0.4 * step, 0.0),
        (0.6 * step, step),
        (-0.6 * step, -step),
        (highest, highest),
        (1.0, highest),
        (1.5, highest),
        (f32::INFINITY, highest),
        (-1.0, -1.0),
        (-1.5, -1.0),
        (f32::NEG_INFINITY, -1.0),
        (f32::NAN, 0.0),
    ] {
        let decoded = decode(&encode_complete(STEREO_48_KHZ, &[sample, 0.25]));

        assert_eq!(decoded.samples, [expected, 0.25], "{sample}");
    }
}

/// How loud a tone of `frequency` is in the samples of a channel, from 0 to 1. Over seconds, noise
/// doesn't add up and a tone does.
fn amplitude(samples: &[f32], frequency: usize) -> f64 {
    let (mut sine, mut cosine) = (0.0, 0.0);
    for (frame, sample) in samples.iter().enumerate() {
        let phase =
            f64::from(std::f32::consts::TAU) * (frame * frequency % 48_000) as f64 / 48_000.0;
        sine += f64::from(*sample) * phase.sin();
        cosine += f64::from(*sample) * phase.cos();
    }
    2.0 * sine.hypot(cosine) / samples.len() as f64
}

fn decibels(amplitude: f64) -> f64 {
    20.0 * amplitude.max(1e-12).log10()
}

/// Plain rounding loses a tone that is smaller than half a step, and adds harmonics to one of a few
/// steps. With dither both come through clean, for a little noise.
#[test]
fn a_quiet_tone_comes_through_in_16_bits() {
    const TONE: usize = 1_000;
    let format = PcmFormat {
        sample_rate: 48_000,
        channels: 1,
    };
    println!("tone, rounding or dither: level of the tone, its loudest harmonic, all noise");
    for steps in [0.4, 1.0, 10.3] {
        let pcm: Vec<f32> = (0..10 * 48_000)
            .map(|frame| {
                let phase = TAU * (frame % 48) as f32 / 48.0 + 0.3;
                steps / STEPS_16 * phase.sin()
            })
            .collect();
        let level = decibels(f64::from(steps / STEPS_16));
        let measure = |name: &str, samples: &[f32]| {
            let tone = decibels(amplitude(samples, TONE)) - level;
            let harmonic = (2..24)
                .map(|number| amplitude(samples, number * TONE))
                .fold(0.0, f64::max);
            let harmonic = decibels(harmonic) - level;
            let errors = samples.iter().zip(&pcm).map(|(a, b)| f64::from(a - b));
            let error = errors.map(|error| error * error).sum::<f64>() / pcm.len() as f64;
            let noise = decibels((2.0 * error).sqrt());
            println!("{level:.1} dBFS, {name}: {tone:.2} dB, {harmonic:.1} dB, {noise:.1} dBFS");
            (tone, harmonic, noise)
        };
        measure("rounding", &in_16_bits(&pcm));
        let file = encode_with_depth(FlacDepth::Bits16, format, &pcm);

        let (tone, harmonic, noise) = measure("FLAC", &decode(&file).samples);

        assert!(tone.abs() < 0.1, "{level} dBFS: {tone} dB");
        // What is left at the harmonics is the noise.
        assert!(harmonic < -40.0, "{level} dBFS: {harmonic} dB");
        assert!(noise < -93.0, "{level} dBFS: {noise} dBFS");
    }
}

#[test]
fn audio_that_16_bits_have_no_room_for_is_clipped() {
    let highest = 1.0 - 1.0 / STEPS_16;
    for (sample, expected) in [
        (highest, highest),
        (1.0, highest),
        (f32::INFINITY, highest),
        (-1.0, -1.0),
        (-1.5, -1.0),
        (f32::NAN, 0.0),
    ] {
        let pcm = [sample, 0.25];
        let decoded = decode(&encode_with_depth(FlacDepth::Bits16, STEREO_48_KHZ, &pcm));

        assert_eq!(decoded.samples, [expected, 0.25], "{sample}");
    }
}

/// A sink that can't go back to the start of the file, or an app that is killed before it does.
#[test]
fn a_file_without_the_final_header_plays_to_the_last_sample() {
    let pcm = tone(STEREO_48_KHZ, 20_003);

    let decoded = decode(&encode(STEREO_48_KHZ, &pcm));

    assert!(decoded.samples == pcm);
    assert_eq!(decoded.frames, None);
    assert_eq!(decoded.md5_is_right, None);
}

#[test]
fn the_header_is_there_with_the_first_audio() {
    let mut codec = FlacCodec::new(STEREO_48_KHZ).unwrap();
    let mut start = Vec::new();

    codec.encode(&[0.5; 2 * 10], &mut start).unwrap();

    assert_eq!(start.len(), HEADER_BYTES);
    assert_eq!(&start[..4], b"fLaC");
}

#[test]
fn an_encoder_that_gets_no_audio_writes_nothing() {
    let mut codec = FlacCodec::new(STEREO_48_KHZ).unwrap();

    assert!(
        encode_chunks(&mut codec, &[], UNEVEN_FRAMES)
            .concat()
            .is_empty()
    );
    assert_eq!(codec.final_header(), None);
}

/// Everything a deck plays of the file, as the engine gets it.
fn play(path: &Path) -> Vec<f32> {
    let (deck, mut output) = Deck::new(Arc::default()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    deck.load(path);
    loop {
        output.sync();
        match deck.events().recv_timeout(Duration::from_millis(1)) {
            Ok(DeckEvent::Loaded { .. }) => break,
            Ok(event) => panic!("{event:?}"),
            Err(_) => assert!(Instant::now() < deadline, "the deck never loaded"),
        }
    }
    let mut played = Vec::new();
    let mut block = [0.0; 960];
    while !output.is_finished() {
        assert!(Instant::now() < deadline, "{} samples in", played.len());
        let frames = output.read(&mut block);
        played.extend_from_slice(&block[..2 * frames]);
        if frames == 0 {
            thread::sleep(Duration::from_millis(1));
        }
    }
    played
}

#[test]
fn a_deck_plays_the_same_samples() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("recording.flac");
    let pcm = noise(2 * 100_003);
    for file in [
        encode_complete(STEREO_48_KHZ, &pcm),
        encode(STEREO_48_KHZ, &pcm),
    ] {
        fs::write(&path, file).unwrap();

        assert!(play(&path) == pcm);
    }
}

/// The power is gone while the file is being written.
#[test]
fn a_deck_plays_a_file_that_is_cut_off_up_to_the_cut() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("recording.flac");
    let pcm = tone(STEREO_48_KHZ, 10 * BLOCK_FRAMES);
    let mut codec = FlacCodec::new(STEREO_48_KHZ).unwrap();
    // A frame a chunk.
    let chunks = encode_chunks(&mut codec, &pcm, BLOCK_FRAMES);
    let whole = chunks[..7].concat();
    let next = &chunks[7];
    // Between two frames, in the header of the eighth, in the middle of it, and at its last byte. A
    // decoder sees the end of a frame by the header of the next one, so a cut in there takes the
    // seventh along.
    for (cut, frames) in [
        (0, 7),
        (1, 6),
        (5, 6),
        (next.len() / 2, 7),
        (next.len() - 1, 7),
    ] {
        fs::write(&path, [&whole, &next[..cut]].concat()).unwrap();

        let played = play(&path);

        assert_eq!(played.len(), 2 * frames * BLOCK_FRAMES, "{cut} bytes in");
        assert!(played == pcm[..played.len()], "{cut} bytes in");
    }
}

/// Runs the codec in an encoder until the audio is through, and returns what a sink has to work
/// with, and the audio that was lost.
fn run_encoder(codec: impl Codec + 'static, pcm: &[f32]) -> (ByteReader, Dropouts) {
    let (sender, statuses) = mpsc::channel();
    let (encoder, mut writer, reader) = Encoder::start(Box::new(codec), move |status| {
        sender.send(status).unwrap();
    })
    .unwrap();
    writer.push(pcm);
    drop(encoder);
    let dropouts = statuses.try_iter().last().unwrap().dropouts;
    assert_eq!(dropouts.pcm, 0, "more audio than the ring holds");
    (reader, dropouts)
}

fn read_all(reader: &mut ByteReader) -> Vec<u8> {
    let mut bytes = Vec::new();
    while let Some(chunk) = reader.pop() {
        bytes.extend(chunk);
    }
    bytes
}

/// What a file writer does: the chunks as they come, and at the end the final header over the start.
#[test]
fn a_sink_makes_the_file_complete_with_the_final_header_of_its_reader() {
    const FRAMES: usize = 70_003;
    let pcm = tone(STEREO_48_KHZ, FRAMES);
    for format in formats() {
        let (mut reader, _) = run_encoder(FlacCodec::new(format).unwrap(), &pcm);

        let mut file = read_all(&mut reader);
        let header = reader.final_header().unwrap();
        file[..header.len()].copy_from_slice(header);

        let decoded = decode(&file);
        let frames = (FRAMES * format.sample_rate as usize).div_ceil(48_000);
        assert_eq!(decoded.format, format);
        assert_eq!(decoded.frames, Some(frames as u64), "{format:?}");
        assert_eq!(decoded.samples.len(), frames * format.channels);
        assert_eq!(decoded.md5_is_right, Some(true), "{format:?}");
        if format == STEREO_48_KHZ {
            assert!(decoded.samples == pcm);
        }
    }
}

#[test]
fn there_is_no_final_header_before_the_file_has_everything() {
    let pcm = tone(STEREO_48_KHZ, 20_000);
    let codec = FlacCodec::new(STEREO_48_KHZ).unwrap();
    let (encoder, mut writer, mut reader) = Encoder::start(Box::new(codec), |_| {}).unwrap();
    writer.push(&pcm);
    let deadline = Instant::now() + Duration::from_secs(10);
    while reader.pop().is_none() {
        assert!(Instant::now() < deadline, "nothing encoded");
        thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(reader.final_header(), None, "the encoder runs");

    drop(encoder);
    assert_eq!(reader.final_header(), None, "the last chunk is in the ring");

    read_all(&mut reader);
    assert!(reader.final_header().is_some());
}

/// A codec that says it has a low bitrate, which makes the ring to the sink small.
struct InASmallRing(FlacCodec);

impl Codec for InASmallRing {
    fn pcm_format(&self) -> PcmFormat {
        self.0.pcm_format()
    }

    /// The ring is 30 seconds, so 60 kB.
    fn bitrate_kbps(&self) -> u32 {
        16
    }

    fn encode(&mut self, pcm: &[f32], out: &mut Vec<u8>) -> Result<(), CodecError> {
        self.0.encode(pcm, out)
    }

    fn stream_headers(&self) -> Option<Arc<[u8]>> {
        self.0.stream_headers()
    }

    fn finish(&mut self, out: &mut Vec<u8>) -> Result<(), CodecError> {
        self.0.finish(out)
    }

    fn final_header(&self) -> Option<Vec<u8>> {
        self.0.final_header()
    }
}

/// The disk hung for so long that the start of the file never got to it.
#[test]
fn a_full_ring_that_drops_the_header_does_not_keep_it_from_the_sink() {
    let pcm = tone(STEREO_48_KHZ, 80_003);
    let codec = InASmallRing(FlacCodec::new(STEREO_48_KHZ).unwrap());

    let (mut reader, dropouts) = run_encoder(codec, &pcm);
    let decoded = decode(&read_all(&mut reader));

    assert!(dropouts.net > 0);
    assert!(!decoded.samples.is_empty());
    assert!(pcm.ends_with(&decoded.samples));
    // It would have the length and the MD5 sum of audio that is not in the file.
    assert_eq!(reader.final_header(), None);
}

#[test]
fn a_sink_that_starts_over_gets_the_header_again_and_no_final_one() {
    let pcm = tone(STEREO_48_KHZ, 60_003);
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("second.flac");
    let (mut reader, _) = run_encoder(FlacCodec::new(STEREO_48_KHZ).unwrap(), &pcm);
    reader.pop().unwrap();
    reader.pop().unwrap();

    reader.start_over(Duration::MAX);
    let second = read_all(&mut reader);

    let rest = &pcm[2 * 2 * BLOCK_FRAMES..];
    assert!(decode(&second).samples == rest);
    assert_eq!(reader.final_header(), None);
    fs::write(&path, second).unwrap();
    assert!(play(&path) == rest);
}

/// A second opinion, on a machine that has FFmpeg. It is no part of the app.
#[test]
fn ffmpeg_decodes_the_same_samples() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("recording.flac");
    for format in formats() {
        let pcm: Vec<f32> = [
            tone(format, 20_000),
            noise(20_000 * format.channels),
            square(format, 1_003),
        ]
        .concat();
        for (depth, pcm) in [
            (FlacDepth::Bits16, in_16_bits(&pcm)),
            (FlacDepth::Bits24, pcm),
        ] {
            fs::write(&path, encode_with_depth(depth, format, &pcm)).unwrap();

            let decoding = Command::new("ffmpeg")
                .args([
                    "-v",
                    "error",
                    "-xerror",
                    "-err_detect",
                    "crccheck+explode",
                    "-i",
                ])
                .arg(&path)
                .args(["-f", "f32le", "-"])
                .output();
            let output = match decoding {
                Err(err) if err.kind() == ErrorKind::NotFound => return,
                output => output.unwrap(),
            };

            assert!(output.status.success(), "{output:?}");
            let decoded: Vec<f32> = output
                .stdout
                .as_chunks()
                .0
                .iter()
                .map(|&sample| f32::from_le_bytes(sample))
                .collect();
            assert!(decoded == pcm, "{format:?}, {depth:?}");
        }
    }
}
