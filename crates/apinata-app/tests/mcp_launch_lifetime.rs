//! What happens to a stdio session over its life: edits, forgetting approvals, tab close and quit.

use crate::mcp_launch_connect::{answer, asked, connect, local, open_always, phase};
use crate::support::Opened as _;
use crate::support::*;

use apinata_app::command::{Command, Edit, Target};
use apinata_app::mcp_launch::CANCEL;
use apinata_app::mcp_model::McpPhase;
use gpui_kit::TestAppContext;

use apinata_app::mcp_launch::ALWAYS;
use apinata_app::script_settings::ScriptSettingsView;
use apinata_app::tabs::TabId;
use gpui_kit::AppContext as _;
use gpui_kit::test::TestWindowExt as _;

#[gpui_kit::test]
fn a_changed_env_asks_again_while_the_running_session_stays_open(cx: &mut TestAppContext) {
    let l = local(cx, |_| {});
    open_always(cx, &l);
    let pid = marker_pid(&l.marker()).expect("started");
    let mut env = ws_snap(cx, &l.s.ws, &l.s.root).content.requests[&ip("local.yml")]
        .mcp
        .clone()
        .expect("mcp view")
        .env;
    env.push(apinata_core::KeyValue::new("EXTRA", "1"));
    let edit = Command::Edit {
        target: Target::Request(ip("local.yml")),
        edit: Edit::McpEnv(env),
    };
    l.s.ws.update(cx, |w, cx| w.send(&l.s.root, edit, cx));
    cx.run_until_parked();
    assert_eq!(phase(cx, &l.model), McpPhase::Open);
    #[cfg(target_os = "linux")]
    assert!(pid_alive(pid), "an edit killed the running child");
    #[cfg(not(target_os = "linux"))]
    let _ = pid;
    l.model.update(cx, |m, cx| m.disconnect(cx));
    wait_real(cx, |cx| phase(cx, &l.model) == McpPhase::Closed);
    connect(cx, &l);
    wait_real(cx, |cx| asked(cx, &l));
    answer(cx, &l, CANCEL);
}

fn forget(cx: &mut TestAppContext, l: &crate::mcp_launch_connect::Local, root: &std::path::Path) {
    let trust = l.s.files.path().join("script-trust.json");
    let view = cx.new(|cx| ScriptSettingsView::new(trust, root.to_path_buf(), cx));
    view.update(cx, |v, cx| v.forget_launches(cx));
    cx.run_until_parked();
}

#[gpui_kit::test]
fn forgetting_closes_the_live_session_and_the_next_connect_asks(cx: &mut TestAppContext) {
    let l = local(cx, |_| {});
    open_always(cx, &l);
    let pid = marker_pid(&l.marker()).expect("started");
    let root = l.s.root.clone();
    forget(cx, &l, &root);
    wait_real(cx, |cx| {
        matches!(phase(cx, &l.model), McpPhase::Closed | McpPhase::Idle)
    });
    #[cfg(target_os = "linux")]
    assert!(pid_gone(pid), "{pid} outlived the forget");
    #[cfg(not(target_os = "linux"))]
    let _ = pid;
    connect(cx, &l);
    wait_real(cx, |cx| asked(cx, &l));
    answer(cx, &l, CANCEL);
}

#[gpui_kit::test]
fn forgetting_another_collection_leaves_the_session_open(cx: &mut TestAppContext) {
    let l = local(cx, |_| {});
    open_always(cx, &l);
    let other = tempfile::tempdir().unwrap();
    forget(cx, &l, other.path());
    crate::mcp_launch_connect::settle_real(cx);
    assert_eq!(phase(cx, &l.model), McpPhase::Open);
}

#[gpui_kit::test]
fn kill_all_ends_every_live_child(cx: &mut TestAppContext) {
    let l = local(cx, |_| {});
    open_always(cx, &l);
    let pid = marker_pid(&l.marker()).expect("started");
    assert_eq!(cx.update(apinata_app::mcp_launches::kill_all), 1);
    #[cfg(target_os = "linux")]
    assert!(pid_gone(pid), "{pid} outlived kill_all");
    #[cfg(not(target_os = "linux"))]
    let _ = pid;
    wait_real(cx, |cx| phase(cx, &l.model) == McpPhase::Closed);
    assert_eq!(cx.update(apinata_app::mcp_launches::kill_all), 0);
}

#[gpui_kit::test]
fn closing_the_tab_kills_the_child(cx: &mut TestAppContext) {
    http_ready(cx);
    let spot = tempfile::tempdir().unwrap();
    let marker = spot.path().join("pid");
    let col = stdio_collection(&marker, &[]);
    let s = started(cx, &col);
    let tab: TabId =
        s.ws.update(cx, |w, cx| w.open_item(&s.root, ip("local.yml"), true, cx))
            .expect("opens");
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| w.click("mcp-connect", cx))
        .unwrap();
    wait_real(cx, |cx| {
        frame(cx, s.win);
        present(cx, s.win, ALWAYS)
    });
    cx.update_window(s.win, |_, w, cx| w.click(ALWAYS, cx))
        .unwrap();
    wait_real(cx, |_| marker_pid(&marker).is_some());
    let pid = marker_pid(&marker).unwrap();
    let area = cx.read(|cx| s.shell.read(cx).tab_area().clone());
    cx.update_window(s.win, |_, w, cx| {
        area.update(cx, |a, cx| a.close(vec![tab], w, cx))
    })
    .unwrap();
    cx.run_until_parked();
    #[cfg(target_os = "linux")]
    assert!(pid_gone(pid), "{pid} outlived its tab");
    #[cfg(not(target_os = "linux"))]
    let _ = pid;
}

// The collection's Script trust settings in a window of their own, for clicking its button.
fn settings_window(
    cx: &mut TestAppContext,
    l: &crate::mcp_launch_connect::Local,
) -> (
    gpui_kit::AnyWindowHandle,
    gpui_kit::Entity<ScriptSettingsView>,
) {
    crate::support::init(cx);
    let trust = l.s.files.path().join("script-trust.json");
    let root = l.s.root.clone();
    let (win, view) = cx
        .update(|cx| {
            gpui_kit::open_window(gpui_kit::WindowOptions::default(), cx, |_, cx| {
                cx.new(|cx| ScriptSettingsView::new(trust, root, cx))
            })
        })
        .opened(cx)
        .unwrap();
    frame(cx, win);
    (win, view)
}

fn click_forget(cx: &mut TestAppContext, win: gpui_kit::AnyWindowHandle) {
    cx.update_window(win, |_, w, cx| w.click("forget-launches", cx))
        .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn cancelling_the_forget_question_keeps_every_approval(cx: &mut TestAppContext) {
    let l = local(cx, |_| {});
    open_always(cx, &l);
    let pid = marker_pid(&l.marker()).expect("started");
    let (win, view) = settings_window(cx, &l);
    click_forget(cx, win);
    assert!(confirm_open(cx), "forgetting did not ask first");
    answer_confirm(cx, "confirm-cancel");
    crate::mcp_launch_connect::settle_real(cx);
    assert_eq!(
        phase(cx, &l.model),
        McpPhase::Open,
        "a cancel closed the session"
    );
    #[cfg(target_os = "linux")]
    assert!(pid_alive(pid), "a cancel killed the child");
    #[cfg(not(target_os = "linux"))]
    let _ = pid;
    assert_eq!(
        view.read_with(cx, |v, _| v.notice().map(str::to_owned)),
        None
    );
    // The approval survives: a reconnect starts without asking.
    l.model.update(cx, |m, cx| m.disconnect(cx));
    wait_real(cx, |cx| phase(cx, &l.model) == McpPhase::Closed);
    connect(cx, &l);
    crate::mcp_launch_connect::wait_open(cx, &l);
    assert!(
        !asked(cx, &l),
        "a cancelled forget still forgot the approval"
    );
}

#[gpui_kit::test]
fn confirming_the_forget_closes_the_session_and_says_how_many(cx: &mut TestAppContext) {
    let l = local(cx, |_| {});
    open_always(cx, &l);
    let (win, view) = settings_window(cx, &l);
    click_forget(cx, win);
    answer_confirm(cx, "confirm-forget");
    wait_real(cx, |cx| {
        matches!(phase(cx, &l.model), McpPhase::Closed | McpPhase::Idle)
    });
    assert_eq!(
        view.read_with(cx, |v, _| v.notice().map(str::to_owned))
            .as_deref(),
        Some("Approved commands forgotten. 1 open session closed.")
    );
    connect(cx, &l);
    wait_real(cx, |cx| asked(cx, &l));
    answer(cx, &l, CANCEL);
}

// The app over the stdio fixture with `extra` env rows, `local.yml` open in a tab.
fn stdio_tab(
    cx: &mut TestAppContext,
    extra: &[(&str, &str)],
) -> (tempfile::TempDir, tempfile::TempDir, Started, TabId) {
    http_ready(cx);
    let spot = tempfile::tempdir().unwrap();
    let col = stdio_collection(&spot.path().join("pid"), extra);
    let s = started(cx, &col);
    let tab: TabId =
        s.ws.update(cx, |w, cx| w.open_item(&s.root, ip("local.yml"), true, cx))
            .expect("opens");
    frame(cx, s.win);
    (spot, col, s, tab)
}

fn tab_model(
    cx: &mut TestAppContext,
    s: &Started,
    tab: TabId,
) -> gpui_kit::Entity<apinata_app::mcp_model::McpModel> {
    cx.read(|app| {
        let area = s.shell.read(app).tab_area().read(app);
        area.editor(tab)
            .expect("editor")
            .read(app)
            .mcp_model()
            .clone()
    })
}

fn ask_in_tab(cx: &mut TestAppContext, s: &Started) {
    cx.update_window(s.win, |_, w, cx| w.click("mcp-connect", cx))
        .unwrap();
    wait_real(cx, |cx| {
        frame(cx, s.win);
        present(cx, s.win, ALWAYS)
    });
}

#[cfg(target_os = "linux")]
#[gpui_kit::test]
fn closing_the_tab_mid_disconnect_kills_a_child_that_ignores_its_input_ending(
    cx: &mut TestAppContext,
) {
    let (spot, _col, s, tab) = stdio_tab(cx, &[(STDIO_HOLD, "1")]);
    let marker = spot.path().join("pid");
    ask_in_tab(cx, &s);
    cx.update_window(s.win, |_, w, cx| w.click(ALWAYS, cx))
        .unwrap();
    let m = tab_model(cx, &s, tab);
    wait_real(cx, |cx| phase(cx, &m) == McpPhase::Open);
    let pid = marker_pid(&marker).expect("started");
    // The detached close holds the session through its grace, so only the tab's own kill
    // ends a child that keeps running once its input ends.
    let area = cx.read(|cx| s.shell.read(cx).tab_area().clone());
    cx.update_window(s.win, |_, w, cx| {
        m.update(cx, |m, cx| m.disconnect(cx));
        area.update(cx, |a, cx| a.close(vec![tab], w, cx));
    })
    .unwrap();
    drop(m);
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(1000);
    while pid_alive(pid) && std::time::Instant::now() < deadline {
        cx.run_until_parked();
        frame(cx, s.win);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(!pid_alive(pid), "{pid} outlived its tab by a second");
}

#[gpui_kit::test]
fn closing_the_tab_while_asking_closes_the_question_and_starts_nothing(cx: &mut TestAppContext) {
    let (spot, _col, s, tab) = stdio_tab(cx, &[]);
    ask_in_tab(cx, &s);
    let m = tab_model(cx, &s, tab);
    assert_eq!(phase(cx, &m), McpPhase::Approving);
    let weak = m.downgrade();
    drop(m);
    let area = cx.read(|cx| s.shell.read(cx).tab_area().clone());
    cx.update_window(s.win, |_, w, cx| {
        area.update(cx, |a, cx| a.close(vec![tab], w, cx))
    })
    .unwrap();
    // A frame may still hold the old tree, so redraw until the model is released.
    wait_real(cx, |cx| {
        frame(cx, s.win);
        weak.upgrade().is_none()
    });
    frame(cx, s.win);
    assert!(!present(cx, s.win, CANCEL), "the question outlived its tab");
    crate::mcp_launch_connect::settle_real(cx);
    assert!(!spot.path().join("pid").exists(), "a command ran");
}
