//! Real-time priority for the threads the engine owns.

use audio_thread_priority::{RtPriorityHandle, promote_current_thread_to_real_time};
use streamline_core::priority::{Priority, report};

use crate::{BLOCK_FRAMES, SAMPLE_RATE};

/// Asks the OS for real-time priority for the calling thread, and reports the answer. When it
/// is refused the thread keeps running at normal priority. Keep the handle for the life of
/// the thread.
pub(crate) fn promote_to_realtime(thread_name: &str) -> Option<RtPriorityHandle> {
    promote_with(thread_name, BLOCK_FRAMES as u32, SAMPLE_RATE)
}

fn promote_with(
    thread_name: &str,
    buffer_frames: u32,
    sample_rate: u32,
) -> Option<RtPriorityHandle> {
    let promoted = promote_current_thread_to_real_time(buffer_frames, sample_rate);
    report(
        thread_name,
        Priority::RealTime,
        promoted.as_ref().map(|_| ()),
    );
    promoted.ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    use streamline_core::priority::realtime_fallbacks;

    #[test]
    fn a_refused_promotion_falls_back_to_normal_priority() {
        // A zero sample rate is always refused.
        assert!(promote_with("test", BLOCK_FRAMES as u32, 0).is_none());
    }

    #[test]
    fn a_refused_promotion_is_counted_for_health() {
        let before = realtime_fallbacks();

        assert!(promote_with("test", BLOCK_FRAMES as u32, 0).is_none());

        assert!(realtime_fallbacks() > before);
    }
}
