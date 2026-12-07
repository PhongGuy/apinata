//! A WebSocket item resolves to its handshake target and its messages: the scheme rule,
//! inheritance, variables, the offered subprotocols and the handshake timeout.

use crate::common::{ROOT, request, write_tree};
use apinata_core::{
    Collection, ContextOptions, RequestKind, ResolveError, VarContext, WsTarget, prepare_ws,
    ws_message,
};
use std::time::Duration;
use tempfile::TempDir;

const MESSAGES: &str = "  message:\n    - title: first\n      selected: true\n      message:\n        type: text\n        data: \"hello {{who}}\"\n    - title: second\n      selected: false\n      message:\n        type: json\n        data: \"{{nope}}\"\n";

/// A collection rooted at `root` holding the WebSocket item `w.yml` (`under` sits under
/// `websocket:`, `top` after it), opened with `options`.
fn open(
    root: &str,
    url: &str,
    under: &str,
    top: &str,
    options: ContextOptions,
) -> (TempDir, Collection, VarContext) {
    let item =
        format!("info:\n  name: w\n  type: websocket\nwebsocket:\n  url: \"{url}\"\n{under}{top}");
    let dir = write_tree(&[("opencollection.yml", root), ("w.yml", &item)]);
    let c = Collection::open(dir.path()).expect("opens");
    assert!(c.load_errors().is_empty(), "{:?}", c.load_errors());
    let ctx = VarContext::new(&c, options).expect("context");
    (dir, c, ctx)
}

fn target(url: &str, under: &str, top: &str) -> Result<WsTarget, ResolveError> {
    let (_dir, c, ctx) = open(ROOT, url, under, top, ContextOptions::new());
    prepare_ws(request(&c, "w.yml"), &ctx)
}

fn header<'a>(t: &'a WsTarget, name: &str) -> Option<&'a str> {
    t.request()
        .headers()
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

fn is_undefined(e: &ResolveError, want: &str) -> bool {
    matches!(e, ResolveError::UndefinedVariable { name, .. } if name == want)
}

#[test]
fn ws_schemes_map_to_http_and_a_bare_host_picks_by_locality() {
    let cases = [
        (
            "ws://127.0.0.1:9/a",
            "http://127.0.0.1:9/a",
            "ws://127.0.0.1:9/a",
        ),
        (
            "wss://example.test/x?q=1",
            "https://example.test/x?q=1",
            "wss://example.test/x?q=1",
        ),
        (
            "localhost:8080/s",
            "http://localhost:8080/s",
            "ws://localhost:8080/s",
        ),
        (
            "127.0.0.1:1/s",
            "http://127.0.0.1:1/s",
            "ws://127.0.0.1:1/s",
        ),
        (
            "example.test/s",
            "https://example.test/s",
            "wss://example.test/s",
        ),
        (
            "localhost.example.test/s",
            "https://localhost.example.test/s",
            "wss://localhost.example.test/s",
        ),
        (
            "https://example.test/h",
            "https://example.test/h",
            "wss://example.test/h",
        ),
    ];
    for (written, sent, shown) in cases {
        let t = target(written, "", "").expect(written);
        assert_eq!((t.request().url(), t.url()), (sent, shown), "{written}");
        assert_eq!(t.request().method(), "GET");
    }
}

#[test]
fn a_backslash_never_makes_a_remote_bare_host_local() {
    // Doubled for the double-quoted YAML scalar, so one backslash reaches the item.
    for written in ["evil.test\\\\@localhost:1/s", "evil.test\\\\@127.0.0.1:1/s"] {
        let t = target(written, "", "").expect(written);
        assert!(t.request().url().starts_with("https://"), "{written}");
        assert!(t.url().starts_with("wss://"), "{written}");
    }
}

#[test]
fn other_schemes_and_http_items_are_refused() {
    let err = target("ftp://x.test/", "", "").expect_err("refused");
    assert!(matches!(err, ResolveError::InvalidUrl { .. }), "{err:?}");
    let http = "info:\n  name: h\n  type: http\nhttp:\n  method: GET\n  url: http://x.test/\n";
    let dir = write_tree(&[("opencollection.yml", ROOT), ("h.yml", http)]);
    let c = Collection::open(dir.path()).expect("opens");
    let ctx = VarContext::new(&c, ContextOptions::new()).expect("context");
    let err = prepare_ws(request(&c, "h.yml"), &ctx).expect_err("refused");
    assert_eq!(
        err,
        ResolveError::NotWebsocket {
            kind: RequestKind::Http
        }
    );
    assert_eq!(
        err.to_string(),
        "HTTP requests cannot be opened as WebSocket connections"
    );
}

#[test]
fn headers_auth_and_variables_are_inherited_and_resolved() {
    let root = format!(
        "{ROOT}request:\n  headers:\n    - name: X-Team\n      value: core\n  auth:\n    type: bearer\n    token: \"{{{{token}}}}\"\n"
    );
    let under = "  headers:\n    - name: X-Who\n      value: \"{{who}}\"\n  auth: inherit\n";
    let top = "runtime:\n  variables:\n    - name: host\n      value: 127.0.0.1:9\n";
    let options = ContextOptions::new()
        .env_var("who", "me")
        .env_var("token", "t0k");
    let (_dir, c, ctx) = open(&root, "ws://{{host}}/a", under, top, options);
    let t = prepare_ws(request(&c, "w.yml"), &ctx).expect("resolves");
    assert_eq!(t.request().url(), "http://127.0.0.1:9/a");
    assert_eq!(header(&t, "x-team"), Some("core"));
    assert_eq!(header(&t, "x-who"), Some("me"));
    assert_eq!(header(&t, "authorization"), Some("Bearer t0k"));
}

#[test]
fn an_undefined_variable_in_the_url_or_a_header_refuses_the_connect() {
    let err = target("ws://{{nope}}/a", "", "").expect_err("refused");
    assert!(is_undefined(&err, "nope"), "{err:?}");
    let under = "  headers:\n    - name: X-Who\n      value: \"{{nope}}\"\n";
    let err = target("ws://127.0.0.1:9/a", under, "").expect_err("refused");
    assert!(is_undefined(&err, "nope"), "{err:?}");
}

#[test]
fn the_offered_subprotocols_come_from_the_header() {
    let under = "  headers:\n    - name: Sec-WebSocket-Protocol\n      value: chat, superchat ,\n";
    let t = target("ws://127.0.0.1:9/a", under, "").expect("resolves");
    assert_eq!(t.protocols(), ["chat", "superchat"]);
}

#[test]
fn the_handshake_timeout_is_the_setting_or_the_default_and_never_unbounded() {
    let settings =
        |t: u64, k: u64| format!("settings:\n  timeout: {t}\n  keepAliveInterval: {k}\n");
    let t = target("ws://127.0.0.1:9/a", "", &settings(1500, 250)).expect("resolves");
    assert_eq!(
        (t.handshake_timeout(), t.keep_alive()),
        (
            Duration::from_millis(1500),
            Some(Duration::from_millis(250))
        )
    );
    let (_dir, c, ctx) = open(
        ROOT,
        "ws://127.0.0.1:9/a",
        "",
        &settings(0, 0),
        ContextOptions::new(),
    );
    let three = ctx.with_default_timeout(Some(Duration::from_secs(3)));
    let t = prepare_ws(request(&c, "w.yml"), &three).expect("resolves");
    assert_eq!(
        (t.handshake_timeout(), t.keep_alive()),
        (Duration::from_secs(3), None)
    );
    let t = prepare_ws(request(&c, "w.yml"), &ctx).expect("resolves");
    assert_eq!(t.handshake_timeout(), Duration::from_secs(30));
    let t = target("ws://127.0.0.1:9/a", "", "").expect("resolves");
    assert_eq!(t.handshake_timeout(), Duration::from_secs(30));
    assert_eq!(t.request().timeout(), Some(Duration::from_secs(30)));
}

#[test]
fn a_saved_message_resolves_at_send_time() {
    let options = ContextOptions::new().env_var("who", "me");
    let (_dir, c, ctx) = open(ROOT, "ws://127.0.0.1:9/a", MESSAGES, "", options);
    let file = request(&c, "w.yml");
    let first = ws_message(file, &ctx, 0).expect("resolves");
    assert_eq!(
        (first.title(), first.message_type(), first.data()),
        (Some("first"), "text", "hello me")
    );
    let err = ws_message(file, &ctx, 1).expect_err("undefined");
    assert!(is_undefined(&err, "nope"), "{err:?}");
    assert_eq!(
        ws_message(file, &ctx, 2).err(),
        Some(ResolveError::NoMessage { index: 2 })
    );
    assert_eq!(
        ResolveError::NoMessage { index: 2 }.to_string(),
        "there is no message at index 2"
    );
}

#[test]
fn a_flat_message_has_no_title() {
    let flat = "  message:\n    type: xml\n    data: <a/>\n";
    let (_dir, c, ctx) = open(ROOT, "ws://127.0.0.1:9/a", flat, "", ContextOptions::new());
    let m = ws_message(request(&c, "w.yml"), &ctx, 0).expect("resolves");
    assert_eq!(
        (m.title(), m.message_type(), m.data()),
        (None, "xml", "<a/>")
    );
}

#[test]
fn a_sensitive_value_is_hidden_in_every_form_the_url_spells_it() {
    let options = ContextOptions::new().sensitive_env_var("pw", "a b<c");
    let (_dir, c, ctx) = open(ROOT, "wss://example.test/x?t={{pw}}&q=1", "", "", options);
    let t = prepare_ws(request(&c, "w.yml"), &ctx).expect("resolves");
    assert!(t.url().contains("q=1"), "{}", t.url());
    for form in ["a b<c", "a%20b%3Cc", "a+b%3Cc"] {
        assert!(!t.url().contains(form), "{form} in {}", t.url());
    }
}

#[test]
fn an_api_key_placed_in_the_query_is_hidden() {
    let under =
        "  auth:\n    type: apikey\n    key: k\n    value: s3cr3tv4lue\n    placement: query\n";
    let t = target("wss://example.test/x?q=1", under, "").expect("resolves");
    assert!(t.request().url().contains("s3cr3tv4lue"));
    assert!(!t.url().contains("s3cr3tv4lue"), "{}", t.url());
    assert!(t.url().contains("q=1"), "{}", t.url());
}

#[test]
fn userinfo_never_shows() {
    let t = target("wss://user:pw@example.test/x", "", "").expect("resolves");
    assert!(
        !t.url().contains("user") && !t.url().contains("pw"),
        "{}",
        t.url()
    );
}

#[test]
fn a_refused_scheme_never_shows_a_sensitive_value() {
    let options = ContextOptions::new().sensitive_env_var("pfx", "s3cr3t-prefix");
    let (_dir, c, ctx) = open(ROOT, "ftp://x.test/{{pfx}}", "", "", options);
    let e = prepare_ws(request(&c, "w.yml"), &ctx).expect_err("refused");
    assert!(matches!(e, ResolveError::InvalidUrl { .. }), "{e:?}");
    assert!(!e.to_string().contains("s3cr3t-prefix"), "{e}");
}
