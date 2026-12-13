//! `bru.mcp`: one returned MCP call's request and result, served to the item's after-response
//! and tests scripts through a host dispatch function wrapped by `mcp_call.js`.

use std::sync::Arc;
use std::time::Duration;

use rquickjs::Function;
use serde_json::{Value, json};

use super::ScriptPhase;
use super::engine::Installer;
use super::host::HostState;
use crate::mcp::checks::result_json;
use crate::mcp::outgoing::McpOutgoing;
use crate::mcp::types::McpCallResult;
use crate::mcp_edit::McpTransport;
use crate::request::RequestFile;

const MCP_CALL_JS: &str = include_str!("mcp_call.js");

/// The members `bru.mcp` shows to a call's after-response and tests scripts, by dotted path.
const CALL_MEMBERS: &[(&str, &[&str])] = &[
    ("bru.mcp", &["request", "response"]),
    (
        "bru.mcp.request",
        &["transport", "title", "tool", "arguments", "index"],
    ),
    ("bru.mcp.response", &["result", "responseTime"]),
    (
        "bru.mcp.response.result",
        &["content", "structuredContent", "isError"],
    ),
];

/// The members `bru.mcp` shows to an after-close script, by dotted path.
const SESSION_MEMBERS: &[(&str, &[&str])] = &[
    ("bru.mcp", &["session"]),
    ("bru.mcp.session", &["serverInfo", "tools", "calls"]),
    (
        "bru.mcp.session.serverInfo",
        &["name", "version", "title", "protocolVersion"],
    ),
];

/// The members `bru.mcp` shows in an MCP script of `phase`, keyed by dotted path, in view
/// order; empty for a phase that sees no `bru.mcp`.
pub fn mcp_script_members(
    phase: ScriptPhase,
) -> &'static [(&'static str, &'static [&'static str])] {
    match phase {
        ScriptPhase::PostResponse | ScriptPhase::Tests => CALL_MEMBERS,
        ScriptPhase::AfterClose => SESSION_MEMBERS,
        _ => &[],
    }
}

/// What `bru.mcp` shows of one returned call, and the values the call hides.
pub(crate) struct McpCallView {
    request: Value,
    response: Value,
    hidden: Vec<String>,
}

impl McpCallView {
    /// Call `index` of `request`, sent as `outgoing`, that returned `result` after `round_trip`;
    /// `hidden` is the target's and the call's hidden values.
    pub(crate) fn new(
        request: &RequestFile,
        index: usize,
        outgoing: &McpOutgoing,
        result: &McpCallResult,
        round_trip: Duration,
        hidden: Vec<String>,
    ) -> McpCallView {
        let title =
            (request.mcp_calls().into_iter().nth(index)).map_or_else(String::new, |c| c.title);
        // `mcp_call` already checked the arguments to be a JSON object.
        let arguments: Value =
            serde_json::from_str(outgoing.args_json()).unwrap_or_else(|_| json!({}));
        McpCallView {
            request: json!({
                "transport": request.mcp_transport().map(McpTransport::as_str),
                "title": title, "tool": outgoing.tool(), "arguments": arguments, "index": index,
            }),
            response: json!({
                "result": result_json(result),
                "responseTime": u64::try_from(round_trip.as_millis()).unwrap_or(u64::MAX),
            }),
            hidden,
        }
    }

    pub(crate) fn hidden(&self) -> &[String] {
        &self.hidden
    }
}

/// Installs `bru.mcp` and the rejecting `bru.runRequest`, as `grpc_call::installer` installs
/// `bru.grpc`: a host function global the bundled script takes and deletes.
pub(crate) fn installer(state: Arc<HostState>) -> Installer {
    Box::new(move |ctx| {
        let host = move |op: String, _args: String| dispatch(&state, &op);
        ctx.globals()
            .set("__mcp", Function::new(ctx.clone(), host)?)?;
        ctx.eval::<(), _>(MCP_CALL_JS)
    })
}

/// Answers `{"v": view}` for `request` and `response`, `{"u": member}` for anything else, in
/// the shape `grpc_call.rs` answers.
fn dispatch(state: &HostState, op: &str) -> String {
    let Some(call) = state.mcp() else {
        return json!({ "u": "bru.mcp" }).to_string();
    };
    let answer = match op {
        "request" => json!({ "v": call.request }),
        "response" => json!({ "v": call.response }),
        _ => json!({ "u": format!("bru.mcp.{op}") }),
    };
    answer.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::outgoing::mcp_call;
    use crate::mcp::types::McpContent;
    use crate::runner::Nesting;
    use crate::script::host::{Exchange, HostState};
    use crate::script::{ExecutionMode, PhaseEnd, Record, ScriptOptions, ScriptPhase};
    use crate::{
        CancelHandle, Collection, ContextOptions, ExecOptions, Executor, RunOptions, VarContext,
        Verdict,
    };

    /// An HTTP MCP item `m` whose one saved call `sum` adds 1 and 2, with `code` as its tests script.
    fn item(code: &str) -> String {
        let body: String = code.lines().map(|l| format!("        {l}\n")).collect();
        format!(
            "info:\n  name: m\n  type: mcp\n  seq: 1\nmcp:\n  transport: http\n  url: http://127.0.0.1:1/mcp\n  calls:\n    - title: sum\n      selected: false\n      tool: add\n      arguments: '{{\"a\": 1, \"b\": 2}}'\nruntime:\n  scripts:\n    - type: tests\n      code: |-\n{body}"
        )
    }

    /// Runs `code` as the tests phase of call 0 that returned "3" and `{"sum": 3}` after 7 ms,
    /// and returns each test entry as `name verdict`.
    async fn tests_of(code: &str) -> Vec<String> {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let root = "opencollection: \"1.0.0\"\ninfo:\n  name: t\n";
        std::fs::write(dir.path().join("opencollection.yml"), root).expect("root");
        std::fs::write(dir.path().join("m.yml"), item(code)).expect("item");
        let c = Collection::open(dir.path()).expect("opens");
        let ctx = VarContext::new(&c, ContextOptions::new()).expect("context");
        let req = RequestFile::load(dir.path().join("m.yml")).expect("loads");
        let outgoing = mcp_call(&req, &ctx, 0).expect("resolves");
        let result = McpCallResult {
            is_error: false,
            content: vec![McpContent::Text {
                text: "3".to_owned(),
            }],
            structured_json: Some(r#"{"sum":3}"#.to_owned()),
        };
        let hidden = vec!["kept".to_owned()];
        let view = McpCallView::new(
            &req,
            0,
            &outgoing,
            &result,
            Duration::from_millis(7),
            hidden,
        );
        let exec = Arc::new(Executor::new(ExecOptions::new()).expect("client"));
        let state = Arc::new(HostState::new(
            &ctx,
            &req,
            Exchange::mcp(view),
            ExecutionMode::Runner,
            exec,
            None,
            CancelHandle::new(),
            Nesting::top(&RunOptions::new()),
        ));
        assert_eq!(
            state.mcp().map(McpCallView::hidden),
            Some(&["kept".to_owned()][..])
        );
        assert!(state.http().is_none() && state.grpc().is_none());
        let mut record = Record::default();
        let opts = ScriptOptions::new().enabled(true);
        let end = record
            .run(&state, ScriptPhase::Tests, &opts, &CancelHandle::new())
            .await;
        assert!(matches!(end, PhaseEnd::Ran));
        (record.tests.iter())
            .map(|t| match &t.verdict {
                Verdict::Pass => format!("{} pass", t.name),
                Verdict::Fail { detail, .. } => {
                    format!("{} fail {}", t.name, detail.clone().unwrap_or_default())
                }
                Verdict::Skipped { reason, .. } => format!("{} skipped {reason}", t.name),
            })
            .collect()
    }

    const VIEW: &str = "const q = bru.mcp.request;
test('request', () => {
  expect(q.transport).to.equal('http');
  expect(q.title).to.equal('sum');
  expect(q.tool).to.equal('add');
  expect(q.index).to.equal(0);
  expect(q.arguments).to.deep.equal({a: 1, b: 2});
});
test('response', () => {
  const r = bru.mcp.response;
  expect(r.result).to.deep.equal({content: [{type: 'text', text: '3'}], structuredContent: {sum: 3}, isError: false});
  expect(r.responseTime).to.equal(7);
});
test('no req or res', () => {
  expect(typeof req).to.equal('undefined');
  expect(typeof res).to.equal('undefined');
});";

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn bru_mcp_shows_the_call_and_its_result_without_req_or_res() {
        assert_eq!(
            tests_of(VIEW).await,
            ["request pass", "response pass", "no req or res pass"]
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn run_request_rejects_and_request_url_cookies_refuse_on_an_mcp_call() {
        let code = "try { await bru.runRequest('h.yml'); } catch (e) {
  test('rr', () => expect(e.message).to.equal('bru.runRequest is not supported in MCP scripts'));
}
bru.cookies.get('a');";
        assert_eq!(
            tests_of(code).await,
            [
                "rr pass",
                "Test script skipped bru.cookies is not supported in MCP scripts"
            ]
        );
    }

    // The completion table is what a script can read: every key of a built view, no more.
    #[test]
    fn the_member_table_matches_the_view() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let root = "opencollection: \"1.0.0\"\ninfo:\n  name: t\n";
        std::fs::write(dir.path().join("opencollection.yml"), root).expect("root");
        std::fs::write(dir.path().join("m.yml"), item("test('t', () => {})")).expect("item");
        let c = Collection::open(dir.path()).expect("opens");
        let ctx = VarContext::new(&c, ContextOptions::new()).expect("context");
        let req = RequestFile::load(dir.path().join("m.yml")).expect("loads");
        let outgoing = mcp_call(&req, &ctx, 0).expect("resolves");
        let result = McpCallResult {
            is_error: false,
            content: vec![McpContent::Text {
                text: "3".to_owned(),
            }],
            structured_json: Some(r#"{"sum":3}"#.to_owned()),
        };
        let view = McpCallView::new(
            &req,
            0,
            &outgoing,
            &result,
            Duration::from_millis(7),
            Vec::new(),
        );
        let keys = |v: &Value| {
            let mut k: Vec<String> = v.as_object().expect("an object").keys().cloned().collect();
            k.sort();
            k
        };
        let table = |path: &str| {
            let (_, members) = mcp_script_members(ScriptPhase::PostResponse)
                .iter()
                .find(|(p, _)| *p == path)
                .expect(path);
            let mut m: Vec<String> = members.iter().map(|s| (*s).to_owned()).collect();
            m.sort();
            m
        };
        assert_eq!(mcp_script_members(ScriptPhase::PostResponse).len(), 4);
        assert_eq!(table("bru.mcp"), ["request", "response"]);
        assert_eq!(keys(&view.request), table("bru.mcp.request"));
        assert_eq!(keys(&view.response), table("bru.mcp.response"));
        assert_eq!(
            keys(&view.response["result"]),
            table("bru.mcp.response.result")
        );
    }
}
