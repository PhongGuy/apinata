//! Marks each stand-alone hidden character of an input with an inline token named by its code
//! point, so it shows and cannot reorder the text around it. The input's value, and so what
//! it saves and copies, stays the real bytes.

use std::cell::Cell;

use apinata_core::standalone_hidden;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::{InlineToken, Input, InputContent, InputState, InputToken};
use gpui_kit::prelude::*;
use gpui_kit::{App, Entity, SharedString, Subscription};

/// The most tokens one input carries; a field with that many is plainly flagged already, and
/// the cap bounds the work a pasted wall of hidden characters costs on each keystroke.
pub const MAX_TOKENS: usize = 64;

const TOKEN_ID: &str = "hidden-char";

thread_local! {
    static SET_TOKENS_CALLS: Cell<usize> = const { Cell::new(0) };
}

/// Test seam: how many times [`mark`] has handed tokens to an input on this thread.
#[doc(hidden)]
pub fn set_tokens_calls() -> usize {
    SET_TOKENS_CALLS.get()
}

/// Derives `state`'s tokens from its text as it is now: one per hidden character that is a
/// whole grapheme, labelled `U+202E` style. Whether the input took them or needed none; it
/// refuses during an IME composition and when masked.
pub fn mark(state: &Entity<InputState>, cx: &mut App) -> bool {
    state.update(cx, |input, cx| {
        let text = input.value();
        // The kit takes no token whose text is a control character or a line or paragraph
        // separator, so those are left.
        let mut alone = standalone_hidden(&text)
            .filter(|&(_, c)| !c.is_control() && !matches!(c, '\u{2028}' | '\u{2029}'))
            .take(MAX_TOKENS)
            .peekable();
        // An ordinary field has nothing to mark and nothing to clear, so it is not touched.
        if alone.peek().is_none() && input.tokens().is_empty() {
            return true;
        }
        let mut content = InputContent::new(text.clone());
        for (at, c) in alone {
            let token = InlineToken::new(TOKEN_ID, c.to_string())
                .with_label(format!("U+{:04X}", u32::from(c)));
            if let Ok(next) = content.clone().with_token(at..at + c.len_utf8(), token) {
                content = next;
            }
        }
        SET_TOKENS_CALLS.set(SET_TOKENS_CALLS.get() + 1);
        input.set_tokens(content, cx).is_ok()
    })
}

/// Marks `state` now and again whenever it changes, for as long as the subscription lives.
/// Typing, a paste, an undo and the app setting the text all notify, and setting the text
/// drops the tokens, so each is followed by a fresh [`mark`].
pub fn watch(state: &Entity<InputState>, cx: &mut App) -> Subscription {
    let mut marked = mark(state, cx);
    let seen = |state: &Entity<InputState>, cx: &App| {
        let input = state.read(cx);
        (input.value(), input.tokens().len())
    };
    // Most notifies are a caret move, so the text and token count last left behind are kept
    // and nothing is derived while they still hold. A refused mark is tried again each time.
    let mut last: (SharedString, usize) = seen(state, cx);
    cx.observe(state, move |state, cx| {
        if !marked || seen(&state, cx) != last {
            marked = mark(&state, cx);
            last = seen(&state, cx);
        }
    })
}

/// The look of a hidden-character token, for an input whose state is [`watch`]ed.
pub trait HiddenTokens {
    /// Draws the input's tokens in the danger tone.
    fn hidden_tokens(self) -> Self;
}

impl HiddenTokens for Input {
    fn hidden_tokens(self) -> Self {
        self.token(|token, _, cx| {
            let danger = cx.theme().danger;
            InputToken::new(token)
                .border_color(danger)
                .text_color(danger)
        })
    }
}
