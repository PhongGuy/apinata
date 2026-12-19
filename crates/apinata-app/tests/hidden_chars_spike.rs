//! What the kit does with an inlay hint placed after a direction override in a code editor:
//! the hint is drawn at the character's end, the buffer is left alone, and the row is cut
//! there so the text after it keeps its order.

use crate::support;
use crate::support::Opened as _;

use apinata_core::standalone_hidden;
use gpui_kit::component::input::{Copy, Editor, EditorState, InlayHintProvider, Undo};
use gpui_kit::component::{Rope, RopeExt as _};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    Action, AnyWindowHandle, App, AppContext as _, Bounds, Context, Entity, EntityInputHandler,
    Focusable as _, IntoElement, ParentElement as _, Pixels, Render, Result, Styled as _, Task,
    TestAppContext, Window, WindowOptions, div, px,
};
use lsp_types::{InlayHint, InlayHintKind, InlayHintLabel};
use std::rc::Rc;
use std::time::Duration;
use support::*;

const TEXT: &str = "a\u{202e}bc";
// The kit waits this long after a change before it asks the provider.
const HINT_DELAY: Duration = Duration::from_millis(100);

struct EndHints;

impl InlayHintProvider for EndHints {
    fn inlay_hints(
        &self,
        text: &Rope,
        _: std::ops::Range<usize>,
        _: &mut Window,
        _: &mut App,
    ) -> Task<Result<Vec<InlayHint>>> {
        let source = text.to_string();
        let hints = standalone_hidden(&source)
            .map(|hidden| InlayHint {
                position: text.offset_to_position(hidden.cluster.end),
                label: InlayHintLabel::String(format!("U+{:04X}", u32::from(hidden.c))),
                kind: Some(InlayHintKind::PARAMETER),
                text_edits: None,
                tooltip: None,
                padding_left: None,
                padding_right: None,
                data: None,
            })
            .collect();
        Task::ready(Ok(hints))
    }
}

struct Host {
    editor: Entity<EditorState>,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(px(600.))
            .h(px(300.))
            .child(Editor::new(&self.editor).h_full())
    }
}

fn opened(cx: &mut TestAppContext, hints: bool) -> (AnyWindowHandle, Entity<EditorState>) {
    support::init(cx);
    let (win, host) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, move |w, cx| {
                cx.new(|cx| {
                    let editor = cx.new(|cx| EditorState::new(w, cx).soft_wrap(false));
                    editor.update(cx, |s, cx| {
                        if hints {
                            s.lsp_mut().inlay_hint_provider = Some(Rc::new(EndHints));
                        }
                        s.set_value(TEXT, w, cx);
                    });
                    Host { editor }
                })
            })
        })
        .opened(cx)
        .unwrap();
    let editor = host.read_with(cx, |h, _| h.editor.clone());
    cx.update_window(win, |_, w, cx| {
        let handle = editor.read(cx).focus_handle(cx);
        w.focus(&handle, cx);
    })
    .unwrap();
    frame(cx, win);
    cx.executor().advance_clock(HINT_DELAY * 2);
    frame(cx, win);
    frame(cx, win);
    (win, editor)
}

// Where the caret would be drawn at byte `at` of the first line.
fn x_at(
    cx: &mut TestAppContext,
    win: AnyWindowHandle,
    editor: &Entity<EditorState>,
    at: usize,
) -> Pixels {
    cx.update_window(win, |_, w, cx| {
        editor.update(cx, |s, cx| {
            let utf16 = TEXT[..at].encode_utf16().count();
            s.bounds_for_range(utf16..utf16, Bounds::default(), w, cx)
                .expect("laid out")
                .origin
                .x
        })
    })
    .unwrap()
}

fn dispatch(cx: &mut TestAppContext, win: AnyWindowHandle, action: impl Action) {
    cx.update_window(win, |_, w, cx| w.dispatch_action(action.boxed_clone(), cx))
        .unwrap();
    frame(cx, win);
}

fn value(cx: &mut TestAppContext, editor: &Entity<EditorState>) -> String {
    editor.read_with(cx, |s, _| s.value().to_string())
}

#[gpui_kit::test]
fn a_hint_after_an_override_cuts_the_row_and_leaves_the_buffer(cx: &mut TestAppContext) {
    let (plain_win, plain) = opened(cx, false);
    let bare: Vec<Pixels> = [0, 1, 4, 5, 6]
        .map(|at| x_at(cx, plain_win, &plain, at))
        .to_vec();
    let (win, editor) = opened(cx, true);
    let marked: Vec<Pixels> = [0, 1, 4, 5, 6]
        .map(|at| x_at(cx, win, &editor, at))
        .to_vec();

    // The test font gives every character one cell and reorders nothing, so the cut is read
    // from the widths: the label's six cells land after the override, none before it.
    let cell = marked[1] - marked[0];
    let near = |got: Pixels, want: Pixels| (got - want).abs() < px(0.01);
    assert!(cell > px(0.));
    assert_eq!(marked[1], bare[1], "nothing is drawn before the character");
    assert!(
        near(marked[2] - bare[2], cell * 6.),
        "a six-character label sits at the character's end: {marked:?} against {bare:?}"
    );
    assert!(
        near(marked[3] - marked[2], cell) && near(marked[4] - marked[3], cell),
        "the text after the hint runs left to right: {marked:?}"
    );

    assert_eq!(value(cx, &editor), TEXT);
    assert_eq!(editor.read_with(cx, |s, _| s.text().to_string()), TEXT);

    cx.update(|cx| cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("old".into())));
    editor.update(cx, |s, cx| s.set_selected_range(0..TEXT.len(), cx));
    dispatch(cx, win, Copy);
    let copied = cx.update(|cx| cx.read_from_clipboard().and_then(|c| c.text()));
    assert_eq!(copied.as_deref(), Some(TEXT), "a copy leaves the hint out");

    // The hint is no edit: there is nothing to undo, and a typed character undoes cleanly.
    dispatch(cx, win, Undo);
    assert_eq!(value(cx, &editor), TEXT);
    editor.update(cx, |s, cx| s.set_selected_range(TEXT.len()..TEXT.len(), cx));
    cx.update_window(win, |_, w, cx| w.press("x", cx)).unwrap();
    frame(cx, win);
    assert_eq!(value(cx, &editor), format!("{TEXT}x"));
    dispatch(cx, win, Undo);
    assert_eq!(value(cx, &editor), TEXT);
}

// A script as its editor holds it: an override inside a string, and a line that throws.
const SCRIPT: &str = "let a = '\u{202e}bc';\nthrow new Error('stop');";
const CLUSTER: std::ops::Range<usize> = 9..12;

fn script_editor(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<EditorState>) {
    use gpui_kit::base::input::{Diagnostic, DiagnosticSeverity};
    use gpui_kit::component::input::Position;
    support::init(cx);
    let (win, host) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, move |w, cx| {
                cx.new(|cx| {
                    let editor = cx.new(|cx| {
                        EditorState::new(w, cx)
                            .language("javascript")
                            .soft_wrap(false)
                    });
                    editor.update(cx, |s, cx| {
                        s.lsp_mut().inlay_hint_provider = Some(Rc::new(EndHints));
                        s.set_value(SCRIPT, w, cx);
                        let text = s.text().clone();
                        let range = Position::new(1, 0)..Position::new(1, 23);
                        let error = Diagnostic::new(range, "Error: stop".to_string())
                            .with_severity(DiagnosticSeverity::Error);
                        let set = s.diagnostics_mut().expect("a code editor has diagnostics");
                        set.reset(&text);
                        set.extend([error]);
                    });
                    Host { editor }
                })
            })
        })
        .opened(cx)
        .unwrap();
    let editor = host.read_with(cx, |h, _| h.editor.clone());
    cx.update_window(win, |_, w, cx| {
        let handle = editor.read(cx).focus_handle(cx);
        w.focus(&handle, cx);
    })
    .unwrap();
    frame(cx, win);
    cx.executor().advance_clock(HINT_DELAY * 2);
    frame(cx, win);
    frame(cx, win);
    (win, editor)
}

// Everything a frame around the cluster must leave alone, read in one go.
#[derive(Debug, PartialEq)]
struct Untouched {
    value: String,
    selection: std::ops::Range<usize>,
    errors: usize,
    // Where the row's characters and the second line start, so a moved glyph shows.
    places: Vec<Option<Bounds<Pixels>>>,
}

fn untouched(cx: &mut TestAppContext, editor: &Entity<EditorState>) -> Untouched {
    editor.read_with(cx, |s, _| Untouched {
        value: s.value().to_string(),
        selection: s.selected_range(),
        errors: s.diagnostics().map_or(0, |d| d.len()),
        places: [0..1, 8..9, 9..12, 12..13, 14..15, 17..22]
            .iter()
            .map(|r| s.range_to_bounds(r))
            .collect(),
    })
}

#[gpui_kit::test]
fn a_frame_and_fill_over_the_cluster_enclose_its_hint_and_change_nothing(cx: &mut TestAppContext) {
    use gpui_kit::component::input::{RangeDecoration, RangeDecorationStyle};
    let (win, editor) = script_editor(cx);
    editor.update(cx, |s, cx| s.set_selected_range(3..5, cx));
    frame(cx, win);
    let before = untouched(cx, &editor);
    assert_eq!(before.errors, 1, "the script error is underlined");

    let red = gpui_kit::hsla(0., 1., 0.5, 1.);
    let marks = cx
        .update_window(win, |_, _, cx| {
            editor.update(cx, |s, cx| {
                s.create_range_decorations_collection(
                    vec![
                        RangeDecoration::new(CLUSTER)
                            .with_style(RangeDecorationStyle::Fill)
                            .with_color(red.opacity(0.12)),
                        RangeDecoration::new(CLUSTER)
                            .with_style(RangeDecorationStyle::Frame)
                            .with_color(red),
                    ],
                    cx,
                )
            })
        })
        .unwrap();
    frame(cx, win);
    frame(cx, win);
    assert_eq!(
        untouched(cx, &editor),
        before,
        "text, selection, underline and layout"
    );
    assert_eq!(cx.read(|cx| marks.get_ranges(cx)), [CLUSTER, CLUSTER]);

    // The frame's edges are the cluster's: the test font gives the character one cell, and
    // the right edge is past the six-cell label after it.
    let (cell, framed) = editor.read_with(cx, |s, _| {
        let cell = s.range_to_bounds(&(0..1)).expect("laid out").size.width;
        (cell, s.range_to_bounds(&CLUSTER).expect("laid out"))
    });
    assert!(cell > px(0.));
    assert!(
        (framed.size.width - cell * 7.).abs() < px(0.01),
        "the character and its label: {framed:?}, cell {cell:?}"
    );

    cx.update(|cx| cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("old".into())));
    editor.update(cx, |s, cx| s.set_selected_range(0..SCRIPT.len(), cx));
    dispatch(cx, win, Copy);
    let copied = cx.update(|cx| cx.read_from_clipboard().and_then(|c| c.text()));
    assert_eq!(copied.as_deref(), Some(SCRIPT));
    dispatch(cx, win, Undo);
    assert_eq!(
        value(cx, &editor),
        SCRIPT,
        "a decoration is nothing to undo"
    );

    // Typing before the cluster moves the frame with it, and undo puts both back.
    editor.update(cx, |s, cx| s.set_selected_range(0..0, cx));
    cx.update_window(win, |_, w, cx| w.press("x", cx)).unwrap();
    frame(cx, win);
    assert_eq!(cx.read(|cx| marks.get_ranges(cx)), [10..13, 10..13]);
    dispatch(cx, win, Undo);
    assert_eq!(value(cx, &editor), SCRIPT);
    assert_eq!(cx.read(|cx| marks.get_ranges(cx)), [CLUSTER, CLUSTER]);
}
