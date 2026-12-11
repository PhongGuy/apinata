//! A local recording proxy: forwards HTTP traffic from clients on this machine to
//! their targets and keeps a redacted, capped record of each exchange for a HAR file.

mod authority;
mod forward;
mod guard;
mod har_file;
mod record;
mod redact;
mod server;
mod tunnel;
mod upstream;

#[cfg(test)]
mod testkit;

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crate::export::HarExchange;

// Every port a running capture listens on, as a multiset: a port bound twice stays listed until
// both registrations are dropped, so one capture stopping never unlists another's port.
static LISTENERS: std::sync::Mutex<Vec<u16>> = std::sync::Mutex::new(Vec::new());

/// One listing of a capture listener's port; dropping it removes that one listing.
#[derive(Debug)]
pub(crate) struct Registration {
    port: u16,
}

impl Drop for Registration {
    fn drop(&mut self) {
        let mut ports = LISTENERS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = ports.iter().position(|&p| p == self.port) {
            ports.swap_remove(i);
        }
    }
}

/// Lists `port` as a capture listener until the returned registration is dropped.
pub(crate) fn register_listener(port: u16) -> Registration {
    LISTENERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(port);
    Registration { port }
}

/// Whether a running capture in this process listens on `port`.
pub(crate) fn is_listener_port(port: u16) -> bool {
    LISTENERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&port)
}

/// The longest a capture may run before it stops by itself.
pub const MAX_CAPTURE_TIME: Duration = Duration::from_secs(60 * 60);

/// Where the proxy listens, where it forwards, and how much it records.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct CaptureOptions {
    ip: IpAddr,
    port: u16,
    allow_non_loopback: bool,
    upstream: Option<String>,
    insecure: bool,
    body_bytes: usize,
    max_entries: usize,
    max_bytes: usize,
    autosave: Option<PathBuf>,
    allow_hosts: Option<Vec<String>>,
    time_limit: Option<Duration>,
}

impl Default for CaptureOptions {
    fn default() -> Self {
        Self::new()
    }
}

impl CaptureOptions {
    /// Listens on 127.0.0.1:8888 as a forward proxy, verifies upstream certificates, and keeps
    /// up to 1 MiB of each body, 5000 exchanges and 64 MiB in all.
    pub fn new() -> Self {
        CaptureOptions {
            ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port: 8888,
            allow_non_loopback: false,
            upstream: None,
            insecure: false,
            body_bytes: 1024 * 1024,
            max_entries: 5000,
            max_bytes: 64 * 1024 * 1024,
            autosave: None,
            allow_hosts: None,
            time_limit: None,
        }
    }

    /// The address to bind.
    pub fn bind(mut self, ip: IpAddr) -> Self {
        self.ip = ip;
        self
    }

    /// The port to bind; 0 picks a free one.
    pub fn port(mut self, port: u16) -> Self {
        self.port = port;
        self
    }

    /// Permits binding an address that is not loopback.
    pub fn allow_non_loopback(mut self, allow: bool) -> Self {
        self.allow_non_loopback = allow;
        self
    }

    /// Runs as a reverse proxy in front of `url`, an `http` or `https` URL without userinfo,
    /// query or fragment; its path is put before every request path.
    pub fn upstream(mut self, url: impl Into<String>) -> Self {
        self.upstream = Some(url.into());
        self
    }

    /// Accepts any upstream TLS certificate.
    pub fn insecure(mut self, insecure: bool) -> Self {
        self.insecure = insecure;
        self
    }

    /// The most bytes of each request or response body kept in the record.
    pub fn body_bytes(mut self, n: usize) -> Self {
        self.body_bytes = n;
        self
    }

    /// The most exchanges recorded; later ones are still forwarded.
    pub fn max_entries(mut self, n: usize) -> Self {
        self.max_entries = n;
        self
    }

    /// The most bytes recorded in all; later exchanges are still forwarded.
    pub fn max_bytes(mut self, n: usize) -> Self {
        self.max_bytes = n;
        self
    }

    /// Rewrites the HAR at `path` every five seconds while exchanges keep arriving; the file
    /// is private and replaced atomically.
    pub fn autosave(mut self, path: impl Into<PathBuf>) -> Self {
        self.autosave = Some(path.into());
        self
    }

    /// Only these hosts may be reached (compared after `normalize_host`, any port); unset means
    /// no limit, empty refuses every target. Entries must pass `trust::normalize_bare_host`.
    pub fn allow_hosts(mut self, hosts: Vec<String>) -> Self {
        self.allow_hosts = Some(hosts);
        self
    }

    /// Stop by itself after `limit`, clamped to 1 s ..= [`MAX_CAPTURE_TIME`].
    pub fn time_limit(mut self, limit: Duration) -> Self {
        self.time_limit = Some(limit.clamp(Duration::from_secs(1), MAX_CAPTURE_TIME));
        self
    }
}

/// Something the proxy did, reported as it happens.
// Each event is built once and handed straight to the callback, so boxing the exchange saves
// nothing and costs callers a deref.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum CaptureEvent {
    /// An exchange was recorded.
    Exchange(CapturedExchange),
    /// A CONNECT tunnel closed.
    Tunnel {
        /// The `host:port` the client asked for.
        authority: String,
        /// Bytes the client sent through the tunnel.
        sent: u64,
        /// Bytes the client received through the tunnel.
        received: u64,
        /// How long the tunnel was open.
        duration: Duration,
    },
    /// A connection or request was refused without being forwarded.
    Refused {
        /// The client's address.
        peer: SocketAddr,
        /// Why, for a person to read.
        reason: String,
    },
    /// A recording cap was reached; fired once per cap.
    Limit(CaptureLimit),
    /// A periodic save of the HAR file failed; fired once until a later save succeeds.
    SaveFailed {
        /// Which file and why, for a person to read.
        reason: String,
    },
    /// The time limit stopped the proxy; fired once. The recording stays readable.
    Expired,
}

/// Which recording cap was reached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum CaptureLimit {
    /// The most exchanges.
    Entries,
    /// The most bytes in all.
    Bytes,
}

/// One recorded exchange, already redacted.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct CapturedExchange {
    /// The request and, when one came, the response.
    pub exchange: HarExchange,
    /// Why the exchange did not complete, when it did not.
    pub error: Option<String>,
}

/// Why the proxy could not start or write its record.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CaptureError {
    /// The bind address is not loopback and the caller did not allow it.
    #[error("refusing to bind a non-loopback address")]
    NonLoopbackBind,
    /// The listener could not be opened.
    #[error("{0}")]
    Bind(String),
    /// The reverse-proxy upstream is not a usable URL.
    #[error("{0}")]
    BadUpstream(String),
    /// An approved-host entry is not a bare host, or the reverse upstream is not on the list.
    #[error("{0}")]
    BadHosts(String),
    /// The HAR file could not be written.
    #[error("{0}")]
    Write(String),
}

/// A running proxy. Dropping it stops the proxy.
pub struct CaptureHandle {
    addr: SocketAddr,
    shared: Arc<server::Shared>,
    task: Option<tokio::task::JoinHandle<()>>,
    autosave: Option<tokio::task::JoinHandle<()>>,
    timer: Option<tokio::task::JoinHandle<()>>,
}

impl CaptureHandle {
    /// The address actually bound.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Every recorded exchange so far, redacted; works while running and after expiry.
    pub fn exchanges(&self) -> Vec<HarExchange> {
        self.shared.recorder.entries()
    }

    /// The same exchanges as one HAR document, the text `write_har` writes.
    pub fn har(&self) -> String {
        self.shared.recorder.har()
    }

    /// Writes every recorded exchange (never tunnels or refusals) as one HAR through
    /// `export::har_log`, atomically and with mode 0600 on unix. `Write` names the file and why.
    pub fn write_har(&self, path: &Path) -> Result<(), CaptureError> {
        har_file::save(&self.shared.recorder, path)
            .map_err(|e| CaptureError::Write(har_file::write_reason(path, &e)))
    }

    /// Stops the proxy and every open connection; the listener is closed when this returns.
    pub async fn stop(mut self) {
        self.halt().await;
    }

    /// Stops the proxy as [`CaptureHandle::stop`] does, then returns every recorded exchange
    /// (never tunnels or refusals) as one redacted HAR document, the text `write_har` writes.
    pub async fn finish(mut self) -> String {
        self.halt().await;
        self.shared.recorder.har()
    }

    /// Aborts the timer, the tunnels, the autosave and the accept task, waits for the timer and
    /// the accept task to end, and only then unlists the port, so it is never unlisted while open.
    async fn halt(&mut self) {
        if let Some(timer) = self.timer.take() {
            timer.abort();
            let _ = timer.await;
        }
        self.shared.abort_tunnels();
        if let Some(save) = self.autosave.take() {
            save.abort();
        }
        if let Some(task) = self.task.take() {
            task.abort();
            let _ = task.await;
        }
        self.shared.release_listener();
    }
}

impl Drop for CaptureHandle {
    fn drop(&mut self) {
        if let Some(timer) = self.timer.take() {
            timer.abort();
        }
        self.shared.release_listener();
        self.shared.abort_tunnels();
        if let Some(save) = self.autosave.take() {
            save.abort();
        }
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

/// Binds the listener and starts proxying; `on_event` hears every [`CaptureEvent`].
///
/// The loopback guard runs before anything else. Fails with [`CaptureError::NonLoopbackBind`],
/// [`CaptureError::Bind`], [`CaptureError::BadUpstream`] or [`CaptureError::BadHosts`].
pub async fn start(
    options: CaptureOptions,
    on_event: impl Fn(CaptureEvent) + Send + Sync + 'static,
) -> Result<CaptureHandle, CaptureError> {
    if !options.allow_non_loopback && !crate::trust::is_loopback(options.ip) {
        return Err(CaptureError::NonLoopbackBind);
    }
    let want = SocketAddr::new(options.ip, options.port);
    let listener = tokio::net::TcpListener::bind(want)
        .await
        .map_err(|e| CaptureError::Bind(format!("cannot listen on {want}: {e}")))?;
    let addr = listener
        .local_addr()
        .map_err(|e| CaptureError::Bind(format!("cannot listen on {want}: {e}")))?;

    let shared = Arc::new(server::Shared::new(&options, addr, Arc::new(on_event))?);
    *shared
        .registration
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(register_listener(addr.port()));
    let task = tokio::spawn(server::accept_loop(listener, Arc::clone(&shared)));
    let autosave = options.autosave.map(|path| {
        tokio::spawn(har_file::autosave(
            Arc::clone(&shared.recorder),
            path,
            Duration::from_secs(5),
        ))
    });
    let timer = options.time_limit.map(|limit| {
        tokio::spawn(expire_after(
            limit,
            Arc::clone(&shared),
            task.abort_handle(),
            autosave.as_ref().map(|save| save.abort_handle()),
        ))
    });
    Ok(CaptureHandle {
        addr,
        shared,
        task: Some(task),
        autosave,
        timer,
    })
}

/// Waits out the time limit, then ends the capture as `stop` does but keeps the recording, and
/// reports `Expired`. The port is unlisted only once the accept task, which owns the listener,
/// has been dropped. `stop` and drop abort this task, so a stopped capture never expires.
async fn expire_after(
    limit: Duration,
    shared: Arc<server::Shared>,
    accept: tokio::task::AbortHandle,
    autosave: Option<tokio::task::AbortHandle>,
) {
    tokio::time::sleep(limit).await;
    shared.abort_tunnels();
    if let Some(save) = autosave {
        save.abort();
    }
    accept.abort();
    // Abort only schedules the cancellation; give the runtime up to five seconds to drop it. A
    // listener still open then keeps its listing, failing closed, until `stop` or drop.
    for _ in 0..5000 {
        if accept.is_finished() {
            shared.release_listener();
            break;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    (shared.events)(CaptureEvent::Expired);
}

/// A size in whole bytes, or a whole number followed by `KiB`, `MiB` or `GiB`; the error is a
/// sentence fragment for a person.
pub fn parse_size(s: &str) -> Result<usize, String> {
    let (digits, unit) = [("KiB", 1usize << 10), ("MiB", 1 << 20), ("GiB", 1 << 30)]
        .into_iter()
        .find_map(|(suffix, unit)| s.strip_suffix(suffix).map(|rest| (rest, unit)))
        .unwrap_or((s, 1));
    // Digits only, so a sign, a space or a fraction is refused rather than parsed.
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err("expected a whole number of bytes, or one followed by KiB, MiB or GiB".into());
    }
    digits
        .parse::<usize>()
        .ok()
        .and_then(|n| n.checked_mul(unit))
        .ok_or_else(|| "too large".into())
}

#[cfg(test)]
mod limit_tests {
    use super::*;

    #[test]
    fn the_time_limit_is_clamped() {
        assert_eq!(
            CaptureOptions::new()
                .time_limit(Duration::from_secs(7200))
                .time_limit,
            Some(MAX_CAPTURE_TIME)
        );
        assert_eq!(
            CaptureOptions::new().time_limit(Duration::ZERO).time_limit,
            Some(Duration::from_secs(1))
        );
        assert_eq!(CaptureOptions::new().time_limit, None);
    }
}
