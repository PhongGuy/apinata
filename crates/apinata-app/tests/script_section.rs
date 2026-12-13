//! The Script and Tests code editors: load without echo, emit per phase, reach the draft.

use crate::support;

use apinata_app::command::Edit;
use apinata_app::request_editor::Section;
use apinata_app::script_section::ScriptSection;
use apinata_app::snapshot::ScriptCode;
use apinata_core::ScriptPhase::{self, PostResponse, PreRequest, Tests};
use gpui_kit::test::TestWindowExt;
use gpui_kit::{AnyWindowHandle, AppContext as _, TestAppContext};
use support::*;

fn scripted() -> tempfile::TempDir {
    let a = format!(
        "{}runtime:\n  scripts:\n    - type: before-request\n      code: \"bru.setVar('a', 1)\"\n    - type: tests\n      code: \"test('t', function() {{}})\"\n",
        request("a", "http://x")
    );
    write_tree(&[("opencollection.yml", ROOT), ("a.yml", &a)])
}

fn open_section(cx: &mut TestAppContext, win: AnyWindowHandle, s: Section) {
    cx.update_window(win, |_, w, cx| {
        w.click(("section", s as usize), cx);
        w.render_frame(cx)
    })
    .unwrap();
}

#[gpui_kit::test]
fn loading_emits_no_edit(cx: &mut TestAppContext) {
    let (win, host) = host_section(cx, |w, cx| {
        ScriptSection::new(&[PreRequest, PostResponse], w, cx)
    });
    let s = host.read_with(cx, |h, _| h.view.clone());
    let code = ScriptCode {
        pre_request: "a()".into(),
        post_response: "b()".into(),
        tests: "c()".into(),
        ..Default::default()
    };
    cx.update_window(win, |_, w, cx| s.update(cx, |s, cx| s.load(&code, w, cx)))
        .unwrap();
    cx.run_until_parked();
    assert!(host.read_with(cx, |h, _| h.edits.is_empty()));
    assert_eq!(s.read_with(cx, |s, cx| s.texts(cx)), ["a()", "b()"]);
    assert!(s.read_with(cx, |s, _| s.code(Tests).is_none()));
}

#[gpui_kit::test]
fn typing_emits_the_phase_and_text(cx: &mut TestAppContext) {
    let (win, host) = host_section(cx, |w, cx| {
        ScriptSection::new(&[PreRequest, PostResponse], w, cx)
    });
    cx.update_window(win, |_, w, cx| w.click(("script-tab", 1usize), cx))
        .unwrap();
    frame(cx, win);
    replace_code(cx, win, None, "script-post-response-code", "let b = 2");
    cx.run_until_parked();
    match host.read_with(cx, |h, _| h.edits.last().cloned()) {
        Some(Edit::Script(ScriptPhase::PostResponse, text)) => assert_eq!(text, "let b = 2"),
        other => panic!("no post-response edit: {other:?}"),
    }
}

// The phase switch had no keyboard access of its own; the kit's tab list gives it one stop.
#[gpui_kit::test]
fn tab_reaches_the_phase_switch_and_enter_chooses_a_phase(cx: &mut TestAppContext) {
    let (win, host) = host_section(cx, |w, cx| {
        ScriptSection::new(&[PreRequest, PostResponse], w, cx)
    });
    let s = host.read_with(cx, |h, _| h.view.clone());
    frame(cx, win);
    cx.update_window(win, |_, w, cx| w.focus_next(cx)).unwrap();
    frame(cx, win);
    cx.simulate_keystrokes(win, "right");
    cx.run_until_parked();
    assert_eq!(
        s.read_with(cx, |s, _| s.shown()),
        Some(PreRequest),
        "an arrow only moves focus"
    );
    // A whole key press: the kit activates the focused tab on release.
    cx.update_window(win, |_, w, cx| w.press("enter", cx))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(s.read_with(cx, |s, _| s.shown()), Some(PostResponse));
}

#[gpui_kit::test]
fn typed_edge_whitespace_survives_the_trimmed_echo(cx: &mut TestAppContext) {
    let col = scripted();
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, ed) = editor_for(cx, &ws, &root, "a.yml", false);
    open_section(cx, win, Section::Script);
    replace_code(
        cx,
        win,
        Some("script-section"),
        "script-pre-request-code",
        "foo();",
    );
    cx.update_window(win, |_, w, cx| w.press("enter", cx))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(
        view_of(cx, &ws, &root, "a.yml").scripts.pre_request,
        "foo();"
    );
    let pre = ed
        .read_with(cx, |e, cx| e.script().read(cx).code(PreRequest).cloned())
        .unwrap();
    assert_eq!(
        pre.read_with(cx, |c, _| (c.value().to_string(), c.cursor())),
        ("foo();\n".to_string(), "foo();\n".len())
    );
}

#[gpui_kit::test]
fn the_request_editor_shows_and_edits_scripts(cx: &mut TestAppContext) {
    let col = scripted();
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, ed) = editor_for(cx, &ws, &root, "a.yml", false);
    let view = view_of(cx, &ws, &root, "a.yml");
    assert_eq!(view.scripts.pre_request, "bru.setVar('a', 1)");
    assert_eq!(view.scripts.tests, "test('t', function() {})");
    open_section(cx, win, Section::Script);
    let pre = ed
        .read_with(cx, |e, cx| e.script().read(cx).code(PreRequest).cloned())
        .unwrap();
    assert_eq!(
        pre.read_with(cx, |c, _| c.value().to_string()),
        "bru.setVar('a', 1)"
    );
    cx.update_window(win, |_, w, cx| w.click(("script-tab", 1usize), cx))
        .unwrap();
    frame(cx, win);
    replace_code(
        cx,
        win,
        Some("script-section"),
        "script-post-response-code",
        "let b = 2",
    );
    cx.run_until_parked();
    let view = view_of(cx, &ws, &root, "a.yml");
    assert_eq!(view.scripts.post_response, "let b = 2");
    assert!(view.dirty);
    // The tests editor sits under the post-response one, on the same sub-tab.
    replace_code(
        cx,
        win,
        Some("script-tests"),
        "script-tests-code",
        "let c = 3",
    );
    cx.run_until_parked();
    assert_eq!(view_of(cx, &ws, &root, "a.yml").scripts.tests, "let c = 3");
}

#[gpui_kit::test]
fn each_section_opens_at_its_own_scroll_offset(cx: &mut TestAppContext) {
    let col = scripted();
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, _ed) = editor_for(cx, &ws, &root, "a.yml", false);
    // Short enough that the Scripts section overflows the body.
    gpui_kit::VisualTestContext::from_window(win, cx)
        .simulate_resize(gpui_kit::size(gpui_kit::px(1000.), gpui_kit::px(340.)));
    frame(cx, win);
    // The top edge of `id` relative to the section body's, negative once scrolled past.
    let offset = |cx: &mut TestAppContext, id: &'static str| {
        cx.update_window(win, |_, w, _| {
            w.find(id).bounds().top() - w.find("section-body").bounds().top()
        })
        .unwrap()
    };
    open_section(cx, win, Section::Script);
    let at_rest = offset(cx, "script-section");
    cx.update_window(win, |_, w, cx| {
        let down =
            gpui_kit::ScrollDelta::Pixels(gpui_kit::point(gpui_kit::px(0.), gpui_kit::px(-1000.)));
        w.scroll("section-body", down, cx);
        w.render_frame(cx)
    })
    .unwrap();
    assert!(
        offset(cx, "script-section") < at_rest,
        "the Script section scrolled"
    );
    open_section(cx, win, Section::Headers);
    open_section(cx, win, Section::Script);
    frame(cx, win);
    assert_eq!(offset(cx, "script-section"), at_rest);
}

// Each script editor lays out like Body: Wrap shares the row of snippet buttons, and no label
// row sits between that row and the editor.
#[gpui_kit::test]
fn script_and_tests_put_wrap_beside_the_snippets(cx: &mut TestAppContext) {
    use apinata_app::style::{SPACE_2, at_zoom};
    use apinata_core::{SnippetPhase, script_snippets};
    let col = scripted();
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, _ed) = editor_for(cx, &ws, &root, "a.yml", false);
    for (tab, scope, code, slot) in [
        (
            0usize,
            "script-pre-request",
            "script-pre-request-code",
            SnippetPhase::PreRequest,
        ),
        (1, "script-tests", "script-tests-code", SnippetPhase::Tests),
    ] {
        open_section(cx, win, Section::Script);
        cx.update_window(win, |_, w, cx| w.click(("script-tab", tab), cx))
            .unwrap();
        let first = script_snippets()
            .iter()
            .find(|s| s.phases.contains(&slot))
            .unwrap();
        let id = gpui_kit::SharedString::from(format!("snippet-{}", first.id));
        let (snippet, wrap, editor) = cx
            .update_window(win, |_, w, cx| {
                w.render_frame(cx);
                let s = w.within(scope);
                (
                    s.find(id.clone()).bounds(),
                    s.find("script-wrap-toggle").bounds(),
                    s.find(code).bounds(),
                )
            })
            .unwrap();
        assert_eq!(snippet.center().y, wrap.center().y, "{scope}: Wrap row");
        assert!(
            editor.top() - snippet.bottom() <= at_zoom(SPACE_2, 1.0),
            "{scope}: a row sits between the snippets {snippet:?} and the editor {editor:?}"
        );
    }
}
