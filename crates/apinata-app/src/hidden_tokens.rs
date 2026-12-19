//! Marks each hidden character of an input with an inline token named by its code point, one
//! token per grapheme cluster, so it shows and cannot reorder the text around it. The input's
//! value, and so what it saves and copies, stays the real bytes. Hidden characters left
//! without a token are counted, for a badge that says so.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::ops::Range;
use std::rc::Rc;

use apinata_core::standalone_hidden;
use gpui_kit::assets::IconName;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{InlineToken, Input, InputContent, InputState, InputToken};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ElementId, Entity, EntityId, SharedString, Subscription, Task,
    TestSupportExt as _, Window, div,
};

use crate::ui;

use crate::hidden_inlays::is_direction_control;

/// The most tokens one input carries; a field with that many is plainly flagged already, and
/// the cap bounds the work a pasted wall of hidden characters costs on each keystroke.
pub const MAX_TOKENS: usize = 64;

/// The most tokens a value of `len` bytes carries: [`MAX_TOKENS`] while it is short, fewer
/// as it grows, and never none.
pub fn token_cap(len: usize) -> usize {
    (TOKEN_BYTES / len.max(1)).clamp(1, MAX_TOKENS)
}

// The input checks each token with a pass over the whole value, so the work of one marking
// grows with tokens times bytes; this bounds that product, and a value this long or longer
// is marked off the UI thread.
const TOKEN_BYTES: usize = 100_000;

/// The most code points one token's label spells out.
const MAX_NAMES: usize = 2;

/// The most code points one token's tooltip spells out.
pub const MAX_TIP_NAMES: usize = 64;

const TOKEN_ID: &str = "hidden-char";

thread_local! {
    static SET_TOKENS_CALLS: Cell<usize> = const { Cell::new(0) };
    // How many hidden characters each input left unmarked, by its state's entity id; only
    // inputs that left some have an entry.
    static UNMARKED: RefCell<HashMap<EntityId, usize>> = RefCell::default();
    // How many watches each input has; all but a handful of inputs have one.
    static WATCHES: RefCell<HashMap<EntityId, usize>> = RefCell::default();
}

/// Test seam: how many times [`mark`] has handed tokens to an input on this thread.
#[doc(hidden)]
pub fn set_tokens_calls() -> usize {
    SET_TOKENS_CALLS.get()
}

/// Test seam: how many inputs on this thread have unmarked hidden characters recorded.
#[doc(hidden)]
pub fn unmarked_entries() -> usize {
    UNMARKED.with(|counts| counts.borrow().len())
}

/// What one marking of a text decides; pure data, so it can be made off the UI thread.
#[derive(Debug, Clone)]
pub struct Plan {
    /// The text with the tokens it should carry.
    pub content: InputContent,
    /// How many hidden characters of the text sit outside every token.
    pub unmarked: usize,
}

/// Decides `text`'s tokens: one per grapheme cluster holding a hidden character, labelled
/// with the cluster's visible rest and its first code points, `U+202E` or `a U+200D` style,
/// up to [`token_cap`]. Hidden characters the cap or the kit left out are counted.
pub fn plan(text: SharedString) -> Plan {
    // One scan finds every cluster; what a token then takes comes off the count.
    let found: Vec<Cluster> = clusters(&text).collect();
    let mut unmarked: usize = found.iter().map(|cluster| cluster.hidden).sum();
    // Clusters holding a direction control are taken first, so no number of harmless marks
    // before one can push it past the cap, and a long value's few tokens go to them. Only a
    // token the kit took counts.
    let mut content = InputContent::new(text.clone());
    let cap = token_cap(text.len());
    let mut taken = 0;
    'kinds: for direction in [true, false] {
        for cluster in (found.iter()).filter(|c| c.tokenable && c.direction == direction) {
            if taken == cap {
                break 'kinds;
            }
            let held = &text[cluster.range.clone()];
            let token = InlineToken::new(TOKEN_ID, held.to_owned()).with_label(label(held));
            if let Ok(next) = content.clone().with_token(cluster.range.clone(), token) {
                content = next;
                taken += 1;
                unmarked -= cluster.hidden;
            }
        }
    }
    Plan { content, unmarked }
}

/// Derives `state`'s tokens from its text as it is now and records how many hidden
/// characters went unmarked. Whether the input took them or needed none; it refuses during
/// an IME composition and when masked.
pub fn mark(state: &Entity<InputState>, cx: &mut App) -> bool {
    let plan = plan(state.read(cx).value());
    apply(state, plan, cx) == Applied::Taken
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Applied {
    Taken,
    Refused,
    // The plan was made for text the input no longer holds.
    Stale,
}

// Hands `plan` to `state` if it still holds the plan's text. The count is recorded only with
// tokens the input took, so a refused or stale plan leaves the badge as it was.
fn apply(state: &Entity<InputState>, plan: Plan, cx: &mut App) -> Applied {
    state.update(cx, |input, cx| {
        if input.value() != *plan.content.text() {
            return Applied::Stale;
        }
        // An ordinary field has nothing to mark and nothing to clear, so it is not touched.
        if !(plan.content.tokens().is_empty() && input.tokens().is_empty()) {
            SET_TOKENS_CALLS.set(SET_TOKENS_CALLS.get() + 1);
            if input.set_tokens(plan.content, cx).is_err() {
                return Applied::Refused;
            }
        }
        // The badge is drawn by the input's owner, which a changed count must redraw.
        if record(cx.entity_id(), plan.unmarked) {
            cx.notify();
        }
        Applied::Taken
    })
}

// Stores `count` for the input `id`, keeping no entry at zero; whether it changed.
fn record(id: EntityId, count: usize) -> bool {
    UNMARKED.with(|counts| {
        let mut counts = counts.borrow_mut();
        let before = if count == 0 {
            counts.remove(&id)
        } else {
            counts.insert(id, count)
        };
        before.unwrap_or(0) != count
    })
}

/// How many hidden characters of `state`'s text carry no token, as last marked. A masked
/// field reports none, since the count would describe a secret.
pub fn unmarked(state: &Entity<InputState>, cx: &App) -> usize {
    // Nearly every input has no entry, so the table is asked before the input is.
    let count = UNMARKED.with(|counts| counts.borrow().get(&state.entity_id()).copied());
    match count {
        Some(count) if !state.read(cx).presentation().is_masked() => count,
        _ => 0,
    }
}

/// The "+N hidden" badge for `state`'s input, or `None` when nothing went unmarked. Its
/// accessible name starts with the drawn text and then says what the number counts.
pub fn unmarked_badge(
    id: impl Into<ElementId>,
    state: &Entity<InputState>,
    cx: &App,
) -> Option<AnyElement> {
    let count = unmarked(state, cx);
    if count == 0 {
        return None;
    }
    let (noun, verb) = if count == 1 {
        ("character", "is")
    } else {
        ("characters", "are")
    };
    let danger = cx.theme().danger;
    let drawn = format!("+{count} hidden");
    let badge = div()
        .id(id)
        .test_support()
        .aria_label(format!("{drawn}: {count} hidden {noun} not marked"))
        .flex_none()
        .px_1()
        .rounded(crate::style::RADIUS)
        .border_1()
        .border_color(danger)
        .text_color(danger)
        .text_xs()
        .line_height(gpui_kit::relative(1.2))
        .whitespace_nowrap()
        .tooltip(ui::text_tooltip(
            "hidden-unmarked-tooltip",
            format!("{count} more hidden {noun} {verb} not marked here"),
        ))
        .child(drawn);
    Some(badge.into_any_element())
}

/// The id of the badge of the field whose own id, or whose edge's id, is `of`.
pub fn badge_id(of: impl Into<ElementId>) -> ElementId {
    ElementId::from((of.into(), SharedString::from("hidden-unmarked")))
}

/// `field` with its [`unmarked_badge`] at its trailing edge, inside the field so its size
/// stays as it was, ahead of `icon` when it trails one; `of` names the badge. A read-only
/// field that is `focused` keeps its lock icon after both.
pub fn with_unmarked_badge_beside(
    field: Input,
    of: impl Into<ElementId>,
    state: &Entity<InputState>,
    icon: Option<AnyElement>,
    focused: bool,
    cx: &App,
) -> Input {
    match (unmarked_badge(badge_id(of), state, cx), icon) {
        (None, None) => field,
        (None, Some(icon)) => field.suffix(icon),
        // The badge takes the one slot a locked field's lock icon was in, so that is put back.
        (Some(badge), icon) => {
            let locked = focused && state.read(cx).presentation().is_readonly();
            let lock = locked.then(|| ui::lock_hint(state, cx));
            field.suffix(ui::suffix_row(
                [Some(badge), icon, lock].into_iter().flatten(),
            ))
        }
    }
}

// The eye that shows or hides the secret in `state`, drawn and named as the kit's own.
fn mask_eye(state: &Entity<InputState>, cx: &App) -> AnyElement {
    let masked = state.read(cx).presentation().is_masked();
    let (icon, words) = match masked {
        true => (IconName::Eye, "Show password"),
        false => (IconName::EyeOff, "Hide password"),
    };
    let state = state.clone();
    Button::new("toggle-mask")
        .icon(icon)
        .accessibility_label(words)
        .xsmall()
        .text()
        .tab_stop(false)
        .on_click(move |_, window, cx| {
            state.update(cx, |input, cx| input.set_masked(!masked, window, cx));
        })
        .into_any_element()
}

// One grapheme cluster holding hidden characters.
struct Cluster {
    range: Range<usize>,
    // How many hidden characters it holds.
    hidden: usize,
    // Whether one of them is a direction control.
    direction: bool,
    // The kit takes no token whose text holds a control character or a line or paragraph
    // separator, so such a cluster is counted and never offered.
    tokenable: bool,
}

/// Each grapheme cluster of `text` that holds a hidden character, in text order.
fn clusters(text: &str) -> impl Iterator<Item = Cluster> {
    let refused = |c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}');
    // One cluster's characters arrive together.
    let mut hidden = standalone_hidden(text).peekable();
    std::iter::from_fn(move || {
        let first = hidden.next()?;
        let mut cluster = Cluster {
            range: first.cluster,
            hidden: 1,
            direction: is_direction_control(first.c),
            tokenable: !refused(first.c),
        };
        while let Some(more) = hidden.next_if(|more| more.cluster == cluster.range) {
            cluster.hidden += 1;
            cluster.direction |= is_direction_control(more.c);
            cluster.tokenable &= !refused(more.c);
        }
        Some(cluster)
    })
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

/// The tooltip for the token over `cluster`: how many hidden characters it holds and their
/// code points, the first [`MAX_TIP_NAMES`] by name. `None` for a single hidden character,
/// which the label already names in full.
pub fn token_tip(cluster: &str) -> Option<String> {
    let found = standalone_hidden(cluster).count();
    if found < 2 {
        return None;
    }
    let mut tip = format!("{found} hidden characters:");
    for hidden in standalone_hidden(cluster).take(MAX_TIP_NAMES) {
        let _ = write!(tip, " U+{:04X}", u32::from(hidden.c));
    }
    if found > MAX_TIP_NAMES {
        let _ = write!(tip, " +{} more", found - MAX_TIP_NAMES);
    }
    Some(tip)
}

// What a watch last left behind, shared with the plan it may have running.
struct Watch {
    id: EntityId,
    // Whether the last marking was taken; a pending plan counts until it reports.
    marked: bool,
    last: (SharedString, usize),
    // The plan being made off the UI thread; replacing it cancels it.
    pending: Option<Task<()>>,
}

// An input no longer watched keeps no count, as nothing would update it.
impl Drop for Watch {
    fn drop(&mut self) {
        let last = WATCHES.with(|watches| {
            let mut watches = watches.borrow_mut();
            let left = watches.get(&self.id).map_or(0, |n| n.saturating_sub(1));
            if left == 0 {
                watches.remove(&self.id);
            } else {
                watches.insert(self.id, left);
            }
            left == 0
        });
        if last {
            record(self.id, 0);
        }
    }
}

fn seen(state: &Entity<InputState>, cx: &App) -> (SharedString, usize) {
    let input = state.read(cx);
    (input.value(), input.tokens().len())
}

/// Marks `state` now and again whenever it changes, for as long as the subscription lives.
/// Typing, a paste, an undo and the app setting the text all notify, and setting the text
/// drops the tokens, so each is followed by a fresh marking. A long value is planned off the
/// UI thread and marked once the plan is back, unless the text changed meanwhile. A masked
/// input is left alone until it is shown.
pub fn watch(state: &Entity<InputState>, cx: &mut App) -> Subscription {
    let id = state.entity_id();
    WATCHES.with(|watches| *watches.borrow_mut().entry(id).or_default() += 1);
    let watch = Rc::new(RefCell::new(Watch {
        id,
        marked: false,
        last: seen(state, cx),
        pending: None,
    }));
    refresh(state, &watch, cx);
    let released = cx.observe_release(state, move |_, _| {
        record(id, 0);
    });
    let changed = cx.observe(state, move |state, cx| refresh(&state, &watch, cx));
    Subscription::join(changed, released)
}

/// A new single-line input, [`watch`]ed for as long as it lives; `build` gives it its
/// placeholder and first text. Every input that is not a search box is made here, so none
/// shows a hidden character unmarked.
pub fn input(
    window: &mut Window,
    cx: &mut App,
    build: impl FnOnce(InputState) -> InputState,
) -> Entity<InputState> {
    let state = cx.new(|cx| build(InputState::new(window, cx)));
    // The watch lives in the input's own observers, which go when the input does.
    watch(&state, cx).detach();
    state
}

/// Like [`input`], for a field that may hold a secret: a `secret` one starts masked. It is
/// marked only while it is shown; masked, neither a token nor a count describes it.
pub fn input_or_secret(
    secret: bool,
    window: &mut Window,
    cx: &mut App,
    build: impl FnOnce(InputState) -> InputState,
) -> Entity<InputState> {
    input(window, cx, |state| build(state.masked(secret)))
}

// Most notifies are a caret move, so the text and token count last left behind are kept and
// nothing is derived while they still hold. A refused mark is tried again each time.
fn refresh(state: &Entity<InputState>, watch: &Rc<RefCell<Watch>>, cx: &mut App) {
    // A masked field is not looked at: nothing is planned or asked of it, a plan under way is
    // dropped and its count is forgotten. The notify that shows it marks it afresh.
    if state.read(cx).presentation().is_masked() {
        let mut watch = watch.borrow_mut();
        (watch.marked, watch.pending) = (false, None);
        record(watch.id, 0);
        return;
    }
    let now = seen(state, cx);
    {
        let watch = watch.borrow();
        if watch.marked && watch.last == now {
            return;
        }
    }
    let text = now.0.clone();
    if text.len() < TOKEN_BYTES {
        let marked = apply(state, plan(text), cx) == Applied::Taken;
        let last = seen(state, cx);
        let mut watch = watch.borrow_mut();
        (watch.marked, watch.last, watch.pending) = (marked, last, None);
        return;
    }
    let planning = cx.background_spawn(async move { plan(text) });
    let (weak_state, weak_watch) = (state.downgrade(), Rc::downgrade(watch));
    let pending = cx.spawn(async move |cx| {
        let plan = planning.await;
        let (Some(state), Some(watch)) = (weak_state.upgrade(), weak_watch.upgrade()) else {
            return;
        };
        cx.update(|cx| {
            // A plan for text that has since changed is dropped; the change began its own.
            let applied = apply(&state, plan, cx);
            if applied != Applied::Stale {
                let mut watch = watch.borrow_mut();
                watch.marked = applied == Applied::Taken;
                watch.last = seen(&state, cx);
            }
        });
    });
    let mut watch = watch.borrow_mut();
    (watch.marked, watch.last, watch.pending) = (true, now, Some(pending));
}

/// The look of a hidden-character token, for an input whose state is [`watch`]ed.
pub trait HiddenTokens {
    /// Draws the input's tokens in the danger tone; one holding several hidden characters
    /// lists them in a tooltip.
    fn hidden_tokens(self) -> Self;

    /// Adds the "+N hidden" badge of `state`, the input's own state, at the trailing edge
    /// when something went unmarked. `of` is the input's id, which names the badge.
    fn unmarked_badge(self, of: impl Into<ElementId>, state: &Entity<InputState>, cx: &App)
    -> Self;

    /// Both of the above for a secret field, with the eye that shows it. The eye is the last
    /// thing in the field and the badge sits before it, so the eye never moves and a second
    /// press where the first one landed hides the secret again.
    fn secret_marks(self, of: impl Into<ElementId>, state: &Entity<InputState>, cx: &App) -> Self;
}

impl HiddenTokens for Input {
    fn unmarked_badge(
        self,
        of: impl Into<ElementId>,
        state: &Entity<InputState>,
        cx: &App,
    ) -> Self {
        with_unmarked_badge_beside(self, of, state, None, false, cx)
    }

    fn secret_marks(self, of: impl Into<ElementId>, state: &Entity<InputState>, cx: &App) -> Self {
        let badge = unmarked_badge(badge_id(of), state, cx);
        let eye = Some(mask_eye(state, cx));
        self.hidden_tokens()
            .suffix(ui::suffix_row([badge, eye].into_iter().flatten()))
    }

    fn hidden_tokens(self) -> Self {
        self.token(|token, _, cx| {
            let danger = cx.theme().danger;
            let cluster = token.token().text().clone();
            let several = standalone_hidden(&cluster).nth(1).is_some();
            div()
                .id(("hidden-token", token.range().start))
                .test_support()
                // The list is spelled out only when the tooltip opens, not on each frame.
                .when(several, |wrap| {
                    wrap.tooltip(move |window, cx| {
                        let tip = token_tip(&cluster).unwrap_or_default();
                        ui::wrapped_text_tooltip("hidden-token-tooltip", tip)(window, cx)
                    })
                })
                .child(
                    InputToken::new(token)
                        .border_color(danger)
                        .text_color(danger),
                )
        })
    }
}
