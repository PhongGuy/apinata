//! The hyper accept loop and request handler behind [`super::start`].

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant, SystemTime};

use http_body_util::{BodyExt, Full, Limited};
use hyper::body::{Bytes, Incoming};
use hyper::ext::ReasonPhrase;
use hyper::{Request, Response};
use tokio::net::TcpListener;
use tokio::task::JoinSet;

use super::conn::{ConnFault, CutBody, Dropped, FaultIo, MockBody};
use super::pick::{Candidate, Overrides, Pick, parse_query, pick};
use super::respond::{HitLog, fill_params, miss_body};
use super::routes::{Entry, Route, RouteTable, path_segments};
use super::scenario::{Fault, Faults, Plan};
use super::{HitHook, MockFault, MockHit};
use crate::dynamic::{self, Generator};

/// Largest request body read before answering 413.
const MAX_BODY: usize = 1024 * 1024;

/// How long a connection may take to send a request head, idle keep-alive included.
pub(super) const HEAD_WAIT: Duration = Duration::from_secs(30);

/// How long a request body may take to arrive in full.
pub(super) const BODY_WAIT: Duration = Duration::from_secs(30);

/// The least time between two warnings that connections are being refused, and between two
/// that answers went unread.
const REFUSED_WARN_EVERY: Duration = Duration::from_secs(10);

/// Everything a connection needs, shared across tasks; only the route table is ever replaced.
pub(super) struct Shared {
    pub table: std::sync::RwLock<Arc<RouteTable>>,
    pub log: Arc<HitLog>,
    pub delay: Duration,
    pub hook: Option<HitHook>,
    /// The context's fixed seed and clock for `{{$name}}` values, so a seeded run repeats.
    pub dynamic: std::sync::RwLock<Option<(u64, SystemTime)>>,
    pub faults: std::sync::Mutex<Faults>,
    /// One permit per connection open at once.
    pub slots: Arc<tokio::sync::Semaphore>,
    pub max_connections: usize,
    pub head_wait: Duration,
    pub body_wait: Duration,
    pub write_wait: Duration,
    /// Connections closed unanswered because no slot was free.
    pub refused: std::sync::atomic::AtomicU64,
    /// Answers given up on because the client stopped reading them.
    pub unread: std::sync::atomic::AtomicU64,
    /// When the last unread-answer warning went out.
    pub unread_warned: std::sync::Mutex<Option<Instant>>,
}

impl Shared {
    pub fn faults(&self) -> std::sync::MutexGuard<'_, Faults> {
        self.faults.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Counts an answer given up on unread, warning at most once per [`REFUSED_WARN_EVERY`].
    fn count_unread(&self) {
        let unread = self.unread.fetch_add(1, Ordering::Relaxed) + 1;
        let mut warned = self.unread_warned.lock().unwrap_or_else(|e| e.into_inner());
        if warned.is_none_or(|at| at.elapsed() >= REFUSED_WARN_EVERY) {
            *warned = Some(Instant::now());
            tracing::warn!(
                unread,
                "mock server gave up on an answer its client stopped reading"
            );
        }
    }
}

/// One generator per hit, so every `{{$name}}` in its headers and body shares one clock.
fn hit_generator(shared: &Shared) -> Generator {
    match *shared.dynamic.read().unwrap_or_else(|e| e.into_inner()) {
        Some((seed, now)) => Generator::seeded(seed, now),
        None => Generator::system(),
    }
}

/// Accepts connections until the task is aborted; each one runs in a `JoinSet` owned here, so
/// aborting the task closes every connection and the listener together. Past the limit a
/// connection is accepted and dropped at once, so the client fails fast instead of queueing.
pub(super) async fn accept_loop(listener: TcpListener, shared: Arc<Shared>) {
    let mut conns = JoinSet::new();
    let mut warned: Option<Instant> = None;
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let Ok((stream, _)) = accepted else {
                    // A failed accept (e.g. fd exhaustion) is transient; back off briefly.
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    continue;
                };
                // The permit lives in the connection's task, so a finished or aborted one frees it.
                let Ok(slot) = Arc::clone(&shared.slots).try_acquire_owned() else {
                    let refused = shared.refused.fetch_add(1, Ordering::Relaxed) + 1;
                    if warned.is_none_or(|at| at.elapsed() >= REFUSED_WARN_EVERY) {
                        warned = Some(Instant::now());
                        tracing::warn!(
                            limit = shared.max_connections,
                            refused,
                            "mock server at its connection limit; closing new connections"
                        );
                    }
                    drop(stream);
                    continue;
                };
                let shared = Arc::clone(&shared);
                conns.spawn(async move {
                    let head_wait = shared.head_wait;
                    let conn = ConnFault::new();
                    let io = FaultIo::new(stream, Arc::clone(&conn), shared.write_wait);
                    let io = hyper_util::rt::TokioIo::new(io);
                    let deadline = Arc::clone(&conn);
                    let counter = Arc::clone(&shared);
                    // An `Err` from the service makes hyper drop the connection unanswered.
                    let service = hyper::service::service_fn(move |req| {
                        let shared = Arc::clone(&shared);
                        let conn = Arc::clone(&conn);
                        async move { handle(&shared, &conn, req).await }
                    });
                    // Hyper restarts the head wait before every request head and clears it once
                    // one is parsed, so it ends idle keep-alives without cutting scenario delays.
                    let serving = hyper::server::conn::http1::Builder::new()
                        .timer(hyper_util::rt::TokioTimer::new())
                        .header_read_timeout(head_wait)
                        .serve_connection(io, service);
                    // A cut the client never reads is given up on: leaving here drops the
                    // connection with whatever was not flushed.
                    let cut_overdue = tokio::select! {
                        _ = serving => false,
                        () = deadline.cut_overdue() => true,
                    };
                    // The slot is free before the count moves, so whoever sees the count can
                    // connect again.
                    drop(slot);
                    if cut_overdue || deadline.unread() {
                        counter.count_unread();
                    }
                });
            }
            // Reap finished connections; a panicked one is ignored and the loop goes on.
            Some(_) = conns.join_next(), if !conns.is_empty() => {}
        }
    }
}

fn json_value(status: u16, body: &serde_json::Value) -> Response<Bytes> {
    json_response(
        status,
        serde_json::to_vec_pretty(body).unwrap_or_default(),
        false,
    )
}

fn json_response(status: u16, body: Vec<u8>, close: bool) -> Response<Bytes> {
    let mut builder = Response::builder()
        .status(status)
        .header("content-type", "application/json");
    if close {
        builder = builder.header("connection", "close");
    }
    builder
        .body(Bytes::from(body))
        .unwrap_or_else(|_| Response::new(Bytes::new()))
}

/// A response sent in full.
fn whole(response: Response<Bytes>) -> Response<MockBody> {
    response.map(|body| MockBody::Whole(Full::new(body)))
}

fn record(shared: &Shared, hit: MockHit) {
    // Logged first so a panicking hook cannot lose the hit.
    shared.log.push(hit.clone());
    if let Some(hook) = &shared.hook {
        hook(&hit);
    }
}

/// Answers one request; `Err` ends the connection without an answer.
async fn handle(
    shared: &Shared,
    conn: &Arc<ConnFault>,
    req: Request<Incoming>,
) -> Result<Response<MockBody>, Dropped> {
    let method = req.method().as_str().to_string();
    let path = req.uri().path().to_string();
    let query = parse_query(req.uri().query());
    let overrides = Overrides {
        name: req
            .headers()
            .get("x-mock-response-name")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string),
        code: req
            .headers()
            .get("x-mock-response-code")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse().ok()),
    };
    let named = req
        .headers()
        .get("x-mock-scenario")
        .map(|v| String::from_utf8_lossy(v.as_bytes()).trim().to_string());

    // The body is never used, only bounded in size and time: an oversized or stalled one is
    // refused and the connection closed so the client sees why instead of a hang.
    let collected = tokio::time::timeout(
        shared.body_wait,
        Limited::new(req.into_body(), MAX_BODY).collect(),
    )
    .await;
    match collected {
        Ok(Ok(_)) => {}
        Ok(Err(_)) => {
            record(shared, MockHit::new(&method, &path, 413, None, false));
            let body = br#"{"error":"request body too large"}"#.to_vec();
            return Ok(whole(json_response(413, body, true)));
        }
        Err(_) => {
            record(shared, MockHit::new(&method, &path, 408, None, false));
            let body = br#"{"error":"request body not received in time"}"#.to_vec();
            return Ok(whole(json_response(408, body, true)));
        }
    }

    // A reload swaps the table; this request answers from the one current on arrival.
    let table = Arc::clone(&shared.table.read().unwrap_or_else(|e| e.into_inner()));
    let (route, others) = match table.find(&method, &path) {
        Some(route) => (Some(route), Vec::new()),
        None => (None, table.find_other_methods(&method, &path)),
    };
    let picked = match route {
        Some(route) => pick(route, &query, &overrides),
        None => Pick::Miss {
            candidates: others
                .iter()
                .flat_map(|r| {
                    r.entries.iter().map(|e| Candidate {
                        request: e.request.clone(),
                        example: e.example.name.clone(),
                        reason: format!("method is {}", r.method),
                    })
                })
                .take(20)
                .collect(),
        },
    };

    // The scenario is decided before anything is answered; one the request names but the
    // collection cannot run is refused rather than ignored.
    let template = route.map(|r| format!("/{}", r.segments.join("/")));
    let decided = shared.faults().plan(
        named.as_deref(),
        route
            .zip(template.as_deref())
            .map(|(r, t)| (r.method.as_str(), t)),
        Instant::now(),
    );
    let planned = match decided {
        Ok(planned) => planned,
        Err(e) => {
            let mut hit = MockHit::new(&method, &path, 400, None, false);
            hit.scenario = named;
            record(shared, hit);
            let body = serde_json::json!({
                "error": e.to_string(),
                "scenarios": shared.faults().names(),
            });
            return Ok(whole(json_value(400, &body)));
        }
    };
    let (scenario, plan) = match planned {
        Some((name, plan)) => (Some(name), plan),
        None => (
            None,
            Plan {
                fault: None,
                delay_ms: 0,
            },
        ),
    };

    let (response, mut hit) = match (plan.fault, &scenario) {
        (Some(Fault::RateLimited { retry_after_secs }), Some(name)) => {
            let body =
                serde_json::json!({"error": "rate limited by mock scenario", "scenario": name});
            let mut response = json_value(429, &body);
            if let Ok(value) = http::HeaderValue::from_str(&retry_after_secs.to_string()) {
                response.headers_mut().insert("retry-after", value);
            }
            (response, MockHit::new(&method, &path, 429, None, false))
        }
        (Some(Fault::Error(status)), Some(name)) => {
            // The route's own example with that status reads more like the real API.
            let saved = route
                .into_iter()
                .flat_map(|r| &r.entries)
                .find(|e| e.prepared.status == status);
            match saved {
                Some(entry) => serve(shared, entry, route, &method, &path, false),
                None => {
                    let body = serde_json::json!({
                        "error": "injected by mock scenario",
                        "scenario": name,
                        "status": status,
                    });
                    (
                        json_value(status, &body),
                        MockHit::new(&method, &path, status, None, false),
                    )
                }
            }
        }
        _ => match picked {
            Pick::Hit { entry, fallback } => serve(shared, entry, route, &method, &path, fallback),
            Pick::Miss { candidates } => (
                json_response(404, miss_body(&method, &path, &candidates), false),
                MockHit::new(&method, &path, 404, None, false),
            ),
        },
    };
    hit.fault = plan.fault.map(|f| match f {
        Fault::Error(_) => MockFault::Error,
        Fault::RateLimited { .. } => MockFault::RateLimited,
        Fault::Disconnect { reset: true, .. } => MockFault::Reset,
        Fault::Disconnect { reset: false, .. } => MockFault::Closed,
    });
    hit.delay_ms = plan.delay_ms;
    hit.scenario = scenario;

    // A disconnect keeps the answer it replaces: its body is cut, or `None` drops all of it.
    let response = match plan.fault {
        Some(Fault::Disconnect { reset, after_bytes }) => {
            let cut = after_bytes.map(|keep| cut_short(response, &method, keep, conn));
            // An answer sent whole is never followed by a reset, which could throw it away
            // unread; the log calls that a close.
            if cut.as_ref().is_some_and(|c| c.promised == 0) {
                hit.fault = Some(MockFault::Closed);
            } else if reset {
                // Armed before the delay, so a server stopped mid-stall still resets.
                conn.arm_reset();
            }
            cut.map(|cut| {
                hit.body_sent = Some(cut.sent);
                hit.body_len = cut.promised;
                cut.response
            })
        }
        _ => Some(whole(response)),
    };
    // Logged when decided, so a client that gives up during the delay still shows in the log.
    record(shared, hit);

    let delay = shared.delay + Duration::from_millis(plan.delay_ms);
    if !delay.is_zero() {
        tokio::time::sleep(delay).await;
    }
    response.ok_or(Dropped)
}

/// An answer cut short: the body bytes it sends and the length it promises. Both are 0 when
/// there was no body to cut and the answer goes out whole.
struct Cut {
    response: Response<MockBody>,
    sent: u64,
    promised: u64,
}

/// Turns `response` into one that sends its head and at most `keep` body bytes, always short
/// of the whole body, and then ends the connection. An answer with no body to cut is sent
/// whole and the connection closed after it.
fn cut_short(response: Response<Bytes>, method: &str, keep: u64, conn: &Arc<ConnFault>) -> Cut {
    let (mut parts, body) = response.into_parts();
    let status = parts.status;
    // A 2xx answer to CONNECT opens a tunnel, so no body goes out after its head.
    let bodiless = method == "HEAD"
        || (method == "CONNECT" && status.is_success())
        || status.is_informational()
        || status == http::StatusCode::NO_CONTENT
        || status == http::StatusCode::NOT_MODIFIED;
    if bodiless || body.is_empty() {
        let close = http::HeaderValue::from_static("close");
        parts.headers.insert(http::header::CONNECTION, close);
        return Cut {
            response: whole(Response::from_parts(parts, body)),
            sent: 0,
            promised: 0,
        };
    }
    // The example's own framing headers would contradict the length promised here.
    parts.headers.remove(http::header::TRANSFER_ENCODING);
    parts.headers.insert(
        http::header::CONTENT_LENGTH,
        http::HeaderValue::from(body.len()),
    );
    let keep = usize::try_from(keep).map_or(body.len() - 1, |k| k.min(body.len() - 1));
    let promised = body.len() as u64;
    let cut = MockBody::Cut(CutBody::new(body, keep, Arc::clone(conn)));
    Cut {
        response: Response::from_parts(parts, cut),
        sent: keep as u64,
        promised,
    }
}

/// Replays `entry` with its path params and `{{$name}}` values filled.
fn serve(
    shared: &Shared,
    entry: &Entry,
    route: Option<&Route>,
    method: &str,
    path: &str,
    fallback: bool,
) -> (Response<Bytes>, MockHit) {
    let p = &entry.prepared;
    // Path params fill `{{name}}` and known `{{$name}}` get random values; no other
    // variable is ever resolved.
    let decoded = path_segments(path);
    let params: Vec<(&str, &str)> = route
        .iter()
        .flat_map(|r| &r.segments)
        .zip(&decoded)
        .filter(|(t, _)| t.len() > 1 && t.starts_with(':'))
        .map(|(t, v)| (&t[1..], v.as_str()))
        .collect();
    // Random values are drawn before path params go in, so a value sent in the path
    // is never expanded.
    let mut generator = hit_generator(shared);
    let mut fill = |raw: &str| fill_params(&dynamic::mock(raw, &mut generator), &params);
    let mut builder = Response::builder().status(p.status);
    for (name, raw) in &p.headers {
        // A substituted value that is not a valid header keeps the recorded text.
        let filled = fill(raw);
        let value = if http::HeaderValue::from_bytes(filled.as_bytes()).is_ok() {
            filled
        } else {
            raw.clone()
        };
        builder = builder.header(name.as_str(), value.as_bytes());
    }
    let body = match std::str::from_utf8(&p.body) {
        Ok(text) if !p.binary => fill(text).into_bytes(),
        _ => p.body.clone(),
    };
    let mut response = builder
        .body(Bytes::from(body))
        .unwrap_or_else(|_| Response::new(Bytes::new()));
    if let Some(reason) = p
        .reason
        .as_deref()
        .and_then(|r| ReasonPhrase::try_from(r.as_bytes()).ok())
    {
        response.extensions_mut().insert(reason);
    }
    let hit = MockHit::new(
        method,
        path,
        p.status,
        Some((&entry.request, &entry.example.name)),
        fallback,
    );
    (response, hit)
}
