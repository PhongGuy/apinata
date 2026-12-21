//! A secret that URL parsing rewrites hides the parts of the URL it stands in, wherever a URL is
//! shown, and never any text outside the URL.

use crate::common::dead_port;
use crate::network_support::{pki, tls_server};
use crate::script_support::{ROOT, on, script, scripted, send_full, write_tree};
use crate::session_log_support::entries;
use apinata_core::export::{HarExchange, har, sent_exchange};
use apinata_core::{
    Collection, ContextOptions, ExampleResponse, ExecOptions, Executor, GlobalProxy,
    NetworkSettings, PacSource, RequestResult, ResultsReport, SessionLog, VarContext, WsOptions,
    prepare_grpc, prepare_mcp, prepare_sio, prepare_ws,
};
use std::sync::Arc;
use std::time::{Duration, SystemTime};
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

// A secret no redirect can cut is masked where it stands, so the hop is still named.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_redirect_is_shown_when_its_secret_cannot_be_cut() {
    let server = redirects(&[("/api/Zq9kWx-7/x", "/en/Zq9kWx-7/y")], "/en/Zq9kWx-7/y").await;
    let url = format!("{}/api/{{{{tok}}}}/x", server.uri());
    let (result, _) = sent(&get(&url, FOLLOW), "Zq9kWx-7").await;
    let error = result.error.as_ref().expect("times out").to_string();
    let want = format!("{}/en/[redacted]/y: ", server.uri());
    assert!(error.starts_with(&want), "{error}");
}

// A hop may hold a piece of the secret anywhere, so no later URL of the send shows its path.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_redirect_that_moves_a_piece_of_a_secret_shows_no_path() {
    for (url, secret, from, to) in [
        (
            "/{{tok}}/x",
            "Zq9kWx/Pp5RrHh",
            "/Zq9kWx/Pp5RrHh/x",
            "/en/Zq9kWx/y",
        ),
        (
            "/{{tok}}/x",
            "Aa1/../Pp5RrHh",
            "/Pp5RrHh/x",
            "/en/Pp5RrHh/y",
        ),
        ("/x?k={{tok}}", "Zq9kWx#Pp5R", "/x", "/y?k=Zq9kWx"),
        ("/{{tok}}", "Zq9k?a=1#Pp5R", "/Zq9k", "/en/Zq9k"),
    ] {
        let last = to.split('?').next().expect("a path");
        let server = redirects(&[(from, to)], last).await;
        let yaml = get(&format!("{}{url}", server.uri()), FOLLOW);
        let (result, log) = sent(&yaml, secret).await;
        let error = result.error.as_ref().expect("times out").to_string();
        let want = format!("{}/[redacted]: ", server.uri());
        assert!(error.starts_with(&want), "{secret}: {error}");
        assert_absent(&shown(&result, &log), &["zq9k", "pp5r"]);
    }
}

// Auth in the query writes the whole query anew, which may respell a secret beside it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn query_auth_leaves_no_piece_of_a_rewritten_secret() {
    let port = dead_port();
    let auth = "  auth:\n    type: apikey\n    key: key\n    value: k1\n    placement: query\n";
    let url = format!("http://127.0.0.1:{port}/x?f=a:b&t={{{{tok}}}}");
    for (secret, want) in [
        ("Zq\t9kWx", "/[redacted]"),
        ("Zq%39kWx", "/x?f=a%3Ab&t=[redacted]&key=[redacted]"),
        ("Zq9kWx", "/x?f=a%3Ab&t=[redacted]&key=[redacted]"),
    ] {
        let (result, log) = sent(&get(&url, auth), secret).await;
        let logged = &entries(&log)[0].url;
        assert_eq!(
            *logged,
            format!("http://127.0.0.1:{port}{want}"),
            "{secret}"
        );
        assert_absent(&shown(&result, &log), &["zq9k"]);
    }
}

// A credential that auth writes into the query can be cut like one written in the URL.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_redirect_shows_no_piece_of_a_secret_that_query_auth_placed() {
    let key = "type: apikey\n    key: key\n    value: \"{{tok}}\"";
    let token = "type: oauth1\n    consumerKey: ck\n    consumerSecret: cs\n    accessToken: \"{{tok}}\"\n    accessTokenSecret: ts\n    signatureMethod: HMAC-SHA1";
    let named = "type: oauth1\n    consumerKey: \"app-{{tok}}\"\n    consumerSecret: cs\n    signatureMethod: HMAC-SHA1";
    for auth in [key, token, named] {
        let server = redirects(&[("/x", "/en/Zq9kWx/y")], "/en/Zq9kWx/y").await;
        let top = format!("  auth:\n    {auth}\n    placement: query\n{FOLLOW}");
        let yaml = get(&format!("{}/x", server.uri()), &top);
        let (result, log) = sent(&yaml, "Zq9kWx/Pp5R").await;
        let error = result.error.as_ref().expect("times out").to_string();
        let want = format!("{}/[redacted]: ", server.uri());
        assert!(error.starts_with(&want), "{error}");
        assert_absent(&shown(&result, &log), &["zq9k"]);
    }
}

// The callback is sent too, but a secret that is only its server has nothing to be cut at.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_secret_in_a_signed_callback_counts_after_its_server() {
    for (callback, secret, want) in [
        ("http://h.test/{{tok}}", "Zq9kWx/Pp5R", "/[redacted]: "),
        ("{{tok}}/back", "http://h.test", "/en/Zq9kWx/y?"),
    ] {
        let server = redirects(&[("/x", "/en/Zq9kWx/y")], "/en/Zq9kWx/y").await;
        let top = format!(
            "  auth:\n    type: oauth1\n    consumerKey: ck\n    consumerSecret: cs\n    callbackUrl: \"{callback}\"\n    signatureMethod: HMAC-SHA1\n    placement: query\n{FOLLOW}"
        );
        let (result, _) = sent(&get(&format!("{}/x", server.uri()), &top), secret).await;
        let error = result.error.as_ref().expect("times out").to_string();
        let want = format!("{}{want}", server.uri());
        assert!(error.starts_with(&want), "{error}");
    }
}

// The server of a base URL ends in no delimiter, so a secret one leaves every path readable.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_secret_server_alone_hides_no_later_path() {
    let server = redirects(&[("/x", "/login")], "/never").await;
    let auth = "  auth:\n    type: apikey\n    key: key\n    value: k1\n    placement: query\n";
    let yaml = get("{{tok}}/x", &format!("{auth}{FOLLOW}"));
    let (_, log) = sent(&yaml, &server.uri()).await;
    assert_eq!(entries(&log)[0].hops[1].url, "[redacted]/login");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_secret_socketio_server_alone_hides_no_later_path() {
    let server = redirects(&[("/socket.io/", "/login")], "/never").await;
    let item = crate::socketio_target::sio_item("{{tok}}", "", "", options(&server.uri()));
    let target = prepare_sio(&item.file, &item.ctx).expect("resolves");
    let log = SessionLog::new();
    let exec = Executor::new(ExecOptions::new().session_log(log.clone())).expect("executor");
    assert!(exec.connect_sio(&target, WsOptions::new()).await.is_err());
    assert_eq!(entries(&log)[0].hops[1].url, "[redacted]/login");
}

// Signing adds to the query of the first URL, which is still the first.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_signed_first_url_hides_only_the_secret() {
    let port = dead_port();
    let auth = "  auth:\n    type: oauth1\n    consumerKey: ck\n    consumerSecret: cs\n    signatureMethod: HMAC-SHA1\n    placement: query\n";
    for (url, secret, want) in [
        (
            "/api/{{tok}}/x",
            "ab+c/d==",
            "/api/[redacted]/x?oauth_consumer_key=",
        ),
        (
            "/api/{{tok}}/x?a=b:c",
            "ab+c/d==",
            "/api/[redacted]/x?a=<redacted>&oauth_",
        ),
        ("/x?{{tok}}", "Zq9kWx&Pp5R&Hh6J", "/[redacted]: "),
    ] {
        let yaml = get(&format!("http://127.0.0.1:{port}{url}"), auth);
        let (result, log) = sent(&yaml, secret).await;
        let error = result.error.as_ref().expect("refused").to_string();
        let want = format!("http://127.0.0.1:{port}{want}");
        assert!(error.starts_with(&want), "{secret}: {error}");
        assert_absent(&shown(&result, &log), &["zq9k", "pp5r", "c/d"]);
    }
}

// Encoding escapes what would split the secret, so it stands whole and only it is hidden.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_encoded_secret_hides_only_itself() {
    let port = dead_port();
    let on = "settings:\n  encodeUrl: true\n";
    for (url, secret, want) in [
        ("/{{tok}}/x", "Zq#9k", "/[redacted]/x"),
        ("/a\\\\b/{{tok}}/x", "Zq9k", "/a%5Cb/[redacted]/x"),
        ("/{{tok}}/x", "Zq%39kWx", "/[redacted]/x"),
    ] {
        let yaml = get(&format!("http://127.0.0.1:{port}{url}"), on);
        let (result, log) = sent(&yaml, secret).await;
        let logged = &entries(&log)[0].url;
        assert_eq!(
            *logged,
            format!("http://127.0.0.1:{port}{want}"),
            "{secret}"
        );
        assert_absent(&shown(&result, &log), &["zq9k"]);
    }
}

// The host a row maps is the parsed one, which a rewritten secret supplied.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_override_row_names_no_rewritten_secret_host() {
    let server = data_server().await;
    let root = format!(
        "{ROOT}extensions:\n  apinata:\n    hostOverrides:\n      - host: zq9kwx.test\n        address: 127.0.0.1\n"
    );
    let yaml = get(
        &format!("http://{{{{tok}}}}:{}/x", server.address().port()),
        "",
    );
    let exec = ExecOptions::new();
    let (result, log) = sent_in(&root, &yaml, options("Zq\t9kWx.test"), exec).await;
    assert!(result.response.is_some(), "{:?}", result.error);
    let row = entries(&log)[0].hops[0].override_from.clone();
    assert_eq!(row.as_deref(), Some("[redacted] -> 127.0.0.1"));
}

// Two hops may both hide their whole path, and the script's own URL is still told apart.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_script_is_not_told_that_its_own_url_failed_for_a_later_hop() {
    let server = redirects(&[("/Pp5RrHh/x", "/Pp5RrHh/y")], "/Pp5RrHh/y").await;
    let code = "try { await bru.sendRequest({ method: 'get', timeout: 1500, url: 'BASE/' + bru.getEnvVar('tok') + '/x' }); } catch (e) { bru.setVar('said', String(e.message)); }"
        .replace("BASE", &server.uri());
    let check = "if (bru.getVar('said').includes('Pp5RrHh')) throw new Error('own URL');";
    let scripts = script("before-request", &format!("{code} {check}"));
    let yaml = scripted("r", &format!("{}/z", server.uri()), &scripts, "");
    let (result, _) = sent(&yaml, "Zq9k/../Pp5RrHh").await;
    assert!(result.response.is_some(), "{:?}", result.error);
}

// The later hop can also fail before it is sent, while its proxy is looked up.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_script_is_not_told_that_its_own_url_failed_when_a_later_proxy_lookup_did() {
    let server = redirects(&[("/Pp5RrHh/x", "/Pp5RrHh/y")], "/never").await;
    let dir = write_tree(&[(
        "proxy.pac",
        "function FindProxyForURL(url, host) { while (url.slice(-2) === '/y') {} return 'DIRECT'; }",
    )]);
    let file = dir.path().join("proxy.pac");
    let source = PacSource::parse(file.to_str().expect("utf-8"), None).expect("source");
    let exec =
        ExecOptions::new().network(NetworkSettings::new().proxy(GlobalProxy::Pac { source }));
    let code = "let said = ''; try { await bru.sendRequest({ method: 'get', timeout: 800, url: 'BASE/' + bru.getEnvVar('tok') + '/x' }); } catch (e) { said = String(e.message); } if (!said.includes('timed out') || said.includes('Pp5RrHh')) throw new Error('own URL');"
        .replace("BASE", &server.uri());
    let scripts = script("before-request", &code);
    let yaml = scripted("r", &format!("{}/z", server.uri()), &scripts, "");
    let (result, _) = sent_in(ROOT, &yaml, options("Zq9k/../Pp5RrHh"), exec).await;
    assert!(result.response.is_some(), "{:?}", result.error);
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
    let (result, log) = sent_in(&root, &yaml, options("Zq\t9kWx.test"), exec).await;
    let error = result.error.as_ref().expect("refused").to_string();
    assert!(error.contains("not valid for name"), "{error}");
    assert_absent(&shown(&result, &log), &["zq9kwx"]);
}

// A port that forwards to `to` until the returned set is dropped, which ends every connection.
async fn forwarder(to: std::net::SocketAddr) -> (u16, tokio::task::JoinSet<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("binds");
    let port = listener.local_addr().expect("an address").port();
    let mut tasks = tokio::task::JoinSet::new();
    tasks.spawn(async move {
        let mut open = tokio::task::JoinSet::new();
        while let Ok((mut near, _)) = listener.accept().await {
            open.spawn(async move {
                let mut far = tokio::net::TcpStream::connect(to).await.expect("connects");
                let _ = tokio::io::copy_bidirectional(&mut near, &mut far).await;
            });
        }
    });
    (port, tasks)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_call_to_a_dead_server_names_no_secret_host() {
    let server = crate::common::mcp_json::json_server().await;
    let (port, mut tasks) = forwarder(*server.address()).await;
    let under = format!("  url: \"http://{{{{tok}}}}:{port}/mcp\"\n");
    let item = crate::common::mcp::mcp_item(ROOT, "http", &under, "", options("127.1"));
    let session = crate::common::mcp::open(&item).await;
    tasks.shutdown().await;
    let error = session
        .call_tool("add", "{}")
        .await
        .expect_err("the server is gone");
    let text = format!("{error} {error:?}");
    assert!(text.contains("http://[redacted]"), "{text}");
    assert_absent(&text, &["127.0.0.1"]);
}

// Every URL a result shows of its send hides the parts a rewritten secret stood in.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_answered_result_shows_no_piece_of_a_rewritten_secret() {
    let server = data_server().await;
    let url = format!("{}/{{{{tok}}}}/x", server.uri());
    let (result, _) = sent(&get(&url, ""), "Zq9kWx/../Pp5RrHh").await;
    let response = result.response.as_ref().expect("answered");
    let hop = &response.timeline()[0];
    let label = format!("127.0.0.1:{}/[redacted]", server.address().port());
    assert_eq!(result.hop_label(hop), label);
    let exchange = sent_exchange(response, SystemTime::now(), &[]).expect("exports");
    let text = [
        result.redact_url(response.url()),
        result.hide_url_parts(&hop.url),
        format!("{result:?}"),
        har(&exchange),
    ];
    assert_absent(&text.join("\n").to_ascii_lowercase(), &["pp5r"]);
    assert!(text[1].ends_with("/[redacted]"), "{}", text[1]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_result_shows_no_piece_of_a_rewritten_secret() {
    let server = redirects(&[("/Pp5RrHh/x", "/Pp5RrHh/y")], "/Pp5RrHh/y").await;
    let url = format!("{}/{{{{tok}}}}/x", server.uri());
    let (result, _) = sent(&get(&url, FOLLOW), "Zq9kWx/../Pp5RrHh").await;
    assert!(result.error.is_some(), "{result:?}");
    let hops = result.timeline.iter();
    let mut text: Vec<String> = hops
        .flat_map(|h| [result.hop_label(h), result.redact_url(&h.url)])
        .collect();
    text.push(format!("{result:?}"));
    assert!(text.len() > 2, "{text:?}");
    assert_absent(&text.join("\n").to_ascii_lowercase(), &["pp5r"]);
}

// A script trusted with its own URL may still leave the error uncaught, which the result shows.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_uncaught_script_send_error_shows_no_piece_of_a_rewritten_secret() {
    let server = data_server().await;
    let port = dead_port();
    let code = format!(
        "await bru.sendRequest({{ method: 'get', url: 'http://127.0.0.1:{port}/' + bru.getEnvVar('tok') + '/x' }});"
    );
    for phase in ["before-request", "after-response"] {
        let scripts = script(phase, &code);
        let yaml = scripted("r", &format!("{}/z", server.uri()), &scripts, "");
        let (result, log) = sent(&yaml, "Zq9kWx/../Pp5RrHh").await;
        let console = result.redacted_console().into_iter().map(|c| c.text);
        let text = format!(
            "{}\n{}",
            shown(&result, &log),
            console.collect::<Vec<_>>().join("\n")
        );
        assert!(
            text.contains("could not connect") || text.contains("refused"),
            "{phase}: {text}"
        );
        assert_absent(&text.to_ascii_lowercase(), &["pp5r"]);
    }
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

// A secret the caller does not mask still hides the parts that hold what is left of it.
#[test]
fn masked_code_hides_the_parts_of_a_rewritten_secret_it_was_not_given() {
    let secret = "Zq9kWx/../Pp5RrHh";
    let yaml = get("http://127.0.0.1:9/{{tok}}/x", "");
    let dir = write_tree(&[("opencollection.yml", ROOT), ("r.yml", &yaml)]);
    let c = apinata_core::Collection::open(dir.path()).expect("opens");
    let ctx = apinata_core::VarContext::new(&c, options(secret)).expect("context");
    let request =
        apinata_core::resolve(crate::common::request(&c, "r.yml"), &ctx).expect("resolves");
    let target = "curl".parse().expect("a target");
    let masks = [("another-value", "<other>")];
    let code = apinata_core::generate_masked(&request, target, &masks, "<secret>");
    assert_absent(&code.to_ascii_lowercase(), &["pp5r"]);
}

// A redirect that answers, so the response holds a later hop.
async fn redirect_then_data(from: &str, to: &str) -> MockServer {
    let server = MockServer::start().await;
    let moved = ResponseTemplate::new(302).insert_header("location", to);
    Mock::given(path(from))
        .respond_with(moved)
        .mount(&server)
        .await;
    let data = ResponseTemplate::new(200).set_body_raw("{\"data\": 1}", "application/json");
    Mock::given(any()).respond_with(data).mount(&server).await;
    server
}

// What every shown header of `result`'s hops and response says, masked as the result masks it.
fn shown_headers(result: &RequestResult) -> String {
    let response = result.response.as_ref();
    let hops = response.map_or(&result.timeline[..], |r| r.timeline());
    let pairs = hops.iter().flat_map(|h| &h.response_headers);
    let pairs = pairs.chain(response.map_or(&[][..], |r| r.headers()));
    let shown = pairs.map(|(n, v)| format!("{n}: {}", result.redact_header(n, v)));
    shown.collect::<Vec<_>>().join("\n").to_ascii_lowercase()
}

// Every response header the session log kept for its hops.
fn logged_headers(log: &SessionLog) -> String {
    let entries = entries(log);
    let pairs = (entries.iter()).flat_map(|e| e.hops.iter().flat_map(|h| &h.response_headers));
    let lines = pairs.map(|(name, value)| format!("{name}: {value}"));
    lines.collect::<Vec<_>>().join("\n")
}

// A Location names a URL of the send, so it hides the parts its hop's URL hides.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_location_shows_no_piece_of_a_rewritten_secret() {
    let secret = "Zq9kWx/../Pp5RrHh";
    let server = redirect_then_data("/api/Pp5RrHh/x", "/api/Pp5RrHh/x/").await;
    let url = format!("{}/api/{{{{tok}}}}/x", server.uri());
    let (followed, log) = sent(&get(&url, FOLLOW), secret).await;
    let response = followed.response.as_ref().expect("answered");
    assert_eq!(response.timeline().len(), 2);
    let text = format!(
        "{}\n{response:?}\n{}",
        shown_headers(&followed),
        logged_headers(&log)
    );
    assert!(text.contains("location: /[redacted]"), "{text}");
    assert_absent(&text.to_ascii_lowercase(), &["pp5r"]);

    let stay = "settings:\n  followRedirects: false\n";
    let (stopped, log) = sent(&get(&url, stay), secret).await;
    let response = stopped.response.as_ref().expect("answered");
    assert_eq!(response.status(), 302);
    let exchange = sent_exchange(response, SystemTime::now(), &[]).expect("exports");
    let example = ExampleResponse::from_response(response);
    let head = apinata_core::response_view::head(response, &|t| stopped.redact(t));
    let text = format!(
        "{}\n{}\n{:?}\n{}\n{head}",
        shown_headers(&stopped),
        har(&exchange),
        example.headers,
        logged_headers(&log)
    );
    assert_absent(&text.to_ascii_lowercase(), &["pp5r"]);
}

// Masked code generation is given one secret, and still hides what is left of another.
#[test]
fn masked_code_hides_a_second_rewritten_secret() {
    let yaml = get("http://127.0.0.1:9/{{tok}}/{{two}}/x", "");
    let dir = write_tree(&[("opencollection.yml", ROOT), ("r.yml", &yaml)]);
    let c = apinata_core::Collection::open(dir.path()).expect("opens");
    let options = options("Zq9kWx/../Pp5RrHh").sensitive_env_var("two", "Ab3dEf/../Gh7JkLm");
    let ctx = apinata_core::VarContext::new(&c, options).expect("context");
    let request =
        apinata_core::resolve(crate::common::request(&c, "r.yml"), &ctx).expect("resolves");
    let target = "curl".parse().expect("a target");
    let masks = [("Zq9kWx/../Pp5RrHh", "<secret>")];
    let code = apinata_core::generate_masked(&request, target, &masks, "<secret>");
    assert_absent(&code.to_ascii_lowercase(), &["gh7j", "pp5r"]);
}
