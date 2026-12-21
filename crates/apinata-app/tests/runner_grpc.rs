//! The runner calls gRPC items: each row by its status name, message counts, time and the
//! checks warning.

use crate::support::*;

use apinata_app::response_pane::test_source;
use apinata_app::runner_model::{RowState, RunState, RunnerModel};
use apinata_app::runner_view::{
    failure_detail, failure_reason, result_word, row_counts, row_hidden, row_status, row_time,
    row_warning,
};
use apinata_core::{Outcome, RequestResult, ScriptPhase, Verdict};
use gpui_kit::{AppContext as _, TestAppContext};
use std::sync::Arc;

const PROTO: &str = "protos/echo.proto";
const ASSERTED: &str = "runtime:\n  assertions:\n    - expression: res.status\n      operator: eq\n      value: \"0\"\n";

/// Runs the whole collection of `files` in a runner and returns each row's finished result.
fn run_all(cx: &mut TestAppContext, files: &[(&str, &str)]) -> Vec<Arc<RequestResult>> {
    let col = write_tree(files);
    let (_state, ws, root) = open_dir(cx, &col);
    let m = cx.new(|_| RunnerModel::new(ws, root, ip("")));
    assert!(m.update(cx, |m, cx| m.start(cx)));
    wait_real(cx, |cx| m.read_with(cx, |m, _| !m.is_running()));
    m.read_with(cx, |m, _| {
        assert!(
            matches!(m.state(), RunState::Finished(_)),
            "{:?}",
            m.state()
        );
        m.rows()
            .iter()
            .map(|r| match &r.state {
                RowState::Done(x) => Arc::clone(x),
                other => panic!("{other:?}"),
            })
            .collect()
    })
}

#[gpui_kit::test]
fn a_passing_grpc_row_reads_ok_with_its_counts_time_and_warning(cx: &mut TestAppContext) {
    http_ready(cx);
    let g = grpc_echo(cx);
    let item = format!(
        "{}{ASSERTED}",
        echo_item(
            "Unary",
            &g.url(false),
            "Unary",
            "unary",
            PROTO,
            &["{\"text\":\"hi\"}"]
        )
    );
    let rows = run_all(
        cx,
        &[
            ("opencollection.yml", ROOT),
            (PROTO, ECHO_PROTO),
            ("unary.yml", &item),
        ],
    );
    let r = &rows[0];
    assert_eq!(r.outcome, Outcome::Passed, "{:?}", r.error);
    assert_eq!(result_word(r), "OK");
    assert_eq!(row_status(r).as_deref(), Some("OK"));
    assert_eq!(row_counts(r).as_deref(), Some("1 sent, 1 received"));
    assert!(
        row_time(r).is_some_and(|t| !t.is_empty()),
        "{:?}",
        row_time(r)
    );
    assert_eq!(row_warning(r), None);
    assert_eq!(failure_reason(r, None), None);
}

#[gpui_kit::test]
fn a_failing_grpc_row_names_its_status_and_message(cx: &mut TestAppContext) {
    http_ready(cx);
    let g = grpc_echo(cx);
    let item = echo_item(
        "Fail",
        &g.url(false),
        "Unary",
        "unary",
        PROTO,
        &["{\"text\":\"fail\"}"],
    );
    let rows = run_all(
        cx,
        &[
            ("opencollection.yml", ROOT),
            (PROTO, ECHO_PROTO),
            ("fail.yml", &item),
        ],
    );
    let r = &rows[0];
    assert_eq!(r.outcome, Outcome::Failed, "{:?}", r.error);
    assert_eq!(result_word(r), "Failed");
    assert_eq!(row_status(r).as_deref(), Some("NOT_FOUND"));
    assert_eq!(row_counts(r).as_deref(), Some("1 sent, 0 received"));
    assert_eq!(
        failure_reason(r, None).as_deref(),
        Some("NOT_FOUND: no such thing")
    );
    assert_eq!(row_warning(r), None);
}

// A server reflection cannot reach reads as the short line; the whole chain stays on hover.
#[gpui_kit::test]
fn an_unreachable_grpc_row_reads_as_the_short_reach_line(cx: &mut TestAppContext) {
    http_ready(cx);
    let port = dead_port();
    let url = format!("grpc://127.0.0.1:{port}");
    let item = echo_item("Down", &url, "Unary", "unary", "", &["{\"text\":\"hi\"}"]);
    let rows = run_all(cx, &[("opencollection.yml", ROOT), ("down.yml", &item)]);
    let r = &rows[0];
    assert_eq!(r.outcome, Outcome::Errored, "{:?}", r.error);
    let short = format!("Couldn't reach 127.0.0.1:{port}: connection refused");
    assert_eq!(failure_reason(r, None).as_deref(), Some(short.as_str()));
    let full = failure_detail(r).expect("the whole chain");
    assert!(full.contains("reflection failed"), "{full}");
}

#[gpui_kit::test]
fn a_grpc_row_carries_its_assertion_verdicts(cx: &mut TestAppContext) {
    http_ready(cx);
    let g = grpc_echo(cx);
    let failing = ASSERTED.replace("\"0\"", "\"3\"");
    let ok = format!(
        "{}{ASSERTED}",
        echo_item(
            "Ok",
            &g.url(false),
            "Unary",
            "unary",
            PROTO,
            &["{\"text\":\"hi\"}"]
        )
    );
    let bad = format!(
        "{}{failing}",
        echo_item(
            "Bad",
            &g.url(false),
            "Unary",
            "unary",
            PROTO,
            &["{\"text\":\"hi\"}"]
        )
    );
    let rows = run_all(
        cx,
        &[
            ("opencollection.yml", ROOT),
            (PROTO, ECHO_PROTO),
            ("ok.yml", &ok),
            ("bad.yml", &bad),
        ],
    );
    // Both items have seq 1, so rows are compared by name, not position.
    let mut got: Vec<(String, Outcome, bool)> = rows
        .iter()
        .map(|r| {
            (
                r.name.clone(),
                r.outcome,
                matches!(r.assertions[0].verdict(), Verdict::Pass),
            )
        })
        .collect();
    got.sort_by(|a, b| a.0.cmp(&b.0));
    let want = [
        ("Bad".to_owned(), Outcome::Failed, false),
        ("Ok".to_owned(), Outcome::Passed, true),
    ];
    assert_eq!(got, want);
}

#[test]
fn hook_entries_name_their_hook() {
    assert_eq!(
        test_source(ScriptPhase::BeforeCallStart),
        "Before-call-start hook"
    );
    assert_eq!(
        test_source(ScriptPhase::AfterCallEnd),
        "After-call-end hook"
    );
}

// The opened row shows the call's log, not its result, so the row lists the message warnings.
#[gpui_kit::test]
fn a_grpc_row_lists_the_hidden_characters_its_messages_held(cx: &mut TestAppContext) {
    http_ready(cx);
    let g = grpc_echo(cx);
    let item = echo_item(
        "Unary",
        &g.url(false),
        "Unary",
        "unary",
        PROTO,
        &["{\"text\":\"h\u{202e}i\"}"],
    );
    let rows = run_all(
        cx,
        &[
            ("opencollection.yml", ROOT),
            (PROTO, ECHO_PROTO),
            ("unary.yml", &item),
        ],
    );
    assert_eq!(
        row_hidden(&rows[0]),
        ["Hidden character U+202E in the message"]
    );
}

#[gpui_kit::test]
fn a_clean_grpc_row_lists_no_hidden_characters(cx: &mut TestAppContext) {
    http_ready(cx);
    let g = grpc_echo(cx);
    let item = echo_item(
        "Unary",
        &g.url(false),
        "Unary",
        "unary",
        PROTO,
        &["{\"text\":\"hi\"}"],
    );
    let rows = run_all(
        cx,
        &[
            ("opencollection.yml", ROOT),
            (PROTO, ECHO_PROTO),
            ("unary.yml", &item),
        ],
    );
    assert!(row_hidden(&rows[0]).is_empty());
}
