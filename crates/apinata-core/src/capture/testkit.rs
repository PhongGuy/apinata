//! Capture unit-test helpers: a `Shared` built from options, and one in-memory connection
//! served from a chosen peer address.
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

use super::CaptureEvent;
use super::CaptureOptions;
use super::forward::Origin;
use super::server::{Activity, Shared, serve, serve_with};

pub(crate) struct Kit {
    pub(crate) shared: Arc<Shared>,
    events: Arc<Mutex<Vec<CaptureEvent>>>,
}

/// A `Shared` for `options`, nominally listening on 127.0.0.1:9, adjusted by `tune`.
pub(crate) fn kit(options: CaptureOptions, tune: impl FnOnce(&mut Shared)) -> Kit {
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&events);
    let local: SocketAddr = "127.0.0.1:9".parse().unwrap();
    let mut shared = Shared::new(
        &options,
        local,
        Arc::new(move |e: CaptureEvent| sink.lock().unwrap().push(e)),
    )
    .unwrap();
    tune(&mut shared);
    Kit {
        shared: Arc::new(shared),
        events,
    }
}

impl Kit {
    pub(crate) fn events(&self) -> Vec<CaptureEvent> {
        self.events.lock().unwrap().clone()
    }

    /// Serves one connection from `peer`, writes `request`, and returns all the proxy wrote
    /// before it closed the connection. Requests should carry `Connection: close`.
    pub(crate) async fn raw(&self, peer: &str, request: &str) -> String {
        let (client, server) = tokio::io::duplex(1 << 20);
        tokio::spawn(serve(
            server,
            peer.parse().unwrap(),
            Arc::clone(&self.shared),
            None,
        ));
        exchange(client, request).await
    }

    /// `raw`, on a connection already decrypted and bound to `origin`.
    pub(crate) async fn raw_intercepted(
        &self,
        peer: &str,
        origin: Origin,
        request: &str,
    ) -> String {
        let (client, server) = tokio::io::duplex(1 << 20);
        tokio::spawn(serve_with(
            server,
            peer.parse().unwrap(),
            Arc::clone(&self.shared),
            None,
            Activity::new(),
            Some(origin),
        ));
        exchange(client, request).await
    }
}

// Writes `request` and reads until the proxy closes the connection.
async fn exchange(mut client: tokio::io::DuplexStream, request: &str) -> String {
    // A refused peer drops its end at once, so this write may fail; the read tells.
    let _ = client.write_all(request.as_bytes()).await;
    let mut out = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), client.read_to_end(&mut out))
        .await
        .expect("the proxy closes the connection")
        .unwrap();
    String::from_utf8_lossy(&out).into_owned()
}
