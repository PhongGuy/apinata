//! The grant dialog: what it shows of long scripts and many module changes, and its answers.

use crate::support;

use apinata_app::script_grant_dialog::{
    GrantScript, GrantView, capped_lines, grant_ask, module_lines, more_lines, open,
};
use apinata_core::{ModuleRecord, module_changes};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, ElementId, TestAppContext};
use support::*;

fn label(
    cx: &mut TestAppContext,
    win: AnyWindowHandle,
    id: impl Into<ElementId>,
) -> Option<String> {
    let id = id.into();
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.try_find(id).and_then(|e| e.label().map(str::to_owned))
    })
    .unwrap()
}

fn long_text() -> String {
    (0..100)
        .map(|_| "x".repeat(1000))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn a_short_text_is_shown_whole_and_escaped() {
    assert_eq!(
        capped_lines("a\tb\nc"),
        (vec!["a    b".to_owned(), "c".to_owned()], 0)
    );
}

#[test]
fn a_long_text_keeps_whole_lines_up_to_64_kib() {
    // 65 lines of 1000 bytes plus newline fit in 65536; the 66th does not.
    let (lines, more) = capped_lines(&long_text());
    assert_eq!((lines.len(), more), (65, 35));
    assert!(lines.iter().all(|l| l.len() == 1000));
}

#[test]
fn one_line_over_the_cap_is_cut_and_counted() {
    let (lines, more) = capped_lines(&"y".repeat(70_000));
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].len(), 64 * 1024);
    assert_eq!(more, 1);
}

#[test]
fn the_more_note_says_how_to_read_the_rest() {
    assert_eq!(more_lines(1), "1 more line; open the request to read all");
    assert_eq!(
        more_lines(35),
        "35 more lines; open the request to read all"
    );
}

#[test]
fn module_changes_read_as_paths_and_resolutions() {
    let col = write_tree(&[("lib/a.js", "x"), ("node_modules/left-pad/index.js", "y")]);
    let root = std::fs::canonicalize(col.path()).unwrap();
    let mut rec = ModuleRecord::new();
    rec.set_file("lib/a.js".into(), Some("0".repeat(64)));
    rec.set_file("lib/gone.js".into(), Some("1".repeat(64)));
    rec.set_resolution(
        String::new(),
        "left-pad".into(),
        Some("node_modules/left-pad/old.js".into()),
    );
    let mut lines = module_lines(&module_changes(&root, &rec));
    lines.sort();
    assert_eq!(
        lines,
        [
            "left-pad now loads node_modules/left-pad/index.js",
            "lib/a.js changed",
            "lib/gone.js is missing",
        ]
    );
}

#[test]
fn many_module_changes_list_twenty_then_a_count() {
    let col = write_tree(&[("opencollection.yml", ROOT)]);
    let root = std::fs::canonicalize(col.path()).unwrap();
    let mut rec = ModuleRecord::new();
    for i in 0..25 {
        rec.set_file(format!("lib/m{i:02}.js"), Some("2".repeat(64)));
    }
    let lines = module_lines(&module_changes(&root, &rec));
    assert_eq!(lines.len(), 21);
    assert!(lines[..20].iter().all(|l| l.ends_with(" is missing")));
    assert_eq!(lines[20], "and 5 more");
}

#[test]
fn the_grant_choices_default_to_running_without() {
    let ask = grant_ask();
    assert_eq!(
        ask.title.as_ref(),
        "Run these scripts with packages and files?"
    );
    let ids: Vec<&str> = ask.choices.iter().map(|c| c.id).collect();
    assert_eq!(ids, ["script-grant-run", "script-grant-without"]);
    let labels: Vec<&str> = ask.choices.iter().map(|c| c.label.as_ref()).collect();
    assert_eq!(labels, ["Run with packages and files", "Run without them"]);
    assert_eq!((ask.default, ask.cancel), (1, 1));
}

#[gpui_kit::test]
fn the_dialog_lists_capped_scripts_and_modules_and_escape_runs_without(cx: &mut TestAppContext) {
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", "http://127.0.0.1:9/ok")),
    ]);
    let s = started(cx, &col);
    let view = GrantView {
        scripts: vec![GrantScript::new(
            "a.yml (pre-request script, request)",
            &long_text(),
        )],
        modules: vec!["lib/a.js changed".into()],
    };
    let rx = cx
        .update_window(s.win, |_, w, cx| open(grant_ask(), view, w, cx))
        .unwrap();
    cx.run_until_parked();
    frame(cx, s.win);
    assert!(present(cx, s.win, "script-grant-run"));
    assert_eq!(
        label(cx, s.win, ("script-grant-script", 0usize)).as_deref(),
        Some("a.yml (pre-request script, request)")
    );
    assert_eq!(
        label(cx, s.win, ("script-grant-more", 0usize)).as_deref(),
        Some("35 more lines; open the request to read all")
    );
    assert_eq!(
        label(cx, s.win, ("script-grant-module", 0usize)).as_deref(),
        Some("lib/a.js changed")
    );
    cx.simulate_keystrokes(s.win, "escape");
    cx.run_until_parked();
    assert_eq!(rx.try_recv().ok(), Some(1));
}

#[gpui_kit::test]
fn a_click_on_run_with_answers_zero(cx: &mut TestAppContext) {
    let col = write_tree(&[("opencollection.yml", ROOT)]);
    let s = started(cx, &col);
    let view = GrantView {
        scripts: vec![GrantScript::new("a", "let a = 1")],
        modules: vec![],
    };
    let rx = cx
        .update_window(s.win, |_, w, cx| open(grant_ask(), view, w, cx))
        .unwrap();
    cx.run_until_parked();
    frame(cx, s.win);
    assert!(!present(cx, s.win, ("script-grant-more", 0usize)));
    cx.update_window(s.win, |_, w, cx| w.click("script-grant-run", cx))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(rx.try_recv().ok(), Some(0));
}
