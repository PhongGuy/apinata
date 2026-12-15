//! The pieces the MCP tab's list sections share: a selectable row, the line standing in for an
//! empty list, the column the rows sit in, and the Cancel form of a request button.

use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ClickEvent, Div, ElementId, Entity, Stateful, TestSupportExt, Window, div, px,
};

use crate::mcp_model::{McpListing, McpModel};
use crate::request_editor::{CancelRequest, LIVE_KEY_CONTEXT};
use crate::style::{self, SPACE_1, SPACE_2};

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

/// Turns a request button into its Cancel form while its own request is in flight: a click
/// cancels the call and leaves the session open, as Escape does.
pub(crate) fn cancel_button(button: Button, model: Entity<McpModel>) -> Button {
    button
        .label("Cancel")
        .tooltip_with_action("Cancel", &CancelRequest, Some(LIVE_KEY_CONTEXT))
        .on_click(move |_, _, cx| {
            model.update(cx, |m, cx| m.cancel_call(cx));
        })
}
