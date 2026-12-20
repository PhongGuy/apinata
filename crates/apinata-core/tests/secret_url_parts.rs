//! A secret that URL parsing rewrites hides the parts of the URL it stands in, wherever a URL is
//! shown, and never any text outside the URL.

use crate::common::dead_port;
use crate::network_support::{pki, tls_server};
use crate::script_support::{ROOT, on, script, scripted, send_full, write_tree};
use crate::session_log_support::entries;
use apinata_core::export::{HarExchange, har};
use apinata_core::{
    Collection, ContextOptions, ExecOptions, GlobalProxy, NetworkSettings, RequestResult,
    ResultsReport, SessionLog, VarContext, prepare_grpc, prepare_mcp, prepare_sio, prepare_ws,
};
use std::sync::Arc;
use std::time::Duration;
use wiremock::matchers::{any, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const FOLLOW: &str = "settings:\n  followRedirects: true\n  maxRedirects: 5\n  timeout: 1500\n";

fn options(secret: &str) -> ContextOptions {
    ContextOptions::new().sensitive_env_var("tok", secret)
}

fn get(url: &str, top: &str) -> String {
    format!(
        "info:\n  name: r\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"{url}\"\n{top}"
    )
}

async fn sent_in(
    root: &str,
    yaml: &str,
    ctx: ContextOptions,
    exec: ExecOptions,
) -> (RequestResult, SessionLog) {
    let dir = write_tree(&[("opencollection.yml", root), ("r.yml", yaml)]);
    let log = SessionLog::new();
    let (result, _) = send_full(
        dir.path(),
        "r.yml",
        on(),
        ctx,
        exec.session_log(log.clone()),
    )
    .await;
    (result, log)
}

async fn sent(yaml: &str, secret: &str) -> (RequestResult, SessionLog) {
    sent_in(ROOT, yaml, options(secret), ExecOptions::new()).await
}

// What the reports, the error and the URLs of the log say of `result`, as one text. A response
// header is the server's own text, which is masked by value only.
fn shown(result: &RequestResult, log: &SessionLog) -> String {
    let report = ResultsReport::new(Vec::new(), [result]);
    let mut out = format!("{}\n{}", report.to_json(), report.to_html("t"));
    if let Some(e) = &result.error {
        out.push_str(&format!("\n{e}\n{e:?}\n{}", e.hinted_line()));
    }
    for entry in entries(log) {
        let hops = entry.hops.iter().map(|hop| &hop.url);
        for text in hops.chain(&entry.error).chain([&entry.url]) {
            out.push_str(&format!("\n{text}"));
        }
    }
    out.to_ascii_lowercase()
}

#[track_caller]
fn assert_absent(text: &str, marks: &[&str]) {
    for mark in marks {
        let at = text.find(&mark.to_ascii_lowercase());
        let near = at.map(|at| text[..at].chars().rev().take(80).collect::<String>());
        let near = near.map(|n| n.chars().rev().collect::<String>());
        assert!(at.is_none(), "{mark:?} shows after {near:?}");
    }
}

// A server that answers every path with `{"data": 1}` and a cookie.
async fn data_server() -> MockServer {
    let server = MockServer::start().await;
    let reply = ResponseTemplate::new(200)
        .insert_header("set-cookie", "sid=1")
        .insert_header("x-data", "data")
        .set_body_raw("{\"data\": 1}", "application/json");
    Mock::given(any()).respond_with(reply).mount(&server).await;
    server
}

// The port written with a zero stands for a default port: parsing rewrites the authority.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rewritten_base_url_masks_no_text_outside_the_url() {
    let server = data_server().await;
    let port = server.address().port();
    let secret = format!("http://127.0.0.1:0{port}/data");
    let (result, log) = sent(&get("{{tok}}/metadata", ""), &secret).await;
    let response = result.response.as_ref().expect("answered");
    assert_eq!(result.redact(response.text()), "{\"data\": 1}");
    assert_eq!(result.redact_header("x-data", "data"), "data");
    let want = "http://[redacted]:[redacted]/[redacted]";
    let entry = &entries(&log)[0];
    assert_eq!(
        (entry.url.as_str(), entry.hops[0].url.as_str()),
        (want, want)
    );
    assert_eq!(entry.response_body.text, "{\"data\": 1}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_logged_exchange_exports_with_the_same_parts_hidden() {
    let server = data_server().await;
    let url = format!("{}/{{{{tok}}}}/x", server.uri());
    let (result, log) = sent(&get(&url, ""), "Zq9kWx/../Pp5RrHh").await;
    assert!(result.response.is_some(), "{:?}", result.error);
    let logged = HarExchange::from_network_entry(&entries(&log)[0]).expect("a response");
    assert!(har(&logged).contains("/[redacted]\""), "{logged:?}");
    assert_absent(&har(&logged).to_ascii_lowercase(), &["pp5r"]);
}

// Serves a redirect from each path to its location; `last` never answers in time.
async fn redirects(steps: &[(&str, &str)], last: &str) -> MockServer {
    let server = MockServer::start().await;
    for (from, to) in steps {
        let to = to.replace("HOST", &server.uri());
        Mock::given(path(*from))
            .respond_with(ResponseTemplate::new(302).insert_header("location", to.as_str()))
            .mount(&server)
            .await;
    }
    Mock::given(path(last))
        .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(30)))
        .mount(&server)
        .await;
    server
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_redirect_that_keeps_part_of_a_secret_path_hides_the_rest() {
    let first = "/Zq9kWx/Pp5RrHh/x";
    let echo = "../y?back=%2FZq9kWx%2FPp5RrHh%2Fx";
    let cases: [(&str, &[(&str, &str)]); 3] = [
        ("echo", &[(first, echo)]),
        ("absolute", &[(first, "HOST/Zq9kWx/y")]),
        ("twice", &[(first, "HOST/Zq9kWx/z"), ("/Zq9kWx/z", "y")]),
    ];
    for (case, steps) in cases {
        let server = redirects(steps, "/Zq9kWx/y").await;
        let url = format!("{}/{{{{tok}}}}/x", server.uri());
        let (result, log) = sent(&get(&url, FOLLOW), "Zq9kWx/Pp5RrHh").await;
        let error = result.error.as_ref().expect("times out").to_string();
        let want = format!("{}/[redacted]: ", server.uri());
        assert!(error.starts_with(&want), "{case}: {error}");
        assert_absent(&shown(&result, &log), &["zq9k", "pp5r"]);
    }
}

// Only what the secret supplied is hidden, so a hop elsewhere on the server is still named.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_redirect_away_from_a_secret_path_is_shown() {
    let server = redirects(&[("/api/Pp5RrHh/x", "/api/login?next=1")], "/api/login").await;
    let url = format!("{}/api/{{{{tok}}}}/x", server.uri());
    let (result, _) = sent(&get(&url, FOLLOW), "Zq9kWx/../Pp5RrHh").await;
    let error = result.error.as_ref().expect("times out").to_string();
    let want = format!("{}/api/login?next=<redacted>: ", server.uri());
    assert!(error.starts_with(&want), "{error}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_secret_that_holds_userinfo_hides_the_parts_it_spans() {
    let closed = dead_port();
    let server = MockServer::start().await;
    let to = format!("https://127.0.0.1:{closed}/Zq9kWx/x");
    Mock::given(path("/Zq9kWx/x"))
        .respond_with(ResponseTemplate::new(302).insert_header("location", to.as_str()))
        .mount(&server)
        .await;
    let secret = format!("u:pw@127.0.0.1:{}/Zq9kWx", server.address().port());
    let (result, log) = sent(&get("http://{{tok}}/x", FOLLOW), &secret).await;
    let error = result.error.as_ref().expect("refused").to_string();
    let want = format!("https://[redacted]:{closed}/[redacted]: ");
    assert!(error.starts_with(&want), "{error}");
    assert_absent(&shown(&result, &log), &["zq9k"]);
}

// A proxy a secret names is never spelled out, however it was written.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_secret_proxy_host_is_hidden_in_a_proxy_error() {
    let root = |host: &str| {
        format!(
            "{ROOT}config:\n  proxy:\n    inherit: false\n    config:\n      protocol: http\n      hostname: \"{host}\"\n      port: \"{}\"\n",
            dead_port()
        )
    };
    let yaml = get("http://api.test/x", "");
    for secret in ["127.1", "127.0.0.1"] {
        let exec = ExecOptions::new();
        let (result, log) = sent_in(&root("{{tok}}"), &yaml, options(secret), exec).await;
        let error = result
            .error
            .as_ref()
            .expect("the proxy is down")
            .to_string();
        assert!(error.contains("[redacted]"), "{error}");
        assert_absent(&shown(&result, &log), &["127.0.0.1"]);
    }
}

// What only the environment supplies is ordinary text, and the error is of no use without it.
// Another variable with the same value changes nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_environment_value_never_hides_the_server_or_the_proxy() {
    let port = dead_port().to_string();
    let env = || {
        let vars = [
            ("HOST", "127.1"),
            ("OTHER", "127.1"),
            ("P", &port),
            ("Q", &port),
        ];
        options("127.1.").process_env(vars)
    };
    let proxied = |host: &str| {
        format!(
            "{ROOT}config:\n  proxy:\n    inherit: false\n    config:\n      protocol: http\n      hostname: \"{host}\"\n      port: \"{{{{process.env.P}}}}\"\n"
        )
    };
    let yaml = get("http://api.test/x", "");
    for (host, shown) in [("{{process.env.HOST}}", true), ("{{tok}}", false)] {
        let (result, _) = sent_in(&proxied(host), &yaml, env(), ExecOptions::new()).await;
        let error = result
            .error
            .as_ref()
            .expect("the proxy is down")
            .to_string();
        assert_eq!(error.contains("proxy http://127.0.0.1:"), shown, "{error}");
    }
    let read = script("before-request", "bru.getProcessEnv('HOST');");
    let set = script(
        "before-request",
        "req.setUrl(`http://${bru.getProcessEnv('HOST')}:${bru.getProcessEnv('P')}/x`);",
    );
    for scripts in ["", &read, &set] {
        let url = "http://{{process.env.HOST}}:{{process.env.P}}/x";
        let yaml = scripted("r", url, scripts, "");
        let (result, _) = sent_in(ROOT, &yaml, env(), ExecOptions::new()).await;
        let error = result.error.as_ref().expect("refused").to_string();
        let want = format!("http://127.0.0.1:{port}/x: ");
        assert!(error.starts_with(&want), "{scripts}: {error}");
    }
}

// What parsing leaves of a secret is no secret of its own, so no guard refuses a host over it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rewritten_secret_does_not_make_an_unrelated_host_secret() {
    let server = data_server().await;
    let port = server.address().port();
    let code = format!(
        "try {{ await bru.sendRequest({{ method: 'get', url: 'http://127.0.0.1:{}/' + bru.getEnvVar('tok') }}); }} catch (e) {{}}",
        dead_port()
    );
    let yaml = scripted(
        "r",
        &format!("http://{{{{h}}}}:{port}/x"),
        &script("before-request", &code),
        "",
    );
    let exec = ExecOptions::new().host_policy(Arc::new(|_: &str| true));
    let ctx = options("Zq9k/../localhost").env_var("h", "localhost");
    let (result, _) = sent_in(ROOT, &yaml, ctx, exec).await;
    assert!(result.error.is_none(), "{:?}", result.error);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_hint_names_the_server_beside_a_hidden_path() {
    let port = dead_port();
    for (url, secret) in [
        ("/{{tok}}", "abc/./d"),
        ("/{{tok}}", "a/../x"),
        ("{{tok}}/x", "/Zq9kWx"),
        ("{{tok}}", "/Zq9kWx/./Pp5R"),
    ] {
        let url = format!("http://127.0.0.1:{port}{url}");
        let (result, _) = sent(&get(&url, ""), secret).await;
        let error = result.error.as_ref().expect("refused");
        let want = format!("Nothing is listening at 127.0.0.1:{port}. Is the server running?");
        for line in [error.hinted_line(), result.redact(&error.hinted_line())] {
            assert!(line.contains(&want), "{secret}: {line}");
            assert!(line.contains(&format!(":{port}/[redacted]")), "{line}");
        }
    }
}

// A secret that only occurs in a host takes itself out of it, not the host's other names.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hint_keeps_the_names_beside_a_secret_in_the_host() {
    let port = dead_port();
    let yaml = get(&format!("http://admin.localhost:{port}/x"), "");
    let yaml = yaml.replace(
        "  method: GET\n",
        "  method: GET\n  headers:\n    - name: x-user\n      value: \"{{tok}}\"\n",
    );
    let (result, _) = sent(&yaml, "admin").await;
    let error = result.error.as_ref().expect("fails").to_string();
    let want = format!("http://[redacted].localhost:{port}/x: ");
    assert!(error.starts_with(&want), "{error}");
}

#[tokio::test]
async fn a_socketio_secret_in_the_path_and_the_query_hides_both() {
    let port = dead_port();
    let item = crate::socketio_target::sio_item(
        &format!("http://127.0.0.1:{port}/?k={{{{tok}}}}"),
        "  path: \"/{{tok}}/io\"\n",
        "",
        options("Zq9kWx/../Pp5RrHh"),
    );
    let target = prepare_sio(&item.file, &item.ctx).expect("resolves");
    assert_absent(&target.url().to_ascii_lowercase(), &["zq9k", "pp5r"]);
    let Err(e) = crate::socketio_connect::connect(&item).await else {
        panic!("the connect must fail");
    };
    assert_absent(
        &format!("{e} {e:?}").to_ascii_lowercase(),
        &["zq9k", "pp5r"],
    );
}

#[test]
fn every_session_target_shows_its_url_with_the_parts_hidden() {
    let secret = "Zq9kWx/../Pp5RrHh";
    let ws =
        crate::websocket_session::item_with(ROOT, "ws://h.test/{{tok}}/x", "", "", options(secret));
    let ws = prepare_ws(&ws.file, &ws.ctx).expect("resolves");
    assert_eq!(ws.url(), "ws://h.test/[redacted]");

    let under = "  url: \"http://h.test/{{tok}}/x\"\n";
    let mcp = crate::common::mcp::mcp_item(ROOT, "http", under, "", options(secret));
    let mcp = prepare_mcp(&mcp.file, &mcp.ctx, std::path::Path::new(".")).expect("resolves");
    assert_eq!(mcp.url(), Some("http://h.test/[redacted]"));

    let grpc = "info:\n  name: g\n  type: grpc\n  seq: 1\ngrpc:\n  url: \"grpc://h.test/{{tok}}\"\n  method: /a.B/C\n";
    let dir = write_tree(&[("opencollection.yml", ROOT), ("g.yml", grpc)]);
    let c = Collection::open(dir.path()).expect("opens");
    let ctx = VarContext::new(&c, options(secret)).expect("context");
    let grpc = prepare_grpc(crate::common::request(&c, "g.yml"), &ctx).expect("resolves");
    assert_eq!(grpc.url(), "grpc://h.test/[redacted]");
}

// The scheme a session is written with is replaced before its URL is parsed.
#[test]
fn a_secret_that_is_a_whole_session_url_is_hidden() {
    for (secret, marks) in [
        ("ws://Zq9k.test/Pp5RrHh/./x", &["zq9k", "pp5r"][..]),
        ("ws://Zq9k.test/Pp5RrHh", &["zq9k", "pp5r"][..]),
    ] {
        let ws = crate::websocket_session::item_with(ROOT, "{{tok}}", "", "", options(secret));
        let ws = prepare_ws(&ws.file, &ws.ctx).expect("resolves");
        assert_absent(&ws.url().to_ascii_lowercase(), marks);
    }
    for secret in ["grpc://Zq9k.test/Pp5RrHh/./x", "grpc://Zq9k.test/Pp5RrHh"] {
        let grpc = "info:\n  name: g\n  type: grpc\n  seq: 1\ngrpc:\n  url: \"{{tok}}\"\n  method: /a.B/C\n";
        let dir = write_tree(&[("opencollection.yml", ROOT), ("g.yml", grpc)]);
        let c = Collection::open(dir.path()).expect("opens");
        let ctx = VarContext::new(&c, options(secret)).expect("context");
        let grpc = prepare_grpc(crate::common::request(&c, "g.yml"), &ctx).expect("resolves");
        assert_absent(&grpc.url().to_ascii_lowercase(), &["zq9k", "pp5r"]);
    }
}

// The certificate check names the host it expected, which is the one the secret supplied.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_certificate_error_does_not_name_a_secret_host() {
    let tls = tls_server(false).await;
    let root = format!(
        "{ROOT}extensions:\n  apinata:\n    hostOverrides:\n      - host: zq9kwx.test\n        address: 127.0.0.1\n"
    );
    let yaml = get(&format!("https://{{{{tok}}}}:{}/x", tls.port), "");
    let network = NetworkSettings::new()
        .proxy(GlobalProxy::Off)
        .ca_file(Some(pki("ca.pem")));
    let exec = ExecOptions::new().network(network);
    let (result, log) = sent_in(&root, &yaml, options("Zq%39kWx.test"), exec).await;
    let error = result.error.as_ref().expect("refused").to_string();
    assert!(error.contains("not valid for name"), "{error}");
    assert_absent(&shown(&result, &log), &["zq9kwx"]);
}
