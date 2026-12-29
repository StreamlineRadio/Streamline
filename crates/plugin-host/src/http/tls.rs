//! The encryption of a connection, as `crates/stream` has it for the streams of the app: with rustls,
//! and the certificates that the system trusts.

use std::io;
use std::sync::Arc;
#[cfg(any(test, feature = "test-hooks"))]
use std::sync::OnceLock;

use rustls::ClientConfig;
use rustls::crypto::{CryptoProvider, aws_lc_rs};
#[cfg(any(test, feature = "test-hooks"))]
use rustls::pki_types::CertificateDer;
use rustls::pki_types::{DnsName, ServerName};
use rustls_platform_verifier::Verifier;
use tokio::net::TcpStream;
use tokio::runtime::Handle;
use tokio::sync::oneshot;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use url::Host;

use super::{causes, failed};
use crate::file_calls::PluginCalls;
use crate::host_api::streamline::host::http::{ErrorKind, HttpError};
use crate::wasi::OpenPlace;

/// Agrees with the server on the encryption, and checks its certificate.
///
/// rustls asks the system about the certificate while it does the handshake. Windows and macOS can wait
/// for the network then, up to 10 seconds or without a limit. So this has a thread, as a file call.
/// Nothing stops such a check, and until it is over the connection stays open, with its place.
pub(super) async fn encrypt(
    calls: &PluginCalls,
    host: Host,
    socket: TcpStream,
    place: OpenPlace,
) -> io::Result<(TlsStream<TcpStream>, OpenPlace)> {
    let name = match host {
        Host::Domain(name) => DnsName::try_from(name)
            .map(ServerName::DnsName)
            .map_err(io::Error::other)?,
        Host::Ipv4(address) => ServerName::IpAddress(address.into()),
        Host::Ipv6(address) => ServerName::IpAddress(address.into()),
    };
    let tasks = Handle::current();
    // When nobody waits for this any more, `_wanted` is gone and the handshake ends.
    let (_wanted, unwanted) = oneshot::channel::<()>();
    let handshake = move || {
        let connector = TlsConnector::from(Arc::new(config().map_err(io::Error::other)?));
        tasks.block_on(async {
            tokio::select! {
                socket = connector.connect(name, socket) => Ok((socket?, place)),
                _ = unwanted => Err(io::ErrorKind::Interrupted.into()),
            }
        })
    };
    calls.run(handshake).await
}

fn config() -> Result<ClientConfig, rustls::Error> {
    let provider = Arc::new(aws_lc_rs::default_provider());
    let verifier = verifier(Arc::clone(&provider))?;
    // `dangerous` only means that it isn't the verifier of rustls itself. This one checks as much.
    Ok(ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth())
}

fn verifier(provider: Arc<CryptoProvider>) -> Result<Verifier, rustls::Error> {
    #[cfg(any(test, feature = "test-hooks"))]
    if let Some(root) = TEST_ROOT.get() {
        return Verifier::new_with_extra_roots([root.clone()], provider);
    }
    Verifier::new(provider)
}

pub(super) fn explain(server: &str, err: &io::Error) -> HttpError {
    let why = causes(err);
    let cause = err.get_ref().and_then(|inner| inner.downcast_ref());
    match cause {
        Some(rustls::Error::InvalidCertificate(_)) => {
            let reason = format!("the certificate of {server} can't be trusted: {why}");
            failed(ErrorKind::Insecure, reason)
        }
        Some(_) => {
            let reason = format!("{server} doesn't do HTTPS as it should: {why}");
            failed(ErrorKind::Insecure, reason)
        }
        None => {
            let reason = format!("can't agree on the encryption with {server}: {why}");
            failed(ErrorKind::BrokenOff, reason)
        }
    }
}

#[cfg(any(test, feature = "test-hooks"))]
static TEST_ROOT: OnceLock<CertificateDer<'static>> = OnceLock::new();

/// Has every request in this process trust the certificates of this authority too.
#[cfg(any(test, feature = "test-hooks"))]
pub(crate) fn trust(root: CertificateDer<'static>) {
    TEST_ROOT.set(root).expect("there is one for all tests");
}
