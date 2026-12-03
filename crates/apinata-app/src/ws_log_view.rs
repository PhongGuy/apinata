//! The log pane of a WebSocket tab: the connection badge, search, Clear, the rows of every
//! session the tab opened, and a one-line composer that sends typed text.

use std::collections::HashSet;
use std::rc::Rc;

use apinata_core::WsDirection;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Entity, FollowMode, FontWeight, ListAlignment, ListState,
    Subscription, TestSupportExt as _, Window, div, list,
};

use crate::log_feed::omitted_label;
use crate::style;
use crate::ui;
use crate::ui::SolidRing as _;
use crate::ws_log::{expanded, ws_row};
use crate::ws_model::{WsModel, WsPhase, badge};

/// What the list state was last told about the shown rows, so appends grow it in place and
/// anything else resets it.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Listed {
    count: usize,
    first: Option<(u64, u64)>,
    filtered: bool,
}

/// A WebSocket tab's log pane over its [`WsModel`].
pub struct WsLogView {
    model: Entity<WsModel>,
    search: Entity<InputState>,
    composer: Entity<InputState>,
    /// Expanded rows by `(generation, seq)`, so two sessions' equal seqs stay apart.
    expanded: HashSet<(u64, u64)>,
    /// Log indexes matching the search; `None` while the search is empty.
    matches: Option<Rc<Vec<usize>>>,
    rows: ListState,
    listed: Option<Listed>,
    _subs: Vec<Subscription>,
}

impl WsLogView {
    /// A pane showing `model`'s log and sending the composer's text through it.
    pub fn new(model: Entity<WsModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search messages"));
        let composer = cx.new(|cx| InputState::new(window, cx).placeholder("Type a message"));
        // Rows are measured one by one because an expanded row is taller than the rest; the list
        // follows the newest row only while it already sits at the end.
        let rows = ListState::new(0, ListAlignment::Top, style::WS_LOG_OVERDRAW);
        rows.set_follow_mode(FollowMode::Tail);
        let subs = vec![
            cx.observe(&model, |this, _, cx| {
                this.refind(cx);
                cx.notify();
            }),
            cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.refind(cx);
                    cx.notify();
                }
            }),
            cx.subscribe_in(
                &composer,
                window,
                |this, _, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        this.send_composer(window, cx);
                    }
                },
            ),
        ];
        WsLogView {
            model,
            search,
            composer,
            expanded: HashSet::new(),
            matches: None,
            rows,
            listed: None,
            _subs: subs,
        }
    }

    fn refind(&mut self, cx: &mut Context<Self>) {
        let query = self.search.read(cx).value().to_string();
        self.matches = (!query.is_empty()).then(|| Rc::new(self.model.read(cx).log().find(&query)));
    }

    fn send_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.composer.read(cx).value().to_string();
        if text.is_empty() {
            return;
        }
        // Text the model refused stays in the field, so it can go out once connected.
        let open = *self.model.read(cx).phase() == WsPhase::Open;
        self.model.update(cx, |m, cx| m.send_text(text, cx));
        if open {
            self.composer
                .update(cx, |c, cx| c.set_value("", window, cx));
        }
    }

    fn toggle(&mut self, shown_ix: usize, key: (u64, u64), cx: &mut Context<Self>) {
        if !self.expanded.remove(&key) {
            self.expanded.insert(key);
        }
        self.rows.remeasure_items(shown_ix..shown_ix + 1);
        cx.notify();
    }

    // Appends to an unfiltered log grow the list in place, keeping its scroll; a search, a
    // Clear or rows evicted from the front reset it.
    fn sync_rows(&mut self, count: usize, cx: &App) {
        let first = self
            .model
            .read(cx)
            .log()
            .entries()
            .next()
            .map(|(g, e)| (g, e.seq));
        let now = Listed {
            count,
            first,
            filtered: self.matches.is_some(),
        };
        match self.listed {
            Some(was) if was == now => {}
            Some(was)
                if !was.filtered && !now.filtered && was.first == first && count > was.count =>
            {
                self.rows.splice(was.count..was.count, count - was.count);
            }
            _ => self.rows.reset(count),
        }
        self.listed = Some(now);
    }

    fn row(
        view: &Entity<Self>,
        model: &Entity<WsModel>,
        shown_ix: usize,
        log_ix: usize,
        open: &HashSet<(u64, u64)>,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let (generation, event) = model.read(cx).log().entries().nth(log_ix)?;
        let key = (generation, event.seq);
        let row = ws_row(event);
        let body = open.contains(&key).then(|| expanded(event));
        let direction = event.direction;
        let theme = cx.theme();
        let (muted, border, mono) = (
            theme.muted_foreground,
            theme.border,
            theme.mono_font_family.clone(),
        );
        let tone = match direction {
            WsDirection::Incoming => theme.foreground,
            WsDirection::Outgoing => theme.primary.opacity(0.8),
            _ => muted,
        };
        let name = format!("{} {} {}", row.marker, row.label, row.preview);
        let line = h_flex()
            .size_full()
            .min_w_0()
            .items_center()
            .gap_2()
            .text_size(style::TEXT_SMALL)
            .font_family(mono.clone())
            .child(div().flex_none().text_color(tone).child(row.marker))
            .child(div().flex_none().text_color(muted).child(row.time))
            .when(!row.label.is_empty(), |l| {
                l.child(
                    div()
                        .flex_none()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(tone)
                        .child(row.label),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(tone)
                    .child(row.preview),
            )
            .when(row.truncated, |l| {
                l.child(
                    div()
                        .id(("ws-row-cut", shown_ix))
                        .test_support()
                        .flex_none()
                        .text_color(muted)
                        .aria_label("cut")
                        .child("cut"),
                )
            })
            .child(div().flex_none().text_color(muted).child(row.size));
        let pane = view.clone();
        let button = Button::new(("ws-row", shown_ix))
            .solid_ring(cx)
            .ghost()
            .size_full()
            .rounded_none()
            .px_2()
            .accessibility_label(name)
            .on_click(move |_, _, cx| pane.update(cx, |v, cx| v.toggle(shown_ix, key, cx)))
            .child(line);
        let element = v_flex()
            .w_full()
            .border_b_1()
            .border_color(border)
            .child(div().h(style::EVENT_ROW_HEIGHT).w_full().child(button))
            .children(body.map(|text| {
                div()
                    .id(("ws-row-body", shown_ix))
                    .test_support()
                    .w_full()
                    .px_2()
                    .pb_2()
                    .text_size(style::TEXT_SMALL)
                    .font_family(mono)
                    .aria_label(text.clone())
                    .child(text)
            }));
        Some(element.into_any_element())
    }
}

impl Render for WsLogView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.model.read(cx);
        let phase = badge(model.phase());
        let total = model.log().events().len();
        let dropped = usize::try_from(model.log().dropped()).unwrap_or(usize::MAX);
        let send_error = model.send_error().map(str::to_owned);
        let matches = self.matches.clone();
        let count = matches.as_ref().map_or(total, |m| m.len());
        self.sync_rows(count, cx);

        let theme = cx.theme();
        let (muted, danger, border) = (theme.muted_foreground, theme.danger, theme.border);
        let view = cx.entity();
        let model = self.model.clone();
        let open = self.expanded.clone();
        let rows = list(self.rows.clone(), move |k, _, cx| {
            let log_ix = matches.as_ref().map_or(Some(k), |m| m.get(k).copied());
            log_ix
                .and_then(|ix| Self::row(&view, &model, k, ix, &open, cx))
                .unwrap_or_else(|| div().into_any_element())
        })
        .size_full();

        let header = h_flex()
            .w_full()
            .gap_2()
            .items_center()
            .child(
                div()
                    .id("ws-badge")
                    .test_support()
                    .flex_none()
                    .text_size(style::TEXT_SMALL)
                    .font_weight(FontWeight::MEDIUM)
                    .aria_label(phase.clone())
                    .child(phase),
            )
            .child(
                div()
                    .id("ws-log-search")
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .pr(style::SPACE_1)
                    .aria_label("Search messages")
                    .child(ui::padded_input(
                        Input::new(&self.search)
                            .small()
                            .bg(ui::field_fill(false, cx)),
                        &self.search,
                    )),
            )
            .when(self.matches.is_some(), |h| {
                let label = format!("{count} of {total}");
                h.child(
                    div()
                        .id("ws-log-matches")
                        .test_support()
                        .flex_none()
                        .text_size(style::TEXT_SMALL)
                        .text_color(muted)
                        .aria_label(label.clone())
                        .child(label),
                )
            })
            .child(
                Button::new("ws-log-clear")
                    .solid_ring(cx)
                    .label("Clear")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.expanded.clear();
                        this.model.update(cx, |m, cx| m.clear_log(cx));
                    })),
            );

        let composer = h_flex()
            .w_full()
            .gap_2()
            .items_center()
            .child(
                div()
                    .id("ws-composer")
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .aria_label("Message")
                    .child(ui::padded_input(
                        Input::new(&self.composer).bg(ui::field_fill(false, cx)),
                        &self.composer,
                    )),
            )
            .child(
                Button::new("ws-composer-send")
                    .solid_ring(cx)
                    .label("Send")
                    .on_click(cx.listener(|this, _, window, cx| this.send_composer(window, cx))),
            );

        v_flex()
            .id("ws-log")
            .test_support()
            .size_full()
            .min_h_0()
            .gap_1()
            .p_2()
            .child(header)
            .when(dropped > 0, |v| {
                let label = omitted_label(dropped, "event");
                v.child(
                    div()
                        .id("ws-log-dropped")
                        .test_support()
                        .text_size(style::TEXT_SMALL)
                        .text_color(muted)
                        .aria_label(label.clone())
                        .child(label),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .border_t_1()
                    .border_color(border)
                    .child(rows),
            )
            .child(composer)
            .children(send_error.map(|error| {
                div()
                    .id("ws-send-error")
                    .test_support()
                    .text_size(style::TEXT_SMALL)
                    .text_color(danger)
                    .aria_label(error.clone())
                    .child(error)
            }))
    }
}
