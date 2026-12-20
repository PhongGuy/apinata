//! A secret that the URL parser rewrites never shows in what a failed send reports: not as it
//! was written, and not as the parsed URL holds it.

use crate::script_support::{ROOT, on, script, scripted, send_full, write_tree};
use crate::session_log_support::{entries, lines, texts};
use apinata_core::{
    ContextOptions, ExecOptions, RequestResult, ResultsReport, RunError, SessionLog,
};
use wiremock::matchers::path;
use wiremock::{Mock, MockServer, ResponseTemplate};

fn options(secret: &str) -> ContextOptions {
    ContextOptions::new().sensitive_env_var("tok", secret)
}

// Every text a shell can print of `result`, by name.
fn shown(result: &RequestResult, log: &SessionLog) -> Vec<(&'static str, String)> {
    let report = ResultsReport::new(Vec::new(), [result]);
    let mut out = vec![
        ("text report", report.to_text()),
        ("json report", report.to_json()),
        ("junit report", report.to_junit("t", "h", false)),
        ("html report", report.to_html("t")),
        ("debug", format!("{result:?}")),
    ];
    if let Some(e) = &result.error {
        // A script's own text is trusted with its values, so only the result masks it.
        if !matches!(e, RunError::Script { .. }) {
            out.push(("bare error", format!("{e} {e:?}")));
            out.push(("bare hint", e.hinted_line()));
        }
        out.push(("hint", result.redact(&e.hinted_line())));
    }
    for entry in entries(log) {
        out.extend(texts(&entry).into_iter().map(|t| ("log entry", t)));
        out.push(("log debug", format!("{entry:?}")));
    }
    out.extend(lines(log).iter().map(|l| ("log line", l.text.clone())));
    out
}

fn leaks(case: &str, shown: &[(&'static str, String)], marks: &[&str]) -> Vec<String> {
    (shown.iter())
        .filter_map(|(place, text)| {
            let lower = text.to_ascii_lowercase();
            let mark = (marks.iter()).find(|m| lower.contains(&m.to_ascii_lowercase()))?;
            Some(format!("{case}, {place}: {mark:?} shows in {text:?}"))
        })
        .take(1)
        .collect()
}

async fn sent(yaml: &str, secret: &str) -> (RequestResult, SessionLog) {
    let dir = write_tree(&[("opencollection.yml", ROOT), ("r.yml", yaml)]);
    let log = SessionLog::new();
    let exec = ExecOptions::new().session_log(log.clone());
    let (result, _) = send_full(dir.path(), "r.yml", on(), options(secret), exec).await;
    (result, log)
}

fn get(url: &str, top: &str) -> String {
    format!(
        "info:\n  name: r\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"{url}\"\n{top}"
    )
}

// Sends each `(case, url, secret, marks)` with `encodeUrl` off and on.
async fn assert_hidden(cases: &[(&str, &str, &str, &[&str])]) {
    let mut found = Vec::new();
    for (case, url, secret, marks) in cases {
        for top in ["", "settings:\n  encodeUrl: true\n"] {
            let (result, log) = sent(&get(url, top), secret).await;
            assert!(result.error.is_some(), "{case}: the send must fail");
            found.extend(leaks(case, &shown(&result, &log), marks));
        }
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_secret_with_tabs_newlines_or_backslashes_is_masked_once_parsed() {
    let h = format!("http://127.0.0.1:{}", crate::common::dead_port());
    let path = format!("{h}/{{{{tok}}}}/x");
    let name = format!("{h}/x?{{{{tok}}}}=1");
    let fragment = format!("{h}/x#{{{{tok}}}}");
    let end = format!("{h}/x/{{{{tok}}}}");
    let long = "Zq9k\tWx7Mv\nPp5Rr\rHh6Jj";
    let marks: &[&str] = &["zq9k", "wx7m", "pp5r", "hh6j"];
    assert_hidden(&[
        ("path", &path, long, marks),
        ("query name", &name, long, marks),
        ("fragment", &fragment, long, marks),
        ("short path", &path, "Zq\t9k", &["zq9k"]),
        ("short name", &name, "Zq\t9k", &["zq9k"]),
        ("trailing space", &end, "Zq9kWx7 ", &["zq9k"]),
        ("trailing newline", &end, "Zq9kWx7\n", &["zq9k"]),
        ("backslashes", &path, "Zq9k\\Wx7Mv\\Pp5Rr", marks),
        ("short backslash", &path, "Zq\\9k", &["zq/9k"]),
        ("mixed", &path, "Zq 9k\\Wx%7Mv\t\\Pp5Rr", &["wx%7m", "pp5r"]),
    ])
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_secret_cut_by_dot_segments_is_masked() {
    let h = format!("http://127.0.0.1:{}", crate::common::dead_port());
    let path = format!("{h}/{{{{tok}}}}/x");
    let marks: &[&str] = &["zq9k", "pp5r", "hh6j", "kk7l", "mm8n"];
    assert_hidden(&[
        ("dot", &path, "Zq9kWx/./Pp5RrHh", marks),
        ("dots", &path, "Zq9kWx/../Pp5RrHh", marks),
        ("short rest", &path, "Zq9k/../Pp5R", marks),
        ("tiny rest", &path, "Zq9k/../Pp5", &["pp5"]),
        ("tiny parts", &path, "Zq/9k/../Wx/7M", &["zq", "wx", "7m"]),
        ("escaped dot", &path, "Zq9kWx/%2e/Pp5RrHh", marks),
        ("escaped dots", &path, "Zq9kWx/%2e%2E/Pp5RrHh", marks),
        (
            "outer dots",
            &format!("{h}/{{{{tok}}}}/../x"),
            "Zq9kWx/Pp5RrHh",
            marks,
        ),
        (
            "joined dots",
            &format!("{h}/{{{{tok}}}}./x"),
            "Zq9kWx/Pp5RrHh/.",
            marks,
        ),
        (
            "joined escape",
            &format!("{h}/{{{{tok}}}}e/x"),
            "Zq9kWx/%2",
            marks,
        ),
        (
            "split escape",
            &format!("{h}/{{{{tok}}}}1/x"),
            "Zq9kWx%4",
            marks,
        ),
        (
            "into the query",
            &format!("{h}/{{{{tok}}}}"),
            "Zq9kWx/./Pp5R?Hh6Jj=Kk7Ll&Mm8Nn",
            marks,
        ),
    ])
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_secret_port_is_masked_however_it_is_written() {
    let port = crate::common::dead_port().to_string();
    let zeros = format!("000{port}");
    let marks: &[&str] = &[&port];
    assert_hidden(&[
        ("whole", "http://127.0.0.1:{{tok}}/x", &port, marks),
        ("zeros", "http://127.0.0.1:{{tok}}/x", &zeros, marks),
        ("outer zeros", "http://127.0.0.1:00{{tok}}/x", &port, marks),
        ("short", "http://127.0.0.1:{{tok}}/x", "0009", &[":9"]),
    ])
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_secret_host_is_masked_however_it_is_written() {
    let port = crate::common::dead_port();
    let whole = format!("http://{{{{tok}}}}:{port}/x");
    let dotted = format!("http://{{{{tok}}}}.:{port}/x");
    let label = format!("http://{{{{tok}}}}.localhost:{port}/x");
    let server = format!("127.0.0.1:{port}");
    let url = format!("http://127.1:{port}/Zq9kWx/./Pp5Rr");
    let ip: &[&str] = &["127.0.0.1"];
    let name: &[&str] = &["zq9k", "xn--"];
    assert_hidden(&[
        ("whole", &whole, "127.0.0.1", ip),
        ("trailing dot", &whole, "127.0.0.1.", ip),
        ("outer dot", &dotted, "127.0.0.1", ip),
        ("shorthand", &whole, "127.1", ip),
        ("hex", &whole, "0x7f.0.0.1", ip),
        ("octal", &whole, "0177.0.0.01", ip),
        ("decimal", &whole, "2130706433", ip),
        (
            "last part",
            &format!("http://127.0.{{{{tok}}}}:{port}/x"),
            "0x15",
            &["127.0.0.21"],
        ),
        (
            "ipv6",
            &format!("http://[{{{{tok}}}}]:{port}/x"),
            "0:0:0:0:0:0:0:1",
            &["::1"],
        ),
        ("host and port", "http://{{tok}}/x", &server, ip),
        ("whole url", "{{tok}}", &url, &["127.0.0.1", "zq9k", "pp5r"]),
        ("upper case", &label, "ZQ9KWx", name),
        ("accent", &label, "Zq9k\u{e9}Wx", name),
        ("wide letters", &label, "\u{ff3a}q9k\u{ff37}x", name),
        ("soft hyphen", &label, "Z\u{ad}q9k", name),
        ("escape", &label, "Zq%39kWx", name),
        ("tab", &label, "Zq\t9kWx", name),
    ])
    .await;
}

// The advice outlives the mask, and only what the secret supplied is hidden.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_hint_keeps_its_advice_when_the_server_is_secret() {
    let port = crate::common::dead_port().to_string();
    for (url, secret, server) in [
        (
            format!("http://{{{{tok}}}}:{port}/x"),
            "127.0.0.1",
            format!("[redacted]:{port}"),
        ),
        (
            format!("http://{{{{tok}}}}:{port}/x"),
            "127.1",
            format!("[redacted]:{port}"),
        ),
        (
            "http://127.0.0.1:{{tok}}/x".to_owned(),
            port.as_str(),
            "127.0.0.1:[redacted]".to_owned(),
        ),
    ] {
        let (result, _) = sent(&get(&url, ""), secret).await;
        let error = result.error.as_ref().expect("fails");
        let want = format!(
            "http://{server}/x: Connection refused: Nothing is listening at {server}. Is the server running?"
        );
        for line in [error.hinted_line(), result.redact(&error.hinted_line())] {
            assert!(line.starts_with(&want), "{line}");
        }
        let reach = error
            .reach_failure()
            .expect("a connect failure")
            .to_string();
        assert_eq!(
            reach,
            format!("Couldn't reach {server}: connection refused")
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn text_beside_a_rewritten_secret_is_kept() {
    let h = format!("http://127.0.0.1:{}", crate::common::dead_port());
    for (tail, secret, want) in [
        // Whole in the parsed URL, so its parts are no secret of their own.
        ("/{{tok}}/users", "Zq9k/users", "/[redacted]/users"),
        (
            "/api/{{tok}}/list",
            "Zq9k/../Pp5RrHh",
            "/api/[redacted]/list",
        ),
        ("/a/./{{tok}}/b", "Zq9kWx", "/a/[redacted]/b"),
        ("/items/{{tok}}", "a\tb", "/[redacted]"),
        ("/items/list", "Zq9kWx", "/items/list"),
    ] {
        let (result, _) = sent(&get(&format!("{h}{tail}"), ""), secret).await;
        let error = result.error.as_ref().expect("fails").to_string();
        let want = if want == "/[redacted]" {
            format!("{h}[redacted]: ")
        } else {
            format!("{h}{want}: ")
        };
        assert!(error.starts_with(&want), "{tail} {secret:?}: {error}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_relative_redirect_that_cuts_a_secret_path_leaves_no_piece() {
    for location in ["../y", "http:../y"] {
        relative_redirect_leaves_no_piece(location).await;
    }
}

async fn relative_redirect_leaves_no_piece(location: &str) {
    let server = MockServer::start().await;
    Mock::given(path("/Zq9kWx/Pp5RrHh/x"))
        .respond_with(ResponseTemplate::new(302).insert_header("location", location))
        .mount(&server)
        .await;
    // The second hop outlasts the request's timeout, so the error names its URL.
    Mock::given(path("/Zq9kWx/y"))
        .respond_with(ResponseTemplate::new(200).set_delay(std::time::Duration::from_secs(30)))
        .mount(&server)
        .await;
    let url = format!("{}/{{{{tok}}}}/x", server.uri());
    let top = "settings:\n  followRedirects: true\n  maxRedirects: 5\n  timeout: 1500\n";
    let (result, log) = sent(&get(&url, top), "Zq9kWx/Pp5RrHh").await;
    let error = result.error.as_ref().expect("the second hop must time out");
    assert!(error.to_string().contains("/y"), "{error}");
    let found = leaks("redirect", &shown(&result, &log), &["zq9k", "pp5r"]);
    assert!(found.is_empty(), "{}", found.join("\n"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_script_that_sends_to_a_rewritten_secret_leaves_no_piece() {
    let port = crate::common::dead_port();
    let code = format!(
        "const tok = bru.getEnvVar('tok');\nawait bru.sendRequest({{ method: 'get', url: 'http://127.0.0.1:{port}/' + tok + '/x' }});"
    );
    let set_url = format!("req.setUrl('http://127.0.0.1:{port}/' + bru.getEnvVar('tok') + '/x');");
    let mut found = Vec::new();
    let nested =
        format!("const r = await bru.runRequest('n');\nconsole.log(JSON.stringify(r));\n{set_url}");
    for code in [code, set_url, nested] {
        let yaml = scripted(
            "r",
            &format!("http://127.0.0.1:{port}/x"),
            &script("before-request", &code),
            "",
        );
        let nested = get(&format!("http://127.0.0.1:{port}/{{{{tok}}}}/x"), "")
            .replace("name: r", "name: n");
        let files = [
            ("opencollection.yml", ROOT),
            ("r.yml", &yaml),
            ("n.yml", &nested),
        ];
        let dir = write_tree(&files);
        let log = SessionLog::new();
        let exec = ExecOptions::new().session_log(log.clone());
        let options = options("Zq9k\tWx/./Pp5RrHh");
        let (result, _) = send_full(dir.path(), "r.yml", on(), options, exec).await;
        assert!(result.error.is_some(), "the send must fail");
        found.extend(leaks(&code, &shown(&result, &log), &["zq9k", "pp5r"]));
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rewritten_secret_in_a_token_url_leaves_no_piece() {
    let port = crate::common::dead_port();
    let mut found = Vec::new();
    for (url, secret, marks) in [
        (
            format!("http://127.0.0.1:{port}/{{{{tok}}}}/token"),
            "Zq9kWx/./Pp5RrHh",
            &["zq9k", "pp5r"][..],
        ),
        (
            format!("http://{{{{tok}}}}:{port}/token"),
            "127.1",
            &["127.0.0.1"][..],
        ),
    ] {
        let auth = format!(
            "  auth:\n    type: oauth2\n    flow: client_credentials\n    accessTokenUrl: \"{url}\"\n    credentials:\n      clientId: app\n      clientSecret: s3cr3t-c\n"
        );
        let yaml = get("http://localhost:9/api", &auth);
        let (result, log) = sent(&yaml, secret).await;
        assert!(result.error.is_some(), "the token fetch must fail");
        found.extend(leaks(&url, &shown(&result, &log), marks));
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}

#[tokio::test]
async fn a_rewritten_secret_leaves_no_piece_when_a_session_cannot_connect() {
    let port = crate::common::dead_port();
    let mut found = Vec::new();
    for (server, tail, secret, marks) in [
        (
            format!("127.0.0.1:{port}"),
            "/{{tok}}/x",
            "Zq9k\tWx/./Pp5RrHh",
            &["zq9k", "pp5r"][..],
        ),
        (
            format!("{{{{tok}}}}:{port}"),
            "/x",
            "127.1",
            &["127.0.0.1"][..],
        ),
    ] {
        let ws = crate::websocket_session::item_with(
            ROOT,
            &format!("ws://{server}{tail}"),
            "",
            "",
            options(secret),
        );
        let Err(e) = crate::websocket_session::connect(&ws, apinata_core::WsOptions::new()).await
        else {
            panic!("the connect must fail");
        };
        let text = format!("{e} {e:?} {:?}", e.hinted_line());
        found.extend(leaks("websocket", &[("error", text)], marks));

        let sio = crate::socketio_target::sio_item(
            &format!("http://{server}{tail}"),
            "",
            "",
            options(secret),
        );
        let Err(e) = crate::socketio_connect::connect(&sio).await else {
            panic!("the connect must fail");
        };
        found.extend(leaks("socketio", &[("error", format!("{e} {e:?}"))], marks));

        let body = format!("  path: \"{tail}\"\n");
        let url = "http://127.0.0.1:9";
        let sio = crate::socketio_target::sio_item(url, &body, "", options(secret));
        let Err(e) = crate::socketio_connect::connect(&sio).await else {
            panic!("the connect must fail");
        };
        if tail.contains("tok") {
            let text = format!("{e} {e:?}");
            found.extend(leaks("socketio path", &[("error", text)], marks));
        }

        let under = format!("  url: \"http://{server}{tail}\"\n");
        let mcp = crate::common::mcp::mcp_item(ROOT, "http", &under, "", options(secret));
        let exec = crate::common::mcp::mcp_exec();
        let Err(e) = crate::common::mcp::connect(&mcp, &exec).await else {
            panic!("the connect must fail");
        };
        let reach = e.reach_failure().map(ToString::to_string);
        found.extend(leaks(
            "mcp",
            &[("error", format!("{e} {e:?} {reach:?}"))],
            marks,
        ));
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}

// A script is trusted with its own values, so it still reads the URL it sent to.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_script_still_reads_its_own_server_and_path() {
    let port = crate::common::dead_port();
    let code = "const host = bru.getEnvVar('tok');\ntry { await bru.sendRequest({ method: 'get', url: 'http://' + host + ':PORT/a/./b' }); } catch (e) { if (!String(e.message).includes('127.0.0.1:PORT/a/b')) throw new Error('masked'); }".replace("PORT", &port.to_string());
    let yaml = scripted(
        "r",
        &format!("http://127.0.0.1:{port}/x"),
        &script("before-request", &code),
        "",
    );
    let (result, _) = sent(&yaml, "127.1").await;
    let error = result.error.as_ref().expect("the closed port fails");
    assert!(error.connect_cause().is_some(), "{error}");
}

#[test]
fn masked_code_holds_no_piece_of_a_rewritten_secret() {
    let secret = "Zq9kWx/../Pp5RrHh";
    let yaml = get("http://127.0.0.1:9/{{tok}}/x", "");
    let dir = write_tree(&[("opencollection.yml", ROOT), ("r.yml", &yaml)]);
    let c = apinata_core::Collection::open(dir.path()).expect("opens");
    let ctx = apinata_core::VarContext::new(&c, options(secret)).expect("context");
    let request =
        apinata_core::resolve(crate::common::request(&c, "r.yml"), &ctx).expect("resolves");
    let target = "curl".parse().expect("a target");
    let code = apinata_core::generate_masked(&request, target, &[(secret, "<secret>")], "<secret>");
    assert!(code.contains("http://127.0.0.1:9/<secret>/x"), "{code}");
}
