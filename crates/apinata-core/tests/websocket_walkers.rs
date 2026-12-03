//! WebSocket files route as requests, and the runner, `check` and the exports leave them out.

use crate::common;
use crate::export_support;
use crate::tree_support;

use apinata_core::{
    ChangeKind, CheckOptions, ItemKind, ItemPath, RequestFile, RequestKind, ResultsReport,
};
use std::fs;
use tree_support::{ROOT, ip, open, reload, request};

const WS: &str = "info:\n  name: Echo\n  type: websocket\n  seq: 2\n\nwebsocket:\n  url: \"{{nowhere}}/ws\"\n  auth: inherit\n";
const BARE: &str = "info:\n  name: Socket\n  type: websocket\n  seq: 2\n";
const SKIP: &str = "WebSocket requests are not run; the runner skips them";
const NOTE: &str = "only HTTP requests are exported; this WebSocket item was left out";

#[test]
fn the_walk_paste_and_reload_make_requests_not_opaque_items() {
    let (dir, mut c) = open(&[("opencollection.yml", ROOT), ("ws.yml", BARE)]);
    assert_eq!(
        c.request(&ip("ws.yml")).map(RequestFile::kind),
        Some(RequestKind::Websocket)
    );
    assert!(c.opaque_item(&ip("ws.yml")).is_none());
    assert!(c.load_errors().is_empty(), "{:?}", c.load_errors());

    let source = c.paste_source(&ip("ws.yml")).expect("source");
    let pasted = c.paste(&ItemPath::root(), &source).expect("pastes");
    assert_eq!(
        c.request(&pasted).map(RequestFile::kind),
        Some(RequestKind::Websocket)
    );
    assert!(c.opaque_item(&pasted).is_none());

    fs::write(dir.path().join("late.yml"), WS).unwrap();
    assert_eq!(
        reload(&dir, &mut c, "late.yml"),
        [("late.yml".to_owned(), ChangeKind::Added, ItemKind::Request)]
    );
}

#[test]
fn the_runner_lists_a_websocket_request_as_skipped() {
    let (dir, c) = open(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", 1)),
        ("ws.yml", WS),
    ]);
    let plan = c.plan(dir.path()).expect("plans");
    let names: Vec<&str> = plan.requests().map(|r| r.name()).collect();
    assert_eq!(names, ["a"]);
    assert!(plan.load_errors().is_empty(), "{:?}", plan.load_errors());
    let skipped: Vec<(String, &str)> = plan
        .skipped_files()
        .iter()
        .map(|e| {
            (
                e.path()
                    .strip_prefix(dir.path())
                    .unwrap()
                    .display()
                    .to_string(),
                e.message(),
            )
        })
        .collect();
    assert_eq!(skipped, [("ws.yml".to_owned(), SKIP)]);
    let only = c.plan_selected(&[ip("ws.yml")]);
    assert!(only.requests().next().is_none());
    assert!(only.load_errors().is_empty());
    assert_eq!(only.skipped_files().len(), 1);
}

#[test]
fn a_run_report_notes_a_skipped_websocket_request_and_exits_0() {
    let (dir, c) = open(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", 1)),
        ("ws.yml", WS),
    ]);
    let plan = c.plan(dir.path()).expect("plans");
    let rows = |errors: &[apinata_core::FileError]| -> Vec<(String, String)> {
        let rel = |e: &apinata_core::FileError| {
            let path = e.path().strip_prefix(dir.path()).unwrap();
            path.display().to_string()
        };
        errors
            .iter()
            .map(|e| (rel(e), e.message().to_owned()))
            .collect()
    };
    let report = ResultsReport::new(rows(plan.load_errors()), std::iter::empty())
        .with_skipped_files(rows(plan.skipped_files()));
    assert_eq!(report.exit_code(), 0);
    let text = report.to_text();
    assert!(
        text.contains(&format!("ws.yml (skipped: {SKIP})")),
        "{text}"
    );
    assert!(!text.contains("load error"), "{text}");
    let json: serde_json::Value = serde_json::from_str(&report.to_json()).unwrap();
    assert_eq!(json["skipped_files"][0]["path"], "ws.yml");
    assert_eq!(json["skipped_files"][0]["message"], SKIP);
}

#[test]
fn check_judges_no_websocket_request() {
    let (_d, report) = common::check_tree(
        &[("opencollection.yml", common::ROOT), ("ws.yml", WS)],
        &CheckOptions::default(),
    );
    assert!(report.findings().is_empty(), "{:?}", report.findings());
}

#[test]
fn every_export_leaves_a_websocket_request_out_with_a_note() {
    let (_d, c) = export_support::open(&[
        ("opencollection.yml", export_support::ROOT),
        (
            "a.yml",
            &export_support::http("a", "GET", "http://x.test/a", export_support::INHERIT),
        ),
        ("w.yml", WS),
    ]);
    let expected = ("Echo".to_owned(), NOTE.to_owned());
    for (name, notes) in [
        ("postman", export_support::notes(&c)),
        ("openapi", export_support::openapi_notes(&c)),
        ("html", export_support::html_notes(&c)),
    ] {
        assert!(notes.contains(&expected), "{name}: {notes:?}");
    }
    assert!(!apinata_core::export::postman(&c).json.contains("nowhere"));
    assert!(
        !export_support::openapi_doc(&c)
            .to_string()
            .contains("nowhere")
    );
    assert!(!export_support::html_page(&c).contains("nowhere"));
}

#[test]
fn converting_to_the_kind_a_request_already_is_says_so() {
    let (_dir, c) = open(&[("opencollection.yml", ROOT), ("ws.yml", BARE)]);
    let e = c
        .conversion_preview(&ip("ws.yml"), RequestKind::Websocket)
        .expect_err("refused");
    assert!(
        matches!(e, apinata_core::ConvertError::SameKind { .. }),
        "{e:?}"
    );
    assert!(
        e.to_string().ends_with("is already a WebSocket request"),
        "{e}"
    );
    let e = c
        .conversion_preview(&ip("ws.yml"), RequestKind::Graphql)
        .expect_err("refused");
    assert!(
        matches!(e, apinata_core::ConvertError::Unsupported { .. }),
        "{e:?}"
    );
}
