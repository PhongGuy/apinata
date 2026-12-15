//! A run with stdio MCP items asks once before it starts and spawns only what was allowed.

use crate::mcp_launch_connect::{launch_summary, settle_real};
use crate::runner_mcp::{SUM, finished_rows, with_calls};
use crate::support::*;

use apinata_app::run_launch::{MID_DENY, RUN_ALWAYS, RUN_CANCEL, RUN_ONCE, RUN_WITHOUT};
use apinata_app::runner_model::{RunState, RunnerModel};
use apinata_core::Outcome;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Entity, TestAppContext};

pub const PID: (&str, &str, &str) = ("pid", "pid", "{}");

pub struct Run {
    pub spot: tempfile::TempDir,
    pub _col: tempfile::TempDir,
    pub s: Started,
}

/// The app over a collection whose `files` are written after `opencollection.yml`.
pub fn setup_files(
    cx: &mut TestAppContext,
    spot: tempfile::TempDir,
    files: &[(&str, String)],
) -> Run {
    http_ready(cx);
    let mut all: Vec<(&str, &str)> = vec![("opencollection.yml", ROOT)];
    all.extend(files.iter().map(|(f, y)| (*f, y.as_str())));
    let col = write_tree(&all);
    let s = started(cx, &col);
    Run { spot, _col: col, s }
}

/// The stdio fixture as `local.yml`, with `calls` and `extra` env rows; its marker is `spot/pid`.
pub fn setup(cx: &mut TestAppContext, calls: &[(&str, &str, &str)], extra: &[(&str, &str)]) -> Run {
    let spot = tempfile::tempdir().unwrap();
    let item = with_calls(&stdio_item(&spot.path().join("pid"), extra), calls);
    setup_files(cx, spot, &[("local.yml", item)])
}

/// A runner over the whole collection, with `delay_ms` set before it starts.
pub fn start(cx: &mut TestAppContext, r: &Run, delay_ms: u64) -> Entity<RunnerModel> {
    let (ws, root) = (r.s.ws.clone(), r.s.root.clone());
    let m = cx.new(|_| RunnerModel::new(ws, root, ip("")));
    m.update(cx, |m, cx| m.set_delay_ms(delay_ms, cx));
    assert!(m.update(cx, |m, cx| m.start(cx)));
    m
}

pub fn asked(cx: &mut TestAppContext, r: &Run) -> bool {
    frame(cx, r.s.win);
    present(cx, r.s.win, RUN_CANCEL)
}

pub fn answer(cx: &mut TestAppContext, r: &Run, id: &'static str) {
    frame(cx, r.s.win);
    cx.update_window(r.s.win, |_, w, cx| w.click(id, cx))
        .unwrap();
    cx.run_until_parked();
}

pub fn pid(r: &Run) -> Option<u32> {
    marker_pid(&r.spot.path().join("pid"))
}

#[gpui_kit::test]
fn nothing_spawns_before_the_answer_and_allow_runs_every_call(cx: &mut TestAppContext) {
    let r = setup(cx, &[PID, SUM], &[]);
    let m = start(cx, &r, 0);
    wait_real(cx, |cx| asked(cx, &r));
    settle_real(cx);
    assert_eq!(pid(&r), None);
    answer(cx, &r, RUN_ONCE);
    let rows = finished_rows(cx, &m);
    assert_eq!(
        rows.iter().map(|x| x.outcome).collect::<Vec<_>>(),
        [Outcome::Passed, Outcome::Passed]
    );
    assert!(pid(&r).is_some());
}

#[gpui_kit::test]
fn cancel_run_starts_nothing(cx: &mut TestAppContext) {
    let r = setup(cx, &[PID], &[]);
    let m = start(cx, &r, 0);
    wait_real(cx, |cx| asked(cx, &r));
    answer(cx, &r, RUN_CANCEL);
    wait_real(cx, |cx| m.read_with(cx, |m, _| !m.is_running()));
    assert!(
        m.read_with(cx, |m, _| matches!(m.state(), RunState::Cancelled)
            && m.rows().is_empty())
    );
    settle_real(cx);
    assert_eq!(pid(&r), None);
}

#[gpui_kit::test]
fn cancelling_the_runner_while_asking_withdraws_the_question(cx: &mut TestAppContext) {
    let r = setup(cx, &[PID], &[]);
    let m = start(cx, &r, 0);
    wait_real(cx, |cx| asked(cx, &r));
    m.update(cx, |m, cx| m.cancel(cx));
    wait_real(cx, |cx| {
        !asked(cx, &r) && m.read_with(cx, |m, _| !m.is_running())
    });
    assert!(m.read_with(cx, |m, _| matches!(m.state(), RunState::Cancelled)));
    settle_real(cx);
    assert_eq!(pid(&r), None);
}

#[gpui_kit::test]
fn run_without_them_skips_the_item_with_its_reason(cx: &mut TestAppContext) {
    let r = setup(cx, &[PID], &[]);
    let m = start(cx, &r, 0);
    wait_real(cx, |cx| asked(cx, &r));
    answer(cx, &r, RUN_WITHOUT);
    wait_real(cx, |cx| m.read_with(cx, |m, _| !m.is_running()));
    assert_eq!(
        m.read_with(cx, |m, _| m.skipped().to_vec()),
        ["Local (MCP) was skipped: it runs a local command you did not allow"]
    );
    assert_eq!(pid(&r), None);
}

#[gpui_kit::test]
fn always_is_remembered_so_the_next_run_does_not_ask(cx: &mut TestAppContext) {
    let r = setup(cx, &[PID], &[]);
    let m = start(cx, &r, 0);
    wait_real(cx, |cx| asked(cx, &r));
    answer(cx, &r, RUN_ALWAYS);
    finished_rows(cx, &m);
    let again = start(cx, &r, 0);
    let rows = finished_rows(cx, &again);
    assert!(!asked(cx, &r));
    assert_eq!(rows[0].outcome, Outcome::Passed);
}

#[gpui_kit::test]
fn rerun_failed_asks_again(cx: &mut TestAppContext) {
    let r = setup(cx, &[("x", "nope", "{}")], &[]);
    let m = start(cx, &r, 0);
    wait_real(cx, |cx| asked(cx, &r));
    answer(cx, &r, RUN_ONCE);
    finished_rows(cx, &m);
    assert!(m.update(cx, |m, cx| m.rerun_failed(cx)));
    wait_real(cx, |cx| asked(cx, &r));
    answer(cx, &r, RUN_CANCEL);
}

// The plan holds each file as it was planned, so a mid-run change reaches a launch only
// through a variable. Local's script moves `v` from "a" to "b" after the answer, so Second's
// X=b line is asked about mid-run; a no refuses it and nothing spawns.
#[gpui_kit::test]
fn a_line_changed_after_the_answer_is_asked_and_a_no_spawns_nothing(cx: &mut TestAppContext) {
    let spot = tempfile::tempdir().unwrap();
    let local = format!(
        "{}runtime:\n  scripts:\n    - type: after-response\n      code: \"bru.setVar('v', 'b')\"\n",
        with_calls(&stdio_item(&spot.path().join("pid"), &[]), &[PID])
    );
    let second = with_calls(
        &stdio_item(&spot.path().join("pid2"), &[("X", "{{v}}")]),
        &[PID],
    )
    .replace(
        "name: Local\n  type: mcp\n  seq: 1",
        "name: Second\n  type: mcp\n  seq: 2",
    );
    let data = spot.path().join("data.csv");
    std::fs::write(&data, "v\na\n").unwrap();
    let r = setup_files(cx, spot, &[("local.yml", local), ("second.yml", second)]);
    let (ws, root) = (r.s.ws.clone(), r.s.root.clone());
    let m = cx.new(|_| RunnerModel::new(ws, root, ip("")));
    m.update(cx, |m, cx| m.set_data_file(Some(data), cx));
    assert!(m.update(cx, |m, cx| m.start(cx)));
    wait_real(cx, |cx| {
        frame(cx, r.s.win);
        present(cx, r.s.win, "script-trust-run")
    });
    answer(cx, &r, "script-trust-run");
    wait_real(cx, |cx| asked(cx, &r));
    answer(cx, &r, RUN_ONCE);
    wait_real(cx, |cx| {
        frame(cx, r.s.win);
        present(cx, r.s.win, MID_DENY)
    });
    assert_eq!(
        marker_pid(&r.spot.path().join("pid2")),
        None,
        "nothing spawns before the answer"
    );
    answer(cx, &r, MID_DENY);
    let rows = finished_rows(cx, &m);
    assert_eq!(
        rows.iter().map(|x| x.outcome).collect::<Vec<_>>(),
        [Outcome::Passed, Outcome::Errored]
    );
    let text = rows[1]
        .error
        .as_ref()
        .map(ToString::to_string)
        .unwrap_or_default();
    assert!(text.contains("has not been approved to run"), "{text}");
    assert_eq!(marker_pid(&r.spot.path().join("pid2")), None);
}

#[cfg(target_os = "linux")]
#[gpui_kit::test]
fn kill_all_ends_a_run_child_mid_run(cx: &mut TestAppContext) {
    let r = setup(cx, &[PID, PID], &[(STDIO_HOLD, "1")]);
    let m = start(cx, &r, 20_000);
    wait_real(cx, |cx| asked(cx, &r));
    answer(cx, &r, RUN_ONCE);
    wait_real(cx, |_| pid(&r).is_some());
    let child = pid(&r).unwrap();
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| {
            m.rows()
                .first()
                .is_some_and(|x| matches!(x.state, apinata_app::runner_model::RowState::Done(_)))
        })
    });
    assert_eq!(cx.update(apinata_app::mcp_launches::kill_all), 1);
    assert!(pid_gone(child), "{child} outlived kill_all");
    m.update(cx, |m, cx| m.cancel(cx));
}

const PRELOAD_ENV: &str = "APINATA_QA_PRELOAD=/nonexistent/apinata-1475.so\n";
const PRELOAD_ROW: (&str, &str) = ("LD_PRELOAD", "{{process.env.APINATA_QA_PRELOAD}}");

fn warnings(cx: &mut TestAppContext, r: &Run) -> usize {
    (0..32usize)
        .filter(|ix| present(cx, r.s.win, ("mcp-launch-warning", *ix)))
        .count()
}

#[gpui_kit::test]
fn a_hidden_preload_warns_in_the_run_question_and_cancel_starts_nothing(cx: &mut TestAppContext) {
    let spot = tempfile::tempdir().unwrap();
    let item = with_calls(
        &stdio_item(&spot.path().join("pid"), &[PRELOAD_ROW]),
        &[PID],
    );
    let r = setup_files(
        cx,
        spot,
        &[("local.yml", item), (".env", PRELOAD_ENV.to_owned())],
    );
    let m = start(cx, &r, 0);
    wait_real(cx, |cx| asked(cx, &r));
    assert_eq!(warnings(cx, &r), 1);
    assert_eq!(
        launch_summary(cx, r.s.win).as_deref(),
        Some("A hidden value makes the program load or run code: LD_PRELOAD")
    );
    answer(cx, &r, RUN_CANCEL);
    wait_real(cx, |cx| m.read_with(cx, |m, _| !m.is_running()));
    settle_real(cx);
    assert_eq!(pid(&r), None);
}

// `v` is set only by local.yml's after-response script, so second.yml's line is unknown before
// the run and is asked mid-run.
#[gpui_kit::test]
fn a_hidden_preload_warns_in_the_mid_run_question_and_dont_start_it_spawns_nothing(
    cx: &mut TestAppContext,
) {
    let spot = tempfile::tempdir().unwrap();
    let local = format!(
        "{}runtime:\n  scripts:\n    - type: after-response\n      code: \"bru.setVar('v', 'b')\"\n",
        with_calls(&stdio_item(&spot.path().join("pid"), &[]), &[PID])
    );
    let second = with_calls(
        &stdio_item(&spot.path().join("pid2"), &[("X", "{{v}}"), PRELOAD_ROW]),
        &[PID],
    )
    .replace(
        "name: Local\n  type: mcp\n  seq: 1",
        "name: Second\n  type: mcp\n  seq: 2",
    );
    let r = setup_files(
        cx,
        spot,
        &[
            ("local.yml", local),
            ("second.yml", second),
            (".env", PRELOAD_ENV.to_owned()),
        ],
    );
    let m = start(cx, &r, 0);
    wait_real(cx, |cx| {
        frame(cx, r.s.win);
        present(cx, r.s.win, "script-trust-run")
    });
    answer(cx, &r, "script-trust-run");
    wait_real(cx, |cx| asked(cx, &r));
    assert_eq!(warnings(cx, &r), 0, "only local.yml's plain line is listed");
    assert_eq!(launch_summary(cx, r.s.win), None);
    answer(cx, &r, RUN_ONCE);
    wait_real(cx, |cx| {
        frame(cx, r.s.win);
        present(cx, r.s.win, MID_DENY)
    });
    assert_eq!(warnings(cx, &r), 1);
    assert_eq!(
        launch_summary(cx, r.s.win).as_deref(),
        Some("A hidden value makes the program load or run code: LD_PRELOAD")
    );
    answer(cx, &r, MID_DENY);
    let rows = finished_rows(cx, &m);
    assert_eq!(
        rows.iter().map(|x| x.outcome).collect::<Vec<_>>(),
        [Outcome::Passed, Outcome::Errored]
    );
    assert_eq!(marker_pid(&r.spot.path().join("pid2")), None);
}
