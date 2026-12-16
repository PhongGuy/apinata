//! The gRPC script section: Before call start and After call end tabs, Tests stacked under
//! After call end, collection-run hints and no snippets.

use crate::support;

use apinata_app::script_section::{ScriptFlavor, ScriptSection};
use apinata_app::snapshot::ScriptCode;
use apinata_core::ScriptPhase::{AfterCallEnd, BeforeCallStart, Tests};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, TestAppContext};
use support::*;

const GRPC: [apinata_core::ScriptPhase; 3] = [BeforeCallStart, AfterCallEnd, Tests];

// A gRPC section after its first load of `code`.
fn loaded(
    cx: &mut TestAppContext,
    code: ScriptCode,
) -> (gpui_kit::AnyWindowHandle, gpui_kit::Entity<ScriptSection>) {
    let (win, host) = host_section(cx, |w, cx| {
        ScriptSection::with_flavor(&GRPC, ScriptFlavor::Grpc, w, cx)
    });
    let s = host.read_with(cx, |h, _| h.view.clone());
    cx.update_window(win, |_, w, cx| s.update(cx, |s, cx| s.load(&code, w, cx)))
        .unwrap();
    frame(cx, win);
    (win, s)
}

#[gpui_kit::test]
fn two_tabs_with_tests_stacked_under_after_call_end(cx: &mut TestAppContext) {
    let (win, s) = loaded(cx, ScriptCode::default());
    assert_eq!(s.read_with(cx, |s, _| s.flavor()), ScriptFlavor::Grpc);
    assert_eq!(s.read_with(cx, |s, _| s.shown()), Some(BeforeCallStart));
    assert_eq!(
        s.read_with(cx, |s, _| s.label(BeforeCallStart)),
        "Before call start"
    );
    assert_eq!(
        s.read_with(cx, |s, _| s.label(AfterCallEnd)),
        "After call end"
    );
    assert_eq!(s.read_with(cx, |s, _| s.label(Tests)), "Tests");
    assert!(shown(cx, win, ("script-tab", 1usize)));
    assert!(!shown(cx, win, ("script-tab", 2usize)));
    assert!(shown(cx, win, "script-before-call-start-code"));
    assert!(!shown(cx, win, "script-tests-code"));
    cx.update_window(win, |_, w, cx| w.click(("script-tab", 1usize), cx))
        .unwrap();
    frame(cx, win);
    assert_eq!(s.read_with(cx, |s, _| s.shown()), Some(AfterCallEnd));
    assert!(shown(cx, win, "script-after-call-end-code"));
    assert!(shown(cx, win, "script-tests-code"));
    assert!(!shown(cx, win, "script-before-call-start-code"));
    assert!(!shown(cx, win, "snippet-status-200"));
}

#[gpui_kit::test]
fn grpc_editors_say_when_they_run(cx: &mut TestAppContext) {
    let (_win, s) = loaded(cx, ScriptCode::default());
    let hint = |cx: &mut TestAppContext, phase| {
        let code = s.read_with(cx, |s, _| s.code(phase).cloned()).unwrap();
        code.read_with(cx, |c, _| c.presentation().placeholder().to_string())
    };
    assert_eq!(
        hint(cx, BeforeCallStart),
        "Runs before the call starts in a collection run."
    );
    assert_eq!(
        hint(cx, AfterCallEnd),
        "Runs after the call ends in a collection run."
    );
    assert_eq!(
        hint(cx, Tests),
        "Add tests to check the call in a collection run."
    );
}

#[gpui_kit::test]
fn the_first_load_opens_the_first_side_with_a_script(cx: &mut TestAppContext) {
    let tests_only = ScriptCode {
        tests: "t()".into(),
        ..Default::default()
    };
    let (win, s) = loaded(cx, tests_only);
    assert_eq!(s.read_with(cx, |s, _| s.shown()), Some(AfterCallEnd));
    assert!(!present(cx, win, ("script-dot", 0usize)));
    assert!(present(cx, win, ("script-dot", 1usize)));
    let end_only = ScriptCode {
        after_call_end: "e()".into(),
        ..Default::default()
    };
    assert_eq!(
        loaded(cx, end_only).1.read_with(cx, |s, _| s.shown()),
        Some(AfterCallEnd)
    );
    let both = ScriptCode {
        before_call_start: "s()".into(),
        after_call_end: "e()".into(),
        ..Default::default()
    };
    let (win, s) = loaded(cx, both);
    assert_eq!(s.read_with(cx, |s, _| s.shown()), Some(BeforeCallStart));
    assert!(present(cx, win, ("script-dot", 0usize)));
    assert!(present(cx, win, ("script-dot", 1usize)));
    let blank = ScriptCode {
        after_call_end: " \n".into(),
        ..Default::default()
    };
    assert_eq!(
        loaded(cx, blank).1.read_with(cx, |s, _| s.shown()),
        Some(BeforeCallStart)
    );
}

#[gpui_kit::test]
fn a_tests_hit_selects_on_the_after_call_end_side(cx: &mut TestAppContext) {
    let code = ScriptCode {
        before_call_start: "s()".into(),
        tests: "t();\nmarker()".into(),
        ..Default::default()
    };
    let (win, s) = loaded(cx, code);
    assert_eq!(s.read_with(cx, |s, _| s.shown()), Some(BeforeCallStart));
    cx.update_window(win, |_, w, cx| {
        s.update(cx, |s, cx| s.select(Tests, 5..11, w, cx))
    })
    .unwrap();
    frame(cx, win);
    assert_eq!(s.read_with(cx, |s, _| s.shown()), Some(AfterCallEnd));
    let code = s.read_with(cx, |s, _| s.code(Tests).cloned()).unwrap();
    let (sel, value) = code.read_with(cx, |c, _| (c.selected_range(), c.value().to_string()));
    assert_eq!(&value[sel], "marker");
}
