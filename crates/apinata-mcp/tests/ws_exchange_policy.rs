//! ws_exchange under the host policy, the session redactor and the send refusal.

use crate::common::ws_peer::{Frame, Reply, Script, Then, peer};
use crate::common::{ROOT, TestServer};
use crate::ws_exchange::{start, ws_item};
use serde_json::json;

fn root_with_override(host: &str, address: &str) -> String {
    format!(
        "{ROOT}extensions:\n  apinata:\n    hostOverrides:\n      - host: \"{host}\"\n        address: \"{address}\"\n"
    )
}

#[tokio::test]
async fn a_non_local_host_override_files_an_approval_and_connects_nowhere() {
    let server = TestServer::start(&[
        (
            "opencollection.yml",
            &root_with_override("api.test", "203.0.113.5"),
        ),
        ("w.yml", &ws_item("ws://api.test:9/ws", "", "")),
    ])
    .await;
    let e = server.err("ws_exchange", json!({"path": "w.yml"})).await;
    assert!(
        e.contains("`203.0.113.5`") && e.contains("`api.test`"),
        "{e}"
    );
    let pending = server.inbox().pending().expect("inbox");
    assert_eq!(pending.len(), 1, "{pending:?}");
    assert_eq!(pending[0].host, "203.0.113.5");
}

#[tokio::test]
async fn an_untrusted_host_is_filed_like_a_send() {
    let server = start("wss://api.example.com/ws", "", "").await;
    let e = server.err("ws_exchange", json!({"path": "w.yml"})).await;
    assert!(e.contains("`api.example.com`"), "{e}");
    assert_eq!(
        server.inbox().pending().expect("inbox")[0].host,
        "api.example.com"
    );
}

#[tokio::test]
async fn a_redirect_to_an_untrusted_host_is_filed_and_not_followed() {
    let p =
        peer(Script::open(Then::Echo).route("/hop", Reply::Redirect(302, "http://203.0.113.5/ws")))
            .await;
    let server = start(&p.ws("/hop"), "", "").await;
    let e = server.err("ws_exchange", json!({"path": "w.yml"})).await;
    assert!(e.contains("203.0.113.5"), "{e}");
    assert_eq!(server.inbox().pending().expect("inbox").len(), 1);
    assert_eq!(p.seen.with_prefix("path: "), ["/hop"]);
}

#[tokio::test]
async fn a_fronted_host_header_is_refused_before_connecting() {
    let p = peer(Script::open(Then::Echo)).await;
    let under = "  headers:\n    - name: Host\n      value: other.test\n";
    let server = start(&p.ws("/ws"), under, "").await;
    let e = server.err("ws_exchange", json!({"path": "w.yml"})).await;
    assert!(e.contains("differs from the URL's host"), "{e}");
    assert!(p.seen.lines().is_empty());
}

#[tokio::test]
async fn an_echoed_secret_is_masked() {
    const SECRET: &str = "s3cr3t-token-value";
    let p = peer(Script::open(Then::Echo)).await;
    let under = "  message:\n    type: text\n    data: \"{{token}}\"\n";
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        (
            "environments/dev.yml",
            "name: dev\nvariables:\n  - name: token\n    secret: true\n",
        ),
        ("w.yml", &ws_item(&p.ws("/ws"), under, "")),
    ])
    .await;
    server.set_secret("dev", "token", SECRET);
    let r = server
        .ok(
            "ws_exchange",
            json!({"path": "w.yml", "environment": "dev", "until": {"idle_ms": 300}}),
        )
        .await;
    assert_eq!(p.seen.with_prefix("recv: "), [SECRET]);
    assert_eq!(r["received"], 1);
    assert!(!r.to_string().contains(SECRET), "{r}");
}

#[tokio::test]
async fn a_secret_in_the_url_query_never_shows_in_a_result_or_a_refusal() {
    const SECRET: &str = "q-s3cr3t-value";
    const DEV: &str = "name: dev\nvariables:\n  - name: token\n    secret: true\n";
    let p = peer(Script::open(Then::Echo)).await;
    let local = format!("{}?key={{{{token}}}}", p.ws("/ws"));
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", DEV),
        ("w.yml", &ws_item(&local, "", "")),
        (
            "far.yml",
            &ws_item("wss://api.example.com/ws?key={{token}}", "", ""),
        ),
    ])
    .await;
    server.set_secret("dev", "token", SECRET);
    let args =
        json!({"path": "w.yml", "environment": "dev", "messages": [], "until": {"idle_ms": 200}});
    let r = server.ok("ws_exchange", args).await;
    assert!(r["url"].as_str().unwrap().starts_with(&p.ws("/ws")), "{r}");
    assert!(!r.to_string().contains(SECRET), "{r}");
    let e = server
        .err(
            "ws_exchange",
            json!({"path": "far.yml", "environment": "dev"}),
        )
        .await;
    assert!(
        e.contains("`api.example.com`") && !e.contains(SECRET),
        "{e}"
    );
}

#[tokio::test]
async fn a_secret_as_close_reason_subprotocol_or_refused_path_is_masked() {
    const SECRET: &str = "p-s3cr3t-value";
    const DEV: &str = "name: dev\nvariables:\n  - name: token\n    secret: true\n";
    let script = Script::open(Then::Say(vec![Frame::Close(4001, SECRET)]))
        .route("/chat", Reply::Accept(Some(SECRET)));
    let p = peer(script).await;
    let offer = "  headers:\n    - name: Sec-WebSocket-Protocol\n      value: \"{{token}}\"\n";
    let missing = format!("{}/{{{{token}}}}", p.ws("/missing"));
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", DEV),
        ("c.yml", &ws_item(&p.ws("/chat"), offer, "")),
        ("x.yml", &ws_item(&missing, "", "")),
    ])
    .await;
    server.set_secret("dev", "token", SECRET);
    let r = server
        .ok(
            "ws_exchange",
            json!({"path": "c.yml", "environment": "dev", "messages": []}),
        )
        .await;
    assert_eq!(r["close"]["code"], 4001, "{r}");
    assert!(!r.to_string().contains(SECRET), "{r}");
    let e = server
        .err(
            "ws_exchange",
            json!({"path": "x.yml", "environment": "dev"}),
        )
        .await;
    assert!(e.contains("404") && !e.contains(SECRET), "{e}");
}

#[tokio::test]
async fn placed_and_derived_credentials_never_show() {
    const KEY: &str = "apikey-literal-v4lue";
    const JWT_SECRET: &str = "jwt-ws-secret-77";
    const DEV: &str = "name: dev\nvariables:\n  - name: jwt_secret\n    secret: true\n";
    // A signed JWT is base64url JSON, so every token starts with the encoded `{"`.
    const JWT_START: &str = "eyJ";
    let p = peer(Script::open(Then::Echo)).await;
    let apikey =
        format!("  auth:\n    type: apikey\n    key: k\n    value: {KEY}\n    placement: query\n");
    let jwt = "  auth:\n    type: jwt\n    algorithm: HS256\n    secret: \"{{jwt_secret}}\"\n    payload: '{\"sub\":\"me\"}'\n    placement: query\n    queryParamKey: jwt\n";
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", DEV),
        ("k.yml", &ws_item(&p.ws("/ws"), &apikey, "")),
        ("j.yml", &ws_item(&p.ws("/ws"), jwt, "")),
        ("kx.yml", &ws_item(&p.ws("/missing"), &apikey, "")),
        ("jx.yml", &ws_item(&p.ws("/missing"), jwt, "")),
    ])
    .await;
    server.set_secret("dev", "jwt_secret", JWT_SECRET);
    let echoed =
        json!({"path": "k.yml", "environment": "dev", "text": [KEY], "until": {"count": 1}});
    let quiet =
        json!({"path": "j.yml", "environment": "dev", "messages": [], "until": {"idle_ms": 200}});
    let mut shown = vec![
        server.ok("ws_exchange", echoed).await.to_string(),
        server.ok("ws_exchange", quiet).await.to_string(),
    ];
    assert_eq!(p.seen.with_prefix("recv: "), [KEY]);
    assert!(shown[1].contains("jwt="), "{}", shown[1]);
    for path in ["kx.yml", "jx.yml"] {
        let args = json!({"path": path, "environment": "dev"});
        shown.push(server.err("ws_exchange", args).await);
    }
    for text in &shown {
        for leak in [KEY, JWT_SECRET, JWT_START] {
            assert!(!text.contains(leak), "{leak} in {text}");
        }
    }
}

#[tokio::test]
async fn send_request_points_a_websocket_item_to_ws_exchange() {
    let p = peer(Script::open(Then::Echo)).await;
    let server = start(&p.ws("/ws"), "", "").await;
    let e = server.err("send_request", json!({"path": "w.yml"})).await;
    assert!(
        e.contains("ws_exchange") && e.ends_with("nothing was sent"),
        "{e}"
    );
    assert!(p.seen.lines().is_empty());
}

#[tokio::test]
async fn a_bearer_token_one_exchange_used_is_masked_by_the_session_in_a_later_echo() {
    const TOKEN: &str = "b34rer-t0ken-value";
    let p = peer(Script::open(Then::Echo)).await;
    let bearer = format!("  auth:\n    type: bearer\n    token: {TOKEN}\n");
    let files = [
        ("opencollection.yml", ROOT.to_owned()),
        ("b.yml", ws_item(&p.ws("/ws"), &bearer, "")),
        ("plain.yml", ws_item(&p.ws("/ws"), "", "")),
    ];
    let files: Vec<(&str, &str)> = files.iter().map(|(n, t)| (*n, t.as_str())).collect();
    // The plain item's own session hides nothing, so core passes the echoed token through.
    let echo = json!({"path": "plain.yml", "text": [TOKEN], "until": {"count": 1}});
    let fresh = TestServer::start(&files).await;
    let unmasked = fresh.ok("ws_exchange", echo.clone()).await.to_string();
    assert!(unmasked.contains(TOKEN), "{unmasked}");

    // After an exchange that placed the token, the session redactor hides it in that echo.
    let server = TestServer::start(&files).await;
    let quiet = json!({"path": "b.yml", "messages": [], "until": {"idle_ms": 200}});
    server.ok("ws_exchange", quiet).await;
    let masked = server.ok("ws_exchange", echo).await.to_string();
    assert!(!masked.contains(TOKEN), "{masked}");
    assert_eq!(p.seen.with_prefix("recv: "), [TOKEN, TOKEN]);
}
