//! An Enter or Space held down while a dialog opens or closes does nothing more until it is let
//! go, and a fresh press always counts.

use crate::notices_dialog::{counted, key_down, key_up, toasts_go};
use crate::sidebar_trash::shell_with_trash;
use crate::support;
use crate::support::*;

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use apinata_app::confirm::{Ask, ask, delete_ask};
use apinata_app::request_editor::Section;
use apinata_app::ui::{self, PushToast as _};
use apinata_core::BodySpec;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::Button;
use gpui_kit::prelude::*;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, Context, FocusHandle, Modifiers, TestAppContext, VisualTestContext, Window,
    div, px,
};
use wiremock::ResponseTemplate;

// What the platform says of a repeat: X11 reports it as one more fresh press.
const REPORTED: [bool; 2] = [true, false];

fn repeats(cx: &mut TestAppContext, win: AnyWindowHandle, key: &str, reported: bool) {
    for _ in 0..3 {
        key_down(cx, win, key, reported);
    }
}

fn tap(cx: &mut TestAppContext, win: AnyWindowHandle, key: &str) {
    key_down(cx, win, key, false);
    key_up(cx, win, key);
}

fn dialog_open(cx: &mut TestAppContext, win: AnyWindowHandle) -> bool {
    cx.update_window(win, |_, w, cx| w.has_active_dialog(cx))
        .unwrap()
}

// Types `command` into the palette, one Enter away from running it.
fn palette_at(cx: &mut TestAppContext, win: AnyWindowHandle, command: &str) {
    cx.simulate_keystrokes(win, &key("shift-p"));
    frame(cx, win);
    cx.update_window(win, |_, w, cx| w.input(command, cx))
        .unwrap();
    frame(cx, win);
}

// Prompts the palette opens.

#[gpui_kit::test]
fn a_held_enter_never_answers_a_delete_prompt(cx: &mut TestAppContext) {
    for reported in REPORTED {
        let (h, _bin) = shell_with_trash(cx);
        open_tab(cx, &h.ws, &h.root, "a.yml");
        frame(cx, h.win);
        type_at_end(cx, h.win, None, "url", "/mine");
        frame(cx, h.win);
        cx.update_window(h.win, |_, w, cx| w.click(row("a.yml"), cx))
            .unwrap();
        frame(cx, h.win);
        palette_at(cx, h.win, "Delete selected");
        key_down(cx, h.win, "enter", false);
        assert!(confirm_open(cx), "unsaved edits ask first");
        repeats(cx, h.win, "enter", reported);
        key_up(cx, h.win, "enter");
        assert!(confirm_open(cx), "repeats reported as held: {reported}");
        assert!(h.root.join("a.yml").exists());
        tap(cx, h.win, "enter");
        assert!(!confirm_open(cx), "a fresh press answers");
        assert!(!h.root.join("a.yml").exists());
    }
}

// The app with a.yml open and its URL edited.
fn edited(cx: &mut TestAppContext) -> (Started, tempfile::TempDir) {
    http_ready(cx);
    let col = two_requests();
    let s = started(cx, &col);
    open_tab(cx, &s.ws, &s.root, "a.yml");
    frame(cx, s.win);
    type_at_end(cx, s.win, None, "url", "/mine");
    frame(cx, s.win);
    (s, col)
}

fn on_disk(s: &Started) -> bool {
    let text = std::fs::read_to_string(s.root.join("a.yml")).unwrap();
    text.contains("/mine")
}

fn unsaved(cx: &mut TestAppContext, s: &Started) -> bool {
    view_of(cx, &s.ws, &s.root, "a.yml").url.ends_with("/mine")
}

#[gpui_kit::test]
fn a_held_enter_never_answers_a_discard_prompt(cx: &mut TestAppContext) {
    for reported in REPORTED {
        let (s, _col) = edited(cx);
        palette_at(cx, s.win, "Discard changes");
        key_down(cx, s.win, "enter", false);
        assert!(confirm_open(cx));
        repeats(cx, s.win, "enter", reported);
        key_up(cx, s.win, "enter");
        assert!(confirm_open(cx), "repeats reported as held: {reported}");
        assert!(unsaved(cx, &s));
        tap(cx, s.win, "enter");
        assert!(!confirm_open(cx));
        assert!(!unsaved(cx, &s), "a fresh press discards");
    }
}

#[gpui_kit::test]
fn a_held_enter_never_answers_a_save_prompt(cx: &mut TestAppContext) {
    for reported in REPORTED {
        let (s, _col) = edited(cx);
        palette_at(cx, s.win, "Close tab");
        key_down(cx, s.win, "enter", false);
        assert!(confirm_open(cx));
        repeats(cx, s.win, "enter", reported);
        key_up(cx, s.win, "enter");
        assert!(confirm_open(cx), "repeats reported as held: {reported}");
        assert!(!on_disk(&s));
        tap(cx, s.win, "enter");
        assert!(!confirm_open(cx));
        wait_for(cx, "the save", |_| on_disk(&s));
    }
}

// A window whose one button asks a question, with the answers counted.
struct Asking {
    asked: Rc<Cell<u32>>,
    focus: FocusHandle,
}

impl Render for Asking {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let asked = Rc::clone(&self.asked);
        div()
            .size_full()
            .track_focus(&self.focus)
            .child(Button::new("asks").label("Ask").on_click(move |_, w, cx| {
                asked.set(asked.get() + 1);
                drop(ask(question(), w, cx));
            }))
    }
}

fn question() -> Ask {
    delete_ask("Delete it?", None)
}

fn asking(cx: &mut TestAppContext) -> (AnyWindowHandle, Rc<Cell<u32>>) {
    support::init(cx);
    cx.update(apinata_app::keymap::init);
    let asked = Rc::new(Cell::new(0));
    let count = Rc::clone(&asked);
    let (win, _) = cx
        .update(|cx| {
            gpui_kit::open_window(gpui_kit::WindowOptions::default(), cx, |_, cx| {
                cx.new(|cx| Asking {
                    asked: count,
                    focus: cx.focus_handle(),
                })
            })
        })
        .opened(cx)
        .unwrap();
    frame(cx, win);
    (win, asked)
}

// Focuses the button by Tab.
fn on_the_button(cx: &mut TestAppContext, win: AnyWindowHandle) {
    press_key(cx, win, "tab");
    assert!(holds_focus(cx, win, "asks"));
}

#[gpui_kit::test]
fn a_held_answer_does_not_press_the_button_that_asked(cx: &mut TestAppContext) {
    for reported in REPORTED {
        let (win, asked) = asking(cx);
        on_the_button(cx, win);
        tap(cx, win, "enter");
        assert!(confirm_open(cx));
        key_down(cx, win, "enter", false);
        assert!(!confirm_open(cx), "a quick press answers");
        assert!(holds_focus(cx, win, "asks"));
        repeats(cx, win, "enter", reported);
        key_up(cx, win, "enter");
        assert_eq!(asked.get(), 1, "repeats reported as held: {reported}");
        tap(cx, win, "enter");
        assert_eq!(asked.get(), 2, "a fresh press asks again");
        tap(cx, win, "enter");
        assert!(!confirm_open(cx));
    }
}

#[gpui_kit::test]
fn a_held_answer_does_not_answer_the_dialog_under_it(cx: &mut TestAppContext) {
    for reported in REPORTED {
        let (win, _) = asking(cx);
        let parent = Rc::new(Cell::new(0));
        let count = Rc::clone(&parent);
        cx.update_window(win, |_, w, cx| {
            ui::open_dialog(w, cx, move |dialog, _, _| {
                let count = Rc::clone(&count);
                dialog.title("Parent").on_ok(move |_, _, _| {
                    count.set(count.get() + 1);
                    false
                })
            });
        })
        .unwrap();
        frame(cx, win);
        frame(cx, win);
        cx.update_window(win, |_, w, cx| drop(ask(question(), w, cx)))
            .unwrap();
        frame(cx, win);
        frame(cx, win);
        assert!(confirm_open(cx));
        key_down(cx, win, "enter", false);
        assert!(!confirm_open(cx));
        assert!(dialog_open(cx, win), "the parent stays");
        repeats(cx, win, "enter", reported);
        key_up(cx, win, "enter");
        assert_eq!(parent.get(), 0, "repeats reported as held: {reported}");
        tap(cx, win, "enter");
        assert_eq!(parent.get(), 1, "a fresh press reaches it");
    }
}

#[gpui_kit::test]
fn a_held_space_answers_no_focused_button_of_a_new_prompt(cx: &mut TestAppContext) {
    for reported in REPORTED {
        let (win, _) = asking(cx);
        on_the_button(cx, win);
        key_down(cx, win, "space", false);
        cx.update_window(win, |_, w, cx| drop(ask(question(), w, cx)))
            .unwrap();
        frame(cx, win);
        cx.update_window(win, |_, w, cx| w.focus_next(cx)).unwrap();
        frame(cx, win);
        repeats(cx, win, "space", reported);
        key_up(cx, win, "space");
        assert!(confirm_open(cx), "repeats reported as held: {reported}");
        tap(cx, win, "space");
        assert!(!confirm_open(cx), "a fresh press answers");
    }
}

#[gpui_kit::test]
fn another_key_let_go_or_a_modifier_leaves_the_held_one_held(cx: &mut TestAppContext) {
    let (win, _) = asking(cx);
    on_the_button(cx, win);
    key_down(cx, win, "enter", false);
    cx.update_window(win, |_, w, cx| drop(ask(question(), w, cx)))
        .unwrap();
    frame(cx, win);
    key_up(cx, win, "d");
    key_down(cx, win, "enter", false);
    assert!(confirm_open(cx), "a letter typed before it was let go");
    let mut v = VisualTestContext::from_window(win, cx);
    v.simulate_modifiers_change(Modifiers::shift());
    v.simulate_modifiers_change(Modifiers::default());
    key_down(cx, win, "enter", false);
    assert!(confirm_open(cx), "Shift was tapped");
}

// Fresh presses, where the release was or may have been missed.

#[gpui_kit::test]
fn any_other_input_ends_the_hold_without_a_release(cx: &mut TestAppContext) {
    for by in ["key", "mouse", "window"] {
        let (win, _) = asking(cx);
        on_the_button(cx, win);
        key_down(cx, win, "enter", false);
        cx.update_window(win, |_, w, cx| drop(ask(question(), w, cx)))
            .unwrap();
        frame(cx, win);
        key_down(cx, win, "enter", false);
        assert!(confirm_open(cx), "{by}: still held");
        let mut v = VisualTestContext::from_window(win, cx);
        match by {
            "key" => v.simulate_keystrokes("left"),
            "mouse" => {
                let at = v.update(|w, cx| {
                    w.render_frame(cx);
                    w.find("confirm-dialog").bounds().origin
                });
                v.simulate_click(at + gpui_kit::point(px(2.), px(2.)), Modifiers::default());
            }
            _ => {
                v.deactivate_window();
                v.update(|w, _| w.activate_window());
                v.run_until_parked();
            }
        }
        frame(cx, win);
        assert!(confirm_open(cx), "{by}");
        key_down(cx, win, "enter", false);
        assert!(!confirm_open(cx), "{by}: a fresh press answers");
    }
}

#[gpui_kit::test]
fn a_release_nothing_saw_costs_one_press_at_most(cx: &mut TestAppContext) {
    let (win, asked) = asking(cx);
    on_the_button(cx, win);
    tap(cx, win, "enter");
    assert!(confirm_open(cx));
    key_down(cx, win, "enter", false);
    assert!(!confirm_open(cx));
    tap(cx, win, "enter");
    tap(cx, win, "enter");
    assert_eq!(asked.get(), 2);
}

// The kit clears focus while an alert closes, so the release of the press that closed it
// reaches nothing.
#[gpui_kit::test]
fn a_tap_that_closes_an_alert_leaves_a_press_a_second_later_fresh(cx: &mut TestAppContext) {
    let (win, asked) = asking(cx);
    on_the_button(cx, win);
    cx.update_window(win, |_, w, cx| ui::alert("Failed", "It did.", w, cx))
        .unwrap();
    frame(cx, win);
    frame(cx, win);
    assert!(dialog_open(cx, win));
    tap(cx, win, "enter");
    assert!(!dialog_open(cx, win));
    cx.executor().advance_clock(Duration::from_millis(1200));
    frame(cx, win);
    assert!(holds_focus(cx, win, "asks"));
    tap(cx, win, "enter");
    assert_eq!(asked.get(), 1);
}

#[gpui_kit::test]
fn a_release_nothing_saw_is_taken_for_granted_after_a_second(cx: &mut TestAppContext) {
    for reported in REPORTED {
        for (gap, presses) in [(999, 0), (1000, 1)] {
            let (win, asked) = asking(cx);
            on_the_button(cx, win);
            cx.update_window(win, |_, w, cx| ui::alert("Failed", "It did.", w, cx))
                .unwrap();
            frame(cx, win);
            frame(cx, win);
            key_down(cx, win, "enter", false);
            assert!(!dialog_open(cx, win));
            cx.executor().advance_clock(Duration::from_millis(gap));
            frame(cx, win);
            assert!(holds_focus(cx, win, "asks"));
            key_down(cx, win, "enter", reported);
            key_up(cx, win, "enter");
            assert_eq!(asked.get(), presses, "{gap} ms, reported {reported}");
        }
    }
}

#[gpui_kit::test]
fn a_slow_first_repeat_is_still_held_while_focus_stays_put(cx: &mut TestAppContext) {
    for reported in REPORTED {
        let (win, _) = asking(cx);
        on_the_button(cx, win);
        key_down(cx, win, "enter", false);
        cx.update_window(win, |_, w, cx| drop(ask(question(), w, cx)))
            .unwrap();
        frame(cx, win);
        cx.executor().advance_clock(Duration::from_secs(3));
        key_down(cx, win, "enter", reported);
        assert!(confirm_open(cx), "repeats reported as held: {reported}");
        key_up(cx, win, "enter");
        tap(cx, win, "enter");
        assert!(!confirm_open(cx));
    }
}

#[gpui_kit::test]
fn shift_tapped_between_two_presses_costs_neither(cx: &mut TestAppContext) {
    let (win, _) = asking(cx);
    on_the_button(cx, win);
    tap(cx, win, "enter");
    assert!(confirm_open(cx));
    let mut v = VisualTestContext::from_window(win, cx);
    v.simulate_modifiers_change(Modifiers::shift());
    v.simulate_modifiers_change(Modifiers::default());
    key_down(cx, win, "enter", false);
    assert!(!confirm_open(cx), "the second press answers");
}

#[gpui_kit::test]
fn a_key_held_as_an_alert_closes_does_not_press_the_button_behind(cx: &mut TestAppContext) {
    for reported in REPORTED {
        let (win, asked) = asking(cx);
        on_the_button(cx, win);
        cx.update_window(win, |_, w, cx| ui::alert("Failed", "It did.", w, cx))
            .unwrap();
        frame(cx, win);
        frame(cx, win);
        key_down(cx, win, "enter", false);
        assert!(!dialog_open(cx, win));
        cx.executor().advance_clock(Duration::from_millis(600));
        frame(cx, win);
        assert!(holds_focus(cx, win, "asks"));
        for _ in 0..50 {
            key_down(cx, win, "enter", reported);
            cx.executor().advance_clock(Duration::from_millis(40));
        }
        key_up(cx, win, "enter");
        assert_eq!(asked.get(), 0, "repeats reported as held: {reported}");
        tap(cx, win, "enter");
        assert_eq!(asked.get(), 1);
    }
}

#[gpui_kit::test]
fn leaving_the_window_lets_go_of_the_key_in_the_notices_list(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let (action, runs) = counted("test-undo", "Undo");
    cx.update_window(s.win, |_, w, cx| {
        w.push_toast(ui::info_toast("Deleted").action(action), cx);
        w.push_toast(ui::error_toast("Could not save"), cx);
    })
    .unwrap();
    frame(cx, s.win);
    toasts_go(cx, s.win);
    palette_at(cx, s.win, "recent notices");
    tap(cx, s.win, "enter");
    assert!(present(cx, s.win, "notices-dialog"));
    // The newest notice has no action, so this press only marks the key as down.
    key_down(cx, s.win, "enter", false);
    let mut v = VisualTestContext::from_window(s.win, cx);
    v.deactivate_window();
    v.update(|w, _| w.activate_window());
    v.run_until_parked();
    key_down(cx, s.win, "down", false);
    assert_eq!(runs.get(), 0);
    key_down(cx, s.win, "enter", false);
    assert_eq!(runs.get(), 1);
}

// Presses the guard leaves alone.

#[gpui_kit::test]
fn a_quick_press_answers_however_the_prompt_was_opened(cx: &mut TestAppContext) {
    for by in ["enter", "space", "mouse"] {
        let (win, _) = asking(cx);
        match by {
            "mouse" => cx
                .update_window(win, |_, w, cx| w.click("asks", cx))
                .unwrap(),
            key => {
                on_the_button(cx, win);
                tap(cx, win, key);
            }
        }
        assert!(confirm_open(cx), "{by}");
        tap(cx, win, "enter");
        assert!(!confirm_open(cx), "{by}");
    }
    for by in ["shortcut", "menu"] {
        let (s, _col) = edited(cx);
        if by == "menu" {
            cx.update_window(s.win, |_, w, cx| w.right_click(row("a.yml"), cx))
                .unwrap();
            frame(cx, s.win);
            click_menu(cx, s.win, "Delete");
        } else {
            cx.simulate_keystrokes(s.win, &key("w"));
        }
        assert!(confirm_open(cx), "{by}");
        tap(cx, s.win, "enter");
        assert!(!confirm_open(cx), "{by}");
    }
}

#[gpui_kit::test]
fn ctrl_enter_sends_and_a_fresh_enter_answers_its_prompt(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let url = format!("{}/{{{{?code}}}}", server.uri());
    let col = write_tree(&[("opencollection.yml", ROOT), ("a.yml", &request("a", &url))]);
    let s = started(cx, &col);
    open_tab(cx, &s.ws, &s.root, "a.yml");
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| w.click("url", cx))
        .unwrap();
    frame(cx, s.win);
    key_down(cx, s.win, &key("enter"), false);
    wait_real(cx, |cx| {
        frame(cx, s.win);
        present(cx, s.win, "prompt-vars-dialog")
    });
    // Ctrl comes up first, so the rest of the repeats are plain.
    key_down(cx, s.win, &key("enter"), false);
    key_down(cx, s.win, "enter", false);
    assert!(present(cx, s.win, "prompt-vars-dialog"));
    key_up(cx, s.win, "enter");
    tap(cx, s.win, "enter");
    assert!(!dialog_open(cx, s.win), "a fresh press answers");
}

#[gpui_kit::test]
fn a_held_space_keeps_typing_in_the_body(cx: &mut TestAppContext) {
    let body = "info:\n  name: j\n  type: http\n  seq: 1\nhttp:\n  method: POST\n  url: \"http://127.0.0.1:9/\"\n  body:\n    type: text\n    data: 'x'\n";
    let col = write_tree(&[("opencollection.yml", ROOT), ("j.yml", body)]);
    let s = started(cx, &col);
    open_tab(cx, &s.ws, &s.root, "j.yml");
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| {
        w.click(("section", Section::Body as usize), cx);
    })
    .unwrap();
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| {
        w.within("body").click_at("body-code", code_at(), cx);
        w.press("end", cx);
        // The same press again and again with no release, as a held key types.
        for key in ["space", "space", "space", "enter", "enter"] {
            w.dispatch_keystroke(gpui_kit::Keystroke::parse(key).unwrap(), cx);
        }
        w.input("y", cx);
    })
    .unwrap();
    frame(cx, s.win);
    assert_eq!(
        view_of(cx, &s.ws, &s.root, "j.yml").body,
        BodySpec::Text("x   \n\ny".into())
    );
}
