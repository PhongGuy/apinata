//! Closing a tab or its collection while a send, a run or a load test still plans drops the
//! model with its task, however far the planning got, so nothing is sent.

use crate::load_view::load_tab_and_runner;
use crate::support;

use std::path::Path;
use std::time::Duration;

use apinata_app::send_model::SendState;
use apinata_app::tab_area::CloseTab;
use apinata_core::TagFilter;
use gpui_kit::{AppContext as _, Entity, TestAppContext, WeakEntity};
use support::*;
use wiremock::{MockServer, ResponseTemplate};

pub(crate) fn suite(uri: &str) -> tempfile::TempDir {
    let files: Vec<(String, String)> = ["a", "b", "c"]
        .iter()
        .map(|name| {
            (
                format!("{name}.yml"),
                request(name, &format!("{uri}/{name}")),
            )
        })
        .collect();
    let mut tree = vec![("opencollection.yml", ROOT)];
    tree.extend(files.iter().map(|(p, t)| (p.as_str(), t.as_str())));
    write_tree(&tree)
}

#[derive(Clone, Copy)]
pub(crate) enum Close {
    Tab,
    Collection,
}

pub(crate) fn close(cx: &mut TestAppContext, s: &Started, how: Close) {
    match how {
        Close::Tab => {
            let area = s.shell.read_with(cx, |v, _| v.tab_area().clone());
            cx.update_window(s.win, |_, w, cx| {
                area.update(cx, |a, cx| a.close_tab(&CloseTab, w, cx));
            })
            .unwrap();
        }
        Close::Collection => s.ws.update(cx, |w, cx| w.close(&s.root, cx)),
    }
}

/// Starts work with `start`, closes `how` one scheduler step later each round, and checks each
/// time that the model is gone and the server was never reached, until the work gets past
/// `planning`.
fn close_at_every_step<M: 'static>(
    cx: &mut TestAppContext,
    how: Close,
    start: impl Fn(&mut TestAppContext, &Started) -> Entity<M>,
    planning: impl Fn(&M) -> bool,
) {
    http_ready(cx);
    let server: MockServer = mock_server(cx, ResponseTemplate::new(200));
    let col = suite(&server.uri());
    let s = started(cx, &col);
    let mut rounds = 0;
    loop {
        reopen(cx, &s, &s.root);
        let model = start(cx, &s);
        for _ in 0..rounds {
            cx.executor().tick();
        }
        if !model.read_with(cx, |m, _| planning(m)) {
            break;
        }
        close(cx, &s, how);
        let gone: WeakEntity<M> = model.downgrade();
        drop(model);
        frame(cx, s.win);
        cx.run_until_parked();
        // A request already handed to the network would reach the local server within this.
        std::thread::sleep(Duration::from_millis(30));
        cx.run_until_parked();
        assert!(gone.upgrade().is_none(), "round {rounds} kept the model");
        assert_eq!(served(cx, &server), Vec::<String>::new(), "round {rounds}");
        rounds += 1;
    }
    // The first round closes at once, so a single one would mean nothing was swept.
    assert!(rounds > 1, "only {rounds} round");
}

fn reopen(cx: &mut TestAppContext, s: &Started, root: &Path) {
    if s.ws.read_with(cx, |w, _| w.collections().is_empty()) {
        s.ws.update(cx, |w, cx| w.open(root.to_path_buf(), cx));
        cx.run_until_parked();
    }
}

pub(crate) fn start_send(
    cx: &mut TestAppContext,
    s: &Started,
) -> Entity<apinata_app::send_model::SendModel> {
    let tab = open_tab(cx, &s.ws, &s.root, "a.yml");
    frame(cx, s.win);
    let model = s.shell.read_with(cx, |v, cx| {
        let area = v.tab_area().read(cx);
        area.editor(tab).unwrap().read(cx).send_model().clone()
    });
    assert!(model.update(cx, |m, cx| m.send(&s.root, ip("a.yml"), cx)));
    model
}

fn sending(m: &apinata_app::send_model::SendModel) -> bool {
    matches!(m.state(), SendState::Sending) && m.elapsed().is_none()
}

pub(crate) fn start_run(
    cx: &mut TestAppContext,
    s: &Started,
) -> Entity<apinata_app::runner_model::RunnerModel> {
    let (_, model) = load_tab_and_runner(cx, s);
    assert!(model.update(cx, |m, cx| m.start(cx)));
    model
}

fn running(m: &apinata_app::runner_model::RunnerModel) -> bool {
    matches!(m.state(), apinata_app::runner_model::RunState::Planning)
}

fn start_load(cx: &mut TestAppContext, s: &Started) -> Entity<apinata_app::load_model::LoadModel> {
    let (model, _) = load_tab_and_runner(cx, s);
    assert!(model.update(cx, |m, cx| m.start(TagFilter::default(), false, cx)));
    model
}

fn loading(m: &apinata_app::load_model::LoadModel) -> bool {
    matches!(m.state(), apinata_app::load_model::LoadState::Planning)
}

#[gpui_kit::test]
fn closing_the_tab_of_a_planning_send_sends_nothing(cx: &mut TestAppContext) {
    close_at_every_step(cx, Close::Tab, start_send, sending);
}

#[gpui_kit::test]
fn closing_the_collection_of_a_planning_send_sends_nothing(cx: &mut TestAppContext) {
    close_at_every_step(cx, Close::Collection, start_send, sending);
}

#[gpui_kit::test]
fn closing_the_tab_of_a_planning_run_sends_nothing(cx: &mut TestAppContext) {
    close_at_every_step(cx, Close::Tab, start_run, running);
}

#[gpui_kit::test]
fn closing_the_collection_of_a_planning_run_sends_nothing(cx: &mut TestAppContext) {
    close_at_every_step(cx, Close::Collection, start_run, running);
}

#[gpui_kit::test]
fn closing_the_tab_of_a_planning_load_test_sends_nothing(cx: &mut TestAppContext) {
    close_at_every_step(cx, Close::Tab, start_load, loading);
}

#[gpui_kit::test]
fn closing_the_collection_of_a_planning_load_test_sends_nothing(cx: &mut TestAppContext) {
    close_at_every_step(cx, Close::Collection, start_load, loading);
}

/// Runs every queued step with a pause after each, as a busy machine would between two steps.
pub(crate) fn settle_slowly(cx: &mut TestAppContext) {
    while cx.executor().tick() {
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Closes with `how` after each number of steps while planning. `held` keeps the model until
/// every step ran, as a drawn frame's listeners do until the next draw; it must stop planning
/// in the close itself. Returns the rounds in which the server was reached.
fn slow_close_leaks<M: 'static>(
    cx: &mut TestAppContext,
    how: Close,
    held: bool,
    start: impl Fn(&mut TestAppContext, &Started) -> Entity<M>,
    planning: impl Fn(&M) -> bool,
) -> Vec<usize> {
    http_ready(cx);
    let server: MockServer = mock_server(cx, ResponseTemplate::new(200));
    let col = suite(&server.uri());
    let s = started(cx, &col);
    let (mut rounds, mut seen, mut leaks) = (0, 0, Vec::new());
    loop {
        reopen(cx, &s, &s.root);
        let model = start(cx, &s);
        for _ in 0..rounds {
            cx.executor().tick();
        }
        if !model.read_with(cx, |m, _| planning(m)) {
            break;
        }
        close(cx, &s, how);
        let kept = held.then(|| model.clone());
        drop(model);
        if let Some(model) = &kept {
            let still = model.read_with(cx, |m, _| planning(m));
            assert!(!still, "round {rounds} still plans after the close");
        }
        settle_slowly(cx);
        drop(kept);
        frame(cx, s.win);
        settle_slowly(cx);
        let now = served(cx, &server).len();
        if now > seen {
            leaks.push(rounds);
        }
        seen = now;
        rounds += 1;
    }
    assert!(rounds > 1, "only {rounds} round");
    leaks
}

fn start_download(
    cx: &mut TestAppContext,
    s: &Started,
) -> Entity<apinata_app::download_model::DownloadModel> {
    let tab = open_tab(cx, &s.ws, &s.root, "a.yml");
    frame(cx, s.win);
    let pane = editor_of(cx, s, tab).read_with(cx, |e, _| e.response().clone());
    let model = pane.read_with(cx, |p, _| p.download().clone());
    let path = s.files.path().join("saved.bin");
    assert!(model.update(cx, |m, cx| m.start(&s.root, ip("a.yml"), path, cx)));
    model
}

#[gpui_kit::test]
fn released_slow_close_of_the_tab_of_a_planning_send_sends_nothing(cx: &mut TestAppContext) {
    let leaks = slow_close_leaks(cx, Close::Tab, false, start_send, sending);
    assert_eq!(leaks, Vec::<usize>::new());
}

#[gpui_kit::test]
fn released_slow_close_of_the_collection_of_a_planning_send_sends_nothing(cx: &mut TestAppContext) {
    let leaks = slow_close_leaks(cx, Close::Collection, false, start_send, sending);
    assert_eq!(leaks, Vec::<usize>::new());
}

#[gpui_kit::test]
fn held_slow_close_of_the_tab_of_a_planning_send_sends_nothing(cx: &mut TestAppContext) {
    let leaks = slow_close_leaks(cx, Close::Tab, true, start_send, sending);
    assert_eq!(leaks, Vec::<usize>::new());
}

#[gpui_kit::test]
fn held_slow_close_of_the_collection_of_a_planning_send_sends_nothing(cx: &mut TestAppContext) {
    let leaks = slow_close_leaks(cx, Close::Collection, true, start_send, sending);
    assert_eq!(leaks, Vec::<usize>::new());
}

#[gpui_kit::test]
fn held_slow_close_of_the_tab_of_a_planning_run_sends_nothing(cx: &mut TestAppContext) {
    let leaks = slow_close_leaks(cx, Close::Tab, true, start_run, running);
    assert_eq!(leaks, Vec::<usize>::new());
}

#[gpui_kit::test]
fn held_slow_close_of_the_collection_of_a_planning_run_sends_nothing(cx: &mut TestAppContext) {
    let leaks = slow_close_leaks(cx, Close::Collection, true, start_run, running);
    assert_eq!(leaks, Vec::<usize>::new());
}

#[gpui_kit::test]
fn held_slow_close_of_the_tab_of_a_planning_load_test_sends_nothing(cx: &mut TestAppContext) {
    let leaks = slow_close_leaks(cx, Close::Tab, true, start_load, loading);
    assert_eq!(leaks, Vec::<usize>::new());
}

#[gpui_kit::test]
fn held_slow_close_of_the_collection_of_a_planning_load_test_sends_nothing(
    cx: &mut TestAppContext,
) {
    let leaks = slow_close_leaks(cx, Close::Collection, true, start_load, loading);
    assert_eq!(leaks, Vec::<usize>::new());
}

#[gpui_kit::test]
fn held_slow_close_of_the_tab_of_a_planning_download_sends_nothing(cx: &mut TestAppContext) {
    let leaks = slow_close_leaks(cx, Close::Tab, true, start_download, |m| m.is_planning());
    assert_eq!(leaks, Vec::<usize>::new());
}

/// No tab closes here, so only the send's own check at the hand-over can stop it.
#[gpui_kit::test]
fn a_planning_send_whose_model_is_dropped_sends_nothing(cx: &mut TestAppContext) {
    http_ready(cx);
    let server: MockServer = mock_server(cx, ResponseTemplate::new(200));
    let col = suite(&server.uri());
    let s = started(cx, &col);
    let (mut rounds, mut seen, mut leaks) = (0, 0, Vec::new());
    loop {
        let model = sender(cx, &s.ws);
        assert!(model.update(cx, |m, cx| m.send(&s.root, ip("a.yml"), cx)));
        for _ in 0..rounds {
            cx.executor().tick();
        }
        if !model.read_with(cx, |m, _| sending(m)) {
            break;
        }
        drop(model);
        settle_slowly(cx);
        let now = served(cx, &server).len();
        if now > seen {
            leaks.push(rounds);
        }
        seen = now;
        rounds += 1;
    }
    assert!(rounds > 1, "only {rounds} round");
    assert_eq!(leaks, Vec::<usize>::new());
}
