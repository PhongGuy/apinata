//! The fields of an OAuth 2 token request and the arguments of an MCP tool call report the
//! hidden characters they hold, on a sent request, on one whose token is missing and on the
//! call's row, without ever naming a secret.

use crate::common::mcp::{McpItem, calls_yaml, mcp_exec, mcp_item, mcp_yaml, run_items};
use crate::common::mcp_server::{McpScript, mcp_server};
use crate::common::{ROOT, bounded};
use crate::oauth2_support::{CLIENT_SECRET, Fixture, token_response};

use apinata_core::{
    CancelHandle, ContextOptions, ExecOptions, Executor, ItemPath, McpAnswered, McpCallResult,
    McpContent, McpPlan, PlanOptions, RequestResult, RunError, RunOptions, TokenCache, Warning,
    check_mcp_call, mcp_call, send_one,
};
use std::sync::Arc;
use std::time::Duration;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// A value no warning, error or Debug output may ever hold.
const PIN: &str = "PIN-5d1e-SECRET";

const IN_CLIENT_ID: &str =
    "hidden character U+200B in the client id of OAuth 2, from variable \"cid\"";

/// A provider whose token endpoint answers `status`, serving `/r` with 200.
async fn provider(status: u16) -> MockServer {
    let s = MockServer::start().await;
    let token = match status {
        200 => token_response(serde_json::json!({})),
        _ => ResponseTemplate::new(status).set_body_string("{\"error\":\"invalid_client\"}"),
    };
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(token)
        .mount(&s)
        .await;
    Mock::given(method("GET"))
        .and(path("/r"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&s)
        .await;
    s
}

/// A GET of `/r` on `server` with client-credentials auth whose client id and secret are as
/// given, auto-fetching its token; `extra` lines go under the auth block.
fn request(server: &str, client_id: &str, secret: &str, extra: &str) -> String {
    format!(
        "info:\n  name: r\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"{server}/r\"\n  auth:\n    type: oauth2\n    flow: client_credentials\n    accessTokenUrl: \"{server}/token\"\n    credentials:\n      clientId: \"{client_id}\"\n      clientSecret: \"{secret}\"\n      placement: body\n    scope: read\n    tokenConfig:\n      id: main\n      placement:\n        header: Bearer\n    settings:\n      autoFetchToken: true\n      autoRefreshToken: true\n{extra}"
    )
}

fn fixture(request: &str, options: ContextOptions) -> Fixture {
    Fixture::with(
        &[("opencollection.yml", ROOT), ("r.yml", request)],
        options,
        TokenCache::in_memory(),
    )
}

async fn send(fx: &Fixture) -> RequestResult {
    let exec = Arc::new(Executor::new(ExecOptions::new()).expect("client"));
    let path = ItemPath::new("r.yml").expect("path");
    bounded(send_one(
        path,
        fx.request("r.yml"),
        &fx.ctx,
        &exec,
        &RunOptions::new(),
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
    assert!(!format!("{result:?}").contains(secret));
}

#[tokio::test]
async fn a_client_id_with_a_hidden_character_warns_on_a_sent_request() {
    let s = provider(200).await;
    let options = ContextOptions::new().env_var("cid", "app\u{200b}");
    let fx = fixture(&request(&s.uri(), "{{cid}}", CLIENT_SECRET, ""), options);
    let result = send(&fx).await;
    assert!(result.error.is_none(), "{:?}", result.error);
    assert!(result.response.is_some());
    assert_eq!(lines(&result.warnings), [IN_CLIENT_ID]);
    assert_absent(&result, CLIENT_SECRET);
}

#[tokio::test]
async fn a_client_id_with_a_hidden_character_warns_when_no_token_comes() {
    let s = provider(401).await;
    let options = ContextOptions::new().env_var("cid", "app\u{200b}");
    let fx = fixture(&request(&s.uri(), "{{cid}}", CLIENT_SECRET, ""), options);
    let result = send(&fx).await;
    assert!(
        matches!(result.error, Some(RunError::OAuth2(_))),
        "{:?}",
        result.error
    );
    assert_eq!(lines(&result.warnings), [IN_CLIENT_ID]);
    assert_absent(&result, CLIENT_SECRET);
}

#[tokio::test]
async fn a_client_secret_is_named_by_its_field_only() {
    let s = provider(401).await;
    let options = ContextOptions::new().sensitive_env_var("cs", format!("{PIN}\u{200b}"));
    let fx = fixture(&request(&s.uri(), "app", "{{cs}}", ""), options);
    let result = send(&fx).await;
    assert_eq!(
        lines(&result.warnings),
        ["hidden character U+200B in the client secret of OAuth 2, from variable \"cs\""]
    );
    assert_absent(&result, PIN);
}

/// Additional parameters of the token request, each (name, value) as written.
fn params(rows: &[(&str, &str)]) -> String {
    let mut text = String::from("    additionalParameters:\n      accessTokenRequest:\n");
    for (name, value) in rows {
        text.push_str(&format!(
            "        - name: \"{name}\"\n          placement: body\n          value: \"{value}\"\n"
        ));
    }
    text
}

#[tokio::test]
async fn a_parameter_is_named_unless_its_name_holds_a_secret() {
    let s = provider(401).await;
    let options = ContextOptions::new()
        .env_var("aud", "api\u{202e}")
        .sensitive_env_var("pin", format!("{PIN}\u{200b}"));
    let rows = params(&[("audience", "{{aud}}"), ("{{pin}}", "x")]);
    let fx = fixture(&request(&s.uri(), "app", CLIENT_SECRET, &rows), options);
    let result = send(&fx).await;
    assert_eq!(
        lines(&result.warnings),
        [
            "hidden character U+202E in the value of OAuth 2 parameter \"audience\", from variable \"aud\"",
            "hidden character U+200B in the name of an OAuth 2 parameter whose name holds a secret, from variable \"pin\"",
        ]
    );
    assert_absent(&result, PIN);
}

#[tokio::test]
async fn a_variable_named_after_a_secret_is_not_named() {
    let s = provider(401).await;
    let named = format!("v{PIN}");
    let options = ContextOptions::new()
        .sensitive_env_var("pin", PIN)
        .env_var(named.clone(), "read\u{200b}");
    let rows = params(&[("pin", "{{pin}}")]);
    let fx = fixture(
        &request(&s.uri(), "app", CLIENT_SECRET, &rows)
            .replace("scope: read", &format!("scope: \"{{{{{named}}}}}\"")),
        options,
    );
    let result = send(&fx).await;
    assert_eq!(
        lines(&result.warnings),
        ["hidden character U+200B in the scope of OAuth 2"]
    );
    assert_absent(&result, PIN);
}

const IN_ARGS: &str = "hidden character U+202E in the tool arguments, from variable \"note\"";

/// Saved calls to `add` whose arguments carry `note` from a variable.
const NOTED: &str = r#"{"a": 1, "b": 2, "note": "x{{note}}"}"#;

async fn run_noted(note: &str) -> Vec<Arc<RequestResult>> {
    let server = mcp_server(McpScript::default()).await;
    let block = format!("mcp:\n  transport: http\n  url: \"{}\"\n", server.url);
    let plan = PlanOptions::new().mcp(McpPlan::new());
    let report = run_items(
        &[(
            "m.yml",
            mcp_yaml("m", 1, &block, &[("one", "add", NOTED)], ""),
        )],
        &plan,
        RunOptions::new(),
        ContextOptions::new().env_var("note", note),
        ExecOptions::new(),
        CancelHandle::new(),
    )
    .await;
    report.results
}

#[tokio::test]
async fn a_direction_override_in_tool_arguments_warns_on_the_run_row() {
    let rows = run_noted("\u{202e}").await;
    assert_eq!(rows.len(), 1);
    assert!(rows[0].error.is_none(), "{:?}", rows[0].error);
    assert_eq!(lines(&rows[0].warnings), [IN_ARGS]);
}

#[tokio::test]
async fn a_zero_width_space_in_tool_arguments_does_not_warn() {
    let rows = run_noted("\u{200b}").await;
    assert_eq!(rows.len(), 1);
    assert!(rows[0].error.is_none(), "{:?}", rows[0].error);
    assert_eq!(rows[0].warnings, []);
}

fn noted_item(note: &str) -> McpItem {
    let under = format!(
        "  url: \"http://127.0.0.1:1/mcp\"\n{}",
        calls_yaml(&[("one", "add", NOTED)])
    );
    mcp_item(
        ROOT,
        "http",
        &under,
        "",
        ContextOptions::new().env_var("note", note),
    )
}

async fn check_noted(item: &McpItem) -> RequestResult {
    let outgoing = mcp_call(&item.file, &item.ctx, 0).expect("resolves");
    let three = McpCallResult::new(
        false,
        vec![McpContent::Text {
            text: "3".to_owned(),
        }],
        None,
    );
    let answered = McpAnswered::new(outgoing, three, Duration::from_millis(4)).saved_call(Some(0));
    check_mcp_call(
        ItemPath::new("m.yml").expect("item path"),
        &item.file,
        answered,
        &item.ctx,
        &Arc::new(mcp_exec()),
        &RunOptions::new(),
        &CancelHandle::new(),
    )
    .await
}

#[tokio::test]
async fn a_direction_override_in_tool_arguments_warns_on_a_checked_call() {
    let result = check_noted(&noted_item("\u{202e}")).await;
    assert_eq!(lines(&result.warnings), [IN_ARGS]);
}

#[tokio::test]
async fn a_zero_width_space_in_tool_arguments_does_not_warn_on_a_checked_call() {
    let result = check_noted(&noted_item("\u{200b}")).await;
    assert_eq!(result.warnings, []);
}

#[tokio::test]
async fn a_token_url_with_no_refresh_url_warns_once() {
    let s = provider(401).await;
    let options = ContextOptions::new().env_var("tail", "\u{200b}");
    let fx = fixture(
        &request(&s.uri(), "app", CLIENT_SECRET, "").replace("/token\"", "/token{{tail}}\""),
        options,
    );
    let result = send(&fx).await;
    assert_eq!(
        lines(&result.warnings),
        ["hidden character U+200B in the token URL of OAuth 2, from variable \"tail\""]
    );
}

#[tokio::test]
async fn a_password_is_named_by_its_field_only() {
    let s = provider(401).await;
    let options = ContextOptions::new()
        .env_var("user", "me\u{200b}")
        .sensitive_env_var("pw", format!("{PIN}\u{2060}"));
    let auth = request(&s.uri(), "app", CLIENT_SECRET, "").replace(
        "flow: client_credentials\n",
        "flow: resource_owner_password_credentials\n    resourceOwner:\n      username: \"{{user}}\"\n      password: \"{{pw}}\"\n",
    );
    let fx = fixture(&auth, options);
    let result = send(&fx).await;
    assert_eq!(
        lines(&result.warnings),
        [
            "hidden character U+200B in the username of OAuth 2, from variable \"user\"",
            "hidden character U+2060 in the password of OAuth 2, from variable \"pw\"",
        ]
    );
    assert_absent(&result, PIN);
}

#[tokio::test]
async fn a_parameter_of_the_authorization_request_is_named_as_the_browsers() {
    let s = provider(401).await;
    let options = ContextOptions::new().env_var("aud", "api\u{202e}");
    let auth = request(&s.uri(), "app", CLIENT_SECRET, "").replace(
        "flow: client_credentials\n",
        &format!(
            "flow: authorization_code\n    authorizationUrl: \"{}/authorize\"\n",
            s.uri()
        ),
    ) + "    additionalParameters:\n      authorizationRequest:\n        - name: audience\n          placement: query\n          value: \"{{aud}}\"\n";
    let fx = fixture(&auth, options);
    let result = send(&fx).await;
    assert!(result.error.is_some());
    assert_eq!(
        lines(&result.warnings),
        [
            "hidden character U+202E in the value of OAuth 2 authorization parameter \"audience\", from variable \"aud\""
        ]
    );
}
