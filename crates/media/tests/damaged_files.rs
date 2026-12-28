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

/// More comments, or other entries of a tag, than any normal file has.
const TOO_MANY: usize = 30_000;

/// The comments of a FLAC or Ogg file.
fn vorbis_comments(count: usize) -> Vec<u8> {
    let comment = |text: &[u8]| [&(text.len() as u32).to_le_bytes(), text].concat();
    [
        comment(b"the program that wrote them"),
        (count as u32 + 1).to_le_bytes().to_vec(),
        comment(b"NOTE=a").repeat(count),
        comment(b"TITLE=A title"),
    ]
    .concat()
}

fn flac_with_comments(count: usize) -> Vec<u8> {
    const LAST: u8 = 0x80;
    const COMMENTS: u8 = 4;
    let song = fixture("flac.flac");
    let block_end = |at: usize| {
        let length = u32::from_be_bytes([0, song[at + 1], song[at + 2], song[at + 3]]);
        at + 4 + length as usize
    };
    let first_block = &song[4..block_end(4)];
    let mut at = 4;
    while song[at] & LAST == 0 {
        at = block_end(at);
    }
    let comments = vorbis_comments(count);
    let mut header = (comments.len() as u32).to_be_bytes();
    header[0] = LAST | COMMENTS;
    let audio = &song[block_end(at)..];
    [b"fLaC", first_block, &header, &comments, audio].concat()
}

fn ogg_with_comments(name: &str, signature: &[u8], count: usize) -> Vec<u8> {
    let mut pages = read_pages(&fixture(name));
    let comments = pages
        .iter_mut()
        .flat_map(|page| &mut page.packets)
        .find(|packet| packet.starts_with(signature))
        .unwrap();
    *comments = [signature, &vorbis_comments(count), &[1]].concat();
    write_pages(&pages)
}

/// Chunks of a WAV or AIFF file.
fn iff_chunks(id: &[u8], content: &[u8], count: usize, size_bytes: fn(u32) -> [u8; 4]) -> Vec<u8> {
    let size = size_bytes(content.len() as u32);
    [id, &size, content].concat().repeat(count)
}

fn wav_with_comments(count: usize) -> Vec<u8> {
    let format = [1, 0, 1, 0, 0x40, 0x1F, 0, 0, 0x40, 0x1F, 0, 0, 1, 0, 8, 0];
    let own_tags = [
        b"INFO",
        iff_chunks(b"ICMT", b"a\0", count, u32::to_le_bytes).as_slice(),
        &iff_chunks(b"INAM", b"A title\0", 1, u32::to_le_bytes),
    ]
    .concat();
    let chunks: [(&[u8], &[u8]); 3] = [
        (b"fmt ", &format),
        (b"LIST", &own_tags),
        (b"data", &[128; 8_000]),
    ];
    iff_file([b"RIFF", b"WAVE"], &chunks, u32::to_le_bytes)
}

fn m4a_with_comments(count: usize) -> Vec<u8> {
    let atom = |kind: &[u8], content: &[u8]| {
        let size = (8 + content.len() as u32).to_be_bytes();
        [&size, kind, content].concat()
    };
    let text = |kind: &[u8], text: &[u8]| {
        let data = [&[0, 0, 0, 1, 0, 0, 0, 0], text].concat();
        atom(kind, &atom(b"data", &data))
    };
    let handler = [&[0; 8], b"mdirappl".as_slice(), &[0; 9]].concat();
    let items = [
        text(b"\xA9cmt", b"a").repeat(count),
        text(b"\xA9nam", b"A title"),
    ]
    .concat();
    let meta = [
        [0; 4].to_vec(),
        atom(b"hdlr", &handler),
        atom(b"ilst", &items),
    ]
    .concat();
    let tags = atom(b"udta", &atom(b"meta", &meta));
    let mut song = fixture("aac-moov-end.m4a");
    let moov = song.windows(4).rposition(|kind| kind == b"moov").unwrap() - 4;
    let size = (song.len() - moov + tags.len()) as u32;
    song[moov..moov + 4].copy_from_slice(&size.to_be_bytes());
    [song, tags].concat()
}

fn ape_tag(count: usize) -> Vec<u8> {
    const HAS_HEADER: u32 = 1 << 31;
    const IS_HEADER: u32 = 1 << 29;
    let item = |key: &str, value: &str| {
        let size = (value.len() as u32).to_le_bytes();
        [
            &size,
            [0; 4].as_slice(),
            key.as_bytes(),
            b"\0",
            value.as_bytes(),
        ]
        .concat()
    };
    let mut items: Vec<u8> = (0..count)
        .flat_map(|number| item(&format!("Note {number}"), "a"))
        .collect();
    items.extend(item("Title", "A title"));
    let header_or_footer = |flags: u32| {
        let fields = [2_000, items.len() as u32 + 32, count as u32 + 1, flags];
        [
            b"APETAGEX",
            fields.map(u32::to_le_bytes).as_flattened(),
            &[0; 8],
        ]
        .concat()
    };
    [
        header_or_footer(HAS_HEADER | IS_HEADER),
        items.clone(),
        header_or_footer(HAS_HEADER),
    ]
    .concat()
}

/// A song of every kind, with this many comments or other entries in its tags and then its title.
fn songs_with_entries(count: usize) -> Vec<(String, Vec<u8>)> {
    let mp3 = fixture("mp3-vbr-notoc.mp3");
    let audio_start = mp3
        .windows(2)
        .position(|bytes| bytes == [0xFF, 0xFB])
        .unwrap();
    let mp3 = &mp3[audio_start..];
    let frames = |version: u8| {
        let private: Vec<u8> = (0..count)
            .flat_map(|number| id3v2_frame(version, "PRIV", format!("{number}\0").as_bytes()))
            .collect();
        [private, id3v2_frame(version, "TIT2", b"\0A title")].concat()
    };
    let old_frame =
        |id: &[u8], text: &str| [id, &[0, 0, text.len() as u8], text.as_bytes()].concat();
    let old_frames: Vec<u8> = (0..count)
        .flat_map(|number| old_frame(b"TXX", &format!("\0{number}\0a")))
        .chain(old_frame(b"TT2", "\0A title"))
        .collect();
    let raw_aac = fixture("silence/gap.aac");
    let notes = iff_chunks(b"ANNO", b"a\0", count, u32::to_be_bytes);
    let mut aiff = [
        aiff(b""),
        notes,
        iff_chunks(b"NAME", b"A title\0", 1, u32::to_be_bytes),
    ]
    .concat();
    let aiff_size = aiff.len() as u32 - 8;
    aiff[4..8].copy_from_slice(&aiff_size.to_be_bytes());
    let songs = [
        ("id3v2.2.mp3", [&id3v2_tag(2, 0, &old_frames), mp3].concat()),
        ("id3v2.3.mp3", [&id3v2_tag(3, 0, &frames(3)), mp3].concat()),
        ("id3v2.4.mp3", [&id3v2_tag(4, 0, &frames(4)), mp3].concat()),
        ("id3v2.aac", [id3v2_tag(4, 0, &frames(4)), raw_aac].concat()),
        (
            "id3v2.wav",
            wav(b"A comment.", &id3v2_tag(3, 0, &frames(3))),
        ),
        ("ape at the start.mp3", [&ape_tag(count), mp3].concat()),
        ("ape at the end.mp3", [mp3, &ape_tag(count)].concat()),
        ("comments.flac", flac_with_comments(count)),
        (
            "vorbis.ogg",
            ogg_with_comments("vorbis.ogg", b"\x03vorbis", count),
        ),
        (
            "opus.opus",
            ogg_with_comments("opus.opus", b"OpusTags", count),
        ),
        ("comments.wav", wav_with_comments(count)),
        ("comments.m4a", m4a_with_comments(count)),
        ("aiff.wav", aiff),
    ];
    songs.map(|(name, song)| (name.to_owned(), song)).into()
}

#[test]
fn a_song_with_many_comments_keeps_its_tags() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let directory = tempfile::tempdir().unwrap();
    for (name, song) in songs_with_entries(500) {
        let path = directory.path().join(&name);
        fs::write(&path, song).unwrap();

        assert_eq!(read_metadata(&path).title, "A title", "{name}");
    }
}

#[test]
fn a_damaged_file_over_the_limit_is_read_without_its_tags() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let directory = tempfile::tempdir().unwrap();
    for (name, song) in songs_with_entries(TOO_MANY) {
        let path = directory.path().join(&name);
        fs::write(&path, song).unwrap();
        let read_gate = Arc::new(ReadGate::new());

        let (metadata, peak) = peak_of(|| read_metadata(&path));
        assert_eq!(metadata.title, name.rsplit_once('.').unwrap().0);
        assert!(peak < 4 * MB, "{name}: the tags take {peak} bytes");

        let cover = read_cover_picture(&path, &read_gate);
        assert!(!matches!(cover, Ok(Some(_))), "{name}");

        // Neither the analysis nor a deck knows AIFF.
        if name != "aiff.wav" {
            assert!(metadata.duration_sec.is_some(), "{name}");
        }
    }
}

#[test]
fn a_song_plays_without_reading_its_comments() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let directory = tempfile::tempdir().unwrap();
    let analyze = |name: &str, song: &[u8]| {
        let path = directory.path().join(name);
        fs::write(&path, song).unwrap();
        let (analysis, peak) = peak_of(|| analyze(&path, &Arc::new(ReadGate::new()), || false));
        (
            analysis.unwrap_or_else(|err| panic!("{name}: {err:?}")),
            peak,
        )
    };
    let few = songs_with_entries(1);
    let many = songs_with_entries(TOO_MANY);
    for ((name, few), (_, many)) in few.into_iter().zip(many) {
        if name == "aiff.wav" {
            continue;
        }
        let (expected, expected_peak) = analyze(&name, &few);
        // The start of the file can be damaged too. In an M4A file, that moves all of the audio.
        let starts: &[&[u8]] = match name.as_str() {
            "comments.m4a" => &[b""],
            _ => &[b"", b"junk"],
        };
        for before in starts {
            let (analysis, peak) = analyze(&name, &[*before, &many].concat());

            assert_eq!(analysis.peaks, expected.peaks, "{name}");
            let more = peak.saturating_sub(expected_peak);
            // An Ogg file has them in one packet, which is read as a whole.
            assert!(more < 2 * MB, "{name}: {more} bytes more");
        }
    }
}

/// Some programs say in the header of a tag that a footer follows it, and write none.
#[test]
fn a_song_after_a_tag_without_its_footer_keeps_its_tags() {
    const HAS_FOOTER: u8 = 0x10;
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let directory = tempfile::tempdir().unwrap();
    for version in [3, 4] {
        let tag = id3v2_tag(
            version,
            HAS_FOOTER,
            &id3v2_frame(version, "TIT2", b"\0A title"),
        );
        let footer = [b"3DI", &tag[3..10]].concat();
        for footer in [&[], footer.as_slice()] {
            for name in ["flac.flac", "mp3-cbr.mp3"] {
                let path = directory.path().join(name);
                let song = fixture(name);
                fs::write(&path, &song).unwrap();
                let expected = read_metadata(&path);
                fs::write(&path, [&tag, footer, &song].concat()).unwrap();

                let metadata = read_metadata(&path);

                let footer = footer.len();
                assert_eq!(
                    metadata.title, "A title",
                    "{name}, 2.{version}, {footer} bytes"
                );
                assert_eq!(
                    metadata.codec, expected.codec,
                    "{name}, 2.{version}, {footer} bytes"
                );
                assert_eq!(metadata.duration_sec, expected.duration_sec);
            }
        }
    }
}
