//! The stdio MCP tab: its sections, the command in the URL bar, the Process section's edits.

use crate::support::*;

use apinata_app::request_editor::{COMMAND_PLACEHOLDER, RequestEditor, Section};
use apinata_app::tabs::TabId;
use gpui_kit::{AppContext as _, Entity, TestAppContext};
use tempfile::TempDir;

fn setup(cx: &mut TestAppContext) -> (TempDir, TempDir, Started, TabId) {
    http_ready(cx);
    let spot = tempfile::tempdir().unwrap();
    let col = stdio_collection(&spot.path().join("pid"), &[]);
    let s = started(cx, &col);
    let tab =
        s.ws.update(cx, |w, cx| w.open_item(&s.root, ip("local.yml"), true, cx))
            .expect("opens");
    frame(cx, s.win);
    (spot, col, s, tab)
}

fn editor(cx: &mut TestAppContext, s: &Started, tab: TabId) -> Entity<RequestEditor> {
    cx.read(|app| {
        s.shell
            .read(app)
            .tab_area()
            .read(app)
            .editor(tab)
            .expect("editor")
            .clone()
    })
}

fn mcp(cx: &mut TestAppContext, s: &Started) -> apinata_app::snapshot::McpView {
    ws_snap(cx, &s.ws, &s.root).content.requests[&ip("local.yml")]
        .mcp
        .clone()
        .expect("mcp view")
}

#[gpui_kit::test]
fn a_stdio_tab_shows_tools_process_vars_and_docs_and_its_command(cx: &mut TestAppContext) {
    let (_spot, _col, s, tab) = setup(cx);
    let e = editor(cx, &s, tab);
    let sections = cx.read(|app| e.read(app).sections(app));
    assert_eq!(
        sections,
        [
            Section::Tools,
            Section::Resources,
            Section::Prompts,
            Section::Calls,
            Section::Process,
            Section::Vars,
            Section::Docs
        ]
    );
    assert_eq!(Section::Process.label(), "Process");
    let exe = std::env::current_exe()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert_eq!(cx.read(|app| e.read(app).url(app)), exe);
    assert_eq!(COMMAND_PLACEHOLDER, "Command to run, such as npx");
}

#[gpui_kit::test]
fn an_http_mcp_tab_keeps_its_sections(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = mcp_collection("http://127.0.0.1:9/mcp");
    let s = started(cx, &col);
    let tab =
        s.ws.update(cx, |w, cx| w.open_item(&s.root, ip("tools.yml"), true, cx))
            .expect("opens");
    frame(cx, s.win);
    let e = editor(cx, &s, tab);
    let sections = cx.read(|app| e.read(app).sections(app));
    assert_eq!(
        sections,
        [
            Section::Tools,
            Section::Resources,
            Section::Prompts,
            Section::Calls,
            Section::Headers,
            Section::Auth,
            Section::Vars,
            Section::Docs
        ]
    );
}

#[gpui_kit::test]
fn the_url_bar_edits_the_command(cx: &mut TestAppContext) {
    let (_spot, _col, s, tab) = setup(cx);
    let e = editor(cx, &s, tab);
    cx.update_window(s.win, |_, w, cx| {
        e.update(cx, |e, cx| e.edit_url("uvx", w, cx))
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(mcp(cx, &s).command, "uvx");
}

#[gpui_kit::test]
fn the_process_section_writes_args_cwd_and_env(cx: &mut TestAppContext) {
    let (_spot, _col, s, tab) = setup(cx);
    let e = editor(cx, &s, tab);
    let section = cx.read(|app| e.read(app).mcp_process().clone());
    let act = |cx: &mut TestAppContext,
               f: &dyn Fn(
        &mut apinata_app::mcp_process_section::McpProcessSection,
        &mut gpui_kit::Window,
        &mut gpui_kit::Context<apinata_app::mcp_process_section::McpProcessSection>,
    )| {
        cx.update_window(s.win, |_, w, cx| section.update(cx, |p, cx| f(p, w, cx)))
            .unwrap();
        cx.run_until_parked();
    };
    act(cx, &|p, w, cx| {
        p.set_args(vec!["a".into(), "b c".into()], w, cx)
    });
    assert_eq!(mcp(cx, &s).args, vec!["a".to_owned(), "b c".to_owned()]);
    act(cx, &|p, w, cx| p.set_cwd("sub", w, cx));
    assert_eq!(mcp(cx, &s).cwd.as_deref(), Some("sub"));
    act(cx, &|p, w, cx| p.set_cwd("", w, cx));
    assert_eq!(mcp(cx, &s).cwd, None);
    act(cx, &|p, w, cx| {
        p.set_env(vec![apinata_core::KeyValue::new("K", "v")], w, cx)
    });
    assert_eq!(
        mcp(cx, &s)
            .env
            .iter()
            .map(|r| r.name.as_str())
            .collect::<Vec<_>>(),
        ["K"]
    );
}

#[gpui_kit::test]
fn an_unremembered_approval_shows_its_notice(cx: &mut TestAppContext) {
    use apinata_app::mcp_launch::ALWAYS;
    use gpui_kit::test::TestWindowExt as _;
    http_ready(cx);
    let spot = tempfile::tempdir().unwrap();
    let col = stdio_collection(&spot.path().join("pid"), &[]);
    let s = started_with(cx, &col, |paths| {
        std::fs::write(&paths.script_trust, "{not json").unwrap()
    });
    s.ws.update(cx, |w, cx| w.open_item(&s.root, ip("local.yml"), true, cx))
        .expect("opens");
    frame(cx, s.win);
    assert!(!present(cx, s.win, "mcp-notice"));
    cx.update_window(s.win, |_, w, cx| w.click("mcp-connect", cx))
        .unwrap();
    wait_real(cx, |cx| {
        frame(cx, s.win);
        present(cx, s.win, ALWAYS)
    });
    cx.update_window(s.win, |_, w, cx| w.click(ALWAYS, cx))
        .unwrap();
    wait_real(cx, |cx| {
        frame(cx, s.win);
        present(cx, s.win, "mcp-notice")
    });
}
