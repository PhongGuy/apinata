//! Planning MCP items: one member per saved call, and why the others are skipped.

use apinata_core::{
    Collection, ContextOptions, ItemPath, McpPlan, PlanOptions, RunPlan, TagFilter, VarContext,
};
use tempfile::TempDir;

use crate::common::mcp::{http_block, mcp_yaml};
use crate::common::mcp_stdio::stdio_block;
use crate::common::{ROOT, write_tree};

const URL: &str = "http://127.0.0.1:1/mcp";
const TWO: &[(&str, &str, &str)] = &[("sum", "add", "{}"), ("oops", "fail", "{}")];
const LOCAL: &str = "it runs a local command, which this run does not allow";

fn http(name: &str, seq: u32, calls: &[(&str, &str, &str)], top: &str) -> String {
    mcp_yaml(name, seq, &http_block(URL), calls, top)
}

fn get(name: &str, seq: u32) -> String {
    format!(
        "info:\n  name: {name}\n  type: http\n  seq: {seq}\nhttp:\n  method: GET\n  url: \"http://127.0.0.1:1/\"\n"
    )
}

fn kept() -> PlanOptions {
    PlanOptions::new().mcp(McpPlan::new())
}

fn planned(files: &[(&str, &str)], options: &PlanOptions) -> (TempDir, RunPlan, VarContext) {
    let mut all = vec![("opencollection.yml", ROOT)];
    all.extend_from_slice(files);
    let dir = write_tree(&all);
    let c = Collection::open(dir.path()).expect("opens");
    assert!(c.load_errors().is_empty(), "{:?}", c.load_errors());
    let plan = c.plan_with(dir.path(), options).expect("plan");
    let ctx = VarContext::new(&c, ContextOptions::new()).expect("context");
    (dir, plan, ctx)
}

fn items(plan: &RunPlan) -> Vec<String> {
    plan.items().map(|i| i.as_str().to_owned()).collect()
}

fn skips(plan: &RunPlan) -> Vec<String> {
    (plan.skipped_files().iter())
        .map(|e| e.message().to_owned())
        .collect()
}

#[test]
fn each_saved_call_is_a_member_in_the_items_run_position() {
    let a = http("a", 1, TWO, "");
    let (_d, plan, _) = planned(&[("a.yml", &a), ("h.yml", &get("h", 2))], &kept());
    assert_eq!(items(&plan), ["a.yml", "a.yml", "h.yml"]);
    assert!(plan.skipped_files().is_empty());
    assert!(!plan.has_stdio_members());
}

#[test]
fn without_the_mcp_option_mcp_items_stay_skipped() {
    let a = http("a", 1, TWO, "");
    let (_d, plan, _) = planned(&[("a.yml", &a)], &PlanOptions::new());
    assert!(items(&plan).is_empty());
    assert_eq!(
        skips(&plan),
        ["MCP requests are not run; the runner skips them"]
    );
}

#[test]
fn an_item_without_calls_is_skipped_with_its_reason() {
    let a = http("a", 1, &[], "");
    let (_d, plan, _) = planned(&[("a.yml", &a)], &kept());
    assert!(items(&plan).is_empty());
    assert_eq!(skips(&plan), ["it has no saved calls"]);
}

#[test]
fn a_stdio_item_runs_only_when_stdio_is_allowed() {
    let s = mcp_yaml("s", 1, &stdio_block("serve", &[]), TWO, "");
    let (_d, plan, _) = planned(&[("s.yml", &s)], &kept());
    assert!(items(&plan).is_empty());
    assert_eq!(skips(&plan), [LOCAL]);
    assert!(plan.skipped_stdio() && !plan.has_stdio_members());
    let allowed = PlanOptions::new().mcp(McpPlan::new().stdio(true));
    let (_d, plan, _) = planned(&[("s.yml", &s)], &allowed);
    assert_eq!(items(&plan), ["s.yml", "s.yml"]);
    assert!(plan.has_stdio_members() && !plan.skipped_stdio());
}

#[test]
fn a_load_test_says_load_tests_skip_mcp_items() {
    let a = http("a", 1, TWO, "");
    for options in [PlanOptions::new().load_test(true), kept().load_test(true)] {
        let (_d, plan, _) = planned(&[("a.yml", &a)], &options);
        assert!(items(&plan).is_empty());
        assert_eq!(skips(&plan), ["load tests do not run MCP requests"]);
    }
}

#[test]
fn an_item_without_a_transport_stays_a_member() {
    let b = mcp_yaml("b", 1, "mcp:\n  transport: carrier-pigeon\n", TWO, "");
    let (_d, plan, _) = planned(&[("b.yml", &b)], &kept());
    assert_eq!(items(&plan), ["b.yml", "b.yml"]);
}

#[test]
fn tests_only_keeps_or_drops_an_item_whole_and_counts_it_once() {
    let checked = "runtime:\n  assertions:\n    - expression: res.body.isError\n      operator: eq\n      value: \"false\"\n";
    let three = [("x", "add", "{}"), ("y", "add", "{}"), ("z", "add", "{}")];
    let (a, b) = (http("a", 1, TWO, checked), http("b", 2, &three, ""));
    let (_d, plan, _) = planned(&[("a.yml", &a), ("b.yml", &b)], &kept());
    let plan = plan.retain_tested();
    assert_eq!(items(&plan), ["a.yml", "a.yml"]);
    assert_eq!(plan.untested_dropped(), 1);
}

#[test]
fn a_parallel_plan_skips_mcp_items_once_each_and_keeps_the_rest() {
    let s = mcp_yaml("s", 3, &stdio_block("serve", &[]), TWO, "");
    let a = http("a", 2, TWO, "");
    let files = [("h.yml", get("h", 1)), ("a.yml", a), ("s.yml", s)];
    let files: Vec<(&str, &str)> = files.iter().map(|(f, y)| (*f, y.as_str())).collect();
    let (_d, plan, ctx) = planned(&files, &kept());
    let sequential = plan.clone().parallel(1, &ctx, true).expect("sequential");
    assert_eq!(items(&sequential), ["h.yml", "a.yml", "a.yml"]);
    let parallel = plan.parallel(4, &ctx, true).expect("parallel");
    assert_eq!(items(&parallel), ["h.yml"]);
    assert_eq!(
        skips(&parallel),
        [LOCAL, "MCP requests run only in sequential runs"]
    );
    assert!(parallel.skipped_files()[1].path().ends_with("a.yml"));
}

#[test]
fn an_mcp_items_inherited_shared_state_script_does_not_block_a_parallel_run() {
    let folder = "info:\n  name: f\n  type: folder\nrequest:\n  scripts:\n    - type: before-request\n      code: \"bru.setVar('x', 1)\"\n";
    let a = http("a", 1, TWO, "");
    let h = get("h", 2);
    let (_d, plan, ctx) = planned(
        &[("f/folder.yml", folder), ("f/a.yml", &a), ("h.yml", &h)],
        &kept(),
    );
    let plan = plan.parallel(4, &ctx, true).expect("not blocked");
    assert_eq!(items(&plan), ["h.yml"]);
}

#[test]
fn a_parallel_plan_of_only_mcp_items_has_nothing_to_run() {
    let a = http("a", 1, TWO, "");
    let (_d, plan, ctx) = planned(&[("a.yml", &a)], &kept());
    let plan = plan.parallel(4, &ctx, true).expect("parallel");
    let message = plan.empty_message(&TagFilter::default()).expect("empty");
    assert!(
        message.contains("a.yml (skipped: MCP requests run only in sequential runs)"),
        "{message}"
    );
}

#[test]
fn calls_pair_each_member_with_its_saved_call() {
    let a = http("a", 1, TWO, "");
    let (_d, plan, _) = planned(&[("a.yml", &a), ("h.yml", &get("h", 2))], &kept());
    assert_eq!(plan.calls().collect::<Vec<_>>(), [Some(0), Some(1), None]);
}

#[test]
fn skip_items_drops_every_member_and_notes_the_item_once() {
    let a = http("a", 1, TWO, "");
    let (_d, plan, _) = planned(&[("a.yml", &a), ("h.yml", &get("h", 2))], &kept());
    let a_path = ItemPath::new("a.yml").expect("path");
    let plan = plan.skip_items(&[a_path], "it runs a local command you did not allow");
    assert_eq!(items(&plan), ["h.yml"]);
    assert_eq!(skips(&plan), ["it runs a local command you did not allow"]);
}
