//! What happens to a stdio session over its life: edits, forgetting approvals, tab close and quit.

use crate::mcp_launch_connect::{answer, asked, connect, local, open_always, phase};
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
