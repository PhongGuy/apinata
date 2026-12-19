//! The launch consent dialog: the command line a stdio MCP item would run, every part shown
//! whole in a scrolling list under the question.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme, WindowExt, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    App, FocusHandle, InteractiveElement, ParentElement, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled, TestSupportExt, Window, div, relative,
};

use crate::confirm::{Ask, Quoted};
use crate::mcp_launch::{LaunchRow, warning_summary};
use crate::ui::{SolidRing as _, dialog_footer};

/// One open question, so its owner can take back this question alone and not whichever
/// dialog happens to be on top.
#[derive(Clone, Default)]
pub struct Question(Rc<QuestionState>);

#[derive(Default)]
struct QuestionState {
    // The kit dialog's own focus node, focused as it opens: holding focus means on top.
    host: RefCell<Option<FocusHandle>>,
    withdrawn: Cell<bool>,
    closed: Cell<bool>,
}

impl Question {
    /// Takes the question back unanswered: it closes now when on top, else as soon as it
    /// surfaces, and never opens if it has not yet. Its answer channel then yields nothing.
    pub fn withdraw(&self, window: &mut Window, cx: &mut App) {
        self.0.withdrawn.set(true);
        self.close_if_on_top(window, cx);
    }

    /// Whether the owner took the question back, so a dialog not yet open never opens.
    pub(crate) fn is_withdrawn(&self) -> bool {
        self.0.withdrawn.get()
    }

    /// From the dialog builder each frame: a question withdrawn while covered closes on the
    /// first frame it is on top again.
    pub(crate) fn on_frame(&self, window: &mut Window, cx: &mut App) {
        if self.0.withdrawn.get() && !self.0.closed.get() {
            let watch = self.clone();
            window.defer(cx, move |window, cx| watch.close_if_on_top(window, cx));
        }
    }

    /// After the dialog opens: remembers its focus node, so `withdraw` closes this dialog alone.
    pub(crate) fn record_host(&self, window: &Window, cx: &App) {
        *self.0.host.borrow_mut() = window.focused(cx);
    }

    fn close_if_on_top(&self, window: &mut Window, cx: &mut App) {
        let state = &self.0;
        let on_top = (state.host.borrow().as_ref()).is_some_and(|h| h.contains_focused(window, cx));
        if state.withdrawn.get() && !state.closed.get() && on_top {
            state.closed.set(true);
            window.close_dialog(cx);
        }
    }
}

/// One command line in a list question, headed by what starts it.
#[derive(Debug, Clone)]
pub struct LaunchGroup {
    /// The names of the items that start this line.
    pub heading: String,
    /// A remark shown under the heading.
    pub note: Option<String>,
    /// The line, one row per part.
    pub rows: Vec<LaunchRow>,
}

/// A group as the builder draws it; the single-line question has no heading.
struct Group {
    heading: Option<SharedString>,
    note: Option<SharedString>,
    rows: Vec<Row>,
}

/// A row as the builder draws it.
struct Row {
    label: SharedString,
    value: SharedString,
    note: Option<SharedString>,
    warning: Option<SharedString>,
}

fn group(heading: Option<String>, note: Option<String>, rows: Vec<LaunchRow>) -> Group {
    Group {
        heading: heading.map(Into::into),
        note: note.map(Into::into),
        rows: rows
            .into_iter()
            .map(|r| Row {
                label: r.label.into(),
                value: r.value.into(),
                note: r.note.map(Into::into),
                warning: r.warning.map(Into::into),
            })
            .collect(),
    }
}

/// Opens `ask` over a scrolling list of `rows` (id `mcp-launch-rows`), as `confirm::ask` opens
/// its modal; Enter answers `ask.default`, Escape `ask.cancel`. Yields the chosen index once.
pub fn open(
    ask: Ask,
    rows: Vec<LaunchRow>,
    window: &mut Window,
    cx: &mut App,
) -> (async_channel::Receiver<usize>, Question) {
    let summary = warning_summary(&rows.iter().collect::<Vec<_>>()).map(Into::into);
    build(
        ask,
        vec![group(None, None, rows)],
        Vec::new(),
        summary,
        window,
        cx,
    )
}

/// As `open`, the list grouped (heading id ("run-launch-group", ix)), then `notes`
/// (id ("run-launch-note", ix)) under the list.
pub fn open_list(
    ask: Ask,
    groups: Vec<LaunchGroup>,
    notes: Vec<String>,
    window: &mut Window,
    cx: &mut App,
) -> (async_channel::Receiver<usize>, Question) {
    let all: Vec<&LaunchRow> = groups.iter().flat_map(|g| &g.rows).collect();
    let summary = warning_summary(&all).map(Into::into);
    let groups = (groups.into_iter())
        .map(|g| group(Some(g.heading), g.note, g.rows))
        .collect();
    let notes = notes.into_iter().map(Into::into).collect();
    build(ask, groups, notes, summary, window, cx)
}

fn build(
    ask: Ask,
    groups: Vec<Group>,
    notes: Vec<SharedString>,
    summary: Option<SharedString>,
    window: &mut Window,
    cx: &mut App,
) -> (async_channel::Receiver<usize>, Question) {
    // A one-slot channel and try_send: whichever answer lands first wins, later ones drop.
    let (tx, rx) = async_channel::bounded(1);
    let question = Question::default();
    let this = question.clone();
    let scroll = ScrollHandle::new();
    window.defer(cx, move |window, cx| {
        if this.is_withdrawn() {
            return;
        }
        let nested = window.has_active_dialog(cx);
        let watch = this.clone();
        // The builder runs every frame, so each handler clones what it captures.
        crate::ui::open_dialog(window, cx, move |dialog, window, cx| {
            watch.on_frame(window, cx);
            // The list scrolls in what the titled body leaves after the detail, the summary
            // (two clamped lines and a gap) and the footer.
            let header = if ask.detail.is_some() { 3. } else { 1. };
            let room = crate::dialog_frame::titled_body_room(window)
                - window.rem_size() * header
                - window.rem_size() * if summary.is_some() { 3. } else { 0. }
                - window.rem_size() * 2.5
                - window.rem_size() * 2.5 * notes.len() as f32
                - crate::style::resolve(crate::style::DIALOG_FOOTER_GAP, window)
                - crate::style::FOCUS_RING_ROOM;
            let dialog = if nested {
                crate::dialog_frame::place_nested(dialog, window)
            } else {
                crate::dialog_frame::place(dialog, window)
            };
            let cancel = {
                let tx = tx.clone();
                let ix = ask.cancel;
                move |_: &_, _: &mut Window, _: &mut App| {
                    let _ = tx.try_send(ix);
                    true
                }
            };
            // Enter closes at once like the buttons, so focus returns before the answer moves it.
            let enter = {
                let tx = tx.clone();
                let default = ask.default;
                move |_: &_, window: &mut Window, cx: &mut App| {
                    let _ = tx.try_send(default);
                    window.close_dialog(cx);
                    false
                }
            };
            let mut buttons: Vec<Button> = ask
                .choices
                .iter()
                .enumerate()
                .map(|(ix, c)| {
                    let tx = tx.clone();
                    Button::new(c.id)
                        .solid_ring(cx)
                        .label(c.label.shown())
                        .when(c.danger, |b| b.danger())
                        .when(!c.danger && ix == ask.default, |b| b.primary())
                        .on_click(move |_, window, cx| {
                            let _ = tx.try_send(ix);
                            window.close_dialog(cx);
                        })
                })
                .collect();
            let last = buttons.pop();
            let muted = cx.theme().muted_foreground;
            let warning = cx.theme().warning;
            let mono = cx.theme().mono_font_family.clone();
            let border = cx.theme().border;
            // Each part reads as its label, then its value whole in a wrapping code block,
            // then where the value came from. Row ids count on across groups, so they stay unique.
            let mut first_row = 0;
            let list = v_flex()
                .gap_4()
                .children(groups.iter().enumerate().map(|(gix, g)| {
                    let start = first_row;
                    first_row += g.rows.len();
                    let rows = v_flex().gap_3().children(g.rows.iter().enumerate().map(
                        |(
                            ix,
                            Row {
                                label,
                                value,
                                note,
                                warning: alert,
                            },
                        )| {
                            let ix = start + ix;
                            v_flex()
                                .gap_1()
                                .child(
                                    div()
                                        .id(("mcp-launch-label", ix))
                                        .test_support()
                                        .aria_label(label.clone())
                                        .text_size(crate::style::TEXT_SMALL)
                                        .text_color(muted)
                                        .child(label.clone()),
                                )
                                .child(
                                    div()
                                        .id(("mcp-launch-value", ix))
                                        .test_support()
                                        .aria_label(value.clone())
                                        .p_2()
                                        .border_1()
                                        .border_color(border)
                                        .font_family(mono.clone())
                                        .whitespace_normal()
                                        .child(value.clone()),
                                )
                                .when_some(note.clone(), |el, note| {
                                    el.child(
                                        div()
                                            .id(("mcp-launch-note", ix))
                                            .test_support()
                                            .aria_label(note.clone())
                                            .text_size(crate::style::TEXT_SMALL)
                                            .text_color(muted)
                                            .child(note),
                                    )
                                })
                                .when_some(alert.clone(), |el, alert| {
                                    el.child(
                                        div()
                                            .id(("mcp-launch-warning", ix))
                                            .test_support()
                                            .aria_label(alert.clone())
                                            .text_size(crate::style::TEXT_SMALL)
                                            .text_color(warning)
                                            .child(alert),
                                    )
                                })
                        },
                    ));
                    v_flex()
                        .gap_2()
                        .when_some(g.heading.clone(), |el, heading| {
                            el.child(
                                div()
                                    .id(("run-launch-group", gix))
                                    .test_support()
                                    .aria_label(heading.clone())
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .child(heading),
                            )
                        })
                        .when_some(g.note.clone(), |el, note| {
                            el.child(
                                div()
                                    .id(("run-launch-group-note", gix))
                                    .test_support()
                                    .aria_label(note.clone())
                                    .text_size(crate::style::TEXT_SMALL)
                                    .text_color(muted)
                                    .child(note),
                            )
                        })
                        .child(rows)
                }));
            dialog
                .title(ask.title.shown())
                .close_button(false)
                .on_ok(enter)
                .on_cancel(cancel)
                .child(
                    v_flex()
                        .id("mcp-launch-dialog")
                        .aria_label(ask.title.shown())
                        .test_support()
                        .gap_2()
                        .when_some(ask.detail.as_ref().map(Quoted::shown), |el, detail| {
                            el.child(
                                div()
                                    .id("mcp-launch-detail")
                                    .test_support()
                                    .aria_label(detail.clone())
                                    .text_color(muted)
                                    .child(detail),
                            )
                        })
                        // Above the scroll so the red allows are explained without scrolling;
                        // a long summary cuts at two lines, and each row keeps its own warning.
                        .when_some(summary.clone(), |el, summary| {
                            el.child(
                                div()
                                    .id("mcp-launch-summary")
                                    .test_support()
                                    .aria_label(summary.clone())
                                    .text_size(crate::style::TEXT_SMALL)
                                    .text_color(warning)
                                    .line_height(relative(1.15))
                                    .line_clamp(2)
                                    .text_ellipsis()
                                    .child(summary),
                            )
                        })
                        .child(
                            div()
                                .relative()
                                .child(
                                    div()
                                        .id("mcp-launch-rows")
                                        .test_support()
                                        .max_h(room.max(window.rem_size() * 5.))
                                        .overflow_y_scroll()
                                        .track_scroll(&scroll)
                                        .child(list),
                                )
                                .vertical_scrollbar(&scroll),
                        )
                        .children(notes.iter().enumerate().map(|(ix, note)| {
                            div()
                                .id(("run-launch-note", ix))
                                .test_support()
                                .aria_label(note.clone())
                                .text_size(crate::style::TEXT_SMALL)
                                .text_color(muted)
                                .child(note.clone())
                        }))
                        .when_some(last, |el, last| {
                            el.child(dialog_footer(None, buttons, last))
                        }),
                )
        });
        this.record_host(window, cx);
    });
    (rx, question)
}
