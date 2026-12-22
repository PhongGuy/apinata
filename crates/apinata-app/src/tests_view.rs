//! The Tests view of one run row, shared by the response pane and the MCP output pane: the
//! verdict filter, the totals, the assertions, the script tests and the contract checks, and
//! the badge's tone and words.

use apinata_core::contract::{
    ContractCheck, ContractCheckKind, ContractVerdict, SchemaFailure, redact_pointer,
};
use apinata_core::{RequestResult, ScriptPhase, Verdict};
use gpui_kit::base::ObservedElement;
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, Div, FontWeight, Stateful, TestSupportExt as _, div};

use crate::response_pane::{
    TEST_FILTERS, TESTS_FROM_SEND, TestFilter, assertion_engine_text, assertion_line,
    assertion_summary, check_counts, redacted_assertion_line, scroll_frame, shows_no_tests,
    test_filter_keeps, test_line, test_source, test_summary, tests_total, verdict_colour,
};
use crate::ui::Tone;
use crate::{style, ui};

/// The Tests badge's tone for `result`: danger when an assertion or a contract check failed
/// or a script test failed or errored, warning when it passed with a check skipped, success
/// when it has a pass and reads as "No tests" no more, else muted.
pub fn tests_tone(result: &RequestResult) -> Tone {
    let failed = (result.assertions.iter()).any(|o| matches!(o.verdict(), Verdict::Fail { .. }))
        || (result.tests.iter()).any(|t| matches!(test_line(t).0, "fail" | "error"))
        || result.contract_failed();
    if failed {
        return Tone::Danger;
    }
    let contract_has = |word| contract_words(result).any(|w| w == word);
    let passed = (result.assertions.iter()).any(|o| assertion_line(o).0 == "pass")
        || (result.tests.iter()).any(|t| test_line(t).0 == "pass")
        || contract_has("pass");
    let skipped = (result.assertions.iter()).any(|o| assertion_line(o).0 == "skipped")
        || (result.tests.iter()).any(|t| test_line(t).0 == "skipped")
        || contract_has("skipped");
    match (passed && !shows_no_tests(result), skipped) {
        (true, true) => Tone::Warning,
        (true, false) => Tone::Success,
        _ => Tone::Muted,
    }
}

/// The Tests badge's words for `result`: "{n} failed", "{m} errored" or both, counted as the
/// total line counts them, and "{n} passed, {m} skipped" when a pass sits beside skips; `None`
/// keeps the plain number.
pub fn tests_badge_text(result: &RequestResult) -> Option<String> {
    let tone = tests_tone(result);
    if !matches!(tone, Tone::Danger | Tone::Warning) {
        return None;
    }
    let c = check_counts(result);
    Some(match tone {
        Tone::Danger => [(c.failed, "failed"), (c.errored, "errored")]
            .into_iter()
            .filter(|(n, _)| *n > 0)
            .map(|(n, word)| format!("{n} {word}"))
            .collect::<Vec<_>>()
            .join(", "),
        _ => format!("{} passed, {} skipped", c.passed, c.skipped),
    })
}

/// A check kind as the app names it: Operation, Status, Content type, Required headers, Body.
pub fn contract_label(kind: ContractCheckKind) -> &'static str {
    match kind {
        ContractCheckKind::Operation => "Operation",
        ContractCheckKind::Status => "Status",
        ContractCheckKind::ContentType => "Content type",
        ContractCheckKind::Headers => "Required headers",
        ContractCheckKind::Body => "Body",
        _ => "Check",
    }
}

/// A check's verdict word (`pass`, `fail` or `skipped`) and its line: the label, and for a
/// skipped check `<label> (skipped: <reason>)`.
pub fn contract_line(check: &ContractCheck) -> (&'static str, String) {
    let label = contract_label(check.kind);
    match &check.verdict {
        ContractVerdict::Pass => ("pass", label.to_owned()),
        ContractVerdict::Fail => ("fail", label.to_owned()),
        ContractVerdict::Skipped { reason, .. } => {
            ("skipped", format!("{label} (skipped: {reason})"))
        }
        // A verdict this app does not know yet is never read as a pass or a fail.
        _ => ("skipped", label.to_owned()),
    }
}

/// One failure as `<instance_path>: <reason> (<schema_path>)`, the instance path redacted key
/// by key; `<reason> (<schema_path>)` when the failure is about the response as a whole.
pub fn contract_failure_line(failure: &SchemaFailure, result: &RequestResult) -> String {
    let tail = format!("{} ({})", failure.reason, failure.schema_path);
    if failure.instance_path.is_empty() {
        return tail;
    }
    let place = redact_pointer(&failure.instance_path, |s| result.redact(s));
    format!("{place}: {tail}")
}

/// "N passed, N failed, N skipped" over the report's checks; `None` when not checked.
pub fn contract_summary(result: &RequestResult) -> Option<String> {
    result.contract.as_ref()?;
    let count = |word| contract_words(result).filter(|w| *w == word).count();
    Some(format!(
        "{} passed, {} failed, {} skipped",
        count("pass"),
        count("fail"),
        count("skipped")
    ))
}

/// The verdict word of each contract check of `result`, as its row shows it; none when the
/// response was not checked.
pub fn contract_words(result: &RequestResult) -> impl Iterator<Item = &'static str> + '_ {
    (result.contract.iter()).flat_map(|c| c.checks.iter().map(|check| contract_line(check).0))
}

/// The count badge for `tone`: the words when the tone has them, else the plain `count`.
/// `None` when the count is zero and the tone has no words.
pub fn tests_badge(tone: Tone, words: Option<&str>, count: usize) -> Option<AnyElement> {
    match (tone, words) {
        (Tone::Danger, Some(text)) => Some(ui::danger_text_badge(text.to_string())),
        (Tone::Danger, None) => ui::danger_count_badge(count),
        (Tone::Success, _) => ui::success_count_badge(count),
        (Tone::Warning, Some(text)) => Some(ui::warning_text_badge(text.to_string())),
        (Tone::Warning, None) => ui::warning_count_badge(count),
        (Tone::Muted, _) => ui::count_badge(count),
    }
}

/// `result`'s Tests body: "No tests" or the filter bar, the totals, then the assertions and
/// the script tests `filter` keeps. Picking a filter calls `on_filter`; `recheck` sits beside
/// the filter, and `from_send` notes that the script tests are the send's.
pub fn tests_view(
    result: &RequestResult,
    filter: Option<TestFilter>,
    on_filter: impl Fn(Option<TestFilter>, &mut App) + 'static,
    recheck: Option<AnyElement>,
    from_send: bool,
    cx: &App,
) -> AnyElement {
    let none = shows_no_tests(result).then(|| {
        div()
            .id("tests-none")
            .test_support()
            .aria_label("No tests")
            .pb(style::SPACE_2)
            .text_color(cx.theme().muted_foreground)
            .child("No tests")
    });
    let total = tests_total(result).map(|line| {
        div()
            .id("tests-total")
            .test_support()
            .aria_label(line.clone())
            .pb(style::SPACE_2)
            .font_weight(FontWeight::SEMIBOLD)
            .child(line)
    });
    let pick = (!shows_no_tests(result)).then(|| tests_filter_bar(filter, on_filter));
    let assertions: Vec<_> = (result.assertions.iter().enumerate())
        .map(|(ix, o)| (ix, o, redacted_assertion_line(o, result)))
        .filter(|(_, _, (verdict, _))| test_filter_keeps(filter, verdict))
        .collect();
    let kept_tests = (result.tests.iter())
        .filter(|t| test_filter_keeps(filter, test_line(t).0))
        .count();
    let kept_checks = contract_words(result)
        .filter(|w| test_filter_keeps(filter, w))
        .count();
    let nothing_kept = assertions.is_empty() && kept_tests == 0 && kept_checks == 0;
    let filtered_out = (filter.is_some() && !shows_no_tests(result) && nothing_kept).then(|| {
        let text = filter_none_text(filter);
        div()
            .id("tests-filter-none")
            .test_support()
            .aria_label(text)
            .text_color(cx.theme().muted_foreground)
            .child(text)
    });
    let heading = (!assertions.is_empty())
        .then(|| assertion_summary(&result.assertions))
        .flatten()
        .map(|line| {
            group_heading(
                "assertions-heading",
                "Assertions",
                "assertions-summary",
                line,
                cx,
            )
        });
    // Re-check sits beside the filter, so it stays in reach whatever the filter shows.
    let top = h_flex()
        .items_start()
        .gap(style::SPACE_2)
        .child(v_flex().flex_1().min_w_0().children(none).children(pick))
        .children(recheck);
    scroll_frame(
        "response-assertions",
        v_flex()
            .child(top)
            .children(total)
            .children(filtered_out)
            .children(heading)
            .children(assertions.into_iter().map(|(ix, o, (verdict, text))| {
                // The engine's own words stay on offer behind the plain sentence.
                let engine = assertion_engine_text(o).map(|raw| result.redact(raw));
                h_flex()
                    .id(("assertion", ix))
                    .test_support()
                    .aria_label(text.clone())
                    .items_start()
                    .gap(style::SPACE_2)
                    .child(verdict_cell(("assertion-verdict", ix), verdict, cx))
                    .child(
                        wrapping_line(("assertion-text", ix), text)
                            .when_some(engine, |line, tip| {
                                line.tooltip(ui::text_tooltip("assertion-tooltip", tip))
                            }),
                    )
            }))
            .children(tests_block(result, filter, from_send, cx))
            .children(contract_block(result, filter, cx)),
    )
}

// The contract checks under the script tests: a summary, the matched operation, then each
// check `filter` keeps with its failures indented under it. Failures are numbered across the
// whole report, so a failure keeps its id whatever the filter shows.
fn contract_block(result: &RequestResult, filter: Option<TestFilter>, cx: &App) -> Option<Div> {
    let report = result.contract.as_ref()?;
    let summary = contract_summary(result)?;
    let mut first_failure = 0;
    let rows: Vec<_> = (report.checks.iter().enumerate())
        .map(|(ix, check)| {
            let start = first_failure;
            first_failure += check.failures.len();
            (ix, check, start, contract_line(check))
        })
        .filter(|(_, _, _, (verdict, _))| test_filter_keeps(filter, verdict))
        .map(|(ix, check, start, (verdict, text))| {
            let failures = (check.failures.iter().enumerate()).map(|(fx, f)| {
                let line = contract_failure_line(f, result);
                div()
                    .id(("contract-failure", start + fx))
                    .test_support()
                    .aria_label(line.clone())
                    .pl(style::SPACE_4)
                    .text_color(cx.theme().muted_foreground)
                    .child(line)
            });
            v_flex()
                .child(
                    h_flex()
                        .id(("contract", ix))
                        .test_support()
                        .aria_label(text.clone())
                        .items_start()
                        .gap(style::SPACE_2)
                        .child(verdict_cell(("contract-verdict", ix), verdict, cx))
                        .child(wrapping_line(("contract-text", ix), text)),
                )
                .children(failures)
        })
        .collect();
    if rows.is_empty() {
        return None;
    }
    let operation = report.operation.clone().map(|op| {
        div()
            .id("contract-operation")
            .test_support()
            .aria_label(op.clone())
            .pb(style::SPACE_1)
            .text_color(cx.theme().muted_foreground)
            .child(op)
    });
    Some(
        v_flex()
            .pt(style::SPACE_2)
            .child(group_heading(
                "contract-heading",
                "Contract",
                "contract-summary",
                summary,
                cx,
            ))
            .children(operation)
            .children(rows),
    )
}

// The All / Passed / Failed / Skipped segments.
fn tests_filter_bar(
    filter: Option<TestFilter>,
    on_filter: impl Fn(Option<TestFilter>, &mut App) + 'static,
) -> Div {
    let selected = (TEST_FILTERS.iter())
        .position(|f| *f == filter)
        .unwrap_or(0);
    let pick = ui::segmented(
        "tests-filter",
        ["All", "Passed", "Failed", "Skipped"],
        selected,
        move |ix, _, cx| on_filter(TEST_FILTERS.get(*ix).copied().flatten(), cx),
    );
    h_flex().pb(style::SPACE_2).child(pick)
}
// The script tests under the assertions: a summary, then one heading per script in run order
// over the rows `filter` keeps. A script left with no rows drops its heading, and the block
// drops entirely when no row is left. After a re-check (`from_send`) a note under the heading
// says the rows are the send's, since scripts never run again.
fn tests_block(
    result: &RequestResult,
    filter: Option<TestFilter>,
    from_send: bool,
    cx: &App,
) -> Option<Div> {
    let summary = test_summary(&result.tests)?;
    let mut phases: Vec<ScriptPhase> = Vec::new();
    for t in &result.tests {
        if !phases.contains(&t.phase) {
            phases.push(t.phase);
        }
    }
    phases.sort_by_key(|p| phase_rank(*p));
    let groups: Vec<_> = (phases.into_iter().enumerate())
        .filter_map(|(gx, phase)| {
            let rows: Vec<_> = (result.tests.iter().enumerate())
                .filter(|(_, t)| t.phase == phase)
                .map(|(ix, t)| (ix, test_line(t)))
                .filter(|(_, (verdict, _))| test_filter_keeps(filter, verdict))
                .map(|(ix, (verdict, text))| {
                    let text = result.redact(&text);
                    h_flex()
                        .id(("test", ix))
                        .test_support()
                        .aria_label(text.clone())
                        .items_start()
                        .gap(style::SPACE_2)
                        .child(verdict_cell(("test-verdict", ix), verdict, cx))
                        .child(wrapping_line(("test-text", ix), text))
                })
                .collect();
            (!rows.is_empty()).then(|| {
                let name = test_source(phase);
                v_flex()
                    .child(
                        div()
                            .id(("test-script", gx))
                            .test_support()
                            .aria_label(name)
                            .py(style::SPACE_1)
                            .text_color(cx.theme().muted_foreground)
                            .child(name),
                    )
                    .children(rows)
            })
        })
        .collect();
    (!groups.is_empty()).then(|| {
        v_flex()
            .pt(style::SPACE_2)
            .child(group_heading(
                "tests-heading",
                "Tests",
                "tests-summary",
                summary,
                cx,
            ))
            .when(from_send, |block| {
                block.child(
                    div()
                        .id("tests-from-send")
                        .test_support()
                        .aria_label(TESTS_FROM_SEND)
                        .pb(style::SPACE_1)
                        .text_color(cx.theme().muted_foreground)
                        .child(TESTS_FROM_SEND),
                )
            })
            .children(groups)
    })
}

// The order scripts run in, so the Tests tab lists them that way.
fn phase_rank(phase: ScriptPhase) -> u8 {
    match phase {
        ScriptPhase::PreRequest | ScriptPhase::BeforeCallStart | ScriptPhase::BeforeConnect => 0,
        ScriptPhase::PostResponse | ScriptPhase::AfterCallEnd => 1,
        ScriptPhase::AfterClose => 3,
        _ => 2,
    }
}

// A row's verdict word in a fixed-width column, so every row's text starts at the same x.
fn verdict_cell(id: (&'static str, usize), verdict: &'static str, cx: &App) -> impl IntoElement {
    div()
        .id(id)
        .test_support()
        .flex_none()
        .w(style::VERDICT_COLUMN)
        .text_color(verdict_colour(verdict, cx))
        .child(verdict)
}

// What the Tests tab says when its filter leaves no row.
fn filter_none_text(filter: Option<TestFilter>) -> &'static str {
    match filter {
        Some(TestFilter::Passed) => "No passed tests",
        Some(TestFilter::Failed) => "No failed tests",
        Some(TestFilter::Skipped) => "No skipped tests",
        None => "No tests",
    }
}

// A result line that takes the row's remaining width and wraps there, so a long value never
// runs past the pane's edge.
fn wrapping_line(id: (&'static str, usize), text: String) -> ObservedElement<Stateful<Div>> {
    div()
        .id(id)
        .test_support()
        .aria_label(text.clone())
        .flex_1()
        .min_w_0()
        .child(text)
}

// A group's heading row: its name, then the group's own counts in muted text.
fn group_heading(
    id: &'static str,
    title: &'static str,
    summary_id: &'static str,
    summary: String,
    cx: &App,
) -> Div {
    h_flex()
        .gap(style::SPACE_2)
        .pb(style::SPACE_2)
        .child(
            div()
                .id(id)
                .test_support()
                .aria_label(title)
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        )
        .child(
            div()
                .id(summary_id)
                .test_support()
                .aria_label(summary.clone())
                .text_color(cx.theme().muted_foreground)
                .child(summary),
        )
}
