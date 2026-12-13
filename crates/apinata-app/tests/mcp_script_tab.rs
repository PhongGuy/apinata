//! An MCP tab edits its after-call script and tests in the MCP script section.

use crate::support::*;

use apinata_app::request_editor::{RequestEditor, Section};
use apinata_core::{ScriptPhase, ScriptTrust, script_hash};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Entity, TestAppContext};
use tempfile::TempDir;

/// An HTTP MCP item with `extra` appended (a `runtime` block or nothing).
pub fn mcp_with(extra: &str) -> String {
    format!(
        "info:\n  name: m\n  type: mcp\n  seq: 1\n\nmcp:\n  transport: http\n  url: \"http://127.0.0.1:9/mcp\"\n{extra}"
    )
}

pub const SCRIPTS: &str = "\nruntime:\n  scripts:\n    - type: before-request\n      code: console.log(\"pre\");\n    - type: after-response\n      code: bru.setVar(\"n\", 1);\n";

/// `m.yml` holding `item`, open in a real tab; returns the collection, app and its editor.
pub fn open_mcp(cx: &mut TestAppContext, item: &str) -> (TempDir, Started, Entity<RequestEditor>) {
    http_ready(cx);
    let col = write_tree(&[("opencollection.yml", ROOT), ("m.yml", item)]);
    let s = started(cx, &col);
    let tab =
        s.ws.update(cx, |w, cx| w.open_item(&s.root, ip("m.yml"), true, cx))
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

#[gpui_kit::test]
fn loading_an_mcp_item_types_nothing(cx: &mut TestAppContext) {
    let (_col, s, e) = open_mcp(cx, &mcp_with(SCRIPTS));
    let mcp = cx.read(|app| e.read(app).mcp_script().clone());
    let after = mcp
        .read_with(cx, |m, _| m.code(ScriptPhase::PostResponse).cloned())
        .unwrap();
    assert_eq!(
        after.read_with(cx, |c, _| c.value().to_string()),
        "bru.setVar(\"n\", 1);"
    );
    // ASSUMED in the design: a load sets text without a change event, so nothing is typed.
    assert!(e.read_with(cx, |e, cx| e.typed_scripts(cx)).is_empty());
    assert!(!view_of(cx, &s.ws, &s.root, "m.yml").dirty);
    // The request section is neither drawn nor loaded on an MCP tab.
    let http = cx.read(|app| e.read(app).script().clone());
    let pre = http
        .read_with(cx, |h, _| h.code(ScriptPhase::PreRequest).cloned())
        .unwrap();
    assert_eq!(pre.read_with(cx, |c, _| c.value().to_string()), "");
    assert!(!shown(cx, s.win, "script-pre-request-code"));
    assert!(shown(cx, s.win, "script-post-response-code"));
}

#[gpui_kit::test]
fn a_test_typed_on_an_mcp_tab_saves_and_is_approved(cx: &mut TestAppContext) {
    let (col, s, e) = open_mcp(cx, &mcp_with(""));
    let text = "test('ok', () => {});";
    replace_code(cx, s.win, Some("script-section"), "script-tests-code", text);
    cx.run_until_parked();
    let typed = e.read_with(cx, |e, cx| script_texts(e.typed_scripts(cx)));
    assert_eq!(typed, vec![text.to_owned()]);
    cx.update_window(s.win, |_, w, cx| e.update(cx, |e, cx| e.save(w, cx)))
        .unwrap();
    let file = col.path().join("m.yml");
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
    assert!(approved, "a script typed on an MCP tab is approved on save");
}

#[gpui_kit::test]
fn remove_drops_only_the_before_request_script_and_undoes(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt as _;
    let (col, s, e) = open_mcp(cx, &mcp_with(SCRIPTS));
    assert!(present(cx, s.win, "script-unrun-notice"));
    cx.update_window(s.win, |_, w, cx| w.click("script-unrun-remove", cx))
        .unwrap();
    cx.run_until_parked();
    let view = view_of(cx, &s.ws, &s.root, "m.yml");
    assert_eq!(view.scripts.pre_request, "");
    assert_eq!(view.scripts.post_response, "bru.setVar(\"n\", 1);");
    assert!(!present(cx, s.win, "script-unrun-notice"));
    cx.update_window(s.win, |_, w, cx| e.update(cx, |e, cx| e.undo_edit(w, cx)))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(
        view_of(cx, &s.ws, &s.root, "m.yml").scripts.pre_request,
        "console.log(\"pre\");"
    );
    assert!(present(cx, s.win, "script-unrun-notice"));
    cx.update_window(s.win, |_, w, cx| w.click("script-unrun-remove", cx))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(s.win, |_, w, cx| e.update(cx, |e, cx| e.save(w, cx)))
        .unwrap();
    let file = col.path().join("m.yml");
    wait_real(cx, |_| {
        !std::fs::read_to_string(&file)
            .unwrap_or_default()
            .contains("before-request")
    });
    let saved = std::fs::read_to_string(&file).unwrap();
    assert!(saved.contains("type: after-response"), "{saved}");
}

#[gpui_kit::test]
fn no_notice_without_a_before_request_script(cx: &mut TestAppContext) {
    let (_col, s, _e) = open_mcp(cx, &mcp_with(""));
    assert!(!present(cx, s.win, "script-unrun-notice"));
}

#[gpui_kit::test]
fn a_request_section_never_shows_the_notice(cx: &mut TestAppContext) {
    let (win, host) = host_section(cx, |w, cx| {
        apinata_app::script_section::ScriptSection::new(&[ScriptPhase::PreRequest], w, cx)
    });
    let s = host.read_with(cx, |h, _| h.view.clone());
    s.update(cx, |s, cx| s.set_unrun_pre_request(true, cx));
    assert!(!present(cx, win, "script-unrun-notice"));
}

#[gpui_kit::test]
fn an_mcp_assertion_row_hints_at_the_call_result(cx: &mut TestAppContext) {
    let (_col, _s, e) = open_mcp(cx, &mcp_with(""));
    let a = cx.read(|app| e.read(app).assertions().clone());
    let input = a
        .read_with(cx, |a, _| a.expression_input(0).cloned())
        .unwrap();
    let hint = input.read_with(cx, |i, _| i.presentation().placeholder().to_string());
    assert_eq!(hint, "Expression, e.g. res.body.isError");
}

#[gpui_kit::test]
fn an_assertion_added_on_an_mcp_tab_saves(cx: &mut TestAppContext) {
    let (col, s, e) = open_mcp(cx, &mcp_with(""));
    e.update(cx, |e, cx| e.show(Section::Assertions, cx));
    frame(cx, s.win);
    let added = apinata_core::Assertion::new("res.body.isError", "isFalse", None);
    cx.update_window(s.win, |_, w, cx| {
        let section = e.read(cx).assertions().clone();
        section.update(cx, |a, cx| a.add_assertion(&added, w, cx))
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(view_of(cx, &s.ws, &s.root, "m.yml").assertions.len(), 1);
    cx.update_window(s.win, |_, w, cx| e.update(cx, |e, cx| e.save(w, cx)))
        .unwrap();
    let file = col.path().join("m.yml");
    wait_real(cx, |_| {
        std::fs::read_to_string(&file)
            .unwrap_or_default()
            .contains("res.body.isError")
    });
    let saved = std::fs::read_to_string(&file).unwrap();
    assert!(saved.contains("isFalse"), "{saved}");
}

pub const SESSION_SCRIPTS: &str = "\nruntime:\n  scripts:\n    - type: mcp:before-connect\n      code: connect()\n    - type: mcp:after-close\n      code: close()\n";

#[gpui_kit::test]
fn the_view_carries_both_session_scripts(cx: &mut TestAppContext) {
    let (_col, s, _e) = open_mcp(cx, &mcp_with(SESSION_SCRIPTS));
    let view = view_of(cx, &s.ws, &s.root, "m.yml");
    assert_eq!(view.scripts.before_connect, "connect()");
    assert_eq!(view.scripts.after_close, "close()");
    assert_eq!(view.scripts.post_response, "");
}

#[gpui_kit::test]
fn each_session_script_types_saves_undoes_and_reloads(cx: &mut TestAppContext) {
    init(cx);
    let col = write_tree(&[("opencollection.yml", ROOT), ("m.yml", &mcp_with(""))]);
    let wd = watched(cx, &col);
    let (win, e) = editor_for(cx, &wd.ws, &wd.root, "m.yml", false);
    e.update(cx, |e, cx| e.show(Section::Script, cx));
    frame(cx, win);
    let file = col.path().join("m.yml");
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
            ScriptPhase::BeforeConnect,
            "script-before-connect-code",
            "type: mcp:before-connect",
        ),
        (
            2,
            ScriptPhase::AfterClose,
            "script-after-close-code",
            "type: mcp:after-close",
        ),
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
            view_of(cx, &wd.ws, &wd.root, "m.yml").scripts.get(phase),
            "a1"
        );
        cx.update_window(win, |_, w, cx| e.update(cx, |e, cx| e.save(w, cx)))
            .unwrap();
        wait_real(cx, |_| read().contains(entry));
        // A save ends the typing run, so one undo takes back only what came after it.
        keys(cx, "b");
        cx.simulate_keystrokes(win, &secondary("z"));
        cx.run_until_parked();
        let view = view_of(cx, &wd.ws, &wd.root, "m.yml");
        assert_eq!(view.scripts.get(phase), "a1");
        assert_eq!(view.scripts.post_response, "");
    }
    let saved = read();
    let (first, last) = (
        saved.find("mcp:before-connect"),
        saved.find("mcp:after-close"),
    );
    assert!(first.is_some() && first < last, "{saved}");
    // A write behind the app's back reloads both editors.
    settle(cx);
    let before = view_of(cx, &wd.ws, &wd.root, "m.yml").reloaded;
    std::fs::write(&file, mcp_with(SESSION_SCRIPTS)).unwrap();
    wait_for(cx, "the reload", |cx| {
        view_of(cx, &wd.ws, &wd.root, "m.yml").reloaded != before
    });
    frame(cx, win);
    let mcp = cx.read(|app| e.read(app).mcp_script().clone());
    let text = |cx: &mut TestAppContext, phase| {
        let code = mcp.read_with(cx, |m, _| m.code(phase).cloned()).unwrap();
        code.read_with(cx, |c, _| c.value().to_string())
    };
    assert_eq!(text(cx, ScriptPhase::BeforeConnect), "connect()");
    assert_eq!(text(cx, ScriptPhase::AfterClose), "close()");
}

#[gpui_kit::test]
fn an_item_with_only_an_after_close_script_opens_on_that_tab(cx: &mut TestAppContext) {
    let only = "\nruntime:\n  scripts:\n    - type: mcp:after-close\n      code: close()\n";
    let (_col, s, e) = open_mcp(cx, &mcp_with(only));
    let mcp = cx.read(|app| e.read(app).mcp_script().clone());
    assert_eq!(
        mcp.read_with(cx, |m, _| m.shown()),
        Some(ScriptPhase::AfterClose)
    );
    assert!(shown(cx, s.win, "script-after-close-code"));
}

#[gpui_kit::test]
fn an_after_close_script_alone_marks_the_scripts_tab(cx: &mut TestAppContext) {
    let only = "\nruntime:\n  scripts:\n    - type: mcp:after-close\n      code: close()\n";
    let (_col, _s, e) = open_mcp(cx, &mcp_with(only));
    assert!(cx.read(|app| e.read(app).section_marked(Section::Script, app)));
}

#[gpui_kit::test]
fn a_before_connect_script_alone_marks_the_scripts_tab(cx: &mut TestAppContext) {
    let only = "\nruntime:\n  scripts:\n    - type: mcp:before-connect\n      code: connect()\n";
    let (_col, _s, e) = open_mcp(cx, &mcp_with(only));
    assert!(cx.read(|app| e.read(app).section_marked(Section::Script, app)));
}
