//! Which views a workspace change drops with their unsent work, and which keep it. Each test
//! holds its model, as a drawn frame does, so a view that is only dropped keeps it planning.

use crate::mcp_launch_connect::settle_real;
use crate::planning_close::{Close, close, settle_slowly, start_run, start_send, suite};
use crate::support;

use std::path::Path;
use std::time::Duration;

use apinata_app::command::{Command, TreeOp};
use apinata_app::download_model::DownloadModel;
use apinata_app::last_response::ResponseStore;
use apinata_app::load_model::LoadState;
use apinata_app::persist::Paths;
use apinata_app::runner_model::RunState;
use apinata_app::send_model::{SendModel, SendState};
use apinata_app::tabs::{TabId, TabKind};
use apinata_core::{Outcome, TagFilter};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use support::*;
use wiremock::{MockServer, ResponseTemplate};

/// `a.yml` and `users/u.yml` each ask for `code`, which holds a send or a run in planning until
/// the question is answered.
fn prompting(cx: &mut TestAppContext) -> (MockServer, tempfile::TempDir, Started) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let url = format!("{}/{{{{?code}}}}", server.uri());
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", &url)),
        ("users/folder.yml", &folder("users")),
        ("users/u.yml", &request("u", &url)),
    ]);
    let s = started(cx, &col);
    (server, col, s)
}

fn asked(cx: &mut TestAppContext, s: &Started) -> bool {
    frame(cx, s.win);
    present(cx, s.win, "prompt-vars-dialog")
}

fn asking_send(cx: &mut TestAppContext, s: &Started) -> (TabId, Entity<SendModel>) {
    let model = start_send(cx, s);
    wait_real(cx, |cx| asked(cx, s));
    let tab = s.ws.read_with(cx, |w, _| w.tabs().active().unwrap().id);
    (tab, model)
}

fn tell(cx: &mut TestAppContext, s: &Started, command: Command) {
    s.ws.update(cx, |w, cx| w.send(&s.root, command, cx))
        .expect("the collection is open");
    cx.run_until_parked();
}

fn reload(cx: &mut TestAppContext, s: &Started, path: &Path) {
    tell(cx, s, Command::Reload(vec![path.to_path_buf()]));
}

fn is_cancelled(cx: &mut TestAppContext, model: &Entity<SendModel>) -> bool {
    model.read_with(cx, |m, _| matches!(m.state(), SendState::Cancelled))
}

/// How many sends and failures the app kept on disk.
fn kept(cx: &mut TestAppContext, s: &Started) -> usize {
    cx.run_until_parked();
    let store = ResponseStore::new(Paths::in_dir(s.files.path()).responses);
    let roots = [s.root.clone()];
    store.recent(&roots, 10).len() + store.failures(&roots).len()
}

#[gpui_kit::test]
fn a_file_deleted_outside_the_app_cancels_its_unsent_send(cx: &mut TestAppContext) {
    let (server, _col, s) = prompting(cx);
    let (tab, model) = asking_send(cx, &s);
    std::fs::remove_file(s.root.join("a.yml")).unwrap();
    reload(cx, &s, &s.root.join("a.yml"));
    assert!(s.ws.read_with(cx, |w, _| w.tabs().get(tab).is_none()));
    assert!(is_cancelled(cx, &model));
    assert!(!asked(cx, &s), "its question goes with it");
    assert_eq!(kept(cx, &s), 0);
    assert_eq!(served(cx, &server), Vec::<String>::new());
}

#[gpui_kit::test]
fn a_file_broken_outside_the_app_cancels_its_unsent_send(cx: &mut TestAppContext) {
    let (server, _col, s) = prompting(cx);
    let (tab, model) = asking_send(cx, &s);
    std::fs::write(s.root.join("a.yml"), "info: [\n").unwrap();
    reload(cx, &s, &s.root.join("a.yml"));
    let kind =
        s.ws.read_with(cx, |w, _| w.tabs().get(tab).map(|e| e.kind.clone()));
    assert_eq!(kind, Some(TabKind::Broken(ip("a.yml"))));
    assert!(is_cancelled(cx, &model));
    assert_eq!(kept(cx, &s), 0);
    assert_eq!(served(cx, &server), Vec::<String>::new());
}

#[gpui_kit::test]
fn renaming_a_runners_folder_cancels_its_unsent_run(cx: &mut TestAppContext) {
    let (server, _col, s) = prompting(cx);
    let tab =
        s.ws.update(cx, |w, cx| w.open_runner(&s.root, ip("users"), cx))
            .expect("a runner tab");
    frame(cx, s.win);
    let runner = |cx: &mut TestAppContext| {
        let view = s
            .shell
            .read_with(cx, |v, cx| v.tab_area().read(cx).runner(tab).cloned())
            .expect("a runner view");
        view.read_with(cx, |v, _| v.model().clone())
    };
    let model = runner(cx);
    assert!(model.update(cx, |m, cx| m.start(cx)));
    wait_real(cx, |cx| asked(cx, &s));
    let rename = TreeOp::Rename {
        item: ip("users"),
        name: "people".into(),
        rename_file: true,
    };
    tell(cx, &s, Command::Tree(rename));
    assert_ne!(
        runner(cx).entity_id(),
        model.entity_id(),
        "a view on the new path"
    );
    assert!(model.read_with(cx, |m, _| matches!(m.state(), RunState::Cancelled)));
    assert!(!asked(cx, &s), "its question goes with it");
    assert_eq!(served(cx, &server), Vec::<String>::new());
}

#[gpui_kit::test]
fn closing_a_load_test_that_waits_for_consent_ends_it(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let col = suite(&server.uri());
    let s = started(cx, &col);
    let model = crate::load_view::load_tab(cx, &s);
    model.update(cx, |m, cx| {
        m.set_remote_hosts("api.example.com".into(), cx);
        assert!(m.start(TagFilter::default(), false, cx));
    });
    wait_real(cx, |cx| {
        model.read_with(cx, |m, _| matches!(m.state(), LoadState::Confirming))
    });
    close(cx, &s, Close::Collection);
    assert!(model.read_with(cx, |m, _| matches!(m.state(), LoadState::Idle)));
    settle_real(cx);
    assert_eq!(served(cx, &server), Vec::<String>::new());
}

#[gpui_kit::test]
fn a_request_renamed_and_moved_in_the_app_keeps_its_unsent_send(cx: &mut TestAppContext) {
    let (server, _col, s) = prompting(cx);
    let (tab, model) = asking_send(cx, &s);
    let editor = editor_of(cx, &s, tab);
    let rename = TreeOp::Rename {
        item: ip("a.yml"),
        name: "b".into(),
        rename_file: true,
    };
    tell(cx, &s, Command::Tree(rename));
    let mv = TreeOp::Move {
        item: ip("b.yml"),
        to: apinata_core::DropTarget::Inside(ip("users")),
    };
    tell(cx, &s, Command::Tree(mv));
    let kind =
        s.ws.read_with(cx, |w, _| w.tabs().get(tab).map(|e| e.kind.clone()));
    assert_eq!(kind, Some(TabKind::Request(ip("users/b.yml"))));
    assert_eq!(editor_of(cx, &s, tab).entity_id(), editor.entity_id());
    assert!(model.read_with(cx, |m, _| m.is_planning()));
    assert!(asked(cx, &s));
    replace_input(cx, s.win, None, "prompt-var-0", "A1");
    cx.update_window(s.win, |_, w, cx| w.click("prompt-vars-continue", cx))
        .unwrap();
    assert_eq!(finished(cx, &model).outcome, Outcome::Passed);
    assert_eq!(served(cx, &server), ["/A1"]);
}

/// A server that answers too late for the test, so whatever reached it stays in flight.
fn slow_suite(cx: &mut TestAppContext) -> (MockServer, tempfile::TempDir, Started) {
    http_ready(cx);
    let slow = ResponseTemplate::new(200).set_delay(Duration::from_secs(30));
    let server = mock_server(cx, slow);
    let col = suite(&server.uri());
    let s = started(cx, &col);
    (server, col, s)
}

#[gpui_kit::test]
fn closing_the_tab_of_a_send_in_flight_stores_no_cancelled_result(cx: &mut TestAppContext) {
    let (server, _col, s) = slow_suite(cx);
    let model = start_send(cx, &s);
    wait_real(cx, |cx| served(cx, &server).len() == 1);
    close(cx, &s, Close::Tab);
    settle_real(cx);
    assert!(
        model.read_with(cx, |m, _| m.is_sending() && !m.is_planning()),
        "a send in flight ends with its model, not by a cancel"
    );
    drop(model);
    frame(cx, s.win);
    settle_real(cx);
    assert_eq!(kept(cx, &s), 0);
}

#[gpui_kit::test]
fn closing_the_tab_of_a_run_in_flight_does_not_cancel_it(cx: &mut TestAppContext) {
    let (server, _col, s) = slow_suite(cx);
    let model = start_run(cx, &s);
    wait_real(cx, |cx| !served(cx, &server).is_empty());
    close(cx, &s, Close::Tab);
    settle_real(cx);
    assert!(model.read_with(cx, |m, _| matches!(m.state(), RunState::Running)));
    drop(model);
    frame(cx, s.win);
    settle_real(cx);
    assert_eq!(kept(cx, &s), 0);
}

/// The answer is the download's last wait, so only its check at the hand-over sees the drop.
#[gpui_kit::test]
fn a_download_whose_model_is_dropped_after_its_answer_sends_nothing(cx: &mut TestAppContext) {
    let (server, _col, s) = prompting(cx);
    let ws = s.ws.clone();
    let model = cx.new(|_| DownloadModel::new(ws));
    let path = s.files.path().join("saved.bin");
    assert!(model.update(cx, |m, cx| m.start(&s.root, ip("a.yml"), path, cx)));
    wait_real(cx, |cx| asked(cx, &s));
    replace_input(cx, s.win, None, "prompt-var-0", "A1");
    cx.update_window(s.win, |_, w, cx| w.click("prompt-vars-continue", cx))
        .unwrap();
    assert!(model.read_with(cx, |m, _| m.is_planning()));
    drop(model);
    settle_slowly(cx);
    settle_real(cx);
    assert_eq!(served(cx, &server), Vec::<String>::new());
}

/// The platform removes the window in a later task, so the close itself must end the send.
#[gpui_kit::test]
fn closing_a_window_without_a_team_cancels_its_unsent_send(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let col = suite(&server.uri());
    let s = started(cx, &col);
    let model = start_send(cx, &s);
    assert!(model.read_with(cx, |m, _| m.is_planning()));
    assert!(VisualTestContext::from_window(s.win, cx).simulate_close());
    assert!(is_cancelled(cx, &model));
    settle_real(cx);
    assert_eq!(served(cx, &server), Vec::<String>::new());
}

#[gpui_kit::test]
fn a_window_close_cancelled_at_the_save_prompt_keeps_an_unsent_send(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let col = suite(&server.uri());
    let s = started(cx, &col);
    tell(cx, &s, edit_url("b.yml", "http://x/9"));
    let model = start_send(cx, &s);
    assert!(!VisualTestContext::from_window(s.win, cx).simulate_close());
    assert!(model.read_with(cx, |m, _| m.is_planning()));
    assert!(confirm_open(cx));
    answer_confirm(cx, "confirm-cancel");
    assert_eq!(finished(cx, &model).outcome, Outcome::Passed);
    assert_eq!(served(cx, &server).len(), 1);
}

#[gpui_kit::test]
fn a_window_close_cancelled_at_the_stop_prompt_keeps_an_unsent_run(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let col = suite(&server.uri());
    let s = started(cx, &col);
    let model = start_run(cx, &s);
    assert!(!VisualTestContext::from_window(s.win, cx).simulate_close());
    assert!(model.read_with(cx, |m, _| matches!(m.state(), RunState::Planning)));
    assert!(confirm_open(cx));
    answer_confirm(cx, "confirm-cancel");
    wait_real(cx, |cx| model.read_with(cx, |m, _| !m.is_running()));
    assert_eq!(served(cx, &server).len(), 3);
}
