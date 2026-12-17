//! A command line pasted over a stdio MCP item's command becomes the program and its arguments
//! in one step; typed text, a paste into text and a line a shell would change stay text.

use crate::support::*;

use apinata_app::mcp_model::{COMMAND_LINE_HELP, McpModel, McpPhase};
use apinata_app::request_editor::{Pasted, RequestEditor, replace_arguments_question};
use apinata_app::snapshot::McpView;
use apinata_app::workspace::Workspace;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, ClipboardItem, Entity, TestAppContext};
use std::path::PathBuf;

/// A stdio item that runs `node` with no arguments.
const BARE: &str =
    "info:\n  name: Bare\n  type: mcp\n  seq: 3\n\nmcp:\n  transport: stdio\n  command: node\n";

struct Tab {
    _col: tempfile::TempDir,
    _state: tempfile::TempDir,
    ws: Entity<Workspace>,
    root: PathBuf,
    win: AnyWindowHandle,
    editor: Entity<RequestEditor>,
    rel: &'static str,
}

/// The editor of `rel`: `bare.yml` has no arguments, `local.yml` has `server.js`.
fn tab(cx: &mut TestAppContext, rel: &'static str) -> Tab {
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("local.yml", MCP_STDIO),
        ("bare.yml", BARE),
    ]);
    let (state, ws, root) = open_dir(cx, &col);
    let (win, editor) = editor_for(cx, &ws, &root, rel, false);
    frame(cx, win);
    Tab {
        _col: col,
        _state: state,
        ws,
        root,
        win,
        editor,
        rel,
    }
}

/// Pastes `text` with the keyboard, over the whole command or at its end.
fn paste(cx: &mut TestAppContext, t: &Tab, text: &str, over: bool) {
    cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
    cx.update_window(t.win, |_, w, cx| {
        w.click("url", cx);
        w.press(
            if over { secondary("a") } else { "end".into() }.as_str(),
            cx,
        );
        w.press(&secondary("v"), cx);
    })
    .unwrap();
    cx.run_until_parked();
    frame(cx, t.win);
}

fn mcp(cx: &mut TestAppContext, t: &Tab) -> McpView {
    view_of(cx, &t.ws, &t.root, t.rel)
        .mcp
        .clone()
        .expect("mcp view")
}

fn shown_command(cx: &mut TestAppContext, t: &Tab) -> String {
    t.editor.read_with(cx, |e, cx| e.url(cx))
}

fn answer(cx: &mut TestAppContext, t: &Tab, id: &'static str) {
    assert!(present(cx, t.win, id), "the confirm dialog is open");
    cx.update_window(t.win, |_, w, cx| w.click(id, cx)).unwrap();
    cx.run_until_parked();
    frame(cx, t.win);
}

fn undo(cx: &mut TestAppContext, t: &Tab) {
    cx.update_window(t.win, |_, w, cx| {
        t.editor.update(cx, |e, cx| e.undo_edit(w, cx))
    })
    .unwrap();
    cx.run_until_parked();
    frame(cx, t.win);
}

fn strings(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| (*w).to_owned()).collect()
}

#[gpui_kit::test]
fn a_pasted_command_line_fills_the_program_and_its_arguments(cx: &mut TestAppContext) {
    let t = tab(cx, "bare.yml");
    paste(cx, &t, "npx -y @scope/server --name 'my server'", true);
    assert!(!present(cx, t.win, "confirm-replace"), "nothing to replace");
    let view = mcp(cx, &t);
    assert_eq!(view.command, "npx");
    assert_eq!(
        view.args,
        strings(&["-y", "@scope/server", "--name", "my server"])
    );
    assert_eq!(shown_command(cx, &t), "npx");
    assert!(t.editor.read_with(cx, |e, _| e.pasted().is_none()));
}

#[gpui_kit::test]
fn a_pasted_command_line_is_one_undo_step(cx: &mut TestAppContext) {
    let t = tab(cx, "bare.yml");
    paste(cx, &t, "npx -y @scope/server", true);
    assert_eq!(mcp(cx, &t).args, strings(&["-y", "@scope/server"]));
    undo(cx, &t);
    let view = mcp(cx, &t);
    assert_eq!((view.command.as_str(), view.args.len()), ("node", 0));
    assert_eq!(shown_command(cx, &t), "node");
}

#[gpui_kit::test]
fn a_paste_over_existing_arguments_asks_and_cancel_keeps_them(cx: &mut TestAppContext) {
    let t = tab(cx, "local.yml");
    paste(cx, &t, "uvx server --stdio", true);
    answer(cx, &t, "confirm-cancel");
    let view = mcp(cx, &t);
    assert_eq!(view.command, "node");
    assert_eq!(view.args, strings(&["server.js"]));
    assert_eq!(
        shown_command(cx, &t),
        "node",
        "nothing lands in the command"
    );
    assert!(!view_of(cx, &t.ws, &t.root, t.rel).dirty);
}

#[gpui_kit::test]
fn a_paste_over_existing_arguments_asks_and_replace_swaps_both(cx: &mut TestAppContext) {
    let t = tab(cx, "local.yml");
    paste(cx, &t, "uvx server --stdio", true);
    answer(cx, &t, "confirm-replace");
    let view = mcp(cx, &t);
    assert_eq!(view.command, "uvx");
    assert_eq!(view.args, strings(&["server", "--stdio"]));
    assert_eq!(shown_command(cx, &t), "uvx");
    undo(cx, &t);
    let view = mcp(cx, &t);
    assert_eq!(view.command, "node");
    assert_eq!(view.args, strings(&["server.js"]));
}

#[test]
fn the_question_counts_the_arguments_it_replaces() {
    assert_eq!(
        replace_arguments_question(1),
        "Replace the command and its 1 argument?"
    );
    assert_eq!(
        replace_arguments_question(4),
        "Replace the command and its 4 arguments?"
    );
}

#[gpui_kit::test]
fn a_line_a_shell_would_change_pastes_as_text_with_a_notice(cx: &mut TestAppContext) {
    let t = tab(cx, "bare.yml");
    let line = "npx server | tee log";
    paste(cx, &t, line, true);
    let view = mcp(cx, &t);
    assert_eq!(view.command, line);
    assert!(view.args.is_empty(), "{:?}", view.args);
    match t.editor.read_with(cx, |e, _| e.pasted().cloned()) {
        Some(Pasted::Unsplit(notice)) => {
            assert!(notice.contains("shell syntax"), "{notice}");
            assert!(notice.contains("under Process"), "{notice}");
        }
        other => panic!("{other:?}"),
    }
    assert!(present(cx, t.win, "paste-banner"));
}

#[gpui_kit::test]
fn a_paste_into_the_typed_command_stays_text(cx: &mut TestAppContext) {
    let t = tab(cx, "bare.yml");
    paste(cx, &t, " -y server", false);
    let view = mcp(cx, &t);
    assert_eq!(view.command, "node -y server");
    assert!(view.args.is_empty(), "{:?}", view.args);
    assert!(t.editor.read_with(cx, |e, _| e.pasted().is_none()));
}

#[gpui_kit::test]
fn a_one_word_paste_stays_text_and_keeps_the_arguments(cx: &mut TestAppContext) {
    let t = tab(cx, "local.yml");
    paste(cx, &t, "uvx", true);
    assert!(!present(cx, t.win, "confirm-replace"));
    let view = mcp(cx, &t);
    assert_eq!(view.command, "uvx");
    assert_eq!(view.args, strings(&["server.js"]));
}

#[gpui_kit::test]
fn a_typed_command_line_is_never_split(cx: &mut TestAppContext) {
    let t = tab(cx, "bare.yml");
    replace_input(cx, t.win, None, "url", "npx -y server");
    cx.run_until_parked();
    frame(cx, t.win);
    let view = mcp(cx, &t);
    assert_eq!(view.command, "npx -y server");
    assert!(view.args.is_empty(), "{:?}", view.args);
    assert!(t.editor.read_with(cx, |e, _| e.pasted().is_none()));
}

#[gpui_kit::test]
fn connecting_a_typed_command_line_says_where_arguments_go(cx: &mut TestAppContext) {
    http_ready(cx);
    let item = "info:\n  name: Line\n  type: mcp\n  seq: 2\n\nmcp:\n  transport: stdio\n  command: apinata-no-such-program -y server\n";
    let col = write_tree(&[("opencollection.yml", ROOT), ("line.yml", item)]);
    let (_state, ws, root) = open_dir(cx, &col);
    let model = cx.new(|_| McpModel::new(ws.clone()));
    model.update(cx, |m, cx| m.connect(&root, ip("line.yml"), cx));
    let phase = |cx: &mut TestAppContext| model.read_with(cx, |m, _| m.phase().clone());
    wait_real(cx, |cx| matches!(phase(cx), McpPhase::Failed(_)));
    assert_eq!(phase(cx), McpPhase::Failed(COMMAND_LINE_HELP.into()));
    assert_eq!(
        COMMAND_LINE_HELP,
        "The command includes arguments. Put only the program in the command, such as npx, and each argument in its own row under Process."
    );
}
