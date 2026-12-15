//! Calling the selected tool of an open MCP tab: results, tool errors, bad drafts, timeouts.

use crate::mcp_connect::{Live, connect, live, phase, wait_open};
use crate::support::*;

use apinata_app::mcp_model::{McpCallOutcome, McpModel, McpPhase, McpSubject};
use apinata_app::mcp_result::ResultBlock;
use apinata_core::McpEventKind;
use gpui_kit::TestAppContext;
use std::sync::atomic::Ordering;

fn start(cx: &mut TestAppContext, l: &Live, tool: &str, args: &str) -> bool {
    let root = l.root.clone();
    l.model.update(cx, |m, cx| {
        m.select_tool(tool, cx);
        m.set_args(tool, args.to_owned(), cx);
        m.call(&root, ip("tools.yml"), cx)
    })
}

fn call(cx: &mut TestAppContext, l: &Live, tool: &str, args: &str) -> McpCallOutcome {
    assert!(start(cx, l, tool, args), "a call starts");
    wait_real(cx, |cx| l.model.read_with(cx, |m, _| !m.is_calling()));
    l.model
        .read_with(cx, |m, _| m.last_call().cloned())
        .expect("an outcome")
}

fn tool_calls(cx: &mut TestAppContext, l: &Live) -> usize {
    let call = McpEventKind::Sent {
        method: Some("tools/call".into()),
    };
    l.model.read_with(cx, |m, _| {
        m.log().events().filter(|e| e.kind == call).count()
    })
}

fn opened(cx: &mut TestAppContext) -> Live {
    let l = live(cx);
    connect(cx, &l);
    wait_open(cx, &l);
    l
}

#[gpui_kit::test]
fn a_call_shows_the_result_as_blocks(cx: &mut TestAppContext) {
    let l = opened(cx);
    match call(cx, &l, "add", "{\"a\": 1, \"b\": 2}") {
        McpCallOutcome::Done {
            subject,
            is_error,
            blocks,
        } => {
            assert_eq!((subject, is_error), (McpSubject::Tool("add".into()), false));
            assert_eq!(
                blocks[0],
                ResultBlock {
                    label: "Text".into(),
                    body: "3".into()
                }
            );
            assert_eq!(
                blocks.last().map(|b| b.label.as_str()),
                Some("Structured content")
            );
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(tool_calls(cx, &l), 1);
}

#[gpui_kit::test]
fn a_tool_error_is_a_result_marked_as_an_error(cx: &mut TestAppContext) {
    let l = opened(cx);
    match call(cx, &l, "fail", "") {
        McpCallOutcome::Done {
            is_error, blocks, ..
        } => {
            assert!(is_error);
            assert_eq!(blocks[0].body, "it broke");
        }
        other => panic!("{other:?}"),
    }
}

#[gpui_kit::test]
fn a_bad_draft_sends_nothing_and_keeps_the_session(cx: &mut TestAppContext) {
    let l = opened(cx);
    let McpCallOutcome::Failed { subject, .. } = call(cx, &l, "add", "[1, 2]") else {
        panic!("arguments that are not an object fail");
    };
    assert_eq!(subject, McpSubject::Tool("add".into()));
    let McpCallOutcome::Failed { message, .. } = call(cx, &l, "add", "{\"a\": {{missing_num}}}")
    else {
        panic!("an undefined variable fails");
    };
    assert!(message.contains("missing_num"), "{message}");
    assert_eq!(tool_calls(cx, &l), 0, "nothing was sent");
    assert_eq!(phase(cx, &l.model), McpPhase::Open);
}

#[gpui_kit::test]
fn a_timed_out_call_fails_and_the_next_one_runs(cx: &mut TestAppContext) {
    let l = opened(cx);
    assert!(start(cx, &l, "slow", ""), "a call starts");
    assert!(!start(cx, &l, "add", "{}"), "one call at a time");
    wait_real(cx, |cx| l.model.read_with(cx, |m, _| !m.is_calling()));
    let outcome = l.model.read_with(cx, |m, _| m.last_call().cloned());
    let Some(McpCallOutcome::Failed { subject, message }) = outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(subject, McpSubject::Tool("slow".into()));
    assert!(message.contains("2000 ms"), "{message}");
    assert_eq!(phase(cx, &l.model), McpPhase::Open);
    assert!(matches!(
        call(cx, &l, "add", "{\"a\": 2, \"b\": 2}"),
        McpCallOutcome::Done { .. }
    ));
}

#[gpui_kit::test]
fn drafts_are_kept_per_tool_and_a_call_needs_an_open_session(cx: &mut TestAppContext) {
    let l = live(cx);
    let root = l.root.clone();
    assert!(
        !l.model
            .update(cx, |m, cx| m.call(&root, ip("tools.yml"), cx)),
        "not open"
    );
    connect(cx, &l);
    wait_open(cx, &l);
    l.model
        .update(cx, |m, cx| m.set_args("add", "{\"a\": 9}".into(), cx));
    l.model.update(cx, |m, cx| m.select_tool("fail", cx));
    let (add, fail) = l
        .model
        .read_with(cx, |m, _| (m.args_for("add"), m.args_for("fail")));
    assert_eq!((add.as_str(), fail.as_str()), ("{\"a\": 9}", "{}"));
}

const TARGET_SECRET: &str = "Tgt5ecretValue91";

// `tools.yml` reaches the fixture with a secret in its query, so the connect target hides it.
fn opened_with_a_secret_target(cx: &mut TestAppContext) -> Live {
    use gpui_kit::AppContext as _;
    http_ready(cx);
    let server = mcp_served(cx);
    let item = format!(
        "info:\n  name: Tools\n  type: mcp\n  seq: 1\n\nmcp:\n  transport: http\n  url: \"{}?key={{{{token}}}}\"\n  auth: inherit\n",
        server.url
    );
    let dev = "name: dev\nvariables:\n  - name: token\n    secret: true\n";
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", dev),
        ("tools.yml", &item),
    ]);
    let c = apinata_core::Collection::open(col.path()).unwrap();
    let store = apinata_core::MemoryStore::new();
    apinata_core::SecretStore::set(&store, &c.secret_key("dev", "token"), TARGET_SECRET).unwrap();
    let (state, ws, root) = open_dir_with(cx, &col, std::sync::Arc::new(store));
    ws.update(cx, |w, cx| {
        w.select_environment(&root, Some("dev".into()), cx)
    });
    cx.run_until_parked();
    let model = cx.new(|_| apinata_app::mcp_model::McpModel::new(ws.clone()));
    let l = Live {
        _server: server,
        _col: col,
        _state: state,
        _ws: ws,
        root,
        model,
    };
    connect(cx, &l);
    wait_open(cx, &l);
    l
}

#[gpui_kit::test]
fn a_call_outcome_masks_a_target_secret_the_tool_echoes(cx: &mut TestAppContext) {
    let l = opened_with_a_secret_target(cx);
    let args = format!("{{\"texts\": [\"got {TARGET_SECRET} back\"]}}");
    let root = l.root.clone();
    // The echo tool is unlisted, so it runs as a saved call would.
    assert!(l.model.update(cx, |m, cx| m.run_saved(
        &root,
        ip("tools.yml"),
        "echo",
        &args,
        None,
        cx
    )));
    wait_real(cx, |cx| l.model.read_with(cx, |m, _| !m.is_calling()));
    let outcome = l.model.read_with(cx, |m, _| m.last_call().cloned());
    match outcome.expect("an outcome") {
        McpCallOutcome::Done { blocks, .. } => {
            assert_eq!(blocks.len(), 1, "{blocks:?}");
            assert_eq!(blocks[0].body, "got [redacted] back");
        }
        other => panic!("{other:?}"),
    }
}

// The fixture item with a call timeout past the slow tool's 30 s wait, so only a cancel ends it.
fn opened_patient(cx: &mut TestAppContext) -> Live {
    use gpui_kit::AppContext as _;
    http_ready(cx);
    let server = mcp_served(cx);
    let item = mcp_item(&server.url).replace("callTimeout: 2000", "callTimeout: 60000");
    let col = write_tree(&[("opencollection.yml", ROOT), ("tools.yml", &item)]);
    let (state, ws, root) = open_dir(cx, &col);
    let model = cx.new(|_| McpModel::new(ws.clone()));
    let l = Live {
        _server: server,
        _col: col,
        _state: state,
        _ws: ws,
        root,
        model,
    };
    connect(cx, &l);
    wait_open(cx, &l);
    l
}

#[gpui_kit::test]
fn a_cancelled_call_keeps_the_session_and_the_next_one_runs(cx: &mut TestAppContext) {
    let l = opened_patient(cx);
    assert!(start(cx, &l, "slow", ""), "a call starts");
    wait_real(cx, |cx| tool_calls(cx, &l) == 1);
    // Cancel only once the server holds the call; an earlier cancel can overtake it and be ignored.
    wait_real(cx, |_| l._server.seen.waiting.load(Ordering::SeqCst) == 1);
    assert!(l.model.update(cx, |m, cx| m.cancel_call(cx)));
    l.model.read_with(cx, |m, _| {
        assert!(!m.is_calling());
        assert_eq!(
            m.last_call(),
            Some(&McpCallOutcome::Cancelled {
                subject: McpSubject::Tool("slow".into())
            })
        );
        assert!(m.last_checks().is_none());
    });
    assert_eq!(phase(cx, &l.model), McpPhase::Open);
    wait_real(cx, |_| l._server.seen.cancelled.load(Ordering::SeqCst));
    let cancelled = McpEventKind::Sent {
        method: Some("notifications/cancelled".into()),
    };
    wait_real(cx, |cx| {
        l.model
            .read_with(cx, |m, _| m.log().events().any(|e| e.kind == cancelled))
    });
    assert!(matches!(
        call(cx, &l, "add", "{\"a\": 2, \"b\": 2}"),
        McpCallOutcome::Done { .. }
    ));
}

#[gpui_kit::test]
fn cancel_does_nothing_without_a_call_in_flight(cx: &mut TestAppContext) {
    let l = opened(cx);
    assert!(
        !l.model.update(cx, |m, cx| m.cancel_call(cx)),
        "nothing runs yet"
    );
    let done = call(cx, &l, "add", "{\"a\": 1, \"b\": 1}");
    assert!(
        !l.model.update(cx, |m, cx| m.cancel_call(cx)),
        "the call already answered"
    );
    assert_eq!(
        l.model.read_with(cx, |m, _| m.last_call().cloned()),
        Some(done)
    );
    assert_eq!(phase(cx, &l.model), McpPhase::Open);
}
