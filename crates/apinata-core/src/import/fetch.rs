//! Fetching an import source from an http(s) URL. The fetch returns bytes only; the format is
//! found later by `parse_collections`. It sends no cookies and no credentials. It uses no proxy unless
//! [`SourceFetch::network`] hands it the settings requests are sent with.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use percent_encoding::percent_decode_str;
use reqwest::Client;
use reqwest::header::{ACCEPT, LOCATION};
use reqwest::redirect::Policy;
use url::Url;

use crate::DescriptionOrigin;
use crate::execute::{ConnectCause, chain, connect_cause};
use crate::host_guard::{Guard, HostPolicy, Refusal, SystemLookup, is_local, judge, refusal_in};
use crate::network::{
    FetchOptions, GlobalProxy, NetworkSettings, PAC_CACHE, PacSend, ProxyRule, RequestProxy,
    SystemProxy, apply_rule, read_ca, resolve_hop, route, rule_for,
};
use crate::trust::normalize_host;
use hyper_util::client::proxy::matcher::Matcher;

/// How a source is fetched.
#[derive(Clone)]
#[non_exhaustive]
pub struct SourceFetch {
    /// Total time for the whole fetch, redirects included; 30 s by default.
    pub timeout: Duration,
    /// Largest body accepted, counted as it streams; 64 MiB by default, the import size limit.
    pub max_bytes: u64,
    /// Redirects followed before giving up; 5 by default.
    pub max_redirects: usize,
    /// Accept invalid TLS certificates.
    pub insecure: bool,
    /// A PEM file of root certificates to trust.
    pub ca_file: Option<PathBuf>,
    /// Keep the system roots beside `ca_file`.
    pub keep_default_roots: bool,
    host_policy: Option<HostPolicy>,
    proxy: GlobalProxy,
    force_no_proxy: bool,
    admit_proxy: bool,
    same_origin: bool,
}

impl Default for SourceFetch {
    fn default() -> Self {
        SourceFetch {
            timeout: Duration::from_secs(30),
            max_bytes: 64 << 20,
            max_redirects: 5,
            insecure: false,
            ca_file: None,
            keep_default_roots: true,
            host_policy: None,
            proxy: GlobalProxy::Off,
            force_no_proxy: false,
            admit_proxy: false,
            same_origin: false,
        }
    }
}

impl std::fmt::Debug for SourceFetch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SourceFetch")
            .field("timeout", &self.timeout)
            .field("max_bytes", &self.max_bytes)
            .field("max_redirects", &self.max_redirects)
            .field("insecure", &self.insecure)
            .field("ca_file", &self.ca_file)
            .field("keep_default_roots", &self.keep_default_roots)
            .field("host_policy", &self.host_policy.is_some())
            .field("proxy", &self.proxy)
            .field("force_no_proxy", &self.force_no_proxy)
            .field("admit_proxy", &self.admit_proxy)
            .field("same_origin", &self.same_origin)
            .finish()
    }
}

impl SourceFetch {
    /// Fetch the way requests are sent under `settings`: its proxy (system, manual with a bypass
    /// list, or PAC), `force_no_proxy`, extra CA file and default roots. Without this call the
    /// fetch connects directly.
    #[must_use]
    pub fn network(mut self, settings: NetworkSettings) -> Self {
        self.ca_file = settings.ca_file;
        self.keep_default_roots = settings.keep_default_roots;
        self.proxy = settings.proxy;
        self.force_no_proxy = settings.force_no_proxy;
        self
    }

    /// The settings the fields describe, in the form the shared routing code reads.
    fn settings(&self) -> NetworkSettings {
        NetworkSettings::new()
            .proxy(self.proxy.clone())
            .force_no_proxy(self.force_no_proxy)
            .ca_file(self.ca_file.clone())
            .keep_default_roots(self.keep_default_roots)
    }

    /// Restrict the fetch to hosts `policy` accepts, given a normalised host name. Loopback
    /// addresses and `localhost` always pass; the given URL and every redirect hop are judged
    /// before any request for it is made.
    #[must_use]
    pub fn host_policy(mut self, policy: impl Fn(&str) -> bool + Send + Sync + 'static) -> Self {
        self.host_policy = Some(Arc::new(policy));
        self
    }

    /// Under a host policy, also admit the proxy and PAC file host that the network settings
    /// pick for each hop. Targets and redirects are still judged by the policy alone.
    #[must_use]
    pub fn admit_configured_proxy(mut self) -> Self {
        self.admit_proxy = true;
        self
    }

    /// When the first URL is not local, every redirect hop must keep its origin (one move from
    /// http to https on default ports, same host, is allowed and then pinned); a local first
    /// URL may move among local addresses. Checked before any request for the hop.
    #[must_use]
    pub fn same_origin(mut self) -> Self {
        self.same_origin = true;
        self
    }
}

/// The origin a redirect to `hop` pins next: the same one, or https when `pinned` is http on
/// the default port and the hop is https on the default port of the same host. `None` refuses.
fn next_pin(pinned: &DescriptionOrigin, hop: &Url) -> Option<DescriptionOrigin> {
    let next = DescriptionOrigin::of(hop.as_str())?;
    let upgrade = pinned.scheme() == "http"
        && pinned.port().is_none()
        && next.scheme() == "https"
        && next.port().is_none()
        && next.host() == pinned.host();
    (next == *pinned || upgrade).then_some(next)
}

/// The policy for reaching `address`, a hop's proxy or the PAC file: `base`, plus that one
/// host when the fetch admits the configured proxy. Never the policy a target is judged by.
fn hop_policy(opts: &SourceFetch, base: &HostPolicy, address: &Url) -> HostPolicy {
    let admitted = address.host_str().and_then(normalize_host);
    match admitted.filter(|_| opts.admit_proxy) {
        Some(admitted) => {
            let base = Arc::clone(base);
            Arc::new(move |host: &str| host == admitted || base(host))
        }
        None => Arc::clone(base),
    }
}

/// Why a fetch failed. Messages never contain the URL, so credentials cannot leak.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum FetchError {
    /// The URL (or a redirect target) is not a usable http(s) URL without credentials.
    #[error("{0}")]
    Scheme(String),
    /// The connection, TLS or protocol failed.
    #[error("{0}")]
    Transport(String),
    /// The fetch did not finish within the timeout.
    #[error("the fetch timed out")]
    Timeout,
    /// The server answered with a status other than 2xx (or a redirect without a target).
    #[error("the server answered HTTP {0}")]
    Status(u16),
    /// The body is larger than the cap.
    #[error("the body is larger than {max_bytes} bytes")]
    TooLarge {
        /// The cap that was exceeded.
        max_bytes: u64,
    },
    /// The redirect chain is longer than allowed.
    #[error("too many redirects")]
    TooManyRedirects,
    /// The host policy refused a host.
    #[error("host `{host}` is not allowed (request {hop} of the redirect chain)")]
    HostNotAllowed {
        /// The normalised host.
        host: String,
        /// 0 for the given URL, then the number of redirects followed before this request.
        hop: usize,
    },
    /// The host policy refused the host the PAC file is downloaded from, or a redirect of
    /// that download, so nothing was fetched.
    #[error("PAC file host `{host}` is not allowed (hop {hop})")]
    PacNotAllowed {
        /// The refused host, normalised.
        host: String,
        /// The redirects the fetch followed before the request that needed the PAC file.
        hop: usize,
    },
    /// A policy-judged hop, PAC file or proxy targets the port of a capture listener running in
    /// this process, so nothing was fetched from it.
    #[error(
        "port {port} is an active capture listener and cannot be fetched (request {hop} of the redirect chain)"
    )]
    CaptureListener {
        /// 0 for the given URL, then the number of redirects followed before this request.
        hop: usize,
        /// The listener's port.
        port: u16,
    },
    /// A redirect left the first link's address under `same_origin`.
    #[error("a redirect left the description's address (request {hop} of the redirect chain)")]
    OriginChanged {
        /// The number of redirects followed, counting this one.
        hop: usize,
    },
}

/// Fetches `url` with GET and returns the body. Only http and https URLs without a user name
/// or password are accepted. Redirects (301, 302, 303, 307, 308) are followed by hand up to
/// `opts.max_redirects`, each target judged by the host policy when one is set.
///
/// # Errors
/// A [`FetchError`] naming what stopped the fetch.
pub async fn fetch_source(url: &str, opts: &SourceFetch) -> Result<Vec<u8>, FetchError> {
    let first =
        checked(Url::parse(url).map_err(|_| FetchError::Scheme("not a valid URL".into()))?)?;
    // The system proxy is read once, and only when this fetch would inherit it.
    let rule = rule_for(&RequestProxy::Inherit, &opts.settings());
    let system = match rule {
        ProxyRule::System => SystemProxy::from_system(),
        _ => SystemProxy::new(Matcher::builder().build()),
    };
    tokio::time::timeout(opts.timeout, follow(first, opts, &rule, Arc::new(system)))
        .await
        .unwrap_or(Err(FetchError::Timeout))
}

/// Refuses anything but an http(s) URL with a host and no credentials.
fn checked(url: Url) -> Result<Url, FetchError> {
    if !matches!(url.scheme(), "http" | "https") {
        let scheme = url.scheme();
        return Err(FetchError::Scheme(format!(
            "only http and https URLs can be fetched, not `{scheme}`"
        )));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(FetchError::Scheme(
            "a URL with a user name or password is not accepted".into(),
        ));
    }
    if url.host_str().is_none() {
        return Err(FetchError::Scheme("the URL has no host".into()));
    }
    Ok(url)
}

/// The request loop: judge, send, and either return the body or move to the redirect target.
async fn follow(
    mut url: Url,
    opts: &SourceFetch,
    rule: &ProxyRule,
    system: Arc<SystemProxy>,
) -> Result<Vec<u8>, FetchError> {
    let mut hop = 0;
    // A first URL without an origin would carry credentials, which `checked` already refused;
    // should one slip through, `held` still refuses its every redirect.
    let held = opts.same_origin && !is_local(&url);
    let mut pinned = DescriptionOrigin::of(url.as_str()).filter(|_| held);
    loop {
        let refused =
            |r: Refusal| listener_or(hop, r, |r| FetchError::HostNotAllowed { host: r.host, hop });
        if let Some(policy) = &opts.host_policy {
            judge(&url, policy).map_err(refused)?;
        }
        // Under PAC the script picks this hop's proxy, after the target passed the policy.
        let rule = match rule {
            ProxyRule::Pac(source) => {
                // Under a policy the PAC file's host is judged first, cached script or not, and
                // its download may follow redirects only to hosts that pass too.
                let pac_refused = |r: Refusal| {
                    listener_or(hop, r, |r| FetchError::PacNotAllowed { host: r.host, hop })
                };
                let mut fetch_opts =
                    FetchOptions::new(opts.insecure, opts.ca_file.clone(), opts.keep_default_roots);
                if let Some(base) = &opts.host_policy {
                    let mut policy = Arc::clone(base);
                    if let Ok(pac_url) = Url::parse(source.as_str())
                        && pac_url.scheme() != "file"
                    {
                        policy = hop_policy(opts, base, &pac_url);
                        judge(&pac_url, &policy).map_err(pac_refused)?;
                    }
                    fetch_opts = fetch_opts.gated(policy, Arc::new(SystemLookup));
                }
                let (proxy, _line) = resolve_hop(
                    &PAC_CACHE,
                    source,
                    &fetch_opts,
                    &url,
                    &mut PacSend::default(),
                )
                .await
                .map_err(pac_refused)?;
                match proxy {
                    Some(proxy) => ProxyRule::Custom {
                        proxy,
                        bypass: String::new(),
                    },
                    None => ProxyRule::Direct,
                }
            }
            other => other.clone(),
        };
        // A proxy is judged by its own address, so a bypassed hop never asks about it. The
        // policy that passed it is the one this hop's connection resolves names under.
        let mut connect_policy = opts.host_policy.clone();
        if let (Some(base), Some(proxy)) = (&opts.host_policy, route(&rule, &system, &url)) {
            let address = proxy.address();
            let policy = hop_policy(opts, base, &address);
            judge(&address, &policy).map_err(refused)?;
            connect_policy = Some(policy);
        }
        let client = client(opts, connect_policy, &rule, &system)?;
        let response = client
            .get(url.clone())
            .header(
                ACCEPT,
                "application/json, application/yaml, text/yaml, */*;q=0.5",
            )
            .send()
            .await
            .map_err(|e| transport(e, hop, &url))?;
        let status = response.status();
        if matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308) {
            if hop >= opts.max_redirects {
                return Err(FetchError::TooManyRedirects);
            }
            let target = response
                .headers()
                .get(LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or(FetchError::Status(status.as_u16()))?;
            // A relative target resolves against the URL that answered.
            let next = url
                .join(target)
                .map_err(|_| FetchError::Scheme("a redirect target is not a valid URL".into()))?;
            url = checked(next)?;
            hop += 1;
            // The address is held before the policy or any request sees the hop.
            if held {
                let next = pinned.as_ref().and_then(|origin| next_pin(origin, &url));
                pinned = Some(next.ok_or(FetchError::OriginChanged { hop })?);
            }
            continue;
        }
        if !status.is_success() {
            return Err(FetchError::Status(status.as_u16()));
        }
        return read_body(response, opts.max_bytes, hop, &url).await;
    }
}

/// Reads the body, refusing early on an announced length and counting what actually arrives,
/// since a server can announce nothing or lie.
async fn read_body(
    mut response: reqwest::Response,
    max_bytes: u64,
    hop: usize,
    url: &Url,
) -> Result<Vec<u8>, FetchError> {
    let too_large = FetchError::TooLarge { max_bytes };
    if response.content_length().is_some_and(|n| n > max_bytes) {
        return Err(too_large);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| transport(e, hop, url))? {
        if (body.len() + chunk.len()) as u64 > max_bytes {
            return Err(too_large);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// A refusal at `hop` as `CaptureListener` when it hit a capture listener's port, otherwise as
/// `other` builds it, so no listener refusal reads as an untrusted host.
fn listener_or(
    hop: usize,
    refusal: Refusal,
    other: impl FnOnce(Refusal) -> FetchError,
) -> FetchError {
    match refusal.listener {
        Some(port) => FetchError::CaptureListener { hop, port },
        None => other(refusal),
    }
}

fn transport(error: reqwest::Error, hop: usize, url: &Url) -> FetchError {
    if error.is_timeout() {
        return FetchError::Timeout;
    }
    if let Some(refusal) = refusal_in(&error) {
        return listener_or(hop, refusal, |r| FetchError::HostNotAllowed {
            host: r.host,
            hop,
        });
    }
    FetchError::Transport(transport_words(
        &error,
        url.host_str().unwrap_or("the server"),
    ))
}

// What went wrong on the wire, said the way a user knows it; the client's error chain names
// layers (hyper, rustls, the resolver) nobody importing a file should have to read.
fn transport_words(error: &reqwest::Error, host: &str) -> String {
    if !error.is_connect() {
        return format!("the connection to {host} broke before the file arrived");
    }
    match connect_cause(error) {
        ConnectCause::Dns => format!("the host {host} could not be found"),
        ConnectCause::Refused => format!("{host} refused the connection"),
        ConnectCause::TlsUnknownIssuer => format!("the certificate of {host} is not trusted"),
        ConnectCause::TlsExpired => format!("the certificate of {host} has expired"),
        ConnectCause::TlsWrongProtocol => {
            format!("{host} did not answer over https; try the http:// link")
        }
        ConnectCause::Tls => format!("the secure connection to {host} failed"),
        _ => format!("cannot connect to {host}"),
    }
}

/// A one-off client for one hop: routed by `rule`, no cookie store, no automatic redirects, the
/// system roots plus any CA file, and the guard resolver only under a `policy`.
fn client(
    opts: &SourceFetch,
    policy: Option<HostPolicy>,
    rule: &ProxyRule,
    system: &Arc<SystemProxy>,
) -> Result<Client, FetchError> {
    let mut builder = Client::builder()
        .redirect(Policy::none())
        .tls_danger_accept_invalid_certs(opts.insecure);
    if let Some(policy) = policy {
        builder = builder.dns_resolver(Arc::new(Guard {
            policy,
            lookup: Arc::new(SystemLookup),
        }));
    }
    if let Some(path) = &opts.ca_file {
        let roots = read_ca(path).map_err(|e| FetchError::Transport(e.to_string()))?;
        builder = if opts.keep_default_roots {
            builder.tls_certs_merge(roots)
        } else {
            builder.tls_certs_only(roots)
        };
    }
    apply_rule(builder, rule, system)
        .build()
        .map_err(|e| FetchError::Transport(chain(e)))
}

/// The collection name to use for an imported URL: the last non-empty path segment,
/// percent-decoded and without its extension, else the host. `None` when `url` is not an
/// http(s) URL.
#[must_use]
pub fn default_import_name(url: &str) -> Option<String> {
    let url = Url::parse(url).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let from_path = url
        .path_segments()
        .and_then(|mut segments| segments.rfind(|s| !s.is_empty()))
        .map(|s| percent_decode_str(s).decode_utf8_lossy().into_owned())
        .map(|s| match s.rsplit_once('.') {
            Some((stem, _)) if !stem.is_empty() => stem.to_owned(),
            _ => s,
        })
        .filter(|s| !s.is_empty());
    from_path.or_else(|| url.host_str().map(str::to_owned))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(text: &str) -> Url {
        Url::parse(text).expect("url")
    }

    // Judged as strings only: nothing here connects or looks a name up.
    #[test]
    fn a_hop_policy_admits_the_proxy_only_under_the_opt_in() {
        let base: HostPolicy = Arc::new(|host: &str| host == "api.test");
        let proxy = url("http://Proxy.Corp:3128/");
        let plain = SourceFetch::default();
        let refused = judge(&proxy, &hop_policy(&plain, &base, &proxy)).expect_err("not admitted");
        assert_eq!(refused.host, "proxy.corp");

        let admitting = hop_policy(&plain.admit_configured_proxy(), &base, &proxy);
        assert!(judge(&proxy, &admitting).is_ok());
        assert!(judge(&url("http://api.test/"), &admitting).is_ok());
        let refused = judge(&url("http://other.test/"), &admitting).expect_err("only the proxy");
        assert_eq!(refused.host, "other.test");
    }

    fn origin(text: &str) -> DescriptionOrigin {
        DescriptionOrigin::of(text).expect("an origin")
    }

    #[test]
    fn a_hop_keeps_the_origin_or_moves_once_from_http_to_https() {
        let http = origin("http://h.test/a");
        assert_eq!(
            next_pin(&http, &url("http://h.test/b?x=1")),
            Some(http.clone())
        );
        assert_eq!(
            next_pin(&http, &url("http://H.test./b")),
            Some(http.clone())
        );
        let upgraded = next_pin(&http, &url("https://h.test/a")).expect("the upgrade passes");
        assert_eq!(upgraded.to_string(), "https://h.test");
        assert_eq!(
            next_pin(&http, &url("https://h.test:443/a")),
            Some(upgraded.clone())
        );
        assert_eq!(
            next_pin(&origin("http://h.test:80/a"), &url("https://h.test/a")),
            Some(upgraded.clone())
        );
        // From then on the https origin is the one every hop must keep.
        assert_eq!(
            next_pin(&upgraded, &url("https://h.test/c")),
            Some(upgraded.clone())
        );
        assert_eq!(next_pin(&upgraded, &url("http://h.test/a")), None);
    }

    #[test]
    fn a_hop_to_another_scheme_port_or_host_is_refused() {
        assert_eq!(
            next_pin(&origin("https://h.test/a"), &url("http://h.test/a")),
            None
        );
        let http = origin("http://h.test/a");
        for hop in [
            "https://h.test:8443/a",
            "http://h.test:8080/a",
            "https://other.test/a",
            "http://other.test/a",
            "http://127.0.0.1/a",
            "http://localhost/a",
        ] {
            assert_eq!(next_pin(&http, &url(hop)), None, "{hop}");
        }
        // The upgrade is only between the two default ports.
        let odd = origin("http://h.test:8080/a");
        assert_eq!(next_pin(&odd, &url("https://h.test:8080/a")), None);
        assert_eq!(next_pin(&odd, &url("https://h.test/a")), None);
    }
}
