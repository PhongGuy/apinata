//! The requests a script of an MCP or gRPC item sends are checked for hidden characters like
//! those of an HTTP request's scripts, whichever phase sent them.

use crate::common::grpc_server::grpc_server;
use crate::common::mcp::{http_block, mcp_yaml, run_items};
use crate::common::mcp_server::{McpScript, mcp_server};
use crate::grpc_run::{item, tree};
use crate::hidden_script_sends::{PIN, accepting};
use crate::script_support::{console, on, script};

use apinata_core::{
    CancelHandle, ContextOptions, ExecOptions, McpPlan, PlanOptions, RequestResult, RunReport,
};

const SUM: (&str, &str, &str) = ("sum", "add", r#"{"a": 1, "b": 2}"#);

const MASKED: &str = "hidden character U+200B in the value of a header whose name holds a secret of a request a script sent";

/// Each row's warnings, as every shell prints them.
fn lines(report: &RunReport) -> Vec<Vec<String>> {
    let of = |r: &RequestResult| r.warnings.iter().map(ToString::to_string).collect();
    report.results.iter().map(|r| of(r)).collect()
}

fn scripts(items: &[(&str, &str)]) -> String {
    let body: String = (items.iter())
        .map(|(kind, code)| script(kind, code))
        .collect();
    format!("runtime:\n  scripts:\n{body}")
}

/// A script that names a header after the secret it reads and sends it to `url`.
fn secret_send(url: &str) -> String {
    format!(
        r#"const pin = bru.getEnvVar("pin");
try {{ await bru.sendRequest({{ url: "{url}/s", headers: {{ ["X-" + pin]: "v\u200b" }} }}); }} catch (e) {{}}"#
    )
}

async fn mcp_run(top: &str) -> RunReport {
    let server = mcp_server(McpScript::default()).await;
    let m = mcp_yaml("m", 1, &http_block(&server.url), &[SUM, SUM], top);
    let plan = PlanOptions::new().mcp(McpPlan::new());
    let ctx = ContextOptions::new().sensitive_env_var("pin", PIN);
    run_items(
        &[("m.yml", m)],
        &plan,
        on(),
        ctx,
        ExecOptions::new(),
        CancelHandle::new(),
    )
    .await
}

// The call's phases run on a fresh script host, which never read the secret itself.
#[tokio::test]
async fn a_before_connect_send_is_reported_on_the_first_row_with_its_secret_label_masked() {
    let s = accepting().await;
    let top = scripts(&[("mcp:before-connect", &secret_send(&s.uri()))]);
    let report = mcp_run(&top).await;
    assert_eq!(lines(&report), [vec![MASKED.to_owned()], vec![]]);
    let debug = format!("{:?}", report.results);
    assert!(!debug.contains(PIN), "{debug}");
}

#[tokio::test]
async fn an_after_close_send_is_reported_on_the_sessions_last_row() {
    let s = accepting().await;
    let top = scripts(&[("mcp:after-close", &secret_send(&s.uri()))]);
    let report = mcp_run(&top).await;
    assert_eq!(lines(&report), [vec![], vec![MASKED.to_owned()]]);
    let debug = format!("{:?}", report.results);
    assert!(!debug.contains(PIN), "{debug}");
}

#[tokio::test]
async fn a_call_phase_send_is_reported_on_its_own_row() {
    let s = accepting().await;
    let code = format!(
        r#"if (bru.mcp.request.index === 1) await bru.sendRequest("{}/s\u202e");"#,
        s.uri()
    );
    let top = scripts(&[("tests", &code)]);
    let report = mcp_run(&top).await;
    assert_eq!(
        lines(&report),
        [
            vec![],
            vec!["hidden character U+202E in the URL of a request a script sent".to_owned()]
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_grpc_hooks_send_is_reported_on_its_row() {
    let s = accepting().await;
    let grpc = grpc_server().await;
    let hooks = scripts(&[("grpc:before-call-start", &secret_send(&s.uri()))]);
    let msg = "{\"text\":\"hi\"}";
    let dir = tree(&[(
        "g.yml",
        item("g", 1, &grpc.url(false), "/echo.Echo/Unary", &[msg], &hooks),
    )]);
    let exec = ExecOptions::new();
    let ctx = ContextOptions::new().sensitive_env_var("pin", PIN);
    let report = run_grpc_with(dir.path(), ctx, exec).await;
    assert_eq!(lines(&report), [vec![MASKED.to_owned()]]);
    let debug = format!("{:?}", report.results);
    assert!(!debug.contains(PIN), "{debug}");
}

// gRPC and MCP scripts get a `bru.runRequest` that refuses, so only an HTTP row lifts a ran
// request's warnings.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn grpc_and_mcp_scripts_cannot_run_a_request() {
    let probe = "try { await bru.runRequest('m'); } catch (e) { console.log(e.message); }";
    let ran = |w: &apinata_core::Warning| matches!(w, apinata_core::Warning::RanRequest { .. });
    let report = mcp_run(&scripts(&[("mcp:before-connect", probe), ("tests", probe)])).await;
    let shown: Vec<String> = report.results.iter().flat_map(|r| console(r)).collect();
    let refused = "log:bru.runRequest is not supported in MCP scripts";
    assert_eq!(shown, [refused; 3]);
    assert!(!report.results.iter().any(|r| r.warnings.iter().any(ran)));

    let grpc = grpc_server().await;
    let hooks = scripts(&[("grpc:before-call-start", probe), ("tests", probe)]);
    let msg = "{\"text\":\"hi\"}";
    let dir = tree(&[(
        "g.yml",
        item("g", 1, &grpc.url(false), "/echo.Echo/Unary", &[msg], &hooks),
    )]);
    let report = run_grpc_with(dir.path(), ContextOptions::new(), ExecOptions::new()).await;
    let shown: Vec<String> = report.results.iter().flat_map(|r| console(r)).collect();
    let refused = "log:bru.runRequest is not supported in gRPC scripts";
    assert_eq!(shown, [refused; 2]);
    assert!(!report.results.iter().any(|r| r.warnings.iter().any(ran)));
}

/// Runs the gRPC items of `dir` with scripts on, under `ctx`.
async fn run_grpc_with(dir: &std::path::Path, ctx: ContextOptions, exec: ExecOptions) -> RunReport {
    use apinata_core::{Collection, Executor, VarContext, run};
    let c = Collection::open(dir).expect("opens");
    let plan = c
        .plan_with(dir, &PlanOptions::new().grpc(true))
        .expect("plan");
    let ctx = VarContext::new(&c, ctx).expect("context");
    let exec = std::sync::Arc::new(Executor::new(exec).expect("client"));
    run(plan, ctx, exec, on(), CancelHandle::new(), Box::new(|_| {})).await
}

// A short value a before-connect script read is kept out of the item's own warnings, as at
// any length, even though a short value it did not read is not.
#[tokio::test]
async fn a_short_value_a_before_connect_script_read_does_not_name_a_variable() {
    let server = mcp_server(McpScript::default()).await;
    let code = r#"const pin = bru.getEnvVar("pin");
bru.setVar(pin, "a\u200bb");
bru.setVar("v", "{{" + pin + "}}");"#;
    let top = scripts(&[("mcp:before-connect", code)]);
    let block = format!(
        "{}  headers:\n    - name: X-T\n      value: \"{{{{v}}}}\"\n",
        http_block(&server.url)
    );
    let m = mcp_yaml("m", 1, &block, &[SUM], &top);
    let plan = PlanOptions::new().mcp(McpPlan::new());
    let ctx = ContextOptions::new().sensitive_env_var("pin", "Ke");
    let report = run_items(
        &[("m.yml", m)],
        &plan,
        on(),
        ctx,
        ExecOptions::new(),
        CancelHandle::new(),
    )
    .await;
    assert_eq!(
        lines(&report)[0],
        ["hidden character U+200B in the value of header \"X-T\""]
    );
}
