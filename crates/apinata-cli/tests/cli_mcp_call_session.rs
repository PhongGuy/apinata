//! `apinata mcp-call` as one core session: the before-connect and after-close scripts, the
//! OAuth 2.0 token fetch, calls that resolve as they run and the tool-listed check.

use serde_json::Value;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::common::mcp_peer::{collection, http_block, http_peer, item, mcp_call, stdio_block};
use crate::common::{ROOT, write_tree};

const SUM: (&str, &str, &str) = ("sum", "add", r#"{"a": 1, "b": 2}"#);
/// A URL only a before-connect script can complete.
const SCRIPTED_URL: &str = "http://127.0.0.1:{{peerPort}}/mcp";
const KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";

/// The port of an `http_peer` URL.
fn port(url: &str) -> &str {
    url.trim_start_matches("http://127.0.0.1:")
        .trim_end_matches("/mcp")
}

/// `runtime.scripts` with one entry per (type, one line of code).
fn scripts(entries: &[(&str, &str)]) -> String {
    let mut text = String::from("runtime:\n  scripts:\n");
    for (kind, code) in entries {
        let code = serde_json::to_string(code).expect("quote");
        text.push_str(&format!("    - type: {kind}\n      code: {code}\n"));
    }
    text
}

/// A before-connect script that completes `SCRIPTED_URL` for the peer at `url` and logs.
fn picks_port(url: &str) -> String {
    format!(
        "bru.setVar('peerPort', '{}'); console.log('before-ran')",
        port(url)
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn before_connect_and_after_close_run_around_a_call() {
    let url = http_peer().await;
    let after = "console.log('after-ran'); test('closed', () => expect(bru.mcp.session.calls.length).to.equal(1))";
    let top = scripts(&[
        ("mcp:before-connect", &picks_port(&url)),
        ("mcp:after-close", after),
    ]);
    let dir = collection(&item(&http_block(SCRIPTED_URL), &[SUM], &top));
    let ran = mcp_call(dir.path(), &["peer.yml", "--call", "sum"], &[]).await;
    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    let answer = ran
        .stdout
        .find("# sum (tool add)\n3\n")
        .expect("the answer");
    let before = ran.stdout.find("before-ran").expect("before-connect ran");
    let closed = ran.stdout.find("after-ran").expect("after-close ran");
    assert!(answer < before && before < closed, "{}", ran.stdout);
    assert!(ran.stdout.contains("✓ closed"), "{}", ran.stdout);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn before_connect_and_after_close_run_around_a_bare_list() {
    let url = http_peer().await;
    let after = "console.log('after-ran'); test('closed', () => expect(bru.mcp.session.calls.length).to.equal(0))";
    let top = scripts(&[
        ("mcp:before-connect", &picks_port(&url)),
        ("mcp:after-close", after),
    ]);
    let dir = collection(&item(&http_block(SCRIPTED_URL), &[SUM], &top));
    let ran = mcp_call(dir.path(), &["peer.yml"], &[]).await;
    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    assert!(ran.stdout.starts_with("tools:\n"), "{}", ran.stdout);
    let prompts = ran.stdout.find("\nprompts:\n").expect("the list");
    let before = ran.stdout.find("before-ran").expect("before-connect ran");
    let closed = ran.stdout.find("after-ran").expect("after-close ran");
    assert!(prompts < before && before < closed, "{}", ran.stdout);
    assert!(ran.stdout.contains("✓ closed"), "{}", ran.stdout);
    assert!(
        !ran.stdout.contains("# "),
        "nothing is called: {}",
        ran.stdout
    );
}

// A bare list calls nothing, so its scripts' checks belong to the session: one object that
// names no call, after the lists.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bare_json_list_reports_its_scripts_in_one_checks_object_without_a_call() {
    let url = http_peer().await;
    let after = "test('closed', () => expect(bru.mcp.session.calls.length).to.equal(0))";
    let top = scripts(&[
        ("mcp:before-connect", &picks_port(&url)),
        ("mcp:after-close", after),
    ]);
    let dir = collection(&item(&http_block(SCRIPTED_URL), &[SUM], &top));
    let ran = mcp_call(dir.path(), &["peer.yml", "--json"], &[]).await;
    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    let out: Vec<Value> = (ran.stdout.lines())
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("{e}: {l}")))
        .collect();
    let at =
        |kind: &str| -> Vec<usize> { (0..out.len()).filter(|&i| out[i]["type"] == kind).collect() };
    let (prompts, checks) = (at("prompts"), at("checks"));
    assert_eq!(checks.len(), 1, "{}", ran.stdout);
    assert_eq!(prompts.len(), 1, "{}", ran.stdout);
    assert!(prompts[0] < checks[0], "{}", ran.stdout);
    let object = out[checks[0]].as_object().expect("an object");
    assert_eq!(object.get("title"), Some(&Value::Null), "{}", ran.stdout);
    assert_eq!(object.get("tool"), Some(&Value::Null), "{}", ran.stdout);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_after_close_test_exits_1_after_the_answer() {
    let url = http_peer().await;
    let after = "test('closed', () => expect(1).to.equal(2))";
    let top = scripts(&[("mcp:after-close", after)]);
    let dir = collection(&item(&http_block(&url), &[SUM], &top));
    let ran = mcp_call(dir.path(), &["peer.yml", "--call", "sum"], &[]).await;
    assert_eq!(ran.code, Some(1), "{}", ran.stderr);
    let answer = ran
        .stdout
        .find("# sum (tool add)\n3\n")
        .expect("the answer");
    let failed = ran.stdout.find("✕ closed").expect("the failed test");
    assert!(answer < failed, "{}", ran.stdout);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_scripts_leaves_the_before_connect_script_unrun() {
    let url = http_peer().await;
    let top = scripts(&[("mcp:before-connect", &picks_port(&url))]);
    let dir = collection(&item(&http_block(SCRIPTED_URL), &[SUM], &top));
    let ran = mcp_call(
        dir.path(),
        &["peer.yml", "--call", "sum", "--no-scripts"],
        &[],
    )
    .await;
    assert_eq!(ran.code, Some(2), "{}", ran.stderr);
    assert!(ran.stderr.contains("peerPort"), "{}", ran.stderr);
    assert!(!ran.stderr.contains("connected:"), "{}", ran.stderr);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_oauth2_item_fetches_its_token() {
    const TOKEN: &str = "tok-mcp-call-42";
    let provider = MockServer::start().await;
    let body =
        serde_json::json!({"access_token": TOKEN, "token_type": "Bearer", "expires_in": 3600});
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(&provider)
        .await;
    let root = format!(
        "{ROOT}request:\n  auth:\n    type: oauth2\n    flow: client_credentials\n    accessTokenUrl: \"{}/token\"\n    credentials:\n      clientId: app\n      clientSecret: cs-1\n    scope: read\n    tokenConfig:\n      id: main\n      placement:\n        header: Bearer\n",
        provider.uri()
    );
    let url = http_peer().await;
    let dir = write_tree(&[
        ("opencollection.yml", &root),
        ("peer.yml", &item(&http_block(&url), &[SUM], "")),
    ]);
    let cache = tempfile::tempdir().expect("tempdir");
    let cache_dir = cache.path().to_string_lossy().into_owned();
    let env = [
        ("APINATA_TEST_TOKEN_CACHE", cache_dir.as_str()),
        ("APINATA_TEST_TOKEN_KEY", KEY),
    ];
    let ran = mcp_call(dir.path(), &["peer.yml", "--call", "sum"], &env).await;
    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    assert_eq!(ran.stdout, "# sum (tool add)\n3\nstructured: {\"sum\":3}\n");
    assert_eq!(
        provider.received_requests().await.expect("recorded").len(),
        1
    );
    assert!(!ran.stdout.contains(TOKEN) && !ran.stderr.contains(TOKEN));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_token_fetch_exits_2_before_connecting() {
    let provider = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(
            ResponseTemplate::new(400)
                .set_body_json(serde_json::json!({"error": "invalid_client"})),
        )
        .mount(&provider)
        .await;
    let root = format!(
        "{ROOT}request:\n  auth:\n    type: oauth2\n    flow: client_credentials\n    accessTokenUrl: \"{}/token\"\n    credentials:\n      clientId: app\n      clientSecret: cs-1\n    scope: read\n    tokenConfig:\n      id: main\n      placement:\n        header: Bearer\n",
        provider.uri()
    );
    let url = http_peer().await;
    let dir = write_tree(&[
        ("opencollection.yml", &root),
        ("peer.yml", &item(&http_block(&url), &[SUM], "")),
    ]);
    let cache = tempfile::tempdir().expect("tempdir");
    let cache_dir = cache.path().to_string_lossy().into_owned();
    let env = [
        ("APINATA_TEST_TOKEN_CACHE", cache_dir.as_str()),
        ("APINATA_TEST_TOKEN_KEY", KEY),
    ];
    for args in [&["peer.yml", "--call", "sum"][..], &["peer.yml"][..]] {
        let ran = mcp_call(dir.path(), args, &env).await;
        assert_eq!(ran.code, Some(2), "{args:?}: {}", ran.stderr);
        assert!(ran.stderr.contains("error: "), "{args:?}: {}", ran.stderr);
        assert!(!ran.stderr.contains("connected:"), "{args:?} connected");
        assert_eq!(ran.stdout, "", "{args:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_later_call_reads_a_variable_an_earlier_calls_script_set() {
    let url = http_peer().await;
    let calls = [SUM, ("next", "add", r#"{"a": {{n}}, "b": 1}"#)];
    let set = "bru.setVar('n', bru.mcp.response.result.structuredContent.sum)";
    let top = scripts(&[("after-response", set)]);
    let dir = collection(&item(&http_block(&url), &calls, &top));
    let ran = mcp_call(
        dir.path(),
        &["peer.yml", "--call", "sum", "--call", "next"],
        &[],
    )
    .await;
    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    assert!(
        ran.stdout.contains("# next (tool add)\n4\n"),
        "{}",
        ran.stdout
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_that_fails_to_resolve_after_a_script_exits_2_once_connected() {
    let url = http_peer().await;
    let calls = [SUM, ("late", "add", r#"{"a": {{missing}}, "b": 1}"#)];
    let top = scripts(&[("after-response", "console.log('judged')")]);
    let dir = collection(&item(&http_block(&url), &calls, &top));
    let ran = mcp_call(
        dir.path(),
        &["peer.yml", "--call", "sum", "--call", "late"],
        &[],
    )
    .await;
    assert_eq!(ran.code, Some(2), "{}", ran.stderr);
    assert!(ran.stderr.contains("connected:"), "{}", ran.stderr);
    assert!(ran.stderr.contains("missing"), "{}", ran.stderr);
    assert!(
        ran.stdout.contains("# sum (tool add)\n3\n"),
        "{}",
        ran.stdout
    );
    assert!(!ran.stdout.contains("# late"), "{}", ran.stdout);
}

// Arguments a script turns into something other than an object are a bad shape, not a
// missing variable, so the call exits 3 even though the session is connected.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_whose_arguments_lose_their_shape_after_a_script_exits_3_once_connected() {
    let url = http_peer().await;
    let calls = [SUM, ("late", "add", "{{shape}}")];
    let top = scripts(&[("after-response", "bru.setVar('shape', '[1]')")]);
    let dir = collection(&item(&http_block(&url), &calls, &top));
    let ran = mcp_call(
        dir.path(),
        &["peer.yml", "--call", "sum", "--call", "late"],
        &[],
    )
    .await;
    assert_eq!(ran.code, Some(3), "{}", ran.stderr);
    assert!(ran.stderr.contains("connected:"), "{}", ran.stderr);
    assert!(
        ran.stderr
            .contains("error: the arguments of call `late` must be a JSON object"),
        "{}",
        ran.stderr
    );
    assert!(
        ran.stdout.contains("# sum (tool add)\n3\n"),
        "{}",
        ran.stdout
    );
    assert!(!ran.stdout.contains("# late"), "{}", ran.stdout);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_the_server_does_not_list_exits_2_without_a_call() {
    let url = http_peer().await;
    let dir = collection(&item(&http_block(&url), &[], ""));
    let ran = mcp_call(dir.path(), &["peer.yml", "--tool", "nope"], &[]).await;
    assert_eq!(ran.code, Some(2), "{}", ran.stderr);
    assert!(
        ran.stderr
            .contains("error: nope: the server offers no tool `nope`"),
        "{}",
        ran.stderr
    );
    // The peer answers an unknown name with "no tool nope"; its absence shows nothing was sent.
    assert!(!ran.stderr.contains("no tool nope"), "{}", ran.stderr);
    assert_eq!(ran.stdout, "");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_before_connect_skip_connects_nothing_and_exits_0() {
    let url = http_peer().await;
    let top = scripts(&[("mcp:before-connect", "bru.runner.skipRequest()")]);
    let dir = collection(&item(&http_block(&url), &[SUM], &top));
    for args in [&["peer.yml", "--call", "sum"][..], &["peer.yml"][..]] {
        let ran = mcp_call(dir.path(), args, &[]).await;
        assert_eq!(ran.code, Some(0), "{args:?}: {}", ran.stderr);
        assert!(
            ran.stderr
                .contains("skipped: the before-connect script skipped this request"),
            "{args:?}: {}",
            ran.stderr
        );
        assert!(!ran.stderr.contains("connected:"), "{args:?} connected");
        assert_eq!(ran.stdout, "", "{args:?}");
    }
}

// The script's output is all a skipped run has to show, so it prints once: on the first row
// in text, and as one `checks` object with `--json`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_before_connect_skip_still_prints_what_the_script_logged() {
    let url = http_peer().await;
    let code = "console.log('logged-then-skipped'); bru.runner.skipRequest()";
    let top = scripts(&[("mcp:before-connect", code)]);
    let calls = [SUM, ("again", "add", "{}")];
    let dir = collection(&item(&http_block(&url), &calls, &top));
    let both = ["peer.yml", "--call", "sum", "--call", "again"];
    for args in [&both[..], &["peer.yml"][..]] {
        let ran = mcp_call(dir.path(), args, &[]).await;
        assert_eq!(ran.code, Some(0), "{args:?}: {}", ran.stderr);
        assert!(ran.stderr.contains("skipped: "), "{args:?}: {}", ran.stderr);
        assert!(!ran.stderr.contains("connected:"), "{args:?} connected");
        assert_eq!(
            ran.stdout.matches("logged-then-skipped").count(),
            1,
            "{args:?}: {}",
            ran.stdout
        );
        assert!(!ran.stdout.contains("# "), "{args:?}: {}", ran.stdout);

        let json: Vec<&str> = args.iter().copied().chain(["--json"]).collect();
        let ran = mcp_call(dir.path(), &json, &[]).await;
        assert_eq!(ran.code, Some(0), "{json:?}: {}", ran.stderr);
        let out: Vec<Value> = (ran.stdout.lines())
            .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("{e}: {l}")))
            .collect();
        assert_eq!(out.len(), 1, "{json:?}: {}", ran.stdout);
        assert_eq!(out[0]["type"], "checks", "{json:?}: {}", ran.stdout);
        assert!(
            out[0]["report"].to_string().contains("logged-then-skipped"),
            "{json:?}: {}",
            ran.stdout
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_before_connect_script_that_throws_exits_2_and_prints_once() {
    let url = http_peer().await;
    let top = scripts(&[("mcp:before-connect", "throw new Error('nope-before')")]);
    let calls = [SUM, ("again", "add", "{}")];
    let dir = collection(&item(&http_block(&url), &calls, &top));
    let ran = mcp_call(
        dir.path(),
        &["peer.yml", "--call", "sum", "--call", "again"],
        &[],
    )
    .await;
    assert_eq!(ran.code, Some(2), "{}", ran.stderr);
    assert_eq!(
        ran.stderr.matches("nope-before").count(),
        1,
        "{}",
        ran.stderr
    );
    assert!(!ran.stderr.contains("connected:"), "{}", ran.stderr);
    assert!(!ran.stdout.contains("# "), "{}", ran.stdout);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_before_request_script_is_warned_about_and_never_runs() {
    let url = http_peer().await;
    let top = scripts(&[("before-request", "console.log('never')")]);
    let dir = collection(&item(&http_block(&url), &[SUM], &top));
    let ran = mcp_call(dir.path(), &["peer.yml", "--call", "sum"], &[]).await;
    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    assert!(
        ran.stdout
            .contains("   ! before-request scripts don't run on MCP calls\n"),
        "{}",
        ran.stdout
    );
    assert!(!ran.stdout.contains("never"), "{}", ran.stdout);
}

// A bare list has no call row to carry the warning, so the session's own row reports it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bare_list_with_only_a_before_request_script_still_reports_checks() {
    let url = http_peer().await;
    let top = scripts(&[("before-request", "console.log('never')")]);
    let dir = collection(&item(&http_block(&url), &[SUM], &top));
    let ran = mcp_call(dir.path(), &["peer.yml"], &[]).await;
    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    assert!(
        ran.stdout
            .contains("   ! before-request scripts don't run on MCP calls\n"),
        "{}",
        ran.stdout
    );
    let ran = mcp_call(dir.path(), &["peer.yml", "--json"], &[]).await;
    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    let checks: Vec<Value> = (ran.stdout.lines())
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("{e}: {l}")))
        .filter(|o: &Value| o["type"] == "checks")
        .collect();
    assert_eq!(checks.len(), 1, "{}", ran.stdout);
    assert_eq!(checks[0]["title"], Value::Null, "{}", ran.stdout);
    assert_eq!(checks[0]["tool"], Value::Null, "{}", ran.stdout);
}

// The tools list is fetched as the session connects, so its failure is a setup error: it sits
// on every call row and must print once, as a plain line, with nothing listed or called.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_tools_list_ends_the_session_with_one_error_line() {
    let calls = [SUM, ("again", "add", "{}")];
    let dir = collection(&item(&stdio_block("nolist", &[]), &calls, ""));
    let ran = mcp_call(
        dir.path(),
        &[
            "peer.yml",
            "--allow-stdio",
            "--list",
            "--call",
            "sum",
            "--call",
            "again",
        ],
        &[],
    )
    .await;
    assert_eq!(ran.code, Some(2), "{}", ran.stderr);
    assert_eq!(
        ran.stderr.matches("tools broke").count(),
        1,
        "{}",
        ran.stderr
    );
    assert!(
        ran.stderr
            .contains("\nerror: the server answered with error"),
        "{}",
        ran.stderr
    );
    assert!(!ran.stderr.contains("connected:"), "{}", ran.stderr);
    assert_eq!(ran.stdout, "");
}

// A before-connect script defers every resolve to the session, so the secret is known only
// from what the session reports.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_secret_is_masked_when_scripts_defer_resolving() {
    const SECRET: &str = "s3cret-deferred-7";
    let url = http_peer().await;
    let calls = [("say", "echo", r#"{"note": "{{API_TOKEN}}"}"#)];
    let top = scripts(&[("mcp:before-connect", "console.log('deferred')")]);
    let dir = collection(&item(&http_block(&url), &calls, &top));
    let ran = mcp_call(
        dir.path(),
        &["peer.yml", "--env-var", "API_TOKEN", "--call", "say"],
        &[("API_TOKEN", SECRET)],
    )
    .await;
    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    assert!(
        !ran.stdout.contains("s3cret"),
        "stdout leaks: {}",
        ran.stdout
    );
    assert!(
        !ran.stderr.contains("s3cret"),
        "stderr leaks: {}",
        ran.stderr
    );
    assert!(
        ran.stdout
            .contains("# say (tool echo)\n{\"note\":\"[redacted]\"}\n"),
        "{}",
        ran.stdout
    );
}

// A server that declares no tools still connects and lists; its tools section is empty.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_without_the_tools_capability_lists_no_tools() {
    let dir = collection(&item(&stdio_block("notools", &[]), &[], ""));
    let ran = mcp_call(dir.path(), &["peer.yml", "--allow-stdio"], &[]).await;
    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    assert!(ran.stderr.contains("connected:"), "{}", ran.stderr);
    assert_eq!(
        ran.stdout,
        "tools:\n  (none)\nresources:\n  file:///readme.md  readme  text/markdown\nprompts:\n  summarise  Summarises a topic\n"
    );
}
