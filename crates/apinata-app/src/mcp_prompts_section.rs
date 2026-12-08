//! The Prompts section of an MCP tab: the prompts the open session listed, the selected one's
//! description, and Get.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{Div, Entity, EventEmitter, Subscription, TestSupportExt, Window, div};

use crate::mcp_model::{McpListing, McpModel, McpPhase};
use crate::mcp_resources_section::{empty_line, list_column, listing_empty_text, pick_row};
use crate::style::{self, SPACE_2};
use crate::ui::{LockButton as _, SolidRing as _};

/// Lists an MCP tab's prompts and gets the selected one.
pub struct McpPromptsSection {
    model: Entity<McpModel>,
    _subs: Vec<Subscription>,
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
        let subs = vec![cx.observe_in(&model, window, |_, _, _, cx| cx.notify())];
        McpPromptsSection { model, _subs: subs }
    }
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
        let gettable = *m.phase() == McpPhase::Open && selected.is_some() && !calling;
        let get = Button::new("mcp-get")
            .solid_ring(cx)
            .primary()
            .small()
            .label(if calling { "Getting…" } else { "Get" })
            .lock_filled(!gettable, cx)
            .on_click(cx.listener(|_, _, _, cx| cx.emit(McpPromptsEvent::Get)));
        let detail = v_flex().flex_1().min_w_0().gap(SPACE_2).child(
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
        );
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
