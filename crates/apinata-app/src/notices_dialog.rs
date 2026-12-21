//! The Recent notices dialog: the notices shown lately, newest first, to read again and to act
//! on while what their buttons offer still works.

use std::time::SystemTime;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, ThemeStyled as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Context, ElementId, Entity, FocusHandle, Hsla, InteractiveElement as _,
    IntoElement, KeyDownEvent, KeyUpEvent, ParentElement as _, Rems, Render, Role, ScrollHandle,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, TestSupportExt as _,
    Window, actions, div, px,
};
use jiff::ZonedDateTime;

use crate::dialog_focus::ReturnTo;
use crate::last_response::{local, saved_date};
use crate::notice_log::{self, ActionState, LoggedAction, NoticeLog, NoticeRecord};
use crate::scroll_follow::{FocusFollow, Followed};
use crate::sidebar::Sidebar;
use crate::style;
use crate::ui::{self, KeyTooltip as _, LockButton as _, SolidRing as _, ToastKind};
use crate::workspace::Workspace;

actions!(
    apinata,
    [
        /// Lists the notices shown lately.
        OpenNotices
    ]
);

/// The icon of the status bar's button that opens the dialog.
pub const NOTICES_ICON: IconName = IconName::Bell;

const TITLE: &str = "Recent notices";
const EMPTY: &str = "No notices yet";

// The height of a line of a row's heading: its kind, time and count.
const HEADING_LINE: Rems = style::ui(20.);

/// When a notice was shown: "14:32", with the date before it on another day than `now`'s.
pub fn time_label(at: &ZonedDateTime, now: &ZonedDateTime) -> String {
    if at.date() == now.date() {
        at.strftime("%H:%M").to_string()
    } else if at.year() == now.year() {
        saved_date(at)
    } else {
        at.strftime("%-d %b %Y, %H:%M").to_string()
    }
}

// One action as a row draws it.
struct Offer {
    id: &'static str,
    label: SharedString,
    state: ActionState,
    tip: Option<ui::KeyTip>,
}

impl Offer {
    fn of(action: &LoggedAction, cx: &App) -> Self {
        Self {
            id: action.id(),
            label: action.label(),
            state: action.state(cx),
            tip: action.key_tip(cx),
        }
    }

    // What the row says of it: "Undo available", "Undo used" or "Undo no longer available".
    fn words(&self) -> String {
        let state = match self.state {
            ActionState::Ready => "available",
            ActionState::Used => "used",
            ActionState::Gone => "no longer available",
        };
        format!("{} {state}", self.label)
    }
}

// One notice as its row draws it, read from the log while nothing is being updated.
struct Row {
    id: u64,
    kind: Option<ToastKind>,
    time: String,
    repeats: Option<String>,
    text: SharedString,
    offers: Vec<Offer>,
}

impl Row {
    fn of(record: &NoticeRecord, now: &ZonedDateTime, cx: &App) -> Self {
        Self {
            id: record.id,
            kind: record.kind,
            time: time_label(&local(record.at), now),
            repeats: (record.repeats > 1).then(|| format!("{} times", record.repeats)),
            text: record.text.clone(),
            offers: record.actions.iter().map(|a| Offer::of(a, cx)).collect(),
        }
    }

    // The kind's word, icon and colour; the icons are the ones its toast drew, and a neutral
    // notice, whose toast had none, takes the kit's information mark.
    fn kind(&self, cx: &App) -> (&'static str, IconName, Hsla) {
        let theme = cx.theme();
        match self.kind {
            Some(ToastKind::Error) => ("Error", IconName::CircleX, theme.danger),
            Some(ToastKind::Warning) => ("Warning", IconName::TriangleAlert, theme.warning),
            None => ("Notice", IconName::Info, theme.muted_foreground),
        }
    }

    // "Error, 14:32: Could not save. Undo available."
    fn spoken(&self, word: &str) -> String {
        let repeats = (self.repeats.iter()).map(|r| format!(", {r}"));
        let text = self.text.trim_end();
        let stop = if text.ends_with(['.', '!', '?', '\u{2026}']) {
            ""
        } else {
            "."
        };
        let mut out = format!("{word}, {}", self.time);
        out.extend(repeats);
        out.push_str(&format!(": {text}{stop}"));
        out.extend(self.offers.iter().map(|o| format!(" {}.", o.words())));
        out
    }
}

/// The dialog's body: the list and its footer.
pub struct NoticesView {
    log: Entity<NoticeLog>,
    // The selected notice's number and its row when last looked at, since rows shift as
    // notices come and go.
    selected: Option<u64>,
    at: usize,
    scroll: ScrollHandle,
    follow: FocusFollow,
    list_focus: FocusHandle,
    // Where focus goes as an action closes the dialog.
    target: ReturnTo,
    // The Enter or Space that is down, until it is let go.
    down: Option<SharedString>,
    _observing: [Subscription; 4],
}

/// Opens the Recent notices dialog over `window`. Focus goes back to what holds it now, or to
/// `fallback`.
pub fn open(
    workspace: &Entity<Workspace>,
    sidebar: &Entity<Sidebar>,
    fallback: FocusHandle,
    window: &mut Window,
    cx: &mut App,
) {
    let target = ReturnTo::now(fallback, window, cx);
    let log = notice_log::log(cx);
    let newest = log.read(cx).records().next().map(|r| r.id);
    let view = cx.new(|cx| NoticesView {
        selected: newest,
        at: 0,
        scroll: ScrollHandle::new(),
        follow: FocusFollow::default(),
        list_focus: cx.focus_handle().tab_stop(true),
        target,
        down: None,
        // What an action needs may go while the list is open: its collection, its environment
        // or its place in the tree's undo history.
        _observing: [
            cx.observe(&log, |v: &mut NoticesView, _, cx| v.keep_selection(cx)),
            cx.observe(workspace, |_, _, cx| cx.notify()),
            cx.observe(sidebar, |_, _, cx| cx.notify()),
            // A key let go in another window is never reported here.
            cx.observe_window_activation(window, |v: &mut NoticesView, _, _| v.down = None),
        ],
        log,
    });
    let list = view.read(cx).list_focus.clone();
    ui::open_dialog(window, cx, move |dialog, window, _| {
        crate::dialog_frame::place(dialog, window)
            .title(TITLE)
            .close_button(false)
            // Enter belongs to the list and the buttons, so it never closes the dialog.
            .on_ok(|_, _, _| false)
            .w(style::resolve(style::PALETTE_WIDTH, window))
            .child(view.clone())
    });
    list.focus(window, cx);
}

impl NoticesView {
    // The selection stays on its notice as others arrive; once that is dropped, which takes
    // the oldest first, the oldest left is selected.
    fn keep_selection(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<u64> = self.log.read(cx).records().map(|r| r.id).collect();
        let before = self.selected;
        let at = before.and_then(|id| ids.iter().position(|&i| i == id));
        let at = match before {
            Some(_) => at.unwrap_or(ids.len().saturating_sub(1)),
            None => 0,
        };
        // A row pushed along by a new one stays in view, unless it was scrolled away from or is
        // too tall to fit, where the scroll would lose the reader's place.
        if at != self.at && self.fits_in_view(self.at) {
            self.scroll.scroll_to_item(at);
        }
        self.selected = ids.get(at).copied();
        self.at = at;
        cx.notify();
    }

    fn fits_in_view(&self, ix: usize) -> bool {
        let view = self.scroll.bounds();
        let offset = self.scroll.offset().y;
        (self.scroll.bounds_for_item(ix)).is_some_and(|row| {
            row.size.height <= view.size.height
                && row.bottom() + offset > view.top()
                && row.top() + offset < view.bottom()
        })
    }

    // By its number, since a click lands on a drawn row that may have moved in the log.
    fn select(&mut self, id: u64, cx: &mut Context<Self>) {
        let at = self.log.read(cx).records().position(|r| r.id == id);
        if let Some(at) = at {
            (self.selected, self.at) = (Some(id), at);
            cx.notify();
        }
    }

    // Only a fresh press acts: a repeat stops here, before the list or a button takes it. X11
    // reports a repeat as one more press, so the key must also have been let go since.
    fn hold(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        if !matches!(key, "enter" | "space") {
            return;
        }
        if event.is_held || self.down.as_deref() == Some(key) {
            cx.stop_propagation();
        }
        self.down = Some(key.to_owned().into());
    }

    fn let_go(&mut self, event: &KeyUpEvent, _: &mut Window, _: &mut Context<Self>) {
        if self.down.as_deref() == Some(event.keystroke.key.as_str()) {
            self.down = None;
        }
    }

    // Arrows, Home and End move the selection and Enter runs its notice's action; the page
    // keys scroll alone, since a long notice can be taller than the list.
    fn step(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.modifiers.modified() || !self.list_focus.is_focused(window) {
            return;
        }
        let last = self.log.read(cx).records().count().saturating_sub(1);
        let ix = match event.keystroke.key.as_str() {
            "up" => self.at.saturating_sub(1),
            "down" => (self.at + 1).min(last),
            "home" => 0,
            "end" => last,
            "pageup" => return self.page(1., cx),
            "pagedown" => return self.page(-1., cx),
            "enter" => {
                cx.stop_propagation();
                return self.run_first(window, cx);
            }
            _ => return,
        };
        cx.stop_propagation();
        let id = self.log.read(cx).records().nth(ix).map(|r| r.id);
        if let Some(id) = id {
            self.select(id, cx);
            self.scroll.scroll_to_item(ix);
        }
    }

    fn page(&mut self, by: f32, cx: &mut Context<Self>) {
        cx.stop_propagation();
        // A little less than the whole height, so the last line read stays in sight.
        let step = self.scroll.bounds().size.height * 0.9;
        let mut offset = self.scroll.offset();
        offset.y = (offset.y + step * by).clamp(-self.scroll.max_offset().y, px(0.));
        self.scroll.set_offset(offset);
        cx.notify();
    }

    // The selected notice's first action that still applies.
    fn run_first(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let log = self.log.read(cx);
        let record = log.records().find(|r| Some(r.id) == self.selected);
        let ready = record.and_then(|r| {
            let first = (r.actions.iter()).find(|a| a.state(cx) == ActionState::Ready)?;
            Some((r.id, first.id()))
        });
        if let Some((record, action)) = ready {
            self.run(record, action, window, cx);
        }
    }

    // The action is marked used and its toast told to close at once; it runs a defer later,
    // when the dialog is gone and focus is back where it came from. One that ended since the
    // row was drawn only redraws the row.
    fn run(&mut self, record: u64, action: &str, window: &mut Window, cx: &mut Context<Self>) {
        let log = self.log.read(cx);
        let ready = (log.records().find(|r| r.id == record))
            .and_then(|r| r.actions.iter().find(|a| a.id() == action))
            .is_some_and(|a| a.state(cx) == ActionState::Ready);
        if !ready {
            cx.notify();
            return;
        }
        notice_log::run(record, action, window, cx);
        window.close_dialog(cx);
        self.target.focus(window, cx);
    }

    fn row(&self, row: &Row, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let (active, hover, muted) = (theme.list_active, theme.list_hover, theme.muted_foreground);
        let (word, icon, colour) = row.kind(cx);
        let (id, on) = (row.id, Some(row.id) == self.selected);
        let heading = h_flex()
            .flex_wrap()
            .gap_x(style::SPACE_2)
            .text_size(style::TEXT_SMALL)
            .line_height(HEADING_LINE)
            .text_color(muted)
            .child(
                div()
                    .id(("notice-kind", id))
                    .test_support()
                    .text_color(colour)
                    .child(word),
            )
            .child(div().child(row.time.clone()))
            .children(row.repeats.clone().map(|repeats| {
                div()
                    .id(("notice-repeats", id))
                    .test_support()
                    .child(repeats)
            }));
        let offers: Vec<_> = (row.offers.iter())
            .map(|offer| self.offer(id, on, offer, cx).into_any_element())
            .collect();
        h_flex()
            .id(("notice", id))
            .test_support()
            .role(Role::ListBoxOption)
            .aria_label(row.spoken(word))
            .aria_selected(on)
            .flex_none()
            .items_start()
            .gap(style::SPACE_2)
            .pl(style::SPACE_3)
            .pr(style::SCROLLBAR_GUTTER)
            .py(style::SPACE_2)
            .when(on, |r| r.bg(active))
            .when(!on, |r| r.hover(move |s| s.bg(hover)))
            .on_click(cx.listener(move |view, _, _, cx| view.select(id, cx)))
            .child(
                // As tall as the heading's first line, so the icon is centred on it.
                h_flex().flex_none().h(HEADING_LINE).child(
                    div()
                        .id(("notice-icon", id))
                        .test_support()
                        .child(Icon::new(icon).small().text_color(colour)),
                ),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(style::SPACE_1)
                    .child(heading)
                    .child(
                        div()
                            .id(("notice-text", id))
                            .test_support()
                            .whitespace_normal()
                            .child(row.text.clone()),
                    )
                    .when(!offers.is_empty(), |c| {
                        c.child(
                            h_flex()
                                .flex_wrap()
                                .items_center()
                                .gap(style::SPACE_2)
                                .children(offers),
                        )
                    }),
            )
    }

    // A button while the action can run, else words saying why there is none. Only the
    // selected row's buttons are Tab stops, so the list stays one stop however long it is.
    fn offer(
        &self,
        id: u64,
        on: bool,
        offer: &Offer,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let named = |part: &str| ElementId::NamedInteger(format!("{}-{part}", offer.id).into(), id);
        if offer.state != ActionState::Ready {
            return div()
                .id(named("over"))
                .test_support()
                .text_size(style::TEXT_SMALL)
                .text_color(cx.theme().muted_foreground)
                .child(offer.words())
                .into_any_element();
        }
        let action = offer.id;
        let button = Button::new((action, id))
            .solid_ring(cx)
            .key_context(ui::DIALOG_FOOTER_CONTEXT)
            .outline()
            .small()
            .tab_stop(on)
            .label(offer.label.clone())
            .when_some(offer.tip.clone(), |b, tip| b.key_tooltip(tip))
            .on_click(cx.listener(move |view, _, window, cx| {
                cx.stop_propagation();
                view.run(id, action, window, cx);
            }));
        Followed::new(named("follow"), &self.follow, button).into_any_element()
    }

    fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The button is off once the list is empty, so focus moves on before it goes.
        self.list_focus.focus(window, cx);
        self.log.update(cx, |log, cx| log.clear(cx));
    }
}

impl Render for NoticesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = local(SystemTime::now());
        let rows: Vec<Row> = {
            let cx: &App = cx;
            let log = self.log.read(cx);
            log.records().map(|r| Row::of(r, &now, cx)).collect()
        };
        let none = rows.is_empty();
        let rows: Vec<_> = (rows.iter())
            .map(|row| self.row(row, cx).into_any_element())
            .collect();
        let empty = none.then(|| {
            div()
                .id("notices-empty")
                .test_support()
                .p(style::SPACE_3)
                .text_color(cx.theme().muted_foreground)
                .child(EMPTY)
        });
        let focused = self.list_focus.is_focused(window);
        let list = v_flex()
            .id("notices-list")
            .test_support()
            .track_focus(&self.list_focus)
            // Enter is unbound here as in a footer, so it arrives as a key that can be held.
            .key_context(ui::DIALOG_FOOTER_CONTEXT)
            .on_key_down(cx.listener(Self::step))
            .role(Role::ListBox)
            .aria_label(if none {
                format!("{TITLE}: {EMPTY}")
            } else {
                TITLE.into()
            })
            .relative()
            .min_h_0()
            // Room on both edges, so the dialog's clip spares the ring's outer band.
            .py(style::FOCUS_RING_ROOM)
            .child(
                v_flex()
                    .id("notices-rows")
                    .test_support()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .children(empty)
                    .children(rows)
                    .child(self.follow.watch(&self.scroll)),
            )
            .vertical_scrollbar(&self.scroll)
            .when(focused, |list| {
                list.child(
                    div()
                        .absolute()
                        .top(style::FOCUS_RING_ROOM)
                        .left_0()
                        .right_0()
                        .bottom(style::FOCUS_RING_ROOM)
                        .focus_ring_style(window, cx),
                )
            });
        let footer = ui::dialog_footer(
            None,
            [Button::new("notices-clear")
                .solid_ring(cx)
                .ghost()
                .label("Clear")
                .lock(none, cx)
                .on_click(cx.listener(|view, _, window, cx| view.clear(window, cx)))],
            Button::new("notices-close")
                .solid_ring(cx)
                .primary()
                .label("Close")
                .on_click(|_, window, cx| window.close_dialog(cx)),
        );
        v_flex()
            .id("notices-dialog")
            .test_support()
            .capture_key_down(cx.listener(Self::hold))
            .capture_key_up(cx.listener(Self::let_go))
            .max_h(crate::dialog_frame::titled_body_room(window))
            .child(list)
            .child(div().flex_none().child(footer))
    }
}
