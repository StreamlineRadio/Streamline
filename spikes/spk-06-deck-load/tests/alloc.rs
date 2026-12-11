use deck_load_bench::alloc::{CountingAllocator, peak_since_reset, reset_peak};

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

#[test]
fn peak_counts_a_large_allocation_after_reset() {
    reset_peak();
    let buffer = vec![1_u8; 4 * 1024 * 1024];
    drop(buffer);
    let peak = peak_since_reset();
    assert!(peak >= 4 * 1024 * 1024, "peak was {peak}");
    reset_peak();
    assert!(peak_since_reset() < 1024 * 1024);
}
