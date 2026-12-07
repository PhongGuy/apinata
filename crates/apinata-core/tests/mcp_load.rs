//! MCP files load as `RequestKind::Mcp` requests in a fixed key order, keep keys Apinata does
//! not model, route as requests, and are never prepared as HTTP.

use crate::tree_support;
use crate::websocket_corpus::staged;

use apinata_core::{
    AuthSpec, ChangeKind, ContextOptions, ItemKind, ItemPath, KeyValue, RequestFile, RequestKind,
    ResolveError, VarContext, prepare,
};
use std::fs;
use tree_support::{ROOT, ip, open, reload};

/// Every modelled key in the writer's order, an unknown `extra` under `mcp` and an unknown
/// top-level `future`.
const FULL: &str = "info:\n  name: Tools\n  type: mcp\n  seq: 1\n\nmcp:\n  transport: stdio\n  command: node\n  args:\n    - server.js\n  cwd: tools\n  env:\n    - name: API_TOKEN\n      value: \"{{token}}\"\n    - name: DEBUG\n      value: \"1\"\n      disabled: true\n  url: http://localhost:3000/mcp\n  headers:\n    - name: x-client\n      value: apinata\n  auth:\n    type: bearer\n    token: \"{{token}}\"\n  calls:\n    - title: add\n      selected: true\n      tool: add\n      arguments: '{\"a\": 1}'\n  extra: kept\n\nsettings:\n  timeout: 10000\n  callTimeout: 30000\nfuture:\n  key: kept too\n";
const BARE: &str = "info:\n  name: Tools\n  type: mcp\n  seq: 2\n";
const SPARSE: &str = "info:\n  name: Tools\n  type: mcp\n  seq: 1\n\nmcp:\n  transport: http\n  url: http://localhost:3000/mcp\n  calls:\n    - title: add\n      selected: false\n      tool: add\n      arguments: \"{}\"\n";

#[test]
fn the_kind_has_its_name_and_counts_as_a_session_not_a_socket() {
    assert_eq!(RequestKind::Mcp.label(), "MCP");
    assert!(RequestKind::Mcp.is_session());
    assert!(!RequestKind::Mcp.is_socket());
    for kind in [RequestKind::Websocket, RequestKind::SocketIo] {
        assert!(kind.is_session() && kind.is_socket(), "{kind:?}");
    }
    for kind in [RequestKind::Http, RequestKind::Graphql] {
        assert!(!kind.is_session() && !kind.is_socket(), "{kind:?}");
    }
}

#[test]
fn a_full_file_loads_and_a_rename_rewrites_only_the_name() {
    let (_dir, path) = staged(FULL);
    let mut r = RequestFile::load(&path).expect("loads");
    assert_eq!(r.kind(), RequestKind::Mcp);
    assert_eq!(
        (r.name(), r.url(), r.method()),
        ("Tools", "http://localhost:3000/mcp", "MCP")
    );
    assert!(!r.is_dirty());
    r.set_name("Tools 2");
    r.save().expect("saves");
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        FULL.replace("name: Tools\n", "name: Tools 2\n")
    );
}

#[test]
fn a_file_without_an_mcp_key_is_an_empty_request() {
    let (_dir, path) = staged(BARE);
    let r = RequestFile::load(&path).expect("loads");
    assert_eq!((r.kind(), r.url()), (RequestKind::Mcp, ""));
}

#[test]
fn an_mcp_value_that_is_not_a_mapping_is_refused() {
    let (_dir, path) = staged(&format!("{BARE}mcp: 3\n"));
    let e = RequestFile::load(&path).expect_err("refused");
    assert!(e.message().contains("no `mcp` mapping"), "{}", e.message());
}

#[test]
fn an_unknown_type_names_mcp_among_the_supported() {
    let (_dir, path) = staged("info:\n  name: g\n  type: soap\n");
    let e = RequestFile::load(&path).expect_err("refused");
    assert_eq!(
        e.message(),
        "unsupported request type `soap`, only `http`, `graphql`, `websocket`, `socketio`, `mcp` and `grpc` are supported"
    );
}

#[test]
fn shared_edits_land_in_the_mcp_key_order() {
    let (_dir, path) = staged(SPARSE);
    let mut r = RequestFile::load(&path).expect("loads");
    r.set_auth(AuthSpec::Inherit);
    r.set_headers(vec![KeyValue::new("x-client", "apinata")])
        .expect("headers");
    r.save().expect("saves");
    let want = SPARSE.replace(
        "  url: http://localhost:3000/mcp\n",
        "  url: http://localhost:3000/mcp\n  headers:\n    - name: x-client\n      value: apinata\n  auth: inherit\n",
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), want);
}

#[test]
fn a_new_mcp_request_has_the_template_bytes() {
    let (dir, mut c) = open(&[("opencollection.yml", ROOT)]);
    let made = c
        .create_request_of_kind(&ItemPath::root(), "Tools", RequestKind::Mcp)
        .expect("creates");
    assert_eq!(made, ip("Tools.yml"));
    assert_eq!(
        fs::read_to_string(dir.path().join("Tools.yml")).unwrap(),
        "info:\n  name: Tools\n  type: mcp\n  seq: 1\n\nmcp:\n  transport: stdio\n  command: \"\"\n"
    );
    assert_eq!(
        c.request(&made).map(RequestFile::kind),
        Some(RequestKind::Mcp)
    );
}

#[test]
fn the_walk_paste_reload_and_adopt_make_requests_not_opaque_items() {
    let (dir, mut c) = open(&[("opencollection.yml", ROOT), ("tools.yml", BARE)]);
    assert_eq!(
        c.request(&ip("tools.yml")).map(RequestFile::kind),
        Some(RequestKind::Mcp)
    );
    assert!(c.opaque_item(&ip("tools.yml")).is_none());
    assert!(c.load_errors().is_empty(), "{:?}", c.load_errors());

    let source = c.paste_source(&ip("tools.yml")).expect("source");
    let pasted = c.paste(&ItemPath::root(), &source).expect("pastes");
    assert_eq!(
        c.request(&pasted).map(RequestFile::kind),
        Some(RequestKind::Mcp)
    );
    assert!(c.opaque_item(&pasted).is_none());

    fs::write(dir.path().join("late.yml"), SPARSE).unwrap();
    assert_eq!(
        reload(&dir, &mut c, "late.yml"),
        [("late.yml".to_owned(), ChangeKind::Added, ItemKind::Request)]
    );

    let copy = SPARSE.replace("localhost:3000", "localhost:4000");
    c.adopt_conflict_copy(&ip("late.yml"), copy.as_bytes())
        .expect("adopts");
    let r = c.request(&ip("late.yml")).expect("request");
    assert!(r.is_dirty());
    assert_eq!(r.url(), "http://localhost:4000/mcp");
}

#[test]
fn an_mcp_request_is_never_prepared_as_http() {
    let (_cdir, c) = open(&[("opencollection.yml", ROOT)]);
    let ctx = VarContext::new(&c, ContextOptions::new()).expect("context");
    let (_dir, path) = staged(FULL);
    let r = RequestFile::load(&path).expect("loads");
    let e = prepare(&r, &ctx).expect_err("refused");
    assert!(
        matches!(
            e,
            ResolveError::UnsupportedKind {
                kind: RequestKind::Mcp,
                ..
            }
        ),
        "{e:?}"
    );
    assert_eq!(
        e.to_string(),
        "MCP requests cannot be sent as HTTP requests"
    );
}
