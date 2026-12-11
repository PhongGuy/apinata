//! Plain forwarding: where a request goes, which addresses it may reach, and the relay that
//! sends it there with only its end-to-end headers.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Instant, SystemTime};

use http_body_util::BodyExt as _;
use hyper::body::Incoming;
use hyper::header::{CONNECTION, HOST, HeaderName, HeaderValue, UPGRADE};
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;

use super::CaptureEvent;
use super::guard::{is_proxy_itself, upstream_allowed};
use super::record::{Copied, Slot};
use super::server::{Reverse, Shared, is_approved, text};
use super::tunnel::relay;
use super::upstream::Body;
use crate::export::HarExchange;

/// The CONNECT target a decrypted connection is bound to; `host` is bracketless.
#[derive(Clone, Debug)]
pub(crate) struct Origin {
    pub(crate) host: String,
    pub(crate) port: u16,
}

/// Why a request on a decrypted connection is not forwarded.
pub(crate) enum Misfit {
    /// Not origin-form or absolute `https://` (a nested CONNECT, `http://`, `*`): 400.
    Form,
    /// `Host` or the absolute-form authority names another authority: 403 and `Refused`.
    Authority(String),
}

/// Where one request is forwarded and how it is recorded.
pub(crate) struct Target {
    pub(crate) https: bool,
    /// The host to resolve or connect to, without IPv6 brackets.
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) path_and_query: String,
    /// The `Host` value to send instead of the client's.
    pub(crate) host_header: Option<String>,
    /// The URL as recorded.
    pub(crate) url: String,
}

impl Target {
    /// The target of an absolute-form `http://` request; `None` for any other scheme.
    pub(crate) fn absolute(uri: &http::Uri) -> Option<Target> {
        if uri.scheme_str() != Some("http") {
            return None;
        }
        let host = uri.host()?.trim_start_matches('[').trim_end_matches(']');
        if host.is_empty() {
            return None;
        }
        let mut target = Target {
            https: false,
            host: host.to_string(),
            port: uri.port_u16().unwrap_or(80),
            path_and_query: uri.path_and_query().map_or("/", |p| p.as_str()).to_string(),
            host_header: None,
            url: uri.to_string(),
        };
        // The request target's authority wins over the client's Host, as a proxy must send.
        target.host_header = Some(target.authority());
        Some(target)
    }

    /// The reverse upstream's target for an origin-form request, its base path joined before.
    pub(crate) fn reverse(rev: &Reverse, path_and_query: &str) -> Target {
        let path_and_query = format!("{}{path_and_query}", rev.base_path);
        Target {
            https: rev.https,
            host: rev.host.clone(),
            port: rev.port,
            url: format!("{}{path_and_query}", rev.origin),
            path_and_query,
            host_header: Some(rev.authority.clone()),
        }
    }

    /// Origin-form, or absolute `https://` to the same authority, as an https target at
    /// `origin`. Hosts compare ASCII case-insensitively, a missing port is 443, and a missing
    /// `Host` passes. `host_header` and the recorded URL use `authority()` (443 left out).
    pub(crate) fn intercepted(
        origin: &Origin,
        uri: &http::Uri,
        host: Option<&str>,
    ) -> Result<Target, Misfit> {
        let origin_form = uri.scheme().is_none() && uri.path().starts_with('/');
        let absolute_https = uri.scheme_str() == Some("https");
        if !origin_form && !absolute_https {
            return Err(Misfit::Form);
        }
        // The connection was opened to one authority, so every name the request carries
        // must be that one; anything else would forward under a certificate minted for it.
        if absolute_https {
            let named = uri.authority().map_or("", |a| a.as_str());
            if !uri.authority().is_some_and(|a| same_authority(origin, a)) {
                return Err(misfit_authority(origin, named));
            }
        }
        if let Some(host) = host {
            match host.parse::<http::uri::Authority>() {
                Ok(a) if same_authority(origin, &a) => {}
                _ => return Err(misfit_authority(origin, host)),
            }
        }
        let mut target = Target {
            https: true,
            host: origin.host.clone(),
            port: origin.port,
            path_and_query: uri.path_and_query().map_or("/", |p| p.as_str()).to_string(),
            host_header: None,
            url: String::new(),
        };
        let authority = target.authority();
        target.url = format!("https://{authority}{}", target.path_and_query);
        target.host_header = Some(authority);
        Ok(target)
    }

    // `host[:port]` without userinfo, the default port left out.
    fn authority(&self) -> String {
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        let default = if self.https { 443 } else { 80 };
        if self.port == default {
            host
        } else {
            format!("{host}:{}", self.port)
        }
    }
}

// The host and port, brackets and ASCII case aside, are the CONNECT authority's.
fn same_authority(origin: &Origin, a: &http::uri::Authority) -> bool {
    let host = a.host().trim_start_matches('[').trim_end_matches(']');
    host.eq_ignore_ascii_case(&origin.host) && a.port_u16().unwrap_or(443) == origin.port
}

fn misfit_authority(origin: &Origin, named: &str) -> Misfit {
    Misfit::Authority(format!(
        "{named} is not {}:{}, the host this connection was opened to",
        origin.host, origin.port
    ))
}

/// Why a target was not dialled.
#[derive(Debug)]
pub(crate) enum Denied {
    /// The guard ruled every address out.
    Refused(String),
    /// The name did not resolve.
    Unreachable(String),
}

/// The addresses to dial for the normalised host: an IP literal as is, else one resolver call;
/// for a non-loopback peer only `upstream_allowed` ones; never an unspecified address or the
/// proxy itself. Empty after filtering is `Refused`.
pub(crate) async fn addresses(
    host: &str,
    port: u16,
    peer: SocketAddr,
    shared: &Shared,
) -> Result<Vec<SocketAddr>, Denied> {
    // The approved-host check comes first, so an unlisted name never reaches the resolver.
    if let Some(list) = &shared.allow_hosts
        && !is_approved(list, host)
    {
        return Err(Denied::Refused(format!(
            "{host} is not an approved host for this capture"
        )));
    }
    // The name the allow-list judged is the name resolved, so a percent-encoded or numeric
    // spelling can neither slip past the list nor reach the resolver as written.
    let Some(name) = crate::trust::normalize_host(host) else {
        return Err(Denied::Refused(format!("{host} is not a valid host name")));
    };
    let name = name.trim_start_matches('[').trim_end_matches(']');
    // Resolved once here; the connect gets exactly these addresses, so a second lookup
    // cannot swap in one the guard never saw.
    let resolved = match name.parse::<IpAddr>() {
        Ok(ip) => vec![SocketAddr::new(ip, port)],
        Err(_) => (shared.resolve)(name.to_string(), port)
            .await
            .map_err(|e| Denied::Unreachable(format!("cannot resolve {host}: {e}")))?,
    };
    if resolved.is_empty() {
        return Err(Denied::Unreachable(format!("{host} has no address")));
    }
    let local_peer = peer.ip().to_canonical().is_loopback();
    let allowed: Vec<SocketAddr> = resolved
        .into_iter()
        .filter(|a| local_peer || upstream_allowed(a.ip()))
        // A dial to 0.0.0.0 or :: lands on this host, possibly the proxy, and nothing
        // legitimate targets it.
        .filter(|a| !a.ip().to_canonical().is_unspecified())
        .filter(|a| !is_proxy_itself(*a, shared.local))
        .collect();
    if allowed.is_empty() {
        return Err(Denied::Refused(format!(
            "{host} resolves only to addresses this client may not reach through the proxy"
        )));
    }
    Ok(allowed)
}

/// The answer to a target that was not dialled: 403 with a `Refused` event, or 502 without one.
pub(crate) fn denied(why: Denied, peer: SocketAddr, shared: &Shared) -> Response<Body> {
    match why {
        Denied::Refused(reason) => {
            (shared.events)(CaptureEvent::Refused {
                peer,
                reason: reason.clone(),
            });
            text(StatusCode::FORBIDDEN, format!("{reason}\n"))
        }
        Denied::Unreachable(reason) => text(StatusCode::BAD_GATEWAY, format!("{reason}\n")),
    }
}

/// `Connection` holds the `upgrade` token and `Upgrade` is `websocket` (any case).
pub(crate) fn is_websocket_upgrade(headers: &http::HeaderMap) -> bool {
    let upgrade_named = headers
        .get_all(CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|t| t.trim().eq_ignore_ascii_case("upgrade"));
    let websocket = headers
        .get(UPGRADE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("websocket"));
    upgrade_named && websocket
}

// Puts back the two headers a WebSocket handshake needs after the hop-by-hop strip.
fn keep_upgrade(headers: &mut http::HeaderMap, upgrade: Option<HeaderValue>) {
    if let Some(upgrade) = upgrade {
        headers.insert(CONNECTION, HeaderValue::from_static("upgrade"));
        headers.insert(UPGRADE, upgrade);
    }
}

// Hop-by-hop headers (RFC 9110 7.6.1) plus the proxy-only ones that clients still send.
const HOP_BY_HOP: [&str; 9] = [
    "connection",
    "keep-alive",
    "proxy-connection",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

/// Removes every header named in `Connection`, then the fixed hop-by-hop set.
pub(crate) fn strip_hop_by_hop(headers: &mut http::HeaderMap) {
    let named: Vec<HeaderName> = headers
        .get_all(CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .filter_map(|n| HeaderName::from_bytes(n.trim().as_bytes()).ok())
        .collect();
    for name in named {
        headers.remove(name);
    }
    for name in HOP_BY_HOP {
        headers.remove(name);
    }
}

/// Relays `req` to `target` over a fresh upstream connection: 403 with a `Refused` event when
/// the guard rules every address out, 502 when the upstream cannot be reached or fails.
/// A WebSocket handshake answered with 101 becomes a raw tunnel between the two connections.
pub(crate) async fn forward(
    mut req: Request<Incoming>,
    target: Target,
    peer: SocketAddr,
    shared: Arc<Shared>,
) -> Response<Body> {
    let started = SystemTime::now();
    let clock = Instant::now();
    let addrs = match addresses(&target.host, target.port, peer, &shared).await {
        Ok(addrs) => addrs,
        Err(why) => return denied(why, peer, &shared),
    };

    let websocket = is_websocket_upgrade(req.headers());
    let client_upgrade = websocket.then(|| hyper::upgrade::on(&mut req));
    let (mut parts, body) = req.into_parts();
    let upgrade = websocket
        .then(|| parts.headers.get(UPGRADE).cloned())
        .flatten();
    strip_hop_by_hop(&mut parts.headers);
    keep_upgrade(&mut parts.headers, upgrade);
    if let Some(value) = target
        .host_header
        .as_deref()
        .and_then(|h| HeaderValue::from_str(h).ok())
    {
        parts.headers.insert(HOST, value);
    }
    let uri = match target.path_and_query.parse() {
        Ok(uri) => uri,
        Err(e) => {
            return text(
                StatusCode::BAD_REQUEST,
                format!("bad request target: {e}\n"),
            );
        }
    };

    // The record holds the request as sent upstream; its head counts against the budget
    // before any body byte does, and past a cap the request is relayed without a tee.
    let request_headers = header_list(&parts.headers);
    let head = target.url.len() + head_size(&request_headers);
    let mut recording = shared.recorder.begin(head).map(|slot| {
        let mut x = HarExchange::new(parts.method.as_str(), target.url.as_str());
        x.started = started;
        x.http_version = "HTTP/1.1".to_string();
        x.request_headers = request_headers;
        Recording {
            slot,
            x,
            request: None,
            clock,
        }
    });
    let body = match &mut recording {
        Some(rec) => {
            let (tee, copy) = rec.slot.tee(body);
            rec.request = Some(copy);
            tee.boxed_unsync()
        }
        None => body.map_err(Into::into).boxed_unsync(),
    };
    let mut out = Request::new(body);
    *out.method_mut() = parts.method;
    *out.headers_mut() = parts.headers;
    *out.uri_mut() = uri;

    let tls_name = target.https.then_some(target.host.as_str());
    let sent = match shared.client.connect(&addrs, tls_name).await {
        Ok(conn) => conn.send(out).await,
        Err(e) => Err(e),
    };
    match sent {
        Ok(mut resp) => {
            let switched = resp.status() == StatusCode::SWITCHING_PROTOCOLS;
            let tunnel = match client_upgrade {
                Some(client) if switched => Some((client, hyper::upgrade::on(&mut resp))),
                _ => None,
            };
            let (mut resp_parts, body) = resp.into_parts();
            let upgrade = tunnel
                .as_ref()
                .and_then(|_| resp_parts.headers.get(UPGRADE).cloned());
            strip_hop_by_hop(&mut resp_parts.headers);
            keep_upgrade(&mut resp_parts.headers, upgrade);
            if let Some((client, upstream)) = tunnel {
                let upstream = async move { upstream.await.ok().map(TokioIo::new) };
                relay(&shared, &parts.extensions, client, upstream, |_, _, _| {});
            }
            // The response head is held like the request head; when it does not fit, the
            // exchange is dropped from the record and still relayed.
            let recording = recording.and_then(|mut rec| {
                let headers = header_list(&resp_parts.headers);
                rec.slot.hold(head_size(&headers)).then(|| {
                    rec.x.response_headers = headers;
                    rec
                })
            });
            let body = match recording {
                Some(mut rec) => {
                    rec.x.status = resp_parts.status.as_u16();
                    rec.x.status_text = canonical_reason(resp_parts.status);
                    if switched {
                        // A handshake is recorded without bodies; what follows is a tunnel.
                        rec.request = None;
                        rec.finish(None, None);
                        body.map_err(Into::into).boxed_unsync()
                    } else {
                        let (tee, copy) = rec.slot.tee(body);
                        rec.finish(Some(copy), None);
                        tee.boxed_unsync()
                    }
                }
                None => body.map_err(Into::into).boxed_unsync(),
            };
            Response::from_parts(resp_parts, body)
        }
        Err(e) => {
            if let Some(mut rec) = recording {
                rec.x.status = StatusCode::BAD_GATEWAY.as_u16();
                rec.x.status_text = canonical_reason(StatusCode::BAD_GATEWAY);
                rec.finish(None, Some(e.to_string()));
            }
            text(StatusCode::BAD_GATEWAY, format!("{e}\n"))
        }
    }
}

/// One recorded exchange in flight: its claimed slot, what is known of it so far, and the
/// request body's copy.
struct Recording {
    slot: Slot,
    x: HarExchange,
    request: Option<tokio::sync::oneshot::Receiver<Copied>>,
    clock: Instant,
}

impl Recording {
    // Waits off the request path for both copies, so the time runs to the response body's end.
    fn finish(
        self,
        response: Option<tokio::sync::oneshot::Receiver<Copied>>,
        error: Option<String>,
    ) {
        tokio::spawn(async move {
            let request = match self.request {
                Some(copy) => copy.await.ok(),
                None => None,
            };
            let response = match response {
                Some(copy) => copy.await.ok(),
                None => None,
            };
            let mut x = self.x;
            x.time = self.clock.elapsed();
            self.slot.finish(x, request, response, error).await;
        });
    }
}

fn header_list(headers: &http::HeaderMap) -> Vec<(String, String)> {
    headers
        .iter()
        .map(|(n, v)| {
            (
                n.as_str().to_string(),
                String::from_utf8_lossy(v.as_bytes()).into_owned(),
            )
        })
        .collect()
}

fn head_size(headers: &[(String, String)]) -> usize {
    headers.iter().map(|(n, v)| n.len() + v.len()).sum()
}

fn canonical_reason(status: StatusCode) -> String {
    status.canonical_reason().unwrap_or("").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::server::Resolve;
    use crate::capture::testkit::kit;
    use crate::capture::{CaptureEvent, CaptureLimit, CaptureOptions};
    use futures_util::future::BoxFuture;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;
    use wiremock::matchers::method;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    // A resolver that answers `addrs` for every name and counts its calls.
    fn fixed(addrs: Vec<SocketAddr>, calls: Arc<AtomicUsize>) -> Resolve {
        Arc::new(
            move |_: String, _: u16| -> BoxFuture<'static, std::io::Result<Vec<SocketAddr>>> {
                calls.fetch_add(1, Ordering::SeqCst);
                let addrs = addrs.clone();
                Box::pin(async move { Ok(addrs) })
            },
        )
    }

    fn get(target: &str, host: &str) -> String {
        format!("GET {target} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n")
    }

    #[test]
    fn an_ipv6_literal_target_loses_its_brackets() {
        let t = Target::absolute(&"http://[::1]:8080/a?b=1".parse().unwrap()).unwrap();
        assert_eq!(
            (t.host.as_str(), t.port, t.path_and_query.as_str()),
            ("::1", 8080, "/a?b=1"),
            "target"
        );
        let t = Target::absolute(&"http://a.test".parse().unwrap()).unwrap();
        assert_eq!((t.port, t.path_and_query.as_str()), (80, "/"), "defaults");
        assert!(
            Target::absolute(&"https://a.test/".parse().unwrap()).is_none(),
            "https needs CONNECT"
        );
    }

    #[test]
    fn hop_by_hop_headers_and_those_connection_names_are_stripped() {
        let mut h = http::HeaderMap::new();
        for (k, v) in [
            ("connection", "close, x-hop"),
            ("x-hop", "1"),
            ("keep-alive", "5"),
            ("te", "trailers"),
            ("trailer", "x"),
            ("transfer-encoding", "chunked"),
            ("upgrade", "h2c"),
            ("proxy-connection", "keep-alive"),
            ("proxy-authenticate", "Basic"),
            ("proxy-authorization", "Basic eDp5"),
            ("x-keep", "1"),
        ] {
            h.insert(
                http::HeaderName::from_static(k),
                http::HeaderValue::from_static(v),
            );
        }
        strip_hop_by_hop(&mut h);
        let names: Vec<&str> = h.keys().map(|k| k.as_str()).collect();
        assert_eq!(names, ["x-keep"], "only end-to-end headers stay");
    }

    // A resolver that fails for every name.
    fn failing() -> Resolve {
        Arc::new(
            |_: String, _: u16| -> BoxFuture<'static, std::io::Result<Vec<SocketAddr>>> {
                Box::pin(async { Err(std::io::Error::other("no such host")) })
            },
        )
    }

    #[tokio::test]
    async fn forward_mode_sends_the_target_authority_as_host() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        let kit = kit(CaptureOptions::new(), |_| {});
        let a = server.address().to_string();
        let reply = kit
            .raw(
                "127.0.0.1:5000",
                &get(&format!("http://{a}/"), "elsewhere.test"),
            )
            .await;
        assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
        let seen = server.received_requests().await.unwrap();
        assert_eq!(seen[0].headers["host"], a.as_str(), "host replaced");
    }

    // Waits up to `wait` for the recorder to hold `n` exchanges.
    async fn recorded(kit: &crate::capture::testkit::Kit, n: usize, wait: Duration) -> bool {
        tokio::time::timeout(wait, async {
            while kit.shared.recorder.entries().len() < n {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .is_ok()
    }

    #[tokio::test]
    async fn an_exchange_cut_while_waiting_upstream_gives_back_its_cap() {
        // An upstream that accepts and never answers, so the idle cut ends the exchange.
        let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let silent_addr = silent.local_addr().unwrap();
        let hold = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((socket, _)) = silent.accept().await {
                held.push(socket);
            }
        });
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        let options = CaptureOptions::new().max_entries(1).max_bytes(2000);
        let kit = kit(options, |s| s.limits.idle = Duration::from_millis(300));
        let body = "x".repeat(1500);
        let post = format!(
            "POST http://{silent_addr}/ HTTP/1.1\r\nHost: {silent_addr}\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let reply = kit.raw("127.0.0.1:5000", &post).await;
        assert!(reply.is_empty(), "cut while waiting: {reply}");
        let a = server.address().to_string();
        let reply = kit
            .raw("127.0.0.1:5000", &get(&format!("http://{a}/"), &a))
            .await;
        assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
        let later = recorded(&kit, 1, Duration::from_secs(5)).await;
        hold.abort();
        assert!(later, "the later exchange is recorded");
    }

    #[tokio::test]
    async fn a_response_head_over_the_byte_cap_is_relayed_but_not_recorded() {
        let big = "v".repeat(1000);
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).insert_header("x-big", big.as_str()))
            .mount(&server)
            .await;
        let kit = kit(CaptureOptions::new().max_bytes(400), |_| {});
        let a = server.address().to_string();
        let reply = kit
            .raw("127.0.0.1:5000", &get(&format!("http://{a}/"), &a))
            .await;
        assert!(
            reply.starts_with("HTTP/1.1 200") && reply.contains(&big),
            "relayed: {reply}"
        );
        assert!(
            kit.events()
                .iter()
                .any(|e| matches!(e, CaptureEvent::Limit(CaptureLimit::Bytes))),
            "{:?}",
            kit.events()
        );
        assert!(
            !recorded(&kit, 1, Duration::from_millis(500)).await,
            "not recorded"
        );
    }

    #[tokio::test]
    async fn a_resolver_error_answers_502_and_dials_nothing() {
        let server = MockServer::start().await;
        let kit = kit(CaptureOptions::new(), |s| s.resolve = failing());
        let host = format!("gone.test:{}", server.address().port());
        let reply = kit
            .raw("127.0.0.1:5000", &get(&format!("http://{host}/"), &host))
            .await;
        assert!(reply.starts_with("HTTP/1.1 502"), "{reply}");
        assert!(kit.events().is_empty(), "{:?}", kit.events());
        assert!(
            server.received_requests().await.unwrap().is_empty(),
            "nothing was dialled"
        );
    }

    #[tokio::test]
    async fn a_mixed_address_list_keeps_only_the_allowed_addresses() {
        let loopback: SocketAddr = "127.0.0.1:8080".parse().unwrap();
        let lan: SocketAddr = "10.0.0.1:8080".parse().unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let kit = kit(CaptureOptions::new(), |s| {
            s.resolve = fixed(vec![loopback, lan], calls)
        });
        let peer: SocketAddr = "192.168.1.20:5000".parse().unwrap();
        let addrs = addresses("mixed.test", 8080, peer, &kit.shared)
            .await
            .unwrap();
        assert_eq!(addrs, [lan], "loopback dropped for a LAN client");
    }

    #[tokio::test]
    async fn a_lan_client_cannot_reach_a_loopback_upstream() {
        let server = MockServer::start().await;
        let kit = kit(CaptureOptions::new(), |_| {});
        let a = server.address().to_string();
        let reply = kit
            .raw("192.168.1.20:5000", &get(&format!("http://{a}/"), &a))
            .await;
        assert!(reply.starts_with("HTTP/1.1 403"), "{reply}");
        assert!(
            kit.events()
                .iter()
                .any(|e| matches!(e, CaptureEvent::Refused { .. })),
            "{:?}",
            kit.events()
        );
        assert!(
            server.received_requests().await.unwrap().is_empty(),
            "nothing reached the upstream"
        );
    }

    #[tokio::test]
    async fn a_name_resolving_to_mapped_loopback_is_refused_for_a_lan_client() {
        let server = MockServer::start().await;
        let port = server.address().port();
        let mapped = SocketAddr::new("::ffff:127.0.0.1".parse().unwrap(), port);
        let kit = kit(CaptureOptions::new(), |s| {
            s.resolve = fixed(vec![mapped], Arc::new(AtomicUsize::new(0)));
        });
        let host = format!("rebind.test:{port}");
        let reply = kit
            .raw("10.0.0.7:5000", &get(&format!("http://{host}/"), &host))
            .await;
        assert!(reply.starts_with("HTTP/1.1 403"), "{reply}");
        assert!(
            server.received_requests().await.unwrap().is_empty(),
            "nothing reached the upstream"
        );
    }

    #[tokio::test]
    async fn unspecified_destinations_are_refused_without_dialling() {
        // The proxy listens on loopback, where a dial to 0.0.0.0 or :: would reach itself.
        let unspecified: SocketAddr = "0.0.0.0:9".parse().unwrap();
        let kit = kit(CaptureOptions::new(), |s| {
            s.resolve = fixed(vec![unspecified], Arc::new(AtomicUsize::new(0)))
        });
        let peer: SocketAddr = "127.0.0.1:5000".parse().unwrap();
        for host in ["0.0.0.0", "::", "::ffff:0.0.0.0", "loop.test"] {
            let got = addresses(host, 9, peer, &kit.shared).await;
            assert!(matches!(got, Err(Denied::Refused(_))), "{host}: {got:?}");
        }
    }

    // A resolver that answers 10.0.0.1 for every name and keeps each name it was asked.
    fn recording(names: Arc<std::sync::Mutex<Vec<String>>>) -> Resolve {
        Arc::new(
            move |host: String,
                  port: u16|
                  -> BoxFuture<'static, std::io::Result<Vec<SocketAddr>>> {
                names.lock().unwrap().push(host);
                Box::pin(async move { Ok(vec![SocketAddr::from(([10, 0, 0, 1], port))]) })
            },
        )
    }

    #[tokio::test]
    async fn an_unlisted_name_never_reaches_the_resolver() {
        let names = Arc::new(std::sync::Mutex::new(Vec::new()));
        let asked = Arc::clone(&names);
        let options = CaptureOptions::new().allow_hosts(vec!["example.test".into()]);
        let kit = kit(options, move |s| s.resolve = recording(asked));
        let peer: SocketAddr = "127.0.0.1:5000".parse().unwrap();
        for host in [
            "other.test",
            "example.test.evil",
            "%65xample.test%2e%2e",
            "exa mple.test",
        ] {
            let got = addresses(host, 80, peer, &kit.shared).await;
            assert!(matches!(got, Err(Denied::Refused(_))), "{host}: {got:?}");
        }
        assert!(
            names.lock().unwrap().is_empty(),
            "{:?}",
            names.lock().unwrap()
        );
    }

    #[tokio::test]
    async fn the_resolver_gets_the_name_the_allow_list_approved() {
        let names = Arc::new(std::sync::Mutex::new(Vec::new()));
        let asked = Arc::clone(&names);
        let options = CaptureOptions::new().allow_hosts(vec!["example.test".into()]);
        let kit = kit(options, move |s| s.resolve = recording(asked));
        let peer: SocketAddr = "127.0.0.1:5000".parse().unwrap();
        for host in ["ex%61mple.test", "EXAMPLE.test."] {
            let got = addresses(host, 80, peer, &kit.shared).await;
            assert!(got.is_ok(), "{host}: {got:?}");
        }
        assert_eq!(*names.lock().unwrap(), ["example.test", "example.test"]);
    }

    #[tokio::test]
    async fn numeric_ipv4_forms_are_judged_as_the_address_they_name() {
        // `2130706433`, `0x7f.1` and `127.1` all spell 127.0.0.1, so none is looked up.
        let names = Arc::new(std::sync::Mutex::new(Vec::new()));
        let asked = Arc::clone(&names);
        let kit = kit(CaptureOptions::new(), move |s| s.resolve = recording(asked));
        let lan: SocketAddr = "192.168.1.20:5000".parse().unwrap();
        let local: SocketAddr = "127.0.0.1:5000".parse().unwrap();
        for host in ["2130706433", "0x7f.1", "127.1"] {
            let got = addresses(host, 8080, lan, &kit.shared).await;
            assert!(matches!(got, Err(Denied::Refused(_))), "{host}: {got:?}");
            let got = addresses(host, 8080, local, &kit.shared).await;
            assert_eq!(
                got.unwrap(),
                [SocketAddr::from(([127, 0, 0, 1], 8080))],
                "{host}"
            );
        }
        assert!(
            names.lock().unwrap().is_empty(),
            "{:?}",
            names.lock().unwrap()
        );
        let listed = CaptureOptions::new().allow_hosts(vec!["127.0.0.1".into()]);
        let approved = crate::capture::testkit::kit(listed, |_| {});
        let got = addresses("2130706433", 8080, local, &approved.shared).await;
        assert!(got.is_ok(), "approved as 127.0.0.1: {got:?}");
    }

    #[tokio::test]
    async fn a_loopback_client_reaches_a_name_through_one_resolution() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(204))
            .mount(&server)
            .await;
        let addr = *server.address();
        let calls = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&calls);
        let kit = kit(CaptureOptions::new(), move |s| {
            s.resolve = fixed(vec![addr], counted)
        });
        let host = format!("api.test:{}", addr.port());
        let reply = kit
            .raw("127.0.0.1:5000", &get(&format!("http://{host}/"), &host))
            .await;
        assert!(reply.starts_with("HTTP/1.1 204"), "{reply}");
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "resolved once, dialled what passed"
        );
    }
}

#[cfg(test)]
mod intercepted_tests {
    use super::*;

    fn origin(host: &str, port: u16) -> Origin {
        Origin {
            host: host.into(),
            port,
        }
    }

    fn uri(s: &str) -> http::Uri {
        s.parse().unwrap()
    }

    #[test]
    fn an_origin_form_request_goes_to_the_connect_authority() {
        let Ok(t) =
            Target::intercepted(&origin("a.test", 8443), &uri("/p?q=1"), Some("A.test:8443"))
        else {
            panic!("refused")
        };
        assert!(t.https, "https");
        assert_eq!(
            (t.host.as_str(), t.port),
            ("a.test", 8443),
            "the CONNECT authority"
        );
        assert_eq!(t.path_and_query, "/p?q=1", "path kept");
        assert_eq!(t.host_header.as_deref(), Some("a.test:8443"), "Host sent");
        assert_eq!(t.url, "https://a.test:8443/p?q=1", "recorded URL");
    }

    #[test]
    fn port_443_matches_a_bare_host_and_a_missing_host_passes() {
        for host in [Some("a.test"), Some("a.test:443"), None] {
            let Ok(t) = Target::intercepted(&origin("a.test", 443), &uri("/"), host) else {
                panic!("{host:?} refused")
            };
            assert_eq!(t.url, "https://a.test/", "{host:?}");
            assert_eq!(t.host_header.as_deref(), Some("a.test"), "{host:?}");
        }
    }

    #[test]
    fn absolute_https_to_the_same_authority_is_accepted() {
        let Ok(t) =
            Target::intercepted(&origin("a.test", 8443), &uri("https://a.test:8443/x"), None)
        else {
            panic!("refused")
        };
        assert_eq!(t.url, "https://a.test:8443/x", "recorded URL");
    }

    #[test]
    fn another_authority_is_refused() {
        for (u, host) in [
            ("/", Some("b.test:8443")),
            ("/", Some("a.test")),
            ("https://b.test:8443/", None),
        ] {
            let got = Target::intercepted(&origin("a.test", 8443), &uri(u), host);
            assert!(matches!(got, Err(Misfit::Authority(_))), "{u} {host:?}");
        }
    }

    #[test]
    fn plain_http_and_other_forms_are_refused() {
        for u in ["http://a.test:8443/", "a.test:8443", "*"] {
            let got = Target::intercepted(&origin("a.test", 8443), &uri(u), Some("a.test:8443"));
            assert!(matches!(got, Err(Misfit::Form)), "{u}");
        }
    }
}
