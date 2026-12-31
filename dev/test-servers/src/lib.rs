//! Connection details for the local streaming test servers that `pnpm test-servers:up` starts.
//!
//! When a server is down, [`icecast`] or [`shoutcast`] returns `None` and the test returns early. With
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

/// The Shoutcast DNAS 2 test server. A source may use any stream number, so give each test one of its
/// own.
#[derive(Debug, PartialEq, Eq)]
pub struct Shoutcast {
    pub host: String,
    /// For listeners and `admin.cgi`.
    pub port: u16,
    pub source_port: u16,
    pub password: String,
    pub admin_password: String,
}

/// The Icecast test server, or `None` when it isn't up.
///
/// ```no_run
/// let Some(icecast) = streamline_test_servers::icecast() else {
///     return;
/// };
/// ```
pub fn icecast() -> Option<Icecast> {
    find("Icecast", parse_icecast, |icecast| icecast.port)
}

/// The Shoutcast test server, or `None` when it isn't up.
pub fn shoutcast() -> Option<Shoutcast> {
    find("Shoutcast", parse_shoutcast, |shoutcast| shoutcast.port)
}

fn find<Server>(
    name: &str,
    parse: impl Fn(&str) -> Option<Server>,
    port: impl Fn(&Server) -> u16,
) -> Option<Server> {
    let required = std::env::var("STREAMLINE_TEST_SERVERS").is_ok_and(|value| value == "required");
    let env_file = std::fs::read_to_string(ENV_FILE).ok();
    let server = env_file.as_deref().and_then(parse);
    resolve(name, server, required, |server| answers(HOST, port(server)))
}

fn resolve<Server>(
    name: &str,
    server: Option<Server>,
    required: bool,
    answers: impl Fn(&Server) -> bool,
) -> Option<Server> {
    let server = server.filter(answers);
    if server.is_none() {
        let message =
            format!("the {name} test server is not up; start it with `pnpm test-servers:up`");
        assert!(!required, "{message} (STREAMLINE_TEST_SERVERS=required)");
        eprintln!("skipping: {message}");
    }
    server
}

fn value<'a>(env_file: &'a str, key: &str) -> Option<&'a str> {
    env_file
        .lines()
        .find_map(|line| line.trim().strip_prefix(key)?.strip_prefix('='))
}

fn parse_icecast(env_file: &str) -> Option<Icecast> {
    Some(Icecast {
        host: HOST.to_owned(),
        port: value(env_file, "ICECAST_PORT")?.parse().ok()?,
        source_password: value(env_file, "ICECAST_SOURCE_PASSWORD")?.to_owned(),
    })
}

fn parse_shoutcast(env_file: &str) -> Option<Shoutcast> {
    Some(Shoutcast {
        host: HOST.to_owned(),
        port: value(env_file, "SHOUTCAST_PORT")?.parse().ok()?,
        source_port: value(env_file, "SHOUTCAST_SOURCE_PORT")?.parse().ok()?,
        password: value(env_file, "SHOUTCAST_PASSWORD")?.to_owned(),
        admin_password: value(env_file, "SHOUTCAST_ADMIN_PASSWORD")?.to_owned(),
    })
}

fn answers(host: &str, port: u16) -> bool {
    host.parse().is_ok_and(|ip| {
        TcpStream::connect_timeout(&SocketAddr::new(ip, port), Duration::from_secs(1)).is_ok()
    })
}

#[cfg(test)]
mod tests {
    use super::{Icecast, Shoutcast, parse_icecast, parse_shoutcast, resolve};

    const ENV_FILE: &str = "COMPOSE_PROJECT_NAME=streamline-test-0123abcd\n\
                            ICECAST_PORT=41234\n\
                            SHOUTCAST_PORT=51234\n\
                            SHOUTCAST_SOURCE_PORT=51235\n\
                            ICECAST_SOURCE_PASSWORD=hackme\n\
                            ICECAST_URL=http://127.0.0.1:41234\n\
                            SHOUTCAST_PASSWORD=hackme\n\
                            SHOUTCAST_ADMIN_PASSWORD=hackmeadmin\n\
                            SHOUTCAST_URL=http://127.0.0.1:51234\n";

    #[test]
    fn reads_icecast_from_the_env_file() {
        assert_eq!(
            parse_icecast(ENV_FILE),
            Some(Icecast {
                host: "127.0.0.1".into(),
                port: 41234,
                source_password: "hackme".into(),
            })
        );
    }

    #[test]
    fn reads_shoutcast_from_the_env_file() {
        assert_eq!(
            parse_shoutcast(ENV_FILE),
            Some(Shoutcast {
                host: "127.0.0.1".into(),
                port: 51234,
                source_port: 51235,
                password: "hackme".into(),
                admin_password: "hackmeadmin".into(),
            })
        );
    }

    #[test]
    fn gives_a_server_that_answers() {
        assert_eq!(resolve("Icecast", Some(1), true, |_| true), Some(1));
    }

    #[test]
    fn skips_without_an_env_file() {
        assert_eq!(resolve("Icecast", None::<u8>, false, |_| true), None);
    }

    #[test]
    fn skips_when_the_server_does_not_answer() {
        assert_eq!(resolve("Icecast", Some(1), false, |_| false), None);
    }

    #[test]
    #[should_panic(expected = "pnpm test-servers:up")]
    fn fails_without_an_env_file_when_required() {
        resolve("Icecast", None::<u8>, true, |_| true);
    }

    #[test]
    #[should_panic(expected = "the Shoutcast test server is not up")]
    fn fails_when_the_server_does_not_answer_and_is_required() {
        resolve("Shoutcast", Some(1), true, |_| false);
    }
}
