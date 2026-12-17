//! A gRPC run member's call hooks: what before-call-start may change and stop, what
//! after-call-end and tests see, and what never runs.

use crate::common::grpc_server::{GrpcServer, grpc_server};
use crate::grpc_run::{item, run_grpc, tree};
use crate::oauth2_support::{TOKEN, client_credentials, on_grant, settings, token_response};
use crate::script_support::{folder, limited, on, script, tests};
use apinata_core::{
    CancelHandle, Collection, ContextOptions, ExecOptions, Executor, GrpcTarget, Outcome,
    PlanOptions, RequestResult, RunError, RunOptions, RunReport, ScriptOptions, ScriptPhase,
    StreamLimits, TokenCache, VarContext, run,
};
use serde_json::json;
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const UNARY: &str = "/echo.Echo/Unary";
const HI: &str = "{\"text\":\"hi\"}";
const SECRET: &str = "S3cret-grpc-hook-41";

fn hooked(scripts: &[(&str, &str)]) -> String {
    let mut out = String::from("runtime:\n  scripts:\n");
    for (kind, code) in scripts {
        out.push_str(&script(kind, code));
    }
    out
}

async fn run_with(
    dir: &Path,
    opts: RunOptions,
    ctx: ContextOptions,
    cancel: CancelHandle,
) -> RunReport {
    let c = Collection::open(dir).expect("opens");
    let plan = c
        .plan_with(dir, &PlanOptions::new().grpc(true))
        .expect("plan");
    let ctx = VarContext::new(&c, ctx).expect("context");
    let exec = Arc::new(Executor::new(ExecOptions::new()).expect("client"));
    run(plan, ctx, exec, opts, cancel, Box::new(|_| {})).await
}

async fn one(
    s: &GrpcServer,
    msg: &str,
    scripts: &[(&str, &str)],
    opts: RunOptions,
) -> RequestResult {
    let dir = tree(&[(
        "g.yml",
        item("g", 1, &s.url(false), UNARY, &[msg], &hooked(scripts)),
    )]);
    let report = run_grpc(dir.path(), opts, ExecOptions::new(), CancelHandle::new()).await;
    (*report.results[0]).clone()
}

fn script_error(r: &RequestResult) -> String {
    match &r.error {
        Some(RunError::Script { phase, message }) => {
            assert_eq!(*phase, ScriptPhase::BeforeCallStart, "{message}");
            message.clone()
        }
        other => panic!("expected a before-call-start error, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_start_hook_that_throws_sends_nothing() {
    let s = grpc_server().await;
    let r = one(
        &s,
        HI,
        &[("grpc:before-call-start", "throw new Error('no');")],
        on(),
    )
    .await;
    assert_eq!(r.outcome, Outcome::Errored);
    assert!(script_error(&r).contains("no"));
    assert!(s.seen.all().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_http_state_api_in_the_start_hook_stops_the_row() {
    let s = grpc_server().await;
    let r = one(
        &s,
        HI,
        &[("grpc:before-call-start", "bru.cookies.get('a');")],
        on(),
    )
    .await;
    assert_eq!(r.outcome, Outcome::Errored);
    assert_eq!(
        script_error(&r),
        "bru.cookies is not supported in gRPC scripts"
    );
    assert!(s.seen.all().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unapproved_start_hook_sends_nothing() {
    let s = grpc_server().await;
    let opts = RunOptions::new().scripts(
        ScriptOptions::new()
            .enabled(true)
            .only_approved(BTreeSet::new()),
    );
    let r = one(
        &s,
        HI,
        &[("grpc:before-call-start", "console.log(1);")],
        opts,
    )
    .await;
    assert!(script_error(&r).contains("is not approved"));
    assert!(s.seen.all().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_start_hook_past_its_time_limit_errors_unsent() {
    let s = grpc_server().await;
    let r = one(
        &s,
        HI,
        &[("grpc:before-call-start", "while (true) {}")],
        limited(200),
    )
    .await;
    assert_eq!(r.outcome, Outcome::Errored);
    script_error(&r);
    assert!(s.seen.all().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancel_during_the_start_hook_sends_nothing() {
    let s = grpc_server().await;
    let wait = "await new Promise((done) => setTimeout(done, 5000));";
    let dir = tree(&[(
        "g.yml",
        item(
            "g",
            1,
            &s.url(false),
            UNARY,
            &[HI],
            &hooked(&[("grpc:before-call-start", wait)]),
        ),
    )]);
    let cancel = CancelHandle::new();
    let stopper = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        stopper.cancel();
    });
    let report = tokio::time::timeout(
        Duration::from_secs(10),
        run_with(dir.path(), on(), ContextOptions::new(), cancel),
    )
    .await
    .expect("cancel ends the run");
    assert_eq!(report.results[0].outcome, Outcome::Cancelled);
    assert!(s.seen.all().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_start_hook_skip_ends_the_row_unsent() {
    let s = grpc_server().await;
    let r = one(
        &s,
        HI,
        &[("grpc:before-call-start", "bru.runner.skipRequest();")],
        on(),
    )
    .await;
    assert_eq!(r.outcome, Outcome::Skipped);
    assert_eq!(r.skipped_by, Some(apinata_core::SkipCause::ScriptSkip));
    assert!(s.seen.all().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn metadata_the_start_hook_writes_reaches_the_server() {
    let s = grpc_server().await;
    let code = "bru.grpc.request.metadata.upsert('x-added', 'v1');\nbru.grpc.request.metadata.remove('x-gone');";
    let dir = tree(&[(
        "g.yml",
        item(
            "g",
            1,
            &s.url(false),
            UNARY,
            &[HI],
            &format!(
                "  metadata:\n    - name: x-gone\n      value: \"1\"\n{}",
                hooked(&[("grpc:before-call-start", code)])
            ),
        ),
    )]);
    let report = run_grpc(dir.path(), on(), ExecOptions::new(), CancelHandle::new()).await;
    assert_eq!(
        report.results[0].outcome,
        Outcome::Passed,
        "{:?}",
        report.results[0].error
    );
    let seen = s.seen.all();
    let added = |h: &http::HeaderMap| h.get("x-added").and_then(|v| v.to_str().ok()) == Some("v1");
    assert!(seen.iter().any(added), "{seen:?}");
    assert!(seen.iter().all(|h| h.get("x-gone").is_none()), "{seen:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fronted_host_from_the_start_hook_is_refused_before_reflection() {
    let s = grpc_server().await;
    let dir = tree(&[(
        "g.yml",
        item(
            "g",
            1,
            &s.url(false),
            UNARY,
            &[HI],
            &hooked(&[(
                "grpc:before-call-start",
                "bru.grpc.request.metadata.upsert('host', 'evil.example');",
            )]),
        ),
    )]);
    let checks: Arc<Mutex<Vec<bool>>> = Arc::default();
    let log = Arc::clone(&checks);
    let grpc_guard = Arc::new(move |t: &GrpcTarget| {
        log.lock().expect("log").push(t.has_method());
        t.metadata()
            .iter()
            .any(|m| m.name == "host")
            .then(|| "fronted".to_owned())
    });
    let report = run_with(
        dir.path(),
        on().grpc_guard(grpc_guard),
        ContextOptions::new(),
        CancelHandle::new(),
    )
    .await;
    let r = &report.results[0];
    assert_eq!(r.outcome, Outcome::Errored);
    assert!(
        matches!(&r.error, Some(RunError::Refused { message }) if message == "fronted"),
        "{:?}",
        r.error
    );
    assert_eq!(*checks.lock().expect("log"), [false]);
    assert!(s.seen.all().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_secret_the_start_hook_reads_is_hidden_at_both_checks() {
    let s = grpc_server().await;
    let code = "bru.grpc.request.metadata.upsert('x-key', bru.getEnvVar('tok'));";
    let dir = tree(&[(
        "g.yml",
        item(
            "g",
            1,
            &s.url(false),
            UNARY,
            &[HI],
            &hooked(&[("grpc:before-call-start", code)]),
        ),
    )]);
    let hidden: Arc<Mutex<Vec<Vec<String>>>> = Arc::default();
    let log = Arc::clone(&hidden);
    let grpc_guard = Arc::new(move |t: &GrpcTarget| {
        log.lock().expect("log").push(t.hidden_values());
        None::<String>
    });
    let ctx = ContextOptions::new().sensitive_env_var("tok", SECRET);
    let report = run_with(
        dir.path(),
        on().grpc_guard(grpc_guard),
        ctx,
        CancelHandle::new(),
    )
    .await;
    let r = &report.results[0];
    assert_eq!(r.outcome, Outcome::Passed, "{:?}", r.error);
    let hidden = hidden.lock().expect("log").clone();
    assert_eq!(hidden.len(), 2);
    assert!(
        hidden.iter().all(|h| h.iter().any(|v| v == SECRET)),
        "{hidden:?}"
    );
    assert!(r.hidden_values().iter().any(|v| v == SECRET));
}

const END_OK: &str = "const r = bru.grpc.response;
test('status', () => expect(r.statusCode).to.equal(0));
test('got', () => expect(r.messages.get(0).data.text).to.equal('hi'));
test('head', () => expect(r.metadata.get('x-head')).to.equal('h'));
test('sent', () => expect(bru.grpc.request.messages.count()).to.equal(1));
test('type', () => expect(bru.grpc.request.methodType).to.equal('unary'));
console.log('ended');";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn after_call_end_and_tests_see_the_call() {
    let s = grpc_server().await;
    let scripts = [
        ("grpc:after-call-end", END_OK),
        (
            "tests",
            "test('t', () => expect(bru.grpc.response.statusText).to.equal(''));",
        ),
    ];
    let r = one(&s, HI, &scripts, on()).await;
    assert_eq!(r.outcome, Outcome::Passed, "{:?}", r.error);
    let want: Vec<String> = ["status", "got", "head", "sent", "type"]
        .iter()
        .map(|n| format!("after-call-end {n}: pass"))
        .chain(["tests t: pass".to_owned()])
        .collect();
    assert_eq!(tests(&r), want);
    assert_eq!(r.console.len(), 1);
    assert_eq!(r.console[0].phase, ScriptPhase::AfterCallEnd);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn after_call_end_and_tests_see_a_not_found_reply() {
    let s = grpc_server().await;
    let code = "const r = bru.grpc.response;
test('status', () => expect(r.statusCode).to.equal(5));
test('text', () => expect(r.statusText).to.equal('no such thing'));
test('trailer', () => expect(r.trailers.get('x-why')).to.equal('gone'));
test('none', () => expect(r.messages.count()).to.equal(0));";
    let r = one(
        &s,
        "{\"text\":\"fail\"}",
        &[("grpc:after-call-end", code)],
        on(),
    )
    .await;
    let want: Vec<String> = ["status", "text", "trailer", "none"]
        .iter()
        .map(|n| format!("after-call-end {n}: pass"))
        .collect();
    assert_eq!(tests(&r), want);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_variable_after_call_end_sets_reaches_the_next_item() {
    let s = grpc_server().await;
    let set = "bru.setVar('got', bru.grpc.response.messages.get(0).data.text);";
    let check =
        "test('read', () => expect(bru.grpc.response.messages.get(0).data.text).to.equal('hi'));";
    let dir = tree(&[
        (
            "a.yml",
            item(
                "a",
                1,
                &s.url(false),
                UNARY,
                &[HI],
                &hooked(&[("grpc:after-call-end", set)]),
            ),
        ),
        (
            "b.yml",
            item(
                "b",
                2,
                &s.url(false),
                UNARY,
                &["{\"text\":\"{{got}}\"}"],
                &hooked(&[("grpc:after-call-end", check)]),
            ),
        ),
    ]);
    let report = run_grpc(dir.path(), on(), ExecOptions::new(), CancelHandle::new()).await;
    assert_eq!(tests(&report.results[1]), ["after-call-end read: pass"]);
}

// The folder holds every kind a gRPC item runs, so only exclusion keeps them all from running.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn folder_scripts_never_run_on_a_grpc_item() {
    let s = grpc_server().await;
    let scripts = [
        script("grpc:before-call-start", "throw new Error('folder start');"),
        script("grpc:after-call-end", "test('folder end', () => {});"),
        script(
            "tests",
            "test('folder', () => expect(res.status).to.equal(200));",
        ),
    ]
    .concat();
    let dir = tree(&[
        ("f/folder.yml", folder(&scripts)),
        ("f/g.yml", item("g", 1, &s.url(false), UNARY, &[HI], "")),
    ]);
    let report = run_grpc(dir.path(), on(), ExecOptions::new(), CancelHandle::new()).await;
    let r = &report.results[0];
    assert_eq!(r.outcome, Outcome::Passed, "{:?}", r.error);
    assert!(r.tests.is_empty(), "{:?}", tests(r));
    assert!(!s.seen.all().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn with_scripts_off_no_hook_runs_and_only_the_tests_script_is_skipped() {
    let s = grpc_server().await;
    let scripts = [
        ("grpc:before-call-start", "throw new Error('no');"),
        ("grpc:after-call-end", "test('hook', () => {});"),
        ("tests", "test('t', () => {});"),
    ];
    let r = one(&s, HI, &scripts, RunOptions::new()).await;
    assert_eq!(r.outcome, Outcome::Passed, "{:?}", r.error);
    assert_eq!(
        tests(&r),
        ["tests this request's tests: skipped scripts are off"]
    );
    assert!(r.console.is_empty());
    assert!(!s.seen.all().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn with_scripts_off_a_folders_tests_script_leaves_no_entry_on_a_grpc_item() {
    let s = grpc_server().await;
    let dir = tree(&[
        (
            "f/folder.yml",
            folder(&script("tests", "test('folder', () => {});")),
        ),
        ("f/g.yml", item("g", 1, &s.url(false), UNARY, &[HI], "")),
    ]);
    let report = run_grpc(
        dir.path(),
        RunOptions::new(),
        ExecOptions::new(),
        CancelHandle::new(),
    )
    .await;
    let r = &report.results[0];
    assert_eq!(r.outcome, Outcome::Passed, "{:?}", r.error);
    assert!(r.tests.is_empty(), "{:?}", tests(r));
}

// As on HTTP, a throw after the send becomes a script-error entry and the later phase still runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_throw_after_the_call_is_recorded_and_tests_still_run() {
    let s = grpc_server().await;
    let scripts = [
        ("grpc:after-call-end", "throw new Error('end broke');"),
        (
            "tests",
            "test('t', () => {});\nthrow new Error('tests broke');",
        ),
    ];
    let r = one(&s, HI, &scripts, on()).await;
    assert!(r.error.is_none(), "{:?}", r.error);
    let got = tests(&r);
    assert_eq!(got.len(), 3, "{got:?}");
    assert!(
        got[0].starts_with("after-call-end After-call-end hook error: fail")
            && got[0].contains("end broke"),
        "{got:?}"
    );
    assert_eq!(got[1], "tests t: pass");
    assert!(
        got[2].starts_with("tests Test script error: fail") && got[2].contains("tests broke"),
        "{got:?}"
    );
    assert_eq!(r.tests.iter().filter(|t| t.script_error).count(), 2);
    let phases: Vec<ScriptPhase> = r.console.iter().map(|c| c.phase).collect();
    assert_eq!(phases, [ScriptPhase::AfterCallEnd, ScriptPhase::Tests]);
}

// A fresh token re-resolves the target, which must keep the metadata the hook wrote.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fetched_token_and_hook_metadata_both_reach_the_server() {
    let provider = MockServer::start().await;
    on_grant(
        &provider,
        "client_credentials",
        token_response(json!({})),
        1,
    )
    .await;
    let s = grpc_server().await;
    let auth = client_credentials(&provider.uri(), &settings(true, true));
    let code = "bru.grpc.request.metadata.upsert('x-added', 'v1');";
    let dir = tree(&[(
        "g.yml",
        item(
            "g",
            1,
            &s.url(false),
            UNARY,
            &[HI],
            &format!(
                "  auth:\n{auth}{}",
                hooked(&[("grpc:before-call-start", code)])
            ),
        ),
    )]);
    let ctx = ContextOptions::new().oauth2_tokens(TokenCache::in_memory());
    let report = run_with(dir.path(), on(), ctx, CancelHandle::new()).await;
    let r = &report.results[0];
    assert_eq!(r.outcome, Outcome::Passed, "{:?}", r.error);
    let seen = s.seen.all();
    assert!(!seen.is_empty());
    for h in &seen {
        assert_eq!(h["authorization"], format!("Bearer {TOKEN}").as_str());
        assert_eq!(h["x-added"], "v1");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_token_fetched_when_the_call_is_authorized_is_hidden_in_the_row() {
    const FRESH: &str = "tok-fresh-1441-SECRET";
    // The first token lands inside the expiry margin, so authorizing the call fetches FRESH.
    let provider = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(token_response(json!({"expires_in": 10})))
        .with_priority(1)
        .up_to_n_times(1)
        .expect(1)
        .mount(&provider)
        .await;
    let fresh = json!({"access_token": FRESH, "token_type": "Bearer", "expires_in": 3600});
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(fresh))
        .expect(1)
        .mount(&provider)
        .await;
    let s = grpc_server().await;
    let auth = client_credentials(&provider.uri(), &settings(true, true));
    // The reset leaves no cached token for the row's own secret lookup; the printed line
    // stands in for any text that carries the token the call sent.
    let code = format!("bru.resetOauth2Credential('main');\nconsole.log('saw {FRESH}');");
    let dir = tree(&[(
        "g.yml",
        item(
            "g",
            1,
            &s.url(false),
            UNARY,
            &[HI],
            &format!(
                "  auth:\n{auth}{}",
                hooked(&[("grpc:after-call-end", code.as_str())])
            ),
        ),
    )]);
    let ctx = ContextOptions::new().oauth2_tokens(TokenCache::in_memory());
    let report = run_with(dir.path(), on(), ctx, CancelHandle::new()).await;
    let r = &report.results[0];
    assert_eq!(r.outcome, Outcome::Passed, "{:?}", r.error);
    let seen = s.seen.all();
    assert!(!seen.is_empty());
    for h in &seen {
        assert_eq!(h["authorization"], format!("Bearer {FRESH}").as_str());
    }
    assert!(r.hidden_values().iter().any(|v| v == FRESH), "{r:?}");
    assert_eq!(r.console[0].text, format!("saw {FRESH}"));
    assert_eq!(r.redacted_console()[0].text, "saw [redacted]");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hook_metadata_value_with_a_line_break_is_refused_at_send() {
    for value in ["a\\nb", "a\\rb"] {
        let s = grpc_server().await;
        let code = format!("bru.grpc.request.metadata.upsert('x-bad', '{value}');");
        let r = one(&s, HI, &[("grpc:before-call-start", code.as_str())], on()).await;
        assert_eq!(r.outcome, Outcome::Errored, "{value}");
        // The hook itself accepts the value; the send is what refuses it.
        assert!(
            matches!(&r.error, Some(RunError::Grpc { message, .. })
                if message == "`x-bad` is not valid gRPC metadata"),
            "{:?}",
            r.error
        );
        assert!(s.seen.all().is_empty(), "{value}");
    }
}

/// One item whose collection `.env` holds `SECRET`, which no hook reads as a variable.
async fn with_dotenv(s: &GrpcServer, scripts: &[(&str, &str)]) -> RequestResult {
    let dir = tree(&[
        (".env", format!("GRPC_HOOK_TOK={SECRET}\n")),
        (
            "g.yml",
            item("g", 1, &s.url(false), UNARY, &[HI], &hooked(scripts)),
        ),
    ]);
    let report = run_grpc(dir.path(), on(), ExecOptions::new(), CancelHandle::new()).await;
    (*report.results[0]).clone()
}

/// The row's first console line is the secret, masked, and the row hides the secret.
fn assert_console_masked(r: &RequestResult) {
    assert_eq!(r.console[0].text, format!("leak {SECRET}"));
    assert_eq!(r.redacted_console()[0].text, "leak [redacted]");
    assert!(
        r.hidden_values().iter().any(|v| v == SECRET),
        "{:?}",
        r.error
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dotenv_value_a_throwing_start_hook_prints_is_masked() {
    let s = grpc_server().await;
    let code = format!("console.log('leak {SECRET}');\nthrow new Error('stop');");
    let r = with_dotenv(&s, &[("grpc:before-call-start", code.as_str())]).await;
    assert!(script_error(&r).contains("stop"));
    assert_console_masked(&r);
    assert!(s.seen.all().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dotenv_value_after_call_end_prints_is_masked() {
    let s = grpc_server().await;
    let code = format!("console.log('leak {SECRET}');");
    let r = with_dotenv(&s, &[("grpc:after-call-end", code.as_str())]).await;
    assert_eq!(r.outcome, Outcome::Passed, "{:?}", r.error);
    assert_eq!(r.console[0].phase, ScriptPhase::AfterCallEnd);
    assert_console_masked(&r);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn after_call_end_runs_on_a_deadline_exceeded_end() {
    let s = grpc_server().await;
    let code = "test('code', () => expect(bru.grpc.response.statusCode).to.equal(4));";
    let opts = on().stream(StreamLimits::new().max_duration(Some(Duration::from_millis(300))));
    let r = tokio::time::timeout(
        Duration::from_secs(10),
        one(
            &s,
            "{\"text\":\"sleep\"}",
            &[("grpc:after-call-end", code)],
            opts,
        ),
    )
    .await
    .expect("the deadline ends the call");
    let status = r.grpc.as_ref().and_then(|g| g.status_name.as_deref());
    assert_eq!(status, Some("DEADLINE_EXCEEDED"), "{:?}", r.error);
    assert_eq!(tests(&r), ["after-call-end code: pass"]);
}

const LITERAL: &str = "Lit3ral-grpc-bearer-77";

/// One item with a literal (non-variable) bearer token, run with `scripts`.
async fn with_literal_bearer(s: &GrpcServer, scripts: &[(&str, &str)]) -> RequestResult {
    let auth = format!("  auth:\n    type: bearer\n    token: {LITERAL}\n");
    let top = format!("{auth}{}", hooked(scripts));
    let dir = tree(&[("g.yml", item("g", 1, &s.url(false), UNARY, &[HI], &top))]);
    let report = run_grpc(dir.path(), on(), ExecOptions::new(), CancelHandle::new()).await;
    (*report.results[0]).clone()
}

/// The hook printed the literal token from the metadata, and the row masks it.
fn assert_literal_masked(r: &RequestResult) {
    assert!(r.console[0].text.contains(LITERAL), "{:?}", r.console);
    let shown = &r.redacted_console()[0].text;
    assert!(
        !shown.contains(LITERAL) && shown.contains("[redacted]"),
        "{shown}"
    );
    assert!(
        r.hidden_values().iter().any(|v| v == LITERAL),
        "{:?}",
        r.error
    );
}

const PRINT_METADATA: &str = "console.log('leak ' + JSON.stringify(bru.grpc.request.metadata));";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_literal_bearer_a_throwing_start_hook_prints_is_masked() {
    let s = grpc_server().await;
    let code = format!("{PRINT_METADATA}\nthrow new Error('stop');");
    let r = with_literal_bearer(&s, &[("grpc:before-call-start", code.as_str())]).await;
    assert!(script_error(&r).contains("stop"));
    assert_literal_masked(&r);
    assert!(s.seen.all().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_literal_bearer_a_skipping_start_hook_prints_is_masked() {
    let s = grpc_server().await;
    let code = format!("{PRINT_METADATA}\nbru.runner.skipRequest();");
    let r = with_literal_bearer(&s, &[("grpc:before-call-start", code.as_str())]).await;
    assert_eq!(r.outcome, Outcome::Skipped);
    assert_literal_masked(&r);
    assert!(s.seen.all().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn variables_a_start_hook_set_before_throwing_are_kept() {
    let s = grpc_server().await;
    let throw = "bru.setVar('got', 'kept');\nthrow new Error('stop');";
    let check = "test('kept', () => expect(bru.getVar('got')).to.equal('kept'));";
    let dir = tree(&[
        (
            "a.yml",
            item(
                "a",
                1,
                &s.url(false),
                UNARY,
                &[HI],
                &hooked(&[("grpc:before-call-start", throw)]),
            ),
        ),
        (
            "b.yml",
            item(
                "b",
                2,
                &s.url(false),
                UNARY,
                &[HI],
                &hooked(&[("grpc:after-call-end", check)]),
            ),
        ),
    ]);
    let report = run_grpc(dir.path(), on(), ExecOptions::new(), CancelHandle::new()).await;
    assert_eq!(report.results[0].outcome, Outcome::Errored);
    assert_eq!(tests(&report.results[1]), ["after-call-end kept: pass"]);
}
