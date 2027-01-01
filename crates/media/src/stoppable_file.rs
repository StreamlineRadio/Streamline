use std::io::{self, Read, Seek, SeekFrom};

use symphonia::core::io::MediaSource;

/// A file that asks before every read whether it is still needed. The next packet can come after a long
/// damaged part, so asking between the packets isn't enough.
pub(crate) struct StoppableFile<Cancelled> {
    media: Box<dyn MediaSource>,
    cancelled: Cancelled,
}

impl<Cancelled: Fn() -> bool> StoppableFile<Cancelled> {
    /// Once `cancelled`, every read of the file fails.
    pub(crate) fn new(media: Box<dyn MediaSource>, cancelled: Cancelled) -> Self {
        Self { media, cancelled }
    }
}

impl<Cancelled: Fn() -> bool> Read for StoppableFile<Cancelled> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if (self.cancelled)() {
            return Err(io::Error::other("the read is cancelled"));
        }
        self.media.read(buffer)
    }
}

impl<Cancelled> Seek for StoppableFile<Cancelled> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.media.seek(to)
    }
}

impl<Cancelled: Fn() -> bool + Send + Sync> MediaSource for StoppableFile<Cancelled> {
    fn is_seekable(&self) -> bool {
        self.media.is_seekable()
    }

    fn byte_len(&self) -> Option<u64> {
        self.media.byte_len()
    }
}
