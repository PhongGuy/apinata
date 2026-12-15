//! The grant dialog: what it shows of long scripts and many module changes, and its answers.

use crate::support;

use apinata_app::script_gate::{grant_question, trust_question_for};
use apinata_app::script_grant_dialog::{
    CUT_HIDDEN_NOTE, CUT_NOTE, GrantScript, GrantView, HIDDEN_NOTE, TEXT_CAP, capped_lines,
    grant_ask, grant_ask_for, module_lines, more_lines, more_note, open,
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
        (vec!["a    b".to_owned(), "c".to_owned()], false, 0)
    );
}

#[test]
fn a_long_text_keeps_whole_lines_up_to_64_kib() {
    // 65 lines of 1000 bytes plus newline fit in 65536; the 66th does not.
    let (lines, cut, more) = capped_lines(&long_text());
    assert_eq!((lines.len(), cut, more), (65, false, 35));
    assert!(lines.iter().all(|l| l.len() == 1000));
}

#[test]
fn one_line_over_the_cap_is_cut_and_marked() {
    let (lines, cut, more) = capped_lines(&format!("{}\nz\nw", "y".repeat(70_000)));
    assert_eq!(lines, [format!("{}\u{2026}", "y".repeat(TEXT_CAP))]);
    assert!(cut);
    assert_eq!(more, 2);
    let script = GrantScript::new("a", &"y".repeat(70_000));
    assert_eq!((script.cut, script.more), (true, 0));
}

#[test]
fn a_first_line_of_exactly_the_cap_is_shown_whole() {
    let line = "y".repeat(TEXT_CAP);
    assert_eq!(capped_lines(&line), (vec![line.clone()], false, 0));
    assert_eq!(
        capped_lines(&format!("{line}\nz")),
        (vec![line.clone()], false, 1)
    );
}

#[test]
fn the_more_note_counts_the_rest_of_a_cut_line() {
    assert_eq!(more_note(false, 0), None);
    assert_eq!(
        more_note(false, 35).as_deref(),
        Some(more_lines(35).as_str())
    );
    assert_eq!(
        more_note(true, 0).as_deref(),
        Some("The rest of this line is cut; show the full scripts to read all")
    );
    assert_eq!(
        more_note(true, 1).as_deref(),
        Some("The rest of this line and 1 more line; show the full scripts to read all")
    );
    assert_eq!(
        more_note(true, 2).as_deref(),
        Some("The rest of this line and 2 more lines; show the full scripts to read all")
    );
}

#[test]
fn the_more_note_says_how_to_read_the_rest() {
    assert_eq!(
        more_lines(1),
        "1 more line; show the full scripts to read all"
    );
    assert_eq!(
        more_lines(35),
        "35 more lines; show the full scripts to read all"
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
        .update_window(s.win, |_, w, cx| open(grant_ask(), view, w, cx).0)
        .unwrap();
    cx.run_until_parked();
    frame(cx, s.win);
    assert!(!present(cx, s.win, "script-grant-run"));
    assert!(present(cx, s.win, "script-grant-reveal"));
    assert_eq!(
        label(cx, s.win, ("script-grant-script", 0usize)).as_deref(),
        Some("a.yml (pre-request script, request)")
    );
    assert_eq!(
        label(cx, s.win, ("script-grant-more", 0usize)).as_deref(),
        Some("35 more lines; show the full scripts to read all")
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
        .update_window(s.win, |_, w, cx| open(grant_ask(), view, w, cx).0)
        .unwrap();
    cx.run_until_parked();
    frame(cx, s.win);
    assert!(!present(cx, s.win, ("script-grant-more", 0usize)));
    cx.update_window(s.win, |_, w, cx| w.click("script-grant-run", cx))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(rx.try_recv().ok(), Some(0));
}

#[test]
fn a_review_of_modules_alone_asks_about_the_modules() {
    let modules_only = GrantView {
        scripts: vec![],
        modules: vec!["lib/a.js changed".into()],
    };
    let ask = grant_ask_for(&modules_only);
    assert_eq!(
        ask.title.as_ref(),
        "Run scripts with these changed modules?"
    );
    let ids: Vec<&str> = ask.choices.iter().map(|c| c.id).collect();
    assert_eq!(ids, ["script-grant-run", "script-grant-without"]);
    let with_scripts = GrantView {
        scripts: vec![GrantScript::new("a", "let a = 1")],
        modules: vec![],
    };
    assert_eq!(grant_ask_for(&with_scripts).title, grant_ask().title);
}

#[gpui_kit::test]
fn the_module_list_has_a_heading(cx: &mut TestAppContext) {
    let col = write_tree(&[("opencollection.yml", ROOT)]);
    let s = started(cx, &col);
    let view = GrantView {
        scripts: vec![],
        modules: vec!["lib/a.js changed".into()],
    };
    let ask = grant_ask_for(&view);
    let _rx = cx
        .update_window(s.win, |_, w, cx| open(ask, view, w, cx).0)
        .unwrap();
    cx.run_until_parked();
    frame(cx, s.win);
    assert_eq!(
        label(cx, s.win, "script-grant-dialog").as_deref(),
        Some("Run scripts with these changed modules?")
    );
    assert_eq!(
        label(cx, s.win, "script-grant-modules").as_deref(),
        Some("Changed modules")
    );
    assert!(!present(cx, s.win, ("script-grant-script", 0usize)));
}

const SHOWN: &str = "let k = '<secret>';\nbru.setVar('a', 1)";
const RAW: &str = "let k = require('evil').run();\nbru.setVar('a', 1)";

fn masked_view() -> GrantView {
    GrantView {
        scripts: vec![
            GrantScript::new("a", "let a = 1"),
            GrantScript::masked("b", SHOWN, RAW),
        ],
        modules: vec![],
    }
}

#[test]
fn a_view_needs_a_reveal_only_when_a_script_is_masked() {
    assert!(masked_view().needs_reveal());
    let plain = GrantView {
        scripts: vec![GrantScript::new("a", "let a = 1")],
        modules: vec!["lib/a.js changed".into()],
    };
    assert!(!plain.needs_reveal());
}

#[gpui_kit::test]
fn a_masked_script_offers_no_run_until_its_hidden_parts_are_shown(cx: &mut TestAppContext) {
    let col = write_tree(&[("opencollection.yml", ROOT)]);
    let s = started(cx, &col);
    let rx = cx
        .update_window(s.win, |_, w, cx| open(grant_ask(), masked_view(), w, cx).0)
        .unwrap();
    cx.run_until_parked();
    frame(cx, s.win);
    assert!(!present(cx, s.win, "script-grant-run"));
    assert!(present(cx, s.win, "script-grant-without"));
    assert_eq!(
        label(cx, s.win, "script-grant-hidden").as_deref(),
        Some(HIDDEN_NOTE)
    );
    assert_eq!(
        label(cx, s.win, ("script-grant-code", 1usize)).as_deref(),
        Some(SHOWN)
    );
    cx.update_window(s.win, |_, w, cx| w.click("script-grant-reveal", cx))
        .unwrap();
    cx.run_until_parked();
    frame(cx, s.win);
    assert_eq!(
        label(cx, s.win, ("script-grant-code", 1usize)).as_deref(),
        Some(RAW)
    );
    assert_eq!(
        label(cx, s.win, ("script-grant-code", 0usize)).as_deref(),
        Some("let a = 1")
    );
    assert!(!present(cx, s.win, "script-grant-reveal"));
    assert!(!present(cx, s.win, "script-grant-hidden"));
    cx.update_window(s.win, |_, w, cx| w.click("script-grant-run", cx))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(rx.try_recv().ok(), Some(0));
}

#[gpui_kit::test]
fn enter_before_the_reveal_runs_without_grants(cx: &mut TestAppContext) {
    let col = write_tree(&[("opencollection.yml", ROOT)]);
    let s = started(cx, &col);
    let rx = cx
        .update_window(s.win, |_, w, cx| open(grant_ask(), masked_view(), w, cx).0)
        .unwrap();
    cx.run_until_parked();
    frame(cx, s.win);
    cx.simulate_keystrokes(s.win, "enter");
    cx.run_until_parked();
    assert_eq!(rx.try_recv().ok(), Some(1));
}

#[gpui_kit::test]
fn enter_before_the_reveal_never_grants_even_when_the_default_would(cx: &mut TestAppContext) {
    let col = write_tree(&[("opencollection.yml", ROOT)]);
    let s = started(cx, &col);
    let mut ask = grant_ask();
    ask.default = 0;
    let rx = cx
        .update_window(s.win, |_, w, cx| open(ask, masked_view(), w, cx).0)
        .unwrap();
    cx.run_until_parked();
    frame(cx, s.win);
    cx.simulate_keystrokes(s.win, "enter");
    cx.run_until_parked();
    assert_eq!(rx.try_recv().ok(), Some(1));
}

#[gpui_kit::test]
fn the_trust_question_offers_no_granted_run_until_the_reveal(cx: &mut TestAppContext) {
    let col = write_tree(&[("opencollection.yml", ROOT)]);
    let s = started(cx, &col);
    let ask = grant_question(trust_question_for(false));
    let _rx = cx
        .update_window(s.win, |_, w, cx| open(ask, masked_view(), w, cx).0)
        .unwrap();
    cx.run_until_parked();
    frame(cx, s.win);
    assert!(!present(cx, s.win, "script-trust-run"));
    assert!(present(cx, s.win, "script-trust-never"));
    cx.update_window(s.win, |_, w, cx| w.click("script-grant-reveal", cx))
        .unwrap();
    cx.run_until_parked();
    frame(cx, s.win);
    assert!(present(cx, s.win, "script-trust-run"));
}

// Running without packages and files still allows the collection and approves the masked
// texts, so it waits for the reveal as Run does; Enter before it answers Don't run.
#[gpui_kit::test]
fn the_trust_question_offers_no_run_without_grants_until_the_reveal(cx: &mut TestAppContext) {
    let col = write_tree(&[("opencollection.yml", ROOT)]);
    let s = started(cx, &col);
    let ask = grant_question(trust_question_for(false));
    let skip = ask.choices.iter().position(|c| c.id == "script-trust-skip");
    let rx = cx
        .update_window(s.win, |_, w, cx| open(ask, masked_view(), w, cx).0)
        .unwrap();
    cx.run_until_parked();
    frame(cx, s.win);
    assert!(!present(cx, s.win, "script-trust-run-ungranted"));
    cx.update_window(s.win, |_, w, cx| w.click("script-grant-reveal", cx))
        .unwrap();
    cx.run_until_parked();
    frame(cx, s.win);
    assert!(present(cx, s.win, "script-trust-run-ungranted"));

    let ask = grant_question(trust_question_for(false));
    cx.simulate_keystrokes(s.win, "escape");
    cx.run_until_parked();
    let rx2 = cx
        .update_window(s.win, |_, w, cx| open(ask, masked_view(), w, cx).0)
        .unwrap();
    cx.run_until_parked();
    frame(cx, s.win);
    cx.simulate_keystrokes(s.win, "enter");
    cx.run_until_parked();
    assert_eq!(rx2.try_recv().ok(), skip);
    drop(rx);
}

#[gpui_kit::test]
fn an_unmasked_view_shows_no_reveal(cx: &mut TestAppContext) {
    let col = write_tree(&[("opencollection.yml", ROOT)]);
    let s = started(cx, &col);
    let view = GrantView {
        scripts: vec![GrantScript::new("a", "let a = 1")],
        modules: vec![],
    };
    let _rx = cx
        .update_window(s.win, |_, w, cx| open(grant_ask(), view, w, cx).0)
        .unwrap();
    cx.run_until_parked();
    frame(cx, s.win);
    assert!(present(cx, s.win, "script-grant-run"));
    assert!(!present(cx, s.win, "script-grant-reveal"));
    assert!(!present(cx, s.win, "script-grant-hidden"));
}

#[test]
fn a_view_needs_a_reveal_when_a_script_is_cut() {
    let cut_lines = GrantView {
        scripts: vec![GrantScript::new("a", &long_text())],
        modules: vec![],
    };
    assert!(cut_lines.needs_reveal());
    let cut_line = GrantView {
        scripts: vec![GrantScript::new("a", &"y".repeat(TEXT_CAP + 1))],
        modules: vec![],
    };
    assert!(cut_line.needs_reveal());
}

#[gpui_kit::test]
fn a_script_cut_at_the_cap_offers_no_run_until_shown_whole(cx: &mut TestAppContext) {
    let col = write_tree(&[("opencollection.yml", ROOT)]);
    let s = started(cx, &col);
    let view = GrantView {
        scripts: vec![GrantScript::new("a", &long_text())],
        modules: vec![],
    };
    let rx = cx
        .update_window(s.win, |_, w, cx| open(grant_ask(), view, w, cx).0)
        .unwrap();
    cx.run_until_parked();
    frame(cx, s.win);
    assert!(!present(cx, s.win, "script-grant-run"));
    assert_eq!(
        label(cx, s.win, "script-grant-hidden").as_deref(),
        Some(CUT_NOTE)
    );
    assert_eq!(
        label(cx, s.win, "script-grant-reveal").as_deref(),
        Some("Show the full scripts")
    );
    cx.update_window(s.win, |_, w, cx| w.click("script-grant-reveal", cx))
        .unwrap();
    cx.run_until_parked();
    frame(cx, s.win);
    assert_eq!(
        label(cx, s.win, ("script-grant-code", 0usize)),
        Some(long_text())
    );
    assert!(!present(cx, s.win, ("script-grant-more", 0usize)));
    cx.update_window(s.win, |_, w, cx| w.click("script-grant-run", cx))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(rx.try_recv().ok(), Some(0));
}

#[gpui_kit::test]
fn a_masked_and_a_cut_script_share_one_note(cx: &mut TestAppContext) {
    let col = write_tree(&[("opencollection.yml", ROOT)]);
    let s = started(cx, &col);
    let mut view = masked_view();
    view.scripts.push(GrantScript::new("c", &long_text()));
    let rx = cx
        .update_window(s.win, |_, w, cx| open(grant_ask(), view, w, cx).0)
        .unwrap();
    cx.run_until_parked();
    frame(cx, s.win);
    assert_eq!(
        label(cx, s.win, "script-grant-hidden").as_deref(),
        Some(CUT_HIDDEN_NOTE)
    );
    cx.simulate_keystrokes(s.win, "enter");
    cx.run_until_parked();
    assert_eq!(rx.try_recv().ok(), Some(1));
}
