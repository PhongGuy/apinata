//! What a send and a run show on the way to their first event, redraw by redraw. Work moved off
//! the main thread must add no redraw and no state of its own.

use crate::support;

use std::cell::RefCell;
use std::rc::Rc;

use apinata_app::last_response::{KeptSend, ResponseStore, StoreOp, enqueue, install};
use apinata_app::runner_model::{RowState, RunState, RunnerModel};
use apinata_app::send_model::{SendModel, SendState};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{App, AppContext as _, Entity, TestAppContext};
use support::*;
use wiremock::ResponseTemplate;

type Seen = Rc<RefCell<Vec<String>>>;

/// Every redraw `model` asks for from now on, as `look` words the model at that moment.
fn redraws<M: 'static>(
    cx: &mut TestAppContext,
    model: &Entity<M>,
    look: impl Fn(&M, &App) -> String + 'static,
) -> Seen {
    let seen = Seen::default();
    let log = Rc::clone(&seen);
    cx.update(|cx| {
        cx.observe(model, move |m, cx| {
            log.borrow_mut().push(look(m.read(cx), cx));
        })
        .detach();
    });
    seen
}

/// `seen` with each run of equal entries cut to one: how many events share a redraw depends on
/// the network, their order does not.
fn distinct(seen: &Seen) -> Vec<String> {
    let mut states = seen.borrow().clone();
    states.dedup();
    states
}

fn send_look(m: &SendModel) -> String {
    let state = match m.state() {
        SendState::Idle => "idle",
        SendState::Sending => "sending",
        SendState::Streaming => "streaming",
        SendState::Cancelled => "cancelled",
        SendState::Failed(_) => "failed",
        SendState::Done(_) => "done",
    };
    let timer = if m.elapsed().is_some() { ", timed" } else { "" };
    let waiting = if m.is_waiting() { ", waiting" } else { "" };
    format!("{state}{timer}{waiting}")
}

fn run_look(m: &RunnerModel) -> String {
    let done = |s: &RowState| matches!(s, RowState::Done(_));
    let rows = m.rows();
    let rows = format!(
        "{}/{}",
        rows.iter().filter(|r| done(&r.state)).count(),
        rows.len()
    );
    let state = match m.state() {
        RunState::Idle => "idle",
        RunState::Planning => "planning",
        RunState::Running => "running",
        RunState::Finished(_) => "finished",
        RunState::Cancelled => "cancelled",
        RunState::Failed(_) => "failed",
    };
    let waiting = if m.is_waiting() { ", waiting" } else { "" };
    format!("{state} {rows}{waiting}")
}

#[gpui_kit::test]
fn a_send_that_asks_nothing_redraws_twice_before_its_first_event(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200).set_body_string("hello"));
    let col = collection_for(&server.uri(), "");
    let (state, ws, root) = open_dir(cx, &col);
    let store = ResponseStore::new(state.path().join("responses"));
    cx.update(|cx| install(store, cx));
    let model = sender(cx, &ws);

    // Asked in the redraw that shows the result, the queue already holds the send's save.
    let (reply, history) = async_channel::unbounded::<Vec<KeptSend>>();
    let at = root.clone();
    let seen = redraws(cx, &model, move |m, cx| {
        if matches!(m.state(), SendState::Done(_)) {
            let (root, reply) = (at.clone(), reply.clone());
            let item = ip("a.yml");
            enqueue(StoreOp::History { root, item, reply }, cx);
        }
        send_look(m)
    });

    assert!(model.update(cx, |m, cx| m.send(&root, ip("a.yml"), cx)));
    finished(cx, &model);
    assert_eq!(seen.borrow()[..2], ["sending", "sending, timed"]);
    let mut states = distinct(&seen);
    // The whole body can arrive with its headers, and then nothing streams.
    states.retain(|s| s != "streaming, timed");
    assert_eq!(states, ["sending", "sending, timed", "done"]);
    let kept = history.try_recv().expect("the store answered");
    assert_eq!(kept.len(), 1, "the save was queued with the result");
}

#[gpui_kit::test]
fn a_run_that_asks_nothing_redraws_twice_before_its_first_event(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let url = server.uri();
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", &format!("{url}/a"))),
        ("b.yml", &request("b", &format!("{url}/b"))),
    ]);
    let (_state, ws, root) = open_dir(cx, &col);
    let model = cx.new(|_| RunnerModel::new(ws, root, ip("")));
    let seen = redraws(cx, &model, |m, _| run_look(m));
    assert!(model.update(cx, |m, cx| m.start(cx)));
    wait_real(cx, |cx| model.read_with(cx, |m, _| !m.is_running()));
    assert_eq!(seen.borrow()[..2], ["planning 0/0", "running 0/2"]);
    assert_eq!(
        distinct(&seen),
        [
            "planning 0/0",
            "running 0/2",
            "running 1/2",
            "running 2/2",
            "finished 2/2"
        ]
    );
}

#[gpui_kit::test]
fn a_run_stops_waiting_once_its_question_is_answered(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let script = "runtime:\n  scripts:\n    - type: before-request\n      code: \"req.setHeader('x-ran', 'yes')\"\n";
    let col = collection_for(&server.uri(), script);
    let s = started(cx, &col);
    let (ws, root) = (s.ws.clone(), s.root.clone());
    let model = cx.new(|_| RunnerModel::new(ws, root, ip("")));
    let seen = redraws(cx, &model, |m, _| run_look(m));
    assert!(model.update(cx, |m, cx| m.start(cx)));
    wait_real(cx, |cx| {
        frame(cx, s.win);
        present(cx, s.win, "script-trust-run")
    });
    cx.update_window(s.win, |_, w, cx| w.click("script-trust-run", cx))
        .unwrap();
    wait_real(cx, |cx| model.read_with(cx, |m, _| !m.is_running()));
    assert_eq!(
        distinct(&seen),
        [
            "planning 0/0",
            "planning 0/0, waiting",
            "planning 0/0",
            "running 0/1",
            "running 1/1",
            "finished 1/1"
        ]
    );
}
