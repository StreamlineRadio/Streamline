//! Whether a song stops before its end: its file is cut off, or a part of it is overwritten with
//! something else. A deck then plays the packets that are there, one after the other.
//!
//! A mark on a song that is fine is worse than no mark on one that isn't, so this needs proof. Whether a
//! file that doesn't say its length was cut off can't be told, such as a raw AAC file.

use std::io::{self, Read, Seek, SeekFrom};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::io::{MediaSource, MediaSourceStream, ReadBytes};

use crate::hidden_tags::InnerStream;
use crate::ogg_comments::{MAX_PAGE_BYTES, WithoutComments};
use crate::source::{Packet, Source};

/// How much shorter than its file says a song can play. All that is missing from a file that is fine
/// is less than a packet at the end: up to 0.07 s of an MP3, and 0.4 s of a FLAC with a tag after it
/// that isn't known.
const MARGIN_SECONDS: f64 = 1.0;

/// Which part of a file without a length can be something else than audio after the last packet, such
/// as a tag that isn't known. In a file that is fine it is some KB.
const LARGEST_REST: f64 = 0.1;

/// A length of this many bytes and up can be made up. A program that writes a WAV file to a pipe can't
/// go back to fill in the real one, and gives it 2 or 4 GiB, or a bit less.
const MADE_UP_BYTES: f64 = 2e9;

/// How much is read before the next look at whether the pass is cancelled.
const BLOCK_BYTES: u64 = 32 * 1024;

/// How far before the place where an Ogg file has been read its last page is looked for. Two streams
/// read up to 32 KB ahead, with a page in between, and the page before that has to be whole.
const OGG_PAGES_BACK: u64 = 4;

/// How far a file has been read. Symphonia reads up to 32 KB ahead.
#[derive(Clone, Default)]
pub(crate) struct ReadPosition(Arc<AtomicU64>);

impl ReadPosition {
    /// `media`, with the position in it noted here.
    pub fn follow(&self, media: Box<dyn MediaSource>) -> Box<dyn MediaSource> {
        Box::new(Followed {
            media,
            position: self.clone(),
        })
    }

    fn get(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}

struct Followed {
    media: Box<dyn MediaSource>,
    position: ReadPosition,
}

impl Read for Followed {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self.media.read(buffer)?;
        self.position.0.fetch_add(read as u64, Ordering::Relaxed);
        Ok(read)
    }
}

impl Seek for Followed {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let position = self.media.seek(to)?;
        self.position.0.store(position, Ordering::Relaxed);
        Ok(position)
    }
}

impl MediaSource for Followed {
    fn is_seekable(&self) -> bool {
        self.media.is_seekable()
    }

    fn byte_len(&self) -> Option<u64> {
        self.media.byte_len()
    }
}

/// The packets of a song that could be decoded.
#[derive(Default)]
pub(crate) struct Decoded {
    seconds: f64,
    bytes: u64,
    /// How far the file had been read when the last one came out.
    read_to: u64,
    /// When the last one starts in the file, in seconds.
    last_start: f64,
    /// One of them started before the one that it came after.
    started_over: bool,
}

impl Decoded {
    pub fn push(&mut self, packet: &Packet<'_>, position: &ReadPosition) {
        self.started_over |= packet.start + MARGIN_SECONDS < self.last_start;
        self.last_start = packet.start;
        self.seconds += packet.seconds;
        self.bytes += packet.bytes as u64;
        self.read_to = position.get();
    }

    /// Whether these are only a part of the song in `source`, once it gives no more of them. `error`
    /// is the one that it ended with. This can read the whole file again. `None` once `cancelled`.
    pub fn stops_early(
        &self,
        source: Source,
        error: Option<&SymphoniaError>,
        cancelled: impl Fn() -> bool,
    ) -> Option<bool> {
        // Another song starts in the file, and a deck plays only the first.
        if matches!(error, Some(SymphoniaError::ResetRequired)) {
            return Some(false);
        }
        if source.is_ogg() {
            return self.is_cut_off_ogg(source.into_stream(), cancelled);
        }
        // Another song of the same format, which Symphonia's reader goes on in somewhere in the middle.
        if self.started_over {
            return Some(true);
        }
        let bytes_per_second = self.bytes as f64 / self.seconds;
        let stated = source.stated_seconds;
        if let Some(stated) = stated.filter(|stated| stated * bytes_per_second < MADE_UP_BYTES) {
            return Some(stated - self.seconds > MARGIN_SECONDS);
        }
        let mut stream = source.into_stream();
        let Some(length) = stream.byte_len() else {
            return Some(false);
        };
        let rest = length.saturating_sub(self.read_to);
        if rest as f64 <= length as f64 * LARGEST_REST {
            return Some(false);
        }
        holds_a_tag(&mut stream, cancelled).map(|holds_a_tag| !holds_a_tag)
    }

    /// Whether an Ogg file ends in the middle of a page. A recording of a stream has no page that
    /// says it is the last, but all of its pages are whole. The length of the song is no proof: it is
    /// the time in the last page, and that jumps where a stream has a gap. `None` once `cancelled`.
    fn is_cut_off_ogg(
        &self,
        mut stream: MediaSourceStream<'_>,
        cancelled: impl Fn() -> bool,
    ) -> Option<bool> {
        let start = self
            .read_to
            .saturating_sub(OGG_PAGES_BACK * MAX_PAGE_BYTES as u64);
        // A failed read is noted further out.
        if stream.seek(SeekFrom::Start(start)).is_err() {
            return Some(false);
        }
        WithoutComments::new(InnerStream(stream))
            .ends_in_a_broken_page(cancelled)
            .unwrap_or(Some(false))
    }
}

/// Whether a tag starts in the file, other than at its very start. One at the end that says a wrong
/// size is still there, and then a large rest can be its cover. `None` once `cancelled`.
fn holds_a_tag(stream: &mut MediaSourceStream<'_>, cancelled: impl Fn() -> bool) -> Option<bool> {
    if stream.seek(SeekFrom::Start(1)).is_err() {
        return Some(false);
    }
    let mut last_bytes = 0_u64;
    while !cancelled() {
        for _ in 0..BLOCK_BYTES {
            let Ok(byte) = stream.read_u8() else {
                return Some(false);
            };
            last_bytes = last_bytes << 8 | u64::from(byte);
            if matches!(
                &last_bytes.to_be_bytes(),
                b"APETAGEX" | [b'I', b'D', b'3', 2..=4, 0, ..]
            ) {
                return Some(true);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Cursor;
    use std::path::Path;

    use crate::analysis::analyze_media;
    use crate::ogg_comments::{CHECKSUM, checksum};
    use crate::{Analysis, AnalysisError, LoadError};

    /// 3 s each, or a bit more, and the file says so.
    const WITH_A_LENGTH: [&str; 9] = [
        "mp3-cbr.mp3",
        "mp3-cbr-art.mp3",
        "mp3-vbr-xing.mp3",
        "aac-faststart.m4a",
        "flac.flac",
        "vorbis.ogg",
        "opus.opus",
        "opus.m4a",
        "wav.wav",
    ];

    fn fixture(name: &str) -> Vec<u8> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/audio")
            .join(name);
        fs::read(path).unwrap()
    }

    fn extension(name: &str) -> &str {
        name.rsplit('.').next().unwrap()
    }

    fn analyze(name: &str, file: Vec<u8>) -> Result<Analysis, AnalysisError> {
        analyze_media(Box::new(Cursor::new(file)), Some(extension(name)), || false)
    }

    #[track_caller]
    fn stops_early(what: &str, name: &str, file: Vec<u8>) -> bool {
        analyze(name, file)
            .unwrap_or_else(|err| panic!("{name}, {what}: {err:?}"))
            .stops_early
    }

    /// Bytes that are no audio, the same every run.
    fn noise(count: usize) -> Vec<u8> {
        let mut state = 0x2545_F491_4F6C_DD1D_u64;
        let mut bytes = Vec::with_capacity(count);
        while bytes.len() < count {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            bytes.extend(state.to_le_bytes());
        }
        bytes.truncate(count);
        bytes
    }

    fn web_page(count: usize) -> Vec<u8> {
        let page = b"<html><body>502 Bad Gateway</body></html>\n";
        page.iter().copied().cycle().take(count).collect()
    }

    /// `file` with something else in the place of its bytes from `at` on.
    fn replaced_from(file: &[u8], at: usize) -> [(&'static str, Vec<u8>); 3] {
        let count = file.len() - at;
        [
            ("zeros", vec![0; count]),
            ("noise", noise(count)),
            ("a web page", web_page(count)),
        ]
        .map(|(what, rest)| (what, [&file[..at], &rest].concat()))
    }

    /// The frames of an MP3 without a length, 15 s of it.
    fn mp3_without_length() -> Vec<u8> {
        fixture("mp3-vbr-notoc.mp3")[20..].repeat(5)
    }

    #[test]
    fn a_file_that_is_cut_off_stops_early() {
        for (name, left) in [
            ("mp3-cbr.mp3", 0.5),
            // The cover is a third of it.
            ("mp3-cbr-art.mp3", 0.6),
            ("mp3-vbr-xing.mp3", 0.5),
            ("flac.flac", 0.5),
            // Less is only its headers and a part of its first page.
            ("vorbis.ogg", 0.7),
            ("opus.opus", 0.5),
            ("wav.wav", 0.5),
        ] {
            let mut file = fixture(name);
            file.truncate((file.len() as f64 * left) as usize);

            assert!(stops_early("cut off", name, file), "{name}");
        }
    }

    #[test]
    fn a_file_with_something_else_at_its_end_stops_early() {
        for name in [
            "mp3-cbr.mp3",
            "mp3-vbr-xing.mp3",
            "aac-faststart.m4a",
            "flac.flac",
        ] {
            let file = fixture(name);
            for part in [5, 2] {
                for (what, damaged) in replaced_from(&file, file.len() / part) {
                    assert!(stops_early(what, name, damaged), "{name}, {what}");
                }
            }
        }
    }

    /// The tag comes after the damage, so the file looks whole from both sides.
    #[test]
    fn a_damaged_file_with_its_tag_at_the_end_stops_early() {
        let file = fixture("mp3-cbr.mp3");
        let tag = [b"TAG".as_slice(), &[b' '; 125]].concat();
        for (what, damaged) in replaced_from(&file, file.len() / 2) {
            let damaged = [damaged, tag.clone()].concat();

            assert!(stops_early(what, "mp3-cbr.mp3", damaged), "{what}");
        }
    }

    #[test]
    fn a_file_without_a_length_that_has_something_else_at_its_end_stops_early() {
        for (name, file) in [
            ("song.mp3", mp3_without_length()),
            ("song.aac", fixture("silence/gap.aac")),
        ] {
            assert!(!stops_early("whole", name, file.clone()), "{name}");
            for (what, damaged) in replaced_from(&file, file.len() / 2) {
                assert!(stops_early(what, name, damaged), "{name}, {what}");
            }
        }
    }

    #[test]
    fn the_part_that_plays_is_analyzed() {
        let file = fixture("flac.flac");
        let whole = analyze("flac.flac", file.clone()).unwrap();

        let half = analyze("flac.flac", file[..file.len() / 2].to_vec()).unwrap();

        assert_eq!(
            half.duration, whole.duration,
            "the file still says its length"
        );
        let [half_peaks, whole_peaks] = [&half, &whole].map(|it| it.peaks.level(2).len());
        assert!(
            (whole_peaks / 3..whole_peaks * 2 / 3).contains(&half_peaks),
            "{half_peaks} of {whole_peaks}"
        );
        let out_ms = half.cue_points.out_ms;
        assert!((1_000..2_000).contains(&out_ms), "{out_ms}");
        assert!(half.loudness.integrated_lufs.is_some());
    }

    #[test]
    fn a_file_without_any_audio_left_fails() {
        for name in ["mp3-cbr.mp3", "flac.flac", "wav.wav"] {
            let header = fixture(name)[..700].to_vec();

            let outcome = analyze(name, header).map(|analysis| analysis.stops_early);

            assert!(
                matches!(outcome, Err(AnalysisError::Failed(_)) | Ok(true)),
                "{name}: {outcome:?}"
            );
        }
        assert_eq!(
            analyze("song.mp3", web_page(50_000)),
            Err(AnalysisError::Failed(LoadError::Unsupported))
        );
    }

    #[test]
    fn a_whole_file_does_not_stop_early() {
        for name in WITH_A_LENGTH.into_iter().chain([
            "aac-moov-end.m4a",
            "mp3-vbr-notoc.mp3",
            "opus-mono.opus",
            "opus-5.1.opus",
            "silence/gap.aac",
            "silence/edges.mp3",
            "silence/silent.flac",
            "surround/5.1.m4a",
            "surround/silent-front-5.1.ogg",
        ]) {
            assert!(!stops_early("whole", name, fixture(name)), "{name}");
        }
    }

    fn id3v1() -> Vec<u8> {
        [b"TAG".as_slice(), &[b' '; 125]].concat()
    }

    /// An APE tag with a header, and with a cover of `cover_bytes`.
    fn ape(cover_bytes: usize) -> Vec<u8> {
        let header_or_footer = |flags: u32| {
            let size = (8 + 18 + cover_bytes + 32) as u32;
            let fields = [2_000, size, 1, 1 << 31 | flags, 0, 0].map(u32::to_le_bytes);
            [b"APETAGEX".as_slice(), &fields.concat()].concat()
        };
        [
            &header_or_footer(1 << 29),
            (cover_bytes as u32).to_le_bytes().as_slice(),
            &[2, 0, 0, 0],
            b"Cover Art (Front)\0",
            &noise(cover_bytes),
            &header_or_footer(0),
        ]
        .concat()
    }

    /// An ID3v2.4 tag with a cover of `cover_bytes`, and with a footer that says it is `size` long.
    fn id3v2(cover_bytes: usize, size: impl Fn(usize) -> usize) -> Vec<u8> {
        let header_or_footer = |name: &[u8], size: usize| {
            let size = [21, 14, 7, 0].map(|shift| (size >> shift & 0x7F) as u8);
            [name, &[4, 0, 0x10], &size].concat()
        };
        [
            header_or_footer(b"ID3", cover_bytes),
            noise(cover_bytes),
            header_or_footer(b"3DI", size(cover_bytes)),
        ]
        .concat()
    }

    /// A recording of a stream: it ends after a whole page, and has no last one.
    fn recorded(name: &str) -> Vec<u8> {
        let mut file = fixture(name);
        file.truncate(last_page(&file));
        file
    }

    /// As players and taggers leave them, and as a file system fills up its last block.
    #[test]
    fn other_bytes_after_the_song_do_not_make_it_stop_early() {
        // Far more than a tenth of each song, and less than what Symphonia refuses after an Ogg.
        const COVER: usize = 20_000;
        let without_footer = || id3v2(COVER, |size| size)[..10 + COVER].to_vec();
        for (name, file) in WITH_A_LENGTH
            .map(|name| (name, fixture(name)))
            .into_iter()
            .chain([
                ("song.mp3", mp3_without_length()),
                ("song.aac", fixture("silence/gap.aac")),
                ("song.ogg", recorded("vorbis.ogg")),
                ("song.opus", recorded("opus.opus")),
            ])
        {
            for (what, rest) in [
                ("ID3v1", id3v1()),
                ("zeros", vec![0; 4_096]),
                ("a text", web_page(1_000)),
                ("APE", ape(COVER)),
                ("ID3v2", id3v2(COVER, |size| size)),
                ("ID3v2 without a footer", without_footer()),
                ("ID3v2 that says 0", id3v2(COVER, |_| 0)),
                ("ID3v2 that is too short", id3v2(COVER, |size| size - 500)),
                ("ID3v2 that is too long", id3v2(COVER, |size| size + 500)),
                ("ID3v2 longer than the file", id3v2(COVER, |_| 200_000_000)),
                (
                    "ID3v2 and ID3v1",
                    [id3v2(COVER, |size| size), id3v1()].concat(),
                ),
                (
                    "ID3v2 with a wrong size and ID3v1",
                    [id3v2(COVER, |_| 7), id3v1()].concat(),
                ),
                (
                    "ID3v2, APE and ID3v1",
                    [id3v2(COVER, |size| size), ape(COVER), id3v1()].concat(),
                ),
                (
                    "APE and ID3v2",
                    [ape(COVER), id3v2(COVER, |size| size)].concat(),
                ),
                (
                    "APE and ID3v2 with a wrong size",
                    [ape(COVER), id3v2(COVER, |_| 7)].concat(),
                ),
            ] {
                let file = [file.clone(), rest].concat();

                assert!(!stops_early(what, name, file), "{name}, {what}");
            }
        }
    }

    #[test]
    fn a_damaged_file_without_a_length_stops_early_also_with_a_large_tag() {
        for (name, file) in [
            ("song.mp3", mp3_without_length()),
            ("song.aac", fixture("silence/gap.aac").repeat(4)),
        ] {
            let tag = || id3v2(5_000, |size| size);
            for (what, damaged) in replaced_from(&file, file.len() / 2) {
                for (place, file) in [
                    ("at the end", [damaged.clone(), tag()].concat()),
                    ("at the start", [tag(), damaged].concat()),
                ] {
                    assert!(
                        stops_early(what, name, file),
                        "{name}, {what}, a tag {place}"
                    );
                }
            }
        }
    }

    /// A recording of a stream ends anywhere, and its file doesn't say how long it is.
    #[test]
    fn a_part_of_a_packet_at_the_end_does_not_make_a_song_stop_early() {
        for (name, file) in [
            ("song.mp3", mp3_without_length()),
            ("song.aac", fixture("silence/gap.aac")),
            ("mp3-cbr.mp3", fixture("mp3-cbr.mp3")),
        ] {
            let cut_off = file[..file.len() - 50].to_vec();

            assert!(!stops_early("cut off", name, cut_off), "{name}");
        }
    }

    /// A program that writes to a pipe can't go back to fill in the length.
    #[test]
    fn a_wav_file_with_a_made_up_length_does_not_stop_early() {
        let file = fixture("wav.wav");
        let data = file.windows(4).position(|name| name == b"data").unwrap();
        for length in [
            0x7FFF_0000_u32,
            0x7FFF_F000,
            0x8000_0000,
            0xFFFF_FFFE,
            u32::MAX,
        ] {
            let whole = length.saturating_add(data as u32);
            let header = [b"RIFF".as_slice(), &whole.to_le_bytes(), &file[8..data + 4]].concat();
            let file = [&header, length.to_le_bytes().as_slice(), &file[data + 8..]].concat();

            assert!(!stops_early("a pipe", "wav.wav", file), "{length:#x}");
        }
    }

    /// An HE-AAC packet is twice as long as what comes out of a decoder that only knows AAC-LC.
    #[test]
    fn packets_that_decode_to_half_of_their_length_do_not_make_a_song_stop_early() {
        let mut file = fixture("aac-faststart.m4a");
        let lengths = file.windows(4).position(|name| name == b"stts").unwrap() + 8;
        let count = u32::from_be_bytes(file[lengths..lengths + 4].try_into().unwrap()) as usize;
        assert!(count > 0);
        for entry in 0..count {
            let length = lengths + 4 + 8 * entry + 4;
            let doubled = 2 * u32::from_be_bytes(file[length..length + 4].try_into().unwrap());
            file[length..length + 4].copy_from_slice(&doubled.to_be_bytes());
        }

        let analysis = analyze("aac-faststart.m4a", file).unwrap();

        assert!(
            analysis.duration.as_secs_f64() > 6.0,
            "{:?}",
            analysis.duration
        );
        assert!(!analysis.stops_early);
    }

    #[test]
    fn a_second_song_in_the_file_does_not_make_the_first_stop_early() {
        for (name, other) in [
            ("mp3-cbr.mp3", "mp3-cbr-art.mp3"),
            ("mp3-vbr-notoc.mp3", "mp3-cbr-art.mp3"),
            ("silence/gap.aac", "silence/gap.aac"),
            ("vorbis.ogg", "vorbis.ogg"),
            ("vorbis.ogg", "surround/silent-front-3.0.ogg"),
            ("opus.opus", "opus-mono.opus"),
        ] {
            let file = [fixture(name), fixture(other)].concat();

            assert!(!stops_early("joined", name, file), "{name} and {other}");
        }
    }

    /// Where the last page of an Ogg file starts.
    fn last_page(file: &[u8]) -> usize {
        file.windows(4).rposition(|bytes| bytes == b"OggS").unwrap()
    }

    /// Where each page of an Ogg file starts.
    fn page_starts(file: &[u8]) -> Vec<usize> {
        let starts = file.windows(4).enumerate();
        starts
            .filter(|(_, bytes)| bytes == b"OggS")
            .map(|(at, _)| at)
            .collect()
    }

    /// Each page of an Ogg file is whole or it isn't, and a recording has no flag on its last one.
    #[test]
    fn an_ogg_file_that_ends_after_a_whole_page_does_not_stop_early() {
        for name in ["vorbis.ogg", "opus.opus"] {
            assert!(!stops_early("a recording", name, recorded(name)), "{name}");

            let file = fixture(name);
            let cut_off = &file[..file.len() - 50];
            assert!(stops_early("cut off", name, cut_off.to_vec()), "{name}");
            for (what, rest) in [("a tag", id3v1()), ("zeros", vec![0; 4_096])] {
                let file = [cut_off, &rest].concat();
                assert!(stops_early(what, name, file), "{name}, {what}");
            }
        }
    }

    /// Pages that got lost in a recording, or an Opus stream that sends nothing in a silence.
    #[test]
    fn an_ogg_file_with_a_gap_in_the_middle_does_not_stop_early() {
        for name in ["vorbis.ogg", "opus.opus"] {
            let file = fixture(name);
            let pages = page_starts(&file);
            let last = last_page(&file);
            let without_pages = [&file[..pages[3]], &file[last..]].concat();
            assert!(!stops_early("lost pages", name, without_pages), "{name}");

            let mut with_a_jump = file.clone();
            for (number, start) in pages.iter().enumerate().skip(3) {
                let end = pages.get(number + 1).copied().unwrap_or(file.len());
                let page = &mut with_a_jump[*start..end];
                let position = u64::from_le_bytes(page[6..14].try_into().unwrap());
                page[6..14].copy_from_slice(&(position + 10 * 48_000).to_le_bytes());
                let checksum = checksum(page);
                page[CHECKSUM].copy_from_slice(&checksum);
            }
            let cut_off = with_a_jump[..file.len() - 50].to_vec();
            assert!(!stops_early("a jump", name, with_a_jump), "{name}");
            assert!(stops_early("a jump, cut off", name, cut_off), "{name}");
        }
    }
}
