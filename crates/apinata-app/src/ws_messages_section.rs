//! The Messages section of a WebSocket tab: the saved messages listed beside the selected
//! one's title, type and data. Every change sends the whole next list as one `Edit::WsMessages`.

use apinata_core::WsMessage;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Editor, EditorState, Input, InputEvent, InputState};
use gpui_kit::component::select::{SelectEvent, SelectState};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Div, Entity, EventEmitter, SharedString, Subscription, TestSupportExt, Window, div, px,
};

use crate::body_text::{beautify_json, beautify_xml};
use crate::command::Edit;
use crate::editor_keys::EditorKeys;
use crate::held_text;
use crate::hidden_tokens::HiddenTokens as _;
use crate::request_editor::{KEY_CONTEXT, SendRequest};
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
    // The field's text as last put there or sent from it, which can differ from the title
    // stored; only text that differs from this was typed.
    title_box: String,
    type_select: Entity<IdSelect>,
    data: Entity<EditorState>,
    // Whether the data editor wraps long lines, following the Preferences default.
    wrap: bool,
    // The message index the data editor was last filled from; `None` while a sent change to
    // the list's shape has yet to come back, so stray keystrokes never land in another message.
    data_shown: Option<usize>,
    keys: Entity<EditorKeys>,
    hidden: crate::hidden_inlays::Watched,
    // Why the last Beautify refused the data; cleared by the next data edit or by a load
    // that shows another message or other data.
    beautify_error: Option<String>,
    // Whether the tab's session is open, so Send and Send all can go out.
    open: bool,
    _subs: Vec<Subscription>,
}

/// Asks the editor to send over the tab's open session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WsSendRequest {
    /// The selected saved message.
    Selected,
    /// Every saved message with data, in order.
    All,
}

// The column of the data cell in an edit's typing key, so a run of keystrokes in one
// message's data is one undo step.
const DATA_COLUMN: u8 = 1;

impl EventEmitter<SectionEdit> for WsMessagesSection {}
impl EventEmitter<WsSendRequest> for WsMessagesSection {}

impl WsMessagesSection {
    /// An empty section; `load` fills it.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let title = crate::hidden_tokens::input(window, cx, |s| s.placeholder("Title"));
        let type_select = cx.new(|cx| SelectState::new(type_rows("json"), None, window, cx));
        let wrap = crate::settings::wrap_editors(cx);
        let data = cx.new(|cx| {
            EditorState::new(window, cx)
                .language("text")
                .soft_wrap(wrap)
        });
        let keys = cx.new(|cx| EditorKeys::new(&data, cx));
        let hidden = crate::hidden_inlays::watch(&data, cx);
        let mut subs = Vec::new();
        subs.extend(ui::follow_line_numbers(&data, window, cx));
        if let Some(app) = cx.try_global::<crate::app::AppState>() {
            let settings = app.settings.clone();
            subs.push(cx.observe_in(&settings, window, |this, _, window, cx| {
                let want = crate::settings::wrap_editors(cx);
                if want != this.wrap {
                    this.wrap = want;
                    (this.data).update(cx, |c, cx| c.set_soft_wrap(want, window, cx));
                    cx.notify();
                }
            }));
        }
        // Core trims titles, so a title goes out only once typing is done: on Enter or when
        // the field loses focus, never per keystroke.
        subs.extend([
            held_text::watch(
                &title,
                window,
                cx,
                Self::holds_title,
                |this: &mut Self, _, window, cx| {
                    this.commit_title(window, cx);
                },
            ),
            cx.subscribe_in(
                &type_select,
                window,
                |this, _, event: &SelectEvent<Vec<IdItem>>, window, cx| {
                    if let SelectEvent::Confirm(Some(t)) = event {
                        this.set_type(t, window, cx);
                    }
                },
            ),
            cx.subscribe(&data, |this, state, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = state.read(cx).value().to_string();
                    this.edit_data(&text, cx);
                }
            }),
            cx.observe(&keys, |_, _, cx| cx.notify()),
        ]);
        WsMessagesSection {
            messages: Vec::new(),
            title,
            title_shown: None,
            title_box: String::new(),
            type_select,
            data,
            wrap,
            data_shown: None,
            keys,
            hidden,
            beautify_error: None,
            open: false,
            _subs: subs,
        }
    }

    /// Offers Send and Send all only while the tab's session is open.
    pub fn set_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.open != open {
            self.open = open;
            cx.notify();
        }
    }

    /// Shows `messages`; keeps the title being typed when only another field changed.
    pub fn load(&mut self, messages: &[WsMessage], window: &mut Window, cx: &mut Context<Self>) {
        let was_shown =
            (self.data_shown).and_then(|i| self.messages.get(i).map(|m| (i, m.data.clone())));
        self.messages = messages.to_vec();
        let Some((index, message)) = self.current() else {
            self.title_shown = None;
            self.data_shown = None;
            cx.notify();
            return;
        };
        let shown = (index, message.title.clone());
        let message_type = message.message_type.clone();
        let data = message.data.clone();
        if self.title_shown.as_ref() != Some(&shown) {
            self.title_box = ui::fill_input(&self.title, &shown.1, window, cx);
            self.title_shown = Some(shown);
        }
        self.show_type(&message_type, window, cx);
        // A Beautify refusal stands until the shown message or its data changes, so a snapshot
        // from an unrelated edit leaves it. The editor's change event then finds the list
        // already holding this data, so a load never sends an edit.
        if was_shown.as_ref() != Some(&(index, data.clone())) {
            self.beautify_error = None;
        }
        self.data_shown = Some(index);
        ui::sync_editor_text(&self.data, &data, window, cx);
        cx.notify();
    }

    /// Re-lays out the shown message's JSON or XML data by whitespace alone, as one undo
    /// step in both the tab and the editor. Data that does not parse stays as written and
    /// the section says why.
    pub fn beautify(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((index, message)) = self.current() else {
            return;
        };
        let layout = match message.message_type.as_str() {
            "json" => beautify_json,
            "xml" => beautify_xml,
            _ => return,
        };
        let text = message.data.clone();
        if text.trim().is_empty() {
            return;
        }
        match layout(&text) {
            Ok(laid_out) => {
                self.beautify_error = None;
                // The list goes out first, as one untyped edit, so the editor's change event
                // finds it already sent; `replace_all` keeps the editor's own undo and caret.
                let next = ws_messages::set_data(&self.messages, index, &laid_out);
                if self.send(next, cx) {
                    (self.data).update(cx, |c, cx| c.replace_all(laid_out, window, cx));
                }
            }
            Err(message) => self.beautify_error = Some(message),
        }
        cx.notify();
    }

    /// Whether the data editor wraps long lines.
    pub fn wrap(&self) -> bool {
        self.wrap
    }

    /// Sets the selected message's type.
    pub fn set_type(&mut self, message_type: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some((index, _)) = self.current() else {
            return;
        };
        // The picker already shows the pick, so a refused one goes back to the message's own type.
        let next = ws_messages::set_type(&self.messages, index, message_type);
        self.send(next, cx);
        let shown = self.messages[index].message_type.clone();
        self.show_type(&shown, window, cx);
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
        let language = data_language(message_type);
        self.data.update(cx, |c, cx| {
            if c.language_name() != language {
                c.set_highlighter(language, cx);
            }
        });
    }

    // Sends a keystroke in the data editor as an edit of the shown message's data, keyed to
    // that message's data cell so the run merges into one undo step.
    fn edit_data(&mut self, text: &str, cx: &mut Context<Self>) {
        let Some(index) = self.data_shown else {
            return;
        };
        if self.messages.get(index).is_none_or(|m| m.data == text) {
            return;
        }
        self.beautify_error = None;
        let next = ws_messages::set_data(&self.messages, index, text);
        self.send_typed(next, Some((index, DATA_COLUMN)), cx);
    }

    /// Whether the title field holds text that would retitle its message and is not sent yet.
    pub fn holds_title(&self, cx: &App) -> bool {
        self.retitled(cx).is_some()
    }

    /// Takes the title typed as sent and returns the edit it owes, for the caller to send ahead
    /// of a save; `None` when the field holds nothing new. The field keeps its text and caret.
    pub fn take_title(&mut self, cx: &mut Context<Self>) -> Option<Edit> {
        let (index, next) = self.retitled(cx)?;
        self.title_shown = Some((index, next[index].title.clone()));
        self.title_box = self.title.read(cx).value().to_string();
        self.messages = next.clone();
        cx.notify();
        Some(Edit::WsMessages(next))
    }

    /// Puts the message's title back in the field, dropping text typed but not sent.
    pub fn discard_title(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((_, title)) = &self.title_shown {
            self.title_box = ui::fill_input(&self.title, title, window, cx);
            cx.notify();
        }
    }

    // The message the field was filled from and the list with it retitled as typed, when that
    // changes anything. It must still have the title it had then, so text left over after the
    // list moved on never retitles another message.
    fn retitled(&self, cx: &App) -> Option<(usize, Vec<WsMessage>)> {
        let (index, title) = self.title_shown.as_ref()?;
        let text = self.title.read(cx).value();
        if text.as_ref() == self.title_box || self.messages.get(*index)?.title != *title {
            return None;
        }
        let next = ws_messages::rename(&self.messages, *index, &text);
        (next[*index].title != *title).then_some((*index, next))
    }

    // Sends the title typed. It is stored trimmed, or as `message N` when blank, and the field
    // then shows it as stored. False when the folder takes no edits and the field keeps the
    // title: the caller must then not show another message in its place.
    fn commit_title(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.holds_title(cx) && held_text::refused(cx) {
            return false;
        }
        let edit = self.take_title(cx);
        let stored = (self.title_shown.as_ref())
            .filter(|(index, title)| self.messages.get(*index).is_some_and(|m| m.title == *title));
        if let Some((_, title)) = stored {
            self.title_box = ui::fill_input(&self.title, title, window, cx);
        }
        if let Some(edit) = edit {
            cx.emit(SectionEdit::new(edit));
        }
        true
    }

    // Sends `next` when it differs, keeping it as the list shown until the snapshot echoes it;
    // false when nothing went out. A click's change is refused here where the folder takes no
    // edits, or the list would part from the file and a typed title from its message.
    fn send(&mut self, next: Vec<WsMessage>, cx: &mut Context<Self>) -> bool {
        if next == self.messages || held_text::refused(cx) {
            return false;
        }
        self.send_typed(next, None, cx);
        true
    }

    // Sends `next` when it differs, for an edit a keystroke in the cell `typed` caused.
    fn send_typed(
        &mut self,
        next: Vec<WsMessage>,
        typed: Option<(usize, u8)>,
        cx: &mut Context<Self>,
    ) {
        if next == self.messages {
            return;
        }
        let reshaped = next.len() != self.messages.len()
            || ws_messages::selected(&next) != ws_messages::selected(&self.messages);
        if reshaped {
            self.data_shown = None;
        }
        self.messages = next.clone();
        let mut edit = SectionEdit::new(Edit::WsMessages(next));
        edit.typed = typed;
        cx.emit(edit);
        cx.notify();
    }

    // Moves the shown message by `step` places, staying inside the list.
    fn shift(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        if !self.commit_title(window, cx) {
            return;
        }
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
                .on_click(cx.listener(move |this, _, window, cx| {
                    if !this.commit_title(window, cx) {
                        return;
                    }
                    let next = ws_messages::select(&this.messages, ix);
                    this.send(next, cx);
                })),
        )
    }
}

impl WsMessagesSection {
    // Send and Send all at the Title row's end, so a short pane never scrolls them away;
    // locked until the session is open.
    fn send_row(&self, cx: &mut Context<Self>) -> Div {
        let closed = !self.open;
        let why = closed.then_some("Connect first");
        let send = Button::new("ws-send")
            .solid_ring(cx)
            .primary()
            .small()
            .label("Send");
        let send = match why {
            Some(why) => send.tooltip(why),
            None => send.tooltip_with_action(
                "Send the selected message",
                &SendRequest,
                Some(KEY_CONTEXT),
            ),
        };
        h_flex()
            .flex_none()
            .gap(SPACE_2)
            .child(
                send.lock_filled(closed, cx)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(WsSendRequest::Selected))),
            )
            .child(
                Button::new("ws-send-all")
                    .solid_ring(cx)
                    .small()
                    .label("Send all")
                    .tooltip(why.unwrap_or("Send every message with data, in order"))
                    .lock(closed, cx)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(WsSendRequest::All))),
            )
    }
}

// The grammar a message's data is highlighted with, as the body editor picks it: XML borrows
// the HTML grammar and any other type stays plain.
fn data_language(message_type: &str) -> &'static str {
    match message_type {
        "json" => "json",
        "xml" => "html",
        _ => "text",
    }
}

// The type picker's rows, keyed by the type so an unknown one has a stable id too.
fn type_rows(current: &str) -> Vec<IdItem> {
    ui::id_items("ws-message-type", ws_messages::type_items(current))
}

impl Render for WsMessagesSection {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let add = cx.listener(|this, _, window, cx| {
            if !this.commit_title(window, cx) {
                return;
            }
            let (next, _) = ws_messages::add(&this.messages);
            this.send(next, cx);
        });
        let Some((shown, current)) = self.current() else {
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
        let beautify = matches!(current.message_type.as_str(), "json" | "xml").then(|| {
            Button::new("ws-message-beautify")
                .solid_ring(cx)
                .ghost()
                .small()
                .label("Beautify")
                .tooltip("Re-indent the message")
                .on_click(cx.listener(|this, _, window, cx| this.beautify(window, cx)))
        });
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
                    .on_click(cx.listener(|this, _, window, cx| this.shift(-1, window, cx))),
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
                .on_click(cx.listener(|this, _, window, cx| this.shift(1, window, cx))),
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
                        this.send(ws_messages::remove(&this.messages, index), cx);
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
                h_flex()
                    .w_full()
                    .gap(SPACE_2)
                    .child(ui::padded_input(
                        Input::new(&self.title)
                            .hidden_tokens()
                            .unmarked_badge("ws-message-title", &self.title, cx)
                            .id("ws-message-title")
                            .w(style::WIDE_INPUT_WIDTH)
                            .bg(ui::field_fill(false, cx)),
                        &self.title,
                    ))
                    .child(div().flex_1())
                    .child(self.send_row(cx)),
            ))
            .child(ui::form_row(
                "ws-message-type-row",
                "Type",
                h_flex()
                    .w_full()
                    .gap(SPACE_2)
                    .child(
                        div()
                            .w(FORM_INPUT_WIDTH)
                            .child(ui::select_field(&self.type_select).id("ws-message-type")),
                    )
                    .children(beautify)
                    .children(crate::editor_keys::mode_label(
                        "ws-message-vim-mode",
                        &self.keys,
                        cx,
                    ))
                    .child(crate::hidden_inlays::chip_slot(
                        self.hidden.chip("ws-message-hidden", cx),
                    )),
            ))
            // The error row shares the editor's floor, as the body's does, so the editor
            // grows into the pane yet a short pane keeps the error in view.
            .child(
                v_flex()
                    .w_full()
                    .flex_1()
                    .min_h(style::EDITOR_MIN_HEIGHT)
                    .gap_2()
                    .child(
                        crate::editor_keys::scope(div().id("ws-message-data"), &self.keys, cx)
                            .test_support()
                            .w_full()
                            .flex_1()
                            .min_h_0()
                            .child(ui::ringed_editor(
                                Editor::new(&self.data).h_full(),
                                &self.data,
                            )),
                    )
                    .children(self.beautify_error.clone().map(|message| {
                        div()
                            .id("ws-message-beautify-error")
                            .test_support()
                            .text_xs()
                            .text_color(cx.theme().danger)
                            .child(message)
                    })),
            );
        h_flex()
            .id("ws-messages-list")
            .items_stretch()
            .w_full()
            .flex_1()
            .gap(style::SPACE_4)
            .child(list)
            .child(editor)
            .into_any_element()
    }
}
