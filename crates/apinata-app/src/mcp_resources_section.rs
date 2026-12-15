//! The Resources section of an MCP tab: the resources the open session listed, the selected
//! one's description and MIME type, and Read.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{Div, Entity, EventEmitter, Subscription, TestSupportExt, Window};

use crate::mcp_list_ui::{cancel_button, empty_line, list_column, listing_empty_text, pick_row};
use crate::mcp_model::{McpListing, McpModel, McpPhase, McpSubject};
use crate::style::{self, SPACE_2};
use crate::ui::{LockButton as _, SolidRing as _};

/// Lists an MCP tab's resources and reads the selected one.
pub struct McpResourcesSection {
    model: Entity<McpModel>,
    _subs: Vec<Subscription>,
}

/// Asks the editor to read the selected resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpResourcesEvent {
    /// Read was clicked.
    Read,
}

impl EventEmitter<McpResourcesEvent> for McpResourcesSection {}

impl McpResourcesSection {
    /// A section showing `model`'s resources.
    pub fn new(model: Entity<McpModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let subs = vec![cx.observe_in(&model, window, |_, _, _, cx| cx.notify())];
        McpResourcesSection { model, _subs: subs }
    }
}

impl Render for McpResourcesSection {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let m = self.model.read(cx);
        let resources = match m.resources() {
            McpListing::Listed(r) if !r.is_empty() => r,
            other => {
                let text = listing_empty_text(other, "resources");
                return empty_line("mcp-resources-empty", text, cx);
            }
        };
        let selected = m.selected_resource().map(str::to_owned);
        let rows: Vec<Div> = (resources.iter().enumerate())
            .map(|(ix, r)| {
                let uri = r.uri.clone();
                let shown = selected.as_deref() == Some(r.uri.as_str());
                pick_row(
                    ("mcp-resource", ix),
                    &r.uri,
                    &r.name,
                    shown,
                    cx.listener(move |this, _, _, cx| {
                        this.model.update(cx, |m, cx| m.select_resource(&uri, cx));
                    }),
                    cx,
                )
            })
            .collect();
        let chosen = (selected.as_deref()).and_then(|uri| resources.iter().find(|r| r.uri == uri));
        let detail: Vec<String> = chosen
            .map(|r| [r.description.clone(), r.mime_type.clone()])
            .into_iter()
            .flatten()
            .flatten()
            .collect();
        let calling = m.is_calling();
        // Any request locks the button, but only a read of the selected resource makes it Cancel.
        let busy = matches!((m.in_flight(), selected.as_deref()),
            (Some(McpSubject::Resource(x)), Some(sel)) if x == sel);
        let readable = *m.phase() == McpPhase::Open && selected.is_some() && !calling;
        let read = Button::new("mcp-read").solid_ring(cx).primary().small();
        let read = if busy {
            cancel_button(read, self.model.clone())
        } else {
            read.label("Read")
                .lock_filled(!readable, cx)
                .on_click(cx.listener(|_, _, _, cx| cx.emit(McpResourcesEvent::Read)))
        };
        let detail = h_flex()
            .w_full()
            .items_start()
            .gap(SPACE_2)
            .child(
                v_flex()
                    .id("mcp-resource-detail")
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .text_color(cx.theme().muted_foreground)
                    .children(detail),
            )
            .child(read);
        h_flex()
            .id("mcp-resources")
            .items_start()
            .w_full()
            .gap(style::SPACE_4)
            .child(list_column("mcp-resources-list", rows))
            .child(detail)
            .into_any_element()
    }
}
