use std::path::{Path, PathBuf};

use lofty::config::WriteOptions;
use lofty::file::TaggedFileExt;
use lofty::tag::{Accessor, Tag, TagExt};
use streamline_media::read_metadata;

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
        // Without a Xing header, lofty guesses a VBR MP3's length from its first frame.
        if name != "mp3-vbr-notoc.mp3" {
            assert!((2.9..3.1).contains(&duration), "{name}: {duration} s");
        }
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
