use std::path::{Path, PathBuf};
use std::sync::Arc;

use lofty::config::WriteOptions;
use lofty::file::TaggedFileExt;
use lofty::ogg::tag::VorbisComments;
use lofty::tag::{Accessor, ItemKey, Tag, TagExt, TagType};
use streamline_media::{Metadata, ReadGate};

/// Fixture, codec, sample rate.
const FIXTURES: [(&str, &str, u32); 10] = [
    ("mp3-cbr.mp3", "MP3", 44_100),
    ("mp3-cbr-art.mp3", "MP3", 44_100),
    ("mp3-vbr-xing.mp3", "MP3", 44_100),
    ("mp3-vbr-notoc.mp3", "MP3", 44_100),
    ("aac-faststart.m4a", "AAC", 44_100),
    ("aac-moov-end.m4a", "AAC", 44_100),
    ("flac.flac", "FLAC", 44_100),
    ("vorbis.ogg", "Vorbis", 44_100),
    ("opus.opus", "Opus", 48_000),
    ("wav.wav", "PCM", 44_100),
];

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/audio")
        .join(name)
}

/// The tags and properties of a file that no deck waits for.
fn read_metadata(song: &Path) -> Metadata {
    streamline_media::read_metadata(song, &Arc::new(ReadGate::new()), || false)
}

fn tagged_copy(directory: &Path, name: &str, title: &str) -> PathBuf {
    let copy = directory.join(name);
    std::fs::copy(fixture(name), &copy).unwrap();
    let tag_type = lofty::read_from_path(&copy).unwrap().primary_tag_type();
    let mut tag = Tag::new(tag_type);
    tag.set_title(title.to_owned());
    tag.set_artist("Test Artist".to_owned());
    tag.set_album("Test Album".to_owned());
    tag.save_to_path(&copy, WriteOptions::default()).unwrap();
    copy
}

fn save_tag(path: &Path, tag_type: TagType, replay_gain_only: bool) {
    let mut tag = Tag::new(tag_type);
    if replay_gain_only {
        tag.insert_text(ItemKey::ReplayGainTrackGain, "-6.00 dB".to_owned());
    } else {
        tag.set_title("Old Title".to_owned());
        tag.set_artist("Old Artist".to_owned());
        tag.set_album("Old Album".to_owned());
    }
    tag.save_to_path(path, WriteOptions::default()).unwrap();
}

#[test]
fn tags_fill_title_artist_and_album() {
    let directory = tempfile::tempdir().unwrap();
    for (name, _, _) in FIXTURES {
        let metadata = read_metadata(&tagged_copy(directory.path(), name, "Test Title"));
        assert_eq!(metadata.title, "Test Title", "{name}");
        assert_eq!(metadata.artist.as_deref(), Some("Test Artist"), "{name}");
        assert_eq!(metadata.album.as_deref(), Some("Test Album"), "{name}");
    }
}

#[test]
fn a_song_with_chapters_in_its_comments_keeps_its_tags() {
    let directory = tempfile::tempdir().unwrap();
    for name in ["vorbis.ogg", "opus.opus", "flac.flac"] {
        let mut comments = VorbisComments::default();
        for chapter in 1..=30 {
            let key = format!("CHAPTER{chapter:03}");
            comments.push(key.clone(), "00:00:01.000".to_owned());
            comments.push(key + "NAME", format!("CHAPTER {chapter}"));
        }
        comments.set_title("THE CHAPTER TITLE".to_owned());
        comments.set_artist("CTOC".to_owned());
        comments.set_album("CHAPTERS 1 TO 30".to_owned());
        let song = directory.path().join(name);
        std::fs::copy(fixture(name), &song).unwrap();
        comments
            .save_to_path(&song, WriteOptions::default())
            .unwrap();

        let metadata = read_metadata(&song);

        assert_eq!(metadata.title, "THE CHAPTER TITLE", "{name}");
        assert_eq!(metadata.artist.as_deref(), Some("CTOC"), "{name}");
        assert_eq!(
            metadata.album.as_deref(),
            Some("CHAPTERS 1 TO 30"),
            "{name}"
        );
    }
}

#[test]
fn untagged_files_get_their_file_name_and_audio_properties() {
    for (name, codec, sample_rate) in FIXTURES {
        let metadata = read_metadata(&fixture(name));
        let stem = name.rsplit_once('.').unwrap().0;
        assert_eq!(metadata.title, stem);
        assert_eq!(metadata.artist, None, "{name}");
        assert_eq!(metadata.album, None, "{name}");
        assert_eq!(metadata.codec, Some(codec), "{name}");
        assert_eq!(metadata.sample_rate, Some(sample_rate), "{name}");
        assert_eq!(metadata.channels, Some(2), "{name}");
        let duration = metadata.duration_sec.unwrap();
        assert!((2.9..3.1).contains(&duration), "{name}: {duration} s");
        let bitrate = metadata.bitrate_kbps.unwrap();
        assert!((32..=1_500).contains(&bitrate), "{name}: {bitrate} kbps");
    }
}

#[test]
fn an_empty_title_tag_falls_back_to_the_file_name() {
    let directory = tempfile::tempdir().unwrap();
    let metadata = read_metadata(&tagged_copy(directory.path(), "flac.flac", "  "));
    assert_eq!(metadata.title, "flac");
    assert_eq!(metadata.artist.as_deref(), Some("Test Artist"));
}

#[test]
fn a_corrupt_tag_falls_back_to_the_file_name() {
    let directory = tempfile::tempdir().unwrap();
    let broken = directory.path().join("Broken Song.mp3");
    let mut bytes = b"ID3\x04\x00\x00\x00\x00\x02\x00TIT2\xff\xff\xff\xff\x00\x00".to_vec();
    bytes.extend(std::iter::repeat_n(0xA5, 300));
    bytes.extend(std::fs::read(fixture("mp3-cbr.mp3")).unwrap());
    std::fs::write(&broken, bytes).unwrap();

    assert_eq!(read_metadata(&broken).title, "Broken Song");
}

#[test]
fn a_file_that_is_not_audio_falls_back_to_the_file_name() {
    let directory = tempfile::tempdir().unwrap();
    let text = directory.path().join("notes.mp3");
    std::fs::write(&text, "not audio at all").unwrap();

    let metadata = read_metadata(&text);
    assert_eq!(metadata.title, "notes");
    assert_eq!(metadata.duration_sec, None);
    assert_eq!(metadata.codec, None);
}

#[test]
fn a_missing_file_falls_back_to_the_file_name() {
    let metadata = read_metadata(&fixture("missing.flac"));
    assert_eq!(metadata.title, "missing");
    assert_eq!(metadata.sample_rate, None);
}

#[test]
fn fields_missing_from_the_primary_tag_come_from_the_other_tags() {
    let directory = tempfile::tempdir().unwrap();
    for (name, fallback_type) in [
        ("mp3-cbr.mp3", TagType::Id3v1),
        ("wav.wav", TagType::RiffInfo),
    ] {
        let copy = directory.path().join(name);
        std::fs::copy(fixture(name), &copy).unwrap();
        save_tag(&copy, fallback_type, false);
        save_tag(&copy, TagType::Id3v2, true);

        let tag_types: Vec<_> = lofty::read_from_path(&copy)
            .unwrap()
            .tags()
            .iter()
            .map(Tag::tag_type)
            .collect();
        assert!(tag_types.contains(&TagType::Id3v2), "{name}: {tag_types:?}");
        assert!(tag_types.contains(&fallback_type), "{name}: {tag_types:?}");

        let metadata = read_metadata(&copy);
        assert_eq!(metadata.title, "Old Title", "{name}");
        assert_eq!(metadata.artist.as_deref(), Some("Old Artist"), "{name}");
        assert_eq!(metadata.album.as_deref(), Some("Old Album"), "{name}");
    }
}

#[test]
fn the_primary_tag_wins_over_the_other_tags() {
    let directory = tempfile::tempdir().unwrap();
    let copy = tagged_copy(directory.path(), "mp3-cbr.mp3", "New Title");
    save_tag(&copy, TagType::Id3v1, false);

    let metadata = read_metadata(&copy);
    assert_eq!(metadata.title, "New Title");
    assert_eq!(metadata.artist.as_deref(), Some("Test Artist"));
    assert_eq!(metadata.album.as_deref(), Some("Test Album"));
}

#[test]
fn a_zero_nominal_vorbis_bitrate_falls_back_to_the_overall_bitrate() {
    let directory = tempfile::tempdir().unwrap();
    let copy = directory.path().join("vorbis.ogg");
    let mut bytes = std::fs::read(fixture("vorbis.ogg")).unwrap();
    // Identification header: "\x01vorbis", version, channels, sample rate, max, nominal, min.
    let header = bytes
        .windows(7)
        .position(|window| window == b"\x01vorbis")
        .unwrap();
    let nominal = header + 20..header + 24;
    assert_ne!(bytes[nominal.clone()], [0; 4]);
    bytes[nominal].fill(0);
    std::fs::write(&copy, bytes).unwrap();

    let bitrate = read_metadata(&copy).bitrate_kbps.unwrap();
    assert!((32..=1_500).contains(&bitrate), "{bitrate} kbps");
}

#[test]
fn a_raw_aac_file_gets_its_real_length_and_its_audio_properties() {
    let metadata = read_metadata(&fixture("silence/gap.aac"));

    let duration = metadata.duration_sec.unwrap();
    assert!((24.0..24.05).contains(&duration), "{duration} s");
    assert_eq!(metadata.codec, Some("AAC"));
    assert_eq!(metadata.sample_rate, Some(44_100));
    assert_eq!(metadata.channels, Some(1));
    // 44,799 bytes in 24.03 s, and each of the 1,035 packets has a header of 7 bytes.
    let bitrate = metadata.bitrate_kbps.unwrap();
    assert!((12..=15).contains(&bitrate), "{bitrate} kbps");
}

#[test]
fn an_mp3_without_a_length_gets_the_bitrate_of_the_whole_song() {
    let name = "mp3-vbr-notoc.mp3";
    let bytes = std::fs::metadata(fixture(name)).unwrap().len() as f64;

    let bitrate = f64::from(read_metadata(&fixture(name)).bitrate_kbps.unwrap());

    let expected = bytes * 8.0 / 3.03 / 1_000.0;
    assert!((bitrate - expected).abs() < 2.0, "{bitrate} kbps");
}

#[test]
fn a_length_that_is_no_longer_needed_is_left_out() {
    let read_gate = Arc::new(ReadGate::new());

    let metadata =
        streamline_media::read_metadata(&fixture("silence/gap.aac"), &read_gate, || true);

    assert_eq!(metadata.title, "gap");
    assert_eq!(metadata.duration_sec, None);
}
