//! Boxes that hold their text until Enter or a blur: Save, Save all, closing and Discard take in
//! what is typed there, as if the box had been left first.

use crate::support;

use apinata_app::command::Target;
use apinata_app::config_editor::ConfigSection;
use apinata_app::keymap::{DiscardChanges, SaveActive};
use apinata_app::request_editor::{RequestEditor, Section};
use apinata_app::snapshot::Waiting;
use apinata_app::tab_area::{CloseSavedTabs, CloseTab, SaveAll};
use apinata_app::tabs::TabKind;
use gpui_kit::component::input::InputEvent;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Context, ElementId, Entity, TestAppContext, Window};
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
        Held {
            file: "a.yml",
            show: |e, _, cx| e.show(Section::Settings, cx),
            id: "tag-text".into(),
            typed: "slow",
            written: "- slow\n",
        },
        Held {
            file: "a.yml",
            show: |e, w, cx| e.open_custom_method(w, cx),
            id: "custom-method".into(),
            typed: "purge",
            written: "method: PURGE\n",
        },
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
        ("sub/folder.yml", &folder("sub")),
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

/// `app` with the settings of the folder `sub` open on Tags and `slow` typed.
pub(crate) fn folder_tag(cx: &mut TestAppContext) -> (tempfile::TempDir, Started) {
    let (col, s) = app(cx);
    type_folder_tag(cx, &s);
    (col, s)
}

/// Opens the settings of the folder `sub` on Tags and types `slow`.
pub(crate) fn type_folder_tag(cx: &mut TestAppContext, s: &Started) {
    let tab = (s.ws).update(cx, |w, cx| {
        w.open_settings(&s.root, TabKind::Folder(ip("sub")), cx)
    });
    frame(cx, s.win);
    let area = s.shell.read_with(cx, |sh, _| sh.tab_area().clone());
    let ed = area
        .read_with(cx, |a, _| a.config_editor(tab?).cloned())
        .expect("the folder's settings");
    ed.update(cx, |e, cx| e.set_section(ConfigSection::Tags, cx));
    frame(cx, s.win);
    replace_input(cx, s.win, None, "tag-text", "slow");
    frame(cx, s.win);
}

fn folder_file(s: &Started) -> String {
    std::fs::read_to_string(s.root.join("sub/folder.yml")).unwrap()
}

#[gpui_kit::test]
fn a_folder_tag_still_typed_is_saved_with_the_settings(cx: &mut TestAppContext) {
    let (_col, s) = folder_tag(cx);
    act(cx, &s, SaveActive);
    let text = folder_file(&s);
    assert!(text.contains("- slow\n"), "{text}");
    assert_eq!(drawn_text(cx, s.win, "tag-text"), "", "the box is emptied");
}

#[gpui_kit::test]
fn a_folder_tag_still_typed_is_asked_about_and_dropped(cx: &mut TestAppContext) {
    let (_col, s) = folder_tag(cx);
    let before = folder_file(&s);
    act(cx, &s, CloseTab);
    assert!(confirm_open(cx), "no question asked");
    answer_confirm(cx, "confirm-cancel");
    act(cx, &s, DiscardChanges);
    assert!(confirm_open(cx), "no question asked");
    answer_confirm(cx, "confirm-discard");
    frame(cx, s.win);
    assert!(!holding(cx, &s));
    act(cx, &s, SaveActive);
    assert_eq!(folder_file(&s), before);
}

#[gpui_kit::test]
fn a_tag_the_request_has_and_a_method_that_is_not_valid_are_not_held(cx: &mut TestAppContext) {
    let boxes = boxes();
    let (_col, s) = typed(cx, &boxes[4]);
    act(cx, &s, SaveActive);
    type_at_end(cx, s.win, None, "tag-text", " slow ");
    frame(cx, s.win);
    assert!(!holding(cx, &s), "the request has that tag");
    let (_col, s) = typed(cx, &boxes[5]);
    for text in ["b@d", "get"] {
        replace_input(cx, s.win, None, "custom-method", text);
        assert!(!holding(cx, &s), "{text}");
    }
}

#[gpui_kit::test]
fn a_saved_method_keeps_its_field_and_the_caret(cx: &mut TestAppContext) {
    let (_col, s) = typed(cx, &boxes()[5]);
    act(cx, &s, SaveActive);
    assert!(holds_focus(cx, s.win, "custom-method"));
    press_key(cx, s.win, "enter");
    assert!(!present(cx, s.win, "custom-method"), "Enter closes it");
    assert!(!edited(cx, &s), "and sends nothing more");
}

// Saving a draft asks for its name first, and that dialog takes the caret out of the box.
#[gpui_kit::test]
fn a_draft_being_saved_takes_in_the_method_still_typed(cx: &mut TestAppContext) {
    let (_col, s) = app(cx);
    let (draft, _) = new_draft_at(cx, &s, apinata_core::ItemPath::root());
    frame(cx, s.win);
    let tab =
        s.ws.read_with(cx, |w, _| w.tabs().active().expect("a tab").id);
    let ed = editor_of(cx, &s, tab);
    cx.update_window(s.win, |_, w, cx| {
        ed.update(cx, |e, cx| e.open_custom_method(w, cx))
    })
    .unwrap();
    frame(cx, s.win);
    replace_input(cx, s.win, None, "custom-method", "purge");
    frame(cx, s.win);
    act(cx, &s, SaveActive);
    assert_eq!(view_of(cx, &s.ws, &s.root, &draft).method, "PURGE");
}

/// The request editor of the active tab.
fn active_editor(cx: &mut TestAppContext, s: &Started) -> Entity<RequestEditor> {
    let tab =
        s.ws.read_with(cx, |w, _| w.tabs().active().expect("a tab").id);
    editor_of(cx, s, tab)
}

/// Puts `slow` in the tag box of the active request without moving the caret there, which would
/// send the text of the box it leaves.
fn put_tag(cx: &mut TestAppContext, s: &Started) {
    let ed = active_editor(cx, s);
    let input = ed.read_with(cx, |e, cx| {
        e.settings().read(cx).tags().read(cx).input().clone()
    });
    cx.update_window(s.win, |_, w, cx| {
        input.update(cx, |i, cx| {
            i.set_value("slow", w, cx);
            cx.emit(InputEvent::Change);
        })
    })
    .unwrap();
    frame(cx, s.win);
}

// A WebSocket or an MCP request shows no tag box, but its editor has one, and a request whose
// file turns into another kind keeps the text in it.
#[gpui_kit::test]
fn a_tag_is_saved_on_a_kind_whose_title_is_held_too(cx: &mut TestAppContext) {
    let boxes = boxes();
    for held in [&boxes[0], &boxes[3]] {
        for titled in [false, true] {
            let (_col, s) = app(cx);
            match titled {
                true => type_in(cx, &s, held),
                false => show(cx, &s, held),
            }
            put_tag(cx, &s);
            act(cx, &s, SaveActive);
            let text = file(&s, held);
            assert!(text.contains("- slow\n"), "{}, {titled}: {text}", held.id);
            assert_eq!(text.contains(held.written), titled, "{}: {text}", held.id);
            assert!(!holding(cx, &s) && !edited(cx, &s), "{}: saved", held.id);
        }
    }
}

#[gpui_kit::test]
fn a_tag_and_a_method_are_both_saved(cx: &mut TestAppContext) {
    let boxes = boxes();
    let (tag, method) = (&boxes[4], &boxes[5]);
    let (_col, s) = typed(cx, method);
    put_tag(cx, &s);
    act(cx, &s, SaveActive);
    let text = file(&s, method);
    assert!(text.contains(method.written), "{text}");
    assert!(text.contains(tag.written), "{text}");
}

#[gpui_kit::test]
fn closing_the_saved_tabs_leaves_the_text_in_its_box(cx: &mut TestAppContext) {
    for held in boxes() {
        let (_col, s) = app(cx);
        let other = if held.file == "a.yml" {
            "echo.yml"
        } else {
            "a.yml"
        };
        open_tab(cx, &s.ws, &s.root, other);
        type_in(cx, &s, &held);
        assert_eq!(tabs(cx, &s), 2, "{}", held.id);
        act(cx, &s, CloseSavedTabs);
        assert_eq!(tab_names(cx, &s.ws), [held.file], "{}", held.id);
        assert!(holding(cx, &s) && !edited(cx, &s), "{}: sent", held.id);
        assert_eq!(drawn_text(cx, s.win, held.id.clone()), held.typed);
    }
}

// The save is on its way while the text is typed: the tab may not close on its answer.
#[gpui_kit::test]
fn text_typed_while_a_closing_tab_is_saved_keeps_it_open(cx: &mut TestAppContext) {
    let boxes = boxes();
    let held = &boxes[0];
    let (_col, s) = typed(cx, held);
    act(cx, &s, CloseTab);
    let win = confirm_window(cx).expect("no question asked");
    cx.update_window(win, |_, w, cx| w.click("confirm-save", cx))
        .unwrap();
    let sending = |cx: &mut TestAppContext| {
        s.ws.read_with(cx, |w, cx| {
            w.unsaved(Some(&s.root), cx).iter().any(|u| u.pending > 0)
        })
    };
    while !sending(cx) {
        assert!(cx.executor().tick(), "the save is sent");
    }
    replace_input(cx, s.win, None, held.id.clone(), "later");
    assert!(sending(cx), "typed before the save is answered");
    settle(cx);
    let text = file(&s, held);
    assert!(text.contains(held.written), "{text}");
    assert_eq!(tabs(cx, &s), 1, "the tab closed over the new text");
    assert!(holding(cx, &s));
    act(cx, &s, SaveActive);
    settle(cx);
    let text = file(&s, held);
    assert!(text.contains("title: later\n"), "{text}");
    assert_eq!(tabs(cx, &s), 1, "a later save closes nothing");
    act(cx, &s, CloseTab);
    assert!(!confirm_open(cx), "nothing is unsaved");
    assert_eq!(tabs(cx, &s), 0, "a later close goes through");
}
