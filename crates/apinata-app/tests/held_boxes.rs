//! Boxes that hold their text until Enter or a blur: Save, Save all, closing and Discard take in
//! what is typed there, as if the box had been left first.

use crate::support;

use apinata_app::command::Target;
use apinata_app::keymap::{DiscardChanges, SaveActive};
use apinata_app::request_editor::{RequestEditor, Section};
use apinata_app::snapshot::Waiting;
use apinata_app::tab_area::{CloseTab, SaveAll};
use gpui_kit::{AppContext as _, Context, ElementId, TestAppContext, Window};
use support::*;

type Show = fn(&mut RequestEditor, &mut Window, &mut Context<RequestEditor>);

/// A box that holds text: its file, how to show it, and what the file holds once `typed` is saved.
pub(crate) struct Held {
    pub(crate) file: &'static str,
    show: Show,
    pub(crate) id: ElementId,
    pub(crate) typed: &'static str,
    pub(crate) written: &'static str,
}

fn title(file: &'static str, show: Show, id: impl Into<ElementId>) -> Held {
    Held {
        file,
        show,
        id: id.into(),
        typed: "renamed",
        written: "title: renamed\n",
    }
}

pub(crate) fn boxes() -> Vec<Held> {
    let messages: Show = |e, _, cx| e.show(Section::Messages, cx);
    let calls: Show = |e, _, cx| {
        e.show(Section::Calls, cx);
        e.select_mcp_call(0, cx);
    };
    vec![
        title("echo.yml", messages, "ws-message-title"),
        title("chat.yml", messages, ("sio-message-title", 0usize)),
        title("call.yml", messages, ("grpc-message-title", 0usize)),
        title("tools.yml", calls, "mcp-call-title"),
    ]
}

const CALLS: &str = "  calls:\n    - title: three\n      selected: true\n      tool: add\n      arguments: \"{}\"\n  auth: inherit\n";
const MESSAGES: &str = "  message:\n    - title: one\n      message: \"{}\"\n  auth: inherit\n";

/// One request of each kind and a folder.
pub(crate) fn collection() -> tempfile::TempDir {
    let nowhere = "http://127.0.0.1:1";
    write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", "http://x/0")),
        ("echo.yml", &ws_item("ws://127.0.0.1:1")),
        ("chat.yml", &sio_item(nowhere)),
        (
            "call.yml",
            &grpc_item("Call", nowhere, "").replace("  auth: inherit\n", MESSAGES),
        ),
        (
            "tools.yml",
            &mcp_item(nowhere).replace("  auth: inherit\n", CALLS),
        ),
    ])
}

/// The real app over [`collection`].
fn app(cx: &mut TestAppContext) -> (tempfile::TempDir, Started) {
    http_ready(cx);
    let col = collection();
    let s = started(cx, &col);
    (col, s)
}

/// `app` with the tab of `held` open and its text typed, the caret still in the box.
pub(crate) fn typed(cx: &mut TestAppContext, held: &Held) -> (tempfile::TempDir, Started) {
    let (col, s) = app(cx);
    type_in(cx, &s, held);
    (col, s)
}

/// Opens the tab of `held` and types its text.
pub(crate) fn type_in(cx: &mut TestAppContext, s: &Started, held: &Held) {
    show(cx, s, held);
    replace_input(cx, s.win, None, held.id.clone(), held.typed);
    frame(cx, s.win);
}

/// Opens the tab of `held` and shows its box.
fn show(cx: &mut TestAppContext, s: &Started, held: &Held) {
    let tab = open_tab(cx, &s.ws, &s.root, held.file);
    frame(cx, s.win);
    let ed = editor_of(cx, s, tab);
    cx.update_window(s.win, |_, w, cx| {
        ed.update(cx, |e, cx| (held.show)(e, w, cx))
    })
    .unwrap();
    frame(cx, s.win);
}

pub(crate) fn file(s: &Started, held: &Held) -> String {
    std::fs::read_to_string(s.root.join(held.file)).unwrap()
}

pub(crate) fn act(cx: &mut TestAppContext, s: &Started, action: impl gpui_kit::Action) {
    cx.dispatch_action(s.win, action);
    frame(cx, s.win);
}

pub(crate) fn tabs(cx: &mut TestAppContext, s: &Started) -> usize {
    s.ws.read_with(cx, |w, _| w.tabs().entries().len())
}

/// Whether a box still holds its text, not sent.
pub(crate) fn holding(cx: &mut TestAppContext, s: &Started) -> bool {
    let area = s.shell.read_with(cx, |sh, _| sh.tab_area().clone());
    !area.read_with(cx, |a, cx| a.unsent_targets(None, cx).is_empty())
}

fn edited(cx: &mut TestAppContext, s: &Started) -> bool {
    let snapshot = ws_snap(cx, &s.ws, &s.root);
    [
        Target::Collection,
        Target::Folder(ip("sub")),
        Target::Request(ip("a.yml")),
    ]
    .into_iter()
    .chain(["echo.yml", "chat.yml", "call.yml", "tools.yml"].map(|f| Target::Request(ip(f))))
    .any(|t| snapshot.waiting(&t) == Some(Waiting::Edits))
}

#[gpui_kit::test]
fn save_writes_the_text_still_in_a_box(cx: &mut TestAppContext) {
    for held in boxes() {
        let (_col, s) = typed(cx, &held);
        act(cx, &s, SaveActive);
        let text = file(&s, &held);
        assert!(text.contains(held.written), "{}: {text}", held.id);
        assert!(!holding(cx, &s) && !edited(cx, &s), "{}: saved", held.id);
    }
}

#[gpui_kit::test]
fn save_all_writes_the_text_still_in_a_box(cx: &mut TestAppContext) {
    for held in boxes() {
        let (_col, s) = typed(cx, &held);
        act(cx, &s, SaveAll);
        let text = file(&s, &held);
        assert!(text.contains(held.written), "{}: {text}", held.id);
    }
}

#[gpui_kit::test]
fn closing_a_tab_asks_about_the_text_and_can_save_it(cx: &mut TestAppContext) {
    for held in boxes() {
        let (_col, s) = typed(cx, &held);
        act(cx, &s, CloseTab);
        assert!(confirm_open(cx), "{}: no question asked", held.id);
        answer_confirm(cx, "confirm-save");
        settle(cx);
        let text = file(&s, &held);
        assert!(text.contains(held.written), "{}: {text}", held.id);
        assert_eq!(tabs(cx, &s), 0, "{}", held.id);
    }
}

#[gpui_kit::test]
fn cancelling_the_close_leaves_the_text_in_its_box(cx: &mut TestAppContext) {
    for held in boxes() {
        let (_col, s) = typed(cx, &held);
        act(cx, &s, CloseTab);
        assert!(confirm_open(cx), "{}: no question asked", held.id);
        answer_confirm(cx, "confirm-cancel");
        frame(cx, s.win);
        assert!(holding(cx, &s) && !edited(cx, &s), "{}: sent", held.id);
        act(cx, &s, SaveActive);
        assert!(file(&s, &held).contains(held.written), "{}", held.id);
    }
}

#[gpui_kit::test]
fn closing_without_saving_drops_the_text(cx: &mut TestAppContext) {
    for held in boxes() {
        let (_col, s) = typed(cx, &held);
        let before = file(&s, &held);
        act(cx, &s, CloseTab);
        assert!(confirm_open(cx), "{}: no question asked", held.id);
        answer_confirm(cx, "confirm-discard");
        settle(cx);
        assert_eq!(tabs(cx, &s), 0, "{}", held.id);
        assert_eq!(file(&s, &held), before, "{}", held.id);
        assert!(!edited(cx, &s), "{}: an edit is left behind", held.id);
    }
}

#[gpui_kit::test]
fn discard_drops_the_text(cx: &mut TestAppContext) {
    for held in boxes() {
        let (_col, s) = typed(cx, &held);
        let before = file(&s, &held);
        act(cx, &s, DiscardChanges);
        assert!(confirm_open(cx), "{}: no question asked", held.id);
        answer_confirm(cx, "confirm-discard");
        frame(cx, s.win);
        assert!(!holding(cx, &s), "{}", held.id);
        act(cx, &s, SaveActive);
        assert_eq!(file(&s, &held), before, "{}", held.id);
    }
}

#[gpui_kit::test]
fn a_title_that_would_be_stored_as_it_was_is_not_held(cx: &mut TestAppContext) {
    let boxes = boxes();
    let (_col, s) = typed(cx, &boxes[0]);
    assert!(holding(cx, &s));
    for same in ["hello", " hello "] {
        replace_input(cx, s.win, None, boxes[0].id.clone(), same);
        assert!(!holding(cx, &s), "{same:?}");
    }
}

#[gpui_kit::test]
fn a_stored_title_a_rename_would_change_is_not_held_until_typed_over(cx: &mut TestAppContext) {
    let stored = [
        ("echo.yml", "title: hello\n", "title: \" hello\\t\"\n"),
        ("chat.yml", "title: hello\n", "title: \"he\\tllo\"\n"),
        ("call.yml", "title: one\n", "title: \"o\\tne\"\n"),
        ("tools.yml", "title: three\n", "title: \" three\\t\"\n"),
    ];
    for (held, (name, from, to)) in boxes().into_iter().zip(stored) {
        http_ready(cx);
        let col = collection();
        let path = col.path().join(name);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains(from), "{name}: {text}");
        std::fs::write(&path, text.replacen(from, to, 1)).unwrap();
        let s = started(cx, &col);
        show(cx, &s, &held);
        assert!(!holding(cx, &s), "{name}: held as it opened");
        replace_input(cx, s.win, None, held.id.clone(), held.typed);
        assert!(holding(cx, &s), "{name}: typed text is not held");
    }
}
