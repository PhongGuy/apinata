//! The two gRPC call hook phases: their names and how an item's file holds them.

use crate::common::{ROOT, request, setup};
use crate::websocket_corpus::staged;
use apinata_core::{RequestFile, ScriptPhase};
use std::fs;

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

/// A gRPC item whose `runtime.scripts` holds one `(type, code)` entry, as the reference writes it.
fn hooked(kind: &str, code: &str) -> String {
    format!(
        "info:\n  name: g\n  type: grpc\n  seq: 1\n\ngrpc:\n  url: localhost:50051\n  method: /pkg.Svc/Call\n\nruntime:\n  scripts:\n    - type: {kind}\n      code: {code}\n"
    )
}

/// `hooked` with both hook entries; the reference writer always orders them start, end.
fn both_hooks() -> String {
    hooked("grpc:before-call-start", "console.log('start')")
        + "    - type: grpc:after-call-end\n      code: console.log('end')\n"
}

/// Adding `phase` to `text` and saving writes exactly `expected`.
fn assert_added(text: &str, phase: ScriptPhase, code: &str, expected: &str) {
    let (_d, path) = staged(text);
    let mut r = RequestFile::load(&path).expect("loads");
    r.set_script(phase, code);
    r.save().expect("saves");
    assert_eq!(
        fs::read_to_string(&path).expect("reads"),
        expected,
        "{phase:?}"
    );
}

// The reference writer emits the call hooks after the HTTP scripts and before `tests`, so a new
// hook joins a file that already holds a tests script ahead of it.
#[test]
fn a_new_hook_lands_before_the_tests_script() {
    let tests = hooked("tests", "test('t', () => {})");
    let tail = "    - type: tests\n      code: test('t', () => {})\n";
    assert_added(
        &tests,
        ScriptPhase::BeforeCallStart,
        "console.log('start')",
        &(hooked("grpc:before-call-start", "console.log('start')") + tail),
    );
    assert_added(
        &tests,
        ScriptPhase::AfterCallEnd,
        "console.log('end')",
        &(hooked("grpc:after-call-end", "console.log('end')") + tail),
    );
}

#[test]
fn a_new_hook_lands_on_its_side_of_the_other_hook() {
    assert_added(
        &hooked("grpc:after-call-end", "console.log('end')"),
        ScriptPhase::BeforeCallStart,
        "console.log('start')",
        &both_hooks(),
    );
    assert_added(
        &hooked("grpc:before-call-start", "console.log('start')"),
        ScriptPhase::AfterCallEnd,
        "console.log('end')",
        &both_hooks(),
    );
}
