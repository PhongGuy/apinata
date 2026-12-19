//! A request that is never sent still reports the hidden characters it holds: when its OAuth 2
//! token cannot be fetched, when its host is refused and when the connect fails. An MCP item
//! reports its session's warnings once, on the first row of the session.

use crate::common::mcp::{http_block, mcp_yaml, run_items};
use crate::common::mcp_server::{McpScript, mcp_server};
use crate::common::{ROOT, bounded, write_tree};
use crate::grpc_run::{ECHO_PROTO, item as grpc_item};
use crate::oauth2_support::{CLIENT_SECRET, Fixture, client_credentials, settings};
use crate::script_support;

use apinata_core::{
    CancelHandle, Collection, ContextOptions, ExecOptions, Executor, ItemPath, McpPlan, Outcome,
    PlanOptions, RequestResult, RunError, RunOptions, TokenCache, VarContext, Warning, run,
    send_one, unsent_hidden_warnings,
};
use std::sync::Arc;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// A value no warning, error or Debug output may ever hold.
const PIN: &str = "PIN-5d1e-SECRET";

const IN_URL: &str = "hidden character U+202E in the URL";
const IN_VALUE: &str = "hidden character U+200B in the value of header \"X-Token\"";

/// A provider whose token endpoint answers 401.
async fn denying() -> MockServer {
    let s = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(401).set_body_string("{\"error\":\"invalid_client\"}"))
        .mount(&s)
        .await;
    s
}

/// A local address nothing listens on.
fn closed_port() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    format!("http://{}", listener.local_addr().expect("addr"))
}

/// A GET with a direction override in its URL, a zero-width space in `X-Token`, `more` header
/// rows and client-credentials auth against `provider`.
fn marked_request(url: &str, provider: &str, more: &str) -> String {
    format!(
        "info:\n  name: r\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"{url}/a\u{202e}b\"\n  headers:\n    - name: X-Token\n      value: \"a\u{200b}b\"\n{more}  auth:\n{}",
        client_credentials(provider, &settings(true, true))
    )
}

fn fixture(request: &str, options: ContextOptions) -> Fixture {
    Fixture::with(
        &[("opencollection.yml", ROOT), ("r.yml", request)],
        options,
        TokenCache::in_memory(),
    )
}

async fn send(fx: &Fixture, opts: &RunOptions) -> RequestResult {
    let exec = Arc::new(Executor::new(ExecOptions::new()).expect("client"));
    let path = ItemPath::new("r.yml").expect("path");
    bounded(send_one(
        path,
        fx.request("r.yml"),
        &fx.ctx,
        &exec,
        opts,
        &CancelHandle::new(),
    ))
    .await
}

fn lines(warnings: &[Warning]) -> Vec<String> {
    warnings.iter().map(ToString::to_string).collect()
}

/// Fails when any text or Debug output of `result` holds `secret`.
fn assert_absent(result: &RequestResult, secret: &str) {
    for line in lines(&result.warnings) {
        assert!(!line.contains(secret), "{line}");
    }
    let error = result.error.as_ref().map(ToString::to_string);
    assert!(!error.unwrap_or_default().contains(secret));
    assert!(!format!("{:?}", result.warnings).contains(secret));
    assert!(!format!("{result:?}").contains(secret));
}

#[tokio::test]
async fn a_refused_token_fetch_keeps_the_hidden_character_warnings() {
    let s = denying().await;
    let fx = fixture(
        &marked_request(&s.uri(), &s.uri(), ""),
        ContextOptions::new(),
    );
    let result = send(&fx, &RunOptions::new()).await;
    assert!(
        matches!(result.error, Some(RunError::OAuth2(_))),
        "{:?}",
        result.error
    );
    assert!(result.response.is_none());
    assert_eq!(lines(&result.warnings), [IN_URL, IN_VALUE]);
    assert_absent(&result, CLIENT_SECRET);
    // Only the token request went out.
    let seen = s.received_requests().await.expect("recorded");
    assert!(seen.iter().all(|r| r.url.path() == "/token"), "{seen:?}");
}

#[tokio::test]
async fn an_unreachable_token_endpoint_keeps_the_hidden_character_warnings() {
    let fx = fixture(
        &marked_request("http://127.0.0.1:9", &closed_port(), ""),
        ContextOptions::new(),
    );
    let result = send(&fx, &RunOptions::new()).await;
    assert!(
        matches!(result.error, Some(RunError::OAuth2(_))),
        "{:?}",
        result.error
    );
    assert_eq!(lines(&result.warnings), [IN_URL, IN_VALUE]);
    assert_absent(&result, CLIENT_SECRET);
}

#[tokio::test]
async fn an_unsent_request_reports_no_other_warning() {
    let s = denying().await;
    // A sent request would also say that `encodeUrl: false` is not honoured.
    let request = marked_request(&s.uri(), &s.uri(), "") + "settings:\n  encodeUrl: false\n";
    let fx = fixture(&request, ContextOptions::new());
    assert!(
        apinata_core::resolve(fx.request("r.yml"), &fx.ctx).is_err(),
        "no token is cached"
    );
    let result = send(&fx, &RunOptions::new()).await;
    assert!(matches!(result.error, Some(RunError::OAuth2(_))));
    assert_eq!(lines(&result.warnings), [IN_URL, IN_VALUE]);
}

#[tokio::test]
async fn a_failed_token_fetch_names_no_secret_in_a_warning() {
    let s = denying().await;
    // One header is named after the client secret, one after a secret variable's value, and a
    // secret variable holds the character of a third.
    let more = format!(
        "    - name: X-{CLIENT_SECRET}\n      value: \"a\u{200b}b\"\n    - name: X-Pin\n      value: \"{{{{pin}}}}\"\n    - name: \"{{{{label}}}}\"\n      value: \"c\u{200b}d\"\n"
    );
    let options = ContextOptions::new()
        .sensitive_env_var("pin", format!("{PIN}\u{200b}"))
        .sensitive_env_var("label", format!("X-{PIN}"));
    let fx = fixture(&marked_request(&s.uri(), &s.uri(), &more), options);
    let result = send(&fx, &RunOptions::new()).await;
    assert!(matches!(result.error, Some(RunError::OAuth2(_))));
    assert_eq!(
        lines(&result.warnings),
        [
            IN_URL,
            IN_VALUE,
            "hidden character U+200B in the value of a header whose name holds a secret",
            "hidden character U+200B in the value of header \"X-Pin\", from variable \"pin\"",
            "hidden character U+200B in the value of header \"{{label}}\"",
        ]
    );
    assert_absent(&result, CLIENT_SECRET);
    assert_absent(&result, PIN);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_header_a_script_named_after_a_secret_is_not_named_when_the_token_fetch_fails() {
    let s = denying().await;
    // The script reads the secret, so only what the script read can keep it out of the label.
    let code = "req.setHeader(\"X-\" + bru.getEnvVar(\"pin\"), \"c\\u200bd\");";
    let request = marked_request(&s.uri(), &s.uri(), "")
        + "runtime:\n  scripts:\n"
        + &script_support::script("before-request", code);
    let options = ContextOptions::new().sensitive_env_var("pin", PIN);
    let fx = fixture(&request, options);
    let result = send(&fx, &script_support::on()).await;
    assert!(
        matches!(result.error, Some(RunError::OAuth2(_))),
        "{:?}",
        result.error
    );
    assert_eq!(
        lines(&result.warnings),
        [
            IN_URL,
            IN_VALUE,
            "hidden character U+200B in the value of a header whose name holds a secret",
        ]
    );
    assert_absent(&result, PIN);
    assert_absent(&result, CLIENT_SECRET);
}

#[tokio::test]
async fn a_token_fetch_that_fails_on_an_undefined_variable_reports_no_warning() {
    let s = denying().await;
    let request = marked_request(&s.uri(), &s.uri(), "").replace(
        &format!("clientSecret: {CLIENT_SECRET}"),
        "clientSecret: \"{{nowhere}}\"",
    );
    let fx = fixture(&request, ContextOptions::new());
    let result = send(&fx, &RunOptions::new()).await;
    assert!(result.error.is_some());
    assert_eq!(result.warnings, []);
}

#[tokio::test]
async fn the_public_helper_reports_what_the_failed_send_does() {
    let s = denying().await;
    let fx = fixture(
        &marked_request(&s.uri(), &s.uri(), ""),
        ContextOptions::new(),
    );
    let found = unsent_hidden_warnings(fx.request("r.yml"), &fx.ctx);
    assert_eq!(lines(&found), [IN_URL, IN_VALUE]);
    assert!(!format!("{found:?}").contains(CLIENT_SECRET));
    // A request that cannot be resolved at all reports nothing.
    let broken = marked_request("{{nowhere}}", &s.uri(), "");
    let fx = fixture(&broken, ContextOptions::new());
    assert_eq!(unsent_hidden_warnings(fx.request("r.yml"), &fx.ctx), []);
}

/// A GET to `url` with the two marked places and no auth.
fn plain_request(url: &str) -> String {
    format!(
        "info:\n  name: r\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"{url}/a\u{202e}b\"\n  headers:\n    - name: X-Token\n      value: \"a\u{200b}b\"\n"
    )
}

#[tokio::test]
async fn a_refused_host_keeps_the_warnings() {
    let fx = fixture(&plain_request("http://127.0.0.1:9"), ContextOptions::new());
    let opts = RunOptions::new().guard(Arc::new(|_| Some("not this host".to_owned())));
    let result = send(&fx, &opts).await;
    assert!(
        matches!(result.error, Some(RunError::Refused { .. })),
        "{:?}",
        result.error
    );
    assert_eq!(lines(&result.warnings), [IN_URL, IN_VALUE]);
}

#[tokio::test]
async fn a_failed_connect_keeps_the_warnings() {
    let fx = fixture(&plain_request(&closed_port()), ContextOptions::new());
    let result = send(&fx, &RunOptions::new()).await;
    assert!(
        matches!(result.error, Some(RunError::Exec(_))),
        "{:?}",
        result.error
    );
    assert!(result.response.is_none());
    assert_eq!(lines(&result.warnings), [IN_URL, IN_VALUE]);
}

const IN_KEY: &str = "hidden character U+200B in the value of header \"X-Key\"";

/// An `X-Key` row with a zero-width space, under a kind's block as `name`.
fn key_row(name: &str) -> String {
    format!("  {name}:\n    - name: X-Key\n      value: \"a\u{200b}b\"\n")
}

/// Client-credentials auth under a kind's block, against `provider`.
fn auth_rows(provider: &str) -> String {
    format!(
        "  auth:\n{}",
        client_credentials(provider, &settings(true, true))
    )
}

#[tokio::test]
async fn an_mcp_item_whose_token_fetch_fails_keeps_the_warning_on_its_first_row() {
    let s = denying().await;
    let block = http_block("http://127.0.0.1:9/mcp") + &key_row("headers") + &auth_rows(&s.uri());
    let calls = [("one", "add", "{}"), ("two", "add", "{}")];
    let plan = PlanOptions::new().mcp(McpPlan::new());
    let report = run_items(
        &[("m.yml", mcp_yaml("m", 1, &block, &calls, ""))],
        &plan,
        RunOptions::new(),
        ContextOptions::new(),
        ExecOptions::new(),
        CancelHandle::new(),
    )
    .await;
    let rows = report.results;
    assert_eq!(rows.len(), 2);
    for row in &rows {
        assert!(
            matches!(row.error, Some(RunError::OAuth2(_))),
            "{:?}",
            row.error
        );
        assert_absent(row, CLIENT_SECRET);
    }
    assert_eq!(lines(&rows[0].warnings), [IN_KEY]);
    assert_eq!(rows[1].warnings, []);
}

#[tokio::test]
async fn a_grpc_item_whose_token_fetch_fails_keeps_the_warning() {
    let s = denying().await;
    let top = auth_rows(&s.uri());
    let yaml = grpc_item(
        "g",
        1,
        "http://127.0.0.1:9",
        "/echo.Echo/Unary",
        &["{\"text\":\"hi\"}"],
        &top,
    )
    .replace("  message:\n", &(key_row("metadata") + "  message:\n"));
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("echo.proto", ECHO_PROTO),
        ("g.yml", &yaml),
    ]);
    let c = Collection::open(dir.path()).expect("opens");
    assert!(c.load_errors().is_empty(), "{:?}", c.load_errors());
    let ctx = VarContext::new(&c, ContextOptions::new()).expect("context");
    let plan = c
        .plan_with(dir.path(), &PlanOptions::new().grpc(true))
        .expect("plan");
    let exec = Arc::new(Executor::new(ExecOptions::new()).expect("client"));
    let report = bounded(run(
        plan,
        ctx,
        exec,
        RunOptions::new(),
        CancelHandle::new(),
        Box::new(|_| {}),
    ))
    .await;
    assert_eq!(report.results.len(), 1);
    let row = &report.results[0];
    assert!(
        matches!(row.error, Some(RunError::OAuth2(_))),
        "{:?}",
        row.error
    );
    assert_eq!(lines(&row.warnings), [IN_KEY]);
    assert_absent(row, CLIENT_SECRET);
}

/// Runs an MCP item of three saved calls with a marked `X-Key` header.
async fn three_calls(url: &str) -> Vec<Arc<RequestResult>> {
    let block = http_block(url) + &key_row("headers");
    let calls = [
        ("one", "add", r#"{"a": 1, "b": 2}"#),
        ("two", "add", r#"{"a": 2, "b": 2}"#),
        ("three", "add", r#"{"a": 3, "b": 2}"#),
    ];
    let plan = PlanOptions::new().mcp(McpPlan::new());
    let report = run_items(
        &[("m.yml", mcp_yaml("m", 1, &block, &calls, ""))],
        &plan,
        RunOptions::new(),
        ContextOptions::new(),
        ExecOptions::new(),
        CancelHandle::new(),
    )
    .await;
    report.results
}

#[tokio::test]
async fn an_mcp_item_of_three_calls_reports_its_session_warning_once() {
    let server = mcp_server(McpScript::default()).await;
    let rows = three_calls(&server.url).await;
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].outcome, Outcome::Passed, "{:?}", rows[0].error);
    assert_eq!(lines(&rows[0].warnings), [IN_KEY]);
    assert_eq!(rows[1].warnings, []);
    assert_eq!(rows[2].warnings, []);
}

#[tokio::test]
async fn an_mcp_item_that_cannot_connect_reports_its_session_warning_once() {
    let rows = three_calls(&format!("{}/mcp", closed_port())).await;
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().all(|row| row.error.is_some()));
    assert_eq!(lines(&rows[0].warnings), [IN_KEY]);
    assert_eq!(rows[1].warnings, []);
    assert_eq!(rows[2].warnings, []);
}
