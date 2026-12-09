//! A tab's Socket.IO session against the socketioxide fixture: connect, masking, and the guard
//! that keeps a Socket.IO item off the raw WebSocket path.

use crate::common::sio_server::{CHAT_TOKEN, SioServer};
use crate::support::*;

use apinata_app::ws_model::{WsModel, WsPhase, badge};
use apinata_core::{MemoryStore, SecretStore as _, WsEvent, WsEventKind};
use gpui_kit::{AppContext as _, Entity, TestAppContext};
use std::sync::Arc;

// The server is held only to keep it running, and the workspace is for modules that drive it.
#[allow(dead_code)]
pub struct SioLive {
    pub server: SioServer,
    pub _col: tempfile::TempDir,
    pub _state: tempfile::TempDir,
    pub ws: Entity<apinata_app::workspace::Workspace>,
    pub root: std::path::PathBuf,
    pub model: Entity<WsModel>,
}

/// The fixture server, `chat.yml` pointing at it, and a model.
pub fn sio_live(cx: &mut TestAppContext) -> SioLive {
    http_ready(cx);
    let server = sio_serve(cx);
    let col = sio_collection(&server.http());
    let (state, ws, root) = open_dir(cx, &col);
    let shared = ws.clone();
    let model = cx.new(|_| WsModel::new(shared));
    SioLive {
        server,
        _col: col,
        _state: state,
        ws,
        root,
        model,
    }
}

pub fn phase(cx: &mut TestAppContext, model: &Entity<WsModel>) -> WsPhase {
    model.read_with(cx, |m, _| m.phase().clone())
}

pub fn events(cx: &mut TestAppContext, model: &Entity<WsModel>) -> Vec<WsEvent> {
    model.read_with(cx, |m, _| m.log().events().cloned().collect())
}

/// Connects `chat.yml` and waits until the session is open.
pub fn connect_open(cx: &mut TestAppContext, l: &SioLive) {
    assert!(
        l.model
            .update(cx, |m, cx| m.connect_sio(&l.root, ip("chat.yml"), cx))
    );
    wait_real(cx, |cx| phase(cx, &l.model) == WsPhase::Open);
}

#[gpui_kit::test]
fn a_socketio_item_connects_to_its_namespace(cx: &mut TestAppContext) {
    let l = sio_live(cx);
    connect_open(cx, &l);
    assert!(l.model.read_with(cx, |m, _| m.is_sio()));
    wait_real(cx, |cx| {
        events(cx, &l.model)
            .iter()
            .any(|e| matches!(&e.kind, WsEventKind::Event { event, .. } if event == "welcome"))
    });
    let all = events(cx, &l.model);
    let connected = all
        .iter()
        .find(|e| matches!(e.kind, WsEventKind::Connected { .. }))
        .expect("a Connected row");
    assert_eq!(connected.data, "/chat");
    // The server echoes the connect auth back in `welcome`; core masks what it learned.
    assert!(all.iter().all(|e| !e.data.contains(CHAT_TOKEN)), "{all:?}");
}

#[gpui_kit::test]
fn a_websocket_connect_refuses_a_socketio_item(cx: &mut TestAppContext) {
    let l = sio_live(cx);
    assert!(
        l.model
            .update(cx, |m, cx| m.connect(&l.root, ip("chat.yml"), cx))
    );
    wait_real(cx, |cx| matches!(phase(cx, &l.model), WsPhase::Failed(_)));
    assert!(!l.model.read_with(cx, |m, _| m.is_sio()));
    let detail = events(cx, &l.model)
        .last()
        .expect("the error row")
        .data
        .clone();
    assert!(detail.contains("is not a WebSocket request"), "{detail}");
}

const SECRET: &str = "Sio-S3cret-77";

#[gpui_kit::test]
fn secrets_stay_out_of_failures_and_the_log(cx: &mut TestAppContext) {
    // A closed port: bind, read the port, let the listener go. The secret also sits in the
    // Engine.IO path, which core keeps in the failure's URL, so only the app's mask hides it.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let unreachable = format!(
        "info:\n  name: Far\n  type: socketio\n  seq: 1\n\nsocketio:\n  url: \"http://127.0.0.1:{port}/?k={{{{token}}}}\"\n  path: \"/{{{{token}}}}/\"\n  auth: inherit\n"
    );
    let bad_auth = "info:\n  name: Bad\n  type: socketio\n  seq: 2\n\nsocketio:\n  url: \"http://127.0.0.1:9\"\n  auth: inherit\n  connectAuth: '[\"{{token}}\"]'\n";
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("far.yml", &unreachable),
        ("bad.yml", bad_auth),
        (
            "environments/dev.yml",
            "name: dev\nvariables:\n  - name: token\n    secret: true\n",
        ),
    ]);
    let c = apinata_core::Collection::open(col.path()).unwrap();
    let secrets = MemoryStore::new();
    secrets.set(&c.secret_key("dev", "token"), SECRET).unwrap();
    http_ready(cx);
    let s = started_with_store(cx, &col, Arc::new(secrets));
    s.ws.update(cx, |w, cx| {
        w.select_environment(&s.root, Some("dev".into()), cx)
    });
    cx.run_until_parked();
    for rel in ["far.yml", "bad.yml"] {
        let shared = s.ws.clone();
        let model = cx.new(|_| WsModel::new(shared));
        assert!(model.update(cx, |m, cx| m.connect_sio(&s.root, ip(rel), cx)));
        wait_real(cx, |cx| matches!(phase(cx, &model), WsPhase::Failed(_)));
        let shown = badge(&phase(cx, &model));
        assert!(!shown.contains(SECRET), "{rel}: {shown}");
        for e in events(cx, &model) {
            assert!(!e.data.contains(SECRET), "{rel}: {}", e.data);
        }
    }
}

#[gpui_kit::test]
fn a_failed_connect_masks_a_secret_the_url_parser_lowercased_in_the_host(cx: &mut TestAppContext) {
    // The parser lowercases the host, so the error names it in another case than the secret.
    let item = "info:\n  name: Far\n  type: socketio\n  seq: 1\n\nsocketio:\n  url: \"http://{{tenant}}.invalid/\"\n  auth: inherit\n";
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("far.yml", item),
        (
            "environments/dev.yml",
            "name: dev\nvariables:\n  - name: tenant\n    secret: true\n",
        ),
    ]);
    let c = apinata_core::Collection::open(col.path()).unwrap();
    let secrets = MemoryStore::new();
    secrets
        .set(&c.secret_key("dev", "tenant"), "MyTenant")
        .unwrap();
    http_ready(cx);
    let s = started_with_store(cx, &col, Arc::new(secrets));
    s.ws.update(cx, |w, cx| {
        w.select_environment(&s.root, Some("dev".into()), cx)
    });
    cx.run_until_parked();
    let model = cx.new(|_| WsModel::new(s.ws.clone()));
    assert!(model.update(cx, |m, cx| m.connect_sio(&s.root, ip("far.yml"), cx)));
    wait_real(cx, |cx| matches!(phase(cx, &model), WsPhase::Failed(_)));
    let mut shown = vec![badge(&phase(cx, &model))];
    shown.extend(events(cx, &model).into_iter().map(|e| e.data));
    assert!(shown.iter().any(|s| s.contains("[redacted]")), "{shown:?}");
    for text in &shown {
        assert!(!text.to_ascii_lowercase().contains("mytenant"), "{text}");
    }
}
