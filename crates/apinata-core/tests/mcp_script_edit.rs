//! Script and assertion edits on MCP and gRPC items, and which saved scripts a kind never runs.

use crate::common;
use crate::websocket_corpus::staged;

use apinata_core::{
    Assertion, Collection, ReplaceScope, RequestFile, RequestKind, SaveError, ScriptPhase,
    SearchOptions, mcp_script_members,
};
use std::fs;

const STDIO: &str =
    "info:\n  name: Tools\n  type: mcp\n  seq: 1\n\nmcp:\n  transport: stdio\n  command: node\n";
const HTTP: &str =
    "info:\n  name: r\n  type: http\n  seq: 1\n\nhttp:\n  method: GET\n  url: http://x.test/\n";
const GRPC: &str = "info:\n  name: g\n  type: grpc\n  seq: 3\n";

/// `base` with a `runtime.scripts` block of `(type, code)` entries.
fn with_scripts(base: &str, entries: &[(&str, &str)]) -> String {
    let mut out = format!("{base}\nruntime:\n  scripts:\n");
    for (kind, code) in entries {
        out.push_str(&format!("    - type: {kind}\n      code: \"{code}\"\n"));
    }
    out
}

fn loaded(text: &str) -> (tempfile::TempDir, RequestFile) {
    let (dir, path) = staged(text);
    (dir, RequestFile::load(&path).expect("loads"))
}

#[test]
fn each_kind_names_the_phases_it_runs() {
    use ScriptPhase::*;
    let http = [PreRequest, PostResponse, Tests];
    for kind in [
        RequestKind::Http,
        RequestKind::Graphql,
        RequestKind::Websocket,
        RequestKind::SocketIo,
    ] {
        assert_eq!(kind.script_phases(), http, "{kind:?}");
    }
    assert_eq!(
        RequestKind::Mcp.script_phases(),
        [BeforeConnect, PostResponse, Tests, AfterClose]
    );
    assert_eq!(
        RequestKind::Grpc.script_phases(),
        [BeforeCallStart, AfterCallEnd, Tests]
    );
}

#[test]
fn an_mcp_before_request_script_is_unrun() {
    let text = with_scripts(
        STDIO,
        &[
            ("before-request", "console.log('pre')"),
            ("after-response", "bru.setVar('n', 1)"),
        ],
    );
    let (_d, r) = loaded(&text);
    assert_eq!(r.unrun_scripts(), [ScriptPhase::PreRequest]);
}

#[test]
fn a_blank_entry_or_a_run_phase_is_not_unrun() {
    let blank = with_scripts(
        STDIO,
        &[("before-request", "   "), ("tests", "test('t', () => {})")],
    );
    let (_d, r) = loaded(&blank);
    assert!(r.unrun_scripts().is_empty(), "{:?}", r.unrun_scripts());
    let http = with_scripts(HTTP, &[("before-request", "console.log('pre')")]);
    let (_d, r) = loaded(&http);
    assert!(r.unrun_scripts().is_empty());
}

#[test]
fn a_grpc_before_request_script_is_unrun_but_its_hooks_are_not() {
    let text = with_scripts(
        GRPC,
        &[
            ("before-request", "console.log('pre')"),
            ("grpc:before-call-start", "console.log('hook')"),
        ],
    );
    let (_d, r) = loaded(&text);
    assert_eq!(r.unrun_scripts(), [ScriptPhase::PreRequest]);
}

/// The bytes saved after `edit` on a copy of `text`.
fn edited(text: &str, edit: impl FnOnce(&mut RequestFile)) -> String {
    let (_dir, path) = staged(text);
    let mut r = RequestFile::load(&path).expect("loads");
    edit(&mut r);
    r.save().expect("saves");
    fs::read_to_string(&path).expect("read back")
}

const SAVED: &str = "info:\n  name: Tools\n  type: mcp\n  seq: 1\n\nmcp:\n  transport: stdio\n  command: node\n\nruntime:\n  scripts:\n    - type: after-response\n      code: bru.setVar(\"n\", 1);\n    - type: tests\n      code: |-\n        test(\"ok\", function() {\n          expect(bru.mcp.response.result.isError).to.equal(false);\n        });\n  assertions:\n    - expression: res.body.isError\n      operator: isFalsy\n";

#[test]
fn scripts_and_assertions_on_an_mcp_item_write_the_reference_bytes() {
    let out = edited(STDIO, |r| {
        r.set_script(ScriptPhase::PostResponse, "bru.setVar(\"n\", 1);");
        r.set_script(
            ScriptPhase::Tests,
            "test(\"ok\", function() {\n  expect(bru.mcp.response.result.isError).to.equal(false);\n});",
        );
        r.set_assertions(vec![Assertion::new("res.body.isError", "isFalsy", None)]);
    });
    assert_eq!(out, SAVED);
}

#[test]
fn an_mcp_item_round_trips_byte_for_byte() {
    let out = edited(SAVED, |r| {
        let assertions = r.assertions();
        r.set_assertions(assertions);
        let tests = r.script(ScriptPhase::Tests);
        r.set_script(ScriptPhase::Tests, tests);
    });
    assert_eq!(out, SAVED);
}

#[test]
fn editing_tests_keeps_a_hand_written_before_request() {
    let text = with_scripts(STDIO, &[("before-request", "console.log('pre')")]);
    let out = edited(&text, |r| {
        r.set_script(ScriptPhase::Tests, "test('t', () => 1);")
    });
    let pre = out
        .find("type: before-request")
        .expect("before-request kept");
    let tests = out.find("type: tests").expect("tests added");
    assert!(pre < tests, "{out}");
    assert!(out.contains("console.log('pre')"), "{out}");
}

const GRPC_SAVED: &str = "info:\n  name: g\n  type: grpc\n  seq: 3\n\nruntime:\n  scripts:\n    - type: tests\n      code: test('t', () => 1);\n  assertions:\n    - expression: res.status\n      operator: eq\n      value: \"0\"\n";

/// The gRPC writer puts `runtime.assertions` after the scripts, as it does for every kind.
#[test]
fn grpc_assertions_save_after_the_scripts() {
    let out = edited(GRPC, |r| {
        r.set_script(ScriptPhase::Tests, "test('t', () => 1);");
        r.set_assertions(vec![Assertion::new("res.status", "eq", Some("0".into()))]);
    });
    assert_eq!(out, GRPC_SAVED);
    let round_trip = edited(GRPC_SAVED, |r| {
        let assertions = r.assertions();
        r.set_assertions(assertions);
    });
    assert_eq!(round_trip, GRPC_SAVED);
}

#[test]
fn socketio_assertions_are_still_refused() {
    const SIO: &str = "info:\n  name: Chat\n  type: socketio\n  seq: 2\n";
    let (_d, path) = staged(SIO);
    let mut r = RequestFile::load(&path).expect("loads");
    r.set_assertions(vec![Assertion::new("res.body.id", "isDefined", None)]);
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
#[test]
fn the_session_phases_name_themselves() {
    use ScriptPhase::*;
    assert_eq!(
        [BeforeConnect.as_str(), AfterClose.as_str()],
        ["before-connect", "after-close"]
    );
}

#[test]
fn session_scripts_save_first_and_last_and_read_back() {
    let text = with_scripts(STDIO, &[("after-response", "a()"), ("tests", "t()")]);
    let (_d, path) = staged(&text);
    let mut r = RequestFile::load(&path).expect("loads");
    r.set_script(ScriptPhase::AfterClose, "close()");
    r.set_script(ScriptPhase::BeforeConnect, "open()");
    r.save().expect("saves");
    let saved = fs::read_to_string(&path).expect("reads");
    let at = |t: &str| saved.find(t).unwrap_or_else(|| panic!("{t}: {saved}"));
    assert!(
        at("mcp:before-connect") < at("type: after-response"),
        "{saved}"
    );
    assert!(at("type: tests") < at("mcp:after-close"), "{saved}");
    let again = RequestFile::load(&path).expect("reloads");
    assert_eq!(again.script(ScriptPhase::BeforeConnect), "open()");
    assert_eq!(again.script(ScriptPhase::AfterClose), "close()");
    assert!(
        again.unrun_scripts().is_empty(),
        "{:?}",
        again.unrun_scripts()
    );
}

#[test]
fn session_scripts_on_other_kinds_are_unrun() {
    let entries = [("mcp:after-close", "y()"), ("mcp:before-connect", "x()")];
    for base in [HTTP, GRPC] {
        let (_d, r) = loaded(&with_scripts(base, &entries));
        assert_eq!(
            r.unrun_scripts(),
            [ScriptPhase::BeforeConnect, ScriptPhase::AfterClose],
            "{base}"
        );
    }
}

#[test]
fn the_mcp_member_table_follows_the_phase() {
    let keys = |p: ScriptPhase| -> Vec<&'static str> {
        mcp_script_members(p).iter().map(|(k, _)| *k).collect()
    };
    assert_eq!(
        keys(ScriptPhase::PostResponse),
        [
            "bru.mcp",
            "bru.mcp.request",
            "bru.mcp.response",
            "bru.mcp.response.result"
        ]
    );
    assert_eq!(
        mcp_script_members(ScriptPhase::Tests),
        mcp_script_members(ScriptPhase::PostResponse)
    );
    assert!(mcp_script_members(ScriptPhase::BeforeConnect).is_empty());
    assert!(mcp_script_members(ScriptPhase::PreRequest).is_empty());
    let session: [(&str, &[&str]); 3] = [
        ("bru.mcp", &["session"]),
        ("bru.mcp.session", &["serverInfo", "tools", "calls"]),
        (
            "bru.mcp.session.serverInfo",
            &["name", "version", "title", "protocolVersion"],
        ),
    ];
    assert_eq!(mcp_script_members(ScriptPhase::AfterClose), session);
}

#[test]
fn search_and_replace_reach_session_scripts() {
    let text = with_scripts(
        STDIO,
        &[
            ("mcp:before-connect", "needle(1)"),
            ("mcp:after-close", "needle(2)"),
        ],
    );
    let dir = common::write_tree(&[("opencollection.yml", common::ROOT), ("m.yml", &text)]);
    let mut c = Collection::open(dir.path()).expect("opens");
    let keys: Vec<Option<String>> = c
        .search("needle")
        .hits
        .iter()
        .map(|h| h.key.clone())
        .collect();
    assert_eq!(
        keys,
        [
            Some("before-connect".to_owned()),
            Some("after-close".to_owned())
        ]
    );
    let report = c
        .replace(
            "needle",
            "pin",
            &SearchOptions::default(),
            ReplaceScope::all(),
        )
        .expect("replaces");
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    let r = RequestFile::load(dir.path().join("m.yml")).expect("loads");
    assert_eq!(r.script(ScriptPhase::BeforeConnect), "pin(1)");
    assert_eq!(r.script(ScriptPhase::AfterClose), "pin(2)");
}
