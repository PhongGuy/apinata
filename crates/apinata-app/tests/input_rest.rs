//! A value longer than its input shows its start once the input loses focus: the caret moves
//! to the start, so returning by keyboard shows it and a click or key moves it as usual.

use crate::support;
use crate::support::Opened as _;

use apinata_app::env_table::{EnvRow, EnvVarTable};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::input::InputState;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Context, Entity, Focusable as _, IntoElement,
    ParentElement as _, Render, Styled as _, TestAppContext, VisualTestContext, Window,
    WindowOptions, div, px, size,
};
use std::time::Duration;
use support::*;

const LONG: &str = "https://jsonplaceholder.typicode.com/users/1/posts/2/comments/3/albums/4/photos/5/todos/6/users/7/posts/8/comments/9";

struct Host {
    table: Entity<EnvVarTable>,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().w(px(480.)).h(px(300.)).child(self.table.clone())
    }
}

fn opened(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<EnvVarTable>) {
    support::init(cx);
    cx.update(apinata_app::input_rest::install);
    let row = EnvRow {
        name: "baseUrl".into(),
        value: String::new(),
        enabled: true,
        secret: false,
        source: Some(0),
        unsaved: false,
    };
    let (win, host) = cx
        .update(|cx| {
            let options = WindowOptions {
                window_bounds: Some(gpui_kit::WindowBounds::Windowed(gpui_kit::Bounds::new(
                    gpui_kit::point(px(0.), px(0.)),
                    size(px(480.), px(300.)),
                ))),
                ..WindowOptions::default()
            };
            gpui_kit::open_window(options, cx, |w, cx| {
                cx.new(|cx| {
                    let table = cx.new(|cx| EnvVarTable::new(w, cx));
                    table.update(cx, |t, cx| t.load(vec![row], w, cx));
                    Host { table }
                })
            })
        })
        .opened(cx)
        .unwrap();
    // Focus changes are only seen while the window is active.
    cx.update_window(win, |_, w, _| w.activate_window())
        .unwrap();
    frame(cx, win);
    let table = host.read_with(cx, |h, _| h.table.clone());
    (win, table)
}

fn value_input(cx: &mut TestAppContext, table: &Entity<EnvVarTable>) -> Entity<InputState> {
    table.read_with(cx, |t, _| t.value_input(0).unwrap().clone())
}

fn scroll_x(cx: &mut TestAppContext, input: &Entity<InputState>) -> f32 {
    input.read_with(cx, |s, _| f32::from(s.scroll_offset().x))
}

#[gpui_kit::test]
fn a_long_value_shows_its_start_after_blur(cx: &mut TestAppContext) {
    let (win, table) = opened(cx);
    let input = value_input(cx, &table);
    type_at_end(cx, win, None, ("env-value", 0usize), LONG);
    frame(cx, win);
    frame(cx, win);
    assert!(
        scroll_x(cx, &input) < 0.,
        "while typing, the caret at the end is in view"
    );
    cx.update_window(win, |_, w, cx| w.blur(cx)).unwrap();
    frame(cx, win);
    frame(cx, win);
    assert_eq!(scroll_x(cx, &input), 0., "at rest the start is in view");
    // A later redraw does not scroll back to the caret left at the end.
    cx.update_window(win, |_, w, _| w.refresh()).unwrap();
    frame(cx, win);
    assert_eq!(scroll_x(cx, &input), 0.);
}

#[gpui_kit::test]
fn typing_after_returning_follows_the_caret_again(cx: &mut TestAppContext) {
    let (win, table) = opened(cx);
    let input = value_input(cx, &table);
    type_at_end(cx, win, None, ("env-value", 0usize), LONG);
    frame(cx, win);
    cx.update_window(win, |_, w, cx| w.blur(cx)).unwrap();
    frame(cx, win);
    type_at_end(cx, win, None, ("env-value", 0usize), "x");
    frame(cx, win);
    frame(cx, win);
    assert!(scroll_x(cx, &input) < 0., "the caret at the end is in view");
}

#[gpui_kit::test]
fn returning_without_typing_shows_the_caret_at_the_start(cx: &mut TestAppContext) {
    let (win, table) = opened(cx);
    let input = value_input(cx, &table);
    type_at_end(cx, win, None, ("env-value", 0usize), LONG);
    frame(cx, win);
    cx.update_window(win, |_, w, cx| w.blur(cx)).unwrap();
    frame(cx, win);
    // Focus comes back as Tab brings it, without a click placing the caret.
    let handle = input.read_with(cx, |s, cx| s.focus_handle(cx));
    cx.update_window(win, |_, w, cx| handle.focus(w, cx))
        .unwrap();
    frame(cx, win);
    frame(cx, win);
    assert_eq!(
        input.read_with(cx, |s, _| s.cursor()),
        0,
        "the caret is at the start"
    );
    assert_eq!(scroll_x(cx, &input), 0., "and the start is in view");
}

#[gpui_kit::test]
fn switching_windows_leaves_the_field_as_it_was(cx: &mut TestAppContext) {
    let (win, table) = opened(cx);
    let input = value_input(cx, &table);
    type_at_end(cx, win, None, ("env-value", 0usize), LONG);
    frame(cx, win);
    frame(cx, win);
    let before = scroll_x(cx, &input);
    VisualTestContext::from_window(win, cx).deactivate_window();
    frame(cx, win);
    cx.run_until_parked();
    assert_eq!(scroll_x(cx, &input), before, "the end stays in view");
    assert_eq!(input.read_with(cx, |s, _| s.cursor()), LONG.len());
}

// The real shell with a request open and `/a` typed at the end of its URL.
fn typed_in_url(cx: &mut TestAppContext) -> (tempfile::TempDir, Started) {
    let col = two_requests();
    let s = started(cx, &col);
    cx.update_window(s.win, |_, w, _| w.activate_window())
        .unwrap();
    open_tab(cx, &s.ws, &s.root, "a.yml");
    frame(cx, s.win);
    type_at_end(cx, s.win, None, "url", "/a");
    frame(cx, s.win);
    (col, s)
}

fn url_text(cx: &mut TestAppContext, s: &Started) -> String {
    view_of(cx, &s.ws, &s.root, "a.yml").url.clone()
}

fn palette(cx: &mut TestAppContext, s: &Started) {
    press_key(cx, s.win, &secondary("shift-p"));
    assert!(present(cx, s.win, "command-palette"));
}

// Runs the first command the palette finds for `name`.
fn run_command(cx: &mut TestAppContext, s: &Started, name: &str) {
    palette(cx, s);
    type_text(cx, s, name);
    press_key(cx, s.win, "enter");
    after_close(cx, s);
}

fn type_text(cx: &mut TestAppContext, s: &Started, text: &str) {
    cx.update_window(s.win, |_, w, cx| w.input(text, cx))
        .unwrap();
    frame(cx, s.win);
}

fn dialog_open(cx: &mut TestAppContext, s: &Started) -> bool {
    cx.update_window(s.win, |_, w, cx| w.has_active_dialog(cx))
        .unwrap()
}

// A closing dialog gives the focus back only once it has faded out.
fn after_close(cx: &mut TestAppContext, s: &Started) {
    for _ in 0..2 {
        frame(cx, s.win);
        cx.executor().advance_clock(Duration::from_millis(300));
    }
    frame(cx, s.win);
}

fn escape(cx: &mut TestAppContext, s: &Started) {
    press_key(cx, s.win, "escape");
    after_close(cx, s);
    assert!(!dialog_open(cx, s), "closed");
}

// Where the caret of the focused field at `id` stands is where the next letter goes, so the
// tests type one.
#[gpui_kit::test]
fn typing_goes_on_where_it_was_after_the_palette_closes(cx: &mut TestAppContext) {
    let (_col, s) = typed_in_url(cx);
    palette(cx, &s);
    escape(cx, &s);
    assert!(holds_focus(cx, s.win, "url"));
    type_text(cx, &s, "b");
    assert_eq!(url_text(cx, &s), "http://x/0/ab");
}

#[gpui_kit::test]
fn typing_goes_on_in_the_middle_of_the_text_too(cx: &mut TestAppContext) {
    let (_col, s) = typed_in_url(cx);
    press_key(cx, s.win, "left");
    palette(cx, &s);
    escape(cx, &s);
    type_text(cx, &s, "b");
    assert_eq!(url_text(cx, &s), "http://x/0/ba");
}

#[gpui_kit::test]
fn typing_goes_on_where_it_was_after_preferences_close(cx: &mut TestAppContext) {
    let (_col, s) = typed_in_url(cx);
    open_prefs(cx, &s);
    escape(cx, &s);
    assert!(holds_focus(cx, s.win, "url"));
    type_text(cx, &s, "b");
    assert_eq!(url_text(cx, &s), "http://x/0/ab");
}

#[gpui_kit::test]
fn typing_goes_on_after_a_command_that_opens_a_dialog_of_its_own(cx: &mut TestAppContext) {
    let (_col, s) = typed_in_url(cx);
    run_command(cx, &s, "preferences");
    assert!(dialog_open(cx, &s), "Preferences");
    escape(cx, &s);
    assert!(holds_focus(cx, s.win, "url"));
    type_text(cx, &s, "b");
    assert_eq!(url_text(cx, &s), "http://x/0/ab");
}

#[gpui_kit::test]
fn a_second_dialog_in_a_row_keeps_the_place_as_well(cx: &mut TestAppContext) {
    let (_col, s) = typed_in_url(cx);
    for _ in 0..3 {
        palette(cx, &s);
        escape(cx, &s);
    }
    type_text(cx, &s, "b");
    assert_eq!(url_text(cx, &s), "http://x/0/ab");
}

#[gpui_kit::test]
fn a_command_that_moves_the_focus_leaves_the_url_at_its_start(cx: &mut TestAppContext) {
    let (_col, s) = typed_in_url(cx);
    run_command(cx, &s, "filter requests");
    assert!(!holds_focus(cx, s.win, "url"));
    press_key(cx, s.win, &secondary("shift-p"));
    escape(cx, &s);
    // Focus as Tab brings it: no click places the caret, and the field selects nothing.
    let url = url_input(cx, &s);
    cx.update_window(s.win, |_, w, cx| {
        let handle = url.read(cx).focus_handle(cx);
        handle.focus(w, cx);
    })
    .unwrap();
    frame(cx, s.win);
    assert_eq!(url.read_with(cx, |u, _| u.cursor()), 0);
}

#[gpui_kit::test]
fn a_field_left_with_tab_inside_a_dialog_shows_its_start(cx: &mut TestAppContext) {
    let (_col, s) = typed_in_url(cx);
    let prefs = open_prefs(cx, &s);
    let search = prefs.read_with(cx, |p, _| p.search().clone());
    cx.update_window(s.win, |_, w, cx| {
        search.read(cx).focus_handle(cx).focus(w, cx)
    })
    .unwrap();
    frame(cx, s.win);
    type_text(cx, &s, "zoom");
    assert_eq!(search.read_with(cx, |i, _| i.cursor()), 4);
    press_key(cx, s.win, "tab");
    frame(cx, s.win);
    assert_eq!(search.read_with(cx, |i, _| i.cursor()), 0);
}

#[gpui_kit::test]
fn a_selection_survives_a_dialog(cx: &mut TestAppContext) {
    let (_col, s) = typed_in_url(cx);
    press_key(cx, s.win, "shift-left");
    palette(cx, &s);
    escape(cx, &s);
    type_text(cx, &s, "b");
    assert_eq!(url_text(cx, &s), "http://x/0/b", "the selected letter");
}

// The keyboard comes back only once the dialog has faded; a click before that decides.
#[gpui_kit::test]
fn a_click_while_the_dialog_fades_places_the_caret(cx: &mut TestAppContext) {
    let (_col, s) = typed_in_url(cx);
    palette(cx, &s);
    press_key(cx, s.win, "escape");
    // Inside the text, so neither its start nor its old end can pass for the click.
    let field = bounds_of(cx, s.win, "url");
    let url = url_input(cx, &s);
    let text = url.read_with(cx, |u, _| u.input_bounds());
    let at = gpui_kit::point(text.left() - field.left() + px(30.), field.size.height / 2.);
    cx.update_window(s.win, |_, w, cx| w.click_at("url", at, cx))
        .unwrap();
    let clicked = url.read_with(cx, |u, _| u.cursor());
    let before = url_text(cx, &s);
    assert!(clicked > 0 && clicked < before.len(), "{clicked}");
    after_close(cx, &s);
    type_text(cx, &s, "b");
    let (head, tail) = before.split_at(clicked);
    assert_eq!(url_text(cx, &s), format!("{head}b{tail}"));
}

fn url_input(cx: &mut TestAppContext, s: &Started) -> Entity<InputState> {
    let tab = s.ws.read_with(cx, |w, _| w.tabs().active().map(|e| e.id));
    let editor = editor_of(cx, s, tab.expect("an open tab"));
    editor.read_with(cx, |e, _| e.url_input().clone())
}
