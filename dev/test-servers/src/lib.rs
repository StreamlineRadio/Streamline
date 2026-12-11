//! Connection details for the local streaming test servers that `pnpm test-servers:up` starts.
//!
//! When the servers are down, [`icecast`] returns `None` and the test returns early. With
//! `STREAMLINE_TEST_SERVERS=required`, which CI sets, it panics instead, so a streaming test can't
//! pass by skipping.

use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

const ENV_FILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../.test-servers.env");
const HOST: &str = "127.0.0.1";

#[derive(Debug, PartialEq, Eq)]
pub struct Icecast {
    pub host: String,
    pub port: u16,
    pub source_password: String,
}

/// The Icecast test server, or `None` when it isn't up.
///
/// ```no_run
/// let Some(icecast) = streamline_test_servers::icecast() else {
///     return;
/// };
/// ```
pub fn icecast() -> Option<Icecast> {
    let required = std::env::var("STREAMLINE_TEST_SERVERS").is_ok_and(|value| value == "required");
    let env_file = std::fs::read_to_string(ENV_FILE).ok();
    resolve(env_file.as_deref(), required, answers)
}

fn resolve(
    env_file: Option<&str>,
    required: bool,
    answers: impl Fn(&str, u16) -> bool,
) -> Option<Icecast> {
    let icecast = env_file
        .and_then(parse_icecast)
        .filter(|icecast| answers(&icecast.host, icecast.port));
    if icecast.is_none() {
        let message = "the Icecast test server is not up; start it with `pnpm test-servers:up`";
        assert!(!required, "{message} (STREAMLINE_TEST_SERVERS=required)");
        eprintln!("skipping: {message}");
    }
    icecast
}

fn parse_icecast(env_file: &str) -> Option<Icecast> {
    let value = |key: &str| {
        env_file
            .lines()
            .find_map(|line| line.trim().strip_prefix(key)?.strip_prefix('='))
    };
    Some(Icecast {
        host: HOST.to_owned(),
        port: value("ICECAST_PORT")?.parse().ok()?,
        source_password: value("ICECAST_SOURCE_PASSWORD")?.to_owned(),
    })
}

fn answers(host: &str, port: u16) -> bool {
    host.parse().is_ok_and(|ip| {
        TcpStream::connect_timeout(&SocketAddr::new(ip, port), Duration::from_secs(1)).is_ok()
    })
}

#[cfg(test)]
mod tests {
    use super::{Icecast, resolve};

    const ENV_FILE: &str = "COMPOSE_PROJECT_NAME=streamline-test-0123abcd\n\
                            ICECAST_PORT=41234\n\
                            ICECAST_SOURCE_PASSWORD=hackme\n\
                            ICECAST_URL=http://127.0.0.1:41234\n";

    #[test]
    fn reads_icecast_from_the_env_file_when_it_answers() {
        let icecast = resolve(Some(ENV_FILE), false, |_, _| true);

        assert_eq!(
            icecast,
            Some(Icecast {
                host: "127.0.0.1".into(),
                port: 41234,
                source_password: "hackme".into(),
            })
        );
    }

    #[test]
    fn skips_without_an_env_file() {
        assert_eq!(resolve(None, false, |_, _| true), None);
    }

    #[test]
    fn skips_when_the_server_does_not_answer() {
        assert_eq!(resolve(Some(ENV_FILE), false, |_, _| false), None);
    }

    #[test]
    #[should_panic(expected = "pnpm test-servers:up")]
    fn fails_without_an_env_file_when_required() {
        resolve(None, true, |_, _| true);
    }

    #[test]
    #[should_panic(expected = "pnpm test-servers:up")]
    fn fails_when_the_server_does_not_answer_and_is_required() {
        resolve(Some(ENV_FILE), true, |_, _| false);
    }
}
