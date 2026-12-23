//! A local mock server that answers from a collection's saved examples.

mod conn;
mod pick;
mod respond;
mod routes;
mod scenario;
mod server;

#[cfg(test)]
mod limits_tests;

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use rand::SeedableRng;
use rand::rngs::StdRng;

use crate::{Collection, ContextError, VarContext};

type HitHook = Arc<dyn Fn(&MockHit) + Send + Sync>;

/// How many connections the server keeps open at once unless told otherwise.
pub const DEFAULT_MAX_CONNECTIONS: usize = 1024;

/// Where and how the server listens.
#[derive(Clone)]
#[non_exhaustive]
pub struct MockOptions {
    ip: IpAddr,
    port: u16,
    delay: Duration,
    allow_non_loopback: bool,
    hook: Option<HitHook>,
    scenario: Option<String>,
    seed: Option<u64>,
    max_connections: usize,
    /// The head, body and write waits; only tests shorten them.
    head_wait: Duration,
    body_wait: Duration,
    write_wait: Duration,
}

impl Default for MockOptions {
    fn default() -> Self {
        Self::new()
    }
}

impl MockOptions {
    /// Listens on 127.0.0.1:4010 with no delay and no hit hook.
    pub fn new() -> Self {
        MockOptions {
            ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port: 4010,
            delay: Duration::ZERO,
            allow_non_loopback: false,
            hook: None,
            scenario: None,
            seed: None,
            max_connections: DEFAULT_MAX_CONNECTIONS,
            head_wait: server::HEAD_WAIT,
            body_wait: server::BODY_WAIT,
            write_wait: conn::WRITE_WAIT,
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

    /// A pause before every answer.
    pub fn delay_ms(mut self, ms: u64) -> Self {
        self.delay = Duration::from_millis(ms);
        self
    }

    /// Permits binding an address that is not loopback.
    pub fn allow_non_loopback(mut self, allow: bool) -> Self {
        self.allow_non_loopback = allow;
        self
    }

    /// The fault scenario requests run under unless they name one in `x-mock-scenario`.
    pub fn scenario(mut self, name: Option<String>) -> Self {
        self.scenario = name;
        self
    }

    /// Seeds the scenarios' random draws, so the same requests get the same faults.
    pub fn seed(mut self, seed: u64) -> Self {
        self.seed = Some(seed);
        self
    }

    /// How many connections may be open at once; one more is accepted and closed at once,
    /// and counted in [`MockHandle::refused_connections`]. Clamped to at least 1.
    pub fn max_connections(mut self, n: usize) -> Self {
        self.max_connections = n.clamp(1, tokio::sync::Semaphore::MAX_PERMITS);
        self
    }

    /// Shortens the head and body waits, so a test sees them run out in real time.
    #[cfg(test)]
    pub(crate) fn waits(mut self, head: Duration, body: Duration) -> Self {
        self.head_wait = head;
        self.body_wait = body;
        self
    }

    /// Shortens how long a stalled write may wait for the client to read.
    #[cfg(test)]
    pub(crate) fn write_wait(mut self, wait: Duration) -> Self {
        self.write_wait = wait;
        self
    }

    /// Calls `f` for every request answered, as it happens.
    pub fn on_hit(mut self, f: impl Fn(&MockHit) + Send + Sync + 'static) -> Self {
        self.hook = Some(Arc::new(f));
        self
    }
}

/// Why the server could not start.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum MockError {
    /// The bind address is not loopback and the caller did not allow it.
    #[error("refusing to bind a non-loopback address")]
    NonLoopbackBind,
    /// The listener could not be opened.
    #[error("{0}")]
    Bind(String),
    /// The variable context could not be built.
    #[error(transparent)]
    Context(#[from] ContextError),
    /// The collection declares no fault scenario by this name.
    #[error("no mock scenario is named `{0}`")]
    UnknownScenario(String),
    /// The fault scenario is declared but breaks a rule.
    #[error("the mock scenario `{name}` is invalid: {reason}")]
    #[non_exhaustive]
    InvalidScenario {
        /// The scenario's name.
        name: String,
        /// The rule it breaks.
        reason: String,
    },
}

/// A running server. Dropping it stops the server.
pub struct MockHandle {
    addr: SocketAddr,
    routes: Vec<MockRoute>,
    warnings: Vec<String>,
    log: Arc<respond::HitLog>,
    shared: Arc<server::Shared>,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl MockHandle {
    /// The address actually bound.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// The routes the server answers.
    pub fn routes(&self) -> &[MockRoute] {
        &self.routes
    }

    /// Startup problems that left a request or header out.
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// The most recent hits, oldest first.
    pub fn hits(&self) -> Vec<MockHit> {
        self.log.snapshot()
    }

    /// The names of the usable fault scenarios, in file order.
    pub fn scenarios(&self) -> Vec<String> {
        self.shared.faults().names()
    }

    /// Selects the fault scenario for requests that name none; `None` turns faults off.
    /// Fails with [`MockError::UnknownScenario`] or [`MockError::InvalidScenario`] and keeps
    /// the current selection then.
    pub fn set_scenario(&self, name: Option<&str>) -> Result<(), MockError> {
        self.shared.faults().select(name)
    }

    /// How many connections the server keeps open at once; past it they are refused.
    pub fn max_connections(&self) -> usize {
        self.shared.max_connections
    }

    /// How many connections were closed unanswered because the limit was reached.
    pub fn refused_connections(&self) -> u64 {
        self.shared
            .refused
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// How many answers were given up on because the client stopped reading them.
    pub fn unread_answers(&self) -> u64 {
        self.shared
            .unread
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Forgets every hit so far; later hits are recorded as usual.
    pub fn clear_hits(&self) {
        self.log.clear();
    }

    /// Rebuilds the routes and fault scenarios from `collection` and answers from them from now
    /// on, on the same listener, so clients keep their address. Requests already being answered
    /// finish with the routes they started with. A scenario whose definition is unchanged keeps
    /// its rate-limit counter; a selected scenario that is gone is cleared with a warning.
    pub fn reload(&mut self, collection: &Collection, ctx: &VarContext) {
        let (table, mut warnings) = routes::RouteTable::build(collection, ctx);
        let declared = read_scenarios(collection, &mut warnings);
        warnings.extend(self.shared.faults().replace(declared));
        self.routes = summarize(&table);
        self.warnings = warnings;
        *self.shared.table.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(table);
        *self
            .shared
            .dynamic
            .write()
            .unwrap_or_else(|e| e.into_inner()) = ctx.dynamic_seed();
    }

    /// Stops the server; the listener is closed when this returns.
    pub async fn stop(mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
            let _ = task.await;
        }
    }
}

impl Drop for MockHandle {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

/// Builds the route table from `collection`, binds the listener and starts answering.
///
/// Each hit fills known `{{$name}}` placeholders in the example's header values and text body
/// with fresh random values. When `ctx` was built with [`crate::ContextOptions::dynamic_values`],
/// every hit repeats the same values instead.
///
/// The loopback guard runs before anything else is built. Fails with
/// [`MockError::NonLoopbackBind`], [`MockError::UnknownScenario`],
/// [`MockError::InvalidScenario`] or [`MockError::Bind`].
pub async fn start(
    collection: &Collection,
    ctx: &VarContext,
    options: MockOptions,
) -> Result<MockHandle, MockError> {
    if !options.allow_non_loopback && !crate::trust::is_loopback(options.ip) {
        return Err(MockError::NonLoopbackBind);
    }
    let (table, mut warnings) = routes::RouteTable::build(collection, ctx);
    let routes = summarize(&table);
    let rng = match options.seed {
        Some(seed) => StdRng::seed_from_u64(seed),
        None => StdRng::from_os_rng(),
    };
    let mut faults = scenario::Faults::new(read_scenarios(collection, &mut warnings), rng);
    faults.select(options.scenario.as_deref())?;

    let want = SocketAddr::new(options.ip, options.port);
    let listener = tokio::net::TcpListener::bind(want)
        .await
        .map_err(|e| MockError::Bind(format!("cannot listen on {want}: {e}")))?;
    let addr = listener
        .local_addr()
        .map_err(|e| MockError::Bind(format!("cannot listen on {want}: {e}")))?;

    let log = Arc::new(respond::HitLog::new());
    let shared = Arc::new(server::Shared {
        table: std::sync::RwLock::new(Arc::new(table)),
        log: Arc::clone(&log),
        delay: options.delay,
        hook: options.hook,
        dynamic: std::sync::RwLock::new(ctx.dynamic_seed()),
        faults: std::sync::Mutex::new(faults),
        slots: Arc::new(tokio::sync::Semaphore::new(options.max_connections)),
        max_connections: options.max_connections,
        head_wait: options.head_wait,
        body_wait: options.body_wait,
        write_wait: options.write_wait,
        refused: std::sync::atomic::AtomicU64::new(0),
        unread: std::sync::atomic::AtomicU64::new(0),
        unread_warned: std::sync::Mutex::new(None),
    });
    let task = tokio::spawn(server::accept_loop(listener, Arc::clone(&shared)));
    Ok(MockHandle {
        addr,
        routes,
        warnings,
        log,
        shared,
        task: Some(task),
    })
}

/// The names of the usable fault scenarios `collection` declares, in file order, as
/// [`MockHandle::scenarios`] would list them.
pub fn scenario_names(collection: &Collection) -> Vec<String> {
    scenario::valid_names(&scenario::read(collection.root_document()).0)
}

/// The fault scenarios `collection` declares that break a rule, in file order, each with the
/// reason [`MockError::InvalidScenario`] gives when one is selected.
pub fn invalid_scenarios(collection: &Collection) -> Vec<InvalidScenario> {
    let declared = scenario::read(collection.root_document()).0;
    (declared.into_iter())
        .filter_map(|d| match d {
            scenario::Declared::Invalid { name, reason } => Some(InvalidScenario { name, reason }),
            scenario::Declared::Valid(_) => None,
        })
        .collect()
}

/// A declared fault scenario that cannot be selected because it breaks a rule.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct InvalidScenario {
    name: String,
    reason: String,
}

impl InvalidScenario {
    /// The scenario's name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The rule it breaks.
    pub fn reason(&self) -> &str {
        &self.reason
    }
}

/// The declared fault scenarios; nameless and invalid ones add a warning each.
fn read_scenarios(collection: &Collection, warnings: &mut Vec<String>) -> Vec<scenario::Declared> {
    let (declared, problems) = scenario::read(collection.root_document());
    warnings.extend(problems);
    warnings.extend(declared.iter().filter_map(|d| match d {
        scenario::Declared::Invalid { name, reason } => {
            Some(format!("the mock scenario `{name}` is invalid: {reason}"))
        }
        scenario::Declared::Valid(_) => None,
    }));
    declared
}

fn summarize(table: &routes::RouteTable) -> Vec<MockRoute> {
    table
        .routes()
        .iter()
        .map(|r| MockRoute {
            method: r.method.clone(),
            path: format!("/{}", r.segments.join("/")),
            examples: r.entries.len(),
            names: r.entries.iter().map(|e| e.example.name.clone()).collect(),
        })
        .collect()
}

/// A route the server answers: a method, a path template and how many examples back it.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct MockRoute {
    /// The upper-case HTTP method.
    pub method: String,
    /// The path template, e.g. `/api/users/:id`.
    pub path: String,
    /// How many saved examples back the route.
    pub examples: usize,
    /// The names of those examples, in the order the server tries them.
    pub names: Vec<String>,
}

/// One request the server answered.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct MockHit {
    /// RFC 3339 UTC, to the second.
    pub at: String,
    /// The upper-case HTTP method of the request.
    pub method: String,
    /// The request path as received.
    pub path: String,
    /// The status sent.
    pub status: u16,
    /// The request's item path, or `None` for a miss.
    pub request: Option<String>,
    /// The example's name, or `None` for a miss.
    pub example: Option<String>,
    /// Whether the example was chosen as the fallback rather than matched.
    pub fallback: bool,
    /// The fault scenario the request ran under, or `None` when none applied. On a refused
    /// 400 it is the unusable name the request gave.
    pub scenario: Option<String>,
    /// The fault the scenario injected, if any.
    pub fault: Option<MockFault>,
    /// Milliseconds of latency the scenario added to the server's own delay.
    pub delay_ms: u64,
    /// How many body bytes the scenario meant to let out before it ended the connection, or
    /// `None` when the body was not cut. The client may have received fewer after a reset, or
    /// when it read too slowly and the server stopped waiting for it.
    pub body_sent: Option<u64>,
    /// The length of the body the answer promised; read only for a cut.
    pub(crate) body_len: u64,
}

/// A fault a scenario injected in place of the example.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum MockFault {
    /// An error status, replayed from the route's example with that status when it has one.
    Error,
    /// A 429 with `Retry-After`, because the scenario's rate limit was reached.
    RateLimited,
    /// The connection was closed instead of answered, or partway through the body when
    /// [`MockHit::body_sent`] is set.
    Closed,
    /// The connection was reset, at the same points as [`MockFault::Closed`].
    Reset,
}

impl MockHit {
    pub(crate) fn new(
        method: &str,
        path: &str,
        status: u16,
        hit: Option<(&str, &str)>,
        fallback: bool,
    ) -> Self {
        MockHit {
            at: hit_stamp(std::time::SystemTime::now()),
            method: method.to_string(),
            path: path.to_string(),
            status,
            request: hit.map(|(r, _)| r.to_string()),
            example: hit.map(|(_, e)| e.to_string()),
            fallback,
            scenario: None,
            fault: None,
            delay_ms: 0,
            body_sent: None,
            body_len: 0,
        }
    }

    /// A one-line log entry: `<at> <METHOD> <path> -> <status> <request> / <example>`, then
    /// the scenario's part in brackets, e.g. `[flaky: 503 injected, +420ms]` or
    /// `[flaky: reset after 10 of 512 body bytes]`.
    pub fn line(&self) -> String {
        let head = format!("{} {} {} -> ", self.at, self.method, self.path);
        let line = match (&self.request, &self.example) {
            (Some(r), Some(e)) => {
                let tail = if self.fallback { " (fallback)" } else { "" };
                format!("{head}{} {r} / {e}{tail}", self.status)
            }
            _ if self.fault.is_some() => format!("{head}{}", self.status),
            _ if self.status == 413 => format!("{head}413 (rejected)"),
            _ if self.status == 408 => format!("{head}408 (body timed out)"),
            _ if self.status == 400 => {
                let name = self.scenario.as_deref().unwrap_or_default();
                return format!("{head}400 (unknown scenario `{name}`)");
            }
            _ => format!("{head}{} (no match)", self.status),
        };
        let Some(name) = &self.scenario else {
            return line;
        };
        let mut parts = Vec::new();
        match self.fault {
            Some(MockFault::Error) => parts.push(format!("{} injected", self.status)),
            Some(MockFault::RateLimited) => parts.push("429 rate limited".to_string()),
            Some(fault @ (MockFault::Closed | MockFault::Reset)) => {
                let how = if fault == MockFault::Reset {
                    "reset"
                } else {
                    "closed"
                };
                parts.push(match self.body_sent {
                    Some(sent) => format!("{how} after {sent} of {} body bytes", self.body_len),
                    None => format!("{how} before answering"),
                });
            }
            None => {}
        }
        if self.delay_ms > 0 {
            parts.push(format!("+{}ms", self.delay_ms));
        }
        if parts.is_empty() {
            format!("{line} [{name}]")
        } else {
            format!("{line} [{name}: {}]", parts.join(", "))
        }
    }
}

/// `at` as RFC 3339 UTC to the second, the shape [`MockHit::at`] carries.
fn hit_stamp(at: std::time::SystemTime) -> String {
    crate::utc::seconds(at)
}

#[cfg(test)]
#[test]
fn a_hit_is_stamped_in_utc_to_the_second() {
    let at = std::time::UNIX_EPOCH + std::time::Duration::from_millis(1_893_553_445_987);
    assert_eq!(hit_stamp(at), "2030-01-02T03:04:05Z");
}

#[cfg(test)]
#[test]
fn a_hit_line_says_how_the_connection_was_dropped() {
    let hit = |fault, cut: Option<(u64, u64)>, delay_ms| {
        let mut hit = MockHit::new("GET", "/users", 200, Some(("u", "ok")), false);
        hit.at = "T".into();
        hit.scenario = Some("s".into());
        hit.fault = Some(fault);
        hit.delay_ms = delay_ms;
        hit.body_sent = cut.map(|(sent, _)| sent);
        hit.body_len = cut.map_or(0, |(_, len)| len);
        hit.line()
    };
    assert_eq!(
        hit(MockFault::Closed, None, 0),
        "T GET /users -> 200 u / ok [s: closed before answering]"
    );
    assert_eq!(
        hit(MockFault::Reset, None, 420),
        "T GET /users -> 200 u / ok [s: reset before answering, +420ms]"
    );
    assert_eq!(
        hit(MockFault::Reset, Some((10, 512)), 0),
        "T GET /users -> 200 u / ok [s: reset after 10 of 512 body bytes]"
    );
    assert_eq!(
        hit(MockFault::Closed, Some((0, 0)), 0),
        "T GET /users -> 200 u / ok [s: closed after 0 of 0 body bytes]"
    );
}

/// Builds throwaway collections for the module's unit tests.
#[cfg(test)]
pub(crate) mod testkit {
    use crate::Collection;

    /// Opens a temporary collection holding `files` (relative path, content).
    pub fn collection(files: &[(&str, &str)]) -> (tempfile::TempDir, Collection) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(
            root.join("opencollection.yml"),
            "opencollection: \"1.0.0\"\ninfo:\n  name: t\n",
        )
        .unwrap();
        for (path, content) in files {
            let full = root.join(path);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(full, content).unwrap();
        }
        let c = Collection::open(root).unwrap();
        (dir, c)
    }

    /// A request file; the URL is quoted because `{{x}}/b` is a YAML flow mapping when bare.
    pub fn request(name: &str, seq: u32, method: &str, url: &str, examples: &str) -> String {
        format!(
            "info:\n  name: {name}\n  type: http\n  seq: {seq}\nhttp:\n  method: {method}\n  url: \"{url}\"\n{examples}"
        )
    }
}
