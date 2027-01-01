//! The status bar's mock toggle: core's mock server on 127.0.0.1 and a free port, its address
//! shown and copyable, stopped by the toggle or a close, and remembered per collection.

use crate::support;

use apinata_app::command::MockSource;
use apinata_app::command::{Command, Target, TreeOp};
use apinata_app::mock_server::{MockServers, MockState};
use apinata_app::session::{CollectionSession, Session};
use apinata_app::snapshot::{CollectionSnapshot, SnapshotCache};
use apinata_app::workspace::{Workspace, WorkspaceEvent};
use apinata_core::mock::{self, MockOptions};
use apinata_core::{Collection, ContextOptions, VarContext};
use apinata_core::{ExampleBody, ExampleBodyKind, ExampleResponse};
use gpui_kit::Task;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, Focusable as _, TestAppContext};
use std::io::{Read as _, Write as _};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;
use support::*;

const USERS: &str = "examples:\n  - name: ok\n    response:\n      status: 200\n      headers:\n        - name: Content-Type\n          value: application/json\n      body:\n        type: json\n        data: '{\"id\": 7}'\n";

fn mocked() -> tempfile::TempDir {
    let users = format!("{}{USERS}", request("users", "http://api.test/users"));
    write_tree(&[("opencollection.yml", ROOT), ("users.yml", &users)])
}

fn start(cx: &mut TestAppContext, col: &tempfile::TempDir) -> Started {
    cx.executor().allow_parking();
    cx.update(apinata_app::tokio_bridge::init);
    started(cx, col)
}

fn state(cx: &mut TestAppContext, ws: &gpui_kit::Entity<Workspace>, root: &Path) -> MockState {
    ws.read_with(cx, |w, _| w.mock_state(root))
}

fn click(cx: &mut TestAppContext, win: AnyWindowHandle, id: &'static str) {
    cx.update_window(win, |_, w, cx| w.within("status-bar").click(id, cx))
        .unwrap();
    frame(cx, win);
}

// Waits for the server to answer, a bounded wait since it binds on a tokio thread.
fn running(cx: &mut TestAppContext, ws: &gpui_kit::Entity<Workspace>, root: &Path) -> SocketAddr {
    wait_real(cx, |cx| matches!(state(cx, ws, root), MockState::On(_)));
    match state(cx, ws, root) {
        MockState::On(addr) => addr,
        other => panic!("not running: {other:?}"),
    }
}

// A plain HTTP/1.1 GET, so the test needs no client of its own; the reply is read to close.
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

fn refused(addr: SocketAddr) -> bool {
    TcpStream::connect_timeout(&addr, Duration::from_secs(1)).is_err()
}

fn label(cx: &mut TestAppContext, win: AnyWindowHandle, id: &'static str) -> Option<String> {
    frame(cx, win);
    cx.update_window(win, |_, w, _| {
        w.try_find(id).and_then(|e| e.label().map(str::to_owned))
    })
    .unwrap()
}

fn pressed(cx: &mut TestAppContext, win: AnyWindowHandle) -> Option<bool> {
    frame(cx, win);
    cx.update_window(win, |_, w, _| {
        w.try_find("mock-toggle").and_then(|e| e.checked())
    })
    .unwrap()
}

// A free port below every common ephemeral range, so no other test's bind to port 0 can take
// it while a server lets it go; each call starts its search somewhere new.
fn quiet_port() -> u16 {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let offset = std::process::id() % 8000 + NEXT.fetch_add(97, Ordering::Relaxed) % 8000;
    (0..8000u32)
        .map(|i| 20000 + ((offset + i) % 8000) as u16)
        .find(|&port| TcpListener::bind(("127.0.0.1", port)).is_ok())
        .expect("a free port below the ephemeral range")
}

// The moves to a free port `seen` holds, as (wanted, bound) pairs in order.
fn moves(seen: &std::rc::Rc<std::cell::RefCell<Vec<WorkspaceEvent>>>) -> Vec<(u16, u16)> {
    (seen.borrow().iter())
        .filter_map(|e| match e {
            WorkspaceEvent::MockMoved { from, to, .. } => Some((*from, *to)),
            _ => None,
        })
        .collect()
}

fn remembered(cx: &mut TestAppContext, ws: &gpui_kit::Entity<Workspace>, root: &Path) -> bool {
    let session = ws.read_with(cx, |w, _| w.session().clone());
    let value = session_value(cx, &session);
    value.collections.get(root).is_some_and(|c| c.mock)
}

#[gpui_kit::test]
fn the_toggle_serves_the_examples_on_loopback_and_shows_the_address(cx: &mut TestAppContext) {
    let col = mocked();
    let s = start(cx, &col);
    assert_eq!(state(cx, &s.ws, &s.root), MockState::Off);
    assert!(present(cx, s.win, "mock-toggle"));
    assert!(!present(cx, s.win, "mock-address"));
    assert_eq!(pressed(cx, s.win), Some(false));
    click(cx, s.win, "mock-toggle");
    let addr = running(cx, &s.ws, &s.root);
    assert_eq!(pressed(cx, s.win), Some(true));
    assert_eq!(addr.ip().to_string(), "127.0.0.1");
    assert_ne!(addr.port(), 0);
    let url = format!("http://{addr}");
    assert_eq!(
        label(cx, s.win, "mock-address").as_deref(),
        Some(url.as_str())
    );
    let reply = get(addr, "/users");
    assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
    assert!(reply.ends_with("{\"id\": 7}"), "{reply}");
    assert!(remembered(cx, &s.ws, &s.root));
}

#[gpui_kit::test]
fn the_copy_button_copies_the_address(cx: &mut TestAppContext) {
    let col = mocked();
    let s = start(cx, &col);
    click(cx, s.win, "mock-toggle");
    let addr = running(cx, &s.ws, &s.root);
    frame(cx, s.win);
    click(cx, s.win, "mock-copy");
    let copied = cx.read_from_clipboard().and_then(|c| c.text());
    assert_eq!(copied, Some(format!("http://{addr}")));
}

#[gpui_kit::test]
fn toggling_off_stops_the_server_and_releases_the_port(cx: &mut TestAppContext) {
    let col = mocked();
    let s = start(cx, &col);
    click(cx, s.win, "mock-toggle");
    let addr = running(cx, &s.ws, &s.root);
    frame(cx, s.win);
    click(cx, s.win, "mock-toggle");
    assert_eq!(state(cx, &s.ws, &s.root), MockState::Off);
    wait_real(cx, |_| refused(addr));
    assert!(!present(cx, s.win, "mock-address"));
    assert!(!remembered(cx, &s.ws, &s.root));
}

#[gpui_kit::test]
fn a_failed_start_shows_an_error_and_leaves_the_toggle_off(cx: &mut TestAppContext) {
    let col = mocked();
    let s = start(cx, &col);
    // A port already taken makes core's bind fail, the one failure a real start can meet.
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    s.ws.update(cx, |w, _| w.set_mock_port(port));
    click(cx, s.win, "mock-toggle");
    wait_real(cx, |cx| present(cx, s.win, "toast-error"));
    assert_eq!(state(cx, &s.ws, &s.root), MockState::Off);
    assert!(!present(cx, s.win, "mock-address"));
    assert!(!remembered(cx, &s.ws, &s.root));
}

#[gpui_kit::test]
fn a_remembered_toggle_starts_again_on_reopen_and_a_close_stops_it(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    cx.update(apinata_app::tokio_bridge::init);
    let col = mocked();
    let root = col.path().to_path_buf();
    let state_dir = tempfile::tempdir().unwrap();
    let mut saved = Session::default();
    saved.collections.insert(
        root.clone(),
        CollectionSession {
            mock: true,
            ..Default::default()
        },
    );
    let session = session_at(cx, &state_dir, saved);
    let ws = workspace(cx, &session);
    ws.update(cx, |w, cx| w.open(root.clone(), cx));
    let addr = running(cx, &ws, &root);
    assert!(get(addr, "/users").starts_with("HTTP/1.1 200"));
    ws.update(cx, |w, cx| w.close(&root, cx));
    assert_eq!(state(cx, &ws, &root), MockState::Off);
    wait_real(cx, |_| refused(addr));
    // Closing is not turning it off: the collection keeps its choice for the next open.
    assert!(remembered(cx, &ws, &root));
}

#[gpui_kit::test]
fn hovering_the_toggle_explains_it(cx: &mut TestAppContext) {
    let col = mocked();
    let s = start(cx, &col);
    cx.update_window(s.win, |_, w, cx| w.hover("mock-toggle", cx))
        .unwrap();
    cx.executor().advance_clock(Duration::from_secs(2));
    assert_eq!(
        label(cx, s.win, "mock-tooltip").as_deref(),
        Some(apinata_app::mock_server::MOCK_TIP)
    );
}

#[test]
fn the_session_keeps_the_choice_only_when_on() {
    let on = CollectionSession {
        mock: true,
        ..Default::default()
    };
    let text = serde_json::to_string(&on).unwrap();
    assert!(text.contains("\"mock\":true"), "{text}");
    let off = serde_json::to_string(&CollectionSession::default()).unwrap();
    assert!(!off.contains("mock"), "{off}");
    let back: CollectionSession = serde_json::from_str(&text).unwrap();
    assert!(back.mock);
}

#[gpui_kit::test]
fn turning_off_during_a_start_leaves_no_server_and_no_toast(cx: &mut TestAppContext) {
    let col = mocked();
    let s = start(cx, &col);
    let port = quiet_port();
    let root = s.root.clone();
    s.ws.update(cx, |w, cx| {
        w.set_mock_port(port);
        w.set_mock(&root, true, cx);
        assert_eq!(w.mock_state(&root), MockState::Starting);
        w.set_mock(&root, false, cx);
    });
    cx.run_until_parked();
    assert_eq!(state(cx, &s.ws, &s.root), MockState::Off);
    assert!(!present(cx, s.win, "toast-error"));
    assert!(!remembered(cx, &s.ws, &s.root));
    // The abandoned start holds nothing: a new one binds the same fixed port.
    s.ws.update(cx, |w, cx| w.set_mock(&root, true, cx));
    let addr = running(cx, &s.ws, &s.root);
    assert_eq!(addr.port(), port);
    assert!(!present(cx, s.win, "toast-error"));
}

#[gpui_kit::test]
fn on_off_on_in_quick_succession_leaves_exactly_one_server(cx: &mut TestAppContext) {
    let col = mocked();
    let s = start(cx, &col);
    let port = quiet_port();
    let root = s.root.clone();
    // On a fixed port a second live server could not bind, so one success means one server.
    s.ws.update(cx, |w, cx| {
        w.set_mock_port(port);
        w.set_mock(&root, true, cx);
        w.set_mock(&root, false, cx);
        w.set_mock(&root, true, cx);
    });
    let addr = running(cx, &s.ws, &s.root);
    assert_eq!(addr.port(), port);
    assert!(get(addr, "/users").starts_with("HTTP/1.1 200"));
    assert!(!present(cx, s.win, "toast-error"));
    assert!(remembered(cx, &s.ws, &s.root));
    s.ws.update(cx, |w, cx| w.set_mock(&root, false, cx));
    wait_real(cx, |_| refused(addr));
}

// One short line: what the toggle serves and to whom, with no restart to remember.
#[test]
fn the_tooltip_is_one_short_line() {
    assert_eq!(
        apinata_app::mock_server::MOCK_TIP,
        "Answer calls on 127.0.0.1 with this collection's saved examples"
    );
}

fn add_example(cx: &mut TestAppContext, ws: &gpui_kit::Entity<Workspace>, root: &Path) {
    let mut response = ExampleResponse::new(200);
    response.body = Some(ExampleBody::new(ExampleBodyKind::Text, "saved"));
    let command = Command::Tree(TreeOp::AddExample {
        item: ip("plain.yml"),
        name: "ok".into(),
        description: String::new(),
        response,
    });
    ws.update(cx, |w, cx| w.send(root, command, cx));
}

fn with_plain() -> tempfile::TempDir {
    let users = format!("{}{USERS}", request("users", "http://api.test/users"));
    write_tree(&[
        ("opencollection.yml", ROOT),
        ("users.yml", &users),
        ("plain.yml", &request("plain", "http://api.test/plain")),
    ])
}

#[gpui_kit::test]
fn a_newly_saved_example_is_served_by_the_running_mock_on_the_same_address(
    cx: &mut TestAppContext,
) {
    let col = with_plain();
    let s = start(cx, &col);
    click(cx, s.win, "mock-toggle");
    let addr = running(cx, &s.ws, &s.root);
    assert!(get(addr, "/plain").starts_with("HTTP/1.1 404"));
    add_example(cx, &s.ws, &s.root);
    wait_real(cx, |_| get(addr, "/plain").starts_with("HTTP/1.1 200"));
    assert!(get(addr, "/plain").ends_with("saved"));
    assert_eq!(state(cx, &s.ws, &s.root), MockState::On(addr));
    wait_real(cx, |cx| {
        s.ws.read_with(cx, |w, _| w.mock_examples(&s.root)) == Some(2)
    });
}

#[gpui_kit::test]
fn turning_the_mock_off_and_on_keeps_its_port(cx: &mut TestAppContext) {
    let col = mocked();
    let port = quiet_port();
    let (ws, _state) = reopened(cx, &col, port);
    let seen = events(cx, &ws);
    let first = running(cx, &ws, col.path());
    assert_eq!(first.port(), port);
    ws.update(cx, |w, cx| w.toggle_mock(col.path(), cx));
    assert_eq!(state(cx, &ws, col.path()), MockState::Off);
    ws.update(cx, |w, cx| w.toggle_mock(col.path(), cx));
    let second = running(cx, &ws, col.path());
    assert_eq!(second, first);
    assert!(moves(&seen).is_empty());
    let session = ws.read_with(cx, |w, _| w.session().clone());
    let saved = session_value(cx, &session);
    assert_eq!(saved.collections[col.path()].mock_port, Some(port));
}

#[gpui_kit::test]
fn a_port_taken_while_the_mock_was_off_moves_it_and_says_so(cx: &mut TestAppContext) {
    let col = mocked();
    let s = start(cx, &col);
    let seen = events(cx, &s.ws);
    click(cx, s.win, "mock-toggle");
    let first = running(cx, &s.ws, &s.root);
    frame(cx, s.win);
    click(cx, s.win, "mock-toggle");
    frame(cx, s.win);
    // Another program takes the port the moment the stopped server lets it go.
    let mut taken = None;
    wait_real(cx, |_| {
        taken = TcpListener::bind(first).ok();
        taken.is_some()
    });
    click(cx, s.win, "mock-toggle");
    let second = running(cx, &s.ws, &s.root);
    assert_ne!(second.port(), first.port());
    assert_eq!(moves(&seen), [(first.port(), second.port())]);
    assert!(present(cx, s.win, "toast-warning"));
    assert!(!present(cx, s.win, "toast-error"));
    let session = s.ws.read_with(cx, |w, _| w.session().clone());
    let saved = session_value(cx, &session);
    assert_eq!(saved.collections[&s.root].mock_port, Some(second.port()));
}

// Opens `col` with a session that remembers the mock on `port`, as after an app restart.
fn reopened(
    cx: &mut TestAppContext,
    col: &tempfile::TempDir,
    port: u16,
) -> (gpui_kit::Entity<Workspace>, tempfile::TempDir) {
    cx.executor().allow_parking();
    cx.update(apinata_app::tokio_bridge::init);
    let root = col.path().to_path_buf();
    let state_dir = tempfile::tempdir().unwrap();
    let mut saved = Session::default();
    saved.collections.insert(
        root.clone(),
        CollectionSession {
            mock: true,
            mock_port: Some(port),
            ..Default::default()
        },
    );
    let session = session_at(cx, &state_dir, saved);
    let ws = workspace(cx, &session);
    ws.update(cx, |w, cx| w.open(root, cx));
    (ws, state_dir)
}

#[gpui_kit::test]
fn a_reopened_collection_binds_its_remembered_port(cx: &mut TestAppContext) {
    let col = mocked();
    let port = quiet_port();
    let (ws, _state) = reopened(cx, &col, port);
    let addr = running(cx, &ws, col.path());
    assert_eq!(addr.port(), port);
}

#[gpui_kit::test]
fn a_remembered_port_in_use_falls_back_to_a_free_one(cx: &mut TestAppContext) {
    let col = mocked();
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    let (ws, _state) = reopened(cx, &col, port);
    let seen = events(cx, &ws);
    let addr = running(cx, &ws, col.path());
    assert_ne!(addr.port(), port);
    assert_eq!(moves(&seen), [(port, addr.port())]);
    let session = ws.read_with(cx, |w, _| w.session().clone());
    let saved = session_value(cx, &session);
    assert_eq!(saved.collections[col.path()].mock_port, Some(addr.port()));
}

#[gpui_kit::test]
fn the_status_counts_the_examples_and_the_port_shows_once(cx: &mut TestAppContext) {
    let col = mocked();
    let s = start(cx, &col);
    assert!(!present(cx, s.win, "mock-status"));
    click(cx, s.win, "mock-toggle");
    let addr = running(cx, &s.ws, &s.root);
    let port = addr.port().to_string();
    let address = label(cx, s.win, "mock-address").unwrap();
    let status = label(cx, s.win, "mock-status").unwrap();
    assert!(address.contains(&port), "{address}");
    assert!(!status.contains(&port), "{status}");
    assert_eq!(status, "1 example");
}

#[test]
fn the_status_stays_short_with_and_without_examples() {
    use apinata_app::mock_server::status;
    assert_eq!(status(0), "No examples yet");
    assert_eq!(status(3), "3 examples");
}

fn toggle_bounds(
    cx: &mut TestAppContext,
    win: AnyWindowHandle,
) -> gpui_kit::Bounds<gpui_kit::Pixels> {
    frame(cx, win);
    cx.update_window(win, |_, w, _| w.find("mock-toggle").bounds())
        .unwrap()
}

// The address and status appear on the toggle's far side, so a second click on the same spot
// still lands on it.
#[gpui_kit::test]
fn turning_the_mock_on_keeps_the_toggle_under_the_pointer(cx: &mut TestAppContext) {
    let col = mocked();
    let s = start(cx, &col);
    let before = toggle_bounds(cx, s.win);
    click(cx, s.win, "mock-toggle");
    running(cx, &s.ws, &s.root);
    assert!(present(cx, s.win, "mock-status"));
    assert_eq!(toggle_bounds(cx, s.win), before);
}

#[gpui_kit::test]
fn hovering_the_running_toggle_names_the_port_how_to_add_examples_and_how_to_stop(
    cx: &mut TestAppContext,
) {
    let col = mocked();
    let s = start(cx, &col);
    // Started without a click, which would leave the pointer pressed on the toggle.
    let root = s.root.clone();
    s.ws.update(cx, |w, cx| w.set_mock(&root, true, cx));
    let addr = running(cx, &s.ws, &s.root);
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| w.hover("mock-toggle", cx))
        .unwrap();
    cx.executor().advance_clock(Duration::from_secs(2));
    let want = format!(
        "Mocking c on port {} with saved examples. Save a response as an example to add one. Click to stop the mock server.",
        addr.port()
    );
    assert_eq!(label(cx, s.win, "mock-tooltip"), Some(want));
}

fn palette(cx: &mut TestAppContext, s: &Started, text: &str) {
    let shell = s.shell.clone();
    cx.update_window(s.win, |_, w, cx| {
        shell.read(cx).focus_handle(cx).focus(w, cx)
    })
    .unwrap();
    cx.simulate_keystrokes(s.win, &key("shift-p"));
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| w.input(text, cx))
        .unwrap();
    frame(cx, s.win);
    cx.simulate_keystrokes(s.win, "enter");
    cx.run_until_parked();
}

#[gpui_kit::test]
fn the_palette_starts_and_stops_the_mock(cx: &mut TestAppContext) {
    let col = mocked();
    let s = start(cx, &col);
    palette(cx, &s, "start mock server");
    let addr = running(cx, &s.ws, &s.root);
    assert!(get(addr, "/users").starts_with("HTTP/1.1 200"));
    palette(cx, &s, "stop mock server");
    assert_eq!(state(cx, &s.ws, &s.root), MockState::Off);
    wait_real(cx, |_| refused(addr));
}

// `plain.yml` with one example named `ok` whose text body is `body`.
fn save_plain(col: &tempfile::TempDir, body: &str) {
    let example = format!(
        "examples:\n  - name: ok\n    response:\n      status: 200\n      body:\n        type: text\n        data: {body}\n"
    );
    let text = format!("{}{example}", request("plain", "http://api.test/plain"));
    std::fs::write(col.path().join("plain.yml"), text).unwrap();
}

// A snapshot of the files as saved now, with every view new, as after a reload.
fn snapshot_of(root: &Path) -> Arc<CollectionSnapshot> {
    let c = Collection::open(root).unwrap();
    Arc::new(CollectionSnapshot {
        seq: 1,
        acked: 0,
        content: SnapshotCache::new().build(&c),
        selected_environment: None,
        stale: Default::default(),
        notices: Default::default(),
        context_generation: 0,
        dotenv_seq: 0,
        save_seq: 0,
        dotenv_stored: Default::default(),
        dotenv_held: Default::default(),
        env_held: Default::default(),
        secrets_unsaved: Default::default(),
        typing: Default::default(),
        network_notice: None,
        network_own: None,
    })
}

fn source_of(root: &Path) -> MockSource {
    let collection = Collection::open(root).unwrap();
    let context = VarContext::new(&collection, ContextOptions::new()).unwrap();
    MockSource {
        collection,
        context,
    }
}

// Servers with `root`'s mock running on a free port, built straight from the saved files.
fn serving(cx: &mut TestAppContext, root: &Path) -> (MockServers, SocketAddr) {
    cx.executor().allow_parking();
    cx.update(apinata_app::tokio_bridge::init);
    let tokio = cx.update(|cx| apinata_app::tokio_bridge::handle(cx));
    let source = source_of(root);
    let options = MockOptions::new().port(0);
    let handle = tokio
        .block_on(mock::start(&source.collection, &source.context, options))
        .unwrap();
    let addr = handle.addr();
    let mut servers = MockServers::default();
    let id = servers.begin(root.to_path_buf(), Some(snapshot_of(root)), |_| {
        Task::ready(())
    });
    assert!(servers.finish(root, id, handle));
    (servers, addr)
}

#[gpui_kit::test]
fn a_save_during_a_rebuild_asks_for_exactly_one_more(cx: &mut TestAppContext) {
    let col = with_plain();
    let root = col.path();
    let (mut servers, addr) = serving(cx, root);
    save_plain(&col, "one");
    assert!(servers.observe(root, snapshot_of(root)));
    servers.reloading(root, Task::ready(()));
    let one = source_of(root);
    save_plain(&col, "two");
    assert!(
        !servers.observe(root, snapshot_of(root)),
        "one rebuild at a time"
    );
    assert!(
        servers.reloaded(root, Some(&one)),
        "the later save asks for one more"
    );
    servers.reloading(root, Task::ready(()));
    assert!(
        !servers.reloaded(root, Some(&source_of(root))),
        "and only one"
    );
    assert!(get(addr, "/plain").ends_with("two"));
}

#[gpui_kit::test]
fn a_rebuild_whose_source_failed_runs_again_on_the_next_snapshot(cx: &mut TestAppContext) {
    let col = with_plain();
    let root = col.path();
    let (mut servers, _addr) = serving(cx, root);
    save_plain(&col, "one");
    let saved = snapshot_of(root);
    assert!(servers.observe(root, Arc::clone(&saved)));
    servers.reloading(root, Task::ready(()));
    assert!(!servers.reloaded(root, None));
    assert!(
        servers.observe(root, saved),
        "the failed rebuild is retried"
    );
}

#[gpui_kit::test]
fn a_draft_edit_keeps_the_saved_routes_and_runs_no_rebuild(cx: &mut TestAppContext) {
    let col = mocked();
    let s = start(cx, &col);
    let root = s.root.clone();
    s.ws.update(cx, |w, cx| w.set_mock(&root, true, cx));
    let addr = running(cx, &s.ws, &s.root);
    cx.run_until_parked();
    let before = s.ws.read_with(cx, |w, _| w.mock_rebuilds());
    s.ws.update(cx, |w, cx| {
        w.send(&root, edit_url("users.yml", "http://api.test/other"), cx)
    });
    wait_real(cx, |cx| {
        ws_snap(cx, &s.ws, &s.root).content.requests[&ip("users.yml")].dirty
    });
    cx.run_until_parked();
    assert_eq!(s.ws.read_with(cx, |w, _| w.mock_rebuilds()), before);
    assert!(get(addr, "/users").ends_with("{\"id\": 7}"));
    assert!(get(addr, "/other").starts_with("HTTP/1.1 404"));
}

// The mock of `col` running with the real file watcher, so edits on disk reach it.
fn watched_mock(cx: &mut TestAppContext, col: &tempfile::TempDir) -> (Watched, SocketAddr) {
    cx.update(apinata_app::tokio_bridge::init);
    let w = watched(cx, col);
    let root = w.root.clone();
    w.ws.update(cx, |ws, cx| ws.set_mock(&root, true, cx));
    let addr = running(cx, &w.ws, &w.root);
    (w, addr)
}

#[gpui_kit::test]
fn an_example_body_saved_under_the_same_name_is_served(cx: &mut TestAppContext) {
    let col = with_plain();
    save_plain(&col, "one");
    let (_w, addr) = watched_mock(cx, &col);
    assert!(get(addr, "/plain").ends_with("one"));
    save_plain(&col, "two");
    wait_real(cx, |_| get(addr, "/plain").ends_with("two"));
}

#[gpui_kit::test]
fn an_example_body_saved_under_an_open_draft_is_served(cx: &mut TestAppContext) {
    let col = with_plain();
    save_plain(&col, "one");
    let (w, addr) = watched_mock(cx, &col);
    let root = w.root.clone();
    w.ws.update(cx, |ws, cx| {
        ws.send(
            &root,
            edit_url("plain.yml", "http://api.test/plain?draft=1"),
            cx,
        )
    });
    wait_real(cx, |cx| {
        ws_snap(cx, &w.ws, &w.root).content.requests[&ip("plain.yml")].dirty
    });
    save_plain(&col, "two");
    wait_real(cx, |_| get(addr, "/plain").ends_with("two"));
}

#[gpui_kit::test]
fn on_off_on_off_on_still_waits_for_the_old_listener_and_keeps_the_port(cx: &mut TestAppContext) {
    let col = mocked();
    let s = start(cx, &col);
    let root = s.root.clone();
    // A fixed port with no fallback, so a start that did not wait could not bind at all.
    s.ws.update(cx, |w, cx| {
        w.set_mock_port(quiet_port());
        w.set_mock(&root, true, cx);
    });
    let first = running(cx, &s.ws, &s.root);
    // The second start is abandoned while it waits; the third must still wait for the first.
    s.ws.update(cx, |w, cx| {
        w.set_mock(&root, false, cx);
        w.set_mock(&root, true, cx);
        w.set_mock(&root, false, cx);
        w.set_mock(&root, true, cx);
    });
    assert_eq!(running(cx, &s.ws, &s.root), first);
}

#[gpui_kit::test]
fn a_save_followed_by_more_typing_in_one_batch_is_served(cx: &mut TestAppContext) {
    let col = mocked();
    let s = start(cx, &col);
    let root = s.root.clone();
    s.ws.update(cx, |w, cx| w.set_mock(&root, true, cx));
    let addr = running(cx, &s.ws, &s.root);
    let dirty_at = |cx: &mut TestAppContext, url: &str| {
        let snap = ws_snap(cx, &s.ws, &s.root);
        let view = &snap.content.requests[&ip("users.yml")];
        view.dirty && view.url == url
    };
    s.ws.update(cx, |w, cx| {
        w.send(&root, edit_url("users.yml", "http://api.test/people"), cx)
    });
    wait_real(cx, |cx| dirty_at(cx, "http://api.test/people"));
    // Sent together, the save and the next keystroke reach the actor as one batch, so the
    // request is dirty both before and after the save.
    s.ws.update(cx, |w, cx| {
        w.send(&root, Command::Save(Target::Request(ip("users.yml"))), cx);
        w.send(&root, edit_url("users.yml", "http://api.test/later"), cx);
    });
    wait_real(cx, |cx| dirty_at(cx, "http://api.test/later"));
    wait_real(cx, |_| get(addr, "/people").starts_with("HTTP/1.1 200"));
}

// The status bar's toggle paints the off edge while the mock is off and the accent edge while
// it runs, like every other on/off button.
#[gpui_kit::test]
fn the_toggle_paints_its_off_edge_and_its_on_edge_in_the_status_bar(cx: &mut TestAppContext) {
    use apinata_app::theme::toggle_edge;
    use gpui_kit::component::ActiveTheme as _;
    let col = mocked();
    let s = start(cx, &col);
    frame(cx, s.win);
    let (off_edge, on_edge) = cx.update(|cx| {
        let t = cx.theme();
        (toggle_edge(t, false), toggle_edge(t, true))
    });
    let off = painted_edges(cx, s.win, "mock-toggle");
    assert!(off.contains(&off_edge), "off: {off:?}");
    click(cx, s.win, "mock-toggle");
    running(cx, &s.ws, &s.root);
    frame(cx, s.win);
    let on = painted_edges(cx, s.win, "mock-toggle");
    assert!(on.contains(&on_edge), "on: {on:?}");
}

// The palette names what choosing the command will do: start while off, stop while on.
#[test]
fn the_palette_labels_the_mock_command_by_its_state() {
    use apinata_app::palette::{Availability, palette_items_for};
    let label = |on: bool| {
        let available = Availability {
            mock_on: on,
            ..Availability::all()
        };
        let items = palette_items_for(available);
        let mock = |e: &&apinata_app::palette::PaletteEntry| e.label.ends_with("mock server");
        let found: Vec<_> = items.iter().filter(mock).map(|e| e.label).collect();
        found
    };
    assert_eq!(label(false), ["Start mock server"]);
    assert_eq!(label(true), ["Stop mock server"]);
}

fn choose_on_collection_row(cx: &mut TestAppContext, s: &Started, entry: &str) {
    cx.update_window(s.win, |_, w, cx| w.right_click(row(""), cx))
        .unwrap();
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| {
        let ix = menu_index(w, entry);
        w.within("popup-menu").click(ix, cx)
    })
    .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn the_collection_menu_starts_and_stops_the_mock(cx: &mut TestAppContext) {
    let col = mocked();
    let s = start(cx, &col);
    choose_on_collection_row(cx, &s, "Start mock server");
    let addr = running(cx, &s.ws, &s.root);
    frame(cx, s.win);
    choose_on_collection_row(cx, &s, "Stop mock server");
    assert_eq!(state(cx, &s.ws, &s.root), MockState::Off);
    wait_real(cx, |_| refused(addr));
}

fn served(method: &str, path: &str, names: &[&str]) -> apinata_app::mock_server::ServedRoute {
    apinata_app::mock_server::ServedRoute {
        method: method.into(),
        path: path.into(),
        names: names.iter().map(|n| n.to_string()).collect(),
    }
}

#[test]
fn the_served_list_names_each_route_with_its_examples() {
    use apinata_app::mock_server::served_lines;
    let routes = [
        served("GET", "/users", &["ok"]),
        served("POST", "/users/:id", &["created", "conflict"]),
    ];
    assert_eq!(
        served_lines(&routes),
        ["GET /users · ok", "POST /users/:id · created, conflict"]
    );
}

#[test]
fn a_long_served_list_stops_at_eight_lines_and_counts_the_rest() {
    use apinata_app::mock_server::served_lines;
    let routes: Vec<_> = (0..11)
        .map(|i| served("GET", &format!("/r{i}"), &["ok"]))
        .collect();
    let lines = served_lines(&routes);
    assert_eq!(lines.len(), 9);
    assert_eq!(lines[7], "GET /r7 · ok");
    assert_eq!(lines[8], "and 3 more");
    assert_eq!(served_lines(&routes[..8]).len(), 8);
}

// What is served, what a miss gets and which of several examples answers, in plain words.
#[test]
fn the_served_notes_say_what_counts_what_misses_get_and_which_example_wins() {
    use apinata_app::mock_server::{SERVED_NOTE, WINNER_NOTE};
    assert_eq!(
        SERVED_NOTE,
        "Only saved examples are served. Other calls get 404."
    );
    assert_eq!(
        WINNER_NOTE,
        "When a request has several examples, a call gets the one with the most saved query \
         parameters, all of which must match. Otherwise it gets the first."
    );
}

#[gpui_kit::test]
fn clicking_the_status_lists_what_the_mock_serves(cx: &mut TestAppContext) {
    use apinata_app::mock_server::{SERVED_NOTE, WINNER_NOTE};
    let col = mocked();
    let s = start(cx, &col);
    let root = s.root.clone();
    s.ws.update(cx, |w, cx| w.set_mock(&root, true, cx));
    running(cx, &s.ws, &s.root);
    frame(cx, s.win);
    assert!(!present(cx, s.win, "mock-served"));
    click(cx, s.win, "mock-status");
    assert_eq!(
        label(cx, s.win, "mock-served-0").as_deref(),
        Some("GET /users · ok")
    );
    assert_eq!(
        label(cx, s.win, "mock-served-note").as_deref(),
        Some(SERVED_NOTE)
    );
    assert_eq!(
        label(cx, s.win, "mock-served-winner").as_deref(),
        Some(WINNER_NOTE)
    );
    assert!(!present(cx, s.win, "mock-served-empty"));
}

#[test]
fn the_running_tip_names_the_collection() {
    let tip = apinata_app::mock_server::running_tip("Shop API", 4010);
    assert!(tip.starts_with("Mocking Shop API on port 4010 "), "{tip}");
}

#[test]
fn the_empty_how_to_says_where_examples_come_from() {
    assert_eq!(
        apinata_app::mock_server::EMPTY_HOW_TO,
        "Send a request, then use Save example in the response pane."
    );
}

fn top(cx: &mut TestAppContext, win: AnyWindowHandle, id: &'static str) -> gpui_kit::Pixels {
    frame(cx, win);
    cx.update_window(win, |_, w, _| w.find(id).bounds().origin.y)
        .unwrap()
}

// With nothing saved, the served list names the collection and says how to add an example,
// above the note on what is served.
#[gpui_kit::test]
fn an_empty_mock_says_how_to_give_it_something_to_serve(cx: &mut TestAppContext) {
    use apinata_app::mock_server::{EMPTY_HOW_TO, SERVED_NOTE};
    let users = request("users", "http://api.test/users");
    let col = write_tree(&[("opencollection.yml", ROOT), ("users.yml", &users)]);
    let (s, _) = serving_mock(cx, &col);
    assert_eq!(
        label(cx, s.win, "mock-status").as_deref(),
        Some("No examples yet")
    );
    click(cx, s.win, "mock-status");
    assert_eq!(
        label(cx, s.win, "mock-served-heading").as_deref(),
        Some("Mocking c")
    );
    assert_eq!(
        label(cx, s.win, "mock-served-empty").as_deref(),
        Some(EMPTY_HOW_TO)
    );
    assert!(!present(cx, s.win, "mock-served-0"));
    let (how_to, note) = (
        top(cx, s.win, "mock-served-empty"),
        top(cx, s.win, "mock-served-note"),
    );
    assert!(how_to < note, "{how_to:?} {note:?}");
    assert_eq!(
        label(cx, s.win, "mock-served-note").as_deref(),
        Some(SERVED_NOTE)
    );
}

// A running mock over `mocked()`, its address, and the status popover not yet opened.
fn serving_mock(cx: &mut TestAppContext, col: &tempfile::TempDir) -> (Started, SocketAddr) {
    let s = start(cx, col);
    let root = s.root.clone();
    s.ws.update(cx, |w, cx| w.set_mock(&root, true, cx));
    let addr = running(cx, &s.ws, &s.root);
    frame(cx, s.win);
    (s, addr)
}

fn open_received(cx: &mut TestAppContext, s: &Started) {
    click(cx, s.win, "mock-status");
    assert!(present(cx, s.win, "mock-received"));
}

fn core_hits(cx: &mut TestAppContext, s: &Started) -> usize {
    s.ws.read_with(cx, |w, _| w.mock_hits(&s.root).map(|h| h.len()))
        .unwrap()
}

#[gpui_kit::test]
fn two_calls_show_in_the_received_list_newest_first(cx: &mut TestAppContext) {
    let col = mocked();
    let (s, addr) = serving_mock(cx, &col);
    open_received(cx, &s);
    get(addr, "/users");
    get(addr, "/nothing-here");
    wait_real(cx, |cx| core_hits(cx, &s) == 2);
    let newest = label(cx, s.win, "mock-hit-0").unwrap();
    let older = label(cx, s.win, "mock-hit-1").unwrap();
    assert!(newest.contains("GET /nothing-here"), "{newest}");
    assert!(older.contains("GET /users · ok"), "{older}");
    assert!(label(cx, s.win, "mock-hit-2").is_none());
}

#[gpui_kit::test]
fn an_unmatched_call_shows_no_match(cx: &mut TestAppContext) {
    let col = mocked();
    let (s, addr) = serving_mock(cx, &col);
    open_received(cx, &s);
    get(addr, "/nothing-here");
    wait_real(cx, |cx| core_hits(cx, &s) == 1);
    let row = label(cx, s.win, "mock-hit-0").unwrap();
    assert!(row.ends_with("GET /nothing-here · no match"), "{row}");
}

#[gpui_kit::test]
fn a_call_redraws_the_open_list_without_any_other_event(cx: &mut TestAppContext) {
    let col = mocked();
    let (s, addr) = serving_mock(cx, &col);
    open_received(cx, &s);
    let notified = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = notified.clone();
    let _watch = cx.update(|cx| {
        cx.observe(&s.ws, move |_, _| {
            seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        })
    });
    get(addr, "/users");
    wait_real(cx, |_| {
        notified.load(std::sync::atomic::Ordering::SeqCst) > 0
    });
    assert!(
        label(cx, s.win, "mock-hit-0")
            .unwrap()
            .contains("GET /users")
    );
}

#[gpui_kit::test]
fn clear_empties_the_list_and_the_core_log(cx: &mut TestAppContext) {
    let col = mocked();
    let (s, addr) = serving_mock(cx, &col);
    open_received(cx, &s);
    get(addr, "/users");
    wait_real(cx, |cx| core_hits(cx, &s) == 1);
    assert!(present(cx, s.win, "mock-hit-0"));
    cx.update_window(s.win, |_, w, cx| w.click("mock-received-clear", cx))
        .unwrap();
    frame(cx, s.win);
    assert!(!present(cx, s.win, "mock-hit-0"));
    assert_eq!(core_hits(cx, &s), 0);
    assert!(label(cx, s.win, "mock-received-empty").is_some());
}

#[gpui_kit::test]
fn a_call_made_while_the_list_was_closed_shows_when_it_opens(cx: &mut TestAppContext) {
    let col = mocked();
    let (s, addr) = serving_mock(cx, &col);
    get(addr, "/users");
    wait_real(cx, |cx| core_hits(cx, &s) == 1);
    assert!(!present(cx, s.win, "mock-received"));
    open_received(cx, &s);
    let row = label(cx, s.win, "mock-hit-0").unwrap();
    assert!(row.ends_with("GET /users · ok"), "{row}");
}

#[gpui_kit::test]
fn activating_a_matched_call_opens_its_example(cx: &mut TestAppContext) {
    use apinata_app::tabs::TabKind;
    let col = mocked();
    let (s, addr) = serving_mock(cx, &col);
    open_received(cx, &s);
    get(addr, "/users");
    wait_real(cx, |cx| core_hits(cx, &s) == 1);
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| w.click("mock-hit-0", cx))
        .unwrap();
    frame(cx, s.win);
    let kind =
        s.ws.read_with(cx, |w, _| w.tabs().active().map(|t| t.kind.clone()));
    assert_eq!(
        kind,
        Some(TabKind::Example {
            item: apinata_core::ItemPath::new("users.yml").unwrap(),
            index: 0
        })
    );
}

#[test]
fn the_received_list_shows_the_newest_rows_and_counts_the_older_ones() {
    use apinata_app::mock_server::{RECEIVED_CAP, received_more};
    assert_eq!(received_more(RECEIVED_CAP), None);
    assert_eq!(
        received_more(RECEIVED_CAP + 3).as_deref(),
        Some("and 3 older")
    );
}

// A collection named around `example`, whose one route answers `/users` with that example.
fn disguised_mock(example: &str) -> tempfile::TempDir {
    let users = format!(
        "{}examples:\n  - name: \"{example}\"\n    response:\n      status: 200\n",
        request("users", "http://api.test/users")
    );
    let root = format!("opencollection: 1.0.0\ninfo:\n  name: \"sh{example}op\"\n");
    write_tree(&[("opencollection.yml", &root), ("users.yml", &users)])
}

// Everything the open served and received lists draw and announce, after one call to `call`.
fn mock_lists_seen(cx: &mut TestAppContext, col: &tempfile::TempDir, call: &str) -> Vec<String> {
    let (s, addr) = serving_mock(cx, col);
    open_received(cx, &s);
    get(addr, call);
    wait_real(cx, |cx| core_hits(cx, &s) == 1);
    crate::hidden_chars_labels::seen(cx, s.win)
}

#[gpui_kit::test]
fn the_mock_lists_mark_a_direction_override(cx: &mut TestAppContext) {
    let col = disguised_mock("o\\u202Ek");
    let all = mock_lists_seen(cx, &col, "/users");
    crate::hidden_chars_labels::assert_marked(
        &all,
        &[
            "GET /users · o\u{fffd}k",
            " GET /users · o\u{fffd}k",
            "Mocking sho\u{fffd}kop",
        ],
    );
}

#[gpui_kit::test]
fn the_mock_lists_mark_a_zero_width_space(cx: &mut TestAppContext) {
    let col = disguised_mock("o\\u200Bk");
    let all = mock_lists_seen(cx, &col, "/users");
    crate::hidden_chars_labels::assert_marked(
        &all,
        &[
            "GET /users · o\u{fffd}k",
            " GET /users · o\u{fffd}k",
            "Mocking sho\u{fffd}kop",
        ],
    );
}

#[gpui_kit::test]
fn the_mock_lists_draw_real_scripts_and_emoji_as_written(cx: &mut TestAppContext) {
    let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
    let persian = "\u{645}\u{6cc}\u{200c}\u{62e}\u{648}\u{627}\u{647}\u{645}";
    let col = disguised_mock(&format!("{family} {persian}"));
    let all = mock_lists_seen(cx, &col, "/users");
    assert!(
        all.iter()
            .any(|t| t.contains(family) && t.contains(persian)),
        "{all:?}"
    );
    assert!(all.iter().all(|t| !t.contains('\u{fffd}')), "{all:?}");
}

// A running mock over `mocked()` that keeps one connection open at a time.
fn limited_mock(cx: &mut TestAppContext, col: &tempfile::TempDir) -> (Started, SocketAddr) {
    let s = start(cx, col);
    let root = s.root.clone();
    s.ws.update(cx, |w, cx| {
        w.set_mock_max_connections(1);
        w.set_mock(&root, true, cx);
    });
    let addr = running(cx, &s.ws, &s.root);
    frame(cx, s.win);
    (s, addr)
}

// A keep-alive call answered once and left open, so it holds the server's only slot.
fn hold(addr: SocketAddr) -> TcpStream {
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(5)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    write!(s, "GET /users HTTP/1.1\r\nHost: {addr}\r\n\r\n").unwrap();
    let mut seen = Vec::new();
    let mut byte = [0u8; 1];
    while !String::from_utf8_lossy(&seen).ends_with("}") {
        assert_eq!(s.read(&mut byte).unwrap(), 1, "the held call ended early");
        seen.push(byte[0]);
    }
    s
}

// One connection past the limit, which the server closes without a byte.
fn knock(addr: SocketAddr) {
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(5)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut rest = Vec::new();
    let _ = s.read_to_end(&mut rest);
    assert!(rest.is_empty(), "a refused connection got an answer");
}

fn core_refused(cx: &mut TestAppContext, s: &Started) -> u64 {
    s.ws.read_with(cx, |w, _| w.mock_refused(&s.root).map(|r| r.count))
        .unwrap()
}

#[gpui_kit::test]
fn a_mock_with_nothing_refused_shows_no_refused_line(cx: &mut TestAppContext) {
    let col = mocked();
    let (s, addr) = limited_mock(cx, &col);
    open_received(cx, &s);
    let _held = hold(addr);
    wait_real(cx, |cx| core_hits(cx, &s) == 1);
    assert_eq!(core_refused(cx, &s), 0);
    assert!(!present(cx, s.win, "mock-refused"));
}

#[gpui_kit::test]
fn connections_refused_at_the_limit_are_counted_in_the_open_list(cx: &mut TestAppContext) {
    let col = mocked();
    let (s, addr) = limited_mock(cx, &col);
    open_received(cx, &s);
    let _held = hold(addr);
    knock(addr);
    knock(addr);
    wait_real(cx, |cx| core_refused(cx, &s) == 2);
    assert_eq!(
        label(cx, s.win, "mock-refused").as_deref(),
        Some("2 connections refused at the limit of 1")
    );
}

#[gpui_kit::test]
fn the_refused_count_redraws_the_open_list_without_a_hit(cx: &mut TestAppContext) {
    let col = mocked();
    let (s, addr) = limited_mock(cx, &col);
    open_received(cx, &s);
    let _held = hold(addr);
    knock(addr);
    wait_real(cx, |cx| core_refused(cx, &s) == 1);
    assert_eq!(
        label(cx, s.win, "mock-refused").as_deref(),
        Some("1 connection refused at the limit of 1")
    );
    let notified = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = notified.clone();
    let _watch = cx.update(|cx| {
        cx.observe(&s.ws, move |_, _| {
            seen.fetch_add(1, Ordering::SeqCst);
        })
    });
    knock(addr);
    knock(addr);
    wait_real(cx, |cx| core_refused(cx, &s) == 3);
    cx.run_until_parked();
    assert_eq!(notified.load(Ordering::SeqCst), 0, "a refusal is no hit");
    // Only the open list's own tick notices the refusals, and redraws once for them.
    cx.executor()
        .advance_clock(apinata_app::mock_server::REFUSED_TICK);
    cx.run_until_parked();
    assert_eq!(notified.load(Ordering::SeqCst), 1);
    assert_eq!(core_hits(cx, &s), 1);
    assert_eq!(
        label(cx, s.win, "mock-refused").as_deref(),
        Some("3 connections refused at the limit of 1")
    );
}

// A collection whose `/big` answer is far more than the system buffers for a client that
// is not reading, with a scenario that cuts it partway.
fn mocked_big() -> tempfile::TempDir {
    let root = format!(
        "{ROOT}extensions:\n  apinata:\n    mockScenarios:\n      - name: cut-big\n        disconnect: {{percent: 100, mode: close, afterBytes: 14000000}}\n"
    );
    let big = format!(
        "{}examples:\n  - name: ok\n    response:\n      status: 200\n      body:\n        type: json\n        data: '\"{}\"'\n",
        request("big", "http://api.test/big"),
        "a".repeat(16_000_000)
    );
    write_tree(&[("opencollection.yml", &root), ("big.yml", &big)])
}

// Asks for the cut `/big` answer through a small fixed receive buffer and never reads it.
fn ask_and_never_read(addr: SocketAddr) -> TcpStream {
    let socket = socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::STREAM, None).unwrap();
    socket.set_recv_buffer_size(64 * 1024).unwrap();
    socket
        .connect_timeout(&addr.into(), Duration::from_secs(5))
        .unwrap();
    let mut s: TcpStream = socket.into();
    write!(
        s,
        "GET /big HTTP/1.1\r\nHost: {addr}\r\nx-mock-scenario: cut-big\r\n\r\n"
    )
    .unwrap();
    s
}

fn core_unread(cx: &mut TestAppContext, s: &Started) -> u64 {
    s.ws.read_with(cx, |w, _| w.mock_refused(&s.root).map(|r| r.unread))
        .unwrap()
}

#[gpui_kit::test]
fn an_answer_dropped_unread_is_counted_in_the_open_list(cx: &mut TestAppContext) {
    let col = mocked_big();
    let s = start(cx, &col);
    let root = s.root.clone();
    s.ws.update(cx, |w, cx| w.set_mock(&root, true, cx));
    let addr = running(cx, &s.ws, &s.root);
    frame(cx, s.win);
    open_received(cx, &s);
    assert!(!present(cx, s.win, "mock-unread"));
    let _stalled = ask_and_never_read(addr);
    wait_real(cx, |cx| core_unread(cx, &s) == 1);
    // No hit comes with it, so only the open list's tick redraws for it.
    cx.executor()
        .advance_clock(apinata_app::mock_server::REFUSED_TICK);
    cx.run_until_parked();
    assert_eq!(
        label(cx, s.win, "mock-unread").as_deref(),
        Some("1 answer dropped because the client stopped reading")
    );
}

#[test]
fn the_unread_line_counts_answers_and_is_left_out_at_zero() {
    use apinata_app::mock_server::{Refused, unread_line};
    let refused = |unread| Refused {
        count: 0,
        limit: 1,
        unread,
    };
    assert_eq!(unread_line(refused(0)), None);
    assert_eq!(
        unread_line(refused(2)).as_deref(),
        Some("2 answers dropped because the client stopped reading")
    );
}

#[gpui_kit::test]
fn a_new_server_starts_with_no_refused_line(cx: &mut TestAppContext) {
    let col = mocked();
    let (s, addr) = limited_mock(cx, &col);
    open_received(cx, &s);
    let held = hold(addr);
    knock(addr);
    wait_real(cx, |cx| core_refused(cx, &s) == 1);
    assert!(label(cx, s.win, "mock-refused").is_some());
    drop(held);
    let root = s.root.clone();
    s.ws.update(cx, |w, cx| w.set_mock(&root, false, cx));
    frame(cx, s.win);
    s.ws.update(cx, |w, cx| w.set_mock(&root, true, cx));
    running(cx, &s.ws, &s.root);
    frame(cx, s.win);
    if !present(cx, s.win, "mock-received") {
        open_received(cx, &s);
    }
    assert_eq!(core_refused(cx, &s), 0);
    assert!(!present(cx, s.win, "mock-refused"));
}
