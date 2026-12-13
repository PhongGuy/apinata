//! Script and assertion edits on MCP items, and which saved scripts a kind never runs.

use crate::websocket_corpus::staged;

use apinata_core::{RequestFile, RequestKind, ScriptPhase};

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
    assert_eq!(RequestKind::Mcp.script_phases(), [PostResponse, Tests]);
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
