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
            Section::Script,
            Section::Assertions,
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
            Section::Script,
            Section::Assertions,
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

// The Process section on screen, so its rows can be clicked and typed in.
fn process_shown(cx: &mut TestAppContext) -> (TempDir, TempDir, Started, Entity<RequestEditor>) {
    let (spot, col, s, tab) = setup(cx);
    let e = editor(cx, &s, tab);
    e.update(cx, |e, cx| e.show(Section::Process, cx));
    frame(cx, s.win);
    (spot, col, s, e)
}

fn click(cx: &mut TestAppContext, s: &Started, id: impl Into<gpui_kit::ElementId>) {
    use gpui_kit::test::TestWindowExt as _;
    cx.update_window(s.win, |_, w, cx| w.click(id, cx)).unwrap();
    cx.run_until_parked();
    frame(cx, s.win);
}

fn undo(cx: &mut TestAppContext, s: &Started, e: &Entity<RequestEditor>) {
    cx.update_window(s.win, |_, w, cx| e.update(cx, |e, cx| e.undo_edit(w, cx)))
        .unwrap();
    cx.run_until_parked();
}

const FIXTURE_ARGS: usize = 4;

#[gpui_kit::test]
fn an_added_argument_row_is_not_written_until_typed_into(cx: &mut TestAppContext) {
    let (_spot, _col, s, _e) = process_shown(cx);
    let before = mcp(cx, &s).args;
    click(cx, &s, "mcp-arg-add");
    assert!(present(cx, s.win, ("mcp-arg", FIXTURE_ARGS)), "no new row");
    assert_eq!(mcp(cx, &s).args, before, "an empty row reached the file");
    type_at_end(cx, s.win, None, ("mcp-arg", FIXTURE_ARGS), "x");
    cx.run_until_parked();
    let mut want = before;
    want.push("x".into());
    assert_eq!(mcp(cx, &s).args, want);
}

#[gpui_kit::test]
fn typing_in_another_row_leaves_an_empty_added_row_out(cx: &mut TestAppContext) {
    let (_spot, _col, s, _e) = process_shown(cx);
    let mut want = mcp(cx, &s).args;
    click(cx, &s, "mcp-arg-add");
    type_at_end(cx, s.win, None, ("mcp-arg", 0usize), "z");
    cx.run_until_parked();
    frame(cx, s.win);
    want[0].push('z');
    assert_eq!(mcp(cx, &s).args, want);
    assert!(
        present(cx, s.win, ("mcp-arg", FIXTURE_ARGS)),
        "the added row vanished while typing elsewhere"
    );
}

#[gpui_kit::test]
fn several_keystrokes_in_an_argument_are_one_undo_step(cx: &mut TestAppContext) {
    let (_spot, _col, s, e) = process_shown(cx);
    let before = mcp(cx, &s).args;
    for ch in ["x", "y", "z"] {
        type_at_end(cx, s.win, None, ("mcp-arg", 1usize), ch);
        cx.run_until_parked();
    }
    assert_eq!(mcp(cx, &s).args[1], format!("{}xyz", before[1]));
    undo(cx, &s, &e);
    assert_eq!(mcp(cx, &s).args, before);
}

#[gpui_kit::test]
fn several_keystrokes_in_the_working_directory_are_one_undo_step(cx: &mut TestAppContext) {
    let (_spot, _col, s, e) = process_shown(cx);
    for ch in ["s", "u", "b"] {
        type_at_end(cx, s.win, None, "mcp-cwd", ch);
        cx.run_until_parked();
    }
    assert_eq!(mcp(cx, &s).cwd.as_deref(), Some("sub"));
    undo(cx, &s, &e);
    assert_eq!(mcp(cx, &s).cwd, None);
}

#[gpui_kit::test]
fn a_curl_paste_in_the_command_bar_is_a_command_line_not_an_import(cx: &mut TestAppContext) {
    use gpui_kit::ClipboardItem;
    use gpui_kit::test::TestWindowExt as _;
    let (_spot, _col, s, _tab) = setup(cx);
    let curl = "curl https://example.invalid/ -H 'x: 1'";
    cx.write_to_clipboard(ClipboardItem::new_string(curl.to_owned()));
    cx.update_window(s.win, |_, w, cx| {
        w.click("url", cx);
        w.press(&secondary("a"), cx);
        w.press(&secondary("v"), cx);
    })
    .unwrap();
    cx.run_until_parked();
    frame(cx, s.win);
    assert!(
        present(cx, s.win, "confirm-replace"),
        "the fixture's arguments are replaced only after asking"
    );
    click(cx, &s, "confirm-replace");
    let view = mcp(cx, &s);
    assert_eq!(view.command, "curl");
    assert_eq!(view.args, ["https://example.invalid/", "-H", "x: 1"]);
    assert_eq!(view.transport, apinata_core::McpTransport::Stdio);
}

#[gpui_kit::test]
fn removing_an_argument_writes_the_rest_in_order(cx: &mut TestAppContext) {
    let (_spot, _col, s, _e) = process_shown(cx);
    let mut want = mcp(cx, &s).args;
    click(cx, &s, ("mcp-arg-remove", 1usize));
    want.remove(1);
    assert_eq!(mcp(cx, &s).args, want);
    assert!(
        !present(cx, s.win, ("mcp-arg", FIXTURE_ARGS - 1)),
        "the row stayed"
    );
}

#[gpui_kit::test]
fn removing_an_untyped_added_row_leaves_the_args_alone(cx: &mut TestAppContext) {
    let (_spot, _col, s, _e) = process_shown(cx);
    let before = mcp(cx, &s).args;
    click(cx, &s, "mcp-arg-add");
    click(cx, &s, ("mcp-arg-remove", FIXTURE_ARGS));
    assert!(
        !present(cx, s.win, ("mcp-arg", FIXTURE_ARGS)),
        "the row stayed"
    );
    assert_eq!(mcp(cx, &s).args, before);
    assert!(
        !view_of(cx, &s.ws, &s.root, "local.yml").dirty,
        "an empty row's removal dirtied the draft"
    );
}
