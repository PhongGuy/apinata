//! The Messages section of a gRPC tab: one card per saved message, each with its title and
//! JSON body. Every change sends the whole next list as one `Edit::GrpcMessages`.

use apinata_core::{GrpcMessage, GrpcMethodType};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Editor, EditorState, Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{App, Div, Entity, EventEmitter, Subscription, TestSupportExt, Window, div};

use crate::command::Edit;
use crate::editor_keys::{self, EditorKeys};
use crate::grpc_messages;
use crate::held_text;
use crate::hidden_tokens::HiddenTokens as _;
use crate::section::SectionEdit;
use crate::style::{self, SPACE_1, SPACE_2};
use crate::ui::{self, SolidRing as _};

/// Edits a gRPC request's saved messages, one card each.
pub struct GrpcMessagesSection {
    messages: Vec<GrpcMessage>,
    // One card per message, in step with `messages`: a remove drops its card in the same call
    // that sends the list, so typing never lands in a neighbour.
    cards: Vec<Card>,
    kind: Option<GrpcMethodType>,
    example: Option<String>,
    // Whether the body editors wrap long lines, following the Preferences default.
    wrap: bool,
    // Whether a client or bidi stream is open, so each card offers Send.
    open: bool,
    _subs: Vec<Subscription>,
}

struct Card {
    title: Entity<InputState>,
    // The title the field was last filled from, so a load leaves a title being typed alone.
    title_shown: String,
    // The field's text as last put there or sent from it, which can differ from the title
    // stored; only text that differs from this was typed.
    title_box: String,
    body: Entity<EditorState>,
    // The body's key map, so Vim and Emacs keys reach every card as they do other editors.
    keys: Entity<EditorKeys>,
    hidden: crate::hidden_inlays::Watched,
    _subs: [Subscription; 3],
    _line_numbers: Option<Subscription>,
}

// The column of the body cell in an edit's typing key, so a run of keystrokes in one card's
// body is one undo step.
const BODY_COLUMN: u8 = 1;

impl EventEmitter<SectionEdit> for GrpcMessagesSection {}

/// Asks the editor to send card `.0` on the tab's open stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GrpcSendMessage(pub usize);

impl EventEmitter<GrpcSendMessage> for GrpcMessagesSection {}

impl GrpcMessagesSection {
    /// An empty section; `load` fills it.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let wrap = crate::settings::wrap_editors(cx);
        let mut subs = Vec::new();
        if let Some(app) = cx.try_global::<crate::app::AppState>() {
            let settings = app.settings.clone();
            subs.push(cx.observe_in(&settings, window, |this, _, window, cx| {
                let want = crate::settings::wrap_editors(cx);
                if want != this.wrap {
                    this.wrap = want;
                    for card in &this.cards {
                        (card.body).update(cx, |c, cx| c.set_soft_wrap(want, window, cx));
                    }
                    cx.notify();
                }
            }));
        }
        GrpcMessagesSection {
            messages: Vec::new(),
            cards: Vec::new(),
            kind: None,
            example: None,
            wrap,
            open: false,
            _subs: subs,
        }
    }

    /// Shows `messages`: one card each, text replaced only where it differs.
    pub fn load(&mut self, messages: &[GrpcMessage], window: &mut Window, cx: &mut Context<Self>) {
        self.messages = messages.to_vec();
        self.fit_cards(window, cx);
        cx.notify();
    }

    /// The chosen method's kind and input example; `None` when unknown.
    pub fn set_method(
        &mut self,
        kind: Option<GrpcMethodType>,
        example: Option<String>,
        cx: &mut Context<Self>,
    ) {
        // The editor calls this from a model observer, so only a real change redraws.
        if self.kind != kind || self.example != example {
            self.kind = kind;
            self.example = example;
            cx.notify();
        }
    }

    /// Whether a client or bidi stream is open, so each card shows Send.
    pub fn set_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.open != open {
            self.open = open;
            cx.notify();
        }
    }

    /// The chosen method's input example, when one is known.
    pub fn example(&self) -> Option<&str> {
        self.example.as_deref()
    }

    /// Whether `edit`, sent by this section, was built from a list a load has since replaced.
    pub fn lags(&self, edit: &Edit) -> bool {
        matches!(edit, Edit::GrpcMessages(sent) if *sent != self.messages)
    }

    // Truncates or extends the cards to the list, then refills each card's text where the
    // model moved on. The body's change event then finds the list already holding the text,
    // so a refill never sends an edit.
    fn fit_cards(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cards.truncate(self.messages.len());
        while self.cards.len() < self.messages.len() {
            let card = self.new_card(window, cx);
            self.cards.push(card);
        }
        for (card, message) in self.cards.iter_mut().zip(&self.messages) {
            if card.title_shown != message.title {
                card.title_box = ui::fill_input(&card.title, &message.title, window, cx);
                card.title_shown = message.title.clone();
            }
            ui::sync_editor_text(&card.body, &message.message, window, cx);
        }
    }

    // A blank card whose events look up its current index on each event, never a captured
    // one, since removes above it shift it down.
    fn new_card(&self, window: &mut Window, cx: &mut Context<Self>) -> Card {
        let title = crate::hidden_tokens::input(window, cx, |s| s.placeholder("Title"));
        let wrap = self.wrap;
        let body = cx.new(|cx| {
            EditorState::new(window, cx)
                .language("json")
                .soft_wrap(wrap)
        });
        let keys = cx.new(|cx| EditorKeys::new(&body, cx));
        let hidden = crate::hidden_inlays::watch(&body, cx);
        let line_numbers = ui::follow_line_numbers(&body, window, cx);
        // Core keeps titles as typed, so a title goes out only once typing is done: on Enter
        // or when the field loses focus, never per keystroke.
        let subs = [
            held_text::watch(
                &title,
                window,
                cx,
                Self::holds_titles,
                |this: &mut Self, title, window, cx| {
                    if let Some(index) = this.cards.iter().position(|c| c.title == *title) {
                        this.commit_title(index, window, cx);
                    }
                },
            ),
            cx.subscribe(&body, |this, body, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change)
                    && let Some(index) = this.cards.iter().position(|c| c.body == body)
                {
                    let text = body.read(cx).value().to_string();
                    let next = grpc_messages::set_text(&this.messages, index, &text);
                    this.send(next, Some((index, BODY_COLUMN)), cx);
                }
            }),
            cx.observe(&keys, |_, _, cx| cx.notify()),
        ];
        Card {
            title,
            title_shown: String::new(),
            title_box: String::new(),
            body,
            keys,
            hidden,
            _subs: subs,
            _line_numbers: line_numbers,
        }
    }

    /// Whether a card's title field holds text that would retitle its message and is not sent yet.
    pub fn holds_titles(&self, cx: &App) -> bool {
        (0..self.cards.len()).any(|index| self.retitled(index, cx).is_some())
    }

    /// Takes the titles typed as sent and returns the one edit they owe, for the caller to send
    /// ahead of a save; `None` when no field holds anything new. The fields keep their text.
    pub fn take_titles(&mut self, cx: &mut Context<Self>) -> Option<Edit> {
        // Each take builds on the list of the one before, so the last edit carries them all.
        let mut edit = None;
        for index in 0..self.cards.len() {
            edit = self.take_title(index, cx).or(edit);
        }
        edit
    }

    /// Puts each message's title back in its field, dropping text typed but not sent.
    pub fn discard_titles(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for card in &mut self.cards {
            card.title_box = ui::fill_input(&card.title, &card.title_shown, window, cx);
        }
        cx.notify();
    }

    // The list with the card's message retitled as typed, when that changes anything. The message
    // must still have the title the field was filled from, so text left over after the list
    // moved on never retitles it.
    fn retitled(&self, index: usize, cx: &App) -> Option<Vec<GrpcMessage>> {
        let card = self.cards.get(index)?;
        let text = card.title.read(cx).value();
        if text.as_ref() == card.title_box || self.messages.get(index)?.title != card.title_shown {
            return None;
        }
        let next = grpc_messages::rename(&self.messages, index, &text);
        (next[index].title != card.title_shown).then_some(next)
    }

    fn take_title(&mut self, index: usize, cx: &mut Context<Self>) -> Option<Edit> {
        let next = self.retitled(index, cx)?;
        let card = &mut self.cards[index];
        card.title_shown = next[index].title.clone();
        card.title_box = card.title.read(cx).value().to_string();
        self.messages = next.clone();
        cx.notify();
        Some(Edit::GrpcMessages(next))
    }

    // Sends the title typed in the card. A blank one is stored as `message N`, and the field
    // then shows it as stored.
    fn commit_title(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let edit = self.take_title(index, cx);
        let card = &mut self.cards[index];
        if (self.messages.get(index)).is_some_and(|m| m.title == card.title_shown) {
            card.title_box = ui::fill_input(&card.title, &card.title_shown, window, cx);
        }
        if let Some(edit) = edit {
            cx.emit(SectionEdit::new(edit));
        }
    }

    // Sends `next` when it differs, keeping it as the list shown until the snapshot echoes it;
    // false when nothing went out. A click's change is refused here where the folder takes no
    // edits, or the cards would part from the file and a typed title from its message.
    fn send(
        &mut self,
        next: Vec<GrpcMessage>,
        typed: Option<(usize, u8)>,
        cx: &mut Context<Self>,
    ) -> bool {
        if next == self.messages || (typed.is_none() && held_text::refused(cx)) {
            return false;
        }
        self.messages = next.clone();
        let mut edit = SectionEdit::new(Edit::GrpcMessages(next));
        edit.typed = typed;
        cx.emit(edit);
        cx.notify();
        true
    }

    // Whether card `ix` goes unsent: a unary or server-streaming call sends only the first
    // message that is not blank, the one the call itself picks.
    fn unsent(&self, ix: usize) -> bool {
        let sends_one = matches!(
            self.kind,
            Some(GrpcMethodType::Unary | GrpcMethodType::ServerStreaming)
        );
        let sent = (self.messages.iter()).position(|m| !m.message.trim().is_empty());
        sends_one && sent != Some(ix)
    }

    fn card(&self, ix: usize, card: &Card, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let example = self.example.is_some().then(|| {
            Button::new(("grpc-message-example", ix))
                .solid_ring(cx)
                .ghost()
                .small()
                .label("Use example")
                .tooltip("Replace this message with the method's example")
                .on_click(cx.listener(move |this, _, window, cx| {
                    if let Some(example) = this.example.clone() {
                        let next = grpc_messages::set_text(&this.messages, ix, &example);
                        this.send(next, None, cx);
                        this.fit_cards(window, cx);
                    }
                }))
        });
        let send = self.open.then(|| {
            Button::new(("grpc-message-send", ix))
                .solid_ring(cx)
                .primary()
                .small()
                .label("Send")
                .tooltip("Send this message on the open stream")
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(GrpcSendMessage(ix))))
        });
        let unsent = self.unsent(ix).then(|| {
            div()
                .id(("grpc-message-unsent", ix))
                .test_support()
                .text_xs()
                .text_color(muted)
                .child("not sent by this method")
        });
        let header = h_flex()
            .w_full()
            .gap(SPACE_2)
            .child(ui::padded_input(
                Input::new(&card.title)
                    .hidden_tokens()
                    .unmarked_badge(("grpc-message-title", ix), &card.title, cx)
                    .id(("grpc-message-title", ix))
                    .w(style::WIDE_INPUT_WIDTH)
                    .bg(ui::field_fill(false, cx)),
                &card.title,
            ))
            .children(unsent)
            .children(editor_keys::mode_label(
                ("grpc-message-vim-mode", ix),
                &card.keys,
                cx,
            ))
            .child(div().flex_1())
            .children(example)
            .children(send)
            .child(
                ui::icon_button(
                    ("grpc-message-remove", ix),
                    IconName::Close,
                    "Remove message",
                    None,
                    cx,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if ix >= this.cards.len() {
                        return;
                    }
                    let next = grpc_messages::remove(&this.messages, ix);
                    if this.send(next, None, cx) {
                        this.cards.remove(ix);
                    }
                })),
            );
        v_flex()
            .w_full()
            .gap(SPACE_1)
            .child(header)
            .child(
                editor_keys::scope(div().id(("grpc-message-body", ix)), &card.keys, cx)
                    .test_support()
                    .w_full()
                    .h(style::EDITOR_MIN_HEIGHT)
                    .child(ui::ringed_editor(
                        Editor::new(&card.body).h_full(),
                        &card.body,
                    )),
            )
            .child(
                card.hidden
                    .reserved(format!("grpc-message-hidden-{ix}"), cx),
            )
    }
}

impl Render for GrpcMessagesSection {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let add = Button::new("grpc-message-add")
            .solid_ring(cx)
            .ghost()
            .small()
            .label("Add message")
            .on_click(cx.listener(|this, _, window, cx| {
                let next = grpc_messages::add(&this.messages);
                this.send(next, None, cx);
                this.fit_cards(window, cx);
            }));
        let cards: Vec<Div> = (self.cards.iter().enumerate())
            .map(|(ix, card)| self.card(ix, card, cx))
            .collect();
        let empty = self.cards.is_empty().then(|| {
            div()
                .text_color(cx.theme().muted_foreground)
                .child("No saved messages.")
        });
        v_flex()
            .w_full()
            .gap(style::SPACE_4)
            .children(empty)
            .children(cards)
            .child(h_flex().child(add))
    }
}
