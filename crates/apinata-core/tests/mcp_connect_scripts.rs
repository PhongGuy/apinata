//! An MCP item's before-connect script in a run: it shapes the target through variables,
//! stops setup when it throws, skips or is cancelled, and what it reads stays hidden.

use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use apinata_core::{
    AuthorizeOptions, CancelHandle, Collection, ContextOptions, ExecError, ExecOptions,
    LaunchConsent, McpPlan, McpTarget, PlanOptions, RequestResult, ResultsReport, RunError,
    RunOptions, RunReport, RuntimeVars, ScriptPhase, VarContext, prepare_mcp, run,
};
use serde_json::json;
use tempfile::TempDir;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::common::mcp::{http_block, mcp_exec, mcp_yaml, run_items};
use crate::common::mcp_server::{McpScript, mcp_server};
use crate::common::mcp_stdio::{MARKER, STARTS, starts, stdio_block};
use crate::common::{ROOT, bounded, request, write_tree};
use crate::script_support::{console, on, script, tests};

const SUM: (&str, &str, &str) = ("sum", "add", r#"{"a": 1, "b": 2}"#);

fn scripts(items: &[(&str, &str)]) -> String {
    let body: String = items
        .iter()
        .map(|(kind, code)| script(kind, code))
        .collect();
    format!("runtime:\n  scripts:\n{body}")
}

fn rows(report: &RunReport) -> Vec<String> {
    (report.results.iter())
        .map(|r| {
            let call = (r.mcp.as_ref()).map_or_else(|| "-".to_owned(), |m| m.index.to_string());
            format!("{}#{call}:{:?}", r.name, r.outcome)
        })
        .collect()
}

async fn go(files: &[(&str, String)], opts: RunOptions, cancel: CancelHandle) -> RunReport {
    let plan = PlanOptions::new().mcp(McpPlan::new());
    run_items(
        files,
        &plan,
        opts,
        ContextOptions::new(),
        ExecOptions::new(),
        cancel,
    )
    .await
}

/// Plans and runs the collection at `dir` with stdio items allowed, on the proxy-free executor.
async fn run_dir(dir: &Path, opts: RunOptions, ctx: VarContext, c: &Collection) -> RunReport {
    let plan = PlanOptions::new().mcp(McpPlan::new().stdio(true));
    let plan = c.plan_with(dir, &plan).expect("plans");
    let exec = Arc::new(mcp_exec());
    bounded(run(
        plan,
        ctx,
        exec,
        opts,
        CancelHandle::new(),
        Box::new(|_| {}),
    ))
    .await
}

#[tokio::test]
async fn a_throwing_before_connect_errors_every_row_and_reaches_no_server() {
    let server = mcp_server(McpScript::default()).await;
    let top = scripts(&[
        (
            "mcp:before-connect",
            "console.log('before');\nthrow new Error('no session today')",
        ),
        ("mcp:after-close", "test('closed', () => {})"),
    ]);
    let m = mcp_yaml("m", 1, &http_block(&server.url), &[SUM, SUM], &top);
    let report = go(&[("m.yml", m)], on(), CancelHandle::new()).await;
    assert_eq!(rows(&report), ["m#0:Errored", "m#1:Errored"]);
    for r in &report.results {
        match &r.error {
            Some(RunError::Script { phase, message, .. }) => {
                assert_eq!(*phase, ScriptPhase::BeforeConnect);
                assert!(message.contains("no session today"), "{message}");
            }
            other => panic!("{other:?}"),
        }
        let text = r
            .error
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_default();
        assert!(text.starts_with("Before-connect script error, "), "{text}");
        assert!(tests(r).is_empty(), "{:?}", tests(r));
    }
    assert_eq!(console(&report.results[0])[0], "log:before");
    assert!(console(&report.results[1]).is_empty());
    assert_eq!(server.seen.tool_lists.load(Ordering::SeqCst), 0);
    assert!(
        server
            .seen
            .client_capabilities
            .lock()
            .expect("lock")
            .is_none()
    );
}

#[tokio::test]
async fn a_throwing_before_connect_starts_no_stdio_server() {
    let spot = TempDir::new().expect("tempdir");
    let marker = spot.path().join("pid");
    let block = stdio_block("serve", &[(MARKER, &marker.to_string_lossy())]);
    let top = scripts(&[("mcp:before-connect", "throw new Error('stop')")]);
    let s = mcp_yaml("s", 1, &block, &[SUM], &top);
    let root = spot.path().to_path_buf();
    let consent = Arc::new(move |t: &McpTarget| LaunchConsent::for_collection(&root, t));
    let plan = PlanOptions::new().mcp(McpPlan::new().stdio(true));
    let report = run_items(
        &[("s.yml", s)],
        &plan,
        on().mcp_consent(consent),
        ContextOptions::new(),
        ExecOptions::new(),
        CancelHandle::new(),
    )
    .await;
    assert_eq!(rows(&report), ["s#0:Errored"]);
    assert!(!marker.exists(), "the server started");
}

#[tokio::test]
async fn a_variable_set_before_connect_picks_the_url_and_its_output_lands_on_the_first_row() {
    let server = mcp_server(McpScript::default()).await;
    let code = format!(
        "bru.setVar('mcpUrl', '{}');\nconsole.log('picked');\ntest('picked', () => {{}})",
        server.url
    );
    let top = scripts(&[("mcp:before-connect", &code)]);
    let m = mcp_yaml("m", 1, &http_block("{{mcpUrl}}"), &[SUM, SUM], &top);
    let report = go(&[("m.yml", m)], on(), CancelHandle::new()).await;
    assert_eq!(
        rows(&report),
        ["m#0:Passed", "m#1:Passed"],
        "{:?}",
        report.results[0].error
    );
    assert_eq!(tests(&report.results[0]), ["before-connect picked: pass"]);
    assert_eq!(console(&report.results[0]), ["log:picked"]);
    assert!(tests(&report.results[1]).is_empty());
    assert!(console(&report.results[1]).is_empty());
    assert_eq!(server.seen.tool_lists.load(Ordering::SeqCst), 1);
}

const CHANGED: &str = ": its before-connect script changed the command line";
const DYNAMIC: [(&str, &str); 2] = [("ID", "{{$randomUUID}}"), ("TS", "{{$timestamp}}")];

/// Runs `s.yml`, a stdio item whose env rows are `EXTRA={{extra}}` then `env`, with `code` as
/// its before-connect script and `extra` set to `before`. With `grant` the run consents only to
/// the command line as it resolves before the script runs; without, to nothing. Returns the
/// report and how often the server started.
async fn run_scripted_stdio(code: &str, env: &[(&str, &str)], grant: bool) -> (RunReport, usize) {
    let spot = TempDir::new().expect("tempdir");
    let log = spot.path().join("starts");
    let log_text = log.to_string_lossy().into_owned();
    let mut rows = vec![(STARTS, log_text.as_str()), ("EXTRA", "{{extra}}")];
    rows.extend_from_slice(env);
    let block = stdio_block("serve", &rows);
    let top = scripts(&[("mcp:before-connect", code)]);
    let s = mcp_yaml("s", 1, &block, &[SUM], &top);
    let dir = write_tree(&[("opencollection.yml", ROOT), ("s.yml", &s)]);
    let c = Collection::open(dir.path()).expect("opens");
    let vars = RuntimeVars::new();
    vars.set_text("extra", "before");
    let ctx = VarContext::new(&c, ContextOptions::new().runtime_vars(vars)).expect("context");
    let opts = if grant {
        let pre = prepare_mcp(request(&c, "s.yml"), &ctx, dir.path()).expect("resolves");
        let consent = LaunchConsent::for_collection(dir.path(), &pre).expect("consent");
        on().mcp_consent(Arc::new(move |_: &McpTarget| Some(consent.clone())))
    } else {
        on()
    };
    let report = run_dir(dir.path(), opts, ctx, &c).await;
    (report, starts(&log))
}

fn first_error(report: &RunReport) -> String {
    (report.results[0].error.as_ref())
        .map(ToString::to_string)
        .unwrap_or_default()
}

#[tokio::test]
async fn a_command_line_the_script_changed_misses_the_consent_and_never_starts() {
    let (kept, started) = run_scripted_stdio("bru.setVar('extra', 'before')", &[], true).await;
    assert_eq!(rows(&kept), ["s#0:Passed"], "{:?}", kept.results[0].error);
    assert_eq!(started, 1);
    let (changed, started) = run_scripted_stdio("bru.setVar('extra', 'after')", &[], true).await;
    assert_eq!(rows(&changed), ["s#0:Errored"]);
    let text = first_error(&changed);
    assert!(text.contains("has not been approved to run"), "{text}");
    assert!(text.ends_with(CHANGED), "{text}");
    assert_eq!(started, 0);
}

#[tokio::test]
async fn an_unapproved_line_the_script_left_alone_keeps_the_plain_refusal() {
    let (report, started) = run_scripted_stdio("bru.setVar('extra', 'before')", &[], false).await;
    assert_eq!(rows(&report), ["s#0:Errored"]);
    let text = first_error(&report);
    assert!(text.ends_with("has not been approved to run"), "{text}");
    assert_eq!(started, 0);
}

#[tokio::test]
async fn dynamic_values_in_the_line_never_blame_a_script_that_changed_nothing() {
    let (report, _) = run_scripted_stdio("bru.setVar('extra', 'before')", &DYNAMIC, false).await;
    let text = first_error(&report);
    assert!(text.ends_with("has not been approved to run"), "{text}");
}

#[tokio::test]
async fn a_changed_line_with_dynamic_values_still_blames_the_script() {
    let (report, _) = run_scripted_stdio("bru.setVar('extra', 'after')", &DYNAMIC, false).await;
    let text = first_error(&report);
    assert!(text.ends_with(CHANGED), "{text}");
}

#[tokio::test]
async fn a_line_that_resolves_only_after_the_script_blames_the_script() {
    let env = [("LATE", "{{late}}")];
    let (report, started) = run_scripted_stdio("bru.setVar('late', 'x')", &env, false).await;
    let text = first_error(&report);
    assert!(text.ends_with(CHANGED), "{text}");
    assert_eq!(started, 0);
}

#[tokio::test]
async fn skip_request_before_connect_skips_every_row_and_runs_no_after_close() {
    let server = mcp_server(McpScript::default()).await;
    let block = http_block(&server.url);
    let top = scripts(&[
        ("mcp:before-connect", "bru.runner.skipRequest()"),
        ("mcp:after-close", "test('closed', () => {})"),
    ]);
    let report = go(
        &[
            ("m.yml", mcp_yaml("m", 1, &block, &[SUM, SUM], &top)),
            ("n.yml", mcp_yaml("n", 2, &block, &[SUM], "")),
        ],
        on(),
        CancelHandle::new(),
    )
    .await;
    assert_eq!(rows(&report), ["m#0:Skipped", "m#1:Skipped", "n#0:Passed"]);
    assert!(tests(&report.results[0]).is_empty() && tests(&report.results[1]).is_empty());
    assert_eq!(server.seen.tool_lists.load(Ordering::SeqCst), 1);
}

/// The before-connect script announces itself with a request to a local mock, then sleeps far
/// past any test bound; the cancel waits for that request, so it always lands mid-script.
#[tokio::test]
async fn a_cancel_during_before_connect_cancels_the_first_row_and_opens_nothing() {
    let server = mcp_server(McpScript::default()).await;
    let marker = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&marker)
        .await;
    let code = format!(
        "await bru.sendRequest({{ url: '{}/connecting', method: 'GET' }});\nawait bru.sleep(20000)",
        marker.uri()
    );
    let top = scripts(&[("mcp:before-connect", &code)]);
    let m = mcp_yaml("m", 1, &http_block(&server.url), &[SUM, SUM], &top);
    let cancel = CancelHandle::new();
    let later = cancel.clone();
    let watcher = tokio::spawn(async move {
        let started = async {
            while (marker.received_requests().await)
                .unwrap_or_default()
                .is_empty()
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        let seen = tokio::time::timeout(Duration::from_secs(60), started).await;
        later.cancel();
        seen.is_ok()
    });
    let report = go(&[("m.yml", m)], on(), cancel).await;
    assert!(
        watcher.await.expect("watcher"),
        "before-connect never announced itself"
    );
    assert_eq!(rows(&report), ["m#0:Cancelled", "m#1:Skipped"]);
    assert!(
        server
            .seen
            .client_capabilities
            .lock()
            .expect("lock")
            .is_none()
    );
}

#[tokio::test]
async fn a_value_before_connect_reads_is_hidden_from_the_guard_and_the_report() {
    let server = mcp_server(McpScript::default()).await;
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let into = Arc::clone(&seen);
    let guard = Arc::new(move |t: &McpTarget| {
        into.lock().expect("lock").extend(t.hidden_values());
        None
    });
    let top = scripts(&[
        ("mcp:before-connect", "console.log(bru.getProcessEnv('N'))"),
        ("after-response", "console.log('call')"),
    ]);
    let m = mcp_yaml("m", 1, &http_block(&server.url), &[SUM], &top);
    let ctx = ContextOptions::new().process_env([("N", "918273645")]);
    let plan = PlanOptions::new().mcp(McpPlan::new());
    let report = run_items(
        &[("m.yml", m)],
        &plan,
        on().mcp_guard(guard),
        ctx,
        ExecOptions::new(),
        CancelHandle::new(),
    )
    .await;
    assert_eq!(
        rows(&report),
        ["m#0:Passed"],
        "{:?}",
        report.results[0].error
    );
    assert!(seen.lock().expect("lock").iter().any(|v| v == "918273645"));
    let all: Vec<&RequestResult> = report.results.iter().map(|r| r.as_ref()).collect();
    let json = ResultsReport::new(Vec::new(), all).to_json();
    assert!(!json.contains("918273645"), "{json}");
}

const TOKEN: &str = "tok-mcp-setup-42";

/// A collection root whose requests use client-credentials OAuth 2.0 against `token_url`.
fn oauth_root(token_url: &str) -> String {
    format!(
        "{ROOT}request:\n  auth:\n    type: oauth2\n    flow: client_credentials\n    accessTokenUrl: \"{token_url}\"\n    credentials:\n      clientId: app\n      clientSecret: cs-1\n    scope: read\n    tokenConfig:\n      id: main\n      placement:\n        header: Bearer\n"
    )
}

/// Runs a two-call `whoami` item inheriting `root`'s auth, asserting it saw `Bearer TOKEN`.
async fn run_whoami(root: &str) -> RunReport {
    let server = mcp_server(McpScript::default()).await;
    let top = format!(
        "runtime:\n  assertions:\n    - expression: res.body.content[0].text\n      operator: eq\n      value: \"Bearer {TOKEN}\"\n"
    );
    let block = format!("{}  auth: inherit\n", http_block(&server.url));
    let who = ("who", "whoami", "");
    let m = mcp_yaml("m", 1, &block, &[who, who], &top);
    let dir = write_tree(&[("opencollection.yml", root), ("m.yml", &m)]);
    let c = Collection::open(dir.path()).expect("opens");
    let ctx = VarContext::new(&c, ContextOptions::new()).expect("context");
    run_dir(dir.path(), RunOptions::new(), ctx, &c).await
}

#[tokio::test]
async fn setup_fetches_the_token_an_empty_cache_lacks_and_sends_it() {
    let provider = MockServer::start().await;
    let body = json!({"access_token": TOKEN, "token_type": "Bearer", "expires_in": 3600});
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(&provider)
        .await;
    let report = run_whoami(&oauth_root(&format!("{}/token", provider.uri()))).await;
    assert_eq!(
        rows(&report),
        ["m#0:Passed", "m#1:Passed"],
        "{:?}",
        report.results[0].error
    );
    assert_eq!(
        provider.received_requests().await.expect("recorded").len(),
        1
    );
}

#[tokio::test]
async fn a_failed_token_fetch_errors_the_row_as_an_oauth2_error() {
    let provider = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&provider)
        .await;
    let report = run_whoami(&oauth_root(&format!("{}/token", provider.uri()))).await;
    assert_eq!(rows(&report), ["m#0:Errored", "m#1:Errored"]);
    for r in &report.results {
        assert!(
            matches!(r.error, Some(RunError::OAuth2(_))),
            "{:?}",
            r.error
        );
    }
}

/// A script send before-connect refused is reported on the session's first row only, even
/// though later phases run on a fresh script host.
#[tokio::test]
async fn a_send_before_connect_refused_is_reported_on_the_first_row() {
    let server = mcp_server(McpScript::default()).await;
    let code = "try { await bru.sendRequest({url: 'http://api.example.com/x'}); } catch (e) {}";
    let top = scripts(&[("mcp:before-connect", code)]);
    let m = mcp_yaml("m", 1, &http_block(&server.url), &[SUM, SUM], &top);
    let exec = ExecOptions::new().host_policy(Arc::new(|host: &str| host == "127.0.0.1"));
    let plan = PlanOptions::new().mcp(McpPlan::new());
    let report = run_items(
        &[("m.yml", m)],
        &plan,
        on(),
        ContextOptions::new(),
        exec,
        CancelHandle::new(),
    )
    .await;
    assert_eq!(rows(&report), ["m#0:Passed", "m#1:Passed"]);
    let refusals = report.results[0].script_refusals();
    assert_eq!(refusals.len(), 1, "{refusals:?}");
    assert!(
        matches!(&refusals[0], ExecError::HostNotAllowed { host, .. } if host == "api.example.com"),
        "{refusals:?}"
    );
    assert!(report.results[1].script_refusals().is_empty());
}

/// Half a default thread's stack, and a Windows main thread's: a future that grows on the
/// fetch-then-connect path overflows here long before it can on a real thread.
const SMALL_STACK: usize = 1024 * 1024;

/// Runs the whole fetch-then-connect item on a thread with [`SMALL_STACK`] and its own runtime.
#[test]
#[ignore = "run by the parent test, so an overflow ends only the child process"]
fn child_fetches_the_token_and_connects_on_a_small_stack() {
    let small = std::thread::Builder::new()
        .stack_size(SMALL_STACK)
        .spawn(|| {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("runtime");
            runtime.block_on(async {
                let provider = MockServer::start().await;
                let body = json!({"access_token": TOKEN, "token_type": "Bearer"});
                Mock::given(method("POST"))
                    .and(path("/token"))
                    .respond_with(ResponseTemplate::new(200).set_body_json(body))
                    .mount(&provider)
                    .await;
                run_whoami(&oauth_root(&format!("{}/token", provider.uri()))).await
            })
        })
        .expect("spawns");
    let report = small.join().expect("joins");
    assert_eq!(rows(&report), ["m#0:Passed", "m#1:Passed"]);
}

#[test]
fn the_token_fetch_and_connect_fit_a_small_stack() {
    let out = std::process::Command::new(std::env::current_exe().expect("exe"))
        .args([
            "mcp_connect_scripts::child_fetches_the_token_and_connects_on_a_small_stack",
            "--exact",
            "--ignored",
        ])
        .output()
        .expect("child");
    // The count is checked too, so a renamed child cannot pass by matching no test.
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("1 passed"),
        "{stdout}{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// A run and a token fetch stay small enough to hold by value, since every future that awaits
/// one inline carries its size, and an unoptimised build spends several times that in stack.
#[test]
fn the_run_and_token_fetch_futures_stay_small() {
    let m = mcp_yaml("m", 1, &http_block("http://127.0.0.1:9/mcp"), &[SUM], "");
    let dir = write_tree(&[("opencollection.yml", ROOT), ("m.yml", &m)]);
    let c = Collection::open(dir.path()).expect("opens");
    let ctx = VarContext::new(&c, ContextOptions::new()).expect("context");
    let exec = Arc::new(mcp_exec());
    let (how, cancel) = (AuthorizeOptions::new(), CancelHandle::new());
    let fetch =
        std::mem::size_of_val(&exec.prepare_auth(request(&c, "m.yml"), &ctx, &how, &cancel));
    let plan = PlanOptions::new().mcp(McpPlan::new());
    let plan = c.plan_with(dir.path(), &plan).expect("plans");
    let whole = run(
        plan,
        ctx,
        Arc::clone(&exec),
        RunOptions::new(),
        CancelHandle::new(),
        Box::new(|_| {}),
    );
    let whole = std::mem::size_of_val(&whole);
    let limit = 16 * 1024;
    assert!(fetch < limit && whole < limit, "fetch {fetch}, run {whole}");
}
