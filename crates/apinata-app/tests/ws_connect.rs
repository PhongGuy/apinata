//! A tab's WebSocket session against the scripted peer: connect, the pump, close, races.

use crate::support::ws_script::{Frame, Script, Then};
use crate::support::*;

use apinata_app::command::Command;
use apinata_app::ws_model::{WsModel, WsPhase, badge};
use apinata_core::{ClosedBy, WsDirection, WsEventKind};
use gpui_kit::{AppContext as _, Entity, TestAppContext};

pub struct Live {
    pub peer: ws_script::Peer,
    pub _col: tempfile::TempDir,
    pub _state: tempfile::TempDir,
    pub ws: Entity<apinata_app::workspace::Workspace>,
    pub root: std::path::PathBuf,
    pub model: Entity<WsModel>,
}

/// The peer running `then`, `echo.yml` pointing at `path` on it, and a model.
pub fn live(cx: &mut TestAppContext, then: Then, path: &str) -> Live {
    http_ready(cx);
    let peer = ws_scripted(cx, Script::open(then));
    let col = ws_collection(&peer.ws(path));
    let (state, ws, root) = open_dir(cx, &col);
    let shared = ws.clone();
    let model = cx.new(|_| WsModel::new(shared));
    Live {
        peer,
        _col: col,
        _state: state,
        ws,
        root,
        model,
    }
}

pub fn connect(cx: &mut TestAppContext, l: &Live) {
    assert!(
        l.model
            .update(cx, |m, cx| m.connect(&l.root, ip("echo.yml"), cx))
    );
}

pub fn phase(cx: &mut TestAppContext, l: &Live) -> WsPhase {
    l.model.read_with(cx, |m, _| m.phase().clone())
}

pub fn wait_phase(cx: &mut TestAppContext, l: &Live, want: impl Fn(&WsPhase) -> bool) {
    wait_real(cx, |cx| want(&phase(cx, l)));
}

pub fn received(cx: &mut TestAppContext, l: &Live) -> Vec<String> {
    l.model.read_with(cx, |m, _| {
        (m.log().events())
            .filter(|e| e.direction == WsDirection::Incoming)
            .map(|e| e.data.clone())
            .collect()
    })
}

pub fn seen(cx: &mut TestAppContext, l: &Live, prefix: &str, n: usize) -> Vec<String> {
    wait_real(cx, |_| l.peer.seen.with_prefix(prefix).len() >= n);
    l.peer.seen.with_prefix(prefix)
}

#[gpui_kit::test]
fn connect_opens_and_disconnect_closes_politely(cx: &mut TestAppContext) {
    let l = live(cx, Then::Echo, "/ws");
    assert_eq!(badge(&phase(cx, &l)), "Not connected");
    connect(cx, &l);
    assert!(
        !l.model
            .update(cx, |m, cx| m.connect(&l.root, ip("echo.yml"), cx)),
        "one session per tab"
    );
    wait_phase(cx, &l, |p| *p == WsPhase::Open);
    l.model.update(cx, |m, cx| m.disconnect(cx));
    wait_phase(cx, &l, |p| {
        matches!(
            p,
            WsPhase::Closed {
                by: ClosedBy::Client,
                ..
            }
        )
    });
    assert_eq!(seen(cx, &l, "close: ", 1), ["1000"]);
    assert_eq!(badge(&phase(cx, &l)), "Closed 1000");
}

#[gpui_kit::test]
fn a_refused_handshake_or_undefined_variable_fails_without_opening(cx: &mut TestAppContext) {
    let l = live(cx, Then::Echo, "/nope");
    connect(cx, &l);
    wait_phase(cx, &l, |p| matches!(p, WsPhase::Failed(_)));
    assert_eq!(badge(&phase(cx, &l)), "Failed: 404 Not Found");
    let opened = l.model.read_with(cx, |m, _| {
        m.log()
            .events()
            .any(|e| matches!(e.kind, apinata_core::WsEventKind::Opened { .. }))
    });
    assert!(!opened, "nothing is logged as open");

    let col = ws_collection("{{nowhere}}/ws");
    let (_state, ws, root) = open_dir(cx, &col);
    let model = cx.new(|_| WsModel::new(ws.clone()));
    model.update(cx, |m, cx| m.connect(&root, ip("echo.yml"), cx));
    wait_real(cx, |cx| {
        model.read_with(cx, |m, _| matches!(m.phase(), WsPhase::Failed(_)))
    });
    assert!(
        model
            .read_with(cx, |m, _| badge(m.phase()))
            .contains("nowhere")
    );
}

#[gpui_kit::test]
fn a_refused_connect_keeps_the_badge_short_and_logs_the_whole_error(cx: &mut TestAppContext) {
    http_ready(cx);
    // Nothing listens on port 9, so the attempt ends refused.
    let col = ws_collection("ws://127.0.0.1:9/nope");
    let (_state, ws, root) = open_dir(cx, &col);
    let model = cx.new(|_| WsModel::new(ws.clone()));
    model.update(cx, |m, cx| m.connect(&root, ip("echo.yml"), cx));
    wait_real(cx, |cx| {
        model.read_with(cx, |m, _| matches!(m.phase(), WsPhase::Failed(_)))
    });
    assert_eq!(
        model.read_with(cx, |m, _| badge(m.phase())),
        "Failed: Connection refused"
    );
    let rows: Vec<_> = model.read_with(cx, |m, _| {
        (m.log().events())
            .map(|e| (e.kind.clone(), e.data.clone()))
            .collect()
    });
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(
        rows[0],
        (WsEventKind::Connecting, "ws://127.0.0.1:9/nope".to_owned())
    );
    assert_eq!(rows[1].0, WsEventKind::Error);
    for part in [
        "ws://127.0.0.1:9/nope",
        "Nothing is listening at 127.0.0.1:9",
    ] {
        assert!(rows[1].1.contains(part), "{part}: {}", rows[1].1);
    }
}

#[test]
fn a_long_failure_reason_is_cut_in_the_badge() {
    let long = "x".repeat(200);
    let shown = badge(&WsPhase::Failed(long));
    assert!(shown.starts_with("Failed: xxx"), "{shown}");
    assert!(shown.ends_with('…'), "{shown}");
    assert!(shown.chars().count() <= 48, "{shown}");
    // A cut across multi-byte characters lands on a character boundary.
    let accented = "é".repeat(60);
    assert_eq!(
        badge(&WsPhase::Failed(accented)),
        format!("Failed: {}…", "é".repeat(36))
    );
    // A long close reason is cut the same way, so it never squeezes the log's search either.
    let closed = badge(&WsPhase::Closed {
        code: Some(4000),
        reason: "y".repeat(123),
        by: ClosedBy::Server,
    });
    assert_eq!(closed, format!("Closed 4000 {}…", "y".repeat(36)));
}

#[gpui_kit::test]
fn a_server_close_or_drop_shows_how_it_ended(cx: &mut TestAppContext) {
    let l = live(
        cx,
        Then::Say(vec![
            Frame::Text("welcome".into()),
            Frame::Close(4001, "bye"),
        ]),
        "/ws",
    );
    connect(cx, &l);
    wait_phase(cx, &l, |p| matches!(p, WsPhase::Closed { .. }));
    assert_eq!(
        phase(cx, &l),
        WsPhase::Closed {
            code: Some(4001),
            reason: "bye".into(),
            by: ClosedBy::Server
        }
    );
    assert_eq!(
        received(cx, &l),
        ["welcome"],
        "the final drain kept the last message"
    );
    assert!(
        !l.model.read_with(cx, |m, _| m.has_session()),
        "a closed session is released"
    );
    // A second peer on the same runtime: `live` would install the runtime again.
    let dropper = ws_scripted(cx, Script::open(Then::Say(vec![Frame::Drop])));
    let col2 = ws_collection(&dropper.ws("/ws"));
    let (_s2, ws2, root2) = open_dir(cx, &col2);
    let d = cx.new(|_| WsModel::new(ws2.clone()));
    d.update(cx, |m, cx| m.connect(&root2, ip("echo.yml"), cx));
    wait_real(cx, |cx| {
        d.read_with(cx, |m, _| {
            matches!(
                m.phase(),
                WsPhase::Closed {
                    by: ClosedBy::Dropped,
                    ..
                }
            )
        })
    });
    assert_eq!(d.read_with(cx, |m, _| badge(m.phase())), "Dropped");
}

#[gpui_kit::test]
fn disconnect_while_connecting_drops_the_attempt(cx: &mut TestAppContext) {
    http_ready(cx);
    // Accepts TCP and never answers the handshake.
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let col = ws_collection(&format!(
        "ws://127.0.0.1:{}/ws",
        silent.local_addr().unwrap().port()
    ));
    let (_state, ws, root) = open_dir(cx, &col);
    let model = cx.new(|_| WsModel::new(ws.clone()));
    model.update(cx, |m, cx| m.connect(&root, ip("echo.yml"), cx));
    wait_real(cx, |cx| {
        model.read_with(cx, |m, _| *m.phase() == WsPhase::Connecting)
    });
    model.update(cx, |m, cx| m.disconnect(cx));
    cx.run_until_parked();
    assert_eq!(model.read_with(cx, |m, _| m.phase().clone()), WsPhase::Idle);
    assert!(!model.read_with(cx, |m, _| m.has_session()));
    assert!(
        model.update(cx, |m, cx| m.connect(&root, ip("echo.yml"), cx)),
        "connectable again"
    );
}

#[gpui_kit::test]
fn a_connect_result_after_disconnect_is_closed_and_ignored(cx: &mut TestAppContext) {
    let l = live(cx, Then::Echo, "/ws");
    let (reply, answer) = async_channel::bounded(1);
    l.ws.update(cx, |w, cx| {
        w.send(
            &l.root,
            Command::WsPrepare {
                item: ip("echo.yml"),
                reply,
            },
            cx,
        )
    });
    cx.run_until_parked();
    let p = answer.try_recv().unwrap().unwrap();
    let target = apinata_core::prepare_ws(&p.file, &p.context).unwrap();
    let exec = cx.update(|cx| apinata_app::executor::shared(cx)).unwrap();
    let handle = cx.update(|cx| apinata_app::tokio_bridge::handle(cx));
    let late = handle
        .block_on(async move {
            exec.connect_ws(&target, apinata_core::WsOptions::new())
                .await
        })
        .expect("a real session");
    connect(cx, &l);
    let stale = l.model.read_with(cx, |m, _| m.attempt());
    l.model.update(cx, |m, cx| m.disconnect(cx));
    l.model
        .update(cx, |m, cx| m.finish_connect(stale, Ok(late), cx));
    cx.run_until_parked();
    assert_eq!(phase(cx, &l), WsPhase::Idle);
    assert!(!l.model.read_with(cx, |m, _| m.has_session()));
    wait_real(cx, |_| {
        l.peer
            .seen
            .with_prefix("close: ")
            .contains(&"1000".to_owned())
    });
}

#[gpui_kit::test]
fn a_disconnect_after_the_runtime_is_gone_still_reaches_closed(cx: &mut TestAppContext) {
    let l = live(cx, Then::Echo, "/ws");
    connect(cx, &l);
    wait_phase(cx, &l, |p| *p == WsPhase::Open);
    cx.update(apinata_app::tokio_bridge::shutdown);
    l.model.update(cx, |m, cx| m.disconnect(cx));
    wait_phase(cx, &l, |p| matches!(p, WsPhase::Closed { .. }));
}

#[gpui_kit::test]
fn a_failed_connect_masks_a_secret_the_url_parser_lowercased_in_the_host(cx: &mut TestAppContext) {
    http_ready(cx);
    // The parser lowercases the host, so the error names it in another case than the secret.
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        (
            "environments/dev.yml",
            "name: dev\nvariables:\n  - name: tenant\n    secret: true\n",
        ),
        ("echo.yml", &ws_item("ws://{{tenant}}.invalid/")),
    ]);
    let c = apinata_core::Collection::open(col.path()).unwrap();
    let secrets = apinata_core::MemoryStore::new();
    apinata_core::SecretStore::set(&secrets, &c.secret_key("dev", "tenant"), "MyTenant").unwrap();
    let (_state, ws, root) = open_dir_with(cx, &col, std::sync::Arc::new(secrets));
    ws.update(cx, |w, cx| {
        w.select_environment(&root, Some("dev".into()), cx)
    });
    cx.run_until_parked();
    let model = cx.new(|_| WsModel::new(ws.clone()));
    model.update(cx, |m, cx| m.connect(&root, ip("echo.yml"), cx));
    wait_real(cx, |cx| {
        model.read_with(cx, |m, _| matches!(m.phase(), WsPhase::Failed(_)))
    });
    let mut shown: Vec<String> = model.read_with(cx, |m, _| {
        (m.log().events()).map(|e| e.data.clone()).collect()
    });
    shown.push(model.read_with(cx, |m, _| badge(m.phase())));
    assert!(shown.iter().any(|s| s.contains("[redacted]")), "{shown:?}");
    for text in &shown {
        assert!(!text.to_ascii_lowercase().contains("mytenant"), "{text}");
    }
}
