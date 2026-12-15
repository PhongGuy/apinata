//! The scripts of an MCP item in a run: its own after-response and tests only, `bru.mcp`, the
//! values scripts carry between calls, and jumps.

use std::sync::atomic::Ordering;

use apinata_core::{
    CancelHandle, Collection, ContextOptions, ExecOptions, McpPlan, Outcome, PlanOptions,
    RequestResult, ResultsReport, RunOptions, RunPlan, RunReport, ScriptPhase, ScriptTextKind,
    VarContext, Warning, plan_script_texts, script_texts,
};

use crate::common::mcp::{http_block, mcp_yaml, run_items};
use crate::common::mcp_server::{McpScript, mcp_server};
use crate::common::{ROOT, request, write_tree};
use crate::script_support::{folder, on, script, tests};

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

#[tokio::test]
async fn the_tests_script_reads_the_calls_assertion_results() {
    let server = mcp_server(McpScript::default()).await;
    let code = "const a = await bru.getAssertionResults();
test('asserted', () => expect(a.results.length).to.equal(1));";
    let top = format!(
        "{}  assertions:\n    - expression: res.body.isError\n      operator: eq\n      value: \"false\"\n",
        scripts(&[("tests", code)])
    );
    let m = mcp_yaml("m", 1, &http_block(&server.url), &[SUM], &top);
    let report = go(&[("m.yml", m)], on()).await;
    assert_eq!(tests(&report.results[0]), ["tests asserted: pass"]);
    assert_eq!(report.results[0].outcome, Outcome::Passed);
}

#[tokio::test]
async fn the_after_response_script_reads_the_calls_assertion_results() {
    let server = mcp_server(McpScript::default()).await;
    let top = format!(
        "{}  assertions:\n    - expression: res.body.isError\n      operator: eq\n      value: \"false\"\n",
        scripts(&[
            (
                "after-response",
                "const a = await bru.getAssertionResults(); bru.setVar('seen', a.results.length)",
            ),
            (
                "tests",
                "test('seen', () => expect(bru.getVar('seen')).to.equal(1))",
            ),
        ])
    );
    let m = mcp_yaml("m", 1, &http_block(&server.url), &[SUM], &top);
    let report = go(&[("m.yml", m)], on()).await;
    assert_eq!(tests(&report.results[0]), ["tests seen: pass"]);
}

#[tokio::test]
async fn a_variable_set_after_one_call_reaches_the_next_calls_arguments() {
    let server = mcp_server(McpScript::default()).await;
    let top = scripts(&[
        (
            "after-response",
            "bru.setVar('n', bru.mcp.response.result.structuredContent.sum)",
        ),
        (
            "tests",
            "test('sum', () => expect(bru.mcp.response.result.structuredContent.sum).to.equal(bru.mcp.request.index === 0 ? 3 : 5))",
        ),
    ]);
    let calls = [SUM, ("next", "add", r#"{"a": {{n}}, "b": 2}"#)];
    let m = mcp_yaml("m", 1, &http_block(&server.url), &calls, &top);
    let report = go(&[("m.yml", m)], on()).await;
    assert_eq!(rows(&report), ["m#0:Passed", "m#1:Passed"]);
    assert_eq!(tests(&report.results[1]), ["tests sum: pass"]);
}

#[tokio::test]
async fn only_the_items_own_scripts_run() {
    let server = mcp_server(McpScript::default()).await;
    let inherited = folder(&format!(
        "{}{}",
        script("before-request", "bru.setVar('inherited', '1')"),
        script("tests", "test('folder', () => {})")
    ));
    let own = scripts(&[
        ("before-request", "bru.setVar('pre', '1')"),
        ("after-response", "console.log('after')"),
        (
            "tests",
            "test('own', () => expect([bru.getVar('pre'), bru.getVar('inherited')]).to.deep.equal([undefined, undefined]))",
        ),
    ]);
    let m = mcp_yaml("m", 1, &http_block(&server.url), &[SUM], &own);
    let report = go(&[("f/folder.yml", inherited), ("f/m.yml", m)], on()).await;
    let r = &report.results[0];
    assert_eq!(tests(r), ["tests own: pass"]);
    let console: Vec<&str> = r.console.iter().map(|c| c.text.as_str()).collect();
    assert_eq!(console, ["after"]);
}

#[tokio::test]
async fn a_test_decides_over_is_error_and_a_missing_tool_runs_no_script() {
    let server = mcp_server(McpScript::default()).await;
    let expect_error =
        "test('broke', () => expect(bru.mcp.response.result.isError).to.equal(true))";
    let block = http_block(&server.url);
    let report = go(
        &[
            (
                "e.yml",
                mcp_yaml(
                    "e",
                    1,
                    &block,
                    &[("oops", "fail", "")],
                    &scripts(&[("tests", expect_error)]),
                ),
            ),
            (
                "b.yml",
                mcp_yaml(
                    "b",
                    2,
                    &block,
                    &[SUM],
                    &scripts(&[("tests", "test('bad', () => expect(1).to.equal(2))")]),
                ),
            ),
            (
                "x.yml",
                mcp_yaml(
                    "x",
                    3,
                    &block,
                    &[("x", "nope", "{}")],
                    &scripts(&[("tests", "test('ran', () => {})")]),
                ),
            ),
        ],
        on(),
    )
    .await;
    assert_eq!(rows(&report), ["e#0:Passed", "b#0:Failed", "x#0:Failed"]);
    assert!(
        report.results[2].tests.is_empty(),
        "{:?}",
        tests(&report.results[2])
    );
}

#[tokio::test]
async fn a_jump_from_a_call_back_into_its_own_item_opens_a_new_session() {
    let server = mcp_server(McpScript::default()).await;
    let again = "if (bru.mcp.request.index === 1 && !bru.getVar('again')) {
  bru.setVar('again', '1');
  bru.setNextRequest('m');
}";
    let m = mcp_yaml(
        "m",
        1,
        &http_block(&server.url),
        &[SUM, SUM],
        &scripts(&[("tests", again)]),
    );
    let report = go(&[("m.yml", m)], on()).await;
    assert_eq!(
        rows(&report),
        ["m#0:Passed", "m#1:Passed", "m#0:Passed", "m#1:Passed"]
    );
    assert_eq!(server.seen.tool_lists.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_jump_from_another_mcp_item_lands_on_the_first_call() {
    let server = mcp_server(McpScript::default()).await;
    let block = http_block(&server.url);
    let again = "if (!bru.getVar('again')) { bru.setVar('again', '1'); bru.setNextRequest('m'); }";
    let report = go(
        &[
            ("m.yml", mcp_yaml("m", 1, &block, &[SUM, SUM], "")),
            (
                "n.yml",
                mcp_yaml("n", 2, &block, &[SUM], &scripts(&[("tests", again)])),
            ),
        ],
        on(),
    )
    .await;
    assert_eq!(
        rows(&report),
        [
            "m#0:Passed",
            "m#1:Passed",
            "n#0:Passed",
            "m#0:Passed",
            "m#1:Passed",
            "n#0:Passed"
        ]
    );
    // Every change of item closes the slot, so m, n, m and n each open a session.
    assert_eq!(server.seen.tool_lists.load(Ordering::SeqCst), 4);
}

#[tokio::test]
async fn a_secret_argument_the_tool_echoes_is_masked_in_the_json_row_and_console() {
    let server = mcp_server(McpScript::default()).await;
    let top = format!(
        "{}  assertions:\n    - expression: res.body.content[0].text\n      operator: eq\n      value: \"0\"\n",
        scripts(&[(
            "tests",
            "console.log(bru.mcp.response.result.content[0].text)"
        )])
    );
    let calls = [("echo", "add", r#"{"a": {{process.env.N}}, "b": 0}"#)];
    let m = mcp_yaml("m", 1, &http_block(&server.url), &calls, &top);
    // The process environment, not a sensitive env var, so only the call's own hidden values mask it.
    let ctx = ContextOptions::new().process_env([("N", "918273645")]);
    let plan = PlanOptions::new().mcp(McpPlan::new());
    let report = run_items(
        &[("m.yml", m)],
        &plan,
        on(),
        ctx,
        ExecOptions::new(),
        CancelHandle::new(),
    )
    .await;
    let r = &report.results[0];
    assert_eq!(r.outcome, Outcome::Failed, "{:?}", r.error);
    assert_eq!(r.console.len(), 1);
    let rows: Vec<&RequestResult> = report.results.iter().map(|r| r.as_ref()).collect();
    let json = ResultsReport::new(Vec::new(), rows).to_json();
    assert!(!json.contains("918273645"), "{json}");
    assert!(json.contains("[redacted]"), "{json}");
}

#[tokio::test]
async fn with_scripts_off_each_calls_own_tests_script_is_skipped_and_a_folders_is_not() {
    let server = mcp_server(McpScript::default()).await;
    let block = http_block(&server.url);
    let own = scripts(&[("tests", "test('t', () => {})")]);
    let report = go(
        &[
            (
                "f/folder.yml",
                folder(&script("tests", "test('f', () => {})")),
            ),
            ("f/m.yml", mcp_yaml("m", 1, &block, &[SUM, SUM], &own)),
            ("f/n.yml", mcp_yaml("n", 2, &block, &[SUM], "")),
        ],
        RunOptions::new(),
    )
    .await;
    assert_eq!(rows(&report), ["m#0:Passed", "m#1:Passed", "n#0:Passed"]);
    for r in &report.results[..2] {
        assert_eq!(
            tests(r),
            ["tests this request's tests: skipped scripts are off"]
        );
    }
    assert!(
        report.results[2].tests.is_empty(),
        "{:?}",
        tests(&report.results[2])
    );
}
