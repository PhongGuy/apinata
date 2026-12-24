//! The Tests tab: assertions, then the script tests under one heading per script, with a
//! verdict filter.

use std::sync::Arc;

use crate::support;
use crate::support::Opened as _;

use apinata_app::command::{Command, Edit, Target, TreeOp};
use apinata_app::response_pane::{
    ResponsePane, ResponseTab, TEST_FILTERS, TestFilter, shows_no_tests, test_filter_keeps,
    test_line, test_source, test_summary, tests_total, verdict_colour,
};
use apinata_app::ui::{Tone, success_count_badge};
use apinata_core::{
    Assertion, AssertionOutcome, ItemPath, Outcome, RequestResult, ScriptPhase, TestOutcome,
    Verdict,
};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, Entity, TestAppContext, WindowOptions};
use support::*;
use wiremock::ResponseTemplate;

fn error(name: &str, message: &str) -> TestOutcome {
    let mut t = TestOutcome::new(
        ScriptPhase::Tests,
        name,
        Verdict::fail("", Some(message.into())),
    );
    t.script_error = true;
    t
}

fn outcomes() -> Vec<TestOutcome> {
    vec![
        TestOutcome::new(ScriptPhase::Tests, "ok", Verdict::Pass),
        TestOutcome::new(
            ScriptPhase::PostResponse,
            "bad",
            Verdict::fail("", Some("expected 1 to equal 2".into())),
        ),
        TestOutcome::new(
            ScriptPhase::Tests,
            "later",
            Verdict::skipped("bru.runRequest is not supported by Apinata"),
        ),
        error("Test script error", "boom"),
    ]
}

// Returns the `Sent` too, so its mock server and temp dirs live as long as the window.
fn shown(
    cx: &mut TestAppContext,
    tests: Vec<TestOutcome>,
    extra: &str,
) -> (Sent, AnyWindowHandle, Entity<ResponsePane>) {
    let s = send_once(cx, ResponseTemplate::new(200), extra);
    let mut r = (*s.result).clone();
    r.tests = tests;
    s.model
        .update(cx, |m, cx| m.show(std::sync::Arc::new(r), cx));
    support::init(cx);
    let model = s.model.clone();
    let (win, view) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |w, cx| {
                cx.new(|cx| ResponsePane::new(model, w, cx))
            })
        })
        .opened(cx)
        .unwrap();
    view.update(cx, |p, cx| p.set_tab(ResponseTab::Tests, cx));
    cx.run_until_parked();
    (s, win, view)
}

#[test]
fn each_entry_reads_as_a_verdict_and_a_line() {
    let lines: Vec<_> = outcomes().iter().map(test_line).collect();
    assert_eq!(
        lines,
        [
            ("pass", "ok".to_string()),
            ("fail", "bad: expected 1 to equal 2".to_string()),
            (
                "skipped",
                "later: bru.runRequest is not supported by Apinata".to_string()
            ),
            ("error", "Test script error, boom".to_string()),
        ]
    );
}

#[test]
fn each_entry_names_the_script_it_came_from() {
    let sources: Vec<_> = [
        ScriptPhase::PreRequest,
        ScriptPhase::PostResponse,
        ScriptPhase::Tests,
    ]
    .into_iter()
    .map(test_source)
    .collect();
    assert_eq!(
        sources,
        ["Pre-request script", "Post-response script", "Test script"]
    );
}

#[test]
fn script_errors_are_not_counted_as_tests() {
    assert_eq!(
        test_summary(&outcomes()).as_deref(),
        Some("1 passed, 1 failed, 1 skipped")
    );
    assert_eq!(
        test_summary(&[error("Test script error", "boom")]).as_deref(),
        Some("0 passed, 0 failed, 0 skipped")
    );
    assert_eq!(test_summary(&[]), None);
}

#[test]
fn the_filter_keeps_rows_by_their_verdict_word() {
    let words: Vec<_> = outcomes().iter().map(|t| test_line(t).0).collect();
    let kept = |f: Option<TestFilter>| -> Vec<&str> {
        words
            .iter()
            .copied()
            .filter(|w| test_filter_keeps(f, w))
            .collect()
    };
    assert_eq!(
        TEST_FILTERS,
        [
            None,
            Some(TestFilter::Passed),
            Some(TestFilter::Failed),
            Some(TestFilter::Skipped)
        ]
    );
    assert_eq!(kept(None), ["pass", "fail", "skipped", "error"]);
    assert_eq!(kept(Some(TestFilter::Passed)), ["pass"]);
    // A script that failed to run is a failure the filter must not hide.
    assert_eq!(kept(Some(TestFilter::Failed)), ["fail", "error"]);
    assert_eq!(kept(Some(TestFilter::Skipped)), ["skipped"]);
}

#[gpui_kit::test]
fn the_tab_lists_assertions_then_tests_under_their_script(cx: &mut TestAppContext) {
    let extra = "runtime:\n  assertions:\n    - expression: res.status\n      operator: eq\n      value: \"200\"\n";
    let (_s, win, view) = shown(cx, outcomes(), extra);
    assert!(present(cx, win, ("assertion", 0usize)));
    assert!(present(cx, win, "tests-summary"));
    for ix in 0..4usize {
        assert!(present(cx, win, ("test", ix)) && !present(cx, win, ("test-phase", ix)));
    }
    // One heading per script, in the order the scripts run.
    let headings: Vec<_> = (0..3usize)
        .map(|ix| {
            cx.update_window(win, |_, w, cx| {
                w.render_frame(cx);
                w.try_find(("test-script", ix))
                    .and_then(|e| e.label().map(str::to_owned))
            })
            .unwrap()
        })
        .collect();
    assert_eq!(
        headings,
        [
            Some("Post-response script".to_owned()),
            Some("Test script".to_owned()),
            None
        ]
    );
    let y = |cx: &mut TestAppContext, id: (&'static str, usize)| {
        cx.update_window(win, |_, w, cx| {
            w.render_frame(cx);
            w.find(id).bounds().origin.y
        })
        .unwrap()
    };
    assert!(y(cx, ("test-script", 0)) < y(cx, ("test", 1)));
    assert!(y(cx, ("test", 1)) < y(cx, ("test-script", 1)));
    assert!(y(cx, ("test-script", 1)) < y(cx, ("test", 0)));
    assert_eq!(
        view.read_with(cx, |p, cx| p.tab_count(ResponseTab::Tests, cx)),
        Some(5)
    );
    assert!(view.read_with(cx, |p, cx| p.count_is_danger(ResponseTab::Tests, cx)));
    cx.update(|cx| assert_eq!(verdict_colour("error", cx), cx.theme().danger));
}

// Every verdict word sits in one fixed-width column, so each row's text starts at the same x.
#[gpui_kit::test]
fn every_row_text_starts_at_the_same_x(cx: &mut TestAppContext) {
    let (_s, win, _view) = shown(cx, outcomes(), PASSES);
    let x = |cx: &mut TestAppContext, id: (&'static str, usize)| {
        cx.update_window(win, |_, w, cx| {
            w.render_frame(cx);
            w.find(id).bounds().origin.x
        })
        .unwrap()
    };
    let first = x(cx, ("test-text", 0));
    for ix in 1..4usize {
        assert_eq!(x(cx, ("test-text", ix)), first, "test row {ix}");
    }
    assert_eq!(x(cx, ("assertion-text", 0)), first, "assertion row");
}

#[gpui_kit::test]
fn the_filter_shows_only_rows_with_its_verdict(cx: &mut TestAppContext) {
    let (_s, win, view) = shown(cx, outcomes(), PASSES);
    assert!(present(cx, win, "tests-filter"));
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.within("tests-filter").click(2usize, cx)
    })
    .unwrap();
    frame(cx, win);
    assert_eq!(
        view.read_with(cx, |p, _| p.tests_filter()),
        Some(TestFilter::Failed)
    );
    let shown_rows = |cx: &mut TestAppContext| -> Vec<bool> {
        let mut rows: Vec<bool> = (0..4usize)
            .map(|ix| present(cx, win, ("test", ix)))
            .collect();
        rows.push(present(cx, win, ("assertion", 0usize)));
        rows
    };
    assert_eq!(shown_rows(cx), [false, true, false, true, false]);
    // A script with no row left loses its heading too; the totals stay whole.
    assert!(present(cx, win, ("test-script", 1usize)) && !present(cx, win, "assertions-heading"));
    assert!(present(cx, win, "tests-summary"));
    assert_eq!(
        label(cx, win, "tests-total").as_deref(),
        Some("2 passed, 1 failed, 1 skipped, 1 errored")
    );
    view.update(cx, |p, cx| p.set_tests_filter(Some(TestFilter::Passed), cx));
    frame(cx, win);
    assert_eq!(shown_rows(cx), [true, false, false, false, true]);
    view.update(cx, |p, cx| p.set_tests_filter(None, cx));
    frame(cx, win);
    assert_eq!(shown_rows(cx), [true; 5]);
}

#[gpui_kit::test]
fn a_filter_with_no_rows_says_so(cx: &mut TestAppContext) {
    let (_s, win, view) = shown(
        cx,
        vec![TestOutcome::new(ScriptPhase::Tests, "ok", Verdict::Pass)],
        "",
    );
    view.update(cx, |p, cx| {
        p.set_tests_filter(Some(TestFilter::Skipped), cx)
    });
    frame(cx, win);
    assert_eq!(
        label(cx, win, "tests-filter-none").as_deref(),
        Some("No skipped tests")
    );
}

#[gpui_kit::test]
fn passing_tests_alone_are_not_red(cx: &mut TestAppContext) {
    let (_s, win, view) = shown(
        cx,
        vec![TestOutcome::new(ScriptPhase::Tests, "ok", Verdict::Pass)],
        "",
    );
    assert!(!present(cx, win, "assertions-summary"));
    assert!(present(cx, win, ("test", 0usize)));
    assert!(!view.read_with(cx, |p, cx| p.count_is_danger(ResponseTab::Tests, cx)));
}

const PASSES: &str = "runtime:\n  assertions:\n    - expression: res.status\n      operator: eq\n      value: \"200\"\n";

fn label(cx: &mut TestAppContext, win: AnyWindowHandle, id: &'static str) -> Option<String> {
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.try_find(id).and_then(|e| e.label().map(str::to_owned))
    })
    .unwrap()
}

fn tone(cx: &mut TestAppContext, view: &Entity<ResponsePane>) -> Tone {
    view.read_with(cx, |p, cx| p.count_tone(ResponseTab::Tests, cx))
}

fn result_with(
    outcome: Outcome,
    assertions: Vec<Verdict>,
    tests: Vec<TestOutcome>,
) -> RequestResult {
    let assertions = assertions
        .into_iter()
        .map(|v| AssertionOutcome::new(Assertion::new("res.status", "eq", Some("200".into())), v))
        .collect();
    let mut r = RequestResult::from_parts(
        ItemPath::new("a.yml").unwrap(),
        "a",
        outcome,
        None,
        assertions,
    );
    r.tests = tests;
    r
}

#[test]
fn the_total_counts_assertions_and_tests_together() {
    let r = result_with(
        Outcome::Failed,
        vec![Verdict::Pass, Verdict::fail("500", None)],
        outcomes(),
    );
    assert_eq!(
        tests_total(&r).as_deref(),
        Some("2 passed, 2 failed, 1 skipped, 1 errored")
    );
    let r = result_with(Outcome::Passed, vec![Verdict::Pass], vec![]);
    assert_eq!(tests_total(&r).as_deref(), Some("1 passed, 0 failed"));
    let r = result_with(
        Outcome::Passed,
        vec![Verdict::skipped("needs JavaScript")],
        vec![],
    );
    // Every check skipped is not "No tests": the total says what was skipped.
    assert!(!shows_no_tests(&r));
    assert_eq!(
        tests_total(&r).as_deref(),
        Some("0 passed, 0 failed, 1 skipped")
    );
    let none = result_with(Outcome::Passed, vec![], vec![]);
    assert!(shows_no_tests(&none));
    assert_eq!(tests_total(&none), None);
    let errored = result_with(
        Outcome::Failed,
        vec![],
        vec![error("Test script error", "boom")],
    );
    assert!(
        !shows_no_tests(&errored),
        "a failed request never reads as no tests"
    );
    assert_eq!(
        tests_total(&errored).as_deref(),
        Some("0 passed, 0 failed, 1 errored")
    );
}

#[test]
fn a_success_badge_skips_zero() {
    assert!(success_count_badge(0).is_none());
    assert!(success_count_badge(2).is_some());
}

#[gpui_kit::test]
fn one_total_line_sits_over_labelled_groups(cx: &mut TestAppContext) {
    let (_s, win, view) = shown(cx, outcomes(), PASSES);
    assert_eq!(
        label(cx, win, "tests-total").as_deref(),
        Some("2 passed, 1 failed, 1 skipped, 1 errored")
    );
    assert_eq!(
        label(cx, win, "assertions-heading").as_deref(),
        Some("Assertions")
    );
    assert_eq!(label(cx, win, "tests-heading").as_deref(), Some("Tests"));
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        let total = w.find("tests-total").bounds();
        let a_head = w.find("assertions-heading").bounds();
        let a_row = w.find(("assertion", 0usize)).bounds();
        let t_head = w.find("tests-heading").bounds();
        let t_row = w.find(("test", 0usize)).bounds();
        assert!(total.bottom() <= a_head.top() && a_head.bottom() <= a_row.top());
        assert!(a_row.bottom() <= t_head.top() && t_head.bottom() <= t_row.top());
    })
    .unwrap();
    assert_eq!(tone(cx, &view), Tone::Danger);
}

#[gpui_kit::test]
fn all_passing_turns_the_badge_green(cx: &mut TestAppContext) {
    let pass = vec![TestOutcome::new(ScriptPhase::Tests, "ok", Verdict::Pass)];
    let (_s, win, view) = shown(cx, pass, "");
    assert_eq!(
        label(cx, win, "tests-total").as_deref(),
        Some("1 passed, 0 failed")
    );
    assert!(
        !present(cx, win, "assertions-heading"),
        "an empty group has no heading"
    );
    assert!(present(cx, win, "tests-heading"));
    assert_eq!(tone(cx, &view), Tone::Success);
}

#[gpui_kit::test]
fn skipped_checks_alone_read_as_skipped_not_no_tests(cx: &mut TestAppContext) {
    let skipped = vec![TestOutcome::new(
        ScriptPhase::Tests,
        "later",
        Verdict::skipped("scripts are off"),
    )];
    let (_s, win, view) = shown(cx, skipped, "");
    assert!(!present(cx, win, "tests-none"));
    assert_eq!(
        label(cx, win, "tests-total").as_deref(),
        Some("0 passed, 0 failed, 1 skipped")
    );
    assert!(
        present(cx, win, ("test", 0usize)),
        "the skipped entry still says why"
    );
    assert_eq!(tone(cx, &view), Tone::Muted);
}

#[gpui_kit::test]
fn a_pass_beside_a_skip_is_a_warning_not_green(cx: &mut TestAppContext) {
    let mixed = vec![
        TestOutcome::new(ScriptPhase::Tests, "ok", Verdict::Pass),
        TestOutcome::new(
            ScriptPhase::Tests,
            "later",
            Verdict::skipped("scripts are off"),
        ),
    ];
    let (_s, win, view) = shown(cx, mixed, "");
    assert_eq!(
        label(cx, win, "tests-total").as_deref(),
        Some("1 passed, 0 failed, 1 skipped")
    );
    assert_eq!(tone(cx, &view), Tone::Warning);
    let badge = cx
        .update_window(win, |_, w, cx| {
            w.render_frame(cx);
            w.try_find(("response-count", ResponseTab::Tests as usize))
                .and_then(|e| e.label().map(str::to_owned))
        })
        .unwrap();
    assert_eq!(badge.as_deref(), Some("1 passed, 1 skipped"));
}

fn tests_badge(cx: &mut TestAppContext, win: AnyWindowHandle) -> Option<String> {
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.try_find(("response-count", ResponseTab::Tests as usize))
            .and_then(|e| e.label().map(str::to_owned))
    })
    .unwrap()
}

// A failure badge says how many failed and how many scripts errored, counted as the total
// line counts them, rather than the count of every check.
#[gpui_kit::test]
fn a_failure_badge_says_how_many_failed(cx: &mut TestAppContext) {
    let (_s, win, view) = shown(cx, outcomes(), PASSES);
    assert_eq!(tone(cx, &view), Tone::Danger);
    assert_eq!(tests_badge(cx, win).as_deref(), Some("1 failed, 1 errored"));
}

#[gpui_kit::test]
fn a_script_error_alone_reads_as_errored_not_failed(cx: &mut TestAppContext) {
    let tests = vec![
        TestOutcome::new(ScriptPhase::Tests, "ok", Verdict::Pass),
        error(
            "Post-response script error",
            "this request's script, line 3: boom",
        ),
    ];
    let (_s, win, view) = shown(cx, tests, "");
    assert_eq!(tone(cx, &view), Tone::Danger);
    assert_eq!(
        label(cx, win, "tests-total").as_deref(),
        Some("1 passed, 0 failed, 1 errored")
    );
    assert_eq!(tests_badge(cx, win).as_deref(), Some("1 errored"));
    let row = cx
        .update_window(win, |_, w, cx| {
            w.render_frame(cx);
            w.try_find(("test-text", 1usize))
                .and_then(|e| e.label().map(str::to_owned))
        })
        .unwrap();
    assert_eq!(
        row.as_deref(),
        Some("Post-response script error, this request's script, line 3: boom")
    );
}

#[gpui_kit::test]
fn a_request_without_checks_says_no_tests(cx: &mut TestAppContext) {
    let (_s, win, view) = shown(cx, Vec::new(), "");
    assert_eq!(label(cx, win, "tests-none").as_deref(), Some("No tests"));
    assert!(!present(cx, win, "assertions-heading") && !present(cx, win, "tests-heading"));
    assert_eq!(tone(cx, &view), Tone::Muted);
}

#[gpui_kit::test]
fn a_warning_reads_as_a_sentence(cx: &mut TestAppContext) {
    let s = send_once(cx, ResponseTemplate::new(200), "");
    let mut r = (*s.result).clone();
    r.warnings = vec![apinata_core::Warning::ScriptsNotRun];
    s.model
        .update(cx, |m, cx| m.show(std::sync::Arc::new(r), cx));
    support::init(cx);
    let model = s.model.clone();
    let (win, view) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |w, cx| {
                cx.new(|cx| ResponsePane::new(model, w, cx))
            })
        })
        .opened(cx)
        .unwrap();
    cx.run_until_parked();
    assert_eq!(
        view.read_with(cx, |p, cx| p.warnings(cx)),
        ["Scripts not executed"]
    );
    assert!(present(cx, win, ("response-warning", 0usize)));
}

#[gpui_kit::test]
fn a_warning_that_starts_with_a_file_key_keeps_its_case(cx: &mut TestAppContext) {
    let s = send_once(cx, ResponseTemplate::new(200), "");
    let mut r = (*s.result).clone();
    r.warnings = vec![
        apinata_core::Warning::EncodeUrlIgnored,
        apinata_core::Warning::ScriptsNotRun,
    ];
    s.model
        .update(cx, |m, cx| m.show(std::sync::Arc::new(r), cx));
    support::init(cx);
    let model = s.model.clone();
    let (_win, view) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |w, cx| {
                cx.new(|cx| ResponsePane::new(model, w, cx))
            })
        })
        .opened(cx)
        .unwrap();
    cx.run_until_parked();
    assert_eq!(
        view.read_with(cx, |p, cx| p.warnings(cx)),
        [
            "encodeUrl: false is not supported; the URL is normalized",
            "Scripts not executed"
        ]
    );
}

#[gpui_kit::test]
fn an_ignored_run_control_shows_with_its_name_as_written(cx: &mut TestAppContext) {
    let s = send_once(cx, ResponseTemplate::new(200), "");
    let mut r = (*s.result).clone();
    r.warnings = vec![apinata_core::Warning::RunControlIgnored("skipRequest")];
    s.model
        .update(cx, |m, cx| m.show(std::sync::Arc::new(r), cx));
    support::init(cx);
    let model = s.model.clone();
    let (win, view) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |w, cx| {
                cx.new(|cx| ResponsePane::new(model, w, cx))
            })
        })
        .opened(cx)
        .unwrap();
    cx.run_until_parked();
    assert_eq!(
        view.read_with(cx, |p, cx| p.warnings(cx)),
        ["skipRequest only takes effect in a run; this send ignored it"]
    );
    assert!(present(cx, win, ("response-warning", 0usize)));
}

#[gpui_kit::test]
fn dropped_url_credentials_read_as_a_sentence(cx: &mut TestAppContext) {
    let s = send_once(cx, ResponseTemplate::new(200), "");
    let mut r = (*s.result).clone();
    r.warnings = vec![apinata_core::Warning::UrlCredentialsDropped];
    s.model
        .update(cx, |m, cx| m.show(std::sync::Arc::new(r), cx));
    support::init(cx);
    let model = s.model.clone();
    let (win, view) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |w, cx| {
                cx.new(|cx| ResponsePane::new(model, w, cx))
            })
        })
        .opened(cx)
        .unwrap();
    cx.run_until_parked();
    assert_eq!(
        view.read_with(cx, |p, cx| p.warnings(cx)),
        ["Credentials in the URL were not sent because the request has path params"]
    );
    assert!(present(cx, win, ("response-warning", 0usize)));
}

#[gpui_kit::test]
fn hidden_characters_past_the_eighth_place_show_as_one_warning_row(cx: &mut TestAppContext) {
    let mut extra = String::from("  headers:\n");
    for i in 0..9 {
        extra.push_str(&format!("    - name: X-{i}\n      value: \"a\u{200b}b\"\n"));
    }
    let s = send_once(cx, ResponseTemplate::new(200), &extra);
    assert_eq!(s.result.response.as_ref().map(|r| r.status()), Some(200));
    support::init(cx);
    let model = s.model.clone();
    let (win, view) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |w, cx| {
                cx.new(|cx| ResponsePane::new(model, w, cx))
            })
        })
        .opened(cx)
        .unwrap();
    cx.run_until_parked();
    let lines = view.read_with(cx, |p, cx| p.warnings(cx));
    assert_eq!(lines.len(), 9, "{lines:?}");
    assert_eq!(lines[8], "Hidden characters in 1 more place are not listed");
    let row = cx
        .update_window(win, |_, w, cx| {
            w.render_frame(cx);
            w.try_find(("response-warning", 8usize))
                .and_then(|e| e.label().map(str::to_owned))
        })
        .unwrap();
    assert_eq!(
        row.as_deref(),
        Some("Hidden characters in 1 more place are not listed")
    );
}

#[gpui_kit::test]
fn a_sent_hidden_character_shows_as_a_warning_row(cx: &mut TestAppContext) {
    let extra = "  headers:\n    - name: X-Token\n      value: \"a\u{200b}b\"\n";
    let s = send_once(cx, ResponseTemplate::new(200), extra);
    assert_eq!(s.result.response.as_ref().map(|r| r.status()), Some(200));
    support::init(cx);
    let model = s.model.clone();
    let (win, view) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |w, cx| {
                cx.new(|cx| ResponsePane::new(model, w, cx))
            })
        })
        .opened(cx)
        .unwrap();
    cx.run_until_parked();
    assert_eq!(
        view.read_with(cx, |p, cx| p.warnings(cx)),
        ["Hidden character U+200B in the value of header \"X-Token\""]
    );
    let row = cx
        .update_window(win, |_, w, cx| {
            w.render_frame(cx);
            w.try_find(("response-warning", 0usize))
                .and_then(|e| e.label().map(str::to_owned))
        })
        .unwrap();
    assert_eq!(
        row.as_deref(),
        Some("Hidden character U+200B in the value of header \"X-Token\"")
    );
}

// `shown`, with `edit` applied to the sent result before it goes on screen.
fn shown_edited(
    cx: &mut TestAppContext,
    extra: &str,
    edit: impl FnOnce(&mut RequestResult),
) -> (Sent, AnyWindowHandle, Entity<ResponsePane>) {
    let (s, win, view) = shown(cx, Vec::new(), extra);
    let mut r = (*s.result).clone();
    edit(&mut r);
    s.model
        .update(cx, |m, cx| m.show(std::sync::Arc::new(r), cx));
    cx.run_until_parked();
    (s, win, view)
}

// The verdict a stale result claims for `res.status eq 200`, which a re-check overturns.
fn stale_verdict(r: &mut RequestResult) {
    let assertion = Assertion::new("res.status", "eq", Some("200".to_owned()));
    r.assertions = vec![AssertionOutcome::new(assertion, Verdict::fail("500", None))];
    r.outcome = Outcome::Failed;
}

fn shown_verdicts(cx: &mut TestAppContext, s: &Sent) -> Vec<&'static str> {
    use apinata_app::send_model::SendState;
    s.model.read_with(cx, |m, _| match m.state() {
        SendState::Done(r) => (r.assertions.iter())
            .map(|a| match a.verdict() {
                Verdict::Pass => "pass",
                Verdict::Fail { .. } => "fail",
                _ => "other",
            })
            .collect(),
        _ => Vec::new(),
    })
}

#[gpui_kit::test]
fn re_check_evaluates_the_shown_response_without_sending(cx: &mut TestAppContext) {
    let (s, win, _view) = shown_edited(cx, PASSES, stale_verdict);
    assert_eq!(shown_verdicts(cx, &s), ["fail"]);
    assert_eq!(label(cx, win, "tests-recheck").as_deref(), Some("Re-check"));
    cx.update_window(win, |_, w, cx| w.click("tests-recheck", cx))
        .unwrap();
    wait_real(cx, |cx| shown_verdicts(cx, &s) == ["pass"]);
    let outcome = s.model.read_with(cx, |m, _| match m.state() {
        apinata_app::send_model::SendState::Done(r) => r.outcome,
        _ => panic!("no result"),
    });
    assert_eq!(outcome, Outcome::Passed);
    assert_eq!(served(cx, &s.server).len(), 1);
}

#[gpui_kit::test]
fn a_refused_re_check_says_why_in_its_tooltip(cx: &mut TestAppContext) {
    let (s, win, _view) = shown_edited(cx, PASSES, |r| {
        stale_verdict(r);
        r.response_scrubbed = true;
    });
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.hover("tests-recheck", cx)
    })
    .unwrap();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(800));
    frame(cx, win);
    assert_eq!(
        label(cx, win, "tests-recheck-tooltip"),
        Some(apinata_core::RecheckRefused::ResponseScrubbed.to_string())
    );
    // A locked button does nothing when pressed.
    cx.update_window(win, |_, w, cx| w.click("tests-recheck", cx))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(shown_verdicts(cx, &s), ["fail"]);
}

#[gpui_kit::test]
fn script_tests_kept_through_a_re_check_say_they_are_from_the_send(cx: &mut TestAppContext) {
    let (s, win, _view) = shown_edited(cx, PASSES, |r| {
        stale_verdict(r);
        r.tests = vec![TestOutcome::new(ScriptPhase::Tests, "ok", Verdict::Pass)];
    });
    assert!(!present(cx, win, "tests-from-send"));
    cx.update_window(win, |_, w, cx| w.click("tests-recheck", cx))
        .unwrap();
    wait_real(cx, |cx| shown_verdicts(cx, &s) == ["pass"]);
    frame(cx, win);
    assert!(present(cx, win, ("test", 0usize)));
    assert_eq!(
        label(cx, win, "tests-from-send").as_deref(),
        Some(apinata_app::response_pane::TESTS_FROM_SEND)
    );
}

#[gpui_kit::test]
fn the_palette_command_re_checks_the_active_tab(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let col = collection_for(&server.uri(), PASSES);
    let s = started(cx, &col);
    let tab = open_tab(cx, &s.ws, &s.root, "a.yml");
    frame(cx, s.win);
    let editor = editor_of(cx, &s, tab);
    let model = editor.read_with(cx, |e, _| e.send_model().clone());
    let r = s.root.clone();
    model.update(cx, |m, cx| m.send(&r, ip("a.yml"), cx));
    let sent = finished(cx, &model);
    let mut stale = (*sent).clone();
    stale_verdict(&mut stale);
    model.update(cx, |m, cx| m.show(std::sync::Arc::new(stale), cx));
    gpui_kit::VisualTestContext::from_window(s.win, cx)
        .dispatch_action(apinata_app::tab_area::RecheckAssertions);
    wait_real(cx, |cx| {
        model.read_with(cx, |m, _| match m.state() {
            apinata_app::send_model::SendState::Done(r) => {
                matches!(r.assertions[0].verdict(), Verdict::Pass)
            }
            _ => false,
        })
    });
    assert_eq!(served(cx, &server).len(), 1);
}

// The filter reads the re-checked verdicts, and the send's note sits under the Tests heading.
#[gpui_kit::test]
fn the_filter_follows_re_checked_verdicts(cx: &mut TestAppContext) {
    let (s, win, view) = shown_edited(cx, PASSES, |r| {
        stale_verdict(r);
        r.tests = vec![TestOutcome::new(ScriptPhase::Tests, "ok", Verdict::Pass)];
    });
    view.update(cx, |p, cx| p.set_tests_filter(Some(TestFilter::Failed), cx));
    frame(cx, win);
    assert!(present(cx, win, ("assertion", 0usize)));
    cx.update_window(win, |_, w, cx| w.click("tests-recheck", cx))
        .unwrap();
    wait_real(cx, |cx| shown_verdicts(cx, &s) == ["pass"]);
    frame(cx, win);
    assert!(!present(cx, win, ("assertion", 0usize)));
    assert!(present(cx, win, "tests-filter-none"));
    view.update(cx, |p, cx| p.set_tests_filter(Some(TestFilter::Passed), cx));
    frame(cx, win);
    assert!(present(cx, win, ("assertion", 0usize)));
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        let heading = w.find("tests-heading").bounds();
        let note = w.find("tests-from-send").bounds();
        let row = w.find(("test", 0usize)).bounds();
        assert!(heading.bottom() <= note.top() && note.bottom() <= row.top());
    })
    .unwrap();
}

type Landings = std::rc::Rc<std::cell::RefCell<Vec<Arc<RequestResult>>>>;

/// The distinct results the model comes to show, in order.
fn landings(cx: &mut TestAppContext, s: &Sent) -> Landings {
    use apinata_app::send_model::SendState;
    let seen = Landings::default();
    let log = seen.clone();
    cx.update(|cx| {
        cx.observe(&s.model, move |m, cx| {
            let SendState::Done(r) = m.read(cx).state() else {
                return;
            };
            let mut log = log.borrow_mut();
            if !log.last().is_some_and(|last| Arc::ptr_eq(last, r)) {
                log.push(Arc::clone(r));
            }
        })
        .detach();
    });
    seen
}

fn recheck(cx: &mut TestAppContext, s: &Sent) {
    let root = s.root.clone();
    s.model
        .update(cx, |m, cx| m.recheck(&root, ip("a.yml"), cx));
}

fn rechecks_ended(cx: &mut TestAppContext, s: &Sent) {
    wait_real(cx, |cx| s.model.read_with(cx, |m, _| !m.is_rechecking()));
}

#[gpui_kit::test]
fn clicks_while_a_re_check_runs_leave_one_more(cx: &mut TestAppContext) {
    let (s, _win, _view) = shown_edited(cx, PASSES, stale_verdict);
    let seen = landings(cx, &s);
    for _ in 0..4 {
        recheck(cx, &s);
    }
    assert!(s.model.read_with(cx, |m, _| m.is_rechecking()));
    assert!(seen.borrow().is_empty(), "nothing is judged in the click");
    rechecks_ended(cx, &s);
    assert_eq!(seen.borrow().len(), 2);
    assert_eq!(shown_verdicts(cx, &s), ["pass"]);
    // The last one leaves nothing waiting, so the next click runs.
    recheck(cx, &s);
    rechecks_ended(cx, &s);
    assert_eq!(seen.borrow().len(), 3);
}

#[gpui_kit::test]
fn a_re_check_of_a_result_no_longer_shown_is_dropped(cx: &mut TestAppContext) {
    let (s, _win, _view) = shown_edited(cx, PASSES, stale_verdict);
    let stale = |s: &Sent| {
        let mut r = (*s.result).clone();
        stale_verdict(&mut r);
        Arc::new(r)
    };
    recheck(cx, &s);
    let other = stale(&s);
    s.model.update(cx, |m, cx| m.show(other, cx));
    rechecks_ended(cx, &s);
    assert_eq!(shown_verdicts(cx, &s), ["fail"], "it judged another result");
    // One waiting is dropped with the result it was asked on.
    recheck(cx, &s);
    recheck(cx, &s);
    let other = stale(&s);
    s.model.update(cx, |m, cx| m.show(other, cx));
    rechecks_ended(cx, &s);
    assert_eq!(shown_verdicts(cx, &s), ["fail"]);
}

// The request is gone, so the first has no answer; the one waiting must still get its turn.
#[gpui_kit::test]
fn a_re_check_without_an_answer_leaves_the_next_one_free(cx: &mut TestAppContext) {
    let (s, _win, _view) = shown_edited(cx, PASSES, stale_verdict);
    let root = s.root.clone();
    s.model.update(cx, |m, cx| {
        m.recheck(&root, ip("gone.yml"), cx);
        m.recheck(&root, ip("a.yml"), cx);
    });
    rechecks_ended(cx, &s);
    assert_eq!(shown_verdicts(cx, &s), ["pass"]);
}

// One request's assertions never judge the response of another.
#[gpui_kit::test]
fn a_waiting_re_check_is_dropped_when_another_request_is_shown(cx: &mut TestAppContext) {
    let (s, _win, _view) = shown_edited(cx, PASSES, stale_verdict);
    let elsewhere = s.root.join("elsewhere");
    for (root, item) in [(&s.root, "b.yml"), (&elsewhere, "a.yml")] {
        let mut asked = (*s.result).clone();
        stale_verdict(&mut asked);
        let mut other = asked.clone();
        other.path = ip(item);
        (s.model).update(cx, |m, cx| m.show_at(&s.root, Arc::new(asked), cx));
        recheck(cx, &s);
        recheck(cx, &s);
        (s.model).update(cx, |m, cx| m.show_at(root, Arc::new(other), cx));
        rechecks_ended(cx, &s);
        assert_eq!(shown_verdicts(cx, &s), ["fail"], "{item} in {root:?}");
    }
}

fn command(cx: &mut TestAppContext, s: &Sent, command: Command) {
    (s.ws).update(cx, |w, cx| w.send(&s.root, command, cx));
}

// Makes `item` assert each of `statuses`, so the verdicts shown tell which text was judged.
fn assert_statuses(cx: &mut TestAppContext, s: &Sent, item: &str, statuses: &[&str]) {
    let edit = Edit::Assertions(
        (statuses.iter())
            .map(|status| Assertion::new("res.status", "eq", Some((*status).to_owned())))
            .collect(),
    );
    let target = Target::Request(ip(item));
    command(cx, s, Command::Edit { target, edit });
}

fn rename(cx: &mut TestAppContext, s: &Sent, item: &str, name: &str) {
    let op = TreeOp::Rename {
        item: ip(item),
        name: name.to_owned(),
        rename_file: true,
    };
    command(cx, s, Command::Tree(op));
}

#[gpui_kit::test]
fn a_waiting_re_check_judges_the_request_as_clicked_after_a_rename(cx: &mut TestAppContext) {
    let (s, _win, _view) = shown_edited(cx, PASSES, stale_verdict);
    recheck(cx, &s);
    assert_statuses(cx, &s, "a.yml", &["200", "200"]);
    recheck(cx, &s);
    rename(cx, &s, "a.yml", "z");
    rechecks_ended(cx, &s);
    assert_eq!(shown_verdicts(cx, &s), ["pass", "pass"]);
    assert!(s.col.path().join("z.yml").exists(), "the rename ran");
}

#[gpui_kit::test]
fn a_waiting_re_check_ignores_a_request_that_took_the_old_name(cx: &mut TestAppContext) {
    let (s, _win, _view) = shown_edited(cx, PASSES, stale_verdict);
    let (item, name) = (ip("a.yml"), "b".to_owned());
    command(cx, &s, Command::Tree(TreeOp::Clone { item, name }));
    wait_real(cx, |_| s.col.path().join("b.yml").exists());
    assert_statuses(cx, &s, "b.yml", &["500"]);
    recheck(cx, &s);
    assert_statuses(cx, &s, "a.yml", &["200", "200"]);
    recheck(cx, &s);
    rename(cx, &s, "a.yml", "z");
    rename(cx, &s, "b.yml", "a");
    rechecks_ended(cx, &s);
    assert_eq!(shown_verdicts(cx, &s), ["pass", "pass"]);
    let files = ["a.yml", "b.yml", "z.yml"].map(|f| s.col.path().join(f).exists());
    assert_eq!(files, [true, false, true], "the renames ran");
}

#[gpui_kit::test]
fn an_edit_after_the_last_click_is_not_judged(cx: &mut TestAppContext) {
    let (s, _win, _view) = shown_edited(cx, PASSES, stale_verdict);
    recheck(cx, &s);
    recheck(cx, &s);
    assert_statuses(cx, &s, "a.yml", &["200", "200"]);
    rechecks_ended(cx, &s);
    assert_eq!(shown_verdicts(cx, &s), ["pass"]);
}

// A re-check has no script host, so it would skip the assertion the send saw fail.
#[gpui_kit::test]
fn a_newer_send_keeps_its_verdicts_from_a_waiting_re_check(cx: &mut TestAppContext) {
    use apinata_app::send_model::SendState;
    let script = PASSES.replace("res.status", "res.getStatus().toFixed(0)");
    let (s, _win, _view) = shown_edited(cx, &script, stale_verdict);
    let mut fresh = (*s.result).clone();
    stale_verdict(&mut fresh);
    let fresh = Arc::new(fresh);
    recheck(cx, &s);
    recheck(cx, &s);
    let shown = Arc::clone(&fresh);
    s.model.update(cx, |m, cx| m.show(shown, cx));
    rechecks_ended(cx, &s);
    s.model.read_with(cx, |m, _| {
        let SendState::Done(r) = m.state() else {
            panic!("no result");
        };
        assert_eq!(r.outcome, Outcome::Failed);
        assert!(Arc::ptr_eq(r, &fresh));
    });
}

#[gpui_kit::test]
fn a_click_on_the_result_shown_now_replaces_the_one_waiting(cx: &mut TestAppContext) {
    let (s, _win, _view) = shown_edited(cx, PASSES, stale_verdict);
    recheck(cx, &s);
    recheck(cx, &s);
    let mut other = (*s.result).clone();
    stale_verdict(&mut other);
    s.model.update(cx, |m, cx| m.show(Arc::new(other), cx));
    let seen = landings(cx, &s);
    recheck(cx, &s);
    rechecks_ended(cx, &s);
    assert_eq!(shown_verdicts(cx, &s), ["pass"]);
    assert_eq!(seen.borrow().len(), 1);
}

#[test]
fn mcp_session_entries_name_their_script() {
    assert_eq!(
        test_source(ScriptPhase::BeforeConnect),
        "Before-connect script"
    );
    assert_eq!(test_source(ScriptPhase::AfterClose), "After-close script");
}

#[gpui_kit::test]
fn session_scripts_head_the_first_and_last_groups(cx: &mut TestAppContext) {
    let tests = vec![
        TestOutcome::new(ScriptPhase::AfterClose, "closed", Verdict::Pass),
        TestOutcome::new(ScriptPhase::Tests, "call", Verdict::Pass),
        TestOutcome::new(ScriptPhase::BeforeConnect, "connected", Verdict::Pass),
    ];
    let (_s, win, _view) = shown(cx, tests, "");
    let headings: Vec<_> = (0..3usize)
        .map(|ix| {
            cx.update_window(win, |_, w, cx| {
                w.render_frame(cx);
                w.try_find(("test-script", ix))
                    .and_then(|e| e.label().map(str::to_owned))
            })
            .unwrap()
        })
        .collect();
    assert_eq!(
        headings,
        [
            Some("Before-connect script".to_owned()),
            Some("Test script".to_owned()),
            Some("After-close script".to_owned())
        ]
    );
}
