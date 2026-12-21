//! What a request run through `bru.runRequest` hid stays hidden in the calling script: its
//! console, the session log and the variables it copies the nested result into.

use crate::oauth2_support;
use crate::script_support;
use crate::session_log_support;

use apinata_core::{
    CancelHandle, ContextOptions, ExecOptions, Executor, ItemPath, RequestResult, SessionLog,
    TokenCache, send_one,
};
use oauth2_support::{Fixture, ROOT, TOKEN, on_grant, request, token_response};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use script_support::{console, on, script, scripted};
use serde_json::json;
use session_log_support::{assert_absent, lines};
use std::sync::Arc;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const FOLDER_SECRET: &str = "fold-9e3a-SECRET";

/// The caller's before-request script: runs `nested`, prints its URL and copies it to `u`.
fn caller(server: &MockServer, nested: &str, more: &str) -> String {
    let code = format!(
        "const r = await bru.runRequest('{nested}');\nconsole.log('url ' + r.url);\nbru.setVar('u', r.url);\n{more}"
    );
    scripted(
        "R",
        &format!("{}/main", server.uri()),
        &script("before-request", &code),
        "",
    )
}

/// Sends `r.yml` of `f` with scripts on and a session log.
async fn send_caller(f: &Fixture, log: &SessionLog) -> RequestResult {
    let exec =
        Arc::new(Executor::new(ExecOptions::new().session_log(log.clone())).expect("client"));
    let rel = "r.yml";
    let request = f.request(rel).clone();
    let path = ItemPath::new(rel).expect("item path");
    send_one(path, &request, &f.ctx, &exec, &on(), &CancelHandle::new()).await
}

async fn ok(server: &MockServer, at: &str) {
    Mock::given(path(at))
        .respond_with(ResponseTemplate::new(200))
        .mount(server)
        .await;
}

/// Whether the variable views treat runtime variable `name` as secret.
fn secret_var(f: &Fixture, name: &str) -> bool {
    let info = f.ctx.variables(f.request("r.yml")).get(name);
    info.expect("the script set it").is_secret()
}

/// Asserts the caller saw `secret` nowhere: its console, the log, and the copy in `u`.
fn assert_hidden_from_caller(f: &Fixture, result: &RequestResult, log: &SessionLog, secret: &str) {
    assert!(result.error.is_none(), "{:?}", result.error);
    // A shell prints the console through the result's mask, as the console dock does.
    let shown: Vec<String> = console(result).iter().map(|l| result.redact(l)).collect();
    assert!(shown.iter().any(|l| l.starts_with("log:url ")), "{shown:?}");
    let encoded = utf8_percent_encode(secret, NON_ALPHANUMERIC).to_string();
    for form in [secret.to_owned(), encoded] {
        let form = form.to_ascii_lowercase();
        assert!(
            !shown.join("\n").to_ascii_lowercase().contains(&form),
            "{shown:?}"
        );
    }
    let logged: Vec<String> = lines(log).iter().map(|l| l.text.clone()).collect();
    assert!(
        logged.iter().any(|l| l.contains("[redacted]")),
        "{logged:?}"
    );
    assert_absent(log, secret);
    assert!(secret_var(f, "u"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_oauth2_query_token_of_a_nested_request_is_hidden_from_the_caller() {
    let s = MockServer::start().await;
    on_grant(&s, "client_credentials", token_response(json!({})), 1).await;
    // The nested request still carries the real token on the wire.
    Mock::given(method("GET"))
        .and(path("/a"))
        .and(query_param("access", TOKEN))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&s)
        .await;
    ok(&s, "/main").await;
    let auth = format!(
        "    type: oauth2\n    flow: client_credentials\n    accessTokenUrl: \"{}/token\"\n    credentials:\n      clientId: app\n    scope: read\n    tokenConfig:\n      id: main\n      placement:\n        query: access\n",
        s.uri()
    );
    let f = Fixture::with(
        &[
            ("opencollection.yml", ROOT),
            ("a.yml", &request("A", 2, &format!("{}/a", s.uri()), &auth)),
            ("r.yml", &caller(&s, "a", "")),
        ],
        ContextOptions::new(),
        TokenCache::in_memory(),
    );
    let log = SessionLog::new();
    let result = send_caller(&f, &log).await;
    assert_hidden_from_caller(&f, &result, &log, TOKEN);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_folder_secret_of_a_nested_request_is_hidden_from_the_caller() {
    let s = MockServer::start().await;
    Mock::given(path("/f/a"))
        .and(query_param("k", FOLDER_SECRET))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&s)
        .await;
    ok(&s, "/main").await;
    // The folder passes an environment secret on under a name of its own, which only the
    // nested request uses.
    let folder = "info:\n  name: f\n  type: folder\nrequest:\n  variables:\n    - name: ph\n      value: \"{{sec}}\"\n";
    let nested = format!(
        "info:\n  name: A\n  type: http\n  seq: 2\nhttp:\n  method: GET\n  url: \"{}/f/a?k={{{{ph}}}}\"\n",
        s.uri()
    );
    let f = Fixture::with(
        &[
            ("opencollection.yml", ROOT),
            ("f/folder.yml", folder),
            ("f/a.yml", &nested),
            ("r.yml", &caller(&s, "f/a", "")),
        ],
        ContextOptions::new().sensitive_env_var("sec", FOLDER_SECRET),
        TokenCache::in_memory(),
    );
    let log = SessionLog::new();
    let result = send_caller(&f, &log).await;
    assert_hidden_from_caller(&f, &result, &log, FOLDER_SECRET);
}

/// A nested request to `/a` signed with OAuth 1.0 in its query, `consumer_secret` its secret.
fn oauth1_nested(server: &MockServer, consumer_secret: &str) -> String {
    format!(
        "info:\n  name: A\n  type: http\n  seq: 2\nhttp:\n  method: GET\n  url: \"{}/a\"\n  auth:\n    type: oauth1\n    consumerKey: ck\n    consumerSecret: {consumer_secret}\n    accessToken: tk\n    accessTokenSecret: ts-oauth-7713\n    signatureMethod: HMAC-SHA1\n    placement: query\n",
        server.uri()
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_signature_a_nested_request_derived_is_hidden_from_the_caller() {
    let s = MockServer::start().await;
    ok(&s, "/a").await;
    ok(&s, "/main").await;
    // The caller copies the URL decoded, so the copy holds the signature as it was computed.
    let more = "bru.setVar('u', decodeURIComponent(r.url));";
    let f = Fixture::with(
        &[
            ("opencollection.yml", ROOT),
            ("a.yml", &oauth1_nested(&s, "cs-oauth-3391")),
            ("r.yml", &caller(&s, "a", more)),
        ],
        ContextOptions::new(),
        TokenCache::in_memory(),
    );
    let log = SessionLog::new();
    let result = send_caller(&f, &log).await;
    let received = s.received_requests().await.expect("recording");
    let signature = (received.iter())
        .filter(|r| r.url.path() == "/a")
        .flat_map(|r| r.url.query_pairs())
        .find_map(|(k, v)| (k == "oauth_signature").then(|| v.into_owned()))
        .expect("the nested request was signed");
    assert_hidden_from_caller(&f, &result, &log, &signature);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_short_secret_of_a_nested_request_masks_no_ordinary_caller_text() {
    let s = MockServer::start().await;
    ok(&s, "/a").await;
    ok(&s, "/main").await;
    // The nested request signs with a two-letter secret; ordinary caller text that holds
    // those letters must stay readable, and a variable holding it must not turn secret.
    let more = "console.log('quiz qz done');\nbru.setVar('v', 'quiz qz done');";
    let f = Fixture::with(
        &[
            ("opencollection.yml", ROOT),
            ("a.yml", &oauth1_nested(&s, "qz")),
            ("r.yml", &caller(&s, "a", more)),
        ],
        ContextOptions::new(),
        TokenCache::in_memory(),
    );
    let log = SessionLog::new();
    let result = send_caller(&f, &log).await;
    assert!(result.error.is_none(), "{:?}", result.error);
    let shown: Vec<String> = console(&result).iter().map(|l| result.redact(l)).collect();
    assert!(shown.contains(&"log:quiz qz done".to_owned()), "{shown:?}");
    assert!(!secret_var(&f, "v"));
}
