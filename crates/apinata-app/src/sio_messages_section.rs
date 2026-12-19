//! The Messages section of a Socket.IO tab: one card per saved event, each with its title,
//! event name, ack box and JSON args. Every change sends the whole next list as one
//! `Edit::SioMessages`.

use apinata_core::SioMessage;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Editor, EditorState, Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{Div, Entity, EventEmitter, Subscription, TestSupportExt, Window, div};

use crate::command::Edit;
use crate::editor_keys::{self, EditorKeys};
use crate::hidden_tokens::HiddenTokens as _;
use crate::section::SectionEdit;
use crate::sio_messages;
use crate::style::{self, SPACE_1, SPACE_2};
use crate::ui::{self, SolidRing as _};

/// Edits a Socket.IO request's saved events, one card each.
pub struct SioMessagesSection {
    messages: Vec<SioMessage>,
    // One card per event, in step with `messages`: a remove drops its card in the same call
    // that sends the list, so typing never lands in a neighbour.
    cards: Vec<Card>,
    // Whether the args editors wrap long lines, following the Preferences default.
    wrap: bool,
    // Whether the session is open, so each card offers Emit and the header Emit all.
    open: bool,
    _subs: Vec<Subscription>,
}

struct Card {
    title: Entity<InputState>,
    // The title the field was last filled from, so a load leaves a title being typed alone.
    title_shown: String,
    event: Entity<InputState>,
    args: Entity<EditorState>,
    // The args' key map, so Vim and Emacs keys reach every card as they do other editors.
    keys: Entity<EditorKeys>,
    hidden: crate::hidden_inlays::Watched,
    _subs: [Subscription; 4],
    _line_numbers: Option<Subscription>,
}

// The columns of a card's event field and args editor in an edit's typing key, so a run of
// keystrokes in one field is one undo step.
const EVENT_COLUMN: u8 = 1;
const ARGS_COLUMN: u8 = 2;

/// What the section asks the tab to emit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SioEmit {
    /// The saved event at this index.
    One(usize),
    /// Every saved event, in order.
    All,
}

impl EventEmitter<SectionEdit> for SioMessagesSection {}
impl EventEmitter<SioEmit> for SioMessagesSection {}

impl SioMessagesSection {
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
                        (card.args).update(cx, |c, cx| c.set_soft_wrap(want, window, cx));
                    }
                    cx.notify();
                }
            }));
        }
        SioMessagesSection {
            messages: Vec::new(),
            cards: Vec::new(),
            wrap,
            open: false,
            _subs: subs,
        }
    }

    /// Shows `messages`: one card each, text replaced only where it differs.
    pub fn load(&mut self, messages: &[SioMessage], window: &mut Window, cx: &mut Context<Self>) {
        self.messages = messages.to_vec();
        self.fit_cards(window, cx);
        cx.notify();
    }

    /// Whether the session is open, so the cards show Emit and the header Emit all.
    pub fn set_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.open != open {
            self.open = open;
            cx.notify();
        }
    }

    /// Whether `edit`, sent by this section, was built from a list a load has since replaced.
    pub fn lags(&self, edit: &Edit) -> bool {
        matches!(edit, Edit::SioMessages(sent) if *sent != self.messages)
    }

    // Truncates or extends the cards to the list, then refills each card's text where the
    // model moved on. A field's change event then finds the list already holding the text,
    // so a refill never sends an edit.
    fn fit_cards(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cards.truncate(self.messages.len());
        while self.cards.len() < self.messages.len() {
            let card = self.new_card(window, cx);
            self.cards.push(card);
        }
        for (card, message) in self.cards.iter_mut().zip(&self.messages) {
            if card.title_shown != message.title {
                ui::sync_input_text(&card.title, &message.title, window, cx);
                card.title_shown = message.title.clone();
            }
            ui::sync_input_text(&card.event, &message.event, window, cx);
            ui::sync_editor_text(&card.args, &message.args, window, cx);
        }
    }

    // A blank card whose events look up its current index on each event, never a captured
    // one, since removes above it shift it down.
    fn new_card(&self, window: &mut Window, cx: &mut Context<Self>) -> Card {
        let title = crate::hidden_tokens::input(window, cx, |s| s.placeholder("Title"));
        let event = crate::hidden_tokens::input(window, cx, |s| s.placeholder("Event name"));
        let wrap = self.wrap;
        let args = cx.new(|cx| {
            EditorState::new(window, cx)
                .language("json")
                .soft_wrap(wrap)
        });
        let keys = cx.new(|cx| EditorKeys::new(&args, cx));
        let hidden = crate::hidden_inlays::watch(&args, cx);
        let line_numbers = ui::follow_line_numbers(&args, window, cx);
        // Core keeps titles as typed, so a title goes out only once typing is done: on Enter
        // or when the field loses focus. The event name and args go out per keystroke.
        let subs = [
            cx.subscribe_in(
                &title,
                window,
                |this, title, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur)
                        && let Some(index) = this.cards.iter().position(|c| c.title == *title)
                    {
                        this.commit_title(index, window, cx);
                    }
                },
            ),
            cx.subscribe(&event, |this, field, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change)
                    && let Some(index) = this.cards.iter().position(|c| c.event == field)
                {
                    let text = field.read(cx).value().to_string();
                    let next = sio_messages::set_event(&this.messages, index, &text);
                    this.send(next, Some((index, EVENT_COLUMN)), cx);
                }
            }),
            cx.subscribe(&args, |this, args, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change)
                    && let Some(index) = this.cards.iter().position(|c| c.args == args)
                {
                    let text = args.read(cx).value().to_string();
                    let next = sio_messages::set_args(&this.messages, index, &text);
                    this.send(next, Some((index, ARGS_COLUMN)), cx);
                }
            }),
            cx.observe(&keys, |_, _, cx| cx.notify()),
        ];
        Card {
            title,
            title_shown: String::new(),
            event,
            args,
            keys,
            hidden,
            _subs: subs,
            _line_numbers: line_numbers,
        }
    }

    // Renames the card's event while it still holds the title the field was filled from,
    // so a commit that lands after the list moved on never retitles it from stale text.
    fn commit_title(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let card = &self.cards[index];
        let text = card.title.read(cx).value().to_string();
        let same = (self.messages.get(index)).is_some_and(|m| m.title == card.title_shown);
        if same && text != card.title_shown {
            let next = sio_messages::rename(&self.messages, index, &text);
            let sent = next[index].title.clone();
            // A blank title is stored as `message N`; the field shows it now, so it matches the
            // file and its echo leaves later typing alone.
            if sent != text {
                ui::sync_input_text(&self.cards[index].title, &sent, window, cx);
            }
            self.cards[index].title_shown = sent;
            self.send(next, None, cx);
        }
    }

    // Sends `next` when it differs, keeping it as the list shown until the snapshot echoes it.
    fn send(&mut self, next: Vec<SioMessage>, typed: Option<(usize, u8)>, cx: &mut Context<Self>) {
        if next == self.messages {
            return;
        }
        self.messages = next.clone();
        let mut edit = SectionEdit::new(Edit::SioMessages(next));
        edit.typed = typed;
        cx.emit(edit);
        cx.notify();
    }

    fn card(&self, ix: usize, card: &Card, cx: &mut Context<Self>) -> Div {
        let ack = self.messages.get(ix).is_some_and(|m| m.ack);
        let emit = self.open.then(|| {
            Button::new(("sio-message-emit", ix))
                .solid_ring(cx)
                .primary()
                .small()
                .label("Emit")
                .tooltip("Emit this event on the open session")
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(SioEmit::One(ix))))
        });
        let header = h_flex()
            .w_full()
            .gap(SPACE_2)
            .child(ui::padded_input(
                Input::new(&card.title)
                    .hidden_tokens()
                    .unmarked_badge(("sio-message-title", ix), &card.title, cx)
                    .id(("sio-message-title", ix))
                    .w(style::WIDE_INPUT_WIDTH)
                    .bg(ui::field_fill(false, cx)),
                &card.title,
            ))
            .child(ui::padded_input(
                Input::new(&card.event)
                    .hidden_tokens()
                    .unmarked_badge(("sio-message-event", ix), &card.event, cx)
                    .id(("sio-message-event", ix))
                    .w(style::WIDE_INPUT_WIDTH)
                    .bg(ui::field_fill(false, cx)),
                &card.event,
            ))
            .child(
                ui::checkbox(("sio-message-ack", ix), ack)
                    .label("Expect ack")
                    .on_click(cx.listener(move |this, on: &bool, _, cx| {
                        let next = sio_messages::set_ack(&this.messages, ix, *on);
                        this.send(next, None, cx);
                    })),
            )
            .children(editor_keys::mode_label(
                ("sio-message-vim-mode", ix),
                &card.keys,
                cx,
            ))
            .child(div().flex_1())
            .children(emit)
            .child(
                ui::icon_button(
                    ("sio-message-remove", ix),
                    IconName::Close,
                    "Remove event",
                    None,
                    cx,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if ix < this.cards.len() {
                        this.cards.remove(ix);
                        let next = sio_messages::remove(&this.messages, ix);
                        this.send(next, None, cx);
                    }
                })),
            );
        v_flex()
            .w_full()
            .gap(SPACE_1)
            .child(header)
            .child(
                editor_keys::scope(div().id(("sio-message-args", ix)), &card.keys, cx)
                    .test_support()
                    .w_full()
                    .h(style::EDITOR_MIN_HEIGHT)
                    .child(ui::ringed_editor(
                        Editor::new(&card.args).h_full(),
                        &card.args,
                    )),
            )
            .child(card.hidden.reserved(format!("sio-message-hidden-{ix}"), cx))
    }
}

impl Render for SioMessagesSection {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Emit all sends the events in order and stops at the first one core refuses. With no
        // saved event there is nothing to send, so it stays hidden.
        let emit_all = (self.open && !self.messages.is_empty()).then(|| {
            h_flex().child(div().flex_1()).child(
                Button::new("sio-emit-all")
                    .solid_ring(cx)
                    .ghost()
                    .small()
                    .label("Emit all")
                    .tooltip("Emit every saved event in order; stops at the first refused one")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(SioEmit::All))),
            )
        });
        let add = Button::new("sio-message-add")
            .solid_ring(cx)
            .ghost()
            .small()
            .label("Add event")
            .on_click(cx.listener(|this, _, window, cx| {
                let next = sio_messages::add(&this.messages);
                this.send(next, None, cx);
                this.fit_cards(window, cx);
            }));
        let cards: Vec<Div> = (self.cards.iter().enumerate())
            .map(|(ix, card)| self.card(ix, card, cx))
            .collect();
        let empty = self.cards.is_empty().then(|| {
            div()
                .text_color(cx.theme().muted_foreground)
                .child("No saved events.")
        });
        v_flex()
            .w_full()
            .gap(style::SPACE_4)
            .children(emit_all)
            .children(empty)
            .children(cards)
            .child(h_flex().child(add))
    }
}
