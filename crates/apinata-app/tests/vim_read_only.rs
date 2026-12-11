//! Vim's Normal mode over a read-only editor: motions still move the caret, while every
//! command that would edit, including entering Insert mode, does nothing. The response body
//! follows it: Vim edits in Edit mode, only moves in View mode.

use crate::support;
use crate::support::Opened as _;

use apinata_app::body_view::BodyView;
use apinata_app::editor_keys::{self, EditorKeys};
use apinata_app::settings::EditorKeymap;
use apinata_app::vim::VimMode;
use gpui_kit::component::input::{Editor, EditorState};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Context, Entity, Focusable as _, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, Styled as _, TestAppContext, Window, WindowOptions,
    div,
};
use support::*;
use wiremock::ResponseTemplate;

// An editor rendered read-only inside its key map's scope, as a View-mode body would be.
struct ReadOnly {
    editor: Entity<EditorState>,
    keys: Entity<EditorKeys>,
}

impl Render for ReadOnly {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        editor_keys::scope(div().id("ro"), &self.keys, cx)
            .size_full()
            .child(Editor::new(&self.editor).readonly(true).h_full())
    }
}

struct Ro {
    win: AnyWindowHandle,
    editor: Entity<EditorState>,
    keys: Entity<EditorKeys>,
}

fn read_only(cx: &mut TestAppContext, text: &str) -> Ro {
    support::init(cx);
    let text = text.to_string();
    let (win, view) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, move |w, cx| {
                let editor = cx.new(|cx| EditorState::new(w, cx).default_value(text));
                let keys = cx.new(|cx| EditorKeys::new(&editor, cx));
                cx.new(|_| ReadOnly { editor, keys })
            })
        })
        .opened(cx)
        .unwrap();
    let (editor, keys) = view.read_with(cx, |v, _| (v.editor.clone(), v.keys.clone()));
    cx.update_window(win, |_, w, cx| {
        keys.update(cx, |k, cx| k.set_keymap(EditorKeymap::Vim, cx));
        w.activate_window();
        editor.read(cx).focus_handle(cx).focus(w, cx);
        editor.update(cx, |e, cx| e.set_selected_range(0..0, cx));
    })
    .unwrap();
    frame(cx, win);
    Ro { win, editor, keys }
}

fn press(cx: &mut TestAppContext, r: &Ro, keys: &str) {
    cx.simulate_keystrokes(r.win, keys);
    frame(cx, r.win);
}

fn text(cx: &mut TestAppContext, r: &Ro) -> String {
    r.editor.read_with(cx, |e, _| e.value().to_string())
}

fn cursor(cx: &mut TestAppContext, r: &Ro) -> usize {
    r.editor.read_with(cx, |e, _| e.cursor())
}

fn mode(cx: &mut TestAppContext, r: &Ro) -> Option<VimMode> {
    r.keys.read_with(cx, |k, _| k.mode())
}

#[gpui_kit::test]
fn normal_mode_edits_leave_a_read_only_editor_unchanged(cx: &mut TestAppContext) {
    let r = read_only(cx, "abc\ndef");
    assert!(!r.editor.read_with(cx, |e, _| e.is_editable()));
    for keys in ["x", "d d", "D", "u", "3 x"] {
        press(cx, &r, keys);
        assert_eq!(text(cx, &r), "abc\ndef", "{keys} edited a read-only editor");
        assert_eq!(mode(cx, &r), Some(VimMode::Normal), "{keys}");
    }
}

#[gpui_kit::test]
fn insert_commands_stay_in_normal_mode_on_a_read_only_editor(cx: &mut TestAppContext) {
    let r = read_only(cx, "abc\ndef");
    for keys in ["i", "a", "A", "I", "o", "O"] {
        press(cx, &r, keys);
        assert_eq!(mode(cx, &r), Some(VimMode::Normal), "{keys} entered Insert");
        assert_eq!(cursor(cx, &r), 0, "{keys} moved the caret");
        press(cx, &r, "z");
        assert_eq!(text(cx, &r), "abc\ndef", "{keys} then typing edited");
    }
}

#[gpui_kit::test]
fn motions_still_move_in_a_read_only_editor(cx: &mut TestAppContext) {
    let r = read_only(cx, "abc\ndef");
    press(cx, &r, "l");
    assert_eq!(cursor(cx, &r), 1);
    press(cx, &r, "j");
    assert_eq!(cursor(cx, &r), 5);
    press(cx, &r, "k $");
    assert_eq!(cursor(cx, &r), 2);
    press(cx, &r, "G");
    assert_eq!(cursor(cx, &r), 4);
}

// A response body showing pretty JSON under the Vim key map, its editor focused at the start.
fn response(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<BodyView>) {
    let s = send_once(
        cx,
        ResponseTemplate::new(200).set_body_raw("{\"a\":1}", "application/json"),
        "",
    );
    support::init(cx);
    let (win, view) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |w, cx| {
                cx.new(|cx| BodyView::new(w, cx))
            })
        })
        .opened(cx)
        .unwrap();
    let result = s.result.clone();
    cx.update_window(win, |_, w, cx| {
        view.update(cx, |v, cx| v.show(Some(result), w, cx));
        let keys = view.read(cx).keys().clone();
        keys.update(cx, |k, cx| k.set_keymap(EditorKeymap::Vim, cx));
        w.activate_window();
    })
    .unwrap();
    frame(cx, win);
    focus_start(cx, win, &view);
    (win, view)
}

fn focus_start(cx: &mut TestAppContext, win: AnyWindowHandle, view: &Entity<BodyView>) {
    cx.update_window(win, |_, w, cx| {
        let editor = view.read(cx).editor().clone();
        editor.read(cx).focus_handle(cx).focus(w, cx);
        editor.update(cx, |e, cx| e.set_selected_range(0..0, cx));
    })
    .unwrap();
    frame(cx, win);
}

fn body_text(cx: &mut TestAppContext, view: &Entity<BodyView>) -> String {
    view.read_with(cx, |v, cx| v.editor().read(cx).value().to_string())
}

fn body_cursor(cx: &mut TestAppContext, view: &Entity<BodyView>) -> usize {
    view.read_with(cx, |v, cx| v.editor().read(cx).cursor())
}

#[gpui_kit::test]
fn x_deletes_in_the_response_body_edit_mode(cx: &mut TestAppContext) {
    let (win, view) = response(cx);
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.click("body-edit", cx)
    })
    .unwrap();
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| v.editing()));
    focus_start(cx, win, &view);
    let shown = body_text(cx, &view);
    assert!(present(cx, win, "response-vim-mode"));
    cx.simulate_keystrokes(win, "x");
    frame(cx, win);
    assert_eq!(body_text(cx, &view), shown[1..]);
}

#[gpui_kit::test]
fn the_response_body_view_mode_moves_and_copies_without_editing(cx: &mut TestAppContext) {
    let (win, view) = response(cx);
    assert!(!view.read_with(cx, |v, _| v.editing()));
    let shown = body_text(cx, &view);
    let second_line = shown.find('\n').unwrap() + 1;
    cx.simulate_keystrokes(win, "x d d i z");
    frame(cx, win);
    assert_eq!(body_text(cx, &view), shown, "View mode took a Vim edit");
    let keys = view.read_with(cx, |v, _| v.keys().clone());
    assert_eq!(keys.read_with(cx, |k, _| k.mode()), Some(VimMode::Normal));
    cx.simulate_keystrokes(win, "j");
    frame(cx, win);
    assert_eq!(body_cursor(cx, &view), second_line);
    cx.simulate_keystrokes(win, "k");
    frame(cx, win);
    assert_eq!(body_cursor(cx, &view), 0);
    cx.update_window(win, |_, _, cx| {
        let editor = view.read(cx).editor().clone();
        editor.update(cx, |e, cx| e.set_selected_range(0..1, cx));
    })
    .unwrap();
    cx.simulate_keystrokes(win, &secondary("c"));
    frame(cx, win);
    let copied = cx.read_from_clipboard().and_then(|c| c.text());
    assert_eq!(copied.as_deref(), Some(&shown[..1]));
}
