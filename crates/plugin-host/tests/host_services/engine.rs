//! The count of the audio engine.

use std::sync::atomic::{AtomicU64, Ordering};

use super::files_and_connections::ok;
use super::*;

/// In the place of a frame.
const STOPPED: u64 = u64::MAX;

#[test]
fn a_module_and_its_background_work_see_the_frame_of_the_engine_exactly() {
    let rig = Rig::headless("com.alice.frames");
    let next_frame = Arc::new(AtomicU64::new(0));
    rig.modules.set_engine_clock({
        let next_frame = Arc::clone(&next_frame);
        move || Some(next_frame.load(Ordering::Relaxed)).filter(|frame| *frame != STOPPED)
    });

    // After a hundred years, and more than any engine gets to.
    for frame in [0, 256, 151_476_480_000_001, (1 << 53) + 1] {
        next_frame.store(frame, Ordering::Relaxed);
        let seen = frame.to_string();
        assert_eq!(rig.act("frame of the engine", ""), ok(&seen));
        assert_eq!(rig.answer_of_work("frame of the engine", ""), seen);
    }

    next_frame.store(STOPPED, Ordering::Relaxed);
    assert_unavailable(&rig.act("frame of the engine", ""));
}

#[test]
fn a_module_hears_that_the_app_has_no_engine() {
    let rig = Rig::headless("com.alice.no-engine");

    assert_unavailable(&rig.act("frame of the engine", ""));
}

fn assert_unavailable(answer: &Result<String, CommandError>) {
    let Err(CommandError::Failed { reason }) = answer else {
        panic!("{answer:?}");
    };
    assert!(reason.contains("name: \"unavailable\""), "{reason}");
}
