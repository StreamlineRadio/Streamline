//! Taps: read-only copies of the output of a node, for consumers that read a point in the graph:
//! encoders now, meters, recorders and plugins later. A tap hangs off a node when the graph is
//! built. Every block the node renders is copied into a bounded ring that the consumer reads from
//! the other end. When the consumer falls behind, the ring drops its oldest blocks and counts them.
//! The render thread never waits for a tap, and a tap never changes what the graph renders.
//!
//! A tap outlives the graphs. The ring and the count belong to the `TapHandle`, and every graph
//! built with `GraphBuilder::tap` writes into them, so a consumer keeps reading across a swap.
//! Adding or removing a tap is building the next graph with or without it and sending it
//! (`Engine::send_graph`): the live graph is never changed.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::block_ring::{BlockReader, BlockWriter, block_ring};
use crate::{BLOCK_FRAMES, Block, SAMPLE_RATE};

/// The ring of an encoder tap holds two seconds, the PCM ring of an encoder.
pub const ENCODER_TAP_BLOCKS: usize = 2 * SAMPLE_RATE as usize / BLOCK_FRAMES;

/// Creates a tap whose ring holds `capacity` blocks, and the reader of its ring. Attach the
/// handle to a node of every graph that should feed the reader, with `GraphBuilder::tap`.
pub fn tap_ring(capacity: usize) -> (TapHandle, TapReader) {
    assert!(capacity > 0, "a tap ring holds at least one block");
    let (writer, reader) = block_ring(capacity);
    let dropped = Arc::new(AtomicU64::new(0));
    (
        TapHandle {
            writer,
            dropped: Arc::clone(&dropped),
        },
        TapReader { reader, dropped },
    )
}

/// The control side of a tap. Attach it to one node of a graph: `GraphBuilder::compile` refuses
/// a handle that is attached twice, since the blocks of two nodes would interleave. A graph that is swapped out and the one that replaces it both
/// hold a writer, but only the graph that renders pushes.
pub struct TapHandle {
    writer: BlockWriter,
    dropped: Arc<AtomicU64>,
}

impl TapHandle {
    pub(crate) fn writer(&self) -> TapWriter {
        TapWriter {
            writer: self.writer.share(),
            dropped: Arc::clone(&self.dropped),
        }
    }
}

/// The render thread's end, held by a graph. `push` never locks, allocates or waits.
pub(crate) struct TapWriter {
    writer: BlockWriter,
    dropped: Arc<AtomicU64>,
}

impl TapWriter {
    pub(crate) fn shares_ring(&self, other: &Self) -> bool {
        self.writer.shares_ring(&other.writer)
    }

    /// Appends a copy of a block. When the ring is full, the oldest block is dropped to make
    /// room and counted.
    pub(crate) fn push(&mut self, block: &Block) {
        if self.writer.push(block) {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// The consumer's end.
pub struct TapReader {
    reader: BlockReader,
    dropped: Arc<AtomicU64>,
}

impl TapReader {
    /// Takes the oldest block, if there is one.
    pub fn pop(&mut self) -> Option<Block> {
        self.reader.pop()
    }

    /// Blocks the ring dropped because the consumer fell behind, since the tap was created.
    pub fn dropped_blocks(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_nodes::filled;

    #[test]
    fn a_reader_gets_the_blocks_in_push_order() {
        let (tap, mut reader) = tap_ring(4);
        let mut writer = tap.writer();

        for value in [1.0, 2.0, 3.0] {
            writer.push(&filled(value));
        }

        for value in [1.0, 2.0, 3.0] {
            assert_eq!(reader.pop(), Some(filled(value)));
        }
        assert_eq!(reader.pop(), None);
        assert_eq!(reader.dropped_blocks(), 0);
    }

    #[test]
    fn a_full_ring_drops_the_oldest_blocks_and_counts_them() {
        let (tap, mut reader) = tap_ring(2);
        let mut writer = tap.writer();

        for value in 1..=5 {
            writer.push(&filled(value as f32));
        }

        assert_eq!(reader.pop(), Some(filled(4.0)));
        assert_eq!(reader.pop(), Some(filled(5.0)));
        assert_eq!(reader.pop(), None);
        assert_eq!(reader.dropped_blocks(), 3);
    }

    #[test]
    fn the_writers_of_one_tap_share_its_ring_and_its_count() {
        let (tap, mut reader) = tap_ring(2);
        let (mut first, mut second) = (tap.writer(), tap.writer());

        first.push(&filled(1.0));
        first.push(&filled(2.0));
        drop(first);
        second.push(&filled(3.0));

        assert_eq!(reader.dropped_blocks(), 1);
        assert_eq!(reader.pop(), Some(filled(2.0)));
        assert_eq!(reader.pop(), Some(filled(3.0)));
    }

    #[test]
    #[should_panic(expected = "a tap ring holds at least one block")]
    fn a_ring_that_holds_no_block_is_refused() {
        tap_ring(0);
    }

    #[test]
    fn an_encoder_tap_holds_two_seconds() {
        assert_eq!(ENCODER_TAP_BLOCKS * BLOCK_FRAMES, 2 * SAMPLE_RATE as usize);
    }
}
