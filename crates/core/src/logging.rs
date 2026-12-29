//! Logging: a daily rotated file under the app paths, plus the console in debug builds. Every
//! line goes through the redaction layer before it's written, on the log writer's own thread.
//!
//! Real-time threads never log. They count what happened and another thread reports it.

use std::borrow::Cow;
use std::cell::Cell;
use std::cmp::Reverse;
use std::error::Error;
use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::sync::{Mutex, PoisonError};

use secrecy::{ExposeSecret, SecretString};
use tracing::{Event, Subscriber};
use tracing_appender::non_blocking::WorkerGuard;
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::layer::{Context, Layer, SubscriberExt};
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, fmt};

const REDACTED: &str = "[REDACTED]";
const KEPT_LOG_FILES: usize = 14;

static SECRETS: Mutex<Vec<SecretString>> = Mutex::new(Vec::new());

thread_local! {
    static REALTIME_THREAD: Cell<bool> = const { Cell::new(false) };
}

/// Flushes the log writers when dropped. Keep it until the app exits.
pub struct LogGuard {
    _writers: Vec<WorkerGuard>,
}

/// Installs the global logger. `RUST_LOG` overrides the default levels.
pub fn init(log_dir: &Path) -> Result<LogGuard, Box<dyn Error>> {
    let (subscriber, guard) = build(log_dir, cfg!(debug_assertions))?;
    subscriber.try_init()?;
    Ok(guard)
}

/// From now on, this secret's value is masked in every log line, also where a `Debug` field
/// escapes it.
pub fn register_secret(secret: &SecretString) {
    let value = secret.expose_secret();
    let debug_form = format!("{value:?}");
    let escaped = &debug_form[1..debug_form.len() - 1];
    let mut secrets = SECRETS.lock().unwrap_or_else(PoisonError::into_inner);
    for form in [value, escaped] {
        if !secrets.iter().any(|known| known.expose_secret() == form) {
            secrets.push(SecretString::from(form));
        }
    }
    // Longest first: masking a shorter secret first would leave the rest of a longer one that
    // starts with it.
    secrets.sort_by_key(|known| Reverse(known.expose_secret().len()));
}

/// Debug builds panic when this thread logs anything.
pub fn mark_realtime_thread() {
    REALTIME_THREAD.set(true);
}

pub fn is_realtime_thread() -> bool {
    REALTIME_THREAD.get()
}

fn build(
    log_dir: &Path,
    console: bool,
) -> Result<(impl Subscriber + Send + Sync, LogGuard), Box<dyn Error>> {
    let default_level = if cfg!(debug_assertions) {
        "info,streamline=debug"
    } else {
        "info"
    };
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default_level));

    fs::create_dir_all(log_dir)?;
    let file_appender = RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix("streamline")
        .filename_suffix("log")
        .max_log_files(KEPT_LOG_FILES)
        .build(log_dir)?;
    let (file_writer, file_guard) = tracing_appender::non_blocking(Redacting(file_appender));
    let mut writer_guards = vec![file_guard];

    let console_layer = console.then(|| {
        let (console_writer, console_guard) =
            tracing_appender::non_blocking(Redacting(io::stderr()));
        writer_guards.push(console_guard);
        fmt::layer().with_writer(console_writer)
    });

    let subscriber = tracing_subscriber::registry()
        .with(filter)
        .with(RealtimeGuard)
        .with(fmt::layer().with_ansi(false).with_writer(file_writer))
        .with(console_layer);
    Ok((
        subscriber,
        LogGuard {
            _writers: writer_guards,
        },
    ))
}

/// Masks registered secrets and the password in any `scheme://user:password@host` URL. Every line of
/// the log gets this. It is only needed before text is cut, which can leave half a secret.
pub fn redact(line: &str) -> Cow<'_, str> {
    let mut redacted = Cow::Borrowed(line);
    for secret in SECRETS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
    {
        let value = secret.expose_secret();
        if !value.is_empty() && redacted.contains(value) {
            redacted = Cow::Owned(redacted.replace(value, REDACTED));
        }
    }
    match mask_url_passwords(&redacted) {
        Some(masked) => Cow::Owned(masked),
        None => redacted,
    }
}

/// `None` when no URL in the text carries a password.
fn mask_url_passwords(text: &str) -> Option<String> {
    let mut masked = String::new();
    let mut copied_up_to = 0;
    let mut search_from = 0;
    while let Some(offset) = text[search_from..].find("://") {
        let authority_start = search_from + offset + "://".len();
        let authority_end = text[authority_start..]
            .find(|character: char| {
                matches!(character, '/' | '?' | '#' | '"' | '\'' | '<' | '>')
                    || character.is_whitespace()
            })
            .map_or(text.len(), |length| authority_start + length);
        let authority = &text[authority_start..authority_end];
        if let Some(at) = authority.rfind('@')
            && let Some(colon) = authority[..at].find(':')
        {
            let password_start = authority_start + colon + 1;
            masked.push_str(&text[copied_up_to..password_start]);
            masked.push_str(REDACTED);
            copied_up_to = authority_start + at;
        }
        search_from = authority_end;
    }
    (copied_up_to > 0).then(|| masked + &text[copied_up_to..])
}

struct Redacting<W>(W);

impl<W: Write> Write for Redacting<W> {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let line = String::from_utf8_lossy(buffer);
        self.0.write_all(redact(&line).as_bytes())?;
        Ok(buffer.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

struct RealtimeGuard;

impl<S: Subscriber> Layer<S> for RealtimeGuard {
    fn on_event(&self, _event: &Event<'_>, _context: Context<'_, S>) {
        debug_assert!(
            !is_realtime_thread(),
            "a real-time thread logged; count the event instead"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_the_password_in_a_url() {
        assert_eq!(
            redact("connecting to icecast://source:pa55word@localhost:8000/live"),
            "connecting to icecast://source:[REDACTED]@localhost:8000/live"
        );
        assert_eq!(
            redact(r#"url: "http://:pa55word@host/mount""#),
            r#"url: "http://:[REDACTED]@host/mount""#
        );
        assert_eq!(
            redact("a=https://user:one@a.example b=http://user:two@b.example/x?y#z"),
            "a=https://user:[REDACTED]@a.example b=http://user:[REDACTED]@b.example/x?y#z"
        );
    }

    #[test]
    fn leaves_urls_without_a_password_alone() {
        let line = "http://user@host:8000/live?listen=1#top http://host:8000/a@b no url here";
        assert!(matches!(redact(line), Cow::Borrowed(_)));
    }

    #[test]
    fn masks_registered_secrets() {
        register_secret(&SecretString::from("registered-s3cret"));
        assert_eq!(
            redact("server said: bad password registered-s3cret (registered-s3cret)"),
            "server said: bad password [REDACTED] ([REDACTED])"
        );
    }

    #[test]
    fn masks_registered_secrets_in_their_debug_escaped_form() {
        let value = r#"it's "quoted" \ done"#;
        register_secret(&SecretString::from(value));
        assert_eq!(
            redact(&format!("reply={value:?} raw={value}")),
            r#"reply="[REDACTED]" raw=[REDACTED]"#
        );
    }

    #[test]
    fn registering_the_same_secret_again_adds_nothing() {
        let value = r#"reconnecting-"s3cret""#;
        let count_known = || {
            SECRETS
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
                .filter(|known| known.expose_secret().contains("reconnecting-"))
                .count()
        };
        register_secret(&SecretString::from(value));
        let after_first = count_known();
        register_secret(&SecretString::from(value));
        assert_eq!(count_known(), after_first);
    }

    #[test]
    fn a_secret_that_starts_with_another_is_masked_whole() {
        register_secret(&SecretString::from("hackme-prefix"));
        register_secret(&SecretString::from("hackme-prefix-and-more"));
        assert_eq!(
            redact("first hackme-prefix-and-more, then hackme-prefix"),
            "first [REDACTED], then [REDACTED]"
        );
    }

    #[test]
    fn an_empty_secret_masks_nothing() {
        register_secret(&SecretString::from(""));
        assert_eq!(redact("nothing to hide"), "nothing to hide");
    }

    #[test]
    fn no_password_reaches_the_log_file() {
        let log_dir = tempfile::tempdir().unwrap();
        let (subscriber, guard) = build(log_dir.path(), false).unwrap();
        let password = SecretString::from("hackme-in-the-log");
        register_secret(&password);
        let escaped_password = SecretString::from(r#"hackme"with\escapes"#);
        register_secret(&escaped_password);

        tracing::subscriber::with_default(subscriber, || {
            tracing::info!(?password, "encoder config");
            tracing::info!(
                url = "icecast://source:hackme-in-the-url@localhost:8000/live",
                "stream connecting"
            );
            tracing::error!(
                "stream failed: server rejected {}",
                password.expose_secret()
            );
            tracing::warn!(reply = escaped_password.expose_secret(), "server reply");
            tracing::info!(
                url = format!(
                    "icecast://source:{}@localhost:8000/live",
                    escaped_password.expose_secret()
                ),
                "stream reconnecting"
            );
        });
        drop(guard);

        let log_files: Vec<_> = fs::read_dir(log_dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(log_files.len(), 1);
        let file_name = log_files[0].file_name().unwrap().to_string_lossy();
        assert!(file_name.starts_with("streamline.") && file_name.ends_with(".log"));
        let contents = fs::read_to_string(&log_files[0]).unwrap();
        assert!(contents.contains("encoder config"));
        assert!(contents.contains("stream connecting"));
        assert!(contents.contains("stream failed"));
        assert!(contents.contains("server reply"));
        assert!(contents.contains("stream reconnecting"));
        assert!(!contents.contains("hackme"), "{contents}");
    }

    #[test]
    #[cfg(debug_assertions)]
    fn a_realtime_thread_that_logs_panics_in_debug_builds() {
        use std::thread;

        let logged_from_realtime = thread::spawn(|| {
            let subscriber = tracing_subscriber::registry().with(RealtimeGuard);
            tracing::subscriber::with_default(subscriber, || {
                mark_realtime_thread();
                tracing::info!("from the render thread");
            });
        })
        .join();
        assert!(logged_from_realtime.is_err());

        let logged_from_normal = thread::spawn(|| {
            let subscriber = tracing_subscriber::registry().with(RealtimeGuard);
            tracing::subscriber::with_default(subscriber, || tracing::info!("from a worker"));
        })
        .join();
        assert!(logged_from_normal.is_ok());
    }
}
