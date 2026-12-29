//! The bounded ring of encoded bytes between an encoder thread and its sink.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// The output of one call to a codec.
#[derive(Default)]
pub(crate) struct Chunk {
    pub(crate) bytes: Vec<u8>,
    /// The headers of the logical stream that the chunk starts in the middle of, see
    /// [`Codec::stream_headers`](crate::Codec::stream_headers).
    pub(crate) starts_in: Option<Arc<[u8]>>,
    /// The headers of the logical stream that goes on after the chunk.
    pub(crate) ends_in: Option<Arc<[u8]>>,
    /// Which file of the encoder the chunk is in, counted from 0. A stream only has the first.
    pub(crate) file: u64,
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
    dropped: u64,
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
        chunks.queue.push_back(chunk);
        while chunks.len > self.capacity
            && let Some(oldest) = chunks.queue.pop_front()
        {
            chunks.len -= oldest.bytes.len();
            chunks.dropped += oldest.bytes.len() as u64;
        }
    }

    /// The oldest chunk, unless it is in another file.
    pub(crate) fn pop(&self, file: u64) -> Option<Chunk> {
        let mut chunks = self.lock();
        let chunk = chunks.queue.pop_front_if(|chunk| chunk.file == file)?;
        chunks.len -= chunk.bytes.len();
        Some(chunk)
    }

    /// The file that the oldest chunk is in.
    pub(crate) fn oldest_file(&self) -> Option<u64> {
        self.lock().queue.front().map(|chunk| chunk.file)
    }

    /// Drops the oldest chunks until at most `keep` bytes are left, and returns how many bytes
    /// that was. They don't count as dropped: the caller knows why it let them go.
    pub(crate) fn trim_to(&self, keep: usize) -> usize {
        let mut chunks = self.lock();
        let before = chunks.len;
        while chunks.len > keep
            && let Some(oldest) = chunks.queue.pop_front()
        {
            chunks.len -= oldest.bytes.len();
        }
        before - chunks.len
    }

    pub(crate) fn len(&self) -> usize {
        self.lock().len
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

    fn push(ring: &ByteRing, bytes: Vec<u8>) {
        ring.push(Chunk {
            bytes,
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

        assert_eq!(ring.len(), 5);
        assert_eq!(pop(&ring), Some(vec![1, 2]));
        assert_eq!(pop(&ring), Some(vec![3, 4, 5]));
        assert_eq!(pop(&ring), None);
        assert_eq!(ring.len(), 0);
        assert_eq!(ring.dropped(), 0);
    }

    #[test]
    fn overflow_drops_the_oldest_whole_chunks_and_counts_their_bytes() {
        let ring = ByteRing::new(5);
        push(&ring, vec![1, 2]);
        push(&ring, vec![3, 4]);
        push(&ring, vec![5, 6]);

        assert_eq!(ring.dropped(), 2);
        assert_eq!(ring.len(), 4);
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
        assert_eq!(ring.len(), 1);
        assert_eq!(ring.oldest_file(), Some(1));
        assert_eq!(ring.pop(1).map(|chunk| chunk.bytes), Some(vec![2]));
        assert_eq!(ring.oldest_file(), None);
    }

    #[test]
    fn trimming_drops_the_oldest_whole_chunks_without_counting_them_as_dropped() {
        let ring = ByteRing::new(100);
        push(&ring, vec![1, 2]);
        push(&ring, vec![3, 4]);
        push(&ring, vec![5, 6]);

        assert_eq!(ring.trim_to(5), 2);

        assert_eq!(ring.len(), 4);
        assert_eq!(ring.dropped(), 0);
        assert_eq!(pop(&ring), Some(vec![3, 4]));
        assert_eq!(pop(&ring), Some(vec![5, 6]));
    }

    #[test]
    fn trimming_a_ring_that_fits_drops_nothing() {
        let ring = ByteRing::new(100);
        push(&ring, vec![1, 2, 3]);

        assert_eq!(ring.trim_to(3), 0);
        assert_eq!(ring.trim_to(10), 0);

        assert_eq!(ring.len(), 3);
    }
}
