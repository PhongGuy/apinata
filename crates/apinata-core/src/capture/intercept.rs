//! TLS termination for a CONNECT to a listed host: the capture's leaf for that host only, then
//! the decrypted stream served like any other proxy connection, bound to the CONNECT origin.

use std::net::SocketAddr;
use std::sync::Arc;

use hyper::upgrade::OnUpgrade;
use hyper_util::rt::TokioIo;
use rustls::ServerConfig;
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use tokio_rustls::TlsAcceptor;

use super::CaptureEvent;
use super::forward::Origin;
use super::server::{Activity, ConnSlot, Shared, serve_with};

// Hands the leaf for the CONNECT host only: a matching or missing SNI gets it, any other SNI
// gets none, which makes rustls send access_denied.
#[derive(Debug)]
struct OneHost {
    host: String,
    leaf: Arc<CertifiedKey>,
}

impl ResolvesServerCert for OneHost {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        match hello.server_name() {
            Some(sni) if !sni.trim_end_matches('.').eq_ignore_ascii_case(&self.host) => None,
            _ => Some(Arc::clone(&self.leaf)),
        }
    }
}

/// After the 200 to a CONNECT for listed `origin`: TLS with the capture's leaf for
/// `origin.host`, then the decrypted stream served by `serve_with` bound to `origin`. Runs in
/// `shared.tunnels`, holding the request's `ConnSlot` and `Activity` (from `extensions`),
/// so `stop` aborts it and the idle cut applies; `authority` names it in events.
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
    let held = Arc::clone(&shared);
    let task = async move {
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
        let resolver = Arc::new(OneHost {
            host: origin.host.clone(),
            leaf,
        });
        let Ok(config) = server_config(resolver) else {
            return;
        };
        // The upgraded stream still runs through the CONNECT connection's idle clock, so a
        // client that stalls mid-handshake is cut like any silent connection.
        let accept = TlsAcceptor::from(Arc::new(config)).accept(TokioIo::new(upgraded));
        let tls = tokio::select! {
            accepted = accept => accepted,
            () = activity.idle_for(idle) => return,
        };
        let Ok(tls) = tls else {
            return;
        };
        (shared.events)(CaptureEvent::Intercepted { authority });
        serve_with(tls, peer, shared, slot, activity, Some(origin)).await;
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
