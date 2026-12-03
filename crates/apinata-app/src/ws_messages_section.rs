//! The Messages section of a WebSocket tab: the saved messages listed beside the selected
//! one's title and type. Every change sends the whole next list as one `Edit::WsMessages`.

use apinata_core::WsMessage;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::prelude::*;
use gpui_kit::{
    Div, Entity, EventEmitter, SharedString, Subscription, TestSupportExt, Window, div, px,
};

use crate::command::Edit;
use crate::section::SectionEdit;
use crate::style::{self, FORM_INPUT_WIDTH, SPACE_1, SPACE_2};
use crate::ui::{self, IdItem, IdSelect, LockButton as _, SolidRing as _};
use crate::ws_messages;

/// Lists a WebSocket request's messages and edits the selected one's title and type.
pub struct WsMessagesSection {
    messages: Vec<WsMessage>,
    title: Entity<InputState>,
    // The message index and title the title field was last filled from.
    title_shown: Option<(usize, String)>,
    type_select: Entity<IdSelect>,
    _subs: Vec<Subscription>,
}

impl EventEmitter<SectionEdit> for WsMessagesSection {}

impl WsMessagesSection {
    /// An empty section; `load` fills it.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let title = cx.new(|cx| InputState::new(window, cx).placeholder("Title"));
        let type_select = cx.new(|cx| SelectState::new(type_rows("json"), None, window, cx));
        // Core trims titles, so a title goes out only once typing is done: on Enter or when
        // the field loses focus, never per keystroke.
        let subs = vec![
            cx.subscribe(&title, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    this.commit_title(cx);
                }
            }),
            cx.subscribe_in(
                &type_select,
                window,
                |this, _, event: &SelectEvent<Vec<IdItem>>, window, cx| {
                    if let SelectEvent::Confirm(Some(t)) = event {
                        this.set_type(t, window, cx);
                    }
                },
            ),
        ];
        WsMessagesSection {
            messages: Vec::new(),
            title,
            title_shown: None,
            type_select,
            _subs: subs,
        }
    }

    /// Shows `messages`; keeps the title being typed when only another field changed.
    pub fn load(&mut self, messages: &[WsMessage], window: &mut Window, cx: &mut Context<Self>) {
        self.messages = messages.to_vec();
        let Some((index, message)) = self.current() else {
            self.title_shown = None;
            cx.notify();
            return;
        };
        let shown = (index, message.title.clone());
        let message_type = message.message_type.clone();
        if self.title_shown.as_ref() != Some(&shown) {
            ui::sync_input_text(&self.title, &shown.1, window, cx);
            self.title_shown = Some(shown);
        }
        self.show_type(&message_type, window, cx);
        cx.notify();
    }

    /// Sets the selected message's type.
    pub fn set_type(&mut self, message_type: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some((index, _)) = self.current() else {
            return;
        };
        self.show_type(message_type, window, cx);
        self.send(
            ws_messages::set_type(&self.messages, index, message_type),
            cx,
        );
    }

    /// Whether `edit`, which this section sent, was built from a list a load has since
    /// replaced.
    pub fn lags(&self, edit: &Edit) -> bool {
        matches!(edit, Edit::WsMessages(sent) if *sent != self.messages)
    }

    // The message the editor shows: the selected one, or the first when none is.
    fn current(&self) -> Option<(usize, &WsMessage)> {
        let index = ws_messages::selected(&self.messages).unwrap_or(0);
        self.messages.get(index).map(|m| (index, m))
    }

    fn show_type(&mut self, message_type: &str, window: &mut Window, cx: &mut Context<Self>) {
        let value = SharedString::from(message_type.to_owned());
        self.type_select.update(cx, |s, cx| {
            s.set_items(type_rows(message_type), window, cx);
            s.set_selected_value(&value, window, cx);
        });
    }

    // Renames the message the field was filled from, while it still holds that title, so a
    // commit that lands after the list moved on never retitles another message.
    fn commit_title(&mut self, cx: &mut Context<Self>) {
        let Some((index, title)) = self.title_shown.clone() else {
            return;
        };
        let text = self.title.read(cx).value().to_string();
        let same = self.messages.get(index).is_some_and(|m| m.title == title);
        if same && text != title {
            let next = ws_messages::rename(&self.messages, index, &text);
            // The field now stands for the title sent, so its echo leaves later typing alone.
            self.title_shown = Some((index, next[index].title.clone()));
            self.send(next, cx);
        }
    }

    // Sends `next` when it differs, keeping it as the list shown until the snapshot echoes it.
    fn send(&mut self, next: Vec<WsMessage>, cx: &mut Context<Self>) {
        if next == self.messages {
            return;
        }
        self.messages = next.clone();
        cx.emit(SectionEdit::new(Edit::WsMessages(next)));
        cx.notify();
    }

    // Moves the shown message by `step` places, staying inside the list.
    fn shift(&mut self, step: isize, cx: &mut Context<Self>) {
        self.commit_title(cx);
        let Some((index, _)) = self.current() else {
            return;
        };
        let Some(to) = index.checked_add_signed(step) else {
            return;
        };
        self.send(ws_messages::move_to(&self.messages, index, to), cx);
    }

    fn row(&self, ix: usize, message: &WsMessage, shown: bool, cx: &Context<Self>) -> Div {
        let theme = cx.theme();
        let (active, hover, accent) = (theme.list_active, theme.list_hover, theme.primary);
        // The shown row carries the one accent, a mark on its left edge, as the sidebar does.
        let mark = div()
            .w(px(2.))
            .h_full()
            .flex_shrink_0()
            .rounded_l(style::RADIUS)
            .when(shown, |m| m.bg(accent));
        div().child(
            h_flex()
                .id(("ws-message", ix))
                .test_support()
                .w_full()
                .h(style::ROW_HEIGHT)
                .rounded(style::RADIUS)
                .cursor_pointer()
                .when(shown, |r| r.bg(active))
                .when(!shown, |r| r.hover(move |s| s.bg(hover)))
                .child(mark)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .pl(SPACE_2)
                        .truncate()
                        .child(message.title.clone()),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.commit_title(cx);
                    let next = ws_messages::select(&this.messages, ix);
                    this.send(next, cx);
                })),
        )
    }
}

// The type picker's rows, keyed by the type so an unknown one has a stable id too.
fn type_rows(current: &str) -> Vec<IdItem> {
    ui::id_items("ws-message-type", ws_messages::type_items(current))
}

impl Render for WsMessagesSection {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let add = cx.listener(|this, _, _, cx| {
            this.commit_title(cx);
            let (next, _) = ws_messages::add(&this.messages);
            this.send(next, cx);
        });
        let Some((shown, _)) = self.current() else {
            return v_flex()
                .id("ws-messages-empty")
                .test_support()
                .items_start()
                .gap(SPACE_2)
                .text_color(cx.theme().muted_foreground)
                .child("No saved messages.")
                .child(
                    Button::new("ws-message-add")
                        .solid_ring(cx)
                        .ghost()
                        .label("Add message")
                        .on_click(add),
                )
                .into_any_element();
        };
        let last = self.messages.len() - 1;
        let header = h_flex()
            .w_full()
            .gap(SPACE_1)
            .child(
                div()
                    .flex_1()
                    .text_size(style::TEXT_SMALL)
                    .text_color(cx.theme().muted_foreground)
                    .child("Messages"),
            )
            .child(
                ui::icon_button("ws-message-add", IconName::Plus, "Add message", None, cx)
                    .on_click(add),
            )
            .child(
                ui::icon_button("ws-message-up", IconName::ChevronUp, "Move up", None, cx)
                    .lock(shown == 0, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.shift(-1, cx))),
            )
            .child(
                ui::icon_button(
                    "ws-message-down",
                    IconName::ChevronDown,
                    "Move down",
                    None,
                    cx,
                )
                .lock(shown == last, cx)
                .on_click(cx.listener(|this, _, _, cx| this.shift(1, cx))),
            )
            .child(
                ui::icon_button(
                    "ws-message-remove",
                    IconName::Close,
                    "Remove message",
                    None,
                    cx,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some((index, _)) = this.current() {
                        this.send(ws_messages::remove(&this.messages, index), cx)
                    }
                })),
            );
        let rows =
            (self.messages.iter().enumerate()).map(|(ix, m)| self.row(ix, m, ix == shown, cx));
        let list = v_flex()
            .w(style::ENV_EDITOR_LIST_WIDTH)
            .flex_none()
            .gap(SPACE_1)
            .child(header)
            .children(rows);
        let editor = v_flex()
            .flex_1()
            .min_w_0()
            .gap(SPACE_2)
            .child(ui::form_row(
                "ws-message-title-row",
                "Title",
                ui::padded_input(
                    Input::new(&self.title)
                        .id("ws-message-title")
                        .w(style::WIDE_INPUT_WIDTH)
                        .bg(ui::field_fill(false, cx)),
                    &self.title,
                ),
            ))
            .child(ui::form_row(
                "ws-message-type-row",
                "Type",
                div()
                    .w(FORM_INPUT_WIDTH)
                    .child(Select::new(&self.type_select).id("ws-message-type")),
            ));
        h_flex()
            .id("ws-messages-list")
            .items_start()
            .w_full()
            .gap(style::SPACE_4)
            .child(list)
            .child(editor)
            .into_any_element()
    }
}
