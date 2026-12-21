//! The MCP output pane's Tests tab: the strip, HTTP's badge and body over a call's checks,
//! and the line saying why there is nothing to show.

use crate::mcp_tab_checks::{ADD, checked_item, checks};
use crate::support::*;

use apinata_app::mcp_launch::ALWAYS;
use apinata_app::mcp_model::{McpListing, McpModel};
use apinata_app::mcp_output_view::McpOutputView;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, Entity, TestAppContext};
use tempfile::TempDir;

const NOTE: &str = "mcp-tests-note";

struct Tab {
    _spot: TempDir,
    _col: TempDir,
    s: Started,
    model: Entity<McpModel>,
    out: Entity<McpOutputView>,
}

fn parts(
    cx: &mut TestAppContext,
    s: &Started,
    rel: &str,
) -> (Entity<McpModel>, Entity<McpOutputView>) {
    let tab =
        s.ws.update(cx, |w, cx| w.open_item(&s.root, ip(rel), true, cx))
            .expect("opens");
    frame(cx, s.win);
    cx.read(|app| {
        let e = s
            .shell
            .read(app)
            .tab_area()
            .read(app)
            .editor(tab)
            .expect("editor")
            .read(app);
        (e.mcp_model().clone(), e.mcp_output().clone())
    })
}

fn label(
    cx: &mut TestAppContext,
    win: AnyWindowHandle,
    id: impl Into<gpui_kit::ElementId>,
) -> Option<String> {
    frame(cx, win);
    let id = id.into();
    cx.update_window(win, |_, w, _| {
        w.try_find(id).and_then(|e| e.label().map(str::to_owned))
    })
    .unwrap()
}

fn click(cx: &mut TestAppContext, win: AnyWindowHandle, id: impl Into<gpui_kit::ElementId>) {
    frame(cx, win);
    cx.update_window(win, |_, w, cx| w.click(id, cx)).unwrap();
    cx.run_until_parked();
}

fn showing(cx: &mut TestAppContext, win: AnyWindowHandle, id: &'static str) -> bool {
    frame(cx, win);
    present(cx, win, id)
}

/// The stdio fixture's own tab over `checked_item(top)`, scripts allowed when `allowed`, open.
fn stdio_tab(cx: &mut TestAppContext, top: &str, allowed: bool) -> Tab {
    http_ready(cx);
    let spot = tempfile::tempdir().unwrap();
    let item = checked_item(&spot.path().join("pid"), top);
    let col = write_tree(&[("opencollection.yml", ROOT), ("local.yml", &item)]);
    let root = col.path().to_path_buf();
    let s = started_with(cx, &col, |p| {
        if allowed {
            allow_scripts(p, &root);
        }
    });
    let (model, out) = parts(cx, &s, "local.yml");
    let root = s.root.clone();
    assert!(model.update(cx, |m, cx| m.connect(&root, ip("local.yml"), cx)));
    wait_real(cx, |cx| showing(cx, s.win, ALWAYS));
    click(cx, s.win, ALWAYS);
    wait_real(cx, |cx| model.read_with(cx, |m, _| !m.tools().is_empty()));
    Tab {
        _spot: spot,
        _col: col,
        s,
        model,
        out,
    }
}

fn saved(cx: &mut TestAppContext, t: &Tab, tool: &str) {
    let root = t.s.root.clone();
    assert!(t.model.update(cx, |m, cx| m.run_saved(
        &root,
        ip("local.yml"),
        tool,
        ADD,
        Some(0),
        cx
    )));
}

fn done(cx: &mut TestAppContext, model: &Entity<McpModel>) {
    wait_real(cx, |cx| {
        model.read_with(cx, |m, _| m.last_call().is_some() && !m.is_calling())
    });
}

#[gpui_kit::test]
fn the_strip_offers_tests_which_wait_for_a_tool_call(cx: &mut TestAppContext) {
    let t = stdio_tab(cx, &checks(), true);
    assert_eq!(
        label(cx, t.s.win, "mcp-tab-result").as_deref(),
        Some("Result")
    );
    assert_eq!(
        label(cx, t.s.win, "mcp-tab-tests").as_deref(),
        Some("Tests")
    );
    assert_eq!(label(cx, t.s.win, "mcp-tab-log").as_deref(), Some("Log"));
    click(cx, t.s.win, "mcp-tab-tests");
    assert!(t.out.read_with(cx, |o, _| o.showing_tests()));
    assert_eq!(
        label(cx, t.s.win, NOTE).as_deref(),
        Some("Call a tool to run its tests.")
    );
}

#[gpui_kit::test]
fn a_failing_test_shows_the_danger_badge_and_every_check(cx: &mut TestAppContext) {
    let t = stdio_tab(cx, &checks(), true);
    click(cx, t.s.win, "mcp-tab-tests");
    saved(cx, &t, "add");
    done(cx, &t.model);
    assert!(
        t.out.read_with(cx, |o, _| o.showing_tests()),
        "a finished call keeps Tests showing"
    );
    assert_eq!(
        label(cx, t.s.win, "mcp-tests-count").as_deref(),
        Some("1 failed")
    );
    assert_eq!(
        label(cx, t.s.win, "tests-total").as_deref(),
        Some("2 passed, 1 failed")
    );
    assert!(present(cx, t.s.win, ("assertion", 0usize)));
    assert!(!present(cx, t.s.win, NOTE));
}

#[gpui_kit::test]
fn scripts_left_off_say_so_above_the_assertions(cx: &mut TestAppContext) {
    let t = stdio_tab(cx, &checks(), false);
    saved(cx, &t, "add");
    wait_real(cx, |cx| showing(cx, t.s.win, "script-trust-skip"));
    click(cx, t.s.win, "script-trust-skip");
    done(cx, &t.model);
    click(cx, t.s.win, "mcp-tab-tests");
    assert_eq!(
        label(cx, t.s.win, NOTE).as_deref(),
        Some("Scripts did not run, so the after-call script and tests were not checked.")
    );
    assert!(present(cx, t.s.win, ("assertion", 0usize)));
    assert_eq!(
        label(cx, t.s.win, "tests-total").as_deref(),
        Some("1 passed, 0 failed, 1 skipped")
    );
    assert_eq!(
        label(cx, t.s.win, "mcp-tests-count").as_deref(),
        Some("1 passed, 1 skipped")
    );
}

#[gpui_kit::test]
fn a_call_that_did_not_return_ran_no_tests(cx: &mut TestAppContext) {
    let t = stdio_tab(cx, &checks(), true);
    saved(cx, &t, "nope");
    done(cx, &t.model);
    click(cx, t.s.win, "mcp-tab-tests");
    assert_eq!(
        label(cx, t.s.win, NOTE).as_deref(),
        Some("No tests ran: the call did not return.")
    );
}

#[gpui_kit::test]
fn an_unchecked_call_shows_no_tests_and_a_read_needs_a_tool_call(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mcp_served(cx);
    let col = mcp_collection(&server.url);
    let s = started(cx, &col);
    let (model, _out) = parts(cx, &s, "tools.yml");
    let root = s.root.clone();
    assert!(model.update(cx, |m, cx| m.connect(&root, ip("tools.yml"), cx)));
    wait_real(cx, |cx| {
        model.read_with(cx, |m, _| {
            !m.tools().is_empty() && matches!(m.resources(), McpListing::Listed(_))
        })
    });
    assert!(model.update(cx, |m, cx| {
        m.select_tool("add", cx);
        m.set_args("add", ADD.to_owned(), cx);
        m.call(&root, ip("tools.yml"), cx)
    }));
    done(cx, &model);
    click(cx, s.win, "mcp-tab-tests");
    assert_eq!(label(cx, s.win, "tests-none").as_deref(), Some("No tests"));
    model.update(cx, |m, cx| m.select_resource("file:///readme.md", cx));
    assert!(model.update(cx, |m, cx| m.read_resource(cx)));
    done(cx, &model);
    assert_eq!(
        label(cx, s.win, NOTE).as_deref(),
        Some("Tests run on tool calls only.")
    );
}

const SKIPS: &str = "\nruntime:\n  scripts:\n    - type: after-response\n      code: \"bru.runner.skipRequest();\"\n";

#[gpui_kit::test]
fn an_ignored_run_control_shows_under_the_result_status(cx: &mut TestAppContext) {
    let t = stdio_tab(cx, SKIPS, true);
    saved(cx, &t, "add");
    done(cx, &t.model);
    assert_eq!(
        label(cx, t.s.win, "mcp-result-status").as_deref(),
        Some("OK")
    );
    assert_eq!(
        label(cx, t.s.win, ("mcp-result-warning", 0usize)).as_deref(),
        Some("skipRequest only takes effect in a run; this send ignored it")
    );
    assert_eq!(label(cx, t.s.win, ("mcp-result-warning", 1usize)), None);
}

#[gpui_kit::test]
fn a_call_without_warnings_shows_no_warning_row(cx: &mut TestAppContext) {
    let t = stdio_tab(cx, &checks(), true);
    saved(cx, &t, "add");
    done(cx, &t.model);
    assert_eq!(label(cx, t.s.win, ("mcp-result-warning", 0usize)), None);
}

// A hidden character in the typed tool arguments shows as the call's own warning.
#[gpui_kit::test]
fn a_hidden_character_in_the_tool_arguments_shows_under_the_result(cx: &mut TestAppContext) {
    let t = stdio_tab(cx, &checks(), true);
    let root = t.s.root.clone();
    let args = "{\"a\": 2, \"b\": 3, \"note\": \"x\u{202e}y\"}";
    assert!(t.model.update(cx, |m, cx| m.run_saved(
        &root,
        ip("local.yml"),
        "add",
        args,
        Some(0),
        cx
    )));
    done(cx, &t.model);
    assert_eq!(
        label(cx, t.s.win, ("mcp-result-warning", 0usize)).as_deref(),
        Some("Hidden character U+202E in the tool arguments")
    );
    assert_eq!(label(cx, t.s.win, ("mcp-result-warning", 1usize)), None);
}
