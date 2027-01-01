//! Many programs write an ID3v1 or an APEv2 tag at the end of a file, and some an ID3v2.4 tag.
//! Symphonia reads on into it.
//! In a FLAC file it takes the tag for a part of the last frame, whose checksum then doesn't match,
//! and drops that frame. In an MP3 or a raw AAC file it looks for more packets, and a cover has bytes
//! that look like some. So such a file is read up to its tags.

use std::io::{self, Read, Seek, SeekFrom};

use symphonia::core::io::MediaSource;

use crate::flac_frame::{LastFrame, last_frame};
use crate::id3v2::{FOOTER_START, HEADER_BYTES, synchsafe};

const ID3V1_BYTES: usize = 128;
/// An APE tag ends with a footer, and can start with a header that is as long.
const APE_FOOTER_BYTES: usize = 32;
/// How much of the end of a file is read at once, to see which tag it ends with. That takes the length
/// of an ID3v1 tag, and the rest saves a read when there is a small tag.
const TAIL_BYTES: u64 = 512;
/// The same for a FLAC file, whose last frame is looked for too. A common one fits in this.
const FLAC_TAIL_BYTES: u64 = 32 * 1024;
/// Where no frame is found in that, there can be longer ones, or other bytes behind them. So these are
/// tried after it, and the last holds nearly any frame that FLAC can have.
const LONGER_FLAC_TAILS_BYTES: [u64; 2] = [256 * 1024, 1024 * 1024];
/// No tag is shorter than lyrics without any text.
const TAG_START_BYTES: u64 = 15;
/// Some programs add a tag without looking for the one that is there. More than this in a row are
/// not looked at.
const MAX_TAGS: usize = 20;
/// Lyrics can be before an ID3v1 tag. They end with their size, in digits, and this.
const LYRICS3_END: &[u8] = b"LYRICS200";
const LYRICS3_SIZE_DIGITS: usize = 6;
/// `media`, an MP3 or a raw AAC file, ending where the tags at its end start, when it has some. A file
/// that fails to read while they are looked for is used as it is, so it plays as far as it can be read.
/// Only a failure to go back to its start fails this.
pub(crate) fn without_end_tags(
    mut media: Box<dyn MediaSource>,
) -> io::Result<Box<dyn MediaSource>> {
    let audio_end = audio_end(media.as_mut(), TAIL_BYTES).unwrap_or(None);
    ending_at(media, audio_end.map(|(end, _)| end))
}

/// Like [`without_end_tags`], of a FLAC file, and with its last frame.
pub(crate) fn without_flac_end_tags(
    mut media: Box<dyn MediaSource>,
) -> io::Result<(Box<dyn MediaSource>, Option<LastFrame>)> {
    let Some((end, last)) = last_flac_frame(media.as_mut()).unwrap_or(None) else {
        return Ok((ending_at(media, None)?, None));
    };
    // The audio can hold the bytes a tag starts with by chance, and a file can be cut short before its
    // tag. Only what follows a whole frame is left out.
    let end = last.ends_the_bytes.then_some(end);
    Ok((ending_at(media, end)?, Some(last)))
}

/// Where the tags at the end of the file start, and the last frame before that.
fn last_flac_frame(media: &mut dyn MediaSource) -> io::Result<Option<(u64, LastFrame)>> {
    let Some((end, mut tail)) = audio_end(media, FLAC_TAIL_BYTES)? else {
        return Ok(None);
    };
    let mut last = last_frame(&tail);
    for tail_bytes in LONGER_FLAC_TAILS_BYTES {
        if last.is_none() && (tail.len() as u64) < end {
            tail = read_before(media, end, tail_bytes)?;
            last = last_frame(&tail);
        }
    }
    Ok(last.map(|mut last| {
        last.start += end - tail.len() as u64;
        (end, last)
    }))
}

/// `media` from its start, up to `end` when there is one.
fn ending_at(
    mut media: Box<dyn MediaSource>,
    end: Option<u64>,
) -> io::Result<Box<dyn MediaSource>> {
    if media.is_seekable() {
        media.seek(SeekFrom::Start(0))?;
    }
    Ok(match end.filter(|end| media.byte_len() != Some(*end)) {
        Some(end) => Box::new(EndingAt {
            media,
            end,
            position: 0,
        }),
        None => media,
    })
}

/// Where the tags at the end of a file start, or else the file ends, and about `tail_bytes` before that.
/// `None` when that can't be told.
fn audio_end(media: &mut dyn MediaSource, tail_bytes: u64) -> io::Result<Option<(u64, Vec<u8>)>> {
    let Some(mut end) = media.byte_len().filter(|_| media.is_seekable()) else {
        return Ok(None);
    };
    let mut tail = read_before(media, end, tail_bytes)?;
    for _ in 0..MAX_TAGS {
        let Some(tag) = last_tag_length(media, &tail, end)? else {
            break;
        };
        end -= tag;
        match tail.len().checked_sub(tag as usize) {
            Some(left) if left >= ID3V1_BYTES => tail.truncate(left),
            _ => tail = read_before(media, end, tail_bytes)?,
        }
    }
    Ok(Some((end, tail)))
}

/// The `count` bytes before `end`, or all of them when there are fewer.
fn read_before(media: &mut dyn MediaSource, end: u64, count: u64) -> io::Result<Vec<u8>> {
    let start = end.saturating_sub(count);
    media.seek(SeekFrom::Start(start))?;
    let mut bytes = vec![0; (end - start) as usize];
    media.read_exact(&mut bytes)?;
    Ok(bytes)
}

/// The length of the tag that ends at `end`, after `tail`. A tag can have a wrong size, which would
/// take a part of the song with it, so it only counts when a tag starts there.
fn last_tag_length(media: &mut dyn MediaSource, tail: &[u8], end: u64) -> io::Result<Option<u64>> {
    let length = if let Some(footer) = ape_footer(tail) {
        ape_length(footer, end)
    } else if let Some(id3v2) = id3v2_length(tail).filter(|id3v2| *id3v2 <= end) {
        id3v2
    } else if let Some(lyrics) = lyrics3_length(tail).filter(|lyrics| *lyrics <= end) {
        lyrics
    } else {
        // The items of an APE tag can hold "TAG" where this would start, so that goes first.
        let id3v1 = tail.len().checked_sub(ID3V1_BYTES);
        let has_id3v1 = id3v1.is_some_and(|start| tail[start..].starts_with(b"TAG"));
        return Ok(has_id3v1.then_some(ID3V1_BYTES as u64));
    };
    let start = read_before(media, end - length + TAG_START_BYTES, TAG_START_BYTES)?;
    Ok(starts_a_tag(&start).then_some(length))
}

/// The length of the ID3v2.4 tag that `bytes` end with. Its footer is like its header.
fn id3v2_length(bytes: &[u8]) -> Option<u64> {
    let footer: &[u8; HEADER_BYTES as usize] = bytes.last_chunk()?;
    let [_, _, _, _, _, _, size @ ..] = *footer;
    let length = HEADER_BYTES + synchsafe(size) + HEADER_BYTES;
    footer.starts_with(&FOOTER_START).then_some(length)
}

/// The length of the lyrics that `bytes` end with.
fn lyrics3_length(bytes: &[u8]) -> Option<u64> {
    let before = bytes.strip_suffix(LYRICS3_END)?;
    let digits = before.last_chunk::<LYRICS3_SIZE_DIGITS>()?;
    let size: u64 = str::from_utf8(digits).ok()?.parse().ok()?;
    Some(size + (LYRICS3_SIZE_DIGITS + LYRICS3_END.len()) as u64)
}

/// Whether lyrics, an ID3v2 or an APE tag can start with these bytes. An APE tag without a header
/// starts with an item: a size, flags of which most are 0, and a name in ASCII.
fn starts_a_tag(bytes: &[u8]) -> bool {
    let starts: [&[u8]; 3] = [b"LYRICSBEGIN", b"APETAGEX", b"ID3"];
    let is_ape_item = matches!(
        bytes,
        [_, _, _, _, _, 0, 0, 0, b' '..=b'~', b' '..=b'~', ..]
    );
    is_ape_item || starts.iter().any(|start| bytes.starts_with(start))
}

/// The footer of an APE tag that `bytes` end with.
fn ape_footer(bytes: &[u8]) -> Option<&[u8; APE_FOOTER_BYTES]> {
    bytes
        .last_chunk()
        .filter(|footer| footer.starts_with(b"APETAGEX"))
}

/// The length of the APE tag with `footer`, which ends `available` bytes into the file. A tag whose
/// size can't be right is taken to be its footer alone.
fn ape_length(footer: &[u8; APE_FOOTER_BYTES], available: u64) -> u64 {
    let field = |at: usize| {
        u32::from_le_bytes([footer[at], footer[at + 1], footer[at + 2], footer[at + 3]])
    };
    // The size counts the items and the footer, and not the header, which a flag announces.
    let (size, flags) = (field(12), field(20));
    let footer_length = APE_FOOTER_BYTES as u64;
    let header_length = if flags & (1 << 31) != 0 {
        footer_length
    } else {
        0
    };
    let length = u64::from(size) + header_length;
    if (footer_length..=available).contains(&length) {
        length
    } else {
        footer_length
    }
}

/// The first `end` bytes of a file, as a file of their own.
struct EndingAt {
    media: Box<dyn MediaSource>,
    end: u64,
    position: u64,
}

impl Read for EndingAt {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let left = self.end.saturating_sub(self.position);
        let length = buffer
            .len()
            .min(usize::try_from(left).unwrap_or(usize::MAX));
        let read = self.media.read(&mut buffer[..length])?;
        self.position += read as u64;
        Ok(read)
    }
}

impl Seek for EndingAt {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let to = match to {
            SeekFrom::End(offset) => SeekFrom::Start(self.end.saturating_add_signed(offset)),
            to => to,
        };
        self.position = self.media.seek(to)?;
        Ok(self.position)
    }
}

impl MediaSource for EndingAt {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.end)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Cursor;
    use std::ops::Range;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::thread;
    use std::time::{Duration, Instant};

    use symphonia::core::checksum::{Crc8Ccitt, Crc16Ansi};
    use symphonia::core::io::Monitor;

    use super::*;
    use crate::analysis::analyze_media;
    use crate::broken_file::BadSpot;
    use crate::source::Source;
    use crate::{
        AnalysisError, Deck, DeckEvent, DeckOutput, LoadError, ReadGate, SeekMode, analyze,
        read_metadata,
    };

    fn fixture() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/audio/flac.flac")
    }

    fn flac() -> Vec<u8> {
        fs::read(fixture()).unwrap()
    }

    fn id3v1() -> Vec<u8> {
        let mut tag = b"TAGA title".to_vec();
        tag.resize(128, 0);
        tag
    }

    /// An APEv2 tag with one item, whose value is `value`.
    fn ape(value: &[u8], with_header: bool) -> Vec<u8> {
        let mut item = Vec::new();
        item.extend(u32::to_le_bytes(value.len() as u32));
        item.extend([0; 4]);
        item.extend(b"Title\0");
        item.extend(value);
        // The items and the footer.
        let size = item.len() as u32 + 32;
        let header_or_footer = |flags: u32| {
            let mut bytes = b"APETAGEX".to_vec();
            for field in [2_000, size, 1, flags, 0, 0] {
                bytes.extend(u32::to_le_bytes(field));
            }
            bytes
        };
        let has_header = if with_header { 1 << 31 } else { 0 };
        let mut tag = Vec::new();
        if with_header {
            tag.extend(header_or_footer(has_header | 1 << 29));
        }
        tag.extend(item);
        tag.extend(header_or_footer(has_header));
        tag
    }

    /// An ID3v2.4 tag with one frame, whose content is `content`, and with a footer.
    fn id3v2(content: &[u8]) -> Vec<u8> {
        let synchsafe = |size: usize| [21, 14, 7, 0].map(|shift| (size >> shift & 0x7F) as u8);
        let header_or_footer = |start: &[u8]| {
            let size = synchsafe(HEADER_BYTES as usize + content.len());
            [start, &[4, 0, 0x10], &size].concat()
        };
        let frame = [b"TIT2", &synchsafe(content.len())[..], &[0; 2], content].concat();
        [
            header_or_footer(b"ID3"),
            frame,
            header_or_footer(&FOOTER_START),
        ]
        .concat()
    }

    fn tagged_endings() -> [(&'static str, Vec<u8>); 12] {
        // The bytes of an ID3v1 tag, 128 bytes before the end of an APE tag.
        let mut looks_like_id3v1 = [b'a'; 200];
        looks_like_id3v1[200 - 96..][..3].copy_from_slice(b"TAG");
        [
            ("ID3v1", id3v1()),
            ("APEv2", ape(b"A title", false)),
            ("APEv2 with a header", ape(b"A title", true)),
            (
                "APEv2 and ID3v1",
                [ape(b"A title", false), id3v1()].concat(),
            ),
            (
                "APEv2 with a header and ID3v1",
                [ape(b"A title", true), id3v1()].concat(),
            ),
            (
                "APEv2 that holds TAG where an ID3v1 tag starts",
                ape(&looks_like_id3v1, false),
            ),
            ("ID3v1 twice", id3v1().repeat(2)),
            ("ID3v1 and APEv2", [id3v1(), ape(b"A", false)].concat()),
            ("APEv2 three times", ape(b"A title", true).repeat(3)),
            ("ID3v2", id3v2(b"A title")),
            ("ID3v2 and ID3v1", [id3v2(b"A title"), id3v1()].concat()),
            (
                "APEv2, ID3v1 and ID3v2",
                [ape(b"A title", false), id3v1(), id3v2(b"A title")].concat(),
            ),
        ]
    }

    /// A 44.1 kHz mono 16-bit FLAC file of `samples`, in one frame that stores them as they are.
    fn flac_of(samples: &[i16]) -> Vec<u8> {
        let count = u16::try_from(samples.len()).unwrap();
        let mut file = b"fLaC".to_vec();
        // The only metadata block, a STREAMINFO of 34 bytes.
        file.extend([0x80, 0, 0, 34]);
        file.extend(count.to_be_bytes());
        file.extend(count.to_be_bytes());
        // The frame sizes, unknown.
        file.extend([0; 6]);
        // The sample rate, the channels less 1, the bits per sample less 1 and the sample count.
        let format: u64 = 44_100 << 44 | 15 << 36 | u64::from(count);
        file.extend(format.to_be_bytes());
        // The MD5 of the audio, unknown.
        file.extend([0; 16]);
        let frame = file.len();
        // The sync code, a block size in 16 bits at the end, 44.1 kHz, mono, 16 bits, frame 0.
        file.extend([0xFF, 0xF8, 0x79, 0x08, 0x00]);
        file.extend((count - 1).to_be_bytes());
        let mut header_checksum = Crc8Ccitt::new(0);
        header_checksum.process_buf_bytes(&file[frame..]);
        file.push(header_checksum.crc());
        // A verbatim subframe.
        file.push(0x02);
        for sample in samples {
            file.extend(sample.to_be_bytes());
        }
        let mut checksum = Crc16Ansi::new(0);
        checksum.process_buf_bytes(&file[frame..]);
        file.extend(checksum.crc().to_be_bytes());
        file
    }

    fn ramp(length: usize) -> Vec<i16> {
        (0..length).map(|sample| (sample % 1_000) as i16).collect()
    }

    /// Every sample of a FLAC file.
    fn decode(bytes: Vec<u8>) -> Result<Vec<f32>, LoadError> {
        let mut source = Source::open(Box::new(Cursor::new(bytes)), Some("flac"))?;
        let mut samples = Vec::new();
        while let Some(packet) = source.next_packet().map_err(crate::source::packet_error)? {
            samples.extend_from_slice(packet.samples);
        }
        Ok(samples)
    }

    /// Asserts that the two decodes gave the same audio, without printing all of it.
    fn assert_same_audio(decoded: Result<Vec<f32>, LoadError>, expected: &[f32], what: &str) {
        let decoded = decoded.unwrap_or_else(|err| panic!("{what}: {err:?}"));
        assert_eq!(decoded.len(), expected.len(), "{what}");
        assert!(decoded == expected, "{what}: other samples");
    }

    #[test]
    fn a_flac_with_a_tag_at_its_end_decodes_to_its_last_sample() {
        let whole = decode(flac()).unwrap();

        for (name, tag) in tagged_endings() {
            assert_same_audio(decode([flac(), tag].concat()), &whole, name);
        }
    }

    #[test]
    fn a_flac_with_a_tag_at_its_end_is_analysed_like_one_without() {
        let directory = tempfile::tempdir().unwrap();
        let read_gate = Arc::new(ReadGate::new());
        let whole = analyze(&fixture(), &read_gate, || false);

        for (name, tag) in tagged_endings() {
            let path = directory.path().join("tagged.FLAC");
            fs::write(&path, [flac(), tag].concat()).unwrap();

            let analysis = analyze(&path, &read_gate, || false);

            assert!(analysis == whole, "{name}: {:?}", analysis.err());
        }
    }

    #[test]
    fn a_flac_that_is_cut_short_stops_early_also_with_a_tag_after_the_cut() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("cut.flac");
        let cut = &flac()[..flac().len() / 2];

        for (name, tag) in tagged_endings() {
            fs::write(&path, [cut, &tag].concat()).unwrap();

            let analysis = analyze(&path, &Arc::new(ReadGate::new()), || false);

            assert!(analysis.unwrap().stops_early, "{name}");
        }
    }

    #[test]
    fn audio_that_holds_the_bytes_a_tag_starts_with_is_all_decoded() {
        let mut samples = ramp(4_096);
        // 128 bytes before the end of the file: 63 samples and the checksum of the frame.
        samples[4_096 - 63] = i16::from_be_bytes(*b"TA");
        samples[4_096 - 62] = i16::from_be_bytes(*b"G ");
        let file = flac_of(&samples);
        assert_eq!(&file[file.len() - 128..][..3], b"TAG");

        let decoded = decode(file).unwrap();

        assert_eq!(decoded.len(), 4_096);
        assert_eq!(
            decoded[4_096 - 63],
            f32::from(samples[4_096 - 63]) / 32_768.0
        );
    }

    #[test]
    fn a_tag_after_a_frame_that_holds_its_sync_code_by_chance_is_left_out() {
        let mut samples = ramp(4_096);
        for at in [500, 3_000, 4_000] {
            samples[at] = i16::from_be_bytes([0xFF, 0xF8]);
        }
        let whole = decode(flac_of(&samples)).unwrap();
        assert_eq!(whole.len(), 4_096);

        let decoded = decode([flac_of(&samples), id3v1()].concat());

        assert_same_audio(decoded, &whole, "sync codes in the audio");
    }

    #[test]
    fn a_tag_after_a_long_frame_is_left_out() {
        // A frame of 80,000 bytes.
        let file = flac_of(&ramp(40_000));
        let whole = decode(file.clone()).unwrap();
        assert_eq!(whole.len(), 40_000);

        let decoded = decode([file, id3v1()].concat());

        assert_same_audio(decoded, &whole, "a long frame");
    }

    /// Lyrics as they are before an ID3v1 tag.
    fn lyrics3() -> Vec<u8> {
        let lyrics = b"LYRICSBEGININD0000200LYR00012la la la la ".to_vec();
        let size = format!("{:06}", lyrics.len());
        [&lyrics, size.as_bytes(), b"LYRICS200"].concat()
    }

    /// The songs that don't say how long they are, with every kind of tag at their end. The cover in
    /// it looks like more of the song.
    #[test]
    fn a_tag_at_the_end_of_an_mp3_or_aac_file_is_no_part_of_the_song() {
        let directory = tempfile::tempdir().unwrap();
        let read_gate = Arc::new(ReadGate::new());
        let fixtures = fixture().parent().unwrap().to_owned();
        for (name, extension) in [("mp3-vbr-notoc.mp3", "mp3"), ("silence/gap.aac", "AAC")] {
            let song = fs::read(fixtures.join(name)).unwrap();
            let cover = song[20..].repeat(3);
            let length = read_metadata(&fixtures.join(name), &read_gate, || false).duration_sec;
            assert!(length.is_some());
            let whole = analyze(&fixtures.join(name), &read_gate, || false);
            assert!(whole.is_ok(), "{name}: {whole:?}");
            for (kind, tags) in [
                ("ID3v1", id3v1()),
                ("APEv2", ape(&cover, false)),
                ("APEv2 with a header", ape(&cover, true)),
                ("APEv2 and ID3v1", [ape(&cover, true), id3v1()].concat()),
                (
                    "three APEv2 in a row and ID3v1",
                    [
                        ape(&cover, true),
                        ape(&cover, false),
                        ape(&cover, true),
                        id3v1(),
                    ]
                    .concat(),
                ),
                (
                    "APEv2, ID3v1, APEv2 and ID3v1",
                    [ape(&cover, true), id3v1(), ape(&cover, true), id3v1()].concat(),
                ),
                (
                    "APEv2, lyrics and ID3v1",
                    [ape(&cover, true), lyrics3(), id3v1()].concat(),
                ),
                ("ID3v2", id3v2(&cover)),
                ("ID3v2 and ID3v1", [id3v2(&cover), id3v1()].concat()),
                (
                    "ID3v2, APEv2 and ID3v2",
                    [id3v2(&cover), ape(&cover, false), id3v2(&cover)].concat(),
                ),
            ] {
                let path = directory.path().join("tagged").with_extension(extension);
                fs::write(&path, [song.as_slice(), &tags].concat()).unwrap();

                let found = read_metadata(&path, &read_gate, || false).duration_sec;
                let analysis = analyze(&path, &read_gate, || false);

                assert_eq!(found, length, "{name}, {kind}");
                assert!(analysis == whole, "{name}, {kind}: {:?}", analysis.err());
            }
        }
    }

    #[test]
    fn a_tag_with_a_wrong_size_takes_nothing_off_an_mp3_or_aac_file() {
        let directory = tempfile::tempdir().unwrap();
        let read_gate = Arc::new(ReadGate::new());
        let fixtures = fixture().parent().unwrap().to_owned();
        let too_large = |mut ape: Vec<u8>| {
            let size_at = ape.len() - APE_FOOTER_BYTES + 12;
            ape[size_at..][..4].copy_from_slice(&5_000_u32.to_le_bytes());
            ape
        };
        let mut lyrics = lyrics3();
        let digits_at = lyrics.len() - LYRICS3_END.len() - LYRICS3_SIZE_DIGITS;
        lyrics[digits_at..][..LYRICS3_SIZE_DIGITS].copy_from_slice(b"005000");
        let id3v2_of = |size: [u8; 4]| {
            let mut tag = id3v2(b"A song");
            let size_at = tag.len() - size.len();
            tag[size_at..].copy_from_slice(&size);
            tag
        };
        for name in ["mp3-vbr-notoc.mp3", "silence/gap.aac"] {
            let whole = read_metadata(&fixtures.join(name), &read_gate, || false).duration_sec;
            for (kind, tags) in [
                ("APEv2", too_large(ape(b"A song", false))),
                ("APEv2 with a header", too_large(ape(b"A song", true))),
                ("lyrics", [lyrics.clone(), id3v1()].concat()),
                ("ID3v2 that is too large", id3v2_of([0, 0, 39, 8])),
                ("ID3v2 larger than the file", id3v2_of([127; 4])),
            ] {
                let song = fs::read(fixtures.join(name)).unwrap();
                let path = directory.path().join(name.rsplit('/').next().unwrap());
                fs::write(&path, [song.as_slice(), &tags].concat()).unwrap();

                let found = read_metadata(&path, &read_gate, || false).duration_sec;

                assert_eq!(found, whole, "{name}, {kind}");
            }
        }
    }

    #[test]
    fn an_mp3_plays_up_to_its_tag_after_a_seek_from_a_seek_point() {
        let path = fixture().with_file_name("mp3-vbr-notoc.mp3");
        let song = fs::read(&path).unwrap();
        let analysis = analyze(&path, &Arc::new(ReadGate::new()), || false).unwrap();
        let position = Duration::from_millis(2_500);
        let samples_after_the_seek = |file: Vec<u8>| {
            let media = Box::new(Cursor::new(file));
            let mut source = Source::open(media, Some("mp3")).unwrap();
            source
                .seek(position, SeekMode::Exact, Some(&analysis.seek_points))
                .unwrap();
            let mut samples = 0;
            while let Some(packet) = source.next_packet().unwrap() {
                samples += packet.samples.len();
            }
            samples
        };
        let tagged = [song.as_slice(), &ape(&song[20..], true)].concat();

        assert_eq!(samples_after_the_seek(tagged), samples_after_the_seek(song));
    }

    fn next_event(deck: &Deck, output: &mut DeckOutput) -> DeckEvent {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            output.sync();
            if let Ok(event) = deck.events().recv_timeout(Duration::from_millis(1)) {
                return event;
            }
            assert!(Instant::now() < deadline, "no deck event within 10 s");
        }
    }

    fn play_to_the_end(output: &mut DeckOutput) -> Vec<f32> {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut played = Vec::new();
        let mut block = [0.0; 2 * 4_096];
        while !output.is_finished() {
            let frames = output.read(&mut block);
            played.extend_from_slice(&block[..2 * frames]);
            if frames == 0 {
                thread::sleep(Duration::from_millis(1));
            }
            assert!(Instant::now() < deadline, "the song did not end");
        }
        played
    }

    /// What a deck plays of the file, and what it plays after a seek into its last frame, which
    /// starts at 2.93 s.
    fn played_by_a_deck(path: &Path) -> (Vec<f32>, Vec<f32>) {
        let (deck, mut output) = Deck::new(Arc::new(ReadGate::new())).unwrap();
        deck.load(path);
        let loaded = next_event(&deck, &mut output);
        assert!(matches!(loaded, DeckEvent::Loaded { .. }), "{loaded:?}");
        let whole = play_to_the_end(&mut output);

        deck.seek(Duration::from_millis(2_950), SeekMode::Exact);
        let seeked = next_event(&deck, &mut output);
        assert!(matches!(seeked, DeckEvent::Seeked { .. }), "{seeked:?}");
        (whole, play_to_the_end(&mut output))
    }

    #[test]
    fn a_deck_plays_a_flac_with_a_tag_to_its_end_and_seeks_into_its_last_frame() {
        let directory = tempfile::tempdir().unwrap();
        let (whole, after_the_seek) = played_by_a_deck(&fixture());
        // 50 ms of stereo at 48 kHz.
        assert_eq!(after_the_seek.len(), 2 * 2_400);

        for (name, tag) in tagged_endings() {
            // A file of its own: the deck before this one may still hold its file open.
            let path = directory.path().join(format!("{name}.flac"));
            fs::write(&path, [flac(), tag].concat()).unwrap();

            let (tagged_whole, tagged_after_the_seek) = played_by_a_deck(&path);

            assert_eq!(tagged_whole.len(), whole.len(), "{name}");
            assert!(tagged_whole == whole, "{name}: other samples");
            assert!(
                tagged_after_the_seek == after_the_seek,
                "{name}: {} samples after the seek",
                tagged_after_the_seek.len()
            );
        }
    }

    /// A file that counts the calls that read it and move in it.
    struct CountingCalls {
        file: Cursor<Vec<u8>>,
        reads: Arc<AtomicUsize>,
        seeks: Arc<AtomicUsize>,
    }

    impl Read for CountingCalls {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            self.file.read(buffer)
        }
    }

    impl Seek for CountingCalls {
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            self.seeks.fetch_add(1, Ordering::SeqCst);
            self.file.seek(to)
        }
    }

    impl MediaSource for CountingCalls {
        fn is_seekable(&self) -> bool {
            true
        }

        fn byte_len(&self) -> Option<u64> {
            Some(self.file.get_ref().len() as u64)
        }
    }

    /// The reads and seeks that opening the file and decoding its first packet take. Only a file
    /// whose extension says it is a FLAC is checked for a tag.
    fn calls_until_the_first_audio(bytes: Vec<u8>, extension: Option<&str>) -> (usize, usize) {
        let reads = Arc::new(AtomicUsize::new(0));
        let seeks = Arc::new(AtomicUsize::new(0));
        let file = CountingCalls {
            file: Cursor::new(bytes),
            reads: Arc::clone(&reads),
            seeks: Arc::clone(&seeks),
        };
        let mut source = Source::open(Box::new(file), extension).unwrap();
        assert!(source.next_packet().unwrap().is_some());
        (reads.load(Ordering::SeqCst), seeks.load(Ordering::SeqCst))
    }

    #[test]
    fn the_check_for_a_tag_takes_one_read() {
        let (reads, seeks) = calls_until_the_first_audio(flac(), None);

        let untagged = calls_until_the_first_audio(flac(), Some("flac"));
        let tagged = calls_until_the_first_audio([flac(), id3v1()].concat(), Some("flac"));

        // There and back. The frames before the tag come with it.
        assert_eq!(untagged, (reads + 1, seeks + 2));
        assert_eq!(tagged, (reads + 1, seeks + 2));
    }

    /// The fixture with a tag, on a drive that can't read 1,000 bytes starting `before_the_tag`
    /// bytes before it.
    fn with_a_bad_spot(before_the_tag: usize) -> BadSpot<Cursor<Vec<u8>>> {
        let start = (flac().len() - before_the_tag) as u64;
        let file = Cursor::new([flac(), id3v1()].concat());
        BadSpot::new(file, start..start + 1_000, usize::MAX)
    }

    /// The samples that the file gives until it ends or can't be read on.
    fn samples_until_it_stops(media: impl MediaSource + 'static, extension: Option<&str>) -> usize {
        let mut source = Source::open(Box::new(media), extension).unwrap();
        let mut samples = 0;
        while let Ok(Some(packet)) = source.next_packet() {
            samples += packet.samples.len();
        }
        samples
    }

    #[test]
    fn a_bad_spot_before_a_tag_does_not_fail_a_load() {
        for before_the_tag in [4_000, 30_000] {
            // Only a file that says it is a FLAC is checked for a tag.
            let unchecked = samples_until_it_stops(with_a_bad_spot(before_the_tag), None);

            let checked = samples_until_it_stops(with_a_bad_spot(before_the_tag), Some("flac"));

            assert!(checked > 0, "{before_the_tag}");
            assert_eq!(checked, unchecked, "{before_the_tag}");
        }
    }

    #[test]
    fn a_bad_spot_before_a_tag_fails_the_analysis_with_the_read_error() {
        let media = with_a_bad_spot(10_000);

        let analysis = analyze_media(Box::new(media), Some("flac"), || false);

        assert_eq!(
            analysis,
            Err(AnalysisError::Failed(LoadError::Io(io::ErrorKind::Other)))
        );
    }

    /// A drive that fails to go back to the start of the file.
    struct NoWayBack(Cursor<Vec<u8>>);

    impl Read for NoWayBack {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            self.0.read(buffer)
        }
    }

    impl Seek for NoWayBack {
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            if to == SeekFrom::Start(0) {
                return Err(io::ErrorKind::ConnectionReset.into());
            }
            self.0.seek(to)
        }
    }

    impl MediaSource for NoWayBack {
        fn is_seekable(&self) -> bool {
            true
        }

        fn byte_len(&self) -> Option<u64> {
            Some(self.0.get_ref().len() as u64)
        }
    }

    #[test]
    fn a_drive_that_fails_to_go_back_after_the_check_fails_the_load() {
        let file = NoWayBack(Cursor::new([flac(), id3v1()].concat()));

        let load = Source::open(Box::new(file), Some("flac"));

        assert_eq!(
            load.err(),
            Some(LoadError::Io(io::ErrorKind::ConnectionReset))
        );
    }

    /// Where each read of the check looks: a tagged file, and bytes of it that only that read is
    /// the first to reach.
    fn reads_of_the_check() -> [(&'static str, Vec<u8>, Range<u64>); 3] {
        let tagged = [flac(), id3v1()].concat();
        let (length, tag_start) = (tagged.len() as u64, flac().len() as u64);
        // A frame of 80,000 bytes, so the first window doesn't hold its start.
        let long_frame = [flac_of(&ramp(40_000)), id3v1()].concat();
        [
            ("the end of the file", tagged.clone(), length - 160..length),
            (
                "the first window",
                tagged,
                tag_start - 10_000..tag_start - 9_000,
            ),
            ("the second window", long_frame, 1_000..2_000),
        ]
    }

    #[test]
    fn a_passing_read_error_in_the_check_fails_the_analysis_with_it() {
        for (read, file, bad) in reads_of_the_check() {
            let media = BadSpot::new(Cursor::new(file), bad, 1);

            let analysis = analyze_media(Box::new(media), Some("flac"), || false);

            assert_eq!(
                analysis.err(),
                Some(AnalysisError::Failed(LoadError::Io(io::ErrorKind::Other))),
                "{read}"
            );
        }
    }

    #[test]
    fn a_load_gets_over_a_passing_read_error_in_the_check() {
        for (read, file, bad) in reads_of_the_check() {
            // The file as it is, with its tag.
            let unchecked = samples_until_it_stops(Cursor::new(file.clone()), None);
            let media = BadSpot::new(Cursor::new(file), bad, 1);

            let loaded = samples_until_it_stops(media, Some("flac"));

            // The check got the error: no later read stops at the spot, and the tag is still there.
            assert_eq!(loaded, unchecked, "{read}");
        }
    }

    #[test]
    fn a_read_error_that_the_check_gets_over_is_not_the_reason_of_another_failure() {
        let mut not_audio = vec![b'a'; 4_000];
        not_audio.extend(id3v1());
        let length = not_audio.len() as u64;
        let media = BadSpot::new(Cursor::new(not_audio), length - 160..length, 1);

        let load = Source::open(Box::new(media), Some("flac"));

        assert_eq!(load.err(), Some(LoadError::Unsupported));
    }
}
