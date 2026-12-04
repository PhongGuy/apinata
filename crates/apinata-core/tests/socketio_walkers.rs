//! The core dispatch audit: the runner, `check` and the exports leave Socket.IO items out;
//! conversion, HTTP-only edits and the raw WebSocket path refuse them; URL edits keep no params.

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

const SIO: &str = "info:\n  name: Chat\n  type: socketio\n  seq: 2\n\nsocketio:\n  url: \"{{nowhere}}/chat\"\n  auth: inherit\n";
const SKIP: &str = "Socket.IO requests are not run; the runner skips them";
const NOTE: &str = "only HTTP requests are exported; this Socket.IO item was left out";
const WITH_PARAMS: &str = "info:\n  name: p\n  type: socketio\n  seq: 1\n\nsocketio:\n  url: http://old.test/io?a=1\n  params:\n    - name: a\n      value: \"1\"\n      type: query\n  auth: inherit\n";

#[test]
fn the_runner_lists_a_socketio_request_as_skipped() {
    let (dir, c) = open(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", 1)),
        ("sio.yml", SIO),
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
    assert_eq!(skipped, [("sio.yml".to_owned(), SKIP)]);
    let only = c.plan_selected(&[ip("sio.yml")]);
    assert!(only.requests().next().is_none());
    assert_eq!(only.skipped_files().len(), 1);
}

#[test]
fn check_judges_no_socketio_request() {
    let (_d, report) = common::check_tree(
        &[("opencollection.yml", common::ROOT), ("sio.yml", SIO)],
        &CheckOptions::default(),
    );
    assert!(report.findings().is_empty(), "{:?}", report.findings());
}

#[test]
fn every_export_leaves_a_socketio_request_out_with_a_note() {
    let (_d, c) = export_support::open(&[
        ("opencollection.yml", export_support::ROOT),
        (
            "a.yml",
            &export_support::http("a", "GET", "http://x.test/a", export_support::INHERIT),
        ),
        ("s.yml", SIO),
    ]);
    let expected = ("Chat".to_owned(), NOTE.to_owned());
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
fn converting_to_or_from_socketio_is_refused() {
    let (_dir, c) = open(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", 1)),
        ("sio.yml", SIO),
    ]);
    for (item, to) in [
        ("sio.yml", RequestKind::Http),
        ("sio.yml", RequestKind::Graphql),
        ("sio.yml", RequestKind::Websocket),
        ("a.yml", RequestKind::SocketIo),
    ] {
        let e = c.conversion_preview(&ip(item), to).expect_err("refused");
        assert!(
            matches!(e, ConvertError::Unsupported { .. }),
            "{item} to {to:?}: {e:?}"
        );
    }
    let e = c
        .conversion_preview(&ip("sio.yml"), RequestKind::SocketIo)
        .expect_err("refused");
    assert!(matches!(e, ConvertError::SameKind { .. }), "{e:?}");
}

#[test]
fn url_edits_write_the_url_and_never_a_params_block() {
    let (_dir, path) = staged(WITH_PARAMS);
    let mut r = RequestFile::load(&path).expect("loads");
    r.set_url("http://old.test/io?b=2");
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
fn http_only_edits_are_refused_naming_socketio() {
    let (_dir, path) = staged(SIO);
    let mut r = RequestFile::load(&path).expect("loads");
    let e = r.http_only("method").expect_err("refused");
    assert!(
        matches!(
            e,
            EditError::WrongKind {
                kind: RequestKind::SocketIo,
                ..
            }
        ),
        "{e:?}"
    );
    assert_eq!(
        e.to_string(),
        "`method` cannot be set on Socket.IO requests"
    );
    r.set_method("POST");
    assert!(r.is_dirty());
    let e = r.save().expect_err("refused");
    assert!(
        matches!(
            e,
            SaveError::Refused {
                kind: RequestKind::SocketIo,
                ..
            }
        ),
        "{e:?}"
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), SIO, "nothing written");
}

// Already green before this task: it pins the exact checks the audit must not widen.
#[test]
fn the_raw_websocket_path_refuses_a_socketio_item() {
    let (_d, c) = open(&[("opencollection.yml", ROOT), ("sio.yml", SIO)]);
    let ctx = VarContext::new(&c, ContextOptions::new()).expect("context");
    let r = c.request(&ip("sio.yml")).expect("request");
    let e = prepare_ws(r, &ctx).expect_err("refused");
    assert!(
        matches!(
            e,
            ResolveError::NotWebsocket {
                kind: RequestKind::SocketIo,
                ..
            }
        ),
        "{e:?}"
    );
    assert_eq!(
        e.to_string(),
        "Socket.IO requests cannot be opened as WebSocket connections"
    );
    assert!(r.ws_messages().is_empty());
    let mut copy = r.clone();
    let e = copy
        .set_ws_settings(WsSettings::new(1, 1))
        .expect_err("refused");
    assert!(
        matches!(
            e,
            EditError::WrongKind {
                kind: RequestKind::SocketIo,
                ..
            }
        ),
        "{e:?}"
    );
}
