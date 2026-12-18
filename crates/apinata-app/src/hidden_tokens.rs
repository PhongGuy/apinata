//! Marks each stand-alone hidden character of an input with an inline token named by its code
//! point, so it shows and cannot reorder the text around it. The input's value, and so what
//! it saves and copies, stays the real bytes.

use apinata_core::is_hidden_char;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::{InlineToken, Input, InputContent, InputState, InputToken};
use gpui_kit::prelude::*;
use gpui_kit::{App, Entity, SharedString, Subscription};

/// The most tokens one input carries; a field with that many is plainly flagged already, and
/// the cap bounds the work a pasted wall of hidden characters costs on each keystroke.
pub const MAX_TOKENS: usize = 64;

const TOKEN_ID: &str = "hidden-char";

/// Derives `state`'s tokens from its text as it is now: one per hidden character that is a
/// whole grapheme, labelled `U+202E` style.
pub fn mark(state: &Entity<InputState>, cx: &mut App) {
    state.update(cx, |input, cx| {
        let text = input.value();
        let mut content = InputContent::new(text.clone());
        let mut count = 0;
        // The kit is the judge of what can be a token: it refuses one that splits a grapheme
        // or whose text is a control character, and such a candidate is left as it was.
        for (at, c) in text.char_indices().filter(|(_, c)| is_hidden_char(*c)) {
            if count == MAX_TOKENS {
                break;
            }
            let token = InlineToken::new(TOKEN_ID, c.to_string())
                .with_label(format!("U+{:04X}", u32::from(c)));
            if let Ok(next) = content.clone().with_token(at..at + c.len_utf8(), token) {
                content = next;
                count += 1;
            }
        }
        // Refused during an IME composition and in a masked input; the next change retries.
        let _ = input.set_tokens(content, cx);
    });
}

/// Marks `state` now and again whenever it changes, for as long as the subscription lives.
/// Typing, a paste, an undo and the app setting the text all notify, and setting the text
/// drops the tokens, so each is followed by a fresh [`mark`].
pub fn watch(state: &Entity<InputState>, cx: &mut App) -> Subscription {
    mark(state, cx);
    let seen = |state: &Entity<InputState>, cx: &App| {
        let input = state.read(cx);
        (input.value(), input.tokens().len())
    };
    // Most notifies are a caret move, so the text and token count last left behind are kept
    // and nothing is derived while they still hold.
    let mut last: (SharedString, usize) = seen(state, cx);
    cx.observe(state, move |state, cx| {
        if seen(&state, cx) != last {
            mark(&state, cx);
            last = seen(&state, cx);
        }
    })
}

/// `input` drawing its hidden-character tokens in the danger tone.
pub fn tinted(input: Input) -> Input {
    input.token(|token, _, cx| {
        let danger = cx.theme().danger;
        InputToken::new(token)
            .border_color(danger)
            .text_color(danger)
    })
}
