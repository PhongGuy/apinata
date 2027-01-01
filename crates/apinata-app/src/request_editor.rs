//! The editor of one request tab: breadcrumb, method, URL and the section tables.

use crate::ui::PushToast as _;
use crate::ui::SolidRing as _;
use std::cell::Cell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Weak};

use apinata_core::import::{ImportNote, ParsedRequest, RequestFormat, parse_request};
use apinata_core::{
    AuthSpec, BodySpec, CollectionNetwork, EnvVariable, GlobalEnvironments, GrpcMethodType,
    HeaderSource, ItemPath, KeyValue, McpCall, McpTransport, Param, ParamKind, PostResponseVar,
    RequestKind, RequestResult, RequestSettings, ScriptPhase, Snippet, Timeout, TlsVerify,
    VarValue, Variable, VariableSet,
};
use gpui_kit::assets::IconName;
use gpui_kit::base::{A11yDisabledExt as _, ObservedElement};
use gpui_kit::component::IndexPath;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::select::{SelectEvent, SelectItem as _, SelectState};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme as _, Icon, ResizablePanelEvent, ResizableState, Sizable as _, h_flex, h_resizable,
    resizable_panel, v_flex, v_resizable,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, AnyView, App, Bounds, ClickEvent, ClipboardItem, Div, ElementId, Empty, Entity,
    EntityId, FocusHandle, Focusable, Global, HighlightStyle, Pixels, Point, Rems, Role,
    ScrollHandle, SharedString, Stateful, StyleRefinement, StyledText, Subscription, Task,
    TestSupportExt, WeakFocusHandle, Window, actions, canvas, div, relative, rems,
};

use crate::app::AppState;
use crate::assertions_section::AssertionsSection;
use crate::auth_section::{AuthMode, AuthSection};
use crate::banner::{self, Banner, Choice};
use crate::body_section::BodySection;
use crate::cached_part::{Same, Slot};
use crate::command::{Command, Edit, Field, Notice, NoticeKind, SecretRef, Target};
use crate::confirm;
use crate::default_headers_section::DefaultHeadersSection;
use crate::edit_history::EditHistory;
use crate::edit_track::{self, LoadStamps, same_value};
use crate::graphql_section::{GraphqlSection, SchemaAction};
use crate::grpc_call_model::{GrpcCallModel, GrpcCallPhase};
use crate::grpc_log_view::GrpcLogView;
use crate::grpc_messages_section::{GrpcMessagesSection, GrpcSendMessage};
use crate::grpc_method_section::{GrpcMethodEvent, GrpcMethodSection};
use crate::grpc_model::{GrpcModel, SchemaInputs};
use crate::held_text;
use crate::hidden_tokens::{self, HiddenTokens as _};
use crate::history_key::history_key;
use crate::inherited_headers_section::{InheritedHeadersSection, OpenSource};
use crate::keymap::{SHELL_CONTEXT, SaveActive};
use crate::kv_table::{
    self, KvColumns, KvEvent, KvRow, KvTable, header_rows, headers_from, param_rows, params_from,
    post_response_block, post_response_rows, post_response_vars_from, var_rows, vars_from,
    vars_heading,
};
use crate::last_response::ResponseStore;
use crate::mcp_calls;
use crate::mcp_calls_section::{McpCallsEvent, McpCallsSection};
use crate::mcp_model::{McpModel, McpPhase};
use crate::mcp_output_view::McpOutputView;
use crate::mcp_process_section::McpProcessSection;
use crate::mcp_prompts_section::{McpPromptsEvent, McpPromptsSection};
use crate::mcp_resources_section::{McpResourcesEvent, McpResourcesSection};
use crate::mcp_tools_section::{McpToolsEvent, McpToolsSection};
use crate::paste_notes;
use crate::request_chrome::{Chrome, ChromePart};
use crate::response_pane::{HistoryTarget, ResponsePane, response_strip};
use crate::script_section::{
    ScriptFlavor, ScriptSection, SideChosen, SnippetChosen, script_error_notes,
};
use crate::scroll_follow::FocusFollow;
use crate::section::SectionEdit;
use crate::send_model::{Restored, SendModel, SendState};
use crate::settings::{self, Orientation};
use crate::settings_section::{DocsSection, SettingsSection};
use crate::sidebar::model::UNSAVED_LABEL;
use crate::sio_messages_section::{SioEmit, SioMessagesSection};
use crate::sio_settings_section::SioSettingsSection;
use crate::snapshot::{CollectionSnapshot, ConfigView, EnvView, RequestView, ScriptCode};
use crate::style;
use crate::tab_area::GenerateCode;
use crate::tabs::TabId;
use crate::tabs::TabKind;
use crate::theme::{SelectedStyle, selected_look};
use crate::token_panel::{Locate, TokenPanel};
use crate::ui::{self, IdItem, IdSelect, RingRoom as _, RingSides};
use crate::url_unit::{Side, UrlParamsUnit};
use crate::var_tokens::VarField;
use crate::workspace::{Workspace, WorkspaceEvent};
use crate::ws_log_view::WsLogView;
use crate::ws_messages_section::{WsMessagesSection, WsSendRequest};
use crate::ws_model::{WsModel, WsPhase};
use crate::ws_settings_section::WsSettingsSection;

actions!(
    apinata,
    [
        /// Saves the request to its file.
        SaveRequest,
        /// Sends the request's current draft; on a running request it does what the send
        /// button's slot does, cancelling it or stopping its streaming body.
        SendRequest,
        /// Cancels the running request, or stops its streaming body, as the slot's button does.
        CancelRequest,
        /// Undoes the last edit to a table: params, headers, variables, assertions or form body.
        UndoEdit,
        /// Redoes the table edit [`UndoEdit`] took back.
        RedoEdit,
        /// Shows the request's Settings section, as the timeout error's link does.
        ShowRequestSettings,
        /// Retypes the request's name in the breadcrumb, from its focused name crumb.
        RenameTitle
    ]
);

/// The key context of the breadcrumb's focused name crumb, where the rename key binds.
pub const TITLE_KEY_CONTEXT: &str = "RequestTitle";

/// The key context of the request editor, where Save and Send bind.
pub const KEY_CONTEXT: &str = "RequestEditor";

/// The context Cancel binds in, which the request editor adds to its own while its request runs.
pub const RUNNING_CONTEXT: &str = "RunningRequest";

/// The request editor's whole key context while its request runs.
pub const RUNNING_KEY_CONTEXT: &str = "RequestEditor RunningRequest";

/// The context a live WebSocket, Socket.IO or MCP session adds to the request editor's own.
pub const LIVE_CONTEXT: &str = "LiveSession";

/// The request editor's whole key context while a WebSocket, Socket.IO or MCP session is live.
pub const LIVE_KEY_CONTEXT: &str = "RequestEditor LiveSession";

/// The key context around the URL field, where Escape still ends a live session.
pub const URL_KEY_CONTEXT: &str = "RequestUrl";

/// The custom method field's placeholder, short to fit; its tooltip says "Custom method".
pub const CUSTOM_METHOD_PLACEHOLDER: &str = "Method";

/// The method picker's last row, which swaps the picker for the custom method field.
pub const CUSTOM_METHOD_ROW: &str = "Custom…";

/// The URL bar's hint while empty; a pasted curl command becomes the request.
pub const URL_PLACEHOLDER: &str = "Enter URL or paste a curl command";

/// The URL bar's placeholder on a WebSocket, Socket.IO, gRPC or HTTP MCP tab, which takes no
/// curl paste.
pub const SERVER_URL_PLACEHOLDER: &str = "Enter the server URL";

/// The URL bar's placeholder on a stdio MCP tab, where it holds the command.
pub const COMMAND_PLACEHOLDER: &str = "Command to run, such as npx";

/// The methods the method picker always offers.
const METHODS: [&str; 9] = [
    "GET", "POST", "PUT", "DELETE", "PATCH", "OPTIONS", "HEAD", "TRACE", "QUERY",
];

/// A part of the request the editor shows, in Bruno's order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum Section {
    Params,
    Body,
    Headers,
    Auth,
    Vars,
    Script,
    Assertions,
    Docs,
    Settings,
    Messages,
    Tools,
    Process,
    Resources,
    Prompts,
    Calls,
    Method,
}

// The sections a WebSocket request shows: its messages first, and nothing it never sends.
const WS_SECTIONS: [Section; 6] = [
    Section::Messages,
    Section::Headers,
    Section::Auth,
    Section::Vars,
    Section::Docs,
    Section::Settings,
];

// The sections a Socket.IO request shows: its saved events first, as on a WebSocket request.
const SIO_SECTIONS: [Section; 6] = [
    Section::Messages,
    Section::Headers,
    Section::Auth,
    Section::Vars,
    Section::Docs,
    Section::Settings,
];

// The sections an MCP request shows: what the server offers first, then what its HTTP
// connection carries, then what checks its saved calls.
const MCP_SECTIONS: [Section; 10] = [
    Section::Tools,
    Section::Resources,
    Section::Prompts,
    Section::Calls,
    Section::Headers,
    Section::Auth,
    Section::Vars,
    Section::Script,
    Section::Assertions,
    Section::Docs,
];

// The sections a stdio MCP request shows: what the server offers, then the process it starts,
// then what checks its saved calls.
const MCP_STDIO_SECTIONS: [Section; 9] = [
    Section::Tools,
    Section::Resources,
    Section::Prompts,
    Section::Calls,
    Section::Process,
    Section::Vars,
    Section::Script,
    Section::Assertions,
    Section::Docs,
];

// The sections a gRPC request shows: its method first, then what its call carries.
const GRPC_SECTIONS: [Section; 8] = [
    Section::Method,
    Section::Messages,
    Section::Headers,
    Section::Auth,
    Section::Vars,
    Section::Script,
    Section::Assertions,
    Section::Docs,
];

/// The auth modes a gRPC request offers; any other mode an item holds turns read-only.
pub const GRPC_AUTH_MODES: [AuthMode; 7] = [
    AuthMode::None,
    AuthMode::Inherit,
    AuthMode::Basic,
    AuthMode::Bearer,
    AuthMode::ApiKey,
    AuthMode::Wsse,
    AuthMode::OAuth2,
];

// One section id per variant, so each tab keeps its id and focus marker whatever strip it is in.
const SECTION_IDS: usize = Section::Method as usize + 1;

impl Section {
    /// Every section, in tab order.
    pub const ALL: [Section; 9] = [
        Section::Params,
        Section::Body,
        Section::Headers,
        Section::Auth,
        Section::Vars,
        Section::Script,
        Section::Assertions,
        Section::Docs,
        Section::Settings,
    ];

    /// The tab's label on an HTTP request.
    pub fn label(self) -> &'static str {
        match self {
            Section::Params => "Params",
            Section::Body => "Body",
            Section::Headers => "Headers",
            Section::Auth => "Auth",
            Section::Vars => "Vars",
            Section::Script => "Scripts",
            Section::Assertions => "Assertions",
            Section::Docs => "Docs",
            Section::Settings => "Settings",
            Section::Messages => "Messages",
            Section::Tools => "Tools",
            Section::Process => "Process",
            Section::Resources => "Resources",
            Section::Prompts => "Prompts",
            Section::Method => "Method",
            Section::Calls => "Calls",
        }
    }

    /// The sections a request of `kind` shows, in tab order.
    pub fn for_kind(kind: RequestKind) -> &'static [Section] {
        match kind {
            RequestKind::Websocket => &WS_SECTIONS,
            RequestKind::SocketIo => &SIO_SECTIONS,
            RequestKind::Mcp => &MCP_SECTIONS,
            RequestKind::Grpc => &GRPC_SECTIONS,
            _ => &Section::ALL,
        }
    }

    /// The tab's label on a request of `kind`: a GraphQL request's body is its query, and a
    /// gRPC request's headers are its metadata.
    pub fn label_for(self, kind: RequestKind) -> &'static str {
        match (self, kind) {
            (Section::Body, RequestKind::Graphql) => "Query",
            (Section::Headers, RequestKind::Grpc) => "Metadata",
            _ => self.label(),
        }
    }

    /// The section a new editor opens on: a GraphQL request's query, a WebSocket or Socket.IO
    /// request's messages, an MCP request's tools, a gRPC request's method, otherwise its params.
    pub fn first_for(kind: RequestKind) -> Section {
        match kind {
            RequestKind::Graphql => Section::Body,
            RequestKind::Websocket | RequestKind::SocketIo => Section::Messages,
            RequestKind::Mcp => Section::Tools,
            RequestKind::Grpc => Section::Method,
            _ => Section::Params,
        }
    }
}

/// The method picker's items: the usual methods, plus the file's own when it is not one of them.
pub fn method_items(current: &str) -> Vec<SharedString> {
    let mut items: Vec<SharedString> = METHODS.iter().map(|m| (*m).into()).collect();
    if !current.is_empty() && !METHODS.contains(&current) {
        items.push(current.to_string().into());
    }
    items
}

/// The method select's rows, each found by its method as typed and coloured as the sidebar
/// colours it.
pub fn method_rows(current: &str) -> Vec<IdItem> {
    method_items(current)
        .into_iter()
        // A method of the file's own is drawn marked; picking the row still yields it as typed.
        .map(|m| {
            let shown = ui::display_safe_shared(m.clone());
            IdItem::valued("method", &m, shown, m.clone()).tinted(ui::method_class(&m))
        })
        .collect()
}

// The picker's rows: every verb, then the row that opens the custom method field.
fn picker_rows(current: &str) -> Vec<IdItem> {
    let mut rows = method_rows(current);
    rows.push(IdItem::new("method", "custom", CUSTOM_METHOD_ROW));
    rows
}

/// What the last import paste into the URL bar produced, while its banner shows.
#[derive(Debug, Clone)]
pub enum Pasted {
    /// The paste was imported; these notes say what did not carry over unchanged.
    Imported(Vec<ImportNote>),
    /// The paste looked like an import but did not parse; the draft is unchanged.
    Failed(String),
    /// A command line pasted over a stdio command could not be split safely, so it went in as
    /// text; the notice says why and where arguments go.
    Unsplit(String),
}

/// The question a command line pasted over `count` existing arguments asks.
pub fn replace_arguments_question(count: usize) -> String {
    let noun = if count == 1 { "argument" } else { "arguments" };
    format!("Replace the command and its {count} {noun}?")
}

/// Edits the request of one tab through the workspace; buffers follow the snapshots only
/// where no edit of theirs is in flight, so the user's own echo never moves the caret.
pub struct RequestEditor {
    workspace: Entity<Workspace>,
    compare: Option<Entity<crate::compare_dialog::CompareDialog>>,
    tab: TabId,
    url: Entity<InputState>,
    method: Entity<IdSelect>,
    // Takes any other verb; the select shows it once committed, so this stays empty.
    custom_method: Entity<InputState>,
    // Whether the custom method field stands in place of the picker.
    custom_open: bool,
    // Why the last commit was refused; cleared by a valid commit or any method change.
    custom_error: Option<SharedString>,
    // The draft text the refusal was raised for.
    custom_error_for: Option<SharedString>,
    // The text of the open custom method field that a save sent, until it is typed over.
    custom_sent: Option<SentMethod>,
    params: Entity<KvTable>,
    headers: Entity<KvTable>,
    default_headers: Entity<DefaultHeadersSection>,
    inherited_headers: Entity<InheritedHeadersSection>,
    vars: Entity<KvTable>,
    post_response: Entity<KvTable>,
    body: Entity<BodySection>,
    graphql: Entity<GraphqlSection>,
    auth: Entity<AuthSection>,
    assertions: Entity<AssertionsSection>,
    settings: Entity<SettingsSection>,
    ws_messages: Entity<WsMessagesSection>,
    grpc_messages: Entity<GrpcMessagesSection>,
    ws_settings: Entity<WsSettingsSection>,
    sio_messages: Entity<SioMessagesSection>,
    sio_settings: Entity<SioSettingsSection>,
    // A Socket.IO tab's namespace, beside its URL.
    sio_namespace: Entity<InputState>,
    docs: Entity<DocsSection>,
    script: Entity<ScriptSection>,
    // An MCP tab's after-call script and tests; only the section for the tab's kind is drawn.
    mcp_script: Entity<ScriptSection>,
    // A gRPC tab's call hooks and tests.
    grpc_script: Entity<ScriptSection>,
    send_model: Entity<SendModel>,
    // A WebSocket tab's session and its log pane; dropping the editor closes the session.
    ws_model: Entity<WsModel>,
    ws_log: Entity<WsLogView>,
    // The tab's session (live, open) as last drawn, WebSocket or MCP by the tab's kind, so a
    // flood of log rows never redraws the editor.
    session_shown: (bool, bool),
    // Whether an MCP request was in flight as last drawn; the Disconnect tooltip follows it.
    mcp_calling: bool,
    // An MCP tab's session, its tools pane and its output view.
    mcp_model: Entity<McpModel>,
    mcp_tools: Entity<McpToolsSection>,
    mcp_resources: Entity<McpResourcesSection>,
    mcp_prompts: Entity<McpPromptsSection>,
    mcp_calls: Entity<McpCallsSection>,
    mcp_process: Entity<McpProcessSection>,
    mcp_output: Entity<McpOutputView>,
    // A gRPC tab's schema and its Method section.
    grpc_model: Entity<GrpcModel>,
    grpc_method: Entity<GrpcMethodSection>,
    // A gRPC tab's call and its log pane; dropping the editor aborts the call.
    grpc_call: Entity<GrpcCallModel>,
    grpc_log: Entity<GrpcLogView>,
    // Whether the auth picker last offered only the gRPC modes.
    grpc_auth: bool,
    // Whether the URL bar last showed a stdio item's command.
    url_is_command: bool,
    // The URL bar's placeholder as last set.
    url_holder: &'static str,
    // The Send, Cancel and Stop buttons swap inside this focus scope, and the last one drawn.
    slot_focus: FocusHandle,
    // Tracks the section body so a switch can tell the focused control is about to unmount.
    section_body_focus: FocusHandle,
    slot_kind: Cell<u8>,
    // The last live result seen, so each successful send refreshes the token panel once.
    last_result: Weak<RequestResult>,
    // The result whose script errors the script editors mark now.
    marked: Weak<RequestResult>,
    response: Entity<ResponsePane>,
    split: Entity<ResizableState>,
    split_axis: Orientation,
    // Stores a dragged split's share in the workspace; replaced with the split.
    _split_sub: Subscription,
    // The ratio the open split was last sized to; `None` until it is sized afresh.
    applied_ratio: Option<f32>,
    // The split's room, shared with the response pane for sizing a comparison.
    response_room: Rc<Cell<Pixels>>,
    // Whether the button group last laid out on a line of its own, below the method and URL.
    buttons_wrapped: Rc<Cell<bool>>,
    base: Vec<Param>,
    header_base: Vec<KeyValue>,
    var_base: Vec<Variable>,
    post_response_base: Vec<PostResponseVar>,
    section: Section,
    // The section strip's scroll, so the chosen section can be scrolled into view.
    section_scroll: ScrollHandle,
    // The section body's scroll, reset on a section change so each section opens at its top.
    body_scroll: ScrollHandle,
    // Scrolls the section body to the control Tab lands on.
    follow: FocusFollow,
    // The request column's scroll, read for the cue that more lies below.
    column_scroll: ScrollHandle,
    // The focused GraphQL caret or Docs row last followed, and how many renders may still follow it.
    caret_key: Option<crate::graphql_section::CaretKey>,
    caret_follow: u8,
    // Renders left in which the section body follows the script caret a snippet insert or a
    // search hit placed.
    snippet_follow: u8,
    section_reveal: ui::Reveal,
    // Keeps the section tab that holds keyboard focus in view, apart from the chosen one.
    section_focus_reveal: ui::Reveal,
    section_fades: ui::StripFades,
    // A focus marker under each section tab, indexed by `Section as usize`.
    section_markers: Vec<FocusHandle>,
    pinned: bool,
    unit: UrlParamsUnit,
    // The structured edits this tab can undo and redo.
    history: EditHistory,
    // The dirty flag and reload stamp the last refresh saw; a save or a reload ends typing runs.
    checkpoint: Option<(bool, u64)>,
    // The generated test text just appended; its edit is an undo step, unlike script typing.
    script_step: Option<String>,
    sent: HashMap<u64, Section>,
    // Moves to a secret awaiting the name the actor takes, by command id.
    moves: HashMap<u64, PendingMove>,
    // The snapshots each field's controls loaded; its edits are built from that content.
    loaded: LoadStamps<Field>,
    // Set while a table change is sent whose rows the table no longer shows.
    lagging: bool,
    pasted: Option<Pasted>,
    // Counts pastes and dismissals, so a late reply to an older paste is ignored.
    paste_generation: u64,
    focus: FocusHandle,
    _subs: Vec<Subscription>,
    _restore: Option<Task<()>>,
    variables: Option<Arc<VariableSet>>,
    // The context generation `variables` was built in.
    variables_context: u64,
    vars_key: Option<VarsKey>,
    _variables: Option<Task<()>>,
    // The names the actor last found undefined for this request, sorted.
    undefined: Vec<String>,
    // What the request sends, the selected environment and what it inherits as the last
    // refresh saw them; a change in any makes a shown error stale.
    seen_view: Option<SentShape>,
    seen_env: Option<Option<String>>,
    seen_inherited: Option<Inherited>,
    // The breadcrumb, URL row parts and section bar, each drawn as its own cached view.
    chrome: Vec<Slot<RequestEditor, PartInputs>>,
    // The request name being retyped in the breadcrumb, and the name crumb's focus.
    title_rename: Option<title_rename::TitleRename>,
    title_focus: FocusHandle,
}

// Everything a chrome part's render reads that does not notify the part itself: a frame
// whose inputs differ from the last draws the part afresh. Theme, focus and key binding
// changes refresh the whole window, so they need no place here; the slot adds the layout.
#[derive(Clone, PartialEq)]
enum PartInputs {
    // The method shown (the select's setters do not notify, so a reload's method must),
    // whether the custom field stands in for the picker, and whether a refused verb marks
    // it (the icon appears or clears without the part notifying).
    // The request kind leads: a WebSocket request shows its tag in the picker's place. An MCP
    // request's switch follows its shown transport and whether the switch is locked.
    Method(
        RequestKind,
        Option<SharedString>,
        bool,
        bool,
        Option<McpTransport>,
        bool,
    ),
    Breadcrumb(Option<Crumbs>),
    // Whether the URL is locked, whether it holds a stdio command, the variable set
    // (identity and revision) it tints from, and whether a Socket.IO namespace field follows it.
    Url(bool, bool, Option<(Same<VariableSet>, u64)>, bool),
    // The request kind (a WebSocket request has no Send), whether Save shows, which of Send,
    // Cancel and Stop the slot holds, whether the buttons last laid out on their own line,
    // the undefined names the badge lists, and whether an MCP request is in flight.
    Buttons(RequestKind, bool, u8, bool, Vec<SharedString>, bool),
    // The request kind, the shown section, and each strip section with its count and mode mark.
    Sections(
        RequestKind,
        Section,
        Vec<(Section, Option<usize>, Option<SharedString>)>,
    ),
}

mod title_rename;

// The breadcrumb's mark for a team collection that refuses saves.
const READ_ONLY_LABEL: &str = "Read only";

// What the breadcrumb line shows.
#[derive(Clone, PartialEq)]
struct Crumbs {
    root: PathBuf,
    item: ItemPath,
    collection: SharedString,
    // Where the collection lives, when another open collection shares its name.
    hint: Option<String>,
    folders: Vec<(String, ItemPath)>,
    // A draft is in no folder until saved, so its line names no folder.
    unsaved: bool,
    // A read-only team collection refuses saves, so the line says so where the user types.
    read_only: bool,
    title: String,
    tooltip: Option<String>,
    // Whether the name renames: a saved request in a writable collection.
    renames: bool,
    // While the name is retyped: why the typed name was refused, if it was.
    editing: Option<Option<String>>,
}

/// What the variable set was asked for: the request's view and the actor's context
/// generation. A view keeps its `Arc` until the request is touched, so identity is enough.
#[derive(Clone)]
struct VarsKey {
    request: Arc<RequestView>,
    context: u64,
}

impl PartialEq for VarsKey {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.request, &other.request) && self.context == other.context
    }
}

impl RequestEditor {
    /// An editor for the request tab `tab` of `workspace`.
    pub fn new(
        workspace: Entity<Workspace>,
        tab: TabId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let view = target_of(&workspace, tab, cx)
            .and_then(|(root, item)| workspace.read(cx).request(&root, &item, cx));
        let section = Section::first_for(view.as_ref().map_or(RequestKind::Http, |v| v.kind));
        let url_text = view.as_ref().map(|v| v.url.clone()).unwrap_or_default();
        let url = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(URL_PLACEHOLDER)
                .default_value(url_text)
        });

        let current = view.as_ref().map(|v| v.method.clone()).unwrap_or_default();
        let methods = picker_rows(&current);
        let selected = methods
            .iter()
            .position(|m| m.value() == current.as_str())
            .map(IndexPath::new);
        let method = cx.new(|cx| SelectState::new(methods, selected, window, cx));
        let custom_method =
            crate::hidden_tokens::input(window, cx, |s| s.placeholder(CUSTOM_METHOD_PLACEHOLDER));

        // One watch serves every table and section in the section body's scroll area.
        let follow = FocusFollow::default();
        let params = cx.new(|cx| {
            let mut t = KvTable::new(window, cx);
            t.set_follow(follow.clone());
            t.set_columns(KvColumns::DESCRIBED, cx);
            t
        });
        let headers = cx.new(|cx| {
            let mut t = KvTable::new(window, cx);
            t.set_follow(follow.clone());
            t.set_columns(KvColumns::DESCRIBED, cx);
            t.set_header_hints(true);
            t
        });
        let vars = cx.new(|cx| {
            let mut t = KvTable::new(window, cx);
            t.set_follow(follow.clone());
            kv_table::name_vars(&mut t, window, cx);
            t
        });
        let post_response = cx.new(|cx| {
            let mut t = KvTable::new(window, cx);
            t.set_follow(follow.clone());
            t.set_placeholders("Name", kv_table::POST_RESPONSE_PLACEHOLDER, window, cx);
            t.set_headings(kv_table::VAR_HEADINGS.0, kv_table::VAR_HEADINGS.1, cx);
            t
        });
        let collection_root = target_of(&workspace, tab, cx)
            .map(|(root, _)| root)
            .unwrap_or_default();
        let body = cx.new(|cx| BodySection::new(collection_root, window, cx));
        let body_table = body.read(cx).table().clone();
        body_table.update(cx, |t, _| t.set_follow(follow.clone()));
        let graphql = cx.new(|cx| GraphqlSection::new(window, cx));
        let auth = cx.new(|cx| AuthSection::new(window, cx));
        // Only an OAuth 2.0 auth has a token to read; the weak handle avoids a cycle
        // through the auth section, which owns the panel.
        let locate: Locate = {
            let (ws, auth) = (workspace.clone(), auth.downgrade());
            Box::new(move |cx| {
                let auth = auth.upgrade()?;
                if auth.read(cx).mode() != Some(AuthMode::OAuth2) {
                    return None;
                }
                target_of(&ws, tab, cx).map(|(r, i)| (r, Target::Request(i)))
            })
        };
        let panel = cx.new(|cx| TokenPanel::new(workspace.clone(), locate, cx));
        let me = cx.weak_entity();
        panel.update(cx, |p, _| {
            p.set_commit(Rc::new(move |cx| {
                let _ = me.update(cx, |e, cx| e.commit_pending_secret(cx));
            }))
        });
        let oauth2 = auth.read(cx).oauth2().clone();
        oauth2.update(cx, |o, cx| {
            o.set_token_panel(Some(panel), cx);
            o.set_follow(follow.clone());
        });
        let assertions = cx.new(|cx| {
            let mut section = AssertionsSection::new(window, cx);
            section.set_follow(follow.clone());
            section
        });
        let settings = cx.new(|cx| {
            let mut section = SettingsSection::new(window, cx);
            section.set_follow(follow.clone());
            section
        });
        let default_headers = cx.new(|cx| DefaultHeadersSection::new(window, cx));
        let inherited_headers = cx.new(|cx| InheritedHeadersSection::new(window, cx));
        let docs = cx.new(|cx| DocsSection::new(window, cx));
        let ws_messages = cx.new(|cx| WsMessagesSection::new(window, cx));
        let grpc_messages = cx.new(|cx| GrpcMessagesSection::new(window, cx));
        let ws_settings = cx.new(|cx| WsSettingsSection::new(window, cx));
        let sio_messages = cx.new(|cx| SioMessagesSection::new(window, cx));
        let sio_settings = cx.new(|cx| SioSettingsSection::new(window, cx));
        let sio_namespace = crate::hidden_tokens::input(window, cx, |s| s.placeholder("/"));
        let script = cx.new(|cx| {
            ScriptSection::new(
                &[
                    ScriptPhase::PreRequest,
                    ScriptPhase::PostResponse,
                    ScriptPhase::Tests,
                ],
                window,
                cx,
            )
        });
        let mcp_script = cx.new(|cx| {
            ScriptSection::with_flavor(
                &[
                    ScriptPhase::BeforeConnect,
                    ScriptPhase::PostResponse,
                    ScriptPhase::Tests,
                    ScriptPhase::AfterClose,
                ],
                ScriptFlavor::Mcp,
                window,
                cx,
            )
        });
        let grpc_script = cx.new(|cx| {
            ScriptSection::with_flavor(
                RequestKind::Grpc.script_phases(),
                ScriptFlavor::Grpc,
                window,
                cx,
            )
        });
        // A side chosen earlier for this request this session wins over the first load's default.
        if let Some(side) = target_of(&workspace, tab, cx)
            .and_then(|(root, item)| workspace.read(cx).script_side(&root, &item))
        {
            script.update(cx, |s, cx| s.show(side, cx));
        }
        let send_model = cx.new(|_| SendModel::new(workspace.clone()));
        let ws_model = cx.new(|_| WsModel::new(workspace.clone()));
        let ws_log = cx.new(|cx| WsLogView::new(ws_model.clone(), window, cx));
        let mcp_model = cx.new(|_| McpModel::new(workspace.clone()));
        let mcp_tools = cx.new(|cx| McpToolsSection::new(mcp_model.clone(), window, cx));
        let mcp_resources = cx.new(|cx| McpResourcesSection::new(mcp_model.clone(), window, cx));
        let mcp_prompts = cx.new(|cx| McpPromptsSection::new(mcp_model.clone(), window, cx));
        let mcp_calls = cx.new(|cx| McpCallsSection::new(mcp_model.clone(), window, cx));
        let mcp_output = cx.new(|cx| McpOutputView::new(mcp_model.clone(), window, cx));
        let mcp_process = cx.new(|cx| McpProcessSection::new(window, cx));
        let grpc_model = cx.new(|_| GrpcModel::new(workspace.clone()));
        let grpc_method = cx.new(|cx| GrpcMethodSection::new(grpc_model.clone(), window, cx));
        let grpc_call = cx.new(|_| GrpcCallModel::new(workspace.clone(), grpc_model.clone()));
        let grpc_log = cx.new(|cx| GrpcLogView::new(grpc_call.clone(), window, cx));
        let history_target: HistoryTarget = {
            let ws = workspace.clone();
            Rc::new(move |cx| target_of(&ws, tab, cx))
        };
        let key: HistoryTarget = {
            let ws = workspace.clone();
            Rc::new(move |cx| history_key(ws.read(cx), tab))
        };
        let response = cx.new(|cx| {
            ResponsePane::new(send_model.clone(), window, cx).with_history(history_target, key, cx)
        });
        let response_body = response.read(cx).body().clone();
        response_body.update(cx, |b, _| b.set_assert_offered(true));
        let response_room = response.read(cx).room_cell();
        let restore = Self::restore_kept(&workspace, tab, &send_model, cx);
        let mut subs = vec![
            // The URL bar also holds a stdio command, so a hidden character in it is named.
            hidden_tokens::watch(&url, cx),
            // The URL bar swaps Send and Cancel as the model starts and stops sending.
            cx.observe(&send_model, |this, _, cx| {
                this.clear_notice_after_send(cx);
                this.mark_script_errors(cx);
                cx.notify()
            }),
            cx.observe(&ws_model, |this, _, cx| this.follow_session_phase(cx)),
            cx.observe(&mcp_model, |this, _, cx| this.follow_session_phase(cx)),
            cx.observe(&grpc_model, |this, _, cx| this.feed_grpc_method(cx)),
            cx.observe(&grpc_call, |this, _, cx| this.follow_session_phase(cx)),
            cx.observe_in(&workspace, window, |this, _, window, cx| {
                this.refresh(window, cx)
            }),
            cx.subscribe_in(
                &url,
                window,
                |this, state, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => {
                        let text = state.read(cx).value().to_string();
                        this.edit_url(&text, window, cx);
                    }
                    InputEvent::PressEnter {
                        secondary: false, ..
                    } => this.send_on_enter(cx),
                    _ => {}
                },
            ),
            cx.subscribe_in(
                &workspace,
                window,
                |this, _, event, window, cx| match event {
                    WorkspaceEvent::Notices { root, notices, .. } => {
                        this.mark_refused(root, notices, cx)
                    }
                    WorkspaceEvent::Delivered { root, acked, .. } => {
                        this.delivered(root, *acked, cx)
                    }
                    WorkspaceEvent::SplitRatio => cx.notify(),
                    WorkspaceEvent::Reverted { root, target } => {
                        this.reverted(root, target, window, cx)
                    }
                    _ => {}
                },
            ),
            cx.subscribe_in(
                &custom_method,
                window,
                |this, input, event: &InputEvent, _, cx| {
                    if !matches!(event, InputEvent::Change) {
                        return;
                    }
                    // An edit of the draft retires what is known of the old one. Enter
                    // re-emits Change with the text unchanged, which must not.
                    let text = input.read(cx).value();
                    if this.custom_error_for.as_ref() != Some(&text) {
                        this.custom_error = None;
                    }
                    this.custom_sent.take_if(|sent| sent.text != text);
                },
            ),
            held_text::watch(
                &custom_method,
                window,
                cx,
                |this: &Self, cx: &App| this.held_method(cx).is_some(),
                |this: &mut Self, _, window, cx| {
                    this.commit_custom_method(window, cx);
                    // Enter hands the keyboard back to the picker; a blur leaves focus where the
                    // user moved it.
                    if !this.custom_open && this.custom_method_focus(cx).is_focused(window) {
                        this.method_focus(cx).focus(window, cx);
                    }
                },
            ),
            cx.subscribe_in(
                &method,
                window,
                |this, _, event: &SelectEvent<Vec<IdItem>>, window, cx| {
                    if let SelectEvent::Confirm(Some(method)) = event {
                        if method.as_ref() == CUSTOM_METHOD_ROW {
                            this.open_custom_method(window, cx);
                            return;
                        }
                        // A user pick supersedes any draft; undo refreshes leave it alone.
                        this.empty_custom_method(window, cx);
                        this.set_method(method, window, cx);
                    }
                },
            ),
        ];
        for (table, section) in [
            (&params, Section::Params),
            (&headers, Section::Headers),
            (&vars, Section::Vars),
        ] {
            subs.push(cx.subscribe_in(
                table,
                window,
                move |this, table, event: &KvEvent, window, cx| {
                    let KvEvent::Changed(rows) = event;
                    this.lagging = kv_table::lags(table, rows, cx);
                    this.edit_rows(section, rows.clone(), window, cx);
                    this.lagging = false;
                },
            ));
        }
        subs.push(cx.subscribe_in(
            &post_response,
            window,
            |this, table, event: &KvEvent, _, cx| {
                let KvEvent::Changed(rows) = event;
                this.lagging = kv_table::lags(table, rows, cx);
                this.edit_post_response_rows(rows, cx);
                this.lagging = false;
            },
        ));
        // Each section's edit goes out through the same send path as the tables, held back
        // like theirs when it came from rows a reload replaced. An edit is delivered after any
        // refresh queued ahead of it, so `lags` also asks whether the section, reloaded since,
        // would now send something else.
        let on_edit = |this: &mut Self, edit: &SectionEdit, lags: bool, cx: &mut Context<Self>| {
            this.lagging = edit.lagging || lags;
            this.send_typed(edit.edit.clone(), None, edit.typed, cx);
            this.lagging = false;
        };
        subs.extend([
            cx.subscribe_in(&body, window, move |this, section, e, _, cx| {
                let lags = section.read(cx).lags(&e.edit);
                on_edit(this, e, lags, cx)
            }),
            cx.subscribe_in(&graphql, window, move |this, _, e, _, cx| {
                on_edit(this, e, false, cx)
            }),
            cx.subscribe_in(
                &graphql,
                window,
                |this, section, _: &SchemaAction, window, cx| {
                    let Some((root, item)) = this.target(cx) else {
                        return;
                    };
                    let url = section.read(cx).schema_url().to_owned();
                    crate::schema_load::load_from_server(
                        &this.workspace,
                        &root,
                        item,
                        url,
                        window,
                        cx,
                    );
                },
            ),
            cx.subscribe_in(
                &auth,
                window,
                move |this, section, e: &SectionEdit, _, cx| {
                    this.lagging = section.read(cx).lags(e);
                    // Keystrokes in the auth fields share one typing key, so a run is one step.
                    this.send_typed(e.edit.clone(), Some(Section::Auth), Some(AUTH_TYPING), cx);
                    this.lagging = false;
                },
            ),
            cx.subscribe_in(&assertions, window, move |this, section, e, _, cx| {
                let lags = match &e.edit {
                    Edit::Assertions(sent) => section.read(cx).lags(sent, cx),
                    _ => false,
                };
                on_edit(this, e, lags, cx)
            }),
            // Assert this value on the response body adds a row to this request.
            cx.subscribe_in(
                &response_body,
                window,
                |this, _, e: &crate::body_view::AssertValue, window, cx| {
                    this.show(Section::Assertions, cx);
                    this.assertions
                        .update(cx, |s, cx| s.add_assertion(&e.0, window, cx));
                },
            ),
            // Schema test on the response body appends a generated test to the tests script.
            cx.subscribe_in(
                &response_body,
                window,
                |this, _, e: &crate::body_view::SchemaTest, window, cx| {
                    if this.kind(cx).is_session() {
                        return;
                    }
                    let tests = this.script.read(cx).code(ScriptPhase::Tests).cloned();
                    let current = tests.map(|c| c.read(cx).value().to_string());
                    let current = current.unwrap_or_default();
                    let Some(text) = apinata_core::schema_test_script(&current, &e.0) else {
                        return;
                    };
                    this.show(Section::Script, cx);
                    this.script_step = Some(text.clone());
                    let added = this.script.update(cx, |s, cx| {
                        s.show(ScriptPhase::Tests, cx);
                        s.append_text(ScriptPhase::Tests, &text, window, cx)
                    });
                    // Nothing was emitted without an editor, so the mark must not linger.
                    if !added {
                        this.script_step = None;
                    }
                },
            ),
            cx.subscribe_in(&settings, window, move |this, section, e, _, cx| {
                let lags = section.read(cx).lags(&e.edit, cx);
                on_edit(this, e, lags, cx)
            }),
            cx.subscribe_in(
                &ws_messages,
                window,
                move |this, section, e: &SectionEdit, _, cx| {
                    let lags = section.read(cx).lags(&e.edit);
                    on_edit(this, e, lags, cx)
                },
            ),
            cx.subscribe_in(
                &grpc_messages,
                window,
                move |this, section, e: &SectionEdit, _, cx| {
                    let lags = section.read(cx).lags(&e.edit);
                    on_edit(this, e, lags, cx)
                },
            ),
            cx.subscribe_in(
                &sio_messages,
                window,
                move |this, section, e: &SectionEdit, _, cx| {
                    let lags = section.read(cx).lags(&e.edit);
                    on_edit(this, e, lags, cx)
                },
            ),
            cx.subscribe_in(&sio_settings, window, move |this, section, e, _, cx| {
                let lags = section.read(cx).lags(&e.edit);
                on_edit(this, e, lags, cx)
            }),
            // The namespace sends on every keystroke, as the URL does, so a connect never reads
            // a stale draft.
            cx.subscribe(&sio_namespace, |this, state, e: &InputEvent, cx| {
                if matches!(e, InputEvent::Change) {
                    let text = state.read(cx).value().to_string();
                    this.send_edit(Edit::SioNamespace(text), None, cx);
                }
            }),
            cx.subscribe(&ws_messages, |this, _, e: &WsSendRequest, cx| {
                this.ws_send(*e, cx)
            }),
            cx.subscribe(&sio_messages, |this, _, e: &SioEmit, cx| {
                this.sio_emit(*e, cx)
            }),
            cx.subscribe(&grpc_messages, |this, _, e: &GrpcSendMessage, cx| {
                this.grpc_send_card(e.0, cx)
            }),
            cx.subscribe(&mcp_tools, |this, _, e: &McpToolsEvent, cx| match e {
                McpToolsEvent::Call => this.mcp_call(cx),
            }),
            cx.subscribe(
                &mcp_resources,
                |this, _, e: &McpResourcesEvent, cx| match e {
                    McpResourcesEvent::Read => this.mcp_read(cx),
                },
            ),
            cx.subscribe(&mcp_prompts, |this, _, e: &McpPromptsEvent, cx| match e {
                McpPromptsEvent::Get => this.mcp_get(cx),
            }),
            cx.subscribe_in(
                &grpc_method,
                window,
                move |this, _, e: &SectionEdit, _, cx| on_edit(this, e, false, cx),
            ),
            cx.subscribe(&grpc_method, |this, _, e: &GrpcMethodEvent, cx| match e {
                GrpcMethodEvent::Load => this.grpc_load(cx),
            }),
            // The section's indexes name the list it shows, so after an edit it shows the list
            // just sent at once; waiting for the save would let a quick click hit another call.
            cx.subscribe_in(&mcp_calls, window, |this, section, e, window, cx| {
                match e {
                    McpCallsEvent::Select(i) => this.select_mcp_call(*i, cx),
                    McpCallsEvent::Run(i) => {
                        this.run_mcp_call(*i, cx);
                        return;
                    }
                    McpCallsEvent::Save => _ = this.save_mcp_call(cx),
                    McpCallsEvent::Rename(i, title) => this.rename_mcp_call(*i, title, cx),
                    McpCallsEvent::Delete(i) => this.delete_mcp_call(*i, cx),
                }
                let list = this.mcp_call_list(cx);
                section.update(cx, |s, cx| s.load(&list, window, cx));
            }),
            cx.subscribe_in(&mcp_process, window, move |this, section, e, _, cx| {
                let lags = section.read(cx).lags(&e.edit);
                on_edit(this, e, lags, cx)
            }),
            cx.subscribe_in(&ws_settings, window, move |this, section, e, _, cx| {
                let lags = section.read(cx).lags(&e.edit);
                on_edit(this, e, lags, cx)
            }),
            cx.subscribe_in(&default_headers, window, move |this, section, e, _, cx| {
                let lags = section.read(cx).lags(&e.edit);
                on_edit(this, e, lags, cx)
            }),
            cx.subscribe_in(
                &inherited_headers,
                window,
                |this, _, e: &OpenSource, _, cx| this.open_header_source(&e.0, cx),
            ),
            // The text sections read their editor when its change arrives, after any refresh,
            // so their edits never predate a load.
            cx.subscribe_in(&docs, window, move |this, _, e, _, cx| {
                on_edit(this, e, false, cx)
            }),
            cx.subscribe_in(&script, window, move |this, _, e, _, cx| {
                on_edit(this, e, false, cx)
            }),
            cx.subscribe_in(&grpc_script, window, move |this, _, e, _, cx| {
                on_edit(this, e, false, cx)
            }),
            cx.subscribe_in(
                &mcp_script,
                window,
                move |this, _, e: &SectionEdit, _, cx| {
                    // This section has no before-request editor, so such an edit is the unrun
                    // notice's Remove; marked as a script step, undo brings the script back.
                    if let Edit::Script(ScriptPhase::PreRequest, text) = &e.edit {
                        this.script_step = Some(text.clone());
                    }
                    on_edit(this, e, false, cx)
                },
            ),
            cx.subscribe_in(&script, window, |this, _, e: &SnippetChosen, window, cx| {
                this.insert_snippet(e.0, e.1, window, cx);
            }),
            cx.subscribe(&script, |this, _, e: &SideChosen, cx| {
                let ws = this.workspace.clone();
                if let Some((root, item)) = target_of(&ws, this.tab, cx) {
                    ws.update(cx, |w, _| w.set_script_side(&root, item, e.0));
                }
            }),
        ]);
        // The split follows a settings change, such as the orientation toggle, at once.
        if let Some(app) = cx.try_global::<AppState>() {
            subs.push(cx.observe(&app.settings.clone(), |_, _, cx| cx.notify()));
        }
        subs.extend(ui::on_density(cx, |e, _| e.follow.reveal()));
        let split = cx.new(|_| ResizableState::default());
        let split_sub = Self::watch_split(&split, cx);
        let split_axis = Self::orientation_in(cx);
        let me = cx.weak_entity();
        let chrome = ChromePart::ALL
            .iter()
            .map(|&part| Slot::new(me.clone(), part, part.sized_by_content(), cx))
            .collect();
        let mut editor = RequestEditor {
            workspace,
            compare: None,
            tab,
            url,
            method,
            custom_method,
            custom_open: false,
            custom_error: None,
            custom_error_for: None,
            custom_sent: None,
            params,
            headers,
            default_headers,
            inherited_headers,
            vars,
            post_response,
            body,
            graphql,
            auth,
            assertions,
            settings,
            ws_messages,
            grpc_messages,
            ws_settings,
            sio_messages,
            sio_settings,
            sio_namespace,
            docs,
            script,
            mcp_script,
            grpc_script,
            send_model,
            ws_model,
            mcp_model,
            mcp_tools,
            mcp_resources,
            mcp_prompts,
            mcp_calls,
            mcp_process,
            mcp_output,
            grpc_model,
            grpc_method,
            grpc_call,
            grpc_log,
            grpc_auth: false,
            url_is_command: false,
            url_holder: URL_PLACEHOLDER,
            ws_log,
            session_shown: (false, false),
            mcp_calling: false,
            slot_focus: cx.focus_handle(),
            section_body_focus: cx.focus_handle(),
            slot_kind: Cell::new(0),
            last_result: Weak::new(),
            marked: Weak::new(),
            response,
            split,
            split_axis,
            _split_sub: split_sub,
            applied_ratio: None,
            response_room,
            buttons_wrapped: Rc::default(),
            base: Vec::new(),
            header_base: Vec::new(),
            var_base: Vec::new(),
            post_response_base: Vec::new(),
            section,
            section_scroll: ScrollHandle::new(),
            body_scroll: ScrollHandle::new(),
            follow,
            column_scroll: ScrollHandle::new(),
            caret_key: None,
            caret_follow: 0,
            snippet_follow: 0,
            section_reveal: ui::Reveal::whole_at_left(),
            section_focus_reveal: ui::Reveal::default(),
            section_fades: ui::StripFades::default(),
            section_markers: (0..SECTION_IDS)
                .map(|_| ui::tab_marker_handle(cx))
                .collect(),
            pinned: false,
            unit: UrlParamsUnit::default(),
            history: EditHistory::default(),
            checkpoint: None,
            script_step: None,
            sent: HashMap::new(),
            moves: HashMap::new(),
            loaded: LoadStamps::default(),
            lagging: false,
            pasted: None,
            paste_generation: 0,
            focus: cx.focus_handle(),
            _subs: subs,
            _restore: restore,
            variables: None,
            variables_context: 0,
            vars_key: None,
            _variables: None,
            undefined: Vec::new(),
            seen_view: None,
            seen_env: None,
            seen_inherited: None,
            chrome,
            title_rename: None,
            title_focus: cx.focus_handle().tab_stop(true),
        };
        editor.refresh(window, cx);
        editor
    }

    // The kept response loads off the UI thread; `restore` drops it if a send began meanwhile.
    fn restore_kept(
        workspace: &Entity<Workspace>,
        tab: TabId,
        send_model: &Entity<SendModel>,
        cx: &mut Context<Self>,
    ) -> Option<Task<()>> {
        let (root, item) = history_key(workspace.read(cx), tab)?;
        let store = cx.try_global::<ResponseStore>()?.clone();
        // Kept sends stay visible with remembering off, but then reading them must not migrate
        // or drop anything in the store.
        let remember = cx
            .try_global::<AppState>()
            .is_none_or(|app| app.settings.read(cx).get().remember_responses);
        let model = send_model.downgrade();
        Some(cx.spawn(async move |_, cx| {
            let load = cx.background_spawn(async move {
                if remember {
                    store.load(&root, &item)
                } else {
                    store.peek(&root, &item)
                }
            });
            let Some(stored) = load.await else { return };
            let restored = Restored {
                saved_at: stored.saved_at,
                body_dropped: stored.body_dropped,
                body_masked: stored.body_masked,
                masked_headers: stored.masked_headers,
                header_digests: stored.header_digests,
                tls_unverified: stored.tls_unverified,
                preview_clean: stored.preview_clean,
            };
            let result = Arc::new(stored.result);
            let _ = model.update(cx, |m, cx| m.restore(result, restored, cx));
        }))
    }

    // A new live result without an error clears the token panel's stale notice; a kept or
    // history result (`restored` set) is not a new send.
    fn clear_notice_after_send(&mut self, cx: &mut Context<Self>) {
        let model = self.send_model.read(cx);
        let SendState::Done(result) = model.state() else {
            return;
        };
        if model.restored().is_some() || Weak::ptr_eq(&self.last_result, &Arc::downgrade(result)) {
            return;
        }
        let ok = result.error.is_none();
        self.last_result = Arc::downgrade(result);
        if ok {
            refresh_token_panel(&self.auth, cx);
        }
    }

    // Marks the script errors of the result on show in the script editors, once per result;
    // anything but a finished result clears them.
    fn mark_script_errors(&mut self, cx: &mut Context<Self>) {
        let shown = match self.send_model.read(cx).state() {
            SendState::Done(result) => Some(Arc::clone(result)),
            _ => None,
        };
        let same = match (&shown, self.marked.upgrade()) {
            (Some(now), Some(before)) => Arc::ptr_eq(now, &before),
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        self.marked = shown.as_ref().map_or_else(Weak::new, Arc::downgrade);
        let notes = shown.as_deref().map(script_error_notes).unwrap_or_default();
        let view = self.script_view(cx).clone();
        view.update(cx, |s, cx| s.set_errors(&notes, cx));
    }

    /// The model sending this tab's request.
    pub fn send_model(&self) -> &Entity<SendModel> {
        &self.send_model
    }

    /// The pane showing this tab's response.
    pub fn response(&self) -> &Entity<ResponsePane> {
        &self.response
    }

    /// Sends the request as it is now; the tab's root and item are read at call time, so
    /// a rename or move the tab followed sends the new path.
    /// While the request runs, sending again cancels it instead, as the slot's button does.
    pub fn send(&mut self, _: &SendRequest, _window: &mut Window, cx: &mut Context<Self>) {
        self.send_from(None, cx);
    }

    // Sends as `send` does; a sign-in dialog the send opens hands focus to `opener` on closing.
    fn send_from(&mut self, opener: Option<WeakFocusHandle>, cx: &mut Context<Self>) {
        // A session kind never sends a plain HTTP request; only a WebSocket sends a message.
        match self.kind(cx) {
            RequestKind::Websocket => return self.ws_send_from(cx),
            RequestKind::Mcp => return self.mcp_send_from(cx),
            RequestKind::Grpc => return self.grpc_start(cx),
            RequestKind::SocketIo => return self.sio_connect_idle(cx),
            kind if kind.is_session() => return,
            _ => {}
        }
        // A hover card left open would sit over the response that is about to arrive.
        self.graphql.update(cx, |g, cx| g.close_hovers(cx));
        if self.cancel_running(cx) {
            return;
        }
        let Some((root, item)) = self.target(cx) else {
            return;
        };
        self.commit_pending_secret(cx);
        let key = history_key(self.workspace.read(cx), self.tab);
        self.send_model.update(cx, |m, cx| {
            m.sign_in_returns_to(opener);
            m.send_keyed(&root, item, key, cx)
        });
    }

    // A plain Enter in the URL field starts what Send would start, but never stops a running
    // request or sends a message on an open socket: those stay with the button and Ctrl+Enter.
    fn send_on_enter(&mut self, cx: &mut Context<Self>) {
        if self.kind(cx) == RequestKind::Websocket {
            let idle = !matches!(
                self.ws_model.read(cx).phase(),
                WsPhase::Open | WsPhase::Connecting | WsPhase::Closing
            );
            if idle && let Some((root, item)) = self.target(cx) {
                self.ws_connect(&root, item, cx);
            }
            return;
        }
        if self.kind(cx) == RequestKind::Mcp {
            if !self.mcp_model.read(cx).is_live()
                && let Some((root, item)) = self.target(cx)
            {
                self.mcp_connect(&root, item, cx);
            }
            return;
        }
        if self.kind(cx) == RequestKind::Grpc {
            return self.grpc_start(cx);
        }
        if self.kind(cx) == RequestKind::SocketIo {
            return self.sio_connect_idle(cx);
        }
        if self.kind(cx).is_session() {
            return;
        }
        if !self.send_model.read(cx).is_sending() {
            self.send_from(None, cx);
        }
    }

    /// Does what the slot's button shows: Stop ends a streaming body and keeps what arrived,
    /// Cancel drops a send in flight. Returns false when nothing runs.
    pub fn cancel_running(&mut self, cx: &mut Context<Self>) -> bool {
        if self.ws_model.read(cx).is_live() {
            self.ws_model.update(cx, |m, cx| m.disconnect(cx));
            return true;
        }
        if self.mcp_model.read(cx).is_live() {
            return self.mcp_model.update(cx, |m, cx| m.stop(cx));
        }
        if self.grpc_call.read(cx).is_live() {
            self.grpc_call.update(cx, |m, cx| m.cancel(cx));
            return true;
        }
        let model = self.send_model.read(cx);
        if model.is_streaming() {
            self.send_model.update(cx, |m, cx| m.stop(cx));
        } else if model.is_sending() {
            self.send_model.update(cx, |m, cx| m.cancel(cx));
        } else {
            return false;
        }
        true
    }

    /// The tab's WebSocket session.
    pub fn ws_model(&self) -> &Entity<WsModel> {
        &self.ws_model
    }

    /// The tab's MCP session.
    pub fn mcp_model(&self) -> &Entity<McpModel> {
        &self.mcp_model
    }

    /// The Tools section of an MCP tab.
    pub fn mcp_tools(&self) -> &Entity<McpToolsSection> {
        &self.mcp_tools
    }

    /// The Resources section of an MCP tab.
    pub fn mcp_resources(&self) -> &Entity<McpResourcesSection> {
        &self.mcp_resources
    }

    /// The Prompts section of an MCP tab.
    pub fn mcp_prompts(&self) -> &Entity<McpPromptsSection> {
        &self.mcp_prompts
    }

    /// The Calls section of an MCP tab.
    pub fn mcp_calls(&self) -> &Entity<McpCallsSection> {
        &self.mcp_calls
    }

    /// Saves the selected tool's draft, as typed, as a new selected call; false without a
    /// selected tool.
    pub fn save_mcp_call(&mut self, cx: &mut Context<Self>) -> bool {
        let Some((tool, arguments)) = ({
            let m = self.mcp_model.read(cx);
            m.selected_tool().map(|t| (t.to_owned(), m.args_for(t)))
        }) else {
            return false;
        };
        let (next, _) = mcp_calls::save_as(&self.mcp_call_list(cx), &tool, &arguments);
        self.send_edit(Edit::McpCalls(next), None, cx);
        true
    }

    /// Makes call `index` the selected one and loads its arguments into its tool's draft.
    pub fn select_mcp_call(&mut self, index: usize, cx: &mut Context<Self>) {
        let list = self.mcp_call_list(cx);
        let Some(call) = list.get(index).cloned() else {
            return;
        };
        // Picking the selected call again still reloads its arguments but writes nothing.
        let next = mcp_calls::select(&list, index);
        if next != list {
            self.send_edit(Edit::McpCalls(next), None, cx);
        }
        (self.mcp_model).update(cx, |m, cx| m.load_call(&call.tool, &call.arguments, cx));
    }

    /// Calls call `index`'s tool with its arguments; false unless the session is open and free.
    pub fn run_mcp_call(&mut self, index: usize, cx: &mut Context<Self>) -> bool {
        let Some((root, item)) = self.target(cx) else {
            return false;
        };
        let Some(call) = self.mcp_call_list(cx).get(index).cloned() else {
            return false;
        };
        let ran = self.mcp_model.update(cx, |m, cx| {
            m.run_saved(&root, item, &call.tool, &call.arguments, Some(index), cx)
        });
        if ran {
            self.keep_tab(cx);
        }
        ran
    }

    /// Retitles call `index`; a blank title falls back to its tool name.
    pub fn rename_mcp_call(&mut self, index: usize, title: &str, cx: &mut Context<Self>) {
        let list = self.mcp_call_list(cx);
        let next = mcp_calls::rename(&list, index, title);
        if next != list {
            self.send_edit(Edit::McpCalls(next), None, cx);
        }
    }

    /// Deletes call `index`.
    pub fn delete_mcp_call(&mut self, index: usize, cx: &mut Context<Self>) {
        let list = self.mcp_call_list(cx);
        if index < list.len() {
            self.send_edit(Edit::McpCalls(mcp_calls::remove(&list, index)), None, cx);
        }
    }

    // The saved calls as far as the editor knows: the list last sent while it is in flight,
    // else the view's, so a second edit sent before the first lands builds on it.
    fn mcp_call_list(&mut self, cx: &App) -> Vec<McpCall> {
        let Some(view) = self.view(cx) else {
            return Vec::new();
        };
        let read = |e: &Edit| view_edit(&view, e);
        let probe = Edit::McpCalls(Vec::new());
        let busy = self.busy(Field::McpCalls, cx);
        edit_track::rebase(&mut self.history, busy, &read, &probe);
        match edit_track::prior_of(&self.history, &read, &probe) {
            Some(Edit::McpCalls(list)) => list,
            _ => Vec::new(),
        }
    }

    /// The Process section of a stdio MCP tab.
    pub fn mcp_process(&self) -> &Entity<McpProcessSection> {
        &self.mcp_process
    }

    /// The sections this tab shows: a stdio MCP item's are Tools, Process, Vars and Docs.
    pub fn sections(&self, cx: &App) -> &'static [Section] {
        match self.view(cx) {
            Some(view) if is_stdio(&view) => &MCP_STDIO_SECTIONS,
            Some(view) => Section::for_kind(view.kind),
            None => Section::for_kind(RequestKind::Http),
        }
    }

    /// The schema of a gRPC tab.
    pub fn grpc_model(&self) -> &Entity<GrpcModel> {
        &self.grpc_model
    }

    /// The Method section of a gRPC tab.
    pub fn grpc_method(&self) -> &Entity<GrpcMethodSection> {
        &self.grpc_method
    }

    /// The call of a gRPC tab.
    pub fn grpc_call(&self) -> &Entity<GrpcCallModel> {
        &self.grpc_call
    }

    // Send or Start on a gRPC tab starts the call against the tab's path; a live call ignores
    // it, since Cancel is the slot's button then.
    fn grpc_start(&mut self, cx: &mut Context<Self>) {
        if self.grpc_call.read(cx).is_live() {
            return;
        }
        if let Some((root, item)) = self.target(cx) {
            self.grpc_call.update(cx, |m, cx| m.start(&root, item, cx));
        }
    }

    // The kind the send slot follows while no call is live: the file's methodType, else the
    // loaded schema's kind for the chosen method.
    fn grpc_slot_kind(&self, cx: &App) -> Option<GrpcMethodType> {
        let view = self.view(cx)?;
        let grpc = view.grpc.as_ref()?;
        grpc.method_type
            .or_else(|| self.grpc_model.read(cx).method_kind(&grpc.method))
    }

    // Tells the message cards the chosen method's kind and input example. The file's methodType
    // wins; without one, the loaded schema's kind is used. Unknown stays None.
    fn feed_grpc_method(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self.view(cx) else {
            return;
        };
        let Some(grpc) = view.grpc.as_ref() else {
            return;
        };
        let model = self.grpc_model.read(cx);
        let kind = grpc.method_type.or_else(|| model.method_kind(&grpc.method));
        let example = model.example_for(&grpc.method);
        (self.grpc_messages).update(cx, |s, cx| s.set_method(kind, example, cx));
    }

    // Loads the schema the item names, stamped with its current inputs: Reflect or Reload.
    fn grpc_load(&mut self, cx: &mut Context<Self>) {
        let Some((root, item)) = self.target(cx) else {
            return;
        };
        let snapshot = self.workspace.read(cx).snapshot(&root, cx);
        let Some(inputs) = snapshot.and_then(|s| SchemaInputs::of(&s, &item)) else {
            return;
        };
        self.grpc_model
            .update(cx, |m, cx| m.load(&root, item, inputs, cx));
    }

    /// The output pane of an MCP tab: its result and its log.
    pub fn mcp_output(&self) -> &Entity<McpOutputView> {
        &self.mcp_output
    }

    // Call from the Tools section, read against the tab's path at click time.
    fn mcp_call(&mut self, cx: &mut Context<Self>) {
        let Some((root, item)) = self.target(cx) else {
            return;
        };
        self.mcp_call_tool(&root, item, cx);
    }

    // Read from the Resources section; a resource needs no path, only an open session.
    fn mcp_read(&mut self, cx: &mut Context<Self>) {
        if self.target(cx).is_some() {
            self.mcp_read_resource(cx);
        }
    }

    // Get from the Prompts section, read against the tab's path at click time.
    fn mcp_get(&mut self, cx: &mut Context<Self>) {
        let Some((root, item)) = self.target(cx) else {
            return;
        };
        self.mcp_get_prompt(&root, item, cx);
    }

    // Send on a WebSocket tab: a closed tab connects, an open one sends the selected message,
    // and one connecting or closing waits.
    fn ws_send_from(&mut self, cx: &mut Context<Self>) {
        let Some((root, item)) = self.target(cx) else {
            return;
        };
        match self.ws_model.read(cx).phase() {
            WsPhase::Open => self
                .ws_model
                .update(cx, |m, cx| m.send_selected(&root, item, cx)),
            WsPhase::Connecting | WsPhase::Closing => {}
            _ => self.ws_connect(&root, item, cx),
        }
    }

    // Send and Enter on a Socket.IO tab only connect, and only while no session is live;
    // events go out from the cards and Emit all alone.
    fn sio_connect_idle(&mut self, cx: &mut Context<Self>) {
        if !self.ws_model.read(cx).is_live()
            && let Some((root, item)) = self.target(cx)
            && self
                .ws_model
                .update(cx, |m, cx| m.connect_sio(&root, item, cx))
        {
            self.keep_tab(cx);
        }
    }

    // A card's Emit or Emit all, read against the tab's path at click time; Emit all stops at
    // the first event the session refuses.
    fn sio_emit(&mut self, request: SioEmit, cx: &mut Context<Self>) {
        let Some((root, item)) = self.target(cx) else {
            return;
        };
        self.ws_model.update(cx, |m, cx| match request {
            SioEmit::One(index) => m.emit(&root, item, index, cx),
            SioEmit::All => m.emit_all(&root, item, cx),
        });
    }

    // Send on an MCP tab: an idle or ended session connects, an open one acts on the shown
    // section (reads a resource, gets a prompt, otherwise calls the tool), and one connecting
    // or closing waits.
    fn mcp_send_from(&mut self, cx: &mut Context<Self>) {
        let Some((root, item)) = self.target(cx) else {
            return;
        };
        match self.mcp_model.read(cx).phase() {
            McpPhase::Open => match self.section {
                Section::Resources => self.mcp_read_resource(cx),
                Section::Prompts => self.mcp_get_prompt(&root, item, cx),
                Section::Calls => {
                    if let Some(i) = mcp_calls::selected(&self.mcp_call_list(cx)) {
                        self.run_mcp_call(i, cx);
                    }
                }
                _ => self.mcp_call_tool(&root, item, cx),
            },
            McpPhase::Approving | McpPhase::Connecting | McpPhase::Closing => {}
            _ => self.mcp_connect(&root, item, cx),
        }
    }

    // Send and Send all from the Messages section, read against the tab's path at click time.
    fn ws_send(&mut self, request: WsSendRequest, cx: &mut Context<Self>) {
        let Some((root, item)) = self.target(cx) else {
            return;
        };
        self.ws_model.update(cx, |m, cx| match request {
            WsSendRequest::Selected => m.send_selected(&root, item, cx),
            WsSendRequest::All => m.send_all(&root, item, cx),
        });
    }

    // A card's Send queues that card's current draft on the open stream, read against the
    // tab's path at click time; a refusal shows in the log header.
    fn grpc_send_card(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some((root, item)) = self.target(cx) {
            (self.grpc_call).update(cx, |m, cx| m.send_message(&root, item, index, cx));
        }
    }

    // Redraws the URL bar's Connect slot and the Messages section's Send buttons only when the
    // session the tab's kind uses moves between idle, live and open, or an MCP call starts or ends.
    fn follow_session_phase(&mut self, cx: &mut Context<Self>) {
        let shown = match self.kind(cx) {
            RequestKind::Mcp => {
                let m = self.mcp_model.read(cx);
                (m.is_live(), *m.phase() == McpPhase::Open)
            }
            RequestKind::Grpc => {
                let m = self.grpc_call.read(cx);
                (
                    m.is_live(),
                    *m.phase() == GrpcCallPhase::Open && m.streams_input(),
                )
            }
            _ => {
                let m = self.ws_model.read(cx);
                (m.is_live(), *m.phase() == WsPhase::Open)
            }
        };
        let calling = self.kind(cx) == RequestKind::Mcp && self.mcp_model.read(cx).is_calling();
        if self.mcp_calling != calling {
            self.mcp_calling = calling;
            cx.notify();
        }
        if self.session_shown != shown {
            self.session_shown = shown;
            match self.kind(cx) {
                RequestKind::Mcp => {}
                RequestKind::Grpc => {
                    (self.grpc_messages).update(cx, |s, cx| s.set_open(shown.1, cx));
                }
                RequestKind::SocketIo => {
                    (self.sio_messages).update(cx, |s, cx| s.set_open(shown.1, cx));
                }
                _ => (self.ws_messages).update(cx, |s, cx| s.set_open(shown.1, cx)),
            }
            cx.notify();
        }
    }

    /// Whether the tab's WebSocket, MCP or gRPC session is connecting, open or closing.
    pub fn session_live(&self, cx: &App) -> bool {
        self.ws_model.read(cx).is_live()
            || self.mcp_model.read(cx).is_live()
            || self.grpc_call.read(cx).is_live()
    }

    /// The variables the request reads, once the actor has answered.
    pub fn variables(&self) -> Option<&Arc<VariableSet>> {
        self.variables.as_ref()
    }

    /// The URL bar's input.
    pub fn url_input(&self) -> &Entity<InputState> {
        &self.url
    }

    /// The URL as typed.
    pub fn url(&self, cx: &App) -> String {
        self.url.read(cx).value().to_string()
    }

    /// The URL input's focus.
    pub fn url_focus(&self, cx: &App) -> FocusHandle {
        self.url.read(cx).focus_handle(cx)
    }

    /// Puts the URL input's caret after its last character.
    pub fn url_caret_to_end(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let end = gpui_kit::component::input::Position::new(0, u32::MAX);
        self.url
            .update(cx, |u, cx| u.set_cursor_position(end, window, cx));
    }

    /// Where the URL input's caret is, in bytes.
    pub fn url_caret(&self, cx: &App) -> usize {
        self.url.read(cx).cursor()
    }

    /// The method picker's focus.
    pub fn method_focus(&self, cx: &App) -> FocusHandle {
        self.method.read(cx).focus_handle(cx)
    }

    /// The section tab holding keyboard focus, as `Section as usize` (on an HTTP or GraphQL
    /// request its index into [`Section::ALL`]), as last drawn.
    pub fn focused_section(&self, window: &Window, cx: &App) -> Option<usize> {
        ui::focused_tab(&self.section_markers, window, cx)
    }

    /// The section shown under the URL bar.
    pub fn section(&self) -> Section {
        self.section
    }

    /// The method picker's state.
    pub fn method_select(&self) -> &Entity<IdSelect> {
        &self.method
    }

    /// The method the picker shows.
    pub fn method(&self, cx: &App) -> Option<SharedString> {
        self.method.read(cx).selected_value().cloned()
    }

    /// The table of a table section: params, headers or vars.
    pub fn table(&self, section: Section) -> Option<&Entity<KvTable>> {
        match section {
            Section::Params => Some(&self.params),
            Section::Headers => Some(&self.headers),
            Section::Vars => Some(&self.vars),
            _ => None,
        }
    }

    /// The Post-response table under the Vars table.
    pub fn post_response_table(&self) -> &Entity<KvTable> {
        &self.post_response
    }

    /// The skip hints of the enabled rows with an expression, in row order.
    pub fn post_response_hints(&self, cx: &App) -> Vec<String> {
        let rows = self.post_response.read(cx).rows(cx);
        kv_table::post_response_hints(&self.post_response_base, &rows)
    }

    /// The body section.
    pub fn body(&self) -> &Entity<BodySection> {
        &self.body
    }

    /// The Default headers group under the headers.
    pub fn default_headers(&self) -> &Entity<DefaultHeadersSection> {
        &self.default_headers
    }

    /// Beautifies the body of an HTTP request; a GraphQL request has no body editor, so it
    /// does nothing there.
    pub fn beautify_body(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.view(cx).is_some_and(|v| v.kind == RequestKind::Http) {
            self.body.update(cx, |b, cx| b.beautify(window, cx));
        }
    }

    /// Whether Beautify and Minify would change anything: an HTTP request with a non-empty
    /// JSON or XML body.
    pub fn can_reformat_body(&self, cx: &App) -> bool {
        self.view(cx).is_some_and(|v| v.kind == RequestKind::Http)
            && self.body.read(cx).can_reformat(cx)
    }

    /// Whether a response is streaming in, which Stop can end.
    pub fn is_streaming(&self, cx: &App) -> bool {
        self.send_model.read(cx).is_streaming()
    }

    /// Minifies the body of an HTTP request; a GraphQL request has no body editor, so it
    /// does nothing there.
    pub fn minify_body(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.view(cx).is_some_and(|v| v.kind == RequestKind::Http) {
            self.body.update(cx, |b, cx| b.minify(window, cx));
        }
    }

    /// Formats the query of a GraphQL request; an HTTP request has no query, so it does nothing.
    pub fn beautify_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .view(cx)
            .is_some_and(|v| v.kind == RequestKind::Graphql)
        {
            self.graphql
                .update(cx, |g, cx| g.beautify_query(window, cx));
        }
    }

    /// Whether Beautify query would do anything: a GraphQL request with a non-blank query.
    pub fn can_beautify_query(&self, cx: &App) -> bool {
        self.view(cx)
            .is_some_and(|v| v.kind == RequestKind::Graphql)
            && self.graphql.read(cx).can_beautify_query(cx)
    }

    /// The Query section of a GraphQL request.
    pub fn graphql(&self) -> &Entity<GraphqlSection> {
        &self.graphql
    }

    /// The auth section.
    pub fn auth(&self) -> &Entity<AuthSection> {
        &self.auth
    }

    /// The assertions section.
    pub fn assertions(&self) -> &Entity<AssertionsSection> {
        &self.assertions
    }

    /// The settings section.
    pub fn settings(&self) -> &Entity<SettingsSection> {
        &self.settings
    }

    /// The Messages section of a WebSocket tab.
    pub fn ws_messages(&self) -> &Entity<WsMessagesSection> {
        &self.ws_messages
    }

    /// The Messages section of a gRPC tab.
    pub fn grpc_messages(&self) -> &Entity<GrpcMessagesSection> {
        &self.grpc_messages
    }

    /// The Settings section of a WebSocket tab.
    pub fn ws_settings(&self) -> &Entity<WsSettingsSection> {
        &self.ws_settings
    }

    /// The Messages section of a Socket.IO tab.
    pub fn sio_messages(&self) -> &Entity<SioMessagesSection> {
        &self.sio_messages
    }

    /// The Settings section of a Socket.IO tab.
    pub fn sio_settings(&self) -> &Entity<SioSettingsSection> {
        &self.sio_settings
    }

    /// The docs section.
    pub fn docs(&self) -> &Entity<DocsSection> {
        &self.docs
    }

    /// The Scripts section: the pre-request, post-response and tests editors.
    pub fn script(&self) -> &Entity<ScriptSection> {
        &self.script
    }

    /// The MCP script section: an MCP tab's after-call script and tests.
    pub fn mcp_script(&self) -> &Entity<ScriptSection> {
        &self.mcp_script
    }

    /// The gRPC script section: a gRPC tab's call hooks and tests.
    pub fn grpc_script(&self) -> &Entity<ScriptSection> {
        &self.grpc_script
    }

    // The script section this tab draws and loads: the MCP one on an MCP tab, the gRPC one on
    // a gRPC tab.
    fn script_view(&self, cx: &App) -> &Entity<ScriptSection> {
        match self.kind(cx) {
            RequestKind::Mcp => &self.mcp_script,
            RequestKind::Grpc => &self.grpc_script,
            _ => &self.script,
        }
    }

    /// Inserts `snippet` at the caret of the `phase` script editor, one undo step like the
    /// Schema test. Shows that editor; false when it is missing or locked,
    /// or on a WebSocket request, which runs no scripts.
    pub fn insert_snippet(
        &mut self,
        phase: ScriptPhase,
        snippet: &Snippet,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.kind(cx).is_session() {
            return false;
        }
        let view = self.script.clone();
        let Some(text) = view.read(cx).snippet_text(phase, snippet, cx) else {
            return false;
        };
        self.show(Section::Script, cx);
        view.update(cx, |s, cx| s.show(phase, cx));
        self.script_step = Some(text);
        let added = view.update(cx, |s, cx| s.insert_snippet(phase, snippet, window, cx));
        if !added {
            self.script_step = None;
        } else {
            self.snippet_follow = 3;
            cx.notify();
        }
        added
    }

    /// An MCP tab whose session is Idle, Closed or Failed, with no edit of the command, the URL
    /// or the transport in flight.
    pub fn transport_switchable(&self, cx: &App) -> bool {
        if self.kind(cx) != RequestKind::Mcp {
            return false;
        }
        let ended = matches!(
            self.mcp_model.read(cx).phase(),
            McpPhase::Idle | McpPhase::Closed | McpPhase::Failed(_)
        );
        // The URL bar picks command or URL from the view when it sends, so a flip while its
        // edit is on the way would file the typed text under the wrong transport.
        let fields = [Field::McpCommand, Field::UrlParams, Field::McpTransport];
        ended && !fields.iter().any(|&f| self.busy(f, cx))
    }

    /// Sends `Edit::McpTransport(to)`; false, sending nothing, unless `transport_switchable`.
    pub fn switch_mcp_transport(&mut self, to: McpTransport, cx: &mut Context<Self>) -> bool {
        if !self.transport_switchable(cx) {
            return false;
        }
        self.send_edit(Edit::McpTransport(to), None, cx);
        true
    }

    /// Sends the URL `text`, unless the params side has an edit in flight. On a stdio MCP tab
    /// the bar holds the command, which has no params to keep in step.
    pub fn edit_url(&mut self, text: &str, _window: &mut Window, cx: &mut Context<Self>) {
        if self.view(cx).is_some_and(|v| is_stdio(&v)) {
            self.send_edit(Edit::McpCommand(text.to_string()), None, cx);
            return;
        }
        let in_flight = self.in_flight(cx);
        if !self.unit.edit(Side::Url, in_flight) {
            return;
        }
        self.send_edit(Edit::Url(text.to_string()), None, cx);
    }

    /// Sends `method` as the request's method.
    pub fn set_method(&mut self, method: &str, _window: &mut Window, cx: &mut Context<Self>) {
        self.custom_error = None;
        self.send_edit(Edit::Method(method.to_string()), None, cx);
    }

    /// Swaps the picker for the custom method field and focuses it; the picker keeps showing
    /// the request's method for when the field closes.
    pub fn open_custom_method(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(view) = self.view(cx) {
            self.show_method(&view.method, window, cx);
        }
        self.custom_open = true;
        self.custom_method_focus(cx).focus(window, cx);
        cx.notify();
    }

    /// Closes the custom method field without changing the method (Escape).
    pub fn cancel_custom_method(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.empty_custom_method(window, cx);
        cx.defer(crate::held_text::publish);
        self.custom_open = false;
        self.method_focus(cx).focus(window, cx);
        cx.notify();
    }

    // Empties the custom method field and forgets what was refused or sent of its text.
    fn empty_custom_method(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.custom_method
            .update(cx, |s, cx| s.set_value(String::new(), window, cx));
        self.custom_error = None;
        self.custom_sent = None;
    }

    // Rebuilds the picker's rows around `method` and selects it; the select's setters do not
    // notify, so the method part's inputs key the redraw.
    fn show_method(&mut self, method: &str, window: &mut Window, cx: &mut Context<Self>) {
        let value = SharedString::from(method.to_string());
        self.method.update(cx, |s, cx| {
            s.set_items(picker_rows(method), window, cx);
            s.set_selected_value(&value, window, cx);
        });
    }

    /// The custom method field's focus handle; the field is laid out only while open.
    pub fn custom_method_focus(&self, cx: &App) -> FocusHandle {
        self.custom_method.read(cx).focus_handle(cx)
    }

    /// The custom method input.
    pub fn custom_method_input(&self) -> &Entity<InputState> {
        &self.custom_method
    }

    /// Why the last custom method was refused, while the line shows.
    pub fn custom_method_error(&self) -> Option<&str> {
        self.custom_error.as_deref()
    }

    /// Commits the custom method input (Enter and blur): a valid verb becomes the request's
    /// method and the field closes, as an empty one does; one a save sent, or the request has,
    /// is not sent again. An invalid one shows an error, changes nothing and keeps the field
    /// open. On a kind of request without a method the field is not drawn and keeps its text.
    pub fn commit_custom_method(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.kind(cx).is_session() {
            return;
        }
        let text = self.custom_method.read(cx).value().to_string();
        if text.is_empty() {
            self.custom_error = None;
            self.custom_open = false;
            cx.notify();
            return;
        }
        match apinata_core::normalize_method(&text) {
            Ok(_) => {
                let owed = self.owed_method(cx);
                self.empty_custom_method(window, cx);
                self.custom_open = false;
                if let Some(method) = owed {
                    self.set_method(&method, window, cx);
                }
            }
            Err(e) => {
                self.custom_error = Some(e.to_string().into());
                self.custom_error_for = Some(text.into());
            }
        }
        cx.notify();
    }

    // The method typed in the open field that would change the request's.
    fn held_method(&self, cx: &App) -> Option<String> {
        self.owed_method(cx).filter(|_| self.custom_open)
    }

    // The method the custom field's text still has to send: none for text that is no method or
    // was sent as it stands, or on a kind of request without one. While another method is on its
    // way the request's own says nothing, so any other text is owed.
    fn owed_method(&self, cx: &App) -> Option<String> {
        let text = self.custom_method.read(cx).value();
        if self.kind(cx).is_session() || self.sent_method(&text, cx) {
            return None;
        }
        let method = apinata_core::normalize_method(&text).ok()?;
        let has = !self.busy(Field::Method, cx)
            && self.view(cx).is_some_and(|view| view.method == method);
        (!has).then_some(method)
    }

    // Whether a save sent `text`, and its edit is on its way or was answered. One that a stopped
    // collection never answers was lost, so its text still counts as typed.
    fn sent_method(&self, text: &SharedString, cx: &App) -> bool {
        let Some(sent) = self.custom_sent.as_ref().filter(|s| s.text == *text) else {
            return false;
        };
        let answered = self.target(cx).is_some_and(|(root, _)| {
            (self.workspace.read(cx).snapshot(&root, cx)).is_some_and(|s| s.acked >= sent.command)
        });
        answered || self.busy(Field::Method, cx)
    }

    /// Sends `rows` as the new contents of `section` and clears its refusal message; a
    /// params edit is refused while the URL side has an edit in flight.
    pub fn edit_rows(
        &mut self,
        section: Section,
        rows: Vec<KvRow>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let edit = match section {
            Section::Params => {
                let in_flight = self.in_flight(cx);
                if !self.unit.edit(Side::Params, in_flight) {
                    return;
                }
                Edit::Params(params_from(&self.base, &rows))
            }
            Section::Headers => {
                let headers = headers_from(&self.header_base, &rows);
                self.default_headers
                    .update(cx, |d, cx| d.set_own(&headers, cx));
                self.inherited_headers
                    .update(cx, |d, cx| d.set_own(&headers, cx));
                Edit::Headers(headers)
            }
            Section::Vars => Edit::Vars(vars_from(&self.var_base, &rows)),
            _ => return,
        };
        if let Some(table) = self.table(section).cloned() {
            table.update(cx, |t, cx| t.set_error(None, None, cx));
        }
        let typed = self.table(section).and_then(|t| t.read(cx).last_typed());
        self.send_typed(edit, Some(section), typed, cx);
    }

    fn edit_post_response_rows(&mut self, rows: &[KvRow], cx: &mut Context<Self>) {
        let vars = post_response_vars_from(&self.post_response_base, rows);
        let typed = self.post_response.read(cx).last_typed();
        self.send_typed(Edit::PostResponseVars(vars), None, typed, cx);
    }

    /// Takes back the last structured edit (one table action or a run of keystrokes in a
    /// cell) by sending its earlier value. Does nothing when there is none, when the field
    /// was changed from outside (which forgets that field's steps), or when the params side
    /// is locked by a URL edit in flight.
    pub fn undo_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.step_history(true, window, cx);
    }

    /// Redoes the edit [`Self::undo_edit`] took back, under the same conditions.
    pub fn redo_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.step_history(false, window, cx);
    }

    // Applies the history's next value as an ordinary, unrecorded edit. While the field has
    // an edit in flight the view lags, so the history trusts its own last sent value;
    // otherwise the view must still hold what the step left. The tables follow the echo.
    fn step_history(&mut self, undo: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(field) = self.history.next_field(undo) else {
            return;
        };
        let Some((_, item)) = self.target(cx) else {
            return;
        };
        let Some(view) = self.view(cx) else {
            return;
        };
        let busy = self.busy(field, cx);
        if field == Field::UrlParams && self.unit.locked(Side::Params, busy) {
            return;
        }
        // A transport step is a switch like any other, so a live session holds it back too;
        // a toast says so, since the step also blocks every earlier one behind it.
        if field == Field::McpTransport && !self.transport_switchable(cx) {
            if self.mcp_model.read(cx).is_live() {
                window.push_toast(held_toast(undo), cx);
            }
            return;
        }
        let holds = |edit: &Edit| view_holds(&view, edit);
        let Some(edit) = edit_track::step(&mut self.history, undo, busy, &holds) else {
            return;
        };
        // Only now is something to be sent, so only now does the params side claim the lock.
        if field == Field::UrlParams {
            self.unit.edit(Side::Params, busy);
        }
        // Scripts are only history steps when appended, so a redone one is the user's own text.
        if let (false, Edit::Script(phase, text)) = (undo, &edit) {
            let view = self.script_view(cx).clone();
            view.update(cx, |s, _| s.expect_redo(*phase, text));
        }
        let section = table_section(field);
        if let Some(table) = section.and_then(|s| self.table(s).cloned()) {
            table.update(cx, |t, cx| t.set_error(None, None, cx));
        }
        let command = Command::Edit {
            target: Target::Request(item),
            edit,
        };
        self.send_command(command, section, cx);
        // Like the section's own edits, a calls step shows the list it sent at once, so a
        // click before the step lands acts on the row shown.
        if field == Field::McpCalls {
            let list = self.mcp_call_list(cx);
            (self.mcp_calls).update(cx, |s, cx| s.load(&list, window, cx));
        }
    }

    /// Takes `text` when `RequestFormat::detect` recognises it: parses it, sends `ApplyImport` for
    /// this tab's request, and keeps the notes (or the error) for the banner. When the paste
    /// would lose unsaved changes or a body it asks first, and Cancel changes nothing. Only an
    /// HTTP or GraphQL tab takes a paste; `false` leaves the paste to the input.
    pub fn paste_url(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !takes_pasted_request(self.kind(cx)) || RequestFormat::detect(text).is_none() {
            return false;
        }
        // A recognised paste is taken even when it fails to parse, so a broken command never
        // lands in the URL; it reports at once, since there is nothing to replace.
        let parsed = match parse_request(None, text) {
            Ok(parsed) => parsed,
            Err(e) => {
                self.paste_generation += 1;
                self.pasted = Some(Pasted::Failed(e.to_string()));
                cx.notify();
                return true;
            }
        };
        // A GraphQL request keeps its body against a paste, so only an HTTP body is at stake.
        let (dirty, body) = self.view(cx).map_or((false, false), |v| {
            let body = v.kind == RequestKind::Http && !matches!(v.body, BodySpec::None);
            (v.dirty, body)
        });
        if !dirty && !body {
            self.apply_paste(parsed, cx);
            return true;
        }
        let detail = match (dirty, body) {
            (true, true) => "Unsaved changes and the current body will be replaced.",
            (true, false) => "Unsaved changes will be replaced.",
            _ => "The current body will be replaced.",
        };
        let ask = confirm::Ask {
            title: "Replace this request with the pasted command?".into(),
            detail: Some(detail.into()),
            choices: vec![
                confirm::Choice {
                    id: "confirm-replace",
                    label: "Replace".into(),
                    danger: true,
                },
                confirm::Choice {
                    id: "confirm-cancel",
                    label: "Cancel".into(),
                    danger: false,
                },
            ],
            default: 1,
            cancel: 1,
        };
        let answer = confirm::ask(ask, window, cx);
        cx.spawn_in(window, async move |this, cx| {
            if answer.recv().await == Ok(0) {
                this.update(cx, |e, cx| e.apply_paste(parsed, cx)).ok();
            }
        })
        .detach();
        true
    }

    /// Takes `text` pasted over a stdio command when it is a command line that splits safely:
    /// the first word becomes the command and the rest its arguments, in one edit, after a
    /// Replace or Cancel question when arguments exist. `false` leaves the paste to the input:
    /// one word, a paste into text already there, or a line that cannot be split, which also
    /// gets a notice.
    pub fn paste_command(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(view) = self.view(cx).filter(|v| is_stdio(v)) else {
            return false;
        };
        let line = text.trim();
        // Only a paste that becomes the whole command is a command line; typed text is never
        // rewritten around it.
        if !line.contains(char::is_whitespace) || !self.paste_replaces_url(cx) {
            return false;
        }
        let mut words = match apinata_core::split_command_line(line) {
            Ok(words) if words.len() > 1 => words,
            Ok(_) => return false,
            Err(reason) => {
                self.paste_generation += 1;
                self.pasted = Some(Pasted::Unsplit(format!(
                    "Pasted as one line: {reason}. Put only the program in the command and each argument in its own row under Process."
                )));
                cx.notify();
                return false;
            }
        };
        let command = words.remove(0);
        let existing = view.mcp.as_ref().map_or(0, |m| m.args.len());
        if existing == 0 {
            self.apply_launch_line(command, words, cx);
            return true;
        }
        let ask = confirm::Ask {
            title: replace_arguments_question(existing).into(),
            detail: Some("The pasted command line takes their place.".into()),
            choices: vec![
                confirm::Choice {
                    id: "confirm-replace",
                    label: "Replace".into(),
                    danger: true,
                },
                confirm::Choice {
                    id: "confirm-cancel",
                    label: "Cancel".into(),
                    danger: false,
                },
            ],
            default: 1,
            cancel: 1,
        };
        let answer = confirm::ask(ask, window, cx);
        cx.spawn_in(window, async move |this, cx| {
            if answer.recv().await == Ok(0) {
                this.update(cx, |e, cx| e.apply_launch_line(command, words, cx))
                    .ok();
            }
        })
        .detach();
        true
    }

    // Whether a paste would leave nothing of the URL bar's text but blanks around it.
    fn paste_replaces_url(&self, cx: &App) -> bool {
        let input = self.url.read(cx);
        let (value, selected) = (input.value(), input.selected_range());
        let (start, end) = (
            selected.start.min(selected.end),
            selected.start.max(selected.end),
        );
        let blank = |part: Option<&str>| part.is_some_and(|text| text.trim().is_empty());
        blank(value.get(..start)) && blank(value.get(end..))
    }

    // Writes the pasted command line as one edit; the command bar follows the view.
    fn apply_launch_line(&mut self, command: String, args: Vec<String>, cx: &mut Context<Self>) {
        if matches!(self.pasted, Some(Pasted::Unsplit(_))) {
            self.dismiss_pasted(cx);
        }
        self.send_edit(Edit::McpLaunchLine { command, args }, None, cx);
    }

    // Sends the parsed paste to this tab's request and shows its notes, if any, in the banner.
    fn apply_paste(&mut self, mut parsed: ParsedRequest, cx: &mut Context<Self>) {
        let mut notes = parsed.notes;
        if let Some(view) = self.view(cx) {
            // A GraphQL request takes a pasted GraphQL payload as its query and variables.
            if view.kind == RequestKind::Graphql
                && let Some(graphql) = parsed.request.as_graphql()
            {
                parsed.request = graphql;
            }
            notes.extend(parsed.request.notes_on(view.kind));
        }
        // A header that only restates the body mode would outlive a later change of mode.
        parsed.request.drop_restated_content_type();
        let has_secrets = !parsed.request.secrets.is_empty();
        // The banner names each credential as the paste held it, so it keeps the request.
        let pasted_request = has_secrets.then(|| parsed.request.clone());
        // Replies of earlier pastes must not touch this paste's banner.
        self.paste_generation += 1;
        let generation = self.paste_generation;
        let mut apply = None;
        if let Some((_, item)) = self.target(cx) {
            let request = parsed.request;
            apply = self
                .send_command(
                    Command::ApplyImport {
                        item: item.clone(),
                        request,
                    },
                    None,
                    cx,
                )
                .map(|_| item);
        }
        // The old response answered the old request.
        self.send_model.update(cx, |m, cx| m.clear_result(cx));
        // A secret the command carried is held by the actor until the request is saved; it
        // answers with where each one will go, which the notes then say.
        if let (Some(item), Some(request)) = (apply, pasted_request) {
            let (reply, answer) = async_channel::bounded(1);
            let command = Command::HoldImportSecrets { item, reply };
            if self.send_command(command, None, cx).is_some() {
                let mut notes = notes.clone();
                cx.spawn(async move |this, cx| {
                    if let Ok(held) = answer.recv().await {
                        crate::paste_notes::apply_held(&mut notes, &held, &request);
                        this.update(cx, |e, cx| {
                            if e.paste_generation == generation {
                                e.pasted = Some(Pasted::Imported(notes));
                                cx.notify();
                            }
                        })
                        .ok();
                    }
                })
                .detach();
            }
        }
        self.pasted = (!notes.is_empty()).then_some(Pasted::Imported(notes));
        cx.notify();
    }

    /// What the last import paste produced, while its banner shows; `None` after a clean import.
    pub fn pasted(&self) -> Option<&Pasted> {
        self.pasted.as_ref()
    }

    /// Hides the paste banner.
    pub fn dismiss_pasted(&mut self, cx: &mut Context<Self>) {
        self.paste_generation += 1;
        self.pasted = None;
        cx.notify();
    }

    /// Enabled entries of a counted section (Params, Headers, Vars, Assertions) in the
    /// snapshot's view of this tab's request; `None` for the other sections or no request.
    pub fn section_count(&self, section: Section, cx: &App) -> Option<usize> {
        let view = self.view(cx)?;
        match section {
            Section::Params => Some(view.params.iter().filter(|p| p.enabled).count()),
            Section::Headers => Some(view.headers.iter().filter(|h| h.enabled).count()),
            Section::Vars => {
                let vars = view.vars.iter().filter(|v| v.enabled).count();
                Some(
                    vars + view
                        .post_response_vars
                        .iter()
                        .filter(|v| v.enabled())
                        .count(),
                )
            }
            Section::Assertions => Some(view.assertions.iter().filter(|a| a.enabled()).count()),
            _ => None,
        }
    }

    /// Whether `section` shows a content dot; see `section_mark`.
    pub fn section_marked(&self, section: Section, cx: &App) -> bool {
        self.section_mark(section, cx).is_some()
    }

    /// What a marked section's dot says when hovered: Body with a body, Auth with a mode of
    /// its own other than No Auth, Scripts with any script (MCP and gRPC hooks included),
    /// Docs with docs, Settings with a setting off its default or a tag;
    /// `None` when unmarked. Inherited and default values never mark a section.
    pub fn section_mark(&self, section: Section, cx: &App) -> Option<SharedString> {
        let view = self.view(cx)?;
        let marked = match section {
            Section::Body => match &view.body {
                BodySpec::Graphql { query, variables } => {
                    !query.is_empty() || !variables.is_empty()
                }
                body => !matches!(body, BodySpec::None),
            },
            Section::Auth => {
                return match &view.auth {
                    AuthSpec::None | AuthSpec::Inherit => None,
                    auth => Some(format!("Uses {}", crate::auth_section::auth_label(auth)).into()),
                };
            }
            Section::Script => {
                let s = &view.scripts;
                [
                    &s.pre_request,
                    &s.post_response,
                    &s.tests,
                    &s.before_connect,
                    &s.after_close,
                    &s.before_call_start,
                    &s.after_call_end,
                ]
                .iter()
                .any(|code| !code.is_empty())
            }
            Section::Docs => !view.docs.trim().is_empty(),
            Section::Settings => custom_settings(&view.settings) || !view.tags.is_empty(),
            _ => false,
        };
        let words = match section {
            Section::Body => "Has a body",
            Section::Docs => "Has docs",
            Section::Settings => "Has custom settings",
            _ => "Has a script",
        };
        marked.then(|| words.into())
    }

    // The kind of the request shown; HTTP until its snapshot arrives.
    pub(crate) fn kind(&self, cx: &App) -> RequestKind {
        self.view(cx).map_or(RequestKind::Http, |v| v.kind)
    }

    fn view(&self, cx: &App) -> Option<Arc<RequestView>> {
        let (root, item) = self.target(cx)?;
        self.workspace.read(cx).request(&root, &item, cx)
    }

    /// Writes the request to its file; a draft goes to the shell's save instead, which asks
    /// for its name and folder.
    pub fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_unsent(cx);
        if let Some((root, item)) = self.target(cx) {
            if item.is_draft() {
                window.dispatch_action(Box::new(SaveActive), cx);
                return;
            }
            // The typed scripts are approved only once the write is confirmed.
            let target = Target::Request(item);
            let texts = self.typed_scripts(cx);
            self.workspace.update(cx, |w, cx| {
                let id = w.send(&root, Command::Save(target.clone()), cx);
                w.approve_when_saved(&root, id, Some(target), texts);
            });
        }
    }

    /// The script and test texts the user typed here, never text loaded from the file:
    /// what a save of this editor vouches for.
    pub fn typed_scripts(&self, cx: &App) -> Vec<crate::script_approve::SavedScript> {
        self.script_view(cx).read(cx).typed_texts(cx)
    }

    /// Whether an OAuth secret is typed here but not yet sent.
    pub fn holds_secret_typing(&self, cx: &App) -> bool {
        self.auth.read(cx).holds_pending(cx)
    }

    /// Sends the edit an OAuth secret still focused owes, as its blur would, so a save or
    /// send after it finds the secret moved to `.env`; true when one went out. Where the folder
    /// takes no edits it stays in its box.
    pub fn commit_pending_secret(&mut self, cx: &mut Context<Self>) -> bool {
        if self.keeps_typing(cx) {
            return false;
        }
        let Some(edit) = self.auth.update(cx, |a, cx| a.take_pending(cx)) else {
            return false;
        };
        // Moving a typed secret out is not an undo step; it only retires the auth steps.
        self.send_unrecorded(edit, Some(Section::Auth), cx);
        true
    }

    /// Whether a box here holds text it has not sent: a secret, a tag, a valid custom method, or
    /// a message or call title.
    pub fn holds_unsent(&self, cx: &App) -> bool {
        self.holds_secret_typing(cx) || self.holds_typed(cx)
    }

    // The same without the secret.
    fn holds_typed(&self, cx: &App) -> bool {
        self.settings.read(cx).tags().read(cx).holds_tag(cx)
            || self.held_method(cx).is_some()
            || match self.kind(cx) {
                RequestKind::Websocket => self.ws_messages.read(cx).holds_title(cx),
                RequestKind::SocketIo => self.sio_messages.read(cx).holds_titles(cx),
                RequestKind::Grpc => self.grpc_messages.read(cx).holds_titles(cx),
                RequestKind::Mcp => self.mcp_calls.read(cx).holds_title(cx),
                _ => false,
            }
    }

    /// Sends what [`Self::holds_unsent`] tells of, as Enter in each box would, for a save to
    /// follow; true when an edit went out. Where the folder takes no edits every box keeps its
    /// text and nothing goes out.
    pub fn commit_unsent(&mut self, cx: &mut Context<Self>) -> bool {
        if self.keeps_typing(cx) {
            return false;
        }
        let secret = self.commit_pending_secret(cx);
        let typed = self.commit_typed(cx);
        cx.defer(crate::held_text::publish);
        typed || secret
    }

    /// As [`Self::commit_unsent`], but leaves a typed secret in its box.
    pub(crate) fn commit_typed(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.holds_typed(cx) || self.keeps_typing(cx) {
            return false;
        }
        let mut sent = false;
        let tags = self.settings.read(cx).tags().clone();
        if let Some(tags) = tags.update(cx, |t, cx| t.take_tag(cx)) {
            self.send_edit(Edit::Tags(tags), None, cx);
            sent = true;
        }
        // The field stays open with its text, so the caret keeps its place.
        if let Some(method) = self.held_method(cx)
            && let Some((_, item)) = self.target(cx)
        {
            let edit = Edit::Method(method);
            self.track(&edit, None, cx);
            let text = self.custom_method.read(cx).value();
            self.custom_sent =
                (self.dispatch(edit, None, item, cx)).map(|command| SentMethod { command, text });
            sent |= self.custom_sent.is_some();
        }
        cx.defer(crate::held_text::publish);
        self.commit_held_title(cx) || sent
    }

    // Whether the boxes hold text that has to stay in them, since the folder takes no edits now.
    fn keeps_typing(&self, cx: &mut Context<Self>) -> bool {
        let Some((root, _)) = self.target(cx) else {
            return false;
        };
        self.holds_unsent(cx) && (self.workspace).update(cx, |w, cx| w.refuses_edits(&root, cx))
    }

    /// Whether `view` is a part of this editor with a box that holds its text back.
    pub(crate) fn has(&self, view: EntityId, cx: &App) -> bool {
        [
            self.settings.read(cx).tags().entity_id(),
            self.ws_messages.entity_id(),
            self.sio_messages.entity_id(),
            self.grpc_messages.entity_id(),
            self.mcp_calls.entity_id(),
            self.auth.read(cx).oauth2().entity_id(),
        ]
        .contains(&view)
    }

    // Sends the title still typed in a message or call, if any; true when an edit went out.
    fn commit_held_title(&mut self, cx: &mut Context<Self>) -> bool {
        let edit = match self.kind(cx) {
            RequestKind::Websocket => (self.ws_messages).update(cx, |s, cx| s.take_title(cx)),
            RequestKind::SocketIo => (self.sio_messages).update(cx, |s, cx| s.take_titles(cx)),
            RequestKind::Grpc => (self.grpc_messages).update(cx, |s, cx| s.take_titles(cx)),
            RequestKind::Mcp => {
                let Some((index, title)) = self.mcp_calls.update(cx, |s, cx| s.take_title(cx))
                else {
                    return false;
                };
                self.rename_mcp_call(index, &title, cx);
                return true;
            }
            _ => None,
        };
        let Some(edit) = edit else {
            return false;
        };
        self.send_edit(edit, None, cx);
        true
    }

    /// Whether `side` is read-only because the other side has an edit in flight.
    pub fn locked(&self, side: Side, cx: &App) -> bool {
        self.unit.locked(side, self.in_flight(cx))
    }

    /// Test seam: records `side` as the last sender without notifying, so a test can move the
    /// URL lock alone.
    #[doc(hidden)]
    pub fn set_sender_silently(&mut self, side: Side) {
        self.unit.edit(side, false);
    }

    // A Revert of this request, sent from anywhere, drops what the pane shows but never sent,
    // typed secrets, titles, a tag and a method included, before a blur, save or send could
    // commit it.
    fn reverted(
        &mut self,
        root: &Path,
        target: &Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ours = self.target(cx).is_some_and(|(r, item)| {
            crate::workspace::absolute(&r) == root && *target == Target::Request(item)
        });
        if ours {
            (self.settings).update(cx, |s, cx| s.discard_unsent(window, cx));
            self.auth.update(cx, |a, cx| a.drop_pending(window, cx));
            (self.ws_messages).update(cx, |s, cx| s.discard_title(window, cx));
            (self.sio_messages).update(cx, |s, cx| s.discard_titles(window, cx));
            (self.grpc_messages).update(cx, |s, cx| s.discard_titles(window, cx));
            (self.mcp_calls).update(cx, |s, cx| s.discard_title(window, cx));
            self.empty_custom_method(window, cx);
            cx.notify();
        }
    }

    fn target(&self, cx: &App) -> Option<(PathBuf, ItemPath)> {
        target_of(&self.workspace, self.tab, cx)
    }

    fn in_flight(&self, cx: &App) -> bool {
        self.busy(Field::UrlParams, cx)
    }

    fn busy(&self, field: Field, cx: &App) -> bool {
        self.target(cx).is_some_and(|(root, item)| {
            let target = Target::Request(item);
            self.workspace.read(cx).in_flight(&root, &target, field, cx)
        })
    }

    // The first edit pins a preview tab. Ids the actor has acknowledged had their notices
    // delivered already, so only newer ones stay mapped to the section that sent them.
    fn send_edit(&mut self, edit: Edit, section: Option<Section>, cx: &mut Context<Self>) {
        self.send_typed(edit, section, None, cx);
    }

    // `typed` is the cell a keystroke landed in, so a run of keystrokes there is one step.
    fn send_typed(
        &mut self,
        edit: Edit,
        section: Option<Section>,
        typed: Option<(usize, u8)>,
        cx: &mut Context<Self>,
    ) {
        let Some((_, item)) = self.target(cx) else {
            self.script_step = None;
            return;
        };
        match edit {
            // The OAuth 2.0 move rewrites values the history cannot restore.
            Edit::MoveAuthSecrets => {}
            // A move to a secret becomes a step once the actor reports the name it took.
            // Stamped as sent at once, so a step taken while it is on its way finds the field
            // moved on.
            Edit::MoveToSecret { ref slotted, .. } => {
                let before = self.auth_before(&edit, cx);
                let slotted = (**slotted).clone();
                let stamp = self.history.note_sent(&edit);
                if let Some(id) = self.dispatch(edit, section, item, cx)
                    && let Some(before) = before
                {
                    let pending = PendingMove {
                        before,
                        slotted,
                        stamp,
                    };
                    self.moves.insert(id, pending);
                }
                return;
            }
            // Script keystrokes stay with the code editor's own undo, unless they follow a script
            // step: then they are a typing run of their own, so undo takes the typing and the
            // step apart instead of dropping the step as stale.
            Edit::Script(_, ref text) if self.script_step.take().as_ref() != Some(text) => {
                // The editor's own undo or redo of a step moves that step across the stacks
                // and is not a new step.
                let followed = self.history.follow_editor(&edit);
                if !followed && self.history.next_field(true) == Some(edit.field()) {
                    self.track(&edit, Some((0, 0)), cx);
                } else if !followed {
                    self.history.note_sent(&edit);
                }
            }
            _ => self.track(&edit, typed, cx),
        }
        self.dispatch(edit, section, item, cx);
    }

    fn send_unrecorded(&mut self, edit: Edit, section: Option<Section>, cx: &mut Context<Self>) {
        let Some((_, item)) = self.target(cx) else {
            return;
        };
        self.history.note_sent(&edit);
        self.dispatch(edit, section, item, cx);
    }

    fn dispatch(
        &mut self,
        edit: Edit,
        section: Option<Section>,
        item: ItemPath,
        cx: &mut Context<Self>,
    ) -> Option<u64> {
        let auth = edit.field() == Field::Auth;
        if auth {
            self.auth.update(cx, |a, cx| a.set_notice(None, cx));
        }
        let command = Command::Edit {
            target: Target::Request(item),
            edit,
        };
        let id = self.send_command(command, section, cx);
        // The panel's plan queues behind the edit, so it reads the edited auth.
        if auth {
            refresh_token_panel(&self.auth, cx);
        }
        id
    }

    // The auth a move to a secret starts from, as the history knows it.
    fn auth_before(&mut self, edit: &Edit, cx: &App) -> Option<AuthSpec> {
        let view = self.view(cx)?;
        let read = |e: &Edit| view_edit(&view, e);
        let busy = self.busy(Field::Auth, cx);
        edit_track::rebase(&mut self.history, busy, &read, edit);
        match edit_track::prior_of(&self.history, &read, edit)? {
            Edit::Auth(auth) => Some(auth),
            _ => None,
        }
    }

    // Records the move command `id` made as one step, now that the actor named its secret:
    // undo returns the literal and drops the held value, redo moves it under the same name.
    // A later auth edit sent meanwhile has moved the field on, so the move stays unrecorded.
    fn record_move(&mut self, id: u64, reference: &SecretRef) {
        let Some(PendingMove {
            before,
            slotted,
            stamp,
        }) = self.moves.remove(&id)
        else {
            return;
        };
        if self.history.sent_stamp(Field::Auth) != Some(stamp) {
            return;
        }
        let undo = Edit::ReturnFromSecret {
            auth: Box::new(before),
            reference: reference.clone(),
        };
        let redo = Edit::MoveToSecret {
            slotted: Box::new(slotted),
            pinned: Some(reference.clone()),
        };
        self.history.record(undo, redo, None);
        self.history.bind(Some(id));
    }

    // Notes the snapshot behind the fields this refresh loads, which are the idle ones; the
    // two scripts load both or neither.
    fn note_loaded(&mut self, root: &Path, cx: &App) {
        let Some(seq) = self.workspace.read(cx).snapshot(root, cx).map(|s| s.seq) else {
            return;
        };
        let script = [Field::ScriptPreRequest, Field::ScriptPostResponse];
        let idle_script = !script.iter().any(|&f| self.busy(f, cx));
        let fields = LOADED_ALONE.iter().filter(|&&f| !self.busy(f, cx)).copied();
        let loaded: Vec<Field> = fields
            .chain(script.into_iter().filter(|_| idle_script))
            .collect();
        for field in loaded {
            self.loaded.note(field, seq);
        }
    }

    // Request-only cases come first: URL text has its own undo in the bar and only retires
    // params steps, and text typing in a body is left to the body editor. The rest is shared.
    fn track(&mut self, edit: &Edit, typed: Option<(usize, u8)>, cx: &App) {
        let Some(view) = self.view(cx) else {
            self.history.note_sent(edit);
            return;
        };
        let read = |e: &Edit| view_edit(&view, e);
        if matches!(edit, Edit::Url(_)) {
            self.history.note_sent(edit);
            return;
        }
        let busy = self.busy(edit.field(), cx);
        edit_track::rebase(&mut self.history, busy, &read, edit);
        let prior = edit_track::prior_of(&self.history, &read, edit);
        if prior.is_some_and(|before| body_typing(&before, edit) && !same_value(&before, edit)) {
            self.history.note_sent(edit);
            return;
        }
        edit_track::record(&mut self.history, edit, typed, &read);
    }

    fn send_command(
        &mut self,
        command: Command,
        section: Option<Section>,
        cx: &mut Context<Self>,
    ) -> Option<u64> {
        let Some((root, _)) = self.target(cx) else {
            self.history.revert_staged();
            return None;
        };
        // An edit carries the snapshot its field last loaded, so the actor holds it back when
        // a reload replaced that content before the field could show it. Lagging rows came
        // from the load before that.
        let basis = match &command {
            Command::Edit { edit, .. } => self.loaded.basis(&edit.field(), self.lagging),
            _ => None,
        };
        let id = self
            .workspace
            .update(cx, |w, cx| w.send_from(&root, command, basis, cx));
        self.history.bind(id);
        // A refused edit changes no snapshot, and the control behind it may have dropped a box.
        cx.defer(crate::held_text::publish);
        if let (Some(id), Some(section)) = (id, section) {
            self.sent.insert(id, section);
        }
        self.keep_tab(cx);
        self.sync_locks(cx);
        id
    }

    // An edit or a started session turns a preview tab permanent, so browsing the sidebar
    // never replaces it and drops the work or the live connection it holds.
    fn keep_tab(&mut self, cx: &mut Context<Self>) {
        if !self.pinned {
            self.pinned = true;
            let tab = self.tab;
            self.workspace
                .update(cx, |w, cx| w.update_tabs(cx, |t| t.keep(tab)));
        }
    }

    // Every way of starting a WebSocket or MCP session, or an MCP call, read or get, goes
    // through these, which keep the tab once the model has taken the request.
    fn ws_connect(&mut self, root: &Path, item: ItemPath, cx: &mut Context<Self>) {
        if self.ws_model.update(cx, |m, cx| m.connect(root, item, cx)) {
            self.keep_tab(cx);
        }
    }

    fn mcp_connect(&mut self, root: &Path, item: ItemPath, cx: &mut Context<Self>) {
        if self.mcp_model.update(cx, |m, cx| m.connect(root, item, cx)) {
            self.keep_tab(cx);
        }
    }

    fn mcp_call_tool(&mut self, root: &Path, item: ItemPath, cx: &mut Context<Self>) {
        if self.mcp_model.update(cx, |m, cx| m.call(root, item, cx)) {
            self.keep_tab(cx);
        }
    }

    fn mcp_read_resource(&mut self, cx: &mut Context<Self>) {
        if self.mcp_model.update(cx, |m, cx| m.read_resource(cx)) {
            self.keep_tab(cx);
        }
    }

    fn mcp_get_prompt(&mut self, root: &Path, item: ItemPath, cx: &mut Context<Self>) {
        if self
            .mcp_model
            .update(cx, |m, cx| m.get_prompt(root, item, cx))
        {
            self.keep_tab(cx);
        }
    }

    // Commands up to `acked` had their notices handed over already, so only newer ones stay
    // mapped; a send before that delivery must not drop an outcome still on its way.
    fn delivered(&mut self, root: &Path, acked: u64, cx: &App) {
        if self.target(cx).is_some_and(|(ours, _)| ours == root) {
            self.sent.retain(|&id, _| id > acked);
            self.moves.retain(|&id, _| id > acked);
            self.history.settle(acked);
        }
    }

    // A `Failed` notice for an edit this editor sent shows its message under that
    // section's table, as do an auth edit's warnings; the next edit there clears it.
    fn mark_refused(&mut self, root: &Path, notices: &[Notice], cx: &mut Context<Self>) {
        if self.target(cx).is_none_or(|(ours, _)| ours != root) {
            return;
        }
        for notice in notices {
            match &notice.kind {
                NoticeKind::MovedToSecret(reference) => self.record_move(notice.command, reference),
                _ => _ = self.moves.remove(&notice.command),
            }
            let Some(section) = self.sent.remove(&notice.command) else {
                continue;
            };
            // The refused edit never took effect, so the history forgets what it did.
            edit_track::refused(&mut self.history, notice);
            if section == Section::Auth {
                if let Some(text) = crate::section::notice_text(&notice.kind) {
                    self.auth.update(cx, |a, cx| a.set_notice(Some(text), cx));
                }
                continue;
            }
            if let (NoticeKind::Failed { message, row, .. }, Some(table)) =
                (&notice.kind, self.table(section).cloned())
            {
                let row = row.filter(|_| section == Section::Headers);
                table.update(cx, |t, cx| t.set_error(Some(message.clone()), row, cx));
            }
        }
    }

    fn sync_locks(&mut self, cx: &mut Context<Self>) {
        let locked = self.locked(Side::Params, cx);
        self.params.update(cx, |t, cx| {
            if t.locked() != locked {
                t.set_locked(locked, cx);
            }
        });
        cx.notify();
    }

    // Ask the actor for a fresh variable set whenever the request's view or the context
    // generation moved; runtime captures need no new set, since the set reads them live.
    fn watch_variables(&mut self, cx: &mut Context<Self>) {
        let Some((root, item)) = self.target(cx) else {
            return;
        };
        let Some(snap) = self.workspace.read(cx).snapshot(&root, cx) else {
            return;
        };
        let Some(request) = snap.content.requests.get(&item).cloned() else {
            return;
        };
        let key = VarsKey {
            request,
            context: snap.context_generation,
        };
        if self.vars_key.as_ref() == Some(&key) {
            return;
        }
        let context = key.context;
        self.vars_key = Some(key);
        let (reply, answer) = async_channel::bounded(1);
        let (undefined_reply, undefined_answer) = async_channel::bounded(1);
        let command = Command::Variables {
            item: item.clone(),
            reply,
        };
        let undefined = Command::UndefinedVariables {
            item,
            reply: undefined_reply,
        };
        self.workspace.update(cx, |w, cx| {
            w.send(&root, command, cx);
            w.send(&root, undefined, cx);
        });
        self._variables = Some(cx.spawn(async move |this, cx| {
            // A context that fails to build drops the old set, so no tooltip shows the
            // previous environment's values; a closed channel leaves the set as it was.
            let Ok(reply) = answer.recv().await else {
                return;
            };
            let set = reply.ok().map(Arc::new);
            let undefined = undefined_answer.recv().await.ok().and_then(Result::ok);
            let _ = this.update(cx, |e, cx| {
                e.undefined = undefined.unwrap_or_default();
                e.set_variables(set, context, cx);
                cx.notify();
            });
        }));
    }

    // Keep the set the URL reads its placeholders from and hand it to the params, headers,
    // auth and body; the vars tables are left out, as they define names rather than use them.
    // A set built in the same context from the same request inputs answers every lookup as the
    // current one does, so the current one stays and nothing that reads it redraws.
    fn set_variables(
        &mut self,
        set: Option<Arc<VariableSet>>,
        context: u64,
        cx: &mut Context<Self>,
    ) {
        if let (Some(old), Some(new)) = (&self.variables, &set)
            && self.variables_context == context
            && old.same_request_inputs(new)
        {
            return;
        }
        self.variables_context = context;
        for table in [&self.params, &self.headers] {
            table.update(cx, |t, cx| t.set_variables(set.clone(), cx));
        }
        self.auth
            .update(cx, |a, cx| a.set_variables(set.clone(), cx));
        self.body
            .update(cx, |b, cx| b.set_variables(set.clone(), cx));
        self.graphql
            .update(cx, |g, cx| g.set_variables(set.clone(), cx));
        self.variables = set;
        cx.notify();
    }

    // A save or a reload is a point undo stops at: the next keystroke in any field starts a
    // step of its own, in the structured history and in each text input's own undo.
    fn end_typing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.history.end_typing();
        ui::end_input_run(&self.url, window, cx);
        ui::end_input_run(&self.sio_namespace, window, cx);
        self.auth.update(cx, |a, cx| a.end_typing(window, cx));
        let script = self.script_view(cx).clone();
        script.update(cx, |s, cx| s.end_typing(window, cx));
        self.settings.update(cx, |s, cx| s.end_typing(window, cx));
        (self.ws_settings).update(cx, |s, cx| s.end_typing(window, cx));
        (self.sio_settings).update(cx, |s, cx| s.end_typing(window, cx));
        (self.mcp_process).update(cx, |s, cx| s.end_typing(window, cx));
        let graphql = self.graphql.read(cx);
        let editors = [
            self.body.read(cx).code().clone(),
            graphql.query().clone(),
            graphql.variables().clone(),
            self.docs.read(cx).code().clone(),
        ];
        for editor in &editors {
            ui::end_editor_run(editor, window, cx);
        }
    }

    // Each field follows the snapshot only while it has nothing in flight, so the user's
    // own echo is never written back. Once the URL and params settle, both show the
    // re-derived value and any keystroke a locked side refused. Only differing text is set.
    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.watch_variables(cx);
        self.sync_locks(cx);
        let Some((root, item)) = self.target(cx) else {
            return;
        };
        let Some(view) = self.workspace.read(cx).request(&root, &item, cx) else {
            return;
        };
        self.clear_stale_error(&root, &item, &view, cx);
        // A late snapshot or a reload can change the kind; a section the new kind lacks gives
        // way to the kind's first, so the strip and the body always agree.
        if !self.sections(cx).contains(&self.section) {
            self.show(Section::first_for(view.kind), cx);
        }
        self.note_loaded(&root, cx);
        let saved =
            |&(dirty, reloaded): &(bool, u64)| (dirty && !view.dirty) || reloaded != view.reloaded;
        if self.checkpoint.as_ref().is_some_and(saved) {
            self.end_typing(window, cx);
            // The paste's notes are about the unsaved draft; once it is saved they are done.
            if matches!(self.pasted, Some(Pasted::Imported(_) | Pasted::Unsplit(_))) {
                self.dismiss_pasted(cx);
            }
        }
        self.checkpoint = Some((view.dirty, view.reloaded));
        (self.graphql).update(cx, |s, cx| s.set_schema_url(view.url.clone(), cx));
        let stdio = view
            .mcp
            .as_ref()
            .filter(|m| m.transport == McpTransport::Stdio);
        let socketio = view.kind == RequestKind::SocketIo;
        (self.ws_log).update(cx, |l, cx| l.set_socketio(socketio, cx));
        let holder = match (stdio.is_some(), takes_pasted_request(view.kind)) {
            (true, _) => COMMAND_PLACEHOLDER,
            (false, true) => URL_PLACEHOLDER,
            (false, false) => SERVER_URL_PLACEHOLDER,
        };
        if holder != self.url_holder {
            self.url_holder = holder;
            self.url_is_command = stdio.is_some();
            (self.url).update(cx, |i, cx| i.set_placeholder(holder, window, cx));
        }
        if let Some(m) = stdio {
            if !self.busy(Field::McpCommand, cx) {
                ui::sync_input_text(&self.url, &m.command, window, cx);
            }
            // The three load together, so an edit in flight in any holds them all back.
            let fields = [Field::McpArgs, Field::McpCwd, Field::McpEnv];
            if !fields.iter().any(|f| self.busy(*f, cx)) {
                (self.mcp_process).update(cx, |s, cx| s.load(m, window, cx));
            }
        } else if !self.in_flight(cx) {
            ui::sync_input_text(&self.url, &view.url, window, cx);
            self.base = view.params.clone();
            let rows = param_rows(&self.base);
            self.params.update(cx, |t, cx| t.load(rows, window, cx));
        }
        if !self.busy(Field::Method, cx) && self.method(cx).as_deref() != Some(view.method.as_str())
        {
            self.custom_error = None;
            self.show_method(&view.method, window, cx);
        }
        if !self.busy(Field::Headers, cx) {
            self.header_base = view.headers.clone();
            let rows = header_rows(&self.header_base);
            self.headers.update(cx, |t, cx| t.load(rows, window, cx));
            let own = self.header_base.clone();
            self.default_headers.update(cx, |d, cx| d.set_own(&own, cx));
            self.inherited_headers
                .update(cx, |d, cx| d.set_own(&own, cx));
            self.inherited_headers
                .update(cx, |d, cx| d.load(&view.inherited_headers, cx));
        }
        if !self.busy(Field::OmitHeaders, cx) {
            self.default_headers
                .update(cx, |d, cx| d.load(&view.omitted_headers, cx));
        }
        if !self.busy(Field::Vars, cx) {
            self.var_base = view.vars.clone();
            let rows = var_rows(&self.var_base);
            self.vars.update(cx, |t, cx| t.load(rows, window, cx));
        }
        if !self.busy(Field::PostResponseVars, cx) {
            self.post_response_base = view.post_response_vars.clone();
            let rows = post_response_rows(&self.post_response_base);
            self.post_response
                .update(cx, |t, cx| t.load(rows, window, cx));
        }
        if !self.busy(Field::Body, cx) {
            match view.kind {
                RequestKind::Graphql => {
                    (self.graphql).update(cx, |s, cx| s.load(&view.body, window, cx))
                }
                _ => self.body.update(cx, |s, cx| s.load(&view.body, window, cx)),
            }
        }
        if let Some(snap) = self.workspace.read(cx).snapshot(&root, cx) {
            let names = snap.dotenv_names(&Target::Request(item.clone()));
            self.auth.update(cx, |a, cx| a.set_dotenv(names, cx));
        }
        // gRPC offers fewer auth modes; the picker follows the shown kind.
        let grpc = view.kind == RequestKind::Grpc;
        self.headers
            .update(cx, |t, cx| t.set_grpc_metadata(grpc, cx));
        if grpc != self.grpc_auth {
            self.grpc_auth = grpc;
            let modes: &[AuthMode] = if grpc {
                &GRPC_AUTH_MODES
            } else {
                &AuthMode::ALL
            };
            self.auth.update(cx, |a, cx| a.set_modes(modes, window, cx));
        }
        if !self.busy(Field::Auth, cx) {
            let inherited = Some(view.inherited_auth.clone().into());
            self.auth.update(cx, |s, cx| s.set_inherited(inherited, cx));
            load_auth(&self.auth, &view.auth, window, cx);
        }
        // An MCP item asserts on the call result, so its rows hint at that rather than a status.
        let mcp = view.kind == RequestKind::Mcp;
        let hint = if mcp {
            "Expression, e.g. res.body.isError"
        } else {
            crate::assertions_section::EXPRESSION_HINT
        };
        self.assertions
            .update(cx, |s, cx| s.set_expression_hint(hint, window, cx));
        let unrun = view.unrun_scripts.contains(&ScriptPhase::PreRequest);
        self.mcp_script
            .update(cx, |s, cx| s.set_unrun_pre_request(mcp && unrun, cx));
        if !self.busy(Field::Assertions, cx) {
            self.assertions
                .update(cx, |s, cx| s.load(&view.assertions, window, cx));
        }
        if !self.busy(Field::Settings, cx) {
            self.settings
                .update(cx, |s, cx| s.load(&view.settings, window, cx));
        }
        if !self.busy(Field::Tags, cx) {
            self.settings
                .update(cx, |s, cx| s.load_tags(&view.tags, cx));
        }
        if !self.busy(Field::Docs, cx) {
            self.docs.update(cx, |s, cx| s.load(&view.docs, window, cx));
        }
        if let Some(w) = view.ws.as_ref()
            && !self.busy(Field::WsMessages, cx)
        {
            (self.ws_messages).update(cx, |s, cx| s.load(&w.messages, window, cx));
        }
        if let Some(w) = view.ws.as_ref()
            && !self.busy(Field::WsSettings, cx)
        {
            (self.ws_settings).update(cx, |s, cx| s.load(w.settings, window, cx));
        }
        if let Some(sio) = view.sio.as_ref() {
            if !self.busy(Field::SioMessages, cx) {
                (self.sio_messages).update(cx, |s, cx| s.load(&sio.messages, window, cx));
            }
            let settings = [Field::SioPath, Field::SioConnectAuth, Field::SioSettings];
            if !settings.iter().any(|&f| self.busy(f, cx)) {
                (self.sio_settings).update(cx, |s, cx| s.load(sio, window, cx));
            }
            if !self.busy(Field::SioNamespace, cx) {
                kv_table::set_text(&self.sio_namespace, &sio.namespace, window, cx);
            }
        }
        // A pick in flight is not undone by a load; the model hears the inputs either way, so
        // a proto schema compiles once the tab first sees them.
        if let Some(g) = view.grpc.as_ref() {
            let snapshot = self.workspace.read(cx).snapshot(&root, cx);
            if !self.busy(Field::GrpcMethod, cx) && !self.busy(Field::GrpcProtoPath, cx) {
                let protos = (snapshot.as_ref())
                    .and_then(|s| s.content.collection.protobuf.as_ref())
                    .map(|p| p.proto_files.clone())
                    .unwrap_or_default();
                (self.grpc_method).update(cx, |s, cx| s.load(g, &protos, window, cx));
            }
            if !self.busy(Field::GrpcMessages, cx) {
                (self.grpc_messages).update(cx, |s, cx| s.load(&g.messages, window, cx));
            }
            self.feed_grpc_method(cx);
            if let Some(inputs) = snapshot.and_then(|s| SchemaInputs::of(&s, &item)) {
                let item = item.clone();
                (self.grpc_model).update(cx, |m, cx| m.note_inputs(&root, item, inputs, cx));
            }
        }
        if let Some(m) = view.mcp.as_ref()
            && !self.busy(Field::McpCalls, cx)
        {
            (self.mcp_calls).update(cx, |s, cx| s.load(&m.calls, window, cx));
        }
        // The two scripts load together, so an edit in flight in either holds both back; the
        // tests and each MCP and gRPC session script load on their own.
        let mut phases = Vec::new();
        if !self.busy(Field::ScriptPreRequest, cx) && !self.busy(Field::ScriptPostResponse, cx) {
            phases.extend([ScriptPhase::PreRequest, ScriptPhase::PostResponse]);
        }
        if !self.busy(Field::ScriptTests, cx) {
            phases.push(ScriptPhase::Tests);
        }
        if !self.busy(Field::ScriptBeforeConnect, cx) {
            phases.push(ScriptPhase::BeforeConnect);
        }
        if !self.busy(Field::ScriptAfterClose, cx) {
            phases.push(ScriptPhase::AfterClose);
        }
        if !self.busy(Field::ScriptBeforeCallStart, cx) {
            phases.push(ScriptPhase::BeforeCallStart);
        }
        if !self.busy(Field::ScriptAfterCallEnd, cx) {
            phases.push(ScriptPhase::AfterCallEnd);
        }
        let script = self.script_view(cx).clone();
        script.update(cx, |s, cx| {
            s.load_phases(&view.scripts, &phases, window, cx)
        });
    }

    /// Shows the Scripts section and selects `range` in `phase`'s editor.
    pub fn show_script(
        &mut self,
        phase: ScriptPhase,
        range: std::ops::Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show(Section::Script, cx);
        // An open tab's editor already holds the view's scripts, so the range lands on the match.
        let script = self.script_view(cx).clone();
        script.update(cx, |s, cx| s.select(phase, range, window, cx));
        // A stacked editor such as Tests can sit below the body's fold, so the body follows the
        // selection's caret over the next renders.
        self.snippet_follow = 3;
        cx.notify();
    }
}

// Whether a pasted curl command or payload can become a request of `kind`. Only HTTP and GraphQL
// files hold the method, headers and body an import writes; other kinds keep the paste as text.
fn takes_pasted_request(kind: RequestKind) -> bool {
    matches!(kind, RequestKind::Http | RequestKind::Graphql)
}

// Whether `view` is a stdio MCP item, whose URL bar holds its command.
fn is_stdio(view: &RequestView) -> bool {
    view.mcp
        .as_ref()
        .is_some_and(|m| m.transport == McpTransport::Stdio)
}

// The fields `refresh` loads one by one, each while it has no edit in flight.
const LOADED_ALONE: [Field; 33] = [
    Field::UrlParams,
    Field::Method,
    Field::Headers,
    Field::OmitHeaders,
    Field::Vars,
    Field::PostResponseVars,
    Field::Body,
    Field::Auth,
    Field::Assertions,
    Field::Settings,
    Field::Tags,
    Field::Docs,
    Field::ScriptTests,
    Field::ScriptBeforeConnect,
    Field::ScriptAfterClose,
    Field::ScriptBeforeCallStart,
    Field::ScriptAfterCallEnd,
    Field::WsMessages,
    Field::WsSettings,
    Field::McpCommand,
    Field::McpArgs,
    Field::McpCwd,
    Field::McpEnv,
    Field::GrpcMethod,
    Field::GrpcProtoPath,
    Field::GrpcMessages,
    Field::McpTransport,
    Field::McpCalls,
    Field::SioNamespace,
    Field::SioPath,
    Field::SioConnectAuth,
    Field::SioSettings,
    Field::SioMessages,
];

// The two ways the Content-Type notice settles a header the body mode cannot go out under.
#[derive(Clone, Copy)]
enum ContentTypeFix {
    Use(&'static str),
    Remove,
}

// Up to three names in order, the rest counted: "z", "z and a", "z, a, b and 2 more".
fn name_list(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [first @ .., last] if names.len() <= 3 => format!("{} and {last}", first.join(", ")),
        _ => format!("{} and {} more", names[..3].join(", "), names.len() - 3),
    }
}

// The table section a field is edited in, and back.
fn table_section(field: Field) -> Option<Section> {
    match field {
        Field::UrlParams => Some(Section::Params),
        Field::Headers => Some(Section::Headers),
        Field::Vars => Some(Section::Vars),
        _ => None,
    }
}

// The typing key shared by every auth field, since the section does not say which one changed.
pub(crate) const AUTH_TYPING: (usize, u8) = (usize::MAX, 0);

// The view's value of the field `edit` writes, as an edit; `None` for an unrecorded kind.
fn view_edit(view: &RequestView, edit: &Edit) -> Option<Edit> {
    Some(match edit {
        Edit::Params(_) => Edit::Params(view.params.clone()),
        Edit::Headers(_) => Edit::Headers(view.headers.clone()),
        Edit::Vars(_) => Edit::Vars(view.vars.clone()),
        Edit::PostResponseVars(_) => Edit::PostResponseVars(view.post_response_vars.clone()),
        Edit::Assertions(_) => Edit::Assertions(view.assertions.clone()),
        Edit::Body(_) => Edit::Body(view.body.clone()),
        Edit::Method(_) => Edit::Method(view.method.clone()),
        Edit::Auth(_) | Edit::MoveToSecret { .. } | Edit::ReturnFromSecret { .. } => {
            Edit::Auth(view.auth.clone())
        }
        Edit::Script(phase, _) => Edit::Script(*phase, view.scripts.get(*phase).to_string()),
        Edit::WsMessages(_) => Edit::WsMessages(view.ws.as_ref()?.messages.clone()),
        Edit::WsSettings(_) => Edit::WsSettings(view.ws.as_ref()?.settings),
        Edit::McpCommand(_) => Edit::McpCommand(view.mcp.as_ref()?.command.clone()),
        Edit::McpArgs(_) => Edit::McpArgs(view.mcp.as_ref()?.args.clone()),
        Edit::McpLaunchLine { .. } => {
            let mcp = view.mcp.as_ref()?;
            Edit::McpLaunchLine {
                command: mcp.command.clone(),
                args: mcp.args.clone(),
            }
        }
        Edit::McpCwd(_) => Edit::McpCwd(view.mcp.as_ref()?.cwd.clone()),
        Edit::McpEnv(_) => Edit::McpEnv(view.mcp.as_ref()?.env.clone()),
        Edit::GrpcMethod { .. } => {
            let grpc = view.grpc.as_ref()?;
            Edit::GrpcMethod {
                path: grpc.method.clone(),
                kind: grpc.method_type,
            }
        }
        Edit::GrpcProtoPath(_) => Edit::GrpcProtoPath(view.grpc.as_ref()?.proto_path.clone()),
        Edit::GrpcMessages(_) => Edit::GrpcMessages(view.grpc.as_ref()?.messages.clone()),
        Edit::McpTransport(_) => Edit::McpTransport(view.mcp.as_ref()?.transport),
        Edit::McpCalls(_) => Edit::McpCalls(view.mcp.as_ref()?.calls.clone()),
        Edit::SioNamespace(_) => Edit::SioNamespace(view.sio.as_ref()?.namespace.clone()),
        Edit::SioPath(_) => Edit::SioPath(view.sio.as_ref()?.path.clone()),
        Edit::SioConnectAuth(_) => Edit::SioConnectAuth(view.sio.as_ref()?.connect_auth.clone()),
        Edit::SioSettings(_) => Edit::SioSettings(view.sio.as_ref()?.settings),
        Edit::SioMessages(_) => Edit::SioMessages(view.sio.as_ref()?.messages.clone()),
        _ => return None,
    })
}

fn view_holds(view: &RequestView, edit: &Edit) -> bool {
    view_edit(view, edit).is_some_and(|held| same_value(&held, edit))
}

// Whether `edit` is text typing in a body that already had that kind: those editors keep
// their own undo, while a mode switch and form row edits are steps.
fn body_typing(before: &Edit, edit: &Edit) -> bool {
    let (Edit::Body(old), Edit::Body(new)) = (before, edit) else {
        return false;
    };
    let form = |b: &BodySpec| matches!(b, BodySpec::FormUrlEncoded(_) | BodySpec::Multipart(_));
    std::mem::discriminant(old) == std::mem::discriminant(new) && !form(new)
}

// What a save sent of the custom method field, which stays open with its text.
struct SentMethod {
    // The edit's id.
    command: u64,
    // The field's text as it was sent.
    text: SharedString,
}

// A move to a secret sent and not yet named by the actor.
struct PendingMove {
    // The auth before the move, as the history knew it.
    before: AuthSpec,
    // The auth sent, with the moved field marked.
    slotted: AuthSpec,
    // The stamp the move left on the auth field; any later auth send changes it.
    stamp: u64,
}

/// Each parent folder as (segment, folder path), then the request's display name.
pub fn crumbs(item: &ItemPath, name: &str) -> (Vec<(String, ItemPath)>, String) {
    let mut folders = Vec::new();
    let mut next = item.parent();
    while let Some(folder) = next.filter(|p| !p.is_root()) {
        next = folder.parent();
        folders.push((folder.file_name().to_owned(), folder));
    }
    folders.reverse();
    (folders, name.to_owned())
}

/// The least a shrunk breadcrumb segment keeps: its padding plus room for an ellipsis.
const CRUMB_SHRUNK_MIN: Rems = rems(1.5);

/// A clickable breadcrumb segment, padded to a 20 px hit target while the text stays
/// link-sized. The button's label ellipsizes when the segment is made narrower than its text.
fn crumb_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Button {
    Button::new(id)
        .solid_ring(cx)
        .link()
        .xsmall()
        .px(style::SPACE_1)
        .py(style::SPACE_0)
        .min_h(style::CRUMB_MIN_HEIGHT)
        .label(label)
        .on_click(on_click)
}

/// The full path from the collection root: the file path, or a draft's folder path then its
/// name. `None` for a draft at the root, whose path is only the name the line already shows.
pub fn crumb_tooltip(item: &ItemPath, name: &str) -> Option<String> {
    if !item.is_draft() {
        return Some(item.as_str().to_owned());
    }
    item.parent()
        .filter(|p| !p.is_root())
        .map(|folder| format!("{}/{name}", folder.as_str()))
}

/// Shows `spec` in `auth`, reading the token status when the shown mode turns OAuth 2.0.
pub(crate) fn load_auth(
    auth: &Entity<AuthSection>,
    spec: &AuthSpec,
    window: &mut Window,
    cx: &mut App,
) {
    let before = auth.read(cx).mode();
    auth.update(cx, |s, cx| s.load(spec, window, cx));
    let oauth2 = Some(AuthMode::OAuth2);
    if before != oauth2 && auth.read(cx).mode() == oauth2 {
        refresh_token_panel(auth, cx);
    }
}

impl RequestEditor {
    // The snapshot rebuilds every view on a reload or tree op, so the error clears only when
    // what this request sends, the selected environment, or what it inherits (its folders, the
    // collection, the globals, `.env`; coarse by design) differs from the last refresh.
    fn clear_stale_error(
        &mut self,
        root: &Path,
        item: &ItemPath,
        view: &RequestView,
        cx: &mut Context<Self>,
    ) {
        let ws = self.workspace.read(cx);
        let env = ws.selected_environment(root, cx);
        let inherited = (ws.snapshot(root, cx)).map(|snap| Inherited::of(&snap, item, ws));
        let sent = SentShape::of(view);
        let edited = self.seen_view.as_ref().is_some_and(|seen| *seen != sent);
        let switched = self.seen_env.as_ref().is_some_and(|seen| *seen != env);
        let moved =
            (self.seen_inherited.as_ref()).is_some_and(|seen| Some(seen) != inherited.as_ref());
        if edited || switched || moved {
            self.send_model.update(cx, |m, cx| m.clear_error(cx));
        }
        self.seen_view = Some(sent);
        self.seen_env = Some(env);
        self.seen_inherited = inherited;
    }
}

/// What a request inherits: its folders, the collection, and the selected collection and
/// global environments with what they extend, compared by value so a rebuild that changes none
/// of it keeps a shown error. Environments are held by `Arc`, so a notify copies pointers, not
/// variable lists; values are compared only when a pointer differs.
struct Inherited {
    configs: Vec<Arc<ConfigView>>,
    locals: Vec<(String, Option<Arc<EnvView>>)>,
    globals: Option<Arc<GlobalEnvironments>>,
    selected_global: Option<String>,
    dotenv_seq: u64,
}

impl PartialEq for Inherited {
    // A config view reused by the snapshot is unchanged, so only rebuilt ones are compared.
    fn eq(&self, other: &Inherited) -> bool {
        let same = |a: &Arc<ConfigView>, b: &Arc<ConfigView>| {
            Arc::ptr_eq(a, b) || ConfigShape::of(a) == ConfigShape::of(b)
        };
        let same_env = |a: &Option<Arc<EnvView>>, b: &Option<Arc<EnvView>>| match (a, b) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b) || env_shape(a) == env_shape(b),
            (None, None) => true,
            _ => false,
        };
        let same_globals = || match (&self.globals, &other.globals) {
            (Some(a), Some(b)) if Arc::ptr_eq(a, b) => true,
            (None, None) => true,
            _ => self.global_shapes() == other.global_shapes(),
        };
        self.dotenv_seq == other.dotenv_seq
            && self.selected_global == other.selected_global
            && self.locals.len() == other.locals.len()
            && (self.locals.iter().zip(&other.locals))
                .all(|(a, b)| a.0 == b.0 && same_env(&a.1, &b.1))
            && self.configs.len() == other.configs.len()
            && (self.configs.iter().zip(&other.configs)).all(|(a, b)| same(a, b))
            && same_globals()
    }
}

impl Inherited {
    fn of(snap: &CollectionSnapshot, item: &ItemPath, ws: &Workspace) -> Inherited {
        let effective = ws.effective_global();
        let folders = std::iter::successors(item.parent(), ItemPath::parent)
            .filter_map(|p| snap.content.folders.get(&p));
        Inherited {
            configs: folders.chain([&snap.content.collection]).cloned().collect(),
            locals: local_chain(
                &snap.content.environments,
                snap.selected_environment.clone(),
            ),
            globals: effective.as_ref().map(|(g, _)| Arc::clone(g)),
            selected_global: effective.map(|(_, n)| n),
            dotenv_seq: snap.dotenv_seq,
        }
    }

    // The selected global environment's chain as values; built only when the globals changed.
    fn global_shapes(&self) -> Vec<EnvShape> {
        let find = |name: &str| {
            let env = self.globals.as_ref()?.environment(name)?;
            Some((shape_of(&env.variables()), env.extends()))
        };
        env_chain(self.selected_global.clone(), find)
    }
}

/// One environment's name and variables (name, value, enabled, secret).
#[derive(PartialEq)]
struct EnvShape(String, Vec<VarRow>);

type VarRow = (String, VarValue, bool, bool);

fn shape_of(vars: &[EnvVariable]) -> Vec<VarRow> {
    (vars.iter())
        .map(|v| (v.name.clone(), v.value.clone(), v.enabled, v.secret))
        .collect()
}

// What a local environment contributes to the chain: its variables and what it extends.
fn env_shape(env: &EnvView) -> (Vec<VarRow>, Option<&str>) {
    (shape_of(&env.variables), env.extends.as_deref())
}

// The environment `first` and each one it extends, as shared pointers into the snapshot,
// stopping at a missing name or a cycle; a missing name still counts, so creating it later
// reads as a change.
fn local_chain(
    envs: &[Arc<EnvView>],
    first: Option<String>,
) -> Vec<(String, Option<Arc<EnvView>>)> {
    let mut chain: Vec<(String, Option<Arc<EnvView>>)> = Vec::new();
    let mut next = first;
    while let Some(name) = next.take() {
        if chain.iter().any(|e| e.0 == name) {
            break;
        }
        let found = envs.iter().find(|e| e.name == name).cloned();
        next = found.as_ref().and_then(|e| e.extends.clone());
        chain.push((name, found));
    }
    chain
}

// The same walk over values, for the global environments.
fn env_chain(
    first: Option<String>,
    find: impl Fn(&str) -> Option<(Vec<VarRow>, Option<String>)>,
) -> Vec<EnvShape> {
    let mut chain: Vec<EnvShape> = Vec::new();
    let mut next = first;
    while let Some(name) = next.take() {
        if chain.iter().any(|e| e.0 == name) {
            break;
        }
        let found = find(&name);
        let vars = found.as_ref().map(|f| f.0.clone()).unwrap_or_default();
        next = found.and_then(|f| f.1);
        chain.push(EnvShape(name, vars));
    }
    chain
}

/// The parts of a folder or collection config that shape a send.
#[derive(PartialEq)]
struct ConfigShape {
    headers: Vec<(String, String, bool)>,
    auth: AuthSpec,
    vars: Vec<(String, VarValue, bool)>,
    post_response_vars: Vec<(String, String, bool)>,
    scripts: ScriptCode,
    network: Option<CollectionNetwork>,
}

impl ConfigShape {
    fn of(c: &ConfigView) -> ConfigShape {
        ConfigShape {
            headers: (c.headers.iter())
                .map(|h| (h.name.clone(), h.value.clone(), h.enabled))
                .collect(),
            auth: c.auth.clone(),
            vars: (c.vars.iter())
                .map(|x| (x.name.clone(), x.value.clone(), x.enabled))
                .collect(),
            post_response_vars: (c.post_response_vars.iter())
                .map(|x| (x.name().to_owned(), x.expression().to_owned(), x.enabled()))
                .collect(),
            scripts: c.scripts.clone(),
            network: c.network.clone(),
        }
    }
}

/// The parts of a request view that shape what a send does, compared by value.
#[derive(PartialEq)]
struct SentShape {
    kind: RequestKind,
    method: String,
    url: String,
    params: Vec<(String, String, ParamKind, bool)>,
    headers: Vec<(String, String, bool)>,
    body: BodySpec,
    auth: AuthSpec,
    inherited_auth: String,
    inherited_headers: Vec<crate::inherited_headers_section::InheritedRow>,
    vars: Vec<(String, VarValue, bool)>,
    settings: RequestSettings,
    omitted_headers: Vec<String>,
    scripts: ScriptCode,
}

impl SentShape {
    fn of(v: &RequestView) -> SentShape {
        SentShape {
            kind: v.kind,
            method: v.method.clone(),
            url: v.url.clone(),
            params: (v.params.iter())
                .map(|p| (p.name.clone(), p.value.clone(), p.kind, p.enabled))
                .collect(),
            headers: (v.headers.iter())
                .map(|h| (h.name.clone(), h.value.clone(), h.enabled))
                .collect(),
            body: v.body.clone(),
            auth: v.auth.clone(),
            inherited_auth: v.inherited_auth.clone(),
            inherited_headers: v.inherited_headers.clone(),
            vars: (v.vars.iter())
                .map(|x| (x.name.clone(), x.value.clone(), x.enabled))
                .collect(),
            settings: v.settings,
            omitted_headers: v.omitted_headers.clone(),
            scripts: v.scripts.clone(),
        }
    }
}

/// Re-reads the token status of the OAuth 2.0 editor inside `auth`.
pub(crate) fn refresh_token_panel(auth: &Entity<AuthSection>, cx: &mut App) {
    let panel = auth.read(cx).oauth2().read(cx).token_panel().cloned();
    if let Some(panel) = panel {
        panel.update(cx, |p, cx| p.refresh(cx));
    }
}

fn target_of(workspace: &Entity<Workspace>, tab: TabId, cx: &App) -> Option<(PathBuf, ItemPath)> {
    let entry = workspace.read(cx).tabs().get(tab)?;
    Some((entry.root.clone(), entry.item()?.clone()))
}

impl Focusable for RequestEditor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for RequestEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // One inset on the root keeps the request and response panes flush with each other.
        let root = v_flex()
            .size_full()
            .gap_2()
            .px(style::PANE_INSET)
            .pt(style::PANE_INSET)
            // Cancel's Escape binds only while something runs; a live session leaves it to inputs.
            .key_context(self.key_context_now(cx))
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &SaveRequest, window, cx| this.save(window, cx)))
            .on_action(cx.listener(|this, _: &UndoEdit, window, cx| this.undo_edit(window, cx)))
            .on_action(cx.listener(|this, _: &RedoEdit, window, cx| this.redo_edit(window, cx)))
            .on_action(cx.listener(Self::send))
            .on_action(cx.listener(Self::show_settings))
            .on_action(cx.listener(|this, _: &CancelRequest, _, cx| {
                if !this.cancel_running(cx) {
                    cx.propagate();
                }
            }));
        if self.target(cx).is_none() {
            return root;
        }
        self.follow_graphql_caret(window, cx);
        self.follow_snippet_caret(window, cx);
        // The section body scrolls under a fixed header; the column scrolls too, only once a
        // pane at its minimum is shorter than the header plus the body's minimum.
        // The method line asks for the URL's 16 rem beside the method slot, so the buttons
        // wrap first; a pane narrower than that shrinks only the URL.
        let method_line = Self::method_slot(window)
            + style::resolve(style::SPACE_2, window)
            + style::resolve(style::URL_FIELD_MIN, window);
        let breadcrumb = self.chrome_element(
            ChromePart::Breadcrumb,
            StyleRefinement::default().w_full().min_w_0().flex_none(),
            window,
            cx,
        );
        // The custom method field opens in the picker's place, a little wider for long verbs.
        let method_width = if self.custom_open {
            style::CUSTOM_METHOD
        } else {
            style::METHOD_SELECT
        };
        let method = self.chrome_element(
            ChromePart::Method,
            StyleRefinement::default().w(method_width).flex_none(),
            window,
            cx,
        );
        let url = self.chrome_element(
            ChromePart::Url,
            StyleRefinement::default()
                .flex_1()
                .min_w(style::METHOD_SELECT),
            window,
            cx,
        );
        let buttons = self.chrome_element(
            ChromePart::Buttons,
            StyleRefinement::default().flex_none(),
            window,
            cx,
        );
        let sections = self.chrome_element(
            ChromePart::Sections,
            StyleRefinement::default().flex_none(),
            window,
            cx,
        );
        // Last frame's rows decide this frame's stacked minimum; a watch asks for one more
        // frame when this frame's rows measure differently.
        let rows_used = Self::rows_need(&self.column_scroll);
        let request = v_flex()
            .id("request-column")
            .test_support()
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.column_scroll)
            // The pane and this column clip flush on the left and top, where the breadcrumb,
            // the method select and the section tabs would lose their rings.
            .ring_room(RingSides::TOP | RingSides::LEFT)
            .gap_2()
            // Rows keep their height in a short pane; the column scrolls instead of the rows
            // shrinking under their content and painting over each other.
            .child(breadcrumb)
            .children(
                self.banner_rows(cx)
                    .into_iter()
                    .chain(self.paste_banner(cx))
                    .map(|b| div().flex_none().child(b)),
            )
            .child(
                // The method and URL stay on one line while the URL can be
                // as wide as the method; the buttons wrap to their own line first.
                // The right inset leaves room for the last button's keyboard ring, which the
                // pane would otherwise clip; the ring does not shrink with zoom, so the inset has a floor.
                h_flex()
                    .flex_none()
                    .flex_wrap()
                    .gap(style::SPACE_2)
                    .w_full()
                    .pr(style::SPACE_1
                        .to_pixels(window.rem_size())
                        .max(style::FOCUS_RING_ROOM))
                    .child(
                        h_flex()
                            .flex_grow(1.)
                            .flex_shrink(1.)
                            .flex_basis(method_line)
                            .min_w_0()
                            .flex_wrap()
                            .gap(style::SPACE_2)
                            .child(method)
                            .child(url),
                    )
                    // Save, Send and Generate code wrap together, so the group never splits.
                    .child(buttons)
                    .on_children_prepainted({
                        let wrapped = Rc::clone(&self.buttons_wrapped);
                        let editor = cx.entity_id();
                        move |laid_out, _, cx| {
                            let now = matches!(laid_out.as_slice(),
                                [line, buttons] if buttons.top() > line.top());
                            if wrapped.replace(now) != now {
                                cx.notify(editor);
                            }
                        }
                    }),
            )
            .children(self.custom_error.clone().map(|message| {
                div()
                    .id("custom-method-error")
                    .test_support()
                    .flex_none()
                    .text_size(style::TEXT_SMALL)
                    .text_color(cx.theme().danger)
                    .child(message)
            }))
            .children(self.ws_scripts_note(cx))
            .child(sections)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(style::section_body_min(cx))
                    .child(
                        // The body grows into the column's ring room, so its first controls
                        // keep their rings without moving.
                        v_flex()
                            .id("section-body")
                            .test_support()
                            .track_focus(&self.section_body_focus)
                            .absolute()
                            .inset_0()
                            .ring_outset(RingSides::TOP | RingSides::LEFT)
                            .pr(style::SCROLLBAR_GUTTER)
                            .overflow_y_scroll()
                            .track_scroll(&self.body_scroll)
                            .child(self.section_body(cx))
                            .child(self.follow.watch(&self.body_scroll)),
                    )
                    .children(ui::scroll_bar_y(
                        "section-body-scrollbar",
                        &self.body_scroll,
                    )),
            )
            .child(Self::rows_watch(&self.column_scroll, rows_used));
        // The cue sits over the column's bottom edge, outside the scrolling box.
        let request = div()
            .relative()
            .size_full()
            .child(request)
            .children(ui::scroll_cue(
                "request-column-fade",
                &self.column_scroll,
                cx,
            ));
        let response_need = self.response_need(window, cx);
        // A new orientation gets a fresh split, sized again from the workspace's ratio.
        let axis = Self::axis_in(window, cx, response_need);
        if axis != self.split_axis {
            self.split = cx.new(|_| ResizableState::default());
            self._split_sub = Self::watch_split(&self.split, cx);
            self.applied_ratio = None;
            self.split_axis = axis;
        }
        let group = match axis {
            Orientation::Vertical => v_resizable("request-split"),
            Orientation::Horizontal => h_resizable("request-split"),
        };
        // A short zoomed room caps each minimum at a quarter of it, so the divider still moves.
        let room = self.split.read(cx).container_size();
        let min = if room > Pixels::ZERO {
            style::PANE_MIN.min(room * 0.25)
        } else {
            style::PANE_MIN
        };
        if axis == Orientation::Vertical {
            self.response_room.set(room);
        }
        let ratio = self.workspace.read(cx).split_ratio();
        // An untouched split favours the request on a short room, up to the height its
        // editor rows need, while the response keeps RESPONSE_FLOOR; where that floor does
        // not fit, or the ratio was dragged, the ratio rules.
        let pane_needed =
            style::request_pane_needed(settings::density(cx), crate::zoom::current(cx));
        let ratio = if axis == Orientation::Vertical
            && room > Pixels::ZERO
            && (ratio - style::DEFAULT_SPLIT_RATIO).abs() < f32::EPSILON
            && room - pane_needed >= style::RESPONSE_FLOOR
        {
            ratio.max(pane_needed / room)
        } else {
            ratio
        };
        // Side by side, the request panel never gets narrower than its URL row; stacked, it
        // keeps its rows above the section body plus one editor row before the response gets
        // more than its header floor. A room too short for both keeps the quarter minimum, so
        // the divider still moves. The clamped share is not written back.
        let floor = style::RESPONSE_FLOOR.min(min);
        let request_min = match axis {
            _ if room <= Pixels::ZERO => min,
            Orientation::Horizontal => min.max(Self::url_row_need(window)),
            Orientation::Vertical => match rows_used {
                Some(rows) => {
                    let need = rows
                        + style::resolve(style::table_row(cx), window)
                        + style::resolve(style::SPACE_2, window);
                    if need <= room - floor {
                        need.max(min)
                    } else {
                        min
                    }
                }
                None => min,
            },
        };
        // The response keeps its header whole beside the request, giving way to the request's
        // URL row for the frame before the axis stacks; stacked, it takes what the request's
        // rows leave, down to its header floor.
        let response_min = match axis {
            _ if room <= Pixels::ZERO => min,
            Orientation::Horizontal => response_need.min(room - request_min).max(min),
            Orientation::Vertical => min.min(room - request_min).max(floor),
        };
        let ratio = if room > Pixels::ZERO {
            ratio
                .max(request_min / room)
                .min((room - response_min) / room)
        } else {
            ratio
        };
        let panel = || resizable_panel().size_range(response_min..Pixels::MAX);
        // Each pane keeps a gutter on the divider side; the ids stay on the inner boxes.
        // Each pane clips, so a toolbar wider than a zoomed panel cannot paint over the other.
        let pane = || div().size_full().min_w_0().min_h_0().overflow_hidden();
        let horizontal = axis == Orientation::Horizontal;
        let (request_pane, response_pane) = if horizontal {
            (pane().pr(style::SPACE_2), pane().pl(style::SPACE_2))
        } else {
            (pane().pb(style::SPACE_2), pane().pt(style::SPACE_2))
        };
        // Until the tab first sends or restores a result, the response is a strip beside a
        // full request column, with no resizable group.
        let kind = self.kind(cx);
        if !kind.is_session() && !self.send_model.read(cx).ever_shown() {
            self.applied_ratio = None;
            // Side by side the strip takes the request column's top ring room, so both panes
            // start on one line.
            let strip = div()
                .id("response")
                .test_support()
                .when(horizontal, |d| d.ring_room(RingSides::TOP))
                .when(horizontal, |d| d.h_full())
                .child(response_strip(horizontal, window, cx));
            let (column, strip_pane) = match horizontal {
                true => (h_flex(), response_pane.w_auto()),
                false => (v_flex(), response_pane.h_auto()),
            };
            return root.child(
                column
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .child(request_pane.flex_1().child(request))
                    .child(strip_pane.flex_none().child(strip)),
            );
        }
        // A panel size is read only while the split holds none, so a new target ratio (or a
        // fresh expand) clears the split once; a drag in flight keeps its target and its sizes.
        if self.applied_ratio != Some(ratio) {
            self.split.update(cx, |s, _| s.clear());
            self.applied_ratio = Some(ratio);
        }
        // A relative basis, since the last laid-out room is stale for a tab hidden during a resize.
        let request_panel = resizable_panel()
            .size_range(request_min..Pixels::MAX)
            .flex_basis(relative(ratio));
        let response = div()
            .id("response")
            .test_support()
            .size_full()
            .ring_room(RingSides::TOP)
            // Session kinds swap the HTTP response for their own log pane.
            .map(|d| match kind {
                RequestKind::Websocket | RequestKind::SocketIo => {
                    d.child(ui::cached(&self.ws_log, window))
                }
                RequestKind::Mcp => d.child(ui::cached(&self.mcp_output, window)),
                RequestKind::Grpc => d.child(ui::cached(&self.grpc_log, window)),
                _ => d.child(ui::cached(&self.response, window)),
            });
        root.child(
            div().flex_1().min_h_0().min_w_0().child(
                group
                    .with_state(&self.split)
                    .child(request_panel.child(request_pane.child(request)))
                    .child(
                        panel()
                            .flex_basis(relative(1. - ratio))
                            .child(response_pane.child(response)),
                    ),
            ),
        )
    }
}

// The chrome parts: each is drawn by its own `Chrome` view, which calls back in here.
impl RequestEditor {
    /// The view that draws `part` of this editor's chrome.
    pub fn chrome(&self, part: ChromePart) -> &Entity<Chrome> {
        self.chrome[part as usize].view()
    }

    fn chrome_element(
        &mut self,
        part: ChromePart,
        outer: StyleRefinement,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let inputs = self.chrome_inputs(part, cx);
        self.chrome[part as usize].element(inputs, outer, window, cx)
    }

    fn chrome_inputs(&self, part: ChromePart, cx: &App) -> PartInputs {
        match part {
            ChromePart::Method => PartInputs::Method(
                self.kind(cx),
                self.method(cx),
                self.custom_open,
                self.custom_error.is_some(),
                self.view(cx)
                    .and_then(|v| v.mcp.as_ref().map(|m| m.transport)),
                !self.transport_switchable(cx),
            ),
            ChromePart::Breadcrumb => PartInputs::Breadcrumb(self.crumbs_shown(cx)),
            ChromePart::Url => PartInputs::Url(
                self.locked(Side::Url, cx),
                self.url_is_command,
                self.variables.as_ref().map(|v| (Same::of(v), v.revision())),
                self.kind(cx) == RequestKind::SocketIo,
            ),
            ChromePart::Buttons => PartInputs::Buttons(
                self.kind(cx),
                self.save_shown(cx),
                self.slot_now(cx),
                self.buttons_wrapped.get(),
                self.undefined_shown(),
                self.mcp_calling,
            ),
            ChromePart::Sections => PartInputs::Sections(
                self.kind(cx),
                self.section,
                self.sections(cx)
                    .iter()
                    .map(|&s| (s, self.section_count(s, cx), self.section_mark(s, cx)))
                    .collect(),
            ),
        }
    }

    /// Draws `part` for its `Chrome` view.
    pub(crate) fn render_chrome(
        &mut self,
        part: ChromePart,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match part {
            ChromePart::Breadcrumb => match self.crumbs_shown(cx) {
                Some(crumbs) => self.breadcrumb(crumbs, window, cx),
                None => Empty.into_any_element(),
            },
            ChromePart::Method if self.kind(cx) == RequestKind::Websocket => {
                kind_tag("ws-tag", "WS", cx)
            }
            ChromePart::Method if self.kind(cx) == RequestKind::SocketIo => {
                kind_tag("sio-tag", "SIO", cx)
            }
            ChromePart::Method if self.kind(cx) == RequestKind::Mcp => self.transport_switch(cx),
            ChromePart::Method if self.kind(cx) == RequestKind::Grpc => {
                kind_tag("grpc-tag", "gRPC", cx)
            }
            ChromePart::Method if !self.custom_open => div()
                .w_full()
                .child(
                    ui::select_field(&self.method)
                        .id("method")
                        .font_family(cx.theme().mono_font_family.clone()),
                )
                .into_any_element(),
            ChromePart::Method => {
                div()
                    .id("custom-method-box")
                    .w_full()
                    .on_action(cx.listener(|this, _: &Escape, window, cx| {
                        this.cancel_custom_method(window, cx)
                    }))
                    .tooltip(ui::tooltip(|window, cx| {
                        Tooltip::new("Custom method").build(window, cx)
                    }))
                    .child(ui::invalid_input(
                        Input::new(&self.custom_method)
                            .hidden_tokens()
                            .id("custom-method")
                            .bg(ui::field_fill(false, cx))
                            .font_family(cx.theme().mono_font_family.clone()),
                        div().w_full(),
                        &self.custom_method,
                        self.custom_error.is_some(),
                        (
                            "custom-method-danger-ring".into(),
                            "custom-method-invalid-icon".into(),
                        ),
                        window,
                        cx,
                    ))
                    .into_any_element()
            }
            ChromePart::Url if self.kind(cx) == RequestKind::SocketIo => h_flex()
                .w_full()
                .gap(style::SPACE_2)
                .child(div().flex_1().min_w_0().child(self.url_field(window, cx)))
                .child(self.namespace_field(cx))
                .into_any_element(),
            ChromePart::Url => self.url_field(window, cx),
            ChromePart::Buttons => {
                // On a line of its own the group starts at the URL row's left edge, so Save's
                // empty slot moves behind the buttons; the group keeps its width, and its wrap.
                let save = self.save_button(cx);
                let (lead, trail) = if self.buttons_wrapped.get() && !self.save_shown(cx) {
                    (None, save)
                } else {
                    (save, None)
                };
                let badge = undefined_badge(&self.undefined_shown(), cx);
                let unverified = self.unverified_badge(cx);
                h_flex()
                    .flex_none()
                    .gap(style::SPACE_1)
                    .children(unverified)
                    .children(badge)
                    .children(lead)
                    // A session request connects instead of sending and has no code to generate.
                    .map(|d| match self.kind(cx) {
                        RequestKind::Grpc => d.child(self.grpc_send(window, cx)),
                        kind if kind.is_session() => d.child(self.connect_button(kind, window, cx)),
                        _ => d
                            .child(self.send_button(window, cx))
                            .child(self.generate_code_button(cx)),
                    })
                    .children(trail)
                    .into_any_element()
            }
            ChromePart::Sections => self.section_bar(window, cx).into_any_element(),
        }
    }

    // Opens the settings tab of the level that supplies an inherited header.
    fn open_header_source(&self, source: &HeaderSource, cx: &mut Context<Self>) {
        let Some((root, _)) = self.target(cx) else {
            return;
        };
        let kind = match source {
            HeaderSource::Folder(path) => TabKind::Folder(path.clone()),
            _ => TabKind::Collection,
        };
        self.workspace
            .update(cx, |w, cx| w.open_settings(&root, kind, cx));
    }

    // The breadcrumb's contents: the request's folders by display name, its name and path.
    fn crumbs_shown(&self, cx: &App) -> Option<Crumbs> {
        let (root, item) = self.target(cx)?;
        let workspace = self.workspace.read(cx);
        let name = workspace
            .request(&root, &item, cx)
            .map(|v| v.name.clone())
            .unwrap_or_default();
        let (mut folders, title) = crumbs(&item, &name);
        // The line only draws these names, so each is marked; a rename reads the real one.
        let shown = ui::display_safe;
        // The scratch pad holds nothing but drafts, so its name already says unsaved.
        let unsaved = item.is_draft() && !workspace.is_scratch(&root);
        if item.is_draft() {
            folders.clear();
        }
        // A folder shows its display name, as the sidebar and its settings tab do.
        if let Some(snapshot) = workspace.snapshot(&root, cx) {
            for (segment, path) in &mut folders {
                if let Some(display) = snapshot
                    .content
                    .folders
                    .get(path)
                    .and_then(|v| v.name.clone())
                {
                    *segment = display;
                }
            }
        }
        Some(Crumbs {
            renames: title_rename::renames(workspace, &root, &item),
            editing: (self.title_rename.as_ref()).map(|r| r.error().map(str::to_owned)),
            read_only: workspace.is_team_read_only(&root),
            collection: ui::display_safe_shared(workspace.collection_name(&root, cx)),
            hint: workspace.collection_hints(cx).remove(&root).map(shown),
            tooltip: crumb_tooltip(&item, &name).map(shown),
            root,
            item,
            folders: (folders.into_iter())
                .map(|(segment, path)| (shown(segment), path))
                .collect(),
            unsaved,
            title: shown(title),
        })
    }

    // The collection and each folder are links that open their settings tab (a folder also
    // reveals itself in the sidebar); the name, in the foreground colour, ends the line and
    // renames on a double-click, and hovering the rest of the line shows the full path.
    fn breadcrumb(&self, crumbs: Crumbs, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let Crumbs {
            root: root_dir,
            collection: collection_name,
            hint,
            folders,
            unsaved,
            read_only,
            title,
            tooltip,
            renames,
            editing,
            ..
        } = crumbs;
        let tooltip: Option<SharedString> = tooltip.map(Into::into);
        let muted = cx.theme().muted_foreground;
        let collection_crumb = {
            let workspace = self.workspace.downgrade();
            let root = root_dir.clone();
            crumb_button(
                "breadcrumb-collection",
                collection_name,
                move |_, window, cx| {
                    let Some(workspace) = workspace.upgrade() else {
                        return;
                    };
                    if crate::scratch::refuse(&workspace, &root, window, cx) {
                        return;
                    }
                    workspace.update(cx, |w, cx| {
                        w.open_settings(&root, TabKind::Collection, cx);
                    });
                },
                cx,
            )
            .flex_shrink(1.)
            .min_w(CRUMB_SHRUNK_MIN)
        };
        // The line never outgrows the pane: the collection and outer folders give way first
        // (clipped), while the nearest folder, the separators and the request name stay whole.
        let nearest = folders.len().saturating_sub(1);
        // The line clips, so it grows into the column's ring room to keep the crumbs' rings;
        // it stretches rather than taking a width, so the outset keeps its right edge.
        h_flex()
            .id("breadcrumb")
            .test_support()
            .min_w_0()
            .ring_outset(RingSides::TOP | RingSides::BOTTOM | RingSides::LEFT)
            .overflow_hidden()
            .font_family(cx.theme().font_family.clone())
            .text_size(style::TEXT_SMALL)
            .when_some(tooltip, |row, tooltip| {
                row.tooltip(ui::text_tooltip("breadcrumb-tooltip", tooltip))
            })
            .child(collection_crumb)
            // A muted hint after the name, as a tab shows; it gives way before the name does.
            .children(hint.map(|hint| {
                div()
                    .id("breadcrumb-collection-hint")
                    .test_support()
                    .min_w_0()
                    .flex_shrink(2.)
                    .truncate()
                    .text_color(muted)
                    .child(hint)
            }))
            .child(div().flex_none().text_color(muted).child(" / "))
            // Plain text, not a link: there is no folder to open, and the sidebar groups the
            // draft under the same word.
            .when(unsaved, |row| {
                row.child(
                    div()
                        .id("breadcrumb-unsaved")
                        .test_support()
                        .aria_label(UNSAVED_LABEL)
                        .flex_none()
                        .px(style::SPACE_1)
                        .text_color(muted)
                        .child(UNSAVED_LABEL),
                )
                .child(div().flex_none().text_color(muted).child(" / "))
            })
            .children(
                folders
                    .into_iter()
                    .enumerate()
                    .flat_map(|(ix, (segment, folder))| {
                        let workspace = self.workspace.downgrade();
                        let root = root_dir.clone();
                        let button = crumb_button(
                            ("breadcrumb-folder", ix),
                            segment,
                            move |_, _, cx| {
                                let folder = folder.clone();
                                // Open the settings tab, then reveal so the sidebar follows.
                                _ = workspace.update(cx, |w, cx| {
                                    w.open_settings(&root, TabKind::Folder(folder.clone()), cx);
                                    w.reveal_folder(&root, folder, cx);
                                });
                            },
                            cx,
                        );
                        let button = if ix == nearest {
                            button.flex_none()
                        } else {
                            button.flex_shrink(1.).min_w(CRUMB_SHRUNK_MIN)
                        };
                        [
                            button.into_any_element(),
                            div()
                                .flex_none()
                                .text_color(muted)
                                .child(" / ")
                                .into_any_element(),
                        ]
                    }),
            )
            .child(self.title_crumb(title, renames, editing, window, cx))
            .when(read_only, |row| {
                row.child(
                    div()
                        .id("breadcrumb-read-only")
                        .test_support()
                        .aria_label(READ_ONLY_LABEL)
                        .flex_none()
                        .pl(style::SPACE_2)
                        .text_color(muted)
                        .child(READ_ONLY_LABEL),
                )
            })
            .into_any_element()
    }

    fn url_field(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        // The hook runs at dispatch time, so the editor is free to update.
        let url_locked = self.locked(Side::Url, cx);
        let this = cx.entity().downgrade();
        let on_paste = move |item: &ClipboardItem, window: &mut Window, cx: &mut App| {
            let Some(text) = item.text() else {
                return false;
            };
            this.update(cx, |e, cx| {
                e.paste_command(&text, window, cx) || e.paste_url(&text, window, cx)
            })
            .unwrap_or(false)
        };
        let field = VarField::new(
            "url-vars",
            &self.url,
            ui::padded_input(
                ui::lock_input(Input::new(&self.url), &self.url, url_locked, window, cx)
                    .hidden_tokens()
                    .map(|input| {
                        let badge =
                            hidden_tokens::unmarked_badge("url-hidden-unmarked", &self.url, cx);
                        ui::with_trailing(input, &self.url, url_locked, badge, window, cx)
                    })
                    .id("url")
                    .on_paste(on_paste)
                    .bg(ui::field_fill(url_locked, cx))
                    .font_family(cx.theme().mono_font_family.clone())
                    .w_full(),
                &self.url,
            ),
            self.variables.clone().filter(|_| !url_locked),
        )
        .w_full();
        // Escape in the URL still ends a live session, unlike the editor's other inputs.
        div()
            .key_context(URL_KEY_CONTEXT)
            .w_full()
            .child(field)
            .into_any_element()
    }

    // The namespace sits at a fixed width after the URL; it takes no variables.
    fn namespace_field(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex_none()
            .w(style::NAMESPACE_WIDTH)
            .child(ui::padded_input(
                Input::new(&self.sio_namespace)
                    .hidden_tokens()
                    .unmarked_badge("sio-namespace", &self.sio_namespace, cx)
                    .id("sio-namespace")
                    .bg(ui::field_fill(false, cx))
                    .font_family(cx.theme().mono_font_family.clone())
                    .w_full(),
                &self.sio_namespace,
            ))
            .into_any_element()
    }
}

/// The width the tab area has: the window less the shown sidebar. The shell sets it each frame,
/// ahead of the editors it renders.
pub struct TabAreaRoom(pub Pixels);

impl Global for TabAreaRoom {}

impl RequestEditor {
    /// The response's place beside the editor: the app's setting, or vertical when no
    /// `AppState` exists.
    pub fn orientation(&self, cx: &App) -> Orientation {
        Self::orientation_in(cx)
    }

    /// The state of the request and response split for the current orientation.
    pub fn split(&self) -> &Entity<ResizableState> {
        &self.split
    }

    // Only a drag (or `resize_panel`) emits `Resized`, so only it writes the shared ratio.
    fn watch_split(split: &Entity<ResizableState>, cx: &mut Context<Self>) -> Subscription {
        cx.subscribe(split, |this, split, _: &ResizablePanelEvent, cx| {
            let [request, response] = split.read(cx).sizes().as_slice() else {
                return;
            };
            let total = f32::from(*request + *response);
            if total <= 0. {
                return;
            }
            let share = f32::from(*request) / total;
            let stored = this.workspace.update(cx, |w, cx| {
                w.set_split_ratio(share, cx);
                w.split_ratio()
            });
            this.applied_ratio = Some(stored);
            cx.notify();
        })
    }

    /// The axis the split shows: the saved orientation, except that side by side gives way to
    /// stacked while the room cannot hold both the URL row at its 16 rem floor and the
    /// response's `response_need`. The saved setting is untouched, so more room brings the
    /// side-by-side layout back.
    fn axis_in(window: &Window, cx: &App, response_need: Pixels) -> Orientation {
        let saved = Self::orientation_in(cx);
        if saved == Orientation::Horizontal && Self::too_narrow_in(window, cx, response_need) {
            Orientation::Vertical
        } else {
            saved
        }
    }

    /// Whether the tab area is too narrow to show this editor side by side, so a side-by-side
    /// choice shows stacked.
    pub fn too_narrow_for_side_by_side(&self, window: &Window, cx: &App) -> bool {
        Self::too_narrow_in(window, cx, self.response_need(window, cx))
    }

    // The request pane keeps what the response's minimum leaves of the split (the tab area less
    // the editor's insets), not a share a drag changes, so no flip under the divider.
    fn too_narrow_in(window: &Window, cx: &App, response_need: Pixels) -> bool {
        let Some(room) = cx.try_global::<TabAreaRoom>().map(|r| r.0) else {
            return false;
        };
        let pane = room - style::resolve(style::PANE_INSET, window) * 2. - response_need;
        pane < Self::url_row_need(window)
    }

    // Side by side the response needs its header's measured width plus its gutter; it is
    // intrinsic, so a drag never changes it and the axis flips only on a resize or zoom.
    fn response_need(&self, window: &Window, cx: &App) -> Pixels {
        self.response
            .read(cx)
            .min_width()
            .unwrap_or_else(|| style::resolve(style::RESPONSE_STRIP_WIDTH, window))
            + style::resolve(style::SPACE_2, window)
    }

    /// The height of the request column's rows above the section body, as last laid out, or
    /// `None` before the column's first layout.
    fn rows_need(column: &ScrollHandle) -> Option<Pixels> {
        let first = column.bounds_for_item(0)?;
        // The section body is the last flowing row; the watch after it is absolute.
        let count = column.children_count();
        let body = column.bounds_for_item(count.checked_sub(2)?)?;
        Some(body.top() - first.top())
    }

    /// A zero-size marker that asks for another frame when the column's rows, laid out this
    /// frame, differ from the `used` height the split's minimum was computed from.
    fn rows_watch(column: &ScrollHandle, used: Option<Pixels>) -> impl IntoElement {
        let column = column.clone();
        canvas(
            move |_, window, _| {
                if Self::rows_need(&column) != used {
                    window.request_animation_frame();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_0()
    }

    /// The request pane width that holds the URL row on one line: the URL floor, the method
    /// slot at its wider custom-field width and its gap, the button group with Save shown,
    /// and the other gaps.
    fn url_row_need(window: &Window) -> Pixels {
        style::resolve(style::URL_FIELD_MIN, window)
            + Self::method_slot(window)
            + style::resolve(style::SPACE_2, window)
            + style::resolve(style::REQUEST_BUTTONS_WIDTH, window)
            + style::resolve(style::URL_ROW_SLACK, window)
    }

    // The method slot's widest state, so opening the custom field never re-wraps the row.
    fn method_slot(window: &Window) -> Pixels {
        style::resolve(style::METHOD_SELECT, window)
            .max(style::resolve(style::CUSTOM_METHOD, window))
    }

    fn orientation_in(cx: &App) -> Orientation {
        cx.try_global::<AppState>()
            .map(|s| s.settings.read(cx).get().response_orientation)
            .unwrap_or_default()
    }

    // Save can show only for edits autosave will not write: autosave never writes a draft,
    // so a draft keeps Save even with autosave on.
    fn save_possible(&self, cx: &App) -> bool {
        let autosave = cx
            .try_global::<AppState>()
            .is_some_and(|s| s.settings.read(cx).get().autosave);
        let draft = self.target(cx).is_some_and(|(_, item)| item.is_draft());
        !autosave || draft
    }

    fn save_shown(&self, cx: &App) -> bool {
        self.save_possible(cx)
            && self.target(cx).is_some_and(|(root, item)| {
                (self.workspace.read(cx).snapshot(&root, cx))
                    .is_some_and(|s| s.is_unsaved(&Target::Request(item)))
            })
    }

    // A clean request keeps Save's slot, invisible, inert and unnamed to screen readers, so
    // the URL field never changes width when an edit makes Save appear. Where Save can never
    // show, there is no slot and no gap.
    fn save_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.save_possible(cx) {
            return None;
        }
        if !self.save_shown(cx) {
            // Ringed like Save itself, so the slot keeps the border Save reserves.
            let ghost = Button::new("save-slot-button")
                .solid_ring(cx)
                .ghost()
                .small()
                .label(crate::commands::label("request.save"))
                .role(None::<Role>)
                .tab_stop(false);
            return div()
                .id("save-slot")
                .test_support()
                .flex_none()
                .mr(style::SPACE_1)
                .invisible()
                .child(ghost)
                .into_any_element()
                .into();
        }
        // Called directly: a dispatched action reaches the editor only while it holds focus.
        let button = Button::new("save-request-button")
            .solid_ring(cx)
            .ghost()
            .small()
            .label(crate::commands::label("request.save"))
            .tooltip_with_action(
                crate::commands::label("request.save"),
                &SaveRequest,
                Some(KEY_CONTEXT),
            )
            .on_click(cx.listener(|this, _, window, cx| this.save(window, cx)));
        // The group's gap is SPACE_1; Save keeps the SPACE_2 it had apart from Send.
        let slot = div()
            .id("save-request")
            .test_support()
            .flex_none()
            .mr(style::SPACE_1);
        Some(slot.child(button).into_any_element())
    }

    // Opens Generate code on this editor's own request, which need not be the active tab.
    fn generate_code_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let button = ui::IconButton::new("generate-code-button")
            .solid_ring(cx)
            .ghost()
            .compact()
            .icon(IconName::CodeXml)
            .accessibility_label(crate::commands::label("request.generate_code"))
            .tooltip_with_action(
                crate::commands::label("request.generate_code"),
                &GenerateCode,
                Some(SHELL_CONTEXT),
            )
            .on_click(cx.listener(|this, _, window, cx| {
                if let Some((root, item)) = this.target(cx) {
                    let workspace = this.workspace.clone();
                    crate::generate_code::open_generate_code(&workspace, &root, item, window, cx);
                }
            }));
        let slot = div().id("generate-code").test_support().flex_none();
        slot.child(button).into_any_element()
    }

    /// The actor's undefined names, less any the live set now resolves: a runtime value set
    /// since the last fetch clears its name at once, while new names wait for the next fetch.
    pub fn undefined_shown(&self) -> Vec<SharedString> {
        let defined = |name: &str| (self.variables.as_ref()).is_some_and(|v| v.get(name).is_some());
        (self.undefined.iter())
            .filter(|name| !defined(name))
            .map(|name| SharedString::from(name.clone()))
            .collect()
    }

    // A mark before Send while the request's own setting turns certificate checks off, since
    // a file an agent wrote can say so unseen; the Preferences default alone shows nothing.
    // A click opens the Settings tab where the choice is made.
    fn unverified_badge(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let view = self.view(cx)?;
        if view.settings.verify_tls != TlsVerify::Off {
            return None;
        }
        let label =
            "Certificate checks are off for this request. Cookies are shared with checked sends.";
        let button = ui::IconButton::new("tls-unverified-button")
            .solid_ring(cx)
            .ghost()
            .xsmall()
            .icon(Icon::new(IconName::LockOpen).small())
            .label("Unverified")
            .text_color(cx.theme().warning)
            .on_click(cx.listener(|this, _, _, cx| this.show(Section::Settings, cx)));
        let badge = div()
            .id("tls-unverified")
            .test_support()
            .flex_none()
            .aria_label(label)
            .tooltip(ui::text_tooltip("tls-unverified-tooltip", label))
            .child(button);
        Some(badge.into_any_element())
    }

    // Send while idle, Cancel while a send is planning or in flight.
    fn send_button(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let model = self.send_model.clone();
        self.carry_focus(window, cx);
        let slot = self.slot_frame();
        if self.send_model.read(cx).is_streaming() {
            // Same slot, same layout: the response is open, so the button stops it and keeps
            // what arrived.
            slot.child(
                // The spinner is drawn over the button's left padding, so the button itself
                // keeps Send's width and left edge. It never takes clicks.
                div()
                    .id("stop")
                    .test_support()
                    .relative()
                    .w_full()
                    .child(
                        Button::new("stop-button")
                            .solid_ring(cx)
                            .w_full()
                            .label("Stop")
                            .tooltip_with_action("Stop", &CancelRequest, Some(RUNNING_KEY_CONTEXT))
                            .on_click(move |_, _, cx| model.update(cx, |m, cx| m.stop(cx))),
                    )
                    .child(
                        h_flex()
                            .id("stop-spinner")
                            .test_support()
                            .absolute()
                            .left(style::SPACE_2)
                            .top_0()
                            .bottom_0()
                            .items_center()
                            .child(Spinner::new().small()),
                    ),
            )
            .into_any_element()
        } else if self.send_model.read(cx).is_sending() {
            // A plain button with the spinner overlaid, not `Button::loading`, so it stays
            // pressable and keeps Send's width.
            slot.child(
                div()
                    .id("cancel")
                    .test_support()
                    .relative()
                    .w_full()
                    .child(
                        Button::new("cancel-button")
                            .solid_ring(cx)
                            .w_full()
                            .label("Cancel")
                            .tooltip_with_action(
                                "Cancel",
                                &CancelRequest,
                                Some(RUNNING_KEY_CONTEXT),
                            )
                            .on_click(move |_, _, cx| model.update(cx, |m, cx| m.cancel(cx))),
                    )
                    .child(
                        h_flex()
                            .id("cancel-spinner")
                            .test_support()
                            .absolute()
                            .left(style::SPACE_2)
                            .top_0()
                            .bottom_0()
                            .items_center()
                            .child(Spinner::new().small()),
                    ),
            )
            .into_any_element()
        } else {
            slot.child(
                div().id("send").test_support().w_full().child(
                    Button::new("send-button")
                        .solid_ring(cx)
                        .primary()
                        .w_full()
                        .label("Send")
                        .tooltip_with_action("Send", &SendRequest, Some(KEY_CONTEXT))
                        // A press leaves focus where it was, so a sign-in this send opens
                        // returns to the slot instead, which keeps the Auth tab where it is.
                        .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                            // Cancel stood here a moment ago, so the second click of a double
                            // click on it must not send again.
                            let state = this.send_model.read(cx).state();
                            if event.click_count() >= 2 && matches!(state, SendState::Cancelled) {
                                return;
                            }
                            let slot = this.slot_focus.downgrade();
                            this.send_from(Some(slot), cx)
                        })),
                ),
            )
            .into_any_element()
        }
    }

    // When the button in the slot changes while it holds the focus, the new button takes the
    // focus: once this frame is drawn, focus the slot and step to its first tab stop, which is the
    // button. Otherwise a keyboard user loses their place.
    fn carry_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        let kind = self.slot_now(cx);
        if self.slot_kind.replace(kind) != kind && self.slot_focus.contains_focused(window, cx) {
            let slot = self.slot_focus.clone();
            window.defer(cx, move |window, cx| {
                window.focus(&slot, cx);
                window.focus_next(cx);
            });
        }
    }

    // A fixed-width slot, so swapping Send for the spinner and Cancel never resizes the URL.
    fn slot_frame(&self) -> ObservedElement<Stateful<Div>> {
        h_flex()
            .id("send-slot")
            .test_support()
            .track_focus(&self.slot_focus)
            .flex_none()
            .w(style::SEND_SLOT_WIDTH)
            .justify_end()
    }

    // Connect while the session is idle or ended, Disconnect while it is live, in Send's slot.
    fn connect_button(
        &self,
        kind: RequestKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (disconnect, connect) = match kind {
            RequestKind::Mcp => ("mcp-disconnect", "mcp-connect"),
            RequestKind::SocketIo => ("sio-disconnect", "sio-connect"),
            _ => ("ws-disconnect", "ws-connect"),
        };
        self.session_slot((disconnect, "Disconnect"), (connect, "Connect"), window, cx)
    }

    // The gRPC send slot: Cancel while the call is live, otherwise Start for a client or bidi
    // method and Send for any other or an unknown kind.
    fn grpc_send(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let streams = matches!(
            self.grpc_slot_kind(cx),
            Some(GrpcMethodType::ClientStreaming | GrpcMethodType::BidiStreaming)
        );
        let start = if streams {
            ("grpc-start", "Start")
        } else {
            ("grpc-send", "Send")
        };
        self.session_slot(("grpc-cancel", "Cancel"), start, window, cx)
    }

    // A session tab's slot holds one button, each an `(id, label)`: `stop` cancels the live
    // session, `start` sends the tab's request like Send.
    fn session_slot(
        &self,
        stop: (&'static str, &'static str),
        start: (&'static str, &'static str),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.carry_focus(window, cx);
        let button = if self.session_shown.0 {
            let (id, label) = stop;
            let mcp = self.kind(cx) == RequestKind::Mcp;
            let button = Button::new(id).solid_ring(cx).label(label);
            // Escape cancels an MCP call in flight, so the tooltip names no key then.
            let button = if mcp && self.mcp_calling {
                button.tooltip(label)
            } else {
                button.tooltip_with_action(label, &CancelRequest, Some(self.key_context_now(cx)))
            };
            // The MCP Disconnect button always disconnects; only Stop and Escape cancel first.
            button.on_click(cx.listener(move |this, _, _, cx| {
                if mcp {
                    this.mcp_model.update(cx, |m, cx| m.disconnect(cx));
                } else {
                    this.cancel_running(cx);
                }
            }))
        } else {
            let (id, label) = start;
            Button::new(id)
                .solid_ring(cx)
                .primary()
                .label(label)
                .tooltip_with_action(label, &SendRequest, Some(KEY_CONTEXT))
                .on_click(cx.listener(|this, _, _, cx| this.send_from(None, cx)))
        };
        self.slot_frame().child(button.w_full()).into_any_element()
    }

    // A live WebSocket, Socket.IO or MCP session marks itself apart, so Escape inside its inputs
    // stays with them; an HTTP send or a gRPC call cancels from anywhere.
    fn key_context_now(&self, cx: &App) -> &'static str {
        let live = self.session_shown.0;
        if live && self.kind(cx) != RequestKind::Grpc {
            LIVE_KEY_CONTEXT
        } else if live || self.send_model.read(cx).is_sending() {
            RUNNING_KEY_CONTEXT
        } else {
            KEY_CONTEXT
        }
    }

    // Which button the send slot holds: 0 Send, 1 Cancel, 2 Stop, 3 Disconnect.
    fn slot_now(&self, cx: &App) -> u8 {
        let send = self.send_model.read(cx);
        if self.session_shown.0 {
            3
        } else if send.is_streaming() {
            2
        } else {
            u8::from(send.is_sending())
        }
    }

    // The banners of the current snapshot: the disk state of the request and the edits a
    // reload held back from it. Nothing is kept here, so an answered banner just goes away.
    fn conflicts(&self, cx: &App) -> Option<(PathBuf, Target, Vec<Banner>, Vec<Edit>)> {
        let (root, item) = self.target(cx)?;
        let workspace = self.workspace.read(cx);
        let view = workspace.request(&root, &item, cx)?;
        let target = Target::Request(item);
        let held = workspace
            .snapshot(&root, cx)
            .and_then(|s| s.stale.get(&target).cloned())
            .unwrap_or_default();
        let banners = banner::banners(view.disk, held.len());
        Some((root, target, banners, held))
    }

    /// The open Compare dialog, if one was opened from the banner.
    pub fn compare(&self) -> Option<Entity<crate::compare_dialog::CompareDialog>> {
        self.compare.clone()
    }

    // Opens the read-only diff of disk against draft; the banner's own answer runs from it.
    fn open_compare(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((root, target, shown, _)) = self.conflicts(cx) else {
            return;
        };
        if !shown.contains(&Banner::ChangedOnDisk) {
            return;
        }
        let this = cx.entity().downgrade();
        let answer: crate::compare_dialog::Answer = std::rc::Rc::new(move |choice, _, cx| {
            let _ = this.update(cx, |e, cx| e.answer(Banner::ChangedOnDisk, choice, cx));
        });
        let workspace = self.workspace.clone();
        self.compare = Some(crate::compare_dialog::open(
            workspace, root, target, answer, window, cx,
        ));
    }

    /// Answers the shown `banner` with `choice`, reading the held edits afresh.
    pub fn answer(&mut self, banner: Banner, choice: Choice, cx: &mut Context<Self>) {
        let Some((root, target, shown, held)) = self.conflicts(cx) else {
            return;
        };
        // A click from a frame drawn before the banner went away answers nothing.
        let kind = std::mem::discriminant(&banner);
        if !shown.iter().any(|b| std::mem::discriminant(b) == kind) {
            return;
        }
        let commands = banner::commands(banner, choice, &target, &held);
        // Save and Overwrite write what this editor holds, so once the write is confirmed they
        // vouch for the typing as a save does; the text is captured now.
        let texts = self.typed_scripts(cx);
        self.workspace.update(cx, |w, cx| {
            for command in commands {
                let wrote = match &command {
                    Command::Save(t) | Command::Overwrite(t) => Some(t.clone()),
                    _ => None,
                };
                let id = w.send(&root, command, cx);
                if wrote.is_some() {
                    w.approve_when_saved(&root, id, wrote, texts.clone());
                }
            }
        });
        self.sync_locks(cx);
    }

    fn banner_rows(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some((_, _, shown, _)) = self.conflicts(cx) else {
            return Vec::new();
        };
        let this = cx.entity();
        shown
            .into_iter()
            .map(|b| {
                let this = this.clone();
                banner::banner_row(
                    b,
                    move |b, choice, window, cx| {
                        this.update(cx, |e, cx| match choice {
                            Choice::Tertiary => e.open_compare(window, cx),
                            _ => e.answer(b, choice, cx),
                        })
                    },
                    cx,
                )
            })
            .collect()
    }

    // One line per note of the last import paste, or its error, with a dismiss button.
    fn paste_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let lines: Vec<Vec<paste_notes::Part>> = match self.pasted.as_ref()? {
            Pasted::Imported(notes) => notes.iter().map(paste_notes::sentence).collect(),
            Pasted::Failed(message) => vec![vec![paste_notes::Part {
                text: format!("Not imported: {message}"),
                code: false,
            }]],
            Pasted::Unsplit(notice) => vec![vec![paste_notes::Part {
                text: notice.clone(),
                code: false,
            }]],
        };
        let code_fill = cx.theme().secondary;
        let line = move |(i, parts): (usize, Vec<paste_notes::Part>)| {
            let label = paste_notes::plain(&parts);
            // Names read as code on a tinted run, never between backticks; the text wraps.
            let style = HighlightStyle {
                background_color: Some(code_fill),
                ..Default::default()
            };
            let mut at = 0;
            let mut code = Vec::new();
            for p in &parts {
                if p.code {
                    code.push((at..at + p.text.len(), style));
                }
                at += p.text.len();
            }
            div()
                .id(("paste-line", i))
                .test_support()
                .aria_label(label.clone())
                .min_w_0()
                .child(StyledText::new(label).with_highlights(code))
        };
        let (fill, border) = (cx.theme().muted, cx.theme().border);
        let dismiss = cx.listener(|this, _, _, cx| this.dismiss_pasted(cx));
        // A box of its own, so the notes read apart from the request rows beneath.
        let banner = h_flex()
            .id("paste-banner")
            .test_support()
            .bg(fill)
            .border_1()
            .border_color(border)
            .rounded(style::RADIUS)
            .p_2()
            .gap_2()
            .w_full()
            .min_w_0()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .children(lines.into_iter().enumerate().map(line)),
            )
            .child(
                Button::new("dismiss-paste-banner")
                    .solid_ring(cx)
                    .label("Dismiss")
                    .on_click(dismiss),
            );
        Some(banner.into_any_element())
    }

    // A WebSocket or Socket.IO request never runs its scripts, so any it holds earns a note
    // under the URL bar whatever section is open; blank code is no script.
    fn ws_scripts_note(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let view = self.view(cx)?;
        let s = &view.scripts;
        let any = [&s.pre_request, &s.post_response, &s.tests]
            .iter()
            .any(|code| !code.trim().is_empty());
        let text = match view.kind {
            RequestKind::Websocket => "Scripts and tests do not run on WebSocket requests.",
            RequestKind::SocketIo => "Scripts and tests do not run on Socket.IO requests.",
            _ => return None,
        };
        if !any {
            return None;
        }
        Some(
            div()
                .id("ws-scripts-note")
                .aria_label(text)
                .test_support()
                .flex_none()
                .w_full()
                .text_size(style::TEXT_SMALL)
                .text_color(cx.theme().muted_foreground)
                .child(text)
                .into_any_element(),
        )
    }

    // A hand-set header the auth writes over when sending is named above the table, so the
    // value shown is never mistaken for the one sent.
    fn headers_notice(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let view = self.view(cx)?;
        let auth = view.auth_header.as_deref()?;
        let own = view
            .headers
            .iter()
            .find(|h| h.enabled && h.name.eq_ignore_ascii_case(auth))?;
        let text = format!(
            "Auth sets its own {} header, so the one here is not sent.",
            own.name
        );
        Some(
            div()
                .id("headers-auth-replaced")
                .aria_label(text.clone())
                .test_support()
                .w_full()
                .mb(style::SPACE_2)
                .text_size(style::TEXT_SMALL)
                .text_color(cx.theme().muted_foreground)
                .child(text)
                .into_any_element(),
        )
    }

    // A hand-set Content-Type wins over the body's own type when sending, so one the body
    // mode cannot go out under is named over Headers and Body, with a fix for either way.
    fn content_type_notice(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let view = self.view(cx)?;
        let conflict = apinata_core::content_type_conflict(&view.headers, &view.body)?;
        let text = format!(
            "The Content-Type header here ({}) is sent instead of the body's {}.",
            conflict.value, conflict.body_type
        );
        let body_type = conflict.body_type;
        let fix = |id: &'static str, label: String, fix: ContentTypeFix, cx: &mut Context<Self>| {
            Button::new(id)
                .solid_ring(cx)
                .ghost()
                .xsmall()
                .label(label)
                .on_click(cx.listener(move |this, _, _, cx| this.fix_content_type(fix, cx)))
        };
        let row = h_flex()
            .id("content-type-conflict")
            .aria_label(text.clone())
            .test_support()
            .gap_2()
            .w_full()
            .min_w_0()
            .mb(style::SPACE_2)
            .text_size(style::TEXT_SMALL)
            .text_color(cx.theme().muted_foreground)
            .child(div().flex_1().min_w_0().child(text))
            .child(fix(
                "content-type-use-body",
                format!("Use {body_type}"),
                ContentTypeFix::Use(body_type),
                cx,
            ))
            .child(fix(
                "content-type-remove",
                "Remove header".to_owned(),
                ContentTypeFix::Remove,
                cx,
            ));
        Some(row.into_any_element())
    }

    // Rewrites or drops every enabled Content-Type row as one undoable headers edit; it waits
    // while a headers edit is in flight, since the view it starts from would be stale.
    fn fix_content_type(&mut self, fix: ContentTypeFix, cx: &mut Context<Self>) {
        if self.busy(Field::Headers, cx) {
            return;
        }
        let Some(view) = self.view(cx) else {
            return;
        };
        let sent = |h: &KeyValue| h.enabled && h.name.eq_ignore_ascii_case("content-type");
        let mut headers = view.headers.clone();
        match fix {
            ContentTypeFix::Use(body_type) => headers
                .iter_mut()
                .filter(|h| sent(h))
                .for_each(|h| h.value = body_type.to_owned()),
            ContentTypeFix::Remove => headers.retain(|h| !sent(h)),
        }
        self.default_headers
            .update(cx, |d, cx| d.set_own(&headers, cx));
        self.inherited_headers
            .update(cx, |d, cx| d.set_own(&headers, cx));
        self.send_edit(Edit::Headers(headers), Some(Section::Headers), cx);
    }

    // A file whose URL query and params block disagree gets one muted line over the table,
    // with a button to settle it for either side; the URL is what a send uses meanwhile.
    fn params_notice(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let names = self.view(cx)?.query_mismatch.clone()?.names;
        let text = format!(
            "URL and table disagree on {}. The URL's query is sent.",
            name_list(&names)
        );
        let keep = |id: &'static str, label: &'static str, edit: Edit, cx: &mut Context<Self>| {
            Button::new(id)
                .solid_ring(cx)
                .ghost()
                .xsmall()
                .label(label)
                .on_click(cx.listener(move |this, _, _, cx| this.keep_query(edit.clone(), cx)))
        };
        let row = h_flex()
            .id("params-mismatch")
            .aria_label(text.clone())
            .test_support()
            .gap_2()
            .w_full()
            .min_w_0()
            .mb(style::SPACE_2)
            .text_size(style::TEXT_SMALL)
            .text_color(cx.theme().muted_foreground)
            .child(div().flex_1().min_w_0().child(text))
            .child(keep("params-keep-url", "Keep URL", Edit::KeepUrlQuery, cx))
            .child(keep(
                "params-keep-table",
                "Keep table",
                Edit::KeepParamsQuery,
                cx,
            ));
        Some(row.into_any_element())
    }

    // Settling rewrites both sides, so it waits while either has an edit in flight. Like a URL
    // edit, it is not an undo step of its own: the history records only table values.
    fn keep_query(&mut self, edit: Edit, cx: &mut Context<Self>) {
        if !self.in_flight(cx) {
            self.send_unrecorded(edit, Some(Section::Params), cx);
        }
    }

    fn section_bar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity();
        // A counted section shows its enabled rows beside the label (nothing for zero);
        // the other sections instead show a muted dot naming what they hold.
        // The strip holds the kind's sections, so clicks, the menu, fades and reveal speak in
        // strip positions; each tab's ids and focus marker stay keyed by its section.
        let kind = self.kind(cx);
        let list = self.sections(cx);
        let selected = self.strip_position(cx);
        let tabs = list.iter().map(|&s| {
            let ix = s as usize;
            let tab = ui::section_tab(
                &SECTION_TAB_IDS,
                ix,
                s.label_for(kind),
                self.section_count(s, cx),
                self.section_mark(s, cx),
                Some(ui::tab_focus_marker(&self.section_markers[ix]).into_any_element()),
            );
            // The kit's tab list owns keyboard focus: one tab stop on the chosen tab, arrows
            // that move focus, and Enter or Space that opens the focused tab as a click does.
            ui::strip_tab(cx).child(tab)
        });
        // The menu shows only while last frame's layout overflowed; the watch redraws once
        // when this frame's layout disagrees.
        let overflows = ui::strip_overflows(&self.section_scroll);
        let editor = this.clone();
        let bar = ui::tab_strip("sections", cx)
            .track_scroll(&self.section_scroll)
            .selected_index(selected)
            .children(tabs)
            .when(overflows, |bar| {
                let labels = list.iter().map(|s| s.label_for(kind).into()).collect();
                bar.suffix(ui::strip_overflow(
                    "section-overflow",
                    labels,
                    selected,
                    move |ix, _, cx| editor.update(cx, |e, cx| e.show_section(ix, cx)),
                    cx,
                ))
            })
            .on_click(move |ix, _, cx| this.update(cx, |e, cx| e.show_section(*ix, cx)));
        div()
            .id("section-strip")
            .test_support()
            .relative()
            .on_scroll(ui::wheel_on_intent(&self.section_scroll))
            .child(bar)
            .children(self.section_fades.render(
                "section-strip",
                &self.section_scroll,
                list.len(),
                cx,
            ))
            .child(ui::overflow_watch(&self.section_scroll, overflows))
            .child(
                self.section_reveal
                    .watch_strip(&self.section_scroll, selected, list.len()),
            )
            .children(
                self.section_focus_reveal.watch_focused(
                    &self.section_scroll,
                    self.focused_section(window, cx)
                        .and_then(|id| list.iter().position(|s| *s as usize == id)),
                ),
            )
    }

    // The editors and the Docs rows scroll inside themselves and know nothing of the section body
    // around them, so a caret or selected row pushed past the body's edge is brought back by
    // scrolling the body.
    // Only an edit or a move arms this, so wheeling the body away afterwards is left alone. The
    // caret is measured from the last paint, so a few renders stay armed to catch the new one.
    fn follow_graphql_caret(&mut self, window: &Window, cx: &App) {
        if self.section != Section::Body {
            return;
        }
        let Some(crate::graphql_section::Caret { drawn, key }) =
            self.graphql.read(cx).caret(window, cx)
        else {
            self.caret_key = None;
            return;
        };
        if self.caret_key != Some(key) {
            self.caret_key = Some(key);
            self.caret_follow = 3;
        }
        if self.caret_follow == 0 {
            return;
        }
        self.caret_follow -= 1;
        // A builder tick keeps the editor's view and so can leave the caret scrolled out of
        // it; a caret the editor hides is not the body's to reveal.
        if drawn.is_some_and(|c| self.scroll_body_to(c)) {
            self.caret_follow = 0;
        }
    }

    // A snippet insert leaves the placeholder where the editor's own scroll put it, which can be
    // below the section body's edge; the body scrolls to it over the next few renders.
    fn follow_snippet_caret(&mut self, window: &mut Window, cx: &App) {
        if self.snippet_follow == 0 {
            return;
        }
        // Leaving the script sections ends the follow, so coming back never jumps the body.
        let view = match self.section {
            Section::Script => self.script_view(cx).clone(),
            _ => {
                self.snippet_follow = 0;
                return;
            }
        };
        self.snippet_follow -= 1;
        let Some(caret) = view.read(cx).caret(cx) else {
            return;
        };
        if self.scroll_body_to(caret) {
            self.snippet_follow = 0;
        } else if self.snippet_follow > 0 {
            window.request_animation_frame();
        }
    }

    // Moves the section body just enough to show `caret`; false when it already is in view.
    fn scroll_body_to(&self, caret: Bounds<Pixels>) -> bool {
        let view = self.body_scroll.bounds();
        let past = caret.bottom() - view.bottom();
        let before = view.top() - caret.top();
        let mut offset = self.body_scroll.offset();
        if past > Pixels::ZERO {
            offset.y -= past;
        } else if before > Pixels::ZERO {
            offset.y += before;
        } else {
            return false;
        }
        self.body_scroll.set_offset(offset);
        true
    }

    /// Puts the caret in the URL input.
    pub fn focus_url(&self, window: &mut Window, cx: &mut App) {
        self.url.update(cx, |i, cx| i.focus(window, cx));
    }

    /// Moves focus to the response body, showing the Body tab first; a no-op before any response.
    pub fn focus_response(&self, window: &mut Window, cx: &mut App) {
        // Before the first send the pane is a bare strip with nothing to focus, so focus stays
        // where it was.
        if self.kind(cx).is_session() || !self.send_model.read(cx).ever_shown() {
            return;
        }
        self.response
            .update(cx, |pane, cx| pane.focus_body(window, cx));
    }

    /// Shows the section `step` places from the current one, wrapping at either end. Every
    /// section of the request's kind is always in the strip, so the cycle is
    /// [`Self::sections`].
    ///
    /// When focus sat inside the section being left, it moves to the section body, which stays
    /// mounted, since the focused control unmounts and key dispatch would lose its path.
    pub fn step_section(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        let inside = self.section_body_focus.contains_focused(window, cx);
        let n = self.sections(cx).len() as isize;
        let at = self.strip_position(cx) as isize;
        let ix = (at + step).rem_euclid(n) as usize;
        self.show_section(ix, cx);
        if inside {
            window.focus(&self.section_body_focus, cx);
        }
    }

    fn show_settings(&mut self, _: &ShowRequestSettings, _: &mut Window, cx: &mut Context<Self>) {
        self.show(Section::Settings, cx);
    }

    /// Shows `section` under the URL bar.
    pub fn show(&mut self, section: Section, cx: &mut Context<Self>) {
        let list = self.sections(cx);
        if let Some(ix) = list.iter().position(|s| *s == section) {
            self.show_section(ix, cx);
        }
    }

    // Shows the section at strip position `ix` of this request's kind.
    fn show_section(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(&section) = self.sections(cx).get(ix) else {
            return;
        };
        if self.section != section {
            self.body_scroll.set_offset(Point::default());
        }
        self.section = section;
        cx.notify();
    }

    // Where the shown section sits in the strip; the first tab when the kind has no such section.
    fn strip_position(&self, cx: &App) -> usize {
        self.sections(cx)
            .iter()
            .position(|s| *s == self.section)
            .unwrap_or(0)
    }

    // Each section sits in a wrapper whose id scopes the ids of its controls; Vars heads its
    // table Pre-request and adds the Post-response block under it.
    fn section_body(&self, cx: &mut Context<Self>) -> AnyElement {
        // MCP, like WebSocket, has no HTTP settings and no post-response variables.
        let session = self.kind(cx).is_session();
        let (id, view): (&'static str, AnyView) = match self.section {
            Section::Params => {
                return div()
                    .id("params")
                    .test_support()
                    .w_full()
                    .children(self.params_notice(cx))
                    .child(self.params.clone())
                    .into_any_element();
            }
            Section::Body => match self.kind(cx) {
                RequestKind::Graphql => ("body", self.graphql.clone().into()),
                _ => ("body", self.body.clone().into()),
            },
            Section::Headers => {
                return div()
                    .id("headers")
                    .test_support()
                    .w_full()
                    .children(self.headers_notice(cx))
                    .children(self.content_type_notice(cx))
                    .child(self.headers.clone())
                    .child(self.inherited_headers.clone())
                    // The default-header switches write an HTTP setting a session file lacks.
                    .when(!session, |d| {
                        d.child(div().mt(style::SPACE_3).child(self.default_headers.clone()))
                    })
                    .into_any_element();
            }
            Section::Auth => ("auth", self.auth.clone().into()),
            Section::Vars => ("vars", self.vars.clone().into()),
            Section::Script => ("script", self.script_view(cx).clone().into()),
            Section::Assertions => ("assertions", self.assertions.clone().into()),
            Section::Docs => ("docs", self.docs.clone().into()),
            Section::Settings if self.kind(cx) == RequestKind::Websocket => {
                ("settings", self.ws_settings.clone().into())
            }
            Section::Settings if self.kind(cx) == RequestKind::SocketIo => {
                ("settings", self.sio_settings.clone().into())
            }
            Section::Settings => ("settings", self.settings.clone().into()),
            Section::Messages if self.kind(cx) == RequestKind::Grpc => {
                ("grpc-messages", self.grpc_messages.clone().into())
            }
            Section::Messages if self.kind(cx) == RequestKind::SocketIo => {
                ("sio-messages", self.sio_messages.clone().into())
            }
            Section::Messages => ("ws-messages", self.ws_messages.clone().into()),
            Section::Tools => ("mcp-tools-section", self.mcp_tools.clone().into()),
            Section::Process => ("mcp-process-section", self.mcp_process.clone().into()),
            Section::Resources => ("mcp-resources-section", self.mcp_resources.clone().into()),
            Section::Prompts => ("mcp-prompts-section", self.mcp_prompts.clone().into()),
            Section::Method => ("grpc-method-section", self.grpc_method.clone().into()),
            Section::Calls => ("mcp-calls-section", self.mcp_calls.clone().into()),
        };
        // Code-editing sections grow into the pane so their editors can fill it.
        let fills = matches!(
            self.section,
            Section::Body
                | Section::Script
                | Section::Docs
                | Section::Messages
                | Section::Tools
                | Section::Prompts
                | Section::Calls
        );
        let notice = (self.section == Section::Body)
            .then(|| self.content_type_notice(cx))
            .flatten();
        let body = div()
            .id(id)
            .test_support()
            .w_full()
            .when(fills, |d| d.flex().flex_col().flex_1())
            .children(notice)
            .child(view);
        // A session request has no response step to set post-response variables from.
        if self.section != Section::Vars || session {
            return body.into_any_element();
        }
        v_flex()
            .gap(style::SPACE_2)
            .w_full()
            .child(
                v_flex()
                    .gap_1()
                    .w_full()
                    .child(vars_heading("pre-request-heading", "Pre-request", cx))
                    .child(body),
            )
            .child(post_response_block(
                &self.post_response,
                self.post_response_hints(cx),
                (
                    "post-response-heading",
                    "post-response-vars",
                    "post-response-hint",
                ),
                cx,
            ))
            .into_any_element()
    }
}

// Whether `s` holds a setting off its default. The timeout's `inherit` and `0` and either
// value of the Authorization toggle are what a new request is written with by one writer or
// the other, so none of them counts as set.
fn custom_settings(s: &RequestSettings) -> bool {
    let d = RequestSettings::new();
    s.encode_url != d.encode_url
        || s.follow_redirects != d.follow_redirects
        || s.max_redirects != d.max_redirects
        || matches!(s.timeout, Timeout::Millis(_))
        || s.verify_tls != d.verify_tls
        || s.http_version != d.http_version
        || s.disable_cookies
}

impl RequestEditor {
    // The MCP method slot: a stdio and an HTTP segment, the shown transport highlighted and
    // read as the selected tab. While the switch is locked the segments ignore clicks, read as
    // disabled, and the slot says why on hover.
    fn transport_switch(&self, cx: &mut Context<Self>) -> AnyElement {
        let shown = self
            .view(cx)
            .and_then(|v| v.mcp.as_ref().map(|m| m.transport));
        let locked = !self.transport_switchable(cx);
        // The pressed look of an on toggle: a neutral step barely shows in some themes. It
        // stays while locked, so a live session still shows which transport it runs on.
        let (on_text, on_fill) = selected_look(cx.theme(), SelectedStyle::Toggle);
        let segment = |id: &'static str, label: &'static str, to: McpTransport| {
            let current = shown == Some(to);
            div()
                .id(id)
                .test_support()
                .role(Role::Tab)
                .aria_label(format!("{label} transport"))
                .aria_selected(current)
                .flex_none()
                .px(style::SPACE_1)
                .rounded(cx.theme().radius)
                .when(current, |d| d.text_color(on_text).bg(on_fill))
                .when(!current, |d| d.text_color(cx.theme().muted_foreground))
                .when(!locked && !current, |d| {
                    d.cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.switch_mcp_transport(to, cx);
                        }))
                })
                .child(label)
                .a11y_disabled(locked)
        };
        div()
            .id("mcp-tag")
            .test_support()
            .w_full()
            .h(style::ROW_HEIGHT)
            .flex()
            .items_center()
            .font_family(cx.theme().mono_font_family.clone())
            .child(segment("mcp-transport-stdio", "stdio", McpTransport::Stdio))
            .child(segment("mcp-transport-http", "HTTP", McpTransport::Http))
            .when(locked, |d| {
                d.tooltip(ui::text_tooltip(
                    "mcp-transport-tip",
                    "Disconnect to change the transport",
                ))
            })
            .into_any_element()
    }
}

// The method slot of a session request: a fixed tag, since it has no method to pick.
fn kind_tag(id: &'static str, label: &'static str, cx: &App) -> AnyElement {
    div()
        .id(id)
        .test_support()
        .w_full()
        .h(style::ROW_HEIGHT)
        .flex()
        .items_center()
        .px(style::SPACE_2)
        .font_family(cx.theme().mono_font_family.clone())
        .text_color(ui::method_class(label).color(cx))
        .child(label)
        .into_any_element()
}

const SECTION_TAB_IDS: ui::SectionTabIds = ui::SectionTabIds {
    tab: "section-tab",
    label: "section",
    count: "section-count",
    mark: "section-mode",
    tooltip: "section-mode-tooltip",
};

// What the undefined-variable badge says, aloud and in its tooltip.
fn undefined_label(names: &[SharedString]) -> String {
    let list = names.join(", ");
    if names.len() == 1 {
        format!("Undefined variable: {list}")
    } else {
        format!("Undefined variables: {list}")
    }
}

// A small warning mark before Send with the count of names a send would refuse; its tooltip
// names them, and a click opens the Variables tab where they can be defined. Nothing shows
// while every name resolves.
fn undefined_badge(names: &[SharedString], cx: &App) -> Option<AnyElement> {
    if names.is_empty() {
        return None;
    }
    let label = undefined_label(names);
    // The container carries the spoken label and the tooltip; the button inside is the
    // keyboard stop, so Tab reaches it and Enter opens the Variables tab as a click does.
    let button = ui::IconButton::new("undefined-variables-button")
        .solid_ring(cx)
        .ghost()
        .xsmall()
        .icon(Icon::new(IconName::CircleAlert).small())
        .label(names.len().to_string())
        .text_color(cx.theme().warning)
        .on_click(|_, window, cx| {
            window.dispatch_action(Box::new(crate::shell::OpenVariablesOverview), cx)
        });
    let badge = div()
        .id("undefined-variables")
        .test_support()
        .flex_none()
        .aria_label(label.clone())
        .tooltip(ui::text_tooltip("undefined-variables-tooltip", label))
        .child(button);
    Some(badge.into_any_element())
}

/// The words of the toast shown when a live MCP session holds back an undo or redo.
fn held_text(undo: bool) -> &'static str {
    if undo {
        "Disconnect to undo changes to this request."
    } else {
        "Disconnect to redo changes to this request."
    }
}

// A repeat press replaces the toast rather than stacking another. The labelled marker lets
// tests find the toast and read its reason by id.
fn held_toast(undo: bool) -> crate::ui::Notice {
    struct HeldUndo;
    let text = held_text(undo);
    ui::info_toast(text).id::<HeldUndo>().content(move |_, _| {
        div()
            .id("undo-held")
            .aria_label(text)
            .test_support()
            .into_any_element()
    })
}

#[cfg(test)]
mod inherited_tests {
    use super::{Arc, EnvVariable, EnvView, VarValue, local_chain};
    use crate::snapshot::DiskState;

    fn env(name: &str, extends: Option<&str>) -> Arc<EnvView> {
        Arc::new(EnvView {
            name: name.into(),
            variables: vec![EnvVariable::new("k", VarValue::Text("v".into()))],
            color: None,
            extends: extends.map(Into::into),
            refused_parents: Vec::new(),
            inherited: Vec::new(),
            inherited_warning: None,
            dirty: false,
            disk: DiskState::Present,
            reloaded: 0,
        })
    }

    // The chain shares the snapshot's environments, so a notify copies no variable list.
    #[test]
    fn the_local_chain_shares_the_snapshots_environments() {
        let envs = vec![env("a", Some("b")), env("b", None)];
        let first = local_chain(&envs, Some("a".into()));
        let second = local_chain(&envs, Some("a".into()));
        assert_eq!(first.len(), 2);
        for (chain, source) in [(&first, &envs), (&second, &envs)] {
            for (link, env) in chain.iter().zip(source) {
                assert!(Arc::ptr_eq(link.1.as_ref().unwrap(), env));
            }
        }
    }

    #[test]
    fn a_cycle_and_a_missing_name_end_the_chain() {
        let envs = vec![env("a", Some("b")), env("b", Some("a"))];
        assert_eq!(local_chain(&envs, Some("a".into())).len(), 2);
        let missing = local_chain(&envs, Some("zzz".into()));
        assert!(missing.len() == 1 && missing[0].1.is_none());
    }
}
