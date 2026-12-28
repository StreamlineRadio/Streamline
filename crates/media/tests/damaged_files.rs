//! What reading a damaged file takes at most. The tests take turns, because they measure all of the
//! process, and what could overflow the stack runs in a process of its own.

mod ogg;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, PoisonError};
use std::{env, fs, thread};

use ogg::{read_pages, write_pages};
use peak_alloc::PeakAlloc;
use streamline_media::{AnalysisError, LoadError, Metadata, ReadGate, analyze, read_cover_picture};

#[global_allocator]
static ALLOCATOR: PeakAlloc = PeakAlloc;

static TURN: Mutex<()> = Mutex::new(());

const MB: usize = 1024 * 1024;

/// What a thread gets unless it asks for more.
const STACK_BYTES: usize = 2 * MB;

/// The file that `read_the_file_of_another_test` reads.
const FILE: &str = "STREAMLINE_TEST_DAMAGED_FILE";

fn fixture(name: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/audio")
        .join(name);
    fs::read(path).unwrap()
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

/// Numbers of any count of bits one after the other, with the lowest bit first.
#[derive(Default)]
struct BitWriter {
    bytes: Vec<u8>,
    bits: usize,
}

impl BitWriter {
    fn write(&mut self, number: usize, bits: usize) {
        for bit in 0..bits {
            if self.bits.is_multiple_of(8) {
                self.bytes.push(0);
            }
            self.bytes[self.bits / 8] |= ((number >> bit & 1) as u8) << (self.bits % 8);
            self.bits += 1;
        }
    }
}

/// A Vorbis setup header with `books` codebooks, which all have 2 to the power `length` entries.
fn vorbis_setup(books: usize, length: usize) -> Vec<u8> {
    let mut setup = BitWriter::default();
    for byte in *b"\x05vorbis" {
        setup.write(usize::from(byte), 8);
    }
    setup.write(books - 1, 8);
    for _ in 0..books {
        setup.write(0x56_4342, 24);
        setup.write(1, 16);
        setup.write(1 << length, 24);
        // All the codewords have the same length.
        setup.write(1, 1);
        setup.write(length - 1, 5);
        setup.write(1 << length, length + 1);
        // No values for the entries.
        setup.write(0, 4);
    }
    setup.bytes
}

#[test]
fn a_damaged_vorbis_header_is_refused_before_it_takes_memory() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let directory = tempfile::tempdir().unwrap();
    let song = directory.path().join("song.ogg");
    let fixture = fixture("vorbis.ogg");
    for (books, length) in [(1, 17), (64, 11), (256, 9)] {
        let mut pages = read_pages(&fixture);
        let setup = pages
            .iter_mut()
            .flat_map(|page| &mut page.packets)
            .find(|packet| packet.starts_with(b"\x05vorbis"))
            .unwrap();
        *setup = vorbis_setup(books, length);
        fs::write(&song, write_pages(&pages)).unwrap();

        let (analysis, peak) = peak_of(|| analyze(&song, &Arc::new(ReadGate::new()), || false));

        assert!(peak < MB, "{books} codebooks: {peak} bytes");
        assert_eq!(
            analysis.err(),
            Some(AnalysisError::Failed(LoadError::Corrupt)),
            "{books} codebooks"
        );
    }
}

/// A frame of an ID3v2.3 or ID3v2.4 tag.
fn id3v2_frame(version: u8, id: &str, content: &[u8]) -> Vec<u8> {
    let size = match version {
        3 => (content.len() as u32).to_be_bytes(),
        _ => synchsafe(content.len()),
    };
    [id.as_bytes(), &size, &[0; 2], content].concat()
}

fn synchsafe(size: usize) -> [u8; 4] {
    [21, 14, 7, 0].map(|shift| (size >> shift) as u8 & 0x7F)
}

/// `depth` chapters or tables of contents, one in the other, with `innermost` in the last one. In
/// an ID3v2.4 tag they are unsynchronised, which takes the most to read.
fn nested_frames(version: u8, id: &str, depth: usize, innermost: Vec<u8>) -> Vec<u8> {
    let before_frames: &[u8] = match id {
        "CHAP" => &[b'a', 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        _ => &[b'a', 0, 0, 0],
    };
    (0..depth).fold(innermost, |frames, _| {
        let mut frame = id3v2_frame(version, id, &[before_frames, &frames].concat());
        frame[9] = if version == 3 { 0 } else { 2 };
        frame
    })
}

fn id3v2_tag(version: u8, flags: u8, content: &[u8]) -> Vec<u8> {
    let header = [b'I', b'D', b'3', version, 0, flags];
    [&header, synchsafe(content.len()).as_slice(), content].concat()
}

/// A WAV or AIFF file of these chunks.
fn iff_file(
    kind: [&[u8]; 2],
    chunks: &[(&[u8], &[u8])],
    size_bytes: fn(u32) -> [u8; 4],
) -> Vec<u8> {
    let mut content = kind[1].to_vec();
    for (id, chunk) in chunks {
        content.extend_from_slice(id);
        content.extend(size_bytes(chunk.len() as u32));
        content.extend_from_slice(chunk);
        content.resize(content.len().next_multiple_of(2), 0);
    }
    let size = size_bytes(content.len() as u32);
    [kind[0], &size, &content].concat()
}

/// A WAV file with this tag, and with `comment` in its own tags before that.
fn wav(comment: &[u8], tag: &[u8]) -> Vec<u8> {
    let format = [1, 0, 1, 0, 0x40, 0x1F, 0, 0, 0x40, 0x1F, 0, 0, 1, 0, 8, 0];
    let comment_size = (comment.len() as u32).to_le_bytes();
    let own_tags = [b"INFOICMT", comment_size.as_slice(), comment].concat();
    let chunks: [(&[u8], &[u8]); 4] = [
        (b"fmt ", &format),
        (b"data", &[128; 8_000]),
        (b"LIST", &own_tags),
        (b"id3 ", tag),
    ];
    iff_file([b"RIFF", b"WAVE"], &chunks, u32::to_le_bytes)
}

fn aiff(tag: &[u8]) -> Vec<u8> {
    // Mono, 8,000 frames of 8 bits, and 8,000 Hz as an 80-bit number.
    let format = [
        0, 1, 0, 0, 0x1F, 0x40, 0, 8, 0x40, 0x0B, 0xFA, 0, 0, 0, 0, 0, 0, 0,
    ];
    let chunks: [(&[u8], &[u8]); 3] = [(b"COMM", &format), (b"SSND", &[0; 8_008]), (b"ID3 ", tag)];
    iff_file([b"FORM", b"AIFF"], &chunks, u32::to_be_bytes)
}

/// A song with a tag of these frames, in each of the places and forms that a tag can have.
fn songs_with_frames(directory: &Path, version: u8, frames: &[u8]) -> Vec<PathBuf> {
    const UNSYNCHRONISED: u8 = 0x80;
    const EXTENDED_HEADER: u8 = 0x40;
    let mp3 = fixture("mp3-vbr-notoc.mp3");
    let audio_start = mp3
        .windows(2)
        .position(|bytes| bytes == [0xFF, 0xFB])
        .unwrap();
    let mp3 = &mp3[audio_start..];
    let flac = fixture("flac.flac");
    let tag = id3v2_tag(version, 0, frames);
    let unsynchronised: Vec<u8> = frames
        .iter()
        .flat_map(|byte| {
            // From version 2.4 on, the frames count these zeros in their size.
            if *byte == 0xFF && version == 3 {
                vec![0xFF, 0]
            } else {
                vec![*byte]
            }
        })
        .collect();
    let unsynchronised = id3v2_tag(version, UNSYNCHRONISED, &unsynchronised);
    let extended_header: &[u8] = match version {
        3 => &[0, 0, 0, 6, 0, 0, 0, 0, 0, 0],
        _ => &[0, 0, 0, 6, 1, 0],
    };
    let extended = id3v2_tag(
        version,
        EXTENDED_HEADER,
        &[extended_header, frames].concat(),
    );
    let songs = [
        ("start.mp3", [&tag, mp3].concat()),
        ("zeros.mp3", [&[0; 5_000], tag.as_slice(), mp3].concat()),
        ("junk.mp3", [&[1; 16], tag.as_slice(), mp3].concat()),
        ("unsynchronised.mp3", [&unsynchronised, mp3].concat()),
        ("extended.mp3", [&extended, mp3].concat()),
        ("song.flac", [tag.as_slice(), &flac].concat()),
        ("song.wav", wav(b"A comment.", &tag)),
        ("song.aiff", aiff(&tag)),
    ];
    songs
        .into_iter()
        .map(|(name, bytes)| {
            let song = directory.join(name);
            fs::write(&song, bytes).unwrap();
            song
        })
        .collect()
}

#[test]
fn a_damaged_tag_stays_within_the_stack() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let directory = tempfile::tempdir().unwrap();
    for version in [3, 4] {
        for id in ["CHAP", "CTOC"] {
            let nested = nested_frames(version, id, 1_000, Vec::new());
            // Links and comments that go on after their text.
            let link = [b"a\0", nested.as_slice()].concat();
            let comment = [b"\x01eng\xFF\xFE\0\0\0\0", nested.as_slice()].concat();
            // The start of a tag, which is not read as one.
            let long_frame = id3v2_frame(version, "TXXX", &[0; 1_000_000]);
            let other_tag = &id3v2_tag(version, 0, &long_frame)[..20];
            let frames = [
                id3v2_frame(version, "WOAR", &link),
                id3v2_frame(version, "COMM", &comment),
                id3v2_frame(version, "USLT", &comment),
                nested.clone(),
                id3v2_frame(version, "PRIV", &[b"a\0", other_tag].concat()),
                nested,
                id3v2_frame(version, "TIT2", b"\0A title"),
            ]
            .concat();
            let mut songs = songs_with_frames(directory.path(), version, &frames);
            let two_tags = directory.path().join("two tags.wav");
            let tag = id3v2_tag(version, 0, &frames);
            fs::write(&two_tags, wav(other_tag, &tag)).unwrap();
            songs.push(two_tags);
            for song in songs {
                let output = Command::new(env::current_exe().unwrap())
                    .args(["--exact", "read_the_file_of_another_test", "--ignored"])
                    .env(FILE, &song)
                    .output()
                    .unwrap();
                let printed = String::from_utf8_lossy(&output.stdout);
                let failure = String::from_utf8_lossy(&output.stderr);
                let name = song.file_name().unwrap().display();
                assert!(
                    output.status.success() && printed.contains("1 passed"),
                    "{id} in 2.{version} in {name}: {printed}{failure}"
                );
            }
        }
    }
}

#[test]
#[ignore = "a part of a_damaged_tag_stays_within_the_stack"]
fn read_the_file_of_another_test() {
    let song = PathBuf::from(env::var_os(FILE).unwrap());
    let read_in_every_way = move || {
        let read_gate = Arc::new(ReadGate::new());
        let _ = read_cover_picture(&song, &read_gate);
        let _ = analyze(&song, &read_gate, || false);
        read_metadata(&song)
    };
    let reader = thread::Builder::new()
        .stack_size(STACK_BYTES)
        .spawn(read_in_every_way)
        .unwrap();
    assert_eq!(reader.join().unwrap().title, "A title");
}

#[test]
fn a_damaged_tag_stays_within_the_memory() {
    const FRAME_BYTES: usize = 8 * MB;
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let directory = tempfile::tempdir().unwrap();
    for version in [3, 4] {
        let innermost = id3v2_frame(
            version,
            "PRIV",
            &[b"a\0", vec![1; FRAME_BYTES].as_slice()].concat(),
        );
        let frames = nested_frames(version, "CHAP", 40, innermost);
        for song in songs_with_frames(directory.path(), version, &frames) {
            let name = song.file_name().unwrap().display();

            let (_, peak) = peak_of(|| analyze(&song, &Arc::new(ReadGate::new()), || false));
            assert!(
                peak < 4 * MB,
                "{name} in 2.{version}: the analysis takes {peak} bytes"
            );

            let (_, peak) = peak_of(|| read_metadata(&song));
            assert!(
                peak < 4 * FRAME_BYTES,
                "{name} in 2.{version}: the tags take {peak} bytes"
            );
        }
    }
}

#[test]
fn a_song_with_many_chapters_keeps_its_tags() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let directory = tempfile::tempdir().unwrap();
    for version in [3, 4] {
        let chapters: Vec<u8> = (1..=500)
            .flat_map(|chapter| {
                let title = format!("\0CHAPTER {chapter}");
                let title = id3v2_frame(version, "TIT2", title.as_bytes());
                nested_frames(version, "CHAP", 1, title)
            })
            .collect();
        let frames = [
            id3v2_frame(version, "TPE1", b"\0CHAPTER 1 TO 500"),
            chapters,
            id3v2_frame(version, "TIT2", b"\0THE CHAPTER 1 TITLE"),
            id3v2_frame(version, "TALB", b"\0CTOC 0123456789"),
        ];
        for song in songs_with_frames(directory.path(), version, &frames.concat()) {
            let metadata = read_metadata(&song);

            let name = song.file_name().unwrap().display();
            assert_eq!(
                metadata.title, "THE CHAPTER 1 TITLE",
                "{name} in 2.{version}"
            );
            assert_eq!(
                metadata.artist.as_deref(),
                Some("CHAPTER 1 TO 500"),
                "{name} in 2.{version}"
            );
            assert_eq!(
                metadata.album.as_deref(),
                Some("CTOC 0123456789"),
                "{name} in 2.{version}"
            );
        }
    }
}
