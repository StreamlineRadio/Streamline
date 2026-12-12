use std::thread;
use std::time::{Duration, Instant};

/// Checks `condition` every millisecond, and fails with `failure_message` after 5 s.
pub fn wait_until(failure_message: &str, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !condition() {
        assert!(Instant::now() < deadline, "{failure_message}");
        thread::sleep(Duration::from_millis(1));
    }
}
