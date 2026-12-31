//! Media that breaks partway through, for the tests of what a deck and the analysis pass make
//! of it.

use std::io::{self, Read, Seek, SeekFrom};
#[cfg(test)]
use std::ops::Range;

use symphonia::core::io::MediaSource;

/// Media that breaks once `broken_after` bytes are read: its reads panic, like a decoder bug
/// would, or fail like a share that drops.
pub(crate) struct BrokenFile<Media> {
    media: Media,
    broken_after: u64,
    panics: bool,
    read: u64,
}

impl<Media: MediaSource> BrokenFile<Media> {
    pub(crate) fn new(media: Media, broken_after: u64, panics: bool) -> Self {
        Self {
            media,
            broken_after,
            panics,
            read: 0,
        }
    }
}

impl<Media: MediaSource> Read for BrokenFile<Media> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.read >= self.broken_after {
            assert!(!self.panics, "a bug in the decoder");
            return Err(io::ErrorKind::ConnectionReset.into());
        }
        let length = buffer
            .len()
            .min(4_096)
            .min((self.broken_after - self.read) as usize);
        let read = self.media.read(&mut buffer[..length])?;
        self.read += read as u64;
        Ok(read)
    }
}

impl<Media: MediaSource> Seek for BrokenFile<Media> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.media.seek(to)
    }
}

impl<Media: MediaSource> MediaSource for BrokenFile<Media> {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        self.media.byte_len()
    }
}

/// Media on a drive that can't read the bytes of `bad`, the first `failures` times it is asked.
#[cfg(test)]
pub(crate) struct BadSpot<Media> {
    media: Media,
    bad: Range<u64>,
    failures: usize,
    position: u64,
}

#[cfg(test)]
impl<Media: MediaSource> BadSpot<Media> {
    pub(crate) fn new(media: Media, bad: Range<u64>, failures: usize) -> Self {
        Self {
            media,
            bad,
            failures,
            position: 0,
        }
    }
}

#[cfg(test)]
impl<Media: MediaSource> Read for BadSpot<Media> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let mut length = buffer.len();
        if self.failures > 0 && self.position < self.bad.end {
            // A read gets what comes before the spot, and fails once it starts in it.
            if self.position >= self.bad.start {
                self.failures -= 1;
                return Err(io::Error::other("a bad spot"));
            }
            length = length.min((self.bad.start - self.position) as usize);
        }
        let read = self.media.read(&mut buffer[..length])?;
        self.position += read as u64;
        Ok(read)
    }
}

#[cfg(test)]
impl<Media: MediaSource> Seek for BadSpot<Media> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.position = self.media.seek(to)?;
        Ok(self.position)
    }
}

#[cfg(test)]
impl<Media: MediaSource> MediaSource for BadSpot<Media> {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        self.media.byte_len()
    }
}
