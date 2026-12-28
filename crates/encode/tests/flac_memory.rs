//! An encoder can run for days, so what it holds must not grow with the audio.

use std::alloc::{GlobalAlloc, Layout, System};
use std::f32::consts::TAU;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use streamline_encode::{Codec, FlacCodec, PcmFormat};

static HELD: AtomicUsize = AtomicUsize::new(0);
static MOST_HELD: AtomicUsize = AtomicUsize::new(0);

/// The system's allocator, with a count of the bytes that are in use.
struct Counting;

#[global_allocator]
static ALLOCATOR: Counting = Counting;

#[allow(unsafe_code)]
// SAFETY: every call goes to the system's allocator as it is.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let held = HELD.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
        MOST_HELD.fetch_max(held, Ordering::Relaxed);
        // SAFETY: the caller keeps to the rules of `alloc`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        HELD.fetch_sub(layout.size(), Ordering::Relaxed);
        // SAFETY: the caller keeps to the rules of `dealloc`.
        unsafe { System.dealloc(pointer, layout) }
    }
}

/// Encodes a tone with noise, and returns the most bytes in use in the first ten seconds and after
/// them.
fn most_held(seconds: usize) -> (usize, usize) {
    const FORMAT: PcmFormat = PcmFormat {
        sample_rate: 48_000,
        channels: 2,
    };
    // Not a whole number of FLAC frames.
    const BLOCK_FRAMES: usize = 4_000;
    const BLOCKS_A_SECOND: usize = 12;
    let mut codec = FlacCodec::new(FORMAT).unwrap();
    let mut pcm = vec![0.0; 2 * BLOCK_FRAMES];
    let mut chunk = Vec::new();
    let mut seed = 1_u32;
    let mut at_first = 0;
    for block in 0..seconds * BLOCKS_A_SECOND {
        if block == 10 * BLOCKS_A_SECOND {
            at_first = MOST_HELD.swap(0, Ordering::Relaxed);
        }
        for (index, sample) in pcm.iter_mut().enumerate() {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = (seed >> 8) as f32 / (1 << 24) as f32 - 0.5;
            *sample = 0.5 * (TAU * index as f32 / 200.0).sin() + 0.01 * noise;
        }
        chunk.clear();
        codec.encode(&pcm, &mut chunk).unwrap();
    }
    (at_first, MOST_HELD.load(Ordering::Relaxed))
}

/// The count is of the whole process.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn check(seconds: usize) {
    let _turn = ONE_AT_A_TIME.lock().unwrap();
    MOST_HELD.store(0, Ordering::Relaxed);
    let (at_first, later) = most_held(seconds);
    println!("{at_first} bytes at first, {later} bytes later");
    assert!(at_first > 0);
    assert!(
        later <= at_first + 16 * 1_024,
        "{at_first} bytes at first, {later} bytes later"
    );
}

#[test]
fn the_memory_stays_the_same_for_half_a_minute() {
    check(30);
}

#[test]
#[ignore = "takes minutes without --release: run with --ignored --nocapture"]
fn the_memory_stays_the_same_for_an_hour() {
    check(3_600);
}
