//! Thread priorities for the engine: real-time for the render thread, above normal for the
//! threads that serve it.

use audio_thread_priority::{RtPriorityHandle, promote_current_thread_to_real_time};
use thread_priority::{ThreadPriority, ThreadPriorityValue, set_current_thread_priority};

use crate::{BLOCK_FRAMES, SAMPLE_RATE};

/// Asks the OS for real-time priority for the calling thread, and logs the answer. When it
/// is refused the thread keeps running at normal priority. Keep the handle for the life of
/// the thread.
pub(crate) fn promote_to_realtime(thread_name: &str) -> Option<RtPriorityHandle> {
    promote_with(thread_name, BLOCK_FRAMES as u32, SAMPLE_RATE)
}

/// A crossplatform value that is "above normal" on each OS. On Windows, 60 to 79 is
/// `AboveNormal`. On macOS the value is the `SCHED_OTHER` priority itself, which only takes
/// 15 to 47 (normal is 31). On Linux, 60 is a nice value of -5, which needs the right to
/// lower it, so it is usually refused.
const ABOVE_NORMAL: u8 = if cfg!(target_os = "macos") { 40 } else { 60 };

/// Asks the OS for a priority above normal for the calling thread, and logs the answer. When it
/// is refused the thread keeps running at normal priority.
pub(crate) fn raise_above_normal(thread_name: &str) {
    let priority = ThreadPriorityValue::try_from(ABOVE_NORMAL)
        .expect("above normal is a valid crossplatform priority");
    match set_current_thread_priority(ThreadPriority::Crossplatform(priority)) {
        Ok(()) => tracing::info!(thread = thread_name, "above-normal priority granted"),
        Err(err) => {
            tracing::info!(
                thread = thread_name,
                ?err,
                "above-normal priority refused, running at normal priority"
            );
        }
    }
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
    fn raising_the_priority_never_ends_the_thread() {
        // Granted or refused depends on the machine: either way the thread goes on.
        std::thread::spawn(|| raise_above_normal("test"))
            .join()
            .unwrap();
    }

    #[test]
    fn a_refused_promotion_falls_back_to_normal_priority() {
        // A zero sample rate is always refused.
        assert!(promote_with("test", BLOCK_FRAMES as u32, 0).is_none());
    }
}
