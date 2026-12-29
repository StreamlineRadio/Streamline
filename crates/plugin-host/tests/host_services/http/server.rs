//! A server on this computer that answers what a test says, with encryption or without.

use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, LazyLock};
use std::thread;

use rcgen::{
    BasicConstraints, CertificateParams, DnType, IsCa, Issuer, KeyPair, KeyUsagePurpose,
    date_time_ymd,
};
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use streamline_plugin_host::test_hooks::trust;

/// Gets a request, as it came, and answers it. The connection closes when it returns.
pub type Serve = Box<dyn Fn(&str, &mut Client) + Send + Sync>;

pub struct Server {
    scheme: &'static str,
    address: String,
}

#[derive(Clone, Copy)]
pub enum Certificate {
    /// For `127.0.0.1` and `localhost`.
    Good,
    /// From an authority that nobody trusts.
    OfNobody,
    ForAnotherName,
    Expired,
}

/// The other side of a connection.
pub struct Client {
    stream: Box<dyn Stream>,
}

trait Stream: Read + Write + Send {
    /// Says that this is all.
    fn finish(&mut self) {}
}

impl Stream for TcpStream {}

impl Stream for StreamOwned<ServerConnection, TcpStream> {
    fn finish(&mut self) {
        self.conn.send_close_notify();
        let _ = self.flush();
    }
}

struct Authority {
    params: CertificateParams,
    key: KeyPair,
}

impl Authority {
    fn new() -> Self {
        let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign];
        let name = &mut params.distinguished_name;
        name.push(DnType::CommonName, "Streamline test authority");
        let key = KeyPair::generate().unwrap();
        Authority { params, key }
    }
}

/// The one that the app trusts in these tests.
static AUTHORITY: LazyLock<Authority> = LazyLock::new(|| {
    let authority = Authority::new();
    let root = authority.params.self_signed(&authority.key).unwrap();
    trust(root.der().clone());
    authority
});

fn encryption(certificate: Certificate) -> ServerConfig {
    let names = match certificate {
        Certificate::ForAnotherName => vec!["radio.example".to_owned()],
        _ => vec!["127.0.0.1".to_owned(), "localhost".to_owned()],
    };
    let mut params = CertificateParams::new(names).unwrap();
    if let Certificate::Expired = certificate {
        params.not_before = date_time_ymd(2020, 1, 1);
        params.not_after = date_time_ymd(2021, 1, 1);
    }
    let nobody = Authority::new();
    let authority = match certificate {
        Certificate::OfNobody => &nobody,
        _ => &*AUTHORITY,
    };
    let key = KeyPair::generate().unwrap();
    let issuer = Issuer::from_params(&authority.params, &authority.key);
    let signed = params.signed_by(&key, &issuer).unwrap();
    let key = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(key.serialize_der()));
    ServerConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![signed.der().clone()], key)
        .unwrap()
}

impl Server {
    pub fn http(serve: impl Fn(&str, &mut Client) + Send + Sync + 'static) -> Self {
        Self::start("http", Self::answers(serve), |socket| Box::new(socket))
    }

    pub fn https(
        certificate: Certificate,
        serve: impl Fn(&str, &mut Client) + Send + Sync + 'static,
    ) -> Self {
        let config = Arc::new(encryption(certificate));
        Self::start("https", Self::answers(serve), move |socket| {
            let connection = ServerConnection::new(Arc::clone(&config)).unwrap();
            Box::new(StreamOwned::new(connection, socket))
        })
    }

    /// Doesn't read a request first.
    pub fn raw(talk: impl Fn(&mut Client) + Send + Sync + 'static) -> Self {
        Self::start("http", talk, |socket| Box::new(socket))
    }

    /// A client that goes away before its request is whole gets no answer.
    fn answers(serve: impl Fn(&str, &mut Client)) -> impl Fn(&mut Client) {
        move |client| {
            if let Ok(request) = client.request() {
                serve(&request, client);
            }
        }
    }

    fn start(
        scheme: &'static str,
        talk: impl Fn(&mut Client) + Send + Sync + 'static,
        stream: impl Fn(TcpStream) -> Box<dyn Stream> + Send + 'static,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let talk = Arc::new(talk);
        thread::spawn(move || {
            for socket in listener.incoming() {
                let stream = stream(socket.unwrap());
                let talk = Arc::clone(&talk);
                thread::spawn(move || {
                    let mut client = Client { stream };
                    talk(&mut client);
                    client.stream.finish();
                });
            }
        });
        Server { scheme, address }
    }

    /// Without a slash at the end.
    pub fn url(&self) -> String {
        format!("{}://{}", self.scheme, self.address)
    }

    /// The name and the port.
    pub fn address(&self) -> String {
        self.address.clone()
    }
}

impl Client {
    /// The start of the request, and nothing of its body. An answer before this isn't HTTP.
    pub fn head(&mut self) -> io::Result<String> {
        let mut head = Vec::new();
        let mut byte = [0];
        while !head.ends_with(b"\r\n\r\n") {
            self.stream.read_exact(&mut byte)?;
            head.push(byte[0]);
        }
        Ok(String::from_utf8(head).unwrap())
    }

    /// The head of the request and its body.
    fn request(&mut self) -> io::Result<String> {
        let mut request = self.head()?;
        let length = header(&request, "content-length");
        let length = length.first().map_or(0, |length| length.parse().unwrap());
        let mut body = vec![0; length];
        self.stream.read_exact(&mut body)?;
        request.push_str(&String::from_utf8(body).unwrap());
        Ok(request)
    }

    pub fn send(&mut self, text: &str) {
        self.send_bytes(text.as_bytes());
    }

    /// The other side may be gone already, and then this does nothing.
    pub fn send_bytes(&mut self, bytes: &[u8]) {
        let _ = self.stream.write_all(bytes);
        let _ = self.stream.flush();
    }

    /// Fails when the other side is gone.
    pub fn try_send(&mut self, text: &str) -> io::Result<()> {
        self.stream.write_all(text.as_bytes())?;
        self.stream.flush()
    }

    /// Closes the connection without saying that this is all.
    pub fn send_and_cut_off(&mut self, text: &str) {
        self.send(text);
        self.stream = Box::new(Gone);
    }

    pub fn wait_until_gone(&mut self) {
        let mut rest = [0; 1024];
        while matches!(self.stream.read(&mut rest), Ok(1..)) {}
    }
}

/// In the place of a connection that is closed.
struct Gone;

impl Read for Gone {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        Ok(0)
    }
}

impl Write for Gone {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(io::ErrorKind::NotConnected.into())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Stream for Gone {}

/// A whole answer with this text.
pub fn page(text: &str) -> String {
    let length = text.len();
    format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n\r\n{text}")
}

/// All values of a header, in a request as it came.
pub fn header<'a>(request: &'a str, name: &str) -> Vec<&'a str> {
    let head = request.split("\r\n\r\n").next().unwrap();
    head.lines()
        .filter_map(|line| line.split_once(": "))
        .filter(|(other, _)| other.eq_ignore_ascii_case(name))
        .map(|(_, value)| value)
        .collect()
}
