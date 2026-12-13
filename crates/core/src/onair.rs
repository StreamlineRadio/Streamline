//! Whether the app is on air: at least one encoder is streaming to listeners.
//!
//! Whatever runs an encoder reports whether it is on air. Quitting asks first, and later the
//! on-air indicator and the update restart read the same answer.
//!
//! A stream is on air while it is live or reconnecting after an outage. It is not while it makes
//! its first connection, once it has failed for good or stopped, and a file-only output is never
//! on air.

use std::collections::BTreeSet;
use std::sync::{Mutex, MutexGuard, PoisonError};

#[derive(Default)]
pub struct OnAir {
    streaming: Mutex<BTreeSet<String>>,
}

impl OnAir {
    /// An encoder that stops, or is removed, reports `false`. A repeated report changes nothing.
    pub fn set(&self, encoder_id: &str, on_air: bool) {
        let mut streaming = self.lock();
        if on_air {
            streaming.insert(encoder_id.to_owned());
        } else {
            streaming.remove(encoder_id);
        }
    }

    pub fn is_on_air(&self) -> bool {
        !self.lock().is_empty()
    }

    fn lock(&self) -> MutexGuard<'_, BTreeSet<String>> {
        self.streaming
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_streams_at_first() {
        assert!(!OnAir::default().is_on_air());
    }

    #[test]
    fn one_streaming_encoder_is_enough() {
        let on_air = OnAir::default();

        on_air.set("main", true);

        assert!(on_air.is_on_air());
    }

    #[test]
    fn the_app_stays_on_air_until_the_last_encoder_stops() {
        let on_air = OnAir::default();
        on_air.set("main", true);
        on_air.set("backup", true);

        on_air.set("main", false);
        assert!(on_air.is_on_air());

        on_air.set("backup", false);
        assert!(!on_air.is_on_air());
    }

    #[test]
    fn reporting_the_same_state_twice_counts_once() {
        let on_air = OnAir::default();
        on_air.set("main", true);
        on_air.set("main", true);

        on_air.set("main", false);

        assert!(!on_air.is_on_air());
    }

    #[test]
    fn stopping_an_encoder_that_never_streamed_changes_nothing() {
        let on_air = OnAir::default();
        on_air.set("main", true);

        on_air.set("other", false);

        assert!(on_air.is_on_air());
    }
}
