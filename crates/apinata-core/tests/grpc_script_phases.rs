//! The two gRPC call hook phases: their names and how an item's file holds them.

use crate::common::{ROOT, request, setup};
use apinata_core::ScriptPhase;

const ITEM: &str = "info:\n  name: g\n  type: grpc\n  seq: 1\ngrpc:\n  url: \"grpc://127.0.0.1:1\"\n  method: /echo.Echo/Unary\nruntime:\n  scripts:\n    - type: grpc:before-call-start\n      code: \"console.log('start')\"\n    - type: grpc:after-call-end\n      code: \"console.log('end')\"\n    - type: tests\n      code: \"test('t', () => {})\"\n";

#[test]
fn the_hook_phases_have_their_file_names() {
    assert_eq!(ScriptPhase::BeforeCallStart.as_str(), "before-call-start");
    assert_eq!(ScriptPhase::AfterCallEnd.as_str(), "after-call-end");
}

#[test]
fn an_item_reads_each_hook_entry_by_its_type() {
    let (_dir, c, _ctx) = setup(&[("opencollection.yml", ROOT), ("g.yml", ITEM)]);
    let g = request(&c, "g.yml");
    assert_eq!(
        g.script(ScriptPhase::BeforeCallStart),
        "console.log('start')"
    );
    assert_eq!(g.script(ScriptPhase::AfterCallEnd), "console.log('end')");
    assert_eq!(g.script(ScriptPhase::Tests), "test('t', () => {})");
    assert_eq!(g.script(ScriptPhase::PreRequest), "");
}
