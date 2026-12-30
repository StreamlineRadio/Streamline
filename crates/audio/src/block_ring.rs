//! The bounded rings between the render thread and its consumers.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering, fence};

use crate::{BLOCK_FRAMES, Block, CHANNELS, SILENCE};

const SAMPLES_PER_BLOCK: usize = CHANNELS * BLOCK_FRAMES;

/// A ring of fixed-size slots of 32-bit words. When it is full the writer drops the oldest slot.
pub(crate) struct Ring {
    words: Box<[AtomicU32]>,
    words_per_slot: usize,
    capacity: u64,
    read: AtomicU64,
    write: AtomicU64,
}

impl Ring {
    pub(crate) fn new(capacity: usize, words_per_slot: usize) -> Arc<Self> {
        Arc::new(Self {
            words: (0..capacity * words_per_slot)
                .map(|_| AtomicU32::new(0))
                .collect(),
            words_per_slot,
            capacity: capacity as u64,
            read: AtomicU64::new(0),
            write: AtomicU64::new(0),
        })
    }

    pub(crate) fn capacity(&self) -> u64 {
        self.capacity
    }

    /// The index of the oldest slot: how many were taken, skipped or dropped.
    pub(crate) fn read_index(&self) -> u64 {
        self.read.load(Ordering::Acquire)
    }

    /// The index of the next slot: how many were pushed.
    pub(crate) fn write_index(&self) -> u64 {
        self.write.load(Ordering::Acquire)
    }

    /// How many slots wait, which can be an old answer by the time it is there.
    pub(crate) fn queued(&self) -> u64 {
        // `read` first: both only go up, and `read` never passes the `write` that is loaded after.
        let read = self.read_index();
        (self.write_index() - read).min(self.capacity)
    }

    /// Lets go of the slots before `index`. Only the thread that pops may skip.
    pub(crate) fn skip_to(&self, index: u64) {
        self.read.fetch_max(index, Ordering::AcqRel);
    }

    /// The words of a slot. They stay after it was taken, until `capacity` more slots are pushed.
    pub(crate) fn slot(&self, index: u64) -> &[AtomicU32] {
        let start = (index % self.capacity) as usize * self.words_per_slot;
        &self.words[start..start + self.words_per_slot]
    }

    /// Appends a slot, which `store` fills. When the ring is full, the oldest slot is dropped to
    /// make room and this returns true. Only one thread may push.
    pub(crate) fn push_with(&self, store: impl FnOnce(&[AtomicU32])) -> bool {
        let write = self.write.load(Ordering::Relaxed);
        let oldest_kept = (write + 1).saturating_sub(self.capacity);

        // The reader may advance `read` at the same time, so moving it past the slot this push
        // overwrites takes a compare-and-swap. A reader that loses the race discards its copy.
        let mut dropped = false;
        let mut read = self.read.load(Ordering::Acquire);
        while read < oldest_kept {
            match self.read.compare_exchange_weak(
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
        store(self.slot(write));
        self.write.store(write + 1, Ordering::Release);
        dropped
    }

    /// Takes the oldest slot, which `load` reads, if there is one. Only one thread may pop.
    pub(crate) fn pop_with<T>(&self, mut load: impl FnMut(&[AtomicU32]) -> T) -> Option<T> {
        loop {
            let read = self.read.load(Ordering::Acquire);
            let write = self.write.load(Ordering::Acquire);
            if read == write {
                return None;
            }
            let value = load(self.slot(read));
            fence(Ordering::Acquire);
            // A failed swap means the writer dropped this slot while it was copied.
            if self
                .read
                .compare_exchange(read, read + 1, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return Some(value);
            }
        }
    }
}

/// Creates a ring that holds `capacity` blocks.
pub fn block_ring(capacity: usize) -> (BlockWriter, BlockReader) {
    let ring = Ring::new(capacity, SAMPLES_PER_BLOCK);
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
    /// Another writer on the same ring, for a tap that outlives the graph it was built into.
    /// Only one of them may push at a time.
    pub(crate) fn share(&self) -> Self {
        Self {
            ring: Arc::clone(&self.ring),
        }
    }

    pub(crate) fn shares_ring(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.ring, &other.ring)
    }

    /// Appends a block. When the ring is full, the oldest block is dropped to make room and
    /// this returns true.
    pub fn push(&mut self, block: &Block) -> bool {
        self.ring.push_with(|slot| {
            for (slot, sample) in slot.iter().zip(block.iter().flatten()) {
                slot.store(sample.to_bits(), Ordering::Relaxed);
            }
        })
    }
}

pub struct BlockReader {
    ring: Arc<Ring>,
}

impl BlockReader {
    /// Takes the oldest block, if there is one.
    pub fn pop(&mut self) -> Option<Block> {
        self.ring.pop_with(|slot| {
            let mut block = SILENCE;
            for (sample, slot) in block.iter_mut().flatten().zip(slot) {
                *sample = f32::from_bits(slot.load(Ordering::Relaxed));
            }
            block
        })
    }
}

#[cfg(test)]
mod tests {
    use std::thread;

    use super::*;
    use crate::test_nodes::filled;

    #[test]
    fn a_reader_that_is_held_up_never_counts_more_slots_than_there_are() {
        let ring = Ring::new(2, 1);
        thread::scope(|scope| {
            let writer = scope.spawn(|| {
                for _ in 0..1_000_000 {
                    ring.push_with(|_slot| ());
                }
            });
            while !writer.is_finished() {
                assert!(ring.queued() <= ring.capacity());
            }
        });
        assert_eq!(ring.queued(), 2);
    }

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
