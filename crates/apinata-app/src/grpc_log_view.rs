//! The log pane of a gRPC tab: the call's status badge, End stream, Clear, and one row per
//! kept event that opens to its full text.

use std::collections::HashMap;
use std::rc::Rc;

use apinata_core::GrpcEventKind;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Entity, FollowMode, FontWeight, ListAlignment, ListState,
    SharedString, Subscription, TestSupportExt as _, Window, div, list,
};

use crate::grpc_call_model::{GrpcCallModel, GrpcCallPhase, call_badge};
use crate::grpc_log::{grpc_expanded, grpc_row};
use crate::log_feed::omitted_label;
use crate::style;
use crate::ui::SolidRing as _;
use crate::ws_log_view::capped;

/// An expanded row's text, made once when the row opens.
#[derive(Clone)]
struct Pretty {
    text: SharedString,
    /// The note that says the text was capped.
    cap: Option<SharedString>,
}

/// Where the list last stood against the log: the attempt, the dropped count and the row count.
type Synced = (u64, u64, usize);

/// A gRPC tab's log pane over its [`GrpcCallModel`].
pub struct GrpcLogView {
    model: Entity<GrpcCallModel>,
    /// Expanded rows by `(attempt, seq)`, since a new call restarts its seqs.
    expanded: Rc<HashMap<(u64, u64), Pretty>>,
    rows: ListState,
    synced: Synced,
    _subs: Vec<Subscription>,
}

impl GrpcLogView {
    /// A pane showing `model`'s call log.
    pub fn new(model: Entity<GrpcCallModel>, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let synced = Self::position(&model, cx);
        // Rows are measured one by one because an expanded row is taller than the rest; the list
        // follows the newest row only while it already sits at the end.
        let rows = ListState::new(synced.2, ListAlignment::Top, style::WS_LOG_OVERDRAW);
        rows.set_follow_mode(FollowMode::Tail);
        let subs = vec![cx.observe(&model, |this, _, cx| {
            this.follow_log(cx);
            cx.notify();
        })];
        GrpcLogView {
            model,
            expanded: Rc::default(),
            rows,
            synced,
            _subs: subs,
        }
    }

    fn position(model: &Entity<GrpcCallModel>, cx: &App) -> Synced {
        let m = model.read(cx);
        (m.attempt(), m.log().dropped(), m.log().events().len())
    }

    // Within one call and with nothing evicted, the log only grows at its end, so new rows are
    // spliced on and a reader scrolled up stays put. A new call, an eviction or Clear starts over.
    fn follow_log(&mut self, cx: &mut Context<Self>) {
        let now = Self::position(&self.model, cx);
        if now == self.synced {
            return;
        }
        let (attempt, dropped, count) = self.synced;
        if now.0 == attempt && now.1 == dropped && now.2 >= count {
            self.rows.splice(count..count, now.2 - count);
        } else {
            self.rows.reset(now.2);
            let log = self.model.read(cx).log();
            let kept: Vec<(u64, u64)> = log.events().map(|e| (now.0, e.seq)).collect();
            Rc::make_mut(&mut self.expanded).retain(|k, _| kept.contains(k));
        }
        self.synced = now;
    }

    // Opening a row formats its data once and caps what is laid out.
    fn toggle(&mut self, ix: usize, key: (u64, u64), cx: &mut Context<Self>) {
        let expanded = Rc::make_mut(&mut self.expanded);
        if expanded.remove(&key).is_none() {
            let log = self.model.read(cx).log();
            let Some(event) = log.events().find(|e| e.seq == key.1) else {
                return;
            };
            let (text, cap) = capped(grpc_expanded(event));
            expanded.insert(key, Pretty { text, cap });
        }
        self.rows.remeasure_items(ix..ix + 1);
        cx.notify();
    }

    fn row(
        view: &Entity<Self>,
        model: &Entity<GrpcCallModel>,
        ix: usize,
        open: &HashMap<(u64, u64), Pretty>,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let m = model.read(cx);
        let event = m.log().events().nth(ix)?;
        let key = (m.attempt(), event.seq);
        let row = grpc_row(event);
        let body = open.get(&key).cloned();
        let theme = cx.theme();
        let (muted, border, mono) = (
            theme.muted_foreground,
            theme.border,
            theme.mono_font_family.clone(),
        );
        let tone = match event.kind {
            GrpcEventKind::Received => theme.foreground,
            GrpcEventKind::Sent { .. } => theme.primary.opacity(0.8),
            GrpcEventKind::Error => theme.danger,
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
                        .id(("grpc-row-cut", ix))
                        .test_support()
                        .flex_none()
                        .text_color(muted)
                        .aria_label("cut")
                        .child("cut"),
                )
            })
            .child(div().flex_none().text_color(muted).child(row.size));
        let pane = view.clone();
        let button = Button::new(("grpc-row", ix))
            .solid_ring(cx)
            .ghost()
            .size_full()
            .rounded_none()
            .px_2()
            .accessibility_label(name)
            .on_click(move |_, _, cx| pane.update(cx, |v, cx| v.toggle(ix, key, cx)))
            .child(line);
        let element = v_flex()
            .w_full()
            .border_b_1()
            .border_color(border)
            .child(div().h(style::EVENT_ROW_HEIGHT).w_full().child(button))
            .children(body.map(|pretty| {
                v_flex()
                    .w_full()
                    .px_2()
                    .pb_2()
                    .gap_1()
                    .text_size(style::TEXT_SMALL)
                    .child(
                        div()
                            .id(("grpc-row-body", ix))
                            .test_support()
                            .w_full()
                            .font_family(mono)
                            .aria_label(pretty.text.clone())
                            .child(pretty.text),
                    )
                    .children(pretty.cap.map(|note| {
                        div()
                            .id(("grpc-row-cap", ix))
                            .test_support()
                            .text_color(muted)
                            .aria_label(note.clone())
                            .child(note)
                    }))
            }));
        Some(element.into_any_element())
    }
}

impl Render for GrpcLogView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The frame can come before the model's observer runs, so take in the log here too.
        self.follow_log(cx);
        let model = self.model.read(cx);
        let badge = call_badge(model.phase());
        let dropped = usize::try_from(model.log().dropped()).unwrap_or(usize::MAX);
        let send_error = model.send_error().map(str::to_owned);
        let can_end = *model.phase() == GrpcCallPhase::Open && model.streams_input();

        let theme = cx.theme();
        let (muted, danger, border) = (theme.muted_foreground, theme.danger, theme.border);
        let view = cx.entity();
        let model = self.model.clone();
        let open = Rc::clone(&self.expanded);
        let rows = list(self.rows.clone(), move |ix, _, cx| {
            Self::row(&view, &model, ix, &open, cx).unwrap_or_else(|| div().into_any_element())
        })
        .size_full();

        let header = h_flex()
            .w_full()
            .gap_2()
            .items_center()
            .child(
                div()
                    .id("grpc-log-badge")
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(style::TEXT_SMALL)
                    .font_weight(FontWeight::MEDIUM)
                    .aria_label(badge.clone())
                    .child(badge),
            )
            .when(can_end, |h| {
                h.child(
                    Button::new("grpc-log-end-stream")
                        .solid_ring(cx)
                        .label("End stream")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.model.update(cx, |m, cx| m.half_close(cx));
                        })),
                )
            })
            .child(
                Button::new("grpc-log-clear")
                    .solid_ring(cx)
                    .label("Clear")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.model.update(cx, |m, cx| m.clear_log(cx));
                    })),
            );

        v_flex()
            .id("grpc-log")
            .test_support()
            .size_full()
            .min_h_0()
            .gap_1()
            .p_2()
            .child(header)
            .children(send_error.map(|error| {
                div()
                    .id("grpc-log-send-error")
                    .test_support()
                    .text_size(style::TEXT_SMALL)
                    .text_color(danger)
                    .aria_label(error.clone())
                    .child(error)
            }))
            .when(dropped > 0, |v| {
                let label = omitted_label(dropped, "event");
                v.child(
                    div()
                        .id("grpc-log-dropped")
                        .test_support()
                        .text_size(style::TEXT_SMALL)
                        .text_color(muted)
                        .aria_label(label.clone())
                        .child(label),
                )
            })
            .child(
                div()
                    .id("grpc-log-rows")
                    .test_support()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .border_t_1()
                    .border_color(border)
                    .child(rows),
            )
    }
}
