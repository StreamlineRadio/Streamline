//! The bounded PCM ring between an audio tap and an encoder thread.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering, fence};

use crate::encoder::INPUT_CHANNELS;

struct Ring {
    slots: Box<[AtomicU32]>,
    read: AtomicU64,
    write: AtomicU64,
    dropped: AtomicU64,
}

impl Ring {
    fn slot(&self, index: u64) -> &AtomicU32 {
        &self.slots[(index % self.slots.len() as u64) as usize]
    }
}

/// Creates a ring that holds `capacity` samples.
pub(crate) fn pcm_ring(capacity: usize) -> (PcmWriter, PcmReader) {
    let ring = Arc::new(Ring {
        slots: (0..capacity).map(|_| AtomicU32::new(0)).collect(),
        read: AtomicU64::new(0),
        write: AtomicU64::new(0),
        dropped: AtomicU64::new(0),
    });
    (
        PcmWriter {
            ring: Arc::clone(&ring),
            carry: None,
        },
        PcmReader { ring, position: 0 },
    )
}

/// The input of an encoder. Safe to call from a real-time thread: it never blocks or allocates.
pub struct PcmWriter {
    ring: Arc<Ring>,
    carry: Option<f32>,
}

impl PcmWriter {
    /// Appends interleaved 48 kHz stereo samples. When the ring is full, the oldest samples are
    /// dropped and counted. A trailing left sample without its right sample waits for the next
    /// push, so the ring only ever holds whole frames.
    pub fn push(&mut self, mut samples: &[f32]) {
        if let (Some(left), Some((&right, rest))) = (self.carry, samples.split_first()) {
            self.carry = None;
            self.append(&[left, right]);
            samples = rest;
        }
        let (frames, remainder) = samples.split_at(samples.len() - samples.len() % INPUT_CHANNELS);
        self.append(frames);
        if let Some(&left) = remainder.first() {
            self.carry = Some(left);
        }
    }

    fn append(&mut self, samples: &[f32]) {
        let ring = &*self.ring;
        let skipped = samples.len().saturating_sub(ring.slots.len());
        let samples = &samples[skipped..];
        let write = ring.write.load(Ordering::Relaxed);
        let end = write + samples.len() as u64;
        let oldest_kept = end.saturating_sub(ring.slots.len() as u64);

        // The reader may advance `read` at the same time, so moving it past the slots this push
        // overwrites takes a compare-and-swap. A reader that loses the race discards its copy.
        let mut dropped = skipped as u64;
        let mut read = ring.read.load(Ordering::Acquire);
        while read < oldest_kept {
            match ring.read.compare_exchange_weak(
                read,
                oldest_kept,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    dropped += oldest_kept - read;
                    break;
                }
                Err(current) => read = current,
            }
        }
        if dropped > 0 {
            ring.dropped.fetch_add(dropped, Ordering::Relaxed);
        }

        // Pairs with the reader's acquire fence: a reader that sees these stores also sees
        // the new `read`, so its compare-and-swap fails.
        fence(Ordering::Release);
        for (offset, sample) in samples.iter().enumerate() {
            ring.slot(write + offset as u64)
                .store(sample.to_bits(), Ordering::Relaxed);
        }
        ring.write.store(end, Ordering::Release);
    }
}

pub(crate) struct PcmReader {
    ring: Arc<Ring>,
    position: u64,
}

impl PcmReader {
    /// Moves the oldest samples into `out` and returns how many it moved.
    pub(crate) fn pop(&mut self, out: &mut [f32]) -> usize {
        let ring = &*self.ring;
        loop {
            let read = ring.read.load(Ordering::Acquire);
            let write = ring.write.load(Ordering::Acquire);
            let count = (write - read).min(out.len() as u64) as usize;
            for (offset, sample) in out[..count].iter_mut().enumerate() {
                *sample = f32::from_bits(ring.slot(read + offset as u64).load(Ordering::Relaxed));
            }
            fence(Ordering::Acquire);
            // A failed swap means the writer dropped these samples while they were copied.
            if ring
                .read
                .compare_exchange(
                    read,
                    read + count as u64,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_ok()
            {
                self.position = read + count as u64;
                return count;
            }
        }
    }

    pub(crate) fn len(&self) -> usize {
        let read = self.ring.read.load(Ordering::Acquire);
        let write = self.ring.write.load(Ordering::Acquire);
        (write - read) as usize
    }

    /// Where the last pop ended, in all the samples that the ring got. The dropped ones count too.
    pub(crate) fn position(&self) -> u64 {
        self.position
    }

    /// How many samples the ring got so far.
    pub(crate) fn written(&self) -> u64 {
        self.ring.write.load(Ordering::Acquire)
    }

    /// Samples dropped because the ring was full.
    pub(crate) fn dropped(&self) -> u64 {
        self.ring.dropped.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn samples(range: std::ops::RangeInclusive<u16>) -> Vec<f32> {
        range.map(f32::from).collect()
    }

    fn pop_all(reader: &mut PcmReader) -> Vec<f32> {
        let mut out = vec![0.0; 64];
        let count = reader.pop(&mut out);
        out.truncate(count);
        out
    }

    #[test]
    fn pops_samples_in_push_order() {
        let (mut writer, mut reader) = pcm_ring(8);
        writer.push(&samples(1..=2));
        writer.push(&samples(3..=6));

        assert_eq!(reader.len(), 6);
        assert_eq!(pop_all(&mut reader), samples(1..=6));
        assert_eq!(reader.len(), 0);
        assert_eq!(reader.dropped(), 0);
    }

    #[test]
    fn pop_on_an_empty_ring_returns_nothing() {
        let (_writer, mut reader) = pcm_ring(8);
        assert_eq!(pop_all(&mut reader), Vec::<f32>::new());
    }

    #[test]
    fn pop_stops_at_the_size_of_the_buffer() {
        let (mut writer, mut reader) = pcm_ring(8);
        writer.push(&samples(1..=6));

        let mut out = [0.0; 4];
        assert_eq!(reader.pop(&mut out), 4);
        assert_eq!(out.to_vec(), samples(1..=4));
        assert_eq!(pop_all(&mut reader), samples(5..=6));
    }

    #[test]
    fn overflow_drops_the_oldest_samples_and_counts_them() {
        let (mut writer, mut reader) = pcm_ring(8);
        writer.push(&samples(1..=6));
        writer.push(&samples(7..=12));

        assert_eq!(reader.dropped(), 4);
        assert_eq!(pop_all(&mut reader), samples(5..=12));
    }

    #[test]
    fn the_position_counts_what_was_dropped_before_it() {
        let (mut writer, mut reader) = pcm_ring(8);
        writer.push(&samples(1..=8));
        writer.push(&samples(9..=12));
        assert_eq!((reader.position(), reader.written()), (0, 12));

        let mut out = [0.0; 2];
        reader.pop(&mut out);

        assert_eq!(out.to_vec(), samples(5..=6));
        assert_eq!((reader.position(), reader.written()), (6, 12));
    }

    #[test]
    fn a_push_larger_than_the_ring_keeps_the_newest_samples() {
        let (mut writer, mut reader) = pcm_ring(4);
        writer.push(&samples(1..=10));

        assert_eq!(reader.dropped(), 6);
        assert_eq!(pop_all(&mut reader), samples(7..=10));
    }

    #[test]
    fn wraps_around_after_many_pushes() {
        let (mut writer, mut reader) = pcm_ring(4);
        for start in (1..=40).step_by(2) {
            writer.push(&samples(start..=start + 1));
            assert_eq!(pop_all(&mut reader), samples(start..=start + 1));
        }
        assert_eq!(reader.dropped(), 0);
    }

    #[test]
    fn an_odd_push_keeps_its_last_sample_for_the_next_push() {
        let (mut writer, mut reader) = pcm_ring(8);
        writer.push(&samples(1..=3));
        assert_eq!(pop_all(&mut reader), samples(1..=2));

        writer.push(&samples(4..=4));
        assert_eq!(pop_all(&mut reader), samples(3..=4));

        writer.push(&samples(5..=5));
        writer.push(&[]);
        writer.push(&samples(6..=8));
        assert_eq!(pop_all(&mut reader), samples(5..=8));
        assert_eq!(reader.dropped(), 0);
    }

    #[test]
    fn concurrent_overflow_never_tears_or_reorders_samples() {
        const TOTAL: u32 = 200_000;
        let (mut writer, mut reader) = pcm_ring(64);

        let producer = std::thread::spawn(move || {
            let values: Vec<f32> = (0..TOTAL).map(|value| value as f32).collect();
            for block in values.chunks(16) {
                writer.push(block);
            }
        });

        let mut received = 0_u64;
        let mut last = -1.0_f32;
        let mut out = [0.0; 24];
        loop {
            let finished = producer.is_finished();
            let count = reader.pop(&mut out);
            for &value in &out[..count] {
                assert!(value > last, "{value} came after {last}");
                last = value;
            }
            received += count as u64;
            if finished && count == 0 {
                break;
            }
        }
        producer.join().unwrap();

        assert_eq!(last, (TOTAL - 1) as f32);
        assert_eq!(received + reader.dropped(), u64::from(TOTAL));
    }
}
