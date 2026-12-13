//! The MCP script section: After call and Tests stacked, MCP hints, no snippets, bru.mcp
//! completion.

use crate::support;

use apinata_app::script_section::{ScriptFlavor, ScriptSection};
use apinata_app::snapshot::ScriptCode;
use apinata_core::ScriptPhase::{AfterClose, BeforeConnect, PostResponse, Tests};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, TestAppContext};
use support::*;

fn mcp_section(
    cx: &mut TestAppContext,
) -> (
    gpui_kit::AnyWindowHandle,
    gpui_kit::Entity<SectionHost<ScriptSection>>,
    gpui_kit::Entity<ScriptSection>,
) {
    let (win, host) = host_section(cx, |w, cx| {
        ScriptSection::with_flavor(&[PostResponse, Tests], ScriptFlavor::Mcp, w, cx)
    });
    let s = host.read_with(cx, |h, _| h.view.clone());
    (win, host, s)
}

#[gpui_kit::test]
fn after_call_and_tests_stack_without_a_switch_or_snippets(cx: &mut TestAppContext) {
    let (win, _host, s) = mcp_section(cx);
    assert_eq!(s.read_with(cx, |s, _| s.flavor()), ScriptFlavor::Mcp);
    assert_eq!(s.read_with(cx, |s, _| s.shown()), None);
    assert_eq!(s.read_with(cx, |s, _| s.label(PostResponse)), "After call");
    assert_eq!(s.read_with(cx, |s, _| s.label(Tests)), "Tests");
    assert!(shown(cx, win, "script-post-response-code"));
    assert!(shown(cx, win, "script-tests-code"));
    assert!(!shown(cx, win, "script-phase"));
    assert!(!shown(cx, win, "snippet-status-200"));
}

#[gpui_kit::test]
fn mcp_editors_say_when_they_run(cx: &mut TestAppContext) {
    let (_win, _host, s) = mcp_section(cx);
    let hint = |cx: &mut TestAppContext, phase| {
        let code = s.read_with(cx, |s, _| s.code(phase).cloned()).unwrap();
        code.read_with(cx, |c, _| c.presentation().placeholder().to_string())
    };
    assert_eq!(
        hint(cx, PostResponse),
        "Runs after each saved call in a collection run."
    );
    assert_eq!(hint(cx, Tests), "Add tests to check each saved call.");
}

#[gpui_kit::test]
fn a_request_section_keeps_its_labels(cx: &mut TestAppContext) {
    let (_win, host) = host_section(cx, |w, cx| {
        ScriptSection::new(&[PostResponse, Tests], w, cx)
    });
    let s = host.read_with(cx, |h, _| h.view.clone());
    assert_eq!(s.read_with(cx, |s, _| s.flavor()), ScriptFlavor::Request);
    assert_eq!(
        s.read_with(cx, |s, _| s.label(PostResponse)),
        "Post-response"
    );
}

// A Tests-only host, as `script_snippets` hosts it, shows the Tests snippet row.
#[gpui_kit::test]
fn a_request_tests_section_keeps_its_snippets(cx: &mut TestAppContext) {
    let (win, _host) = host_section(cx, |w, cx| ScriptSection::new(&[Tests], w, cx));
    assert!(shown(cx, win, "snippet-status-200"));
}

#[gpui_kit::test]
fn enter_accepts_an_mcp_member(cx: &mut TestAppContext) {
    let (win, _host, s) = mcp_section(cx);
    cx.update_window(win, |_, w, cx| {
        w.click_at("script-post-response-code", code_at(), cx);
        w.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    for ch in "bru.mcp.requ".chars() {
        cx.update_window(win, |_, w, cx| {
            w.input(&ch.to_string(), cx);
            w.render_frame(cx);
        })
        .unwrap();
        cx.run_until_parked();
    }
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.dispatch_keystroke(gpui_kit::Keystroke::parse("enter").unwrap(), cx);
        w.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    let code = s
        .read_with(cx, |s, _| s.code(PostResponse).cloned())
        .unwrap();
    assert_eq!(
        code.read_with(cx, |c, _| c.value().to_string()),
        "bru.mcp.request"
    );
}

const ALL: [apinata_core::ScriptPhase; 4] = [BeforeConnect, PostResponse, Tests, AfterClose];

// A four-phase MCP section after its first load of `code`.
fn loaded(
    cx: &mut TestAppContext,
    code: ScriptCode,
) -> (gpui_kit::AnyWindowHandle, gpui_kit::Entity<ScriptSection>) {
    let (win, host) = host_section(cx, |w, cx| {
        ScriptSection::with_flavor(&ALL, ScriptFlavor::Mcp, w, cx)
    });
    let s = host.read_with(cx, |h, _| h.view.clone());
    cx.update_window(win, |_, w, cx| s.update(cx, |s, cx| s.load(&code, w, cx)))
        .unwrap();
    frame(cx, win);
    (win, s)
}

#[gpui_kit::test]
fn three_tabs_switch_between_the_session_and_call_scripts(cx: &mut TestAppContext) {
    let (win, s) = loaded(cx, ScriptCode::default());
    assert!(shown(cx, win, "script-phase"));
    assert_eq!(s.read_with(cx, |s, _| s.shown()), Some(PostResponse));
    assert_eq!(
        s.read_with(cx, |s, _| s.label(BeforeConnect)),
        "Before connect"
    );
    assert_eq!(s.read_with(cx, |s, _| s.label(AfterClose)), "After close");
    for (tab, id) in [
        (0usize, "script-before-connect-code"),
        (2, "script-after-close-code"),
    ] {
        cx.update_window(win, |_, w, cx| w.click(("script-tab", tab), cx))
            .unwrap();
        frame(cx, win);
        assert!(shown(cx, win, id));
        assert!(!shown(cx, win, "script-post-response-code"));
    }
}

#[gpui_kit::test]
fn session_editors_say_when_they_run(cx: &mut TestAppContext) {
    let (_win, s) = loaded(cx, ScriptCode::default());
    let hint = |cx: &mut TestAppContext, phase| {
        let code = s.read_with(cx, |s, _| s.code(phase).cloned()).unwrap();
        code.read_with(cx, |c, _| c.presentation().placeholder().to_string())
    };
    assert_eq!(
        hint(cx, BeforeConnect),
        "Runs once before the session connects in a collection run."
    );
    assert_eq!(
        hint(cx, AfterClose),
        "Runs once after the session closes in a collection run."
    );
}

#[gpui_kit::test]
fn the_first_load_opens_the_first_side_with_a_script(cx: &mut TestAppContext) {
    let close_only = ScriptCode {
        after_close: "close()".into(),
        ..Default::default()
    };
    assert_eq!(
        loaded(cx, close_only).1.read_with(cx, |s, _| s.shown()),
        Some(AfterClose)
    );
    let both = ScriptCode {
        before_connect: "a()".into(),
        after_close: "b()".into(),
        ..Default::default()
    };
    let (win, s) = loaded(cx, both);
    assert_eq!(s.read_with(cx, |s, _| s.shown()), Some(BeforeConnect));
    assert!(present(cx, win, ("script-dot", 0usize)));
    assert!(!present(cx, win, ("script-dot", 1usize)));
    assert!(present(cx, win, ("script-dot", 2usize)));
    let tests_only = ScriptCode {
        tests: "test()".into(),
        ..Default::default()
    };
    assert_eq!(
        loaded(cx, tests_only).1.read_with(cx, |s, _| s.shown()),
        Some(PostResponse)
    );
    let blank = ScriptCode {
        before_connect: " \n".into(),
        ..Default::default()
    };
    assert_eq!(
        loaded(cx, blank).1.read_with(cx, |s, _| s.shown()),
        Some(PostResponse)
    );
}
