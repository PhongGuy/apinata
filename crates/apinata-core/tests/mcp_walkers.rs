//! The core dispatch audit: the runner, `check` and the exports leave MCP items out;
//! conversion, HTTP-only edits and the socket paths refuse them; URL edits keep no params.

use crate::common;
use crate::export_support;
use crate::tree_support;
use crate::websocket_corpus::staged;

use apinata_core::{
    CheckOptions, Collection, ContextOptions, ConvertError, EditError, ReplaceScope, RequestFile,
    RequestKind, ResolveError, SaveError, SearchOptions, VarContext, WsSettings, prepare_ws,
};
use std::fs;
use tree_support::{ROOT, ip, open, request};

const MCP: &str = "info:\n  name: Tools\n  type: mcp\n  seq: 2\n\nmcp:\n  transport: http\n  env:\n    - name: K\n      value: \"{{nowhere}}\"\n  url: \"{{nowhere}}/mcp\"\n  auth: inherit\n";
const SKIP: &str = "MCP requests are not run; the runner skips them";
const NOTE: &str = "only HTTP requests are exported; this MCP item was left out";
const WITH_PARAMS: &str = "info:\n  name: p\n  type: mcp\n  seq: 1\n\nmcp:\n  transport: http\n  url: http://old.test/mcp?a=1\n  params:\n    - name: a\n      value: \"1\"\n      type: query\n  auth: inherit\n";

#[test]
fn the_runner_lists_an_mcp_request_as_skipped() {
    let (dir, c) = open(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", 1)),
        ("tools.yml", MCP),
    ]);
    let plan = c.plan(dir.path()).expect("plans");
    let names: Vec<&str> = plan.requests().map(|r| r.name()).collect();
    assert_eq!(names, ["a"]);
    assert!(plan.load_errors().is_empty(), "{:?}", plan.load_errors());
    let skipped: Vec<(String, &str)> = plan
        .skipped_files()
        .iter()
        .map(|e| {
            let rel = e.path().strip_prefix(dir.path()).unwrap();
            (rel.display().to_string(), e.message())
        })
        .collect();
    assert_eq!(skipped, [("tools.yml".to_owned(), SKIP)]);
    let only = c.plan_selected(&[ip("tools.yml")]);
    assert!(only.requests().next().is_none());
    assert_eq!(only.skipped_files().len(), 1);
}

#[test]
fn check_judges_no_mcp_request() {
    let (_d, report) = common::check_tree(
        &[("opencollection.yml", common::ROOT), ("tools.yml", MCP)],
        &CheckOptions::default(),
    );
    assert!(report.findings().is_empty(), "{:?}", report.findings());
}

#[test]
fn every_export_leaves_an_mcp_request_out_with_a_note() {
    let (_d, c) = export_support::open(&[
        ("opencollection.yml", export_support::ROOT),
        (
            "a.yml",
            &export_support::http("a", "GET", "http://x.test/a", export_support::INHERIT),
        ),
        ("t.yml", MCP),
    ]);
    let expected = ("Tools".to_owned(), NOTE.to_owned());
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
fn converting_to_or_from_mcp_is_refused() {
    let (_dir, c) = open(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", 1)),
        ("tools.yml", MCP),
    ]);
    for (item, to) in [
        ("tools.yml", RequestKind::Http),
        ("tools.yml", RequestKind::Graphql),
        ("tools.yml", RequestKind::Websocket),
        ("a.yml", RequestKind::Mcp),
    ] {
        let e = c.conversion_preview(&ip(item), to).expect_err("refused");
        assert!(
            matches!(e, ConvertError::Unsupported { .. }),
            "{item} to {to:?}: {e:?}"
        );
    }
    let e = c
        .conversion_preview(&ip("tools.yml"), RequestKind::Mcp)
        .expect_err("refused");
    assert!(matches!(e, ConvertError::SameKind { .. }), "{e:?}");
}

#[test]
fn url_edits_write_the_url_and_never_a_params_block() {
    let (_dir, path) = staged(WITH_PARAMS);
    let mut r = RequestFile::load(&path).expect("loads");
    r.set_url("http://old.test/mcp?b=2");
    r.save().expect("saves");
    let want = WITH_PARAMS.replace("?a=1", "?b=2");
    assert_eq!(fs::read_to_string(&path).unwrap(), want);

    let dir = common::write_tree(&[("opencollection.yml", common::ROOT), ("p.yml", WITH_PARAMS)]);
    let mut c = Collection::open(dir.path()).expect("opens");
    let report = c
        .replace("a=1", "b=2", &SearchOptions::default(), ReplaceScope::all())
        .expect("replaces");
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert_eq!(fs::read_to_string(dir.path().join("p.yml")).unwrap(), want);
}

#[test]
fn http_only_edits_are_refused_naming_mcp() {
    let (_dir, path) = staged(MCP);
    let mut r = RequestFile::load(&path).expect("loads");
    let e = r.http_only("method").expect_err("refused");
    assert!(
        matches!(
            e,
            EditError::WrongKind {
                kind: RequestKind::Mcp,
                ..
            }
        ),
        "{e:?}"
    );
    assert_eq!(e.to_string(), "`method` cannot be set on MCP requests");
    r.set_method("POST");
    assert!(r.is_dirty());
    let e = r.save().expect_err("refused");
    assert!(
        matches!(
            e,
            SaveError::Refused {
                kind: RequestKind::Mcp,
                ..
            }
        ),
        "{e:?}"
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), MCP, "nothing written");
}

// Already green before this task: it pins the exact checks the audit must not widen.
#[test]
fn the_socket_paths_refuse_an_mcp_item() {
    let (_d, c) = open(&[("opencollection.yml", ROOT), ("tools.yml", MCP)]);
    let ctx = VarContext::new(&c, ContextOptions::new()).expect("context");
    let r = c.request(&ip("tools.yml")).expect("request");
    let e = prepare_ws(r, &ctx).expect_err("refused");
    assert!(
        matches!(
            e,
            ResolveError::NotWebsocket {
                kind: RequestKind::Mcp,
                ..
            }
        ),
        "{e:?}"
    );
    assert_eq!(
        e.to_string(),
        "MCP requests cannot be opened as WebSocket connections"
    );
    assert!(r.ws_messages().is_empty() && r.sio_messages().is_empty());
    let mut copy = r.clone();
    let e = copy
        .set_ws_settings(WsSettings::new(1, 1))
        .expect_err("refused");
    assert!(
        matches!(
            e,
            EditError::WrongKind {
                kind: RequestKind::Mcp,
                ..
            }
        ),
        "{e:?}"
    );
    let e = copy.set_sio_path("/x/").expect_err("refused");
    assert!(
        matches!(
            e,
            EditError::WrongKind {
                kind: RequestKind::Mcp,
                ..
            }
        ),
        "{e:?}"
    );
}
