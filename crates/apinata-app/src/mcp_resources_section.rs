//! The Resources section of an MCP tab: the resources the open session listed, the selected
//! one's description and MIME type, and Read.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ClickEvent, Div, ElementId, Entity, EventEmitter, Stateful, Subscription,
    TestSupportExt, Window, div, px,
};

use crate::mcp_model::{McpListing, McpModel, McpPhase};
use crate::style::{self, SPACE_1, SPACE_2};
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

/// Why a listing shows no rows, naming its `noun` ("resources" or "prompts"). Only an empty
/// listing reaches the `Listed` arm.
pub(crate) fn listing_empty_text<T>(listing: &McpListing<T>, noun: &str) -> String {
    match listing {
        McpListing::Unlisted => format!("Connect to list the server's {noun}"),
        McpListing::Listing => format!("Listing {noun}…"),
        McpListing::NotOffered => format!("This server offers no {noun}"),
        McpListing::Failed(message) => format!("Could not list {noun}: {message}"),
        McpListing::Listed(_) => format!("The server lists no {noun}"),
    }
}

/// The muted line standing in for an empty list, its text also its aria label.
pub(crate) fn empty_line(id: &'static str, text: String, cx: &App) -> AnyElement {
    div()
        .id(id)
        .test_support()
        .aria_label(text.clone())
        .text_color(cx.theme().muted_foreground)
        .child(text)
        .into_any_element()
}

/// A selectable list row labelled `label` showing `title`; the selected row carries the one
/// accent, a mark on its left edge, as the sidebar does. Clicking it runs `pick`.
pub(crate) fn pick_row(
    id: impl Into<ElementId>,
    label: &str,
    title: &str,
    selected: bool,
    pick: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Div {
    let theme = cx.theme();
    let (active, hover, accent) = (theme.list_active, theme.list_hover, theme.primary);
    let mark = div()
        .w(px(2.))
        .h_full()
        .flex_shrink_0()
        .rounded_l(style::RADIUS)
        .when(selected, |m| m.bg(accent));
    div().child(
        h_flex()
            .id(id)
            .test_support()
            .aria_label(label.to_owned())
            .w_full()
            .h(style::ROW_HEIGHT)
            .rounded(style::RADIUS)
            .cursor_pointer()
            .when(selected, |r| r.bg(active))
            .when(!selected, |r| r.hover(move |s| s.bg(hover)))
            .child(mark)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .pl(SPACE_2)
                    .truncate()
                    .child(title.to_owned()),
            )
            .on_click(pick),
    )
}

/// The left-hand column of rows a list section shows.
pub(crate) fn list_column(id: &'static str, rows: Vec<Div>) -> Stateful<Div> {
    v_flex()
        .id(id)
        .w(style::ENV_EDITOR_LIST_WIDTH)
        .flex_none()
        .gap(SPACE_1)
        .children(rows)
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
        let readable = *m.phase() == McpPhase::Open && selected.is_some() && !calling;
        let read = Button::new("mcp-read")
            .solid_ring(cx)
            .primary()
            .small()
            .label(if calling { "Reading…" } else { "Read" })
            .lock_filled(!readable, cx)
            .on_click(cx.listener(|_, _, _, cx| cx.emit(McpResourcesEvent::Read)));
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
