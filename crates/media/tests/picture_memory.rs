//! What the pictures in the tags of a song take in memory. The tests take turns, because they
//! measure all of the process.

use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use image::{DynamicImage, ImageBuffer, ImageFormat, Rgba};
use lofty::config::WriteOptions;
use lofty::file::TaggedFileExt;
use lofty::picture::{Picture, PictureType};
use lofty::tag::{Tag, TagExt};
use peak_alloc::PeakAlloc;
use streamline_media::{ReadGate, analyze, read_cover_art, read_metadata};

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
        deep_png.into_inner(),
    ] {
        let song = with_cover(directory.path(), "flac.flac", picture);

        let (cover_art, peak) = peak_of(|| read_cover_art(&song, &Arc::new(ReadGate::new())));

        assert!(cover_art.unwrap().is_some());
        assert!(peak < 12 * PIXELS + MB, "{peak} bytes");
    }
}
