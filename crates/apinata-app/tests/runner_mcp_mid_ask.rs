//! A run whose before-connect script changes a stdio command line asks about the new line
//! mid-run, and spawns it only on a yes.

use std::sync::{Arc, Mutex};

use crate::support::*;

use crate::mcp_launch_connect::settle_real;
use crate::runner_mcp::{finished_rows, with_calls};
use crate::runner_mcp_consent::{PID, Run, answer, asked, pid, setup_files};
use apinata_app::mcp_launch::{CODE_WARNING, LaunchAnswer, LaunchRow, launch_rows};
use apinata_app::run_launch::RUN_ONCE;
use apinata_app::run_launch::{
    Approved, MID_ALWAYS, MID_DENY, MID_DETAIL, MID_ONCE, MidRunAsk, mid_answer_of, mid_run_ask,
    run_consent, run_mid_ask,
};
use apinata_app::runner_model::{MidAsks, RunnerModel, answer_mid_asks};
use apinata_core::{CancelHandle, Outcome};
use apinata_core::{Collection, ContextOptions, LaunchConsent, McpTarget, VarContext, prepare_mcp};
use gpui_kit::{AppContext as _, Entity, TestAppContext};

/// The resolved target of `dir/local.yml`.
fn local_target(dir: &std::path::Path) -> McpTarget {
    let c = Collection::open(dir).expect("opens");
    let file = (c.tree().requests().iter())
        .find(|r| r.path().ends_with("local.yml"))
        .unwrap()
        .clone();
    let ctx = VarContext::new(&c, ContextOptions::new()).unwrap();
    prepare_mcp(&file, &ctx, dir).expect("resolves")
}

#[test]
fn a_closed_channel_or_a_dropped_reply_answers_none() {
    let spot = tempfile::tempdir().unwrap();
    let col = stdio_collection(&spot.path().join("pid"), &[]);
    let target = local_target(col.path());
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let (tx, rx) = async_channel::unbounded::<MidRunAsk>();
        let ask = run_mid_ask(tx);
        let pending = ask(&target);
        let got = rx.recv().await.expect("the question is sent");
        assert_eq!(got.rows, launch_rows(target.launch().unwrap()));
        drop(got);
        assert!(pending.await.is_none(), "a dropped reply refuses");
        drop(rx);
        assert!(ask(&target).await.is_none(), "a closed channel refuses");
    });
}

#[test]
fn a_line_approved_mid_run_is_consented_and_the_question_defaults_to_no() {
    let spot = tempfile::tempdir().unwrap();
    let col = stdio_collection(&spot.path().join("pid"), &[]);
    let target = local_target(col.path());
    let approved: Approved = Arc::new(Mutex::new(Vec::new()));
    let consent = run_consent(Arc::clone(&approved), col.path().to_path_buf(), None);
    assert!(consent(&target).is_none());
    let line = LaunchConsent::for_collection(col.path(), &target).unwrap();
    approved.lock().unwrap().push(line);
    assert!(
        consent(&target).is_some(),
        "a yes given mid-run covers later connects"
    );

    let ids = |always| -> Vec<&'static str> {
        mid_run_ask(always, &[])
            .choices
            .iter()
            .map(|c| c.id)
            .collect()
    };
    assert_eq!(ids(true), [MID_ALWAYS, MID_ONCE, MID_DENY]);
    assert_eq!(ids(false), [MID_ONCE, MID_DENY]);
    let ask = mid_run_ask(true, &[]);
    assert_eq!((ask.default, ask.cancel), (2, 2));
    assert_eq!(mid_answer_of(&ask, 0), LaunchAnswer::Always);
    assert_eq!(mid_answer_of(&ask, 1), LaunchAnswer::Once);
    assert_eq!(mid_answer_of(&ask, 2), LaunchAnswer::Cancel);
    assert_eq!(mid_answer_of(&ask, 9), LaunchAnswer::Cancel);
}

/// `local.yml` runs the fixture with `X={{v}}` after a before-connect script setting `v` to
/// "b"; the data file's `rows` rows set `v` to "a", so the run question lists X=a.
fn scripted(cx: &mut TestAppContext, rows: usize) -> (Run, std::path::PathBuf) {
    let spot = tempfile::tempdir().unwrap();
    let item = format!(
        "{}runtime:\n  scripts:\n    - type: mcp:before-connect\n      code: \"bru.setVar('v', 'b')\"\n",
        with_calls(
            &stdio_item(&spot.path().join("pid"), &[("X", "{{v}}")]),
            &[PID]
        )
    );
    let data = spot.path().join("data.csv");
    std::fs::write(&data, format!("v\n{}", "a\n".repeat(rows))).unwrap();
    (setup_files(cx, spot, &[("local.yml", item)]), data)
}

/// Starts a run over `data` and answers nothing.
fn start_run(cx: &mut TestAppContext, r: &Run, data: std::path::PathBuf) -> Entity<RunnerModel> {
    start_with(cx, r, data, |_, _| {})
}

/// As `start_run`, with `set` applied to the runner before it starts.
fn start_with(
    cx: &mut TestAppContext,
    r: &Run,
    data: std::path::PathBuf,
    set: impl Fn(&mut TestAppContext, &Entity<RunnerModel>),
) -> Entity<RunnerModel> {
    let (ws, root) = (r.s.ws.clone(), r.s.root.clone());
    let m = cx.new(|_| RunnerModel::new(ws, root, ip("")));
    m.update(cx, |m, cx| m.set_data_file(Some(data), cx));
    set(cx, &m);
    assert!(m.update(cx, |m, cx| m.start(cx)));
    m
}

/// Lets the collection's scripts run; a Run is stored, so only a collection's first run asks.
fn answer_script_trust(cx: &mut TestAppContext, r: &Run) {
    wait_real(cx, |cx| {
        frame(cx, r.s.win);
        present(cx, r.s.win, "script-trust-run")
    });
    answer(cx, r, "script-trust-run");
}

/// Allows the lines the run question lists for this run.
fn answer_run_question(cx: &mut TestAppContext, r: &Run) {
    wait_real(cx, |cx| asked(cx, r));
    answer(cx, r, RUN_ONCE);
}

/// A collection's first run: scripts allowed, the listed line allowed for this run.
fn start_allowed(
    cx: &mut TestAppContext,
    r: &Run,
    data: std::path::PathBuf,
) -> Entity<RunnerModel> {
    let m = start_run(cx, r, data);
    answer_script_trust(cx, r);
    answer_run_question(cx, r);
    m
}

fn mid_asked(cx: &mut TestAppContext, r: &Run) -> bool {
    frame(cx, r.s.win);
    present(cx, r.s.win, MID_DENY)
}

// A second question in iteration two would block the run, so finishing is the proof.
#[gpui_kit::test]
fn a_changed_line_is_asked_mid_run_and_a_yes_covers_later_iterations(cx: &mut TestAppContext) {
    let (r, data) = scripted(cx, 2);
    let m = start_allowed(cx, &r, data);
    wait_real(cx, |cx| mid_asked(cx, &r));
    settle_real(cx);
    assert_eq!(pid(&r), None, "nothing spawns before the answer");
    answer(cx, &r, MID_ONCE);
    let rows = finished_rows(cx, &m);
    assert!(!rows.is_empty());
    assert!(rows.iter().all(|x| x.outcome == Outcome::Passed));
    assert!(!mid_asked(cx, &r));
    assert!(pid(&r).is_some());
}

#[gpui_kit::test]
fn escape_on_the_mid_run_question_refuses_the_changed_line(cx: &mut TestAppContext) {
    let (r, data) = scripted(cx, 1);
    let m = start_allowed(cx, &r, data);
    wait_real(cx, |cx| mid_asked(cx, &r));
    cx.simulate_keystrokes(r.s.win, "escape");
    let rows = finished_rows(cx, &m);
    assert_eq!(rows[0].outcome, Outcome::Errored);
    let text = (rows[0].error.as_ref())
        .map(ToString::to_string)
        .unwrap_or_default();
    assert!(
        text.ends_with("its before-connect script changed the command line"),
        "{text}"
    );
    assert_eq!(pid(&r), None);
}

#[gpui_kit::test]
fn cancelling_the_runner_during_the_mid_run_question_withdraws_it(cx: &mut TestAppContext) {
    let (r, data) = scripted(cx, 1);
    let m = start_allowed(cx, &r, data);
    wait_real(cx, |cx| mid_asked(cx, &r));
    m.update(cx, |m, cx| m.cancel(cx));
    wait_real(cx, |cx| {
        !mid_asked(cx, &r) && m.read_with(cx, |m, _| !m.is_running())
    });
    settle_real(cx);
    assert_eq!(pid(&r), None);
}

// End-to-end backup of the seam test below: the script sleeps, and the test sleeps without
// parking the foreground, so the question is usually queued but not yet opened at the cancel.
#[gpui_kit::test]
fn a_cancel_between_sending_and_opening_the_question_opens_nothing(cx: &mut TestAppContext) {
    let spot = tempfile::tempdir().unwrap();
    let item = format!(
        "{}runtime:\n  scripts:\n    - type: mcp:before-connect\n      code: \"await bru.sleep(200); bru.setVar('v', 'b')\"\n",
        with_calls(
            &stdio_item(&spot.path().join("pid"), &[("X", "{{v}}")]),
            &[PID]
        )
    );
    let data = spot.path().join("data.csv");
    std::fs::write(&data, "v\na\n").unwrap();
    let r = setup_files(cx, spot, &[("local.yml", item)]);
    let m = start_allowed(cx, &r, data);
    std::thread::sleep(std::time::Duration::from_secs(5));
    m.update(cx, |m, cx| m.cancel(cx));
    wait_real(cx, |cx| m.read_with(cx, |m, _| !m.is_running()));
    settle_real(cx);
    assert!(!mid_asked(cx, &r), "a stale question was left open");
    assert_eq!(pid(&r), None);
}

// Always stores only X=b. Both runs fork their variables, so run two starts at v=a again: the
// script question is not asked (the first Run stored its approval), the run question lists
// X=a (not stored), and X=b then connects through the stored line with no mid-run question.
#[gpui_kit::test]
fn always_on_the_mid_run_question_is_remembered_for_the_next_run(cx: &mut TestAppContext) {
    let (r, data) = scripted(cx, 1);
    let fork = |cx: &mut TestAppContext, m: &Entity<RunnerModel>| {
        m.update(cx, |m, cx| m.set_keep_variables(false, cx));
    };
    let m = start_with(cx, &r, data.clone(), fork);
    answer_script_trust(cx, &r);
    answer_run_question(cx, &r);
    wait_real(cx, |cx| mid_asked(cx, &r));
    answer(cx, &r, MID_ALWAYS);
    assert_eq!(finished_rows(cx, &m)[0].outcome, Outcome::Passed);
    let again = start_with(cx, &r, data, fork);
    answer_run_question(cx, &r);
    let rows = finished_rows(cx, &again);
    assert_eq!(rows[0].outcome, Outcome::Passed);
    assert!(!mid_asked(cx, &r));
    assert!(!present(cx, r.s.win, "script-trust-run"));
}

// The seam, driven directly: a question already queued when the run is cancelled is answered
// `None` and never opens.
#[gpui_kit::test]
fn a_question_queued_before_a_cancel_is_refused_and_never_opens(cx: &mut TestAppContext) {
    let r = crate::runner_mcp_consent::setup(cx, &[PID], &[]);
    let target = local_target(r._col.path());
    let (ws, root) = (r.s.ws.clone(), r.s.root.clone());
    let m = cx.new(|_| RunnerModel::new(ws, root.clone(), ip("")));
    let (tx, asks) = async_channel::unbounded::<MidRunAsk>();
    let (reply, mut answered) = tokio::sync::oneshot::channel();
    let rows = launch_rows(target.launch().unwrap());
    tx.try_send(MidRunAsk {
        target,
        rows,
        reply,
    })
    .unwrap();
    let cancel = CancelHandle::new();
    cancel.cancel();
    let approved: Approved = Arc::new(Mutex::new(Vec::new()));
    let job = MidAsks {
        window: Some(r.s.win),
        asks,
        approved: Arc::clone(&approved),
        root,
        trust: None,
        cancel,
        declined: Mutex::default(),
    };
    let _task = m.update(cx, |_, cx| {
        cx.spawn(async move |this, cx| answer_mid_asks(this, job, cx).await)
    });
    cx.run_until_parked();
    assert!(
        matches!(answered.try_recv(), Ok(None)),
        "a cancelled run's question is refused"
    );
    assert!(!mid_asked(cx, &r), "no dialog opened");
    assert!(approved.lock().unwrap().is_empty());
    drop(tx);
}

#[test]
fn the_mid_run_question_explains_the_line_without_blaming_this_requests_script() {
    assert!(MID_DETAIL.starts_with("This command line was built during the run"));
    assert!(!MID_DETAIL.contains("This request's"));
    let detail = mid_run_ask(false, &[]).detail.expect("detail").to_string();
    assert_eq!(detail, MID_DETAIL);
}

// Each iteration's script builds X=b again; a second question would block the run, so
// finishing is the proof that Don't start it covered the later iterations.
#[gpui_kit::test]
fn a_declined_line_is_not_asked_again_in_later_iterations(cx: &mut TestAppContext) {
    let (r, data) = scripted(cx, 3);
    let m = start_allowed(cx, &r, data);
    wait_real(cx, |cx| mid_asked(cx, &r));
    answer(cx, &r, MID_DENY);
    let rows = finished_rows(cx, &m);
    assert_eq!(rows.len(), 3);
    for row in &rows {
        assert_eq!(row.outcome, Outcome::Errored);
        let text = (row.error.as_ref())
            .map(ToString::to_string)
            .unwrap_or_default();
        assert!(text.contains("has not been approved to run"), "{text}");
    }
    assert!(!mid_asked(cx, &r));
    assert_eq!(pid(&r), None);
}

#[test]
fn a_warned_mid_run_ask_styles_its_allows_as_danger() {
    let mut row = LaunchRow::new("Env LD_PRELOAD", "****", Some("secret"));
    row.warning = Some(CODE_WARNING.to_owned());
    let ask = mid_run_ask(true, std::slice::from_ref(&row));
    let danger: Vec<(&str, bool)> = ask.choices.iter().map(|c| (c.id, c.danger)).collect();
    assert_eq!(
        danger,
        [(MID_ALWAYS, true), (MID_ONCE, true), (MID_DENY, false)]
    );
    assert_eq!((ask.default, ask.cancel), (2, 2));
    assert!(mid_run_ask(false, &[]).choices.iter().all(|c| !c.danger));
}
