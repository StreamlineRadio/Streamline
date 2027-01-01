//! How long a song is, also when its file doesn't say it, such as a raw AAC file or an MP3 without a
//! LAME tag. Its packets are counted then, which takes no decoding, but it does take a read of the
//! whole file, so it never keeps a deck waiting.

use std::panic::{self, AssertUnwindSafe};
use std::time::Duration;

use symphonia::core::io::MediaSource;

use crate::source::{ReadError, Source};

pub(crate) struct SongLength {
    pub duration: Duration,
    pub sample_rate: u32,
    pub channels: Option<usize>,
    /// The average over the song, when its packets had to be counted.
    pub bitrate_kbps: Option<u32>,
}

/// `extension` is a hint for the format. `None` when the file has no audio or can't be read to its
/// end, and once `cancelled`, which is asked between the packets. A panic over a damaged file gives
/// `None` too.
pub(crate) fn find_length(
    media: Box<dyn MediaSource>,
    extension: Option<&str>,
    cancelled: impl Fn() -> bool,
) -> Option<SongLength> {
    let read_error = ReadError::default();
    let media = read_error.watch(media);
    let find = || {
        let source = Source::open(media, extension).ok()?;
        let (sample_rate, channels) = (source.sample_rate, source.channels);
        let (duration, bitrate_kbps) = match source.duration {
            Some(duration) => (duration, None),
            None => {
                let (duration, bytes) = source.count_packets(cancelled)?;
                let kilobits = bytes as f64 * 8.0 / 1_000.0;
                let bitrate = (kilobits / duration.as_secs_f64()).round() as u32;
                (duration, Some(bitrate).filter(|bitrate| *bitrate > 0))
            }
        };
        Some(SongLength {
            duration,
            sample_rate,
            channels,
            bitrate_kbps,
        })
    };
    let length = panic::catch_unwind(AssertUnwindSafe(find)).ok().flatten();
    // A reader can take a read that fails for the end of the file.
    length.filter(|_| read_error.first().is_none())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Cursor;
    use std::path::Path;

    use super::*;

    fn fixture(name: &str) -> Vec<u8> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/audio")
            .join(name);
        fs::read(path).unwrap()
    }

    /// The fixture with a changing bitrate and no length, from its first frame on: 3 s of stereo at
    /// 44.1 kHz.
    fn mp3() -> Vec<u8> {
        fixture("mp3-vbr-notoc.mp3")[20..].to_vec()
    }

    /// `count` MP3 frames with this header and this byte in all the rest. With zeros it is silence,
    /// and with ones the decoder refuses it.
    fn mp3_frames(header: [u8; 4], frame_bytes: usize, content: u8, count: usize) -> Vec<u8> {
        let content = vec![content; frame_bytes - header.len()];
        [header.as_slice(), &content].concat().repeat(count)
    }

    /// Silence in stereo at 44.1 kHz, in a raw AAC file.
    fn stereo_aac(count: usize) -> Vec<u8> {
        let header = [0xFF, 0xF1, 0x50, 0x80, 0x01, 0xBF, 0xFC];
        let silence = [0x21, 0x10, 0x04, 0x60, 0x8C, 0x1C];
        [header.as_slice(), &silence].concat().repeat(count)
    }

    /// `count` packets in mono with the header of a raw AAC file at 22.05 kHz. The decoder refuses
    /// what is in them.
    fn refused_aac(count: usize) -> Vec<u8> {
        let header = [0xFF, 0xF1, 0x5C, 0x40, 0x02, 0x1F, 0xFC];
        [
            header.as_slice(),
            &[0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF],
        ]
        .concat()
        .repeat(count)
    }

    /// `aac`, a raw AAC file at 44.1 kHz, whose headers say 48 kHz.
    fn at_48_khz(mut aac: Vec<u8>) -> Vec<u8> {
        let mut at = 0;
        while at < aac.len() {
            assert_eq!(aac[at..][..2], [0xFF, 0xF1]);
            aac[at + 2] = aac[at + 2] & !0x3C | 3 << 2;
            at += usize::from(aac[at + 3] & 3) << 11
                | usize::from(aac[at + 4]) << 3
                | usize::from(aac[at + 5] >> 5);
        }
        aac
    }

    /// How many seconds of the file a deck plays.
    fn played(file: &[u8], extension: &str) -> f64 {
        let media = Box::new(Cursor::new(file.to_vec()));
        let mut source = Source::open(media, Some(extension)).unwrap();
        let mut seconds = 0.0;
        while let Ok(Some(packet)) = source.next_packet() {
            let frames = packet.samples.len() / packet.channels;
            seconds += frames as f64 / f64::from(packet.sample_rate);
        }
        seconds
    }

    fn counted(file: &[u8], extension: &str) -> f64 {
        let media = Box::new(Cursor::new(file.to_vec()));
        let length = find_length(media, Some(extension), || false).unwrap();
        length.duration.as_secs_f64()
    }

    /// The decoder refuses what is in some of the packets. The song ends after too many of those.
    #[test]
    fn a_joined_file_is_as_long_as_what_is_played() {
        const OTHER_RATE: [u8; 4] = [0xFF, 0xFB, 0x94, 0];
        let song = mp3();
        let other_rate = |count| mp3_frames(OTHER_RATE, 384, 0, count);
        let aac = fixture("silence/gap.aac");
        let one = played(&song, "mp3");
        let aac_seconds = played(&aac, "aac");
        let seconds =
            |packets: u32, samples: u32, rate: u32| f64::from(packets * samples) / f64::from(rate);
        for (what, extension, file, expected) in [
            (
                "the same twice",
                "mp3",
                [song.clone(), song.clone()].concat(),
                2.0 * one,
            ),
            (
                "48 kHz",
                "mp3",
                [song.clone(), other_rate(500)].concat(),
                one + seconds(500, 1_152, 48_000),
            ),
            (
                "22 kHz",
                "mp3",
                [song.clone(), mp3_frames([0xFF, 0xF3, 0x80, 0], 208, 0, 500)].concat(),
                one + seconds(500, 576, 22_050),
            ),
            (
                "mono",
                "mp3",
                [
                    song.clone(),
                    mp3_frames([0xFF, 0xFB, 0x90, 0xC0], 417, 0, 500),
                ]
                .concat(),
                one + seconds(500, 1_152, 44_100),
            ),
            (
                "a little of 48 kHz in between",
                "mp3",
                [song.clone(), other_rate(50), song.clone()].concat(),
                2.0 * one + seconds(50, 1_152, 48_000),
            ),
            (
                "mono and stereo",
                "aac",
                [aac.clone(), stereo_aac(500)].concat(),
                aac_seconds + seconds(500, 1_024, 44_100),
            ),
            (
                "22 kHz that is refused",
                "aac",
                [aac.clone(), refused_aac(500)].concat(),
                aac_seconds,
            ),
            (
                "a little that is refused in between",
                "aac",
                [aac.clone(), refused_aac(50), aac.clone()].concat(),
                2.0 * aac_seconds,
            ),
            (
                "48 kHz",
                "aac",
                [aac.clone(), at_48_khz(aac)].concat(),
                aac_seconds * (1.0 + 44.1 / 48.0),
            ),
        ] {
            let played = played(&file, extension);
            assert!(
                (played - expected).abs() < 0.05,
                "{what}: {played} s played"
            );

            let counted = counted(&file, extension);

            assert!(
                (counted - played).abs() < 0.05,
                "{what}: {counted} s counted"
            );
        }
    }

    /// A picture between two songs looks like frames now and then, and like one of the song itself
    /// once in a while.
    #[test]
    fn bytes_that_look_like_the_song_do_not_count() {
        const LIKE_THE_SONG: [u8; 4] = [0xFF, 0xFB, 0x90, 0];
        let picture = [
            mp3_frames([0xFF, 0xFB, 0x94, 0], 384, 0xFF, 20),
            mp3_frames(LIKE_THE_SONG, 417, 0xFF, 1),
        ]
        .concat();
        for (pictures, songs) in [(3, 2.0), (10, 1.0)] {
            let file = [mp3(), picture.repeat(pictures), mp3()].concat();
            let expected = songs * played(&mp3(), "mp3");
            let played = played(&file, "mp3");
            assert!(
                (played - expected).abs() < 0.05,
                "{pictures}: {played} s played"
            );

            let counted = counted(&file, "mp3");

            assert!(
                (counted - played).abs() < 0.05,
                "{pictures}: {counted} s counted"
            );
        }
    }
}
