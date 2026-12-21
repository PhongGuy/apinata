//! The mock popover's fault scenario picker: it lists the collection's scenarios, selects one
//! on the running server, carries the choice into the next start, shows each call's scenario
//! and fault, and clears itself when a reload drops the selected scenario.

use crate::support;

use apinata_app::mock_server::MockState;
use apinata_app::workspace::{Workspace, WorkspaceEvent};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, TestAppContext};
use std::io::{Read as _, Write as _};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::time::Duration;
use support::*;

const USERS: &str = "examples:\n  - name: ok\n    response:\n      status: 200\n      body:\n        type: text\n        data: fine\n";

// `tagged` injects nothing, `flaky` always fails and `broken` breaks the latency cap.
const SCENARIOS: &str = "extensions:\n  apinata:\n    mockScenarios:\n      - name: tagged\n      - name: flaky\n        errors: {status: 503, percent: 100}\n      - name: broken\n        latency: {min: 1, max: 999999}\n";

fn with_scenarios() -> tempfile::TempDir {
    let root = format!("{ROOT}{SCENARIOS}");
    let users = format!("{}{USERS}", request("users", "http://api.test/users"));
    write_tree(&[("opencollection.yml", &root), ("users.yml", &users)])
}

fn state(cx: &mut TestAppContext, ws: &gpui_kit::Entity<Workspace>, root: &Path) -> MockState {
    ws.read_with(cx, |w, _| w.mock_state(root))
}

// The collection open in the real app with its mock answering, and the popover open.
fn serving(cx: &mut TestAppContext, col: &tempfile::TempDir) -> (Started, SocketAddr) {
    cx.executor().allow_parking();
    cx.update(apinata_app::tokio_bridge::init);
    let s = started(cx, col);
    let root = s.root.clone();
    s.ws.update(cx, |w, cx| w.set_mock(&root, true, cx));
    let addr = running(cx, &s.ws, &s.root);
    open_popover(cx, s.win);
    (s, addr)
}

fn running(cx: &mut TestAppContext, ws: &gpui_kit::Entity<Workspace>, root: &Path) -> SocketAddr {
    wait_real(cx, |cx| matches!(state(cx, ws, root), MockState::On(_)));
    match state(cx, ws, root) {
        MockState::On(addr) => addr,
        other => panic!("not running: {other:?}"),
    }
}

fn open_popover(cx: &mut TestAppContext, win: AnyWindowHandle) {
    frame(cx, win);
    cx.update_window(win, |_, w, cx| {
        w.within("status-bar").click("mock-status", cx)
    })
    .unwrap();
    frame(cx, win);
    assert!(present(cx, win, "mock-scenarios"));
}

fn click(cx: &mut TestAppContext, win: AnyWindowHandle, id: &'static str) {
    cx.update_window(win, |_, w, cx| w.click(id, cx)).unwrap();
    frame(cx, win);
}

fn label(cx: &mut TestAppContext, win: AnyWindowHandle, id: &'static str) -> Option<String> {
    frame(cx, win);
    cx.update_window(win, |_, w, _| {
        w.try_find(id).and_then(|e| e.label().map(str::to_owned))
    })
    .unwrap()
}

fn checked(cx: &mut TestAppContext, win: AnyWindowHandle, id: &'static str) -> Option<bool> {
    frame(cx, win);
    cx.update_window(win, |_, w, _| w.try_find(id).and_then(|e| e.checked()))
        .unwrap()
}

// A plain HTTP/1.1 GET on loopback, read to the end.
fn get(addr: SocketAddr, path: &str) -> String {
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(5)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    write!(
        s,
        "GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut reply = String::new();
    s.read_to_string(&mut reply).unwrap();
    reply
}

fn hits(cx: &mut TestAppContext, s: &Started) -> Vec<apinata_core::mock::MockHit> {
    s.ws.read_with(cx, |w, _| w.mock_hits(&s.root))
        .unwrap_or_default()
}

#[gpui_kit::test]
fn the_picker_lists_the_collections_scenarios_with_none_selected(cx: &mut TestAppContext) {
    let col = with_scenarios();
    let (s, _addr) = serving(cx, &col);
    assert_eq!(
        label(cx, s.win, "mock-scenario-none").as_deref(),
        Some("None")
    );
    assert_eq!(checked(cx, s.win, "mock-scenario-none"), Some(true));
    assert_eq!(
        label(cx, s.win, "mock-scenario-0").as_deref(),
        Some("tagged")
    );
    assert_eq!(
        label(cx, s.win, "mock-scenario-1").as_deref(),
        Some("flaky")
    );
    assert_eq!(checked(cx, s.win, "mock-scenario-1"), Some(false));
    assert!(label(cx, s.win, "mock-scenario-2").is_none());
    // The invalid one is listed apart, with why it cannot be chosen.
    let broken = label(cx, s.win, "mock-scenario-invalid-0").unwrap();
    assert!(broken.starts_with("broken"), "{broken}");
    assert!(broken.contains("300000"), "{broken}");
}

#[gpui_kit::test]
fn choosing_a_scenario_on_the_running_mock_tags_the_next_call(cx: &mut TestAppContext) {
    let col = with_scenarios();
    let (s, addr) = serving(cx, &col);
    click(cx, s.win, "mock-scenario-0");
    assert_eq!(checked(cx, s.win, "mock-scenario-0"), Some(true));
    assert_eq!(checked(cx, s.win, "mock-scenario-none"), Some(false));
    assert!(get(addr, "/users").ends_with("fine"));
    wait_real(cx, |cx| hits(cx, &s).len() == 1);
    assert_eq!(hits(cx, &s)[0].scenario.as_deref(), Some("tagged"));
    let row = label(cx, s.win, "mock-hit-0").unwrap();
    assert!(row.ends_with("GET /users · ok [tagged]"), "{row}");
    // None turns faults off again.
    click(cx, s.win, "mock-scenario-none");
    get(addr, "/users");
    wait_real(cx, |cx| hits(cx, &s).len() == 2);
    assert_eq!(hits(cx, &s)[1].scenario, None);
}

#[gpui_kit::test]
fn the_received_line_shows_the_injected_fault(cx: &mut TestAppContext) {
    let col = with_scenarios();
    let (s, addr) = serving(cx, &col);
    click(cx, s.win, "mock-scenario-1");
    assert!(get(addr, "/users").starts_with("HTTP/1.1 503"));
    wait_real(cx, |cx| hits(cx, &s).len() == 1);
    let row = label(cx, s.win, "mock-hit-0").unwrap();
    assert!(
        row.ends_with("GET /users · 503 [flaky: 503 injected]"),
        "{row}"
    );
}

#[gpui_kit::test]
fn the_chosen_scenario_carries_into_the_next_start(cx: &mut TestAppContext) {
    let col = with_scenarios();
    let (s, _addr) = serving(cx, &col);
    click(cx, s.win, "mock-scenario-1");
    let root = s.root.clone();
    s.ws.update(cx, |w, cx| w.set_mock(&root, false, cx));
    s.ws.update(cx, |w, cx| w.set_mock(&root, true, cx));
    let addr = running(cx, &s.ws, &s.root);
    assert!(get(addr, "/users").starts_with("HTTP/1.1 503"));
}

#[gpui_kit::test]
fn a_reload_that_drops_the_selected_scenario_clears_it_with_a_warning(cx: &mut TestAppContext) {
    let col = with_scenarios();
    let (s, addr) = serving(cx, &col);
    let seen = events(cx, &s.ws);
    click(cx, s.win, "mock-scenario-1");
    // The real watcher carries the outside edit in; its first gap reload shows it is running.
    let before = ws_snap(cx, &s.ws, &s.root).seq;
    let factory = Some(apinata_app::watch::set::notify_factory());
    s.ws.update(cx, |w, cx| w.set_watch_factory(factory, cx));
    wait_real(cx, |cx| ws_snap(cx, &s.ws, &s.root).seq > before);
    let kept = format!("{ROOT}extensions:\n  apinata:\n    mockScenarios:\n      - name: tagged\n");
    std::fs::write(col.path().join("opencollection.yml"), kept).unwrap();
    let cleared = |seen: &std::rc::Rc<std::cell::RefCell<Vec<WorkspaceEvent>>>| {
        (seen.borrow().iter()).find_map(|e| match e {
            WorkspaceEvent::MockScenarioCleared { message, .. } => Some(message.clone()),
            _ => None,
        })
    };
    wait_real(cx, |_| cleared(&seen).is_some());
    let message = cleared(&seen).unwrap();
    assert!(message.contains("`flaky`"), "{message}");
    assert!(
        message.contains("no mock scenario is selected now"),
        "{message}"
    );
    assert_eq!(s.ws.read_with(cx, |w, _| w.mock_scenario(&s.root)), None);
    assert_eq!(checked(cx, s.win, "mock-scenario-none"), Some(true));
    assert!(label(cx, s.win, "mock-scenario-1").is_none());
    assert!(get(addr, "/users").ends_with("fine"));
}

// A GET naming the fault scenario `name` in `x-mock-scenario`.
fn get_under(addr: SocketAddr, path: &str, name: &str) -> String {
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(5)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    write!(
        s,
        "GET {path} HTTP/1.1\r\nHost: {addr}\r\nx-mock-scenario: {name}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut reply = String::new();
    s.read_to_string(&mut reply).unwrap();
    reply
}

#[gpui_kit::test]
fn a_call_naming_an_unusable_scenario_shows_as_refused(cx: &mut TestAppContext) {
    let col = with_scenarios();
    let (s, addr) = serving(cx, &col);
    assert!(get_under(addr, "/users", "broken").starts_with("HTTP/1.1 400"));
    wait_real(cx, |cx| hits(cx, &s).len() == 1);
    let row = label(cx, s.win, "mock-hit-0").unwrap();
    assert!(
        row.ends_with("GET /users · unknown scenario `broken`"),
        "{row}"
    );
}

#[gpui_kit::test]
fn a_start_whose_chosen_scenario_is_gone_runs_without_it_on_a_free_port(cx: &mut TestAppContext) {
    let col = with_scenarios();
    let (s, addr) = serving(cx, &col);
    let seen = events(cx, &s.ws);
    click(cx, s.win, "mock-scenario-1");
    let root = s.root.clone();
    s.ws.update(cx, |w, cx| w.set_mock(&root, false, cx));
    wait_real(cx, |_| std::net::TcpListener::bind(addr).is_ok());
    // The remembered port is taken and the chosen scenario removed while the mock is off.
    let _held = std::net::TcpListener::bind(addr).unwrap();
    let kept = format!("{ROOT}extensions:\n  apinata:\n    mockScenarios:\n      - name: tagged\n");
    std::fs::write(col.path().join("opencollection.yml"), kept).unwrap();
    s.ws.update(cx, |w, cx| w.set_mock(&root, true, cx));
    let moved = running(cx, &s.ws, &s.root);
    assert_ne!(moved.port(), addr.port());
    let cleared = (seen.borrow().iter())
        .find_map(|e| match e {
            WorkspaceEvent::MockScenarioCleared { message, .. } => Some(message.clone()),
            _ => None,
        })
        .expect("a cleared notice");
    assert!(cleared.contains("`flaky`"), "{cleared}");
    let moves = (seen.borrow().iter())
        .filter(|e| matches!(e, WorkspaceEvent::MockMoved { .. }))
        .count();
    assert_eq!(moves, 1);
    assert_eq!(s.ws.read_with(cx, |w, _| w.mock_scenario(&s.root)), None);
    assert!(get(moved, "/users").ends_with("fine"));
}

#[gpui_kit::test]
fn a_scenario_chosen_while_the_mock_starts_applies_once_it_runs(cx: &mut TestAppContext) {
    let col = with_scenarios();
    cx.executor().allow_parking();
    cx.update(apinata_app::tokio_bridge::init);
    let s = started(cx, &col);
    let root = s.root.clone();
    s.ws.update(cx, |w, cx| {
        w.set_mock(&root, true, cx);
        assert_eq!(w.mock_state(&root), MockState::Starting);
        w.set_mock_scenario(&root, Some("flaky"), cx).unwrap();
    });
    let addr = running(cx, &s.ws, &s.root);
    assert!(get(addr, "/users").starts_with("HTTP/1.1 503"));
    assert_eq!(
        s.ws.read_with(cx, |w, _| w.mock_scenario(&s.root))
            .as_deref(),
        Some("flaky")
    );
}

#[gpui_kit::test]
fn none_chosen_while_the_mock_restarts_turns_the_scenario_off(cx: &mut TestAppContext) {
    let col = with_scenarios();
    let (s, _addr) = serving(cx, &col);
    click(cx, s.win, "mock-scenario-1");
    let root = s.root.clone();
    s.ws.update(cx, |w, cx| {
        w.set_mock(&root, false, cx);
        w.set_mock(&root, true, cx);
        assert_eq!(w.mock_state(&root), MockState::Starting);
        w.set_mock_scenario(&root, None, cx).unwrap();
    });
    let addr = running(cx, &s.ws, &s.root);
    assert!(get(addr, "/users").ends_with("fine"));
}
