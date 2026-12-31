//! The reconnecting stream's logs never hold the password, against the Icecast test server from
//! `pnpm test-servers:up`: not when it goes live, not when the server refuses it, and not when it
//! retries. The test skips when the server is down, and fails when `STREAMLINE_TEST_SERVERS` is
//! `required`. It is the only test in its binary: tracing caches which callsites are enabled, and
//! tests that run beside this one make that racy.

use std::io;
use std::process;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use secrecy::SecretString;
use streamline_encode::{BitrateMode, Encoder, INPUT_SAMPLE_RATE, Mp3Codec, PcmFormat, StreamTags};
use streamline_stream::{IcecastConfig, StreamError, StreamState, stream_with_reconnect};
use tokio::sync::watch;
use tokio::time::{sleep, timeout};

use ports::ClosedPort;

#[path = "ports/mod.rs"]
mod ports;

const WRONG_PASSWORD: &str = "not-the-password-4321";
const STATUS_TIMEOUT: Duration = Duration::from_secs(15);

struct Capture(Arc<Mutex<Vec<u8>>>);

impl io::Write for Capture {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(buffer);
        Ok(buffer.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn icecast_config(port: u16, mount: &str, password: &str) -> IcecastConfig {
    IcecastConfig {
        host: "127.0.0.1".to_owned(),
        port,
        mount: mount.to_owned(),
        username: "source".to_owned(),
        password: SecretString::from(password),
        content_type: "audio/mpeg".to_owned(),
        stream_name: None,
        description: None,
        genre: None,
        url: None,
        public_listing: false,
        tls: false,
        bitrate_kbps: 128,
        sample_rate: INPUT_SAMPLE_RATE,
        channels: 2,
        #[cfg(debug_assertions)]
        connect_address: None,
    }
}

#[tokio::test]
async fn logs_never_hold_the_password_when_the_stream_goes_live_is_refused_or_retries() {
    let Some(icecast) = streamline_test_servers::icecast() else {
        return;
    };
    let logs = Arc::new(Mutex::new(Vec::new()));
    let writer = Arc::clone(&logs);
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(move || Capture(Arc::clone(&writer)))
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);
    let format = PcmFormat {
        sample_rate: INPUT_SAMPLE_RATE,
        channels: 2,
    };
    let codec = Mp3Codec::new(128, BitrateMode::Constant, format).unwrap();
    let (_encoder, _pcm_writer, mut reader) = Encoder::start(Box::new(codec), |_| {}).unwrap();
    let mount = format!("/qa02-logs-{}", process::id());

    let live = Arc::new(AtomicUsize::new(0));
    let counted_live = Arc::clone(&live);
    let source_password = icecast.source_password.clone();
    let config = icecast_config(icecast.port, &mount, &source_password);
    let titles = watch::channel(StreamTags::default()).1;
    let no_titles = titles.clone();
    let going_live = tokio::spawn(async move {
        stream_with_reconnect(&config, &mut reader, &no_titles, move |status| {
            if status.state == StreamState::Live {
                counted_live.fetch_add(1, Ordering::SeqCst);
            }
        })
        .await
    });
    timeout(STATUS_TIMEOUT, async {
        while live.load(Ordering::SeqCst) == 0 {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the stream went live");
    going_live.abort();
    let _ = going_live.await;

    let codec = Mp3Codec::new(128, BitrateMode::Constant, format).unwrap();
    let (_encoder, _pcm_writer, mut reader) = Encoder::start(Box::new(codec), |_| {}).unwrap();
    let refused = stream_with_reconnect(
        &icecast_config(icecast.port, &mount, WRONG_PASSWORD),
        &mut reader,
        &titles,
        |_| {},
    )
    .await;
    assert_eq!(refused, StreamError::Auth);

    let closed_port = ClosedPort::new().await;
    let retried = Arc::new(AtomicUsize::new(0));
    let counted_retried = Arc::clone(&retried);
    let retrying = tokio::spawn(async move {
        stream_with_reconnect(
            &icecast_config(closed_port.port, &mount, &source_password),
            &mut reader,
            &titles,
            move |status| {
                if status.state == StreamState::Reconnecting {
                    counted_retried.fetch_add(1, Ordering::SeqCst);
                }
            },
        )
        .await
    });
    timeout(STATUS_TIMEOUT, async {
        while retried.load(Ordering::SeqCst) == 0 {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the stream retried");
    retrying.abort();
    let _ = retrying.await;

    let logs = String::from_utf8(logs.lock().unwrap().clone()).unwrap();
    assert!(logs.contains("Icecast accepted the source"), "{logs}");
    assert!(logs.contains("cannot start the stream"), "{logs}");
    assert!(logs.contains("retrying the stream"), "{logs}");
    for password in [icecast.source_password.as_str(), WRONG_PASSWORD] {
        let basic_auth = STANDARD.encode(format!("source:{password}"));
        assert!(!logs.contains(password), "{logs}");
        assert!(!logs.contains(basic_auth.trim_end_matches('=')), "{logs}");
    }
}
