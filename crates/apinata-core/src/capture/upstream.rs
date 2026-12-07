//! The proxy's client side: one connection, plain or TLS, carrying one request.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{Empty, Full};
use hyper::body::Incoming;
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

pub(crate) type BoxError = Box<dyn std::error::Error + Send + Sync>;
pub(crate) type Body = http_body_util::combinators::UnsyncBoxBody<Bytes, BoxError>;

/// A body with no bytes.
pub(crate) fn empty() -> Body {
    use http_body_util::BodyExt as _;
    Empty::new().map_err(|e| match e {}).boxed_unsync()
}

/// A body of exactly `bytes`.
pub(crate) fn full(bytes: impl Into<Bytes>) -> Body {
    use http_body_util::BodyExt as _;
    Full::new(bytes.into())
        .map_err(|e| match e {})
        .boxed_unsync()
}

/// Why a forwarded request did not get a response.
#[derive(Debug, thiserror::Error)]
pub(crate) enum UpstreamError {
    #[error("cannot connect: {0}")]
    Connect(String),
    #[error("TLS failed: {0}")]
    Tls(String),
    #[error("{0}")]
    Http(String),
}

/// Opens upstream connections, with TLS when built by [`Upstream::tls`].
#[derive(Clone)]
pub(crate) struct Upstream {
    tls: Option<TlsConnector>,
}

// Plain and TLS streams share one connection path once boxed behind this trait.
trait Io: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Io for T {}

impl Upstream {
    /// A client that speaks plain HTTP only.
    pub(crate) fn plain() -> Upstream {
        Upstream { tls: None }
    }

    /// A TLS client that verifies against the platform roots, or accepts any
    /// certificate when `insecure` is set.
    pub(crate) fn tls(insecure: bool) -> Result<Upstream, String> {
        let config = client_config(insecure).map_err(|e| e.to_string())?;
        Ok(Upstream {
            tls: Some(TlsConnector::from(Arc::new(config))),
        })
    }

    /// Connects to the first of `addrs` that accepts within [`CONNECT_TIMEOUT`]; with `tls_name`,
    /// wraps it in TLS for that name.
    pub(crate) async fn connect(
        &self,
        addrs: &[SocketAddr],
        tls_name: Option<&str>,
    ) -> Result<UpstreamConn, UpstreamError> {
        // TLS settings are checked before dialling, so a request that cannot be sent opens nothing.
        let tls = match tls_name {
            None => None,
            Some(name) => {
                let Some(connector) = &self.tls else {
                    return Err(UpstreamError::Tls("no TLS client configured".into()));
                };
                let server = ServerName::try_from(name.to_owned())
                    .map_err(|e| UpstreamError::Tls(e.to_string()))?;
                Some((connector, server))
            }
        };
        let tcp = connect_any(addrs).await?;
        let io: Box<dyn Io> = match tls {
            None => Box::new(tcp),
            Some((connector, server)) => {
                let stream = connector
                    .connect(server, tcp)
                    .await
                    .map_err(|e| UpstreamError::Tls(e.to_string()))?;
                Box::new(stream)
            }
        };
        let (send, conn) = hyper::client::conn::http1::Builder::new()
            .handshake(TokioIo::new(io))
            .await
            .map_err(|e| UpstreamError::Http(e.to_string()))?;
        // Driven with upgrades so a 101 answer can later become a raw tunnel.
        tokio::spawn(conn.with_upgrades());
        Ok(UpstreamConn { send })
    }
}

/// Dials each of `addrs` in order, each within [`CONNECT_TIMEOUT`], and returns the first that
/// accepts; the last error when none does.
pub(crate) async fn connect_any(addrs: &[SocketAddr]) -> Result<TcpStream, UpstreamError> {
    connect_any_with(addrs, CONNECT_TIMEOUT, TcpStream::connect).await
}

/// How long one upstream address may take to accept before the next is tried.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

// `connect_any` with the dialler and per-address deadline passed in, so a test can stand
// in an address that never answers.
async fn connect_any_with<F, Fut>(
    addrs: &[SocketAddr],
    per_address: Duration,
    dial: F,
) -> Result<TcpStream, UpstreamError>
where
    F: Fn(SocketAddr) -> Fut,
    Fut: std::future::Future<Output = std::io::Result<TcpStream>>,
{
    let mut last = None;
    for &addr in addrs {
        match tokio::time::timeout(per_address, dial(addr)).await {
            Ok(Ok(tcp)) => {
                let _ = tcp.set_nodelay(true);
                return Ok(tcp);
            }
            Ok(Err(e)) => last = Some(format!("{addr}: {e}")),
            Err(_) => last = Some(format!("{addr}: connect timed out")),
        }
    }
    Err(UpstreamError::Connect(
        last.unwrap_or_else(|| "no address to connect to".into()),
    ))
}

/// One open upstream connection, good for a single request.
pub(crate) struct UpstreamConn {
    send: hyper::client::conn::http1::SendRequest<Body>,
}

impl UpstreamConn {
    /// Sends `req` as given (URI, headers, body), adding nothing; one request per connection.
    pub(crate) async fn send(
        mut self,
        req: Request<Body>,
    ) -> Result<Response<Incoming>, UpstreamError> {
        self.send
            .ready()
            .await
            .map_err(|e| UpstreamError::Http(e.to_string()))?;
        self.send
            .send_request(req)
            .await
            .map_err(|e| UpstreamError::Http(e.to_string()))
    }
}

// An explicit provider, since the default builder panics when two providers are compiled in.
fn client_config(insecure: bool) -> Result<rustls::ClientConfig, rustls::Error> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let builder = rustls::ClientConfig::builder_with_provider(Arc::clone(&provider))
        .with_safe_default_protocol_versions()?;
    let builder = if insecure {
        builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(AnyCertificate(provider)))
    } else {
        rustls_platform_verifier::BuilderVerifierExt::with_platform_verifier(builder)?
    };
    let mut config = builder.with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(config)
}

// Accepts any certificate but still checks the handshake signatures with the provider.
#[derive(Debug)]
struct AnyCertificate(Arc<rustls::crypto::CryptoProvider>);

impl ServerCertVerifier for AnyCertificate {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::BodyExt as _;
    use hyper::Request;
    use rustls::pki_types::pem::PemObject as _;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};
    use std::io::Write as _;
    use std::net::SocketAddr;
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn gzip(data: &[u8]) -> Vec<u8> {
        let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(data).unwrap();
        enc.finish().unwrap()
    }

    // Bound for the whole process but never listening, so every connect is refused.
    fn closed_port() -> u16 {
        use socket2::{Domain, Socket, Type};
        let socket = Socket::new(Domain::IPV4, Type::STREAM, None).unwrap();
        socket
            .bind(&SocketAddr::from(([127, 0, 0, 1], 0)).into())
            .unwrap();
        let port = socket.local_addr().unwrap().as_socket().unwrap().port();
        std::mem::forget(socket);
        port
    }

    // HTTPS on 127.0.0.1 with the test PKI's server.pem, which no platform root signs.
    // Each connection gets one 200 `ok`.
    async fn tls_server() -> SocketAddr {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/network");
        let certs = CertificateDer::pem_file_iter(dir.join("server.pem"))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let key = PrivateKeyDer::from_pem_file(dir.join("server.key")).unwrap();
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let acceptor = acceptor.clone();
                tokio::spawn(async move {
                    let Ok(mut tls) = acceptor.accept(tcp).await else {
                        return;
                    };
                    let mut head = Vec::new();
                    let mut byte = [0u8; 1];
                    while !head.ends_with(b"\r\n\r\n") {
                        if tls.read(&mut byte).await.unwrap_or(0) == 0 {
                            return;
                        }
                        head.push(byte[0]);
                    }
                    let _ = tls
                        .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\nok")
                        .await;
                    let _ = tls.shutdown().await;
                });
            }
        });
        addr
    }

    #[tokio::test]
    async fn the_upstream_sees_only_the_given_headers_and_the_body_stays_encoded() {
        let server = MockServer::start().await;
        let packed = gzip(b"hello");
        Mock::given(method("POST"))
            .and(path("/a"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-encoding", "gzip")
                    .set_body_raw(packed.clone(), "text/plain"),
            )
            .mount(&server)
            .await;
        let conn = Upstream::plain()
            .connect(&[*server.address()], None)
            .await
            .unwrap();
        let req = Request::post("/a?x=1")
            .header("host", server.address().to_string())
            .header("x-one", "1")
            .header("content-length", "3")
            .body(full("abc"))
            .unwrap();
        let resp = conn.send(req).await.unwrap();
        assert_eq!(resp.status(), 200, "status");
        assert_eq!(
            resp.headers()["content-encoding"],
            "gzip",
            "the coding is kept"
        );
        let body = resp.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(
            body.as_ref(),
            packed.as_slice(),
            "the body is not decompressed"
        );
        let seen = server.received_requests().await.unwrap();
        let mut names: Vec<&str> = seen[0].headers.keys().map(|k| k.as_str()).collect();
        names.sort_unstable();
        assert_eq!(
            names,
            ["content-length", "host", "x-one"],
            "no header is added"
        );
        assert_eq!(seen[0].body, b"abc", "the body arrives");
        assert_eq!(seen[0].url.query(), Some("x=1"), "the query arrives");
    }

    #[tokio::test]
    async fn the_next_address_is_tried_when_one_refuses() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(204))
            .mount(&server)
            .await;
        let dead = SocketAddr::from(([127, 0, 0, 1], closed_port()));
        let conn = Upstream::plain()
            .connect(&[dead, *server.address()], None)
            .await
            .unwrap();
        let req = Request::get("/").header("host", "x").body(empty()).unwrap();
        assert_eq!(
            conn.send(req).await.unwrap().status(),
            204,
            "the live address answered"
        );
        let none = Upstream::plain()
            .connect(&[dead], None)
            .await
            .err()
            .expect("nothing accepts");
        assert!(matches!(none, UpstreamError::Connect(_)), "{none:?}");
    }

    #[tokio::test]
    async fn a_silent_address_is_given_up_after_the_per_address_timeout() {
        let server = MockServer::start().await;
        let live = *server.address();
        let silent = SocketAddr::from(([127, 0, 0, 1], closed_port()));
        // The silent address never completes; the live one is dialled for real.
        let dial = move |addr: SocketAddr| async move {
            if addr == silent {
                std::future::pending().await
            } else {
                TcpStream::connect(addr).await
            }
        };
        let deadline = Duration::from_millis(100);
        let outer = Duration::from_secs(5);
        let tcp = tokio::time::timeout(outer, connect_any_with(&[silent, live], deadline, dial))
            .await
            .expect("moved past the silent address")
            .unwrap();
        assert_eq!(tcp.peer_addr().unwrap(), live, "the live address answered");
        let err = tokio::time::timeout(outer, connect_any_with(&[silent], deadline, dial))
            .await
            .expect("gave up on the silent address")
            .expect_err("nothing accepts");
        assert!(
            matches!(&err, UpstreamError::Connect(m) if m.contains("timed out")),
            "{err:?}"
        );
    }

    #[tokio::test]
    async fn a_plain_upstream_refuses_tls_before_dialling() {
        let dead = SocketAddr::from(([127, 0, 0, 1], closed_port()));
        let err = Upstream::plain()
            .connect(&[dead], Some("localhost"))
            .await
            .err()
            .expect("no TLS configured");
        assert!(matches!(err, UpstreamError::Tls(_)), "{err:?}");
    }

    #[tokio::test]
    async fn verified_tls_refuses_a_certificate_no_platform_root_signs() {
        let addr = tls_server().await;
        let err = Upstream::tls(false)
            .unwrap()
            .connect(&[addr], Some("localhost"))
            .await
            .err()
            .expect("refused");
        assert!(matches!(err, UpstreamError::Tls(_)), "{err:?}");
    }

    #[tokio::test]
    async fn insecure_tls_accepts_it() {
        let addr = tls_server().await;
        let conn = Upstream::tls(true)
            .unwrap()
            .connect(&[addr], Some("localhost"))
            .await
            .unwrap();
        let req = Request::get("/")
            .header("host", "localhost")
            .body(empty())
            .unwrap();
        let resp = conn.send(req).await.unwrap();
        assert_eq!(resp.status(), 200, "status");
        let body = resp.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(body.as_ref(), b"ok", "body");
    }

    #[tokio::test]
    async fn a_plain_upstream_cannot_speak_tls() {
        let addr = tls_server().await;
        let err = Upstream::plain()
            .connect(&[addr], Some("localhost"))
            .await
            .err()
            .expect("no TLS configured");
        assert!(matches!(err, UpstreamError::Tls(_)), "{err:?}");
    }
}
