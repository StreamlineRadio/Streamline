//! How many files and connections the app can have open.

#[cfg(unix)]
use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

/// What the app asks for. Not all that the system allows, because that can be a billion, and a program that
/// the app starts gets the same limit. macOS refuses more than this too.
#[cfg(unix)]
const ENOUGH: u64 = 10_240;

/// Asks the system for more of them. Linux starts an app with 1,024 and macOS with 256, which the decks and
/// the streams would share with the files of plugins.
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
#[cfg(unix)]
fn raised(limit: &Rlimit) -> Option<u64> {
    let enough = limit.maximum.map_or(ENOUGH, |most| most.min(ENOUGH));
    limit.current.map(|now| now.max(enough))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn the_limit_goes_up_to_what_the_app_needs_and_never_down() {
        for (now, allowed, expected) in [
            (256, None, 10_240),
            (1_024, Some(4_096), 4_096),
            (1_024, Some(524_288), 10_240),
            (1_024, Some(1_000_000_000), 10_240),
            (65_536, Some(1_000_000_000), 65_536),
        ] {
            let limit = Rlimit {
                current: Some(now),
                maximum: allowed,
            };
            assert_eq!(raised(&limit), Some(expected), "{limit:?}");
        }
    }

    #[test]
    fn the_app_can_open_more_files_than_the_system_starts_it_with() {
        // Other tests open files too, so this one doesn't take many away.
        let mut limit = getrlimit(Resource::Nofile);
        limit.current = Some(512);
        setrlimit(Resource::Nofile, limit).unwrap();

        raise_open_files_limit();

        let now = getrlimit(Resource::Nofile);
        assert_eq!(
            now.current,
            Some(ENOUGH.min(limit.maximum.unwrap_or(ENOUGH)))
        );
        assert_eq!(now.maximum, limit.maximum);
    }
}
