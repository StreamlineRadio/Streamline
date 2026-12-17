//! A server with a certificate that takes long to check, for the tests of the source connection and
//! of the title updates.
//!
//! The tests run on a paused clock and move it with `tokio::time::advance`. It only jumps by itself
//! when every task is waiting and no check is running, so they wait with [`until`].

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, ServerConfig, SignatureScheme};
use secrecy::SecretString;
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

use crate::IcecastConfig;
use crate::icecast::crypto_provider;

/// Stands in for a platform verifier that waits for revocation data: each check blocks its thread
/// until the test answers it, and then refuses the certificate. A check gives up after 30 s of real
/// time, so a test that can't answer fails instead of hanging.
#[derive(Debug)]
pub struct WaitingVerifier {
    checks: Arc<AtomicUsize>,
    answers: Mutex<mpsc::Receiver<Answer>>,
}

#[derive(Debug)]
enum Answer {
    Refuse,
    Panic,
}

/// The test's end of a [`WaitingVerifier`].
pub struct Checks {
    started: Arc<AtomicUsize>,
    answer: mpsc::Sender<Answer>,
}

impl WaitingVerifier {
    pub fn new() -> (Arc<Self>, Checks) {
        let checks = Arc::new(AtomicUsize::new(0));
        let (answer, answers) = mpsc::channel();
        let verifier = Arc::new(Self {
            checks: Arc::clone(&checks),
            answers: Mutex::new(answers),
        });
        let checks = Checks {
            started: checks,
            answer,
        };
        (verifier, checks)
    }
}

impl Checks {
    /// How many checks have started. Each one has a thread of its own.
    pub fn started(&self) -> usize {
        self.started.load(Ordering::Acquire)
    }

    /// Lets one check refuse its certificate. Fails when the verifier is gone.
    pub fn answer(&self) {
        self.answer
            .send(Answer::Refuse)
            .expect("a check is still waiting");
    }

    /// Lets one check panic.
    pub fn panic(&self) {
        self.answer
            .send(Answer::Panic)
            .expect("a check is still waiting");
    }
}

impl ServerCertVerifier for WaitingVerifier {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        self.checks.fetch_add(1, Ordering::AcqRel);
        let answer = self
            .answers
            .lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(30));
        if let Ok(Answer::Panic) = answer {
            panic!("the test lets this check panic");
        }
        Err(rustls::CertificateError::Revoked.into())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _certificate: &CertificateDer<'_>,
        _signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        unreachable!("the certificate is refused first")
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _certificate: &CertificateDer<'_>,
        _signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        unreachable!("the certificate is refused first")
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        crypto_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// Presents a certificate of its own making.
pub fn acceptor() -> TlsAcceptor {
    let certified = rcgen::generate_simple_self_signed(["127.0.0.1".to_owned()]).unwrap();
    let key = PrivatePkcs8KeyDer::from(certified.signing_key.serialize_der());
    let server_config = ServerConfig::builder_with_provider(crypto_provider())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![certified.cert.der().clone()], PrivateKeyDer::from(key))
        .unwrap();
    TlsAcceptor::from(Arc::new(server_config))
}

/// Starts the TLS handshake on every connection.
pub struct Server {
    pub icecast_config: IcecastConfig,
    connections: Arc<AtomicUsize>,
}

impl Server {
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let connections = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&connections);
        let acceptor = acceptor();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                counted.fetch_add(1, Ordering::AcqRel);
                tokio::spawn(acceptor.accept(socket));
            }
        });
        Self {
            icecast_config: icecast_config(port),
            connections,
        }
    }

    pub fn connections(&self) -> usize {
        self.connections.load(Ordering::Acquire)
    }
}

fn icecast_config(port: u16) -> IcecastConfig {
    IcecastConfig {
        host: "127.0.0.1".to_owned(),
        port,
        tls: true,
        mount: "/live".to_owned(),
        username: "source".to_owned(),
        password: SecretString::from("password"),
        content_type: "audio/mpeg".to_owned(),
        stream_name: None,
        description: None,
        genre: None,
        url: None,
        public_listing: false,
        bitrate_kbps: 128,
        sample_rate: 44_100,
        channels: 2,
        #[cfg(debug_assertions)]
        connect_address: None,
    }
}

/// Waits until `condition` holds, without moving the clock: the task stays runnable. It gives up
/// after 10 s of real time.
pub async fn until(what: &str, mut condition: impl FnMut() -> bool) {
    let started = Instant::now();
    while !condition() {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "timed out waiting for {what}"
        );
        tokio::task::yield_now().await;
    }
}

/// Gives the sockets and tasks some real time to finish what they were doing.
pub async fn settle() {
    thread::sleep(Duration::from_millis(10));
    for _ in 0..200 {
        tokio::task::yield_now().await;
    }
}
