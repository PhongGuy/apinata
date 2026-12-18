//! The sidebar's context menu entries per row kind, and the names new items start with.

use std::path::{Path, PathBuf};

use apinata_core::{ItemPath, RequestKind};

use gpui_kit::Action;

use super::model::NodeKind;
use super::multi::Tally;
use super::{
    CloneSelected, CloseSelectedDraft, CopyPath, CopyRelativePath, CopySelected, CutSelected,
    DeleteSelected, FolderSettings, NewFolder, OpenInTerminal, PasteSelected, RenameSelected,
    RunSelected, SaveSelectedDraft, ShowInFileManager, SortByName,
};
use crate::commands::label;

/// One context menu entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuEntry {
    /// Create a request inside the row.
    NewRequest,
    /// Create a GraphQL request inside the row.
    NewGraphqlRequest,
    /// Create an MCP request inside the row.
    NewMcpRequest,
    /// Create a gRPC request inside the row.
    NewGrpcRequest,
    /// Create a WebSocket request inside the row.
    NewWebsocketRequest,
    /// Create a Socket.IO request inside the row.
    NewSocketIoRequest,
    /// Create a folder inside the row.
    NewFolder,
    /// Copy the item, or the folder with everything in it, next to itself.
    CloneItem,
    /// Copy the row onto the clipboard.
    CopyItem,
    /// Cut the row; it moves when pasted.
    CutItem,
    /// Paste the clipboard into the row's folder.
    PasteItem,
    /// Renumber the folder's items by name.
    SortByName,
    /// Copy the request as a curl command.
    CopyAsCurl,
    /// Show the request as code in a chosen language.
    GenerateCode,
    /// Rewrite an HTTP request as a GraphQL request; a GraphQL row offers `ConvertToHttp` here.
    ConvertToGraphql,
    /// Rewrite a GraphQL request as an HTTP request.
    ConvertToHttp,
    /// Open the collection's runner tab.
    RunCollection,
    /// Open the folder's runner tab.
    RunFolder,
    /// Check the collection for problems.
    CheckCollection,
    /// Open the collection's settings tab.
    CollectionSettings,
    /// Start or stop the collection's mock server; the menu labels it by the server's state.
    MockServer,
    /// Open the collection's traffic capture tab.
    CaptureTraffic,
    /// Open the folder's settings tab.
    Settings,
    /// Rename the row inline.
    Rename,
    /// Delete the row after asking.
    Delete,
    /// Export the collection as a Postman collection file.
    ExportPostman,
    /// Export the collection as a Postman collection file with its scripts kept as written.
    ExportPostmanKeepScripts,
    /// Export the collection as an OpenAPI 3.1 document.
    ExportOpenApi,
    /// Export the collection as an HTML documentation page.
    ExportHtml,
    /// Open the row's directory in the system file manager.
    ShowInFileManager,
    /// Open a terminal in the row's directory.
    OpenInTerminal,
    /// Open the row's file in the app the system picks for it.
    OpenWithSystemApp,
    /// Copy the row's absolute path.
    CopyPath,
    /// Copy the row's path from the collection root, with the platform's separator.
    CopyRelativePath,
    /// Close every folder of the collection.
    CollapseAll,
    /// Open every folder of the collection.
    ExpandAll,
    /// Close the collection.
    Close,
    /// Open the Changes dialog on the row's file; offered only while it has a git status.
    ShowChanges,
    /// Make the collection a new git repository; offered only outside any repository.
    InitGitRepository,
    /// Save the open draft through the save dialog.
    SaveDraft,
    /// Close the open draft's tab.
    CloseDraft,
}

impl MenuEntry {
    /// The entry's menu label; entries backed by a command take its registry name.
    pub fn label(self) -> &'static str {
        match self {
            MenuEntry::NewRequest => label("collection.new_request"),
            MenuEntry::NewGraphqlRequest => label("collection.new_graphql_request"),
            MenuEntry::NewMcpRequest => label("collection.new_mcp_request"),
            MenuEntry::NewGrpcRequest => label("collection.new_grpc_request"),
            MenuEntry::NewWebsocketRequest => label("collection.new_websocket_request"),
            MenuEntry::NewSocketIoRequest => label("collection.new_socketio_request"),
            MenuEntry::NewFolder => label("collection.new_folder"),
            MenuEntry::CloneItem => "Duplicate",
            MenuEntry::CopyItem => "Copy",
            MenuEntry::CutItem => "Cut",
            MenuEntry::PasteItem => "Paste",
            MenuEntry::SortByName => label("collection.sort_by_name"),
            MenuEntry::CopyAsCurl => label("request.copy_as_curl"),
            MenuEntry::GenerateCode => label("request.generate_code"),
            MenuEntry::ConvertToGraphql => label("request.convert_to_graphql"),
            MenuEntry::ConvertToHttp => label("request.convert_to_http"),
            MenuEntry::RunCollection => label("collection.run"),
            MenuEntry::RunFolder => label("collection.run_folder"),
            MenuEntry::CheckCollection => label("collection.check"),
            MenuEntry::CollectionSettings => label("collection.settings"),
            MenuEntry::MockServer => crate::mock_server::command_label(false),
            MenuEntry::CaptureTraffic => label("collection.capture"),
            MenuEntry::Settings => label("collection.folder_settings"),
            MenuEntry::Rename => "Rename",
            MenuEntry::Delete => "Delete",
            MenuEntry::ExportPostman => label("collection.export"),
            MenuEntry::ExportPostmanKeepScripts => label("collection.export_keep_scripts"),
            MenuEntry::ExportOpenApi => label("collection.export_openapi"),
            MenuEntry::ExportHtml => label("collection.export_html"),
            MenuEntry::ShowInFileManager => label("request.show_in_file_manager"),
            MenuEntry::OpenInTerminal => label("request.open_in_terminal"),
            MenuEntry::OpenWithSystemApp => "Open with system app",
            MenuEntry::CopyPath => label("request.copy_path"),
            MenuEntry::CopyRelativePath => label("request.copy_relative_path"),
            MenuEntry::CollapseAll => label("collection.collapse_all"),
            MenuEntry::ExpandAll => label("collection.expand_all"),
            MenuEntry::Close => label("collection.close"),
            MenuEntry::ShowChanges => label("collection.show_changes"),
            MenuEntry::InitGitRepository => label("collection.git_init"),
            // A row's menu names the row's own actions in a word; saving a draft asks where.
            MenuEntry::SaveDraft => "Save…",
            MenuEntry::CloseDraft => "Close",
        }
    }

    /// Whether the entry is one of the exports, which the menu folds into its Export submenu.
    pub fn is_export(self) -> bool {
        use MenuEntry as E;
        matches!(
            self,
            E::ExportPostman | E::ExportPostmanKeepScripts | E::ExportOpenApi | E::ExportHtml
        )
    }

    /// Whether the entry creates a request, which the menu folds into its New request submenu.
    pub fn is_new_request(self) -> bool {
        crate::app_menu::NEW_REQUEST_COMMANDS
            .iter()
            .any(|id| Self::new_request(id) == Some(self))
    }

    /// The entry that creates the request command `id` creates; `None` for any other command.
    pub fn new_request(id: &str) -> Option<Self> {
        Some(match id {
            "collection.new_request" => MenuEntry::NewRequest,
            "collection.new_graphql_request" => MenuEntry::NewGraphqlRequest,
            "collection.new_websocket_request" => MenuEntry::NewWebsocketRequest,
            "collection.new_socketio_request" => MenuEntry::NewSocketIoRequest,
            "collection.new_grpc_request" => MenuEntry::NewGrpcRequest,
            "collection.new_mcp_request" => MenuEntry::NewMcpRequest,
            _ => return None,
        })
    }

    /// Whether the entry destroys what it acts on, so the menu draws it in the danger colour.
    pub fn is_destructive(self) -> bool {
        self == MenuEntry::Delete
    }

    /// The entry's group; the menu puts a separator wherever the group changes.
    pub fn group(self) -> u8 {
        use MenuEntry as E;
        match self {
            E::NewRequest
            | E::NewGraphqlRequest
            | E::NewMcpRequest
            | E::NewGrpcRequest
            | E::NewWebsocketRequest
            | E::NewSocketIoRequest
            | E::NewFolder => 0,
            E::CloneItem | E::CopyItem | E::CutItem | E::PasteItem | E::SortByName => 1,
            E::RunCollection | E::RunFolder | E::CollectionSettings | E::Settings => 2,
            E::MockServer | E::CheckCollection | E::CaptureTraffic => 2,
            E::CopyAsCurl | E::GenerateCode | E::ConvertToGraphql | E::ConvertToHttp => 3,
            E::ExportPostman | E::ExportPostmanKeepScripts | E::ExportOpenApi | E::ExportHtml => 4,
            E::ShowInFileManager | E::OpenInTerminal | E::OpenWithSystemApp | E::ShowChanges => 5,
            E::InitGitRepository => 5,
            E::CopyPath | E::CopyRelativePath => 5,
            E::CollapseAll | E::ExpandAll => 6,
            E::Rename | E::Delete | E::Close => 7,
            E::SaveDraft | E::CloseDraft => 8,
        }
    }

    /// The command whose bound key the entry shows: only one that acts on the selected row as
    /// the entry acts on its row. Entries whose command acts on the active tab, the current
    /// collection or every collection instead show no key.
    pub fn action(self) -> Option<Box<dyn Action>> {
        use MenuEntry as E;
        let action: Box<dyn Action> = match self {
            E::NewRequest => Box::new(crate::keymap::NewRequest),
            E::NewGraphqlRequest => Box::new(crate::keymap::NewGraphqlRequest),
            E::NewMcpRequest => Box::new(crate::keymap::NewMcpRequest),
            E::NewGrpcRequest => Box::new(crate::keymap::NewGrpcRequest),
            E::NewWebsocketRequest => Box::new(crate::keymap::NewWebsocketRequest),
            E::NewSocketIoRequest => Box::new(crate::keymap::NewSocketIoRequest),
            E::NewFolder => Box::new(NewFolder),
            E::CloneItem => Box::new(CloneSelected),
            E::CopyItem => Box::new(CopySelected),
            E::CutItem => Box::new(CutSelected),
            E::PasteItem => Box::new(PasteSelected),
            E::SortByName => Box::new(SortByName),
            E::RunCollection | E::RunFolder => Box::new(RunSelected),
            E::Rename => Box::new(RenameSelected),
            E::Delete => Box::new(DeleteSelected),
            E::ShowInFileManager => Box::new(ShowInFileManager),
            E::OpenInTerminal => Box::new(OpenInTerminal),
            E::CopyPath => Box::new(CopyPath),
            E::CopyRelativePath => Box::new(CopyRelativePath),
            E::Settings => Box::new(FolderSettings),
            E::SaveDraft => Box::new(SaveSelectedDraft),
            E::CloseDraft => Box::new(CloseSelectedDraft),
            _ => return None,
        };
        Some(action)
    }
}

/// Whether the scratch pad's row greys out `entry`: the scratch has no collection files to run,
/// configure, rename, export or close.
pub fn scratch_blocked(entry: MenuEntry) -> bool {
    use MenuEntry as E;
    matches!(
        entry,
        E::RunCollection
            | E::CheckCollection
            | E::CollectionSettings
            | E::MockServer
            | E::CaptureTraffic
            | E::ExportPostman
            | E::ExportPostmanKeepScripts
            | E::ExportOpenApi
            | E::ExportHtml
            | E::Rename
            | E::Close
    )
}

/// The entries a row of this kind offers, in menu order, the new requests and the exports each
/// as the rows of their submenu; the Unsaved group offers none.
pub fn menu_entries(kind: NodeKind) -> &'static [MenuEntry] {
    use MenuEntry as E;
    match kind {
        NodeKind::Collection => &[
            E::NewRequest,
            E::NewGraphqlRequest,
            E::NewWebsocketRequest,
            E::NewSocketIoRequest,
            E::NewGrpcRequest,
            E::NewMcpRequest,
            E::NewFolder,
            E::PasteItem,
            E::SortByName,
            E::RunCollection,
            E::CheckCollection,
            E::CollectionSettings,
            E::MockServer,
            E::CaptureTraffic,
            E::ExportPostman,
            E::ExportPostmanKeepScripts,
            E::ExportOpenApi,
            E::ExportHtml,
            E::ShowInFileManager,
            E::OpenInTerminal,
            E::CopyPath,
            E::CollapseAll,
            E::ExpandAll,
            E::Rename,
            E::Close,
        ],
        NodeKind::Folder => &[
            E::NewRequest,
            E::NewGraphqlRequest,
            E::NewWebsocketRequest,
            E::NewSocketIoRequest,
            E::NewGrpcRequest,
            E::NewMcpRequest,
            E::NewFolder,
            E::CloneItem,
            E::CopyItem,
            E::CutItem,
            E::PasteItem,
            E::SortByName,
            E::RunFolder,
            E::Settings,
            E::ShowInFileManager,
            E::OpenInTerminal,
            E::CopyPath,
            E::CopyRelativePath,
            E::Rename,
            E::Delete,
        ],
        NodeKind::Request => &[
            E::CloneItem,
            E::CopyItem,
            E::CutItem,
            E::PasteItem,
            E::CopyAsCurl,
            E::GenerateCode,
            E::ConvertToGraphql,
            E::ShowInFileManager,
            E::OpenInTerminal,
            E::CopyPath,
            E::CopyRelativePath,
            E::Rename,
            E::Delete,
        ],
        NodeKind::Opaque => &[
            E::CloneItem,
            E::CopyItem,
            E::CutItem,
            E::ShowInFileManager,
            E::OpenInTerminal,
            E::Delete,
        ],
        NodeKind::Example => &[E::Rename, E::Delete],
        NodeKind::Draft => &[E::SaveDraft, E::CloseDraft],
        // A file that failed to load is renamed or deleted on its own; a broken folder.yml,
        // environment or collection file is not, since that would change more than the file.
        NodeKind::Broken => &[
            E::ShowInFileManager,
            E::OpenWithSystemApp,
            E::CopyPath,
            E::Rename,
            E::Delete,
        ],
        NodeKind::BrokenFile => &[E::ShowInFileManager, E::CopyPath],
        NodeKind::Invalid => &[E::ShowInFileManager],
        NodeKind::UnsavedGroup | NodeKind::Empty => &[],
    }
}

/// The entry a request row of `kind` shows in `entry`'s place; `None` hides it. The conversion
/// slot names the other kind, so a GraphQL row offers Convert to HTTP where an HTTP row offers
/// Convert to GraphQL, and a session row (WebSocket, Socket.IO, MCP or gRPC) offers no
/// conversion, curl or generated code.
pub fn for_request_kind(entry: MenuEntry, kind: RequestKind) -> Option<MenuEntry> {
    match (entry, kind) {
        (MenuEntry::ConvertToGraphql, RequestKind::Graphql) => Some(MenuEntry::ConvertToHttp),
        (MenuEntry::ConvertToGraphql | MenuEntry::CopyAsCurl | MenuEntry::GenerateCode, kind)
            if kind.is_session() =>
        {
            None
        }
        _ => Some(entry),
    }
}

/// The directory the file manager and terminal entries act on: a collection, folder or
/// unreadable directory row's own directory, a file's containing directory. `None` for other
/// kinds.
pub fn entry_dir(kind: NodeKind, root: &Path, path: &ItemPath) -> Option<PathBuf> {
    let dir = match kind {
        NodeKind::Collection | NodeKind::Folder | NodeKind::Invalid => path.clone(),
        NodeKind::Request | NodeKind::Opaque | NodeKind::Broken | NodeKind::BrokenFile => {
            path.parent()?
        }
        _ => return None,
    };
    Some(if dir.is_root() {
        root.to_path_buf()
    } else {
        root.join(dir.as_str())
    })
}

/// The path Copy path puts on the clipboard: the row's file or directory under `root`.
pub fn entry_path(root: &Path, path: &ItemPath) -> PathBuf {
    let mut abs = root.to_path_buf();
    abs.extend(path.as_str().split('/').filter(|p| !p.is_empty()));
    abs
}

/// The path Copy relative path puts on the clipboard: `path` from the collection root, joined
/// with the platform's separator; `None` for the root itself, which has no relative path.
pub fn entry_relative_path(path: &ItemPath) -> Option<String> {
    (!path.is_root()).then(|| {
        let parts: Vec<&str> = path.as_str().split('/').collect();
        parts.join(std::path::MAIN_SEPARATOR_STR)
    })
}

/// One entry of the menu a multi-selection opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BulkEntry {
    /// Run the n selected requests.
    Run(usize),
    /// Copy the n selected items.
    Copy(usize),
    /// Cut the n selected items.
    Cut(usize),
    /// Delete the selected items, told apart as folders and the rest.
    Delete(Tally),
}

impl BulkEntry {
    /// The entry's menu label, counting what it acts on.
    pub fn label(self) -> String {
        match self {
            BulkEntry::Run(n) => format!("Run {n} request{}", if n == 1 { "" } else { "s" }),
            BulkEntry::Copy(n) => format!("Copy {n} item{}", if n == 1 { "" } else { "s" }),
            BulkEntry::Cut(n) => format!("Cut {n} item{}", if n == 1 { "" } else { "s" }),
            BulkEntry::Delete(t) => format!("Delete {}", t.describe()),
        }
    }

    /// Whether the entry destroys what it acts on, so the menu draws it in the danger colour.
    pub fn is_destructive(self) -> bool {
        matches!(self, BulkEntry::Delete(_))
    }

    /// The entry's group: Run, then Copy and Cut, then Delete, each under a separator.
    pub fn group(self) -> u8 {
        match self {
            BulkEntry::Run(_) => 0,
            BulkEntry::Copy(_) | BulkEntry::Cut(_) => 1,
            BulkEntry::Delete(_) => 2,
        }
    }

    /// The command acting on the whole selection, whose bound key the entry shows.
    pub fn action(self) -> Box<dyn Action> {
        match self {
            BulkEntry::Run(_) => Box::new(RunSelected),
            BulkEntry::Copy(_) => Box::new(CopySelected),
            BulkEntry::Cut(_) => Box::new(CutSelected),
            BulkEntry::Delete(_) => Box::new(DeleteSelected),
        }
    }
}

/// The bulk menu in order: Run first when `run` is `Some`, then Copy, Cut and Delete.
pub fn bulk_entries(items: Tally, run: Option<usize>) -> Vec<BulkEntry> {
    run.map(BulkEntry::Run)
        .into_iter()
        .chain([
            BulkEntry::Copy(items.total()),
            BulkEntry::Cut(items.total()),
            BulkEntry::Delete(items),
        ])
        .collect()
}

/// The name a new folder starts with, before the inline rename.
pub const NEW_FOLDER_NAME: &str = "New folder";

/// The name of a request's clone, as Bruno names it.
pub fn clone_name(name: &str) -> String {
    format!("{name} copy")
}
