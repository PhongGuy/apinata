//! The Prompts section of an MCP tab: the prompts the open session listed, the selected one's
//! description and single-line argument inputs, and Get.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{App, Div, Entity, EventEmitter, Subscription, TestSupportExt, Window, div};

use crate::hidden_tokens::HiddenTokens as _;
use crate::mcp_list_ui::{cancel_button, empty_line, list_column, listing_empty_text, pick_row};
use crate::mcp_model::{McpListing, McpModel, McpPhase, McpSubject};
use crate::style::{self, SPACE_1, SPACE_2};
use crate::ui::{self, LockButton as _, SolidRing as _};
use apinata_core::McpPromptArgument;

/// Lists an MCP tab's prompts and gets the selected one.
pub struct McpPromptsSection {
    model: Entity<McpModel>,
    cells: Vec<ArgCell>,
    // The prompt and argument names the cells were built for.
    cells_for: Option<(String, Vec<String>)>,
    _subs: Vec<Subscription>,
}

// One argument's input; its text mirrors the model's draft for that argument.
struct ArgCell {
    name: String,
    required: bool,
    state: Entity<InputState>,
    _change: Subscription,
}

/// Asks the editor to get the selected prompt with its drafts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpPromptsEvent {
    /// Get was clicked.
    Get,
}

impl EventEmitter<McpPromptsEvent> for McpPromptsSection {}

impl McpPromptsSection {
    /// A section showing `model`'s prompts.
    pub fn new(model: Entity<McpModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let subs = vec![cx.observe_in(&model, window, |this, _, window, cx| this.sync(window, cx))];
        let mut section = McpPromptsSection {
            model,
            cells: Vec::new(),
            cells_for: None,
            _subs: subs,
        };
        section.sync(window, cx);
        section
    }

    /// The text in argument input `ix`, if the selected prompt has that argument.
    pub fn arg_text(&self, ix: usize, cx: &App) -> Option<String> {
        (self.cells.get(ix)).map(|c| c.state.read(cx).value().to_string())
    }

    // Rebuilds the cells only when the prompt or its argument names change, never on a draft
    // change, so the focused input survives typing; drafts are copied in when they differ.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (prompt, args, drafts) = {
            let m = self.model.read(cx);
            let prompt = m.selected_prompt().map(str::to_owned);
            let args = selected_args(m);
            let drafts: Vec<String> = (args.iter())
                .map(|a| (prompt.as_deref()).map_or_else(String::new, |p| m.prompt_arg(p, &a.name)))
                .collect();
            (prompt, args, drafts)
        };
        let key = (prompt.clone()).map(|p| (p, args.iter().map(|a| a.name.clone()).collect()));
        if self.cells_for != key {
            let mut cells = Vec::with_capacity(args.len());
            for a in &args {
                cells.push(self.cell(prompt.clone(), a, window, cx));
            }
            self.cells = cells;
            self.cells_for = key;
        }
        for (cell, draft) in self.cells.iter().zip(&drafts) {
            ui::sync_input_text(&cell.state, &one_line(draft), window, cx);
        }
        cx.notify();
    }

    // An input for `arg` of `prompt` that writes its text to the model only when the user edits
    // it, so a draft copied in never echoes back and keeps any line break the input cannot show.
    fn cell(
        &self,
        prompt: Option<String>,
        arg: &McpPromptArgument,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ArgCell {
        let state = crate::hidden_tokens::input(window, cx, |s| s);
        let name = arg.name.clone();
        let change = cx.subscribe(&state, move |this, state, event: &InputEvent, cx| {
            let (InputEvent::Change, Some(prompt)) = (event, prompt.as_deref()) else {
                return;
            };
            let text = state.read(cx).value().to_string();
            this.model.update(cx, |m, cx| {
                let draft = m.prompt_arg(prompt, &name);
                if one_line(&draft) != text {
                    m.set_prompt_arg(prompt, &name, text, cx);
                }
            });
        });
        ArgCell {
            name: arg.name.clone(),
            required: arg.required,
            state,
            _change: change,
        }
    }

    // The argument inputs, each named by its heading, or a muted line when the prompt takes none.
    fn arg_cells(&self, cx: &Context<Self>) -> Div {
        if self.cells.is_empty() {
            return v_flex().child(
                div()
                    .id("mcp-prompt-no-args")
                    .test_support()
                    .text_color(cx.theme().muted_foreground)
                    .child("This prompt takes no arguments"),
            );
        }
        let cells = self.cells.iter().enumerate().map(|(ix, c)| {
            let heading = if c.required {
                format!("{} (required)", c.name)
            } else {
                c.name.clone()
            };
            v_flex()
                .w_full()
                .gap(SPACE_1)
                .child(
                    div()
                        .text_size(style::TEXT_SMALL)
                        .text_color(cx.theme().muted_foreground)
                        .child(heading.clone()),
                )
                .child(ui::padded_input(
                    Input::new(&c.state)
                        .hidden_tokens()
                        .unmarked_badge(("mcp-prompt-arg", ix), &c.state, cx)
                        .id(("mcp-prompt-arg", ix))
                        .aria_label(heading)
                        .w_full()
                        .bg(ui::field_fill(false, cx)),
                    &c.state,
                ))
        });
        v_flex().w_full().gap(SPACE_2).children(cells)
    }
}

// `draft` as a single-line input shows it: line breaks and tabs dropped.
fn one_line(draft: &str) -> String {
    draft.replace(['\n', '\r', '\t'], "")
}

// The selected prompt's arguments in the server's order; empty when nothing is selected.
fn selected_args(m: &McpModel) -> Vec<McpPromptArgument> {
    let (McpListing::Listed(prompts), Some(name)) = (m.prompts(), m.selected_prompt()) else {
        return Vec::new();
    };
    (prompts.iter().find(|p| p.name == name))
        .map(|p| p.arguments.clone())
        .unwrap_or_default()
}

impl Render for McpPromptsSection {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let m = self.model.read(cx);
        let prompts = match m.prompts() {
            McpListing::Listed(p) if !p.is_empty() => p,
            other => {
                let text = listing_empty_text(other, "prompts");
                return empty_line("mcp-prompts-empty", text, cx);
            }
        };
        let selected = m.selected_prompt().map(str::to_owned);
        let rows: Vec<Div> = (prompts.iter().enumerate())
            .map(|(ix, p)| {
                let name = p.name.clone();
                let shown = selected.as_deref() == Some(p.name.as_str());
                pick_row(
                    ("mcp-prompt", ix),
                    &p.name,
                    &p.name,
                    shown,
                    cx.listener(move |this, _, _, cx| {
                        this.model.update(cx, |m, cx| m.select_prompt(&name, cx));
                    }),
                    cx,
                )
            })
            .collect();
        let description = (selected.as_deref())
            .and_then(|name| prompts.iter().find(|p| p.name == name))
            .and_then(|p| p.description.clone());
        let calling = m.is_calling();
        // Any request locks the button, but only a get of the selected prompt makes it Cancel.
        let busy = matches!((m.in_flight(), selected.as_deref()),
            (Some(McpSubject::Prompt(x)), Some(sel)) if x == sel);
        let gettable = *m.phase() == McpPhase::Open && selected.is_some() && !calling;
        let get = Button::new("mcp-get").solid_ring(cx).primary().small();
        let get = if busy {
            cancel_button(get, self.model.clone())
        } else {
            get.label("Get")
                .lock_filled(!gettable, cx)
                .on_click(cx.listener(|_, _, _, cx| cx.emit(McpPromptsEvent::Get)))
        };
        let args = self.arg_cells(cx);
        let detail = v_flex()
            .flex_1()
            .min_w_0()
            .gap(SPACE_2)
            .child(
                h_flex()
                    .w_full()
                    .gap(SPACE_2)
                    .child(
                        div()
                            .id("mcp-prompt-description")
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .text_color(cx.theme().muted_foreground)
                            .children(description),
                    )
                    .child(get),
            )
            .child(args);
        h_flex()
            .id("mcp-prompts")
            .items_stretch()
            .w_full()
            .flex_1()
            .gap(style::SPACE_4)
            .child(list_column("mcp-prompts-list", rows))
            .child(detail)
            .into_any_element()
    }
}
