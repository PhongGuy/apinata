//! The Calls section of an MCP tab: the item's saved calls listed beside the selected one's
//! title, with Run, Save arguments as call and Delete. The section edits nothing itself; it
//! raises an `McpCallsEvent` and the editor builds and sends the next list.

use apinata_core::McpCall;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{App, Div, Entity, EventEmitter, Subscription, TestSupportExt, Window, div};

use crate::held_text;
use crate::hidden_tokens::HiddenTokens as _;
use crate::mcp_calls;
use crate::mcp_list_ui::{cancel_button, empty_line, list_column, pick_row};
use crate::mcp_model::{McpModel, McpPhase, McpSubject};
use crate::style::{self, SPACE_2};
use crate::ui::{self, LockButton as _, SolidRing as _};

/// Lists an MCP tab's saved calls and edits the selected one's title.
pub struct McpCallsSection {
    model: Entity<McpModel>,
    calls: Vec<McpCall>,
    title: Entity<InputState>,
    // The call index and title the title field was last filled from.
    title_shown: Option<(usize, String)>,
    // The field's text as last put there or sent from it, which can differ from the title
    // stored; only text that differs from this was typed.
    title_box: String,
    _subs: Vec<Subscription>,
}

/// Asks the editor to change the saved calls or run one; indexes name a call in the list the
/// section last loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpCallsEvent {
    /// Make this call the selected one and load its arguments.
    Select(usize),
    /// Run this call.
    Run(usize),
    /// Save the selected tool's arguments as a new call.
    Save,
    /// Retitle this call.
    Rename(usize, String),
    /// Delete this call.
    Delete(usize),
}

impl EventEmitter<McpCallsEvent> for McpCallsSection {}

impl McpCallsSection {
    /// An empty section following `model` for Run and Save; `load` fills it.
    pub fn new(model: Entity<McpModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let title = crate::hidden_tokens::input(window, cx, |s| s.placeholder("Title"));
        // Core trims titles, so a title goes out only once typing is done: on Enter or when
        // the field loses focus, never per keystroke.
        let subs = vec![
            cx.observe(&model, |_, _, cx| cx.notify()),
            held_text::watch(
                &title,
                window,
                cx,
                Self::holds_title,
                |this: &mut Self, _, _, cx| {
                    this.commit_title(cx);
                },
            ),
        ];
        McpCallsSection {
            model,
            calls: Vec::new(),
            title,
            title_shown: None,
            title_box: String::new(),
            _subs: subs,
        }
    }

    /// Shows `calls`; keeps the title being typed when only another call changed.
    pub fn load(&mut self, calls: &[McpCall], window: &mut Window, cx: &mut Context<Self>) {
        self.calls = calls.to_vec();
        let shown = mcp_calls::selected(&self.calls).map(|i| (i, self.calls[i].title.clone()));
        if let Some(shown) = &shown
            && self.title_shown.as_ref() != Some(shown)
        {
            self.title_box = ui::fill_input(&self.title, &shown.1, window, cx);
        }
        self.title_shown = shown;
        cx.notify();
    }

    /// Whether the title field holds text that would retitle its call and is not sent yet.
    pub fn holds_title(&self, cx: &App) -> bool {
        self.retitled(cx).is_some()
    }

    /// Takes the title typed as sent and returns the call's index and the text, for the caller
    /// to send ahead of a save; `None` when the field holds nothing new. The field keeps its
    /// text and caret.
    pub fn take_title(&mut self, cx: &mut Context<Self>) -> Option<(usize, String)> {
        let (index, next) = self.retitled(cx)?;
        self.title_shown = Some((index, next[index].title.clone()));
        self.title_box = self.title.read(cx).value().to_string();
        self.calls = next;
        cx.notify();
        Some((index, self.title_box.clone()))
    }

    /// Puts the call's title back in the field, dropping text typed but not sent.
    pub fn discard_title(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((_, title)) = &self.title_shown {
            self.title_box = ui::fill_input(&self.title, title, window, cx);
            cx.notify();
        }
    }

    // The call the field was filled from and the list with it retitled as typed, when that
    // changes anything. It must still have the title it had then, so text left over after the
    // list moved on never retitles another call.
    fn retitled(&self, cx: &App) -> Option<(usize, Vec<McpCall>)> {
        let (index, title) = self.title_shown.as_ref()?;
        let text = self.title.read(cx).value();
        if text.as_ref() == self.title_box || self.calls.get(*index)?.title != *title {
            return None;
        }
        let next = mcp_calls::rename(&self.calls, *index, &text);
        (next[*index].title != *title).then_some((*index, next))
    }

    // Sends the title typed. False when the folder takes no edits and the field keeps the title:
    // the caller must then not show another call in its place.
    fn commit_title(&mut self, cx: &mut Context<Self>) -> bool {
        if self.holds_title(cx) && held_text::refused(cx) {
            return false;
        }
        if let Some((index, text)) = self.take_title(cx) {
            cx.emit(McpCallsEvent::Rename(index, text));
        }
        true
    }

    // Save arguments as call, enabled once a tool is picked.
    fn save_button(&self, cx: &mut Context<Self>) -> Button {
        let picked = self.model.read(cx).selected_tool().is_some();
        Button::new("mcp-call-save")
            .solid_ring(cx)
            .small()
            .label("Save arguments as call")
            .tooltip(if picked {
                "Save the selected tool's arguments as a new call"
            } else {
                "Pick a tool first"
            })
            .lock(!picked, cx)
            .on_click(cx.listener(|this, _, _, cx| {
                if !this.commit_title(cx) {
                    return;
                }
                cx.emit(McpCallsEvent::Save);
            }))
    }

    // The selected call's title, its tool, and Run and Delete.
    fn detail(&self, index: usize, cx: &mut Context<Self>) -> Div {
        let m = self.model.read(cx);
        let calling = m.is_calling();
        let in_call = matches!(m.in_flight(), Some(McpSubject::Tool(_)));
        let runnable = *m.phase() == McpPhase::Open && !calling;
        let tool = self.calls[index].tool.clone();
        let run = Button::new("mcp-call-run").solid_ring(cx).primary().small();
        let run = if in_call {
            cancel_button(run, self.model.clone())
        } else {
            run.label("Run")
                .tooltip(if runnable {
                    "Call the tool with these arguments"
                } else if calling {
                    "A request is running"
                } else {
                    "Connect first"
                })
                .lock_filled(!runnable, cx)
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(McpCallsEvent::Run(index))))
        };
        let delete = Button::new("mcp-call-delete")
            .solid_ring(cx)
            .ghost()
            .small()
            .label("Delete")
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.commit_title(cx) {
                    return;
                }
                cx.emit(McpCallsEvent::Delete(index));
            }));
        v_flex()
            .flex_1()
            .min_w_0()
            .gap(SPACE_2)
            .child(ui::form_row(
                "mcp-call-title-row",
                "Title",
                h_flex()
                    .w_full()
                    .gap(SPACE_2)
                    .child(ui::padded_input(
                        Input::new(&self.title)
                            .hidden_tokens()
                            .unmarked_badge("mcp-call-title", &self.title, cx)
                            .id("mcp-call-title")
                            .w(style::WIDE_INPUT_WIDTH)
                            .bg(ui::field_fill(false, cx)),
                        &self.title,
                    ))
                    .child(div().flex_1())
                    .child(run)
                    .child(delete),
            ))
            .child(ui::form_row(
                "mcp-call-tool-row",
                "Tool",
                div()
                    .id("mcp-call-tool")
                    .test_support()
                    .font_family(cx.theme().mono_font_family.clone())
                    .child(tool),
            ))
    }
}

impl Render for McpCallsSection {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let save = self.save_button(cx);
        if self.calls.is_empty() {
            return v_flex()
                .items_start()
                .gap(SPACE_2)
                .child(empty_line(
                    "mcp-calls-empty",
                    "No saved calls yet. Pick a tool, then save its arguments here.".to_owned(),
                    cx,
                ))
                .child(save)
                .into_any_element();
        }
        let selected = mcp_calls::selected(&self.calls);
        let rows: Vec<Div> = (self.calls.iter().enumerate())
            .map(|(ix, c)| {
                pick_row(
                    ("mcp-call", ix),
                    &c.title,
                    &c.title,
                    selected == Some(ix),
                    cx.listener(move |this, _, _, cx| {
                        if !this.commit_title(cx) {
                            return;
                        }
                        cx.emit(McpCallsEvent::Select(ix));
                    }),
                    cx,
                )
            })
            .collect();
        let detail = match selected {
            Some(index) => self.detail(index, cx),
            None => v_flex().flex_1().min_w_0().child(
                div()
                    .text_color(cx.theme().muted_foreground)
                    .child("Pick a saved call to run or rename it."),
            ),
        };
        h_flex()
            .id("mcp-calls")
            .items_stretch()
            .w_full()
            .flex_1()
            .gap(style::SPACE_4)
            .child(
                v_flex()
                    .flex_none()
                    .gap(SPACE_2)
                    .child(list_column("mcp-calls-list", rows))
                    .child(save),
            )
            .child(detail)
            .into_any_element()
    }
}
