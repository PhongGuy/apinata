//! Where a dragged sidebar row lands: the zone under the pointer and the move it means.

use std::path::PathBuf;

use apinata_core::{DropTarget, ItemPath};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    Bounds, Context, InteractiveElement as _, IntoElement, ParentElement, Pixels, Point, Render,
    SharedString, Styled, TestSupportExt as _, Window, div,
};

use super::model::NodeKind;
use crate::snapshot::{Row, RowKind};
use crate::stale::is_within;
use crate::style;

/// The part of a row the pointer is over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropZone {
    /// The top quarter.
    Before,
    /// The middle half.
    Inside,
    /// The bottom quarter.
    After,
}

/// The zone of `bounds` that height `y` falls in: the top quarter is `Before`, the bottom
/// quarter `After`, the rest `Inside`.
pub fn drop_zone(y: Pixels, bounds: Bounds<Pixels>) -> DropZone {
    let fraction = (y - bounds.origin.y) / bounds.size.height;
    if fraction < 0.25 {
        DropZone::Before
    } else if fraction > 0.75 {
        DropZone::After
    } else {
        DropZone::Inside
    }
}

/// A row as the drop rule sees it.
#[derive(Debug, Clone, Copy)]
pub struct DropRow<'a> {
    /// The item's path.
    pub path: &'a ItemPath,
    /// What the row shows.
    pub kind: NodeKind,
    /// Whether the item can take a place among its siblings.
    pub orderable: bool,
    /// Whether it is an expanded folder that holds something, or a request that shows its
    /// examples.
    pub open: bool,
}

/// The move that dropping `dragged` in `zone` of the `target` row means, or `None` where the item
/// would not land there. Folders are shown first, so any part of a folder's row takes a request
/// into it and a request's row takes no folder. An open folder that holds something has no place
/// below it, as its children come next, and nor has a request that shows its examples. Also
/// `None` for the item itself, its own subtree, its own parent, a place beside a row without an
/// order, and a row that is no item.
pub fn drop_target(dragged: DropRow, target: DropRow, zone: DropZone) -> Option<DropTarget> {
    let folder = dragged.kind == NodeKind::Folder;
    let to = match target.kind {
        NodeKind::Invalid
        | NodeKind::Broken
        | NodeKind::BrokenFile
        | NodeKind::Example
        | NodeKind::Draft
        | NodeKind::UnsavedGroup => return None,
        NodeKind::Collection => DropTarget::Inside(ItemPath::root()),
        // An Empty row stands for its folder.
        NodeKind::Empty => DropTarget::Inside(target.path.clone()),
        NodeKind::Folder
            if !folder || zone == DropZone::Inside || (target.open && zone == DropZone::After) =>
        {
            DropTarget::Inside(target.path.clone())
        }
        NodeKind::Request | NodeKind::Opaque if folder => return None,
        NodeKind::Request if target.open && zone != DropZone::Before => return None,
        _ if !dragged.orderable || !target.orderable => return None,
        _ if zone == DropZone::Before => DropTarget::Before(target.path.clone()),
        _ => DropTarget::After(target.path.clone()),
    };
    let (dragged, target) = (dragged.path, target.path);
    let into_own_parent =
        matches!(&to, DropTarget::Inside(dir) if dragged.parent().as_ref() == Some(dir));
    let into_itself = !dragged.is_root() && is_within(target, dragged);
    (!into_own_parent && !into_itself).then_some(to)
}

/// The items a multi-payload drop moves into `target`, or None when the whole drop is rejected:
/// any part of a Folder, Collection or Empty row takes the set into it and no other row does; any
/// item that is the target or contains it rejects the drop; items already directly inside the
/// target are left out.
pub fn multi_drop(items: &[ItemPath], target: &ItemPath, kind: NodeKind) -> Option<Vec<ItemPath>> {
    // A collection row stands for the root directory.
    let dir = match kind {
        NodeKind::Collection => ItemPath::root(),
        NodeKind::Folder | NodeKind::Empty => target.clone(),
        _ => return None,
    };
    if items.iter().any(|i| !i.is_root() && is_within(&dir, i)) {
        return None;
    }
    let moving: Vec<ItemPath> = items
        .iter()
        .filter(|i| i.parent().as_ref() != Some(&dir))
        .cloned()
        .collect();
    (!moving.is_empty()).then_some(moving)
}

/// A drop on the empty space below the tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpaceDrop {
    /// The items to send to the end of the top level, in sidebar order.
    pub items: Vec<ItemPath>,
    /// The top-level row they land after, when they all land in one known place.
    pub after: Option<ItemPath>,
}

/// What dropping `items` there does; `rows` are all rows of their collection. None when nothing
/// would move.
pub fn space_drop(items: &[ItemPath], rows: &[Row]) -> Option<SpaceDrop> {
    let is_folder = |r: &Row| r.kind == RowKind::Folder;
    // Without an order, a top-level item has no other place at the top level to go to.
    let dragged: Vec<&Row> = (rows.iter())
        .filter(|r| items.contains(&r.path) && (r.depth > 0 || r.orderable))
        .collect();
    // Folders and the rest each have an order of their own, so each kind has its own end.
    let settled = |folders: bool| {
        let of_kind = |r: &&Row| is_folder(r) == folders;
        let paths = |rows: Vec<&Row>| rows.iter().map(|r| r.path.clone()).collect::<Vec<_>>();
        let ordered = (rows.iter().filter(of_kind)).filter(|r| r.depth == 0 && r.orderable);
        let items = dragged.iter().copied().filter(of_kind);
        paths(ordered.collect()).ends_with(&paths(items.collect()))
    };
    let (folders_stay, others_stay) = (settled(true), settled(false));
    let moving: Vec<&Row> = (dragged.iter().copied())
        .filter(|r| {
            !if is_folder(r) {
                folders_stay
            } else {
                others_stay
            }
        })
        .collect();
    let folders = is_folder(moving.first()?);
    let one_place = (moving.iter()).all(|r| r.orderable && is_folder(r) == folders);
    let last = |folders: bool| (rows.iter()).rfind(|r| r.depth == 0 && is_folder(r) == folders);
    let after = match last(folders) {
        // An item may land on either side of a last row without an order.
        Some(row) => row.orderable.then_some(row),
        // The first request stands below the folders, whatever order they have.
        None => last(true),
    };
    Some(SpaceDrop {
        items: moving.iter().map(|r| r.path.clone()).collect(),
        after: after.filter(|_| one_place).map(|r| r.path.clone()),
    })
}

/// The payload of a row being dragged.
#[derive(Clone)]
pub struct DraggedRow {
    /// The collection's root.
    pub root: PathBuf,
    /// The dragged item.
    pub path: ItemPath,
    /// Its name, for the drag preview.
    pub name: SharedString,
    /// The other members of a dragged selection, in sidebar order; empty for one row.
    pub also: Vec<ItemPath>,
}

impl DraggedRow {
    /// A payload of one row.
    pub fn new(root: PathBuf, path: ItemPath, name: SharedString) -> DraggedRow {
        DraggedRow {
            root,
            path,
            name,
            also: Vec::new(),
        }
    }

    /// A payload of the selection `set` (sidebar order, containing `path`); the preview reads
    /// `N items`. Members under another member's folder travel with it, and a set that leaves
    /// one item is a plain single payload.
    pub fn for_set(root: PathBuf, path: ItemPath, set: &[ItemPath]) -> DraggedRow {
        let top: Vec<&ItemPath> = set
            .iter()
            .filter(|p| !set.iter().any(|o| o != *p && crate::stale::is_within(p, o)))
            .collect();
        if top.len() < 2 {
            let only = top.first().map_or_else(|| path.clone(), |p| (*p).clone());
            let name = only.file_name().to_owned();
            return DraggedRow::new(root, only, name.into());
        }
        let also = top
            .iter()
            .filter(|p| ***p != path)
            .map(|p| (*p).clone())
            .collect();
        DraggedRow {
            root,
            path,
            name: format!("{} items", top.len()).into(),
            also,
        }
    }

    /// Every dragged item: the grabbed row first, then the rest.
    pub fn items(&self) -> Vec<ItemPath> {
        std::iter::once(self.path.clone())
            .chain(self.also.iter().cloned())
            .collect()
    }
}

/// The label that follows the pointer during a drag.
pub(crate) struct DragPreview {
    pub name: SharedString,
    /// Where in the row the drag took hold; gpui draws the preview at the row's corner.
    pub grab: Point<Pixels>,
}

impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Drawn outside the window's root, so the label sets the font and colour it would inherit.
        // It stands off the pointer, or it would cover the line it is aiming at.
        let theme = cx.theme();
        div().pl(self.grab.x).pt(self.grab.y).child(
            div()
                .id("sidebar-drag-label")
                .test_support()
                .ml(style::SPACE_3)
                .mt(style::SPACE_3)
                .px(style::SPACE_2)
                .py(style::SPACE_0)
                .max_w(style::TAB_MAX_WIDTH)
                .truncate()
                .rounded(style::POPOVER_RADIUS)
                .border_1()
                .border_color(theme.input)
                .bg(theme.popover)
                .text_color(theme.popover_foreground)
                .font_family(theme.font_family.clone())
                .text_size(style::TEXT_UI)
                .child(self.name.clone()),
        )
    }
}
