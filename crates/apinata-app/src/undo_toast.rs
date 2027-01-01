//! The toast that follows a delete into the trash: an Undo button for as long as it shows.

use crate::ui::{PushToast as _, ToastKind, toast_marker};
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::WindowExt as _;
use gpui_kit::{
    AnyElement, App, ElementId, InteractiveElement as _, IntoElement as _, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, Window, div,
};

use crate::notice_log::{NoticeAction, Rearm};
use crate::sidebar::UndoDelete;

/// How long a delete's Undo toast shows, twice the kit's own toast timeout.
pub const UNDO_TOAST_TIMEOUT: Duration = Duration::from_secs(10);

// How often a toast under the pointer checks whether the pointer has left.
const HOVER_POLL: Duration = Duration::from_millis(250);

// How many of the toast's watched areas the pointer is on, and a count of its every arrival,
// so a countdown can tell the pointer came by while it ran.
#[derive(Default)]
struct Hover {
    over: Cell<u8>,
    enters: Cell<u64>,
}

impl Hover {
    fn set(&self, hovered: bool) {
        if hovered {
            self.over.set(self.over.get().saturating_add(1));
            self.enters.set(self.enters.get() + 1);
        } else {
            self.over.set(self.over.get().saturating_sub(1));
        }
    }

    // A layer over its parent that only reports the pointer to `hover`; it takes no clicks. It
    // holds an empty `marker` if given one.
    fn watch(self: &Rc<Self>, id: &'static str, marker: Option<&'static str>) -> AnyElement {
        let hover = Rc::clone(self);
        div()
            .id(id)
            .absolute()
            .inset_0()
            .on_hover(move |hovered, _, _| hover.set(*hovered))
            .children(marker.map(|id| div().id(id).test_support()))
            .test_support()
            .into_any_element()
    }
}

/// The id type of every delete's Undo toast; its key is the sidebar's undo entry id.
pub struct UndoToast;

/// The element key the Undo toast of undo entry `entry` is pushed under.
pub fn toast_key(entry: u64) -> ElementId {
    ElementId::from(entry as usize)
}

/// The action of an Undo toast's button, which calls `run` once.
pub fn undo_action(run: impl Fn(&mut Window, &mut App, Rearm) + 'static) -> NoticeAction {
    NoticeAction::new("undo-delete", "Undo", run)
}

/// Shows a toast saying `message` with an Undo button that calls `on_undo`, for the sidebar's
/// undo entry `entry`; see [`show_delete_toast`].
pub fn show_undo_toast(
    message: impl Into<SharedString>,
    entry: u64,
    on_undo: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let undo = undo_action(move |window, cx, _| on_undo(window, cx));
    show_delete_toast(message, entry, undo, window, cx);
}

/// Shows a toast saying `message` with `undo`'s button, for the sidebar's undo entry `entry`,
/// and closes it after `UNDO_TOAST_TIMEOUT` without the pointer on it. The entry outlives it,
/// so the key the button's tooltip names can still undo the delete.
pub fn show_delete_toast(
    message: impl Into<SharedString>,
    entry: u64,
    undo: NoticeAction,
    window: &mut Window,
    cx: &mut App,
) {
    let undo = undo.key_tip(|cx| crate::ui::KeyTip::new("Undo", &UndoDelete, cx));
    show(None, message, toast_key(entry), undo, window, cx);
}

/// Shows a failure toast of `kind` saying why the undo entry `entry` was not undone, or only
/// partly, with `undo`'s button to try it again. The button names no key, since the key may be
/// about a newer step.
pub fn show_refused_toast(
    kind: ToastKind,
    message: impl Into<SharedString>,
    entry: u64,
    undo: NoticeAction,
    window: &mut Window,
    cx: &mut App,
) {
    show(Some(kind), message, toast_key(entry), undo, window, cx);
}

/// Shows the Undo toast of a file's discarded changes, numbered `ticket`; no key undoes it, so
/// its button names none.
pub fn show_discard_undo_toast(
    message: impl Into<SharedString>,
    ticket: u64,
    undo: NoticeAction,
    window: &mut Window,
    cx: &mut App,
) {
    let key = ElementId::Name(format!("discard-{ticket}").into());
    show(None, message, key, undo, window, cx);
}

fn show(
    kind: Option<ToastKind>,
    message: impl Into<SharedString>,
    key: ElementId,
    undo: NoticeAction,
    window: &mut Window,
    cx: &mut App,
) {
    let hover = Rc::new(Hover::default());
    let watch = Rc::downgrade(&hover);
    window.push_toast(undo_toast(kind, message, key.clone(), undo, hover), cx);
    // This timer closes the toast, not the kit's timeout, which resumes a paused countdown
    // where it stopped. A pointer on the toast holds it open, and one that came by restarts the
    // countdown; the toast only holds `hover`, so once it is gone the timer stops.
    window
        .spawn(cx, async move |cx| {
            let timer = |d| cx.background_executor().timer(d);
            loop {
                let seen = watch.upgrade().map(|h| h.enters.get());
                timer(UNDO_TOAST_TIMEOUT).await;
                while watch.upgrade().is_some_and(|h| h.over.get() > 0) {
                    timer(HOVER_POLL).await;
                }
                match watch.upgrade() {
                    Some(h) if Some(h.enters.get()) != seen => continue,
                    Some(_) => break,
                    None => return,
                }
            }
            cx.update(|window, cx| window.remove_notification1::<UndoToast>(key, cx))
                .ok();
        })
        .detach();
}

fn undo_toast(
    kind: Option<ToastKind>,
    message: impl Into<SharedString>,
    key: ElementId,
    undo: NoticeAction,
    hover: Rc<Hover>,
) -> crate::ui::Notice {
    let over = Rc::clone(&hover);
    let toast = match kind {
        Some(kind) => crate::ui::kind_toast(kind, message),
        None => crate::ui::info_toast(message),
    };
    // Setting an action turns the kit's timer off, which `show` replaces.
    toast
        .id1::<UndoToast>(key)
        // The toast's text and the Undo button each carry a watch layer: the kit's button
        // spends its own hover listener on its tooltip. This content replaces the marker of
        // `kind_toast`, so the layer holds it.
        .content(move |_, _| hover.watch("undo-toast-hover", kind.map(toast_marker)))
        .action_under(undo, move |_, _| over.watch("undo-button-hover", None))
}
