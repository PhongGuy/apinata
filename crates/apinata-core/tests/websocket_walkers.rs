//! WebSocket files route as requests, and the runner, `check` and the exports leave them out.

use crate::common;
use crate::export_support;
use crate::tree_support;

use apinata_core::{ChangeKind, CheckOptions, ItemKind, ItemPath, RequestFile, RequestKind};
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
    let skipped: Vec<(String, &str)> = plan
        .load_errors()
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
    assert_eq!(only.load_errors().len(), 1);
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
