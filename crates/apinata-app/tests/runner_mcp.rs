//! The runner runs each saved call of an MCP item as its own row.

use crate::support::*;

use std::sync::Arc;

use apinata_app::last_response::{ResponseStore, install};
use apinata_app::runner_model::{RowState, RunCall, RunState, RunnerModel};
use apinata_app::runner_view::{failure_reason, row_label, row_name, row_status, row_time};
use apinata_core::{Outcome, RequestResult};
use gpui_kit::{AppContext as _, Entity, TestAppContext};

pub const SUM: (&str, &str, &str) = ("sum", "add", r#"{"a": 1, "b": 2}"#);
pub const FAIL: (&str, &str, &str) = ("", "fail", "{}");

/// `  calls:` with one entry per (title, tool, arguments).
pub fn calls_yaml(calls: &[(&str, &str, &str)]) -> String {
    let q = |t: &str| serde_json::to_string(t).unwrap();
    let mut text = String::from("  calls:\n");
    for (title, tool, args) in calls {
        text.push_str(&format!(
            "    - title: {}\n      selected: false\n      tool: {}\n      arguments: {}\n",
            q(title),
            q(tool),
            q(args)
        ));
    }
    text
}

/// `item` (from `mcp_item` or `stdio_item`) with `calls` added to its `mcp:` block.
pub fn with_calls(item: &str, calls: &[(&str, &str, &str)]) -> String {
    let at = item.find("\nsettings:").expect("a settings block");
    format!("{}{}{}", &item[..at], calls_yaml(calls), &item[at..])
}

pub fn finished_rows(cx: &mut TestAppContext, m: &Entity<RunnerModel>) -> Vec<Arc<RequestResult>> {
    wait_real(cx, |cx| m.read_with(cx, |m, _| !m.is_running()));
    m.read_with(cx, |m, _| {
        assert!(
            matches!(m.state(), RunState::Finished(_)),
            "{:?}",
            m.state()
        );
        (m.rows().iter())
            .map(|r| match &r.state {
                RowState::Done(x) => Arc::clone(x),
                other => panic!("{other:?}"),
            })
            .collect()
    })
}

#[gpui_kit::test]
fn each_saved_call_is_a_row_with_its_call(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mcp_served(cx);
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        (
            "tools.yml",
            &with_calls(&mcp_item(&server.url), &[SUM, FAIL]),
        ),
    ]);
    let (_state, ws, root) = open_dir(cx, &col);
    let m = cx.new(|_| RunnerModel::new(ws, root, ip("")));
    assert!(m.update(cx, |m, cx| m.start(cx)));
    let results = finished_rows(cx, &m);
    let calls: Vec<_> = m.read_with(cx, |m, _| {
        m.rows()
            .iter()
            .map(|r| (r.method.clone(), r.call.clone()))
            .collect()
    });
    assert_eq!(
        calls,
        [
            (
                "MCP".to_owned(),
                Some(RunCall {
                    index: 0,
                    title: "sum".into()
                })
            ),
            (
                "MCP".to_owned(),
                Some(RunCall {
                    index: 1,
                    title: String::new()
                })
            ),
        ]
    );
    let outcomes: Vec<Outcome> = results.iter().map(|r| r.outcome).collect();
    assert_eq!(outcomes, [Outcome::Passed, Outcome::Failed]);
}

#[gpui_kit::test]
fn the_preview_lists_call_rows_and_checks_by_item(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mcp_served(cx);
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        (
            "tools.yml",
            &with_calls(&mcp_item(&server.url), &[SUM, FAIL]),
        ),
        ("a.yml", &request("a", "http://x/0")),
    ]);
    let (_state, ws, root) = open_dir(cx, &col);
    let m = cx.new(|_| RunnerModel::new(ws, root, ip("")));
    m.update(cx, |m, cx| m.refresh_preview(cx));
    wait_real(cx, |cx| m.read_with(cx, |m, _| m.preview_loaded()));
    let calls: Vec<Option<usize>> = m.read_with(cx, |m, _| {
        m.preview()
            .iter()
            .map(|r| r.call.as_ref().map(|c| c.index))
            .collect()
    });
    assert_eq!(calls.iter().filter(|c| c.is_some()).count(), 2);
    assert_eq!(m.read_with(cx, |m, cx| m.checked_count(cx)), 2);
    m.update(cx, |m, cx| m.set_checked(&[ip("tools.yml")], false, cx));
    assert_eq!(m.read_with(cx, |m, cx| m.checked_count(cx)), 1);
}

#[gpui_kit::test]
fn the_export_json_keeps_each_rows_mcp_call(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mcp_served(cx);
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        (
            "tools.yml",
            &with_calls(&mcp_item(&server.url), &[SUM, FAIL]),
        ),
    ]);
    let (_state, ws, root) = open_dir(cx, &col);
    let m = cx.new(|_| RunnerModel::new(ws, root, ip("")));
    assert!(m.update(cx, |m, cx| m.start(cx)));
    finished_rows(cx, &m);
    let json: serde_json::Value = serde_json::from_str(
        &m.read_with(cx, |m, _| m.export_report())
            .expect("finished")
            .to_json(),
    )
    .unwrap();
    assert_eq!(
        (
            json["results"][0]["mcp"]["call"].as_u64(),
            json["results"][0]["mcp"]["title"].as_str()
        ),
        (Some(0), Some("sum"))
    );
    assert_eq!(
        (
            json["results"][1]["mcp"]["call"].as_u64(),
            json["results"][1]["mcp"]["isError"].as_bool()
        ),
        (Some(1), Some(true))
    );
}

#[gpui_kit::test]
fn parallel_runs_skip_mcp_items_with_the_core_reason(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mcp_served(cx);
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("tools.yml", &with_calls(&mcp_item(&server.url), &[SUM])),
        ("a.yml", &request("a", "http://127.0.0.1:1/")),
    ]);
    let (_state, ws, root) = open_dir(cx, &col);
    let m = cx.new(|_| RunnerModel::new(ws, root, ip("")));
    m.update(cx, |m, cx| m.set_parallel(2, cx));
    assert!(m.update(cx, |m, cx| m.start(cx)));
    wait_real(cx, |cx| m.read_with(cx, |m, _| !m.is_running()));
    let skipped = m.read_with(cx, |m, _| m.skipped().to_vec());
    assert_eq!(
        skipped,
        ["Tools (MCP) was skipped: MCP requests run only in sequential runs"]
    );
}

#[gpui_kit::test]
fn mcp_rows_are_not_kept_in_history(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mcp_served(cx);
    let http = mock_server(cx, wiremock::ResponseTemplate::new(200));
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        (
            "tools.yml",
            &with_calls(&mcp_item(&server.url), &[SUM, FAIL]),
        ),
        // Numbered after the MCP item, so the HTTP entry showing up proves its rows were processed.
        (
            "a.yml",
            &request("a", &http.uri()).replace("seq: 1", "seq: 2"),
        ),
    ]);
    let (state, ws, root) = open_dir(cx, &col);
    let store = ResponseStore::new(state.path().join("responses"));
    cx.update(|cx| install(store.clone(), cx));
    let m = cx.new(|_| RunnerModel::new(ws, root.clone(), ip("")));
    assert!(m.update(cx, |m, cx| m.start(cx)));
    finished_rows(cx, &m);
    wait_real(cx, |_| {
        !store.recent(std::slice::from_ref(&root), 10).is_empty()
    });
    let items: Vec<String> = store
        .recent(std::slice::from_ref(&root), 10)
        .into_iter()
        .map(|r| r.item.as_str().to_owned())
        .collect();
    assert_eq!(items, ["a.yml"]);
}

#[gpui_kit::test]
fn rerun_failed_replaces_call_rows_by_call(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mcp_served(cx);
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        (
            "tools.yml",
            &with_calls(&mcp_item(&server.url), &[FAIL, SUM]),
        ),
    ]);
    let (_state, ws, root) = open_dir(cx, &col);
    let m = cx.new(|_| RunnerModel::new(ws, root, ip("")));
    assert!(m.update(cx, |m, cx| m.start(cx)));
    finished_rows(cx, &m);
    assert!(m.update(cx, |m, cx| m.rerun_failed(cx)));
    finished_rows(cx, &m);
    let rows: Vec<(Option<usize>, bool)> = m.read_with(cx, |m, _| {
        m.rows()
            .iter()
            .map(|r| (r.call.as_ref().map(|c| c.index), r.rerun))
            .collect()
    });
    assert_eq!(rows, [(Some(0), true), (Some(1), true)]);
}

#[gpui_kit::test]
fn mcp_rows_read_their_tool_outcome_time_and_label(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mcp_served(cx);
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        (
            "tools.yml",
            &with_calls(&mcp_item(&server.url), &[SUM, FAIL]),
        ),
    ]);
    let (_state, ws, root) = open_dir(cx, &col);
    let m = cx.new(|_| RunnerModel::new(ws, root, ip("")));
    assert!(m.update(cx, |m, cx| m.start(cx)));
    let rows = finished_rows(cx, &m);
    assert_eq!(row_status(&rows[0]).as_deref(), Some("ok"));
    assert_eq!(row_status(&rows[1]).as_deref(), Some("isError"));
    assert!(row_time(&rows[0]).is_some());
    assert_eq!(
        failure_reason(&rows[1], None).as_deref(),
        Some("The tool returned isError")
    );
    let labels: Vec<String> = m.read_with(cx, |m, _| {
        (m.rows().iter())
            .map(|r| row_label(&r.method, &r.name, r.call.as_ref()))
            .collect()
    });
    assert_eq!(labels, ["MCP Tools › sum", "MCP Tools › #1"]);
    assert_eq!(row_label("get", "A", None), "GET A");
    let names: Vec<String> = m.read_with(cx, |m, _| {
        (m.rows().iter())
            .map(|r| row_name(&r.name, r.call.as_ref()))
            .collect()
    });
    assert_eq!(names, ["Tools › sum", "Tools › #1"]);
    assert_eq!(row_name("A", None), "A");
}
