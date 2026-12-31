//! What the render thread measures of the output of the output node and of every metered node,
//! block by block, and the ring that takes it to the fan-out thread. The render thread only
//! reduces a block to four numbers: the fan-out thread does the rest.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use crate::block_ring::Ring;
use crate::{BLOCK_FRAMES, Block, CHANNELS};

/// The `node` of the entry for the graph's output node.
pub const MASTER_NODE: u32 = u32::MAX;

/// Frames measured side by side, which the compiler turns into vector instructions: 5 times
/// faster for a meter node than one by one (`benches/node_cost.rs`).
const LANES: usize = 8;
const _: () = assert!(BLOCK_FRAMES.is_multiple_of(LANES));

/// Per channel: the largest absolute sample of one block, and the sum of its squares.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BlockLevel {
    pub peak: [f32; CHANNELS],
    pub sum_squares: [f32; CHANNELS],
}

impl BlockLevel {
    /// A block with a NaN sample adds no energy: it would otherwise poison the RMS of every
    /// window it is in. Its peak still counts the other samples.
    pub fn of(block: &Block) -> Self {
        let mut level = Self::default();
        for (channel, samples) in block.iter().enumerate() {
            let mut peaks = [0.0_f32; LANES];
            let mut sums = [0.0_f32; LANES];
            for frames in samples.as_chunks::<LANES>().0 {
                for ((peak, sum), sample) in peaks.iter_mut().zip(&mut sums).zip(frames) {
                    *peak = peak.max(sample.abs());
                    *sum += sample * sample;
                }
            }
            let sum_squares: f32 = sums.iter().sum();
            level.peak[channel] = peaks.into_iter().fold(0.0, f32::max);
            level.sum_squares[channel] = if sum_squares.is_nan() {
                0.0
            } else {
                sum_squares
            };
        }
        level
    }
}

/// The level of one node's output for one block. `node` is the stable id the node got from
/// `GraphBuilder::add_metered`, or `MASTER_NODE` for the graph's output node.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LevelEntry {
    pub node: u32,
    pub level: BlockLevel,
}

const WORDS_PER_ENTRY: usize = 1 + 2 * CHANNELS;

/// Creates a ring that holds `capacity` entries.
pub fn level_ring(capacity: usize) -> (LevelWriter, LevelReader) {
    let ring = Ring::new(capacity, WORDS_PER_ENTRY);
    (
        LevelWriter {
            ring: Arc::clone(&ring),
        },
        LevelReader { ring },
    )
}

/// The render thread's end. Safe to call from a real-time thread: it never blocks or allocates.
pub struct LevelWriter {
    ring: Arc<Ring>,
}

impl LevelWriter {
    /// Appends an entry. When the ring is full, the oldest entry is dropped to make room and
    /// this returns true.
    pub fn push(&mut self, entry: LevelEntry) -> bool {
        let words = [
            entry.node,
            entry.level.peak[0].to_bits(),
            entry.level.peak[1].to_bits(),
            entry.level.sum_squares[0].to_bits(),
            entry.level.sum_squares[1].to_bits(),
        ];
        self.ring.push_with(|slot| {
            for (slot, word) in slot.iter().zip(words) {
                slot.store(word, Ordering::Relaxed);
            }
        })
    }
}

pub struct LevelReader {
    ring: Arc<Ring>,
}

impl LevelReader {
    /// Takes the oldest entry, if there is one.
    pub fn pop(&mut self) -> Option<LevelEntry> {
        self.ring.pop_with(|slot| {
            let mut words = [0; WORDS_PER_ENTRY];
            for (word, slot) in words.iter_mut().zip(slot) {
                *word = slot.load(Ordering::Relaxed);
            }
            let [node, peak_left, peak_right, squares_left, squares_right] = words;
            LevelEntry {
                node,
                level: BlockLevel {
                    peak: [f32::from_bits(peak_left), f32::from_bits(peak_right)],
                    sum_squares: [f32::from_bits(squares_left), f32::from_bits(squares_right)],
                },
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SILENCE;

    /// Left holds a constant, right alternates between plus and minus its value.
    fn square_right(left: f32, right: f32) -> Block {
        let mut block = SILENCE;
        block[0] = [left; BLOCK_FRAMES];
        for (frame, sample) in block[1].iter_mut().enumerate() {
            *sample = if frame % 2 == 0 { right } else { -right };
        }
        block
    }

    fn entry(node: u32, peak: f32) -> LevelEntry {
        LevelEntry {
            node,
            level: BlockLevel {
                peak: [peak, peak],
                sum_squares: [peak * 2.0, peak * 3.0],
            },
        }
    }

    #[test]
    fn a_block_gives_the_peak_and_sum_of_squares_of_each_channel() {
        let level = BlockLevel::of(&square_right(0.5, 0.25));

        assert_eq!(level.peak, [0.5, 0.25]);
        assert_eq!(level.sum_squares, [64.0, 16.0]);
    }

    #[test]
    fn the_peak_is_absolute() {
        let mut block = SILENCE;
        block[0][3] = -0.75;
        block[1][9] = 0.5;

        assert_eq!(BlockLevel::of(&block).peak, [0.75, 0.5]);
    }

    #[test]
    fn every_frame_counts() {
        for frame in 0..BLOCK_FRAMES {
            let mut block = SILENCE;
            block[1][frame] = -0.5;

            let level = BlockLevel::of(&block);

            assert_eq!(level.peak, [0.0, 0.5], "frame {frame}");
            assert_eq!(level.sum_squares, [0.0, 0.25], "frame {frame}");
        }
    }

    #[test]
    fn a_sine_has_a_sum_of_squares_of_half_its_frames() {
        // 750 Hz is exactly four cycles in a block.
        let mut block = SILENCE;
        for (frame, sample) in block[0].iter_mut().enumerate() {
            *sample = (std::f32::consts::TAU * 4.0 * frame as f32 / BLOCK_FRAMES as f32).sin();
        }

        let level = BlockLevel::of(&block);

        assert!((level.peak[0] - 1.0).abs() < 1e-6);
        assert!((level.sum_squares[0] - BLOCK_FRAMES as f32 / 2.0).abs() < 1e-3);
        assert_eq!(level.sum_squares[1], 0.0);
    }

    #[test]
    fn a_nan_sample_is_left_out() {
        let mut block = SILENCE;
        block[0][0] = f32::NAN;
        block[0][1] = 0.5;

        let level = BlockLevel::of(&block);

        assert_eq!(level.peak[0], 0.5);
        assert_eq!(level.sum_squares[0], 0.0);
    }

    #[test]
    fn an_infinite_sample_is_an_infinite_level() {
        let mut block = SILENCE;
        block[1][0] = f32::NEG_INFINITY;

        let level = BlockLevel::of(&block);

        assert_eq!(level.peak, [0.0, f32::INFINITY]);
        assert_eq!(level.sum_squares, [0.0, f32::INFINITY]);
    }

    #[test]
    fn entries_pop_in_push_order() {
        let (mut writer, mut reader) = level_ring(4);
        for node in [1, 2, MASTER_NODE] {
            assert!(!writer.push(entry(node, 0.5)));
        }

        for node in [1, 2, MASTER_NODE] {
            assert_eq!(reader.pop(), Some(entry(node, 0.5)));
        }
        assert_eq!(reader.pop(), None);
    }

    #[test]
    fn overflow_drops_the_oldest_entry_and_says_so() {
        let (mut writer, mut reader) = level_ring(2);

        assert!(!writer.push(entry(1, 0.1)));
        assert!(!writer.push(entry(2, 0.2)));
        assert!(writer.push(entry(3, 0.3)));

        assert_eq!(reader.pop(), Some(entry(2, 0.2)));
        assert_eq!(reader.pop(), Some(entry(3, 0.3)));
        assert_eq!(reader.pop(), None);
    }
}
