//! The output pane of an MCP tab: the session badge, the last call's result as labelled
//! read-only blocks, the last tool call's checks, and the session log as rows.

use std::collections::HashMap;
use std::rc::Rc;
use std::time::SystemTime;

use apinata_core::McpDirection;
use gpui_kit::component::Size;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Editor, EditorState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Entity, FollowMode, FontWeight, ListAlignment, ListState, Pixels,
    Point, ScrollHandle, Subscription, TestSupportExt as _, Window, div, list, px, relative,
};

use crate::log_feed::omitted_label;
use crate::mcp_log::{mcp_expanded, mcp_row};
use crate::mcp_model::{McpCallOutcome, McpModel, McpPhase, McpSubject, badge};
use crate::response_pane::{TestFilter, warning_lines, warning_rows};
use crate::style::{self, SPACE_1, SPACE_2};
use crate::tests_view::{tests_badge, tests_badge_text, tests_tone, tests_view};
use crate::ui;
use crate::ui::SolidRing as _;
use crate::ws_log_view::{Pretty, capped, expanded_body, hold_header};

/// The tabs of an MCP tab's output pane, in strip order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpOutputTab {
    /// The last call's result blocks.
    Result,
    /// The last tool call's after-call script, tests and assertions.
    Tests,
    /// The session log.
    Log,
}

// What the Tests tab says when the last call leaves nothing to check.
const TESTS_NO_CALL: &str = "Call a tool to run its tests.";
const TESTS_NOT_A_TOOL: &str = "Tests run on tool calls only.";
const TESTS_NO_ANSWER: &str = "No tests ran: the call did not return.";
const TESTS_NO_CHECK: &str = "No tests ran: the check did not finish.";
const TESTS_CANCELLED: &str = "No tests ran: the call was cancelled.";
const TESTS_SCRIPTS_OFF: &str =
    "Scripts did not run, so the after-call script and tests were not checked.";

/// An MCP tab's output pane over its [`McpModel`], with Result, Tests and Log tabs.
pub struct McpOutputView {
    model: Entity<McpModel>,
    tab: McpOutputTab,
    /// The Tests tab's verdict filter, kept across calls.
    tests_filter: Option<TestFilter>,
    /// One read-only editor per block of the shown outcome, with the block's label.
    blocks: Vec<(String, Entity<EditorState>)>,
    // Each block's hidden character scan, in block order.
    block_hidden: Vec<crate::hidden_inlays::Watched>,
    /// Re-renders on each block editor's layout, since a block's height follows its rows.
    block_subs: Vec<Subscription>,
    /// The outcome the blocks were built from.
    shown_call: Option<McpCallOutcome>,
    /// The result column's scroll position.
    scroll: ScrollHandle,
    /// Whether the block editors wrap long lines, following the Preferences default.
    wrap: bool,
    rows: ListState,
    /// Expanded log rows by event seq; a log that starts over closes them all.
    expanded: Rc<HashMap<u64, Pretty>>,
    /// The log's `(kept events, next seq, first event)` the list last took in.
    synced: (usize, u64, Option<(u64, SystemTime)>),
    was_calling: bool,
    was_failed: bool,
    _subs: Vec<Subscription>,
}

impl McpOutputView {
    /// A pane showing `model`'s badge, last result and log, on the Result tab.
    pub fn new(model: Entity<McpModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let rows = ListState::new(0, ListAlignment::Top, style::WS_LOG_OVERDRAW);
        rows.set_follow_mode(FollowMode::Tail);
        let mut subs = vec![cx.observe_in(&model, window, |this, _, window, cx| {
            this.sync(window, cx);
        })];
        if let Some(app) = cx.try_global::<crate::app::AppState>() {
            let settings = app.settings.clone();
            subs.push(cx.observe_in(&settings, window, |this, _, window, cx| {
                this.follow_wrap(window, cx);
            }));
        }
        subs.extend(ui::remeasure_on_density(&rows, cx));
        let mut view = McpOutputView {
            model,
            tab: McpOutputTab::Result,
            tests_filter: None,
            blocks: Vec::new(),
            block_hidden: Vec::new(),
            block_subs: Vec::new(),
            shown_call: None,
            scroll: ScrollHandle::new(),
            wrap: crate::settings::wrap_editors(cx),
            rows,
            expanded: Rc::default(),
            synced: (0, 0, None),
            was_calling: false,
            was_failed: false,
            _subs: subs,
        };
        view.sync(window, cx);
        view
    }

    /// Whether the block editors wrap long lines.
    pub fn wrap(&self) -> bool {
        self.wrap
    }

    /// The text of result block `ix`, as its read-only editor holds it.
    pub fn block_text(&self, ix: usize, cx: &App) -> Option<String> {
        let (_, state) = self.blocks.get(ix)?;
        Some(state.read(cx).value().to_string())
    }

    /// The result column's scroll handle.
    pub fn result_scroll(&self) -> &ScrollHandle {
        &self.scroll
    }

    /// Whether the Log tab is showing.
    pub fn showing_log(&self) -> bool {
        self.tab == McpOutputTab::Log
    }

    /// Whether the Tests tab is showing.
    pub fn showing_tests(&self) -> bool {
        self.tab == McpOutputTab::Tests
    }

    /// Shows the Log tab when `log`, else the Result tab.
    pub fn show_log(&mut self, log: bool, cx: &mut Context<Self>) {
        let tab = if log {
            McpOutputTab::Log
        } else {
            McpOutputTab::Result
        };
        self.set_tab(tab, cx);
    }

    fn set_tab(&mut self, tab: McpOutputTab, cx: &mut Context<Self>) {
        if self.tab != tab {
            self.tab = tab;
            cx.notify();
        }
    }

    // A call that just finished brings its result forward from the log, leaving Result or
    // Tests where they are; a connect that just failed brings the log forward, and the blocks
    // are rebuilt only when the outcome changes. A call only finishes while Open, so one
    // dropped by a disconnect leaves the pane where it was.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let m = self.model.read(cx);
        let calling = m.is_calling();
        let failed = matches!(m.phase(), McpPhase::Failed(_));
        let changed = m.last_call() != self.shown_call.as_ref();
        let finished = m.last_call().is_some() && (changed || *m.phase() == McpPhase::Open);
        if self.was_calling && !calling && finished {
            if self.tab == McpOutputTab::Log {
                self.tab = McpOutputTab::Result;
            }
            self.scroll.set_offset(Point::default());
        }
        if failed && !self.was_failed {
            self.tab = McpOutputTab::Log;
        }
        (self.was_calling, self.was_failed) = (calling, failed);
        // Result bodies are uncapped, so the outcome is cloned only when it is new.
        if changed {
            let outcome = m.last_call().cloned();
            self.rebuild_blocks(outcome.as_ref(), window, cx);
            self.shown_call = outcome;
            self.scroll.set_offset(Point::default());
        }
        self.follow_log(cx);
        cx.notify();
    }

    fn rebuild_blocks(
        &mut self,
        outcome: Option<&McpCallOutcome>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let blocks = match outcome {
            Some(McpCallOutcome::Done { blocks, .. }) => blocks.as_slice(),
            _ => &[],
        };
        let wrap = self.wrap;
        self.blocks = (blocks.iter())
            .map(|block| {
                let json = block.label == "JSON" || block.label == "Structured content";
                let state = cx.new(|cx| {
                    let state = EditorState::new(window, cx)
                        .soft_wrap(wrap)
                        .match_brackets(false)
                        .scroll_beyond_last_line(Some(0));
                    if json { state.language("json") } else { state }
                });
                ui::sync_editor_text(&state, &block.body, window, cx);
                (block.label.clone(), state)
            })
            .collect();
        self.block_hidden = (self.blocks.iter())
            .map(|(_, state)| crate::hidden_inlays::watch(state, cx))
            .collect();
        let mut subs: Vec<Subscription> = (self.blocks.iter())
            .map(|(_, state)| cx.observe(state, |_, _, cx| cx.notify()))
            .collect();
        for (_, state) in &self.blocks {
            subs.extend(ui::follow_line_numbers(state, window, cx));
        }
        self.block_subs = subs;
    }

    // A Preferences change reaches the blocks already shown, as it does the other editors.
    fn follow_wrap(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let want = crate::settings::wrap_editors(cx);
        if want == self.wrap {
            return;
        }
        self.wrap = want;
        for (_, state) in &self.blocks {
            state.update(cx, |e, cx| e.set_soft_wrap(want, window, cx));
        }
        cx.notify();
    }

    // The log only grows at the end and loses rows at the front, so the list is spliced at
    // both ends; a log that started over (a reconnect) resets it.
    fn follow_log(&mut self, cx: &mut Context<Self>) {
        let log = self.model.read(cx).log();
        let len = log.events().len();
        let next = log.next_seq();
        let first = log.events().next().map(|e| (e.seq, e.at));
        let (was_len, was_next, was_first) = self.synced;
        if (len, next, first) == self.synced {
            return;
        }
        let continued = next >= was_next
            && match (was_first, first) {
                (None, _) => true,
                (Some(old), Some(new)) => new == old || new.0 > old.0,
                (Some(_), None) => false,
            };
        if continued {
            let added = log.events().filter(|e| e.seq >= was_next).count();
            let gone = (was_len + added).saturating_sub(len).min(was_len);
            self.rows.splice(0..gone, 0);
            let end = was_len - gone;
            self.rows.splice(end..end, added);
            // Rows that left the log take their expansion with them.
            if let Some((seq, _)) = first
                && self.expanded.keys().any(|k| *k < seq)
            {
                Rc::make_mut(&mut self.expanded).retain(|k, _| *k >= seq);
            }
        } else {
            self.rows.reset(len);
            self.expanded = Rc::default();
        }
        self.synced = (len, next, first);
    }

    // Opening a row pretty-prints its data once and caps what is laid out, as the WebSocket
    // log does.
    fn toggle(&mut self, ix: usize, seq: u64, cx: &mut Context<Self>) {
        let expanded = Rc::make_mut(&mut self.expanded);
        if expanded.remove(&seq).is_none() {
            let log = self.model.read(cx).log();
            let Some(event) = log.events().find(|e| e.seq == seq) else {
                return;
            };
            expanded.insert(seq, capped(mcp_expanded(event)));
            hold_header(&self.rows, ix);
        }
        self.rows.remeasure_items(ix..ix + 1);
        cx.notify();
    }

    fn row(
        view: &Entity<Self>,
        model: &Entity<McpModel>,
        ix: usize,
        open: &HashMap<u64, Pretty>,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let event = model.read(cx).log().get(ix)?;
        let seq = event.seq;
        let body = open.get(&seq).cloned();
        let row = mcp_row(event);
        let theme = cx.theme();
        let (muted, border, mono) = (
            theme.muted_foreground,
            theme.border,
            theme.mono_font_family.clone(),
        );
        let tone = match event.direction {
            McpDirection::Incoming => theme.foreground,
            McpDirection::Outgoing => theme.primary.opacity(0.8),
            _ => muted,
        };
        let label = row.label.clone();
        let line = h_flex()
            .size_full()
            .min_w_0()
            .items_center()
            .gap_2()
            .text_size(style::TEXT_SMALL)
            .font_family(mono.clone())
            .child(div().flex_none().text_color(tone).child(row.marker))
            .child(div().flex_none().text_color(muted).child(row.time))
            .child(
                div()
                    .flex_none()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(tone)
                    .child(row.label),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(tone)
                    .child(row.preview),
            )
            .when(row.truncated, |l| {
                l.child(div().flex_none().text_color(muted).child("cut"))
            })
            .child(div().flex_none().text_color(muted).child(row.size));
        let pane = view.clone();
        let button = Button::new(("mcp-row", ix))
            .solid_ring(cx)
            .ghost()
            .size_full()
            .rounded_none()
            .px_2()
            .accessibility_label(label)
            .on_click(move |_, _, cx| pane.update(cx, |v, cx| v.toggle(ix, seq, cx)))
            .child(line);
        let element = v_flex()
            .w_full()
            .border_b_1()
            .border_color(border)
            .child(div().h(style::table_row(cx)).w_full().child(button))
            .children(body.map(|pretty| {
                expanded_body(("mcp-row-body", "mcp-row-cap"), ix, pretty, muted, mono)
            }));
        Some(element.into_any_element())
    }

    fn result(&self, window: &Window, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, danger) = (theme.muted_foreground, theme.danger);
        let Some(outcome) = &self.shown_call else {
            let text = "Call a tool to see its result";
            return div()
                .id("mcp-result-empty")
                .test_support()
                .p_2()
                .text_color(muted)
                .aria_label(text)
                .child(text)
                .into_any_element();
        };
        // A cancel is the user's own choice, so it reads muted rather than as a failure.
        let (status, message, alarming) = match outcome {
            McpCallOutcome::Done { is_error, .. } => {
                (if *is_error { "Tool error" } else { "OK" }, None, *is_error)
            }
            McpCallOutcome::Failed { message, .. } => {
                ("Failed", Some(ui::display_safe(message.clone())), true)
            }
            McpCallOutcome::Cancelled { .. } => ("Cancelled", None, false),
        };
        // An answered tool call shows its checks' warnings as HTTP's do, a prompt its arguments'.
        let warnings = match outcome {
            McpCallOutcome::Done { .. } => {
                let m = self.model.read(cx);
                (m.last_checks())
                    .map(|checks| warning_lines(&checks.result))
                    .unwrap_or_else(|| m.last_prompt_warnings().to_vec())
            }
            _ => Vec::new(),
        };
        let max = style::EDITOR_HEIGHT.to_pixels(window.rem_size());
        let blocks = self.blocks.iter().enumerate().map(|(ix, (label, state))| {
            v_flex()
                .id(("mcp-block", ix))
                .test_support()
                .aria_label(label.clone())
                .w_full()
                .flex_none()
                .gap(SPACE_1)
                .child(
                    div()
                        .text_size(style::TEXT_SMALL)
                        .text_color(muted)
                        .child(label.clone()),
                )
                .child(
                    div()
                        .id(("mcp-block-editor", ix))
                        .test_support()
                        .w_full()
                        .h(block_height(state.read(cx), max, window))
                        .child(Editor::new(state).readonly(true).h_full()),
                )
                .children(
                    (self.block_hidden.get(ix))
                        .and_then(|hidden| hidden.note(format!("mcp-block-hidden-{ix}"), cx)),
                )
        });
        v_flex()
            .size_full()
            .min_h_0()
            .gap(SPACE_2)
            .p_2()
            .child(
                div()
                    .id("mcp-result-status")
                    .test_support()
                    .font_weight(FontWeight::MEDIUM)
                    .when(alarming, |d| d.text_color(danger))
                    .aria_label(status)
                    .child(status),
            )
            .children(warning_rows("mcp-result-warning", warnings, cx))
            .child(
                // Each block keeps a readable height, so many blocks scroll instead of clipping.
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        v_flex()
                            .id("mcp-result-scroll")
                            .test_support()
                            .size_full()
                            .gap(SPACE_2)
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .children(message.map(|message| {
                                div()
                                    .id("mcp-result-message")
                                    .test_support()
                                    .text_color(danger)
                                    .aria_label(message.clone())
                                    .child(message)
                            }))
                            .children(blocks),
                    )
                    .vertical_scrollbar(&self.scroll),
            )
            .into_any_element()
    }

    // The last tool call's checks in HTTP's Tests view, or the one line saying why there are
    // none. The scripts-off line sits above the assertions, which ran either way.
    fn tests_pane(&self, cx: &Context<Self>) -> AnyElement {
        let m = self.model.read(cx);
        let muted = cx.theme().muted_foreground;
        let note = |text: &'static str| {
            div()
                .id("mcp-tests-note")
                .test_support()
                .pb(SPACE_2)
                .text_color(muted)
                .aria_label(text)
                .child(text)
        };
        let checks = match m.last_call() {
            None => None,
            Some(
                McpCallOutcome::Done { subject, .. }
                | McpCallOutcome::Failed { subject, .. }
                | McpCallOutcome::Cancelled { subject },
            ) if !matches!(subject, McpSubject::Tool(_)) => {
                return div().p_2().child(note(TESTS_NOT_A_TOOL)).into_any_element();
            }
            Some(McpCallOutcome::Failed { .. }) => {
                return div().p_2().child(note(TESTS_NO_ANSWER)).into_any_element();
            }
            Some(McpCallOutcome::Cancelled { .. }) => {
                return div().p_2().child(note(TESTS_CANCELLED)).into_any_element();
            }
            Some(McpCallOutcome::Done { .. }) => m.last_checks(),
        };
        // A tool call whose check never came back (a panicked check) ran no tests either.
        let Some(checks) = checks else {
            let text = if m.last_call().is_none() {
                TESTS_NO_CALL
            } else {
                TESTS_NO_CHECK
            };
            return div().p_2().child(note(text)).into_any_element();
        };
        let this = cx.entity().downgrade();
        let body = tests_view(
            &checks.result,
            self.tests_filter,
            move |filter, cx| {
                let _ = this.update(cx, |v, cx| {
                    v.tests_filter = filter;
                    cx.notify();
                });
            },
            None,
            false,
            cx,
        );
        v_flex()
            .size_full()
            .min_h_0()
            .p_2()
            .when(!checks.scripts_ran && checks.had_scripts, |v| {
                v.child(note(TESTS_SCRIPTS_OFF))
            })
            .child(div().flex_1().min_h_0().w_full().child(body))
            .into_any_element()
    }

    // The Tests label's badge over the last tool call's checks, as HTTP's Tests badge reads;
    // none before a tool call answers or when it ran no check.
    fn tests_badge(&self, cx: &App) -> Option<AnyElement> {
        let result = &self.model.read(cx).last_checks()?.result;
        let count = result.assertions.len() + result.tests.len();
        let words = tests_badge_text(result);
        let badge = tests_badge(tests_tone(result), words.as_deref(), count)?;
        let label = words.unwrap_or_else(|| count.to_string());
        Some(
            div()
                .id("mcp-tests-count")
                .test_support()
                .aria_label(label)
                .child(badge)
                .into_any_element(),
        )
    }

    fn log_pane(&self, cx: &Context<Self>) -> AnyElement {
        let m = self.model.read(cx);
        let dropped = usize::try_from(m.log().dropped()).unwrap_or(usize::MAX);
        let theme = cx.theme();
        let (muted, border) = (theme.muted_foreground, theme.border);
        let model = self.model.clone();
        let view = cx.entity();
        let open = Rc::clone(&self.expanded);
        let rows = list(self.rows.clone(), move |ix, _, cx| {
            Self::row(&view, &model, ix, &open, cx).unwrap_or_else(|| div().into_any_element())
        })
        .size_full();
        v_flex()
            .size_full()
            .min_h_0()
            .gap_1()
            .p_2()
            .when(dropped > 0, |v| {
                let label = omitted_label(dropped, "event");
                v.child(
                    div()
                        .id("mcp-log-dropped")
                        .test_support()
                        .text_size(style::TEXT_SMALL)
                        .text_color(muted)
                        .aria_label(label.clone())
                        .child(label),
                )
            })
            .child(
                div()
                    .id("mcp-log-rows")
                    .test_support()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .border_t_1()
                    .border_color(border)
                    .child(rows),
            )
            .into_any_element()
    }
}

impl Render for McpOutputView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The frame can come before the model's observer runs, so take in the log here too.
        self.follow_log(cx);
        if self.rows.item_count() != self.synced.0 {
            self.rows.reset(self.synced.0);
        }
        let m = self.model.read(cx);
        let phase = badge(m.phase(), m.server());
        // The badge cuts a long error, so hovering it shows the whole one.
        let full_error = match m.phase() {
            McpPhase::Failed(reason) => Some(ui::display_safe(reason.clone())),
            _ => None,
        }
        .filter(|full| *full != phase);
        // A note on the last connect, such as an approval that could not be kept, sits as one
        // muted line above the badge row.
        let notice = m.notice().map(|text| {
            div()
                .id("mcp-notice")
                .test_support()
                .px_2()
                .text_size(style::TEXT_SMALL)
                .text_color(cx.theme().muted_foreground)
                .aria_label(text.to_owned())
                .child(text.to_owned())
        });
        // The connect's send-time warnings read as HTTP's do, under any notice.
        let warnings = h_flex().px_2().child(v_flex().children(warning_rows(
            "mcp-warning",
            m.warnings().to_vec(),
            cx,
        )));
        let warned = !m.warnings().is_empty();
        let this = cx.entity();
        let tab = |id: &'static str, text: &'static str, badge: Option<AnyElement>| {
            ui::strip_tab(cx).child(
                h_flex()
                    .gap(SPACE_1)
                    .items_center()
                    .text_size(style::TEXT_CONTROL)
                    .line_height(relative(style::TAB_LINE_HEIGHT))
                    .child(div().id(id).test_support().aria_label(text).child(text))
                    .children(badge),
            )
        };
        let tests_badge = self.tests_badge(cx);
        let header = h_flex()
            .w_full()
            .gap_2()
            .items_center()
            .px_2()
            .child(
                div().flex_1().min_w_0().child(
                    ui::tab_strip("mcp-output-tabs", cx)
                        .selected_index(self.tab as usize)
                        .child(tab("mcp-tab-result", "Result", None))
                        .child(tab("mcp-tab-tests", "Tests", tests_badge))
                        .child(tab("mcp-tab-log", "Log", None))
                        .on_click(move |ix, _, cx| {
                            let tab = match ix {
                                1 => McpOutputTab::Tests,
                                2 => McpOutputTab::Log,
                                _ => McpOutputTab::Result,
                            };
                            this.update(cx, |v, cx| v.set_tab(tab, cx));
                        }),
                ),
            )
            .child(
                div()
                    .id("mcp-badge")
                    .test_support()
                    .flex_none()
                    .text_size(style::TEXT_SMALL)
                    .font_weight(FontWeight::MEDIUM)
                    .aria_label(phase.clone())
                    .when_some(full_error, |d, full| {
                        d.tooltip(ui::wrapped_text_tooltip("mcp-badge-tooltip", full))
                    })
                    .child(phase),
            );
        let body = match self.tab {
            McpOutputTab::Result => self.result(window, cx),
            McpOutputTab::Tests => self.tests_pane(cx),
            McpOutputTab::Log => self.log_pane(cx),
        };
        v_flex()
            .id("mcp-output")
            .test_support()
            .size_full()
            .min_h_0()
            .children(notice)
            .when(warned, |v| v.child(warnings))
            .child(header)
            .child(div().flex_1().min_h_0().w_full().child(body))
    }
}

// A block is as tall as its wrapped rows plus the editor's insets, up to `max`. Rows are
// counted from the last layout, so wrap changes land a frame late; before any layout the
// logical lines stand in.
fn block_height(state: &EditorState, max: Pixels, window: &Window) -> Pixels {
    let map = state.display_map();
    let (rows, line) = match state.line_height() {
        Some(line) => (map.wrap_row_count(), line),
        None => (map.buffer_line_count(), window.line_height()),
    };
    // The kit's default editor size pads top and bottom inside a 1 px border.
    let insets = Size::default().input_py() * 2. + px(2.);
    (line * rows.max(1) as f32 + insets).min(max)
}
