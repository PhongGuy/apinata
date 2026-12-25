//! The background jobs a plan goes through before it is sent, and the open collection the tests
//! of every planning phase start from.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::PathBuf;
use std::sync::Arc;

use apinata_core::{Executor, ItemPath, McpPlan, MemoryStore, PlanOptions};
use gpui_kit::{AppContext as _, Entity, TestAppContext};
use tempfile::TempDir;

use crate::command::Planned;
use crate::persisted::Persisted;
use crate::run_prep::{probe, scan_hosts, scan_labels, scan_secrets, send_plan};
use crate::runner_model::RunTarget;
use crate::session::Session;
use crate::settings::{ProxyMode, Settings};
use crate::workspace::Workspace;
use crate::{executor, tokio_bridge};

pub(crate) const ROOT: &str = "opencollection: 1.0.0\ninfo:\n  name: c\n";
pub(crate) const NAMES: [&str; 3] = ["a", "b", "c"];

pub(crate) fn request(name: &str, seq: usize, url: &str, auth: &str) -> String {
    format!(
        "info:\n  name: {name}\n  type: http\n  seq: {seq}\nhttp:\n  method: GET\n  url: \"{url}\"\n{auth}"
    )
}

/// An MCP item that saves two calls, so a plan lists its file twice.
const TWO_CALLS: &str = "info:\n  name: m\n  type: mcp\n  seq: 4\n\nmcp:\n  transport: http\n  url: \"http://mcp.example/{{?m}}\"\n  calls:\n    - title: one\n      selected: false\n      tool: add\n      arguments: \"{}\"\n    - title: two\n      selected: false\n      tool: add\n      arguments: \"{}\"\n";

/// An open collection, with the directories that must outlive it.
pub(crate) struct Fixture {
    pub(crate) ws: Entity<Workspace>,
    pub(crate) root: PathBuf,
    _dir: TempDir,
    _state: TempDir,
}

pub(crate) fn open(cx: &mut TestAppContext, files: &[(String, String)]) -> Fixture {
    open_with(cx, ROOT, files)
}

pub(crate) fn open_with(
    cx: &mut TestAppContext,
    config: &str,
    files: &[(String, String)],
) -> Fixture {
    cx.executor().allow_parking();
    cx.update(tokio_bridge::init);
    let mut settings = Settings::default();
    // No test request may follow a proxy the environment names.
    settings.proxy.mode = ProxyMode::Off;
    cx.update(|cx| executor::install(&settings, &MemoryStore::new(), cx))
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("opencollection.yml"), config).unwrap();
    for (name, text) in files {
        let path = dir.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let state = tempfile::tempdir().unwrap();
    let path = state.path().join("session.json");
    let session = cx.new(|_| Persisted::new(Session::default(), path));
    let ws = cx.new(|cx| Workspace::new(Arc::new(MemoryStore::new()), session, cx));
    let root = dir.path().to_path_buf();
    ws.update(cx, |w, cx| w.open(root.clone(), cx));
    cx.run_until_parked();
    probe::clear();
    Fixture {
        ws,
        root,
        _dir: dir,
        _state: state,
    }
}

/// `a.yml`, `b.yml` and `c.yml`, each a GET under `uri`.
pub(crate) fn three(uri: &str) -> Vec<(String, String)> {
    (NAMES.iter().enumerate())
        .map(|(i, name)| {
            let text = request(name, i + 1, &format!("{uri}/{name}"), "");
            (format!("{name}.yml"), text)
        })
        .collect()
}

pub(crate) fn plan(cx: &mut TestAppContext, f: &Fixture) -> Planned {
    let target = RunTarget::Scope(ItemPath::root());
    let options = PlanOptions::new().mcp(McpPlan::new());
    let (sent, answer) = cx.update(|cx| send_plan(&f.ws, &f.root, &target, options, cx));
    assert!(sent.is_some());
    cx.run_until_parked();
    answer.try_recv().expect("answered").expect("a plan")
}

fn exec(cx: &mut TestAppContext) -> Arc<Executor> {
    cx.update(|cx| executor::shared(cx)).expect("installed")
}

pub(crate) fn read(job: &'static str) -> usize {
    probe::seen().iter().filter(|(j, _)| *j == job).count()
}

/// Steps the scheduler until `job` has read `count` requests.
pub(crate) fn until_read(cx: &mut TestAppContext, job: &'static str, count: usize) {
    while read(job) < count {
        assert!(cx.executor().tick(), "{job} stopped at {}", read(job));
    }
}

#[gpui_kit::test]
async fn the_jobs_read_each_file_once_and_list_each_value_once(cx: &mut TestAppContext) {
    let bearer = |token: &str| format!("  auth:\n    type: bearer\n    token: {token}\n");
    let f = open(
        cx,
        &[
            (
                "a.yml".into(),
                request("a", 1, "http://z.example/{{?y}}", &bearer("token-2")),
            ),
            // Its url names no known variable, so only its prompts are known.
            (
                "b.yml".into(),
                request("b", 2, "http://{{unset}}/{{?x}}", &bearer("token-9")),
            ),
            (
                "c.yml".into(),
                request("c", 3, "http://a.example/{{?y}}", &bearer("token-1")),
            ),
            ("m.yml".into(), TWO_CALLS.into()),
        ],
    );
    let planned = plan(cx, &f);
    assert_eq!(planned.plan.requests().count(), 5, "one member per call");

    let (planned, labels) = cx.update(|cx| scan_labels(planned, cx)).await;
    assert_eq!(labels, ["y", "x", "m"]);

    let values = ["x", "y", "m"].map(|label| (label, "v"));
    let context = planned.context.with_prompt_values(values);
    let planned = Planned { context, ..planned };
    let (planned, secrets) = cx.update(|cx| scan_secrets(planned, cx)).await;
    let tokens: Vec<&String> = secrets.iter().filter(|s| s.starts_with("token-")).collect();
    assert_eq!(tokens, ["token-2", "token-1"]);

    let exec = exec(cx);
    let (planned, hosts) = cx.update(|cx| scan_hosts(planned, &exec, cx)).await;
    #[expect(
        clippy::disallowed_methods,
        reason = "the whole-plan list the job must match"
    )]
    let whole = apinata_core::load_hosts(&planned.plan, &planned.context, exec.network());
    assert_eq!(hosts.into_iter().collect::<Vec<_>>(), whole);

    let files = ["a.yml", "b.yml", "c.yml", "m.yml"];
    assert_eq!(probe::secret_scans(), files.len());
    let want: Vec<(&str, String)> = (["labels", "secrets", "hosts"].iter())
        .flat_map(|job| files.map(|file| (*job, file.to_owned())))
        .collect();
    assert_eq!(probe::seen(), want);
}

// The proxy file is read from its own host before any request goes out, so it needs a yes too.
#[gpui_kit::test]
async fn the_hosts_include_where_the_proxy_file_comes_from(cx: &mut TestAppContext) {
    let f = open(cx, &three("http://api.example"));
    let mut settings = Settings::default();
    settings.proxy.mode = ProxyMode::Pac;
    settings.proxy.pac_source = "http://pac.example/p.pac".into();
    cx.update(|cx| executor::install(&settings, &MemoryStore::new(), cx))
        .unwrap();
    let planned = plan(cx, &f);
    let exec = exec(cx);
    let (planned, hosts) = cx.update(|cx| scan_hosts(planned, &exec, cx)).await;
    let hosts: Vec<String> = hosts.into_iter().collect();
    assert_eq!(hosts, ["api.example", "pac.example"]);
    #[expect(
        clippy::disallowed_methods,
        reason = "the whole-plan list the job must match"
    )]
    let whole = apinata_core::load_hosts(&planned.plan, &planned.context, exec.network());
    assert_eq!(hosts, whole);
}

#[gpui_kit::test]
fn a_dropped_job_reads_no_further_request(cx: &mut TestAppContext) {
    let f = open(cx, &three("http://x.example"));
    let planned = plan(cx, &f);
    let job = cx.update(|cx| scan_labels(planned, cx));
    until_read(cx, "labels", 1);
    drop(job);
    cx.run_until_parked();
    assert_eq!(read("labels"), 1);
}
