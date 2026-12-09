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
    StatefulInteractiveElement as _, Styled, TestSupportExt, Window, div,
};

use crate::confirm::Ask;
use crate::mcp_launch::LaunchRow;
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

    fn close_if_on_top(&self, window: &mut Window, cx: &mut App) {
        let state = &self.0;
        let on_top = (state.host.borrow().as_ref()).is_some_and(|h| h.contains_focused(window, cx));
        if state.withdrawn.get() && !state.closed.get() && on_top {
            state.closed.set(true);
            window.close_dialog(cx);
        }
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
    // A one-slot channel and try_send: whichever answer lands first wins, later ones drop.
    let (tx, rx) = async_channel::bounded(1);
    let question = Question::default();
    let this = question.clone();
    let rows: Vec<(SharedString, SharedString, Option<SharedString>)> = rows
        .into_iter()
        .map(|r| (r.label.into(), r.value.into(), r.note.map(Into::into)))
        .collect();
    let scroll = ScrollHandle::new();
    window.defer(cx, move |window, cx| {
        if this.0.withdrawn.get() {
            return;
        }
        let nested = window.has_active_dialog(cx);
        let watch = this.clone();
        // The builder runs every frame, so each handler clones what it captures.
        crate::ui::open_dialog(window, cx, move |dialog, window, cx| {
            // A question withdrawn while covered closes on the first frame it is on top again.
            if watch.0.withdrawn.get() && !watch.0.closed.get() {
                let watch = watch.clone();
                window.defer(cx, move |window, cx| watch.close_if_on_top(window, cx));
            }
            // The list scrolls in what the titled body leaves after the detail and the footer.
            let header = if ask.detail.is_some() { 3. } else { 1. };
            let room = crate::dialog_frame::titled_body_room(window)
                - window.rem_size() * header
                - window.rem_size() * 2.5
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
                        .label(c.label.clone())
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
            let mono = cx.theme().mono_font_family.clone();
            let border = cx.theme().border;
            // Each part reads as its label, then its value whole in a wrapping code block,
            // then where the value came from.
            let list = v_flex().gap_3().children(rows.iter().enumerate().map(
                |(ix, (label, value, note))| {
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
                },
            ));
            dialog
                .title(ask.title.clone())
                .close_button(false)
                .on_ok(enter)
                .on_cancel(cancel)
                .child(
                    v_flex()
                        .id("mcp-launch-dialog")
                        .aria_label(ask.title.clone())
                        .test_support()
                        .gap_2()
                        .when_some(ask.detail.clone(), |el, detail| {
                            el.child(
                                div()
                                    .id("mcp-launch-detail")
                                    .test_support()
                                    .aria_label(detail.clone())
                                    .text_color(muted)
                                    .child(detail),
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
                        .when_some(last, |el, last| {
                            el.child(dialog_footer(None, buttons, last))
                        }),
                )
        });
        *this.0.host.borrow_mut() = window.focused(cx);
    });
    (rx, question)
}
