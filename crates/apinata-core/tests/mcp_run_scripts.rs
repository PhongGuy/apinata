//! The scripts of an MCP item in a run: its own after-response and tests only, `bru.mcp`, the
//! values scripts carry between calls, and jumps.

use apinata_core::{
    CancelHandle, Collection, ContextOptions, ExecOptions, McpPlan, PlanOptions, RunOptions,
    RunPlan, RunReport, ScriptPhase, ScriptTextKind, VarContext, Warning, plan_script_texts,
    script_texts,
};

use crate::common::mcp::{http_block, mcp_yaml, run_items};
use crate::common::mcp_server::{McpScript, mcp_server};
use crate::common::{ROOT, request, write_tree};
use crate::script_support::{folder, script};

const SUM: (&str, &str, &str) = ("sum", "add", r#"{"a": 1, "b": 2}"#);

/// `runtime.scripts` holding `items`, each a (type, code) pair.
fn scripts(items: &[(&str, &str)]) -> String {
    let body: String = items
        .iter()
        .map(|(kind, code)| script(kind, code))
        .collect();
    format!("runtime:\n  scripts:\n{body}")
}

async fn go(files: &[(&str, String)], opts: RunOptions) -> RunReport {
    let plan = PlanOptions::new().mcp(McpPlan::new());
    run_items(
        files,
        &plan,
        opts,
        ContextOptions::new(),
        ExecOptions::new(),
        CancelHandle::new(),
    )
    .await
}

/// Each row as `name#call:outcome`, `-` for a row with no call.
fn rows(report: &RunReport) -> Vec<String> {
    (report.results.iter())
        .map(|r| {
            let call = (r.mcp.as_ref()).map_or_else(|| "-".to_owned(), |m| m.index.to_string());
            format!("{}#{call}:{:?}", r.name, r.outcome)
        })
        .collect()
}

fn names(plan: &RunPlan) -> Vec<String> {
    plan.requests().map(|r| r.name().to_owned()).collect()
}

#[test]
fn plan_script_texts_list_only_an_mcp_items_own_after_response_and_tests() {
    let inherited = folder(&format!(
        "{}{}",
        script("tests", "test('f', () => res.status)"),
        script("after-response", "console.log('f')")
    ));
    let own = format!(
        "{}  assertions:\n    - expression: \"res.status + 1\"\n      operator: eq\n      value: \"1\"\n",
        scripts(&[
            ("before-request", "console.log(9)"),
            ("after-response", "console.log(1)"),
            ("tests", "test('t', () => {})"),
        ])
    );
    let m = mcp_yaml(
        "m",
        1,
        &http_block("http://127.0.0.1:1/mcp"),
        &[SUM, SUM],
        &own,
    );
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("f/folder.yml", &inherited),
        ("f/m.yml", &m),
    ]);
    let c = Collection::open(dir.path()).expect("opens");
    let ctx = VarContext::new(&c, ContextOptions::new()).expect("context");
    let plan = c
        .plan_with(dir.path(), &PlanOptions::new().mcp(McpPlan::new()))
        .expect("plans");
    assert_eq!(names(&plan), ["m", "m"]);
    // Two members of one item list each text once.
    let texts = plan_script_texts(&plan, &ctx);
    let found: Vec<(&str, &str)> = (texts.iter())
        .map(|(item, t)| (item.as_str(), t.text.as_str()))
        .collect();
    assert_eq!(
        found,
        [
            ("f/m.yml", "console.log(1)"),
            ("f/m.yml", "test('t', () => {})")
        ]
    );
    let kinds: Vec<ScriptTextKind> = (script_texts(request(&c, "f/m.yml"), &ctx).into_iter())
        .map(|t| t.kind)
        .collect();
    let own_level = |phase| ScriptTextKind::Script {
        phase,
        level: "request".to_owned(),
    };
    assert_eq!(
        kinds,
        [
            own_level(ScriptPhase::PostResponse),
            own_level(ScriptPhase::Tests)
        ]
    );
}

#[test]
fn tests_only_keeps_an_mcp_item_by_its_own_tests_not_its_before_request() {
    let pre = scripts(&[("before-request", "test('pre', () => {})")]);
    let post = scripts(&[("tests", "test('t', () => {})")]);
    let block = http_block("http://127.0.0.1:1/mcp");
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &mcp_yaml("a", 1, &block, &[SUM, SUM], &pre)),
        ("b.yml", &mcp_yaml("b", 2, &block, &[SUM, SUM], &post)),
    ]);
    let c = Collection::open(dir.path()).expect("opens");
    let plan = c
        .plan_with(dir.path(), &PlanOptions::new().mcp(McpPlan::new()))
        .expect("plans")
        .retain_tested();
    assert_eq!(names(&plan), ["b", "b"]);
    assert_eq!(plan.untested_dropped(), 1);
}

#[tokio::test]
async fn an_own_before_request_script_warns_on_every_row() {
    let server = mcp_server(McpScript::default()).await;
    let block = http_block(&server.url);
    let pre = scripts(&[("before-request", "bru.setVar('pre', '1')")]);
    let report = go(
        &[
            (
                "m.yml",
                mcp_yaml("m", 1, &block, &[SUM, ("x", "nope", "{}")], &pre),
            ),
            ("n.yml", mcp_yaml("n", 2, &block, &[SUM], "")),
        ],
        RunOptions::new(),
    )
    .await;
    assert_eq!(rows(&report), ["m#0:Passed", "m#1:Failed", "n#0:Passed"]);
    assert_eq!(report.results[0].warnings, [Warning::McpPreRequestNotRun]);
    assert_eq!(report.results[1].warnings, [Warning::McpPreRequestNotRun]);
    assert!(
        report.results[2].warnings.is_empty(),
        "{:?}",
        report.results[2].warnings
    );
    assert_eq!(
        Warning::McpPreRequestNotRun.to_string(),
        "before-request scripts don't run on MCP calls"
    );
}
