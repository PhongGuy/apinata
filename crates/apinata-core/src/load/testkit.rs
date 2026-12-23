//! Fixtures for the load tests: collections on disk, a recording lookup and gated executors.
use std::future::Future;
use std::io;
use std::net::{IpAddr, Ipv4Addr};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tempfile::TempDir;
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::LoadGate;
use crate::host_guard::{HostPolicy, Lookup};
use crate::{
    Collection, ContextOptions, ExecOptions, Executor, ResolvedRequest, VarContext, resolve,
};

pub(crate) const ROOT: &str = "opencollection: \"1.0.0\"\ninfo:\n  name: t\n";

/// A PAC file path no other server in this test process serves: the PAC cache is keyed by URL
/// and outlives a test, while wiremock hands a dropped server's port to the next one.
pub(crate) fn pac_path() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    format!("/proxy-{}.pac", NEXT.fetch_add(1, Ordering::Relaxed))
}

/// A collection root with `config` (indented two spaces) under `config:`.
pub(crate) fn root_with(config: &str) -> String {
    format!("{ROOT}config:\n{config}")
}

/// A custom proxy block for `root_with`, with no credentials and no bypass list.
pub(crate) fn custom_proxy(host: &str, port: &str) -> String {
    format!(
        "  proxy:\n    inherit: false\n    config:\n      protocol: \"http\"\n      hostname: \"{host}\"\n      port: \"{port}\"\n      auth:\n        username: \"\"\n        password: \"\"\n      bypassProxy: \"\"\n"
    )
}

pub(crate) fn write_tree(files: &[(&str, &str)]) -> TempDir {
    let dir = TempDir::new().unwrap();
    for (rel, text) in files {
        let path = dir.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    dir
}

/// A GET request file; `extra` lines continue the `http:` block or add top-level keys.
pub(crate) fn req(name: &str, seq: u32, url: &str, extra: &str) -> String {
    format!(
        "info:\n  name: {name}\n  type: http\n  seq: {seq}\nhttp:\n  method: GET\n  url: \"{url}\"\n{extra}"
    )
}

/// A lookup that records every name it is asked for and answers 127.0.0.1.
#[derive(Default)]
pub(crate) struct Recording(Mutex<Vec<String>>);

impl Lookup for Recording {
    fn lookup(
        &self,
        host: String,
    ) -> Pin<Box<dyn Future<Output = io::Result<Vec<IpAddr>>> + Send>> {
        self.0.lock().unwrap().push(host);
        Box::pin(async { Ok(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]) })
    }
}

pub(crate) fn names(lookup: &Recording) -> Vec<String> {
    lookup.0.lock().unwrap().clone()
}

/// A parent executor, under `policy` when given, whose looked-up names go to a fresh recorder.
pub(crate) fn recorded(policy: Option<HostPolicy>) -> (Executor, Arc<Recording>) {
    let lookup = Arc::new(Recording::default());
    let opts = match policy {
        Some(p) => ExecOptions::new().host_policy(p),
        None => ExecOptions::new(),
    };
    let exec = Executor::with_lookup(opts, Arc::clone(&lookup) as Arc<dyn Lookup>).unwrap();
    (exec, lookup)
}

/// A GET of `url` resolved from a one-request collection with root `root`.
pub(crate) fn resolved_in(
    root: &str,
    url: &str,
    opts: ContextOptions,
) -> (TempDir, ResolvedRequest) {
    let dir = write_tree(&[
        ("opencollection.yml", root),
        ("r.yml", &req("r", 1, url, "")),
    ]);
    let c = Collection::open(dir.path()).unwrap();
    let ctx = VarContext::new(&c, opts).unwrap();
    let r = resolve(&c.tree().requests()[0], &ctx).unwrap();
    (dir, r)
}

pub(crate) async fn ok_server() -> MockServer {
    let s = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200))
        .mount(&s)
        .await;
    s
}

pub(crate) fn gate(hosts: &[&str]) -> LoadGate {
    let hosts: Vec<String> = hosts.iter().map(|h| (*h).to_owned()).collect();
    LoadGate::new(&hosts, None)
}

pub(crate) fn jar() -> Arc<crate::CookieJar> {
    Arc::new(crate::CookieJar::default())
}

/// A TCP forwarder on 127.0.0.1 to `to` that counts every connection it accepts; returns its
/// port. Its tasks live on the test's runtime, so they stop when the test ends.
pub(crate) async fn forward(
    to: std::net::SocketAddr,
    accepts: Arc<std::sync::atomic::AtomicUsize>,
) -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut inbound, _)) = listener.accept().await {
            accepts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            tokio::spawn(async move {
                if let Ok(mut outbound) = tokio::net::TcpStream::connect(to).await {
                    let _ = tokio::io::copy_bidirectional(&mut inbound, &mut outbound).await;
                }
            });
        }
    });
    port
}

/// The collection at `dir` planned from its root, with its context.
pub(crate) fn open_plan(
    dir: &std::path::Path,
    opts: ContextOptions,
) -> (crate::RunPlan, VarContext) {
    let c = Collection::open(dir).unwrap();
    let plan = c.plan(c.root()).unwrap();
    let ctx = VarContext::new(&c, opts).unwrap();
    (plan, ctx)
}

pub(crate) fn plain() -> Executor {
    Executor::new(ExecOptions::new()).unwrap()
}

/// `run_load` of the collection at `dir`, with every event it sent.
pub(crate) async fn load_in(
    dir: &std::path::Path,
    ctx: ContextOptions,
    run: crate::RunOptions,
    load: crate::LoadOptions,
    exec: Executor,
    cancel: crate::CancelHandle,
) -> (
    Result<crate::LoadReport, crate::LoadError>,
    Vec<crate::LoadEvent>,
) {
    let (plan, ctx) = open_plan(dir, ctx);
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&events);
    let on_event = Box::new(move |e: crate::LoadEvent| sink.lock().unwrap().push(e));
    let report = crate::run_load(plan, ctx, Arc::new(exec), run, load, cancel, on_event).await;
    let events = events.lock().unwrap().clone();
    (report, events)
}

/// A client-credentials `auth` block (under `http:`) fetching from `token_url`, token id `main`.
pub(crate) fn oauth2_cc(token_url: &str) -> String {
    format!(
        "  auth:\n    type: oauth2\n    flow: client_credentials\n    accessTokenUrl: \"{token_url}\"\n    credentials:\n      clientId: app\n      clientSecret: cs-77aa-SECRET\n      placement: body\n    tokenConfig:\n      id: main\n      placement:\n        header: Bearer\n"
    )
}

/// Arrival lag of each sample, collected only while a measurement holds `Some`.
pub(crate) static SKEW: Mutex<Option<Vec<Duration>>> = Mutex::new(None);

/// Notes how long after its completion a sample reached the aggregator.
pub(crate) fn note_skew(at: Duration, arrived: Duration) {
    if let Some(skew) = SKEW.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        skew.push(arrived.saturating_sub(at));
    }
}
