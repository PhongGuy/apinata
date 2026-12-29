//! The icon strip along the window's left edge: one click to views that cover the whole
//! window. Its buttons run registry commands; the strip owns no behaviour of its own.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, Placement, Sizable as _, Size, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{Action, App, Context, Entity, Subscription, TestSupportExt as _, Window, div};

use crate::app::AppState;
use crate::history_palette::OpenHistory;
use crate::keymap::ToggleTheme;
use crate::preferences::{self, OpenPreferences};
use crate::search_dialog::OpenCollectionSearch;
use crate::settings::ThemeChoice;
use crate::shell::OpenCookies;
use crate::sidebar::Sidebar;
use crate::ui::LockButton as _;
use crate::workspace::Workspace;
use crate::{commands, style, ui};

/// The tooltip of the locked Search button.
pub const SEARCH_LOCKED_TIP: &str = "Open a collection to search it";
/// The tooltip of the locked History button.
pub const HISTORY_LOCKED_TIP: &str = "Open a collection to see its history";

/// The icon that stands for `choice` on the theme button.
pub fn theme_icon(choice: ThemeChoice) -> IconName {
    match choice {
        ThemeChoice::System => IconName::SunMoon,
        ThemeChoice::Light => IconName::Sun,
        ThemeChoice::Dark => IconName::Moon,
    }
}

// Which buttons have nothing to act on.
#[derive(Clone, Copy, PartialEq)]
struct Locks {
    search: bool,
    history: bool,
}

/// The column of icon buttons left of the sidebar.
pub struct IconStrip {
    workspace: Entity<Workspace>,
    sidebar: Entity<Sidebar>,
    locks: Locks,
    theme: ThemeChoice,
    renders: usize,
    _subscriptions: Vec<Subscription>,
}

impl IconStrip {
    /// A strip whose Search follows `workspace`'s current collection and whose History follows
    /// the rows `sidebar` lists. The theme button follows the app's settings, when it has any.
    pub fn new(
        workspace: Entity<Workspace>,
        sidebar: Entity<Sidebar>,
        cx: &mut Context<Self>,
    ) -> Self {
        // The sidebar rebuilds its rows after the workspace's notice, so its own is needed too.
        let mut subscriptions = vec![
            cx.observe(&workspace, |this, _, cx| this.follow_locks(cx)),
            cx.observe(&sidebar, |this, _, cx| this.follow_locks(cx)),
        ];
        let locks = Self::locks(&workspace, &sidebar, cx);
        let settings = cx.try_global::<AppState>().map(|s| s.settings.clone());
        let theme = settings
            .as_ref()
            .map_or(ThemeChoice::System, |s| s.read(cx).get().theme);
        // Every setting notifies here, so only a changed theme choice redraws the strip.
        subscriptions.extend(settings.map(|settings| {
            cx.observe(&settings, |this, settings, cx| {
                let now = settings.read(cx).get().theme;
                if now != this.theme {
                    this.theme = now;
                    cx.notify();
                }
            })
        }));
        Self {
            workspace,
            sidebar,
            locks,
            theme,
            renders: 0,
            _subscriptions: subscriptions,
        }
    }

    /// How many times this view has rendered; tests read it to check what a change redraws.
    #[doc(hidden)]
    pub fn renders(&self) -> usize {
        self.renders
    }

    // Search needs a collection; History opens for the scratch pad alone too.
    fn locks(workspace: &Entity<Workspace>, sidebar: &Entity<Sidebar>, cx: &App) -> Locks {
        Locks {
            search: workspace.read(cx).current_root().is_none(),
            history: sidebar.read(cx).idle(),
        }
    }

    // Both views notify on every edit, so only a changed lock redraws the strip.
    fn follow_locks(&mut self, cx: &mut Context<Self>) {
        let now = Self::locks(&self.workspace, &self.sidebar, cx);
        if now != self.locks {
            self.locks = now;
            cx.notify();
        }
    }
}

impl Render for IconStrip {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let Locks { search, history } = self.locks;
        let search = strip_button(
            "strip-search",
            IconName::Search,
            commands::label("view.search_collection"),
            &OpenCollectionSearch,
            search.then_some(SEARCH_LOCKED_TIP),
            window,
            cx,
        );
        let history = strip_button(
            "strip-history",
            IconName::RotateCcwClock,
            commands::label("view.history"),
            &OpenHistory,
            history.then_some(HISTORY_LOCKED_TIP),
            window,
            cx,
        );
        let cookies = strip_button(
            "strip-cookies",
            IconName::Cookie,
            commands::label("environment.cookies"),
            &OpenCookies,
            None,
            window,
            cx,
        );
        let preferences = strip_button(
            "strip-preferences",
            IconName::Settings,
            commands::label("view.preferences"),
            &OpenPreferences,
            None,
            window,
            cx,
        );
        let choice = preferences::THEMES
            .iter()
            .find(|(choice, _)| *choice == self.theme)
            .map_or("", |(_, name)| *name);
        let theme = strip_button(
            "strip-theme",
            theme_icon(self.theme),
            &format!("Theme: {choice}"),
            &ToggleTheme,
            None,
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
            .child(search)
            .child(history)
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
            .child(theme)
    }
}

// A square button named `label` that runs `action`, or is `locked` for the reason its tooltip
// gives. The tooltip opens beside the strip instead of over the next button. The box is
// explicit, since a locked icon button is not square by itself.
fn strip_button(
    id: &'static str,
    icon: IconName,
    label: &str,
    action: &dyn Action,
    locked: Option<&'static str>,
    window: &Window,
    cx: &App,
) -> Button {
    let button = match locked {
        Some(reason) => ui::icon_button(id, icon, label, None, cx)
            .tooltip(reason)
            .lock(true, cx),
        None => ui::icon_button(id, icon, label, Some(action), cx),
    };
    // The kit draws a button's icon at three quarters of its custom size.
    let size = style::resolve(style::STRIP_ICON, window) / 0.75;
    button
        .with_size(Size::Size(size))
        .w(style::STRIP_BUTTON)
        .h(style::STRIP_BUTTON)
        .p_0()
        .tooltip_placement(Placement::Right)
}
