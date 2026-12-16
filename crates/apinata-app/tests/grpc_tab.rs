//! The gRPC tab end to end: sections, tag, send slot, auth modes, schema loading and saving.

use crate::common::reflection_server::Offer;
use crate::support::*;

use apinata_app::auth_section::AuthMode;
use apinata_app::command::{Command, Target};
use apinata_app::grpc_model::SchemaState;
use apinata_app::request_editor::{GRPC_AUTH_MODES, RequestEditor, Section};
use apinata_app::tabs::TabId;
use apinata_core::RequestKind;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Entity, TestAppContext};
use tempfile::TempDir;

fn opened(cx: &mut TestAppContext, url: &str, rel: &str) -> (TempDir, Started, TabId) {
    opened_in(cx, grpc_collection(url), rel)
}

fn opened_in(cx: &mut TestAppContext, col: TempDir, rel: &str) -> (TempDir, Started, TabId) {
    let s = started(cx, &col);
    let tab =
        s.ws.update(cx, |w, cx| w.open_item(&s.root, ip(rel), true, cx))
            .expect("opens");
    frame(cx, s.win);
    (col, s, tab)
}

fn editor(cx: &mut TestAppContext, s: &Started, tab: TabId) -> Entity<RequestEditor> {
    cx.read(|app| {
        s.shell
            .read(app)
            .tab_area()
            .read(app)
            .editor(tab)
            .expect("editor")
            .clone()
    })
}

fn loaded(cx: &mut TestAppContext, e: &Entity<RequestEditor>) -> bool {
    cx.read(|app| {
        matches!(
            e.read(app).grpc_model().read(app).state(),
            SchemaState::Loaded { .. }
        )
    })
}

#[gpui_kit::test]
fn a_grpc_tab_shows_its_sections_tag_and_send_slot(cx: &mut TestAppContext) {
    http_ready(cx);
    let (_col, s, tab) = opened(cx, "grpc://127.0.0.1:1", "g.yml");
    let e = editor(cx, &s, tab);
    cx.read(|app| {
        let e = e.read(app);
        assert_eq!(
            e.sections(app),
            [
                Section::Method,
                Section::Messages,
                Section::Headers,
                Section::Auth,
                Section::Vars,
                Section::Script,
                Section::Assertions,
                Section::Docs
            ]
        );
        assert_eq!(e.section(), Section::Method);
    });
    assert_eq!(Section::Headers.label_for(RequestKind::Grpc), "Metadata");
    assert!(shown(cx, s.win, "grpc-tag"));
    assert!(shown(cx, s.win, "grpc-send"));
    assert!(!shown(cx, s.win, "ws-connect"));
}

#[gpui_kit::test]
fn the_auth_picker_offers_only_grpc_modes(cx: &mut TestAppContext) {
    http_ready(cx);
    let (_col, s, tab) = opened(cx, "grpc://127.0.0.1:1", "g.yml");
    let e = editor(cx, &s, tab);
    let modes: Vec<AuthMode> = cx.read(|app| e.read(app).auth().read(app).modes().to_vec());
    assert_eq!(modes, GRPC_AUTH_MODES);
    assert_eq!(
        GRPC_AUTH_MODES,
        [
            AuthMode::None,
            AuthMode::Inherit,
            AuthMode::Basic,
            AuthMode::Bearer,
            AuthMode::ApiKey,
            AuthMode::Wsse,
            AuthMode::OAuth2
        ]
    );
}

#[gpui_kit::test]
fn the_grpc_send_button_is_live(cx: &mut TestAppContext) {
    http_ready(cx);
    let (_col, s, _tab) = opened(cx, "grpc://127.0.0.1:1", "g.yml");
    frame(cx, s.win);
    let locked = cx
        .update_window(s.win, |_, w, _| {
            w.within("grpc-send").try_find("locked").is_some()
        })
        .unwrap();
    assert!(!locked);
}

// An auth mode gRPC does not offer is kept and shown read-only, not dropped.
#[gpui_kit::test]
fn a_grpc_item_with_digest_auth_shows_it_read_only(cx: &mut TestAppContext) {
    http_ready(cx);
    let url = "grpc://127.0.0.1:1";
    let col = grpc_collection(url);
    let digest = "  auth:\n    type: digest\n    username: u\n    password: p\n";
    let item = grpc_item("Proto", url, "protos/svc.proto").replace("  auth: inherit\n", digest);
    std::fs::write(col.path().join("g.yml"), item).expect("writes");
    let (_col, s, tab) = opened_in(cx, col, "g.yml");
    let e = editor(cx, &s, tab);
    let auth = cx.read(|app| e.read(app).auth().clone());
    let (mode, placeholder) =
        cx.read(|app| (auth.read(app).mode(), auth.read(app).mode_placeholder()));
    assert_eq!(mode, None);
    assert_eq!(placeholder.as_deref(), Some("Digest Auth (read-only)"));
}

#[gpui_kit::test]
fn opening_and_loading_leaves_the_file_clean(cx: &mut TestAppContext) {
    http_ready(cx);
    let (_col, s, tab) = opened(cx, "grpc://127.0.0.1:1", "g.yml");
    let e = editor(cx, &s, tab);
    wait_real(cx, |cx| loaded(cx, &e));
    settle(cx);
    assert!(!view_of(cx, &s.ws, &s.root, "g.yml").dirty);
}

#[gpui_kit::test]
fn opening_a_reflection_item_contacts_nothing_until_load(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = grpc_served(cx, Offer::V1);
    let (_col, s, tab) = opened(cx, &server.url, "r.yml");
    settle(cx);
    assert!(server.seen.paths().is_empty(), "{:?}", server.seen.paths());
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| {
        use gpui_kit::test::TestWindowExt as _;
        w.click("grpc-load", cx)
    })
    .unwrap();
    let e = editor(cx, &s, tab);
    wait_real(cx, |cx| loaded(cx, &e));
    assert!(!server.seen.paths().is_empty());
}

#[gpui_kit::test]
fn choosing_a_method_saves_its_path_and_type(cx: &mut TestAppContext) {
    http_ready(cx);
    let (col, s, tab) = opened(cx, "grpc://127.0.0.1:1", "g.yml");
    let e = editor(cx, &s, tab);
    wait_real(cx, |cx| loaded(cx, &e));
    let section = cx.read(|app| e.read(app).grpc_method().clone());
    section.update(cx, |m, cx| m.choose("/demo.Demo/Watch", cx));
    cx.run_until_parked();
    let root = s.root.clone();
    s.ws.update(cx, |w, cx| {
        w.send(&root, Command::Save(Target::Request(ip("g.yml"))), cx)
    });
    let path = col.path().join("g.yml");
    wait_for(cx, "the save", |_| {
        std::fs::read_to_string(&path)
            .unwrap()
            .contains("method: /demo.Demo/Watch")
    });
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("methodType: server-streaming"), "{text}");
}

#[gpui_kit::test]
fn a_plain_string_message_keeps_its_bytes_when_opened(cx: &mut TestAppContext) {
    http_ready(cx);
    let old = "info:\n  name: Old\n  type: grpc\n  seq: 3\n\ngrpc:\n  url: localhost:50051\n  method: /demo.Demo/Get\n  protoFilePath: protos/svc.proto\n  message: '{\"id\": \"a\"}'\n";
    let col = grpc_collection("grpc://127.0.0.1:1");
    std::fs::write(col.path().join("old.yml"), old).unwrap();
    let s = started(cx, &col);
    let tab =
        s.ws.update(cx, |w, cx| w.open_item(&s.root, ip("old.yml"), true, cx))
            .expect("opens");
    frame(cx, s.win);
    let e = editor(cx, &s, tab);
    wait_real(cx, |cx| loaded(cx, &e));
    settle(cx);
    assert!(!view_of(cx, &s.ws, &s.root, "old.yml").dirty);
    assert_eq!(
        std::fs::read_to_string(col.path().join("old.yml")).unwrap(),
        old
    );
}

// A proto file whose saved path reads like the reflection row is still a file: the picker lists
// it as its own row, and reconfirming it leaves the file as saved.
#[gpui_kit::test]
fn a_proto_path_named_like_reflection_stays_a_file(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt as _;
    http_ready(cx);
    let url = "grpc://127.0.0.1:1";
    let col = grpc_collection(url);
    let path = col.path().join("odd.yml");
    std::fs::write(&path, grpc_item("Odd", url, "Server reflection")).expect("writes");
    let before = std::fs::read_to_string(&path).unwrap();
    let (_col, s, _tab) = opened_in(cx, col, "odd.yml");
    settle(cx);
    frame(cx, s.win);
    let load = cx
        .update_window(s.win, |_, w, _| {
            w.try_find("grpc-load")
                .map(|e| e.label().unwrap_or_default().to_owned())
        })
        .unwrap();
    assert_eq!(
        load.as_deref(),
        Some("Reload"),
        "a file reloads, not reflects"
    );
    cx.update_window(s.win, |_, w, cx| w.click("grpc-source", cx))
        .unwrap();
    cx.run_until_parked();
    let rows = cx
        .update_window(s.win, |_, w, cx| {
            w.render_frame(cx);
            gpui_kit::base::test_support::snapshots(w)
                .into_iter()
                .filter(|e| e.visible())
                .map(|e| format!("{:?}", e.path().last().unwrap()))
                .filter(|id| id.contains("grpc-source-option-"))
                .count()
        })
        .unwrap();
    assert_eq!(rows, 3, "reflection, protos/svc.proto and the saved file");
    // Enter confirms the row the picker holds as picked: the saved file.
    cx.simulate_keystrokes(s.win, "enter");
    cx.run_until_parked();
    settle(cx);
    let view = view_of(cx, &s.ws, &s.root, "odd.yml");
    assert_eq!(
        view.grpc.as_ref().and_then(|g| g.proto_path.as_deref()),
        Some("Server reflection")
    );
    assert!(!view.dirty, "reconfirming the saved file writes nothing");
    let root = s.root.clone();
    s.ws.update(cx, |w, cx| {
        w.send(&root, Command::Save(Target::Request(ip("odd.yml"))), cx)
    });
    settle(cx);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
}
