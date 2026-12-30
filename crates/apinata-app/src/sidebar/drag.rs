//! A sidebar drag while it lasts: the row under the pointer, the mark it shows, the scrolling
//! near the list's edges and the closed folders it opens.

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use apinata_core::{DropTarget, ItemPath};
use gpui_kit::{
    Bounds, Context, DragMoveEvent, InputEvent as _, MouseButton, MouseMoveEvent, Pixels,
    ScrollHandle, SharedString, Subscription, Task, WeakEntity, Window, point, size,
};

use super::Sidebar;
use super::drop::{DragPreview, DraggedRow, drop_zone};
use super::model::{Expanded, Node, NodeKind};
use crate::stale::is_within;
use crate::style;

// How long the pointer rests on a closed folder before it opens.
const HOLD_OPEN: Duration = Duration::from_millis(500);
// A drag that starts on the last row in view must not scroll at once.
const EDGE_WAIT: Duration = Duration::from_millis(250);
// The slowest and fastest edge scroll in rows per second, so it follows the zoom and density.
const SPEED: (f32, f32) = (3., 30.);
// A frame that took long must not make the list jump.
const MAX_STEP: Duration = Duration::from_millis(50);

/// The height of the zone at each end of `view` that scrolls it: a row, or a quarter of a list
/// so short that two rows would leave no middle.
fn edge_zone(view: Bounds<Pixels>, row: Pixels) -> Pixels {
    row.min(view.size.height / 4.)
}

/// How fast a pointer at height `y` scrolls `view`, in rows per second: negative toward the top,
/// zero between the zones and further than one zone outside.
pub fn edge_speed(y: Pixels, view: Bounds<Pixels>, row: Pixels) -> f32 {
    let zone = edge_zone(view, row);
    let (up, down) = (view.top() + zone - y, y - (view.bottom() - zone));
    let (deep, sign) = if up > down { (up, -1.) } else { (down, 1.) };
    if deep <= Pixels::ZERO || deep > zone * 2. {
        return 0.;
    }
    let near = (deep / zone).min(1.);
    sign * (SPEED.0 + (SPEED.1 - SPEED.0) * near * near)
}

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
    /// Half a device pixel. The end the list is laid out at is rounded, so an offset this close
    /// to it is there.
    near: Pixels,
    handle: ScrollHandle,
}

impl List {
    fn at_end(&self, offset: Pixels, up: bool) -> bool {
        match up {
            true => offset >= Pixels::ZERO,
            false => offset <= self.end() + self.near,
        }
    }

    /// The scroll offset at the list's end.
    fn end(&self) -> Pixels {
        (self.view.size.height - self.row * self.count as f32).min(Pixels::ZERO)
    }

    fn spans(&self, x: Pixels) -> bool {
        x >= self.view.left() && x < self.view.right()
    }

    fn scroll_to(&self, y: Pixels) {
        self.handle.set_offset(point(self.handle.offset().x, y));
    }
}

/// The scrolling a pointer near the list's edge does.
struct Edge {
    up: bool,
    since: Instant,
    /// The last frame that scrolled; None while it waits.
    stepped: Option<Instant>,
    /// The part of a device pixel the last step left over.
    rest: Pixels,
}

/// The drag that the list follows, from its start until it ends.
pub(super) struct HeldDrag {
    dragged: DraggedRow,
    /// The drag's label. It lives as long as gpui's drag does, so it tells this drag's end from
    /// that of a tab or a file dragged since.
    label: WeakEntity<DragPreview>,
    /// The list's place and scroll offset the marks were last set for.
    aimed: Option<(Bounds<Pixels>, Pixels)>,
    edge: Option<Edge>,
    /// The closed folder row the pointer rests on, and the wait to open it.
    hold: Option<(SharedString, Task<()>)>,
    /// The folders this drag opened, by collection root. They are open for the drag only, so
    /// they stay out of what the sidebar keeps and saves.
    opened: Vec<(PathBuf, ItemPath)>,
}

impl HeldDrag {
    fn new(dragged: DraggedRow, label: WeakEntity<DragPreview>) -> HeldDrag {
        HeldDrag {
            dragged,
            label,
            aimed: None,
            edge: None,
            hold: None,
            opened: Vec::new(),
        }
    }

    /// Whether `path` lies inside a folder this drag opened.
    pub(super) fn shows(&self, root: &Path, path: &ItemPath) -> bool {
        let inside = |dir: &ItemPath| path != dir && is_within(path, dir);
        (self.opened.iter()).any(|(r, dir)| r == root && inside(dir))
    }

    /// Takes every folder of `root` off those the drag holds open.
    pub(super) fn close_all(&mut self, root: &Path) {
        self.opened.retain(|(r, _)| r != root);
    }
}

impl Sidebar {
    /// What cancels a dragged row besides its release: Escape, before anything else hears of the
    /// key, and the window losing the focus, after which no release may be reported.
    pub(super) fn drag_endings(window: &mut Window, cx: &mut Context<Self>) -> [Subscription; 2] {
        let (view, me) = (cx.weak_entity(), window.window_handle());
        [
            cx.intercept_keystrokes(move |e, window, cx| {
                let held = view.read_with(cx, |s, _| s.drags_row());
                if window.window_handle() != me || !held.unwrap_or(false) {
                    return;
                }
                if e.keystroke.key == "escape" && cx.stop_active_drag(window) {
                    cx.stop_propagation();
                    return;
                }
                // After a key press nothing counts as under the pointer until it moves, so a
                // release would drop nothing where the mark still shows. A move in place mends it.
                window.defer(cx, |window, cx| {
                    if cx.has_active_drag() {
                        let still = MouseMoveEvent {
                            position: window.mouse_position(),
                            pressed_button: Some(MouseButton::Left),
                            modifiers: window.modifiers(),
                        };
                        window.dispatch_event(still.to_platform_input(), cx);
                    }
                });
            }),
            cx.observe_window_activation(window, |this, window, cx| {
                if this.drags_row() && !window.is_window_active() {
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
            near: Pixels::from(0.5 / window.scale_factor()),
            count: (0..).take_while(|ix| tree.entry(*ix).is_some()).count(),
            handle,
        }
    }

    /// Begins to follow a drag. An earlier one that ended with no frame drawn since is forgotten.
    pub(super) fn drag_started(
        &mut self,
        dragged: DraggedRow,
        label: WeakEntity<DragPreview>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.drop_held(window, cx);
        self.held = Some(HeldDrag::new(dragged, label));
    }

    /// Whether a row of this sidebar is being dragged right now.
    fn drags_row(&self) -> bool {
        (self.held.as_ref()).is_some_and(|h| h.label.upgrade().is_some())
    }

    /// Ends the drag of a row, if there is one. A sidebar that is hidden calls it while the window
    /// draws; gpui reads the drag after that, so the same frame has neither row nor label.
    pub(super) fn cancel_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.drags_row() {
            cx.stop_active_drag(window);
        }
        self.drop_held(window, cx);
        self.hover = None;
        self.space = None;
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
        if self.aim(window, cx) {
            cx.notify();
        }
    }

    /// Forgets the drag and closes, after this frame, every folder it still holds open.
    pub(super) fn drop_held(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let held = self.held.take();
        if held.is_some_and(|h| !h.opened.is_empty()) {
            cx.defer_in(window, Self::rebuild);
        }
    }

    /// Ends the drag with a drop into `dir`: the folders the drag opened on the way there stay
    /// open, the others close.
    pub(super) fn keep_opened(
        &mut self,
        root: &Path,
        dir: &ItemPath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let opened = self.held.take().map(|h| h.opened).unwrap_or_default();
        if opened.is_empty() {
            return;
        }
        let kept = (opened.into_iter()).filter(|(r, p)| r == root && is_within(dir, p));
        let set = self.expanded.entry(root.to_path_buf()).or_default();
        set.extend(kept.map(|(_, path)| path));
        self.rebuild(window, cx);
    }

    /// The kept open folders and those the drag holds open: what the tree shows.
    pub(super) fn shown_expanded(&self) -> Cow<'_, Expanded> {
        let opened = self.held.as_ref().map_or(&[][..], |h| &h.opened);
        let mut all = Cow::Borrowed(&self.expanded);
        for (root, path) in opened {
            let set = all.to_mut().entry(root.clone()).or_default();
            set.insert(path.clone());
        }
        all
    }

    /// Takes a folder closed by hand off the drag's own, and returns whether it was one of them.
    pub(super) fn forget_opened(&mut self, root: &Path, path: &ItemPath) -> bool {
        let Some(held) = &mut self.held else {
            return false;
        };
        let before = held.opened.len();
        held.opened.retain(|(r, p)| r != root || p != path);
        held.opened.len() < before
    }

    // The closed folder a release would drop into; None while the list scrolls under the pointer.
    fn closed_target(&self) -> Option<&Node> {
        let hover = self.hover.as_ref()?;
        let moving = |e: &Edge| e.stepped.is_some();
        if self.held.as_ref()?.edge.as_ref().is_some_and(moving) {
            return None;
        }
        let node = self.rows.get(&hover.row)?;
        let into = matches!(&hover.to, DropTarget::Inside(dir) if *dir == node.path);
        (into && node.kind == NodeKind::Folder && !node.expanded).then_some(node)
    }

    /// Starts the wait to open the closed folder under the pointer; any other place ends it.
    fn hold_folder(&mut self, window: &Window, cx: &mut Context<Self>) {
        let target = self.closed_target().map(|n| n.id.clone());
        let Some(held) = &mut self.held else {
            return;
        };
        if held.hold.as_ref().map(|(id, _)| id) == target.as_ref() {
            return;
        }
        held.hold = target.map(|id| {
            let folder = id.clone();
            let wait = cx.spawn_in(window, async move |this, cx| {
                cx.background_executor().timer(HOLD_OPEN).await;
                this.update_in(cx, |s, window, cx| s.open_held(&folder, window, cx))
                    .ok();
            });
            (id, wait)
        });
    }

    // The wait is over: opens the folder if the drag still rests on it.
    fn open_held(&mut self, id: &SharedString, window: &mut Window, cx: &mut Context<Self>) {
        if !self.drags_row() {
            return;
        }
        self.aim(window, cx);
        let target = self.closed_target().filter(|n| n.id == *id);
        let folder = target.map(|n| (n.root.clone(), n.path.clone()));
        if let (Some(folder), Some(held)) = (folder, &mut self.held) {
            held.opened.push(folder);
            self.rebuild(window, cx);
        }
    }

    /// Closes, after this frame, the folders the drag opened and has left upwards or out of the
    /// list. One left downwards waits for the end: its rows are above the pointer, and taking
    /// them away would move the row under it.
    fn close_left(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.held.as_ref().is_none_or(|h| h.opened.is_empty()) {
            return;
        }
        let list = self.list(window, cx);
        let at = window.mouse_position();
        let zone = edge_zone(list.view, list.row);
        let out =
            !list.spans(at.x) || at.y < list.view.top() - zone || at.y > list.view.bottom() + zone;
        let pointed = at.y - list.view.top() - list.handle.offset().y;
        let left = |root: &Path, path: &ItemPath| {
            let node = self.find(root, path);
            let ix = node.and_then(|n| self.tree.read(cx).index_of(&n.id));
            out || ix.is_none_or(|ix| pointed < list.row * ix as f32)
        };
        let Some(held) = &self.held else { return };
        let kept: Vec<_> = (held.opened.iter())
            .filter(|(root, path)| !left(root, path))
            .cloned()
            .collect();
        if kept.len() < held.opened.len()
            && let Some(held) = &mut self.held
        {
            held.opened = kept;
            cx.defer_in(window, Self::rebuild);
        }
    }

    /// Brings the drag up to date with the list this frame draws, or forgets a drag that ended.
    pub(super) fn follow_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.drags_row() {
            self.drop_held(window, cx);
        }
        if self.scroll_at_edge(window, cx) {
            window.request_animation_frame();
        }
        self.aim(window, cx);
        self.close_left(window, cx);
        self.hold_folder(window, cx);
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

    /// Scrolls the list a frame further while the pointer is near its edge, and returns whether
    /// that goes on; at the list's end it does not.
    fn scroll_at_edge(&mut self, window: &Window, cx: &Context<Self>) -> bool {
        let list = self.list(window, cx);
        let Some(held) = &mut self.held else {
            return false;
        };
        // Rows that went can leave the list scrolled past its end until it is laid out.
        let (from, end) = (list.handle.offset().y, list.end());
        let offset = from.clamp(end, Pixels::ZERO);
        if offset != from {
            list.scroll_to(offset);
        }
        let at = window.mouse_position();
        let speed = match list.spans(at.x) {
            true => edge_speed(at.y, list.view, list.row),
            false => 0.,
        };
        let up = speed < 0.;
        if speed == 0. || list.at_end(offset, up) {
            held.edge = None;
            return false;
        }
        let now = cx.background_executor().now();
        let edge = match held.edge.take() {
            Some(edge) if edge.up == up => held.edge.insert(edge),
            _ => held.edge.insert(Edge {
                up,
                since: now,
                stepped: None,
                rest: Pixels::ZERO,
            }),
        };
        if now - edge.since < EDGE_WAIT {
            return true;
        }
        let Some(last) = edge.stepped.replace(now) else {
            return true;
        };
        let passed = (now - last).min(MAX_STEP).as_secs_f32();
        let want = offset - list.row * (speed * passed) + edge.rest;
        // Rows on whole device pixels are painted where `row_at` puts them.
        let next = window.pixel_snap(want).clamp(end, Pixels::ZERO);
        edge.rest = want - next;
        list.scroll_to(next);
        if list.at_end(next, up) {
            held.edge = None;
            return false;
        }
        true
    }

    /// Marks where a release at the pointer lands, and returns whether the mark changed. Nothing
    /// else sets the marks, so both always come from the same rows and the same scroll offset.
    fn aim(&mut self, window: &Window, cx: &Context<Self>) -> bool {
        let (hover, space) = match &self.held {
            None => (None, None),
            Some(held) => {
                let at = window.mouse_position();
                let list = self.list(window, cx);
                let offset = list.handle.offset().y;
                match row_at(at.y, list.view, offset, list.row, list.count) {
                    _ if !list.spans(at.x) => (None, None),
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
