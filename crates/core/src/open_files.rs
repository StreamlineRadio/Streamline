//! How many files and connections the app can have open.

#[cfg(unix)]
use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

/// Asks the system for as many as it allows. Linux starts an app with 1,024 and macOS with 256, which
/// the decks and the streams would share with the files of plugins.
#[cfg(unix)]
pub fn raise_open_files_limit() {
    let mut limit = getrlimit(Resource::Nofile);
    limit.current = raised(&limit);
    if let Err(err) = setrlimit(Resource::Nofile, limit) {
        tracing::warn!(%err, "the app can't open more files than the system starts it with");
    }
}

/// Windows has no such limit.
#[cfg(not(unix))]
pub fn raise_open_files_limit() {}

/// `None` is no limit.
#[cfg(all(unix, not(target_os = "macos")))]
fn raised(limit: &Rlimit) -> Option<u64> {
    limit.maximum
}

/// The kernel refuses "no limit" here, and `OPEN_MAX` is what it always takes.
#[cfg(target_os = "macos")]
fn raised(limit: &Rlimit) -> Option<u64> {
    const OPEN_MAX: u64 = 10_240;
    let most = limit.maximum.map_or(OPEN_MAX, |most| most.min(OPEN_MAX));
    limit.current.map(|current| current.max(most))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn the_app_can_open_as_many_files_as_the_system_allows() {
        let mut limit = getrlimit(Resource::Nofile);
        limit.current = Some(512);
        setrlimit(Resource::Nofile, limit).unwrap();

        raise_open_files_limit();

        let now = getrlimit(Resource::Nofile);
        assert!(now.current.is_none_or(|files| files > 1_024));
        assert_eq!(now.maximum, limit.maximum);
    }
}
