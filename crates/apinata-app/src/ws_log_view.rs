//! The log pane of a WebSocket tab: the connection badge, search, Clear, the rows of every
//! session the tab opened, and a one-line composer that sends typed text.

use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use apinata_core::{WsDirection, WsEvent};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Entity, FollowMode, FontWeight, Hsla, ListAlignment, ListOffset,
    ListState, SharedString, Subscription, TestSupportExt as _, Window, div, list, px,
};

use crate::body_text::format_size;
use crate::hidden_tokens::HiddenTokens as _;
use crate::log_feed::omitted_label;
use crate::response_pane::warning_rows;
use crate::style;
use crate::ui;
use crate::ui::SolidRing as _;
use crate::ws_log::{WsLog, expanded};
use crate::ws_model::{WsModel, WsPhase, badge};

/// Characters of an expanded row's text the pane lays out; the rest is left out with a note.
pub const EXPANDED_CAP: usize = 64 << 10;

/// An expanded row's text, made once when the row opens.
#[derive(Clone)]
pub(crate) struct Pretty {
    text: SharedString,
    /// The note that says the text was capped.
    cap: Option<SharedString>,
}

/// A WebSocket tab's log pane over its [`WsModel`].
pub struct WsLogView {
    model: Entity<WsModel>,
    search: Entity<InputState>,
    composer: Entity<InputState>,
    /// Whether the pane belongs to a Socket.IO tab, which never has a composer.
    socketio: bool,
    /// Expanded rows by `(generation, seq)`, so two sessions' equal seqs stay apart.
    expanded: Rc<HashMap<(u64, u64), Pretty>>,
    /// The lowercase search, empty when there is none.
    needle: String,
    /// Matching rows by their number in the log (see [`WsLog::appended`]); `None` with no search.
    matches: Option<Rc<VecDeque<u64>>>,
    rows: ListState,
    /// The log's `(appended, evicted)` the list last took in.
    synced: (u64, u64),
    _subs: Vec<Subscription>,
}

impl WsLogView {
    /// A pane showing `model`'s log and sending the composer's text through it.
    pub fn new(model: Entity<WsModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search messages"));
        let composer = crate::hidden_tokens::input(window, cx, |s| s.placeholder("Type a message"));
        let log = model.read(cx).log();
        let synced = (log.appended(), log.evicted());
        // Rows are measured one by one because an expanded row is taller than the rest; the list
        // follows the newest row only while it already sits at the end.
        let rows = ListState::new(
            log.events().len(),
            ListAlignment::Top,
            style::WS_LOG_OVERDRAW,
        );
        rows.set_follow_mode(FollowMode::Tail);
        let mut subs = vec![
            cx.observe(&model, |this, _, cx| {
                this.follow_log(cx);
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
        subs.extend(ui::remeasure_on_density(&rows, cx));
        WsLogView {
            model,
            search,
            composer,
            socketio: false,
            expanded: Rc::default(),
            needle: String::new(),
            matches: None,
            rows,
            synced,
            _subs: subs,
        }
    }

    /// Mark the pane as a Socket.IO tab's, which hides the composer before any connect.
    pub fn set_socketio(&mut self, socketio: bool, cx: &mut Context<Self>) {
        if self.socketio != socketio {
            self.socketio = socketio;
            cx.notify();
        }
    }

    fn shown_count(&self, log: &WsLog) -> usize {
        self.matches
            .as_ref()
            .map_or(log.events().len(), |m| m.len())
    }

    // A new search scans the whole log once and starts the list over.
    fn refind(&mut self, cx: &mut Context<Self>) {
        self.needle = self.search.read(cx).value().to_lowercase();
        let log = self.model.read(cx).log();
        self.matches = (!self.needle.is_empty()).then(|| {
            let base = log.evicted();
            let found = (log.find(&self.needle).into_iter()).map(|i| base + i as u64);
            Rc::new(found.collect())
        });
        self.synced = (log.appended(), log.evicted());
        self.rows.reset(self.shown_count(log));
    }

    // A batch only adds rows at the end and evicts rows from the front, so the list is spliced
    // at both ends and a reader scrolled up stays where they are. Only new rows are searched.
    fn follow_log(&mut self, cx: &mut Context<Self>) {
        let log = self.model.read(cx).log();
        let (appended, evicted) = (log.appended(), log.evicted());
        let was_appended = self.synced.0;
        if (appended, evicted) == self.synced {
            return;
        }
        let fresh = was_appended.max(evicted)..appended;
        let (gone, added) = match self.matches.as_mut() {
            None => log_change(self.synced, (appended, evicted)),
            Some(matches) => {
                let matches = Rc::make_mut(matches);
                let kept = matches.len();
                matches.retain(|&n| n >= evicted);
                let gone = kept - matches.len();
                let kept = matches.len();
                matches.extend(fresh.filter(|&n| {
                    usize::try_from(n - evicted).is_ok_and(|i| log.matches(i, &self.needle))
                }));
                (gone, matches.len() - kept)
            }
        };
        splice_ends(&self.rows, gone, added);
        // Rows that left the log take their expansion with them; keys grow in log order.
        let first = log.entry(0).map(|(g, e)| (g, e.seq));
        if self.expanded.keys().any(|k| first.is_none_or(|f| *k < f)) {
            Rc::make_mut(&mut self.expanded).retain(|k, _| first.is_some_and(|f| *k >= f));
        }
        self.synced = (appended, evicted);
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

    // Opening a row pretty-prints its data once and caps what is laid out.
    fn toggle(&mut self, shown_ix: usize, key: (u64, u64), cx: &mut Context<Self>) {
        let expanded = Rc::make_mut(&mut self.expanded);
        if expanded.remove(&key).is_none() {
            let log = self.model.read(cx).log();
            let Some((_, event)) = log.entries().find(|(g, e)| (*g, e.seq) == key) else {
                return;
            };
            expanded.insert(key, pretty(event));
            hold_header(&self.rows, shown_ix);
        }
        self.rows.remeasure_items(shown_ix..shown_ix + 1);
        cx.notify();
    }

    fn row(
        view: &Entity<Self>,
        model: &Entity<WsModel>,
        shown_ix: usize,
        log_ix: usize,
        open: &HashMap<(u64, u64), Pretty>,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let log = model.read(cx).log();
        let (generation, event) = log.entry(log_ix)?;
        let key = (generation, event.seq);
        let row = log.row(log_ix)?;
        let body = open.get(&key).cloned();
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
        // A failure row marks itself in the danger tone; its preview keeps the direction's.
        let mark = if row.error { theme.danger } else { tone };
        let mut name = format!("{} {} {}", row.marker, row.label, row.preview);
        if !row.warnings.is_empty() {
            name.push_str(", with warnings");
        }
        let line = h_flex()
            .size_full()
            .min_w_0()
            .items_center()
            .gap_2()
            .text_size(style::TEXT_SMALL)
            .font_family(mono.clone())
            .child(div().flex_none().text_color(mark).child(row.marker))
            .child(div().flex_none().text_color(muted).child(row.time))
            .when(!row.label.is_empty(), |l| {
                l.child(
                    div()
                        .flex_none()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(mark)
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
            .children(warned_marker(
                "ws-row-warned",
                shown_ix,
                row.warnings.len(),
                cx,
            ))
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
            .child(div().h(style::table_row(cx)).w_full().child(button))
            .children(body.map(|pretty| {
                let warnings = row_warnings("ws-row-warnings", shown_ix, row.warnings, muted);
                expanded_body(("ws-row-body", "ws-row-cap"), shown_ix, pretty, muted, mono)
                    .children(warnings)
            }));
        Some(element.into_any_element())
    }
}

impl Render for WsLogView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The frame can come before the model's observer runs, so take in the log here too.
        self.follow_log(cx);
        let model = self.model.read(cx);
        let phase = badge(model.phase());
        let total = model.log().events().len();
        let dropped = usize::try_from(model.log().dropped()).unwrap_or(usize::MAX);
        let send_error = model.shown_send_error();
        let warnings = model.warnings().to_vec();
        // A Socket.IO tab sends only its saved events, so it has no raw-text composer, connected
        // or not.
        let sio = self.socketio || model.is_sio();
        let evicted = model.log().evicted();
        let count = self.shown_count(model.log());
        // A safety net: follow_log keeps the list in step, so this reset should never run.
        if self.rows.item_count() != count {
            self.rows.reset(count);
        }
        let matches = self.matches.clone();

        let theme = cx.theme();
        let (muted, danger, border) = (theme.muted_foreground, theme.danger, theme.border);
        let view = cx.entity();
        let model = self.model.clone();
        let open = Rc::clone(&self.expanded);
        let rows = list(self.rows.clone(), move |k, _, cx| {
            let log_ix = match &matches {
                None => Some(k),
                Some(m) => m
                    .get(k)
                    .and_then(|n| usize::try_from(n.checked_sub(evicted)?).ok()),
            };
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
                        this.model.update(cx, |m, cx| m.clear_log(cx));
                    })),
            );

        let composer = (!sio).then(|| {
            h_flex()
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
                            Input::new(&self.composer)
                                .hidden_tokens()
                                .unmarked_badge("ws-composer", &self.composer, cx)
                                .bg(ui::field_fill(false, cx)),
                            &self.composer,
                        )),
                )
                .child(
                    Button::new("ws-composer-send")
                        .solid_ring(cx)
                        .label("Send")
                        .on_click(
                            cx.listener(|this, _, window, cx| this.send_composer(window, cx)),
                        ),
                )
        });

        v_flex()
            .id("ws-log")
            .test_support()
            .size_full()
            .min_h_0()
            .gap_1()
            .p_2()
            .child(header)
            .children(warning_rows("ws-warning", warnings, cx))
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
                    .id("ws-log-rows")
                    .test_support()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .border_t_1()
                    .border_color(border)
                    .child(rows),
            )
            .children(composer)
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

/// Rows that left the front and joined the end of a log between two of its `(appended,
/// evicted)` counts, where Clear and the caps count as eviction.
pub(crate) fn log_change(was: (u64, u64), now: (u64, u64)) -> (usize, usize) {
    let ((was_appended, was_evicted), (appended, evicted)) = (was, now);
    let gone = evicted.min(was_appended).saturating_sub(was_evicted);
    let added = appended.saturating_sub(was_appended.max(evicted));
    (
        usize::try_from(gone).unwrap_or(usize::MAX),
        usize::try_from(added).unwrap_or(0),
    )
}

/// Drops `gone` rows from the list's front and adds `added` at its end, so a reader scrolled up
/// stays on the row they were reading.
pub(crate) fn splice_ends(rows: &ListState, gone: usize, added: usize) {
    let before = rows.item_count();
    let gone = gone.min(before);
    rows.splice(0..gone, 0);
    rows.splice(before - gone..before - gone, added);
}

/// The expanded text of `event`, cut to [`EXPANDED_CAP`] characters with a note saying so.
/// Pins the list where it stands as row `ix` opens, so the row grows downward from a header
/// that stays in view. Pinning stops the list following its end until the reader scrolls back
/// to the bottom; a header partly above the top is brought fully into view.
pub(crate) fn hold_header(rows: &ListState, ix: usize) {
    let top = rows.logical_scroll_top();
    let top = if ix <= top.item_ix {
        ListOffset {
            item_ix: ix,
            offset_in_item: px(0.),
        }
    } else {
        top
    };
    rows.scroll_to(top);
}

fn pretty(event: &WsEvent) -> Pretty {
    capped(expanded(event))
}

/// `full` cut to [`EXPANDED_CAP`] characters, with a note saying so when it was. The text is
/// untrusted, so its hidden characters are marked; the note's sizes are of the real bytes.
pub(crate) fn capped(full: String) -> Pretty {
    match full.char_indices().nth(EXPANDED_CAP) {
        None => Pretty {
            text: ui::display_safe(full).into(),
            cap: None,
        },
        Some((end, _)) => Pretty {
            cap: Some(
                format!(
                    "Showing the first {} of {}.",
                    format_size(end as u64),
                    format_size(full.len() as u64)
                )
                .into(),
            ),
            text: ui::display_safe(full[..end].to_owned()).into(),
        },
    }
}

/// The mark beside a row's size when its message carried warnings, with id `(id, ix)`;
/// none for a clean row.
pub(crate) fn warned_marker(
    id: &'static str,
    ix: usize,
    count: usize,
    cx: &App,
) -> Option<impl IntoElement> {
    let label = match count {
        0 => return None,
        1 => "1 warning".to_owned(),
        n => format!("{n} warnings"),
    };
    Some(
        div()
            .id((id, ix))
            .test_support()
            .flex_none()
            .aria_label(label)
            .child(
                Icon::new(IconName::TriangleAlert)
                    .xsmall()
                    .text_color(cx.theme().warning),
            ),
    )
}

/// An opened row's warning lines, one muted line each and all of them as the label of id
/// `(id, ix)`; none for a clean row.
pub(crate) fn row_warnings(
    id: &'static str,
    ix: usize,
    lines: Vec<String>,
    muted: Hsla,
) -> Option<impl IntoElement> {
    if lines.is_empty() {
        return None;
    }
    Some(
        v_flex()
            .id((id, ix))
            .test_support()
            .w_full()
            .text_color(muted)
            .aria_label(lines.join("\n"))
            .children(lines.into_iter().map(|line| div().child(line))),
    )
}

/// The text under an expanded log row, with ids `(ids.0, ix)` for the text and `(ids.1, ix)` for
/// the cap note.
pub(crate) fn expanded_body(
    ids: (&'static str, &'static str),
    ix: usize,
    pretty: Pretty,
    muted: Hsla,
    mono: SharedString,
) -> gpui_kit::Div {
    v_flex()
        .w_full()
        .px_2()
        .pb_2()
        .gap_1()
        .text_size(style::TEXT_SMALL)
        .child(
            div()
                .id((ids.0, ix))
                .test_support()
                .w_full()
                .font_family(mono)
                .aria_label(pretty.text.clone())
                .child(pretty.text),
        )
        .children(pretty.cap.map(|note| {
            div()
                .id((ids.1, ix))
                .test_support()
                .text_color(muted)
                .aria_label(note.clone())
                .child(note)
        }))
}
