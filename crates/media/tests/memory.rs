mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use common::{FORMATS, fixture, new_deck, next_event};
use lofty::config::WriteOptions;
use lofty::file::TaggedFileExt;
use lofty::picture::Picture;
use lofty::tag::{Tag, TagExt};
use peak_alloc::PeakAlloc;
use streamline_media::DeckEvent;

#[global_allocator]
static ALLOCATOR: PeakAlloc = PeakAlloc;

fn with_large_picture(directory: &Path, name: &str) -> PathBuf {
    let copy = directory.join(name);
    fs::copy(fixture(name), &copy).unwrap();
    let mut tag = Tag::new(lofty::read_from_path(&copy).unwrap().primary_tag_type());
    tag.push_picture(Picture::unchecked(vec![0x7F; 12 * 1024 * 1024]).build());
    tag.save_to_path(&copy, WriteOptions::default()).unwrap();
    copy
}

#[test]
fn a_deck_stays_within_8_mb() {
    let directory = tempfile::tempdir().unwrap();
    let with_pictures = ["mp3-cbr.mp3", "flac.flac", "aac-faststart.m4a"]
        .map(|name| with_large_picture(directory.path(), name));
    let mut block = vec![0.0; 2 * 256];
    for song in FORMATS.map(fixture).into_iter().chain(with_pictures) {
        let name = song.display();
        let before = ALLOCATOR.current_usage();
        ALLOCATOR.reset_peak_usage();
        let (deck, mut output) = new_deck();
        deck.load(song.clone());
        assert!(matches!(
            next_event(&deck, &mut output),
            DeckEvent::Loaded { .. }
        ));
        while !output.is_finished() {
            if output.read(&mut block) == 0 {
                thread::sleep(Duration::from_millis(1));
            }
        }
        let peak = ALLOCATOR.peak_usage() - before;
        assert!(peak <= 8 * 1024 * 1024, "{name}: {peak} bytes");
    }
}
