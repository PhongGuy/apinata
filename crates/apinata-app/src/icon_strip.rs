//! The icon strip along the window's left edge: one click to views that cover the whole
//! window. Its buttons run registry commands; the strip owns no behaviour of its own.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, Placement, Sizable as _, Size, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{Action, Context, TestSupportExt as _, Window, div};

use crate::preferences::OpenPreferences;
use crate::shell::OpenCookies;
use crate::{commands, style, ui};

/// The column of icon buttons left of the sidebar.
pub struct IconStrip {
    renders: usize,
}

impl IconStrip {
    /// An icon strip that has not been drawn yet.
    pub fn new(_: &mut Context<Self>) -> Self {
        Self { renders: 0 }
    }

    /// How many times this view has rendered; tests read it to check what a change redraws.
    #[doc(hidden)]
    pub fn renders(&self) -> usize {
        self.renders
    }
}

impl Render for IconStrip {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let cookies = strip_button(
            "strip-cookies",
            IconName::Cookie,
            commands::label("environment.cookies"),
            &OpenCookies,
            window,
            cx,
        );
        let preferences = strip_button(
            "strip-preferences",
            IconName::Settings,
            commands::label("view.preferences"),
            &OpenPreferences,
            window,
            cx,
        );
        v_flex()
            .id("icon-strip")
            .test_support()
            .size_full()
            .items_center()
            .py(style::SPACE_1)
            .gap(style::SPACE_1)
            .bg(cx.theme().sidebar)
            .border_r_1()
            .border_color(cx.theme().sidebar_border)
            .child(cookies)
            // Takes the spare height, so the buttons below it sit at the bottom.
            .child(
                div()
                    .id("strip-gap")
                    .test_support()
                    .flex_1()
                    .min_h(style::SPACE_2),
            )
            .child(preferences)
    }
}

// A square button that runs `action`, its tooltip beside the strip instead of over the next
// button. The box is explicit, since a locked icon button is not square by itself.
fn strip_button(
    id: &'static str,
    icon: IconName,
    label: &str,
    action: &dyn Action,
    window: &Window,
    cx: &Context<IconStrip>,
) -> Button {
    // The kit draws a button's icon at three quarters of its custom size.
    let size = style::resolve(style::STRIP_ICON, window) / 0.75;
    ui::icon_button(id, icon, label, Some(action), cx)
        .with_size(Size::Size(size))
        .w(style::STRIP_BUTTON)
        .h(style::STRIP_BUTTON)
        .p_0()
        .tooltip_placement(Placement::Right)
}
