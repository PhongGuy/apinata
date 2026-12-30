//! A sidebar drag while it lasts: the row under the pointer and the mark it shows.

use gpui_kit::{
    Bounds, Context, DragMoveEvent, MouseButton, Pixels, ScrollHandle, Subscription, Window, point,
    size,
};

use super::Sidebar;
use super::drop::{DraggedRow, drop_zone};
use crate::style;

/// What a height in the list holds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RowAt {
    /// The row with this index, and where it is painted.
    Row(usize, Bounds<Pixels>),
    /// The empty space below the last row.
    Space,
    /// Nothing of the list.
    Outside,
}

/// What `view` shows at height `y` when it lists `count` rows of height `row`, scrolled by
/// `offset` (zero at the top, negative below it).
pub fn row_at(y: Pixels, view: Bounds<Pixels>, offset: Pixels, row: Pixels, count: usize) -> RowAt {
    if y < view.top() || y >= view.bottom() || row <= Pixels::ZERO {
        return RowAt::Outside;
    }
    let ix = ((y - view.top() - offset) / row).floor().max(0.) as usize;
    if ix >= count {
        return RowAt::Space;
    }
    let top = view.top() + offset + row * ix as f32;
    let bounds = Bounds::new(point(view.left(), top), size(view.size.width, row));
    RowAt::Row(ix, bounds)
}

/// The list as it is drawn: what turns a pointer place into a row.
struct List {
    view: Bounds<Pixels>,
    row: Pixels,
    count: usize,
    handle: ScrollHandle,
}

/// The drag that the list follows, from its first move until it ends.
pub(super) struct HeldDrag {
    dragged: DraggedRow,
    /// The list's place and scroll offset the marks were last set for.
    aimed: Option<(Bounds<Pixels>, Pixels)>,
}

impl HeldDrag {
    fn new(dragged: DraggedRow) -> HeldDrag {
        HeldDrag {
            dragged,
            aimed: None,
        }
    }
}

impl Sidebar {
    /// What cancels a dragged row besides its release: Escape, before anything else hears of the
    /// key, and the window losing the focus, after which no release may be reported.
    pub(super) fn drag_endings(window: &mut Window, cx: &mut Context<Self>) -> [Subscription; 2] {
        let (view, me) = (cx.weak_entity(), window.window_handle());
        [
            cx.intercept_keystrokes(move |e, window, cx| {
                let held = view.read_with(cx, |s, _| s.held.is_some());
                if window.window_handle() != me || !held.unwrap_or(false) {
                    return;
                }
                if e.keystroke.key == "escape" && cx.stop_active_drag(window) {
                    cx.stop_propagation();
                }
            }),
            cx.observe_window_activation(window, |this, window, cx| {
                if this.held.is_some() && !window.is_window_active() {
                    cx.stop_active_drag(window);
                }
            }),
        ]
    }

    fn list(&self, window: &Window, cx: &Context<Self>) -> List {
        let tree = self.tree.read(cx);
        let handle = tree.scroll_handle().0.borrow().base_handle.clone();
        List {
            view: handle.bounds(),
            // The list rounds each row to a device pixel before it stacks them.
            row: window.pixel_snap(style::resolve(style::sidebar_row(cx), window)),
            count: (0..).take_while(|ix| tree.entry(*ix).is_some()).count(),
            handle,
        }
    }

    /// Follows a pointer move of a dragged row, wherever in the window it is.
    pub(super) fn drag_moved(
        &mut self,
        e: &DragMoveEvent<DraggedRow>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Without the button the release was never reported, and the next click would drop.
        if e.event.pressed_button != Some(MouseButton::Left) {
            cx.stop_active_drag(window);
            return;
        }
        if self.held.is_none() {
            self.held = Some(HeldDrag::new(e.drag(cx).clone()));
        }
        if self.aim(window, cx) {
            cx.notify();
        }
    }

    /// Brings the drag up to date with the list this frame draws, or forgets a drag that ended.
    pub(super) fn follow_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !cx.has_active_drag() {
            self.held = None;
        }
        self.aim(window, cx);
        let Some(held) = &mut self.held else {
            return;
        };
        let handle = self
            .tree
            .read(cx)
            .scroll_handle()
            .0
            .borrow()
            .base_handle
            .clone();
        held.aimed = Some((handle.bounds(), handle.offset().y));
        // Laying the list out can still scroll it, to a selected row or a nearer end. The marks
        // are then a frame behind, and nothing else may be about to draw.
        cx.defer_in(window, move |this, _, cx| {
            let drawn = Some((handle.bounds(), handle.offset().y));
            if this.held.as_ref().is_some_and(|h| h.aimed != drawn) {
                cx.notify();
            }
        });
    }

    /// Marks where a release at the pointer lands, and returns whether the mark changed. Nothing
    /// else sets the marks, so both always come from the same rows and the same scroll offset.
    fn aim(&mut self, window: &Window, cx: &Context<Self>) -> bool {
        let (hover, space) = match &self.held {
            None => (None, None),
            Some(held) => {
                let at = window.mouse_position();
                let list = self.list(window, cx);
                let beside = at.x < list.view.left() || at.x >= list.view.right();
                let offset = list.handle.offset().y;
                match row_at(at.y, list.view, offset, list.row, list.count) {
                    _ if beside => (None, None),
                    RowAt::Row(ix, bounds) => {
                        let entry = self.tree.read(cx).entry(ix);
                        let node = (entry.map(|e| &e.item().id))
                            .filter(|id| self.rename_row().as_ref() != Some(*id))
                            .and_then(|id| self.rows.get(id));
                        let zone = drop_zone(at.y, bounds);
                        (
                            node.and_then(|n| self.landing(n, &held.dragged, zone)),
                            None,
                        )
                    }
                    RowAt::Space => {
                        let mark = self.space_landing(&held.dragged, cx).map(|(_, mark)| mark);
                        (None, mark)
                    }
                    RowAt::Outside => (None, None),
                }
            }
        };
        let changed = hover != self.hover || space != self.space;
        self.hover = hover;
        self.space = space;
        changed
    }
}
