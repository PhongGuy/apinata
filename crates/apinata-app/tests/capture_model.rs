//! The capture panel's model: settings checked as the CLI checks them, rows worded like the
//! CLI's with core's redaction and the collection's secrets masked, start and stop.

use crate::support;

use apinata_app::capture_model::{
    CaptureModel, CaptureRow, CaptureSettings, CaptureState, RowKind, event_row,
};
use apinata_core::capture::{CaptureEvent, CaptureLimit};
use gpui_kit::{AppContext as _, Entity, TestAppContext};
use std::io::{Read as _, Write as _};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::time::Duration;
use support::*;
use wiremock::ResponseTemplate;

pub(crate) const DOTENV_SECRET: &str = "dotenv-value-77";
pub(crate) const TOKEN: &str = "S3cr3t-T0ken-value";

/// A collection whose `.env` holds a secret value; its one request aims at `uri`.
pub(crate) fn captured_collection(uri: &str) -> tempfile::TempDir {
    write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", &format!("{uri}/ok"))),
        (".env", &format!("DOTENV_KEY={DOTENV_SECRET}\n")),
    ])
}

/// A model over `col` opened in a fresh workspace; the first value keeps the session dir.
pub(crate) fn model(
    cx: &mut TestAppContext,
    col: &tempfile::TempDir,
) -> (tempfile::TempDir, Entity<CaptureModel>) {
    let (state, ws, root) = open_dir(cx, col);
    let m = cx.new(|_| CaptureModel::new(ws, root));
    (state, m)
}

pub(crate) fn state(cx: &mut TestAppContext, m: &Entity<CaptureModel>) -> CaptureState {
    m.read_with(cx, |m, _| m.state().clone())
}

/// Starts `m` on a free loopback port and waits until it listens.
pub(crate) fn start_on_free_port(cx: &mut TestAppContext, m: &Entity<CaptureModel>) -> SocketAddr {
    m.update(cx, |m, cx| {
        let mut s = m.settings().clone();
        s.port = "0".into();
        m.set_settings(s, cx);
        m.start(cx);
    });
    wait_real(cx, |cx| {
        matches!(
            state(cx, m),
            CaptureState::Running(_) | CaptureState::Failed(_)
        )
    });
    match state(cx, m) {
        CaptureState::Running(addr) => addr,
        other => panic!("not running: {other:?}"),
    }
}

/// A plain HTTP/1.1 GET of the absolute `url` through the proxy at `proxy`; the status line.
pub(crate) fn via_proxy(proxy: SocketAddr, url: &str) -> String {
    let host = url
        .trim_start_matches("http://")
        .split('/')
        .next()
        .unwrap_or_default()
        .to_owned();
    let mut s = TcpStream::connect_timeout(&proxy, Duration::from_secs(5)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    write!(
        s,
        "GET {url} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut reply = Vec::new();
    // A read timeout ends the read as surely as the close does; the status line is all we need.
    let _ = s.read_to_end(&mut reply);
    String::from_utf8_lossy(&reply)
        .lines()
        .next()
        .unwrap_or_default()
        .to_owned()
}

pub(crate) fn stopped(cx: &mut TestAppContext, m: &Entity<CaptureModel>) {
    m.update(cx, |m, cx| m.stop(cx));
    wait_real(cx, |cx| state(cx, m) == CaptureState::Stopped);
}

#[test]
fn the_defaults_match_the_cli_and_bind_loopback() {
    let s = CaptureSettings::default();
    assert_eq!(s.bind, "127.0.0.1");
    assert_eq!(s.port, "8888");
    assert!(!s.allow_non_loopback);
    assert_eq!(s.upstream, "");
    assert!(!s.insecure);
    assert_eq!(s.body_bytes, "1MiB");
    assert_eq!(s.max_entries, "5000");
    assert_eq!(s.max_bytes, "64MiB");
    assert!(s.options().is_ok());
}

#[test]
fn a_non_loopback_bind_needs_the_allow_switch() {
    let mut s = CaptureSettings {
        bind: "0.0.0.0".into(),
        ..CaptureSettings::default()
    };
    let err = s.options().unwrap_err();
    assert!(err.starts_with("Listen address: "), "{err}");
    assert!(err.contains("loopback"), "{err}");
    s.allow_non_loopback = true;
    assert!(s.options().is_ok());
}

#[test]
fn bad_fields_are_refused_by_label() {
    type Set = fn(&mut CaptureSettings);
    let cases: [(Set, &str); 5] = [
        (|s| s.bind = "localhost".into(), "Listen address: "),
        (|s| s.port = "70000".into(), "Port: "),
        (|s| s.body_bytes = "1.5MiB".into(), "Body limit: "),
        (|s| s.max_entries = "many".into(), "Most exchanges: "),
        (|s| s.max_bytes = "1MB".into(), "Most bytes: "),
    ];
    for (set, label) in cases {
        let mut s = CaptureSettings::default();
        set(&mut s);
        let err = s.options().unwrap_err();
        assert!(err.starts_with(label), "{label}: {err}");
    }
}

#[test]
fn tunnels_refusals_and_caps_read_like_the_cli() {
    let tunnel = CaptureEvent::Tunnel {
        authority: "example.com:443".into(),
        sent: 10,
        received: 20,
        duration: Duration::from_millis(30),
    };
    assert_eq!(
        event_row(&tunnel, 5000, 64 << 20, &[]),
        Some(CaptureRow {
            kind: RowKind::Tunnel,
            text: "CONNECT example.com:443 tunnel closed: 10 bytes sent, 20 received, 30 ms (not recorded)".into(),
        })
    );
    let refused = CaptureEvent::Refused {
        peer: "10.0.0.2:5000".parse().unwrap(),
        reason: "not a local network address".into(),
    };
    let row = event_row(&refused, 5000, 64 << 20, &[]).unwrap();
    assert_eq!(row.kind, RowKind::Refused);
    assert_eq!(
        row.text,
        "refused 10.0.0.2:5000: not a local network address"
    );
    let entries = event_row(
        &CaptureEvent::Limit(CaptureLimit::Entries),
        5000,
        64 << 20,
        &[],
    )
    .unwrap();
    assert_eq!(entries.kind, RowKind::Warning);
    assert!(
        entries
            .text
            .starts_with("Reached the most exchanges (5000)"),
        "{}",
        entries.text
    );
    let bytes = event_row(
        &CaptureEvent::Limit(CaptureLimit::Bytes),
        5000,
        64 << 20,
        &[],
    )
    .unwrap();
    assert!(
        bytes.text.starts_with("Reached the most bytes (64 MiB)"),
        "{}",
        bytes.text
    );
    let odd = event_row(&CaptureEvent::Limit(CaptureLimit::Bytes), 5000, 1000, &[]).unwrap();
    assert!(
        odd.text.starts_with("Reached the most bytes (1000 bytes)"),
        "{}",
        odd.text
    );
    let save = CaptureEvent::SaveFailed { reason: "x".into() };
    assert_eq!(event_row(&save, 5000, 64 << 20, &[]), None);
    let secret_host = CaptureEvent::Tunnel {
        authority: "secret-host-1234:443".into(),
        sent: 0,
        received: 0,
        duration: Duration::ZERO,
    };
    let masked = event_row(&secret_host, 5000, 64 << 20, &["secret-host-1234".into()]).unwrap();
    assert!(!masked.text.contains("secret-host-1234"), "{}", masked.text);
    assert!(masked.text.contains("[redacted]"), "{}", masked.text);
}

#[gpui_kit::test]
fn a_capture_lists_each_exchange_redacted_and_masked_then_stops(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let col = captured_collection(&server.uri());
    let (_state, m) = model(cx, &col);
    let addr = start_on_free_port(cx, &m);
    assert!(addr.ip().is_loopback());
    let status = via_proxy(
        addr,
        &format!("{}/ok/{DOTENV_SECRET}?token={TOKEN}", server.uri()),
    );
    assert!(status.contains("200"), "{status}");
    wait_real(cx, |cx| m.read_with(cx, |m, _| m.exchanges() == 1));
    let rows = m.read_with(cx, |m, _| m.rows().to_vec());
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].kind, RowKind::Exchange);
    let text = &rows[0].text;
    assert!(text.starts_with("GET "), "{text}");
    assert!(text.contains("-> 200"), "{text}");
    assert!(
        !text.contains(DOTENV_SECRET),
        "the collection's secret is masked: {text}"
    );
    assert!(
        !text.contains(TOKEN),
        "core redacts the credential by name: {text}"
    );
    assert!(text.contains("[redacted]"), "{text}");
    stopped(cx, &m);
    assert!(
        TcpStream::connect_timeout(&addr, Duration::from_secs(1)).is_err(),
        "the listener is closed"
    );
}

#[gpui_kit::test]
fn bad_settings_and_a_busy_port_fail_with_the_reason(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = captured_collection("http://127.0.0.1:9");
    let (_state, m) = model(cx, &col);
    m.update(cx, |m, cx| {
        let mut s = m.settings().clone();
        s.bind = "0.0.0.0".into();
        m.set_settings(s, cx);
        m.start(cx);
    });
    let CaptureState::Failed(why) = state(cx, &m) else {
        panic!("a bad setting fails at once")
    };
    assert!(why.starts_with("Listen address: "), "{why}");

    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    m.update(cx, |m, cx| {
        m.set_settings(
            CaptureSettings {
                port: port.to_string(),
                ..CaptureSettings::default()
            },
            cx,
        );
        m.start(cx);
    });
    wait_real(cx, |cx| matches!(state(cx, &m), CaptureState::Failed(_)));
    let CaptureState::Failed(why) = state(cx, &m) else {
        unreachable!()
    };
    assert!(why.contains("cannot listen"), "{why}");
}

#[test]
fn intercept_needs_hosts_and_a_forward_proxy() {
    let mut s = CaptureSettings {
        intercept: true,
        ..CaptureSettings::default()
    };
    let err = s.options().unwrap_err();
    assert!(err.starts_with("Intercept hosts: "), "{err}");
    s.intercept_hosts = " a.test, b.test  c.test ,".into();
    assert!(s.options().is_ok());
    s.upstream = "http://127.0.0.1:9".into();
    let err = s.options().unwrap_err();
    assert!(
        err.starts_with("Intercept hosts: ") && err.contains("Upstream"),
        "{err}"
    );
    s.intercept = false;
    assert!(s.options().is_ok(), "the hosts are ignored while off");
}

#[test]
fn intercept_is_off_by_default() {
    let s = CaptureSettings::default();
    assert!(!s.intercept);
    assert!(s.intercept_hosts.is_empty());
}

#[gpui_kit::test]
fn a_bad_intercept_host_fails_the_start_with_cores_reason(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = captured_collection("http://127.0.0.1:9");
    let (_state, m) = model(cx, &col);
    m.update(cx, |m, cx| {
        let mut s = m.settings().clone();
        s.port = "0".into();
        s.intercept = true;
        s.intercept_hosts = "127.0.0.1".into();
        m.set_settings(s, cx);
        m.start(cx);
    });
    wait_real(cx, |cx| matches!(state(cx, &m), CaptureState::Failed(_)));
    let CaptureState::Failed(why) = state(cx, &m) else {
        unreachable!()
    };
    assert!(why.contains("127.0.0.1"), "{why}");
}
