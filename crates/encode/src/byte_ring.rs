//! The bounded ring of encoded bytes between an encoder thread and its sink.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use jiff::civil::DateTime;

/// The output of one call to a codec.
#[derive(Default)]
pub(crate) struct Chunk {
    pub(crate) bytes: Vec<u8>,
    /// The audio that went into the codec for it. The bytes don't tell: at the same bitrate,
    /// silence takes far fewer of them than music in some formats.
    pub(crate) audio: Duration,
    /// The headers of the logical stream that the chunk starts in the middle of, see
    /// [`Codec::stream_headers`](crate::Codec::stream_headers).
    pub(crate) starts_in: Option<Arc<[u8]>>,
    /// The headers of the logical stream that goes on after the chunk.
    pub(crate) ends_in: Option<Arc<[u8]>>,
    /// Which file of the encoder the chunk is in, counted from 0. A stream only has the first.
    pub(crate) file: u64,
    /// When the audio of that file starts, on the clock of the computer. Not set in a stream.
    pub(crate) file_start: DateTime,
    /// With the last chunk of a file, of a codec that has a final header. That chunk can be empty.
    pub(crate) file_end: Option<FileEnd>,
}

/// What a codec with a final header leaves behind.
pub(crate) struct FileEnd {
    pub(crate) final_header: Vec<u8>,
    /// All of its output.
    pub(crate) bytes: u64,
}

/// Holds whole chunks of codec output. A codec writes chunks that start and end at a frame, so a
/// drop never cuts a frame in half. Both sides are normal threads, so a short lock is fine here.
pub(crate) struct ByteRing {
    capacity: usize,
    chunks: Mutex<Chunks>,
}

#[derive(Default)]
struct Chunks {
    queue: VecDeque<Chunk>,
    len: usize,
    audio: Duration,
    dropped: u64,
}

impl Chunks {
    fn take(&mut self, chunk: Chunk) -> Chunk {
        self.len -= chunk.bytes.len();
        self.audio -= chunk.audio;
        chunk
    }
}

impl ByteRing {
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            capacity,
            chunks: Mutex::default(),
        }
    }

    /// Appends a chunk. While the ring holds more than its capacity, the oldest chunks are dropped
    /// and their bytes counted.
    pub(crate) fn push(&self, chunk: Chunk) {
        let mut chunks = self.lock();
        chunks.len += chunk.bytes.len();
        chunks.audio += chunk.audio;
        chunks.queue.push_back(chunk);
        while chunks.len > self.capacity
            && let Some(oldest) = chunks.queue.pop_front()
        {
            chunks.dropped += chunks.take(oldest).bytes.len() as u64;
        }
    }

    /// The oldest chunk, unless it is in another file.
    pub(crate) fn pop(&self, file: u64) -> Option<Chunk> {
        let mut chunks = self.lock();
        let chunk = chunks.queue.pop_front_if(|chunk| chunk.file == file)?;
        Some(chunks.take(chunk))
    }

    /// The file that the oldest chunk is in.
    pub(crate) fn oldest_file(&self) -> Option<u64> {
        self.lock().queue.front().map(|chunk| chunk.file)
    }

    /// Drops the oldest chunks until at most `keep` of audio is left, and returns how many bytes
    /// that was. They don't count as dropped: the caller knows why it let them go.
    pub(crate) fn trim_to(&self, keep: Duration) -> usize {
        let mut chunks = self.lock();
        let before = chunks.len;
        while chunks.audio > keep
            && let Some(oldest) = chunks.queue.pop_front()
        {
            chunks.take(oldest);
        }
        before - chunks.len
    }

    /// The audio that waits in the ring.
    pub(crate) fn audio(&self) -> Duration {
        self.lock().audio
    }

    /// Bytes dropped because the ring was full.
    pub(crate) fn dropped(&self) -> u64 {
        self.lock().dropped
    }

    fn lock(&self) -> MutexGuard<'_, Chunks> {
        self.chunks.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    /// A chunk with a second of audio.
    fn push(ring: &ByteRing, bytes: Vec<u8>) {
        ring.push(Chunk {
            bytes,
            audio: SECOND,
            ..Chunk::default()
        });
    }

    fn pop(ring: &ByteRing) -> Option<Vec<u8>> {
        ring.pop(0).map(|chunk| chunk.bytes)
    }

    #[test]
    fn pops_chunks_in_push_order() {
        let ring = ByteRing::new(10);
        push(&ring, vec![1, 2]);
        push(&ring, vec![3, 4, 5]);

        assert_eq!(pop(&ring), Some(vec![1, 2]));
        assert_eq!(pop(&ring), Some(vec![3, 4, 5]));
        assert_eq!(pop(&ring), None);
        assert_eq!(ring.audio(), Duration::ZERO);
        assert_eq!(ring.dropped(), 0);
    }

    #[test]
    fn overflow_drops_the_oldest_whole_chunks_and_counts_their_bytes() {
        let ring = ByteRing::new(5);
        push(&ring, vec![1, 2]);
        push(&ring, vec![3, 4]);
        push(&ring, vec![5, 6]);

        assert_eq!(ring.dropped(), 2);
        assert_eq!(ring.audio(), 2 * SECOND);
        assert_eq!(pop(&ring), Some(vec![3, 4]));
        assert_eq!(pop(&ring), Some(vec![5, 6]));
    }

    #[test]
    fn a_chunk_of_another_file_waits() {
        let ring = ByteRing::new(10);
        push(&ring, vec![1]);
        ring.push(Chunk {
            bytes: vec![2],
            file: 1,
            ..Chunk::default()
        });

        assert_eq!(ring.oldest_file(), Some(0));
        assert_eq!(pop(&ring), Some(vec![1]));
        assert_eq!(pop(&ring), None);
        assert_eq!(ring.oldest_file(), Some(1));
        assert_eq!(ring.pop(1).map(|chunk| chunk.bytes), Some(vec![2]));
        assert_eq!(ring.oldest_file(), None);
    }

    /// Silence can take a fraction of the bytes that music takes.
    #[test]
    fn trimming_keeps_the_newest_audio_however_many_bytes_it_takes() {
        let ring = ByteRing::new(100);
        push(&ring, vec![1; 40]);
        push(&ring, vec![2]);
        push(&ring, vec![3]);

        assert_eq!(ring.trim_to(2 * SECOND + SECOND / 2), 40);

        assert_eq!(ring.audio(), 2 * SECOND);
        assert_eq!(ring.dropped(), 0);
        assert_eq!(pop(&ring), Some(vec![2]));
        assert_eq!(pop(&ring), Some(vec![3]));
    }

    #[test]
    fn trimming_a_ring_that_fits_drops_nothing() {
        let ring = ByteRing::new(100);
        push(&ring, vec![1, 2, 3]);

        assert_eq!(ring.trim_to(SECOND), 0);
        assert_eq!(ring.trim_to(10 * SECOND), 0);

        assert_eq!(pop(&ring), Some(vec![1, 2, 3]));
    }
}
