//! Real-time priority for the engine's render thread.

use audio_thread_priority::{RtPriorityHandle, promote_current_thread_to_real_time};

use crate::{BLOCK_FRAMES, SAMPLE_RATE};

/// Asks the OS for real-time priority for the calling thread, and logs the answer. When it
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
    match promote_current_thread_to_real_time(buffer_frames, sample_rate) {
        Ok(handle) => {
            tracing::info!(thread = thread_name, "real-time priority granted");
            Some(handle)
        }
        Err(err) => {
            tracing::warn!(thread = thread_name, %err, "real-time priority refused, running at normal priority");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_promotion_falls_back_to_normal_priority() {
        // A zero sample rate is always refused.
        assert!(promote_with("test", BLOCK_FRAMES as u32, 0).is_none());
    }
}
