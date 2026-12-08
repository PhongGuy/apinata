//! Connecting a stdio item: the consent question, its answers, and refusals that spawn nothing.

use crate::support::*;

use apinata_app::mcp_launch::{ALWAYS, CANCEL, ONCE};
use apinata_app::mcp_model::{McpModel, McpPhase, badge};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Entity, TestAppContext};
use tempfile::TempDir;

pub struct Local {
    pub spot: TempDir,
    pub _col: TempDir,
    pub s: Started,
    pub model: Entity<McpModel>,
}

impl Local {
    pub fn marker(&self) -> std::path::PathBuf {
        self.spot.path().join("pid")
    }
}

/// The app started over a collection holding the stdio fixture, with a model for it.
pub fn local(cx: &mut TestAppContext, prepare: impl FnOnce(&apinata_app::persist::Paths)) -> Local {
    http_ready(cx);
    let spot = tempfile::tempdir().unwrap();
    let col = stdio_collection(&spot.path().join("pid"), &[]);
    let s = started_with(cx, &col, prepare);
    let ws = s.ws.clone();
    let model = cx.new(|_| McpModel::new(ws));
    Local {
        spot,
        _col: col,
        s,
        model,
    }
}

pub fn phase(cx: &mut TestAppContext, m: &Entity<McpModel>) -> McpPhase {
    m.read_with(cx, |m, _| m.phase().clone())
}

pub fn connect(cx: &mut TestAppContext, l: &Local) {
    let root = l.s.root.clone();
    assert!(
        l.model
            .update(cx, |m, cx| m.connect(&root, ip("local.yml"), cx)),
        "a connect starts"
    );
}

pub fn asked(cx: &mut TestAppContext, l: &Local) -> bool {
    frame(cx, l.s.win);
    present(cx, l.s.win, CANCEL)
}

pub fn answer(cx: &mut TestAppContext, l: &Local, id: &'static str) {
    frame(cx, l.s.win);
    cx.update_window(l.s.win, |_, w, cx| w.click(id, cx))
        .unwrap();
    cx.run_until_parked();
}

pub fn wait_open(cx: &mut TestAppContext, l: &Local) {
    wait_real(cx, |cx| {
        phase(cx, &l.model) == McpPhase::Open && l.model.read_with(cx, |m, _| !m.tools().is_empty())
    });
}

/// Approves with Always and waits for the session to open.
pub fn open_always(cx: &mut TestAppContext, l: &Local) {
    connect(cx, l);
    wait_real(cx, |cx| asked(cx, l));
    answer(cx, l, ALWAYS);
    wait_open(cx, l);
}

/// Gives a stray spawn time to show itself.
pub fn settle_real(cx: &mut TestAppContext) {
    for _ in 0..30 {
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[gpui_kit::test]
fn asking_waits_and_dont_run_spawns_nothing(cx: &mut TestAppContext) {
    let l = local(cx, |_| {});
    connect(cx, &l);
    wait_real(cx, |cx| asked(cx, &l));
    assert_eq!(phase(cx, &l.model), McpPhase::Approving);
    assert_eq!(badge(&McpPhase::Approving, None), "Waiting for approval");
    assert!(present(cx, l.s.win, "mcp-launch-rows"));
    answer(cx, &l, CANCEL);
    settle_real(cx);
    assert_eq!(phase(cx, &l.model), McpPhase::Idle);
    assert!(!l.marker().exists(), "a declined command ran");
}

#[gpui_kit::test]
fn enter_answers_dont_run(cx: &mut TestAppContext) {
    let l = local(cx, |_| {});
    connect(cx, &l);
    wait_real(cx, |cx| asked(cx, &l));
    cx.simulate_keystrokes(l.s.win, "enter");
    settle_real(cx);
    assert_eq!(phase(cx, &l.model), McpPhase::Idle);
    assert!(!l.marker().exists());
}

#[gpui_kit::test]
fn allow_once_connects_and_the_next_connect_asks_again(cx: &mut TestAppContext) {
    let l = local(cx, |_| {});
    connect(cx, &l);
    wait_real(cx, |cx| asked(cx, &l));
    answer(cx, &l, ONCE);
    wait_open(cx, &l);
    assert!(marker_pid(&l.marker()).is_some());
    assert!(l.model.read_with(cx, |m, _| m.notice().is_none()));
    l.model.update(cx, |m, cx| m.disconnect(cx));
    wait_real(cx, |cx| phase(cx, &l.model) == McpPhase::Closed);
    connect(cx, &l);
    wait_real(cx, |cx| asked(cx, &l));
    answer(cx, &l, CANCEL);
}

#[gpui_kit::test]
fn always_is_remembered_and_the_next_connect_asks_nothing(cx: &mut TestAppContext) {
    let l = local(cx, |_| {});
    open_always(cx, &l);
    l.model.update(cx, |m, cx| m.disconnect(cx));
    wait_real(cx, |cx| phase(cx, &l.model) == McpPhase::Closed);
    connect(cx, &l);
    let mut asked_again = false;
    wait_real(cx, |cx| {
        asked_again |= asked(cx, &l);
        phase(cx, &l.model) == McpPhase::Open
    });
    assert!(!asked_again, "an always-approved command asked again");
    let text = std::fs::read_to_string(l.s.files.path().join("script-trust.json")).unwrap();
    assert!(text.contains("approved_launches"), "{text}");
}

#[gpui_kit::test]
fn no_window_refuses_and_spawns_nothing(cx: &mut TestAppContext) {
    http_ready(cx);
    let spot = tempfile::tempdir().unwrap();
    let marker = spot.path().join("pid");
    let col = stdio_collection(&marker, &[]);
    let (_state, ws, root) = open_dir(cx, &col);
    let model = cx.new(|_| McpModel::new(ws.clone()));
    model.update(cx, |m, cx| m.connect(&root, ip("local.yml"), cx));
    wait_real(cx, |cx| matches!(phase(cx, &model), McpPhase::Failed(_)));
    assert_eq!(
        phase(cx, &model),
        McpPhase::Failed("Connect needs approval in a window".into())
    );
    settle_real(cx);
    assert!(!marker.exists());
}

#[gpui_kit::test]
fn an_unreadable_trust_file_still_asks_and_always_runs_once(cx: &mut TestAppContext) {
    let l = local(cx, |paths| {
        std::fs::write(&paths.script_trust, "{not json").unwrap()
    });
    connect(cx, &l);
    wait_real(cx, |cx| asked(cx, &l));
    answer(cx, &l, ALWAYS);
    wait_open(cx, &l);
    let notice = l.model.read_with(cx, |m, _| m.notice().map(str::to_owned));
    assert!(
        notice
            .as_deref()
            .is_some_and(|n| n.contains("could not be remembered")),
        "{notice:?}"
    );
    let trust = l.s.files.path().join("script-trust.json");
    assert_eq!(std::fs::read_to_string(trust).unwrap(), "{not json");
}

#[gpui_kit::test]
fn disconnect_while_asking_closes_the_question_and_spawns_nothing(cx: &mut TestAppContext) {
    let l = local(cx, |_| {});
    connect(cx, &l);
    wait_real(cx, |cx| asked(cx, &l));
    l.model.update(cx, |m, cx| m.disconnect(cx));
    assert_eq!(phase(cx, &l.model), McpPhase::Idle);
    settle_real(cx);
    assert!(!asked(cx, &l), "the question stayed open");
    assert!(!l.marker().exists());
}
