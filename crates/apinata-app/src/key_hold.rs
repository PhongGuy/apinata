//! Keeps a held Enter or Space to the dialog it was pressed in: once a dialog opens or closes
//! under the key, its repeats do nothing until it is let go. Bindings run on every repeat and
//! X11 reports each as a fresh press, so the press is judged at the window's root. An Escape that
//! hides an icon button's name is used up the same way.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::base::{Root, RootPlugin, active_focus_trap};
use gpui_kit::{
    App, Context, DispatchPhase, Div, InteractiveElement as _, IntoElement, KeyUpEvent, Keystroke,
    MouseDownEvent, Render, Stateful, Styled as _, Subscription, WeakFocusHandle, Window, canvas,
};

// With nothing focused a release reaches no one, so only there a key silent this long counts as
// let go. One second clears the longest usual delay before a held key repeats, about 0.6 s.
const SILENCE: Duration = Duration::from_secs(1);

/// Guards every window opened after this; calling it again changes nothing.
pub fn install(cx: &mut App) {
    Root::register_plugin::<KeyHold>(cx, KeyHold::new);
}

// The Enter or Space that is down, or the Escape that hid a name, as far as this window has seen.
struct Held {
    key: &'static str,
    // The dialog on top when it was pressed.
    dialog: Option<WeakFocusHandle>,
    // A dialog has opened or closed since, so the key does nothing more.
    spent: bool,
    // Nothing held focus at some point since, so its release may have been missed.
    unseen: bool,
    at: Instant,
}

impl Held {
    // Whether it counts as let go by `now`, though no release was reported.
    fn let_go(&self, now: Instant) -> bool {
        self.unseen && now - self.at >= SILENCE
    }
}

type Slot = Rc<RefCell<Option<Held>>>;

struct KeyHold {
    held: Slot,
    _subs: [Subscription; 2],
}

impl KeyHold {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let held = Slot::default();
        let me = window.window_handle();
        let slot = Rc::clone(&held);
        Self {
            held,
            _subs: [
                cx.intercept_keystrokes(move |event, window, cx| {
                    if window.window_handle() == me && spent(&slot, &event.keystroke, window, cx) {
                        cx.stop_propagation();
                    }
                }),
                // A key let go in another window is never reported here.
                cx.observe_window_activation(window, |hold, _, _| *hold.held.borrow_mut() = None),
            ],
        }
    }
}

// Takes note of a press and says whether it is used up: the rest of one a dialog already ended,
// or an Escape that hides a name.
fn spent(slot: &Slot, press: &Keystroke, window: &mut Window, cx: &mut App) -> bool {
    // A modifier tapped meanwhile does not stop the held key from repeating.
    if press.is_modifier_key() {
        return false;
    }
    let mut held = slot.borrow_mut();
    let now = cx.background_executor().now();
    let key = match press.key.as_str() {
        "enter" => "enter",
        "space" => "space",
        "escape" => return hides_name(&mut held, press, now, window, cx),
        _ => {
            *held = None;
            return false;
        }
    };
    // macOS may not report the release of a key pressed with Cmd, so such a press never counts.
    if press.modifiers.platform {
        return false;
    }
    let dialog = active_focus_trap(window, cx).map(|trap| trap.downgrade());
    match held.as_mut() {
        Some(h) if h.key == key && !h.let_go(now) => {
            h.spent |= h.dialog != dialog;
            h.at = now;
            h.spent
        }
        _ => {
            *held = Some(Held {
                key,
                dialog,
                spent: false,
                unseen: false,
                at: now,
            });
            false
        }
    }
}

// Whether an Escape hides an icon button's name or is the rest of one that did. Any other Escape
// is never remembered, so it does all it did without names, held on too.
fn hides_name(
    held: &mut Option<Held>,
    press: &Keystroke,
    now: Instant,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let rest = |h: &&mut Held| h.key == "escape" && !h.let_go(now);
    if let Some(h) = held.as_mut().filter(rest) {
        // Super held for one repeat makes it another key, and the bare ones after it still count.
        if press.modifiers.platform {
            return false;
        }
        h.at = now;
        return true;
    }
    let hid = !press.modifiers.modified() && crate::ui::hush_tip(window, cx);
    *held = hid.then_some(Held {
        key: "escape",
        dialog: None,
        spent: true,
        unseen: false,
        at: now,
    });
    hid
}

impl RootPlugin for KeyHold {
    fn prepare(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(held) = self.held.borrow_mut().as_mut() {
            held.unseen |= window.focused(cx).is_none();
        }
    }

    // The root surface is above the dialogs in the key tree, so a release passes it first
    // whenever something holds focus.
    fn style(&self, surface: &mut Stateful<Div>, _: &mut Window, _: &mut App) {
        let slot = Rc::clone(&self.held);
        surface
            .interactivity()
            .capture_key_up(move |event: &KeyUpEvent, _, _| {
                let mut held = slot.borrow_mut();
                if held.as_ref().is_some_and(|h| h.key == event.keystroke.key) {
                    *held = None;
                }
            });
    }
}

impl Render for KeyHold {
    // A dialog's backdrop hides the root from the pointer, so a press is watched for window-wide.
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let slot = Rc::clone(&self.held);
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                window.on_mouse_event(move |_: &MouseDownEvent, phase, _, _| {
                    if phase == DispatchPhase::Capture {
                        *slot.borrow_mut() = None;
                    }
                });
            },
        )
        .absolute()
        .size_full()
    }
}
