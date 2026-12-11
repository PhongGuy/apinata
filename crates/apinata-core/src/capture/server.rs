//! The proxy's listener: the accept loop with its connection cap, the client guard, the
//! idle cut, and the first routing of each request.

use std::convert::Infallible;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use futures_util::future::BoxFuture;
use hyper::body::Incoming;
use hyper::header::HOST;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpListener;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinSet;
use tokio::time::Instant;
use url::{Host, Url};

use super::forward::{self, Misfit, Origin, Target};
use super::guard::is_local_client;
use super::record::Recorder;
use super::tunnel;
use super::upstream::{Body, Upstream, full};
use super::{CaptureError, CaptureEvent, CaptureOptions};

pub(crate) type Events = Arc<dyn Fn(CaptureEvent) + Send + Sync>;

/// Resolves a host name and port to the addresses the forwarder may dial.
pub(crate) type Resolve =
    Arc<dyn Fn(String, u16) -> BoxFuture<'static, io::Result<Vec<SocketAddr>>> + Send + Sync>;

fn system_resolver() -> Resolve {
    Arc::new(
        |host: String, port: u16| -> BoxFuture<'static, io::Result<Vec<SocketAddr>>> {
            Box::pin(async move {
                Ok(tokio::net::lookup_host((host.as_str(), port))
                    .await?
                    .collect())
            })
        },
    )
}

/// How many connections, how long a silence and how large a request head the proxy allows.
pub(crate) struct Limits {
    pub(crate) max_conns: usize,
    pub(crate) idle: Duration,
    pub(crate) head_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_conns: 64,
            idle: Duration::from_secs(60),
            head_bytes: 64 * 1024,
        }
    }
}

/// The reverse-proxy target, split once from the upstream URL.
pub(crate) struct Reverse {
    pub(crate) https: bool,
    /// The host to resolve or connect to, without IPv6 brackets.
    pub(crate) host: String,
    pub(crate) port: u16,
    /// The upstream path without a trailing slash, put before every request path.
    pub(crate) base_path: String,
    /// The `Host` header value.
    pub(crate) authority: String,
    /// `scheme://authority`.
    pub(crate) origin: String,
}

/// HTTPS interception state: the listed hosts, the per-capture CA, and when its keys go.
pub(crate) struct Intercept {
    /// Normalised and deduplicated.
    pub(crate) hosts: Vec<String>,
    pub(crate) authority: super::authority::Authority,
    /// Construction plus 22 hours; the keys are dropped then even if the capture still runs.
    pub(crate) stop_at: Instant,
}

/// How long the CA keys may live, inside the 24-hour validity of the certificates they sign.
pub(crate) const INTERCEPT_WINDOW: Duration = Duration::from_secs(22 * 3600);

/// Everything a connection needs, shared across tasks.
pub(crate) struct Shared {
    pub(crate) local: SocketAddr,
    pub(crate) reverse: Option<Reverse>,
    pub(crate) client: Upstream,
    pub(crate) limits: Limits,
    pub(crate) events: Events,
    pub(crate) resolve: Resolve,
    pub(crate) recorder: Arc<Recorder>,
    /// The normalised hosts a target must be one of; `None` sets no limit.
    pub(crate) allow_hosts: Option<Vec<String>>,
    /// Upgraded connections, which outlive their accept-loop task; `stop` aborts them.
    pub(crate) tunnels: std::sync::Mutex<JoinSet<()>>,
    /// The listing of the bound port as a capture listener; whichever ends the capture takes it.
    pub(crate) registration: std::sync::Mutex<Option<crate::capture::Registration>>,
    /// Set when the intercept list is non-empty; `None` keeps every tunnel blind.
    pub(crate) intercept: Option<Intercept>,
}

impl Shared {
    /// Parses the reverse upstream and the intercept list, makes the CA when intercepting, and
    /// builds a TLS client for an https upstream or for interception.
    pub(crate) fn new(
        options: &CaptureOptions,
        local: SocketAddr,
        events: Events,
    ) -> Result<Shared, CaptureError> {
        let reverse = options
            .upstream
            .as_deref()
            .map(parse_upstream)
            .transpose()?;
        let allow_hosts = options
            .allow_hosts
            .as_deref()
            .map(|hosts| approved_hosts(hosts, reverse.as_ref()))
            .transpose()?;
        let hosts = intercept_hosts(&options.intercept, options.upstream.is_some())?;
        let intercept = if hosts.is_empty() {
            None
        } else {
            let authority =
                super::authority::Authority::new(&hosts, time::OffsetDateTime::now_utc())
                    .map_err(CaptureError::Intercept)?;
            Some(Intercept {
                hosts,
                authority,
                stop_at: Instant::now() + INTERCEPT_WINDOW,
            })
        };
        let client = match &reverse {
            Some(r) if r.https => Upstream::tls(options.insecure)
                .map_err(|e| CaptureError::BadUpstream(format!("cannot set up TLS: {e}")))?,
            _ if intercept.is_some() => Upstream::tls(options.insecure)
                .map_err(|e| CaptureError::Intercept(format!("cannot set up TLS: {e}")))?,
            _ => Upstream::plain(),
        };
        let recorder = Arc::new(Recorder::new(
            options.body_bytes,
            options.max_entries,
            options.max_bytes,
            Arc::clone(&events),
        ));
        Ok(Shared {
            local,
            reverse,
            client,
            limits: Limits::default(),
            events,
            resolve: system_resolver(),
            recorder,
            allow_hosts,
            tunnels: std::sync::Mutex::new(JoinSet::new()),
            registration: std::sync::Mutex::new(None),
            intercept,
        })
    }

    /// Drops the CA keys when intercepting; the public PEM and pin stay readable.
    pub(crate) fn retire_intercept(&self) {
        if let Some(intercept) = &self.intercept {
            intercept.authority.retire();
        }
    }

    /// Unlists the bound port, once, whether `stop` or a drop gets here first.
    pub(crate) fn release_listener(&self) {
        drop(
            self.registration
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take(),
        );
    }

    /// Ends every upgraded connection.
    pub(crate) fn abort_tunnels(&self) {
        self.tunnels
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .abort_all();
    }
}

/// Normalises each approved-host entry, refusing one that is not a bare host, and refuses a
/// reverse upstream the list does not hold, since every request would then be refused.
fn approved_hosts(
    hosts: &[String],
    reverse: Option<&Reverse>,
) -> Result<Vec<String>, CaptureError> {
    let list = hosts
        .iter()
        .map(|entry| {
            crate::trust::normalize_bare_host(entry).ok_or_else(|| {
                CaptureError::BadHosts(format!("{entry:?} is not a bare host name or address"))
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    if let Some(reverse) = reverse
        && !is_approved(&list, &reverse.host)
    {
        return Err(CaptureError::BadHosts(format!(
            "the upstream host {} is not an approved host for this capture",
            reverse.host
        )));
    }
    Ok(list)
}

/// Normalised intercept hosts, or `CaptureError::Intercept` naming the bad entry. Only DNS
/// names pass: an IP literal, a port, a path or a wildcard is refused, as is any list given
/// together with a reverse `upstream`. Duplicates are dropped.
pub(crate) fn intercept_hosts(
    entries: &[String],
    upstream: bool,
) -> Result<Vec<String>, CaptureError> {
    if upstream && !entries.is_empty() {
        return Err(CaptureError::Intercept(
            "interception works only as a forward proxy; drop the upstream".into(),
        ));
    }
    let mut hosts: Vec<String> = Vec::new();
    for entry in entries {
        let host = crate::trust::normalize_bare_host(entry)
            .filter(|h| h.parse::<std::net::IpAddr>().is_err())
            .filter(|h| !h.contains([':', '/', '[']))
            .ok_or_else(|| {
                CaptureError::Intercept(format!("{entry:?} is not a DNS host name to intercept"))
            })?;
        if !hosts.contains(&host) {
            hosts.push(host);
        }
    }
    Ok(hosts)
}

/// Whether `host` (bracketless, as a target carries it) normalises to an entry of `list`.
pub(crate) fn is_approved(list: &[String], host: &str) -> bool {
    crate::trust::normalize_host(host).is_some_and(|host| list.contains(&host))
}

// Only a plain origin is accepted: anything the proxy would have to drop or guess at
// (credentials, a query, a fragment) is refused up front.
fn parse_upstream(raw: &str) -> Result<Reverse, CaptureError> {
    // The URL is echoed without its userinfo, so a refused password never reaches the terminal.
    let shown = crate::redact_url(raw);
    let bad = |why: &str| CaptureError::BadUpstream(format!("bad upstream {shown:?}: {why}"));
    let url = Url::parse(raw).map_err(|e| bad(&e.to_string()))?;
    let https = match url.scheme() {
        "http" => false,
        "https" => true,
        _ => return Err(bad("the scheme must be http or https")),
    };
    if !url.username().is_empty() || url.password().is_some() {
        return Err(bad("it must not carry a user name or password"));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(bad("it must not have a query or fragment"));
    }
    let (Some(host), Some(host_str), Some(port)) =
        (url.host(), url.host_str(), url.port_or_known_default())
    else {
        return Err(bad("it has no host"));
    };
    // An unspecified address would be dialled as this machine, so name it as the loop it is.
    let unspecified = match &host {
        Host::Ipv4(v4) => v4.is_unspecified(),
        Host::Ipv6(v6) => {
            v6.is_unspecified() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_unspecified())
        }
        Host::Domain(_) => false,
    };
    if unspecified {
        return Err(bad("the host is an unspecified address; name a real host"));
    }
    let host = match host {
        Host::Ipv6(v6) => v6.to_string(),
        other => other.to_string(),
    };
    let authority = match url.port() {
        Some(p) => format!("{host_str}:{p}"),
        None => host_str.to_string(),
    };
    Ok(Reverse {
        https,
        host,
        port,
        base_path: url.path().trim_end_matches('/').to_string(),
        origin: format!("{}://{authority}", url.scheme()),
        authority,
    })
}

/// A connection's place under the cap; a clone keeps the place while it lives.
#[derive(Clone)]
pub(crate) struct ConnSlot {
    _permit: Arc<OwnedSemaphorePermit>,
}

/// Accepts while a slot of `limits.max_conns` is free; every connection runs in a JoinSet
/// owned here, so aborting the task closes the listener and every connection together.
pub(crate) async fn accept_loop(listener: TcpListener, shared: Arc<Shared>) {
    let slots = Arc::new(Semaphore::new(shared.limits.max_conns));
    let mut conns = JoinSet::new();
    loop {
        // A slot is taken before accepting, so connections past the cap wait in the backlog.
        let next = async {
            let slot = Arc::clone(&slots).acquire_owned().await;
            (slot, listener.accept().await)
        };
        tokio::select! {
            (slot, accepted) = next => {
                let (Ok(slot), Ok((stream, peer))) = (slot, accepted) else {
                    // A failed accept (e.g. fd exhaustion) is transient; back off briefly.
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    continue;
                };
                let _ = stream.set_nodelay(true);
                let slot = ConnSlot {
                    _permit: Arc::new(slot),
                };
                conns.spawn(serve(stream, peer, Arc::clone(&shared), Some(slot)));
            }
            // Reap finished connections; a panicked one is ignored and the loop goes on.
            Some(_) = conns.join_next(), if !conns.is_empty() => {}
        }
    }
}

/// Serves one connection: a client that is not local gets a `Refused` event and no bytes;
/// otherwise hyper http1 with upgrades, dropped after `limits.idle` without I/O.
/// `slot` and the connection's [`Activity`] ride in every request's extensions, so an
/// upgraded tunnel keeps its slot and its clock until it ends.
pub(crate) async fn serve<I>(io: I, peer: SocketAddr, shared: Arc<Shared>, slot: Option<ConnSlot>)
where
    I: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    serve_with(io, peer, shared, slot, Activity::new(), None).await;
}

/// `serve`, for a stream that already has a connection slot and idle clock, optionally bound
/// to an intercept `origin` (then `route` takes only requests for that origin).
pub(crate) async fn serve_with<I>(
    io: I,
    peer: SocketAddr,
    shared: Arc<Shared>,
    slot: Option<ConnSlot>,
    activity: Activity,
    origin: Option<Origin>,
) where
    I: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    if !is_local_client(peer.ip()) {
        (shared.events)(CaptureEvent::Refused {
            peer,
            reason: format!(
                "{} is neither on this machine nor on a private network",
                peer.ip().to_canonical()
            ),
        });
        return;
    }
    let io = TokioIo::new(IdleIo::new(io, activity.clone()));
    let idle = shared.limits.idle;
    let head_bytes = shared.limits.head_bytes;
    let clock = activity.clone();
    // A decrypted connection carries the intercept window to any relay it upgrades into.
    let window = origin
        .as_ref()
        .and(shared.intercept.as_ref())
        .map(|intercept| WindowEnd(intercept.stop_at));
    let service = hyper::service::service_fn(move |mut req: Request<Incoming>| {
        req.extensions_mut().insert(clock.clone());
        if let Some(window) = window {
            req.extensions_mut().insert(window);
        }
        if let Some(slot) = &slot {
            req.extensions_mut().insert(slot.clone());
        }
        let shared = Arc::clone(&shared);
        let origin = origin.clone();
        async move { Ok::<_, Infallible>(route(shared, req, peer, origin.as_ref()).await) }
    });
    // `max_buf_size` alone only bounds a head still arriving; `max_header_size` also
    // refuses one that came whole in a single read.
    let conn = hyper::server::conn::http1::Builder::new()
        .max_buf_size(head_bytes)
        .max_header_size(head_bytes)
        .serve_connection(io, service)
        .with_upgrades();
    // Dropping the connection future drops the socket, which is the idle cut.
    tokio::select! {
        _ = conn => {}
        () = activity.idle_for(idle) => {}
    }
}

// Forward mode takes absolute-form `http://` and authority-form CONNECT, reverse mode
// origin-form only; anything else learns how this proxy is meant to be used. A decrypted
// connection takes only requests for the authority it was opened to.
async fn route(
    shared: Arc<Shared>,
    req: Request<Incoming>,
    peer: SocketAddr,
    origin: Option<&Origin>,
) -> Response<Body> {
    if let Some(origin) = origin {
        // A `Host` that is not text cannot name this origin, so it stands in as a mismatch.
        let host = req
            .headers()
            .get(HOST)
            .map(|v| v.to_str().unwrap_or("\u{fffd}"));
        let fit = if req.method() == Method::CONNECT {
            Err(Misfit::Form)
        } else {
            Target::intercepted(origin, req.uri(), host)
        };
        return match fit {
            Ok(target) => forward::forward(req, target, peer, shared).await,
            Err(Misfit::Form) => text(
                StatusCode::BAD_REQUEST,
                format!(
                    "This connection is decrypted for https://{}:{}; send only requests \
                     for that origin on it.\n",
                    origin.host, origin.port
                ),
            ),
            Err(Misfit::Authority(reason)) => {
                forward::denied(forward::Denied::Refused(reason), peer, &shared)
            }
        };
    }
    let connect = req.method() == Method::CONNECT;
    let absolute = !connect && req.uri().scheme().is_some();
    let origin_form = !connect && !absolute && req.uri().path().starts_with('/');
    let forward_target = match &shared.reverse {
        None if absolute => Target::absolute(req.uri()),
        Some(reverse) if origin_form => {
            let pq = req.uri().path_and_query().map_or("/", |p| p.as_str());
            Some(Target::reverse(reverse, pq))
        }
        _ => None,
    };
    if let Some(target) = forward_target {
        return forward::forward(req, target, peer, shared).await;
    }
    match &shared.reverse {
        None if connect => tunnel::connect(req, peer, shared).await,
        None => text(
            StatusCode::BAD_REQUEST,
            format!(
                "This is a recording proxy. Set http://{} as the client's HTTP proxy \
                 and send http:// or https:// URLs through it.\n",
                shared.local
            ),
        ),
        Some(reverse) => text(
            StatusCode::BAD_REQUEST,
            format!(
                "This proxy forwards to {}. Send requests straight to http://{} \
                 as you would to that server, not through it as a proxy.\n",
                reverse.origin, shared.local
            ),
        ),
    }
}

pub(crate) fn text(status: StatusCode, body: String) -> Response<Body> {
    let mut response = Response::new(full(body));
    *response.status_mut() = status;
    response.headers_mut().insert(
        hyper::header::CONTENT_TYPE,
        hyper::header::HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    response
}

/// When the intercept window closes, on a request of a decrypted connection: anything that
/// connection becomes must end by then.
#[derive(Clone, Copy)]
pub(crate) struct WindowEnd(pub(crate) Instant);

/// The last-I/O clock of one connection, shared by its socket and any tunnel it becomes.
#[derive(Clone)]
pub(crate) struct Activity {
    start: Instant,
    /// Milliseconds from `start` to the last byte moved.
    last: Arc<AtomicU64>,
}

impl Activity {
    pub(crate) fn new() -> Self {
        Activity {
            start: Instant::now(),
            last: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Marks I/O now.
    pub(crate) fn touch(&self) {
        let ms = u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.last.fetch_max(ms, Ordering::Relaxed);
    }

    /// Returns once `limit` has passed without I/O.
    pub(crate) async fn idle_for(&self, limit: Duration) {
        loop {
            let last = self.start + Duration::from_millis(self.last.load(Ordering::Relaxed));
            let deadline = last + limit;
            if Instant::now() >= deadline {
                return;
            }
            tokio::time::sleep_until(deadline).await;
        }
    }
}

/// A passthrough stream that touches its [`Activity`] whenever bytes move.
pub(crate) struct IdleIo<I> {
    io: I,
    activity: Activity,
}

impl<I> IdleIo<I> {
    pub(crate) fn new(io: I, activity: Activity) -> Self {
        IdleIo { io, activity }
    }
}

impl<I: AsyncRead + Unpin> AsyncRead for IdleIo<I> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let polled = Pin::new(&mut self.io).poll_read(cx, buf);
        if matches!(polled, Poll::Ready(Ok(()))) && buf.filled().len() > before {
            self.activity.touch();
        }
        polled
    }
}

impl<I: AsyncWrite + Unpin> AsyncWrite for IdleIo<I> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let polled = Pin::new(&mut self.io).poll_write(cx, buf);
        if matches!(polled, Poll::Ready(Ok(n)) if n > 0) {
            self.activity.touch();
        }
        polled
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let polled = Pin::new(&mut self.io).poll_write_vectored(cx, bufs);
        if matches!(polled, Poll::Ready(Ok(n)) if n > 0) {
            self.activity.touch();
        }
        polled
    }

    fn is_write_vectored(&self) -> bool {
        self.io.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::forward::Origin;
    use crate::capture::testkit::kit;
    use crate::capture::upstream::UpstreamError;
    use crate::capture::{CaptureEvent, CaptureOptions};
    use std::time::Duration;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::time::Instant;

    #[tokio::test]
    async fn a_decrypted_connection_refuses_connect_and_plain_http() {
        let kit = kit(CaptureOptions::new(), |_| {});
        for request in [
            "CONNECT b.test:443 HTTP/1.1\r\nHost: b.test:443\r\nConnection: close\r\n\r\n",
            "GET http://a.test/ HTTP/1.1\r\nHost: a.test\r\nConnection: close\r\n\r\n",
        ] {
            let origin = Origin {
                host: "a.test".into(),
                port: 443,
            };
            let reply = kit.raw_intercepted("127.0.0.1:4000", origin, request).await;
            assert!(reply.starts_with("HTTP/1.1 400"), "{reply}");
        }
        assert!(kit.events().is_empty(), "{:?}", kit.events());
    }

    #[tokio::test]
    async fn a_host_for_another_authority_gets_403_and_refused() {
        let kit = kit(CaptureOptions::new(), |_| {});
        let origin = Origin {
            host: "a.test".into(),
            port: 443,
        };
        let request = "GET / HTTP/1.1\r\nHost: b.test\r\nConnection: close\r\n\r\n";
        let reply = kit.raw_intercepted("127.0.0.1:4000", origin, request).await;
        assert!(reply.starts_with("HTTP/1.1 403"), "{reply}");
        let events = kit.events();
        assert!(
            matches!(&events[..], [CaptureEvent::Refused { reason, .. }] if reason.contains("b.test")),
            "{events:?}"
        );
    }

    #[tokio::test]
    async fn an_absolute_uri_for_the_origin_with_another_host_header_is_refused() {
        let kit = kit(CaptureOptions::new(), |_| {});
        let origin = Origin {
            host: "a.test".into(),
            port: 443,
        };
        let request = "GET https://a.test/ HTTP/1.1\r\nHost: b.test\r\nConnection: close\r\n\r\n";
        let reply = kit.raw_intercepted("127.0.0.1:4000", origin, request).await;
        assert!(reply.starts_with("HTTP/1.1 403"), "{reply}");
        let events = kit.events();
        assert!(
            matches!(&events[..], [CaptureEvent::Refused { reason, .. }] if reason.contains("b.test")),
            "{events:?}"
        );
    }

    #[tokio::test]
    async fn a_listed_host_is_refused_once_the_window_closes() {
        let kit = kit(
            CaptureOptions::new().intercept(vec!["a.test".into()]),
            |s| {
                s.intercept.as_mut().expect("intercepting").stop_at = Instant::now();
            },
        );
        let connect =
            "CONNECT a.test:443 HTTP/1.1\r\nHost: a.test:443\r\nConnection: close\r\n\r\n";
        let reply = kit.raw("127.0.0.1:4000", connect).await;
        assert!(reply.starts_with("HTTP/1.1 403"), "{reply}");
        let events = kit.events();
        assert!(
            matches!(&events[..], [CaptureEvent::Refused { reason, .. }] if reason.contains("a.test")),
            "{events:?}"
        );
        assert!(
            kit.shared
                .intercept
                .as_ref()
                .unwrap()
                .authority
                .is_retired(),
            "both keys dropped"
        );
    }

    #[tokio::test]
    async fn intercepting_gives_forward_mode_a_tls_client() {
        let dead = TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap()
            .local_addr()
            .unwrap();
        let plain = kit(CaptureOptions::new(), |_| {});
        let err = plain
            .shared
            .client
            .connect(&[dead], Some("a.test"))
            .await
            .err()
            .expect("no TLS");
        assert!(matches!(err, UpstreamError::Tls(_)), "{err:?}");
        let tls = kit(
            CaptureOptions::new().intercept(vec!["a.test".into()]),
            |_| {},
        );
        let err = tls
            .shared
            .client
            .connect(&[dead], Some("a.test"))
            .await
            .err()
            .expect("dead");
        assert!(
            matches!(err, UpstreamError::Connect(_)),
            "TLS is configured: {err:?}"
        );
        let err = tls
            .shared
            .client
            .connect(&[dead], None)
            .await
            .err()
            .expect("dead");
        assert!(
            matches!(err, UpstreamError::Connect(_)),
            "plain http still dials: {err:?}"
        );
    }

    #[test]
    fn interception_stops_22_hours_after_the_start() {
        let tuned = kit(
            CaptureOptions::new().intercept(vec!["A.test".into(), "a.test".into()]),
            |_| {},
        );
        let intercept = tuned.shared.intercept.as_ref().expect("intercepting");
        assert_eq!(intercept.hosts, ["a.test"], "normalised and deduplicated");
        let left = intercept.stop_at - Instant::now();
        assert!(left <= Duration::from_secs(22 * 3600), "{left:?}");
        assert!(left > Duration::from_secs(22 * 3600 - 60), "{left:?}");
        assert!(
            kit(CaptureOptions::new(), |_| {})
                .shared
                .intercept
                .is_none(),
            "no list, no intercept"
        );
    }

    const ORIGIN_FORM: &str = "GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n";

    #[tokio::test]
    async fn a_public_client_is_refused_without_an_answer() {
        for peer in ["8.8.8.8:4000", "[::ffff:8.8.8.8]:4000"] {
            let kit = kit(CaptureOptions::new(), |_| {});
            assert_eq!(kit.raw(peer, ORIGIN_FORM).await, "", "{peer} gets no bytes");
            let events = kit.events();
            assert!(
                matches!(&events[..], [CaptureEvent::Refused { peer: p, .. }] if p.ip().to_canonical().to_string() == "8.8.8.8"),
                "{events:?}"
            );
        }
    }

    #[tokio::test]
    async fn a_lan_client_is_served() {
        let kit = kit(CaptureOptions::new(), |_| {});
        let reply = kit.raw("[::ffff:192.168.1.20]:4000", ORIGIN_FORM).await;
        assert!(reply.starts_with("HTTP/1.1 400"), "{reply}");
        assert!(kit.events().is_empty(), "{:?}", kit.events());
    }

    #[tokio::test]
    async fn forward_mode_answers_origin_form_with_how_to_use_it() {
        let kit = kit(CaptureOptions::new(), |_| {});
        let reply = kit.raw("127.0.0.1:4000", ORIGIN_FORM).await;
        assert!(reply.starts_with("HTTP/1.1 400"), "{reply}");
        assert!(reply.contains("http://127.0.0.1:9"), "{reply}");
    }

    #[tokio::test]
    async fn reverse_mode_refuses_absolute_form_and_connect() {
        let kit = kit(CaptureOptions::new().upstream("http://127.0.0.1:1"), |_| {});
        let absolute = "GET http://a.test/ HTTP/1.1\r\nHost: a.test\r\nConnection: close\r\n\r\n";
        assert!(
            kit.raw("127.0.0.1:4000", absolute)
                .await
                .starts_with("HTTP/1.1 400"),
            "absolute"
        );
        let connect =
            "CONNECT a.test:443 HTTP/1.1\r\nHost: a.test:443\r\nConnection: close\r\n\r\n";
        assert!(
            kit.raw("127.0.0.1:4000", connect)
                .await
                .starts_with("HTTP/1.1 400"),
            "connect"
        );
    }

    #[tokio::test]
    async fn a_request_head_over_64_kib_gets_431() {
        let kit = kit(CaptureOptions::new(), |_| {});
        let big = "a".repeat(70 * 1024);
        let request =
            format!("GET / HTTP/1.1\r\nHost: x\r\nX-Big: {big}\r\nConnection: close\r\n\r\n");
        let reply = kit.raw("127.0.0.1:4000", &request).await;
        assert!(
            reply.starts_with("HTTP/1.1 431"),
            "{}",
            &reply[..reply.len().min(80)]
        );
    }

    #[tokio::test]
    async fn an_idle_connection_is_closed() {
        let kit = kit(CaptureOptions::new(), |s| {
            s.limits.idle = Duration::from_millis(200)
        });
        let (mut client, server) = tokio::io::duplex(1024);
        tokio::spawn(serve(
            server,
            "127.0.0.1:4000".parse().unwrap(),
            Arc::clone(&kit.shared),
            None,
        ));
        let mut out = Vec::new();
        let read = tokio::time::timeout(Duration::from_secs(5), client.read_to_end(&mut out)).await;
        assert!(read.is_ok(), "the proxy closed the idle connection");
        assert!(out.is_empty(), "without an answer");
    }

    #[tokio::test]
    async fn connections_past_the_cap_wait_for_a_free_slot() {
        let kit = kit(CaptureOptions::new(), |s| s.limits.max_conns = 2);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(accept_loop(listener, Arc::clone(&kit.shared)));
        let first = TcpStream::connect(addr).await.unwrap();
        let _second = TcpStream::connect(addr).await.unwrap();
        let mut third = TcpStream::connect(addr).await.unwrap();
        third.write_all(ORIGIN_FORM.as_bytes()).await.unwrap();
        let mut byte = [0u8; 1];
        let early = tokio::time::timeout(Duration::from_millis(300), third.read(&mut byte)).await;
        assert!(
            early.is_err(),
            "the third connection waits while two are open"
        );
        drop(first);
        let mut out = Vec::new();
        tokio::time::timeout(Duration::from_secs(5), third.read_to_end(&mut out))
            .await
            .expect("served once a slot frees")
            .unwrap();
        assert!(
            out.starts_with(b"HTTP/1.1 400"),
            "{}",
            String::from_utf8_lossy(&out)
        );
    }
}
