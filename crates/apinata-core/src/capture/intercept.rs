//! TLS termination for a CONNECT to a listed host: the capture's leaf for that host only, then
//! the decrypted stream served like any other proxy connection, bound to the CONNECT origin.

use std::io;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use hyper::upgrade::OnUpgrade;
use hyper_util::rt::TokioIo;
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use rustls::{AlertDescription, ServerConfig};
use tokio_rustls::TlsAcceptor;

use super::CaptureEvent;
use super::forward::Origin;
use super::server::{Activity, ConnSlot, Shared, serve_with};

// Hands the leaf for the CONNECT host only: a matching or missing SNI gets it, any other SNI
// gets none, which makes rustls send access_denied. It notes which happened, so a failed
// handshake can tell a client that saw the leaf from one refused before it.
#[derive(Debug)]
struct OneHost {
    host: String,
    leaf: Arc<CertifiedKey>,
    presented: AtomicBool,
    mismatch: Mutex<Option<String>>,
}

impl OneHost {
    fn new(host: String, leaf: Arc<CertifiedKey>) -> Self {
        Self {
            host,
            leaf,
            presented: AtomicBool::new(false),
            mismatch: Mutex::new(None),
        }
    }
}

impl ResolvesServerCert for OneHost {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        match hello.server_name() {
            Some(sni) if !sni.trim_end_matches('.').eq_ignore_ascii_case(&self.host) => {
                *self.mismatch.lock().unwrap_or_else(|e| e.into_inner()) = Some(sni.to_owned());
                None
            }
            _ => {
                self.presented.store(true, Ordering::Relaxed);
                Some(Arc::clone(&self.leaf))
            }
        }
    }
}

// How a failed handshake is reported: the client refused our leaf, we refused the client, or
// neither is known (a client that went away before anything was shown).
#[derive(Debug, PartialEq, Eq)]
enum Failure {
    Rejected,
    Refused(String),
    Silent,
}

// Our own refusals come first, since rustls may have resolved the leaf before it found no
// shared ALPN. Then a certificate alert from the client, then any failure after the leaf went
// out, which is how a client that pins or distrusts it usually just hangs up.
fn classify(err: &io::Error, presented: bool, mismatch: Option<&str>, authority: &str) -> Failure {
    let tls = err
        .get_ref()
        .and_then(|e| e.downcast_ref::<rustls::Error>());
    if matches!(tls, Some(rustls::Error::NoApplicationProtocol)) {
        return Failure::Refused("client offers only HTTP/2; capture decrypts HTTP/1.1".to_owned());
    }
    if let Some(sni) = mismatch {
        return Failure::Refused(format!(
            "TLS server name {sni} does not match the CONNECT target {authority}"
        ));
    }
    let cert_alert = matches!(
        tls,
        Some(rustls::Error::AlertReceived(
            AlertDescription::UnknownCA
                | AlertDescription::BadCertificate
                | AlertDescription::CertificateUnknown
                | AlertDescription::UnsupportedCertificate
        ))
    );
    if cert_alert || presented {
        Failure::Rejected
    } else {
        Failure::Silent
    }
}

/// After the 200 to a CONNECT for listed `origin`: TLS with the capture's leaf for
/// `origin.host`, then the decrypted stream served by `serve_with` bound to `origin`. Runs in
/// `shared.tunnels`, holding the request's `ConnSlot` and `Activity` (from `extensions`),
/// so `stop` aborts it and the idle cut applies; it ends at the intercept window, dropping the
/// leaf with it. `authority` names it in events.
pub(crate) fn spawn(
    shared: Arc<Shared>,
    extensions: &http::Extensions,
    client: OnUpgrade,
    origin: Origin,
    authority: String,
    peer: SocketAddr,
) {
    let slot = extensions.get::<ConnSlot>().cloned();
    let activity = extensions
        .get::<Activity>()
        .cloned()
        .unwrap_or_else(Activity::new);
    let idle = shared.limits.idle;
    let Some(stop_at) = shared.intercept.as_ref().map(|intercept| intercept.stop_at) else {
        return;
    };
    let held = Arc::clone(&shared);
    let work = async move {
        let Ok(upgraded) = client.await else {
            return;
        };
        let Some(intercept) = &shared.intercept else {
            return;
        };
        let leaf = match intercept.authority.leaf(&origin.host) {
            Ok(leaf) => leaf,
            Err(reason) => {
                (shared.events)(CaptureEvent::Refused { peer, reason });
                return;
            }
        };
        let resolver = Arc::new(OneHost::new(origin.host.clone(), leaf));
        let Ok(config) = server_config(Arc::clone(&resolver)) else {
            return;
        };
        // The upgraded stream still runs through the CONNECT connection's idle clock, so a
        // client that stalls mid-handshake is cut like any silent connection, and classified
        // like any other failure.
        let accept = TlsAcceptor::from(Arc::new(config)).accept(TokioIo::new(upgraded));
        let tls = tokio::select! {
            accepted = accept => accepted,
            () = activity.idle_for(idle) => Err(io::ErrorKind::TimedOut.into()),
        };
        let tls = match tls {
            Ok(tls) => tls,
            Err(err) => {
                let presented = resolver.presented.load(Ordering::Relaxed);
                let mismatch = resolver
                    .mismatch
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                match classify(&err, presented, mismatch.as_deref(), &authority) {
                    Failure::Rejected => {
                        (shared.events)(CaptureEvent::ClientRejectedCert { authority });
                    }
                    Failure::Refused(reason) => {
                        (shared.events)(CaptureEvent::Refused { peer, reason });
                    }
                    Failure::Silent => {}
                }
                return;
            }
        };
        (shared.events)(CaptureEvent::Intercepted { authority });
        serve_with(tls, peer, shared, slot, activity, Some(origin)).await;
    };
    // No decrypted connection outlives the window: this task ends at it, and a relay it upgraded
    // into ends there too, so the resolver and the leaf key go with them.
    let task = async move {
        tokio::select! {
            () = work => {}
            () = tokio::time::sleep_until(stop_at) => {}
        }
    };
    let mut tunnels = held.tunnels.lock().unwrap_or_else(|e| e.into_inner());
    // Finished tunnels are reaped here so a long capture does not pile them up.
    while tunnels.try_join_next().is_some() {}
    tunnels.spawn(task);
}

// One config per connection, so its resolver serves that connection's host alone. Only
// http/1.1 is offered: a client whose ALPN list lacks it is refused in the handshake.
fn server_config(resolver: Arc<OneHost>) -> Result<ServerConfig, rustls::Error> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_cert_resolver(resolver);
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::capture::CaptureOptions;
    use crate::capture::server::serve;
    use crate::capture::testkit::{Kit, kit};
    use futures_util::future::BoxFuture;
    use rustls::pki_types::pem::PemObject as _;
    use rustls::pki_types::{CertificateDer, ServerName};
    use std::time::Duration;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _, DuplexStream};
    use tokio::time::Instant;
    use tokio_rustls::client::TlsStream;

    // A capture intercepting a.test, which resolves to `upstream`, whose window closes 60 s
    // from now and whose idle cut is far enough away that only the window can end a connection.
    fn windowed(upstream: SocketAddr) -> Kit {
        kit(
            CaptureOptions::new()
                .intercept(vec!["a.test".into()])
                .insecure(true),
            move |s| {
                s.intercept.as_mut().expect("intercepting").stop_at =
                    Instant::now() + Duration::from_secs(60);
                s.limits.idle = Duration::from_secs(48 * 3600);
                s.resolve = Arc::new(
                    move |_: String, _: u16| -> BoxFuture<'static, io::Result<Vec<SocketAddr>>> {
                        Box::pin(async move { Ok(vec![upstream]) })
                    },
                );
            },
        )
    }

    // CONNECT a.test:443 through `serve` over a duplex, then TLS that trusts the capture CA.
    async fn decrypted(kit: &Kit) -> TlsStream<DuplexStream> {
        let intercept = kit.shared.intercept.as_ref().unwrap();
        let mut roots = rustls::RootCertStore::empty();
        for cert in CertificateDer::pem_slice_iter(intercept.authority.ca_pem().as_bytes()) {
            roots.add(cert.unwrap()).unwrap();
        }
        let (mut client, server) = tokio::io::duplex(1 << 16);
        tokio::spawn(serve(
            server,
            "127.0.0.1:4000".parse().unwrap(),
            Arc::clone(&kit.shared),
            None,
        ));
        client
            .write_all(b"CONNECT a.test:443 HTTP/1.1\r\nHost: a.test:443\r\n\r\n")
            .await
            .unwrap();
        let head = read_head(&mut client).await;
        assert!(head.starts_with(b"HTTP/1.1 200"), "{head:?}");
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let mut config = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        tokio_rustls::TlsConnector::from(Arc::new(config))
            .connect(ServerName::try_from("a.test").unwrap(), client)
            .await
            .expect("trusted")
    }

    async fn read_head<R: tokio::io::AsyncRead + Unpin>(r: &mut R) -> Vec<u8> {
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(r.read_u8().await.unwrap());
        }
        head
    }

    // Past the window the client must see the stream end, and once the authority retires no
    // connection may still hold the leaf's signing key.
    async fn assert_ended_and_key_released(
        kit: &Kit,
        signer: &Arc<dyn rustls::sign::SigningKey>,
        tls: &mut TlsStream<DuplexStream>,
    ) {
        let mut byte = [0u8; 1];
        let ended = tokio::time::timeout(Duration::from_secs(5), tls.read(&mut byte)).await;
        assert!(matches!(ended, Ok(Ok(0)) | Ok(Err(_))), "closed: {ended:?}");
        kit.shared.intercept.as_ref().unwrap().authority.retire();
        assert_eq!(
            Arc::strong_count(signer),
            1,
            "no connection holds the leaf key"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn an_open_connection_ends_and_lets_go_of_the_leaf_key_when_the_window_closes() {
        let kit = windowed("127.0.0.1:443".parse().unwrap());
        let intercept = kit.shared.intercept.as_ref().unwrap();
        let signer = Arc::clone(&intercept.authority.leaf("a.test").unwrap().key);
        let mut tls = decrypted(&kit).await;
        // Idle but open: nothing but the window may end it.
        tokio::time::sleep(Duration::from_secs(61)).await;
        assert_ended_and_key_released(&kit, &signer, &mut tls).await;
    }

    // An upstream on 127.0.0.1 with a throwaway certificate (the capture runs insecure) that
    // answers the first head with 101 and then echoes every byte.
    async fn websocket_upstream() -> SocketAddr {
        let generated = rcgen::generate_simple_self_signed(vec!["a.test".to_owned()]).unwrap();
        let key = rustls::pki_types::PrivateKeyDer::try_from(generated.signing_key.serialize_der())
            .unwrap();
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![generated.cert.der().clone()], key)
            .unwrap();
        let acceptor = TlsAcceptor::from(Arc::new(config));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let acceptor = acceptor.clone();
                tokio::spawn(async move {
                    let Ok(mut tls) = acceptor.accept(tcp).await else {
                        return;
                    };
                    read_head(&mut tls).await;
                    let switched = b"HTTP/1.1 101 Switching Protocols\r\nConnection: upgrade\r\nUpgrade: websocket\r\n\r\n";
                    if tls.write_all(switched).await.is_err() {
                        return;
                    }
                    let mut buf = [0u8; 64];
                    while let Ok(n) = tls.read(&mut buf).await {
                        if n == 0 || tls.write_all(&buf[..n]).await.is_err() {
                            return;
                        }
                    }
                });
            }
        });
        addr
    }

    // The upgrade runs on the real clock over real sockets; only the window step is paused,
    // so the clock cannot leap ahead while loopback I/O is in flight.
    #[tokio::test]
    async fn a_decrypted_websocket_ends_and_lets_go_of_the_leaf_key_when_the_window_closes() {
        let kit = windowed(websocket_upstream().await);
        let intercept = kit.shared.intercept.as_ref().unwrap();
        let signer = Arc::clone(&intercept.authority.leaf("a.test").unwrap().key);
        let mut tls = decrypted(&kit).await;
        tls.write_all(
            b"GET /chat HTTP/1.1\r\nHost: a.test\r\nConnection: upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n",
        )
        .await
        .unwrap();
        let head = read_head(&mut tls).await;
        assert!(head.starts_with(b"HTTP/1.1 101"), "{head:?}");
        tls.write_all(b"ping").await.unwrap();
        let mut echo = [0u8; 4];
        tls.read_exact(&mut echo).await.unwrap();
        assert_eq!(&echo, b"ping", "relayed before the window closes");
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(61)).await;
        assert_ended_and_key_released(&kit, &signer, &mut tls).await;
    }

    #[test]
    fn an_idle_cut_is_rejected_only_after_the_leaf_went_out() {
        let cut = io::Error::from(io::ErrorKind::TimedOut);
        assert_eq!(classify(&cut, true, None, "a.test:443"), Failure::Rejected);
        assert_eq!(classify(&cut, false, None, "a.test:443"), Failure::Silent);
    }

    #[test]
    fn a_missing_alpn_is_refused_even_after_the_leaf_resolved() {
        let err = io::Error::new(
            io::ErrorKind::InvalidData,
            rustls::Error::NoApplicationProtocol,
        );
        let got = classify(&err, true, None, "a.test:443");
        assert!(matches!(got, Failure::Refused(r) if r.contains("HTTP/2")));
    }
}
