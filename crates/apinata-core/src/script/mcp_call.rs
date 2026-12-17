//! `bru.mcp`: what an MCP item's scripts read in each stage (nothing before connect, one call's
//! request and result, or the closed session), served through a host dispatch function wrapped
//! by `mcp_call.js`.

use std::sync::Arc;
use std::time::Duration;

use rquickjs::Function;
use serde_json::{Value, json};

use super::ScriptPhase;
use super::engine::Installer;
use super::host::HostState;
use crate::mcp::checks::result_json;
use crate::mcp::outgoing::McpOutgoing;
use crate::mcp::types::{McpCallResult, McpServerInfo};
use crate::mcp_edit::McpTransport;
use crate::request::RequestFile;
use crate::session_log::Redactor;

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

/// Which part of an MCP item's life a script runs in: before the session connects, after one
/// call returns, or after the session closes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum McpStage {
    Connect,
    Call,
    Session,
}

/// One call row run on a session, as after-close reads it.
pub(crate) struct McpCallRecord {
    pub(crate) index: Option<usize>,
    pub(crate) title: String,
    pub(crate) tool: String,
    pub(crate) is_error: Option<bool>,
    pub(crate) response_time: Option<Duration>,
    pub(crate) error: Option<String>,
}

/// What `bru.mcp` shows in one MCP stage, and the values the stage hides. Only the stage's
/// own members are set; the others stay `Null`.
pub(crate) struct McpCallView {
    stage: McpStage,
    request: Value,
    response: Value,
    session: Value,
    hidden: Vec<String>,
}

impl McpCallView {
    /// Call `index` of `request`, sent as `outgoing`, that returned `result` after `round_trip`;
    /// `hidden` is the target's and the call's hidden values. A `None` index is for a call in no
    /// file: the title is empty and the index null.
    pub(crate) fn new(
        request: &RequestFile,
        index: Option<usize>,
        outgoing: &McpOutgoing,
        result: &McpCallResult,
        round_trip: Duration,
        hidden: Vec<String>,
    ) -> McpCallView {
        let title = index
            .and_then(|i| request.mcp_calls().into_iter().nth(i))
            .map_or_else(String::new, |c| c.title);
        // `mcp_call` already checked the arguments to be a JSON object.
        let arguments: Value =
            serde_json::from_str(outgoing.args_json()).unwrap_or_else(|_| json!({}));
        McpCallView {
            stage: McpStage::Call,
            request: json!({
                "transport": request.mcp_transport().map(McpTransport::as_str),
                "title": title, "tool": outgoing.tool(), "arguments": arguments, "index": index,
            }),
            response: json!({
                "result": result_json(result),
                "responseTime": millis(round_trip),
            }),
            session: Value::Null,
            hidden,
        }
    }

    /// The before-connect view: no `bru.mcp`, and nothing to hide yet.
    pub(crate) fn connect() -> McpCallView {
        McpCallView {
            stage: McpStage::Connect,
            request: Value::Null,
            response: Value::Null,
            session: Value::Null,
            hidden: Vec::new(),
        }
    }

    /// The after-close view of a session that greeted with `info`, listed `tools` and ran
    /// `calls`; every string shown has the `hidden` values masked.
    pub(crate) fn session(
        info: &McpServerInfo,
        tools: &[String],
        calls: &[McpCallRecord],
        hidden: Vec<String>,
    ) -> McpCallView {
        let mask = Redactor::new(&hidden);
        let calls: Vec<Value> = (calls.iter())
            .map(|c| {
                json!({
                    "index": c.index,
                    "title": mask.redact(&c.title),
                    "tool": mask.redact(&c.tool),
                    "isError": c.is_error,
                    "responseTime": c.response_time.map(millis),
                    "error": c.error.as_deref().map(|e| mask.redact(e)),
                })
            })
            .collect();
        let session = json!({
            "serverInfo": {
                "name": mask.redact(&info.name),
                "version": mask.redact(&info.version),
                "title": info.title.as_deref().map(|t| mask.redact(t)),
                "protocolVersion": mask.redact(&info.protocol_version),
            },
            "tools": tools.iter().map(|t| mask.redact(t)).collect::<Vec<_>>(),
            "calls": calls,
        });
        McpCallView {
            stage: McpStage::Session,
            request: Value::Null,
            response: Value::Null,
            session,
            hidden,
        }
    }

    pub(crate) fn stage(&self) -> McpStage {
        self.stage
    }

    pub(crate) fn hidden(&self) -> &[String] {
        &self.hidden
    }
}

/// `elapsed` in whole milliseconds, as scripts read a response time.
fn millis(elapsed: Duration) -> u64 {
    u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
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

/// Answers `{"v": value}` for `stage`, `request`, `response` and `session`, `{"u": member}`
/// for anything else, in the shape `grpc_call.rs` answers.
fn dispatch(state: &HostState, op: &str) -> String {
    let Some(call) = state.mcp() else {
        return json!({ "u": "bru.mcp" }).to_string();
    };
    let answer = match op {
        "request" => json!({ "v": call.request }),
        "response" => json!({ "v": call.response }),
        "session" => json!({ "v": call.session }),
        "stage" => json!({ "v": match call.stage {
            McpStage::Connect => "connect",
            McpStage::Call => "call",
            McpStage::Session => "session",
        } }),
        _ => json!({ "u": format!("bru.mcp.{op}") }),
    };
    answer.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::outgoing::mcp_call;
    use crate::mcp::types::{McpContent, McpOffers, McpServerInfo};
    use crate::runner::Nesting;
    use crate::script::host::{Exchange, HostState};
    use crate::script::{ExecutionMode, PhaseEnd, Record, ScriptOptions, ScriptPhase};
    use crate::{
        CancelHandle, Collection, ContextOptions, ExecOptions, Executor, RunOptions, VarContext,
        Verdict,
    };

    /// An MCP item `m` with one saved call and one `kind` script holding `code`.
    fn item_of(kind: &str, code: &str) -> String {
        let body: String = code.lines().map(|l| format!("        {l}\n")).collect();
        format!(
            "info:\n  name: m\n  type: mcp\n  seq: 1\nmcp:\n  transport: http\n  url: http://127.0.0.1:1/mcp\n  calls:\n    - title: sum\n      selected: false\n      tool: add\n      arguments: '{{\"a\": 1, \"b\": 2}}'\nruntime:\n  scripts:\n    - type: {kind}\n      code: |-\n{body}"
        )
    }

    fn item(code: &str) -> String {
        item_of("tests", code)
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
            Some(0),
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
            Some(0),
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

    /// Runs `code`, saved as a `kind` script, as `phase` over `view`, and returns each test
    /// as `name verdict` and whether the script asked to skip the item.
    async fn phase_of(
        kind: &str,
        phase: ScriptPhase,
        code: &str,
        view: McpCallView,
    ) -> (Vec<String>, bool) {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let root = "opencollection: \"1.0.0\"\ninfo:\n  name: t\n";
        std::fs::write(dir.path().join("opencollection.yml"), root).expect("root");
        std::fs::write(dir.path().join("m.yml"), item_of(kind, code)).expect("item");
        let c = Collection::open(dir.path()).expect("opens");
        let ctx = VarContext::new(&c, ContextOptions::new()).expect("context");
        let req = RequestFile::load(dir.path().join("m.yml")).expect("loads");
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
        let mut record = Record::default();
        let opts = ScriptOptions::new().enabled(true);
        let end = record.run(&state, phase, &opts, &CancelHandle::new()).await;
        assert!(matches!(end, PhaseEnd::Ran));
        let skip = state.control.lock().expect("control").skip;
        let tests = (record.tests.iter())
            .map(|t| match &t.verdict {
                Verdict::Pass => format!("{} pass", t.name),
                Verdict::Fail { detail, .. } => {
                    format!("{} fail {}", t.name, detail.clone().unwrap_or_default())
                }
                Verdict::Skipped { reason, .. } => format!("{} skipped {reason}", t.name),
            })
            .collect();
        (tests, skip)
    }

    const CONNECT: &str = "test('no mcp, req or res', () => {
  expect(typeof bru.mcp).to.equal('undefined');
  expect(typeof req).to.equal('undefined');
  expect(typeof res).to.equal('undefined');
});
bru.setVar('u', 'x');
test('vars', () => expect(bru.getVar('u')).to.equal('x'));
const calls = [
  ['stopExecution', () => bru.runner.stopExecution()],
  ['setNextRequest', () => bru.runner.setNextRequest('m')],
  ['setNextRequest', () => bru.setNextRequest('m')],
];
for (const [name, call] of calls) {
  try { call(); test('threw ' + name, () => expect(true).to.equal(false)); }
  catch (e) { test('threw ' + name, () => expect(e.message).to.equal('bru.runner.' + name + ' is not available before the session connects')); }
}
bru.runner.skipRequest();";

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn before_connect_has_no_bru_mcp_and_only_skip_request() {
        let view = McpCallView::connect();
        assert_eq!(view.stage(), McpStage::Connect);
        let (tests, skip) = phase_of(
            "mcp:before-connect",
            ScriptPhase::BeforeConnect,
            CONNECT,
            view,
        )
        .await;
        assert_eq!(
            tests,
            [
                "no mcp, req or res pass",
                "vars pass",
                "threw stopExecution pass",
                "threw setNextRequest pass",
                "threw setNextRequest pass"
            ]
        );
        assert!(skip);
    }

    fn info() -> McpServerInfo {
        McpServerInfo {
            name: "srv".to_owned(),
            version: "2.0".to_owned(),
            title: None,
            protocol_version: "2025-06-18".to_owned(),
            instructions: Some("never shown".to_owned()),
            offers: McpOffers::new(true, false, false),
        }
    }

    fn session_view() -> McpCallView {
        let calls = [
            McpCallRecord {
                index: Some(0),
                title: "first s3cr3t-77".to_owned(),
                tool: "add".to_owned(),
                is_error: Some(false),
                response_time: Some(Duration::from_millis(7)),
                error: None,
            },
            McpCallRecord {
                index: Some(1),
                title: String::new(),
                tool: "fail".to_owned(),
                is_error: None,
                response_time: None,
                error: Some("boom s3cr3t-77".to_owned()),
            },
        ];
        let tools = ["add".to_owned(), "fail".to_owned()];
        McpCallView::session(&info(), &tools, &calls, vec!["s3cr3t-77".to_owned()])
    }

    const SESSION: &str = "test('session', () => expect(bru.mcp.session).to.deep.equal({
  serverInfo: {name: 'srv', version: '2.0', title: null, protocolVersion: '2025-06-18'},
  tools: ['add', 'fail'],
  calls: [
    {index: 0, title: 'first [redacted]', tool: 'add', isError: false, responseTime: 7, error: null},
    {index: 1, title: '', tool: 'fail', isError: null, responseTime: null, error: 'boom [redacted]'},
  ],
}));
test('only session', () => expect(Object.keys(bru.mcp)).to.deep.equal(['session']));
for (const name of ['skipRequest', 'stopExecution', 'setNextRequest']) {
  try { bru.runner[name]('m'); test('threw ' + name, () => expect(true).to.equal(false)); }
  catch (e) { test('threw ' + name, () => expect(e.message).to.equal('bru.runner.' + name + ' is not available after the session closes')); }
}";

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn after_close_reads_the_masked_session_and_no_runner() {
        let view = session_view();
        assert_eq!(view.stage(), McpStage::Session);
        let (tests, skip) =
            phase_of("mcp:after-close", ScriptPhase::AfterClose, SESSION, view).await;
        assert_eq!(
            tests,
            [
                "session pass",
                "only session pass",
                "threw skipRequest pass",
                "threw stopExecution pass",
                "threw setNextRequest pass"
            ]
        );
        assert!(!skip);
    }

    #[test]
    fn the_session_member_table_matches_the_view() {
        let view = session_view();
        let keys = |v: &Value| {
            let mut k: Vec<String> = v.as_object().expect("an object").keys().cloned().collect();
            k.sort();
            k
        };
        let table = |path: &str| {
            let (_, members) = mcp_script_members(ScriptPhase::AfterClose)
                .iter()
                .find(|(p, _)| *p == path)
                .expect(path);
            let mut m: Vec<String> = members.iter().map(|s| (*s).to_owned()).collect();
            m.sort();
            m
        };
        assert_eq!(table("bru.mcp"), ["session"]);
        assert_eq!(keys(&view.session), table("bru.mcp.session"));
        assert_eq!(
            keys(&view.session["serverInfo"]),
            table("bru.mcp.session.serverInfo")
        );
    }

    #[test]
    fn a_call_not_in_the_file_has_no_title_and_a_null_index() {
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
            content: Vec::new(),
            structured_json: None,
        };
        let view = |index| {
            McpCallView::new(
                &req,
                index,
                &outgoing,
                &result,
                Duration::from_millis(1),
                Vec::new(),
            )
        };
        let typed = view(None);
        assert_eq!(typed.request["title"], json!(""));
        assert_eq!(typed.request["index"], Value::Null);
        let saved = view(Some(0));
        assert_eq!(saved.request["title"], json!("sum"));
        assert_eq!(saved.request["index"], json!(0));
    }
}
