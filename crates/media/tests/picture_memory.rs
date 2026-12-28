//! What the pictures in the tags of a song take in memory. The tests take turns, because they
//! measure all of the process.

use std::fs;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use flate2::Compression;
use flate2::write::ZlibEncoder;
use image::{DynamicImage, ImageBuffer, ImageFormat, Rgba};
use lofty::config::WriteOptions;
use lofty::file::TaggedFileExt;
use lofty::picture::{Picture, PictureType};
use lofty::tag::{Tag, TagExt};
use peak_alloc::PeakAlloc;
use streamline_media::{CoverArt, CoverArtError, Metadata, ReadGate, analyze, read_cover_picture};

#[global_allocator]
static ALLOCATOR: PeakAlloc = PeakAlloc;

static TURN: Mutex<()> = Mutex::new(());

const MB: usize = 1024 * 1024;

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures")
        .join(name)
}

/// A copy of the song in `directory` with the picture as its front cover.
fn with_cover(directory: &Path, name: &str, picture: Vec<u8>) -> PathBuf {
    let copy = directory.join(name);
    fs::copy(fixture("audio").join(name), &copy).unwrap();
    let mut tag = Tag::new(lofty::read_from_path(&copy).unwrap().primary_tag_type());
    let picture = Picture::unchecked(picture).pic_type(PictureType::CoverFront);
    tag.push_picture(picture.build());
    tag.save_to_path(&copy, WriteOptions::default()).unwrap();
    copy
}

fn read_cover_art(song: &Path) -> Result<Option<CoverArt>, CoverArtError> {
    read_cover_picture(song, &Arc::new(ReadGate::new()))?
        .map(|picture| picture.to_cover_art())
        .transpose()
}

/// The tags and properties of a file that no deck waits for.
fn read_metadata(song: &Path) -> Metadata {
    streamline_media::read_metadata(song, &Arc::new(ReadGate::new()), || false)
}

/// The most memory that `work` has at any moment.
fn peak_of<T>(work: impl FnOnce() -> T) -> (T, usize) {
    let before = ALLOCATOR.current_usage();
    ALLOCATOR.reset_peak_usage();
    let result = work();
    (result, ALLOCATOR.peak_usage().saturating_sub(before))
}

/// The tags of an M4A are read as a whole, which takes as much as they hold. They get no more than
/// 16 MB.
#[test]
fn a_large_picture_takes_no_memory_when_a_song_is_added_or_analysed() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let directory = tempfile::tempdir().unwrap();
    for name in ["mp3-cbr.mp3", "flac.flac", "aac-moov-end.m4a"] {
        let song = with_cover(directory.path(), name, vec![0x7F; 12 * MB]);

        let allowed = if name.ends_with("m4a") { 13 * MB } else { MB };
        let (metadata, peak) = peak_of(|| read_metadata(&song));
        assert!(metadata.duration_sec.is_some(), "{name}");
        assert!(peak < allowed, "{name}: the tags take {peak} bytes");

        let (analysis, peak) = peak_of(|| analyze(&song, &Arc::new(ReadGate::new()), || false));
        assert!(analysis.is_ok(), "{name}");
        assert!(peak < 4 * MB, "{name}: the analysis takes {peak} bytes");
    }
}

/// So the 25 million pixels that a cover may have take at most 300 MB.
#[test]
fn a_cover_takes_at_most_12_bytes_per_pixel() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    const PIXELS: usize = 1_000 * 1_000;
    let deep = ImageBuffer::from_pixel(1_000, 1_000, Rgba([u16::MAX / 2; 4]));
    let mut deep_png = Cursor::new(Vec::new());
    DynamicImage::ImageRgba16(deep)
        .write_to(&mut deep_png, ImageFormat::Png)
        .unwrap();
    let directory = tempfile::tempdir().unwrap();
    for picture in [
        fs::read(fixture("pictures/large.jpg")).unwrap(),
        fs::read(fixture("pictures/interlaced.png")).unwrap(),
        deep_png.into_inner(),
    ] {
        let song = with_cover(directory.path(), "flac.flac", picture);

        let (cover_art, peak) = peak_of(|| read_cover_art(&song));

        assert!(cover_art.unwrap().is_some());
        assert!(peak < 12 * PIXELS + MB, "{peak} bytes");
    }
}

const APIC_START: &[u8] = b"\0image/png\0\x03\0";
const TXXX_START: &[u8] = b"\0a description\0";

/// A frame of an ID3v2.3 or ID3v2.4 tag. A compressed one holds what it unpacks to after its size.
fn id3v2_frame(version: u8, id: &str, content: &[u8], compressed: bool) -> Vec<u8> {
    let size_bytes = |size: usize| match version {
        3 => (size as u32).to_be_bytes(),
        _ => [21, 14, 7, 0].map(|shift| (size >> shift) as u8 & 0x7F),
    };
    let (flags, body) = if compressed {
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::best());
        encoder.write_all(content).unwrap();
        let unpacked_size = size_bytes(content.len()).to_vec();
        let body = [unpacked_size, encoder.finish().unwrap()].concat();
        (if version == 3 { 0x80 } else { 0x09 }, body)
    } else {
        (0, content.to_vec())
    };
    let size = size_bytes(body.len());
    [id.as_bytes(), &size, &[0, flags], &body].concat()
}

/// The MP3 fixture with an ID3v2 tag of these frames, with or without an extended header.
fn mp3_with_frames(
    directory: &Path,
    version: u8,
    extended_header: bool,
    frames: &[Vec<u8>],
) -> PathBuf {
    let fixture = fs::read(fixture("audio/mp3-vbr-notoc.mp3")).unwrap();
    let audio_start = fixture
        .windows(2)
        .position(|bytes| bytes == [0xFF, 0xFB])
        .unwrap();
    let before_frames: &[u8] = match (extended_header, version) {
        (false, _) => &[],
        (true, 3) => &[0, 0, 0, 6, 0, 0, 0, 0, 0, 0],
        (true, _) => &[0, 0, 0, 6, 1, 0],
    };
    let content = [before_frames, &frames.concat()].concat();
    let flags = if extended_header { 0x40 } else { 0 };
    let size = [21, 14, 7, 0].map(|shift| (content.len() >> shift) as u8 & 0x7F);
    let song = [
        b"ID3",
        [version, 0, flags].as_slice(),
        &size,
        &content,
        &fixture[audio_start..],
    ]
    .concat();
    let path = directory.join(format!("{version}-{extended_header}.mp3"));
    fs::write(&path, song).unwrap();
    path
}

#[test]
fn a_compressed_id3v2_frame_is_not_read_and_the_others_are() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let directory = tempfile::tempdir().unwrap();
    let cover = fs::read(fixture("pictures/progressive.jpg")).unwrap();
    let zeros = vec![0; 64 * MB];
    for version in [3, 4] {
        for (id, start) in [("TXXX", TXXX_START), ("APIC", APIC_START)] {
            let title = id3v2_frame(version, "TIT2", b"\0A title", false);
            let compressed = id3v2_frame(version, id, &[start, &zeros].concat(), true);
            let cover = id3v2_frame(version, "APIC", &[APIC_START, &cover].concat(), false);
            let frames = [title, compressed, cover];
            let song = mp3_with_frames(directory.path(), version, false, &frames);

            let (metadata, peak) = peak_of(|| read_metadata(&song));
            assert_eq!(metadata.title, "A title", "{id} in 2.{version}");
            assert!(metadata.duration_sec.is_some(), "{id} in 2.{version}");
            assert!(peak < MB, "{id} in 2.{version}: {peak} bytes");

            let (cover_art, peak) = peak_of(|| read_cover_art(&song));
            assert!(cover_art.unwrap().is_some(), "{id} in 2.{version}");
            assert!(peak < MB, "{id} in 2.{version}: {peak} bytes");

            let (analysis, peak) = peak_of(|| analyze(&song, &Arc::new(ReadGate::new()), || false));
            assert!(analysis.is_ok(), "{id} in 2.{version}");
            assert!(peak < 4 * MB, "{id} in 2.{version}: {peak} bytes");
        }
    }
}

#[test]
fn a_compressed_id3v2_frame_is_found_wherever_it_is() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let directory = tempfile::tempdir().unwrap();
    for version in [3, 4] {
        let title = id3v2_frame(version, "TIT2", b"\0A title", false);
        let other = id3v2_frame(version, "PRIV", b"a\0", false);
        let compressed = id3v2_frame(version, "TXXX", TXXX_START, true);
        let few_frames = [title.clone(), compressed.clone()].concat();
        let many_frames = [title, other.repeat(5_000), compressed].concat();
        let places: [(&str, &[u8], &[u8]); 3] = [
            ("after zeros", &[0; 100_000], &few_frames),
            ("after other bytes", &[1; 1_000], &few_frames),
            ("after many frames", &[], &many_frames),
        ];
        for (place, before, frames) in places {
            let song = mp3_with_frames(directory.path(), version, false, &[frames.to_vec()]);
            fs::write(&song, [before, &fs::read(&song).unwrap()].concat()).unwrap();

            let metadata = read_metadata(&song);

            assert_eq!(metadata.title, "A title", "{place} in 2.{version}");
            assert!(metadata.duration_sec.is_some(), "{place} in 2.{version}");
        }
    }
}

/// The frames of such a tag are not looked at one by one, so it is lost as a whole.
#[test]
fn a_tag_with_an_extended_header_and_a_compressed_frame_is_not_read() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let directory = tempfile::tempdir().unwrap();
    let content = [TXXX_START, &vec![0; 64 * MB]].concat();
    for version in [3, 4] {
        let title = id3v2_frame(version, "TIT2", b"\0A title", false);
        let compressed = id3v2_frame(version, "TXXX", &content, true);
        let song = mp3_with_frames(directory.path(), version, true, &[title, compressed]);

        let (metadata, peak) = peak_of(|| read_metadata(&song));
        assert_eq!(metadata.title, format!("{version}-true"));
        assert!(peak < MB, "2.{version}: {peak} bytes");

        let (cover_art, peak) = peak_of(|| read_cover_art(&song));
        assert_eq!(cover_art, Err(CoverArtError::BrokenTags));
        assert!(peak < MB, "2.{version}: {peak} bytes");
    }
}
