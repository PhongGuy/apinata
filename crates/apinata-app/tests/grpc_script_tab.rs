//! A gRPC tab edits its call hooks and tests in the gRPC script section.

use crate::support::*;

use apinata_app::request_editor::{RequestEditor, Section};
use apinata_core::{ScriptPhase, ScriptTrust, script_hash};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Entity, TestAppContext};
use tempfile::TempDir;

/// A reflection gRPC item with `extra` appended (a `runtime` block or nothing).
fn grpc_with(extra: &str) -> String {
    format!("{}{extra}", grpc_item("G", "grpc://127.0.0.1:1", ""))
}

const HOOKS: &str = "\nruntime:\n  scripts:\n    - type: grpc:before-call-start\n      code: start()\n    - type: grpc:after-call-end\n      code: end()\n    - type: tests\n      code: check()\n";

/// `g.yml` holding `item`, open in a real tab on its Scripts section.
fn open_grpc(cx: &mut TestAppContext, item: &str) -> (TempDir, Started, Entity<RequestEditor>) {
    http_ready(cx);
    let col = write_tree(&[("opencollection.yml", ROOT), ("g.yml", item)]);
    let s = started(cx, &col);
    let tab =
        s.ws.update(cx, |w, cx| w.open_item(&s.root, ip("g.yml"), true, cx))
            .expect("opens");
    frame(cx, s.win);
    let e = cx.read(|app| {
        s.shell
            .read(app)
            .tab_area()
            .read(app)
            .editor(tab)
            .expect("editor")
            .clone()
    });
    e.update(cx, |e, cx| e.show(Section::Script, cx));
    frame(cx, s.win);
    (col, s, e)
}

// The text of `phase`'s editor in the gRPC section.
fn text(cx: &mut TestAppContext, e: &Entity<RequestEditor>, phase: ScriptPhase) -> String {
    let grpc = cx.read(|app| e.read(app).grpc_script().clone());
    let code = grpc.read_with(cx, |g, _| g.code(phase).cloned()).unwrap();
    code.read_with(cx, |c, _| c.value().to_string())
}

#[gpui_kit::test]
fn loading_a_grpc_item_types_nothing(cx: &mut TestAppContext) {
    let (_col, s, e) = open_grpc(cx, &grpc_with(HOOKS));
    assert_eq!(e.read_with(cx, |e, _| e.section()), Section::Script);
    assert_eq!(text(cx, &e, ScriptPhase::BeforeCallStart), "start()");
    assert_eq!(text(cx, &e, ScriptPhase::AfterCallEnd), "end()");
    assert_eq!(text(cx, &e, ScriptPhase::Tests), "check()");
    assert!(e.read_with(cx, |e, cx| e.typed_scripts(cx)).is_empty());
    assert!(!view_of(cx, &s.ws, &s.root, "g.yml").dirty);
    // The request section is neither drawn nor loaded on a gRPC tab.
    let http = cx.read(|app| e.read(app).script().clone());
    let tests = http
        .read_with(cx, |h, _| h.code(ScriptPhase::Tests).cloned())
        .unwrap();
    assert_eq!(tests.read_with(cx, |c, _| c.value().to_string()), "");
    assert!(!shown(cx, s.win, "script-pre-request-code"));
    assert!(shown(cx, s.win, "script-before-call-start-code"));
}

#[gpui_kit::test]
fn an_item_with_only_tests_opens_on_after_call_end(cx: &mut TestAppContext) {
    let only = "\nruntime:\n  scripts:\n    - type: tests\n      code: check()\n";
    let (_col, s, e) = open_grpc(cx, &grpc_with(only));
    let grpc = cx.read(|app| e.read(app).grpc_script().clone());
    assert_eq!(
        grpc.read_with(cx, |g, _| g.shown()),
        Some(ScriptPhase::AfterCallEnd)
    );
    assert!(shown(cx, s.win, "script-tests-code"));
}

#[gpui_kit::test]
fn a_test_typed_on_a_grpc_tab_saves_and_is_approved(cx: &mut TestAppContext) {
    let (col, s, e) = open_grpc(cx, &grpc_with(""));
    cx.update_window(s.win, |_, w, cx| w.click(("script-tab", 1usize), cx))
        .unwrap();
    frame(cx, s.win);
    let text = "test('ok', () => {});";
    replace_code(cx, s.win, Some("script-section"), "script-tests-code", text);
    cx.run_until_parked();
    let typed = e.read_with(cx, |e, cx| script_texts(e.typed_scripts(cx)));
    assert_eq!(typed, vec![text.to_owned()]);
    cx.update_window(s.win, |_, w, cx| e.update(cx, |e, cx| e.save(w, cx)))
        .unwrap();
    let file = col.path().join("g.yml");
    wait_real(cx, |_| {
        std::fs::read_to_string(&file)
            .unwrap_or_default()
            .contains("type: tests")
    });
    settle(cx);
    let trust = s.files.path().join("script-trust.json");
    let approved = ScriptTrust::load(trust)
        .map(|t| t.is_approved(&s.root, &script_hash(text)))
        .unwrap_or(false);
    assert!(approved, "a script typed on a gRPC tab is approved on save");
}

#[gpui_kit::test]
fn each_script_types_saves_undoes_and_reloads(cx: &mut TestAppContext) {
    init(cx);
    let col = write_tree(&[("opencollection.yml", ROOT), ("g.yml", &grpc_with(""))]);
    let wd = watched(cx, &col);
    let (win, e) = editor_for(cx, &wd.ws, &wd.root, "g.yml", false);
    e.update(cx, |e, cx| e.show(Section::Script, cx));
    frame(cx, win);
    let file = col.path().join("g.yml");
    let read = || std::fs::read_to_string(&file).unwrap_or_default();
    let keys = |cx: &mut TestAppContext, text: &str| {
        for ch in text.chars() {
            cx.simulate_keystrokes(win, &ch.to_string());
            cx.run_until_parked();
        }
    };
    let cases = [
        (
            0usize,
            ScriptPhase::BeforeCallStart,
            "script-before-call-start-code",
            "type: grpc:before-call-start",
        ),
        (
            1,
            ScriptPhase::AfterCallEnd,
            "script-after-call-end-code",
            "type: grpc:after-call-end",
        ),
        (1, ScriptPhase::Tests, "script-tests-code", "type: tests"),
    ];
    for (tab, phase, id, entry) in cases {
        cx.update_window(win, |_, w, cx| w.click(("script-tab", tab), cx))
            .unwrap();
        frame(cx, win);
        cx.update_window(win, |_, w, cx| {
            w.click_at(id, code_at(), cx);
            w.press("end", cx);
        })
        .unwrap();
        cx.run_until_parked();
        keys(cx, "a1");
        assert_eq!(
            view_of(cx, &wd.ws, &wd.root, "g.yml").scripts.get(phase),
            "a1"
        );
        cx.update_window(win, |_, w, cx| e.update(cx, |e, cx| e.save(w, cx)))
            .unwrap();
        wait_real(cx, |_| read().contains(entry));
        // A save ends the typing run, so one undo takes back only what came after it.
        keys(cx, "b");
        cx.simulate_keystrokes(win, &secondary("z"));
        cx.run_until_parked();
        let view = view_of(cx, &wd.ws, &wd.root, "g.yml");
        assert_eq!(view.scripts.get(phase), "a1");
        assert_eq!(view.scripts.post_response, "");
    }
    // A write behind the app's back reloads all three editors.
    settle(cx);
    let before = view_of(cx, &wd.ws, &wd.root, "g.yml").reloaded;
    std::fs::write(&file, grpc_with(HOOKS)).unwrap();
    wait_for(cx, "the reload", |cx| {
        view_of(cx, &wd.ws, &wd.root, "g.yml").reloaded != before
    });
    frame(cx, win);
    assert_eq!(text(cx, &e, ScriptPhase::BeforeCallStart), "start()");
    assert_eq!(text(cx, &e, ScriptPhase::AfterCallEnd), "end()");
    assert_eq!(text(cx, &e, ScriptPhase::Tests), "check()");
}

// Whether a gRPC item holding only a `kind` script marks its Scripts tab.
fn hook_marks(cx: &mut TestAppContext, kind: &str) -> bool {
    let only = format!("\nruntime:\n  scripts:\n    - type: {kind}\n      code: hook()\n");
    let (_col, _s, e) = open_grpc(cx, &grpc_with(&only));
    cx.read(|app| e.read(app).section_marked(Section::Script, app))
}

#[gpui_kit::test]
fn a_before_call_start_script_alone_marks_the_scripts_tab(cx: &mut TestAppContext) {
    assert!(hook_marks(cx, "grpc:before-call-start"));
}

#[gpui_kit::test]
fn an_after_call_end_script_alone_marks_the_scripts_tab(cx: &mut TestAppContext) {
    assert!(hook_marks(cx, "grpc:after-call-end"));
}
