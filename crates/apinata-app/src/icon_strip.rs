//! The icon strip along the window's left edge: one click to the views of the whole
//! app. Its buttons run registry commands; the strip owns no behaviour of its own.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, Placement, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    Action, Anchor, App, Context, Entity, FocusHandle, KeyDownEvent, Orientation, Role,
    ScrollHandle, SharedString, Subscription, TestSupportExt as _, Window, actions, anchored,
    deferred, div, relative,
};

use crate::app::AppState;
use crate::history_palette::OpenHistory;
use crate::keymap::{OpenEnvironments, ToggleSidebar, ToggleTheme};
use crate::preferences::{self, OpenPreferences};
use crate::scroll_follow::{FocusFollow, Followed};
use crate::search_dialog::OpenCollectionSearch;
use crate::settings::ThemeChoice;
use crate::shell::{NO_COLLECTION_ENV_TIP, OpenCookies};
use crate::sidebar::{Sidebar, selection_edge_color};
use crate::tabs::TabKind;
use crate::ui::{ChooseButton as _, LockButton as _};
use crate::workspace::Workspace;
use crate::{commands, focus_mode, settings, style, ui};

actions!(
    icon_strip,
    [
        /// Hides the popup beside the focused icon; with none showing, Escape goes on its way.
        HideStripTip
    ]
);

/// The key context of the strip.
pub const KEY_CONTEXT: &str = "IconStrip";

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

/// Id of the accent edge on the Requests button while the sidebar shows.
pub const REQUESTS_EDGE_ID: &str = "strip-requests-edge";
/// Id of the accent edge on the Environments button while an environments tab is active.
pub const ENVIRONMENTS_EDGE_ID: &str = "strip-environments-edge";

// The Requests button's name, on screen and announced.
const REQUESTS: &str = "Requests";

// The strip's buttons, from the top.
#[derive(Clone, Copy, PartialEq)]
enum Entry {
    Requests,
    Search,
    Environments,
    History,
    Cookies,
    Preferences,
    Theme,
}

// New entries go right after Cookies, so none that is there already moves.
const ENTRIES: [Entry; 7] = [
    Entry::Requests,
    Entry::Search,
    Entry::Environments,
    Entry::History,
    Entry::Cookies,
    Entry::Preferences,
    Entry::Theme,
];

const BUTTONS: usize = ENTRIES.len();

// The first of the entries that stand at the strip's bottom.
const BOTTOM: Entry = Entry::Preferences;

// Everything the strip draws from; a redraw follows only a change in it.
#[derive(Clone, Copy, PartialEq)]
struct Shown {
    collection: bool,
    history: bool,
    sidebar: bool,
    environments: bool,
    theme: ThemeChoice,
    names: bool,
}

impl Shown {
    // Search and Environments need a collection; History opens for the scratch pad alone too.
    fn read(
        workspace: &Entity<Workspace>,
        sidebar: &Entity<Sidebar>,
        sidebar_shown: bool,
        cx: &App,
    ) -> Shown {
        let ws = workspace.read(cx);
        let settings = cx.try_global::<AppState>().map(|s| &s.settings);
        Shown {
            collection: ws.current_root().is_some(),
            history: !sidebar.read(cx).idle(),
            sidebar: sidebar_shown,
            environments: (ws.tabs().active()).is_some_and(|t| t.kind == TabKind::Environments),
            theme: settings.map_or(ThemeChoice::System, |s| s.read(cx).get().theme),
            names: settings::strip_names(cx),
        }
    }

    // Why `entry` has nothing to act on, if it has not.
    fn locked(self, entry: Entry) -> Option<&'static str> {
        match entry {
            Entry::Search if !self.collection => Some(SEARCH_LOCKED_TIP),
            Entry::Environments if !self.collection => Some(NO_COLLECTION_ENV_TIP),
            Entry::History if !self.history => Some(HISTORY_LOCKED_TIP),
            _ => None,
        }
    }

    // The first button that works from `from` on, `step` places at a time, wrapping.
    fn next_open(self, from: usize, step: usize) -> Option<usize> {
        (0..BUTTONS)
            .map(|n| (from + n * step) % BUTTONS)
            .find(|ix| self.locked(ENTRIES[*ix]).is_none())
    }
}

impl Entry {
    // The button's id and that of the wrapper that follows its focus.
    fn ids(self) -> (&'static str, &'static str) {
        match self {
            Entry::Requests => ("strip-requests", "strip-requests-follow"),
            Entry::Search => ("strip-search", "strip-search-follow"),
            Entry::Environments => ("strip-environments", "strip-environments-follow"),
            Entry::History => ("strip-history", "strip-history-follow"),
            Entry::Cookies => ("strip-cookies", "strip-cookies-follow"),
            Entry::Preferences => ("strip-preferences", "strip-preferences-follow"),
            Entry::Theme => ("strip-theme", "strip-theme-follow"),
        }
    }

    // The id of the words in the popup the keyboard brings up.
    fn tip_id(self) -> &'static str {
        match self {
            Entry::Requests => "strip-requests-tip",
            Entry::Search => "strip-search-tip",
            Entry::Environments => "strip-environments-tip",
            Entry::History => "strip-history-tip",
            Entry::Cookies => "strip-cookies-tip",
            Entry::Preferences => "strip-preferences-tip",
            Entry::Theme => "strip-theme-tip",
        }
    }

    // The word under the icon and the id it is drawn with. The button's announced name contains
    // it, so voice control finds the button by what is on screen.
    fn name(self) -> (&'static str, &'static str) {
        match self {
            Entry::Requests => ("strip-requests-name", REQUESTS),
            Entry::Search => ("strip-search-name", "Search"),
            Entry::Environments => ("strip-environments-name", "Environments"),
            Entry::History => ("strip-history-name", "History"),
            Entry::Cookies => ("strip-cookies-name", "Cookies"),
            Entry::Preferences => ("strip-preferences-name", "Preferences"),
            Entry::Theme => ("strip-theme-name", "Theme"),
        }
    }

    fn icon(self, theme: ThemeChoice) -> IconName {
        match self {
            Entry::Requests => IconName::ListTree,
            Entry::Search => IconName::Search,
            Entry::Environments => IconName::Layers,
            Entry::History => IconName::RotateCcwClock,
            Entry::Cookies => IconName::Cookie,
            Entry::Preferences => IconName::Settings,
            Entry::Theme => theme_icon(theme),
        }
    }

    // The tooltip's words, which also name the button to a screen reader, Requests aside. They
    // hold the entry's name, since no other text on screen gives it while names are off.
    fn tip(self, theme: ThemeChoice) -> SharedString {
        let id = match self {
            Entry::Requests => return "Toggle requests".into(),
            Entry::Search => "view.search_collection",
            Entry::Environments => "environment.open",
            Entry::History => "view.history",
            Entry::Cookies => "environment.cookies",
            Entry::Preferences => "view.preferences",
            Entry::Theme => {
                let choice = preferences::THEMES
                    .iter()
                    .find(|(choice, _)| *choice == theme)
                    .map_or("", |(_, name)| *name);
                return format!("Theme: {choice}").into();
            }
        };
        commands::label(id).into()
    }

    fn action(self) -> Box<dyn Action> {
        match self {
            Entry::Requests => Box::new(ToggleSidebar),
            Entry::Search => Box::new(OpenCollectionSearch),
            Entry::Environments => Box::new(OpenEnvironments),
            Entry::History => Box::new(OpenHistory),
            Entry::Cookies => Box::new(OpenCookies),
            Entry::Preferences => Box::new(OpenPreferences),
            Entry::Theme => Box::new(ToggleTheme),
        }
    }

    // What its popup says, for the pointer and the keyboard alike, and the action whose key it
    // shows. A locked entry gives the reason instead and has no key.
    fn popup(self, shown: Shown) -> (SharedString, Option<Box<dyn Action>>) {
        match shown.locked(self) {
            Some(reason) => (reason.into(), None),
            None => (self.tip(shown.theme), Some(self.action())),
        }
    }

    // For an entry whose view stays on screen: whether it shows now, and its edge's id. The
    // others open a dialog over the window, so they have no such state.
    fn view(self, shown: Shown) -> Option<(bool, &'static str)> {
        match self {
            Entry::Requests => Some((shown.sidebar, REQUESTS_EDGE_ID)),
            Entry::Environments => Some((shown.environments, ENVIRONMENTS_EDGE_ID)),
            _ => None,
        }
    }
}

/// The column of icon buttons left of the sidebar.
pub struct IconStrip {
    workspace: Entity<Workspace>,
    sidebar: Entity<Sidebar>,
    shown: Shown,
    buttons: [FocusHandle; BUTTONS],
    // The button the arrow keys last reached, where Tab comes back to.
    last: usize,
    // The button whose popup Escape or the pointer hid; it stays hidden until the focus leaves.
    quiet: Option<usize>,
    scroll: ScrollHandle,
    scroll_follow: FocusFollow,
    renders: usize,
    _subscriptions: Vec<Subscription>,
}

impl IconStrip {
    /// A strip whose Search, Environments and lit buttons follow `workspace`, and whose History
    /// follows the rows `sidebar` lists. The theme button follows the app's settings, when it
    /// has any.
    pub fn new(
        workspace: Entity<Workspace>,
        sidebar: Entity<Sidebar>,
        cx: &mut Context<Self>,
    ) -> Self {
        // The sidebar rebuilds its rows after the workspace's notice, so its own is needed too.
        let mut subscriptions = vec![
            cx.observe(&workspace, |this, _, cx| this.follow(cx)),
            cx.observe(&sidebar, |this, _, cx| this.follow(cx)),
        ];
        let settings = cx.try_global::<AppState>().map(|s| s.settings.clone());
        subscriptions
            .extend(settings.map(|settings| cx.observe(&settings, |this, _, cx| this.follow(cx))));
        let shown = Shown::read(&workspace, &sidebar, true, cx);
        Self {
            workspace,
            sidebar,
            shown,
            buttons: std::array::from_fn(|_| cx.focus_handle()),
            last: 0,
            quiet: None,
            scroll: ScrollHandle::new(),
            scroll_follow: FocusFollow::default(),
            renders: 0,
            _subscriptions: subscriptions,
        }
    }

    /// Lights the Requests button while the sidebar is `shown`.
    pub fn set_sidebar_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        if self.shown.sidebar != shown {
            self.shown.sidebar = shown;
            cx.notify();
        }
    }

    /// Whether the Requests button holds the focus.
    pub fn on_requests(&self, window: &Window) -> bool {
        self.buttons[0].is_focused(window)
    }

    /// How many times this view has rendered; tests read it to check what a change redraws.
    #[doc(hidden)]
    pub fn renders(&self) -> usize {
        self.renders
    }

    // The views and the settings notify on every edit, so only what the strip shows counts.
    fn follow(&mut self, cx: &mut Context<Self>) {
        let now = Shown::read(&self.workspace, &self.sidebar, self.shown.sidebar, cx);
        if now != self.shown {
            self.shown = now;
            cx.notify();
        }
    }

    // The button the keyboard's popup stands beside now. It shows with the focus ring, except
    // where the names are on screen anyway.
    fn tipped(&self, window: &Window, cx: &App) -> Option<usize> {
        if self.shown.names || !focus_mode::is_keyboard(cx) || !window.is_window_active() {
            return None;
        }
        self.focused(window).filter(|ix| self.quiet != Some(*ix))
    }

    fn focused(&self, window: &Window) -> Option<usize> {
        self.buttons.iter().position(|b| b.is_focused(window))
    }

    // Hides the keyboard's popup and says whether one showed; without one nothing is redrawn.
    fn hush(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        let tipped = self.tipped(window, cx);
        if tipped.is_some() {
            self.quiet = tipped;
            cx.notify();
        }
        tipped.is_some()
    }

    // Escape is also the key that cancels a request, so it is taken only while a popup shows.
    fn hide_tip(&mut self, _: &HideStripTip, window: &mut Window, cx: &mut Context<Self>) {
        if !self.hush(window, cx) {
            cx.propagate();
        }
    }

    // Up and Down step from the focused button and wrap, Home and End go to the first and last;
    // all pass over locked buttons. Any other key, or one with a modifier, goes on its way.
    fn walk(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.modifiers.modified() {
            return;
        }
        let Some(at) = self.focused(window) else {
            return;
        };
        let back = BUTTONS - 1;
        let to = match event.keystroke.key.as_str() {
            "down" => self.shown.next_open(at + 1, 1),
            "up" => self.shown.next_open(at + back, back),
            "home" => self.shown.next_open(0, 1),
            "end" => self.shown.next_open(back, back),
            _ => return,
        };
        cx.stop_propagation();
        if let Some(to) = to {
            self.last = to;
            self.buttons[to].focus(window, cx);
            cx.notify();
        }
    }
}

impl Render for IconStrip {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        if self.quiet != self.focused(window) {
            self.quiet = None;
        }
        // Read from the live focus here, since a redraw asked for by a focus listener comes late.
        let tipped = self.tipped(window, cx);
        // A lock moves the one Tab stop on to the next button that works.
        let stop = self.shown.next_open(self.last, 1);
        let mut column = v_flex()
            .w_full()
            .flex_none()
            .min_h_full()
            .items_center()
            .py(style::SPACE_1)
            .gap(style::SPACE_1);
        for (ix, entry) in ENTRIES.into_iter().enumerate() {
            if entry == BOTTOM {
                // Takes the spare height, so the buttons below it sit at the bottom.
                column = column.child(
                    div()
                        .id("strip-gap")
                        .test_support()
                        .flex_1()
                        .min_h(style::SPACE_2),
                );
            }
            let button = strip_button(entry, self.shown, cx)
                .track_focus(&self.buttons[ix])
                .tab_stop(stop == Some(ix));
            // The wrapper would take the focus of a click on a locked button.
            let held = div()
                .relative()
                .on_any_mouse_down(|_, window, _| window.prevent_default())
                // The button under the pointer is about to show the pointer's own popup.
                .on_mouse_move(cx.listener(|this, _, window, cx| {
                    this.hush(window, cx);
                }))
                .child(button)
                .children(lit_edge(entry, self.shown, cx))
                .when(tipped == Some(ix), |held| {
                    held.child(key_tip(entry, self.shown, window, cx))
                });
            column = column.child(Followed::new(entry.ids().1, &self.scroll_follow, held));
        }
        v_flex()
            .id("icon-strip")
            .key_context(KEY_CONTEXT)
            .role(Role::Toolbar)
            .aria_orientation(Orientation::Vertical)
            .aria_label("App tools")
            .test_support()
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .bg(cx.theme().sidebar)
            .border_r_1()
            .border_color(cx.theme().sidebar_border)
            // A click in the strip leaves the focus where the user is working.
            .on_any_mouse_down(|_, window, _| window.prevent_default())
            .on_action(cx.listener(Self::hide_tip))
            .on_key_down(cx.listener(Self::walk))
            .on_scroll(cx.listener(|this, _, window, cx| {
                this.hush(window, cx);
            }))
            .child(column)
            .child(self.scroll_follow.watch(&self.scroll))
    }
}

// The accent edge of an entry whose view shows, a bar on the button's left side between its
// rounded corners. A border would read as the focus ring.
fn lit_edge(entry: Entry, shown: Shown, cx: &App) -> Option<impl IntoElement> {
    let (_, id) = entry.view(shown).filter(|(on, _)| *on)?;
    Some(
        div()
            .id(id)
            .test_support()
            .absolute()
            .left_0()
            .top(cx.theme().radius)
            .bottom(cx.theme().radius)
            .w(style::STRIP_EDGE)
            .bg(selection_edge_color(true, cx)),
    )
}

// The popup beside the focused button, the same card the pointer brings up. Deferred, so the
// strip's scroll area cannot cut it off, and placed by this frame's layout.
fn key_tip(entry: Entry, shown: Shown, window: &mut Window, cx: &mut App) -> impl IntoElement {
    let (words, action) = entry.popup(shown);
    let card =
        Tooltip::element(move |_, _| div().id(entry.tip_id()).test_support().child(words.clone()))
            .when_some(action, |card, action| {
                card.action(action.as_ref(), ui::ICON_TIP_CONTEXT)
            })
            .build(window, cx);
    let margin = style::resolve(style::SPACE_1, window);
    div().absolute().left_full().top(relative(0.5)).child(
        deferred(
            anchored()
                .anchor(Anchor::LeftCenter)
                .snap_to_window_with_margin(margin)
                .child(card),
        )
        .with_priority(gpui_kit::base::POPUP_PRIORITY),
    )
}

// The button of `entry`, with its name when names show, locked for the reason its tooltip then
// gives. The tooltip opens beside the strip instead of over the next button.
fn strip_button(entry: Entry, shown: Shown, cx: &App) -> Button {
    let (id, name) = (entry.ids().0, entry.tip(shown.theme));
    let (words, action) = entry.popup(shown);
    let button = match action {
        Some(action) => ui::face_button(id, &name, Some(action.as_ref()), cx),
        None => ui::face_button(id, &name, None, cx)
            .tooltip(words)
            .lock(true, cx),
    };
    let (width, height) = match shown.names {
        true => (style::STRIP_NAMED_BUTTON, style::STRIP_NAMED_HEIGHT),
        false => (style::STRIP_BUTTON, style::STRIP_BUTTON),
    };
    button
        .when(entry == Entry::Requests, |b| {
            b.accessibility_label(REQUESTS)
        })
        .when_some(entry.view(shown), |b, (on, _)| b.view_shown(on, cx))
        .w(width)
        .h(height)
        .p_0()
        .tooltip_placement(Placement::Right)
        .child(face(entry, shown))
}

// What a button shows: its icon, and under it its name, cut with an ellipsis only by an
// interface font wider than the theme's.
fn face(entry: Entry, shown: Shown) -> impl IntoElement {
    let (id, name) = entry.name();
    v_flex()
        .size_full()
        .min_w_0()
        .items_center()
        .justify_center()
        .gap(style::SPACE_0)
        .child(Icon::new(entry.icon(shown.theme)).size(style::STRIP_ICON))
        .when(shown.names, |face| {
            face.child(
                div()
                    .id(id)
                    .test_support()
                    .w_full()
                    .text_size(style::STRIP_NAME_TEXT)
                    .text_center()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .child(name),
            )
        })
}
