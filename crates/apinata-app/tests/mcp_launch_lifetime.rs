//! What happens to a stdio session over its life: edits, forgetting approvals, tab close and quit.

use crate::mcp_launch_connect::{answer, asked, connect, local, open_always, phase};
use crate::support::*;

use apinata_app::command::{Command, Edit, Target};
use apinata_app::mcp_launch::CANCEL;
use apinata_app::mcp_model::McpPhase;
use gpui_kit::TestAppContext;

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
