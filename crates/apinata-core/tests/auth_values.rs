//! `RequestResult::auth_values`: the credentials a kept copy hides, which no live view, report
//! or `redact` call learns about.

use crate::common::{ROOT, bounded};
use crate::script_support::{on, script, send_full, write_tree};

use apinata_core::{
    ContextOptions, ExecOptions, RequestResult, ResponseDetail, ResultsReport, RunOptions,
};
use std::sync::Arc;
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

const TOKEN: &str = "literal-token";
const CAPTURE: &str = "runtime:\n  actions:\n    - type: set-variable\n      phase: after-response\n      selector:\n        expression: res.body.tok\n        method: jsonq\n      variable:\n        name: tok\n        scope: runtime\n";

/// Answers with a new `tok` and the `Authorization` header it got.
async fn echo() -> MockServer {
    let s = MockServer::start().await;
    let answer = |req: &Request| {
        let auth = req.headers.get("authorization");
        let auth = auth.map_or("none", |v| v.to_str().unwrap_or("binary"));
        ResponseTemplate::new(200)
            .set_body_json(serde_json::json!({"tok": "second-token", "saw": auth}))
    };
    Mock::given(any()).respond_with(answer).mount(&s).await;
    s
}

/// Sends a GET of `url` named after `TOKEN`, with `auth` under `auth:` and `extra` after it,
/// `tok` starting as `first-token`.
async fn sent(url: &str, auth: &str, extra: &str, opts: RunOptions) -> RequestResult {
    let file = format!(
        "info:\n  name: uses {TOKEN}\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"{url}\"\n  auth:\n{auth}{extra}"
    );
    let dir = write_tree(&[("opencollection.yml", ROOT), ("r.yml", &file)]);
    let vars = apinata_core::RuntimeVars::new();
    vars.set_text("tok", "first-token");
    let ctx = ContextOptions::new().runtime_vars(vars);
    let (result, _) = bounded(send_full(
        dir.path(),
        "r.yml",
        opts,
        ctx,
        ExecOptions::new(),
    ))
    .await;
    result
}

fn bearer(token: &str) -> String {
    format!("    type: bearer\n    token: \"{token}\"\n")
}

fn holds(result: &RequestResult, value: &str) -> bool {
    result.auth_values().iter().any(|v| v == value)
}

#[tokio::test]
async fn each_static_auth_lists_its_credentials_once() {
    let s = echo().await;
    let cases: [(&str, &[&str]); 5] = [
        (
            "    type: basic\n    username: user\n    password: pass-word\n",
            &["Basic dXNlcjpwYXNzLXdvcmQ=", "pass-word"],
        ),
        (
            "    type: bearer\n    token: literal-token\n",
            &["Bearer literal-token", "literal-token"],
        ),
        (
            "    type: apikey\n    key: X-Key\n    value: key-value\n    placement: header\n",
            &["key-value"],
        ),
        (
            "    type: apikey\n    key: k\n    value: key value\n    placement: query\n",
            &["key value"],
        ),
        (
            "    type: awsv4\n    accessKeyId: AKID\n    secretAccessKey: aws-secret\n    sessionToken: aws-session\n    service: s3\n    region: eu-west-1\n",
            &["aws-secret", "aws-session"],
        ),
    ];
    for (auth, expected) in cases {
        let result = sent(&s.uri(), auth, "", RunOptions::new()).await;
        assert_eq!(result.auth_values(), expected, "{auth}");
    }
}

// A short value or a digest password would match inside unrelated text and shred a kept body.
#[tokio::test]
async fn a_short_credential_and_a_digest_password_are_not_listed() {
    let s = echo().await;
    let short = "    type: apikey\n    key: X-Key\n    value: abc\n    placement: header\n";
    let digest = "    type: digest\n    username: u\n    password: test\n";
    for auth in [short, digest] {
        let result = sent(&s.uri(), auth, "", RunOptions::new()).await;
        assert!(result.response.is_some());
        assert!(result.auth_values().is_empty(), "{auth}");
    }
}

#[tokio::test]
async fn a_captured_token_is_listed_beside_the_one_it_replaced() {
    let s = echo().await;
    let result = sent(&s.uri(), &bearer("{{tok}}"), CAPTURE, RunOptions::new()).await;
    assert!(holds(&result, "first-token"));
    assert!(holds(&result, "second-token"));
}

#[tokio::test]
async fn a_token_a_script_replaced_is_listed_beside_the_one_sent() {
    let s = echo().await;
    let code = "req.setHeader('Authorization', 'Bearer scripted-token');";
    let extra = format!("runtime:\n  scripts:\n{}", script("before-request", code));
    let result = sent(&s.uri(), &bearer(TOKEN), &extra, on()).await;
    assert!(holds(&result, TOKEN));
    assert!(holds(&result, "scripted-token"));
}

#[tokio::test]
async fn a_send_that_ends_before_resolving_lists_the_files_credentials() {
    let extra = format!(
        "runtime:\n  scripts:\n{}",
        script("before-request", "throw new Error('stop');")
    );
    let result = sent("http://127.0.0.1:1", &bearer(TOKEN), &extra, on()).await;
    assert!(result.response.is_none());
    assert!(holds(&result, TOKEN));
}

#[tokio::test]
async fn a_field_that_does_not_resolve_leaves_the_others_listed() {
    let auth = "    type: basic\n    username: \"{{unset}}\"\n    password: pass-word\n";
    let result = sent("http://127.0.0.1:1", auth, "", RunOptions::new()).await;
    assert_eq!(result.auth_values(), ["pass-word"]);
}

#[tokio::test]
async fn a_guard_refusal_and_a_failed_send_list_the_credentials_used() {
    let refusing = RunOptions::new().guard(Arc::new(|_| Some("no".to_owned())));
    for opts in [refusing, RunOptions::new()] {
        let result = sent("http://127.0.0.1:1", &bearer("{{tok}}"), "", opts).await;
        assert!(result.response.is_none());
        assert!(holds(&result, "first-token"));
    }
}

// Only a kept copy hides a literal credential: everything shown live stays as the person typed
// it or the server sent it.
#[tokio::test]
async fn nothing_shown_live_or_reported_hides_or_adds_a_literal_credential() {
    let s = echo().await;
    let result = sent(&s.uri(), &bearer(TOKEN), "", RunOptions::new()).await;
    assert!(result.hidden_values().iter().all(|v| !v.contains(TOKEN)));
    assert_eq!(result.redact(TOKEN), TOKEN);
    assert!(result.hidden_spans(TOKEN.as_bytes()).is_empty());
    let report =
        ResultsReport::new([], [&result]).with_responses([&result], &ResponseDetail::new());
    let json = report.to_json();
    assert!(json.contains(&format!("uses {TOKEN}")), "{json}");
    assert!(json.contains(&format!("Bearer {TOKEN}")), "{json}");
    assert!(!json.contains("auth_values"), "{json}");
    let html = report.to_html("now");
    assert!(html.contains(&format!("uses {TOKEN}")));
    assert!(!html.contains("auth_values"));
}

#[tokio::test]
async fn debug_masks_the_credentials_and_shows_their_count() {
    let s = echo().await;
    let result = sent(&s.uri(), &bearer(TOKEN), "", RunOptions::new()).await;
    let shown = format!("{result:?}");
    assert!(!shown.contains(TOKEN), "{shown}");
    assert!(shown.contains("uses [redacted]"), "{shown}");
    assert!(shown.contains("auth_values: 2"), "{shown}");
}

// The secrets are read around every send, so reading them must not be a second send.
#[tokio::test]
async fn reading_the_secrets_fetches_no_token_and_repeats_no_warning() {
    let s = MockServer::start().await;
    let token = serde_json::json!({"access_token": "issued-token", "token_type": "Bearer"});
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200).set_body_json(token))
        .mount(&s)
        .await;
    let auth = format!(
        "    type: oauth2\n    flow: client_credentials\n    accessTokenUrl: \"{}/token\"\n    credentials:\n      clientId: app\n      clientSecret: client-secret\n    settings:\n      autoFetchToken: true\n",
        s.uri()
    );
    let result = sent(&s.uri(), &auth, "", RunOptions::new()).await;
    assert!(holds(&result, "client-secret") && holds(&result, "issued-token"));
    assert_eq!(s.received_requests().await.unwrap_or_default().len(), 2);

    let unsigned = "    type: awsv4\n    accessKeyId: AKID\n    secretAccessKey: aws-secret\n    service: \"\"\n    region: \"\"\n    profileName: missing\n";
    let result = sent(&s.uri(), unsigned, "", RunOptions::new()).await;
    let shown: Vec<String> = result.warnings.iter().map(ToString::to_string).collect();
    assert_eq!(shown.len(), 2, "{shown:?}");
}

#[tokio::test]
async fn an_undefined_variable_the_send_does_not_need_changes_nothing() {
    let s = echo().await;
    let root = format!(
        "{ROOT}config:\n  clientCertificates:\n    - domain: other.test\n      type: pem\n      certificateFilePath: c.pem\n      privateKeyFilePath: c.key\n      passphrase: \"{{{{unset}}}}\"\n"
    );
    let file = format!(
        "info:\n  name: r\n  type: http\nhttp:\n  method: GET\n  url: \"{}\"\n",
        s.uri()
    );
    let dir = write_tree(&[("opencollection.yml", &root), ("r.yml", &file)]);
    let (ctx, exec) = (ContextOptions::new(), ExecOptions::new());
    let (result, _) = bounded(send_full(dir.path(), "r.yml", RunOptions::new(), ctx, exec)).await;
    assert!(result.response.is_some(), "{:?}", result.error);
    assert!(result.warnings.is_empty(), "{:?}", result.warnings);
}
