//! A TLS acceptor with a certificate from a throwaway authority, shared by the test binaries that
//! need a server speaking TLS.

use std::sync::Arc;

use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, IsCa, Issuer, KeyPair,
    KeyUsagePurpose, date_time_ymd,
};
use rustls::ServerConfig;
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio_rustls::TlsAcceptor;

/// What is wrong with the certificate a server presents, if anything.
#[derive(Clone, Copy)]
pub enum Certificate {
    Valid,
    Expired,
    /// Valid, but for another host name than the one the tests connect to.
    ForAnotherName,
}

/// An acceptor, and the DER of the authority that signed its certificate. A client that trusts the
/// authority accepts the certificate unless it is expired or for another name.
pub struct TlsServer {
    pub acceptor: TlsAcceptor,
    pub root: Vec<u8>,
}

impl TlsServer {
    /// The certificate is for `127.0.0.1`, which is where the tests connect.
    pub fn new(certificate: Certificate) -> Self {
        let mut authority_params = CertificateParams::new(Vec::<String>::new()).unwrap();
        authority_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        authority_params.key_usages = vec![KeyUsagePurpose::KeyCertSign];
        authority_params.distinguished_name = common_name("Streamline test authority");
        let authority_key = KeyPair::generate().unwrap();
        let authority = authority_params.self_signed(&authority_key).unwrap();

        let name = match certificate {
            Certificate::ForAnotherName => "radio.example",
            Certificate::Valid | Certificate::Expired => "127.0.0.1",
        };
        let mut server_params = CertificateParams::new(vec![name.to_owned()]).unwrap();
        server_params.distinguished_name = common_name("Streamline test server");
        if matches!(certificate, Certificate::Expired) {
            server_params.not_before = date_time_ymd(2020, 1, 1);
            server_params.not_after = date_time_ymd(2021, 1, 1);
        }
        let server_key = KeyPair::generate().unwrap();
        let issuer = Issuer::from_params(&authority_params, &authority_key);
        let server_certificate = server_params.signed_by(&server_key, &issuer).unwrap();

        let config = ServerConfig::builder_with_provider(crypto_provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(server_certificate.der().to_vec())],
                PrivateKeyDer::from(PrivatePkcs8KeyDer::from(server_key.serialize_der())),
            )
            .unwrap();
        Self {
            acceptor: TlsAcceptor::from(Arc::new(config)),
            root: authority.der().to_vec(),
        }
    }
}

fn common_name(name: &str) -> DistinguishedName {
    let mut distinguished_name = DistinguishedName::new();
    distinguished_name.push(DnType::CommonName, name);
    distinguished_name
}

#[expect(deprecated, reason = "the client under test uses the same provider")]
fn crypto_provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}
