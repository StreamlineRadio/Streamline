use std::path::{Path, PathBuf};

use deck_load_bench::deck::{self, codec_registry, seek_mode_for};
use deck_load_bench::media::{Storage, extension_of};
use deck_load_bench::stats::frames_for_ms;
use symphonia::core::formats::SeekMode;

const FIXTURES: [&str; 10] = [
    "mp3-cbr.mp3",
    "mp3-cbr-art.mp3",
    "mp3-vbr-xing.mp3",
    "mp3-vbr-notoc.mp3",
    "aac-faststart.m4a",
    "aac-moov-end.m4a",
    "flac.flac",
    "vorbis.ogg",
    "opus.opus",
    "wav.wav",
];

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/audio")
        .join(name)
}

#[test]
fn every_fixture_loads_until_ready() {
    let codecs = codec_registry();
    for name in FIXTURES {
        let path = fixture(name);
        let media = Storage::Disk.open(&path, 0).expect(name);
        let loaded = deck::load(media, extension_of(&path), &codecs, 100.0).expect(name);
        let wanted = frames_for_ms(loaded.source.sample_rate, 100.0);
        assert!(
            loaded.ready_frames() >= wanted,
            "{name}: {} frames ready, wanted {wanted}",
            loaded.ready_frames()
        );
        assert_eq!(loaded.source.channels, 2, "{name}");
        assert!(loaded.timings.first_audio_ms > 0.0, "{name}");
        let peak = loaded
            .ready
            .iter()
            .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
        assert!(peak > 0.01, "{name}: decoded silence");
    }
}

#[test]
fn opus_decodes_through_libopus_at_48_khz() {
    let path = fixture("opus.opus");
    let media = Storage::Disk.open(&path, 0).unwrap();
    let loaded = deck::load(media, extension_of(&path), &codec_registry(), 100.0).unwrap();
    assert_eq!(loaded.source.sample_rate, 48_000);
}

#[test]
fn accurate_seek_lands_on_the_requested_position() {
    let codecs = codec_registry();
    for name in FIXTURES {
        let path = fixture(name);
        let media = Storage::Disk.open(&path, 0).unwrap();
        let mut loaded = deck::load(media, extension_of(&path), &codecs, 100.0).unwrap();
        let seeked = loaded
            .source
            .seek_until_ready(1.5, SeekMode::Accurate, 100.0, &mut loaded.ready)
            .expect(name);
        assert!(
            (seeked.position_secs - 1.5).abs() < 0.001,
            "{name}: landed at {}",
            seeked.position_secs
        );
        assert!(loaded.ready_frames() >= frames_for_ms(loaded.source.sample_rate, 100.0));
    }
}

#[test]
fn accurate_seek_on_lossless_audio_matches_a_full_decode() {
    let codecs = codec_registry();
    for name in ["flac.flac", "wav.wav"] {
        let path = fixture(name);
        let reference = deck::preload(
            Storage::Disk.open(&path, 0).unwrap(),
            extension_of(&path),
            &codecs,
        )
        .unwrap();
        let media = Storage::Disk.open(&path, 0).unwrap();
        let mut loaded = deck::load(media, extension_of(&path), &codecs, 100.0).unwrap();
        loaded
            .source
            .seek_until_ready(1.5, SeekMode::Accurate, 100.0, &mut loaded.ready)
            .unwrap();
        let start = (1.5 * f64::from(reference.sample_rate)) as usize * reference.channels;
        let compared = loaded.ready.len().min(4_000);
        assert_eq!(
            &loaded.ready[..compared],
            &reference.samples[start..start + compared],
            "{name}"
        );
    }
}

#[test]
fn coarse_seek_lands_near_the_requested_position() {
    let codecs = codec_registry();
    for name in FIXTURES {
        let path = fixture(name);
        let media = Storage::Disk.open(&path, 0).unwrap();
        let mut loaded = deck::load(media, extension_of(&path), &codecs, 100.0).unwrap();
        let seeked = loaded
            .source
            .seek_until_ready(1.5, SeekMode::Coarse, 100.0, &mut loaded.ready)
            .expect(name);
        assert!(
            (seeked.position_secs - 1.5).abs() < 0.25,
            "{name}: landed at {}",
            seeked.position_secs
        );
    }
}

#[test]
fn seek_policy_is_coarse_only_for_mp3() {
    assert_eq!(seek_mode_for(Some("mp3")), SeekMode::Coarse);
    assert_eq!(seek_mode_for(Some("flac")), SeekMode::Accurate);
    assert_eq!(seek_mode_for(None), SeekMode::Accurate);
}

#[test]
fn full_preload_decodes_the_whole_file() {
    let path = fixture("flac.flac");
    let media = Storage::Disk.open(&path, 0).unwrap();
    let preloaded = deck::preload(media, extension_of(&path), &codec_registry()).unwrap();
    let seconds = preloaded.samples.len() as f64 / 2.0 / f64::from(preloaded.sample_rate);
    assert!((seconds - 3.0).abs() < 0.01, "decoded {seconds} s");
}
