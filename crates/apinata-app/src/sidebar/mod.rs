//! The sidebar: every open collection as one tree.

pub mod batch;
pub mod drag;
pub mod drop;
mod for_good;
pub mod history;
pub mod menu;
pub mod model;
pub mod multi;
pub mod paste;
pub mod terms;

use crate::hidden_tokens::HiddenTokens as _;
use crate::mock_server::MockState;
use crate::ui::LockButton as _;
use crate::ui::PushToast as _;
use crate::ui::SolidRing as _;
use std::cell::Cell;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use apinata_core::{DropTarget, ItemPath, RequestKind};
use gpui_kit::Role;
use gpui_kit::assets::IconName;
use gpui_kit::base::actions::{Cancel, SelectDown, SelectUp};
use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::list::ListItem;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem, ShowContextMenu};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::tree::{TreeEvent, TreeState, tree};
use gpui_kit::component::{ActiveTheme, Icon, Sizable, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, App, AppContext, ClickEvent, Context, DismissEvent, Edges, ElementId, Entity,
    EventEmitter, FocusHandle, Focusable, Hsla, InteractiveElement, IntoElement, Modifiers,
    MouseButton, ParentElement, Pixels, Render, RenderOnce, ScrollStrategy, SharedString,
    StatefulInteractiveElement, Styled, Subscription, TestSupportExt, WeakEntity, Window, actions,
    anchored, canvas, deferred, div, px,
};

use crate::app::AppState;
use crate::app_menu::{IMPORT_COMMANDS, NEW_REQUEST_COMMANDS, command_rows};
use crate::command::{Command, NoticeKind, Target, TreeOp};
use crate::commands::label;
use crate::export::ExportFormat;
use crate::git_status::{self, GitChange, GitChanges};
use crate::keymap::{
    NewGraphqlRequest, NewGrpcRequest, NewMcpRequest, NewRequest, NewSocketIoRequest,
    NewWebsocketRequest, OpenCollectionSettings, RunCollection, RunFolder, SHELL_CONTEXT,
};
use crate::menu_focus;
use crate::row_move::drop_line;
use crate::settings::{self, Density};
use crate::shell::collection_row;
use crate::snapshot::{CollectionSnapshot, Content, DiskState, RowKind, Unsupported};
use crate::stale::rebase;
use crate::stand_in::StandIn;
use crate::tab_area::{ConvertToGraphql, ConvertToHttp, CopyAsCurl, GenerateCode};
use crate::tabs::{Side, TabId, TabKind};
use crate::workspace::{Workspace, WorkspaceEvent};
use crate::{style, ui};
use batch::{Batch, UndoClaim, Verb, bulk_delete_ask, permanent_delete_ask, single_delete_ask};
use drag::HeldDrag;
use drop::{
    DragPreview, DraggedRow, DropRow, DropZone, SpaceDrop, drop_target, multi_drop, space_drop,
};
pub use history::RedoInTree;
use history::{Step, TreeStep};
use menu::{BulkEntry, MenuEntry, NEW_FOLDER_NAME, bulk_entries, clone_name, menu_entries};
use model::{Expanded, Node, NodeKind, OpenDraft};
use multi::{Multi, SelKey, Tally, row_keys, selectable, visible_keys};
use paste::{ClipMode, paste_target};

/// The key context the sidebar's bindings live in.
pub const KEY_CONTEXT: &str = "Sidebar";

/// How many tree actions stay undoable with Ctrl+Z; an older delete's trash is let go.
pub const UNDO_DELETE_CAP: usize = 10;

/// The key context around the filter input, so window keys can be masked there alone.
pub const FILTER_CONTEXT: &str = "SidebarFilter";

/// The key context around the buttons above the filter, which keeps the filter's keys off them.
pub const ACTIONS_CONTEXT: &str = "SidebarActions";

/// The filter field's placeholder, one word so it fits beside the key hint at the default width.
pub const FILTER_PLACEHOLDER: &str = "Filter";

/// The New button's name and tooltip in full; the button itself shows its first word.
pub const NEW_TIP: &str = "New request, folder or collection";
/// The Import button's name and tooltip in full.
pub const IMPORT_TIP: &str = "Import a collection, curl command or environment";
const NEW_NAME: &str = "New";
const IMPORT_NAME: &str = "Import";
// The New menu's rows below the kinds of request.
const NEW_PLACES: [&str; 2] = ["collection.new_folder", "collection.new"];
/// The tooltip on the filter field, where the `tag:` and `method:` terms are named.
pub const FILTER_TOOLTIP: &str = "Filter by name. Use tag:name or method:get.";

// A collection root's hint shrinks this many times slower than its name: twins share the name,
// so the hint is what tells them apart and keeps its room until the name is gone.
const HINT_SHRINK: f32 = 1. / 10_000.;

// The least width a draft's folder is shown at; a longer one is cut there, and with less room
// it is left out of the row.
const DRAFT_FOLDER_MIN: gpui_kit::Rems = gpui_kit::rems(3.);

// A folder of at most this many characters is about as wide as that, so it is never cut.
const DRAFT_FOLDER_WHOLE: usize = 6;

// The group every tree row carries, so a row's run button shows while the row is hovered.
const ROW_GROUP: &str = "sidebar-row";
/// The notice a Duplicate of a row with unsaved edits pushes.
const DUPLICATE_UNSAVED: &str = "The copy includes unsaved edits.";
/// The notice a row dropped on another collection pushes, since a drop moves only within one.
pub const CROSS_COLLECTION_DROP: &str = "Use Copy and Paste to copy between collections.";

actions!(
    sidebar,
    [
        /// Moves focus to the filter input and selects its text.
        FocusFilter,
        /// Clears the filter, or moves focus to the tree once it is empty.
        ClearFilter,
        /// Moves focus from the filter to the tree and selects its first row.
        EnterTree,
        /// Starts renaming the selected folder, request or example.
        RenameSelected,
        /// Clones the selected request.
        CloneSelected,
        /// Opens the selected row's directory in the system file manager.
        ShowInFileManager,
        /// Opens a terminal in the selected row's directory.
        OpenInTerminal,
        /// Copies the selected row's absolute path.
        CopyPath,
        /// Copies the selected row's path from its collection root.
        CopyRelativePath,
        /// Deletes the selected folder, request or other item, after asking.
        DeleteSelected,
        /// Copies the selected items onto the sidebar clipboard.
        CopySelected,
        /// Cuts the selected items; they move when pasted.
        CutSelected,
        /// Pastes the sidebar clipboard into the selected folder.
        PasteSelected,
        /// Creates a folder beside the selection and starts renaming it.
        NewFolder,
        /// Renumbers the selected folder's items, or the selection's folder, by name.
        SortByName,
        /// Keeps the selected request open in a tab, or toggles the selected folder.
        OpenSelected,
        /// Previews the selected request.
        PreviewSelected,
        /// Moves focus from the tree to the Tab stop before it (the tree's shift+tab).
        LeaveTree,
        /// Empties the multi-selection, keeping the focus row.
        ClearSelection,
        /// Grows or shrinks the multi-selection one row up.
        ExtendUp,
        /// Grows or shrinks the multi-selection one row down.
        ExtendDown,
        /// Runs the multi-selection in a runner tab of its own.
        RunSelected,
        /// Closes every folder of every open collection.
        CollapseAll,
        /// Opens every folder of every open collection.
        ExpandAll,
        /// Undoes the newest tree action still undoable; with none it does nothing.
        UndoDelete,
        /// Opens the selected row's context menu at the row, as a right click on it would.
        OpenRowMenu,
        /// Opens the selected folder's settings tab.
        FolderSettings,
        /// Saves the selected draft through the save dialog, whichever tab is active.
        SaveSelectedDraft,
        /// Closes the selected draft's tab, whichever tab is active.
        CloseSelectedDraft
    ]
);

/// The id of a row's marker element: `"{kind}:{node}"`, for kinds `chevron`, `icon`,
/// `method`, `dirty`, `rollup`, `removed`, `broken`, `git`, `rename` and, for the guide line of
/// the ancestor at depth k, `guide-k`.
pub fn marker_id(kind: &str, node: &str) -> SharedString {
    format!("{kind}:{node}").into()
}

/// What the sidebar asks of the rest of the app.
#[derive(Debug, Clone, PartialEq)]
pub enum SidebarEvent {
    /// Open a request: a single click previews it, a double click keeps it open.
    OpenItem {
        /// The collection's root.
        root: PathBuf,
        /// The request within it.
        path: ItemPath,
        /// Whether the tab stays open rather than previewing.
        permanent: bool,
        /// Whether the keyboard moves on to the opened request's URL, as Enter on a row does.
        focus_url: bool,
    },
    /// Open the read-only tab of a file that failed to load: a single click previews it, a
    /// double click keeps it open.
    OpenBroken {
        /// The collection's root.
        root: PathBuf,
        /// The file within it.
        path: ItemPath,
        /// Whether the tab stays open rather than previewing.
        permanent: bool,
    },
    /// Open the settings tab of a folder, or of the collection when `folder` is `None`.
    OpenSettings {
        /// The collection's root.
        root: PathBuf,
        /// The folder within it.
        folder: Option<ItemPath>,
    },
    /// Open the runner tab of a folder, or of the collection when `folder` is `None`.
    Run {
        /// The collection's root.
        root: PathBuf,
        /// The folder within it.
        folder: Option<ItemPath>,
    },
    /// Open the runner tab of a selection of requests and folders.
    RunSelection {
        /// The collection's root.
        root: PathBuf,
        /// The selected items, normalised, without opaque rows, in sidebar order.
        items: Vec<ItemPath>,
    },
    /// Open example `index` of a request: a single click previews it, a double click keeps it.
    OpenExample {
        /// The collection's root.
        root: PathBuf,
        /// The request holding the example.
        path: ItemPath,
        /// The example's index in the request's `examples`.
        index: usize,
        /// Whether the tab stays open rather than previewing.
        permanent: bool,
    },
    /// Save the open draft tab showing `path`, which asks for its name first.
    SaveDraft {
        /// The collection's root.
        root: PathBuf,
        /// The draft's item path.
        path: ItemPath,
    },
    /// Close the open draft tab showing `path`, asking first when it has edits.
    CloseDraft {
        /// The collection's root.
        root: PathBuf,
        /// The draft's item path.
        path: ItemPath,
    },
}

impl EventEmitter<SidebarEvent> for Sidebar {}

// A command this view tracks: its root, the open generation it was sent to, and its id. Ids
// restart in a reopened collection, so the generation keeps an old instance's from matching.
type Tracked = (PathBuf, u64, u64);

/// Where a drag would land if released now.
#[derive(Clone, PartialEq)]
struct Hover {
    row: SharedString,
    zone: DropZone,
    to: DropTarget,
}

/// The mark on the empty space below the tree while a drag is over it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpaceMark {
    /// The shown row the line is under; None fills the space without a line.
    pub under: Option<SharedString>,
}

// The line where a drop lands, on a row's edge or over the empty space.
const DROP_LINE: &str = "sidebar-drop-line";

/// A create or clone this view sent: whether its new row renames, and the notice its success
/// shows.
#[derive(Clone, Copy)]
struct PendingRow {
    rename: bool,
    notice: Option<&'static str>,
}

/// The tree of open collections, rebuilt from the workspace on every change.
pub struct Sidebar {
    renders: usize,
    workspace: Entity<Workspace>,
    tree: Entity<TreeState>,
    // The tree keeps its own handle private; this one wraps it to tell when it holds focus.
    tree_focus: FocusHandle,
    // One per collection row, on its New request and New folder buttons, so a focused
    // button does not count as the tree holding focus.
    button_focus: Vec<FocusHandle>,
    expanded: Expanded,
    // Roots whose saved expansion has been applied; only these write back to the session.
    restored: HashSet<PathBuf>,
    filter: Entity<InputState>,
    filter_text: String,
    nodes: Vec<Node>,
    rows: Rc<HashMap<SharedString, Node>>,
    /// Each open collection's git changes, copied from the workspace on every rebuild.
    git: Rc<HashMap<PathBuf, Arc<GitChanges>>>,
    /// The folder and collection rows with a changed or unsaved item inside; a row shows the
    /// roll-up only while collapsed, which the tree can flip without a rebuild.
    rollup: Rc<HashSet<SharedString>>,
    rename: Option<Rename>,
    // A selection the tree lost to a rebuild, and one a move notice relocated; see `rebuild`.
    lost_selection: Option<(PathBuf, ItemPath)>,
    moved_selection: Option<(PathBuf, ItemPath)>,
    // A wanted selection a rebuild handed to a neighbour, with that neighbour: the workspace
    // notifies before it emits a Moved, so the move it belongs to still finds it.
    handed_off: Option<((PathBuf, ItemPath), (PathBuf, ItemPath))>,
    // The example selected before the last rebuild that changed the nodes; see `example_deleted`.
    prior_example: Option<(PathBuf, ItemPath, usize)>,
    // The active request tab the selection last followed; see `rebuild`.
    followed: Option<TabId>,
    // A root just revealed; the next rebuild keeps it at the list top while following its tab.
    revealed: Option<PathBuf>,
    pending_focus: Option<PendingFocus>,
    // The folder or root row under the pointer. Layout cannot follow a CSS-like group hover, so a
    // floating run slot learns of it from here and makes room for itself; see `RunSlot`.
    hovered: Option<SharedString>,
    // The row whose right-click menu is open: the menu acts on it, so it stays marked.
    menu_target: Option<SharedString>,
    // The context menu the keyboard opened, drawn at its row.
    key_menu: Option<KeyMenu>,
    // The rows chosen with modifier clicks; the kit tree's own selection stays the focus row.
    multi: Multi,
    // Multi-item commands in flight, each summarised by one toast when finished.
    batches: Vec<Batch>,
    // What permanent deletes just removed, until the same snapshot's moves and deletes are on
    // the undo stack too.
    gone: Vec<(Tracked, ItemPath)>,
    // Whether a question about deleting for good waits for its answer; see `for_good`.
    offering: bool,
    // Finished tree actions, oldest first, that Ctrl+Z (or a delete's toast) can undo, the
    // steps Ctrl+Shift+Z can redo, and the moves and renames still waiting for their answers.
    history: Vec<TreeStep>,
    redo: Vec<TreeStep>,
    gestures: Vec<history::Gesture>,
    next_delete: u64,
    // Whether the shell draws the tree now; only a drawn tree can take focus.
    drawn: bool,
    // What Copy or Cut last took; see `paste`.
    clipboard: Option<paste::Clipboard>,
    // Cross-collection cut pastes in flight, by target command.
    cuts: HashMap<Tracked, paste::Cut>,
    // Moves sent for a same-collection cut; a confirmed one takes its item off the clipboard.
    moves: HashMap<Tracked, ItemPath>,
    // Keys a rebuild could not find, held until the move notice that explains them arrives.
    lost_multi: Vec<SelKey>,
    // Every row key of the last rebuild, so a notice can re-admit the keys that came back.
    live_keys: HashSet<SelKey>,
    // Creates and clones this view sent, until their notice answers.
    pending: HashMap<Tracked, PendingRow>,
    // The dragged row the list follows, from the drag's start to its end; see `drag`.
    held: Option<HeldDrag>,
    // The row a drag is over, for the drop indicator and the drop itself.
    hover: Option<Hover>,
    // The mark on the empty space below the tree, while a drag is over it.
    space: Option<SpaceMark>,
    // The colour each request row's method tag painted, refilled on every render.
    tag_paints: ui::TagPaints,
    // The density the rows were last drawn at; see `follow_density`.
    density: Density,
    // Whether the row above the filter was last laid out too narrow for its buttons' names.
    actions_cramped: Rc<Cell<bool>>,
    // Where the New and Import menus send their commands, and what gives the focus back after.
    menu_host: Option<(FocusHandle, Rc<StandIn>)>,
    // Whether one of the two is open, to end its hold on that record if it goes with the sidebar.
    top_menu_open: Rc<Cell<bool>>,
    _subscriptions: Vec<Subscription>,
}

/// One undoable delete: the items the instance `generation` of `root` trashed, by ticket.
struct UndoEntry {
    id: u64,
    root: PathBuf,
    generation: u64,
    trashed: Vec<(u64, ItemPath)>,
    state: UndoState,
}

/// How far the undo of a delete has come. Its entry keeps its place in the history throughout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UndoState {
    /// Not tried yet.
    Ready,
    /// Its restores are on their way.
    Restoring,
    /// Tried, and what is left had something in its way.
    Refused,
}

/// An inline rename in progress; dropping it drops the input's subscription.
struct Rename {
    root: PathBuf,
    path: ItemPath,
    old: String,
    // The example being renamed, else the request or folder at `path` itself.
    example: Option<usize>,
    // A folder this view just created, which a cancelled naming removes again.
    fresh: bool,
    // The name Enter refused and why, until the name is edited.
    error: Option<(SharedString, String)>,
    input: Entity<InputState>,
    _subscription: Subscription,
}

/// A row to select, and maybe rename, as soon as a rebuild shows it.
struct PendingFocus {
    root: PathBuf,
    path: ItemPath,
    rename: bool,
}

impl Sidebar {
    /// Record that the pointer entered or left the folder or root row `id`, redrawing on a change.
    fn set_hovered(&mut self, id: &SharedString, entered: bool, cx: &mut Context<Self>) {
        let next = if entered {
            Some(id.clone())
        } else if self.hovered.as_ref() == Some(id) {
            None
        } else {
            return;
        };
        if self.hovered != next {
            self.hovered = next;
            cx.notify();
        }
    }

    /// Builds the sidebar over `workspace` and keeps it in step with every workspace notify.
    pub fn new(workspace: Entity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let tree = cx.new(|cx| TreeState::new(cx));
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder(FILTER_PLACEHOLDER));
        // The tree's own handle is not a Tab stop, so this one stands in for it in the Tab
        // order and hands focus straight on, where the tree's keys bind.
        let tree_focus = cx.focus_handle().tab_stop(true);
        let mut subscriptions = vec![
            // Arriving with nothing selected selects the first row so the focus shows; it
            // only selects, since opening a request stays on click.
            cx.on_focus(&tree_focus, window, |this, window, cx| {
                this.tree.update(cx, |t, cx| {
                    if t.selected_index().is_none() && t.entry(0).is_some() {
                        t.set_selected_index(Some(0), cx);
                    }
                    t.focus(window, cx)
                });
            }),
            cx.subscribe_in(&filter, window, Self::filter_event),
            cx.observe_in(&workspace, window, |this, _, window, cx| {
                this.forget_closed(cx);
                this.rebuild(window, cx)
            }),
            cx.subscribe(&tree, Self::tree_event),
            cx.observe(&tree, |this, _, cx| {
                this.sync_multi_focus(cx);
            }),
            cx.subscribe_in(&workspace, window, Self::workspace_event),
        ];
        subscriptions.extend(ui::redraw_on_settings(cx));
        subscriptions.extend(Self::drag_endings(window, cx));
        if let Some(state) = cx.try_global::<AppState>() {
            let settings = state.settings.clone();
            subscriptions.push(cx.observe(&settings, |this, _, cx| this.follow_density(cx)));
        }
        let mut sidebar = Sidebar {
            renders: 0,
            workspace,
            tree,
            tree_focus,
            button_focus: Vec::new(),
            expanded: Expanded::new(),
            restored: HashSet::new(),
            filter,
            filter_text: String::new(),
            history: Vec::new(),
            redo: Vec::new(),
            gestures: Vec::new(),
            next_delete: 0,
            drawn: true,
            nodes: Vec::new(),
            rows: Rc::default(),
            git: Rc::default(),
            rollup: Rc::default(),
            rename: None,
            lost_selection: None,
            moved_selection: None,
            handed_off: None,
            prior_example: None,
            followed: None,
            revealed: None,
            pending_focus: None,
            hovered: None,
            menu_target: None,
            key_menu: None,
            multi: Multi::default(),
            batches: Vec::new(),
            gone: Vec::new(),
            offering: false,
            clipboard: None,
            cuts: HashMap::new(),
            moves: HashMap::new(),
            lost_multi: Vec::new(),
            live_keys: HashSet::new(),
            pending: HashMap::new(),
            held: None,
            hover: None,
            space: None,
            tag_paints: ui::TagPaints::default(),
            density: settings::density(cx),
            actions_cramped: Rc::default(),
            menu_host: None,
            top_menu_open: Rc::default(),
            _subscriptions: subscriptions,
        };
        sidebar.rebuild(window, cx);
        sidebar
    }

    // New row heights move every row, so a density change scrolls the row in use back into view:
    // the one being renamed, else the selected one. The scroll waits for the next layout.
    fn follow_density(&mut self, cx: &mut Context<Self>) {
        let density = settings::density(cx);
        if self.density == density {
            return;
        }
        self.density = density;
        let renamed = self.rename_row();
        self.tree.update(cx, |t, _| {
            let ix = renamed.and_then(|id| t.index_of(&id));
            if let Some(ix) = ix.or(t.selected_index()) {
                t.scroll_to_item(ix, ScrollStrategy::Nearest);
            }
        });
    }

    /// The tree state holding every collection's rows.
    pub fn tree(&self) -> &Entity<TreeState> {
        &self.tree
    }

    /// The colour the row with tree id `id` painted its method tag in the last render;
    /// `None` when that row drew no recorded tag.
    pub fn painted_tag_color(&self, id: &SharedString) -> Option<Hsla> {
        self.tag_paints.borrow().get(id).copied()
    }

    /// Whether the row with tree id `id` draws expanded (chevron down, open folder);
    /// `None` when there is no such row.
    pub fn row_expanded(&self, id: &SharedString) -> Option<bool> {
        self.rows.get(id).map(|n| n.expanded)
    }

    /// How many times this view has rendered; tests read it to check what a change redraws.
    #[doc(hidden)]
    pub fn renders(&self) -> usize {
        self.renders
    }

    /// The filter input above the tree.
    pub fn filter(&self) -> &Entity<InputState> {
        &self.filter
    }

    /// The selected row's collection root and item path; collection rows have the root path.
    /// A failed file's row or the Unsaved group, which shares the root path, gives `None`.
    pub fn selected(&self, cx: &App) -> Option<(PathBuf, ItemPath)> {
        let item = self.tree.read(cx).selected_item()?;
        let node = self.rows.get(&item.id)?;
        (!matches!(
            node.kind,
            NodeKind::Invalid
                | NodeKind::Broken
                | NodeKind::BrokenFile
                | NodeKind::UnsavedGroup
                | NodeKind::Empty
        ))
        .then(|| (node.root.clone(), node.path.clone()))
    }

    /// The multi-selection's members, in set order.
    pub fn multi_keys(&self) -> Vec<(PathBuf, ItemPath)> {
        self.multi
            .keys()
            .iter()
            .map(|k| (k.root.clone(), k.path.clone()))
            .collect()
    }

    /// Tracks `batch` as an in-flight multi-item command group.
    pub fn push_batch(&mut self, batch: Batch) {
        self.batches.push(batch);
    }

    /// The roots of the batches still tracked, in the order they were sent.
    pub fn batch_roots(&self) -> Vec<PathBuf> {
        self.batches
            .iter()
            .map(|b| b.root().to_path_buf())
            .collect()
    }

    /// Whether two or more rows are selected together.
    pub fn multi_active(&self) -> bool {
        self.multi.is_active()
    }

    /// Whether `RunSelected` has something to run: several rows, or one folder or collection row.
    pub fn run_selected_available(&self, cx: &App) -> bool {
        self.multi.is_active()
            || self.selected_node(cx).is_some_and(|n| {
                let entries = menu_entries(n.kind);
                entries.contains(&MenuEntry::RunFolder)
                    || entries.contains(&MenuEntry::RunCollection)
            })
    }

    /// The name of the one selected row, as the tree shows it.
    pub fn selected_name(&self, cx: &App) -> Option<SharedString> {
        let node = self.selected_node(cx).filter(|_| !self.multi.is_active())?;
        Some(node.shown_name())
    }

    /// The name of the one selected row when its menu offers `entry`: the row a command
    /// backed by that entry acts on.
    pub fn selected_name_for(&self, entry: MenuEntry, cx: &App) -> Option<SharedString> {
        self.selection_offers(entry, cx)
            .then(|| self.selected_name(cx))
            .flatten()
    }

    /// Whether the menu the keyboard opened is open.
    pub fn key_menu_open(&self) -> bool {
        self.key_menu.is_some()
    }

    /// Whether the tree itself holds focus, not a button on one of its rows.
    pub fn tree_holds_focus(&self, window: &Window, cx: &App) -> bool {
        let in_menu = (self.key_menu.as_ref())
            .is_some_and(|k| k.menu.focus_handle(cx).contains_focused(window, cx));
        !in_menu
            && self.tree_focus.contains_focused(window, cx)
            && !self
                .button_focus
                .iter()
                .any(|f| f.contains_focused(window, cx))
    }

    /// Whether exactly one row is selected and its menu offers `entry`; the same test the
    /// keyboard commands apply before acting.
    pub fn selection_offers(&self, entry: MenuEntry, cx: &App) -> bool {
        !self.multi.is_active()
            && self
                .selected_node(cx)
                .is_some_and(|n| menu_entries(n.kind).contains(&entry))
    }

    // A request row's kind, as its collection's snapshot holds it.
    fn request_kind(&self, node: &Node, cx: &App) -> Option<RequestKind> {
        let ws = self.workspace.read(cx);
        ws.request(&node.root, &node.path, cx).map(|v| v.kind)
    }

    fn key_of(&self, id: &SharedString) -> Option<SelKey> {
        SelKey::of(self.rows.get(id)?)
    }

    fn focus_key(&self, cx: &App) -> Option<SelKey> {
        SelKey::of(self.selected_node(cx)?)
    }

    fn id_of(&self, key: &SelKey) -> Option<SharedString> {
        self.find(&key.root, &key.path).map(|n| n.id.clone())
    }

    fn clear_multi(&mut self, cx: &mut Context<Self>) {
        if !self.multi.is_empty() {
            self.multi.clear();
            cx.notify();
        }
    }

    // A kit selection that lands outside the set (a plain click, Up or Down, a reveal) ends it.
    fn sync_multi_focus(&mut self, cx: &mut Context<Self>) {
        if self.multi.is_empty() {
            return;
        }
        let Some(item) = self.tree.read(cx).selected_item() else {
            return;
        };
        let id = item.id.clone();
        if !self.key_of(&id).is_some_and(|k| self.multi.contains(&k)) {
            self.clear_multi(cx);
        }
    }

    // Escape empties the set; with none, it passes on so a rename or dialog still ends.
    fn clear_selection(&mut self, _: &ClearSelection, _: &mut Window, cx: &mut Context<Self>) {
        if self.multi.is_empty() {
            return cx.propagate();
        }
        self.clear_multi(cx);
    }

    fn extend_up(&mut self, _: &ExtendUp, window: &mut Window, cx: &mut Context<Self>) {
        self.extend(false, window, cx);
    }

    fn extend_down(&mut self, _: &ExtendDown, window: &mut Window, cx: &mut Context<Self>) {
        self.extend(true, window, cx);
    }

    // Shift+arrow grows the set from the anchor and moves focus to the row it reached.
    fn extend(&mut self, down: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(focus) = self.focus_key(cx) else {
            return;
        };
        let order = visible_keys(&self.nodes);
        if let Some(target) = self
            .multi
            .extend(down, &focus, &order)
            .and_then(|k| self.id_of(&k))
        {
            self.focus_row(&target, window, cx);
        }
        cx.notify();
    }

    // A plain click starts over from the row it selects.
    fn plain_click(&mut self, cx: &mut Context<Self>) {
        self.clear_multi(cx);
    }

    /// Secondary-click (`secondary`) toggles a row, shift-click selects the range to it;
    /// neither opens it.
    pub fn modified_click(
        &mut self,
        id: &SharedString,
        secondary: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(key) = self.key_of(id) else {
            return;
        };
        let focus = self.focus_key(cx);
        let order = visible_keys(&self.nodes);
        let next = if secondary {
            self.multi.toggle(key, focus.as_ref(), &order)
        } else {
            Some(self.multi.select_range(key, focus.as_ref(), &order))
        };
        self.tree.update(cx, |t, cx| t.focus(window, cx));
        if let Some(target) = next.and_then(|k| self.id_of(&k)) {
            self.focus_row(&target, window, cx);
        }
        cx.notify();
    }

    /// Moves focus to the filter input and selects its text.
    pub fn focus_filter(&mut self, _: &FocusFilter, window: &mut Window, cx: &mut Context<Self>) {
        self.filter.update(cx, |i, cx| {
            i.focus(window, cx);
            i.select_all(window, cx);
        })
    }

    /// Escape in the sidebar: empties typed text and keeps focus where it is; an empty filter
    /// hands focus to the tree, or passes the key on when the tree already has it.
    pub fn clear_filter(&mut self, _: &ClearFilter, window: &mut Window, cx: &mut Context<Self>) {
        if self.filter.read(cx).value().is_empty() {
            if self.tree_focus.contains_focused(window, cx) {
                return cx.propagate();
            }
            window.focus(&self.tree_focus, cx);
            return;
        }
        self.filter.update(cx, |i, cx| i.set_value("", window, cx));
        self.filter_text.clear();
        self.rebuild(window, cx);
    }

    /// Down in the filter: focuses the tree on its first shown row, so a filtered list is
    /// walked from the top; with no row shown it does nothing.
    pub fn enter_tree(&mut self, _: &EnterTree, window: &mut Window, cx: &mut Context<Self>) {
        let first = self.tree.read(cx).entry(0).map(|e| e.item().id.clone());
        if let Some(id) = first {
            self.focus_row(&id, window, cx);
        }
    }

    /// Starts renaming the selected row, if any, unless a rename is already under way.
    pub fn rename_selected(
        &mut self,
        _: &RenameSelected,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // F2 inside the rename input reaches here through the tree; a rename already under
        // way keeps its typed name.
        if self.rename.is_some() || self.multi.is_active() {
            return;
        }
        if let Some(node) = self.selected_node(cx).cloned() {
            self.begin_rename(&node, window, cx);
        }
    }

    /// Clones the selected row when its menu offers Duplicate.
    pub fn clone_selected(
        &mut self,
        _: &CloneSelected,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.multi.is_active() {
            return;
        }
        if let Some(node) = self.selected_node(cx).cloned()
            && menu_entries(node.kind).contains(&MenuEntry::CloneItem)
        {
            self.choose(&node, MenuEntry::CloneItem, window, cx);
        }
    }

    /// Runs the Show in file manager entry on the selected row.
    pub fn show_in_file_manager(
        &mut self,
        _: &ShowInFileManager,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.choose_selected(MenuEntry::ShowInFileManager, window, cx);
    }

    /// Runs the Open in terminal entry on the selected row.
    pub fn open_in_terminal(
        &mut self,
        _: &OpenInTerminal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.choose_selected(MenuEntry::OpenInTerminal, window, cx);
    }

    /// Runs the Copy path entry on the selected row.
    pub fn copy_path(&mut self, _: &CopyPath, window: &mut Window, cx: &mut Context<Self>) {
        self.choose_selected(MenuEntry::CopyPath, window, cx);
    }

    /// Runs the Copy relative path entry on the selected row.
    pub fn copy_relative_path(
        &mut self,
        _: &CopyRelativePath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.choose_selected(MenuEntry::CopyRelativePath, window, cx);
    }

    /// Opens the selected row's context menu below the row, its first entry highlighted, the
    /// keyboard's way to the menu a right click opens. Escape closes it and the tree takes
    /// focus back.
    pub fn open_row_menu(&mut self, _: &OpenRowMenu, window: &mut Window, cx: &mut Context<Self>) {
        // A rename's input sits in the tree, so its keys reach here; they stay typing.
        if self.rename.is_some() {
            return;
        }
        // A second press closes the menu, as a second right click does.
        if let Some(k) = &self.key_menu {
            let menu = k.menu.focus_handle(cx);
            window.defer(cx, move |window, cx| {
                menu.dispatch_action(&Cancel, window, cx)
            });
            return;
        }
        let Some(row) = self.tree.read(cx).selected_item().map(|i| i.id.clone()) else {
            return;
        };
        // The menu reads the sidebar while it is built, so it is built once this update ends.
        let view = cx.entity().downgrade();
        window.defer(cx, move |window, cx| {
            let menu = PopupMenu::build(window, cx, |menu, window, cx| {
                let tree = view.clone();
                // The tree's handle is private, so the menu restores focus to it through the
                // sidebar once it closes, unless an entry moved focus elsewhere.
                menu_focus::watch(
                    cx,
                    window,
                    |_| menu_focus::Before::Nothing,
                    move |window, cx| {
                        tree.update(cx, |s, cx| {
                            if s.rename.is_none() {
                                s.tree.update(cx, |t, cx| t.focus(window, cx))
                            }
                        })
                        .ok();
                    },
                );
                fill_row_menu(&view, &row, menu, window, cx)
            });
            if menu.read(cx).is_empty() {
                return;
            }
            view.update(cx, |s, cx| s.show_key_menu(row, menu, window, cx))
                .ok();
        });
    }

    // The keyboard's menu is drawn on its row, so it closes when that row is gone, no longer
    // selected or being renamed, or when focus has left it. Focus it held goes to the tree.
    fn drop_stale_key_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(k) = self.key_menu.as_ref().filter(|k| !k.fresh) else {
            return;
        };
        let selected = self.tree.read(cx).selected_item().map(|i| i.id.clone());
        let held = k.menu.focus_handle(cx).contains_focused(window, cx);
        let stale = self.rename.is_some()
            || !self.rows.contains_key(&k.row)
            || selected.as_ref() != Some(&k.row)
            || !held;
        if !stale {
            return;
        }
        self.key_menu = None;
        if held && self.rename.is_none() {
            let tree = self.tree.clone();
            window.defer(cx, move |window, cx| {
                tree.update(cx, |t, cx| t.focus(window, cx))
            });
        }
    }

    // Shows the keyboard's `menu` at `row` and gives it focus; it forgets itself once closed.
    fn show_key_menu(
        &mut self,
        row: SharedString,
        menu: Entity<PopupMenu>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dismissed = cx.subscribe_in(&menu, window, |this, _, _: &DismissEvent, _, cx| {
            this.key_menu = None;
            cx.notify();
        });
        menu.focus_handle(cx).focus(window, cx);
        self.key_menu = Some(KeyMenu {
            row,
            menu,
            fresh: true,
            _dismissed: dismissed,
        });
        cx.notify();
    }

    /// Opens the settings tab of the selected folder row.
    pub fn folder_settings(
        &mut self,
        _: &FolderSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.choose_selected(MenuEntry::Settings, window, cx);
    }

    /// Saves the selected draft row's draft, as its Save menu entry does.
    pub fn save_selected_draft(
        &mut self,
        _: &SaveSelectedDraft,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.choose_selected(MenuEntry::SaveDraft, window, cx);
    }

    /// Closes the selected draft row's tab, as its Close menu entry does.
    pub fn close_selected_draft(
        &mut self,
        _: &CloseSelectedDraft,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.choose_selected(MenuEntry::CloseDraft, window, cx);
    }

    /// The kind of the one request row selected while the tree holds focus: the row the request
    /// commands then act on in place of the active tab.
    pub fn tree_request_kind(&self, window: &Window, cx: &App) -> Option<RequestKind> {
        if self.multi.is_active() || !self.tree_holds_focus(window, cx) {
            return None;
        }
        let node = self
            .selected_node(cx)
            .filter(|n| n.kind == NodeKind::Request)?;
        self.request_kind(node, cx)
    }

    // With the tree focused on one request row, `entry` acts on that row; anywhere else the
    // command passes on to the active tab.
    fn on_tree_request(&mut self, entry: MenuEntry, window: &mut Window, cx: &mut Context<Self>) {
        let Some(kind) = self.tree_request_kind(window, cx) else {
            return cx.propagate();
        };
        let Some(node) = self.selected_node(cx).cloned() else {
            return cx.propagate();
        };
        // A conversion to the kind the request already has does nothing, and a session
        // request (WebSocket, Socket.IO, MCP or gRPC) has no curl or code, so those are
        // refused quietly.
        let converts = match entry {
            MenuEntry::ConvertToGraphql => kind == RequestKind::Http,
            MenuEntry::ConvertToHttp => kind == RequestKind::Graphql,
            MenuEntry::CopyAsCurl | MenuEntry::GenerateCode => !kind.is_session(),
            _ => true,
        };
        if !converts {
            return;
        }
        self.choose(&node, entry, window, cx);
    }

    // With the tree focused on a row whose menu offers `entry`, the command acts on that row
    // as the menu would; anywhere else it passes on to the current collection or tab. The
    // scratch row has no collection to run or configure, so the shell refuses it instead.
    fn on_tree_row(&mut self, entry: MenuEntry, window: &mut Window, cx: &mut Context<Self>) {
        let scratch = self.workspace.read(cx).scratch_dir();
        let node = (self.selected_node(cx).cloned())
            .filter(|_| self.tree_holds_focus(window, cx))
            .filter(|_| self.selection_offers(entry, cx))
            .filter(|n| scratch.as_deref() != Some(n.root.as_path()));
        match node {
            Some(node) => self.choose(&node, entry, window, cx),
            None => cx.propagate(),
        }
    }

    // Runs `entry` on the single selected row when its menu offers it.
    fn choose_selected(&mut self, entry: MenuEntry, window: &mut Window, cx: &mut Context<Self>) {
        if self.multi.is_active() {
            return;
        }
        if let Some(node) = self.selected_node(cx).cloned()
            && menu_entries(node.kind).contains(&entry)
        {
            self.choose(&node, entry, window, cx);
        }
    }

    /// Runs the Delete menu entry on the selected row; a collection row is never deleted.
    pub fn delete_selected(
        &mut self,
        _: &DeleteSelected,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.multi.is_active() {
            self.confirm_delete_set(window, cx);
            return;
        }
        if let Some(node) = self.selected_node(cx).cloned()
            && menu_entries(node.kind).contains(&MenuEntry::Delete)
        {
            self.choose(&node, MenuEntry::Delete, window, cx);
        }
    }

    /// Runs the active multi-selection as one runner tab. With a single row selected it runs
    /// that folder or collection, as its run button does, and ignores any other row.
    pub fn run_selected(&mut self, _: &RunSelected, window: &mut Window, cx: &mut Context<Self>) {
        if !self.multi.is_active() {
            if let Some(node) = self.selected_node(cx).cloned() {
                for entry in [MenuEntry::RunFolder, MenuEntry::RunCollection] {
                    if menu_entries(node.kind).contains(&entry) {
                        self.choose(&node, entry, window, cx);
                    }
                }
            }
            return;
        }
        let Some((root, items, _)) = self.run_plan(cx) else {
            return;
        };
        if !items.is_empty() {
            cx.emit(SidebarEvent::RunSelection { root, items });
        }
    }

    // The root, the items a run would plan and how many requests they hold, or None without a
    // snapshot. The items are normalised and stripped of opaque rows.
    fn run_plan(&self, cx: &App) -> Option<(PathBuf, Vec<ItemPath>, usize)> {
        let root = self.multi.keys().first().map(|k| k.root.clone())?;
        let snapshot = self.workspace.read(cx).snapshot(&root, cx)?;
        let rows = &snapshot.content.rows;
        let top = self.multi.normalised(&row_keys(&root, rows));
        let items = multi::run_items(rows, &top);
        let keys: Vec<SelKey> = items
            .iter()
            .map(|p| SelKey::new(root.clone(), p.clone()))
            .collect();
        let count = multi::run_count(rows, &keys);
        Some((root, items, count))
    }

    /// Closes every folder of every open collection; the collections themselves stay open.
    pub fn collapse_all(&mut self, _: &CollapseAll, window: &mut Window, cx: &mut Context<Self>) {
        self.set_folders_open(None, false, window, cx);
    }

    /// Opens every folder of every open collection.
    pub fn expand_all(&mut self, _: &ExpandAll, window: &mut Window, cx: &mut Context<Self>) {
        self.set_folders_open(None, true, window, cx);
    }

    // Adds the folders the session saved for `root` once its snapshot is in, keeping only
    // those the loaded tree still has; a renamed or deleted folder drops out silently.
    fn restore_expanded(&mut self, root: &Path, snap: &CollectionSnapshot, cx: &App) {
        if !self.restored.insert(root.to_path_buf()) {
            return;
        }
        let workspace = self.workspace.read(cx);
        let session = workspace.session().read(cx).get();
        let Some(saved) = session.collections.get(root) else {
            return;
        };
        // A saved list replaces the default seed (the open collection row), so a row collapsed
        // by hand stays collapsed; no saved list keeps the seed.
        let Some(saved) = &saved.expanded else {
            return;
        };
        let live: HashSet<&ItemPath> = snap.content.rows.iter().map(|r| &r.path).collect();
        let set: HashSet<ItemPath> = saved
            .iter()
            .filter_map(|p| ItemPath::new(p))
            .filter(|p| p.is_root() || live.contains(p))
            .collect();
        self.expanded.insert(root.to_path_buf(), set);
    }

    // Writes each restored root's expanded set into the session when it differs from the
    // stored one. The session store debounces, so a burst of clicks costs one file write.
    fn save_expanded(&mut self, cx: &mut Context<Self>) {
        let session = self.workspace.read(cx).session().clone();
        let changed: Vec<(PathBuf, Vec<String>)> = {
            let stored = session.read(cx).get();
            self.restored
                .iter()
                .filter(|root| root.to_str().is_some())
                .filter_map(|root| {
                    let mut now: Vec<String> = self
                        .expanded
                        .get(root)?
                        .iter()
                        .map(|p| p.as_str().to_owned())
                        .collect();
                    now.sort();
                    let before = stored
                        .collections
                        .get(root)
                        .and_then(|c| c.expanded.as_ref());
                    (before.map_or(&[][..], |v| &v[..]) != &now[..]).then(|| (root.clone(), now))
                })
                .collect()
        };
        if changed.is_empty() {
            return;
        }
        session.update(cx, |p, cx| {
            p.update(cx, |s| {
                for (root, now) in changed {
                    s.collections.entry(root).or_default().expanded = Some(now);
                }
            })
        });
    }

    /// The folders a collection keeps open, its own root path included.
    pub fn expanded_paths(&self, root: &Path) -> Vec<ItemPath> {
        self.expanded
            .get(root)
            .map(|set| set.iter().cloned().collect())
            .unwrap_or_default()
    }

    // Writes the kept set of `only` (or of every collection) into the same `expanded` map the
    // chevron path writes, then rebuilds. Folders come from the snapshot rows, not the built
    // nodes, so an active filter that hides some of them does not shrink Expand all.
    fn set_folders_open(
        &mut self,
        only: Option<&Path>,
        open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let roots: Vec<PathBuf> = self.nodes.iter().map(|n| n.root.clone()).collect();
        for root in roots {
            if only.is_some_and(|only| only != root.as_path()) {
                continue;
            }
            // The collection row stays open either way, so Collapse all leaves its rows visible.
            let mut set: HashSet<ItemPath> = [ItemPath::root()].into();
            if open && let Some(snapshot) = self.workspace.read(cx).snapshot(&root, cx) {
                let rows = &snapshot.content.rows;
                set.extend(
                    rows.iter()
                        .filter(|r| r.kind == crate::snapshot::RowKind::Folder)
                        .map(|r| r.path.clone()),
                );
            }
            if !open && let Some(held) = &mut self.held {
                held.close_all(&root);
            }
            self.expanded.insert(root, set);
        }
        self.rebuild(window, cx);
    }

    // The collection a keyed tree action acts on: the selected row's, as its menu entry does,
    // since a click on a row no longer makes its collection current; else the current one.
    fn action_root(&self, cx: &App) -> Option<PathBuf> {
        (self.selected(cx).map(|(root, _)| root)).or_else(|| self.workspace.read(cx).current_root())
    }

    /// Creates a folder where `new_request` would put a draft, then renames it inline.
    pub fn new_folder(&mut self, _: &NewFolder, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.action_root(cx) else {
            return;
        };
        let parent = self.selection_parent(&root, cx);
        let op = TreeOp::CreateFolder {
            parent,
            name: NEW_FOLDER_NAME.into(),
        };
        self.send_tracked(&root, op, true, None, window, cx);
    }

    /// Opens a draft in the selected row's collection, else the current one, under the selected
    /// folder or the selected request's folder, else at its root.
    pub fn new_request(&mut self, _: &NewRequest, _: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.action_root(cx) else {
            self.workspace.update(cx, |w, cx| w.new_scratch_request(cx));
            return;
        };
        let parent = self.selection_parent(&root, cx);
        self.workspace
            .update(cx, |w, cx| w.new_draft(&root, parent, cx));
    }

    /// `new_request` for a GraphQL draft.
    pub fn new_graphql_request(
        &mut self,
        _: &NewGraphqlRequest,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.new_draft_of_kind(RequestKind::Graphql, cx);
    }

    /// `new_request` for an MCP draft.
    pub fn new_mcp_request(&mut self, _: &NewMcpRequest, _: &mut Window, cx: &mut Context<Self>) {
        self.new_draft_of_kind(RequestKind::Mcp, cx);
    }

    /// `new_request` for a gRPC draft.
    pub fn new_grpc_request(&mut self, _: &NewGrpcRequest, _: &mut Window, cx: &mut Context<Self>) {
        self.new_draft_of_kind(RequestKind::Grpc, cx);
    }

    /// `new_request` for a WebSocket draft.
    pub fn new_websocket_request(
        &mut self,
        _: &NewWebsocketRequest,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.new_draft_of_kind(RequestKind::Websocket, cx);
    }

    /// `new_request` for a Socket.IO draft.
    pub fn new_socketio_request(
        &mut self,
        _: &NewSocketIoRequest,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.new_draft_of_kind(RequestKind::SocketIo, cx);
    }

    // A draft of `kind` beside the selection, or in a scratch collection when none is open.
    fn new_draft_of_kind(&mut self, kind: RequestKind, cx: &mut Context<Self>) {
        let Some(root) = self.action_root(cx) else {
            self.workspace.update(cx, |w, cx| {
                let root = w.open_scratch(cx)?;
                w.new_draft_of_kind(&root, ItemPath::root(), kind, cx)
            });
            return;
        };
        let parent = self.selection_parent(&root, cx);
        self.workspace
            .update(cx, |w, cx| w.new_draft_of_kind(&root, parent, kind, cx));
    }

    /// Sorts the items of the folder `selection_parent` names, as the menu entry does.
    pub fn sort_by_name(&mut self, _: &SortByName, _: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.action_root(cx) else {
            return;
        };
        let folder = self.selection_parent(&root, cx);
        self.send_sort(&root, folder, cx);
    }

    // The core renumbers the whole folder in one checked batch, or touches nothing.
    fn send_sort(&mut self, root: &Path, folder: ItemPath, cx: &mut Context<Self>) {
        let op = TreeOp::SortByName { folder };
        self.workspace
            .update(cx, |w, cx| w.send(root, Command::Tree(op), cx));
    }

    // The folder a new item goes in: the selected folder or the one an Empty row stands in,
    // the selected request's or example's folder, or the collection root otherwise.
    fn selection_parent(&self, root: &Path, cx: &App) -> ItemPath {
        let node = self
            .tree
            .read(cx)
            .selected_item()
            .and_then(|i| self.rows.get(&i.id));
        node.filter(|n| n.root == root)
            .and_then(|n| match n.kind {
                NodeKind::Folder | NodeKind::Empty => Some(n.path.clone()),
                NodeKind::Request | NodeKind::Example => n.path.parent(),
                _ => None,
            })
            .unwrap_or_else(ItemPath::root)
    }

    /// Folders, requests and collection rows only; any other row is ignored. Focuses an input
    /// holding the name, all selected.
    pub fn start_rename(
        &mut self,
        root: &Path,
        path: &ItemPath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(node) = self.find(root, path).cloned() {
            self.begin_rename(&node, window, cx);
        }
    }

    // Renames `node` itself, so an example row brings its own index and name rather than
    // its request's, with which it shares a path. A collection row renames its display name
    // alone, and the scratch pad keeps its own.
    fn begin_rename(&mut self, node: &Node, window: &mut Window, cx: &mut Context<Self>) {
        let renames = match node.kind {
            NodeKind::Folder | NodeKind::Request | NodeKind::Example | NodeKind::Broken => true,
            NodeKind::Collection => !self.workspace.read(cx).is_scratch(&node.root),
            _ => false,
        };
        if !renames {
            return;
        }
        // A failed file's row shows its error, so its rename starts from the file's own name.
        let old = match node.kind {
            NodeKind::Broken => broken_stem(&node.path).to_owned(),
            _ => node.name.clone(),
        };
        let input = crate::hidden_tokens::input(window, cx, |s| s.default_value(old.clone()));
        input.update(cx, |i, cx| {
            i.focus(window, cx);
            i.select_all(window, cx);
        });
        self.rename = Some(Rename {
            root: node.root.clone(),
            path: node.path.clone(),
            old,
            example: node.example,
            fresh: false,
            error: None,
            _subscription: cx.subscribe_in(&input, window, Self::rename_event),
            input,
        });
        // The rename input takes focus, so its row must be on screen: a new folder can land
        // anywhere in a tree taller than the sidebar.
        let id = node.id.clone();
        self.tree.update(cx, |t, _| {
            if let Some(ix) = t.index_of(&id) {
                t.scroll_to_item(ix, ScrollStrategy::Nearest);
            }
        });
        cx.notify();
    }

    /// The row a drag is over and the zone of it the item lands in, if it lands there.
    pub fn hover(&self) -> Option<(SharedString, DropZone)> {
        self.hover.as_ref().map(|h| (h.row.clone(), h.zone))
    }

    // The row of `n` as the drop rule sees it. The kept nodes have no children of their own, so
    // what an open folder holds is found by path.
    fn drop_row<'a>(&self, n: &'a Node) -> DropRow<'a> {
        let holds = |r: &Node| {
            r.kind != NodeKind::Empty
                && r.root == n.root
                && r.path.parent().as_ref() == Some(&n.path)
        };
        let open = match n.kind {
            NodeKind::Folder => n.expanded && self.rows.values().any(holds),
            // Only a request with examples is ever expanded.
            NodeKind::Request => n.expanded,
            _ => false,
        };
        DropRow {
            path: &n.path,
            kind: n.kind,
            orderable: n.orderable,
            open,
        }
    }

    // The move that dropping the one row `dragged` in `zone` of `target` means, asked of the
    // rows as they are now, since the tree can change during a drag.
    fn single_drop(
        &self,
        target: &Node,
        dragged: &DraggedRow,
        zone: DropZone,
    ) -> Option<DropTarget> {
        let from = self.find(&dragged.root, &dragged.path)?;
        drop_target(self.drop_row(from), self.drop_row(target), zone)
    }

    // Where what is dragged lands when it is released in `zone` of `target`, and the zone that
    // shows it; `None` where a release moves nothing, as for a row from another collection.
    fn landing(&self, target: &Node, dragged: &DraggedRow, zone: DropZone) -> Option<Hover> {
        if dragged.root != target.root {
            return None;
        }
        let to = if dragged.also.is_empty() {
            self.single_drop(target, dragged, zone)?
        } else {
            multi_drop(&dragged.items(), &target.path, target.kind)?;
            DropTarget::Inside(target.path.clone())
        };
        let zone = match to {
            DropTarget::Before(_) => DropZone::Before,
            DropTarget::After(_) => DropZone::After,
            _ => DropZone::Inside,
        };
        let row = target.id.clone();
        Some(Hover { row, zone, to })
    }

    // Moves the dragged item, or every dragged item of a set in sidebar order, to where the mark
    // on `target` showed it: `drawn` is that mark in the frame the release fell on. When the rows
    // or the pointer moved on since, that sends nothing. A drop from another collection sends
    // nothing either and says to copy instead. A set's moves are one batch with one summary.
    fn drop_on(
        &mut self,
        target: &Node,
        dragged: &DraggedRow,
        drawn: Option<&Hover>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let hover = self.hover.take();
        cx.notify();
        if dragged.root != target.root {
            window.push_toast(ui::info_toast(CROSS_COLLECTION_DROP), cx);
            return;
        }
        let Some(hover) = hover.filter(|h| h.row == target.id && drawn == Some(h)) else {
            return;
        };
        if self.landing(target, dragged, hover.zone).as_ref() != Some(&hover) {
            return;
        }
        let dir = match &hover.to {
            DropTarget::Inside(dir) | DropTarget::End(dir) => Some(dir.clone()),
            DropTarget::Before(p) | DropTarget::After(p) => p.parent(),
            _ => None,
        }
        .unwrap_or_else(ItemPath::root);
        if !dragged.also.is_empty() {
            if self.drop_set(target, dragged, cx) {
                self.keep_opened(&target.root, &dir, window, cx);
            }
            return;
        }
        let item = dragged.path.clone();
        let op = TreeOp::Move {
            item: item.clone(),
            to: hover.to,
        };
        let sent = self.send_placing(&target.root, vec![(item, op)], Step::Forward, cx);
        if !sent.is_empty() {
            self.keep_opened(&target.root, &dir, window, cx);
        }
    }

    /// The mark on the empty space, while a drag that a release there would move is over it.
    pub fn drop_space(&self) -> Option<SpaceMark> {
        self.space.clone()
    }

    // What a release of `dragged` on the empty space moves, asked of the rows as they are now,
    // and the mark that shows it.
    fn space_landing(&self, dragged: &DraggedRow, cx: &App) -> Option<(SpaceDrop, SpaceMark)> {
        let snapshot = self.workspace.read(cx).snapshot(&dragged.root, cx)?;
        let rows = &snapshot.content.rows;
        let landing = space_drop(&dragged.items(), rows)?;
        let tree = self.tree.read(cx);
        let collection = self
            .find(&dragged.root, &dragged.path)
            .map(|n| n.collection);
        let shown = |path: &ItemPath| tree.index_of(&model::node_id(collection?, path));
        // A filter can hide the row the items land after; the line then goes under the nearest
        // shown one above it, and below all that row shows.
        let under = landing.after.as_ref().and_then(|after| {
            let end = rows.iter().position(|r| r.path == *after)?;
            let mut above = rows[..=end].iter().rev().filter(|r| r.depth == 0);
            let first = above.find_map(|r| shown(&r.path))?;
            let depth = tree.entry(first)?.depth();
            let last = (first + 1..)
                .map_while(|ix| tree.entry(ix))
                .take_while(|e| e.depth() > depth)
                .last();
            Some(last.or(tree.entry(first))?.item().id.clone())
        });
        Some((landing, SpaceMark { under }))
    }

    // Moves what is dragged to the end of its own collection's top level, if that is what the
    // mark `drawn` in the frame the release fell on still means.
    fn drop_on_space(
        &mut self,
        dragged: &DraggedRow,
        drawn: Option<&SpaceMark>,
        cx: &mut Context<Self>,
    ) {
        self.hover = None;
        let marked = self.space.take().filter(|m| drawn == Some(m));
        cx.notify();
        let landing = self.space_landing(dragged, cx);
        let Some((landing, _)) = landing.filter(|(_, m)| marked.as_ref() == Some(m)) else {
            return;
        };
        let ops: Vec<_> = (landing.items.into_iter())
            .map(|item| {
                let op = TreeOp::Move {
                    item: item.clone(),
                    to: DropTarget::End(ItemPath::root()),
                };
                (item, op)
            })
            .collect();
        if ops.len() == 1 {
            self.send_placing(&dragged.root, ops, Step::Forward, cx);
        } else {
            self.send_set(&dragged.root, ops, cx);
        }
    }

    // The empty space below the last row, which takes a drop, and the line showing where one
    // lands. There is space only while every row fits, so no scroll offset is subtracted.
    fn drop_space_layer(&self, window: &Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mark = self.space.as_ref();
        let tree = self.tree.read(cx);
        let rows = (0..).take_while(|ix| tree.entry(*ix).is_some()).count();
        let line = mark.and_then(|m| tree.index_of(m.under.as_ref()?));
        // The list rounds each row to a device pixel before it stacks them.
        let row = window.pixel_snap(style::resolve(style::sidebar_row(cx), window));
        let below = |rows: usize| row * rows as f32;
        let line = line.map(|ix| {
            (div().absolute().left_0().right_0().top(below(ix + 1)))
                .child(drop_line(DROP_LINE, Side::Before, cx))
                .into_any_element()
        });
        let space = (div().id("sidebar-drop-space").test_support())
            .absolute()
            .left_0()
            .right_0()
            .bottom_0()
            .top(below(rows))
            .when(mark.is_some(), |d| d.bg(cx.theme().drop_target))
            .on_drop(cx.listener({
                let drawn = mark.cloned();
                move |this, d: &DraggedRow, _, cx| this.drop_on_space(d, drawn.as_ref(), cx)
            }))
            .into_any_element();
        std::iter::once(space).chain(line).collect()
    }

    // Returns whether any move was sent.
    fn drop_set(&mut self, target: &Node, dragged: &DraggedRow, cx: &mut Context<Self>) -> bool {
        let root = target.root.clone();
        let Some(snapshot) = self.workspace.read(cx).snapshot(&root, cx) else {
            return false;
        };
        let mut items = dragged.items();
        let order: std::collections::HashMap<ItemPath, usize> = snapshot
            .content
            .rows
            .iter()
            .enumerate()
            .map(|(i, r)| (r.path.clone(), i))
            .collect();
        items.sort_by_key(|p| order.get(p).copied().unwrap_or(usize::MAX));
        let Some(moving) = multi_drop(&items, &target.path, target.kind) else {
            return false;
        };
        let dir = if target.kind == NodeKind::Collection {
            ItemPath::root()
        } else {
            target.path.clone()
        };
        let ops = (moving.into_iter())
            .map(|item| {
                let op = TreeOp::Move {
                    item: item.clone(),
                    to: DropTarget::Inside(dir.clone()),
                };
                (item, op)
            })
            .collect();
        self.send_set(&root, ops, cx)
    }

    // Sends the moves of a dragged set as one gesture and one batch with a single summary.
    fn send_set(
        &mut self,
        root: &Path,
        ops: Vec<(ItemPath, TreeOp)>,
        cx: &mut Context<Self>,
    ) -> bool {
        let sent = self.send_placing(root, ops, Step::Forward, cx);
        if sent.is_empty() {
            return false;
        }
        let ids: Vec<u64> = sent.iter().map(|(id, _)| *id).collect();
        self.workspace.update(cx, |w, _| w.track_batch(root, &ids));
        let generation = self.generation(root, cx).unwrap_or(u64::MAX);
        (self.batches).push(Batch::new(Verb::Move, root.to_path_buf(), generation, sent));
        true
    }

    /// The collection root and item path being renamed, if any.
    pub fn renaming(&self) -> Option<(PathBuf, ItemPath)> {
        self.rename
            .as_ref()
            .map(|r| (r.root.clone(), r.path.clone()))
    }

    // The row holding the rename field. An example's is found from its request's, whose
    // collection index it shares.
    fn rename_row(&self) -> Option<SharedString> {
        let r = self.rename.as_ref()?;
        let request = self.find(&r.root, &r.path)?;
        Some(match r.example {
            Some(ix) => model::example_id(request.collection, &r.path, ix),
            None => request.id.clone(),
        })
    }

    /// Why the typed name was refused, while the rename shows it.
    pub fn rename_error(&self) -> Option<&str> {
        Some(self.rename.as_ref()?.error.as_ref()?.1.as_str())
    }

    // A sibling's clash for the typed name; an example has no siblings to clash with.
    fn name_clash(&self, r: &Rename, cx: &App) -> Option<String> {
        let name = r.input.read(cx).value().trim().to_string();
        if r.example.is_some() {
            return None;
        }
        name_clash(self.workspace.read(cx), &r.root, &r.path, &r.old, &name, cx)
    }

    /// Renames the request or folder `item` of `root` to `name` as the tree's own rename
    /// does, so Undo in sidebar takes it back; for a rename typed outside the tree.
    pub fn rename_item(
        &mut self,
        root: &Path,
        item: ItemPath,
        name: String,
        cx: &mut Context<Self>,
    ) {
        self.send_rename(root, item, name, cx);
    }

    /// Deletes the row at `path` of `root` as its menu's Delete does: into the trash with an
    /// Undo where there is one, after asking where there is not. Nothing happens without a
    /// row there whose menu offers Delete.
    pub fn delete_item(
        &mut self,
        root: &Path,
        path: &ItemPath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(node) = self.find(root, path).cloned()
            && menu_entries(node.kind).contains(&MenuEntry::Delete)
        {
            self.confirm_delete(&node, window, cx);
        }
    }

    // Sends the rename of a request or folder as an undoable gesture. A failed file's rename
    // only moves the file, which no undo step records.
    fn send_rename(&mut self, root: &Path, item: ItemPath, name: String, cx: &mut Context<Self>) {
        let broken = self.find(root, &item).map(|n| n.kind) == Some(NodeKind::Broken);
        let op = TreeOp::Rename {
            item: item.clone(),
            name,
            rename_file: true,
        };
        if broken {
            self.workspace
                .update(cx, |w, cx| w.send(root, Command::Tree(op), cx));
            return;
        }
        self.send_placing(root, vec![(item, op)], Step::Forward, cx);
    }

    // Enter and clicking away both commit a real change and end the rename; only Enter hands
    // focus back to the tree. Escape ends it through the sidebar's own action handler, since
    // the input lets an idle Escape propagate.
    fn rename_event(
        &mut self,
        _: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            // A taken name keeps the field open with its refusal, so one keystroke fixes it.
            InputEvent::PressEnter { .. } => {
                let clash = (self.rename.as_ref()).and_then(|r| self.name_clash(r, cx));
                if let Some(r) = &mut self.rename
                    && let Some(error) = clash
                {
                    r.error = Some((r.input.read(cx).value(), error));
                    cx.notify();
                    return;
                }
                if let Some(r) = self.rename.take() {
                    self.commit_rename(r, false, cx);
                }
                self.end_rename(window, cx);
            }
            // Switching to another window keeps the field focused, so the rename goes on. A
            // field left behind cannot stay open, so a taken name is dropped with a toast.
            InputEvent::Blur if window.is_window_active() => {
                if let Some(r) = self.rename.take() {
                    match self.name_clash(&r, cx) {
                        Some(error) => {
                            let outcome = if r.fresh {
                                "the folder was not created"
                            } else {
                                "the name was not changed"
                            };
                            self.discard_fresh(r, cx);
                            let message = format!("{error}, so {outcome}.");
                            window.push_toast(crate::ui::error_toast(message), cx);
                        }
                        None => self.commit_rename(r, true, cx),
                    }
                }
                cx.notify();
            }
            // A driver's Enter echoes its text into the input, which changes nothing; only
            // a real edit answers the refusal.
            InputEvent::Change => {
                if let Some(r) = &mut self.rename
                    && r.error
                        .take_if(|(refused, _)| *refused != r.input.read(cx).value())
                        .is_some()
                {
                    cx.notify();
                }
            }
            _ => {}
        }
    }

    // Sends the typed name unless it is blank or unchanged; a name core refuses shows its
    // error as any failed tree op does. On blur, a just-created folder left unnamed goes again.
    fn commit_rename(&mut self, r: Rename, blur: bool, cx: &mut Context<Self>) {
        let name = r.input.read(cx).value().trim().to_string();
        if name == r.old {
            if blur {
                self.discard_fresh(r, cx);
            }
            return;
        }
        if name.is_empty() {
            return;
        }
        let op = match r.example {
            None if r.path.is_root() => TreeOp::RenameCollection { name },
            Some(index) => TreeOp::RenameExample {
                item: r.path,
                index,
                name,
            },
            None => {
                self.send_rename(&r.root, r.path, name, cx);
                return;
            }
        };
        self.workspace
            .update(cx, |w, cx| w.send(&r.root, Command::Tree(op), cx));
    }

    // Escape cancels the rename, and with it the naming of a folder this view just created.
    fn cancel_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(r) = self.rename.take() {
            self.discard_fresh(r, cx);
        }
        self.end_rename(window, cx);
    }

    // Removes a just-created folder whose naming was dropped. Core keeps it if anything is
    // inside, and a failure shows as any failed tree op does.
    fn discard_fresh(&mut self, r: Rename, cx: &mut Context<Self>) {
        if r.fresh {
            let op = TreeOp::DeleteEmptyFolder { item: r.path };
            self.workspace
                .update(cx, |w, cx| w.send(&r.root, Command::Tree(op), cx));
        }
    }

    // Drops the rename and hands focus back to the tree it started from.
    fn end_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.rename = None;
        self.tree.update(cx, |t, cx| t.focus(window, cx));
        cx.notify();
    }

    // Keeps view state attached to items that moved, then rebuilds. The workspace notifies
    // before it emits notices, so an example delete sees the selection from before the rebuild.
    fn workspace_event(
        &mut self,
        _: &Entity<Workspace>,
        event: &WorkspaceEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Events name the instance that sent them: by the time one arrives, the root may be
        // open again as another instance whose command ids start over.
        let (root, notices, generation) = match event {
            WorkspaceEvent::Notices {
                root,
                notices,
                generation,
            } => (root, notices, *generation),
            // Every notice up to `acked` is in, so a command still tracked there never answers.
            WorkspaceEvent::Delivered {
                root,
                acked,
                generation,
            } => {
                // A delivery closes the update a hand-off was made in, so one with no Moved
                // notice, such as a delete on disk, never gives the selection back.
                self.handed_off.take_if(|(wanted, _)| wanted.0 == *root);
                self.settle_batches(root, *generation, *acked, window, cx);
                self.settle_gestures(root, *generation, *acked, cx);
                self.drop_gone(root, *generation, cx);
                return self.forget_tracked(|r, g, id| {
                    r == root.as_path() && g == *generation && id <= *acked
                });
            }
            _ => return,
        };
        self.record_batches(root, generation, notices, window, cx);
        self.record_gestures(root, generation, notices, cx);
        self.drop_lost(cx);
        // A move is reported only once it is on disk, so a closed instance's move still holds
        // for the reopened tree; its example deletes shift rows that tree no longer shows.
        let stale = self.generation(root, cx) != Some(generation);
        let mut followed = false;
        for notice in notices {
            let (from, to) = match &notice.kind {
                NoticeKind::Moved { from, to } => (from, to),
                // Only a create or clone this view sent focuses its new row, never another's.
                NoticeKind::Created(path) => {
                    let key = (root.clone(), generation, notice.command);
                    if let Some(PendingRow { rename, notice }) = self.pending.remove(&key) {
                        if let Some(notice) = notice {
                            window.push_toast(ui::info_toast(notice), cx);
                        }
                        if let Some(parent) = path.parent() {
                            self.expanded
                                .entry(root.clone())
                                .or_default()
                                .insert(parent);
                        }
                        self.pending_focus = Some(PendingFocus {
                            root: root.clone(),
                            path: path.clone(),
                            rename,
                        });
                    }
                    continue;
                }
                NoticeKind::Failed { .. } => {
                    self.pending
                        .remove(&(root.clone(), generation, notice.command));
                    continue;
                }
                NoticeKind::ExampleDeleted { item, index } => {
                    if !stale {
                        self.example_deleted(root, item, *index, window, cx);
                    }
                    continue;
                }
                _ => continue,
            };
            let moved = |at: &Path, path: &ItemPath| {
                (at == root.as_path())
                    .then(|| rebase(path, from, to))
                    .flatten()
            };
            // A neighbour still holding a selection this move explains gives it back.
            let current = self.selected(cx);
            let handed = self
                .handed_off
                .take_if(|(wanted, near)| {
                    current.as_ref() == Some(near) && moved(&wanted.0, &wanted.1).is_some()
                })
                .map(|(wanted, _)| wanted);
            let selection = self
                .moved_selection
                .take()
                .or(handed)
                .or(current)
                .or_else(|| self.lost_selection.take());
            self.moved_selection = selection.map(|(r, p)| match moved(&r, &p) {
                Some(p) => {
                    followed = true;
                    (r, p)
                }
                None => (r, p),
            });
            self.multi.rebase(root, from, to);
            for key in &mut self.lost_multi {
                if key.root == *root
                    && let Some(p) = rebase(&key.path, from, to)
                {
                    key.path = p;
                }
            }
            if let Some(r) = &mut self.rename
                && let Some(p) = moved(&r.root, &r.path)
            {
                r.path = p;
            }
            if let Some(f) = &mut self.pending_focus
                && let Some(p) = moved(&f.root, &f.path)
            {
                f.path = p;
            }
            if let Some(set) = self.expanded.get_mut(root) {
                *set = set
                    .drain()
                    .map(|p| rebase(&p, from, to).unwrap_or(p))
                    .collect();
            }
        }
        self.handed_off = None;
        // The folders above the selection's final path open once, so its row exists; a later
        // collapse sticks.
        if followed && let Some((r, path)) = &self.moved_selection {
            let set = self.expanded.entry(r.clone()).or_default();
            let mut parent = path.parent();
            while let Some(p) = parent {
                parent = p.parent();
                set.insert(p);
            }
        }
        // Keys the rebuild before this notice could not find come back when a move explains them.
        let lost = std::mem::take(&mut self.lost_multi);
        self.multi
            .admit(lost.into_iter().filter(|k| self.live_keys.contains(k)));
        self.rebuild(window, cx);
    }

    // Example ids carry their index, so a delete shifts the later examples of its request:
    // a selected one follows its example down, or falls back to the request when it was the
    // one deleted, and an inline rename at or after the index ends. The workspace notifies
    // before it emits notices, so the rebuild for the delete has run and `prior_example` holds
    // the selection from before it.
    fn example_deleted(
        &mut self,
        root: &Path,
        item: &ItemPath,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.rename.as_ref().is_some_and(|r| {
            r.root == root && r.path == *item && r.example.is_some_and(|e| e >= index)
        }) {
            self.end_rename(window, cx);
        }
        let Some((_, _, selected)) = self
            .prior_example
            .take()
            .filter(|(r, p, _)| r == root && p == item)
        else {
            return;
        };
        let Some(request) = self.find(root, item).cloned() else {
            return;
        };
        let id = match selected.cmp(&index) {
            Ordering::Less => return,
            Ordering::Equal => request.id,
            Ordering::Greater => model::example_id(request.collection, item, selected - 1),
        };
        self.select(&id, cx);
    }

    /// Runs a context menu entry on `node`. New request opens a draft. New folder and
    /// Duplicate send at once and focus the new row when its `Created` notice arrives; a new
    /// folder also renames it inline.
    fn choose(
        &mut self,
        node: &Node,
        entry: MenuEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (root, path) = (node.root.clone(), node.path.clone());
        match entry {
            MenuEntry::NewRequest => {
                self.workspace
                    .update(cx, |w, cx| w.new_draft(&root, path, cx));
            }
            MenuEntry::NewGraphqlRequest => {
                self.workspace.update(cx, |w, cx| {
                    w.new_draft_of_kind(&root, path, RequestKind::Graphql, cx)
                });
            }
            MenuEntry::NewMcpRequest => {
                self.workspace.update(cx, |w, cx| {
                    w.new_draft_of_kind(&root, path, RequestKind::Mcp, cx)
                });
            }
            MenuEntry::NewGrpcRequest => {
                self.workspace.update(cx, |w, cx| {
                    w.new_draft_of_kind(&root, path, RequestKind::Grpc, cx)
                });
            }
            MenuEntry::NewWebsocketRequest => {
                self.workspace.update(cx, |w, cx| {
                    w.new_draft_of_kind(&root, path, RequestKind::Websocket, cx)
                });
            }
            MenuEntry::NewSocketIoRequest => {
                self.workspace.update(cx, |w, cx| {
                    w.new_draft_of_kind(&root, path, RequestKind::SocketIo, cx)
                });
            }
            MenuEntry::SortByName => self.send_sort(&root, path, cx),
            MenuEntry::NewFolder => self.send_tracked(
                &root,
                TreeOp::CreateFolder {
                    parent: path,
                    name: NEW_FOLDER_NAME.into(),
                },
                true,
                None,
                window,
                cx,
            ),
            MenuEntry::CloneItem => {
                // Duplicate copies what the user sees, so once the copy exists say so when that
                // differed from disk.
                let dirty = self.duplicates_edits(&root, &path, cx);
                let notice = dirty.then_some(DUPLICATE_UNSAVED);
                let name = clone_name(&node.name);
                let op = TreeOp::Clone { item: path, name };
                self.send_tracked(&root, op, false, notice, window, cx);
            }
            MenuEntry::CopyItem => self.copy_row(node, ClipMode::Copy, cx),
            MenuEntry::CutItem => self.copy_row(node, ClipMode::Cut, cx),
            MenuEntry::PasteItem => {
                if let Some((root, folder)) = paste_target(node) {
                    self.paste(&root, folder, window, cx);
                }
            }
            MenuEntry::CopyAsCurl => {
                crate::copy_curl::copy_as_curl(&self.workspace, &root, path, window, cx)
            }
            MenuEntry::GenerateCode => {
                crate::generate_code::open_generate_code(&self.workspace, &root, path, window, cx)
            }
            MenuEntry::ConvertToGraphql | MenuEntry::ConvertToHttp => {
                let to = if entry == MenuEntry::ConvertToGraphql {
                    RequestKind::Graphql
                } else {
                    RequestKind::Http
                };
                crate::convert_kind::convert(&self.workspace, &root, path, to, window, cx);
            }
            // The popup restores focus after its click handler, so the input is focused later.
            MenuEntry::Rename => {
                let (view, node) = (cx.entity().downgrade(), node.clone());
                window.defer(cx, move |window, cx| {
                    view.update(cx, |s, cx| s.begin_rename(&node, window, cx))
                        .ok();
                });
            }
            MenuEntry::CollectionSettings => {
                cx.emit(SidebarEvent::OpenSettings { root, folder: None });
            }
            MenuEntry::Settings => {
                let folder = Some(path);
                cx.emit(SidebarEvent::OpenSettings { root, folder });
            }
            MenuEntry::RunCollection => cx.emit(SidebarEvent::Run { root, folder: None }),
            // Opened once the menu has handed focus back, so the dialog returns focus there.
            MenuEntry::CheckCollection => {
                let (workspace, fallback) = (self.workspace.clone(), self.tree_focus.clone());
                window.defer(cx, move |window, cx| {
                    crate::check_dialog::open(&workspace, &root, fallback, window, cx)
                });
            }
            MenuEntry::MockServer => self.workspace.update(cx, |w, cx| w.toggle_mock(&root, cx)),
            MenuEntry::CaptureTraffic => {
                self.workspace.update(cx, |w, cx| w.open_capture(&root, cx));
            }
            MenuEntry::RunFolder => {
                let folder = Some(path);
                cx.emit(SidebarEvent::Run { root, folder });
            }
            MenuEntry::Delete => self.confirm_delete(node, window, cx),
            MenuEntry::ExportPostman => {
                let format = ExportFormat::Postman {
                    keep_scripts: false,
                };
                crate::export::export_collection(&self.workspace, &root, format, window, cx)
            }
            MenuEntry::ExportPostmanKeepScripts => {
                let format = ExportFormat::Postman { keep_scripts: true };
                crate::export::export_collection(&self.workspace, &root, format, window, cx)
            }
            MenuEntry::ExportOpenApi => {
                let format = ExportFormat::OpenApi;
                crate::export::export_collection(&self.workspace, &root, format, window, cx)
            }
            MenuEntry::ExportHtml => {
                let format = ExportFormat::Html;
                crate::export::export_collection(&self.workspace, &root, format, window, cx)
            }
            MenuEntry::CollapseAll => self.set_folders_open(Some(&root), false, window, cx),
            MenuEntry::ExpandAll => self.set_folders_open(Some(&root), true, window, cx),
            MenuEntry::Close => {
                crate::shell::close_collection_at(&self.workspace, root, window, cx);
            }
            MenuEntry::ShowInFileManager => {
                if let Some(dir) = menu::entry_dir(node.kind, &root, &path) {
                    crate::open_external::show_in_file_manager(&dir, window, cx);
                }
            }
            MenuEntry::OpenInTerminal => {
                let Some(dir) = menu::entry_dir(node.kind, &root, &path) else {
                    return;
                };
                if let Err(message) = crate::terminal::open_in(&dir, cx) {
                    window.push_toast(crate::ui::error_toast(message), cx);
                }
            }
            MenuEntry::OpenWithSystemApp => {
                let file = menu::entry_path(&root, &path);
                if !crate::open_external::open_path(&file, cx) {
                    let message = "No app opened this file. Try Show in file manager instead.";
                    window.push_toast(crate::ui::error_toast(message), cx);
                }
            }
            MenuEntry::CopyPath => {
                let text = menu::entry_path(&root, &path).display().to_string();
                crate::response_pane::copy_with_toast(text, "Copied the path", window, cx);
            }
            MenuEntry::CopyRelativePath => {
                if let Some(text) = menu::entry_relative_path(&path) {
                    let toast = "Copied the relative path";
                    crate::response_pane::copy_with_toast(text, toast, window, cx);
                }
            }
            MenuEntry::InitGitRepository => {
                crate::git_init::init_repository(&self.workspace, root, window, cx);
            }
            MenuEntry::ShowChanges => {
                let file = PathBuf::from(git_status::item_file(&path, false));
                crate::changes_dialog::open_changes(&self.workspace, &root, Some(file), window, cx);
            }
            MenuEntry::SaveDraft => cx.emit(SidebarEvent::SaveDraft { root, path }),
            MenuEntry::CloseDraft => cx.emit(SidebarEvent::CloseDraft { root, path }),
        }
    }

    // A command whose answer can never arrive must not wait for one: it would only hold
    // memory, since a later command of another instance never shares its key.
    fn forget_tracked(&mut self, gone: impl Fn(&Path, u64, u64) -> bool) {
        self.pending.retain(|(r, g, id), _| !gone(r, *g, *id));
        self.cuts.retain(|(r, g, id), _| !gone(r, *g, *id));
        self.moves.retain(|(r, g, id), _| !gone(r, *g, *id));
    }

    // A closed collection's model is gone with every answer it still owed, even when the same
    // root opened again as a new instance. A cut goes with it: it may only move items from the
    // instance it was taken from.
    fn forget_closed(&mut self, cx: &App) {
        let cut = self
            .clipboard
            .as_ref()
            .filter(|c| c.mode == paste::ClipMode::Cut);
        let idle = self.pending.is_empty() && self.cuts.is_empty() && self.moves.is_empty();
        let steps = self.history.is_empty() && self.redo.is_empty() && self.gestures.is_empty();
        if idle && cut.is_none() && self.batches.is_empty() && steps {
            return;
        }
        let open: HashSet<(PathBuf, u64)> = (self.workspace.read(cx).collections().iter())
            .map(|c| (c.root().to_path_buf(), c.generation()))
            .collect();
        if cut.is_some_and(|c| !open.contains(&(c.root.clone(), c.generation))) {
            self.clipboard = None;
        }
        // Nor can it send the notices its batches wait for.
        (self.batches).retain(|b| open.contains(&(b.root().to_path_buf(), b.generation())));
        // A closed instance took its trash tickets with it, so there is nothing to forget.
        self.retain_open_steps(cx);
        (self.gestures).retain(|g| open.contains(&g.instance()));
        self.forget_tracked(|r, g, _| !open.contains(&(r.to_path_buf(), g)));
    }

    // The open generation of the collection at `root`, if it is open.
    fn generation(&self, root: &Path, cx: &App) -> Option<u64> {
        (self.workspace.read(cx).collections().iter())
            .find(|c| c.root() == root)
            .map(|c| c.generation())
    }

    // Drops the undo steps this instance's permanent deletes ended, all in one walk.
    fn drop_gone(&mut self, root: &Path, generation: u64, cx: &mut Context<Self>) {
        let deleted: Vec<_> = (self.gone)
            .extract_if(.., |((r, g, _), _)| r == root && *g == generation)
            .map(|((_, _, command), item)| (command, item))
            .collect();
        if !deleted.is_empty() {
            self.drop_gone_steps(root, generation, deleted, cx);
        }
    }

    // Clears an active filter first: a new row it hid would keep its focus and rename
    // pending until the filter was cleared, then take focus unasked. `notice` shows only once
    // the op succeeds.
    fn send_tracked(
        &mut self,
        root: &Path,
        op: TreeOp,
        rename: bool,
        notice: Option<&'static str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = self
            .workspace
            .update(cx, |w, cx| w.send(root, Command::Tree(op), cx));
        let (Some(id), Some(generation)) = (id, self.generation(root, cx)) else {
            return;
        };
        let row = PendingRow { rename, notice };
        self.pending
            .insert((root.to_path_buf(), generation, id), row);
        if !self.filter_text.trim().is_empty() {
            self.filter.update(cx, |i, cx| i.set_value("", window, cx));
            self.filter_text.clear();
            self.rebuild(window, cx);
        }
    }

    // Feeds the notices to every batch of `root`, then toasts the summary of each finished one.
    fn record_batches(
        &mut self,
        root: &Path,
        generation: u64,
        notices: &[crate::command::Notice],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.finish_cuts(root, generation, notices, window, cx);
        self.record_outside_trash(root, generation, notices, window, cx);
        if self.batches.is_empty() {
            return;
        }
        // Only the instance open now has a snapshot to settle against, and only its own
        // batches may be settled by it.
        let current = self.generation(root, cx) == Some(generation);
        let acked = (self.workspace.read(cx).snapshot(root, cx))
            .filter(|_| current)
            .map(|s| s.acked);
        for batch in &mut self.batches {
            for notice in notices {
                batch.record(root, generation, notice);
            }
            if let Some(acked) = acked
                && batch.root() == root
                && batch.generation() == generation
            {
                batch.settle(acked);
            }
        }
        self.finish_batches(window, cx);
    }

    // Moves that keep their paths answer with no notice, so a batch of them ends here, once
    // every command up to `acked` is answered.
    fn settle_batches(
        &mut self,
        root: &Path,
        generation: u64,
        acked: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ours = |b: &&mut Batch| b.root() == root && b.generation() == generation;
        for batch in self.batches.iter_mut().filter(ours) {
            batch.settle(acked);
        }
        self.finish_batches(window, cx);
    }

    fn finish_batches(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (mut done, open): (Vec<_>, Vec<_>) = std::mem::take(&mut self.batches)
            .into_iter()
            .partition(Batch::is_finished);
        self.batches = open;
        for batch in &done {
            self.settle_undo(batch);
        }
        // First, so an item the question is about is not reported as a failure too.
        for batch in &mut done {
            self.offer_for_good(batch, window, cx);
        }
        for notice in done.iter().filter_map(Batch::unsaved_notice) {
            window.push_toast(ui::info_toast(notice), cx);
        }
        for notice in done.iter().filter_map(Batch::restored_message) {
            window.push_toast(ui::info_toast(notice), cx);
        }
        for batch in &done {
            self.note_restored(batch);
            let key = |command| (batch.root().to_path_buf(), batch.generation(), command);
            (self.gone).extend(
                batch
                    .deleted()
                    .into_iter()
                    .map(|(id, item)| (key(id), item)),
            );
        }
        for batch in &done {
            self.show_summary(batch, window, cx);
        }
        for batch in done.iter().filter(|b| !b.tickets().is_empty()) {
            let (root, generation) = (batch.root().to_path_buf(), batch.generation());
            if batch.undo_owed() {
                // Undone at once, so it takes no older step's place under the cap.
                let entry = self.new_entry(root, generation, batch.trashed());
                self.history.push(TreeStep::Delete(entry));
                self.restore_step(self.history.len() - 1, false, window, cx);
                continue;
            }
            let entry = self.push_delete(root.clone(), generation, batch.trashed(), cx);
            let undo = self.undo_action(entry, &root, generation, cx);
            crate::undo_toast::show_delete_toast(batch.trashed_message(), entry, undo, window, cx);
        }
    }

    // Tells what a batch could not do. A restore whose step is still in the history, as something
    // was in its way, offers a new Undo of that step: the button of its delete may be spent.
    fn show_summary(&self, batch: &Batch, window: &mut Window, cx: &mut Context<Self>) {
        let Some((kind, text)) = batch.summary() else {
            return;
        };
        let kept = batch.undoes().map(|(id, _)| id).filter(|id| {
            let ours = |s: &TreeStep| matches!(s, TreeStep::Delete(d) if d.id == *id);
            self.history.iter().any(ours)
        });
        let Some(entry) = kept else {
            window.push_toast(ui::kind_toast(kind, text), cx);
            return;
        };
        let undo = self.undo_action(entry, batch.root(), batch.generation(), cx);
        crate::undo_toast::show_refused_toast(kind, text, entry, undo, window, cx);
    }

    // A removal into the trash the sidebar did not send, such as a spec update's, is undone as
    // a delete is: one entry and Undo toast for each command's items.
    fn record_outside_trash(
        &mut self,
        root: &Path,
        generation: u64,
        notices: &[crate::command::Notice],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut by_command: Vec<(u64, Vec<(u64, ItemPath)>)> = Vec::new();
        for notice in notices {
            let NoticeKind::Trashed { item, ticket } = &notice.kind else {
                continue;
            };
            let ours = |b: &Batch| b.tracks(root, generation, notice.command);
            if self.batches.iter().any(ours) {
                continue;
            }
            let entry = (*ticket, item.clone());
            match by_command.iter_mut().find(|(id, _)| *id == notice.command) {
                Some((_, trashed)) => trashed.push(entry),
                None => by_command.push((notice.command, vec![entry])),
            }
        }
        for (_, trashed) in by_command {
            let message = batch::removed_message(&trashed);
            let entry = self.push_delete(root.to_path_buf(), generation, trashed, cx);
            let undo = self.undo_action(entry, root, generation, cx);
            crate::undo_toast::show_delete_toast(message, entry, undo, window, cx);
        }
    }

    // The Undo of the history entry `entry`, offered while the history holds it, no restore of it
    // is on its way and the instance `generation` of `root` is open.
    fn undo_action(
        &self,
        entry: u64,
        root: &Path,
        generation: u64,
        cx: &mut Context<Self>,
    ) -> crate::notice_log::NoticeAction {
        let (sidebar, held) = (cx.weak_entity(), cx.weak_entity());
        crate::undo_toast::undo_action(move |window, cx, _| {
            sidebar
                .update(cx, |s, cx| s.undo_entry(entry, window, cx))
                .ok();
        })
        .for_collection(&self.workspace, root, Some(generation), cx)
        .applies_while(move |cx| {
            let ours = |s: &TreeStep| matches!(s, TreeStep::Delete(d) if d.id == entry);
            held.upgrade().is_some_and(|s| {
                let mut steps = s.read(cx).history.iter();
                steps.any(|s| ours(s) && !s.is_restoring())
            })
        })
    }

    // Keeps a finished delete undoable, as the newest tree action.
    fn push_delete(
        &mut self,
        root: PathBuf,
        generation: u64,
        trashed: Vec<(u64, ItemPath)>,
        cx: &mut Context<Self>,
    ) -> u64 {
        let entry = self.new_entry(root, generation, trashed);
        let id = entry.id;
        self.push_history(TreeStep::Delete(entry), cx);
        id
    }

    fn new_entry(
        &mut self,
        root: PathBuf,
        generation: u64,
        trashed: Vec<(u64, ItemPath)>,
    ) -> UndoEntry {
        self.next_delete += 1;
        UndoEntry {
            id: self.next_delete,
            root,
            generation,
            trashed,
            state: UndoState::Ready,
        }
    }

    // The toast's Undo: restores its own entry; one already undone or evicted is gone.
    fn undo_entry(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let ours = |s: &TreeStep| matches!(s, TreeStep::Delete(d) if d.id == id);
        if let Some(ix) = self.history.iter().position(ours) {
            self.restore_step(ix, true, window, cx);
        }
    }

    /// Ctrl+Z outside any editor or input undoes the newest tree action; with none left the
    /// key does nothing, so it never edits the open request behind the tree. A delete still
    /// landing is the newest and has no undo ticket yet, so the key claims that delete, undone
    /// the moment it lands; a move, rename or permanent delete still landing holds the key
    /// until it is in, and a restore on its way holds it for the steps of its own collection. A
    /// delete that has to wait for its place is passed over, with the older steps it depends on.
    pub fn undo_delete(&mut self, _: &UndoDelete, window: &mut Window, cx: &mut Context<Self>) {
        self.drop_lost(cx);
        match batch::claim_undo(&mut self.batches) {
            UndoClaim::Newest if self.gestures.is_empty() => self.undo_newest(window, cx),
            _ => {}
        }
    }

    // Undoes the step `next_undo` picks.
    fn undo_newest(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.next_undo() else {
            return;
        };
        // The answer to a restore on its way decides which step of its collection is next. A
        // claimed delete still landing is restored first too where this step could take its
        // place: by a move or rename, or by a delete of the same path.
        let step = &self.history[ix];
        let (instance, paths) = (step.instance(), step.paths());
        let placed = matches!(step, TreeStep::Placed { .. });
        let holds = |b: &Batch| {
            let shares = || b.paths().any(|p| paths.iter().any(|q| history::meet(p, q)));
            (b.undoes().is_some() || b.undo_owed() && (placed || shares()))
                && (b.root(), b.generation()) == instance
        };
        if self.batches.iter().any(holds) {
            return;
        }
        if let TreeStep::Delete(_) = &self.history[ix] {
            self.restore_step(ix, false, window, cx);
        } else if let TreeStep::Placed {
            root,
            generation,
            items,
        } = self.history.remove(ix)
        {
            let done = history::commands(&items);
            self.put_back(&root, generation, items, Step::Undo, window, cx);
            self.forget_records(&root, generation, done, cx);
        }
    }

    // The top-level members of an active set, in sidebar order, for the rows' drag payloads.
    fn drag_set(&self, cx: &App) -> Option<std::rc::Rc<DragSet>> {
        let root = self.multi.keys().first().map(|k| k.root.clone())?;
        if !self.multi.is_active() {
            return None;
        }
        let snapshot = self.workspace.read(cx).snapshot(&root, cx)?;
        let items: Vec<ItemPath> = self
            .multi
            .normalised(&row_keys(&root, &snapshot.content.rows))
            .into_iter()
            .map(|k| k.path)
            .collect();
        let members = self.multi.keys().iter().map(|k| k.path.clone()).collect();
        Some(std::rc::Rc::new(DragSet {
            root,
            items,
            members,
        }))
    }

    // The top-level items a bulk verb would act on, by kind.
    fn bulk_tally(&self, cx: &App) -> Tally {
        let Some(root) = self.multi.keys().first().map(|k| k.root.clone()) else {
            return Tally::default();
        };
        self.workspace
            .read(cx)
            .snapshot(&root, cx)
            .map_or(Tally::default(), |snap| {
                let rows = &snap.content.rows;
                multi::tally(rows, &self.multi.normalised(&row_keys(&root, rows)))
            })
    }

    // Asks once for the whole selection, then deletes its top-level members in tree order.
    fn confirm_delete_set(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.multi.keys().first().map(|k| k.root.clone()) else {
            return;
        };
        let Some(snapshot) = self.workspace.read(cx).snapshot(&root, cx) else {
            return;
        };
        let keys = self
            .multi
            .normalised(&row_keys(&root, &snapshot.content.rows));
        if keys.is_empty() {
            return;
        }
        let rows = &snapshot.content.rows;
        let items = multi::tally(rows, &keys);
        let unpicked = self.multi.unpicked(rows);
        let unpicked_rows = multi::tally_rows(unpicked.iter().copied());
        let paths: Vec<ItemPath> = keys.into_iter().map(|k| k.path).collect();
        let dirty = self.loses_edits(&root, &paths, cx);
        let trash = self.workspace.read(cx).trash_available();
        // The trash makes a prompt needless unless unsaved edits, or rows nobody selected inside
        // a selected folder, would go with the items.
        if trash && !dirty && unpicked.is_empty() {
            self.clear_redo(cx);
            self.send_deletes(&root, paths, true, window, cx);
            return;
        }
        let ask = if trash {
            bulk_delete_ask(items, unpicked_rows, dirty)
        } else {
            permanent_delete_ask(items, unpicked_rows, dirty)
        };
        let answer = crate::confirm::ask(ask, window, cx);
        cx.spawn_in(window, async move |this, cx| {
            if answer.recv().await == Ok(1) {
                this.update_in(cx, |s, window, cx| {
                    s.clear_redo(cx);
                    s.send_deletes(&root, paths, trash, window, cx)
                })
                .ok();
            }
        })
        .detach();
    }

    // Whether a copy of `item` holds edits its files don't, whatever the filter shows. Never saved
    // requests and edits held back from a changed file are left out of a copy.
    fn duplicates_edits(&self, root: &Path, item: &ItemPath, cx: &App) -> bool {
        (self.workspace.read(cx).snapshot(root, cx)).is_some_and(|snapshot| {
            let mut rows = snapshot.content.rows.iter();
            rows.any(|r| r.dirty && crate::stale::is_within(&r.path, item))
        })
    }

    // Sends one delete per item and tracks them as a batch, so the sidebar reports them once:
    // into the trash with an Undo toast, or permanently.
    fn send_deletes(
        &mut self,
        root: &Path,
        items: Vec<ItemPath>,
        trash: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Whatever started it, a delete Ctrl+Z can undo leaves the keyboard on the tree, where
        // that key undoes it; an editor's Ctrl+Z stays its own once focus goes back there.
        if trash && self.drawn {
            self.tree.update(cx, |t, cx| t.focus(window, cx));
        }
        let sent: Vec<(u64, ItemPath)> = self.workspace.update(cx, |w, cx| {
            items
                .into_iter()
                .filter_map(|item| {
                    let op = if trash {
                        TreeOp::Trash { item: item.clone() }
                    } else {
                        TreeOp::Delete { item: item.clone() }
                    };
                    Some((w.send(root, Command::Tree(op), cx)?, item))
                })
                .collect()
        });
        let ids: Vec<u64> = sent.iter().map(|(id, _)| *id).collect();
        self.workspace.update(cx, |w, _| w.track_batch(root, &ids));
        let generation = self.generation(root, cx).unwrap_or(u64::MAX);
        let batch = Batch::new(Verb::Delete, root.to_path_buf(), generation, sent);
        (self.batches).push(if trash { batch.into_trash() } else { batch });
    }

    /// Whether no rows are listed and no filter hides any, so the header has nothing to act on.
    pub fn idle(&self) -> bool {
        self.nodes.is_empty() && self.filter_text.trim().is_empty()
    }

    /// Tells the sidebar whether the shell draws it now. Hidden, it hears nothing of a drag, so
    /// hiding it cancels one of its rows.
    pub fn set_drawn(&mut self, drawn: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.drawn = drawn;
        if !drawn {
            // A menu removed while open never announces its close.
            if self.top_menu_open.take()
                && let Some((_, stand_in)) = &self.menu_host
            {
                stand_in.freeze(false);
            }
            self.cancel_drag(window, cx);
        }
    }

    // Deletes only on the first answer, "Delete". With a trash and nothing unsaved a request or
    // folder goes there at once, with an Undo toast in place of the prompt.
    fn confirm_delete(&mut self, node: &Node, window: &mut Window, cx: &mut Context<Self>) {
        let (root, item, example) = (node.root.clone(), node.path.clone(), node.example);
        let folder = node.kind == NodeKind::Folder;
        let trash = example.is_none() && self.workspace.read(cx).trash_available();
        let dirty = example.is_none() && self.loses_edits(&root, std::slice::from_ref(&item), cx);
        if trash && !dirty {
            self.clear_redo(cx);
            self.send_deletes(&root, vec![item], true, window, cx);
            return;
        }
        let ask = match example {
            Some(_) => crate::confirm::delete_ask(format!("Delete \"{}\"?", node.name), None),
            None if node.kind == NodeKind::Broken => {
                single_delete_ask(node.path.file_name(), false, !trash, dirty)
            }
            None => single_delete_ask(&node.name, folder, !trash, dirty),
        };
        let answer = crate::confirm::ask(ask, window, cx);
        cx.spawn_in(window, async move |this, cx| {
            if answer.recv().await == Ok(1) {
                this.update_in(cx, |s, window, cx| match example {
                    Some(index) => s.workspace.update(cx, |w, cx| {
                        w.delete_example(&root, item, index, cx);
                    }),
                    None if trash => {
                        s.clear_redo(cx);
                        s.send_deletes(&root, vec![item], true, window, cx);
                    }
                    None => {
                        s.workspace.update(cx, |w, cx| {
                            w.send(&root, Command::Tree(TreeOp::Delete { item }), cx);
                        });
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    // Example rows share their request's path and the Unsaved group the collection's, so a
    // lookup by path never returns one.
    fn find(&self, root: &Path, path: &ItemPath) -> Option<&Node> {
        self.rows.values().find(|n| {
            !matches!(
                n.kind,
                NodeKind::Invalid | NodeKind::Example | NodeKind::UnsavedGroup | NodeKind::Empty
            ) && n.root == root
                && n.path == *path
        })
    }

    // Rebuilds the nodes from the newest snapshots; the tree's items are replaced only on a
    // real change. That clears the tree's selection, so the wanted selection (a moved one
    // first, else the tree's, else one an earlier rebuild lost) is found again by path.
    fn rebuild(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let workspace = self.workspace.read(cx);
        let open: Vec<(PathBuf, Option<Arc<CollectionSnapshot>>)> = workspace
            .listed_collections(cx)
            .iter()
            .map(|c| (c.root().to_path_buf(), workspace.snapshot(c.root(), cx)))
            .collect();
        for (root, _) in &open {
            self.expanded
                .entry(root.clone())
                .or_insert_with(|| [ItemPath::root()].into());
        }
        for (root, snap) in &open {
            if let Some(snap) = snap {
                self.restore_expanded(root, snap, cx);
            }
        }
        // Follow the active tab's row only when another tab becomes active, so a later click
        // elsewhere stays. Keyed by tab, since a rename moves the tab before its notice arrives.
        // Its folders open before the build so its row exists to select.
        let follow = workspace
            .tabs()
            .active()
            .and_then(|tab| Some((tab.id, tab.root.clone(), tab_row(&tab.kind)?)));
        let active_item = follow
            .as_ref()
            .map(|(_, root, item)| (root.clone(), item.clone()));
        let any_active = workspace.tabs().active().is_some();
        if follow.is_none() {
            self.followed = None;
        }
        let follow = follow.filter(|(id, _, _)| self.followed != Some(*id));
        if let Some((_, root, item)) = &follow {
            let set = self.expanded.entry(root.clone()).or_default();
            let mut parent = item.parent();
            while let Some(p) = parent {
                parent = p.parent();
                set.insert(p);
            }
        }
        let names: Vec<String> = open
            .iter()
            .map(|(root, snap)| collection_name(root, snap.as_deref()))
            .collect();
        let inputs: Vec<(&Path, &str, Option<&Content>)> = open
            .iter()
            .zip(&names)
            .map(|((root, snap), name)| {
                (
                    root.as_path(),
                    name.as_str(),
                    snap.as_ref().map(|s| &s.content),
                )
            })
            .collect();
        // Draft rows mirror the open draft tabs in tab order and are never cached, so a row
        // lives exactly as long as its tab.
        let drafts: Vec<OpenDraft> = workspace
            .tabs()
            .entries()
            .iter()
            .filter_map(|tab| {
                let path = tab.item().filter(|p| p.is_draft())?;
                // A view the snapshot has not delivered yet still gets its row, named like its
                // tab, so the group does not wait for a later rebuild.
                let view = workspace.request(&tab.root, path, cx);
                Some(OpenDraft {
                    root: tab.root.clone(),
                    path: path.clone(),
                    name: view
                        .as_ref()
                        .map_or_else(|| path.file_name().to_owned(), |v| v.name.clone()),
                    method: view.as_ref().map(|v| v.method.clone()).unwrap_or_default(),
                    dirty: (workspace.snapshot(&tab.root, cx))
                        .is_some_and(|s| s.is_unsaved(&Target::Request(path.clone()))),
                })
            })
            .collect();
        let mut nodes = model::build(
            &inputs,
            &drafts,
            &self.shown_expanded(),
            &self.filter_text,
            open.iter()
                .map(|(root, _)| root.as_path())
                .find(|root| workspace.is_scratch(root)),
        );
        for node in &mut nodes {
            if let Some(snapshot) = &open[node.collection].1 {
                mark_waiting(node, snapshot);
            }
        }
        // Computed before any early-out so a closed root empties the set.
        self.live_keys = open
            .iter()
            .filter_map(|(root, snap)| Some(row_keys(root, &snap.as_ref()?.content.rows)))
            .flatten()
            .collect();
        let dropped = self.multi.retain(|k| self.live_keys.contains(k));
        self.lost_multi.extend(dropped);
        self.git = Rc::new(
            open.iter()
                .filter_map(|(root, _)| Some((root.clone(), workspace.git_changes(root)?)))
                .collect(),
        );
        self.rollup = Rc::new(rolled_up(&nodes, &self.git));
        // A busy marker can change with the nodes unchanged, so the view always redraws.
        cx.notify();
        self.save_expanded(cx);
        let current = self.selected(cx);
        // An example row shares its request's path, so it is restored by its tree id.
        let example = self
            .selected_node(cx)
            .filter(|n| n.kind == NodeKind::Example)
            .map(|n| n.id.clone());
        if current.is_some() {
            self.lost_selection = None;
        }
        // The workspace notifies, the sidebar rebuilds one or more times, then the Moved batch
        // arrives; a hand-off lasts while its neighbour stays selected, until that batch ends.
        self.handed_off
            .take_if(|(_, near)| current.as_ref() != Some(near));
        // A selection hidden in a folder that only a drag holds open stays lost: it would go to
        // a neighbour, and scroll there, when the folder closes again.
        let hidden = |(root, path): &mut (PathBuf, ItemPath)| {
            !(self.held.as_ref()).is_some_and(|h| h.shows(root, path))
        };
        let wanted = self
            .moved_selection
            .take()
            .or(current.clone())
            .or_else(|| self.lost_selection.take_if(hidden));
        let changed = nodes != self.nodes;
        // Where the selection sat before the items change, so a removed row hands it on.
        let old_ix = self.tree.read(cx).selected_index();
        if changed {
            self.prior_example = self
                .selected_node(cx)
                .and_then(|n| Some((n.root.clone(), n.path.clone(), n.example?)));
            let mut rows = HashMap::new();
            index(&nodes, &mut rows);
            let items = model::to_tree_items(&nodes);
            self.tree.update(cx, |t, cx| t.set_items(items, cx));
            self.nodes = nodes;
            self.rows = Rc::new(rows);
        }
        if let Some((root, path)) = wanted
            && (changed || current.as_ref() != Some(&(root.clone(), path.clone())))
        {
            let kept = example.filter(|id| {
                self.rows
                    .get(id)
                    .is_some_and(|n| n.root == root && n.path == path)
            });
            let closed_draft = any_active
                && path.is_draft()
                && !drafts.iter().any(|d| d.root == root && d.path == path);
            match kept.or_else(|| self.find(&root, &path).map(|n| n.id.clone())) {
                Some(id) => self.select(&id, cx),
                // A closed draft's row never returns: the selection goes to the active tab's
                // row, or clears when that tab has none, rather than to an unrelated neighbour.
                // With no tab left the neighbour keeps the keyboard's place in the tree.
                None if closed_draft => {
                    let id = (active_item.as_ref())
                        .and_then(|(r, item)| self.find(r, item))
                        .map(|n| n.id.clone());
                    self.tree.update(cx, |t, cx| {
                        let ix = id.and_then(|id| t.index_of(&id));
                        t.set_selected_index(ix, cx);
                        if let Some(ix) = ix {
                            t.scroll_to_item(ix, ScrollStrategy::Nearest);
                        }
                    });
                }
                // A row the filter hides, or whose snapshot is not loaded, comes back later;
                // one that is gone hands the selection to its nearest surviving row, unless a
                // multi-selection survives, which a single selection would clear.
                None => {
                    let loaded = open.iter().any(|(r, snap)| *r == root && snap.is_some());
                    let near = old_ix
                        .filter(|_| loaded && self.filter_text.trim().is_empty())
                        .filter(|_| self.multi.is_empty())
                        .and_then(|ix| self.nearest(ix, &root, &path, cx));
                    match near {
                        Some(ix) => {
                            self.tree.update(cx, |t, cx| {
                                t.set_selected_index(Some(ix), cx);
                                t.scroll_to_item(ix, ScrollStrategy::Nearest);
                            });
                            self.handed_off = self.selected(cx).map(|near| ((root, path), near));
                        }
                        None => self.lost_selection = Some((root, path)),
                    }
                }
            }
        }
        // A row the filter hides, or a snapshot not loaded yet, leaves the follow for a later
        // rebuild. Selecting and scrolling never move focus.
        let revealed = self.revealed.take();
        if let Some((tab, root, item)) = follow
            && let Some(id) = self.find(&root, &item).map(|n| n.id.clone())
        {
            self.select(&id, cx);
            // Following a just revealed collection's tab keeps its root at the top, as revealed.
            let (target, strategy) = match revealed.filter(|r| *r == root) {
                Some(_) => (
                    self.find(&root, &ItemPath::root()).map(|n| n.id.clone()),
                    ScrollStrategy::Top,
                ),
                None => (Some(id), ScrollStrategy::Nearest),
            };
            self.tree.update(cx, |t, _| {
                if let Some(ix) = target.and_then(|id| t.index_of(&id)) {
                    t.scroll_to_item(ix, strategy);
                }
            });
            self.lost_selection = None;
            self.followed = Some(tab);
        }
        self.apply_pending_focus(window, cx);
    }

    // The row that takes a removed row's place: its old index clamped to the rows left, or
    // the row above when only that one shares the removed row's parent.
    fn nearest(&self, old: usize, root: &Path, path: &ItemPath, cx: &App) -> Option<usize> {
        let tree = self.tree.read(cx);
        let len = (0..).take_while(|&ix| tree.entry(ix).is_some()).count();
        let at = old.min(len.checked_sub(1)?);
        // An Empty row stands where the folder's last row was: the row after it, or the
        // folder itself at the end, takes the place instead.
        let empty = |ix: usize| {
            let id = &tree.entry(ix)?.item().id;
            Some(self.rows.get(id)?.kind == NodeKind::Empty)
        };
        let at = match empty(at) {
            Some(true) if at + 1 < len => at + 1,
            Some(true) => at - 1,
            _ => at,
        };
        let parent = |ix: usize| {
            let node = self.rows.get(&tree.entry(ix)?.item().id)?;
            Some((node.root.clone(), node.path.parent()))
        };
        let want = Some((root.to_path_buf(), path.parent()));
        if at > 0 && parent(at) != want && parent(at - 1) == want {
            Some(at - 1)
        } else {
            Some(at)
        }
    }

    fn select(&mut self, id: &SharedString, cx: &mut Context<Self>) {
        self.tree.update(cx, |t, cx| {
            let ix = t.index_of(id);
            t.set_selected_index(ix, cx);
        });
    }

    // Selects, and maybe renames, the pending row once it exists; until then it stays pending.
    fn apply_pending_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(f) = &self.pending_focus else {
            return;
        };
        let Some((id, kind)) = self.find(&f.root, &f.path).map(|n| (n.id.clone(), n.kind)) else {
            return;
        };
        let Some(f) = self.pending_focus.take() else {
            return;
        };
        self.select(&id, cx);
        // A new request row opens the way a single click does, so the editor shows the row the
        // selection marks.
        if kind == NodeKind::Request {
            cx.emit(SidebarEvent::OpenItem {
                root: f.root.clone(),
                path: f.path.clone(),
                permanent: false,
                focus_url: false,
            });
        }
        // Only a new folder renames on arrival, so its rename is a fresh one.
        if f.rename {
            self.start_rename(&f.root, &f.path, window, cx);
            if let Some(r) = &mut self.rename
                && r.root == f.root
                && r.path == f.path
            {
                r.fresh = true;
            }
        }
    }

    // Every filter edit rebuilds with its text; a repeated `Change` rebuilds to the same nodes.
    fn filter_event(
        &mut self,
        input: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Change => {
                self.filter_text = input.read(cx).value().to_string();
                self.rebuild(window, cx);
            }
            InputEvent::PressEnter {
                secondary: false, ..
            } => self.open_first_match(window, cx),
            _ => {}
        }
    }

    // Keeps the first visible request open, then hands the keyboard to the tree with that
    // row selected so the arrows continue from the match.
    fn open_first_match(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tree = self.tree.read(cx);
        let first = (0..)
            .map_while(|ix| tree.entry(ix))
            .filter_map(|e| self.rows.get(&e.item().id))
            .find(|n| n.kind == NodeKind::Request);
        let Some(n) = first else {
            return;
        };
        let (id, root, path) = (n.id.clone(), n.root.clone(), n.path.clone());
        self.select(&id, cx);
        self.tree.update(cx, |t, cx| t.focus(window, cx));
        cx.emit(SidebarEvent::OpenItem {
            root,
            path,
            permanent: true,
            focus_url: false,
        });
    }

    // The selected row by tree id, so an example row is itself and not its request.
    fn selected_node(&self, cx: &App) -> Option<&Node> {
        let node = self.rows.get(&self.tree.read(cx).selected_item()?.id)?;
        (!matches!(
            node.kind,
            NodeKind::Invalid | NodeKind::UnsavedGroup | NodeKind::Empty
        ))
        .then_some(node)
    }

    // The selected row when it is not being renamed; a rename's input sits inside the tree,
    // so its keys must pass through to the text.
    fn selected_row(&self, cx: &App) -> Option<&Node> {
        if self.rename.is_some() {
            return None;
        }
        self.rows.get(&self.tree.read(cx).selected_item()?.id)
    }

    // Enter does what a double click does: keeps a request, toggles a folder or collection.
    // A kept request also takes the keyboard to its URL; Space previews and stays in the tree.
    fn open_selected(&mut self, _: &OpenSelected, window: &mut Window, cx: &mut Context<Self>) {
        if self.multi.is_active() {
            return;
        }
        let Some(n) = self.selected_row(cx) else {
            return cx.propagate();
        };
        match n.kind {
            NodeKind::Request => {
                let event = SidebarEvent::OpenItem {
                    root: n.root.clone(),
                    path: n.path.clone(),
                    permanent: true,
                    focus_url: true,
                };
                cx.emit(event);
            }
            NodeKind::Opaque => match n.unsupported {
                Some(kind) => show_unsupported(kind, window, cx),
                None => cx.propagate(),
            },
            NodeKind::Broken | NodeKind::BrokenFile => {
                let event = SidebarEvent::OpenBroken {
                    root: n.root.clone(),
                    path: n.path.clone(),
                    permanent: true,
                };
                cx.emit(event);
            }
            NodeKind::Folder | NodeKind::Collection if !self.filter_text.trim().is_empty() => {
                let (root, path) = (n.root.clone(), n.path.clone());
                self.reveal_folder(root, path, window, cx);
            }
            NodeKind::Folder | NodeKind::Collection => {
                let id = n.id.clone();
                self.toggle_folder(&id, window, cx);
            }
            _ => cx.propagate(),
        }
    }

    /// Selects a collection's root row and scrolls it to the top of the list, or as near as
    /// the list allows, clearing a filter that hides it first. Focus does not move.
    pub fn reveal_root(&mut self, root: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let top = ItemPath::root();
        if self.find(root, &top).is_none() && !self.filter_text.trim().is_empty() {
            self.filter.update(cx, |i, cx| i.set_value("", window, cx));
            self.filter_text.clear();
            self.rebuild(window, cx);
        }
        let Some(id) = self.find(root, &top).map(|n| n.id.clone()) else {
            return;
        };
        self.select(&id, cx);
        self.revealed = Some(root.to_path_buf());
        // The root goes to the top, not just into view, so the collection's requests show below it.
        self.tree.update(cx, |t, _| {
            if let Some(ix) = t.index_of(&id) {
                t.scroll_to_item(ix, ScrollStrategy::Top);
            }
        });
    }

    /// Opens a folder and its ancestors, clears the filter, then selects the folder's row and
    /// scrolls it into view. Focus does not move.
    pub fn reveal_folder(
        &mut self,
        root: PathBuf,
        path: ItemPath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Its ancestors open too, or a folder under a collapsed one would vanish unfiltered.
        // A request or example has no children to open, so only its parents join the set.
        let leaf = self.workspace.read(cx).request(&root, &path, cx).is_some();
        let set = self.expanded.entry(root.clone()).or_default();
        let mut next = if leaf {
            path.parent()
        } else {
            Some(path.clone())
        };
        while let Some(p) = next {
            next = p.parent();
            set.insert(p);
        }
        self.filter.update(cx, |i, cx| i.set_value("", window, cx));
        self.filter_text.clear();
        self.rebuild(window, cx);
        let Some(id) = self.find(&root, &path).map(|n| n.id.clone()) else {
            return;
        };
        self.select(&id, cx);
        self.tree.update(cx, |t, _| {
            if let Some(ix) = t.index_of(&id) {
                t.scroll_to_item(ix, ScrollStrategy::Nearest);
            }
        });
    }

    // Space does what a single click does on a request; anywhere else it passes on.
    fn preview_selected(
        &mut self,
        _: &PreviewSelected,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.multi.is_active() {
            return;
        }
        match self.selected_row(cx) {
            Some(n) if n.kind == NodeKind::Request => {
                let event = SidebarEvent::OpenItem {
                    root: n.root.clone(),
                    path: n.path.clone(),
                    permanent: false,
                    focus_url: false,
                };
                cx.emit(event);
            }
            Some(Node {
                kind: NodeKind::Opaque,
                unsupported: Some(kind),
                ..
            }) => show_unsupported(*kind, window, cx),
            Some(n) if matches!(n.kind, NodeKind::Broken | NodeKind::BrokenFile) => {
                let event = SidebarEvent::OpenBroken {
                    root: n.root.clone(),
                    path: n.path.clone(),
                    permanent: false,
                };
                cx.emit(event);
            }
            _ => cx.propagate(),
        }
    }

    // Focuses the tree and selects a row: the selecting half of the tree's own mouse-down,
    // for rows that stop it.
    fn focus_row(&mut self, id: &SharedString, window: &mut Window, cx: &mut Context<Self>) {
        self.tree.update(cx, |t, cx| t.focus(window, cx));
        self.select(id, cx);
    }

    // Focuses the tree, selects a folder row and flips its expansion: what the tree's own
    // mouse-down would have done had the row not stopped it.
    fn toggle_folder(&mut self, id: &SharedString, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_row(id, window, cx);
        self.toggle_expanded(id, window, cx);
    }

    // Flips a row's kept expansion and rebuilds; a filter shows folders expanded, so a flip
    // made under one is not kept.
    fn toggle_expanded(&mut self, id: &SharedString, window: &mut Window, cx: &mut Context<Self>) {
        let Some(node) = self.rows.get(id) else {
            return;
        };
        let (root, path) = (node.root.clone(), node.path.clone());
        if self.filter_text.trim().is_empty() || node.kind == NodeKind::Request {
            let held = self.forget_opened(&root, &path);
            let set = self.expanded.entry(root).or_default();
            if !set.remove(&path) && !held {
                set.insert(path);
            }
        }
        self.rebuild(window, cx);
    }

    // The tree flipped a row itself (keys or its own click): the row's chevron and icon follow
    // at once, and the flip is kept for later rebuilds unless a filter shows everything open.
    fn tree_event(&mut self, _: Entity<TreeState>, event: &TreeEvent, cx: &mut Context<Self>) {
        let (id, open) = match event {
            TreeEvent::Expanded(id) => (id, true),
            TreeEvent::Collapsed(id) => (id, false),
        };
        // The Unsaved group always shows its drafts, and its root path is the collection's. A
        // collapse the tree made itself (Left) is undone by pushing the items again.
        if self
            .rows
            .get(id)
            .is_some_and(|n| n.kind == NodeKind::UnsavedGroup)
        {
            if !open {
                let items = model::to_tree_items(&self.nodes);
                let selected = self.tree.read(cx).selected_item().map(|i| i.id.clone());
                self.tree.update(cx, |t, cx| {
                    t.set_items(items, cx);
                    if let Some(ix) = selected.and_then(|id| t.index_of(&id)) {
                        t.set_selected_index(Some(ix), cx);
                    }
                });
            }
            return;
        }
        let Some(node) = Rc::make_mut(&mut self.rows).get_mut(id) else {
            return;
        };
        node.expanded = open;
        let (root, path) = (node.root.clone(), node.path.clone());
        cx.notify();
        if !self.filter_text.trim().is_empty() {
            return;
        }
        if !open {
            self.forget_opened(&root, &path);
        }
        let set = self.expanded.entry(root).or_default();
        if open {
            set.insert(path);
        } else {
            set.remove(&path);
        }
        self.save_expanded(cx);
    }
}

impl Sidebar {
    /// Sends what the New and Import menus choose from `shell`, whose handlers run it, and lets
    /// `stand_in` keep what held the focus while one is open.
    pub fn set_menu_host(&mut self, shell: FocusHandle, stand_in: Rc<StandIn>) {
        self.menu_host = Some((shell, stand_in));
    }

    // The button `id` that opens a menu of `rows`: groups of commands, those in `off` greyed.
    fn menu_button(
        &self,
        (id, icon, name, tip): (&'static str, IconName, &'static str, &'static str),
        rows: &'static [&'static [&'static str]],
        off: Vec<&'static str>,
        cx: &App,
    ) -> impl IntoElement {
        let host = self.menu_host.clone();
        let stand_in = host.as_ref().map(|(_, stand_in)| Rc::clone(stand_in));
        let shows = Rc::clone(&self.top_menu_open);
        let named = !self.actions_cramped.get();
        ui::IconButton::new(id)
            .solid_ring(cx)
            .ghost()
            .compact()
            .icon(icon)
            .when(named, |b| b.label(name))
            .accessibility_label(tip)
            .tooltip(tip)
            .dropdown_menu(move |menu, _, _| {
                let menu = match &host {
                    Some((shell, _)) => menu.action_context(shell.clone()),
                    None => menu,
                };
                rows.iter().enumerate().fold(menu, |menu, (ix, ids)| {
                    let menu = if ix > 0 { menu.separator() } else { menu };
                    command_rows(menu, ids, &off)
                })
            })
            .on_open_change(move |open, _, _| {
                shows.set(*open);
                if let Some(stand_in) = &stand_in {
                    stand_in.freeze(*open);
                }
            })
    }

    // The least width of the row that holds both names, measured in the font it is drawn in.
    fn named_row_width(window: &Window, cx: &App) -> Pixels {
        let name = |text: &'static str| {
            let mut run = window.text_style().to_run(text.len());
            run.font.family = cx.theme().font_family.clone();
            let size = style::resolve(style::TEXT_CONTROL, window);
            let line = (window.text_system()).shape_line(text.into(), size, &[run], None);
            // The ring's reserved border stands on either side.
            line.width.ceil() + style::resolve(style::NAMED_BUTTON_FACE, window) + px(2.)
        };
        name(NEW_NAME)
            + name(IMPORT_NAME)
            + style::resolve(style::SIDEBAR_ACTION, window) * 2.
            + style::resolve(style::SPACE_1, window) * 4.
    }

    // The buttons above the filter, in a key context of their own, so a key on one of them
    // never acts on the filter.
    fn actions_row(&self, idle: bool, cx: &mut Context<Self>) -> impl IntoElement {
        // Mouse shortcuts: the palette commands are the keyboard path, so Tab passes over them.
        let fold = |id: &'static str, icon, command, action: &dyn gpui_kit::Action| {
            ui::IconButton::new(id)
                .lock(idle, cx)
                .tab_stop(false)
                .ghost()
                .compact()
                .icon(icon)
                .tooltip_with_action(label(command), action, Some(SHELL_CONTEXT))
                .accessibility_label(label(command))
        };
        let collapse = fold(
            "sidebar-collapse-all",
            IconName::FoldVertical,
            "collection.collapse_all",
            &CollapseAll,
        );
        let expand = fold(
            "sidebar-expand-all",
            IconName::UnfoldVertical,
            "collection.expand_all",
            &ExpandAll,
        );
        // A row without a place for what it makes would do nothing, so it greys out instead.
        let ws = self.workspace.read(cx);
        let nothing_open = ws.shows_empty_state(cx);
        let mut off = Vec::new();
        if nothing_open || self.action_root(cx).is_none() {
            off.push("collection.new_folder");
        }
        if nothing_open || ws.current_root().is_none() {
            off.push("environment.import");
        }
        let new = self.menu_button(
            ("sidebar-new", IconName::Plus, NEW_NAME, NEW_TIP),
            &[&NEW_REQUEST_COMMANDS, &NEW_PLACES],
            off.clone(),
            cx,
        );
        let import = self.menu_button(
            ("sidebar-import", IconName::Import, IMPORT_NAME, IMPORT_TIP),
            &[&IMPORT_COMMANDS],
            off,
            cx,
        );
        // The row's width does not depend on the names, so a crossing settles in one more frame.
        let cramped = Rc::clone(&self.actions_cramped);
        let was_cramped = cramped.get();
        let measure = canvas(
            move |bounds, window, cx| {
                let now = bounds.size.width < Self::named_row_width(window, cx);
                cramped.set(now);
                if now != was_cramped {
                    window.request_animation_frame();
                }
            },
            |_, _, _, _| {},
        );
        h_flex()
            .id("sidebar-actions")
            .test_support()
            .key_context(ACTIONS_CONTEXT)
            .relative()
            .w_full()
            .px(style::SPACE_1)
            .pt(style::SPACE_1)
            .gap(style::SPACE_1)
            .child(measure.absolute().size_full())
            .child(new)
            .child(import)
            .child(
                h_flex()
                    .ml_auto()
                    .child(collapse.on_click(cx.listener(|this, _, window, cx| {
                        this.set_folders_open(None, false, window, cx)
                    })))
                    .child(expand.on_click(cx.listener(|this, _, window, cx| {
                        this.set_folders_open(None, true, window, cx)
                    }))),
            )
    }
}

impl Render for Sidebar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        // Before anything is drawn, so the marks and the rows below them are of one frame.
        self.follow_drag(window, cx);
        let rows = Rc::clone(&self.rows);
        let collections = self.workspace.read(cx).listed_collections(cx).len();
        while self.button_focus.len() < collections {
            self.button_focus.push(cx.focus_handle());
        }
        // A right-click menu sits inside the tree's focus but holds the keys, so the selection
        // drops its accent while one is open and the menu's outline is the only accent mark.
        let tree_focused = self.rename.is_none()
            && self.menu_target.is_none()
            && self.tree_holds_focus(window, cx);
        let button_focus = self.button_focus.clone();
        self.tag_paints.borrow_mut().clear();
        let paints = Rc::clone(&self.tag_paints);
        let git = Rc::clone(&self.git);
        let rollup = Rc::clone(&self.rollup);
        let hovered = self.hovered.clone();
        let busy: Vec<bool> = self
            .workspace
            .read(cx)
            .listed_collections(cx)
            .iter()
            .map(|c| c.busy())
            .collect();
        // The hint names the key bound in this view's own context, wherever focus is.
        let filter_hint = Kbd::binding_for_action(&FocusFilter, Some(KEY_CONTEXT), window);
        let no_match = !self.filter_text.trim().is_empty() && self.nodes.is_empty();
        let idle = self.idle();
        // Member row ids, built once per frame; empty unless the set is active.
        let members: std::rc::Rc<std::collections::HashSet<SharedString>> =
            std::rc::Rc::new(if self.multi.is_active() {
                self.multi
                    .keys()
                    .iter()
                    .filter_map(|k| self.id_of(k))
                    .collect()
            } else {
                Default::default()
            });
        let multi_on = !members.is_empty();
        let drag_set = self.drag_set(cx);
        let list_active = cx.theme().list_active;
        let list_hover = cx.theme().list_hover;
        let menu_target = self.menu_target.clone();
        self.drop_stale_key_menu(window, cx);
        // The kit keeps a menu's cursor private; once this frame draws the keyboard's menu,
        // the kit's own Down moves the cursor to its first entry.
        if let Some(k) = self.key_menu.as_mut().filter(|k| k.fresh) {
            k.fresh = false;
            let handle = k.menu.focus_handle(cx);
            window.defer(cx, move |window, cx| {
                handle.dispatch_action(&SelectDown, window, cx)
            });
        }
        let key_menu = (self.key_menu.as_ref()).map(|k| (k.row.clone(), k.menu.clone()));
        let menu_margin = style::resolve(style::SPACE_2, window);
        // While the keyboard's menu is open the tree must not scroll its row away under it.
        let scroll_shield = key_menu.is_some().then(|| key_menu_shield(window));
        let muted = cx.theme().muted_foreground;
        // The scratch pad is listed: say what it is, since it looks like a collection.
        let scratch_only = {
            let ws = self.workspace.read(cx);
            (ws.listed_collections(cx).iter()).any(|c| ws.is_scratch(c.root()))
        };
        let scratch_dir = self.workspace.read(cx).scratch_dir();
        let view = cx.entity().downgrade();
        let menu_view = view.clone();
        let hover = self.hover.clone();
        let drop_space = self.drop_space_layer(window, cx);
        let renaming = self.rename.as_ref().map(|r| {
            (
                self.rename_row(),
                r.input.clone(),
                r.error.clone().map(|(_, e)| SharedString::from(e)),
            )
        });
        div()
            .id("sidebar-view")
            .children(scroll_shield)
            .test_support()
            .key_context(KEY_CONTEXT)
            .size_full()
            .flex()
            .flex_col()
            .on_action(cx.listener(Self::focus_filter))
            .on_action(cx.listener(Self::collapse_all))
            .on_action(cx.listener(Self::expand_all))
            // Step back from the tree's stand-in, not the tree, whose own handle sits after it
            // in the Tab order; the stand-in's brief focus is gone before any frame sees it.
            // Any control inside a row matches the same binding. Asking the tree for focus
            // moves a control's focus to it and leaves the tree's own focus where it was, which
            // is the cue to go on to the filter.
            .on_action(cx.listener(|this, _: &LeaveTree, window, cx| {
                let before = window.focused(cx);
                let on_stand_in = this.tree_focus.is_focused(window);
                this.tree.update(cx, |t, cx| t.focus(window, cx));
                if on_stand_in || before == window.focused(cx) {
                    window.focus(&this.tree_focus, cx);
                    window.focus_prev(cx);
                }
            }))
            .on_action(cx.listener(Self::rename_selected))
            .on_action(cx.listener(Self::clone_selected))
            .on_action(cx.listener(Self::show_in_file_manager))
            .on_action(cx.listener(Self::open_in_terminal))
            .on_action(cx.listener(Self::copy_path))
            .on_action(cx.listener(Self::copy_relative_path))
            .on_action(cx.listener(Self::copy_action))
            .on_action(cx.listener(Self::cut_action))
            .on_action(cx.listener(Self::paste_action))
            .on_action(cx.listener(Self::delete_selected))
            .on_action(cx.listener(Self::clear_filter))
            .on_action(cx.listener(Self::enter_tree))
            .on_action(cx.listener(Self::run_selected))
            .on_action(cx.listener(Self::open_selected))
            .on_action(cx.listener(Self::preview_selected))
            .on_action(cx.listener(Self::clear_selection))
            .on_action(cx.listener(Self::extend_up))
            .on_action(cx.listener(Self::extend_down))
            .on_action(cx.listener(Self::open_row_menu))
            // The kit's own Shift+F10 action outranks the tree's binding once focus is inside
            // a row or the menu; there it still means the row menu, so a rename keeps typing
            // and a second press closes the menu.
            .capture_action(cx.listener(|this, _: &ShowContextMenu, window, cx| {
                let in_tree = this
                    .tree
                    .read(cx)
                    .focus_handle(cx)
                    .contains_focused(window, cx);
                if this.key_menu.is_some() || in_tree {
                    cx.stop_propagation();
                    this.open_row_menu(&OpenRowMenu, window, cx);
                }
            }))
            .on_action(cx.listener(Self::folder_settings))
            .on_action(cx.listener(Self::save_selected_draft))
            .on_action(cx.listener(Self::close_selected_draft))
            .on_action(cx.listener(|this, _: &RunFolder, window, cx| {
                this.on_tree_row(MenuEntry::RunFolder, window, cx)
            }))
            .on_action(cx.listener(|this, _: &RunCollection, window, cx| {
                this.on_tree_row(MenuEntry::RunCollection, window, cx)
            }))
            .on_action(cx.listener(|this, _: &OpenCollectionSettings, window, cx| {
                this.on_tree_row(MenuEntry::CollectionSettings, window, cx)
            }))
            .on_action(cx.listener(|this, _: &CopyAsCurl, window, cx| {
                this.on_tree_request(MenuEntry::CopyAsCurl, window, cx)
            }))
            .on_action(cx.listener(|this, _: &GenerateCode, window, cx| {
                this.on_tree_request(MenuEntry::GenerateCode, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ConvertToGraphql, window, cx| {
                this.on_tree_request(MenuEntry::ConvertToGraphql, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ConvertToHttp, window, cx| {
                this.on_tree_request(MenuEntry::ConvertToHttp, window, cx)
            }))
            // A plain arrow moves the kit's selection out of the set; the set ends first.
            // Inside the keyboard's menu the arrows walk its entries, and the set stays.
            .capture_action(cx.listener(|this, _: &SelectUp, _, cx| {
                if this.key_menu.is_none() {
                    this.clear_multi(cx)
                }
            }))
            .capture_action(cx.listener(|this, _: &SelectDown, _, cx| {
                if this.key_menu.is_none() {
                    this.clear_multi(cx)
                }
            }))
            .on_action(cx.listener(|this, _: &Escape, window, cx| {
                if this.rename.is_some() {
                    this.cancel_rename(window, cx);
                }
            }))
            .child(self.actions_row(idle, cx))
            .child(
                div()
                    .id("sidebar-filter")
                    .test_support()
                    .key_context(FILTER_CONTEXT)
                    .p(style::SPACE_1)
                    .child(
                        div()
                            .id("sidebar-filter-input")
                            .test_support()
                            .w_full()
                            .tooltip(|window, cx| Tooltip::new(FILTER_TOOLTIP).build(window, cx))
                            .child(ui::padded_input(
                                Input::new(&self.filter)
                                    .disabled(idle)
                                    .prefix(
                                        div()
                                            .id("sidebar-filter-icon")
                                            .test_support()
                                            .child(Icon::new(IconName::Funnel)),
                                    )
                                    .bg(ui::field_fill(false, cx))
                                    .when_some(filter_hint, |input, kbd| {
                                        input.suffix(
                                            div()
                                                .id("sidebar-filter-kbd")
                                                .test_support()
                                                .child(kbd),
                                        )
                                    }),
                                &self.filter,
                            )),
                    ),
            )
            .child(
                div()
                    .id("sidebar-tree")
                    .test_support()
                    .track_focus(&self.tree_focus)
                    .on_drag_move(cx.listener(Self::drag_moved))
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .when(scratch_only, |d| {
                        d.child(
                            div()
                                .id("sidebar-scratch-hint")
                                .test_support()
                                .px(style::SPACE_2)
                                .py(style::SPACE_1)
                                .text_xs()
                                .text_color(muted)
                                .child(SCRATCH_HINT),
                        )
                    })
                    .when(no_match, |d| {
                        d.child(
                            div()
                                .id("sidebar-no-match")
                                .test_support()
                                .p(style::SPACE_2)
                                .text_color(cx.theme().muted_foreground)
                                .child("No requests match"),
                        )
                    })
                    .child(
                        tree(&self.tree, move |_, entry, selected, window, cx| {
                            let id = entry.item().id.clone();
                            // Selection is the kit's active fill plus an overlay on the row's own
                            // box: a left edge, accent while the tree has focus. Only the one
                            // suffix slot is a direct child of that box, so the guides and the
                            // mark share it and the dirty dot moves into the content.
                            // The row's accessible id is its element id, so agents address it the same way.
                            let item = ListItem::new(id.clone())
                                .accessibility_id(id.clone())
                                .h(style::sidebar_row(cx))
                                .py_0()
                                .pl(style::SPACE_2 + style::SPACE_3 * entry.depth() as f32)
                                .group(ROW_GROUP)
                                .selected(selected);
                            // The kit overwrites `.selected(..)` after this closure, so a member
                            // that is not the focus row is filled and edged here.
                            let member = members.contains(&id);
                            let item = item.when(member && !selected, |i| i.bg(list_active));
                            // A row already lit as selected or in the set needs no second mark.
                            let target = menu_target.as_ref() == Some(&id) && !selected && !member;
                            let mark = hover.as_ref().filter(|h| h.row == id);
                            let zone = mark.map(|h| h.zone);
                            // The drop line shares that slot too: the content's own box starts
                            // at the indent and is not as high as the row.
                            let line = match zone {
                                Some(DropZone::Before) => Some(Side::Before),
                                Some(DropZone::After) => Some(Side::After),
                                _ => None,
                            };
                            let item = item.when(target, |i| i.bg(list_hover)).suffix({
                                let (id, depth) = (id.clone(), entry.depth());
                                let edge = (selected || member).then_some(selected && tree_focused);
                                move |_, cx| {
                                    div()
                                        .absolute()
                                        .inset_0()
                                        .children((0..depth).map(|k| guide_line(&id, k, cx)))
                                        .children(edge.map(|on| selection_overlay(&id, on, cx)))
                                        .children(target.then(|| menu_target_overlay(&id, cx)))
                                        .children(line.map(|side| drop_line(DROP_LINE, side, cx)))
                                }
                            });
                            // Only the set being active gives rows a role, so single selection
                            // leaves the accessibility tree as it was.
                            let item = item.when(
                                multi_on && rows.get(&id).is_some_and(|n| selectable(n.kind)),
                                |i| i.role(Role::ListItem).aria_selected(member),
                            );
                            let item = match key_menu.as_ref().filter(|(row, _)| *row == id) {
                                Some((_, menu)) => {
                                    item.child(key_menu_layer(menu.clone(), menu_margin))
                                }
                                None => item,
                            };
                            let Some(n) = rows.get(&id) else {
                                return item.child(entry.item().label.clone());
                            };
                            if let Some((Some(rid), input, error)) = &renaming
                                && *rid == id
                            {
                                let field = ui::invalid_input(
                                    Input::new(input)
                                        .small()
                                        .hidden_tokens()
                                        .id("sidebar-rename-input")
                                        .bg(ui::field_fill(false, cx)),
                                    div(),
                                    input,
                                    error.is_some(),
                                    (
                                        "sidebar-rename-danger-ring".into(),
                                        "sidebar-rename-invalid-icon".into(),
                                    ),
                                    window,
                                    cx,
                                );
                                // The field takes the name's place, so the row keeps its
                                // indent, chevron slot and icon or method tag.
                                let lead = match n.kind {
                                    NodeKind::Example => example_lead(n),
                                    NodeKind::Collection => h_flex().child(chevron_slot(n)),
                                    _ => item_lead(
                                        n,
                                        (n.kind == NodeKind::Request && entry.is_folder()).then(
                                            || examples_toggle(n, &view, cx).into_any_element(),
                                        ),
                                        &paints,
                                    ),
                                };
                                return item.child(
                                    h_flex().w_full().gap(style::SPACE_1).child(lead).child(
                                        v_flex()
                                            .id(marker_id("rename", &id))
                                            .test_support()
                                            .flex_1()
                                            .min_w_0()
                                            .child(field)
                                            .when_some(error.clone(), |d, message| {
                                                // An empty box after the field puts the anchor
                                                // at the field's bottom edge.
                                                d.child(div().child(ui::field_refusal(
                                                    "sidebar-rename-error",
                                                    message,
                                                    cx,
                                                )))
                                            }),
                                    ),
                                );
                            }
                            let item = drag_and_drop(item, n, mark, drag_set.as_ref(), &view, cx);
                            match n.kind {
                                NodeKind::Collection => {
                                    // The buttons create in this collection, not the workspace's
                                    // current one, and swallow the mouse-down so the tree does not
                                    // toggle it. Off the Tab order: the keyboard selects the row,
                                    // which makes it current, then uses New request or New folder.
                                    let create = |id: &'static str, icon, tip, entry| {
                                        let (view, node) = (view.clone(), n.clone());
                                        let button = ui::icon_button(
                                            (id, n.collection),
                                            icon,
                                            tip,
                                            None,
                                            cx,
                                        );
                                        row_sized(button, cx)
                                            .tab_stop(false)
                                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                cx.stop_propagation()
                                            })
                                            .on_click(move |_, window, cx| {
                                                view.update(cx, |s, cx| {
                                                    s.choose(&node, entry, window, cx)
                                                })
                                                .ok();
                                            })
                                    };
                                    // Like a folder's run button, the actions show on hover or on the
                                    // selected row of a focused tree, and float at rest so the name
                                    // runs to the edge; beside a dot they keep their room.
                                    let rolled = rollup.contains(&n.id) && !n.expanded;
                                    let actions = h_flex()
                                        .items_center()
                                        .child(
                                            create(
                                                "new-request",
                                                IconName::FilePlus,
                                                label("collection.new_request"),
                                                MenuEntry::NewRequest,
                                            )
                                            .tooltip_with_action(
                                                label("collection.new_request"),
                                                &NewRequest,
                                                Some(SHELL_CONTEXT),
                                            ),
                                        )
                                        .child(create(
                                            "new-folder",
                                            IconName::FolderPlus,
                                            label("collection.new_folder"),
                                            MenuEntry::NewFolder,
                                        ))
                                        .child(
                                            run_button(
                                                cx,
                                                ("run-collection", n.collection),
                                                "collection.run",
                                                MenuEntry::RunCollection,
                                                n,
                                                &view,
                                            )
                                            .lock(
                                                scratch_dir.as_deref() == Some(n.root.as_path()),
                                                cx,
                                            ),
                                        );
                                    let over = hovered.as_ref() == Some(&id);
                                    let slot =
                                        run_slot(actions, selected && tree_focused).hovered(over);
                                    let actions = match rolled || n.dirty {
                                        true => slot,
                                        false => slot.overlay(),
                                    };
                                    let hover_view = view.clone();
                                    let hover_id = id.clone();
                                    item.on_hover(move |&entered, _, cx| {
                                        hover_view
                                            .update(cx, |s, cx| {
                                                s.set_hovered(&hover_id, entered, cx)
                                            })
                                            .ok();
                                    })
                                    .child(
                                        h_flex()
                                            .relative()
                                            .w_full()
                                            .justify_between()
                                            .gap(style::SPACE_1)
                                            .child(
                                                h_flex()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .gap(style::SPACE_1)
                                                    .child(chevron_slot(n))
                                                    .child(collection_row(
                                                        n.collection,
                                                        n.shown_name(),
                                                        busy.get(n.collection)
                                                            .copied()
                                                            .unwrap_or(false),
                                                    ))
                                                    // Two same-named collections show where they
                                                    // differ; the name gives way before the hint.
                                                    .children(n.shown_hint().map(|hint| {
                                                        marker("hint", n)
                                                            .min_w_0()
                                                            .flex_shrink(HINT_SHRINK)
                                                            .truncate()
                                                            .text_xs()
                                                            .text_color(cx.theme().muted_foreground)
                                                            .child(hint)
                                                    })),
                                            )
                                            .child(
                                                h_flex()
                                                    .when_some(
                                                        button_focus.get(n.collection),
                                                        |d, f| d.track_focus(f),
                                                    )
                                                    .items_center()
                                                    .children(rolled.then(|| {
                                                        ui::rollup_dot(
                                                            marker_id("rollup", &n.id).into(),
                                                        )
                                                    }))
                                                    .children(n.dirty.then(|| {
                                                        ui::dirty_dot(marker_id("dirty", &n.id))
                                                            .test_support()
                                                            .when(rolled, |d| d.ml(style::SPACE_2))
                                                    }))
                                                    .child(actions),
                                            ),
                                    )
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        |e, _, cx| {
                                            if click_kind(&e.modifiers).is_some() {
                                                cx.stop_propagation()
                                            }
                                        },
                                    )
                                }
                                NodeKind::Invalid | NodeKind::Broken | NodeKind::BrokenFile => {
                                    // One line inside the fixed row height; the tooltip keeps
                                    // the whole message readable.
                                    let label = entry.item().label.clone();
                                    let tip = label.clone();
                                    item.child(
                                        h_flex().min_w_0().child(
                                            div()
                                                .id(marker_id("invalid", &n.id))
                                                .test_support()
                                                .min_w_0()
                                                .truncate()
                                                .text_color(cx.theme().danger)
                                                .child(label)
                                                .tooltip(move |window, cx| {
                                                    Tooltip::new(tip.clone()).build(window, cx)
                                                }),
                                        ),
                                    )
                                    // A failed file never joins a selection, so a modified
                                    // click leaves the selection as it was. A plain click opens
                                    // its tab as a request row's does.
                                    .on_mouse_down(MouseButton::Left, |e, _, cx| {
                                        if click_kind(&e.modifiers).is_some() {
                                            cx.stop_propagation()
                                        }
                                    })
                                    .when(
                                        n.kind != NodeKind::Invalid,
                                        |item| {
                                            let view = view.clone();
                                            let (root, path) = (n.root.clone(), n.path.clone());
                                            item.on_click(move |e: &ClickEvent, _, cx| {
                                                if click_kind(&e.modifiers()).is_some() {
                                                    return;
                                                }
                                                let event = SidebarEvent::OpenBroken {
                                                    root: root.clone(),
                                                    path: path.clone(),
                                                    permanent: e.click_count() >= 2,
                                                };
                                                view.update(cx, |_, cx| cx.emit(event)).ok();
                                            })
                                        },
                                    )
                                }
                                NodeKind::Request => {
                                    // A request with examples is a tree folder, which the tree
                                    // toggles on mouse-down; the row swallows that so a click only
                                    // opens, and the chevron alone toggles. The second click of a
                                    // double click keeps the tab the first one previewed.
                                    let toggle = entry
                                        .is_folder()
                                        .then(|| examples_toggle(n, &view, cx).into_any_element());
                                    let view = view.clone();
                                    let (root, path) = (n.root.clone(), n.path.clone());
                                    item.child(with_suffix(
                                        item_row(n, toggle, &paints, muted, cx),
                                        n,
                                        &git,
                                        false,
                                        cx,
                                    ))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(
                                        move |e: &ClickEvent, window, cx| {
                                            if let Some(secondary) = click_kind(&e.modifiers()) {
                                                view.update(cx, |s, cx| {
                                                    s.modified_click(&id, secondary, window, cx)
                                                })
                                                .ok();
                                                return;
                                            }
                                            let event = SidebarEvent::OpenItem {
                                                root: root.clone(),
                                                path: path.clone(),
                                                permanent: e.click_count() >= 2,
                                                focus_url: false,
                                            };
                                            view.update(cx, |s, cx| {
                                                s.plain_click(cx);
                                                s.focus_row(&id, window, cx);
                                                cx.emit(event)
                                            })
                                            .ok();
                                        },
                                    )
                                }
                                NodeKind::Example => {
                                    let view = view.clone();
                                    let (root, path) = (n.root.clone(), n.path.clone());
                                    let index = n.example.unwrap_or_default();
                                    item.child(example_row(n))
                                        .on_mouse_down(MouseButton::Left, |e, _, cx| {
                                            if click_kind(&e.modifiers).is_some() {
                                                cx.stop_propagation()
                                            }
                                        })
                                        .on_click(move |e: &ClickEvent, _, cx| {
                                            if click_kind(&e.modifiers()).is_some() {
                                                return;
                                            }
                                            let event = SidebarEvent::OpenExample {
                                                root: root.clone(),
                                                path: path.clone(),
                                                index,
                                                permanent: e.click_count() >= 2,
                                            };
                                            view.update(cx, |_, cx| cx.emit(event)).ok();
                                        })
                                }
                                // The group only heads its drafts and an Empty row only says
                                // so: the row swallows the tree's mouse-down so a click neither
                                // collapses nor selects it. Both leave the chevron slot blank, so
                                // the word starts where a sibling's icon or method tag would.
                                NodeKind::UnsavedGroup | NodeKind::Empty => item
                                    .child(
                                        h_flex()
                                            .gap(style::SPACE_1)
                                            .child(div().w(style::SPACE_4).flex_none())
                                            .child({
                                                let text = empty_text(n, cx);
                                                div()
                                                    .id(marker_id("name", &n.id))
                                                    .aria_label(text.clone())
                                                    .test_support()
                                                    .flex_none()
                                                    .text_color(cx.theme().muted_foreground)
                                                    .child(text)
                                            }),
                                    )
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    }),
                                // A click focuses the draft's open tab; it is never previewed.
                                NodeKind::Draft => {
                                    let view = view.clone();
                                    let (root, path) = (n.root.clone(), n.path.clone());
                                    let content = with_suffix(
                                        item_row(n, None, &paints, muted, cx)
                                            .italic()
                                            .text_color(cx.theme().muted_foreground),
                                        n,
                                        &git,
                                        false,
                                        cx,
                                    );
                                    // A draft made in a folder says where Save puts it, on hover
                                    // and in its accessible name, since the suffix may be cut.
                                    let item = match n.shown_hint() {
                                        Some(folder) => item
                                            .accessibility_label(format!(
                                                "{}, saves into {folder}",
                                                n.shown_name()
                                            ))
                                            .child(
                                                content
                                                    .id(marker_id("draft-folder-row", &n.id))
                                                    .tooltip(ui::text_tooltip(
                                                        marker_id("draft-folder-tip", &n.id),
                                                        format!("Saves into {folder}"),
                                                    )),
                                            ),
                                        None => item.child(content),
                                    };
                                    item.on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(
                                        move |e: &ClickEvent, window, cx| {
                                            // Modifier clicks leave the set and the tabs alone.
                                            if click_kind(&e.modifiers()).is_some() {
                                                return;
                                            }
                                            let event = SidebarEvent::OpenItem {
                                                root: root.clone(),
                                                path: path.clone(),
                                                permanent: true,
                                                focus_url: false,
                                            };
                                            view.update(cx, |s, cx| {
                                                s.focus_row(&id, window, cx);
                                                cx.emit(event)
                                            })
                                            .ok();
                                        },
                                    )
                                }
                                NodeKind::Opaque => {
                                    let view = view.clone();
                                    let unsupported = n.unsupported;
                                    let content = with_suffix(
                                        item_row(n, None, &paints, muted, cx)
                                            .text_color(cx.theme().muted_foreground),
                                        n,
                                        &git,
                                        false,
                                        cx,
                                    );
                                    // A kind the app cannot send yet says so on hover, not only
                                    // when opened.
                                    item.child(match unsupported {
                                        Some(kind) => content
                                            .id(marker_id("unsupported", &n.id))
                                            .tooltip(ui::text_tooltip(
                                                marker_id("unsupported-tip", &n.id),
                                                kind.notice(),
                                            ))
                                            .into_any_element(),
                                        None => content.into_any_element(),
                                    })
                                    .on_mouse_down(MouseButton::Left, |e, _, cx| {
                                        if click_kind(&e.modifiers).is_some() {
                                            cx.stop_propagation()
                                        }
                                    })
                                    .on_click(
                                        move |e: &ClickEvent, window, cx| {
                                            view.update(cx, |s, cx| {
                                                match click_kind(&e.modifiers()) {
                                                    Some(secondary) => {
                                                        s.modified_click(&id, secondary, window, cx)
                                                    }
                                                    None => {
                                                        s.plain_click(cx);
                                                        if let Some(kind) = unsupported {
                                                            show_unsupported(kind, window, cx);
                                                        }
                                                    }
                                                }
                                            })
                                            .ok();
                                        },
                                    )
                                }
                                NodeKind::Folder => {
                                    // The tree toggles on mouse-down, which a drag also starts,
                                    // so the row swallows it and its click selects and toggles.
                                    let run = run_button(
                                        cx,
                                        marker_id("run-folder", &n.id),
                                        "collection.run_folder",
                                        MenuEntry::RunFolder,
                                        n,
                                        &view,
                                    );
                                    let view = view.clone();
                                    // The slot floats over the row's edge only where nothing
                                    // else lives there; a git letter, dirty dot or disk marker
                                    // keeps its own room beside it.
                                    let bare = git_change(&git, n).is_none()
                                        && !(rollup.contains(&n.id) && !n.expanded)
                                        && !n.dirty
                                        && !matches!(
                                            n.disk,
                                            DiskState::Removed | DiskState::Broken
                                        );
                                    let over = hovered.as_ref() == Some(&id);
                                    let slot = run_slot(run, selected).hovered(over);
                                    let slot = if bare { slot.overlay() } else { slot };
                                    // An empty folder has nothing to run.
                                    let empty =
                                        rows.contains_key(&model::empty_id(n.collection, &n.path));
                                    let hover_view = view.clone();
                                    let hover_id = id.clone();
                                    item.on_hover(move |&entered, _, cx| {
                                        hover_view
                                            .update(cx, |s, cx| {
                                                s.set_hovered(&hover_id, entered, cx)
                                            })
                                            .ok();
                                    })
                                    .child(
                                        h_flex()
                                            .relative()
                                            .w_full()
                                            .gap(style::SPACE_1)
                                            .child(
                                                with_suffix(
                                                    item_row(n, None, &paints, muted, cx),
                                                    n,
                                                    &git,
                                                    rollup.contains(&n.id) && !n.expanded,
                                                    cx,
                                                )
                                                .flex_1()
                                                .min_w_0(),
                                            )
                                            .when(!empty, |d| d.child(slot)),
                                    )
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(
                                        move |e: &ClickEvent, window, cx| {
                                            view.update(cx, |s, cx| {
                                                match click_kind(&e.modifiers()) {
                                                    Some(secondary) => {
                                                        s.modified_click(&id, secondary, window, cx)
                                                    }
                                                    None => {
                                                        s.plain_click(cx);
                                                        s.toggle_folder(&id, window, cx)
                                                    }
                                                }
                                            })
                                            .ok();
                                        },
                                    )
                                }
                            }
                        })
                        // A bounce would shift the rows from under the pointer.
                        .when(self.held.is_some(), |t| t.scroll_bounce(false))
                        .context_menu(move |_, entry, menu, window, cx| {
                            // The kit's dismissal can leave focus on the closed menu; put
                            // it back where it was, or on the tree if that is gone. A rename
                            // the item started owns focus through its input instead.
                            let before = menu_focus::held(window, cx);
                            let (idle, tree_owner) = (menu_view.clone(), menu_view.clone());
                            let marked = entry.item().id.clone();
                            {
                                let (view, marked) = (menu_view.clone(), marked.clone());
                                window.defer(cx, move |_, cx| {
                                    view.update(cx, |s, cx| {
                                        s.menu_target = Some(marked);
                                        cx.notify();
                                    })
                                    .ok();
                                });
                            }
                            menu_focus::watch_built(
                                &menu,
                                cx,
                                move |cx| {
                                    // A later menu may have marked its own row already.
                                    let idle = idle.update(cx, |s, cx| {
                                        if s.menu_target.take_if(|t| *t == marked).is_some() {
                                            cx.notify();
                                        }
                                        s.rename.is_none()
                                    });
                                    match (before, idle.unwrap_or(false)) {
                                        (None, _) => menu_focus::Before::Nothing,
                                        (Some(held), true) => menu_focus::Before::Held(held),
                                        (Some(_), false) => menu_focus::Before::Gone,
                                    }
                                },
                                move |window, cx| {
                                    tree_owner
                                        .update(cx, |s, cx| {
                                            if s.rename.is_none() {
                                                s.tree().update(cx, |t, cx| t.focus(window, cx))
                                            }
                                        })
                                        .ok();
                                },
                            );
                            fill_row_menu(&menu_view, &entry.item().id, menu, window, cx)
                        })
                        .map(|tree| {
                            // The hint and the empty text above keep their own height.
                            (div().relative().flex_1().min_h_0())
                                .child(tree)
                                .children(drop_space)
                        }),
                    ),
            )
    }
}

// The context menu the keyboard opened, and the row it acts on.
struct KeyMenu {
    row: SharedString,
    menu: Entity<PopupMenu>,
    // Not drawn yet, so its first entry is still to be highlighted.
    fresh: bool,
    _dismissed: Subscription,
}

// The keyboard's menu hangs below its row, drawn above everything as the kit draws a right
// click's menu, and kept `margin` inside the window.
fn key_menu_layer(menu: Entity<PopupMenu>, margin: Pixels) -> impl IntoElement {
    div().absolute().top_full().left_0().child(
        deferred(anchored().snap_to_window_with_margin(margin).child(menu))
            .with_priority(gpui_kit::base::POPUP_PRIORITY),
    )
}

// A window-sized layer under the keyboard's menu that swallows wheel scrolling, as the kit's
// own context menu does, so the menu's row cannot scroll out from under it.
fn key_menu_shield(window: &Window) -> impl IntoElement {
    let size = window.bounds().size;
    deferred(
        anchored().position(Default::default()).child(
            div()
                .w(size.width)
                .h(size.height)
                .on_scroll(|_, _, cx| cx.stop_propagation()),
        ),
    )
    .with_priority(gpui_kit::base::POPUP_PRIORITY - 1)
}

/// Fills `menu` with row `id`'s context menu, as the sidebar stands now: the bulk menu for a
/// row inside the active multi-selection, else the row's own entries. A right click and the
/// keyboard both build it here, so their menus cannot drift apart.
fn fill_row_menu(
    view: &WeakEntity<Sidebar>,
    id: &SharedString,
    mut menu: PopupMenu,
    window: &mut Window,
    cx: &mut App,
) -> PopupMenu {
    // A row menu opens at the pointer and is moved into the window, so it may take all of it.
    menu = menu.max_h(ui::menu_room(window, style::POPUP_MARGIN));
    let Some(sidebar) = view.upgrade() else {
        return menu;
    };
    let s = sidebar.read(cx);
    let multi_on = s.multi.is_active();
    let member = multi_on
        && s.multi
            .keys()
            .iter()
            .any(|k| s.id_of(k).as_ref() == Some(id));
    // A row inside the active set opens the bulk menu; any other row ends the set (deferred,
    // the tree may be busy building this menu).
    if member {
        let count = s.bulk_tally(cx);
        let run = s
            .run_plan(cx)
            .and_then(|plan| (!plan.1.is_empty()).then_some(plan.2));
        let mut prev = None;
        for choice in bulk_entries(count, run) {
            let view = view.clone();
            let line = ui::MenuLine::new(choice.label())
                .action(choice.action())
                .danger(choice.is_destructive())
                .group_break(prev.is_some_and(|p: BulkEntry| p.group() != choice.group()));
            prev = Some(choice);
            menu = line.add_to(
                menu,
                ui::SIDEBAR_ROW_KEYS,
                move |_, window, cx| {
                    view.update(cx, |s, cx| match choice {
                        BulkEntry::Run(_) => s.run_selected(&RunSelected, window, cx),
                        BulkEntry::Copy(_) => s.copy_selection(window, cx),
                        BulkEntry::Cut(_) => s.cut_selection(window, cx),
                        BulkEntry::Delete(_) => s.confirm_delete_set(window, cx),
                    })
                    .ok();
                },
                cx,
            );
        }
        return menu;
    }
    let node = s.rows.get(id).cloned();
    let facts = node.as_ref().map(|node| {
        let changed = node.kind == NodeKind::Request && git_change(&s.git, node).is_some();
        let request_kind = (node.kind == NodeKind::Request)
            .then(|| s.request_kind(node, cx))
            .flatten();
        let scratch = s.workspace.read(cx).scratch_dir();
        let mock_on = s.workspace.read(cx).mock_state(&node.root) != MockState::Off;
        let init = node.kind == NodeKind::Collection
            && scratch.as_deref() != Some(node.root.as_path())
            && s.workspace.read(cx).git_init_offered(&node.root);
        (
            changed,
            init,
            request_kind,
            scratch,
            s.paste_blocked(node),
            mock_on,
        )
    });
    if multi_on {
        let view = view.clone();
        window.defer(cx, move |_, cx| {
            view.update(cx, |s, cx| s.clear_multi(cx)).ok();
        });
    }
    let (Some(node), Some((changed, init, request_kind, scratch, paste_blocked, mock_on))) =
        (node, facts)
    else {
        return menu;
    };
    // The git entries join only rows they can act on: a changed request, a collection that may
    // become a repository, which sits with the other folder actions.
    let mut entries = menu_entries(node.kind).to_vec();
    entries.extend(changed.then_some(MenuEntry::ShowChanges));
    if init {
        let at = (entries.iter().position(|&e| e == MenuEntry::OpenInTerminal))
            .map_or(entries.len(), |ix| ix + 1);
        entries.insert(at, MenuEntry::InitGitRepository);
    }
    let mut prev = None;
    for &choice in &entries {
        let Some(choice) = request_kind.map_or(Some(choice), |k| menu::for_request_kind(choice, k))
        else {
            continue;
        };
        // Paste greys out with nothing cut or copied, or when it would put a folder into
        // itself; the scratch's row greys out what needs collection files.
        let blocked = (choice == MenuEntry::PasteItem && paste_blocked)
            || (scratch.as_deref() == Some(node.root.as_path()) && menu::scratch_blocked(choice));
        // The new requests share one New request row, whose submenu lists the kinds.
        if choice.is_new_request() {
            if prev.is_some_and(|p: MenuEntry| p.is_new_request()) {
                continue;
            }
            if prev.is_some_and(|p: MenuEntry| p.group() != choice.group()) {
                menu = menu.separator();
            }
            prev = Some(choice);
            menu = menu.item(new_request_submenu(view, &node, window, cx));
            continue;
        }
        // The exports share one Export row, drawn at the first of them, whose submenu holds all.
        if choice.is_export() {
            if prev.is_some_and(|p: MenuEntry| p.is_export()) {
                continue;
            }
            if prev.is_some_and(|p: MenuEntry| p.group() != choice.group()) {
                menu = menu.separator();
            }
            prev = Some(choice);
            // A greyed row gets no submenu, since the kit opens one on hover even when greyed.
            menu = if blocked {
                let line = ui::MenuLine::new(crate::app_menu::EXPORT_MENU).disabled(true);
                line.add_to(menu, ui::SIDEBAR_ROW_KEYS, |_, _, _| {}, cx)
            } else {
                let sub = export_submenu(view, &node, window, cx);
                menu.item(PopupMenuItem::submenu(crate::app_menu::EXPORT_MENU, sub))
            };
            continue;
        }
        let (view, node) = (view.clone(), node.clone());
        // The mock entry names what choosing it does for this collection's server.
        let text = match choice {
            MenuEntry::MockServer => crate::mock_server::command_label(mock_on),
            _ => choice.label(),
        };
        let line = ui::MenuLine::new(text);
        let line = match choice.action() {
            Some(action) => line.action(action),
            None => line,
        };
        // Rename shows the key that renames in the tree the menu came from, F2 by default.
        let line = match choice {
            MenuEntry::Rename => line.key(ui::key_in(&RenameSelected, ui::SIDEBAR_ROW_KEYS, cx)),
            _ => line,
        };
        let line = line
            .disabled(blocked)
            .danger(choice.is_destructive())
            .group_break(prev.is_some_and(|p: MenuEntry| p.group() != choice.group()));
        prev = Some(choice);
        menu = line.add_to(
            menu,
            ui::SIDEBAR_ROW_KEYS,
            move |_, window, cx| {
                view.update(cx, |s, cx| s.choose(&node, choice, window, cx))
                    .ok();
            },
            cx,
        );
    }
    menu
}

// The New request row for `node`: a submenu of the kinds its row offers, each created inside it.
fn new_request_submenu(
    view: &WeakEntity<Sidebar>,
    node: &Node,
    window: &mut Window,
    cx: &mut App,
) -> PopupMenuItem {
    use crate::app_menu::{NEW_REQUEST_COMMANDS, NEW_REQUEST_MENU, command_submenu};
    let (view, node) = (view.clone(), node.clone());
    let add = move |sub: PopupMenu, id: &'static str, label: &'static str, cx: &mut App| {
        let offered = |e: &MenuEntry| menu_entries(node.kind).contains(e);
        let Some(choice) = MenuEntry::new_request(id).filter(offered) else {
            return sub;
        };
        let line = ui::MenuLine::new(label);
        let line = match choice.action() {
            Some(action) => line.action(action),
            None => line,
        };
        let (view, node) = (view.clone(), node.clone());
        line.add_to(
            sub,
            ui::SIDEBAR_ROW_KEYS,
            move |_, window, cx| {
                view.update(cx, |s, cx| s.choose(&node, choice, window, cx))
                    .ok();
            },
            cx,
        )
    };
    command_submenu(NEW_REQUEST_MENU, &NEW_REQUEST_COMMANDS, window, cx, add)
}

// The Export row's submenu for `node`'s collection: each export, run on that collection.
fn export_submenu(
    view: &WeakEntity<Sidebar>,
    node: &Node,
    window: &mut Window,
    cx: &mut App,
) -> Entity<PopupMenu> {
    let (view, node) = (view.clone(), node.clone());
    PopupMenu::build(window, cx, move |sub, _, cx| {
        let exports = menu_entries(node.kind).iter().filter(|e| e.is_export());
        exports.fold(sub, |sub, &choice| {
            let (view, node) = (view.clone(), node.clone());
            ui::MenuLine::new(choice.label()).add_to(
                sub,
                ui::SIDEBAR_ROW_KEYS,
                move |_, window, cx| {
                    view.update(cx, |s, cx| s.choose(&node, choice, window, cx))
                        .ok();
                },
                cx,
            )
        })
    })
}

// The words of a muted row; an empty collection's root also names the key for a new request.
fn empty_text(n: &Node, cx: &App) -> SharedString {
    if n.kind != NodeKind::Empty || !n.path.is_root() {
        return n.name.clone().into();
    }
    match ui::primary_key(&crate::keymap::NewRequest, cx) {
        Some(key) => format!("{}. New request ({})", n.name, Kbd::format(&key)).into(),
        None => format!("{}.", n.name).into(),
    }
}

/// The note under a scratch-only sidebar.
pub const SCRATCH_HINT: &str = "Unsaved requests; save to keep them in a collection";

// What a modifier click means: Some(true) toggles (secondary wins), Some(false) extends a range.
fn click_kind(m: &Modifiers) -> Option<bool> {
    if crate::shortcuts::is_secondary(m) {
        Some(true)
    } else {
        m.shift.then_some(false)
    }
}

/// The active selection as the rows see it while rendering: its collection, its top-level items
/// in sidebar order, and every member path.
struct DragSet {
    root: PathBuf,
    items: Vec<ItemPath>,
    members: std::collections::HashSet<ItemPath>,
}

/// Makes `item` a drop target, filled when `mark` is on its inside, and a drag source when its row
/// can move; invalid and example rows take neither part, and an Empty row is a target only.
fn drag_and_drop(
    item: ListItem,
    n: &Node,
    mark: Option<&Hover>,
    set: Option<&std::rc::Rc<DragSet>>,
    view: &WeakEntity<Sidebar>,
    cx: &App,
) -> ListItem {
    if matches!(
        n.kind,
        NodeKind::Invalid
            | NodeKind::Broken
            | NodeKind::BrokenFile
            | NodeKind::Example
            | NodeKind::UnsavedGroup
            | NodeKind::Draft
    ) {
        return item;
    }
    // The kit paints the selected row's own fill over the first of these, but not over a
    // drag-over style, which in turn goes while a key press hides what the pointer is over.
    let item = item.when(mark.is_some_and(|m| m.zone == DropZone::Inside), |i| {
        let fill = cx.theme().drop_target;
        i.bg(fill)
            .drag_over::<DraggedRow>(move |style, _, _, _| style.bg(fill))
    });
    let item = if matches!(
        n.kind,
        NodeKind::Folder | NodeKind::Request | NodeKind::Opaque
    ) {
        // A member grabs the whole set; any other row ends the set when its drag starts.
        let member = set.filter(|s| s.root == n.root && s.members.contains(&n.path));
        let dragged = match member {
            Some(s) => {
                // A member under a selected folder travels as that folder.
                let grab = s
                    .items
                    .iter()
                    .find(|i| crate::stale::is_within(&n.path, i))
                    .cloned()
                    .unwrap_or_else(|| n.path.clone());
                DraggedRow::for_set(n.root.clone(), grab, &s.items)
            }
            None => DraggedRow::new(n.root.clone(), n.path.clone(), n.name.clone().into()),
        };
        let ends_set = set.is_some() && member.is_none();
        let owner = view.clone();
        item.on_drag(dragged, move |d: &DraggedRow, grab, window, cx| {
            let label = cx.new(|_| DragPreview {
                name: ui::display_safe_shared(d.name.clone()),
                grab,
            });
            let started = |s: &mut Sidebar, cx: &mut Context<Sidebar>| {
                if ends_set {
                    s.clear_multi(cx);
                }
                s.drag_started(d.clone(), label.downgrade(), window, cx);
            };
            owner.update(cx, started).ok();
            label
        })
    } else {
        item
    };
    let (dropped, node, drawn) = (view.clone(), n.clone(), mark.cloned());
    item.on_drop(move |d: &DraggedRow, window, cx| {
        dropped
            .update(cx, |s, cx| s.drop_on(&node, d, drawn.as_ref(), window, cx))
            .ok();
    })
}

/// The chevron a folder row shows: down when expanded, right otherwise.
pub fn chevron_icon(expanded: bool) -> IconName {
    if expanded {
        IconName::ChevronDown
    } else {
        IconName::ChevronRight
    }
}

/// The folder icon a folder row shows: open when expanded.
pub fn folder_icon(expanded: bool) -> IconName {
    if expanded {
        IconName::FolderOpen
    } else {
        IconName::Folder
    }
}

/// The borders of a selected row's overlay: a 2 px left edge and nothing else.
pub fn selection_edges() -> Edges<Pixels> {
    Edges {
        top: px(0.),
        right: px(0.),
        bottom: px(0.),
        left: px(2.),
    }
}

/// The selected row's edge colour: the accent while the tree holds focus, otherwise the muted
/// text colour, which stays visible on the selected fill in both themes.
pub fn selection_edge_color(tree_focused: bool, cx: &App) -> Hsla {
    let theme = cx.theme();
    if tree_focused {
        theme.primary
    } else {
        theme.muted_foreground
    }
}

/// The selected row's left edge, drawn with `selection_edges` widths in `selection_edge_color`.
fn selection_overlay(id: &SharedString, tree_focused: bool, cx: &App) -> impl IntoElement + use<> {
    let kind = if tree_focused { "focus-edge" } else { "edge" };
    let edges = selection_edges();
    div()
        .id(marker_id(kind, id))
        .test_support()
        .absolute()
        .inset_0()
        .map(|mut d| {
            let widths = &mut d.style().border_widths;
            widths.top = Some(edges.top.into());
            widths.right = Some(edges.right.into());
            widths.bottom = Some(edges.bottom.into());
            widths.left = Some(edges.left.into());
            d
        })
        .border_color(selection_edge_color(tree_focused, cx))
}

/// The line in a row for its ancestor at depth `k`, as high as the row and centred under that
/// ancestor's chevron.
fn guide_line(id: &SharedString, k: usize, cx: &App) -> impl IntoElement + use<> {
    let chevron = style::SPACE_2 + style::SPACE_3 * k as f32;
    div()
        .id(marker_id(&format!("guide-{k}"), id))
        .test_support()
        .absolute()
        .top_0()
        .bottom_0()
        .left(chevron + style::SPACE_4 * 0.5)
        .w(px(1.))
        .bg(cx.theme().border)
}

/// The outline of the row a right-click menu acts on, in the focus accent so it reads apart
/// from the selection's left edge.
fn menu_target_overlay(id: &SharedString, cx: &App) -> impl IntoElement + use<> {
    div()
        .id(marker_id("menu-target", id))
        .test_support()
        .absolute()
        .inset_0()
        .border_1()
        .border_color(selection_edge_color(true, cx))
}

/// A row's marker element, found in tests by `marker_id(kind, node)`.
fn marker(kind: &str, n: &Node) -> impl ParentElement + Styled + IntoElement + use<> {
    div().id(marker_id(kind, &n.id)).test_support().flex_none()
}

/// The examples chevron of a request row: flips the request's expansion without selecting or
/// opening it.
fn examples_toggle(n: &Node, view: &WeakEntity<Sidebar>, cx: &App) -> impl IntoElement + use<> {
    let (view, id) = (view.clone(), n.id.clone());
    let tip = if n.expanded {
        "Hide examples"
    } else {
        "Show examples"
    };
    ui::icon_button(
        marker_id("examples-toggle", &n.id),
        chevron_icon(n.expanded),
        tip,
        None,
        cx,
    )
    .xsmall()
    // Off the Tab order; Right and Left on the row open and close its examples.
    .tab_stop(false)
    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
    .on_click(move |_, window, cx| {
        cx.stop_propagation();
        view.update(cx, |s, cx| s.toggle_expanded(&id, window, cx))
            .ok();
    })
}

/// The run button's tooltip: the registry label of `command` and the Shift+Enter key, which
/// runs the selected row from the tree.
pub fn run_tooltip(command: &str, cx: &App) -> ui::KeyTip {
    ui::KeyTip::new(label(command), &RunSelected, cx)
}

/// A ghost run button `id` for collection or folder row `n`, tooltip the registry label of
/// `command`; it swallows the press and the click so the row neither toggles nor selects.
fn run_button(
    cx: &App,
    id: impl Into<ElementId>,
    command: &str,
    entry: MenuEntry,
    n: &Node,
    view: &WeakEntity<Sidebar>,
) -> ui::IconButton {
    let (view, node) = (view.clone(), n.clone());
    // Off the Tab order so a big tree is one stop; Shift+Enter runs the selected row instead.
    let button = ui::key_icon_button(id, IconName::Play, run_tooltip(command, cx), cx);
    row_sized(button, cx)
        .tab_stop(false)
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            view.update(cx, |s, cx| s.choose(&node, entry, window, cx))
                .ok();
        })
}

/// `button` as a square that leaves 1 px of its sidebar row free above and below.
fn row_sized(button: ui::IconButton, cx: &App) -> ui::IconButton {
    ui::square_button(button, style::sidebar_row(cx) - style::SPACE_0)
}

/// Holds a row's actions, drawn while the row is `selected`, hovered, or an action holds
/// focus. The opacity sits on the slot, so a click on a transparent button still lands.
fn run_slot(actions: impl IntoElement, selected: bool) -> RunSlot {
    RunSlot {
        button: actions.into_any_element(),
        selected,
        hovered: false,
        overlay: false,
    }
}

#[derive(IntoElement)]
struct RunSlot {
    button: AnyElement,
    selected: bool,
    hovered: bool,
    overlay: bool,
}

impl RunSlot {
    /// Whether the pointer is over the row, which the slot cannot see at layout time.
    fn hovered(mut self, hovered: bool) -> Self {
        self.hovered = hovered;
        self
    }

    /// Float the slot over the row's right edge instead of reserving width, so the name can
    /// use the space at rest; the slot paints the row's fill to cover what lies under it.
    fn overlay(mut self) -> Self {
        self.overlay = true;
        self
    }
}

impl RenderOnce for RunSlot {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        // A focus handle that is no tab stop, only to see focus on the button.
        let focus = window
            .use_keyed_state("run-focus", cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        let shown = self.selected || self.hovered || focus.contains_focused(window, cx);
        let fill = if self.selected {
            cx.theme().list_active
        } else {
            cx.theme().list_hover
        };
        div()
            .flex_none()
            .flex()
            .items_center()
            // While the button shows it takes its own room in the row, so the name ends in its
            // ellipsis before it; hidden, it floats and the name may run underneath.
            .when(self.overlay && !shown, |d| {
                d.absolute().right_0().top_0().bottom_0().bg(fill)
            })
            .when(!shown, |d| {
                d.opacity(0.).group_hover(ROW_GROUP, |s| s.opacity(1.))
            })
            .child(div().track_focus(&focus).child(self.button))
    }
}

/// An example row: its icon in the method column, then its name.
fn example_row(n: &Node) -> gpui_kit::Div {
    h_flex()
        .gap(style::SPACE_1)
        .min_w_0()
        .child(example_lead(n))
        .child(div().truncate().child(n.shown_name()))
}

/// An example row's blank chevron slot and its icon, which stand before its name.
fn example_lead(n: &Node) -> gpui_kit::Div {
    h_flex()
        .gap(style::SPACE_1)
        .child(div().w(style::SPACE_4).flex_none())
        .child(
            marker("icon", n)
                .w(style::METHOD_COLUMN)
                .flex()
                .justify_end()
                .child(Icon::new(IconName::Bookmark).small()),
        )
}

/// The expand chevron of a collection or folder row, centred in the leading slot.
fn chevron_slot(n: &Node) -> impl IntoElement + use<> {
    let slot = div().w(style::SPACE_4).flex_none().flex().justify_center();
    marker("chevron", n).child(slot.child(Icon::new(chevron_icon(n.expanded)).small()))
}

/// Says a request of `kind` cannot be sent yet. One note per kind, so repeated opens do not
/// stack copies of it.
pub(crate) fn show_unsupported(kind: Unsupported, window: &mut Window, cx: &mut App) {
    let notice = kind.notice();
    let note = ui::info_toast(notice)
        .id1::<Unsupported>(kind.tag())
        .content(move |_, _| {
            div()
                .id("unsupported-note")
                .test_support()
                .aria_label(notice)
                .into_any_element()
        });
    window.push_toast(note, cx);
}

/// The left part of a folder, request or opaque row. Folders lead with a chevron and their
/// icon; a request with examples puts its `toggle` in the chevron's slot; other rows leave
/// the slot empty, with the same gap, so folder icons and method tags start in one column.
fn item_row(
    n: &Node,
    toggle: Option<gpui_kit::AnyElement>,
    paints: &ui::TagPaints,
    muted: Hsla,
    cx: &App,
) -> gpui_kit::Div {
    let row = h_flex()
        .gap(style::SPACE_1)
        .min_w_0()
        .child(item_lead(n, toggle, paints));
    let name = marker("name", n)
        .flex_shrink(1.)
        .min_w_0()
        .child(div().truncate().child(n.shown_name()));
    let Some(hint) = n.shown_hint() else {
        return row.child(name);
    };
    if n.kind == NodeKind::Draft {
        // The name and the folder wrap in a box one row high, so a folder without room for a
        // readable part drops to a second line, which is clipped. Its space is its own, so a
        // folder that is not shown costs the name nothing.
        let height = style::sidebar_row(cx);
        let whole = hint.chars().count() <= DRAFT_FOLDER_WHOLE;
        let folder = marker("draft-folder", n)
            .overflow_hidden()
            .text_xs()
            .text_color(muted)
            .child(div().pl(style::SPACE_1).truncate().child(hint));
        let folder = h_flex().h(height).map(|slot| match whole {
            true => slot.flex_none().child(folder),
            false => slot
                .flex_grow(1.)
                .flex_shrink(1.)
                .flex_basis(DRAFT_FOLDER_MIN)
                .min_w(DRAFT_FOLDER_MIN)
                .child(folder.flex_1().min_w_0()),
        });
        let line = h_flex()
            .flex_1()
            .flex_wrap()
            .content_start()
            .min_w_0()
            .h(height)
            .overflow_hidden()
            .child(h_flex().h(height).min_w_0().child(name))
            .child(folder);
        return row.flex_1().child(line);
    }
    // The file name tells apart two sibling requests that share a name.
    row.child(name).child(
        marker("file", n)
            .flex_none()
            .text_xs()
            .text_color(muted)
            .child(hint),
    )
}

/// What stands before a folder or request row's name: the chevron slot, then the folder icon
/// or the method tag. A rename field takes the name's place after it.
fn item_lead(
    n: &Node,
    toggle: Option<gpui_kit::AnyElement>,
    paints: &ui::TagPaints,
) -> gpui_kit::Div {
    let slot = || div().w(style::SPACE_4).flex_none().flex().justify_center();
    if n.kind == NodeKind::Folder {
        h_flex()
            .gap(style::SPACE_1)
            .child(chevron_slot(n))
            .child(marker("icon", n).child(Icon::new(folder_icon(n.expanded)).small()))
    } else {
        let method = match n.method_tag() {
            // The tag, a method or the kind of a request the app cannot send yet, is named for
            // assistive tools.
            Some(tag) => div()
                .id(marker_id("method", &n.id))
                .test_support()
                .flex_none()
                .aria_label(tag.label().clone())
                .child(tag.record(paints, n.id.clone()))
                .into_any_element(),
            None => div().w(style::METHOD_COLUMN).flex_none().into_any_element(),
        };
        h_flex()
            .gap(style::SPACE_1)
            .child(slot().children(toggle))
            .child(method)
    }
}

/// A row's content: `lead` on the left and `row_suffix` for `n` at the right edge.
fn with_suffix(
    lead: gpui_kit::Div,
    n: &Node,
    git: &HashMap<PathBuf, Arc<GitChanges>>,
    rolled: bool,
    cx: &App,
) -> gpui_kit::Div {
    h_flex()
        .w_full()
        .justify_between()
        .gap(style::SPACE_1)
        .child(lead)
        .child(row_suffix(n, git_change(git, n), rolled, cx))
}

/// The git change of a request row's file or a folder row's `folder.yml`; other rows have none.
fn git_change<'a>(git: &'a HashMap<PathBuf, Arc<GitChanges>>, n: &Node) -> Option<&'a GitChange> {
    let folder = match n.kind {
        NodeKind::Request => false,
        NodeKind::Folder => true,
        _ => return None,
    };
    git.get(&n.root)?
        .get(&git_status::item_file(&n.path, folder))
}

// Marks `node` and the rows under it whose edits are held back, whose secret is not stored yet
// or that are being typed in; their documents read as saved, so the built rows do not show it.
fn mark_waiting(node: &mut Node, snapshot: &CollectionSnapshot) {
    if snapshot.stale.is_empty()
        && snapshot.secrets_unsaved.is_empty()
        && snapshot.typing.is_empty()
    {
        return;
    }
    let target = match node.kind {
        NodeKind::Request => Some(Target::Request(node.path.clone())),
        NodeKind::Folder => Some(Target::Folder(node.path.clone())),
        NodeKind::Collection => Some(Target::Collection),
        _ => None,
    };
    node.dirty |= target.is_some_and(|t| snapshot.is_unsaved(&t));
    for child in &mut node.children {
        mark_waiting(child, snapshot);
    }
}

/// The ids of the folder and collection rows with a changed or unsaved request or folder
/// somewhere inside, expanded or not.
fn rolled_up(nodes: &[Node], git: &HashMap<PathBuf, Arc<GitChanges>>) -> HashSet<SharedString> {
    // Whether anything under `nodes` is changed or unsaved, adding each ancestor on the way
    // back up so one pass covers every depth.
    fn walk(
        nodes: &[Node],
        git: &HashMap<PathBuf, Arc<GitChanges>>,
        out: &mut HashSet<SharedString>,
    ) -> bool {
        let mut any = false;
        for n in nodes {
            if !matches!(
                n.kind,
                NodeKind::Request | NodeKind::Folder | NodeKind::Collection
            ) {
                continue;
            }
            let inside = walk(&n.children, git, out);
            if inside && n.kind != NodeKind::Request {
                out.insert(n.id.clone());
            }
            any |= inside || n.dirty || git_change(git, n).is_some();
        }
        any
    }
    let mut out = HashSet::new();
    walk(nodes, git, &mut out);
    out
}

/// The right edge of a row: a deleted or invalid file's disk marker, the git letter (named in
/// words by its label and tooltip so colour never carries it alone), then the dirty dot, in
/// the tabs' order.
fn row_suffix(n: &Node, change: Option<&GitChange>, rolled: bool, cx: &App) -> gpui_kit::Div {
    let text = |kind, label: &'static str, color| marker(kind, n).text_color(color).child(label);
    let disk = match n.disk {
        DiskState::Removed => Some(text("removed", "deleted", cx.theme().muted_foreground)),
        DiskState::Broken => Some(text("broken", "invalid", cx.theme().danger)),
        _ => None,
    };
    h_flex()
        .flex_none()
        .gap(style::SPACE_2)
        .children(disk)
        .children(rolled.then(|| ui::rollup_dot(marker_id("rollup", &n.id).into())))
        .children(change.map(|change| ui::git_letter(marker_id("git", &n.id).into(), change, cx)))
        .children(
            n.dirty
                .then(|| ui::dirty_dot(marker_id("dirty", &n.id)).test_support()),
        )
}

/// The refusal for renaming `path` of `root` from `old` to `name` when a sibling of the same
/// kind already shows that name, which would leave two rows alike. Folders clash only with
/// folders, request files with request files; a blank or unchanged name never clashes.
pub fn name_clash(
    workspace: &Workspace,
    root: &Path,
    path: &ItemPath,
    old: &str,
    name: &str,
    cx: &App,
) -> Option<String> {
    if name.is_empty() || name == old {
        return None;
    }
    let snapshot = workspace.snapshot(root, cx)?;
    let rows = &snapshot.content.rows;
    let folder = rows.iter().find(|row| row.path == *path)?.kind == RowKind::Folder;
    let parent = path.parent()?;
    rows.iter().find(|row| {
        row.path != *path
            && row.path.parent().as_ref() == Some(&parent)
            && (row.kind == RowKind::Folder) == folder
            && row.name == name
    })?;
    let place = if parent.is_root() {
        collection_name(root, Some(&*snapshot))
    } else {
        rows.iter().find(|row| row.path == parent)?.name.clone()
    };
    let what = if folder { "folder" } else { "request" };
    Some(format!(
        "A {what} named \"{name}\" is already in \"{place}\""
    ))
}

/// The collection's label by the shared rule, from the in-memory snapshot.
fn collection_name(root: &Path, snapshot: Option<&CollectionSnapshot>) -> String {
    let name = snapshot.and_then(|s| s.content.collection.name.as_deref());
    crate::workspace::label_or_dir(name, root).to_string()
}

/// Every node by id, without its children, for the row renderer and handlers.
fn index(nodes: &[Node], out: &mut HashMap<SharedString, Node>) {
    for n in nodes {
        index(&n.children, out);
        out.insert(
            n.id.clone(),
            Node {
                children: Vec::new(),
                ..n.clone()
            },
        );
    }
}

// The tree row a tab stands for: a request's or folder's own row, or the collection's root
// row for its settings. Other tabs leave the selection where it is.
fn tab_row(kind: &TabKind) -> Option<ItemPath> {
    match kind {
        TabKind::Request(path) | TabKind::Folder(path) => Some(path.clone()),
        TabKind::Collection => Some(ItemPath::root()),
        _ => None,
    }
}

/// A failed request file's name without its `.yml`, as its rename starts.
fn broken_stem(path: &ItemPath) -> &str {
    let name = path.file_name();
    name.strip_suffix(".yml").unwrap_or(name)
}
