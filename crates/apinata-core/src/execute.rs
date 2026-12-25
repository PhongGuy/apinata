//! Sends a resolved request over HTTP/1.1, following redirects by hand the way bruno-cli's
//! axios instance does, and returns the last hop as a [`Response`].

use std::error::Error as _;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, TryLockError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hyper_util::client::proxy::matcher::Matcher;
use reqwest::dns::Resolve;
use reqwest::header::{
    AUTHORIZATION, CONTENT_LENGTH, CONTENT_TYPE, COOKIE, HeaderMap, HeaderValue, SET_COOKIE,
    USER_AGENT, WWW_AUTHENTICATE,
};
use reqwest::redirect::Policy;
use reqwest::{Client, Identity, Method, StatusCode};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::protocol::Role;
use url::Url;

use crate::cancel::CancelHandle;
use crate::cookies::CookieJar;
use crate::default_headers::{defaults_without, omits};
use crate::digest;
use crate::edgegrid;
use crate::file_access::FileReadError;
use crate::file_replace::{self, Fingerprint};
use crate::grpc::transport::{GrpcLeg, NOT_H2, NotH2, RequireH2};
use crate::hawk;
use crate::host_guard::{
    Guard, HostPolicy, Lookup, Refusal, SystemLookup, judge, judge_with_overrides, refusal_in,
};
use crate::http_version::{HttpVersion, HttpVersionPolicy};
use crate::import::SourceFetch;
use crate::load::LoadGate;
use crate::multipart;
use crate::network::{
    ClientKey, Clients, FetchOptions, GlobalProxy, GrpcWire, NetworkCheck, NetworkSettings,
    OverrideResolve, PAC_CACHE, PacCache, PacSend, PacWarning, Preloaded, ProxyRule, RequestProxy,
    ResolvedHostOverride, ResolvedProxy, SystemProxy, apply_rule, label_for, load_identity,
    overridden, read_ca, resolve_hop, route, rule_for, uds,
};
use crate::ntlm;
use crate::oauth1;
use crate::resolve::{Body, ResolvedRequest, SendAuth};
use crate::response::{HOP_BODY_LIMIT, Hop, Response, SentRequest};
use crate::session_log::{
    Exchange, Logged, NetworkEntry, Redactor, SendHold, SendSource, SessionLog,
};
use crate::stream::{HiddenValues, StreamBound, StreamEnd, StreamEvent, StreamOptions};
use crate::subscription::{ack_wait, detect, handshake, socket, unstreamed_limits};
use crate::timing::{Recorder, SystemResolve, TimedConnect, TimedResolve};
use crate::trust::normalize_host;
use crate::ws::upgrade::{Opened, RawUpgrade};
use crate::wsse;

pub(crate) mod deadline;
pub(crate) mod error_urls;
mod mcp_route;
mod ntlm_flow;
mod wire_body;

use error_urls::ErrorUrls;

use deadline::Deadline;
use wire_body::{BodyError, WireBody};

/// How the executor's HTTP client is built.
#[derive(Clone, Default)]
#[non_exhaustive]
pub struct ExecOptions {
    insecure: bool,
    force_insecure: bool,
    force_http_version: Option<HttpVersionPolicy>,
    max_body_bytes: Option<u64>,
    host_policy: Option<HostPolicy>,
    network: Option<NetworkSettings>,
    cookie_jar: Option<Arc<CookieJar>>,
    // Stored inverted so the derived `Default` leaves both switches on.
    no_store_cookies: bool,
    no_send_cookies: bool,
    session_log: Option<SessionLog>,
    http_version: HttpVersionPolicy,
    timeout_cap: Option<Duration>,
    network_check: Option<NetworkCheck>,
}

/// Shows whether a host policy and a jar are set, plus the effective cookie switches: the
/// closure has no `Debug`, and the jar holds cookie values.
impl fmt::Debug for ExecOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExecOptions")
            .field("insecure", &self.insecure)
            .field("force_insecure", &self.force_insecure)
            .field("force_http_version", &self.force_http_version)
            .field("max_body_bytes", &self.max_body_bytes)
            .field("host_policy", &self.host_policy.is_some())
            .field("network", &self.network)
            .field("cookie_jar", &self.cookie_jar.is_some())
            .field("store_cookies", &!self.no_store_cookies)
            .field("send_cookies", &!self.no_send_cookies)
            .field("session_log", &self.session_log.is_some())
            .field("http_version", &self.http_version)
            .field("timeout_cap", &self.timeout_cap)
            .field("network_check", &self.network_check)
            .finish()
    }
}

impl ExecOptions {
    /// The defaults: certificates are verified.
    pub fn new() -> ExecOptions {
        ExecOptions::default()
    }

    /// Accept invalid certificates (self-signed, expired, wrong host) when `insecure` is true,
    /// for every request whose own `verifySsl` does not say otherwise.
    pub fn insecure(mut self, insecure: bool) -> ExecOptions {
        self.insecure = insecure;
        self
    }

    /// Accept invalid certificates for every request, whatever its own `verifySsl` says: an
    /// explicit command-line `--insecure`.
    pub fn force_insecure(mut self, force: bool) -> ExecOptions {
        self.force_insecure = force;
        self
    }

    /// Speak `policy` for every request, whatever its own `httpVersion` says; `None` lets each
    /// request choose, falling back to [`ExecOptions::http_version`].
    pub fn force_http_version(mut self, policy: Option<HttpVersionPolicy>) -> ExecOptions {
        self.force_http_version = policy;
        self
    }

    /// Stop reading a response body past `limit` decoded bytes, keeping exactly `limit` of them
    /// and marking the response truncated. `None`, the default, reads a plain `send` whole but caps
    /// a streamed body at 10 MiB; pass `Some(u64::MAX)` to lift the cap there too.
    pub fn max_body_bytes(mut self, limit: Option<u64>) -> ExecOptions {
        self.max_body_bytes = limit;
        self
    }

    /// Refuse, before any I/O for it, every hop whose host is neither a loopback literal nor
    /// `localhost` (or a name under it) and that `trusted` rejects. `trusted` receives the host
    /// normalised as [`crate::normalize_host`] does. Without this, any host is sent to.
    pub fn host_policy(mut self, trusted: Arc<dyn Fn(&str) -> bool + Send + Sync>) -> ExecOptions {
        self.host_policy = Some(trusted);
        self
    }

    /// The proxy layers and CA roots. Without this, collections that inherit connect directly.
    pub fn network(mut self, settings: NetworkSettings) -> ExecOptions {
        self.network = Some(settings);
        self
    }

    /// Which HTTP versions the clients may speak for a request without its own `httpVersion`;
    /// HTTP/1.1 only by default. A request in NTLM mode always speaks HTTP/1.1.
    pub fn http_version(mut self, policy: HttpVersionPolicy) -> ExecOptions {
        self.http_version = policy;
        self
    }

    /// Caps every request's timeout, token fetches and redirect hops included: the lower of the
    /// request's own and `cap` applies, and a request with none gets `cap`. A timeout caused
    /// by the cap, not the request's own value, names it in `ExecError::Timeout`.
    pub fn timeout_cap(mut self, cap: Option<Duration>) -> ExecOptions {
        self.timeout_cap = cap;
        self
    }

    /// Check each send's network settings against the acknowledgement record before it goes
    /// out, asking through `check` when they changed.
    pub fn network_check(mut self, check: NetworkCheck) -> ExecOptions {
        self.network_check = Some(check);
        self
    }

    /// The jar every send reads and writes; a fresh in-memory jar when not set.
    pub fn cookie_jar(mut self, jar: Arc<CookieJar>) -> ExecOptions {
        self.cookie_jar = Some(jar);
        self
    }

    /// Store each hop's `Set-Cookie` in the jar when `on`; on by default.
    pub fn store_cookies(mut self, on: bool) -> ExecOptions {
        self.no_store_cookies = !on;
        self
    }

    /// Send the jar's cookies for each hop when `on`; on by default. Off, a request's own
    /// `Cookie` header goes as written.
    pub fn send_cookies(mut self, on: bool) -> ExecOptions {
        self.no_send_cookies = !on;
        self
    }

    /// Records every send into `log`; without it nothing is recorded.
    pub fn session_log(mut self, log: SessionLog) -> ExecOptions {
        self.session_log = Some(log);
        self
    }
}

/// What a send is recorded as: its source, the values redacted beyond the request's own and
/// the hold of the top-level send it belongs to, which stages its entry instead of the log.
#[derive(Clone)]
pub(crate) struct SendTag {
    pub(crate) source: SendSource,
    pub(crate) extra: Vec<String>,
    pub(crate) hold: Option<SendHold>,
    /// Set for a token request: the tokens a JSON object answer issues join the redactor.
    pub(crate) response_tokens: bool,
    /// Set to read the final response's body as a stream.
    pub(crate) stream: Option<crate::stream::StreamOptions>,
    /// This send's number and how many sends a retrying request may make; `None` without retries.
    pub(crate) attempt: Option<(u32, u32)>,
    /// Set to upgrade the connection to a raw WebSocket; the opened IO is left in this slot.
    pub(crate) upgrade: Option<Arc<RawUpgrade>>,
    /// Set for a gRPC call: the streaming body to send once, and where the raw reply is left.
    pub(crate) grpc: Option<Arc<GrpcLeg>>,
}

impl Default for SendTag {
    fn default() -> SendTag {
        SendTag {
            source: SendSource::Request,
            extra: Vec::new(),
            hold: None,
            response_tokens: false,
            stream: None,
            attempt: None,
            upgrade: None,
            grpc: None,
        }
    }
}

/// What one send's exchange leaves behind, owned by the caller so a cancel keeps it.
#[derive(Default)]
pub(crate) struct HopBuffer {
    /// The first hop's sent bytes (at most `HOP_BODY_LIMIT`) and their full length.
    pub(crate) first_body: Option<(Vec<u8>, u64)>,
    /// The hops completed so far; on success they move into the response's timeline.
    pub(crate) hops: Vec<Hop>,
    /// Credentials the exchange computed per hop, to be redacted.
    pub(crate) placed: Vec<String>,
    /// The hop sent and not yet answered; a completed hop clears it.
    pub(crate) unanswered: Option<SentRequest>,
    /// The URL the last redirect led to.
    redirected_to: Option<String>,
    /// Set when a log is attached, so the exchange keeps what only the log needs.
    record: bool,
    /// How this send's errors show a URL.
    pub(crate) urls: Arc<ErrorUrls>,
}

impl HopBuffer {
    /// The hops completed so far and the values they hide, for a stream's start to report.
    fn so_far(&self, req: &ResolvedRequest) -> (Vec<Hop>, HiddenValues) {
        (
            self.hops.clone(),
            HiddenValues(self.hidden(req), req.url_mask().clone()),
        )
    }

    /// The values this send hides: the request's sensitive ones and what it placed or derived.
    fn hidden(&self, req: &ResolvedRequest) -> Vec<String> {
        let mut values = req.sensitive_values().to_vec();
        values.extend(derived_list(self.placed.clone(), req.derived()));
        values
    }

    /// Keeps a credential this send placed on the wire, for its entry's redactor.
    fn place(&mut self, value: &str) {
        if !self.placed.iter().any(|v| v == value) {
            self.placed.push(value.to_owned());
        }
    }
}

/// What a send that got no response leaves behind: the hops that completed, the request still
/// waiting when it failed, and the credentials it placed.
#[derive(Default)]
pub(crate) struct FailedSend {
    pub(crate) timeline: Vec<Hop>,
    pub(crate) unanswered: Option<SentRequest>,
    /// The URL the last redirect led to, raw.
    pub(crate) redirected_to: Option<String>,
    pub(crate) derived: Vec<String>,
}

/// The `access_token`, `refresh_token` and `id_token` strings of a token answer: a JSON object,
/// or failing that a form-encoded body, which the token request rejects but the log still shows.
fn issued_tokens(text: &str) -> Vec<String> {
    const FIELDS: [&str; 3] = ["access_token", "refresh_token", "id_token"];
    let found: Vec<String> = match serde_json::from_str(text) {
        Ok(serde_json::Value::Object(object)) => FIELDS
            .iter()
            .filter_map(|k| object.get(*k).and_then(serde_json::Value::as_str))
            .map(str::to_owned)
            .collect(),
        Ok(_) => Vec::new(),
        Err(_) => url::form_urlencoded::parse(text.as_bytes())
            .filter(|(k, _)| FIELDS.contains(&k.as_ref()))
            .map(|(_, v)| v.into_owned())
            .collect(),
    };
    found.into_iter().filter(|t| !t.is_empty()).collect()
}

/// Why a connection to a hop's host failed, as far as the error chain shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ConnectCause {
    /// Nothing listens at the address (`io::ErrorKind::ConnectionRefused`).
    Refused,
    /// The host name could not be resolved.
    Dns,
    /// The TLS handshake failed, certificate checks included, for a reason not told apart below.
    Tls,
    /// The server's certificate chains to no trusted issuer, or is self-signed.
    TlsUnknownIssuer,
    /// The server did not answer TLS at all, as a plain-http server on an `https://` URL.
    TlsWrongProtocol,
    /// The server's certificate has expired.
    TlsExpired,
    /// Anything else.
    Other,
}

/// Why an NTLM handshake failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum NtlmCause {
    /// The server, or a proxy in front of an http target, closed the connection the handshake
    /// needs to keep.
    ConnectionNotKept,
    /// The handshake would have needed a second connection.
    ConnectionNotReused,
    /// The server's challenge could not be read.
    ChallengeUnusable,
    /// The server's challenge was larger than allowed.
    ChallengeTooLarge,
    /// No random bytes were available for the response.
    Random,
}

/// The head of a response whose body was cut short, and how much of the body arrived.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CutBody {
    /// The status that arrived.
    pub status: u16,
    /// The headers that arrived, as the wire sent them.
    pub headers: Vec<(String, String)>,
    /// The body bytes that came over the wire before it was cut, still encoded.
    pub received: u64,
    /// The `Content-Length` the server promised; `None` when it sent none.
    pub expected: Option<u64>,
}

impl CutBody {
    /// `10 of 100 bytes`, or `10 bytes` when no length was promised.
    pub fn count(&self) -> String {
        match self.expected {
            Some(expected) => format!("{} of {expected} bytes", self.received),
            None => format!("{} bytes", self.received),
        }
    }
}

/// Why a request could not be sent or its response not read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ExecError {
    /// The HTTP client could not be built.
    #[error("could not build the HTTP client: {message}")]
    #[non_exhaustive]
    Client {
        /// The underlying error.
        message: String,
    },
    /// The NTLM handshake could not be completed.
    #[error("{url}: NTLM: {message}")]
    #[non_exhaustive]
    Ntlm {
        /// The URL being negotiated, without credentials.
        url: String,
        /// What went wrong.
        cause: NtlmCause,
        /// A description that names the cause only, never a credential or a header.
        message: String,
    },
    /// The request's method or URL cannot be sent.
    #[error("invalid request: {message}")]
    #[non_exhaustive]
    InvalidRequest {
        /// What is wrong with it.
        message: String,
    },
    /// A hop did not finish within the request's timeout.
    #[error("{url}: timed out{}", run_wide_note(*run_wide))]
    #[non_exhaustive]
    Timeout {
        /// The URL of the hop that timed out.
        url: String,
        /// The run-wide cap, when it rather than the request's own timeout was the limit.
        run_wide: Option<Duration>,
        /// The response deadline that ran out: the request's own timeout, or the run-wide cap
        /// when that was lower. `None` when another timer ran out, such as a PAC lookup or a
        /// saved body's idle window.
        limit: Option<Duration>,
    },
    /// The connection to a hop's host failed, including its TLS handshake.
    #[error("{url}: could not connect: {message}")]
    #[non_exhaustive]
    Connect {
        /// The URL of the hop that failed.
        url: String,
        /// The underlying error.
        message: String,
        /// Why it failed, as far as the error chain shows it.
        cause: ConnectCause,
    },
    /// Connecting through the hop's proxy failed: unreachable, refused, a CONNECT answered with
    /// an error such as 407, or a SOCKS rejection.
    #[error("{url}: proxy {proxy}: {message}")]
    #[non_exhaustive]
    Proxy {
        /// The URL of the hop that failed.
        url: String,
        /// `scheme://host:port`, never credentials.
        proxy: String,
        /// The underlying error, with the proxy's credentials, raw and percent-encoded, removed.
        message: String,
    },
    /// Under a host policy, a sensitive value reached the proxy's host or port, so nothing was sent.
    #[error("a secret cannot be used in a proxy host or port")]
    SecretInProxy,
    /// Sending a hop or reading its response failed.
    #[error("{url}: {message}")]
    #[non_exhaustive]
    Transport {
        /// The URL of the hop that failed.
        url: String,
        /// The underlying error.
        message: String,
    },
    /// The WebSocket handshake was answered but not accepted.
    #[error("{message}")]
    #[non_exhaustive]
    Handshake {
        /// The handshake URL, redacted.
        url: String,
        /// The status of the final answer.
        status: u16,
        /// Why it was refused, naming the ws URL.
        message: String,
    },
    /// The response's status and headers arrived but the connection failed before the whole
    /// body did. The send still fails; the head is kept so a front end can show it.
    #[error(
        "{url}: status {}, but the body was cut short after {}: {message}",
        cut.status,
        cut.count()
    )]
    #[non_exhaustive]
    BodyCut {
        /// The URL of the hop whose body was cut.
        url: String,
        /// The head that arrived and how much of the body did, boxed to keep the error small.
        cut: Box<CutBody>,
        /// The underlying error.
        message: String,
    },
    /// A file the body names could not be read, so nothing was sent.
    #[error("{}: {message}", path.display())]
    #[non_exhaustive]
    File {
        /// The path as the request file wrote it, never interpolated.
        path: PathBuf,
        /// The underlying error.
        message: String,
    },
    /// The send was cancelled through its `CancelHandle` before it finished.
    #[error("cancelled")]
    Cancelled,
    /// Under a host policy, a request's own `verifySsl: false` named a hop that is not loopback
    /// reached directly (an overridden address elsewhere or a proxy), so nothing was sent to it.
    #[error(
        "the request turns off certificate checks for `{host}` (hop {hop}), which is allowed here only for local hosts reached directly"
    )]
    #[non_exhaustive]
    InsecureNotAllowed {
        /// The redirects followed before the refused hop; 0 is the request itself.
        hop: usize,
        /// The refused host, normalised.
        host: String,
    },
    /// The host policy refused a hop's host, so nothing was sent to it.
    #[error("host `{host}` is not allowed (hop {hop})")]
    #[non_exhaustive]
    HostNotAllowed {
        /// The redirects followed before the refused hop; 0 is the request itself.
        hop: usize,
        /// The refused host, normalised; for an overridden name, the mapped address.
        host: String,
        /// The overridden name whose mapped address `host` is, when there is one.
        mapped_from: Option<String>,
    },
    /// The host policy refused the host a hop's PAC file is downloaded from, or a redirect of
    /// that download, so nothing was sent.
    #[error("PAC file host `{host}` is not allowed (hop {hop})")]
    #[non_exhaustive]
    PacNotAllowed {
        /// The redirects the request followed before the hop that needed the PAC file.
        hop: usize,
        /// The refused host, normalised.
        host: String,
    },
    /// Under a host policy, a hop, its proxy or its PAC file targeted the port of a capture
    /// listener running in this process, so nothing was sent to it.
    #[error("port {port} is an active capture listener and cannot be sent to (hop {hop})")]
    #[non_exhaustive]
    CaptureListener {
        /// The redirects followed before the refused hop; 0 is the request itself.
        hop: usize,
        /// The listener's port.
        port: u16,
    },
    /// A hop's host has a host override but goes through a proxy, which resolves it instead.
    #[error(
        "host `{host}` has a host override but hop {hop} goes through a proxy, which ignores it"
    )]
    #[non_exhaustive]
    HostOverrideViaProxy {
        /// The redirects followed before the hop; 0 is the request itself.
        hop: usize,
        /// The overridden host, normalised.
        host: String,
    },
    /// The host policy refused the proxy a hop goes through or, through a local-DNS SOCKS
    /// proxy, the target it resolves on the dial, so nothing was sent.
    #[error("host `{host}` is not allowed (hop {hop}, via proxy {proxy})")]
    #[non_exhaustive]
    ProxyNotAllowed {
        /// The redirects followed before the refused hop; 0 is the request itself.
        hop: usize,
        /// The refused host (the proxy's, or the target's on a local-DNS SOCKS dial), normalised.
        host: String,
        /// The proxy as `scheme://host:port`, without credentials.
        proxy: String,
    },
    /// Under a host policy, a sensitive value appeared in the host, so nothing was sent.
    #[error("a secret cannot be used in a host: `{host}`")]
    #[non_exhaustive]
    SecretInHost {
        /// The host as the request file templated it, never interpolated.
        host: String,
    },
    /// Under file confinement, a body file lay outside the collection, so nothing was read or sent.
    #[error("{}: outside the collection", path.display())]
    #[non_exhaustive]
    FileOutsideCollection {
        /// The path as the request file wrote it, never interpolated.
        path: PathBuf,
    },
    /// The network settings changed and the person did not confirm the send, so nothing was sent.
    #[error("the network settings changed and the send was not confirmed")]
    NetworkDeclined,
    /// A client certificate, its key or the CA file could not be used, so nothing was sent.
    #[error("{}: {message}", path.display())]
    #[non_exhaustive]
    Certificate {
        /// The path as written in the collection or given on the command line.
        path: PathBuf,
        /// What is wrong and, where there is one, the fix.
        message: String,
    },
}

impl ExecError {
    /// True when the executor refused to send because of the host, proxy or PAC policy, a capture
    /// listener, a host override behind a proxy, a secret in the host or proxy, or certificate
    /// checks turned off for a non-local hop: nothing was sent.
    pub fn is_refusal(&self) -> bool {
        matches!(
            self,
            Self::HostNotAllowed { .. }
                | Self::ProxyNotAllowed { .. }
                | Self::PacNotAllowed { .. }
                | Self::CaptureListener { .. }
                | Self::HostOverrideViaProxy { .. }
                | Self::SecretInHost { .. }
                | Self::SecretInProxy
                | Self::InsecureNotAllowed { .. }
        )
    }

    /// Builds a `Connect` error for the hop at `url`.
    pub fn connect(
        url: impl Into<String>,
        message: impl Into<String>,
        cause: ConnectCause,
    ) -> Self {
        Self::Connect {
            url: url.into(),
            message: message.into(),
            cause,
        }
    }

    /// Builds a `Timeout` error for the hop at `url`.
    pub fn timeout(url: impl Into<String>) -> Self {
        Self::Timeout {
            url: url.into(),
            run_wide: None,
            limit: None,
        }
    }

    /// Builds a `Proxy` error for the hop at `url` going through `proxy`.
    pub fn proxy(
        url: impl Into<String>,
        proxy: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self::Proxy {
            url: url.into(),
            proxy: proxy.into(),
            message: message.into(),
        }
    }

    /// Builds a `Transport` error for the hop at `url`.
    pub fn transport(url: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Transport {
            url: url.into(),
            message: message.into(),
        }
    }

    /// Builds a `Handshake` error: the handshake to `url` ended with `status`, refused as `message`.
    pub fn handshake(url: impl Into<String>, status: u16, message: impl Into<String>) -> Self {
        Self::Handshake {
            url: url.into(),
            status,
            message: message.into(),
        }
    }

    /// Builds a `BodyCut` error for the hop at `url`, whose head arrived but whose body did not.
    pub fn body_cut(
        url: impl Into<String>,
        status: u16,
        headers: Vec<(String, String)>,
        received: u64,
        expected: Option<u64>,
        message: impl Into<String>,
    ) -> Self {
        Self::BodyCut {
            url: url.into(),
            cut: Box::new(CutBody {
                status,
                headers,
                received,
                expected,
            }),
            message: message.into(),
        }
    }

    /// Builds a `File` error for a body file at `path`.
    pub fn file(path: impl Into<PathBuf>, message: impl Into<String>) -> Self {
        Self::File {
            path: path.into(),
            message: message.into(),
        }
    }

    /// Builds a `HostNotAllowed` error for `host` at redirect `hop`.
    pub fn host_not_allowed(hop: usize, host: impl Into<String>) -> Self {
        Self::HostNotAllowed {
            hop,
            host: host.into(),
            mapped_from: None,
        }
    }

    /// Builds a `ProxyNotAllowed` error for `host` at redirect `hop`, via `proxy`.
    pub fn proxy_not_allowed(
        hop: usize,
        host: impl Into<String>,
        proxy: impl Into<String>,
    ) -> Self {
        Self::ProxyNotAllowed {
            hop,
            host: host.into(),
            proxy: proxy.into(),
        }
    }

    /// Builds a `PacNotAllowed` error for `host` at redirect `hop`.
    pub fn pac_not_allowed(hop: usize, host: impl Into<String>) -> Self {
        Self::PacNotAllowed {
            hop,
            host: host.into(),
        }
    }

    /// Builds a `Certificate` error for the certificate, key or CA file at `path`.
    pub fn certificate(path: impl Into<PathBuf>, message: impl Into<String>) -> Self {
        Self::Certificate {
            path: path.into(),
            message: message.into(),
        }
    }
}

/// Sends resolved requests, sharing one cookie jar and one connection pool per proxy rule.
#[non_exhaustive]
pub struct Executor {
    clients: Arc<Clients>,
    network: NetworkSettings,
    system: Arc<SystemProxy>,
    insecure: bool,
    force_insecure: bool,
    force_http_version: Option<HttpVersionPolicy>,
    lookup: Arc<dyn Lookup>,
    jar: Arc<CookieJar>,
    max_body_bytes: Option<u64>,
    host_policy: Option<HostPolicy>,
    // A load user's fixed host snapshot, judged in place of a host policy.
    load_gate: Option<LoadGate>,
    // Built under a shell's host policy; a load user keeps it, so its pre-checks match that shell.
    shell_guarded: bool,
    pac_cache: &'static PacCache,
    // The flags guard no other memory, so `Relaxed` loads and stores suffice.
    store_cookies: AtomicBool,
    send_cookies: AtomicBool,
    session_log: Option<SessionLog>,
    http_version: HttpVersionPolicy,
    timeout_cap: Option<Duration>,
    network_check: Option<NetworkCheck>,
}

/// Leaves the jar out, since it holds cookie values.
impl fmt::Debug for Executor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Executor")
            .field("network", &self.network)
            .field("insecure", &self.insecure)
            .field("force_insecure", &self.force_insecure)
            .finish_non_exhaustive()
    }
}

/// Refuses the first body file whose written path leaves the request's file scope, before any
/// file is opened; links are judged when each file is opened beneath the root.
fn confine(req: &ResolvedRequest) -> Result<(), ExecError> {
    match req
        .files()
        .iter()
        .find(|f| !req.file_scope().admits(&f.given))
    {
        Some(file) => Err(ExecError::FileOutsideCollection {
            path: file.written.clone(),
        }),
        None => Ok(()),
    }
}

/// The error for a body file that could not be read, naming it as the request file wrote it.
fn file_error(req: &ResolvedRequest, joined: &Path, failure: FileReadError) -> ExecError {
    let path = req
        .files()
        .iter()
        .find(|f| f.path == joined)
        .map_or_else(|| joined.to_path_buf(), |f| f.written.clone());
    match failure {
        FileReadError::Outside => ExecError::FileOutsideCollection { path },
        FileReadError::Io(e) => ExecError::File {
            path,
            message: e.to_string(),
        },
    }
}

/// The status codes bruno-cli's redirect loop follows.
const REDIRECTS: [u16; 5] = [301, 302, 303, 307, 308];

/// Methods whose repeat cannot change the outcome (RFC 9110 section 9.2.2).
fn is_idempotent(method: &Method) -> bool {
    matches!(
        *method,
        Method::GET | Method::HEAD | Method::OPTIONS | Method::PUT | Method::DELETE | Method::TRACE
    )
}

/// Whether a failed send shows the peer closed a connection before answering: hyper saw the
/// stream end mid-message, or the socket was reset, aborted, broken or hit end of file.
fn is_stale_connection(e: &reqwest::Error) -> bool {
    use std::io::ErrorKind::{BrokenPipe, ConnectionAborted, ConnectionReset, UnexpectedEof};
    let mut source = e.source();
    while let Some(err) = source {
        if err
            .downcast_ref::<hyper::Error>()
            .is_some_and(hyper::Error::is_incomplete_message)
            || err.downcast_ref::<std::io::Error>().is_some_and(|io| {
                matches!(
                    io.kind(),
                    ConnectionReset | BrokenPipe | ConnectionAborted | UnexpectedEof
                )
            })
        {
            return true;
        }
        source = err.source();
    }
    false
}

/// How long a gRPC call waits for its connection.
const GRPC_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// The methods Node's http client sends without a `content-length` when the body is empty.
const NO_EMPTY_LENGTH: [Method; 6] = [
    Method::GET,
    Method::HEAD,
    Method::DELETE,
    Method::OPTIONS,
    Method::TRACE,
    Method::CONNECT,
];

impl Executor {
    /// An executor whose clients follow no redirects themselves, so `send` can apply Bruno's
    /// rules. Clients are built on first use, so a client error surfaces from `send`.
    pub fn new(opts: ExecOptions) -> Result<Executor, ExecError> {
        Executor::with_lookup(opts, Arc::new(SystemLookup))
    }

    /// Like `new`, with `lookup` answering the names a host policy trusts.
    pub(crate) fn with_lookup(
        opts: ExecOptions,
        lookup: Arc<dyn Lookup>,
    ) -> Result<Executor, ExecError> {
        let network = opts
            .network
            .unwrap_or_else(|| NetworkSettings::new().proxy(GlobalProxy::Off));
        // The system proxy is read once, and only when some request could inherit it.
        let system = match network.proxy {
            GlobalProxy::System => SystemProxy::from_system(),
            _ => SystemProxy::new(Matcher::builder().build()),
        };
        Ok(Executor {
            clients: Arc::default(),
            network,
            system: Arc::new(system),
            insecure: opts.insecure,
            force_insecure: opts.force_insecure,
            force_http_version: opts.force_http_version,
            lookup,
            jar: opts.cookie_jar.unwrap_or_default(),
            max_body_bytes: opts.max_body_bytes,
            shell_guarded: opts.host_policy.is_some(),
            host_policy: opts.host_policy,
            load_gate: None,
            pac_cache: &PAC_CACHE,
            store_cookies: AtomicBool::new(!opts.no_store_cookies),
            send_cookies: AtomicBool::new(!opts.no_send_cookies),
            session_log: opts.session_log,
            http_version: opts.http_version,
            timeout_cap: opts.timeout_cap,
            network_check: opts.network_check,
        })
    }

    /// An executor with this one's settings and current cookie switches that stores and sends
    /// cookies through `jar` instead. It opens its own connections.
    #[must_use]
    pub fn with_cookie_jar(&self, jar: Arc<CookieJar>) -> Executor {
        Executor {
            clients: Arc::default(),
            network: self.network.clone(),
            system: Arc::clone(&self.system),
            insecure: self.insecure,
            force_insecure: self.force_insecure,
            force_http_version: self.force_http_version,
            lookup: Arc::clone(&self.lookup),
            jar,
            max_body_bytes: self.max_body_bytes,
            host_policy: self.host_policy.clone(),
            load_gate: self.load_gate.clone(),
            shell_guarded: self.shell_guarded,
            pac_cache: self.pac_cache,
            store_cookies: AtomicBool::new(self.store_cookies_enabled()),
            send_cookies: AtomicBool::new(self.send_cookies_enabled()),
            session_log: self.session_log.clone(),
            http_version: self.http_version,
            timeout_cap: self.timeout_cap,
            network_check: self.network_check.clone(),
        }
    }

    /// An executor like [`Executor::with_cookie_jar`] that shares this one's connections, for a
    /// send of a parallel run reading and writing its own overlay of the jar.
    pub(crate) fn with_overlay_jar(&self, jar: Arc<CookieJar>) -> Executor {
        Executor {
            clients: Arc::clone(&self.clients),
            ..self.with_cookie_jar(jar)
        }
    }

    /// A copy for a task that outlives the borrow of this one, sharing its connections, jar,
    /// policy and log.
    pub(crate) fn detached(&self) -> Executor {
        self.with_overlay_jar(Arc::clone(&self.jar))
    }

    /// The network settings every send uses, as a shell passes them to [`load_hosts`](crate::load_hosts).
    pub fn network(&self) -> &NetworkSettings {
        &self.network
    }

    /// The shell's host policy, if any.
    pub(crate) fn host_policy(&self) -> Option<&HostPolicy> {
        self.host_policy.as_ref()
    }

    /// A load user's executor: this one's settings over `jar`, its hops judged by `gate` alone,
    /// keeping no session log.
    pub(crate) fn load_user(&self, jar: Arc<CookieJar>, gate: LoadGate) -> Executor {
        Executor {
            host_policy: None,
            load_gate: Some(gate),
            session_log: None,
            ..self.with_cookie_jar(jar)
        }
    }

    /// The policy each hop is judged by: the host policy, else a load user's gate.
    fn hop_policy(&self) -> Option<HostPolicy> {
        self.host_policy
            .clone()
            .or_else(|| self.load_gate.as_ref().map(LoadGate::as_policy))
    }

    /// A client that routes every connection by `key`'s rule. Under a host policy or a load gate
    /// the guarding resolver judges each lookup; only a host policy also turns pooling off.
    fn build_client(&self, key: &ClientKey) -> Result<Client, ExecError> {
        let mut builder = self.base_builder(key)?;
        // The policy sets the TLS ALPN offer too; Auto leaves reqwest's `h2, http/1.1` default.
        builder = if key.http1_only {
            builder.http1_only()
        } else {
            match key.http_version {
                HttpVersionPolicy::Http1Only => builder.http1_only(),
                HttpVersionPolicy::Auto => builder,
                HttpVersionPolicy::Http2PriorKnowledge => builder.http2_prior_knowledge(),
            }
        };
        // A host policy re-resolves every hop, so no idle connection may outlive its check.
        if self.host_policy.is_some() {
            builder = builder.pool_max_idle_per_host(0);
        }
        // A gRPC call has no overall timeout, so an unreachable host must fail on its own.
        // Nor does it ever resend: its streaming body cannot be replayed.
        if key.grpc.is_some() {
            builder = builder
                .connect_timeout(GRPC_CONNECT_TIMEOUT)
                .retry(reqwest::retry::never());
        }
        // Over TLS the server picks by ALPN; one that did not pick h2 is refused, never spoken
        // to over HTTP/1.1. Prior knowledge on plain TCP never negotiates, so it is left alone.
        if key.grpc == Some(GrpcWire::Tls) {
            builder = builder.connector_layer(RequireH2);
        }
        builder
            .build()
            .map_err(|e| ExecError::Client { message: chain(e) })
    }

    /// The rules every client shares: TLS, CA, identity, proxy closure and the guard resolver.
    /// The HTTP version and pooling are left to the caller.
    fn base_builder(&self, key: &ClientKey) -> Result<reqwest::ClientBuilder, ExecError> {
        let mut builder = Client::builder()
            .redirect(Policy::none())
            .tls_danger_accept_invalid_certs(key.insecure)
            // Each hop reports its TLS version and the peer's certificate.
            .tls_info(true)
            // Bodies are decoded in `wire_body`, since the stack's decoder drops the headers
            // that describe the wire; off, it also adds no Accept-Encoding of its own.
            .no_gzip()
            .no_deflate()
            .no_brotli()
            .no_zstd();
        let policy = self.hop_policy();
        let mut resolver: Arc<dyn Resolve> = match &policy {
            Some(policy) => Arc::new(Guard {
                policy: Arc::clone(policy),
                lookup: Arc::clone(&self.lookup),
            }),
            None => Arc::new(SystemResolve),
        };
        // Overridden names are answered from their rows, and judged again under a policy.
        if !key.overrides.is_empty() {
            resolver = Arc::new(OverrideResolve {
                overrides: Arc::clone(&key.overrides),
                policy,
                inner: resolver,
            });
        }
        builder = builder.dns_resolver(TimedResolve(resolver));
        builder = builder.connector_layer(TimedConnect);
        // The CA file is read per build, so a broken one fails the send rather than `new`.
        if let Some(path) = &self.network.ca_file {
            let roots = read_ca(path)?;
            builder = if self.network.keep_default_roots {
                builder.tls_certs_merge(roots)
            } else {
                builder.tls_certs_only(roots)
            };
        }
        if let Some(pem) = &key.identity {
            let identity =
                Identity::from_pem(pem).map_err(|e| ExecError::Client { message: chain(e) })?;
            builder = builder.identity(identity);
        }
        let builder = apply_rule(builder, &key.rule, &self.system);
        // reqwest drops the proxy and DNS for a socket client, so only the policy check remains.
        #[cfg(unix)]
        let builder = match &key.unix_socket {
            Some(path) => builder.unix_socket(Arc::clone(path)),
            None => builder,
        };
        Ok(builder)
    }

    /// Refuses the hop to `url` when the host policy or the load gate rejects its host; no-op
    /// when neither is set.
    fn check_hop(
        &self,
        url: &Url,
        hop: usize,
        overrides: &[ResolvedHostOverride],
    ) -> Result<(), ExecError> {
        match self.hop_policy() {
            Some(policy) => judge_with_overrides(url, &policy, overrides).map_err(|r| {
                listener_or(hop, r, |r| ExecError::HostNotAllowed {
                    hop,
                    host: r.host,
                    mapped_from: r.mapped_from,
                })
            }),
            None => Ok(()),
        }
    }

    /// Judges the hop to `url`, then the proxy `rule` sends it through, which it returns. The
    /// proxy is judged by its own address, so a bypassed hop never asks about it.
    fn check_route(
        &self,
        rule: &ProxyRule,
        url: &Url,
        hop: usize,
        overrides: &[ResolvedHostOverride],
    ) -> Result<Option<ResolvedProxy>, ExecError> {
        // Accepted limit: through an HTTP(S) proxy or remote-DNS SOCKS (socks5h, socks4a) only
        // the proxy host is resolved here; the target is judged by name and the proxy resolves it.
        self.check_hop(url, hop, overrides)?;
        if matches!(uds::split(url), Ok(Some(_))) {
            return Ok(None);
        }
        let proxy = route(rule, &self.system, url);
        if let Some(proxy) = &proxy {
            self.check_hop(&proxy.address(), hop, overrides)
                .map_err(|e| match e {
                    ExecError::HostNotAllowed { hop, host, .. } => ExecError::ProxyNotAllowed {
                        hop,
                        host,
                        proxy: proxy.to_string(),
                    },
                    other => other,
                })?;
            // The proxy resolves the target, so a mapping for it would be skipped without a word.
            let name = url.host_str().and_then(normalize_host).unwrap_or_default();
            if overridden(overrides, &name).is_some() {
                return Err(ExecError::HostOverrideViaProxy { hop, host: name });
            }
        }
        Ok(proxy)
    }

    /// The concrete rule for the hop to `url` and its PAC line: the request rule unchanged outside
    /// PAC; under PAC the target is judged first, then the script's answer becomes Direct or Custom.
    // One hop needs its rule, its place in the send and how its error names it.
    #[allow(clippy::too_many_arguments)]
    async fn hop_rule(
        &self,
        rule: &ProxyRule,
        url: &Url,
        hop: usize,
        pac: &mut PacSend,
        deadline: &Deadline,
        overrides: &[ResolvedHostOverride],
        urls: &ErrorUrls,
    ) -> Result<(ProxyRule, Option<String>), ExecError> {
        let ProxyRule::Pac(source) = rule else {
            return Ok((rule.clone(), None));
        };
        // A socket hop never asks a PAC script: the client ignores any proxy it would name.
        if matches!(uds::split(url), Ok(Some(_))) {
            return Ok((ProxyRule::Direct, None));
        }
        // A refused target never reaches the script, its fetch or its DNS helpers.
        self.check_hop(url, hop, overrides)?;
        let mut fetch_opts = FetchOptions::new(
            self.default_insecure(),
            self.network.ca_file.clone(),
            self.network.keep_default_roots,
        );
        // Under a host policy or load gate the PAC file's host is judged on every hop, cached
        // script or not, and its download may follow redirects only to hosts that pass too.
        let refused =
            |r: Refusal| listener_or(hop, r, |r| ExecError::PacNotAllowed { hop, host: r.host });
        if let Some(policy) = self.hop_policy() {
            if let Ok(pac_url) = Url::parse(source.as_str())
                && pac_url.scheme() != "file"
            {
                judge(&pac_url, &policy).map_err(refused)?;
            }
            fetch_opts = fetch_opts.gated(policy, Arc::clone(&self.lookup));
        }
        // The PAC fetch and evaluation spend the hop's own timeout, like its send does.
        let (proxy, line) = deadline
            .run(resolve_hop(self.pac_cache, source, &fetch_opts, url, pac))
            .await
            .ok_or_else(|| ExecError::timeout(urls.show(url.as_str())))?
            .map_err(refused)?;
        let rule = match proxy {
            Some(proxy) => ProxyRule::Custom {
                proxy,
                bypass: String::new(),
            },
            None => ProxyRule::Direct,
        };
        Ok((rule, Some(line)))
    }

    /// The fetch settings that match this executor's network settings and insecure flag, for
    /// fetching an import source the way requests are sent. It has no host policy; the caller
    /// adds one.
    #[must_use]
    pub fn source_fetch(&self) -> SourceFetch {
        let mut fetch = SourceFetch::default().network(self.network.clone());
        fetch.insecure = self.default_insecure();
        fetch
    }

    /// Whether fetches that belong to no one request, such as a PAC script or an import
    /// source, skip the certificate check.
    fn default_insecure(&self) -> bool {
        self.insecure || self.force_insecure
    }

    /// Whether `req` skips the certificate check: a forced flag, then the request's own
    /// `verifySsl`, then the default.
    fn skips_check(&self, req: &ResolvedRequest) -> bool {
        self.force_insecure || req.verify_tls().map_or(self.insecure, |verify| !verify)
    }

    /// Whether the shell guards sends: it gave a host policy, which a load user's gate stands in
    /// for, so a load run applies exactly the pre-checks a plain send from that shell would.
    fn guarded(&self) -> bool {
        self.shell_guarded
    }

    /// Under a shell's host policy, refuses a hop when only the request's own file turned the
    /// certificate check off, which an agent may have written, unless the hop connects straight
    /// to loopback: every overridden address must be loopback and no proxy may carry it.
    fn check_insecure_hop(
        &self,
        req: &ResolvedRequest,
        url: &Url,
        hop: usize,
        overrides: &[ResolvedHostOverride],
        proxied: bool,
    ) -> Result<(), ExecError> {
        if !self.guarded() || self.force_insecure || req.verify_tls() != Some(false) {
            return Ok(());
        }
        let local_only: HostPolicy = Arc::new(|_: &str| false);
        let refused = |host: String| ExecError::InsecureNotAllowed { hop, host };
        judge_with_overrides(url, &local_only, overrides)
            .map_err(|r| listener_or(hop, r, |r| refused(r.host)))?;
        if proxied {
            return Err(refused(
                url.host_str().and_then(normalize_host).unwrap_or_default(),
            ));
        }
        Ok(())
    }

    /// The cookies every send has stored, for listing and deletion.
    pub fn cookies(&self) -> &CookieJar {
        &self.jar
    }

    /// Turn storing `Set-Cookie` on or off from the next send; a send in flight keeps its policy.
    pub fn set_store_cookies(&self, on: bool) {
        self.store_cookies.store(on, Ordering::Relaxed);
    }

    /// Turn sending the jar's cookies on or off from the next send; a send in flight keeps its
    /// policy.
    pub fn set_send_cookies(&self, on: bool) {
        self.send_cookies.store(on, Ordering::Relaxed);
    }

    /// Whether the next send stores the `Set-Cookie` headers it receives.
    pub fn store_cookies_enabled(&self) -> bool {
        self.store_cookies.load(Ordering::Relaxed)
    }

    /// Whether the next send sends the jar's cookies.
    pub fn send_cookies_enabled(&self) -> bool {
        self.send_cookies.load(Ordering::Relaxed)
    }

    /// Sends `req`, following redirects as its settings allow, and returns the last response.
    pub async fn send(&self, req: &ResolvedRequest) -> Result<Response, ExecError> {
        self.send_with(req, &CancelHandle::new()).await
    }

    /// Like `send`, but fails with `ExecError::Cancelled` once `cancel` is cancelled.
    /// Cookies stored by hops that finished before the cancel stay in the jar.
    pub async fn send_with(
        &self,
        req: &ResolvedRequest,
        cancel: &CancelHandle,
    ) -> Result<Response, ExecError> {
        self.send_as(req, cancel, &SendTag::default()).await
    }

    /// Like `send_with`, in streaming mode: the final hop's body is read incrementally.
    pub async fn send_streaming(
        &self,
        req: &ResolvedRequest,
        cancel: &CancelHandle,
        stream: StreamOptions,
    ) -> Result<Response, ExecError> {
        let tag = SendTag {
            stream: Some(stream),
            ..SendTag::default()
        };
        self.send_as_reporting(req, cancel, &tag).await.0
    }

    /// `send_with`, plus the PAC warnings of this send, kept even when it fails or is cancelled.
    pub async fn send_reporting(
        &self,
        req: &ResolvedRequest,
        cancel: &CancelHandle,
    ) -> (Result<Response, ExecError>, Vec<PacWarning>) {
        let (result, pac, _) = self
            .send_as_reporting(req, cancel, &SendTag::default())
            .await;
        (result, pac)
    }

    /// The log sends are recorded into, when one is attached.
    pub(crate) fn session_log(&self) -> Option<&SessionLog> {
        self.session_log.as_ref()
    }

    /// Like `send_with`, recording the send as `tag` says into the attached log, if any.
    /// Recording never changes the send's result.
    pub(crate) async fn send_as(
        &self,
        req: &ResolvedRequest,
        cancel: &CancelHandle,
        tag: &SendTag,
    ) -> Result<Response, ExecError> {
        self.send_as_reporting(req, cancel, tag).await.0
    }

    /// `send_as`, plus the PAC warnings of this send, kept even when it fails or is cancelled,
    /// and what a send that got no response sent.
    pub(crate) async fn send_as_reporting(
        &self,
        req: &ResolvedRequest,
        cancel: &CancelHandle,
        tag: &SendTag,
    ) -> (Result<Response, ExecError>, Vec<PacWarning>, FailedSend) {
        // The network check runs before anything is read or logged, on every attempt, so a
        // declined send leaves no trace and each attempt hashes the certificate it will load.
        let preloaded = match &self.network_check {
            Some(check) => match check.run(req, cancel).await {
                Ok(loaded) => Some(loaded),
                Err(e) => return (Err(e), Vec::new(), FailedSend::default()),
            },
            None => None,
        };
        let log = self.session_log();
        let mut buf = HopBuffer {
            record: log.is_some(),
            urls: Arc::new(ErrorUrls::of(req)),
            ..HopBuffer::default()
        };
        let mut pac = PacSend::default();
        let at = SystemTime::now();
        let started = Instant::now();
        // Dropping the exchange aborts the hop in flight and ends its borrows of `buf` and `pac`,
        // so the hops and PAC warnings before a cancel stay readable; the jar holds their cookies.
        // Boxed, so the exchange's state is not carried inline by every future that sends.
        let result = cancel
            .run(Box::pin(self.exchange(
                req,
                &mut buf,
                &mut pac,
                tag.stream.as_ref().map(|options| (options, cancel)),
                preloaded.as_ref(),
                tag.upgrade.as_deref(),
                tag.grpc.as_deref(),
            )))
            .await
            .unwrap_or(Err(ExecError::Cancelled));
        let waited = started.elapsed();
        if let Some(log) = log {
            let mut values: Vec<&str> = req.sensitive_values().iter().map(String::as_str).collect();
            values.extend(req.auth_secrets().iter().map(String::as_str));
            values.extend(tag.extra.iter().map(String::as_str));
            // An answered send moved its placed values onto the response.
            let placed = match &result {
                Ok(response) => response.derived_credentials(),
                Err(_) => &buf.placed,
            };
            values.extend(placed.iter().map(String::as_str));
            let issued = match &result {
                Ok(response) if tag.response_tokens => issued_tokens(response.text()),
                _ => Vec::new(),
            };
            values.extend(issued.iter().map(String::as_str));
            let redactor = Redactor::new(&values).with_urls(req.url_mask());
            let exchange = Exchange {
                source: tag.source,
                at,
                // The timing users see: an answer reports its own, taken before the text decode,
                // the file commit and this logging work; a failure was over at `waited`.
                duration: result.as_ref().map_or(waited, Response::response_time),
                method: req.method(),
                url: req.url(),
                headers: req.headers(),
                first_body: buf.first_body.as_ref().map(|(b, n)| (b.as_slice(), *n)),
                hops: match &result {
                    Ok(response) => response.timeline(),
                    Err(_) => &buf.hops,
                },
                outcome: result.as_ref(),
            };
            let mut entry = NetworkEntry::capture(&redactor, &exchange, log.limits().body_bytes);
            entry.attempt = tag.attempt;
            match &tag.hold {
                // The hold learns this exchange's own secrets, so a console line printing an
                // echo of one is redacted at publish like the entry is now. Placed credentials
                // change per send, so only the entry's own redactor holds them.
                Some(hold) => {
                    let own: Vec<String> = (req.sensitive_values().iter())
                        .chain(req.auth_secrets())
                        .chain(&issued)
                        .cloned()
                        .collect();
                    hold.learn(&own);
                    hold.stage(Logged::Network(Arc::new(entry)));
                }
                None => {
                    log.push_network(entry);
                }
            }
        }
        // The log above borrowed the hops; only a send with no response hands them on.
        let failed = match &result {
            Ok(_) => FailedSend::default(),
            Err(_) => FailedSend {
                timeline: std::mem::take(&mut buf.hops),
                unanswered: buf.unanswered.take(),
                redirected_to: buf.redirected_to.take(),
                derived: derived_list(std::mem::take(&mut buf.placed), req.derived()),
            },
        };
        (result, pac.into_warnings(), failed)
    }

    /// The run-wide timeout cap, which also bounds a run's gRPC calls.
    pub(crate) fn run_timeout_cap(&self) -> Option<Duration> {
        self.timeout_cap
    }

    /// The request's own timeout, lowered to the run-wide cap when that is shorter or the
    /// request has none.
    fn effective_timeout(&self, req: &ResolvedRequest) -> Option<Duration> {
        let own = req.timeout().filter(|t| !t.is_zero());
        self.timeout_cap
            .filter(|cap| own.is_none_or(|t| t > *cap))
            .or(own)
    }

    /// The run-wide cap when it, not the request's own timeout, set the hop deadline.
    fn run_wide(&self, req: &ResolvedRequest) -> Option<Duration> {
        let own = req.timeout().filter(|t| !t.is_zero());
        self.timeout_cap.filter(|cap| own.is_none_or(|t| t > *cap))
    }

    /// The whole send: read the body's files, then run Bruno's redirect loop, keeping each
    /// completed hop in `buf`.
    #[expect(
        clippy::too_many_arguments,
        reason = "each slot of the send tag is its own borrow"
    )]
    async fn exchange(
        &self,
        req: &ResolvedRequest,
        buf: &mut HopBuffer,
        pac: &mut PacSend,
        stream: Option<(&StreamOptions, &CancelHandle)>,
        preloaded: Option<&Preloaded>,
        raw: Option<&RawUpgrade>,
        grpc: Option<&GrpcLeg>,
    ) -> Result<Response, ExecError> {
        let urls = Arc::clone(&buf.urls);
        // Read the cookie switches once, so every hop of this send follows one policy. A request
        // can only turn the jar off for itself, never back on.
        let store_cookies = self.store_cookies_enabled() && !req.cookies_disabled();
        let send_cookies = self.send_cookies_enabled() && !req.cookies_disabled();
        // A secret in the host is refused before the policy is asked, so it never reaches a lookup.
        let guarded = self.guarded();
        if guarded && let Some(host) = req.secret_in_host() {
            return Err(ExecError::SecretInHost {
                host: host.to_owned(),
            });
        }
        // Likewise a secret in the collection's proxy address, before the policy sees that host.
        if guarded
            && matches!(req.network().proxy(), RequestProxy::Custom { .. })
            && req.network().secret_in_proxy()
        {
            return Err(ExecError::SecretInProxy);
        }
        let invalid = |message: String| ExecError::InvalidRequest { message };
        if let Some(problem) = req.header_problem() {
            return Err(invalid(problem.to_owned()));
        }
        // Detected on the sent body, so it sees what a pre-request script left.
        let subscription = match req.body() {
            Body::Text(text) if req.graphql() => detect(text).map_err(invalid)?,
            _ => None,
        };
        // NTLM's negotiate legs would each carry the upgrade headers, so it is refused up front.
        if matches!(req.send_auth(), Some(SendAuth::Ntlm { .. })) {
            if subscription.is_some() {
                return Err(invalid(
                    "NTLM is not supported for subscriptions".to_owned(),
                ));
            }
            if raw.is_some() {
                return Err(invalid(
                    "NTLM is not supported for WebSocket connections".to_owned(),
                ));
            }
        }
        let upgrading = subscription.is_some() || raw.is_some();
        // A forwarding proxy cannot carry h2c either, so a gRPC call is held to the same rule.
        let tunnelled = upgrading || grpc.is_some();
        // A forwarding HTTP proxy drops the upgrade, so plain ws must tunnel or go direct.
        let through_http_proxy = |url: &Url, proxy: Option<&ResolvedProxy>| {
            if url.scheme() == "http"
                && proxy.is_some_and(|p| matches!(p.scheme(), "http" | "https"))
            {
                let (what, safe) = if grpc.is_some() {
                    ("grpc:// call", "grpcs://")
                } else if raw.is_some() {
                    ("ws:// connection", "wss://")
                } else {
                    ("ws:// subscription", "wss://")
                };
                return Err(invalid(format!(
                    "a {what} cannot pass through an HTTP proxy; \
                     use {safe} or bypass the proxy for this host"
                )));
            }
            Ok(())
        };
        let mut url =
            Url::parse(req.url()).map_err(|e| invalid(format!("{}: {e}", urls.show(req.url()))))?;
        // A gRPC call is always a POST to its method's path.
        if let Some(leg) = grpc {
            url.set_path(leg.path());
        }
        let socket = uds::split(&url).map_err(invalid)?;
        let mut method = Method::from_bytes(req.method().as_bytes())
            .map_err(|_| invalid(format!("bad method {:?}", req.method())))?;
        if grpc.is_some() {
            method = Method::POST;
        }
        let rule = rule_for(req.network().proxy(), &self.network);
        // The first hop and its proxy are judged before the body, so a refusal costs no file read.
        // A gRPC call may stream for as long as it likes; its own deadline bounds it instead.
        let timeout = grpc.map_or_else(|| self.effective_timeout(req), |_| None);
        let run_wide = grpc.map_or_else(|| self.run_wide(req), |_| None);
        let mut hop_deadline = Deadline::after(timeout);
        let overrides = sorted_overrides(req.network().host_overrides());
        self.check_insecure_hop(req, &url, 0, &overrides, false)?;
        let (hop_rule, mut pac_line) = self
            .hop_rule(&rule, &url, 0, pac, &hop_deadline, &overrides, &urls)
            .await?;
        let mut proxy = self.check_route(&hop_rule, &url, 0, &overrides)?;
        self.check_insecure_hop(req, &url, 0, &overrides, proxy.is_some())?;
        if tunnelled {
            through_http_proxy(&url, proxy.as_ref())?;
        }
        confine(req)?;
        // Read on every send, so an edited certificate or key takes effect on the next one;
        // under a network check, from the bytes the check hashed.
        let identity = match req.network().certificate() {
            Some(cert) => Some(load_identity(cert, preloaded).await?),
            None => None,
        };
        // The call's metadata and tonic's headers replace the item's, which may hold the
        // reserved names the target left out.
        let mut headers = match grpc {
            Some(leg) => leg.headers().to_vec(),
            None => req.headers().to_vec(),
        };
        let mut body = match req.body() {
            _ if grpc.is_some() => Vec::new(),
            Body::Text(text) => text.as_bytes().to_vec(),
            Body::FormUrlEncoded(pairs) => form_payload(pairs).into_bytes(),
            Body::None => Vec::new(),
            Body::Bytes(bytes) => bytes.clone(),
            // Files are read once here, so a missing one fails before any hop and a 307 or 308
            // resends the same bytes. The reads yield, so a cancel does not wait for them.
            Body::Multipart(parts) => {
                let boundary = multipart_boundary(&mut headers);
                multipart::encode(parts, &boundary, req.file_scope())
                    .await
                    .map_err(|(path, err)| file_error(req, &path, err))?
            }
            Body::File { path, .. } => req
                .file_scope()
                .read_body_async(path)
                .await
                .map_err(|err| file_error(req, path, err))?,
        };
        // One WSSE value per send, so every hop carries the same nonce; it replaces a user X-WSSE.
        if let Some(SendAuth::Wsse { username, password }) = req.send_auth() {
            let nonce = wsse::nonce().ok_or_else(|| ExecError::Transport {
                url: urls.show(url.as_str()),
                message: "the OS random generator failed, so no WSSE nonce".to_owned(),
            })?;
            headers.retain(|(n, _)| !n.eq_ignore_ascii_case("x-wsse"));
            let created = wsse::created_now();
            let value = wsse::header(username, password, &nonce, &created);
            // The digest and nonce are derived from the password, so each is redacted on its own.
            buf.place(&value);
            buf.place(&wsse::password_digest(password, &nonce, &created));
            buf.place(&nonce);
            headers.push(("X-WSSE".to_owned(), value));
        }
        // A handshake is a bodiless GET carrying the upgrade headers, set before the hop loop so
        // cookies, auth and signing all see it; a subscription's 3xx is never followed.
        let mut ws_key: Option<String> = None;
        if upgrading {
            method = Method::GET;
            body = Vec::new();
            // The handshake's own upgrade headers replace any the item set, so none goes twice;
            // a user-set Sec-WebSocket-Protocol is sent as is in place of the offer.
            let pinned = headers
                .iter()
                .any(|(n, _)| n.eq_ignore_ascii_case("sec-websocket-protocol"));
            // The key is a placeholder; every pass of the loop writes a fresh one in place.
            let upgrade = handshake::upgrade_headers("");
            let names: Vec<&str> = upgrade.iter().map(|(n, _)| n.as_str()).collect();
            drop_headers(&mut headers, &["content-type", "content-length"]);
            drop_headers(&mut headers, &names);
            headers.extend(upgrade);
            if subscription.is_some() && !pinned {
                headers.push((
                    "Sec-WebSocket-Protocol".to_owned(),
                    handshake::OFFER.to_owned(),
                ));
            }
        }
        // Empty unless upgrading; a raw upgrade's reply must choose one of these.
        let offered = handshake::offered(&headers);
        let limit = if req.follow_redirects() && subscription.is_none() && grpc.is_none() {
            req.max_redirects()
        } else {
            0
        };
        // One client per concrete rule: outside PAC it re-routes every hop itself; under PAC a hop
        // the script sends elsewhere swaps in that rule's client, so pools never cross proxies.
        // A request that omits Accept-Encoding asked for no coding, so its body is kept as sent.
        let decode_coding = !omits(req.omitted_headers(), "Accept-Encoding");
        let mut key = ClientKey {
            rule: hop_rule,
            identity,
            overrides: Arc::clone(&overrides),
            http1_only: upgrading,
            insecure: self.skips_check(req),
            http_version: match grpc {
                Some(_) => HttpVersionPolicy::Http2PriorKnowledge,
                None => (self.force_http_version)
                    .or(req.http_version())
                    .unwrap_or(self.http_version),
            },
            unix_socket: socket.as_ref().map(uds::SocketTarget::path),
            grpc: grpc.map(|leg| {
                if leg.tls() {
                    GrpcWire::Tls
                } else {
                    GrpcWire::Plain
                }
            }),
        };
        let mut client = self.clients.get(&key, |key| self.build_client(key))?;
        let mut followed = 0;
        let mut total = Duration::ZERO;
        // SigV4 signs hops on the first URL's origin until a hop leaves it; digest answers one
        // challenge per send, its header living only on the retried hop.
        let first_url = url.clone();
        let mut left_origin = false;
        let mut digest_tried = false;
        let mut digest_header: Option<String> = None;

        // Each pass sends one hop; a followable 3xx rewrites the loop state for the next one,
        // anything else becomes the response.
        loop {
            // Every pass sends a fresh key, so a redirected or digest-retried handshake never
            // reuses one.
            if upgrading {
                let key = handshake::new_key().ok_or_else(|| ExecError::Transport {
                    url: urls.show(url.as_str()),
                    message: "could not create a WebSocket key: the OS random generator failed"
                        .to_owned(),
                })?;
                if let Some(slot) = headers
                    .iter_mut()
                    .find(|(n, _)| n.eq_ignore_ascii_case("sec-websocket-key"))
                {
                    slot.1 = key.clone();
                }
                ws_key = Some(key);
            }
            // Hops pushed from here on are this pass's, NTLM legs included.
            let first_new_hop = buf.hops.len();
            left_origin |= !uds::same_origin(&url, &first_url);
            // OAuth 1.0 signs before the hop's headers are built, so the length rule sees the
            // signed body; a later hop first sheds the previous hop's oauth_* parameters.
            let mut oauth1_authorization = None;
            if let Some(SendAuth::OAuth1(signer)) = req.send_auth() {
                let content_type = headers
                    .iter()
                    .find(|(n, _)| n.eq_ignore_ascii_case("content-type"))
                    .map(|(_, v)| v.clone());
                let length = body.len();
                if !buf.hops.is_empty() {
                    oauth1::strip(&mut url, content_type.as_deref(), &mut body);
                }
                if !left_origin {
                    let signed = oauth1::nonce()
                        .and_then(|nonce| {
                            let hop = oauth1::Hop {
                                method: method.as_str(),
                                url: &url,
                                content_type: content_type.as_deref(),
                                body: &body,
                            };
                            signer.sign(&hop, unix_now(), &nonce)
                        })
                        .map_err(|e| invalid(format!("could not sign the request: {e}")))?;
                    buf.place(&signed.signature);
                    url = signed.url;
                    body = signed.body;
                    if let Some(ct) = signed.content_type {
                        headers.retain(|(n, _)| !n.eq_ignore_ascii_case("content-type"));
                        headers.push((CONTENT_TYPE.to_string(), ct.to_owned()));
                    }
                    oauth1_authorization = signed.authorization;
                }
                // A body stripped or rewritten here no longer fits a length the user set by hand.
                if body.len() != length {
                    headers.retain(|(n, _)| !n.eq_ignore_ascii_case("content-length"));
                }
            }
            let transport = |e: reqwest::Error| {
                classify(
                    &url,
                    proxy.as_ref(),
                    followed as usize,
                    e,
                    grpc.is_some(),
                    &urls,
                )
            };
            // A connection lost mid-body keeps the head that arrived; a body that does not
            // decode, or a failure classified as something else, stays as it was.
            let body_fail = |fail: BodyFail, status: StatusCode, head: &HeaderMap| match fail.error
            {
                BodyError::Wire(e) => match transport(e) {
                    ExecError::Transport { url, message } => ExecError::body_cut(
                        url,
                        status.as_u16(),
                        lossy(head),
                        fail.received,
                        head.get(CONTENT_LENGTH)
                            .and_then(|v| v.to_str().ok())
                            .and_then(|v| v.trim().parse().ok()),
                        message,
                    ),
                    other => other,
                },
                BodyError::Decode(e) => ExecError::transport(
                    urls.show(url.as_str()),
                    format!("could not decode the response body: {e}"),
                ),
            };
            // When the jar has cookies for this hop, the first hop merges them into the own Cookie
            // headers as one header in the first one's place, the jar winning; a redirect hop sends
            // the jar's alone. A hop the jar has nothing for keeps the own headers intact.
            // The jar keys by host, and every socket shares the host `unix`, so a socket hop
            // neither sends nor stores cookies.
            let socket_hop = matches!(uds::split(&url), Ok(Some(_)));
            let jar_cookie = (send_cookies && !socket_hop)
                .then(|| self.jar.header_for(&url))
                .flatten();
            let is_cookie = |(name, _): &&(String, String)| name.eq_ignore_ascii_case("cookie");
            let mut sending: Vec<(String, String)> = match jar_cookie {
                None => headers.clone(),
                Some(jar) => {
                    let mut kept: Vec<_> =
                        headers.iter().filter(|h| !is_cookie(h)).cloned().collect();
                    match headers.iter().position(|h| is_cookie(&h)) {
                        Some(first) if followed == 0 => {
                            let own = headers.iter().filter(is_cookie).map(|(_, v)| v.as_str());
                            let value = merge_cookies(own.chain([jar.as_str()]));
                            kept.insert(first, (headers[first].0.clone(), value));
                        }
                        _ => kept.push((COOKIE.to_string(), jar)),
                    }
                    kept
                }
            };
            // hyper sends an empty body with no length at all, where Node writes `content-length: 0`
            // for every method outside its bodiless list.
            if body.is_empty()
                && grpc.is_none()
                && !NO_EMPTY_LENGTH.contains(&method)
                && !headers
                    .iter()
                    .any(|(n, _)| n.eq_ignore_ascii_case("content-length"))
            {
                sending.push((CONTENT_LENGTH.to_string(), "0".to_owned()));
            }
            if let Some(value) = oauth1_authorization {
                sending.retain(|(name, _)| !name.eq_ignore_ascii_case("authorization"));
                sending.push(("authorization".to_owned(), value));
            }
            // Signed last, over the headers exactly as this hop sends them.
            if let Some(SendAuth::AwsV4(sigv4)) = req.send_auth()
                && !left_origin
            {
                let signed = sigv4
                    .sign(method.as_str(), &url, &sending, &body, SystemTime::now())
                    .map_err(|e| invalid(format!("could not sign the request: {e}")))?;
                sending
                    .retain(|(name, _)| !signed.iter().any(|(s, _)| s.eq_ignore_ascii_case(name)));
                // The whole value and the bare signature, since a server may echo either.
                for (name, value) in &signed {
                    if name.eq_ignore_ascii_case("authorization") {
                        buf.place(value);
                        if let Some((_, sig)) = value.rsplit_once("Signature=") {
                            buf.place(sig);
                        }
                    }
                }
                sending.extend(signed);
            }
            // EdgeGrid signs this hop over its own headers plus the client's defaults and the
            // Cookie it sends (merged with the jar's or the jar's alone), never what the HTTP
            // stack adds (Host, Content-Length). Its tokens go in clear, so a hop off the first
            // origin is signed only when forwarding is on.
            if let Some(SendAuth::EdgeGrid(signer)) = req.send_auth()
                && (!left_origin || req.forward_authorization_header())
            {
                let mut signable: Vec<_> =
                    headers.iter().filter(|h| !is_cookie(h)).cloned().collect();
                signable.extend(sending.iter().filter(is_cookie).cloned());
                for (name, value) in &defaults_without(req.omitted_headers()) {
                    if !signable
                        .iter()
                        .any(|(n, _)| n.eq_ignore_ascii_case(name.as_str()))
                    {
                        signable.push((name.to_string(), lossy_value(value)));
                    }
                }
                let text;
                let payload = if matches!(req.body(), Body::Text(_) | Body::FormUrlEncoded(_)) {
                    text = String::from_utf8_lossy(&body);
                    edgegrid::Payload::Text(&text)
                } else {
                    edgegrid::Payload::Bytes(&body)
                };
                let value = signer
                    .sign(&edgegrid::Outgoing {
                        method: method.as_str(),
                        url: &url,
                        headers: &signable,
                        payload,
                    })
                    .map_err(|e| invalid(format!("could not sign the request: {e}")))?;
                buf.place(&value);
                sending.retain(|(n, _)| !n.eq_ignore_ascii_case("authorization"));
                sending.push(("authorization".to_owned(), value));
            }
            // Hawk binds this hop's method, target, host and port (and body hash when asked)
            // under a fresh nonce; like EdgeGrid, an off-origin hop is signed only when forwarding.
            if let Some(SendAuth::Hawk(signer)) = req.send_auth()
                && (!left_origin || req.forward_authorization_header())
            {
                let content_type = sending
                    .iter()
                    .find(|(n, _)| n.eq_ignore_ascii_case("content-type"))
                    .map(|(_, v)| v.as_str());
                let signed = signer
                    .sign(&hawk::Outgoing {
                        method: method.as_str(),
                        url: &url,
                        content_type,
                        body: &body,
                    })
                    .map_err(|e| invalid(format!("could not sign the request: {e}")))?;
                buf.place(&signed.header);
                buf.place(&signed.mac);
                sending.retain(|(n, _)| !n.eq_ignore_ascii_case("authorization"));
                sending.push(("authorization".to_owned(), signed.header));
            }
            if let Some(value) = digest_header.take() {
                buf.place(&value);
                sending.push(("authorization".to_owned(), value));
            }
            // A URL carrying `user:pass@` sends the Basic reqwest builds from it as its only
            // Authorization, so whatever this hop would otherwise send gives way to it.
            let userinfo = url_credentials(&url);
            if userinfo.is_some() {
                sending.retain(|(n, _)| !n.eq_ignore_ascii_case("authorization"));
            }
            // A socket hop puts its request path on a localhost URL, as curl does.
            let wire = match uds::split(&url).map_err(invalid)? {
                Some(target) => target.wire,
                None => url.clone(),
            };
            let mut builder = client.request(method.clone(), wire);
            // As bytes: a value may hold UTF-8, which a header built from a string refuses.
            for (name, value) in &sending {
                builder = builder.header(name, value.as_bytes());
            }
            // The defaults are added here, not on the shared client, so each request can omit
            // its own; one the request sets itself is never added twice. A gRPC call takes only
            // the User-Agent, since the others describe an HTTP body it does not have.
            for (name, value) in &defaults_without(req.omitted_headers()) {
                if (grpc.is_none() || *name == USER_AGENT)
                    && !sending
                        .iter()
                        .any(|(n, _)| n.eq_ignore_ascii_case(name.as_str()))
                {
                    builder = builder.header(name, value);
                }
            }
            // The streaming body can be taken once only, so a gRPC call is never resent.
            if let Some(leg) = grpc {
                if let Some(stream) = leg.take_body() {
                    builder = builder.body(stream);
                }
            } else if !body.is_empty() {
                builder = builder.body(body.clone());
            }
            let request = builder.build().map_err(transport)?;
            // The whole value and the bare credential, since a server may echo either.
            if let Some(password) = userinfo.as_ref().and_then(|(_, p)| p.as_deref())
                && !password.is_empty()
            {
                buf.place(password);
            }
            if userinfo.is_some()
                && let Some(basic) = request.headers().get(AUTHORIZATION)
                && let Ok(basic) = basic.to_str()
            {
                buf.place(basic);
                if let Some((_, token)) = basic.split_once(' ') {
                    buf.place(token);
                }
            }
            let mut sent = sent_headers(&request);
            buf.unanswered = Some(SentRequest {
                method: method.to_string(),
                url: url.to_string(),
                headers: sent.clone(),
            });
            // The log shows the first hop's bytes as sent, after any OAuth 1.0 body signing.
            if buf.record && buf.first_body.is_none() {
                let kept = body[..body.len().min(HOP_BODY_LIMIT)].to_vec();
                buf.first_body = Some((kept, body.len() as u64));
            }
            let started = Instant::now();
            // One deadline per hop, over its PAC lookup, headers and body; it started with the
            // lookup. A digest retry is a fresh leg.
            let mut leg = hop_deadline;
            // The hop's deadline ran out, so the error names it, and the cap when that set it; a
            // saved body's idle window names neither.
            let timed_out = || ExecError::Timeout {
                url: urls.show(url.as_str()),
                run_wide,
                limit: timeout,
            };
            // A hop in NTLM mode runs its three legs on a pinned connection; negotiate pushes the
            // earlier legs onto the timeline and this loop records the last.
            let mut ntlm_sent = None;
            let mut ntlm_warning = None;
            let mut leg_started = started;
            // Set for a plain send only: the recorder and the instant its headers arrived.
            let mut measured = None;
            let res = match req.send_auth() {
                Some(SendAuth::Ntlm {
                    username,
                    password,
                    domain,
                }) if userinfo.is_none()
                    && (!left_origin || req.forward_authorization_header()) =>
                {
                    let creds = ntlm::Credentials {
                        username,
                        password,
                        domain,
                        workstation: "",
                    };
                    let done = self
                        .negotiate(
                            request,
                            &key,
                            &creds,
                            &url,
                            proxy.as_ref(),
                            followed as usize,
                            store_cookies,
                            timeout,
                            run_wide,
                            leg,
                            pac_line.as_deref(),
                            buf,
                        )
                        .await?;
                    ntlm_sent = done.authorization;
                    ntlm_warning = done.warning;
                    leg_started = done.started;
                    total += done.earlier;
                    leg = done.deadline;
                    done.response
                }
                _ => {
                    // An idempotent request whose pooled connection died unanswered is resent once
                    // on a fresh one, as curl and browsers do; the server never saw the first try.
                    let spare = (is_idempotent(&method) && grpc.is_none())
                        .then(|| request.try_clone())
                        .flatten();
                    let mut recorder = Recorder::new();
                    let mut sent_once = leg
                        .run(crate::timing::scope(&recorder, client.execute(request)))
                        .await
                        .ok_or_else(timed_out)?;
                    if let (Err(e), Some(again)) = (&sent_once, spare)
                        && !recorder.connected()
                        && is_stale_connection(e)
                    {
                        recorder = Recorder::new();
                        sent_once = leg
                            .run(crate::timing::scope(&recorder, client.execute(again)))
                            .await
                            .ok_or_else(timed_out)?;
                    }
                    let res = sent_once.map_err(transport)?;
                    measured = Some((recorder, Instant::now()));
                    res
                }
            };
            if let Some(value) = ntlm_sent {
                sent.retain(|(n, _)| !n.eq_ignore_ascii_case("authorization"));
                sent.push(("authorization".to_owned(), value));
            }
            let status = res.status();
            let version = HttpVersion::from_wire(res.version());
            let remote_addr = res.remote_addr();
            let local_addr = crate::connection::local_addr(&res);
            let tls = crate::connection::tls_details(&res, !key.insecure);
            let response_header_size =
                crate::connection::response_header_size(status, res.headers());
            if version == Some(HttpVersion::Http2) {
                strip_h2_connection_headers(&mut sent);
            }
            let hop_headers = res.headers().clone();
            // Decoded as UTF-8 rather than visible ASCII, as reqwest's jar did, so `sid=café` is kept.
            let set_cookies = hop_headers.get_all(SET_COOKIE).iter().map(|v| v.as_bytes());
            let hop_cookies = if store_cookies && !socket_hop {
                self.jar.store(set_cookies, &url)
            } else {
                crate::cookies::not_stored(set_cookies)
            };
            // Whether this hop ends the exchange is known from its status and headers alone: a
            // digest challenge to answer or a redirect to follow makes it a hop to drain.
            let challenge = match req.send_auth() {
                Some(SendAuth::Digest { .. })
                    if status == StatusCode::UNAUTHORIZED
                        && !digest_tried
                        && userinfo.is_none()
                        && !headers
                            .iter()
                            .any(|(n, _)| n.eq_ignore_ascii_case("authorization")) =>
                {
                    digest::parse_challenge(
                        hop_headers
                            .get_all(WWW_AUTHENTICATE)
                            .iter()
                            .filter_map(|v| v.to_str().ok()),
                    )
                }
                _ => None,
            };
            // A redirect with a usable Location is followed below the limit; at the limit it
            // ends the exchange, and the response says the limit stopped it.
            let target = (challenge.is_none() && REDIRECTS.contains(&status.as_u16()))
                .then(|| hop_headers.get("location")?.to_str().ok())
                .flatten()
                .and_then(|location| uds::join(&url, location));
            let stopped_at_limit = target.is_some() && limit > 0 && followed >= limit;
            let next = target.filter(|_| followed < limit);
            // A refused handshake names the ws URL and why; it is a response, not an ExecError.
            let refused = |why: String| {
                StreamEnd::Error(format!(
                    "WebSocket handshake to {} failed: {why}",
                    handshake::ws_url(&urls, &url)
                ))
            };
            // A 101 to a subscription is judged once; its verdict names the codec or the refusal.
            let reply = (subscription.is_some()
                && challenge.is_none()
                && status == StatusCode::SWITCHING_PROTOCOLS)
                .then(|| {
                    handshake::check_reply(ws_key.as_deref().unwrap_or_default(), &hop_headers)
                });
            // A raw upgrade's 101 is judged against the key and the subprotocols it offered.
            let raw_reply =
                (raw.is_some() && challenge.is_none() && status == StatusCode::SWITCHING_PROTOCOLS)
                    .then(|| {
                        handshake::check_raw_reply(
                            ws_key.as_deref().unwrap_or_default(),
                            &offered,
                            &hop_headers,
                        )
                    });
            // A refusal that is not a 101 names the status, and where a redirect pointed.
            let why = || {
                let mut why = status.to_string();
                if let Some(location) = hop_headers.get("location") {
                    why.push_str(&format!(
                        " (Location: {})",
                        urls.show(&String::from_utf8_lossy(location.as_bytes()))
                    ));
                }
                why
            };
            let read = match (stream, &subscription) {
                // A gRPC reply is left whole in the slot, so tonic reads its messages and
                // trailers; the hop records the head only. A non-200 without a gRPC status (a
                // redirect, a proxy's page) is no reply, and its body is never read.
                _ if let Some(leg) = grpc
                    && challenge.is_none()
                    && next.is_none() =>
                {
                    if status == StatusCode::OK || hop_headers.contains_key("grpc-status") {
                        leg.put_reply(res);
                    }
                    BodyRead {
                        bytes: Vec::new(),
                        size: 0,
                        encoded_size: None,
                        truncated: false,
                        end: None,
                        file: None,
                    }
                }
                // A raw upgrade's final answer that is not a 101 is its refusal; a followable
                // redirect and a digest challenge fall through to the plain read.
                _ if raw.is_some()
                    && challenge.is_none()
                    && next.is_none()
                    && status != StatusCode::SWITCHING_PROTOCOLS =>
                {
                    let why = why();
                    let read = leg
                        .run(read_body(
                            WireBody::new(res, decode_coding),
                            self.max_body_bytes,
                        ))
                        .await
                        .ok_or_else(timed_out)?
                        .map_err(|f| body_fail(f, status, &hop_headers))?;
                    BodyRead {
                        end: Some(refused(why)),
                        ..read
                    }
                }
                _ if let Some(Err(why)) = &raw_reply => BodyRead {
                    bytes: Vec::new(),
                    size: 0,
                    encoded_size: None,
                    truncated: false,
                    end: Some(refused(why.clone())),
                    file: None,
                },
                _ if let (Some(slot), Some(Ok(protocol))) = (raw, &raw_reply) => {
                    let io = leg
                        .run(res.upgrade())
                        .await
                        .ok_or_else(timed_out)?
                        .map_err(transport)?;
                    slot.put(Opened {
                        io,
                        protocol: protocol.clone(),
                    });
                    BodyRead {
                        bytes: Vec::new(),
                        size: 0,
                        encoded_size: None,
                        truncated: false,
                        end: None,
                        file: None,
                    }
                }
                (_, Some(_))
                    if challenge.is_none() && status != StatusCode::SWITCHING_PROTOCOLS =>
                {
                    let why = why();
                    let read = leg
                        .run(read_body(
                            WireBody::new(res, decode_coding),
                            self.max_body_bytes,
                        ))
                        .await
                        .ok_or_else(timed_out)?
                        .map_err(|f| body_fail(f, status, &hop_headers))?;
                    BodyRead {
                        end: Some(refused(why)),
                        ..read
                    }
                }
                (_, Some(_)) if let Some(Err(why)) = &reply => BodyRead {
                    bytes: Vec::new(),
                    size: 0,
                    encoded_size: None,
                    truncated: false,
                    end: Some(refused(why.clone())),
                    file: None,
                },
                (_, Some(plan)) if let Some(Ok(codec)) = reply => {
                    // A send that does not stream is bounded, since a subscription never ends
                    // on its own.
                    let fallback = (
                        StreamOptions::new().limits(unstreamed_limits(timeout)),
                        CancelHandle::new(),
                    );
                    let (options, cancel) = stream.unwrap_or((&fallback.0, &fallback.1));
                    let upgraded = leg
                        .run(res.upgrade())
                        .await
                        .ok_or_else(timed_out)?
                        .map_err(transport)?;
                    // Created before the socket speaks, so a bad path fails before
                    // `connection_init`; the transcript is saved whatever ends it.
                    let write_fail = |path: &Path, e: std::io::Error| ExecError::Transport {
                        url: urls.show(url.as_str()),
                        message: format!("could not write {}: {e}", path.display()),
                    };
                    let mut file = match &options.body_file {
                        Some(path) => Some(
                            TempBody::create(path)
                                .await
                                .map_err(|e| write_fail(path, e))?,
                        ),
                        None => None,
                    };
                    let ws = WebSocketStream::from_raw_socket(upgraded, Role::Client, None).await;
                    let _armed = Armed(cancel);
                    cancel.arm();
                    if let Some(sink) = &options.sink {
                        let (timeline, hidden) = buf.so_far(req);
                        sink(StreamEvent::Started {
                            status: status.as_u16(),
                            headers: lossy(&hop_headers),
                            event_stream: true,
                            timeline,
                            hidden,
                        });
                    }
                    let session = socket::Session {
                        codec,
                        payload: plan.payload.clone(),
                        ack_wait: ack_wait(timeout),
                        sink: options.sink.as_ref(),
                        cancel,
                        limits: options.limits,
                        cap: self
                            .max_body_bytes
                            .or(options.limits.max_bytes)
                            .unwrap_or(DEFAULT_STREAM_CAP),
                    };
                    let transcript = socket::run(ws, session).await;
                    if let (Some(temp), Some(path)) = (&mut file, &options.body_file) {
                        temp.write(&transcript.bytes)
                            .await
                            .map_err(|e| write_fail(path, e))?;
                    }
                    BodyRead {
                        bytes: transcript.bytes,
                        size: transcript.size,
                        encoded_size: None,
                        truncated: transcript.truncated,
                        end: Some(transcript.end),
                        file,
                    }
                }
                (Some((options, cancel)), _) if challenge.is_none() && next.is_none() => {
                    let (timeline, hidden) = buf.so_far(req);
                    let wire = StreamHead {
                        timeline,
                        hidden,
                        status: status.as_u16(),
                        headers: lossy(&hop_headers),
                        event_stream: hop_headers
                            .get(CONTENT_TYPE)
                            .and_then(|v| v.to_str().ok())
                            .is_some_and(crate::sse::is_event_stream),
                    };
                    read_streaming(
                        WireBody::new(res, decode_coding),
                        wire,
                        &leg,
                        timeout,
                        options,
                        cancel,
                        self.max_body_bytes,
                    )
                    .await
                    .map_err(|e| match e {
                        ReadFail::Timeout => timed_out(),
                        ReadFail::Idle => ExecError::timeout(urls.show(url.as_str())),
                        ReadFail::Body(f) => body_fail(f, status, &hop_headers),
                        ReadFail::Stopped => ExecError::Transport {
                            url: urls.show(url.as_str()),
                            message: "stopped before the whole body was saved".to_owned(),
                        },
                        ReadFail::Write(path, e) => ExecError::Transport {
                            url: urls.show(url.as_str()),
                            message: format!("could not write {}: {e}", path.display()),
                        },
                    })?
                }
                _ => leg
                    .run(read_body(
                        WireBody::new(res, decode_coding),
                        self.max_body_bytes,
                    ))
                    .await
                    .ok_or_else(timed_out)?
                    .map_err(|f| body_fail(f, status, &hop_headers))?,
            };
            let BodyRead {
                bytes,
                size,
                encoded_size,
                truncated,
                end: stream_end,
                file,
            } = read;
            let elapsed = leg_started.elapsed();
            total += elapsed;
            let timing = measured.map(|(recorder, headers_at)| {
                let tls = url.scheme() == "https";
                recorder.finish(started, headers_at, Instant::now(), tls, proxy.is_some())
            });
            buf.hops.push(Hop {
                method: method.to_string(),
                url: url.to_string(),
                request_headers: sent,
                status: status.as_u16(),
                response_headers: lossy(&hop_headers),
                elapsed,
                // Capped so a large upload does not live twice for as long as the Response does.
                request_body: body[..body.len().min(HOP_BODY_LIMIT)].to_vec(),
                request_body_size: body.len() as u64,
                pac: pac_line.clone(),
                timing,
                cookies: hop_cookies,
                version,
                remote_addr,
                local_addr,
                tls,
                response_header_size,
                via_proxy: proxy.is_some(),
                override_from: None,
            });
            buf.unanswered = None;
            for hop in &mut buf.hops[first_new_hop..] {
                hop.override_from = label_for(&overrides, &hop.url);
            }

            // A 401 digest challenge is answered once, on the same URL, outside the redirect count.
            if let Some(challenge) = challenge
                && let Some(SendAuth::Digest { username, password }) = req.send_auth()
            {
                let cnonce = digest::new_cnonce().ok_or_else(|| ExecError::Transport {
                    url: urls.show(url.as_str()),
                    message: "the OS random generator failed, so no digest nonce".to_owned(),
                })?;
                let uri = &url[url::Position::BeforePath..url::Position::AfterQuery];
                digest_tried = true;
                hop_deadline = Deadline::after(timeout);
                digest_header = Some(digest::authorization(
                    &challenge,
                    username,
                    password,
                    method.as_str(),
                    uri,
                    &cnonce,
                ));
                continue;
            }

            let Some(next) = next else {
                // Renaming is the commit: an error above this line dropped the guard and the
                // temp file with it.
                let saved = match file {
                    Some(file) => {
                        Some(
                            file.commit()
                                .await
                                .map_err(|(path, e)| ExecError::Transport {
                                    url: urls.show(url.as_str()),
                                    message: format!("could not write {}: {e}", path.display()),
                                })?,
                        )
                    }
                    None => None,
                };
                let mut response = Response::new(status.as_u16())
                    .with_status_text(status.canonical_reason().unwrap_or(""))
                    .with_url(url.as_str())
                    .with_url_mask(req.url_mask().clone())
                    .with_hidden_values(buf.hidden(req));
                for (name, value) in &hop_headers {
                    response = response.with_header(name, lossy_value(value));
                }
                let text = decode(&hop_headers, &bytes);
                response = response
                    .with_body(bytes, text)
                    .with_response_time(total)
                    .with_timeline(std::mem::take(&mut buf.hops))
                    .with_redirects(followed as usize, stopped_at_limit)
                    .with_derived_credentials(derived_list(
                        std::mem::take(&mut buf.placed),
                        req.derived(),
                    ));
                if truncated {
                    response = response.with_truncated(size);
                }
                if let Some(encoded) = encoded_size {
                    response = response.with_encoded_size(encoded);
                }
                if let Some(end) = stream_end {
                    response = response.with_stream_end(end);
                }
                if let Some(path) = saved {
                    response = response.with_body_file(path);
                }
                if let Some(warning) = ntlm_warning {
                    response = response.with_warning(warning);
                }
                return Ok(response);
            };

            followed += 1;
            // Set before the checks and the proxy lookup, whose failure is this hop's as well.
            buf.redirected_to = Some(next.to_string());
            hop_deadline = Deadline::after(timeout);
            self.check_insecure_hop(req, &next, followed as usize, &overrides, false)?;
            let (next_rule, next_line) = self
                .hop_rule(
                    &rule,
                    &next,
                    followed as usize,
                    pac,
                    &hop_deadline,
                    &overrides,
                    &urls,
                )
                .await?;
            proxy = self.check_route(&next_rule, &next, followed as usize, &overrides)?;
            if raw.is_some() {
                through_http_proxy(&next, proxy.as_ref())?;
            }
            let proxied = proxy.is_some();
            self.check_insecure_hop(req, &next, followed as usize, &overrides, proxied)?;
            let next_socket = uds::split(&next)
                .map_err(invalid)?
                .as_ref()
                .map(uds::SocketTarget::path);
            if next_rule != key.rule || next_socket != key.unix_socket {
                key.rule = next_rule;
                key.unix_socket = next_socket;
                client = self.clients.get(&key, |key| self.build_client(key))?;
            }
            pac_line = next_line;
            // 301, 302 and 303 turn anything but HEAD into a bodiless GET.
            if matches!(
                status,
                StatusCode::MOVED_PERMANENTLY | StatusCode::FOUND | StatusCode::SEE_OTHER
            ) && method != Method::HEAD
            {
                method = Method::GET;
                body = Vec::new();
                drop_headers(&mut headers, &["content-type", "content-length"]);
            }
            // A cross-origin hop loses AWS signing headers always, as bruno-cli's does, and the
            // credentials (X-WSSE among them) unless forwardAuthorizationHeader is on.
            if !uds::same_origin(&next, &url) {
                headers.retain(|(name, _)| {
                    !name
                        .get(..6)
                        .is_some_and(|p| p.eq_ignore_ascii_case("x-amz-"))
                });
                if !req.forward_authorization_header() {
                    drop_headers(
                        &mut headers,
                        &["authorization", "proxy-authorization", "x-wsse"],
                    );
                }
            }
            url = next;
        }
    }
}

/// Reads a hop's decoded body chunk by chunk, keeping at most `limit` bytes. Past the limit
/// reading stops and the dropped response closes the connection.
async fn read_body(mut res: WireBody, limit: Option<u64>) -> Result<BodyRead, BodyFail> {
    let mut body = Vec::new();
    let mut size = 0u64;
    let mut truncated = false;
    while let Some(chunk) = res.chunk().await.map_err(|e| BodyFail::new(e, &res))? {
        size += chunk.len() as u64;
        if let Some(limit) = limit {
            let room =
                usize::try_from(limit.saturating_sub(body.len() as u64)).unwrap_or(usize::MAX);
            if chunk.len() > room {
                body.extend_from_slice(&chunk[..room]);
                truncated = true;
                break;
            }
        }
        body.extend_from_slice(&chunk);
    }
    Ok(BodyRead {
        bytes: body,
        size,
        encoded_size: res.encoded_size(),
        truncated,
        end: None,
        file: None,
    })
}

/// A body read that failed, with the wire bytes that had arrived by then.
struct BodyFail {
    error: BodyError,
    received: u64,
}

impl BodyFail {
    fn new(error: BodyError, res: &WireBody) -> BodyFail {
        BodyFail {
            error,
            received: res.wire_size(),
        }
    }
}

/// What a hop's body read produced.
struct BodyRead {
    bytes: Vec<u8>,
    size: u64,
    /// The compressed bytes read, for a body decoded from its `Content-Encoding`.
    encoded_size: Option<u64>,
    truncated: bool,
    end: Option<StreamEnd>,
    file: Option<TempBody>,
}

/// A body being written to a hidden sibling of its target, deleted on drop unless committed.
struct TempBody {
    target: PathBuf,
    temp: PathBuf,
    file: Option<tokio::fs::File>,
    handover: Arc<Handover>,
}

/// What a body shares with the blocking task that renames its file, which outlives a cancel.
#[derive(Default)]
struct Handover {
    cancelled: AtomicBool,
    /// Whether a cancel has nothing left to remove: the file left its temporary name, which
    /// another body may have taken since, or the task failed and did what it could to remove it.
    /// Locked while the file is renamed or removed: on Windows a removal that overlaps the
    /// rename could delete the file at the target.
    settled: Mutex<bool>,
}

impl Handover {
    /// Renames the finished `temp` over `target` unless cancelled, and removes it otherwise.
    /// Blocks for up to half a second on Windows while another program holds one of them.
    fn install(&self, temp: &Path, target: &Path, ours: &Fingerprint) -> std::io::Result<()> {
        let mut settled = self.settled.lock().unwrap_or_else(PoisonError::into_inner);
        if *settled {
            return Err(std::io::Error::other("cancelled before the body was saved"));
        }
        let wanted = || !self.cancelled.load(Ordering::SeqCst);
        let renamed = file_replace::rename_while(temp, target, None, ours, wanted);
        *settled = true;
        renamed
    }

    /// Cancels a rename that has not happened yet and removes `temp`, without waiting: a rename
    /// under way sees the flag and removes the file itself.
    fn cancel(&self, temp: &Path) {
        self.cancelled.store(true, Ordering::SeqCst);
        let mut settled = match self.settled.try_lock() {
            Ok(settled) => settled,
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
            Err(TryLockError::WouldBlock) => return,
        };
        if !*settled {
            // A removal that failed leaves the name taken, so the task may still try its own.
            *settled = match std::fs::remove_file(temp) {
                Ok(()) => true,
                Err(e) => e.kind() == std::io::ErrorKind::NotFound,
            };
        }
    }
}

impl TempBody {
    /// Creates `.<name>.apinata-part` next to `target`, or a numbered variant if that name is taken.
    async fn create(target: &Path) -> Result<TempBody, std::io::Error> {
        let name = target
            .file_name()
            .ok_or_else(|| std::io::Error::other("the path has no file name"))?;
        let mut part = std::ffi::OsString::from(".");
        part.push(name);
        part.push(".apinata-part");
        // create_new refuses any existing entry, a symlink included, so a planted link is never followed.
        const ATTEMPTS: u32 = 8;
        let mut found = None;
        for n in 0..ATTEMPTS {
            let mut candidate = part.clone();
            if n > 0 {
                candidate.push(format!(".{n}"));
            }
            let temp = target.with_file_name(candidate);
            // Created synchronously: no await between the file existing and TempBody owning it,
            // so a cancel cannot leak it.
            let mut open = std::fs::OpenOptions::new();
            open.write(true).create_new(true);
            match open.open(&temp) {
                Ok(file) => {
                    found = Some((temp, tokio::fs::File::from_std(file)));
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        let Some((temp, file)) = found else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                format!("no free temporary name next to the path after {ATTEMPTS} attempts"),
            ));
        };
        Ok(TempBody {
            target: target.to_owned(),
            temp,
            file: Some(file),
            handover: Arc::default(),
        })
    }

    async fn write(&mut self, bytes: &[u8]) -> Result<(), std::io::Error> {
        use tokio::io::AsyncWriteExt;
        match &mut self.file {
            Some(file) => file.write_all(bytes).await,
            None => Ok(()),
        }
    }

    /// Flushes, closes and renames the temp file over the target, returning the target.
    /// A symlink at the target is replaced by the file, never written through.
    /// Dropping the future cancels it: the old target stays unless the rename already happened.
    async fn commit(mut self) -> Result<PathBuf, (PathBuf, std::io::Error)> {
        use tokio::io::AsyncWriteExt;
        let done = async {
            if let Some(mut file) = self.file.take() {
                file.flush().await?;
            }
            let (temp, target) = (self.temp.clone(), self.target.clone());
            let handover = Arc::clone(&self.handover);
            // Taken before the task starts, which may be after a cancel freed the name.
            let ours = Fingerprint::of(&temp);
            tokio::task::spawn_blocking(move || handover.install(&temp, &target, &ours))
                .await
                .unwrap_or_else(|_| Err(std::io::Error::other("background task failed")))
        };
        match done.await {
            Ok(()) => Ok(self.target.clone()),
            Err(e) => Err((self.target.clone(), e)),
        }
    }
}

impl Drop for TempBody {
    fn drop(&mut self) {
        self.file = None;
        self.handover.cancel(&self.temp);
    }
}

/// The final hop's status line and headers, as the sink's `Started` event reports them.
struct StreamHead {
    status: u16,
    headers: Vec<(String, String)>,
    event_stream: bool,
    timeline: Vec<Hop>,
    hidden: HiddenValues,
}

/// Why a streamed read failed rather than ended.
enum ReadFail {
    /// The hop's deadline ran out.
    Timeout,
    /// A saved plain body sent nothing for the idle window.
    Idle,
    Body(BodyFail),
    /// Stop ended a plain body that was being saved, so there is no whole body to commit.
    Stopped,
    /// Writing the body file at this path failed.
    Write(PathBuf, std::io::Error),
}

/// Disarms Stop when the read ends or the exchange is dropped by a cancel.
struct Armed<'a>(&'a CancelHandle);

impl Drop for Armed<'_> {
    fn drop(&mut self) {
        self.0.disarm();
    }
}

/// The transcript cap of a stream with neither an executor cap nor a byte limit.
const DEFAULT_STREAM_CAP: u64 = 10 * 1024 * 1024;

/// Reads the final hop's body chunk by chunk, telling the sink as it goes.
///
/// A body that is not an event-stream keeps today's rules: the leg `deadline` bounds it whole,
/// `max_body_bytes` (default 10 MiB) caps it and a failure is an error. An event-stream is
/// bounded by the idle timer (`idle`), the stream limits, Stop and the byte cap, and every such
/// end returns what arrived together with a `StreamEnd`.
///
/// With a body file a plain body is written whole: the cap bounds memory only, the idle timer
/// replaces the deadline, and Stop is an error that discards the file.
async fn read_streaming(
    mut res: WireBody,
    head: StreamHead,
    deadline: &Deadline,
    idle: Option<Duration>,
    options: &StreamOptions,
    cancel: &CancelHandle,
    max_body_bytes: Option<u64>,
) -> Result<BodyRead, ReadFail> {
    let event_stream = head.event_stream;
    let limits = options.limits;
    // No stream grows unchecked: an event-stream also honours the stream limit, a plain body
    // takes the executor's cap or the default.
    let cap = Some(if event_stream {
        max_body_bytes
            .or(limits.max_bytes)
            .unwrap_or(DEFAULT_STREAM_CAP)
    } else {
        max_body_bytes.unwrap_or(DEFAULT_STREAM_CAP)
    });
    let to_file = options.body_file.is_some();
    // The length is only known when nothing was compressed, since chunks count decoded bytes.
    let total = (!head.headers.iter().any(|(n, _)| n == "content-encoding"))
        .then(|| {
            head.headers
                .iter()
                .find(|(n, _)| n == "content-length")
                .and_then(|(_, v)| v.trim().parse::<u64>().ok())
        })
        .flatten();
    let _armed = Armed(cancel);
    cancel.arm();
    let emit = |event: StreamEvent| {
        if let Some(sink) = &options.sink {
            sink(event);
        }
    };
    emit(StreamEvent::Started {
        status: head.status,
        headers: head.headers,
        event_stream,
        timeline: head.timeline,
        hidden: head.hidden,
    });

    let mut temp = match &options.body_file {
        Some(path) => Some(
            TempBody::create(path)
                .await
                .map_err(|e| ReadFail::Write(path.clone(), e))?,
        ),
        None => None,
    };
    let began = tokio::time::Instant::now();
    let bound_at = limits
        .max_duration
        .filter(|_| event_stream)
        .map(|d| began + d);
    let idle = idle.filter(|_| event_stream || to_file);
    let mut idle_at = idle.map(|t| began + t);
    let mut parser = crate::sse::SseParser::new();
    let mut events = 0u64;
    let mut body = Vec::new();
    let mut size = 0u64;
    let mut truncated = false;
    let end = loop {
        // Listed in priority order: Stop and the bounds win over a chunk that is ready too.
        tokio::select! {
            biased;
            () = cancel.stopped() => {
                if to_file && !event_stream {
                    return Err(ReadFail::Stopped);
                }
                break Some(StreamEnd::Stopped);
            }
            () = async {
                match bound_at {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending().await,
                }
            } => break Some(StreamEnd::Bound(StreamBound::Time)),
            () = async {
                match idle_at {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending().await,
                }
            } => {
                if event_stream {
                    break Some(StreamEnd::IdleTimeout);
                }
                return Err(ReadFail::Idle);
            }
            () = async {
                if event_stream || to_file {
                    std::future::pending::<()>().await
                } else {
                    deadline.expired().await
                }
            } => return Err(ReadFail::Timeout),
            next = res.chunk() => match next {
                Ok(Some(chunk)) => {
                    size += chunk.len() as u64;
                    if let Some(at) = &mut idle_at {
                        *at = tokio::time::Instant::now() + idle.unwrap_or_default();
                    }
                    let room = cap.map(|c| {
                        usize::try_from(c.saturating_sub(body.len() as u64)).unwrap_or(usize::MAX)
                    });
                    let kept = match room {
                        Some(room) if chunk.len() > room => {
                            truncated = true;
                            &chunk[..room]
                        }
                        _ => &chunk[..],
                    };
                    body.extend_from_slice(kept);
                    if !kept.is_empty() {
                        emit(StreamEvent::Chunk(kept.to_vec()));
                    }
                    if event_stream {
                        events += parser.push(kept).len() as u64;
                    }
                    if let Some(temp) = &mut temp {
                        // A plain body is written whole; an event-stream stops at its cap.
                        let written = if event_stream { kept } else { &chunk[..] };
                        if let Err(e) = temp.write(written).await {
                            return Err(ReadFail::Write(temp.target.clone(), e));
                        }
                        emit(StreamEvent::Progress { received: size, total });
                    }
                    if truncated && (event_stream || !to_file) {
                        // An ordinary capped body is just truncated; a stream says why it ended.
                        break event_stream.then_some(StreamEnd::BodyCap);
                    }
                    if event_stream && limits.max_events.is_some_and(|n| events >= n) {
                        break Some(StreamEnd::Bound(StreamBound::Events));
                    }
                }
                Ok(None) => break event_stream.then_some(StreamEnd::Closed),
                Err(BodyError::Wire(e)) if event_stream => break Some(StreamEnd::Error(chain(e))),
                Err(BodyError::Decode(e)) if event_stream => {
                    break Some(StreamEnd::Error(format!("could not decode the response body: {e}")));
                }
                Err(e) => return Err(ReadFail::Body(BodyFail::new(e, &res))),
            },
        }
    };
    Ok(BodyRead {
        bytes: body,
        size,
        encoded_size: res.encoded_size(),
        truncated,
        end,
        file: temp,
    })
}

/// Seconds since the Unix epoch, for an OAuth 1.0 timestamp; a clock before 1970 reads as 0.
fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The decoded user and password reqwest turns `url`'s userinfo into a Basic header with, by
/// its own rule: `None` when there is none, or when the username is not UTF-8 once decoded.
pub(crate) fn url_credentials(url: &Url) -> Option<(String, Option<String>)> {
    use percent_encoding::percent_decode_str;
    let user = percent_decode_str(url.username()).decode_utf8().ok()?;
    let password = (url.password())
        .and_then(|p| percent_decode_str(p).decode_utf8().ok())
        .map(String::from);
    (!user.is_empty() || password.is_some()).then(|| (user.into_owned(), password))
}

/// The headers a request carries, as the wire shows them.
fn sent_headers(request: &reqwest::Request) -> Vec<(String, String)> {
    lossy(request.headers())
}

/// The headers as name and value strings, values decoded lossily as UTF-8.
fn lossy(headers: &HeaderMap) -> Vec<(String, String)> {
    headers
        .iter()
        .map(|(name, value)| (name.to_string(), lossy_value(value)))
        .collect()
}

/// A header value decoded lossily as UTF-8.
fn lossy_value(value: &HeaderValue) -> String {
    String::from_utf8_lossy(value.as_bytes()).into_owned()
}

/// The boundary for a multipart body: the one the request's `content-type` names, else a new
/// one, appended to that header as `; boundary=<B>` when its media type is `multipart/*`.
fn multipart_boundary(headers: &mut [(String, String)]) -> String {
    let content_type = headers
        .iter_mut()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
        .map(|(_, value)| value);
    if let Some(found) = content_type
        .as_deref()
        .and_then(|v| multipart::boundary_from(v))
    {
        return found;
    }
    let boundary = multipart::new_boundary();
    if let Some(value) = content_type {
        let media = value.split(';').next().unwrap_or_default().trim();
        if media
            .get(..10)
            .is_some_and(|p| p.eq_ignore_ascii_case("multipart/"))
        {
            value.push_str("; boundary=");
            value.push_str(&boundary);
        }
    }
    boundary
}

/// Removes what hyper drops from a request before sending it over h2, so an h2 hop records
/// what went over the wire. Mirrors `strip_connection_headers` in hyper 1.12.0
/// (`proto/h2/mod.rs`): only the first `te` and `connection` values count.
fn strip_h2_connection_headers(headers: &mut Vec<(String, String)>) {
    drop_headers(
        headers,
        &[
            "keep-alive",
            "proxy-connection",
            "transfer-encoding",
            "upgrade",
        ],
    );
    let first = |headers: &[(String, String)], name: &str| {
        headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.clone())
    };
    if first(headers, "te").is_some_and(|v| v != "trailers") {
        drop_headers(headers, &["te"]);
    }
    if let Some(listed) = first(headers, "connection") {
        drop_headers(headers, &["connection"]);
        // hyper reads the list through `HeaderValue::to_str`, which accepts visible ASCII and tab only.
        if listed.bytes().all(|b| b == b'\t' || (32..127).contains(&b)) {
            let names: Vec<&str> = listed.split(',').map(str::trim).collect();
            drop_headers(headers, &names);
        }
    }
}

/// The request's overrides ordered by host, so a reordered file keeps its client.
fn sorted_overrides(rows: &[ResolvedHostOverride]) -> Arc<Vec<ResolvedHostOverride>> {
    let mut rows = rows.to_vec();
    rows.sort_by(|a, b| a.host().cmp(b.host()));
    Arc::new(rows)
}

/// Removes every header named in `names`, whatever its case.
fn drop_headers(headers: &mut Vec<(String, String)>, names: &[&str]) {
    headers.retain(|(name, _)| !names.iter().any(|n| name.eq_ignore_ascii_case(n)));
}

/// The suffix a timeout error carries when the run-wide cap was its limit.
fn run_wide_note(cap: Option<Duration>) -> String {
    cap.map_or_else(String::new, |cap| {
        format!(" (run-wide timeout of {} s)", cap.as_secs_f64())
    })
}

/// A refusal at `hop` as `CaptureListener` when it hit a capture listener's port, otherwise as
/// `other` builds it, so no listener refusal reads as an untrusted host.
fn listener_or(
    hop: usize,
    refusal: Refusal,
    other: impl FnOnce(Refusal) -> ExecError,
) -> ExecError {
    match refusal.listener {
        Some(port) => ExecError::CaptureListener { hop, port },
        None => other(refusal),
    }
}

/// Sorts a reqwest failure on hop `hop` to `url` into a resolver refusal, a timeout, a
/// connect failure (a proxy failure when the hop went through `proxy`) or the rest. Only a
/// gRPC call (`grpc`) has a missing HTTP/2 named, so other requests keep their own text.
fn classify(
    url: &Url,
    proxy: Option<&ResolvedProxy>,
    hop: usize,
    error: reqwest::Error,
    grpc: bool,
    urls: &ErrorUrls,
) -> ExecError {
    // Through local-DNS SOCKS the guard resolver refuses the target on the dial, so the
    // refusal names the proxy it went through, as a pre-check refusal of the proxy does.
    if let Some(refusal) = refusal_in(&error) {
        if let Some(port) = refusal.listener {
            return ExecError::CaptureListener { hop, port };
        }
        let host = refusal.host;
        return match proxy {
            Some(p) => ExecError::ProxyNotAllowed {
                hop,
                host,
                proxy: p.to_string(),
            },
            None => ExecError::HostNotAllowed {
                hop,
                host,
                mapped_from: refusal.mapped_from,
            },
        };
    }
    let server = url;
    let url = urls.show(url.as_str());
    // A failed certificate check names the host it expected.
    let chain = |error| urls.without_server(server, chain(error));
    if error.is_timeout() {
        ExecError::timeout(url)
    } else if grpc && refused_h2(&error) {
        ExecError::Transport {
            url,
            message: NOT_H2.to_owned(),
        }
    } else if let (true, Some(proxy)) = (error.is_connect(), proxy) {
        ExecError::Proxy {
            url,
            proxy: urls.proxy(proxy),
            message: urls.without_proxy(proxy, proxy.redact(&chain(error))),
        }
    } else if error.is_connect() {
        let cause = connect_cause(&error);
        ExecError::Connect {
            url,
            message: chain(error),
            cause,
        }
    } else {
        // No known layer echoes proxy credentials here; scrubbing anyway costs nothing.
        let message = chain(error);
        ExecError::Transport {
            url,
            message: match proxy {
                Some(proxy) => proxy.redact(&message),
                None => message,
            },
        }
    }
}

/// Whether the TLS handshake ended without HTTP/2: our `RequireH2` layer saw no ALPN `h2`, or
/// the server refused every protocol offered (only `h2` for a gRPC call).
fn refused_h2(error: &(dyn std::error::Error + 'static)) -> bool {
    fn is_refusal(e: &(dyn std::error::Error + 'static), depth: u8) -> bool {
        if e.is::<NotH2>()
            || matches!(
                e.downcast_ref::<rustls::Error>(),
                Some(rustls::Error::AlertReceived(
                    rustls::AlertDescription::NoApplicationProtocol
                ))
            )
        {
            return true;
        }
        // An io::Error hides what it wraps from source(), so it is opened through get_ref().
        let inner = e
            .downcast_ref::<std::io::Error>()
            .and_then(std::io::Error::get_ref);
        match inner {
            Some(inner) if depth < 4 => {
                let mut next: Option<&(dyn std::error::Error + 'static)> = Some(inner);
                while let Some(n) = next {
                    if is_refusal(n, depth + 1) {
                        return true;
                    }
                    next = n.source();
                }
                false
            }
            _ => false,
        }
    }
    let mut link = Some(error);
    while let Some(e) = link {
        if is_refusal(e, 0) {
            return true;
        }
        link = e.source();
    }
    false
}

/// Why the connection in `error`'s chain failed: the first link showing a refusal, a TLS
/// failure or hyper-util's `dns error` decides.
pub(crate) fn connect_cause(error: &(dyn std::error::Error + 'static)) -> ConnectCause {
    let mut link = Some(error);
    while let Some(e) = link {
        if let Some(cause) = link_cause(e, 0) {
            return cause;
        }
        link = e.source();
    }
    ConnectCause::Other
}

// A plain-http peer answers the ClientHello with bytes that are no TLS record, which rustls
// reports as an invalid content type; everything else stays the generic Tls.
fn tls_cause(error: &rustls::Error) -> ConnectCause {
    use rustls::{CertificateError, Error, InvalidMessage};
    match error {
        Error::InvalidCertificate(CertificateError::UnknownIssuer) => {
            ConnectCause::TlsUnknownIssuer
        }
        // A self-signed CA:TRUE certificate (openssl's default) is refused this way; to the
        // user it is the same untrusted certificate, so it gets the same advice.
        Error::InvalidCertificate(CertificateError::Other(other))
            if other.to_string() == "CaUsedAsEndEntity" =>
        {
            ConnectCause::TlsUnknownIssuer
        }
        Error::InvalidCertificate(
            CertificateError::Expired | CertificateError::ExpiredContext { .. },
        ) => ConnectCause::TlsExpired,
        Error::InvalidMessage(InvalidMessage::InvalidContentType) => ConnectCause::TlsWrongProtocol,
        _ => ConnectCause::Tls,
    }
}

// An io::Error hides what it wraps from source(), so wrapped errors are opened through
// get_ref() and walked in turn, a few levels deep at most.
fn link_cause(e: &(dyn std::error::Error + 'static), depth: u8) -> Option<ConnectCause> {
    if let Some(tls) = e.downcast_ref::<rustls::Error>() {
        return Some(tls_cause(tls));
    }
    if let Some(io) = e.downcast_ref::<std::io::Error>() {
        if io.kind() == std::io::ErrorKind::ConnectionRefused {
            return Some(ConnectCause::Refused);
        }
        if depth < 4
            && let Some(inner) = io.get_ref()
        {
            let mut next: Option<&(dyn std::error::Error + 'static)> = Some(inner);
            while let Some(n) = next {
                if let Some(cause) = link_cause(n, depth + 1) {
                    return Some(cause);
                }
                next = n.source();
            }
        }
    }
    (e.to_string() == "dns error").then_some(ConnectCause::Dns)
}

/// Decodes `bytes` with the `Content-Type` charset, falling back to UTF-8 for a missing or
/// unknown label, as reqwest's `text_with_charset` does.
fn decode(headers: &HeaderMap, bytes: &[u8]) -> String {
    let encoding = headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<mime::Mime>().ok())
        .and_then(|m| {
            encoding_rs::Encoding::for_label(m.get_param(mime::CHARSET)?.as_str().as_bytes())
        })
        .unwrap_or(encoding_rs::UTF_8);
    encoding.decode(bytes).0.into_owned()
}

/// Merges Cookie header values, read in order, into one `name=value; ...` string: a later name
/// overwrites the value but keeps the name's first place, and a piece with an empty name is dropped.
fn merge_cookies<'a>(values: impl IntoIterator<Item = &'a str>) -> String {
    let mut merged: Vec<(&str, &str)> = Vec::new();
    for piece in values.into_iter().flat_map(|v| v.split(';')) {
        let (name, value) = piece.split_once('=').unwrap_or((piece, ""));
        let (name, value) = (name.trim(), value.trim());
        if name.is_empty() {
            continue;
        }
        match merged.iter_mut().find(|(n, _)| *n == name) {
            Some(slot) => slot.1 = value,
            None => merged.push((name, value)),
        }
    }
    let pairs: Vec<String> = merged.iter().map(|(n, v)| format!("{n}={v}")).collect();
    pairs.join("; ")
}

/// The error's message followed by each of its sources, joined by `: `; reqwest's own copy of
/// the URL is dropped, since the variants carry a redacted one.
pub(crate) fn chain(error: reqwest::Error) -> String {
    let error = error.without_url();
    let mut message = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        message.push_str(": ");
        message.push_str(&cause.to_string());
        source = cause.source();
    }
    message
}

/// Form fields encoded as `application/x-www-form-urlencoded`, in order.
pub(crate) fn form_payload(pairs: &[(String, String)]) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs)
        .finish()
}

/// The values placed on the wire followed by the request's own derived values, without repeats.
fn derived_list(mut placed: Vec<String>, extra: &[String]) -> Vec<String> {
    for value in extra {
        if !placed.contains(value) {
            placed.push(value.clone());
        }
    }
    placed
}

#[cfg(test)]
mod tests {
    use super::*;

    use wiremock::matchers::any;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[test]
    fn merge_cookies_reads_every_own_value_and_the_jar_wins_over_both() {
        assert_eq!(merge_cookies(["a=1; b=2", "c=3; a=4"]), "a=4; b=2; c=3");
        assert_eq!(
            merge_cookies(["a=1; b=2", "c=3; a=4", "a=9; c=8"]),
            "a=9; b=2; c=8"
        );
    }

    /// A cancel that lands while the temp file is being created must not leave it behind.
    #[test]
    fn cancelled_temp_creation_leaves_no_file() {
        use std::future::Future;
        let dir = tempfile::tempdir().expect("dir");
        let target = dir.path().join("full.bin");
        let rt = tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(1)
            .build()
            .expect("runtime");
        rt.block_on(async {
            let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
            let mut create = Box::pin(TempBody::create(&target));
            // One poll starts the creation; dropping the future is the cancel.
            let first = create.as_mut().poll(&mut cx);
            drop(first);
            drop(create);
            // With a single blocking thread this runs after any in-flight open.
            tokio::task::spawn_blocking(|| ()).await.expect("flush");
        });
        let left: Vec<_> = std::fs::read_dir(dir.path())
            .expect("read dir")
            .map(|e| e.expect("entry").file_name())
            .collect();
        assert!(left.is_empty(), "leftover files: {left:?}");
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_saved_body_waits_for_a_brief_holder() {
        use crate::file_replace::holders;
        let dir = tempfile::tempdir().expect("dir");
        let target = dir.path().join("out.bin");
        std::fs::write(&target, b"old").expect("old file");
        let mut body = TempBody::create(&target).await.expect("temp file");
        body.write(b"new").await.expect("written");
        holders::hold(&target);
        assert_eq!(body.commit().await.expect("saved"), target);
        assert!(!holders::is_held(&target), "saved without a retry");
        assert_eq!(std::fs::read(&target).expect("read"), b"new");
    }

    /// A runtime with one blocking thread, so a blocking task runs after all queued before it.
    fn one_blocking_thread() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(1)
            .build()
            .expect("runtime")
    }

    /// A finished body over an old `out.bin` in `dir`, with nothing left to flush.
    async fn finished_body(dir: &Path) -> TempBody {
        use tokio::io::AsyncWriteExt;
        let target = dir.join("out.bin");
        std::fs::write(&target, b"old").expect("old file");
        let mut body = TempBody::create(&target).await.expect("temp file");
        body.write(b"new").await.expect("written");
        let file = body.file.as_mut().expect("open");
        file.flush().await.expect("flushed");
        body
    }

    /// Cancels a commit whose rename is still queued, then runs `before_rename` and the rename.
    fn cancel_a_queued_commit(dir: &Path, before_rename: impl FnOnce(&Path)) {
        use std::future::Future;
        one_blocking_thread().block_on(async {
            let body = finished_body(dir).await;
            let temp = body.temp.clone();
            let (release, released) = std::sync::mpsc::channel::<()>();
            let busy = tokio::task::spawn_blocking(move || released.recv());
            let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
            let mut commit = Box::pin(body.commit());
            assert!(commit.as_mut().poll(&mut cx).is_pending());
            drop(commit);
            assert!(!temp.exists(), "the cancel left the temporary file");
            before_rename(&temp);
            release.send(()).expect("released");
            busy.await.expect("joined").expect("received");
            tokio::task::spawn_blocking(|| ()).await.expect("renamed");
        });
        assert_eq!(std::fs::read(dir.join("out.bin")).expect("read"), b"old");
    }

    #[test]
    fn a_cancelled_save_never_starts_its_rename() {
        let dir = tempfile::tempdir().expect("dir");
        cancel_a_queued_commit(dir.path(), |_| {});
        assert_eq!(std::fs::read_dir(dir.path()).expect("read dir").count(), 1);
    }

    #[test]
    fn a_cancelled_save_leaves_a_later_file_of_the_same_temporary_name() {
        let dir = tempfile::tempdir().expect("dir");
        let mut later = PathBuf::new();
        cancel_a_queued_commit(dir.path(), |temp| {
            std::fs::write(temp, b"unfinished").expect("later file");
            later = temp.to_owned();
        });
        assert_eq!(std::fs::read(later).expect("read"), b"unfinished");
    }

    /// Cancels a commit in the first pause of its rename, while the target is still held.
    #[cfg(windows)]
    fn cancel_in_the_first_pause(hold_temp: bool) {
        use crate::file_replace::holders;
        let dir = tempfile::tempdir().expect("dir");
        let target = dir.path().join("out.bin");
        one_blocking_thread().block_on(async {
            let mut body = finished_body(dir.path()).await;
            body.file = None;
            if hold_temp {
                holders::hold(&body.temp);
            }
            let (pause, paused) = tokio::sync::oneshot::channel();
            let (release, released) = std::sync::mpsc::channel::<()>();
            holders::hold_then(&target, move || {
                pause.send(()).expect("waiting");
                released.recv().expect("cancelled");
            });
            let mut commit = Box::pin(body.commit());
            tokio::select! {
                _ = &mut commit => panic!("ended before a pause"),
                paused = paused => paused.expect("paused"),
            }
            drop(commit);
            release.send(()).expect("released");
            tokio::task::spawn_blocking(|| ()).await.expect("ended");
        });
        assert_eq!(std::fs::read(&target).expect("read"), b"old");
        assert_eq!(std::fs::read_dir(dir.path()).expect("read dir").count(), 1);
    }

    #[cfg(windows)]
    #[test]
    fn a_cancelled_save_stops_waiting_for_the_target() {
        cancel_in_the_first_pause(false);
    }

    #[cfg(windows)]
    #[test]
    fn a_cancelled_save_removes_a_temporary_file_that_was_held() {
        cancel_in_the_first_pause(true);
    }

    /// Feeds `read_streaming` an event-stream whose chunks arrive after the given pauses on the
    /// paused tokio clock, so the idle timer is judged against exact virtual time.
    async fn read_scripted(
        script: &[(u64, &'static str)],
        tail_ms: u64,
        idle: Option<u64>,
    ) -> BodyRead {
        let (mut tx, body) =
            http_body_util::channel::Channel::<bytes::Bytes, std::convert::Infallible>::new(1);
        let script = script.to_vec();
        tokio::spawn(async move {
            for (pause, text) in script {
                tokio::time::sleep(Duration::from_millis(pause)).await;
                let _ = tx
                    .send_data(bytes::Bytes::from_static(text.as_bytes()))
                    .await;
            }
            tokio::time::sleep(Duration::from_millis(tail_ms)).await;
        });
        let res = http::Response::builder()
            .header("content-type", "text/event-stream")
            .body(reqwest::Body::wrap(body))
            .expect("response");
        let head = StreamHead {
            status: 200,
            headers: Vec::new(),
            event_stream: true,
            timeline: Vec::new(),
            hidden: HiddenValues::default(),
        };
        read_streaming(
            WireBody::new(reqwest::Response::from(res), true),
            head,
            &Deadline::after(None),
            idle.map(Duration::from_millis),
            &StreamOptions::new(),
            &CancelHandle::new(),
            None,
        )
        .await
        .unwrap_or_else(|_| panic!("read failed"))
    }

    #[tokio::test(start_paused = true)]
    async fn comments_reset_the_idle_timer() {
        let pings = vec![(150, ": ping\n\n"); 6];
        let read = read_scripted(&pings, 150, Some(300)).await;
        assert_eq!(read.end, Some(StreamEnd::Closed));
    }

    #[tokio::test(start_paused = true)]
    async fn no_timeout_means_no_idle_timer() {
        let script = [(0, "data: a\n\n"), (700, "data: b\n\n")];
        let read = read_scripted(&script, 0, None).await;
        assert_eq!(read.end, Some(StreamEnd::Closed));
        assert_eq!(
            String::from_utf8_lossy(&read.bytes)
                .matches("data:")
                .count(),
            2
        );
    }

    #[tokio::test(start_paused = true)]
    async fn silence_past_the_idle_timeout_ends_the_stream() {
        let script = [(0, "data: a\n\n"), (500, "data: b\n\n")];
        let read = read_scripted(&script, 0, Some(300)).await;
        assert_eq!(read.end, Some(StreamEnd::IdleTimeout));
        assert_eq!(
            String::from_utf8_lossy(&read.bytes)
                .matches("data:")
                .count(),
            1
        );
    }

    #[derive(Debug)]
    struct Leak;

    impl fmt::Display for Leak {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("upstream said s3cret")
        }
    }

    impl std::error::Error for Leak {}

    // A redirect policy that fails yields a transport error whose source text is ours, so it
    // stands in for any lower layer that echoes the proxy's password.
    #[tokio::test]
    async fn a_transport_error_on_a_proxied_hop_hides_the_proxy_password() {
        let server = MockServer::start().await;
        Mock::given(any())
            .respond_with(ResponseTemplate::new(302).insert_header("location", "/next"))
            .mount(&server)
            .await;
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::custom(|attempt| {
                attempt.error(Leak)
            }))
            .build()
            .expect("client");
        let url = Url::parse(&server.uri()).expect("url");
        let error = client
            .get(url.clone())
            .send()
            .await
            .expect_err("redirect fails");
        let proxy = ResolvedProxy::new("http", "127.0.0.1", "9")
            .expect("proxy")
            .with_credentials("user", "s3cret");
        let ExecError::Transport { message, .. } =
            classify(&url, Some(&proxy), 0, error, false, &ErrorUrls::default())
        else {
            panic!("not a transport error");
        };
        assert!(!message.contains("s3cret"), "{message}");
        assert!(message.contains("upstream said ***"), "{message}");
    }

    /// A chain link with fixed text and an optional source, standing in for library wrappers.
    #[derive(Debug)]
    struct Link(
        &'static str,
        Option<Box<dyn std::error::Error + Send + Sync>>,
    );

    impl fmt::Display for Link {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(self.0)
        }
    }

    impl std::error::Error for Link {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            self.1
                .as_deref()
                .map(|e| e as &(dyn std::error::Error + 'static))
        }
    }

    fn wrapped(inner: impl std::error::Error + Send + Sync + 'static) -> Link {
        Link("client error (Connect)", Some(Box::new(inner)))
    }

    #[test]
    fn a_ca_certificate_used_as_a_server_certificate_is_an_unknown_issuer() {
        use std::sync::Arc;
        #[derive(Debug)]
        struct Named(&'static str);
        impl std::fmt::Display for Named {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.0)
            }
        }
        impl std::error::Error for Named {}
        let other = |name| {
            rustls::Error::InvalidCertificate(rustls::CertificateError::Other(rustls::OtherError(
                Arc::new(Named(name)),
            )))
        };
        assert_eq!(
            tls_cause(&other("CaUsedAsEndEntity")),
            ConnectCause::TlsUnknownIssuer
        );
        assert_eq!(tls_cause(&other("SomethingElse")), ConnectCause::Tls);
    }

    #[test]
    fn connect_cause_reads_the_source_chain() {
        use std::io;
        let refused = wrapped(Link(
            "tcp connect error",
            Some(Box::new(io::Error::from(io::ErrorKind::ConnectionRefused))),
        ));
        assert_eq!(connect_cause(&refused), ConnectCause::Refused);

        let tls_in_io = wrapped(io::Error::new(
            io::ErrorKind::InvalidData,
            rustls::Error::General("handshake".into()),
        ));
        assert_eq!(connect_cause(&tls_in_io), ConnectCause::Tls);
        let tls_direct = wrapped(rustls::Error::General("handshake".into()));
        assert_eq!(connect_cause(&tls_direct), ConnectCause::Tls);
        // The real shape: io(Other) wrapping io(InvalidData) wrapping the rustls error.
        let tls_nested = wrapped(io::Error::other(io::Error::new(
            io::ErrorKind::InvalidData,
            rustls::Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer),
        )));
        assert_eq!(connect_cause(&tls_nested), ConnectCause::TlsUnknownIssuer);
        let wrong_protocol = wrapped(io::Error::new(
            io::ErrorKind::InvalidData,
            rustls::Error::InvalidMessage(rustls::InvalidMessage::InvalidContentType),
        ));
        assert_eq!(
            connect_cause(&wrong_protocol),
            ConnectCause::TlsWrongProtocol
        );
        let expired = wrapped(rustls::Error::InvalidCertificate(
            rustls::CertificateError::Expired,
        ));
        assert_eq!(connect_cause(&expired), ConnectCause::TlsExpired);
        let refused_nested = wrapped(io::Error::other(io::Error::from(
            io::ErrorKind::ConnectionRefused,
        )));
        assert_eq!(connect_cause(&refused_nested), ConnectCause::Refused);

        let dns = wrapped(Link(
            "dns error",
            Some(Box::new(io::Error::other(
                "failed to lookup address information",
            ))),
        ));
        assert_eq!(connect_cause(&dns), ConnectCause::Dns);
        // Only the exact text counts, so a message that merely mentions DNS stays Other.
        let near = wrapped(Link("dns error while retrying", None));
        assert_eq!(connect_cause(&near), ConnectCause::Other);

        let other = wrapped(io::Error::from(io::ErrorKind::TimedOut));
        assert_eq!(connect_cause(&other), ConnectCause::Other);
    }

    /// The handshake's client speaks HTTP/1.1 under any policy, and its key never matches the
    /// policy's own client in the cache.
    #[tokio::test]
    async fn an_http1_only_key_overrides_the_policy() {
        let server = MockServer::start().await;
        Mock::given(any())
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        let exec =
            Executor::new(ExecOptions::new().http_version(HttpVersionPolicy::Http2PriorKnowledge))
                .unwrap();
        let key = |http1_only: bool| ClientKey {
            rule: ProxyRule::Direct,
            identity: None,
            overrides: Arc::default(),
            http1_only,
            insecure: false,
            http_version: HttpVersionPolicy::Http2PriorKnowledge,
            unix_socket: None,
            grpc: None,
        };
        let uri = server.uri();
        let h1 = exec.build_client(&key(true)).unwrap();
        let policy = exec.build_client(&key(false)).unwrap();
        assert_eq!(
            h1.get(&uri).send().await.unwrap().version(),
            reqwest::Version::HTTP_11
        );
        assert_eq!(
            policy.get(&uri).send().await.unwrap().version(),
            reqwest::Version::HTTP_2
        );
        assert!(key(true) != key(false));
    }
}
