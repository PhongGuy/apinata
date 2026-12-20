//! A secret a failed send carried in its URL never shows in what the send reports, wherever the
//! URL held it and however the URL builder encoded it.

use crate::script_support::{ROOT, send_full, write_tree};
use crate::session_log_support::{entries, lines, texts};
use apinata_core::{
    ContextOptions, ExecOptions, RequestResult, ResultsReport, RunOptions, SessionLog,
};

// Distinct alphanumeric markers around every character a URL component encodes differently.
const SECRET: &str = "Zq9k Wx7&Mv3/Pp5+Rr8%Tt2\u{e9}Gg4=Hh6";

// The same markers without `/`, so the secret can sit in userinfo and the URL still parses.
const USERINFO: &str = "Zq9k Wx7&Mv3+Rr8%Tt2\u{e9}Gg4=Hh6";

// A secret holding the characters that end a URL's path and its query.
const SPLIT: &str = "Jj6 Kk2#Qq7?Dd5=Ff3&Bb8";

// The alphanumeric runs of the secrets, the pieces that must never show.
fn markers() -> Vec<String> {
    (SECRET.split(|c: char| !c.is_ascii_alphanumeric()))
        .chain(SPLIT.split(|c: char| !c.is_ascii_alphanumeric()))
        .filter(|m| m.len() >= 3)
        .map(str::to_ascii_lowercase)
        .collect()
}

// Each piece of the secret that shows in `shown`, as written or decoded, named with `case`.
fn leaks(shown: &str, case: &str) -> Vec<String> {
    let plain = shown.to_ascii_lowercase();
    let decoded = percent_encoding::percent_decode_str(shown)
        .decode_utf8_lossy()
        .to_ascii_lowercase();
    (markers().into_iter())
        .filter(|m| plain.contains(m) || decoded.contains(m))
        .map(|m| format!("{case}: {m:?} shows in {shown:?}"))
        .take(1)
        .collect()
}

fn http(url: &str, under_http: &str, top: &str) -> String {
    format!(
        "info:\n  name: r\n  type: http\n  seq: 1\nhttp:\n  method: POST\n  url: \"{url}\"\n{under_http}{top}"
    )
}

const KEY_NAME: &str =
    "  auth:\n    type: apikey\n    key: \"{{tok}}\"\n    value: v\n    placement: query\n";
const KEY_BOTH: &str = "  auth:\n    type: apikey\n    key: \"{{tok}}\"\n    value: \"{{tok}}\"\n    placement: query\n";
const KEY_HEADER: &str = "  auth:\n    type: apikey\n    key: \"X-{{tok}}\"\n    value: \"{{tok}}\"\n    placement: header\n";
const PARAM: &str =
    "  params:\n    - name: \"{{tok}}\"\n      value: \"{{tok}}\"\n      type: query\n";
const FORM: &str = "  body:\n    type: form-urlencoded\n    data:\n      - name: \"{{tok}}\"\n        value: \"{{tok}}\"\n";
const NO_ENCODE: &str = "settings:\n  encodeUrl: false\n";

// Each place a URL or a body can take the secret, as (case, url tail, http block).
fn cases() -> Vec<(&'static str, &'static str, &'static str)> {
    vec![
        ("api key name in the query", "/x", KEY_NAME),
        ("api key name and value in the query", "/x", KEY_BOTH),
        ("api key header name", "/x", KEY_HEADER),
        ("query parameter name and value", "/x", PARAM),
        ("written query", "/x?{{tok}}={{tok}}", ""),
        ("path segment", "/{{tok}}/x", ""),
        ("form field name", "/x", FORM),
    ]
}

// Everything a shell prints of a failed send: the error as the report redacts it, the warnings,
// each report format and the Debug text.
fn shown(result: &RequestResult) -> Vec<(&'static str, String)> {
    let report = ResultsReport::new(Vec::new(), [result]);
    let mut out = vec![
        ("text report", report.to_text()),
        ("json report", report.to_json()),
        ("junit report", report.to_junit("t", "h", false)),
        ("html report", report.to_html("t")),
        ("debug", format!("{result:?}")),
    ];
    if let Some(e) = &result.error {
        out.push(("error", result.redact(&e.to_string())));
        out.push(("hinted line", result.redact(&e.hinted_line())));
    }
    for w in &result.warnings {
        out.push(("warning", result.redact(&w.to_string())));
    }
    out
}

async fn failed(url: &str, under_http: &str, top: &str) -> (RequestResult, SessionLog) {
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("r.yml", &http(url, under_http, top)),
    ]);
    let log = SessionLog::new();
    let (result, _) = send_full(
        dir.path(),
        "r.yml",
        RunOptions::new(),
        secret_options(),
        ExecOptions::new().session_log(log.clone()),
    )
    .await;
    (result, log)
}

// Every leak of one failed send, over all it shows and all it logged.
fn all_leaks(result: &RequestResult, log: &SessionLog, case: &str) -> Vec<String> {
    assert!(result.error.is_some(), "{case}: the send must fail");
    let mut found = Vec::new();
    for (place, text) in shown(result) {
        found.extend(leaks(&text, &format!("{case}, {place}")));
    }
    for entry in entries(log) {
        for text in texts(&entry) {
            found.extend(leaks(&text, &format!("{case}, log entry")));
        }
        found.extend(leaks(&format!("{entry:?}"), &format!("{case}, log debug")));
    }
    for line in lines(log) {
        found.extend(leaks(&line.text, &format!("{case}, log line")));
    }
    found
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_piece_of_a_secret_shows_when_the_port_is_closed() {
    let base = format!("http://127.0.0.1:{}", crate::common::dead_port());
    let mut found = Vec::new();
    for top in ["", NO_ENCODE] {
        for (case, tail, block) in cases() {
            let (result, log) = failed(&format!("{base}{tail}"), block, top).await;
            found.extend(all_leaks(&result, &log, &format!("{case} {top:?}")));
        }
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_piece_of_a_secret_shows_in_userinfo_when_the_port_is_closed() {
    let port = crate::common::dead_port();
    let mut found = Vec::new();
    for top in ["", NO_ENCODE] {
        for url in [
            format!("http://{{{{tok}}}}:{{{{tok}}}}@127.0.0.1:{port}/x"),
            format!("http://{{{{ui}}}}:{{{{ui}}}}@127.0.0.1:{port}/x"),
            format!("http://u:{{{{ui}}}}@127.0.0.1:{port}/x?k={{{{tok}}}}"),
        ] {
            let (result, log) = failed(&url, "", top).await;
            found.extend(all_leaks(&result, &log, &format!("userinfo {url} {top:?}")));
        }
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}

const HEADER: &str = "  headers:\n    - name: \"X-{{tok}}\"\n      value: \"{{tok}}\"\n";
const MULTIPART: &str = "  body:\n    type: multipart-form\n    data:\n      - name: \"{{tok}}\"\n        type: text\n        value: \"{{tok}}\"\n";

#[test]
fn no_piece_of_a_secret_shows_in_the_debug_text_of_a_resolved_request() {
    let mut found = Vec::new();
    let mut blocks: Vec<(&str, &str, String)> = (cases().into_iter())
        .map(|(case, tail, block)| (case, tail, block.to_owned()))
        .collect();
    blocks.push(("header name", "/x", HEADER.to_owned()));
    blocks.push(("multipart field name", "/x", MULTIPART.to_owned()));
    blocks.push(("everything named", "/x", format!("{HEADER}{PARAM}{FORM}")));
    for (case, tail, block) in blocks {
        let dir = write_tree(&[
            ("opencollection.yml", ROOT),
            (
                "r.yml",
                &http(&format!("http://127.0.0.1:9{tail}"), &block, ""),
            ),
        ]);
        let c = apinata_core::Collection::open(dir.path()).expect("opens");
        let ctx = apinata_core::VarContext::new(&c, secret_options()).expect("context");
        let file = crate::common::request(&c, "r.yml");
        let prepared = apinata_core::prepare(file, &ctx).expect("prepares");
        found.extend(leaks(
            &format!("{prepared:?}"),
            &format!("{case}, prepared"),
        ));
        let resolved = apinata_core::resolve_prepared(prepared, &ctx).expect("resolves");
        found.extend(leaks(
            &format!("{resolved:?}"),
            &format!("{case}, resolved"),
        ));
        found.extend(leaks(&format!("{resolved:#?}"), &format!("{case}, pretty")));
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}

// The URL shapes of a session item: a written query, a path segment and userinfo.
fn session_urls(scheme: &str, port: u16) -> Vec<String> {
    vec![
        format!("{scheme}://127.0.0.1:{port}/x?{{{{tok}}}}={{{{tok}}}}&n=1"),
        format!("{scheme}://127.0.0.1:{port}/{{{{tok}}}}/x"),
        format!("{scheme}://{{{{ui}}}}:{{{{ui}}}}@127.0.0.1:{port}/x?k={{{{tok}}}}"),
    ]
}

fn secret_options() -> ContextOptions {
    ContextOptions::new()
        .sensitive_env_var("tok", SECRET)
        .sensitive_env_var("ui", USERINFO)
        .sensitive_env_var("cut", SPLIT)
}

#[tokio::test]
async fn no_piece_of_a_secret_shows_when_a_websocket_cannot_connect() {
    let mut found = Vec::new();
    for url in session_urls("ws", crate::common::dead_port()) {
        let it = crate::websocket_session::item_with(ROOT, &url, "", "", secret_options());
        let result = crate::websocket_session::connect(&it, apinata_core::WsOptions::new()).await;
        let Err(err) = result else {
            panic!("the connect must fail: {url}");
        };
        found.extend(leaks(
            &format!("{err} {err:?}"),
            &format!("websocket {url}"),
        ));
        found.extend(leaks(
            &err.hinted_line().unwrap_or_default(),
            &format!("websocket hint {url}"),
        ));
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}

#[tokio::test]
async fn no_piece_of_a_secret_shows_when_socketio_cannot_connect() {
    let mut found = Vec::new();
    for url in session_urls("http", crate::common::dead_port()) {
        let it = crate::socketio_target::sio_item(&url, "", "", secret_options());
        let result = crate::socketio_connect::connect(&it).await;
        let Err(err) = result else {
            panic!("the connect must fail: {url}");
        };
        found.extend(leaks(&format!("{err} {err:?}"), &format!("socketio {url}")));
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}

#[tokio::test]
async fn no_piece_of_a_secret_shows_when_an_mcp_server_cannot_be_reached() {
    use crate::common::mcp::{connect, mcp_exec, mcp_item};
    let mut found = Vec::new();
    for url in session_urls("http", crate::common::dead_port()) {
        let under = format!("  url: \"{url}\"\n");
        let it = mcp_item(ROOT, "http", &under, "", secret_options());
        let Err(err) = connect(&it, &mcp_exec()).await else {
            panic!("the connect must fail: {url}");
        };
        let reach = err.reach_failure().map(|r| r.to_string());
        let text = format!("{err} {err:?} {}", reach.unwrap_or_default());
        found.extend(leaks(&text, &format!("mcp {url}")));
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}

#[tokio::test]
async fn no_piece_of_a_secret_shows_when_a_grpc_call_cannot_connect() {
    use crate::grpc_run::{item, tree};
    let mut found = Vec::new();
    for url in session_urls("grpc", crate::common::dead_port()) {
        let yaml = item("g", 1, &url, "/echo.Echo/Unary", &["{\"text\":\"hi\"}"], "");
        let dir = tree(&[("g.yml", yaml)]);
        let log = SessionLog::new();
        let (result, _) = send_full(
            dir.path(),
            "g.yml",
            RunOptions::new(),
            secret_options(),
            ExecOptions::new().session_log(log.clone()),
        )
        .await;
        found.extend(all_leaks(&result, &log, &format!("grpc {url}")));
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_piece_of_a_secret_shows_when_the_token_endpoint_is_closed() {
    let port = crate::common::dead_port();
    let mut found = Vec::new();
    for token_url in session_urls("http", port) {
        let auth = format!(
            "  auth:\n    type: oauth2\n    flow: client_credentials\n    accessTokenUrl: \"{token_url}\"\n    credentials:\n      clientId: \"{{{{tok}}}}\"\n      clientSecret: \"{{{{tok}}}}\"\n"
        );
        let (result, log) = failed(&format!("http://127.0.0.1:{port}/api"), &auth, "").await;
        found.extend(all_leaks(&result, &log, &format!("oauth2 {token_url}")));
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_piece_of_a_secret_shows_when_the_proxy_is_closed() {
    use crate::network_support::{closed_port, custom_proxy, resolve_in, root_with};
    let port = closed_port().to_string();
    let mut found = Vec::new();
    for protocol in ["http", "socks5"] {
        let proxy = custom_proxy(protocol, "127.0.0.1", &port, Some((SECRET, SECRET)), "");
        for url in session_urls("http", 9) {
            let r = resolve_in(&root_with(&proxy), &url, secret_options());
            let exec = apinata_core::Executor::new(ExecOptions::new()).expect("client");
            let err = exec.send(r.request()).await.expect_err("unreachable");
            let case = format!("{protocol} proxy {url}");
            // A whole secret in the path is the result row's to mask, so the bare error is
            // checked where the secret stands in a part the error cuts.
            if !url.ends_with("/x") {
                found.extend(leaks(&format!("{err} {err:?}"), &case));
            }
            found.extend(leaks(&format!("{:?}", r.request()), &case));
        }
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_piece_of_a_secret_that_ends_the_path_or_the_query_shows() {
    let base = format!("http://127.0.0.1:{}", crate::common::dead_port());
    let mut found = Vec::new();
    for top in ["", NO_ENCODE] {
        for tail in ["/{{cut}}/x", "/x?{{cut}}={{cut}}", "/x?k={{cut}}&n=1"] {
            let (result, log) = failed(&format!("{base}{tail}"), "", top).await;
            found.extend(all_leaks(&result, &log, &format!("{tail} {top:?}")));
        }
        for block in [KEY_BOTH, PARAM].map(|b| b.replace("{{tok}}", "{{cut}}")) {
            let (result, log) = failed(&format!("{base}/x"), &block, top).await;
            found.extend(all_leaks(&result, &log, &format!("{block} {top:?}")));
        }
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_piece_of_a_secret_shows_when_a_script_builds_a_url_that_does_not_parse() {
    use crate::script_support::{on, script, scripted};
    let mut found = Vec::new();
    for url in [
        "'http://[bad/x?' + tok + '=' + tok",
        "'http://[bad/' + tok + '/x'",
        "'http://[bad/x?k=' + tok + '&n=1'",
    ] {
        let code = format!(
            "const tok = bru.getEnvVar('tok');\nawait bru.sendRequest({{ method: 'get', url: {url} }});"
        );
        let request = scripted(
            "r",
            "http://127.0.0.1:9/x",
            &script("before-request", &code),
            "",
        );
        let dir = write_tree(&[("opencollection.yml", ROOT), ("r.yml", &request)]);
        let log = SessionLog::new();
        let exec = ExecOptions::new().session_log(log.clone());
        let (result, _) = send_full(dir.path(), "r.yml", on(), secret_options(), exec).await;
        let text = result.error.as_ref().map(ToString::to_string);
        assert!(
            text.is_some_and(|t| t.contains("not a valid URL")),
            "{url}: {:?}",
            result.error
        );
        found.extend(all_leaks(&result, &log, &format!("script url {url}")));
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}
