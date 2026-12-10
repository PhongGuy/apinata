//! Run plans that keep gRPC items: `plan_with`, the default message choice, and the
//! tests-only and parallel rules for gRPC members.

use crate::common::{ROOT, request, write_tree};
use apinata_core::{
    Collection, ContextOptions, GrpcMethodType, ItemPath, PlanOptions, VarContext,
    default_grpc_messages, plan_script_texts,
};

fn grpc(name: &str, seq: u32, under: &str, top: &str) -> String {
    format!(
        "info:\n  name: {name}\n  type: grpc\n  seq: {seq}\ngrpc:\n  url: \"grpc://127.0.0.1:1\"\n  method: /echo.Echo/Unary\n{under}{top}"
    )
}

const WS: &str =
    "info:\n  name: w\n  type: websocket\n  seq: 3\nwebsocket:\n  url: ws://127.0.0.1:1\n";
const MESSAGES: &str = "  message:\n    - title: blank\n      message: ''\n    - title: a\n      message: '{\"text\":\"a\"}'\n    - title: spaces\n      message: '  '\n    - title: b\n      message: '{\"text\":\"b\"}'\n";

fn names(plan: &apinata_core::RunPlan) -> Vec<String> {
    plan.requests().map(|r| r.name().to_owned()).collect()
}

#[test]
fn plan_with_grpc_keeps_grpc_items_and_still_skips_other_sessions() {
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("g.yml", &grpc("g", 1, "", "")),
        ("w.yml", WS),
    ]);
    let c = Collection::open(dir.path()).expect("opens");
    let plan = c
        .plan_with(dir.path(), &PlanOptions::new().grpc(true))
        .expect("plans");
    assert_eq!(names(&plan), ["g"]);
    let skipped: Vec<String> = (plan.skipped_files().iter())
        .map(|e| e.message().to_owned())
        .collect();
    assert_eq!(
        skipped,
        ["WebSocket requests are not run; the runner skips them"]
    );
    let default = c.plan_with(dir.path(), &PlanOptions::new()).expect("plans");
    assert!(names(&default).is_empty());
    assert_eq!(default.skipped_files().len(), 2);
}

// A load test names itself as the reason, since the runner does run gRPC requests.
#[test]
fn a_load_test_plan_says_load_tests_skip_grpc_items() {
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("g.yml", &grpc("g", 1, "", "")),
        ("w.yml", WS),
    ]);
    let c = Collection::open(dir.path()).expect("opens");
    let plan = c
        .plan_with(dir.path(), &PlanOptions::new().load_test(true))
        .expect("plans");
    assert!(names(&plan).is_empty());
    let skipped: Vec<String> = (plan.skipped_files().iter())
        .map(|e| e.message().to_owned())
        .collect();
    assert_eq!(
        skipped,
        [
            "load tests do not run gRPC requests",
            "WebSocket requests are not run; the runner skips them"
        ]
    );
}

#[test]
fn tests_only_drops_grpc_items_even_with_assertions_or_test_calls() {
    let asserted = "runtime:\n  assertions:\n    - expression: res.status\n      operator: eq\n      value: \"200\"\n";
    let tested = "runtime:\n  scripts:\n    - type: tests\n      code: \"test('x', () => {})\"\n";
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &grpc("a", 1, "", asserted)),
        ("b.yml", &grpc("b", 2, "", tested)),
    ]);
    let c = Collection::open(dir.path()).expect("opens");
    let plan = (c.plan_with(dir.path(), &PlanOptions::new().grpc(true)))
        .expect("plans")
        .retain_tested();
    assert!(names(&plan).is_empty());
    assert_eq!(plan.untested_dropped(), 2);
}

#[test]
fn a_grpc_item_with_a_shared_state_script_does_not_block_a_parallel_run() {
    let script =
        "runtime:\n  scripts:\n    - type: before-request\n      code: \"bru.setVar('x', 1)\"\n";
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("g.yml", &grpc("g", 1, "", script)),
    ]);
    let c = Collection::open(dir.path()).expect("opens");
    let ctx = VarContext::new(&c, ContextOptions::new()).expect("context");
    let plan = c
        .plan_with(dir.path(), &PlanOptions::new().grpc(true))
        .expect("plans");
    let plan = plan.parallel(4, &ctx, true).expect("no blocker");
    assert_eq!(plan.parallelism(), 4);
}

#[test]
fn the_default_messages_follow_the_method_shape_and_skip_blanks() {
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("g.yml", &grpc("g", 1, MESSAGES, "")),
        (
            "e.yml",
            &grpc(
                "e",
                2,
                "  message:\n    - title: x\n      message: ''\n",
                "",
            ),
        ),
    ]);
    let c = Collection::open(dir.path()).expect("opens");
    let g = request(&c, "g.yml");
    assert_eq!(default_grpc_messages(g, GrpcMethodType::Unary), [1]);
    assert_eq!(
        default_grpc_messages(g, GrpcMethodType::ServerStreaming),
        [1]
    );
    assert_eq!(
        default_grpc_messages(g, GrpcMethodType::ClientStreaming),
        [1, 3]
    );
    assert_eq!(
        default_grpc_messages(g, GrpcMethodType::BidiStreaming),
        [1, 3]
    );
    let e = request(&c, "e.yml");
    assert!(default_grpc_messages(e, GrpcMethodType::BidiStreaming).is_empty());
}

const HTTP: &str = "info:\n  name: h\n  type: http\n  seq: 2\nhttp:\n  method: GET\n  url: \"http://127.0.0.1:1/\"\n";

#[test]
fn plan_selected_with_keeps_grpc_members_only_when_asked() {
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("g.yml", &grpc("g", 1, "", "")),
        ("h.yml", HTTP),
    ]);
    let c = Collection::open(dir.path()).expect("opens");
    let items = [
        ItemPath::new("g.yml").expect("item"),
        ItemPath::new("h.yml").expect("item"),
    ];
    let off = c.plan_selected(&items);
    assert_eq!(names(&off), ["h"]);
    assert_eq!(off.skipped_files().len(), 1);
    let on = c.plan_selected_with(&items, &PlanOptions::new().grpc(true));
    assert_eq!(names(&on), ["g", "h"]);
    assert!(on.skipped_files().is_empty());
}

#[test]
fn plan_script_texts_leave_out_grpc_members() {
    let script = |code: &str| {
        format!("runtime:\n  scripts:\n    - type: before-request\n      code: \"{code}\"\n")
    };
    let http = format!("{HTTP}{}", script("console.log(2)"));
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("g.yml", &grpc("g", 1, "", &script("console.log(1)"))),
        ("h.yml", &http),
    ]);
    let c = Collection::open(dir.path()).expect("opens");
    let ctx = VarContext::new(&c, ContextOptions::new()).expect("context");
    let plan = c
        .plan_with(dir.path(), &PlanOptions::new().grpc(true))
        .expect("plans");
    assert_eq!(names(&plan), ["g", "h"]);
    let texts = plan_script_texts(&plan, &ctx);
    let found: Vec<(&str, &str)> = texts
        .iter()
        .map(|(item, t)| (item.as_str(), t.text.as_str()))
        .collect();
    assert_eq!(found, [("h.yml", "console.log(2)")]);
}
