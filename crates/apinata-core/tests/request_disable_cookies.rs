//! A request's own `settings.disableCookies`: written only when on, read failing closed, and
//! keeping the jar out of every hop of that request while other requests still use it.

use crate::common;
use crate::parity;

use apinata_core::{
    CookieInfo, CookieOutcome, CookieRejection, ExecOptions, Executor, RequestFile,
    RequestSettings, Warning,
};
use common::{at, resolved_one, setup};
use parity::{file_with, keys, saved};
use wiremock::matchers::path;
use wiremock::{Mock, MockServer, ResponseTemplate};

const ROOT: &str = "opencollection: \"1.0.0\"\ninfo:\n  name: t\n";

/// A request as the writer lays it out, a blank line between top-level blocks.
fn http(top: &str) -> String {
    format!(
        "info:\n  name: r\n  type: http\n\nhttp:\n  method: GET\n  url: https://x.test/\n\n{top}"
    )
}

const OFF: &str = "settings:\n  disableCookies: true\n";

#[test]
fn the_jar_is_used_by_default() {
    assert!(!RequestSettings::new().disable_cookies);
    assert!(!RequestSettings::for_new_file().disable_cookies);
}

#[test]
fn turning_it_on_writes_the_key_last_and_off_gives_back_the_original_bytes() {
    let original = http("settings:\n  encodeUrl: true\n  httpVersion: auto\n");
    let (_dir, path) = file_with(&original);
    let mut r = RequestFile::load(&path).expect("loads");
    let mut s = r.settings();
    assert!(!s.disable_cookies);
    s.disable_cookies = true;
    r.set_settings(s);
    r.save().expect("saves");
    let after = saved(&path);
    assert_eq!(
        keys(&after["settings"]),
        ["encodeUrl", "httpVersion", "disableCookies"]
    );
    assert_eq!(
        after["settings"]["disableCookies"],
        yaml_serde::Value::Bool(true)
    );

    let mut r = RequestFile::load(&path).expect("reloads");
    let mut s = r.settings();
    assert!(s.disable_cookies);
    s.disable_cookies = false;
    r.set_settings(s);
    r.save().expect("saves");
    assert_eq!(std::fs::read_to_string(&path).expect("reads"), original);
}

#[test]
fn a_file_without_settings_is_clean_again_after_on_then_off() {
    let (_dir, path) = file_with(&http(""));
    let mut r = RequestFile::load(&path).expect("loads");
    let mut s = r.settings();
    s.disable_cookies = true;
    r.set_settings(s);
    assert!(r.is_dirty());
    s.disable_cookies = false;
    r.set_settings(s);
    assert!(!r.is_dirty());
}

#[test]
fn a_hand_written_false_comes_back_after_on_then_off() {
    let original = http("settings:\n  disableCookies: false\n  encodeUrl: true\n");
    let (_dir, path) = file_with(&original);
    let mut r = RequestFile::load(&path).expect("loads");
    let mut s = r.settings();
    s.disable_cookies = true;
    r.set_settings(s);
    s.disable_cookies = false;
    r.set_settings(s);
    r.save().expect("saves");
    assert_eq!(std::fs::read_to_string(&path).expect("reads"), original);
}

#[test]
fn an_ill_typed_value_reads_as_on_and_turning_it_off_removes_it() {
    let (_dir, path) = file_with(&http("settings:\n  disableCookies: \"yes\"\n"));
    let mut r = RequestFile::load(&path).expect("loads");
    let mut s = r.settings();
    assert!(s.disable_cookies, "fails closed");
    s.disable_cookies = false;
    r.set_settings(s);
    r.save().expect("saves");
    assert!(saved(&path).get("settings").is_none(), "{:?}", saved(&path));
}

#[test]
fn resolution_reads_the_key_and_fails_closed_on_anything_else() {
    let files = [
        ("opencollection.yml", ROOT.to_owned()),
        ("plain.yml", http("")),
        ("on.yml", http(OFF)),
        ("off.yml", http("settings:\n  disableCookies: false\n")),
        ("null.yml", http("settings:\n  disableCookies: null\n")),
        ("text.yml", http("settings:\n  disableCookies: \"false\"\n")),
    ];
    let refs: Vec<(&str, &str)> = files.iter().map(|(n, t)| (*n, t.as_str())).collect();
    let (_dir, c, ctx) = setup(&refs);
    let r = |rel: &str| at(&c, &ctx, rel).expect(rel);

    for (name, disabled) in [
        ("plain.yml", false),
        ("on.yml", true),
        ("off.yml", false),
        ("null.yml", false),
    ] {
        let req = r(name);
        assert_eq!(req.cookies_disabled(), disabled, "{name}");
        assert!(req.warnings().is_empty(), "{name}: {:?}", req.warnings());
    }
    let text = r("text.yml");
    assert!(
        text.cookies_disabled(),
        "only the YAML boolean false keeps the jar"
    );
    assert_eq!(text.warnings(), [Warning::SettingIgnored("disableCookies")]);
    assert_eq!(
        Warning::SettingIgnored("disableCookies").to_string(),
        "settings.disableCookies has a value that is not understood; the cookie jar is not used"
    );
}

async fn cookie_at(server: &MockServer, n: usize) -> Option<String> {
    let received = server.received_requests().await.expect("recorded");
    received[n]
        .headers
        .get("cookie")
        .map(|v| v.to_str().expect("ascii").to_owned())
}

/// `/login` answers 302 to `/home` setting `a=2`; `/home` sets `b=3`; `/echo` sets nothing.
async fn server() -> MockServer {
    let server = MockServer::start().await;
    let set = |status: u16, cookie: &str| {
        ResponseTemplate::new(status).insert_header("set-cookie", cookie)
    };
    Mock::given(path("/login"))
        .respond_with(set(302, "a=2; Path=/").insert_header("location", "/home"))
        .mount(&server)
        .await;
    Mock::given(path("/home"))
        .respond_with(set(200, "b=3; Path=/"))
        .mount(&server)
        .await;
    Mock::given(path("/echo"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    server
}

fn names(exec: &Executor) -> Vec<String> {
    exec.cookies().list().into_iter().map(|c| c.name).collect()
}

#[tokio::test]
async fn a_request_with_the_jar_off_neither_sends_nor_stores_on_any_hop() {
    let server = server().await;
    let exec = Executor::new(ExecOptions::new()).expect("client");
    exec.cookies()
        .insert(CookieInfo::new("127.0.0.1", "a", "1"))
        .expect("inserted");
    let login = resolved_one("GET", &format!("{}/login", server.uri()), "", OFF);
    let response = exec.send(&login).await.expect("sent");
    assert_eq!(cookie_at(&server, 0).await, None, "first hop");
    assert_eq!(cookie_at(&server, 1).await, None, "redirect hop");
    assert_eq!(names(&exec), ["a"], "neither a=2 nor b=3 was stored");
    let outcomes: Vec<(String, CookieOutcome)> = response
        .set_cookies()
        .map(|(_, c)| (c.name.clone(), c.outcome))
        .collect();
    let off = CookieOutcome::Rejected(CookieRejection::StoringOff);
    assert_eq!(
        outcomes,
        [("a".to_owned(), off), ("b".to_owned(), off)],
        "the response still lists what it did not store"
    );

    let echo = resolved_one("GET", &format!("{}/echo", server.uri()), "", "");
    exec.send(&echo).await.expect("sent");
    assert_eq!(
        cookie_at(&server, 2).await.as_deref(),
        Some("a=1"),
        "a later request without the setting still gets the jar"
    );
}

#[tokio::test]
async fn the_request_own_cookie_header_still_goes_out() {
    let server = server().await;
    let exec = Executor::new(ExecOptions::new()).expect("client");
    exec.cookies()
        .insert(CookieInfo::new("127.0.0.1", "a", "1"))
        .expect("inserted");
    let own = "  headers:\n    - name: Cookie\n      value: u=2\n";
    let echo = resolved_one("GET", &format!("{}/echo", server.uri()), own, OFF);
    exec.send(&echo).await.expect("sent");
    assert_eq!(cookie_at(&server, 0).await.as_deref(), Some("u=2"));
}
