//! The messages a `CollectionModel` sends its actor, and the notices the actor reports back.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use apinata_core::import::{
    ImportBundle, ImportReport, ImportedEnvironment, ImportedRequest, UpdateSummary,
};
use apinata_core::team::ConflictCopies;
use apinata_core::{
    Assertion, AuthSpec, BlockedBy, BodySpec, ClientCertificate, CollectionProxy, DropTarget,
    EnvVariable, GlobalEnvironments, GrpcMethodType, ItemPath, KeyValue, Param, PlanOptions,
    PostResponseVar, ProtobufConfig, RequestKind, RequestSettings, RestoreBlocker, RunPlan,
    ScriptPhase, TreeError, VarContext, Variable, VariableSet,
};

/// The document a command addresses.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Target {
    /// A request or opaque file.
    Request(ItemPath),
    /// A folder's `folder.yml`.
    Folder(ItemPath),
    /// The collection's `opencollection.yml`.
    Collection,
    /// An environment file, by name.
    Environment(String),
}

/// An editable field; the unit of in-flight tracking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[allow(missing_docs)]
pub enum Field {
    Name,
    Method,
    UrlParams,
    Headers,
    Body,
    Auth,
    Vars,
    PostResponseVars,
    Assertions,
    Settings,
    /// The default headers a request omits, a settings key of its own.
    OmitHeaders,
    Docs,
    /// One field per script phase, so an edit of one editor never coalesces with another's.
    ScriptPreRequest,
    ScriptPostResponse,
    ScriptTests,
    ScriptBeforeConnect,
    ScriptAfterClose,
    ScriptBeforeCallStart,
    ScriptAfterCallEnd,
    Tags,
    Variables,
    Color,
    Extends,
    /// The collection's proxy and client certificates.
    Network,
    /// The collection's request presets.
    Presets,
    /// A WebSocket request's timeout and keep-alive interval.
    WsSettings,
    /// A WebSocket request's saved messages, as one list.
    WsMessages,
    /// A Socket.IO request's namespace.
    SioNamespace,
    /// A Socket.IO request's Engine.IO path.
    SioPath,
    /// A Socket.IO request's connect auth payload.
    SioConnectAuth,
    /// A Socket.IO request's timeout and keep-alive interval.
    SioSettings,
    /// A Socket.IO request's saved events, as one list.
    SioMessages,
    /// A stdio MCP request's command.
    McpCommand,
    /// A stdio MCP request's arguments.
    McpArgs,
    /// A stdio MCP request's working directory.
    McpCwd,
    /// A stdio MCP request's environment.
    McpEnv,
    /// A gRPC request's method path and type, written together.
    GrpcMethod,
    /// A gRPC request's proto file.
    GrpcProtoPath,
    /// A gRPC request's saved messages, as one list.
    GrpcMessages,
    /// The collection's proto files and import paths.
    Protobuf,
    /// The collection's contract checks: the switch and the description's source.
    Contract,
    /// An MCP request's transport.
    McpTransport,
    /// An MCP request's saved calls, as one list.
    McpCalls,
}

/// A new value for one field of a target.
#[derive(Clone, Debug)]
#[allow(missing_docs)]
#[expect(
    clippy::large_enum_variant,
    reason = "an edit is sent once per change; an oauth2 auth is carried unboxed"
)]
pub enum Edit {
    Name(String),
    Method(String),
    Url(String),
    Params(Vec<Param>),
    /// Settle a URL and params block that disagree by filling the table from the URL.
    KeepUrlQuery,
    /// Settle a URL and params block that disagree by rebuilding the URL query from the table.
    KeepParamsQuery,
    Headers(Vec<KeyValue>),
    Body(BodySpec),
    Auth(AuthSpec),
    Vars(Vec<Variable>),
    PostResponseVars(Vec<PostResponseVar>),
    Assertions(Vec<Assertion>),
    Settings(RequestSettings),
    /// The names of the default headers the request omits; empty omits none.
    OmitHeaders(Vec<String>),
    Docs(String),
    /// A script phase's code; blank removes it.
    Script(ScriptPhase, String),
    Tags(Vec<String>),
    /// A WebSocket request's settings.
    WsSettings(apinata_core::WsSettings),
    /// A WebSocket request's whole message list, so undo restores it as one value.
    WsMessages(Vec<apinata_core::WsMessage>),
    /// A Socket.IO request's namespace.
    SioNamespace(String),
    /// A Socket.IO request's Engine.IO path.
    SioPath(String),
    /// A Socket.IO request's connect auth payload; `None` removes it.
    SioConnectAuth(Option<String>),
    /// A Socket.IO request's settings.
    SioSettings(apinata_core::SioSettings),
    /// A Socket.IO request's whole event list, so undo restores it as one value.
    SioMessages(Vec<apinata_core::SioMessage>),
    /// A stdio MCP request's command.
    McpCommand(String),
    /// A stdio MCP request's whole argument list.
    McpArgs(Vec<String>),
    /// A stdio MCP request's command and whole argument list written together, so a pasted
    /// command line is one write and one undo step.
    McpLaunchLine {
        command: String,
        args: Vec<String>,
    },
    /// A stdio MCP request's working directory; `None` removes it.
    McpCwd(Option<String>),
    /// A stdio MCP request's whole environment table.
    McpEnv(Vec<KeyValue>),
    /// Set a gRPC request's method path and its type in one edit.
    GrpcMethod {
        path: String,
        kind: Option<GrpcMethodType>,
    },
    /// Set or clear a gRPC request's proto file.
    GrpcProtoPath(Option<String>),
    /// A gRPC request's whole message list, so undo restores it as one value.
    GrpcMessages(Vec<apinata_core::GrpcMessage>),
    /// An MCP request's transport; the other transport's fields stay in the file.
    McpTransport(apinata_core::McpTransport),
    /// An MCP request's whole saved-call list, so undo restores it as one value.
    McpCalls(Vec<apinata_core::McpCall>),
    Variables(Vec<EnvVariable>),
    Color(Option<String>),
    Extends(Option<String>),
    /// The collection's proxy; a new literal password moves to `.env`.
    Proxy(CollectionProxy),
    /// The collection's client certificates; a new literal passphrase moves to `.env`.
    ClientCertificates(Vec<ClientCertificate>),
    /// The collection's host overrides.
    HostOverrides(Vec<apinata_core::HostOverride>),
    /// The collection's request type and URL presets for new requests.
    Presets(apinata_core::CollectionPresets),
    /// The collection's proto files and import paths.
    Protobuf(apinata_core::ProtobufConfig),
    /// The collection's contract checks: the switch and the description's source.
    Contract(apinata_core::contract::ContractSetting),
    /// Move one literal network secret of the collection file to `.env`.
    MoveNetworkSecret(NetworkSlot),
    /// Move the target's literal OAuth 2.0 client secret and password to `.env`.
    MoveAuthSecrets,
    /// Move one literal credential of the target's auth to a secret: the auth as the draft
    /// holds it, with [`MOVE_SLOT`] in place of the field to move. The value goes to a secret
    /// variable of the environment, or to `.env` when no environment can hold it, once the
    /// target is saved. With `pinned` (a redo) it goes under exactly that reference, or not
    /// at all; without, the actor picks a name and reports it as [`NoticeKind::MovedToSecret`].
    MoveToSecret {
        slotted: Box<AuthSpec>,
        pinned: Option<SecretRef>,
    },
    /// Undo a move to a secret not yet saved: the auth goes back to `auth`, which holds the
    /// literal, and the value held for `reference` is dropped. Refused once that move was saved.
    ReturnFromSecret {
        auth: Box<AuthSpec>,
        reference: SecretRef,
    },
}

/// The secret a moved auth credential is referred to by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecretRef {
    /// A secret variable of the environment `env`, which keeps secrets.
    Environment {
        /// The environment the value is held for.
        env: String,
        /// The variable's name.
        name: String,
    },
    /// A `.env` key.
    Dotenv(String),
}

impl SecretRef {
    /// The text the auth field holds to refer to this secret.
    pub fn template(&self) -> String {
        match self {
            SecretRef::Environment { name, .. } => format!("{{{{{name}}}}}"),
            SecretRef::Dotenv(name) => format!("{{{{process.env.{name}}}}}"),
        }
    }
}

/// One secret field of the collection's network settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkSlot {
    /// The custom proxy's password.
    ProxyPassword,
    /// The passphrase of the client certificate in this row.
    Passphrase(usize),
}

/// Where a held imported secret goes when its request is saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldSecret {
    /// The `source` of the import note about the secret, such as `curl auth.password`.
    pub source: String,
    /// The secret variable the request refers to.
    pub name: String,
    /// The environment that will keep it, or why none will.
    pub environment: Result<String, String>,
}

/// Marks the auth field a [`Edit::MoveToSecret`] moves; never written to a file.
pub const MOVE_SLOT: &str = "{{\u{1}move to a secret}}";

impl Edit {
    /// The field this edit writes; the URL and its params share [`Field::UrlParams`], since
    /// each rewrites the other.
    pub fn field(&self) -> Field {
        match self {
            Edit::Name(_) => Field::Name,
            Edit::Method(_) => Field::Method,
            Edit::Url(_) | Edit::Params(_) | Edit::KeepUrlQuery | Edit::KeepParamsQuery => {
                Field::UrlParams
            }
            Edit::Headers(_) => Field::Headers,
            Edit::Body(_) => Field::Body,
            Edit::Auth(_)
            | Edit::MoveAuthSecrets
            | Edit::MoveToSecret { .. }
            | Edit::ReturnFromSecret { .. } => Field::Auth,
            Edit::Vars(_) => Field::Vars,
            Edit::PostResponseVars(_) => Field::PostResponseVars,
            Edit::Assertions(_) => Field::Assertions,
            Edit::Settings(_) => Field::Settings,
            Edit::OmitHeaders(_) => Field::OmitHeaders,
            Edit::Docs(_) => Field::Docs,
            Edit::Script(ScriptPhase::PreRequest, _) => Field::ScriptPreRequest,
            Edit::Script(ScriptPhase::PostResponse, _) => Field::ScriptPostResponse,
            Edit::Script(ScriptPhase::BeforeConnect, _) => Field::ScriptBeforeConnect,
            Edit::Script(ScriptPhase::AfterClose, _) => Field::ScriptAfterClose,
            Edit::Script(ScriptPhase::BeforeCallStart, _) => Field::ScriptBeforeCallStart,
            Edit::Script(ScriptPhase::AfterCallEnd, _) => Field::ScriptAfterCallEnd,
            Edit::Script(..) => Field::ScriptTests,
            Edit::Tags(_) => Field::Tags,
            Edit::WsSettings(_) => Field::WsSettings,
            Edit::WsMessages(_) => Field::WsMessages,
            Edit::SioNamespace(_) => Field::SioNamespace,
            Edit::SioPath(_) => Field::SioPath,
            Edit::SioConnectAuth(_) => Field::SioConnectAuth,
            Edit::SioSettings(_) => Field::SioSettings,
            Edit::SioMessages(_) => Field::SioMessages,
            Edit::McpCommand(_) | Edit::McpLaunchLine { .. } => Field::McpCommand,
            Edit::McpArgs(_) => Field::McpArgs,
            Edit::McpCwd(_) => Field::McpCwd,
            Edit::McpEnv(_) => Field::McpEnv,
            Edit::GrpcMethod { .. } => Field::GrpcMethod,
            Edit::GrpcProtoPath(_) => Field::GrpcProtoPath,
            Edit::GrpcMessages(_) => Field::GrpcMessages,
            Edit::McpTransport(_) => Field::McpTransport,
            Edit::McpCalls(_) => Field::McpCalls,
            Edit::Variables(_) => Field::Variables,
            Edit::Color(_) => Field::Color,
            Edit::Extends(_) => Field::Extends,
            Edit::Presets(_) => Field::Presets,
            Edit::Protobuf(_) => Field::Protobuf,
            Edit::Contract(_) => Field::Contract,
            Edit::Proxy(_)
            | Edit::ClientCertificates(_)
            | Edit::HostOverrides(_)
            | Edit::MoveNetworkSecret(_) => Field::Network,
        }
    }
}

/// A change to the collection's tree of folders and requests.
#[allow(missing_docs)]
pub enum TreeOp {
    CreateRequest {
        parent: ItemPath,
        name: String,
    },
    CreateFolder {
        parent: ItemPath,
        name: String,
    },
    Clone {
        item: ItemPath,
        name: String,
    },
    Rename {
        item: ItemPath,
        name: String,
        rename_file: bool,
    },
    /// Set the collection's display name; its directory keeps its name. Answers nothing.
    RenameCollection {
        name: String,
    },
    Delete {
        item: ItemPath,
    },
    /// Delete the folder `item` only while nothing but its `folder.yml` is in it; answers
    /// `Deleted`, or `Failed` with the folder kept.
    DeleteEmptyFolder {
        item: ItemPath,
    },
    /// Delete `item` without the trash, after the user said yes to exactly that. `folder` is the
    /// kind they were shown; answers `Deleted`, or `Failed` when it changed since.
    DeleteForGood {
        item: ItemPath,
        folder: bool,
    },
    /// Remove `item`, the original of a cut, only as far as its copy holds it; answers
    /// `Deleted`, `Failed` with the original whole, or `PartlyDeleted`.
    RemoveCopied {
        item: ItemPath,
        receipt: apinata_core::CopyReceipt,
    },
    /// Delete `item` into the platform trash; answers `Trashed` with a ticket that `Restore`
    /// takes until `ForgetTrash` drops it.
    Trash {
        item: ItemPath,
    },
    /// Undo the `Trash` that answered `ticket`; answers `Restored`, a failure that says why,
    /// or nothing when the ticket is unknown or forgotten.
    Restore {
        ticket: u64,
    },
    /// Drop `ticket`, so a later `Restore` of it does nothing. The item stays in the trash.
    ForgetTrash {
        ticket: u64,
    },
    Move {
        item: ItemPath,
        to: DropTarget,
    },
    /// Put `item` back at the exact path `to`, with the names and seqs recorded just before
    /// the command `before` ran; answers `Moved`, nothing when it stays put, or `Failed`.
    Place {
        item: ItemPath,
        to: ItemPath,
        before: u64,
    },
    /// Drop the records of names and seqs the commands `commands` took; answers nothing.
    ForgetRecords {
        commands: Vec<u64>,
    },
    /// Renumber the items of `folder` by name; answers with no notice, or `Failed`.
    SortByName {
        folder: ItemPath,
    },
    /// Start an unsaved request of `kind` in the folder `parent`; answers `Created` with its path.
    CreateDraft {
        parent: ItemPath,
        kind: RequestKind,
    },
    /// Start an unsaved request in `parent` with the kind and URL the collection's presets
    /// name; answers `Created` with its path.
    CreateDraftFromPresets {
        parent: ItemPath,
    },
    /// Start an unsaved copy of the request `item` in its folder; answers `Created` with its path.
    CreateDraftCopy {
        item: ItemPath,
    },
    /// Start a draft in `parent` holding `snapshot`, unsaved until saved when `unsaved`;
    /// answers `Created` with its path.
    CreateDraftFrom {
        parent: ItemPath,
        snapshot: apinata_core::DraftSnapshot,
        unsaved: bool,
    },
    /// Write a draft as the request `name` in `parent`; answers `Moved` to the new file.
    SaveDraft {
        draft: ItemPath,
        parent: ItemPath,
        name: String,
    },
    /// Write `snapshot` as the request `name` in `parent`; answers `Created` with the new path.
    SaveSnapshot {
        parent: ItemPath,
        name: String,
        snapshot: apinata_core::DraftSnapshot,
    },
    /// Drop a draft and its edits; answers nothing.
    DiscardDraft {
        draft: ItemPath,
    },
    /// Write a copy of `source`, taken from any open collection, into the folder `target`;
    /// answers `Created` with the new path.
    Paste {
        target: ItemPath,
        source: apinata_core::PasteSource,
    },
    /// Save `response` as a new example of the request `item`; answers `ExampleAdded`.
    AddExample {
        item: ItemPath,
        name: String,
        description: String,
        response: apinata_core::ExampleResponse,
    },
    /// Rename the request's example `index`; answers nothing.
    RenameExample {
        item: ItemPath,
        index: usize,
        name: String,
    },
    /// Delete the request's example `index`; answers `ExampleDeleted`.
    DeleteExample {
        item: ItemPath,
        index: usize,
    },
}

/// A change to the set of environments or a variable's secret flag.
#[allow(missing_docs)]
pub enum EnvOp {
    Create {
        name: String,
    },
    Rename {
        from: String,
        to: String,
    },
    /// Copy `from` to a new environment; answers `EnvironmentCreated`.
    Duplicate {
        from: String,
    },
    Delete {
        name: String,
    },
    SetSecret {
        env: String,
        var: String,
        secret: bool,
    },
    /// Store a secret variable's value; the value never reaches a file or a snapshot.
    SetSecretValue {
        /// The environment holding the variable.
        env: String,
        /// The secret variable.
        var: String,
        /// The value to store.
        value: String,
    },
}

/// A run plan for one item with the variable context to resolve it in.
pub struct Planned {
    /// The requests to run.
    pub plan: RunPlan,
    /// The variables for the selected environment.
    pub context: VarContext,
}

/// A WebSocket request as the tab holds it now, with the context its variables resolve in.
pub struct WsPrepared {
    /// The request's current draft.
    pub file: apinata_core::RequestFile,
    /// The variables for the selected environment.
    pub context: VarContext,
}

/// An MCP request as the tab holds it now, with the context its variables resolve in.
pub struct McpPrepared {
    /// The request's current draft.
    pub file: apinata_core::RequestFile,
    /// The variables for the selected environment.
    pub context: VarContext,
}

/// A gRPC request as the tab holds it now, with its variable context and the collection's
/// protobuf settings.
pub struct GrpcPrepared {
    /// The request's current draft.
    pub file: apinata_core::RequestFile,
    /// The variables for the selected environment.
    pub context: VarContext,
    /// The collection's proto files and import paths.
    pub protobuf: ProtobufConfig,
}

/// What a mock server serves: the saved collection and the context its URLs resolve in.
pub struct MockSource {
    /// The collection as saved on disk.
    pub collection: apinata_core::Collection,
    /// The variables for the selected environment.
    pub context: VarContext,
}

/// Why a `Plan` command produced no plan.
#[derive(Debug)]
pub enum PlanError {
    /// No item at this path.
    NotFound(ItemPath),
    /// Selecting the requests failed.
    Select(String),
    /// Building the variable context failed.
    Context(String),
}

/// What a `Command::Network` does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkOp {
    /// Record the saved settings, as the selected environment resolves them, as seen.
    Acknowledge,
    /// Move an unreadable record aside so a new one starts.
    Reset,
    /// Look again, after something else changed the record.
    Recheck,
}

/// Where a list of fileless groups, or why it failed, goes.
pub type FilelessReply =
    async_channel::Sender<Result<Vec<crate::orphan_section::FilelessGroup>, String>>;

/// One instruction to the collection actor.
#[expect(
    clippy::large_enum_variant,
    reason = "an import is sent once per paste or drop; an imported request is carried unboxed"
)]
pub enum Command {
    /// Act on the collection's record of acknowledged network settings.
    Network(NetworkOp),
    /// Set one field of a target.
    Edit {
        /// The document to edit.
        target: Target,
        /// The new value.
        edit: Edit,
    },
    /// Write a target to disk.
    Save(Target),
    /// Drop a target's draft for what the disk holds.
    Revert(Target),
    /// Write a target over a conflicting file.
    Overwrite(Target),
    /// Forget the edits held back as stale for a target.
    DiscardStale(Target),
    /// Open the team conflict copy at `rel` in `copies` as the unsaved edits of the request
    /// `item`, and delete the copy once that request is settled.
    AdoptCopy {
        /// The request the copy belongs to.
        item: ItemPath,
        /// The store the copy lives in.
        copies: ConflictCopies,
        /// The copy's path inside the store.
        rel: String,
        /// Told once: true when the copy became the request's draft, false when it could not
        /// be read or adopted.
        reply: async_channel::Sender<bool>,
    },
    /// Change the tree.
    Tree(TreeOp),
    /// Change the environments.
    Env(EnvOp),
    /// Reload these files or directories from disk.
    Reload(Vec<PathBuf>),
    /// Reload the whole collection from disk.
    ReloadAll,
    /// Choose the active environment, or none.
    SelectEnvironment(Option<String>),
    /// Choose the global environment every context of this collection is built with, or none.
    SetGlobalEnvironment(Option<(Arc<GlobalEnvironments>, String)>),
    /// Build a run plan for an item and send it on `reply`.
    Plan {
        /// The request or folder to plan.
        item: ItemPath,
        /// Where the result goes.
        reply: async_channel::Sender<Result<Planned, PlanError>>,
    },
    /// Hand a WebSocket tab its current draft and variable context. Refused with "no request
    /// at <item>" when absent, "<item> is not a WebSocket request" for another kind, or the
    /// context failure's text.
    WsPrepare {
        /// The WebSocket request.
        item: ItemPath,
        /// Where the result goes.
        reply: async_channel::Sender<Result<WsPrepared, String>>,
    },
    /// Hand a Socket.IO tab its current draft and variable context. Refused with "no request
    /// at <item>" when absent, "<item> is not a Socket.IO request" for another kind, or the
    /// context failure's text.
    SioPrepare {
        /// The Socket.IO request.
        item: ItemPath,
        /// Where the result goes.
        reply: async_channel::Sender<Result<WsPrepared, String>>,
    },
    /// Hand an MCP tab its current draft and variable context. Refused with "no request at
    /// <item>" when absent, "<item> is not an MCP request" for another kind, or the context
    /// failure's text.
    McpPrepare {
        /// The MCP request.
        item: ItemPath,
        /// Where the result goes.
        reply: async_channel::Sender<Result<McpPrepared, String>>,
    },
    /// Hand a gRPC tab its current draft, variable context and the collection's protobuf
    /// settings. Refused with "no request at <item>" when absent, "<item> is not a gRPC
    /// request" for another kind, or the context failure's text.
    GrpcPrepare {
        /// The gRPC request.
        item: ItemPath,
        /// Where the result goes.
        reply: async_channel::Sender<Result<GrpcPrepared, String>>,
    },
    /// Like `Plan`, but from a fresh open of the saved files, so open drafts never run.
    PlanSaved {
        /// The request or folder to plan.
        item: ItemPath,
        /// What the plan keeps: the runner keeps gRPC items, a load run skips them as a load test.
        options: PlanOptions,
        /// Where the result goes.
        reply: async_channel::Sender<Result<Planned, PlanError>>,
    },
    /// Like `PlanSaved`, for a set of items. Stale or non-runnable ones are skipped by core.
    PlanSavedItems {
        /// The items to plan.
        items: Vec<ItemPath>,
        /// As for `PlanSaved`.
        options: PlanOptions,
        /// Where the result goes.
        reply: async_channel::Sender<Result<Planned, PlanError>>,
    },
    /// Read the bytes of the file at `item`, inside the collection only; they, or why the
    /// read failed, go on `reply`. Changes nothing.
    ReadRaw {
        /// The file, which may be one that failed to load.
        item: ItemPath,
        /// Where the bytes, or why they could not be read, go.
        reply: async_channel::Sender<Result<Vec<u8>, String>>,
    },
    /// Work out what converting `item` to `kind` would drop, changing nothing; the preview,
    /// or why the conversion would be refused, goes on `reply`.
    ConvertPreview {
        /// The request to convert.
        item: ItemPath,
        /// The kind it would become.
        kind: RequestKind,
        /// Where the preview, or why the conversion would be refused, goes.
        reply: async_channel::Sender<Result<apinata_core::ConversionPreview, String>>,
    },
    /// Rewrite the saved request `item` as a request of `kind`, provided it still drops what
    /// `expected` said; the conversion, or why it was refused, goes on `reply`.
    ConvertKind {
        /// The request to convert.
        item: ItemPath,
        /// The kind it becomes.
        kind: RequestKind,
        /// The preview the user confirmed.
        expected: apinata_core::ConversionPreview,
        /// Where the conversion, or why it was refused, goes.
        reply: async_channel::Sender<Result<apinata_core::KindConversion, String>>,
    },
    /// Put back the file `conversion` rewrote, unless `item` changed since; why not goes on
    /// `reply`.
    UndoConvert {
        /// The converted request.
        item: ItemPath,
        /// The conversion to undo.
        conversion: apinata_core::KindConversion,
        /// Where why it could not be undone, if so, goes.
        reply: async_channel::Sender<Result<(), String>>,
    },
    /// Take the saved content of each of `items` (see `Collection::paste_source`) and send it,
    /// item by item, on `reply`. Changes nothing.
    CopyOut {
        /// The requests and folders to copy.
        items: Vec<ItemPath>,
        /// Where the copies, or why one failed, go.
        reply: async_channel::Sender<Vec<(ItemPath, Result<apinata_core::PasteSource, String>)>>,
    },
    /// Send every variable a request can see, with scope and value, on `reply`.
    Variables {
        /// The request.
        item: ItemPath,
        /// Where the result goes.
        reply: async_channel::Sender<Result<VariableSet, PlanError>>,
    },
    /// Send the names a send of a request would refuse as undefined
    /// (`apinata_core::undefined_variables`) on `reply`.
    UndefinedVariables {
        /// The request.
        item: ItemPath,
        /// Where the names, sorted, go.
        reply: async_channel::Sender<Result<Vec<String>, PlanError>>,
    },
    /// Send every secret value the collection's variable context holds
    /// (`VarContext::secret_values`) on `reply`, or why the context cannot be built.
    SecretValues {
        /// Where the values, or the context error's text, go.
        reply: async_channel::Sender<Result<Vec<String>, String>>,
    },
    /// Open the saved files afresh with a variable context for them and send both on `reply`,
    /// for the mock server to build its routes from; the actor's drafts stay out.
    MockSource {
        /// Where the collection and context, or why they could not be built, go.
        reply: async_channel::Sender<Result<MockSource, String>>,
    },
    /// Search the collection's request text for `query` and send the hits on `reply`, or the
    /// text of why the query cannot run (a regular expression that is invalid or needs too
    /// much work). The search reads only the request files held in memory, never variables or
    /// secrets.
    Search {
        /// The text to find.
        query: String,
        /// Case and regular expression switches.
        options: apinata_core::SearchOptions,
        /// Where the hits, or the error's text, go.
        reply: async_channel::Sender<Result<apinata_core::SearchResults, String>>,
    },
    /// Replace `query` with `replacement` in the collection's saved request files, within
    /// `scope`, and send the report on `reply`, or the text of why the query cannot run.
    /// Requests holding unsaved edits are skipped by the core and named in the report.
    Replace {
        /// The text to find.
        query: String,
        /// What to put in its place.
        replacement: String,
        /// Case and regular expression switches.
        options: apinata_core::SearchOptions,
        /// Every match, or the one hit.
        scope: apinata_core::ReplaceScope,
        /// Where the report, or the error's text, goes.
        reply: async_channel::Sender<Result<apinata_core::ReplaceReport, String>>,
    },
    /// Read a secret variable's stored value and send it on `reply` only, never in a notice.
    RevealSecret {
        /// The environment holding the variable.
        env: String,
        /// The secret variable.
        var: String,
        /// Where the stored value, or why there is none to read, goes.
        reply: async_channel::Sender<Result<Option<String>, String>>,
    },
    /// Read the value stored under a variable's name, whether the variable is secret, plain or
    /// not yet in the file, and send it on `reply` only. It tells the lock what a change loses.
    StoredSecret {
        /// The environment.
        env: String,
        /// The variable's name.
        var: String,
        /// Where the stored value, or why it could not be read, goes.
        reply: async_channel::Sender<Result<Option<String>, String>>,
    },
    /// List the orphaned secrets of an environment on `reply` only, and with `fileless` the
    /// stored secrets of environments with no file, from the same one look at the store.
    OrphanedSecrets {
        /// The environment.
        env: String,
        /// Where the names, or why they could not be listed, go.
        reply: async_channel::Sender<Result<Vec<String>, String>>,
        /// Where the fileless groups, or why they could not be listed, go.
        fileless: Option<FilelessReply>,
    },
    /// List the stored secrets of environments with no file on `reply` only.
    FilelessSecrets {
        /// Where the groups, or why they could not be listed, go.
        reply: FilelessReply,
    },
    /// Remove named stored secrets of an environment with no file, each named by a person's
    /// confirmed action. Refused if the environment has a file again.
    RemoveFilelessSecrets {
        /// The environment.
        env: String,
        /// The variables to remove.
        names: Vec<String>,
        /// Each warning's text, or why nothing was removed.
        reply: async_channel::Sender<Result<Vec<String>, String>>,
    },
    /// Remove named orphans of an environment, each named by a person's confirmed action.
    RemoveOrphanedSecrets {
        /// The environment.
        env: String,
        /// The orphans to remove.
        names: Vec<String>,
        /// Each warning's text, or why nothing was removed.
        reply: async_channel::Sender<Result<Vec<String>, String>>,
    },
    /// Find the stored secrets a pulled `range` left behind under renamed environments or
    /// variables, and send the rows, or why the scan failed, on `reply` only.
    FindSecretRenames {
        /// The commits the pull moved between.
        range: apinata_core::PullRange,
        /// The team binding's conflict copies, which hold back renames touching a clash.
        copies: Option<ConflictCopies>,
        /// How git runs.
        git: apinata_core::GitOptions,
        /// Where the renames, or the error's text, go.
        reply: async_channel::Sender<Result<apinata_core::SecretRenames, String>>,
    },
    /// Move each stored secret from its old name to its new one, in order, each named by a
    /// person's confirmed action. A store that is unavailable stops the rest untried.
    MoveSecretRenames {
        /// Each move, old name first.
        moves: Vec<(apinata_core::SecretName, apinata_core::SecretName)>,
        /// One result per move, in order, with no value in any error.
        reply: async_channel::Sender<Vec<Result<(), String>>>,
    },
    /// Remove the old key of a renamed secret whose value was typed again under its new
    /// name, and send whether anything was removed on `reply`.
    FinishReentered {
        /// The name the old value is stored under.
        from: apinata_core::SecretName,
        /// The name the value was typed under.
        to: apinata_core::SecretName,
        /// Whether the old key went, or why it could not.
        reply: async_channel::Sender<Result<bool, String>>,
    },
    /// Replace a request draft's method, URL, params, headers, body, auth, docs and settings
    /// with an import through `ImportedRequest::apply_to`; its name stays and the draft stays
    /// unsaved.
    ApplyImport {
        /// The request whose draft takes the import.
        item: ItemPath,
        /// The parsed request.
        request: ImportedRequest,
    },
    /// Hold the secrets of an imported request until the request is saved, then keep them as
    /// secret variables of the selected environment, else the only one, through
    /// `store_request_secrets`; a revert drops them. `reply` learns where each one will go.
    HoldImportSecrets {
        /// The request whose draft took the import. Nothing is held unless the
        /// `ApplyImport` just before it for this item landed.
        item: ItemPath,
        /// Receives one entry per secret, under the name the import settled.
        reply: async_channel::Sender<Vec<HeldSecret>>,
    },
    /// Write an imported environment through `add_environment` and store its secrets; the
    /// report, or the error's text, goes to `reply`.
    ImportEnvironment {
        /// The parsed environment.
        env: ImportedEnvironment,
        /// Where the report, or why the import failed, goes.
        reply: async_channel::Sender<Result<ImportReport, String>>,
    },
    /// The disk text and the serialized draft of `target`'s file, for a comparison; `None` when
    /// the target has no open file. Changes nothing.
    FileTexts {
        /// The request, folder, collection or environment to read.
        target: Target,
        /// Where the texts go.
        reply: async_channel::Sender<Option<apinata_core::FileTexts>>,
    },
    /// Whether this collection was imported from a spec and so can be updated from one.
    UpdateInfo {
        /// Where the answer goes.
        reply: async_channel::Sender<bool>,
    },
    /// The spec the collection's sync record names, offered when no update record of our own
    /// exists; `None` otherwise.
    RecordedSpec {
        /// Where the answer goes.
        reply: async_channel::Sender<Option<apinata_core::import::RecordedSpec>>,
    },
    /// The contract plan for the collection as edited.
    Contract {
        /// Where the answer goes.
        reply: async_channel::Sender<crate::contract_cache::ContractPlan>,
    },
    /// The result of a `ContractPlan::Load`.
    ContractLoaded {
        /// The load's ticket.
        ticket: u64,
        /// The parsed description, or why it could not be loaded.
        outcome: Result<apinata_core::contract::Contract, String>,
    },
    /// Drop the kept contract or failure; a load in progress is marked stale.
    ContractRetry,
    /// The person took back `0`, a kept answer about fetching the description.
    ContractAnswerRemoved(apinata_core::ContractAnswer),
    /// The folders (never the root) that carry a spec baseline of their own, in tree order.
    UpdateFolders {
        /// Where the answer goes.
        reply: async_channel::Sender<Vec<ItemPath>>,
    },
    /// Report what updating from `bundle` would do, writing nothing. Fails like `ApplyUpdate`
    /// except that unsaved edits do not block a plan.
    PlanUpdate {
        /// The freshly parsed spec.
        bundle: Arc<ImportBundle>,
        /// Whether requests missing from the spec would be removed.
        prune: bool,
        /// The folder whose spec is planned; `None` is the collection root.
        folder: Option<ItemPath>,
        /// Where the summary, or why there is none, goes.
        reply: async_channel::Sender<Result<UpdateSummary, String>>,
    },
    /// Update the collection from `bundle`, trashing pruned requests, then reload it. Refused
    /// while the actor holds unsaved edits, and when the collection has no spec baseline.
    ApplyUpdate {
        /// The freshly parsed spec.
        bundle: Arc<ImportBundle>,
        /// Whether requests missing from the spec are removed (into the trash).
        prune: bool,
        /// The folder whose spec is applied; `None` is the collection root.
        folder: Option<ItemPath>,
        /// Requests overwritten with the spec's values wherever they differ.
        take: Vec<ItemPath>,
        /// Where the applied summary, or why nothing was applied, goes.
        reply: async_channel::Sender<Result<UpdateSummary, String>>,
    },
    /// Mask the collection's secret values in `har` (a HAR 1.2 document), parse it as HAR named
    /// `Capture`, and place it as a new folder inside the folder path `into` (created where
    /// missing; empty is the root) through core's `place_bundles`. Refused while the collection
    /// has unsaved edits, with nothing written.
    ImportCapture {
        /// The stopped capture's redacted HAR text.
        har: Arc<str>,
        /// The folder path, one segment per entry.
        into: Vec<String>,
        /// Where the placed folders, or why nothing was placed, go.
        reply: async_channel::Sender<Result<Vec<apinata_core::import::Placed>, String>>,
    },
}

impl Command {
    /// Whether the command only rereads the disk or answers a question, so that no work of the
    /// user is lost with it. A new command counts as work until it is listed here.
    pub fn only_reads(&self) -> bool {
        matches!(
            self,
            Command::Reload(_)
                | Command::ReloadAll
                | Command::Variables { .. }
                | Command::UndefinedVariables { .. }
                | Command::MockSource { .. }
                | Command::FileTexts { .. }
                | Command::ReadRaw { .. }
                | Command::ConvertPreview { .. }
                | Command::UpdateInfo { .. }
                | Command::RecordedSpec { .. }
                | Command::UpdateFolders { .. }
        )
    }
}

/// A command numbered by the model and stamped with the last snapshot it had seen.
pub struct Envelope {
    /// Rises by one per command.
    pub id: u64,
    /// The sequence of the snapshot the sender last received.
    pub seen: u64,
    /// The snapshot the command's content was built from, at most `seen`: an edit built from
    /// content a later reload replaced is held back as stale.
    pub basis: u64,
    /// The instruction.
    pub command: Command,
}

/// What became of a command, reported in the next snapshot.
#[derive(Debug, Clone, PartialEq)]
pub struct Notice {
    /// The id of the command this notice is about.
    pub command: u64,
    /// What happened.
    pub kind: NoticeKind,
}

/// Why `item` of the collection at `root` can't be restored while `blocker` is in the way.
pub fn not_restored_why(root: &Path, item: &ItemPath, blocker: &RestoreBlocker) -> String {
    // The root's item path is empty, so it is named by where it is on disk.
    let folder = if blocker.at.is_root() {
        root.display().to_string()
    } else {
        blocker.at.to_string()
    };
    match blocker.why {
        BlockedBy::Taken => {
            let path = item.to_path(root);
            TreeError::RestoreClash { path }.to_string()
        }
        BlockedBy::Unreadable => {
            format!("\"{folder}\" can't be opened. Allow access to it, then undo again")
        }
        _ => format!("\"{folder}\" is no longer a real folder. Put it back, then undo again"),
    }
}

/// The outcome a [`Notice`] reports.
#[derive(Debug, Clone, PartialEq)]
pub enum NoticeKind {
    /// The target no longer exists.
    NotFound(Target),
    /// The target has no such field.
    Unsupported {
        /// The addressed document.
        target: Target,
        /// The field it lacks.
        field: Field,
    },
    /// The command failed.
    Failed {
        /// The document involved, if any.
        target: Option<Target>,
        /// The error, for display.
        message: String,
        /// The header row a refused header name belongs to, when the failure is that.
        row: Option<usize>,
    },
    /// The edit was held back because the target changed on disk after the sender saw it.
    Stale(Target),
    /// A request or folder was created at this path.
    Created(ItemPath),
    /// An environment was created.
    EnvironmentCreated(String),
    /// An item moved, by rename or move.
    Moved {
        /// The old path.
        from: ItemPath,
        /// The new path.
        to: ItemPath,
    },
    /// A move left this item and every number in its folder as they were.
    Unmoved(ItemPath),
    /// The move or rename of this item failed and may have written some of its files. The
    /// command's `Failed` follows.
    Halfway(ItemPath),
    /// A request or folder was deleted from the app.
    Deleted(ItemPath),
    /// Removing the original of a cut stopped after some of it was gone; the copy is complete.
    PartlyDeleted {
        /// Where it is in the collection.
        item: ItemPath,
        /// Why the removal stopped, for display.
        why: String,
    },
    /// A request or folder went to the trash; `ticket` undoes it.
    Trashed {
        /// Where it was in the collection.
        item: ItemPath,
        /// The id to pass to `TreeOp::Restore` or `TreeOp::ForgetTrash`.
        ticket: u64,
    },
    /// The trash can never hold this item, which is still in place, so a permanent delete may be
    /// offered.
    CannotTrash {
        /// Where it is in the collection.
        item: ItemPath,
        /// Whether it was a folder when the trash refused it.
        folder: bool,
        /// Why, for display.
        why: String,
    },
    /// A trashed request or folder was put back.
    Restored(ItemPath),
    /// Something is in the way of a trashed item, so it was not put back. The ticket stays good
    /// for another try.
    NotRestored {
        /// Where it was in the collection.
        item: ItemPath,
        /// The id to pass to `TreeOp::Restore` again.
        ticket: u64,
        /// What is in the way, for display.
        why: String,
    },
    /// A request's example was deleted from the app.
    ExampleDeleted {
        /// The request holding it.
        item: ItemPath,
        /// Its index before the delete.
        index: usize,
    },
    /// An example was added to a request from the app.
    ExampleAdded {
        /// The request now holding it.
        item: ItemPath,
        /// The example's name.
        name: String,
    },
    /// The command succeeded with warnings.
    Warnings(Vec<String>),
    /// A move to a secret took this reference, which a redo of it must reuse.
    MovedToSecret(SecretRef),
    /// A save wrote the description link the person typed; the workspace allows its address.
    ContractLinkSaved {
        /// The link's address.
        origin: apinata_core::DescriptionOrigin,
    },
}
