//! The command palette: one registry naming every app action with its group, label and the
//! key context its binding lives in, and the mapping between registry entries and the kit's
//! grouped index paths, and the dialog that shows them. A "Requests" group after the
//! registry lists the open collections' requests.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use apinata_core::{ItemPath, RequestKind};

use gpui_kit::base::TestTextExt as _;
use gpui_kit::base::actions::Cancel;
use gpui_kit::component::command::{Command, CommandGroup, CommandItem, CommandState};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::{ActiveTheme as _, IndexPath, WindowExt as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Action, AnyElement, App, AppContext as _, AsKeystroke as _, Entity, FocusHandle,
    Focusable as _, InteractiveElement, IntoElement as _, KeyBindingContextPredicate, KeyContext,
    ParentElement as _, Pixels, SharedString, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, Window, actions, div, px,
};

use crate::body_node::{
    AssertCaretJsonValue, CopyCaretJsonPath, CopyCaretJsonValue, SetCaretJsonVariable,
};
use crate::commands::{binds_in_shell, registry};
use crate::dialog_focus::ReturnTo;
use crate::export::ShowLastExportReport;
use crate::keymap::{
    DiscardChanges, OpenCollectionSettings, RedoActive, RunCollection, RunFolder, SHELL_CONTEXT,
    SaveActive, ToggleOrientation, UndoActive,
};
use crate::mock_server::MockState;
use crate::path_display;
use crate::percent_codec::{PercentDecode, PercentEncode};
use crate::request_editor::CancelRequest;
use crate::shell::{
    InitGitRepository, PullBranch, PushBranch, ShowChanges, ShowTeamSync, SwitchBranch,
    ToggleMockServer,
};
use crate::sidebar::menu::MenuEntry;
use crate::sidebar::{
    CloneSelected, CloseSelectedDraft, CopyPath, CopyRelativePath, FolderSettings, RedoInTree,
    RenameSelected, RunSelected, SaveSelectedDraft, ShowInFileManager, Sidebar, UndoDelete,
};
use crate::snapshot::{RowKind, Unsupported};
use crate::style;
use crate::tab_area::{
    ActivateLastTab, ActivateNextTab, ActivatePrevTab, BeautifyBody, BeautifyQuery, CloseAllTabs,
    CloseOtherTabs, CloseSavedTabs, CloseTab, CloseTabsToTheLeft, CloseTabsToTheRight, Compare,
    ConvertToGraphql, ConvertToHttp, CopyAsCurl, DuplicateTab, ExportHar, GenerateCode, GoBack,
    GoForward, MinifyBody, PinTab, RecheckAssertions, ReopenClosedTab, RevealInSidebar, SaveAll,
    SaveAsExample, SendActive, StopActive, TabArea, UnpinTab,
};
use crate::tabs::{TabId, TabKind};
use crate::updates::CheckForUpdates;
use crate::workspace::Workspace;
use crate::zoom;

actions!(
    apinata,
    [
        /// Opens the command palette.
        OpenCommandPalette,
        /// Opens the palette on the open collections' requests alone.
        GoToRequest,
        /// Opens the tab switcher: open tabs by visit, then recently closed ones.
        SwitchTab,
        /// Opens the picker of recent collections that are not open.
        OpenRecent,
        /// Asks, then empties the recent collections list.
        ClearRecentCollections,
        /// Removes the recent picker's highlighted row from the recent collections.
        RemoveSelectedRecent
    ]
);

/// The recent picker's key context, where Shift+Delete removes the highlighted row.
pub const RECENT_PICKER_CONTEXT: &str = "RecentPicker";

/// What a recent collection whose folder is gone says in its row.
pub const FOLDER_NOT_FOUND: &str = "Folder not found";

/// A request the palette offers.
#[derive(Debug, Clone, PartialEq)]
pub struct RequestEntry {
    /// The root of the collection the request belongs to.
    pub root: PathBuf,
    /// The request's path in its collection.
    pub path: ItemPath,
    /// The row's text, the request's name; also what the filter matches.
    pub label: String,
    /// The name of the request's collection.
    pub collection: String,
    /// The part of the collection's folder path that tells it apart from another open
    /// collection showing the same name; `None` when no other one does.
    pub hint: Option<String>,
    /// The folders holding the request, outermost first, by their directory names.
    pub folders: Vec<String>,
    /// The kind of a request the app lists but cannot send yet; `None` for one it can.
    pub unsupported: Option<Unsupported>,
    /// The request's HTTP method as written in its file; `None` for a kind it cannot send.
    pub method: Option<String>,
}

impl RequestEntry {
    /// The collection name and the folders holding the request, joined by " / ".
    pub fn detail(&self) -> String {
        std::iter::once(&self.collection)
            .chain(&self.folders)
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(" / ")
    }
}

/// Opens a request as a kept tab; the Shell handles it.
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = apinata, no_json)]
pub struct OpenRequest {
    /// The root of the request's collection.
    pub root: PathBuf,
    /// The request's path in its collection.
    pub path: ItemPath,
}

/// Opens the recent collection at `root`; the Shell handles it.
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = apinata, no_json)]
pub struct OpenRecentCollection {
    /// The collection's root folder.
    pub root: PathBuf,
}

/// Drops `root` from the recent collections, leaving it open if it is; the Shell handles it.
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = apinata, no_json)]
pub struct RemoveRecent {
    /// The collection's root folder.
    pub root: PathBuf,
}

/// A row of the recent collection picker.
#[derive(Debug, Clone, PartialEq)]
pub struct RecentEntry {
    /// The collection's root folder, opened on confirm.
    pub root: PathBuf,
    /// The collection's name; also what the filter matches.
    pub name: String,
    /// The part of the folder path that tells it apart from another open or recent collection
    /// with the same name; `None` when no other one has it.
    pub hint: Option<String>,
    /// Whether the folder was gone when last checked.
    pub missing: bool,
}

/// What a tab switcher row stands for.
#[derive(Debug, Clone, PartialEq)]
pub enum TabTarget {
    /// An open tab, activated on confirm.
    Open(TabId),
    /// A closed tab of `kind` in the collection at the root, reopened on confirm.
    Closed(PathBuf, TabKind),
}

/// A tab switcher row.
#[derive(Debug, Clone, PartialEq)]
pub struct TabSwitchEntry {
    /// The tab's title, as its tab shows it; also what the filter matches.
    pub label: String,
    /// The name of the tab's collection, shown muted after the title.
    pub collection: String,
    /// The tab the row activates or reopens.
    pub target: TabTarget,
}

/// Every request row of every open collection, collections in open order and rows in
/// snapshot order, WebSocket and gRPC rows among them; folders and other opaque files are
/// left out.
pub fn request_entries(ws: &Workspace, cx: &App) -> Vec<RequestEntry> {
    let hints = ws.collection_hints(cx);
    let mut entries = Vec::new();
    for collection in ws.collections() {
        let root = collection.root();
        let Some(snapshot) = ws.snapshot(root, cx) else {
            continue;
        };
        let name = ws.collection_name(root, cx);
        for row in snapshot.content.rows.iter() {
            let listed = match row.kind {
                RowKind::Request => true,
                RowKind::Opaque => row.unsupported.is_some(),
                RowKind::Folder => false,
            };
            if !listed {
                continue;
            }
            let path = row.path.as_str();
            let folders = path.rsplit_once('/').map(|(dirs, _)| dirs);
            entries.push(RequestEntry {
                root: root.to_path_buf(),
                path: row.path.clone(),
                label: row.name.clone(),
                collection: name.to_string(),
                hint: hints.get(root).cloned(),
                folders: (folders.into_iter())
                    .flat_map(|d| d.split('/'))
                    .map(str::to_owned)
                    .collect(),
                unsupported: row.unsupported,
                method: (snapshot.content.requests.get(&row.path)).map(|r| r.method.clone()),
            });
        }
    }
    entries
}

// The kit sections of the Requests group: it leads when the query names requests better than
// any command, else it follows every registry group. Both slots always exist, so a section
// keeps its meaning when the order flips; the unused one is empty and hidden.
const LEADING_REQUESTS: usize = 0;
fn requests_section() -> usize {
    PaletteGroup::ALL.len() + 2
}

/// The kit section of the "Recently used" group, between the leading Requests slot and the
/// registry's groups.
pub const RECENT_SECTION: usize = 1;

/// Splits `items` into the entries `recent` names, in its order, and the rest. An id with no
/// entry in `items`, unknown or hidden now, is skipped.
pub fn split_recent(
    items: Vec<PaletteEntry>,
    recent: &[String],
) -> (Vec<PaletteEntry>, Vec<PaletteEntry>) {
    let (mut first, rest): (Vec<_>, Vec<_>) =
        (items.into_iter()).partition(|e| recent.iter().any(|id| id == e.id));
    first.sort_by_key(|e| recent.iter().position(|id| id == e.id));
    (first, rest)
}

// How well `query` (lowercase) matches `label`: 0 when the label starts with it, 1 when a later
// word does, 2 when it only sits inside a word; `None` when the label does not contain it.
fn match_rank(label: &str, query: &str) -> Option<u8> {
    let label = label.to_lowercase();
    (label.match_indices(query))
        .map(|(at, _)| match label[..at].chars().next_back() {
            None => 0,
            Some(c) if !c.is_alphanumeric() => 1,
            Some(_) => 2,
        })
        .min()
}

// Whether the Requests group leads for `query`: some request matches at least as well as every
// matching command, and no command starts with the query, so command-only queries keep order.
fn requests_lead(items: &[PaletteEntry], requests: &[RequestEntry], query: &str) -> bool {
    let query = query.trim().to_lowercase();
    let best_request = (requests.iter())
        .filter_map(|r| match_rank(&r.label, &query))
        .min();
    let best_command = (items.iter())
        .flat_map(|e| std::iter::once(e.label).chain(e.keywords.iter().copied()))
        .filter_map(|text| match_rank(text, &query))
        .min();
    matches!((best_request, best_command), (Some(r), Some(c)) if c > 0 && r <= c)
}

// The list's height cap, the kit list's row sizes and its padding at the 13 px UI base; the
// kit rows are rem-sized, so `list_height` scales them by the rem.
const PALETTE_LIST_HEIGHT: f32 = 315.;
// The query input's row above the list, its measured height at the base size rounded up.
const INPUT_ROW: f32 = 27.;
const HEADING_ROW: f32 = 26.;
const ITEM_ROW: f32 = 28.5;
const LIST_PADDING: f32 = 3.25;

/// A palette section; the variants are in display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaletteGroup {
    /// Opening, creating and importing collections and requests.
    Collection,
    /// Acting on the open request or the sidebar selection.
    Request,
    /// Moving between and closing tabs.
    Tabs,
    /// Layout and window-level views.
    View,
    /// Environments of the current collection.
    Environment,
    /// Changing the focused field's selected text.
    Edit,
}

impl PaletteGroup {
    /// Every group, in display order.
    pub const ALL: [PaletteGroup; 6] = [
        PaletteGroup::Collection,
        PaletteGroup::Request,
        PaletteGroup::Tabs,
        PaletteGroup::View,
        PaletteGroup::Environment,
        PaletteGroup::Edit,
    ];

    /// The group's heading.
    pub fn label(self) -> &'static str {
        match self {
            PaletteGroup::Collection => "Collection",
            PaletteGroup::Request => "Request",
            PaletteGroup::Tabs => "Tabs",
            PaletteGroup::View => "View",
            PaletteGroup::Environment => "Environment",
            PaletteGroup::Edit => "Edit",
        }
    }
}

/// One palette row: the action it runs and where its key binding lives.
pub struct PaletteEntry {
    /// The registry command's id.
    pub id: &'static str,
    /// The section the row appears in.
    pub group: PaletteGroup,
    /// The row's text, also what the filter matches.
    pub label: &'static str,
    /// Further words the filter matches.
    pub keywords: &'static [&'static str],
    /// The action dispatched when the row is chosen.
    pub action: Box<dyn Action>,
    /// The key context the action is bound in, for looking up its key hint.
    pub context: &'static str,
    /// The one pane the command works in, named beside its key; None when it works anywhere.
    pub area: Option<&'static str>,
}

/// Which state-dependent commands currently have something to do; the palette lists a
/// command only when its flag is set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Availability {
    /// "Run selected requests": several rows, or a folder or collection row, are selected.
    pub run_selected: bool,
    /// "Close to the left": the active tab has an unpinned tab before it.
    pub close_to_left: bool,
    /// "Close to the right": the active tab has an unpinned tab after it.
    pub close_to_right: bool,
    /// "Duplicate tab": the active tab shows a request.
    pub duplicate_tab: bool,
    /// "Reveal in sidebar": the active tab has a sidebar row.
    pub reveal: bool,
    /// "Close other tabs": an unpinned tab other than the active one is open.
    pub close_others: bool,
    /// "Reopen closed tab": a closed tab is waiting.
    pub reopen_closed: bool,
    /// "Stop": the active tab's response is streaming.
    pub stop: bool,
    /// "Cancel request": the active tab's request is running.
    pub cancel: bool,
    /// "Discard changes": the active tab holds edits to revert to a saved file.
    pub discard: bool,
    /// "Save all": some tab holds unsaved edits.
    pub save_all: bool,
    /// "Beautify" and "Minify": the active body is non-empty JSON or XML.
    pub beautify: bool,
    /// "Beautify query": the active request is GraphQL with a non-blank query.
    pub beautify_query: bool,
    /// "Close tab", Save, Undo and Redo: some tab is open.
    pub has_tabs: bool,
    /// Send, the copy and export commands and the JSON caret commands: the active tab is a
    /// request tab, a draft included.
    pub request_tab: bool,
    /// "Save response as example", "Export as HAR", "Compare response" and "Re-check
    /// assertions": the active request tab shows a response.
    pub has_response: bool,
    /// "Copy as curl" and "Generate code": the active tab is a request tab, or the tree holds
    /// focus on one request row, which they then act on; never a WebSocket request.
    pub request_target: bool,
    /// "Convert to GraphQL": the active tab is a saved HTTP request, or from the tree, the
    /// selected request is.
    pub to_graphql: bool,
    /// "Convert to HTTP": the active tab is a saved GraphQL request, or from the tree, the
    /// selected request is.
    pub to_http: bool,
    /// "Folder settings": one folder row is selected.
    pub folder_settings: bool,
    /// "Save selected draft": one draft row is selected.
    pub save_draft: bool,
    /// "Close selected draft": one draft row is selected.
    pub close_draft: bool,
    /// "Rename": no sidebar rename is already under way.
    pub rename_idle: bool,
    /// "Close all tabs": an unpinned tab is open.
    pub close_all: bool,
    /// "Pin tab": the active tab is not pinned.
    pub pin: bool,
    /// "Unpin tab": the active tab is pinned.
    pub unpin: bool,
    /// The collection-scoped commands: a collection, or scratch work, is open.
    pub collection_open: bool,
    /// "Rename": one row is selected and its menu offers Rename.
    pub rename: bool,
    /// "Duplicate selected": one row is selected and its menu offers Duplicate.
    pub duplicate: bool,
    /// "Show in file manager": one row is selected and its menu offers it.
    pub show_in_file_manager: bool,
    /// "Copy path": one row is selected and its menu offers it.
    pub copy_path: bool,
    /// "Copy relative path": one row is selected and its menu offers it.
    pub copy_relative_path: bool,
    /// "Close saved tabs": an unpinned tab without unsaved edits is open.
    pub close_saved: bool,
    /// "Next tab" and "Previous tab": at least two tabs are open.
    pub multi_tab: bool,
    /// "Last tab": the active tab is not already the last one.
    pub not_last: bool,
    /// "Go back": an earlier visited tab is open or can reopen.
    pub go_back: bool,
    /// "Go forward": a later visited tab is open or can reopen.
    pub go_forward: bool,
    /// "Undo in sidebar": the tree has a delete, move or rename to undo.
    pub undo_delete: bool,
    /// "Redo in sidebar": the tree has a step Ctrl+Z took back.
    pub redo_in_sidebar: bool,
    /// "Switch branch" and "Show changes": the current collection sits in a git repository.
    pub git_repo: bool,
    /// "Initialise git repository": the current collection is outside any repository, git is
    /// installed and no `.git` sits at its root.
    pub git_init: bool,
    /// "Pull from remote" and "Push to remote": in a git repository, and not a team collection,
    /// which syncs on its own.
    pub git_sync: bool,
    /// "Check for updates": this build has an update source.
    pub updates: bool,
    /// "Toggle layout": the active request has room to show side by side.
    pub side_by_side: bool,
    /// The mock command reads "Stop mock server": the current collection's mock runs.
    pub mock_on: bool,
    /// "Team sync…": the current collection syncs with a team server.
    pub team_sync: bool,
    /// "Last export report": an export in this session left a report.
    pub last_export: bool,
    /// Percent-encode and Percent-decode: a field that allows them holds focus and a selection.
    pub selection_codec: bool,
    /// "Clear recent collections": a recent collection that is not open is listed.
    pub recents: bool,
}

impl Availability {
    /// Every command available.
    pub fn all() -> Self {
        Availability {
            run_selected: true,
            close_to_left: true,
            close_to_right: true,
            duplicate_tab: true,
            reveal: true,
            close_others: true,
            reopen_closed: true,
            go_back: true,
            go_forward: true,
            stop: true,
            cancel: true,
            discard: true,
            save_all: true,
            beautify: true,
            beautify_query: true,
            has_tabs: true,
            request_tab: true,
            has_response: true,
            request_target: true,
            to_graphql: true,
            to_http: true,
            folder_settings: true,
            save_draft: true,
            close_draft: true,
            rename_idle: true,
            close_all: true,
            pin: true,
            unpin: true,
            collection_open: true,
            rename: true,
            duplicate: true,
            show_in_file_manager: true,
            copy_path: true,
            copy_relative_path: true,
            close_saved: true,
            multi_tab: true,
            not_last: true,
            undo_delete: true,
            redo_in_sidebar: true,
            git_repo: true,
            git_init: true,
            git_sync: true,
            updates: true,
            side_by_side: true,
            mock_on: false,
            team_sync: true,
            last_export: true,
            selection_codec: true,
            recents: true,
        }
    }
}

/// Commands beyond the app menu's COLLECTION_ONLY that also do nothing without a collection.
const ALSO_COLLECTION_SCOPED: [&str; 7] = [
    "collection.collapse_all",
    "collection.expand_all",
    "collection.new_folder",
    "collection.sort_by_name",
    "collection.run_folder",
    "collection.capture",
    "view.search_collection",
];

/// The ids of the commands hidden while no collection is open: the app menu's list plus the
/// ones that only act on a collection's tree or environments.
pub fn collection_scoped_ids() -> Vec<&'static str> {
    (crate::app_menu::COLLECTION_ONLY.iter())
        .chain(&ALSO_COLLECTION_SCOPED)
        .chain(&[
            "environment.open",
            "environment.runtime_variables",
            "environment.open_selector",
            "environment.import",
            "environment.export",
            "environment.export_all",
            "request.rename",
            "request.duplicate",
            "request.show_in_file_manager",
            "request.copy_path",
            "request.copy_relative_path",
        ])
        .copied()
        .collect()
}

impl Default for Availability {
    fn default() -> Self {
        Self::all()
    }
}

/// Every palette entry, grouped in `PaletteGroup::ALL` order: the registry's palette commands.
pub fn palette_items() -> Vec<PaletteEntry> {
    palette_items_for(Availability::all())
}

/// `palette_items`, leaving out the commands `available` marks as having nothing to do.
pub fn palette_items_for(available: Availability) -> Vec<PaletteEntry> {
    let hidden: Vec<&str> = [
        (available.run_selected, RunSelected.name()),
        (available.close_to_left, CloseTabsToTheLeft.name()),
        (available.close_to_right, CloseTabsToTheRight.name()),
        (available.duplicate_tab, DuplicateTab.name()),
        (available.reveal, RevealInSidebar.name()),
        (available.close_others, CloseOtherTabs.name()),
        (available.reopen_closed, ReopenClosedTab.name()),
        (
            available.has_tabs || available.reopen_closed,
            SwitchTab.name(),
        ),
        (available.go_back, GoBack.name()),
        (available.go_forward, GoForward.name()),
        (available.stop, StopActive.name()),
        (available.cancel, CancelRequest.name()),
        (available.discard, DiscardChanges.name()),
        (available.save_all, SaveAll.name()),
        (available.beautify, BeautifyBody.name()),
        (available.beautify, MinifyBody.name()),
        (available.beautify_query, BeautifyQuery.name()),
        (available.has_tabs, CloseTab.name()),
        (available.has_tabs, SaveActive.name()),
        (available.has_tabs, UndoActive.name()),
        (available.has_tabs, RedoActive.name()),
        (available.request_tab, SendActive.name()),
        (available.request_target, CopyAsCurl.name()),
        (available.to_graphql, ConvertToGraphql.name()),
        (available.to_http, ConvertToHttp.name()),
        (available.request_target, GenerateCode.name()),
        (available.has_response, SaveAsExample.name()),
        (available.has_response, ExportHar.name()),
        (available.has_response, Compare.name()),
        (available.has_response, RecheckAssertions.name()),
        (available.request_tab, CopyCaretJsonValue.name()),
        (available.request_tab, CopyCaretJsonPath.name()),
        (available.request_tab, SetCaretJsonVariable.name()),
        (available.request_tab, AssertCaretJsonValue.name()),
        (available.close_all, CloseAllTabs.name()),
        (available.pin, PinTab.name()),
        (available.unpin, UnpinTab.name()),
        (
            available.rename && available.rename_idle,
            RenameSelected.name(),
        ),
        (available.duplicate, CloneSelected.name()),
        (available.show_in_file_manager, ShowInFileManager.name()),
        (available.copy_path, CopyPath.name()),
        (available.copy_relative_path, CopyRelativePath.name()),
        (available.folder_settings, FolderSettings.name()),
        (available.save_draft, SaveSelectedDraft.name()),
        (available.close_draft, CloseSelectedDraft.name()),
        (available.close_saved, CloseSavedTabs.name()),
        (available.multi_tab, ActivateNextTab.name()),
        (available.multi_tab, ActivatePrevTab.name()),
        (available.not_last, ActivateLastTab.name()),
        (available.undo_delete, UndoDelete.name()),
        (available.redo_in_sidebar, RedoInTree.name()),
        (available.git_repo, SwitchBranch.name()),
        (available.git_repo, ShowChanges.name()),
        (available.git_init, InitGitRepository.name()),
        (available.git_sync, PullBranch.name()),
        (available.git_sync, PushBranch.name()),
        (available.updates, CheckForUpdates.name()),
        (available.side_by_side, ToggleOrientation.name()),
        (available.team_sync, ShowTeamSync.name()),
        (available.last_export, ShowLastExportReport.name()),
        (available.selection_codec, PercentEncode.name()),
        (available.selection_codec, PercentDecode.name()),
        (available.recents, ClearRecentCollections.name()),
    ]
    .into_iter()
    .filter(|(on, _)| !on)
    .map(|(_, name)| name)
    .collect();
    let no_collection = if available.collection_open {
        Vec::new()
    } else {
        collection_scoped_ids()
    };
    registry()
        .into_iter()
        .filter(|c| c.in_palette && !no_collection.contains(&c.id))
        .map(|c| {
            // Every registry command has at least one target.
            #[allow(clippy::expect_used)]
            let target = c
                .targets
                .into_iter()
                .next()
                .expect("a command has a target");
            PaletteEntry {
                id: c.id,
                group: c.group,
                label: c.label,
                keywords: c.keywords,
                action: target.action,
                // A narrowed shell reads as the shell, since a key hint needs one plain context.
                context: match binds_in_shell(target.context) {
                    true => SHELL_CONTEXT,
                    false => target.context,
                },
                area: crate::shortcuts::scope_label(c.scope),
            }
        })
        .filter(|e| !hidden.contains(&e.action.name()))
        .map(|mut e| {
            // The mock toggle names what choosing it will do, start or stop.
            if e.action.name() == ToggleMockServer.name() {
                e.label = crate::mock_server::command_label(available.mock_on);
            }
            e
        })
        .collect()
}

/// The kit index path of entry `ix` in its home group, `items` holding no recent entry. The
/// section is the group's place in `PaletteGroup::ALL` after the leading Requests slot and the
/// Recently used group, since the kit numbers a group with every command hidden too. Panics
/// when `ix` is out of range.
pub fn index_path(items: &[PaletteEntry], ix: usize) -> IndexPath {
    let group = items[ix].group;
    // `PaletteGroup::ALL` lists every group.
    #[allow(clippy::expect_used)]
    let section = PaletteGroup::ALL
        .iter()
        .position(|g| *g == group)
        .expect("every group is in ALL");
    let row = items[..ix]
        .iter()
        .rev()
        .take_while(|e| e.group == group)
        .count();
    IndexPath::new(row).section(section + RECENT_SECTION + 1)
}

/// The entry at a kit index path, or `None` when the path names no entry.
pub fn entry_index(items: &[PaletteEntry], path: IndexPath) -> Option<usize> {
    (0..items.len()).find(|&ix| index_path(items, ix).eq_row(path))
}

/// Opens the palette over `window`, recording the focused handle (else `fallback`) to
/// restore and dispatch from on confirm.
pub fn open(fallback: FocusHandle, window: &mut Window, cx: &mut App) {
    open_with(
        fallback,
        Vec::new(),
        None,
        None,
        None,
        true,
        true,
        window,
        cx,
    );
}

/// `open` with a "Requests" group listing `requests` after the registry's groups;
/// `sidebar` and `workspace` are read live for which commands apply, and the palette redraws
/// when either changes; with none, their commands are always listed. `in_repo` is the host's
/// own view of whether the current collection sits in a git repository, and `updates` whether
/// this build has an update source.
// Each view the palette reads is its own optional argument, so a host passes only what it has.
#[allow(clippy::too_many_arguments)]
pub fn open_with(
    fallback: FocusHandle,
    requests: Vec<RequestEntry>,
    sidebar: Option<Entity<Sidebar>>,
    workspace: Option<Entity<Workspace>>,
    tab_area: Option<Entity<TabArea>>,
    in_repo: bool,
    updates: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let views = Views {
        sidebar,
        workspace,
        tab_area,
        in_repo,
        updates,
    };
    show(fallback, requests, Some(views), window, cx);
}

/// Opens the palette over `window` on `requests` alone, without the registry's commands.
pub fn open_requests(
    fallback: FocusHandle,
    requests: Vec<RequestEntry>,
    window: &mut Window,
    cx: &mut App,
) {
    show(fallback, requests, None, window, cx);
}

// The views a command palette reads for which commands apply.
#[derive(Default)]
struct Views {
    sidebar: Option<Entity<Sidebar>>,
    workspace: Option<Entity<Workspace>>,
    tab_area: Option<Entity<TabArea>>,
    in_repo: bool,
    updates: bool,
}

// The palette dialog; with no `views` it lists the requests alone.
fn show(
    fallback: FocusHandle,
    requests: Vec<RequestEntry>,
    views: Option<Views>,
    window: &mut Window,
    cx: &mut App,
) {
    let commands = views.is_some();
    let Views {
        sidebar,
        workspace,
        tab_area,
        in_repo,
        updates,
    } = views.unwrap_or_default();
    let target = ReturnTo::now(fallback, window, cx);
    crate::var_tokens::remember_caret(window, cx);
    // Opened from the tree, the request commands act on its selected request row.
    let opening = Opening {
        git_repo: in_repo,
        updates,
        tree_request: (sidebar.as_ref()).and_then(|s| s.read(cx).tree_request_kind(window, cx)),
        selection_codec: crate::percent_codec::focused_field(window, cx)
            .is_some_and(|f| crate::percent_codec::offered(f.read(cx))),
    };
    let row_targets: Rc<[RowTarget]> = (sidebar.as_ref())
        .map(|s| row_targets(s.read(cx), opening, window, cx))
        .unwrap_or_default()
        .into();
    // Confirming closes the palette, so the recent list read now holds for its whole life.
    let recent: Rc<[String]> = (workspace.as_ref())
        .map(|w| w.read(cx).session().read(cx).get().recent_commands.clone())
        .unwrap_or_default()
        .into();
    // The dialog builder runs every frame, so the requests are shared, not rebuilt.
    let requests: Rc<[RequestEntry]> = requests.into();
    // The state outlives the dialog's per-render rebuild, so the query and highlight persist.
    let state = cx.new(|cx| CommandState::new(window, cx));
    let dialog_state = state.clone();
    let rows_key = Rc::new(RowsKey::new());
    // The dialog layer redraws only with its host, so a selection change must refresh the window.
    if let Some(sidebar) = &sidebar {
        state.update(cx, |_, cx| {
            cx.observe_in(sidebar, window, |_, _, window, _| window.refresh())
                .detach();
        });
    }
    if let Some(workspace) = &workspace {
        state.update(cx, |_, cx| {
            cx.observe_in(workspace, window, |_, _, window, _| window.refresh())
                .detach();
        });
    }
    crate::ui::open_dialog(window, cx, move |dialog, window, cx| {
        // The key holds everything the rows are built from but the keymap's hint widths, so
        // an unchanged frame skips building them, and `palette` with them.
        let available = availability_now(
            sidebar.as_ref(),
            workspace.as_ref(),
            tab_area.as_ref(),
            opening,
            window,
            cx,
        );
        let (rem, cap) = (window.rem_size(), list_cap(window));
        let key = (dialog_state.read(cx).query(cx), available, rem, cap);
        let command = rows_key.render(&dialog_state, key, || {
            let listing = Listing {
                commands,
                available,
                row_targets: Rc::clone(&row_targets),
                recent: Rc::clone(&recent),
            };
            palette(&dialog_state, &requests, &listing, rem, cap, cx).on_confirm({
                let (target, requests) = (target.clone(), Rc::clone(&requests));
                let recent = Rc::clone(&recent);
                let (sidebar, workspace) = (sidebar.clone(), workspace.clone());
                let tab_area = tab_area.clone();
                move |path, window, cx| {
                    let available = availability_now(
                        sidebar.as_ref(),
                        workspace.as_ref(),
                        tab_area.as_ref(),
                        opening,
                        window,
                        cx,
                    );
                    let listing = Listed {
                        items: listed(commands, available),
                        recent: &recent,
                        workspace: workspace.as_ref(),
                    };
                    confirm(path, &requests, listing, &target, window, cx)
                }
            })
        });
        crate::dialog_frame::place(dialog, window)
            .w(style::resolve(style::PALETTE_WIDTH, window))
            .close_button(false)
            .child(
                div()
                    .id("command-palette")
                    .test_support()
                    .capture_action(escape_closes(&dialog_state))
                    .child(command),
            )
    });
    // The dialog took focus for itself; the query input takes it over so typing filters.
    state.read(cx).focus_handle(cx).focus(window, cx);
}

/// Opens the tab switcher (`#tab-switcher`) over `window`: `open` tabs in a first group and
/// `closed` ones in a "Recently closed" group after it, empty groups hidden. Confirming an
/// open row activates its tab; a closed row reopens it and drops it from the closed stack.
pub fn open_tab_switcher(
    fallback: FocusHandle,
    open: Vec<TabSwitchEntry>,
    closed: Vec<TabSwitchEntry>,
    workspace: Entity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) {
    let target = ReturnTo::now(fallback, window, cx);
    // The rows are fixed while the switcher is open; the kit filters them by label and keeps
    // each row's index in its group, so a confirmed path names the entry directly.
    let groups: Rc<[Vec<TabSwitchEntry>; 2]> = Rc::new([open, closed]);
    let state = cx.new(|cx| CommandState::new(window, cx));
    let dialog_state = state.clone();
    let rows_key = Rc::new(RowsKey::new());
    crate::ui::open_dialog(window, cx, move |dialog, window, cx| {
        let max_h = list_max_height(window);
        let key = (dialog_state.read(cx).query(cx), max_h);
        let command = rows_key.render(&dialog_state, key, || {
            let group = |section: usize, label: &'static str| {
                let rows = (groups[section].iter().enumerate())
                    .map(|(r, e)| tab_switch_row(SWITCH_ROW_IDS[section], r, e));
                CommandGroup::new().label(label).items(rows)
            };
            Command::new(&dialog_state)
                .bordered(false)
                .max_h(max_h)
                .placeholder("Type a tab name")
                .group(group(0, "Open tabs"))
                .group(group(1, "Recently closed"))
                .on_confirm({
                    let (target, groups, workspace) =
                        (target.clone(), Rc::clone(&groups), workspace.clone());
                    move |path, window, cx| {
                        let Some(entry) = groups.get(path.section).and_then(|g| g.get(path.row))
                        else {
                            return;
                        };
                        let chosen = entry.target.clone();
                        window.close_dialog(cx);
                        target.focus(window, cx);
                        workspace.update(cx, |w, cx| match chosen {
                            TabTarget::Open(id) => {
                                w.update_tabs(cx, |t| t.activate(id));
                            }
                            TabTarget::Closed(root, kind) => {
                                w.reopen_closed(&root, kind, cx);
                            }
                        });
                    }
                })
        });
        crate::dialog_frame::place(dialog, window)
            .w(style::resolve(style::PALETTE_WIDTH, window))
            .close_button(false)
            .child(
                div()
                    .id("tab-switcher")
                    .test_support()
                    .capture_action(escape_closes(&dialog_state))
                    .child(command),
            )
    });
    // The dialog took focus for itself; the query input takes it over so typing filters.
    state.read(cx).focus_handle(cx).focus(window, cx);
}

/// Called with a root the recent picker removed, to drop it from the session.
pub type OnRemoveRecent = Rc<dyn Fn(&Path, &mut Window, &mut App)>;

/// Opens the recent collection picker (`#recent-picker`) over `window`, one row per entry,
/// each path shortened under `home`. Confirming a row dispatches [`OpenRecentCollection`] for
/// it from the focus it opened over; a row's remove button or Shift+Delete on the highlighted
/// row hands its root to `on_remove` and drops the row, closing the picker once none is left.
pub fn open_recent_picker(
    fallback: FocusHandle,
    entries: Vec<RecentEntry>,
    home: Option<PathBuf>,
    on_remove: OnRemoveRecent,
    window: &mut Window,
    cx: &mut App,
) {
    let home: Option<Rc<Path>> = home.map(Into::into);
    let target = ReturnTo::now(fallback, window, cx);
    let state = cx.new(|cx| CommandState::new(window, cx));
    let picker = Rc::new(RecentPicker {
        entries: RefCell::new(entries),
        removals: Cell::new(0),
        state: state.clone(),
        target,
        on_remove,
    });
    let rows_key = Rc::new(RowsKey::new());
    crate::ui::open_dialog(window, cx, move |dialog, window, cx| {
        let max_h = list_max_height(window);
        let dialog_state = &picker.state;
        let key = (
            dialog_state.read(cx).query(cx),
            max_h,
            picker.removals.get(),
        );
        let command = rows_key.render(dialog_state, key, || {
            let rows: Vec<CommandItem> = (picker.entries.borrow().iter().enumerate())
                .map(|(r, e)| recent_row(r, e, home.clone(), &picker))
                .collect();
            Command::new(dialog_state)
                .bordered(false)
                .max_h(max_h)
                .placeholder("Type a collection name")
                .group(CommandGroup::new().label("Recent collections").items(rows))
                .on_confirm({
                    // The state keeps this handler, so it holds the picker weakly.
                    let picker = Rc::downgrade(&picker);
                    move |path, window, cx| {
                        let Some(picker) = picker.upgrade() else {
                            return;
                        };
                        let Some(root) = picker.root(path.row) else {
                            return;
                        };
                        let action = Box::new(OpenRecentCollection { root });
                        window.close_dialog(cx);
                        picker.target.focus(window, cx);
                        window.defer(cx, move |window, cx| window.dispatch_action(action, cx));
                    }
                })
        });
        let remove_selected = {
            let picker = Rc::clone(&picker);
            move |_: &RemoveSelectedRecent, window: &mut Window, cx: &mut App| {
                if let Some(path) = picker.state.read(cx).selected_index() {
                    picker.remove(path.row, window, cx);
                }
            }
        };
        crate::dialog_frame::place(dialog, window)
            .w(style::resolve(style::PALETTE_WIDTH, window))
            .close_button(false)
            .child(
                div()
                    .id("recent-picker")
                    .test_support()
                    .key_context(RECENT_PICKER_CONTEXT)
                    .capture_action(escape_closes(dialog_state))
                    .on_action(remove_selected)
                    .child(command),
            )
    });
    // The dialog took focus for itself; the query input takes it over so typing filters.
    state.read(cx).focus_handle(cx).focus(window, cx);
}

// The open recent picker's rows and what removing one reaches.
struct RecentPicker {
    entries: RefCell<Vec<RecentEntry>>,
    // Counts removals, so the rows are rebuilt after each one.
    removals: Cell<usize>,
    state: Entity<CommandState>,
    target: ReturnTo,
    on_remove: OnRemoveRecent,
}

impl RecentPicker {
    fn root(&self, row: usize) -> Option<PathBuf> {
        self.entries.borrow().get(row).map(|e| e.root.clone())
    }

    // Drops row `row` and hands its root on. The highlight moves to the row that takes its
    // place, or to the previous one after the last; the kit keeps a highlight by its row index
    // across the rebuild, so it is set on the old rows first.
    fn remove(&self, row: usize, window: &mut Window, cx: &mut App) {
        let (root, left) = {
            let mut entries = self.entries.borrow_mut();
            if row >= entries.len() {
                return;
            }
            (entries.remove(row).root, entries.len())
        };
        (self.on_remove)(&root, window, cx);
        if left == 0 {
            window.close_dialog(cx);
            self.target.focus(window, cx);
            return;
        }
        let next = IndexPath::new(row.min(left - 1));
        (self.state).update(cx, |s, cx| s.set_selected_index(Some(next), window, cx));
        self.removals.set(self.removals.get() + 1);
        window.refresh();
    }
}

// A picker row shows the collection's name and any telling folder, with its path muted in the
// room left beside them, elided in the middle so the folders that tell it apart stay, then a
// button that removes it. A row whose folder is gone says so in words.
fn recent_row(
    r: usize,
    entry: &RecentEntry,
    home: Option<Rc<Path>>,
    picker: &Rc<RecentPicker>,
) -> CommandItem {
    let RecentEntry {
        root,
        name,
        hint,
        missing,
    } = entry.clone();
    // The name is read from the collection's file; the path is the folder's own and stays.
    let name = crate::ui::display_safe(name);
    let full = root.display().to_string();
    let picker = Rc::downgrade(picker);
    CommandItem::new()
        .label(name.clone())
        .child(move |window, cx| {
            count_row_build();
            let muted = cx.theme().muted_foreground;
            let named = path_display::measurer(window, window.rem_size())(&format!(
                "{name} {}",
                hint.as_deref().unwrap_or_default()
            ));
            let room = style::resolve(style::PALETTE_WIDTH, window)
                - style::SCROLLBAR_GUTTER
                - style::resolve(style::SPACE_2, window) * 6.
                - style::resolve(style::RECENT_REMOVE_ROOM, window)
                - Pixels::from(named);
            let small = style::resolve(style::TEXT_SMALL, window);
            let tag = if missing {
                Pixels::from(path_display::measurer(window, small)(FOLDER_NOT_FOUND))
                    + style::resolve(style::SPACE_1, window)
            } else {
                px(0.)
            };
            let room = room - tag;
            let path = path_display::fitted(&root, home.as_deref(), room.max(px(0.)), window);
            let remove_label = format!("Remove {name} from recent");
            let picker = std::rc::Weak::clone(&picker);
            let remove = crate::ui::icon_button(
                ("recent-pick-remove", r),
                gpui_kit::assets::IconName::Close,
                &remove_label,
                None,
                cx,
            )
            .tab_stop(false)
            .on_click(move |_, window, cx| {
                // The row under the button would otherwise take the click as a confirm.
                cx.stop_propagation();
                if let Some(picker) = picker.upgrade() {
                    picker.remove(r, window, cx);
                }
            });
            h_flex()
                .flex_1()
                .min_w_0()
                .gap(style::SPACE_2)
                .justify_between()
                .pr(style::SCROLLBAR_GUTTER)
                .child(
                    h_flex()
                        .flex_none()
                        .gap(style::SPACE_1)
                        .child(
                            div()
                                .id(("recent-pick", r))
                                .test_support()
                                .aria_label(name.clone())
                                .when(missing, |d| d.aria_description(FOLDER_NOT_FOUND))
                                .child(name.clone()),
                        )
                        .children(hint.clone().map(|hint| {
                            div()
                                .id(("recent-pick-hint", r))
                                .test_support()
                                .aria_label(hint.clone())
                                .text_color(muted)
                                .child(hint)
                        })),
                )
                .child(
                    h_flex()
                        .min_w_0()
                        .gap(style::SPACE_1)
                        .when(missing, |row| {
                            row.child(
                                div()
                                    .id(("recent-pick-missing", r))
                                    .test_support()
                                    .aria_label(FOLDER_NOT_FOUND)
                                    .flex_none()
                                    .text_size(style::TEXT_SMALL)
                                    .text_color(muted)
                                    .child(FOLDER_NOT_FOUND),
                            )
                        })
                        .child(
                            div()
                                .id(("recent-pick-path", r))
                                .test_support()
                                .aria_label(full.clone())
                                .aria_value(path.clone())
                                .min_w_0()
                                .truncate()
                                .text_size(style::TEXT_SMALL)
                                .text_color(muted)
                                .child(path),
                        )
                        .child(remove),
                )
        })
}

// The row ids of the switcher's two groups, so tests can tell an open row from a closed one.
const SWITCH_ROW_IDS: [&str; 2] = ["tab-switch-open", "tab-switch-closed"];

// A switcher row shows the tab's title, with its collection muted on the right.
fn tab_switch_row(id: &'static str, r: usize, entry: &TabSwitchEntry) -> CommandItem {
    let label = entry.label.clone();
    let collection = crate::ui::display_safe(entry.collection.clone());
    CommandItem::new().label(label.clone()).child(move |_, cx| {
        count_row_build();
        h_flex()
            .flex_1()
            .justify_between()
            .pr(style::SCROLLBAR_GUTTER)
            .child(
                div()
                    .id((id, r))
                    .test_support()
                    .aria_label(label.clone())
                    .min_w_0()
                    .truncate()
                    .child(label.clone()),
            )
            .child(
                div()
                    .flex_none()
                    .text_color(cx.theme().muted_foreground)
                    .child(collection.clone())
                    .test_text(collection.clone()),
            )
    })
}

// What holds for the palette's whole life, read once as it opens.
#[derive(Clone, Copy)]
struct Opening {
    git_repo: bool,
    updates: bool,
    tree_request: Option<RequestKind>,
    selection_codec: bool,
}

// Which commands have something to do right now; a missing sidebar or workspace means all of theirs.
fn availability_now(
    sidebar: Option<&Entity<Sidebar>>,
    workspace: Option<&Entity<Workspace>>,
    tab_area: Option<&Entity<TabArea>>,
    opening: Opening,
    window: &Window,
    cx: &App,
) -> Availability {
    let Opening {
        git_repo,
        updates,
        tree_request,
        selection_codec,
    } = opening;
    let tab = workspace.map(|w| crate::tab_area::active_tab_commands(w.read(cx).tabs()));
    let tabs = tab_area.map(|t| t.read(cx).palette_flags(cx));
    let offers = |entry| sidebar.is_none_or(|s| s.read(cx).selection_offers(entry, cx));
    Availability {
        run_selected: sidebar.is_none_or(|s| s.read(cx).run_selected_available(cx)),
        close_to_left: tab.is_none_or(|t| t.close_to_left),
        close_to_right: tab.is_none_or(|t| t.close_to_right),
        duplicate_tab: tab.is_none_or(|t| t.duplicate),
        reveal: tab.is_none_or(|t| t.reveal),
        close_others: tabs.is_none_or(|t| t.close_others),
        reopen_closed: tabs.is_none_or(|t| t.reopen_closed),
        go_back: tabs.is_none_or(|t| t.go_back),
        go_forward: tabs.is_none_or(|t| t.go_forward),
        stop: tabs.is_none_or(|t| t.stop),
        cancel: tabs.is_none_or(|t| t.cancel),
        discard: tabs.is_none_or(|t| t.discard),
        save_all: tabs.is_none_or(|t| t.save_all),
        beautify: tabs.is_none_or(|t| t.beautify),
        beautify_query: tabs.is_none_or(|t| t.beautify_query),
        has_tabs: tabs.is_none_or(|t| t.has_tabs),
        request_tab: tabs.is_none_or(|t| t.request_tab),
        has_response: tabs.is_none_or(|t| t.has_response),
        request_target: match tree_request {
            Some(kind) => !kind.is_session(),
            None => tabs.is_none_or(|t| t.code_target),
        },
        to_graphql: match tree_request {
            Some(kind) => kind == RequestKind::Http,
            None => tabs.is_none_or(|t| t.to_graphql),
        },
        to_http: match tree_request {
            Some(kind) => kind == RequestKind::Graphql,
            None => tabs.is_none_or(|t| t.to_http),
        },
        folder_settings: offers(MenuEntry::Settings),
        save_draft: offers(MenuEntry::SaveDraft),
        close_draft: offers(MenuEntry::CloseDraft),
        rename_idle: sidebar.is_none_or(|s| s.read(cx).renaming().is_none()),
        close_all: tabs.is_none_or(|t| t.close_all),
        pin: tabs.is_none_or(|t| t.pin),
        unpin: tabs.is_none_or(|t| t.unpin),
        rename: offers(MenuEntry::Rename),
        duplicate: offers(MenuEntry::CloneItem),
        show_in_file_manager: offers(MenuEntry::ShowInFileManager),
        copy_path: offers(MenuEntry::CopyPath),
        copy_relative_path: offers(MenuEntry::CopyRelativePath),
        close_saved: tabs.is_none_or(|t| t.close_saved),
        multi_tab: tabs.is_none_or(|t| t.multi_tab),
        not_last: tabs.is_none_or(|t| t.not_last),
        undo_delete: sidebar.is_none_or(|s| s.read(cx).can_undo_in_tree(cx)),
        redo_in_sidebar: sidebar.is_none_or(|s| s.read(cx).can_redo_in_tree(cx)),
        collection_open: workspace.is_none_or(|w| !w.read(cx).shows_empty_state(cx)),
        git_repo,
        git_init: workspace.is_none_or(|w| {
            let w = w.read(cx);
            (w.current_root()).is_some_and(|r| !w.is_scratch(&r) && w.git_init_offered(&r))
        }),
        git_sync: git_repo
            && workspace.is_none_or(|w| {
                let w = w.read(cx);
                (w.current_root()).is_none_or(|r| w.team_status(&r).is_none())
            }),
        updates,
        side_by_side: tab_area.is_none_or(|t| !t.read(cx).too_narrow_for_side_by_side(window, cx)),
        mock_on: workspace.is_some_and(|w| {
            let w = w.read(cx);
            (w.current_user_root()).is_some_and(|r| w.mock_state(&r) != MockState::Off)
        }),
        team_sync: workspace.is_none_or(|w| {
            let w = w.read(cx);
            (w.current_root()).is_some_and(|r| w.team_status(&r).is_some())
        }),
        last_export: crate::export::has_last_report(cx),
        selection_codec,
        recents: workspace.is_none_or(|w| w.read(cx).has_closed_recents(cx)),
    }
}

/// A capture-phase Cancel handler that empties `state`'s query, so the kit's own Cancel then
/// propagates to the hosting dialog and one Escape closes it whatever was typed.
pub(crate) fn escape_closes(
    state: &gpui_kit::Entity<CommandState>,
) -> impl Fn(&Cancel, &mut Window, &mut App) + 'static {
    let state = state.clone();
    move |_, window, cx| state.update(cx, |s, cx| s.set_query("", window, cx))
}

// The kit calls this deferred, once its own confirm is done with the palette's state.
// Closing first lets the dialog restore its record, then focusing `target` makes the
// fallback win when nothing was focused; the dispatch waits a defer so it runs from there.
fn confirm(
    path: IndexPath,
    requests: &[RequestEntry],
    listed: Listed,
    target: &ReturnTo,
    window: &mut Window,
    cx: &mut App,
) {
    let request = path.section == LEADING_REQUESTS || path.section == requests_section();
    let action: Box<dyn Action> = if request {
        let Some(r) = requests.get(path.row) else {
            return;
        };
        // A request the app cannot send yet gets the sidebar's note in place of a tab.
        if let Some(kind) = r.unsupported {
            window.close_dialog(cx);
            target.focus(window, cx);
            crate::sidebar::show_unsupported(kind, window, cx);
            return;
        }
        Box::new(OpenRequest {
            root: r.root.clone(),
            path: r.path.clone(),
        })
    } else {
        let (first, rest) = split_recent(listed.items, listed.recent);
        let entry = if path.section == RECENT_SECTION {
            first.get(path.row)
        } else {
            entry_index(&rest, path).map(|ix| &rest[ix])
        };
        let Some(entry) = entry else {
            return;
        };
        if let Some(workspace) = listed.workspace {
            remember_command(workspace, entry.id, cx);
        }
        entry.action.boxed_clone()
    };
    window.close_dialog(cx);
    target.focus(window, cx);
    window.defer(cx, move |window, cx| window.dispatch_action(action, cx));
}

// The commands a confirm chooses among, and where it records the one chosen.
struct Listed<'a> {
    items: Vec<PaletteEntry>,
    recent: &'a [String],
    workspace: Option<&'a Entity<Workspace>>,
}

// Records `id` as the newest used command in the session, dropping ids the registry no longer
// knows so a renamed command does not hold a slot forever.
fn remember_command(workspace: &Entity<Workspace>, id: &str, cx: &mut App) {
    let known: Vec<&str> = registry().iter().map(|c| c.id).collect();
    let session = workspace.read(cx).session().clone();
    session.update(cx, |p, cx| {
        p.update(cx, |s| {
            s.remember_command(id);
            s.recent_commands.retain(|c| known.contains(&c.as_str()));
        });
    });
}

// The registry entries a palette lists: those `available` allows, or none for requests alone.
fn listed(commands: bool, available: Availability) -> Vec<PaletteEntry> {
    if commands {
        palette_items_for(available)
    } else {
        Vec::new()
    }
}

// The Recently used group, then one kit group per palette group, between the two Requests
// slots, the requests in the first when they lead for the query and else the last; items carry
// no kit action, so confirming runs nothing of the kit's own. Empty groups keep every section
// index.
fn palette(
    state: &gpui_kit::Entity<CommandState>,
    requests: &[RequestEntry],
    listing: &Listing,
    rem: Pixels,
    cap: f32,
    cx: &App,
) -> Command {
    let commands = listing.commands;
    let items = listed(commands, listing.available);
    // Row ids keep their place in the full list, so a hidden entry shifts none of them.
    let all = palette_items();
    let query = state.read(cx).query(cx);
    let lead = requests_lead(&items, requests, &query);
    let (recent, items) = split_recent(items, &listing.recent);
    let mut command = Command::new(state)
        .bordered(false)
        .max_h(list_height(
            &recent, &items, requests, &query, lead, rem, cap,
        ))
        .placeholder(if commands {
            "Type a command"
        } else {
            "Type a request name"
        });
    let request_rows = |shown: bool| {
        let rows = (requests.iter().enumerate())
            .filter(|_| shown)
            .map(|(r, e)| request_row(r, e));
        CommandGroup::new().label("Requests").items(rows)
    };
    let row = |e: &PaletteEntry| {
        let id = all
            .iter()
            .position(|a| a.action.partial_eq(e.action.as_ref()));
        let name = e.action.name();
        let target = (listing.row_targets.iter()).find(|t| t.action == name);
        palette_row(id.unwrap_or_default(), e, target.map(|t| t.name.clone()))
    };
    command = command.group(request_rows(lead));
    let recent_rows = recent.iter().map(row);
    command = command.group(
        CommandGroup::new()
            .label("Recently used")
            .items(recent_rows),
    );
    for group in PaletteGroup::ALL {
        let rows = items.iter().filter(|e| e.group == group).map(row);
        command = command.group(CommandGroup::new().label(group.label()).items(rows));
    }
    command.group(request_rows(!lead))
}

/// What a palette's rows were last built from. The kit re-measures every custom row each
/// time a new `Command` is installed, so a frame whose key is unchanged renders the state
/// alone, which keeps its installed model and measured rows.
pub(crate) struct RowsKey<K: PartialEq> {
    last: RefCell<Option<K>>,
}

impl<K: PartialEq> RowsKey<K> {
    pub(crate) fn new() -> Self {
        RowsKey {
            last: RefCell::new(None),
        }
    }

    /// `build()` when `key` differs from the last one rendered, else `state` as it stands.
    pub(crate) fn render(
        &self,
        state: &Entity<CommandState>,
        key: K,
        build: impl FnOnce() -> Command,
    ) -> AnyElement {
        // The borrow ends before `build` runs, so a builder can never meet it still held.
        {
            let mut last = self.last.borrow_mut();
            if last.as_ref() == Some(&key) {
                return state.clone().into_any_element();
            }
            *last = Some(key);
        }
        build().into_any_element()
    }
}

thread_local! {
    static ROW_BUILDS: Cell<usize> = const { Cell::new(0) };
}

/// How many palette rows have been built on this thread, counted by every palette row
/// builder; tests read its change to tell a re-measure from a reused layout.
#[doc(hidden)]
pub fn row_builds() -> usize {
    ROW_BUILDS.with(Cell::get)
}

// Called by each row builder, which the kit runs once per row it lays out or paints.
pub(crate) fn count_row_build() {
    ROW_BUILDS.with(|n| n.set(n.get() + 1));
}

/// The palette list's height cap in the window's pixels, for other palette-shaped dialogs.
pub(crate) fn list_max_height(window: &Window) -> Pixels {
    window.rem_size() * list_cap(window) / zoom::UI_FONT_SIZE
}

// The list's height cap at the base size: the usual cap, or less where the input and list
// would not fit the room above the status bar at the window's zoom.
fn list_cap(window: &Window) -> f32 {
    let room = f32::from(crate::dialog_frame::body_room(window));
    let base = room * zoom::UI_FONT_SIZE / f32::from(window.rem_size());
    PALETTE_LIST_HEIGHT.min(base - INPUT_ROW).max(0.)
}

// The list's height for `query` at `rem`: the top padding plus the longest run of whole rows
// that fits `cap`. Rows paint into the bottom padding, so it is left out unless all fit. The
// filter mirrors the kit's crate-private matcher; with no match the cap stays, for the kit's
// empty state.
// The fit is zoom-invariant, so it runs at the base size and only the result is scaled.
fn list_height(
    recent: &[PaletteEntry],
    items: &[PaletteEntry],
    requests: &[RequestEntry],
    query: &str,
    lead: bool,
    rem: Pixels,
    cap: f32,
) -> Pixels {
    let query = query.trim().to_lowercase();
    let hits = |label: &str| label.to_lowercase().contains(&query);
    let entry_hits = |e: &PaletteEntry| hits(e.label) || e.keywords.iter().any(|k| hits(k));
    let request_count = requests.iter().filter(|e| hits(&e.label)).count();
    let (first, last) = if lead {
        (request_count, 0)
    } else {
        (0, request_count)
    };
    let counts = std::iter::once(first)
        .chain([recent.iter().filter(|e| entry_hits(e)).count()])
        .chain(PaletteGroup::ALL.into_iter().map(|group| {
            (items.iter())
                .filter(|e| e.group == group && entry_hits(e))
                .count()
        }))
        .chain([last]);
    let rows = counts.flat_map(|matches| {
        let heading = (matches > 0).then_some(HEADING_ROW);
        heading
            .into_iter()
            .chain(std::iter::repeat_n(ITEM_ROW, matches))
    });
    let room = cap - LIST_PADDING;
    let mut used = 0.;
    let mut cut = false;
    for row in rows {
        if used + row > room {
            cut = true;
            break;
        }
        used += row;
    }
    // When every row fits, the bottom padding is kept too so nothing is left to scroll.
    let base = match (used == 0., cut) {
        (true, _) => cap,
        (false, false) => (2. * LIST_PADDING + used).min(cap),
        (false, true) => LIST_PADDING + used,
    };
    rem * base / zoom::UI_FONT_SIZE
}

// A tree row a palette command acts on: the command's action name and the row's name.
struct RowTarget {
    action: &'static str,
    name: SharedString,
}

// The rows the commands act on, read when the palette opens. The request commands act on the
// tree's focused request row; the run and collection settings commands on its focused folder
// or collection row; Rename, Folder settings and the draft commands on the selected row,
// wherever focus is.
fn row_targets(sidebar: &Sidebar, opening: Opening, window: &Window, cx: &App) -> Vec<RowTarget> {
    let request = [
        CopyAsCurl.name(),
        GenerateCode.name(),
        ConvertToGraphql.name(),
        ConvertToHttp.name(),
    ];
    let request_name = (opening.tree_request.is_some())
        .then(|| sidebar.selected_name(cx))
        .flatten();
    let in_tree = sidebar.tree_holds_focus(window, cx);
    let by_entry = [
        (FolderSettings.name(), MenuEntry::Settings, true),
        (RenameSelected.name(), MenuEntry::Rename, true),
        (SaveSelectedDraft.name(), MenuEntry::SaveDraft, true),
        (CloseSelectedDraft.name(), MenuEntry::CloseDraft, true),
        (RunFolder.name(), MenuEntry::RunFolder, in_tree),
        (RunCollection.name(), MenuEntry::RunCollection, in_tree),
        (
            OpenCollectionSettings.name(),
            MenuEntry::CollectionSettings,
            in_tree,
        ),
    ];
    let requests = (request.into_iter()).filter_map(|action| Some((action, request_name.clone()?)));
    let rows = (by_entry.into_iter())
        .filter(|(_, _, applies)| *applies)
        .filter_map(|(action, entry, _)| Some((action, sidebar.selected_name_for(entry, cx)?)));
    (requests.chain(rows))
        .map(|(action, name)| RowTarget { action, name })
        .collect()
}

/// The key context a command's binding predicate names, for looking up its key hint: the
/// identifiers and `key == value` pairs it joins with `&&`. A predicate no single context
/// satisfies the same way (`||`, `!`, `!=`, `>`) or one that does not parse gives `None`.
pub fn hint_context(predicate: &str) -> Option<KeyContext> {
    // The kit's own context parser recurses forever on an operator, so the binding parser
    // reads the predicate and the context is built from its conjunction.
    fn add(p: &KeyBindingContextPredicate, ctx: &mut KeyContext) -> Option<()> {
        use KeyBindingContextPredicate as P;
        match p {
            P::Identifier(name) => ctx.add(name.clone()),
            P::Equal(key, value) => ctx.set(key.clone(), value.clone()),
            P::And(a, b) => {
                add(a, ctx)?;
                add(b, ctx)?;
            }
            _ => return None,
        }
        Some(())
    }
    let mut ctx = KeyContext::default();
    if !predicate.trim().is_empty() {
        add(
            &KeyBindingContextPredicate::parse(predicate).ok()?,
            &mut ctx,
        )?;
    }
    Some(ctx)
}

// What the palette's command rows are built from: whether it lists commands at all, which
// of them apply, the tree rows the row commands act on and the recently used command ids.
struct Listing {
    commands: bool,
    available: Availability,
    row_targets: Rc<[RowTarget]>,
    recent: Rc<[String]>,
}

// A row shows its label and the key bound in the entry's own context, so a key that only
// works inside the request editor still shows while the palette has focus. Rename shows the
// key its row menu entry shows, so the two never read as different actions.
fn palette_row(ix: usize, entry: &PaletteEntry, target: Option<SharedString>) -> CommandItem {
    let (label, context, area) = (entry.label, entry.context, entry.area);
    let action = entry.action.boxed_clone();
    let item = CommandItem::new().label(label);
    let item = item.keywords(entry.keywords.iter().copied());
    item.child(move |window, cx| {
        count_row_build();
        let key = if action.partial_eq(&RenameSelected) {
            crate::ui::primary_key(action.as_ref(), cx)
        } else {
            hint_context(context)
                .and_then(|ctx| {
                    window.highest_precedence_binding_for_action_in_context(action.as_ref(), ctx)
                })
                .and_then(|b| b.keystrokes().first().map(|k| k.as_keystroke().clone()))
        };
        // The kit's scrollbar overlays the row's right end, so the key hint keeps clear of it.
        h_flex()
            .flex_1()
            .justify_between()
            .pr(style::SCROLLBAR_GUTTER)
            .child(label)
            .child(
                h_flex()
                    .min_w_0()
                    .gap(style::SPACE_1)
                    // The request a row command acts on, when that is the tree's row; a long
                    // name is cut as a tab's is, so the label keeps its room.
                    .children(target.clone().map(|name| {
                        div()
                            .id(("palette-target", ix))
                            .aria_label(name.clone())
                            .test_support()
                            .min_w_0()
                            .max_w(style::TAB_MAX_WIDTH)
                            .truncate()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(name)
                    }))
                    .children(area.map(|area| {
                        div()
                            .id(("palette-scope", ix))
                            .aria_label(area)
                            .test_support()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(area)
                    }))
                    .children(key.map(|k| {
                        div()
                            .id(("palette-kbd", ix))
                            .aria_label(crate::shortcuts::unparse(&k))
                            .test_support()
                            .child(Kbd::new(k))
                    })),
            )
    })
}

// A request row shows its name, with its collection and folders muted on the right where a
// command row shows its key. A collection whose name another open one shares is followed by
// its folder hint, as its tab and breadcrumb show it. Each name follows its sidebar row's
// method or kind tag in a fixed column, so every name starts in one column.
fn request_row(r: usize, entry: &RequestEntry) -> CommandItem {
    // The row draws and announces names from collection files, and the kit searches what it
    // announces; the entry keeps the real ones to open by.
    let shown = crate::ui::display_safe;
    let label = shown(entry.label.clone());
    let (method, unsupported) = (entry.method.clone(), entry.unsupported);
    let collection = shown(entry.collection.clone());
    let hint = entry.hint.clone().map(shown);
    let folders: String = shown(entry.folders.iter().map(|f| format!(" / {f}")).collect());
    CommandItem::new().label(label.clone()).child(move |_, cx| {
        count_row_build();
        let muted = cx.theme().muted_foreground;
        h_flex()
            .flex_1()
            .justify_between()
            .pr(style::SCROLLBAR_GUTTER)
            .child(
                h_flex()
                    .gap(style::SPACE_1)
                    .children(
                        crate::ui::request_tag(method.as_deref(), unsupported).map(|tag| {
                            div()
                                .id(("palette-request-kind", r))
                                .test_support()
                                .flex_none()
                                .aria_label(tag.label().clone())
                                .child(tag)
                        }),
                    )
                    .child(
                        div()
                            .id(("palette-request-name", r))
                            .test_support()
                            .child(label.clone()),
                    ),
            )
            .child(
                h_flex()
                    .id(("palette-request-detail", r))
                    .text_color(muted)
                    .child(
                        div()
                            .child(collection.clone())
                            .test_text(collection.clone()),
                    )
                    .children(hint.clone().map(|hint| {
                        div()
                            .id(("palette-request-hint", r))
                            .test_support()
                            .ml(style::SPACE_1)
                            .child(hint.clone())
                            .test_text(hint)
                    }))
                    .children(
                        (!folders.is_empty())
                            .then(|| div().child(folders.clone()).test_text(folders.clone())),
                    ),
            )
    })
}
