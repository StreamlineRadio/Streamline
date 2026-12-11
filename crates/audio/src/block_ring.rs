//! The bounded ring between the render thread and its consumer.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering, fence};

use crate::{BLOCK_FRAMES, Block, CHANNELS, SILENCE};

const SAMPLES_PER_BLOCK: usize = CHANNELS * BLOCK_FRAMES;

struct Ring {
    samples: Box<[AtomicU32]>,
    capacity: u64,
    read: AtomicU64,
    write: AtomicU64,
}

impl Ring {
    fn slot(&self, index: u64) -> &[AtomicU32] {
        let start = (index % self.capacity) as usize * SAMPLES_PER_BLOCK;
        &self.samples[start..start + SAMPLES_PER_BLOCK]
    }
}

/// Creates a ring that holds `capacity` blocks.
pub fn block_ring(capacity: usize) -> (BlockWriter, BlockReader) {
    let ring = Arc::new(Ring {
        samples: (0..capacity * SAMPLES_PER_BLOCK)
            .map(|_| AtomicU32::new(0))
            .collect(),
        capacity: capacity as u64,
        read: AtomicU64::new(0),
        write: AtomicU64::new(0),
    });
    (
        BlockWriter {
            ring: Arc::clone(&ring),
        },
        BlockReader { ring },
    )
}

/// The render thread's end. Safe to call from a real-time thread: it never blocks or allocates.
pub struct BlockWriter {
    ring: Arc<Ring>,
}

impl BlockWriter {
    /// Appends a block. When the ring is full, the oldest block is dropped to make room and
    /// this returns true.
    pub fn push(&mut self, block: &Block) -> bool {
        let ring = &*self.ring;
        let write = ring.write.load(Ordering::Relaxed);
        let oldest_kept = (write + 1).saturating_sub(ring.capacity);

        // The reader may advance `read` at the same time, so moving it past the slot this push
        // overwrites takes a compare-and-swap. A reader that loses the race discards its copy.
        let mut dropped = false;
        let mut read = ring.read.load(Ordering::Acquire);
        while read < oldest_kept {
            match ring.read.compare_exchange_weak(
                read,
                oldest_kept,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    dropped = true;
                    break;
                }
                Err(current) => read = current,
            }
        }

        // Pairs with the reader's acquire fence: a reader that sees these stores also sees
        // the new `read`, so its compare-and-swap fails.
        fence(Ordering::Release);
        for (slot, sample) in ring.slot(write).iter().zip(block.iter().flatten()) {
            slot.store(sample.to_bits(), Ordering::Relaxed);
        }
        ring.write.store(write + 1, Ordering::Release);
        dropped
    }
}

pub struct BlockReader {
    ring: Arc<Ring>,
}

impl BlockReader {
    /// Takes the oldest block, if there is one.
    pub fn pop(&mut self) -> Option<Block> {
        let ring = &*self.ring;
        let mut block = SILENCE;
        loop {
            let read = ring.read.load(Ordering::Acquire);
            let write = ring.write.load(Ordering::Acquire);
            if read == write {
                return None;
            }
            for (sample, slot) in block.iter_mut().flatten().zip(ring.slot(read)) {
                *sample = f32::from_bits(slot.load(Ordering::Relaxed));
            }
            fence(Ordering::Acquire);
            // A failed swap means the writer dropped this block while it was copied.
            if ring
                .read
                .compare_exchange(read, read + 1, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return Some(block);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_nodes::filled;

    #[test]
    fn pops_blocks_in_push_order() {
        let (mut writer, mut reader) = block_ring(4);
        for value in [1.0, 2.0, 3.0] {
            assert!(!writer.push(&filled(value)));
        }

        for value in [1.0, 2.0, 3.0] {
            assert_eq!(reader.pop(), Some(filled(value)));
        }
        assert_eq!(reader.pop(), None);
    }

    #[test]
    fn pop_on_an_empty_ring_returns_nothing() {
        let (_writer, mut reader) = block_ring(4);
        assert_eq!(reader.pop(), None);
    }

    #[test]
    fn overflow_drops_the_oldest_block_and_says_so() {
        let (mut writer, mut reader) = block_ring(2);

        assert!(!writer.push(&filled(1.0)));
        assert!(!writer.push(&filled(2.0)));
        assert!(writer.push(&filled(3.0)));

        assert_eq!(reader.pop(), Some(filled(2.0)));
        assert_eq!(reader.pop(), Some(filled(3.0)));
        assert_eq!(reader.pop(), None);
    }

    #[test]
    fn wraps_around_after_many_pushes() {
        let (mut writer, mut reader) = block_ring(3);
        for value in 1..=40 {
            assert!(!writer.push(&filled(value as f32)));
            assert_eq!(reader.pop(), Some(filled(value as f32)));
        }
    }

    #[test]
    fn concurrent_overflow_never_tears_or_reorders_blocks() {
        const TOTAL: u32 = 20_000;
        let (mut writer, mut reader) = block_ring(4);

        let producer = std::thread::spawn(move || {
            let mut dropped = 0_u64;
            for value in 0..TOTAL {
                dropped += u64::from(writer.push(&filled(value as f32)));
            }
            dropped
        });

        let mut received = 0_u64;
        let mut last = -1.0_f32;
        loop {
            let finished = producer.is_finished();
            let Some(block) = reader.pop() else {
                if finished {
                    break;
                }
                continue;
            };
            let value = block[0][0];
            assert_eq!(block, filled(value), "torn block");
            assert!(value > last, "{value} came after {last}");
            last = value;
            received += 1;
        }
        let dropped = producer.join().unwrap();

        assert_eq!(last, (TOTAL - 1) as f32);
        assert_eq!(received + dropped, u64::from(TOTAL));
    }
}
