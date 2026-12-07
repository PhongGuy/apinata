//! The core dispatch audit: the runner, `check` and the exports leave gRPC items out;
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

const GRPC: &str = "info:\n  name: Greeter\n  type: grpc\n  seq: 2\n\ngrpc:\n  url: \"{{nowhere}}/api\"\n  method: /pkg.Svc/Call\n  metadata:\n    - name: k\n      value: \"{{nowhere}}\"\n  auth: inherit\n";
const SKIP: &str = "gRPC requests are not run; the runner skips them";
const NOTE: &str = "only HTTP requests are exported; this gRPC item was left out";
const WITH_PARAMS: &str = "info:\n  name: p\n  type: grpc\n  seq: 1\n\ngrpc:\n  url: grpc://old.test/api?a=1\n  method: \"\"\n  params:\n    - name: a\n      value: \"1\"\n      type: query\n  auth: inherit\n";

#[test]
fn the_runner_lists_a_grpc_request_as_skipped() {
    let (dir, c) = open(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", 1)),
        ("rpc.yml", GRPC),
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
    assert_eq!(skipped, [("rpc.yml".to_owned(), SKIP)]);
    let only = c.plan_selected(&[ip("rpc.yml")]);
    assert!(only.requests().next().is_none());
    assert_eq!(only.skipped_files().len(), 1);
}

#[test]
fn check_judges_no_grpc_request() {
    let (_d, report) = common::check_tree(
        &[("opencollection.yml", common::ROOT), ("rpc.yml", GRPC)],
        &CheckOptions::default(),
    );
    assert!(report.findings().is_empty(), "{:?}", report.findings());
}

#[test]
fn every_export_leaves_a_grpc_request_out_with_a_note() {
    let (_d, c) = export_support::open(&[
        ("opencollection.yml", export_support::ROOT),
        (
            "a.yml",
            &export_support::http("a", "GET", "http://x.test/a", export_support::INHERIT),
        ),
        ("g.yml", GRPC),
    ]);
    let expected = ("Greeter".to_owned(), NOTE.to_owned());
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
fn converting_to_or_from_grpc_is_refused() {
    let (_dir, c) = open(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", 1)),
        ("rpc.yml", GRPC),
    ]);
    for (item, to) in [
        ("rpc.yml", RequestKind::Http),
        ("rpc.yml", RequestKind::Graphql),
        ("rpc.yml", RequestKind::Websocket),
        ("a.yml", RequestKind::Grpc),
    ] {
        let e = c.conversion_preview(&ip(item), to).expect_err("refused");
        assert!(
            matches!(e, ConvertError::Unsupported { .. }),
            "{item} to {to:?}: {e:?}"
        );
    }
    let e = c
        .conversion_preview(&ip("rpc.yml"), RequestKind::Grpc)
        .expect_err("refused");
    assert!(matches!(e, ConvertError::SameKind { .. }), "{e:?}");
}

#[test]
fn url_edits_write_the_url_and_never_touch_params() {
    let (_dir, path) = staged(WITH_PARAMS);
    let mut r = RequestFile::load(&path).expect("loads");
    r.set_url("grpc://old.test/api?b=2");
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
fn http_only_edits_are_refused_naming_grpc() {
    let (_dir, path) = staged(GRPC);
    let mut r = RequestFile::load(&path).expect("loads");
    let e = r.http_only("method").expect_err("refused");
    assert!(
        matches!(
            e,
            EditError::WrongKind {
                kind: RequestKind::Grpc,
                ..
            }
        ),
        "{e:?}"
    );
    assert_eq!(e.to_string(), "`method` cannot be set on gRPC requests");
    r.set_method("POST");
    let e = r.save().expect_err("refused");
    assert!(
        matches!(
            e,
            SaveError::Refused {
                kind: RequestKind::Grpc,
                ..
            }
        ),
        "{e:?}"
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), GRPC, "nothing written");
}

#[test]
fn the_socket_and_mcp_paths_refuse_a_grpc_item() {
    let (_d, c) = open(&[("opencollection.yml", ROOT), ("rpc.yml", GRPC)]);
    let ctx = VarContext::new(&c, ContextOptions::new()).expect("context");
    let r = c.request(&ip("rpc.yml")).expect("request");
    let e = prepare_ws(r, &ctx).expect_err("refused");
    assert!(
        matches!(
            e,
            ResolveError::NotWebsocket {
                kind: RequestKind::Grpc,
                ..
            }
        ),
        "{e:?}"
    );
    assert_eq!(
        e.to_string(),
        "gRPC requests cannot be opened as WebSocket connections"
    );
    assert!(r.ws_messages().is_empty() && r.sio_messages().is_empty() && r.mcp_calls().is_empty());
    let mut copy = r.clone();
    for e in [
        copy.set_ws_settings(WsSettings::new(1, 1)).expect_err("ws"),
        copy.set_sio_path("/x/").expect_err("sio"),
        copy.set_mcp_command("node").expect_err("mcp"),
    ] {
        assert!(
            matches!(
                e,
                EditError::WrongKind {
                    kind: RequestKind::Grpc,
                    ..
                }
            ),
            "{e:?}"
        );
    }
}
