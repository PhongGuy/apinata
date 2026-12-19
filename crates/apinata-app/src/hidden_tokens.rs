//! Marks each hidden character of an input with an inline token named by its code point, one
//! token per grapheme cluster, so it shows and cannot reorder the text around it. The input's
//! value, and so what it saves and copies, stays the real bytes.

use std::cell::Cell;
use std::fmt::Write as _;
use std::ops::Range;

use apinata_core::standalone_hidden;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::{InlineToken, Input, InputContent, InputState, InputToken};
use gpui_kit::prelude::*;
use gpui_kit::{App, Entity, SharedString, Subscription};

/// The most tokens one input carries; a field with that many is plainly flagged already, and
/// the cap bounds the work a pasted wall of hidden characters costs on each keystroke.
pub const MAX_TOKENS: usize = 64;

/// The most tokens a value of `len` bytes carries: [`MAX_TOKENS`] while it is short, fewer
/// as it grows, and never none.
pub fn token_cap(len: usize) -> usize {
    (TOKEN_BYTES / len.max(1)).clamp(1, MAX_TOKENS)
}

// The input checks each token with a pass over the whole value, so the work of one marking
// grows with tokens times bytes; this bounds that product to keep a keystroke quick.
const TOKEN_BYTES: usize = 100_000;

/// The most code points one token's label spells out.
const MAX_NAMES: usize = 8;

const TOKEN_ID: &str = "hidden-char";

thread_local! {
    static SET_TOKENS_CALLS: Cell<usize> = const { Cell::new(0) };
}

/// Test seam: how many times [`mark`] has handed tokens to an input on this thread.
#[doc(hidden)]
pub fn set_tokens_calls() -> usize {
    SET_TOKENS_CALLS.get()
}

/// Derives `state`'s tokens from its text as it is now: one per grapheme cluster holding a
/// hidden character, labelled with the cluster's visible rest and each code point, `U+202E`
/// or `a U+200D` style. Whether the input took them or needed none; it refuses during an IME
/// composition and when masked.
pub fn mark(state: &Entity<InputState>, cx: &mut App) -> bool {
    state.update(cx, |input, cx| {
        let text = input.value();
        // Clusters holding a direction control are taken first, so no number of harmless
        // marks before one can push it past the cap, and a long value's few tokens go to
        // them. Only a token the kit took counts.
        let mut content = InputContent::new(text.clone());
        let cap = token_cap(text.len());
        let mut taken = 0;
        for direction in [true, false] {
            for (cluster, _) in clusters(&text).filter(|&(_, bidi)| bidi == direction) {
                if taken == cap {
                    break;
                }
                let held = &text[cluster.clone()];
                let token = InlineToken::new(TOKEN_ID, held.to_owned()).with_label(label(held));
                if let Ok(next) = content.clone().with_token(cluster, token) {
                    content = next;
                    taken += 1;
                }
            }
        }
        // An ordinary field has nothing to mark and nothing to clear, so it is not touched.
        if taken == 0 && input.tokens().is_empty() {
            return true;
        }
        SET_TOKENS_CALLS.set(SET_TOKENS_CALLS.get() + 1);
        input.set_tokens(content, cx).is_ok()
    })
}

/// Each grapheme cluster of `text` that holds a hidden character a token can show, in text
/// order, and whether one of them is a direction control.
fn clusters(text: &str) -> impl Iterator<Item = (Range<usize>, bool)> {
    // The kit takes no token whose text is a control character or a line or paragraph
    // separator, so those are left. One cluster's characters arrive together.
    let mut hidden = standalone_hidden(text)
        .filter(|hidden| !hidden.c.is_control() && !matches!(hidden.c, '\u{2028}' | '\u{2029}'))
        .peekable();
    std::iter::from_fn(move || {
        let first = hidden.next()?;
        let mut bidi = is_direction_control(first.c);
        while let Some(more) = hidden.next_if(|more| more.cluster == first.cluster) {
            bidi |= is_direction_control(more.c);
        }
        Some((first.cluster, bidi))
    })
}

/// Whether `c` can reorder the text drawn around it.
fn is_direction_control(c: char) -> bool {
    matches!(
        c,
        '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
    )
}

/// The label for one `cluster`: what stays visible of it, then the code point of each hidden
/// character, the first [`MAX_NAMES`] by name and the rest as a count.
fn label(cluster: &str) -> String {
    let mut hidden = standalone_hidden(cluster).peekable();
    let mut rest = String::new();
    let mut names = String::new();
    let mut found = 0;
    for (at, c) in cluster.char_indices() {
        if hidden.next_if(|hidden| hidden.at == at).is_none() {
            rest.push(c);
            continue;
        }
        if found < MAX_NAMES {
            let _ = write!(names, " U+{:04X}", u32::from(c));
        }
        found += 1;
    }
    if found > MAX_NAMES {
        let _ = write!(names, " +{}", found - MAX_NAMES);
    }
    // A cluster that is all hidden has no visible rest, so its label is the names alone.
    if rest.is_empty() {
        names.trim_start().to_owned()
    } else {
        rest + &names
    }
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
