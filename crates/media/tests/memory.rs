mod common;

use std::thread;
use std::time::Duration;

use common::{FORMATS, fixture, new_deck, next_event};
use peak_alloc::PeakAlloc;
use streamline_media::DeckEvent;

#[global_allocator]
static ALLOCATOR: PeakAlloc = PeakAlloc;

#[test]
fn a_deck_stays_within_8_mb() {
    let mut block = vec![0.0; 2 * 256];
    for name in FORMATS {
        let before = ALLOCATOR.current_usage();
        ALLOCATOR.reset_peak_usage();
        let (deck, mut output) = new_deck();
        deck.load(fixture(name));
        assert!(matches!(
            next_event(&deck, &mut output),
            DeckEvent::Loaded { .. }
        ));
        while !output.is_finished() {
            if output.read(&mut block) == 0 {
                thread::sleep(Duration::from_millis(1));
            }
        }
        let peak = ALLOCATOR.peak_usage() - before;
        assert!(peak <= 8 * 1024 * 1024, "{name}: {peak} bytes");
    }
}
