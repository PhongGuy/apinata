//! Shared by the capture tests: a proxy on 127.0.0.1 with its events, and clients.
#![allow(dead_code)] // each test file uses a different subset

use apinata_core::capture::{self, CaptureEvent, CaptureHandle, CaptureOptions, CapturedExchange};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// Every event the proxy fired, in order.
#[derive(Clone, Default)]
pub struct Events(Arc<Mutex<Vec<CaptureEvent>>>);

impl Events {
    pub fn all(&self) -> Vec<CaptureEvent> {
        self.0.lock().unwrap().clone()
    }

    /// Waits up to five seconds for `n` events that `pick` accepts and returns them.
    pub async fn wait(&self, n: usize, pick: impl Fn(&CaptureEvent) -> bool) -> Vec<CaptureEvent> {
        for _ in 0..500 {
            let hits: Vec<CaptureEvent> = self.all().into_iter().filter(|e| pick(e)).collect();
            if hits.len() >= n {
                return hits;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("waited for {n} events; have {:?}", self.all());
    }
}

pub struct Running {
    pub handle: CaptureHandle,
    pub events: Events,
}

impl Running {
    pub fn addr(&self) -> SocketAddr {
        self.handle.addr()
    }

    /// The first `n` recorded exchanges, waiting for them as `Events::wait` does.
    pub async fn recorded(&self, n: usize) -> Vec<CapturedExchange> {
        self.events
            .wait(n, |e| matches!(e, CaptureEvent::Exchange(_)))
            .await
            .into_iter()
            .filter_map(|e| match e {
                CaptureEvent::Exchange(x) => Some(x),
                _ => None,
            })
            .collect()
    }
}

/// A proxy for `options` on a free port, its events collected.
pub async fn run(options: CaptureOptions) -> Running {
    let events = Events::default();
    let sink = events.clone();
    let handle = capture::start(options.port(0), move |e| sink.0.lock().unwrap().push(e))
        .await
        .expect("starts");
    Running { handle, events }
}

fn builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .no_gzip()
        .no_brotli()
        .no_zstd()
        .no_deflate()
        .timeout(Duration::from_secs(20))
}

/// A client that sends everything through the proxy and never decodes bodies.
pub fn proxied(r: &Running) -> reqwest::Client {
    let proxy = reqwest::Proxy::all(format!("http://{}", r.addr())).unwrap();
    builder().proxy(proxy).build().unwrap()
}

/// A client that never uses a proxy and never decodes bodies.
pub fn direct() -> reqwest::Client {
    builder().no_proxy().build().unwrap()
}

/// Writes `request` to `addr` as is and returns all bytes until the server closes.
pub async fn raw(addr: SocketAddr, request: &str) -> String {
    let mut tcp = TcpStream::connect(addr).await.unwrap();
    tcp.write_all(request.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), tcp.read_to_end(&mut out))
        .await
        .expect("the server closes")
        .unwrap();
    String::from_utf8_lossy(&out).into_owned()
}
