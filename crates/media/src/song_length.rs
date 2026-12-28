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
