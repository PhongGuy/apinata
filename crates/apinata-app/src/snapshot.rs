//! Immutable views of a collection that the actor publishes, and the cache that rebuilds
//! only the views a command touched.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use apinata_core::{
    Assertion, AuthSpec, BodySpec, Collection, CollectionNetwork, EnvError, EnvVariable,
    Environment, Folder, GrpcMessage, GrpcMethodType, InheritedVariable, ItemPath, KeyValue,
    McpTransport, Param, PostResponseVar, RequestFile, RequestKind, RequestSettings, ScriptPhase,
    Sibling, Variable,
};

use crate::auth_section::inherit_text;
use crate::closing::dirty_targets;
use crate::command::{Edit, Notice, Target};

/// What the disk holds for a document, as the app shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DiskState {
    /// The file loads as this document.
    #[default]
    Present,
    /// The file changed on disk while the document had a draft.
    Changed,
    /// The file is gone.
    Removed,
    /// The file no longer loads.
    Broken,
}

impl From<apinata_core::DiskState> for DiskState {
    fn from(state: apinata_core::DiskState) -> Self {
        match state {
            apinata_core::DiskState::Removed => DiskState::Removed,
            apinata_core::DiskState::Broken => DiskState::Broken,
            _ => DiskState::Present,
        }
    }
}

/// The kind of item a sidebar row shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowKind {
    /// A sub-folder.
    Folder,
    /// An `http` request.
    Request,
    /// A request file of a type Apinata does not model.
    Opaque,
}

/// A request type whose files the app lists and keeps but cannot send yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unsupported {
    /// A `grpc` request.
    Grpc,
    /// A `socketio` request.
    SocketIo,
    /// An `mcp` request.
    Mcp,
}

impl Unsupported {
    /// The kind a file's `info.type` names; other types, GraphQL among them, are `None`.
    pub fn from_type(kind: &str) -> Option<Self> {
        match kind {
            "grpc" => Some(Unsupported::Grpc),
            "socketio" => Some(Unsupported::SocketIo),
            "mcp" => Some(Unsupported::Mcp),
            _ => None,
        }
    }

    /// The short tag its row shows in the method column.
    pub fn tag(self) -> &'static str {
        match self {
            Unsupported::Grpc => "gRPC",
            Unsupported::SocketIo => "SIO",
            Unsupported::Mcp => "MCP",
        }
    }

    /// The request type's own name, such as "gRPC".
    pub fn kind_name(self) -> &'static str {
        match self {
            Unsupported::Grpc => "gRPC",
            Unsupported::SocketIo => "Socket.IO",
            Unsupported::Mcp => "MCP",
        }
    }

    /// The runner's note for the request `name` it left out of a run.
    pub fn skip_note(self, name: &str) -> String {
        let kind = self.kind_name();
        match self {
            Unsupported::Mcp => format!("{name} ({kind}) was skipped: {kind} requests are not run"),
            // A gRPC file is unsupported only when core could not read it.
            Unsupported::Grpc => format!("{name} ({kind}) was skipped: its file could not be read"),
            _ => format!("{name} ({kind}) was skipped: {kind} requests cannot be sent yet"),
        }
    }

    /// What its row's tooltip and the note on opening it say.
    pub fn notice(self) -> &'static str {
        match self {
            Unsupported::Grpc => {
                "This gRPC request could not be read, so it cannot be sent. The file is kept as it is."
            }
            Unsupported::SocketIo => {
                "Socket.IO requests cannot be sent yet. The file is kept as it is."
            }
            Unsupported::Mcp => {
                "This MCP request has no transport the app can use. The file is kept as it is."
            }
        }
    }
}

/// One sidebar row.
#[derive(Debug, Clone)]
pub struct Row {
    /// The item's path.
    pub path: ItemPath,
    /// What the item is.
    pub kind: RowKind,
    /// The display name.
    pub name: String,
    /// Nesting below the root; top-level items are 0.
    pub depth: usize,
    /// Whether the item has unsaved changes.
    pub dirty: bool,
    /// What the disk holds for the item.
    pub disk: DiskState,
    /// The kind of an opaque row the app cannot send yet.
    pub unsupported: Option<Unsupported>,
    /// Whether the item can take a place among its siblings, as `Sibling::is_orderable` says.
    pub orderable: bool,
}

/// A request's editable state.
#[derive(Clone)]
#[allow(missing_docs)]
pub struct RequestView {
    pub name: String,
    /// HTTP or GraphQL; a GraphQL request edits its body as a query and variables.
    pub kind: RequestKind,
    pub method: String,
    pub url: String,
    pub params: Vec<Param>,
    /// Where the file's URL query and params block disagree; in-app edits keep them agreeing.
    pub query_mismatch: Option<apinata_core::QueryMismatch>,
    pub headers: Vec<KeyValue>,
    pub body: BodySpec,
    pub auth: AuthSpec,
    /// What an inheriting auth inherits and from where, as the Auth section shows it.
    pub inherited_auth: String,
    /// The headers the collection and folders add, with the level that supplies each.
    pub inherited_headers: Vec<crate::inherited_headers_section::InheritedRow>,
    /// The header the request's auth, or the auth it inherits, writes over a same-named one.
    pub auth_header: Option<String>,
    pub vars: Vec<Variable>,
    pub post_response_vars: Vec<PostResponseVar>,
    pub assertions: Vec<Assertion>,
    pub settings: RequestSettings,
    /// The default headers the request switches off, from `settings.omitHeaders`.
    pub omitted_headers: Vec<String>,
    pub docs: String,
    pub scripts: ScriptCode,
    /// The phases with a saved script this kind never runs, from `RequestFile::unrun_scripts`.
    pub unrun_scripts: Vec<ScriptPhase>,
    pub tags: Vec<String>,
    pub seq: Option<u64>,
    pub dirty: bool,
    pub disk: DiskState,
    /// The seq of the last outside change to this request's file, 0 if none.
    pub reloaded: u64,
    /// An unsaved new request, held in memory with no file and no sidebar row.
    pub draft: bool,
    /// The saved examples, in file order.
    pub examples: Vec<apinata_core::Example>,
    /// A draft's mapping with literal credentials blanked; None for a saved request.
    pub snapshot: Option<Arc<apinata_core::DraftSnapshot>>,
    /// Whether `snapshot` blanked a literal credential.
    pub blanks_credentials: bool,
    /// Settings and messages of a WebSocket request; `None` for HTTP and GraphQL.
    pub ws: Option<WsView>,
    /// The launch fields of an MCP request with a known transport; `None` for other kinds.
    pub mcp: Option<McpView>,
    /// The method, proto file and messages of a gRPC request; `None` for other kinds.
    pub grpc: Option<GrpcView>,
    /// Namespace, path, connect auth, settings and events of a Socket.IO request; `None` for
    /// other kinds.
    pub sio: Option<SioView>,
}

/// The WebSocket-only parts of a request, as the editor shows them.
#[derive(Clone, Debug, PartialEq)]
#[allow(missing_docs)]
pub struct WsView {
    pub settings: apinata_core::WsSettings,
    pub messages: Vec<apinata_core::WsMessage>,
}

/// The MCP-only parts of a request, as the editor shows them.
#[derive(Debug, Clone, PartialEq)]
#[allow(missing_docs)]
pub struct McpView {
    pub transport: McpTransport,
    pub command: String,
    pub args: Vec<String>,
    pub cwd: Option<String>,
    pub env: Vec<KeyValue>,
    pub calls: Vec<apinata_core::McpCall>,
}

/// The gRPC-only parts of a request, as the editor shows them.
#[derive(Debug, Clone, PartialEq)]
#[allow(missing_docs)]
pub struct GrpcView {
    pub method: String,
    pub method_type: Option<GrpcMethodType>,
    pub proto_path: Option<String>,
    pub messages: Vec<GrpcMessage>,
    /// Whether the item holds call hooks, tests or assertions, which run only in a collection run.
    pub runs_nothing: bool,
}

/// The Socket.IO-only parts of a request, as the editor shows them.
#[derive(Debug, Clone, PartialEq)]
#[allow(missing_docs)]
pub struct SioView {
    pub namespace: String,
    pub path: String,
    pub connect_auth: Option<String>,
    pub settings: apinata_core::SioSettings,
    pub messages: Vec<apinata_core::SioMessage>,
}

/// The code of each script phase, as the file holds it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[allow(missing_docs)]
pub struct ScriptCode {
    pub pre_request: String,
    pub post_response: String,
    pub tests: String,
    pub before_connect: String,
    pub after_close: String,
    pub before_call_start: String,
    pub after_call_end: String,
}

impl ScriptCode {
    /// Read each phase through `script`, the file's getter.
    fn of(script: impl Fn(ScriptPhase) -> String) -> ScriptCode {
        ScriptCode {
            pre_request: script(ScriptPhase::PreRequest),
            post_response: script(ScriptPhase::PostResponse),
            tests: script(ScriptPhase::Tests),
            before_connect: script(ScriptPhase::BeforeConnect),
            after_close: script(ScriptPhase::AfterClose),
            before_call_start: script(ScriptPhase::BeforeCallStart),
            after_call_end: script(ScriptPhase::AfterCallEnd),
        }
    }

    /// The code of `phase`; a phase this view does not hold reads as empty.
    pub fn get(&self, phase: ScriptPhase) -> &str {
        match phase {
            ScriptPhase::PreRequest => &self.pre_request,
            ScriptPhase::PostResponse => &self.post_response,
            ScriptPhase::Tests => &self.tests,
            ScriptPhase::BeforeConnect => &self.before_connect,
            ScriptPhase::AfterClose => &self.after_close,
            ScriptPhase::BeforeCallStart => &self.before_call_start,
            ScriptPhase::AfterCallEnd => &self.after_call_end,
            _ => "",
        }
    }
}

/// A folder's or the collection's configuration.
#[derive(Clone)]
#[allow(missing_docs)]
pub struct ConfigView {
    pub name: Option<String>,
    pub headers: Vec<KeyValue>,
    pub auth: AuthSpec,
    /// What a folder's Inherit auth inherits and from where; empty for the collection.
    pub inherited_auth: String,
    pub vars: Vec<Variable>,
    pub post_response_vars: Vec<PostResponseVar>,
    pub docs: String,
    /// The folder's `info.tags`, normalised; a collection has none.
    pub tags: Vec<String>,
    pub scripts: ScriptCode,
    pub dirty: bool,
    pub disk: DiskState,
    /// The seq of the last outside change to this file, 0 if none.
    pub reloaded: u64,
    /// The proxy and client certificates; only the collection has them.
    pub network: Option<CollectionNetwork>,
    /// The request presets for new requests; only the collection has them.
    pub presets: Option<apinata_core::CollectionPresets>,
    /// The proto files and import paths gRPC items compile against; only the collection has
    /// them.
    pub protobuf: Option<apinata_core::ProtobufConfig>,
    /// The contract checks setting; only the collection has it.
    pub contract: Option<apinata_core::contract::ContractSetting>,
    /// The contract setting under which these settings would have no unsaved changes; `None`
    /// while anything else in them is changed, and for a folder.
    pub clean_contract: Option<apinata_core::contract::ContractSetting>,
}

/// An environment's editable state; secret values stay in the store, never here.
#[derive(Clone)]
#[allow(missing_docs)]
pub struct EnvView {
    pub name: String,
    pub variables: Vec<EnvVariable>,
    pub color: Option<String>,
    pub extends: Option<String>,
    /// The other environments, and a parent `extends` names, that core would refuse as the
    /// parent, so the picker can leave them out or mark them.
    pub refused_parents: Vec<RefusedParent>,
    /// What the `extends` chain gives, marked against the variables above.
    pub inherited: Vec<InheritedVariable>,
    /// Why the `extends` chain stops early, if it does.
    pub inherited_warning: Option<String>,
    pub dirty: bool,
    pub disk: DiskState,
    /// The seq of the last outside reload of this environment's file, 0 if none.
    pub reloaded: u64,
}

/// A parent core's `check_environment_extends` refuses for an environment.
#[derive(Clone, PartialEq)]
pub struct RefusedParent {
    /// The parent's name.
    pub name: String,
    /// Which refusal it is.
    pub reason: ParentRefusal,
    /// Core's error text.
    pub message: String,
}

/// Why core refuses a parent.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum ParentRefusal {
    /// It is the environment itself.
    Itself,
    /// It has no environment file.
    Missing,
    /// Its chain leads back to the environment.
    Loops,
}

// Asks core about every sibling and the parent the file names, so the picker never offers a
// parent that saving would refuse.
fn refused_parents(c: &Collection, env: &Environment) -> Vec<RefusedParent> {
    let own = env.extends();
    let mut candidates: Vec<&str> = (c.environments().iter())
        .map(Environment::name)
        .filter(|n| *n != env.name())
        .collect();
    if let Some(parent) = own.as_deref()
        && !candidates.contains(&parent)
    {
        candidates.push(parent);
    }
    candidates
        .into_iter()
        .filter_map(|parent| {
            let error = c
                .check_environment_extends(env.name(), Some(parent))
                .err()?;
            let reason = match &error {
                EnvError::ExtendsItself { .. } => ParentRefusal::Itself,
                EnvError::ExtendsMissing { .. } => ParentRefusal::Missing,
                EnvError::ExtendsCycle { .. } => ParentRefusal::Loops,
                _ => return None,
            };
            Some(RefusedParent {
                name: parent.to_owned(),
                reason,
                message: error.to_string(),
            })
        })
        .collect()
}

/// Everything a snapshot shows about the collection's files.
#[derive(Clone)]
pub struct Content {
    /// Sidebar rows, depth-first, excluding the root.
    pub rows: Arc<[Row]>,
    /// Requests by path.
    pub requests: Arc<HashMap<ItemPath, Arc<RequestView>>>,
    /// Folders by path.
    pub folders: Arc<HashMap<ItemPath, Arc<ConfigView>>>,
    /// `opencollection.yml`.
    pub collection: Arc<ConfigView>,
    /// Environments in the collection's order.
    pub environments: Arc<[Arc<EnvView>]>,
    /// Files that failed to load.
    pub load_errors: Arc<[LoadErrorView]>,
    /// Directories to watch, as core's `Collection::watch_dirs` reports them.
    pub dirs: Arc<[PathBuf]>,
}

/// A file that failed to load.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct LoadErrorView {
    /// Relative to the collection root, or absolute when outside it.
    pub path: PathBuf,
    /// The error, for display.
    pub message: String,
    /// What failed, which decides what the sidebar offers for it.
    pub kind: LoadErrorKind,
}

/// What kind of file or directory failed to load.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadErrorKind {
    /// A request file in a known folder, which can be renamed or deleted on its own.
    Item,
    /// A `folder.yml`, environment or collection file: changing it would change more than it.
    File,
    /// A directory whose entries could not be read.
    Directory,
}

/// Why a target is unsaved, the first that applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Waiting {
    /// Its document has edits its file does not.
    Edits,
    /// Edits are held back because its file changed on disk.
    Held,
    /// Only a secret waits, which its next save would store.
    Secret,
    /// Only text in one of its boxes waits, which the box has not sent yet.
    Typing,
}

/// One published state of a collection.
#[derive(Clone)]
pub struct CollectionSnapshot {
    /// Rises by one per published snapshot.
    pub seq: u64,
    /// The id of the last command this snapshot covers.
    pub acked: u64,
    /// The collection's files.
    pub content: Content,
    /// The active environment.
    pub selected_environment: Option<String>,
    /// Edits held back because their target changed on disk.
    pub stale: Arc<HashMap<Target, Vec<Edit>>>,
    /// What became of the commands this snapshot covers.
    pub notices: Arc<[Notice]>,
    /// Rises whenever the actor drops its variable context (environments, secrets, folder or
    /// collection edits, reloads), so views of variables know to ask again.
    pub context_generation: u64,
    /// Rises whenever `.env` changes on disk; it holds values no other part of the snapshot shows.
    pub dotenv_seq: u64,
    /// Rises with every save or overwrite, even one a later edit in the same batch hides.
    pub save_seq: u64,
    /// The keys `.env` defines.
    pub dotenv_stored: Arc<std::collections::BTreeSet<String>>,
    /// The `.env` names each target's unsaved draft holds a secret for, written when it is saved.
    pub dotenv_held: Arc<HashMap<Target, std::collections::BTreeSet<String>>>,
    /// The targets the app holds an environment secret for, whether or not they refer to it.
    pub env_held: Arc<std::collections::HashSet<Target>>,
    /// The targets with a secret value only the app holds until they are saved, for `.env` or for
    /// an environment. The target itself can read as saved, when its reference kept its name.
    pub secrets_unsaved: Arc<std::collections::HashSet<Target>>,
    /// The targets with text typed in a box and not in a snapshot yet. The actor knows of none;
    /// the model lays them over each snapshot it gets.
    pub typing: Arc<HashSet<Target>>,
    /// What the collection's Network section says about settings changed outside the app.
    pub network_notice: Option<crate::network_gate::Notice>,
    /// The settings in memory when only the person's own unsaved edits set them apart from
    /// what was seen; sends that use exactly these are not asked about.
    pub network_own: Option<apinata_core::ShownNetwork>,
}

impl CollectionSnapshot {
    /// The `.env` names `target`'s secret fields may show as stored or held.
    pub fn dotenv_names(&self, target: &Target) -> DotenvNames {
        DotenvNames {
            stored: Arc::clone(&self.dotenv_stored),
            held: self.dotenv_held.get(target).cloned().unwrap_or_default(),
        }
    }

    /// Whether the app holds any secret for `target`, even one that nothing in it refers to.
    pub fn holds_any_secret(&self, target: &Target) -> bool {
        self.dotenv_held.contains_key(target) || self.env_held.contains(target)
    }

    /// Why `target` is unsaved, or `None` when it is saved or the app has no view of it.
    pub fn waiting(&self, target: &Target) -> Option<Waiting> {
        if self.dirty(target)? {
            Some(Waiting::Edits)
        } else if self.stale.contains_key(target) {
            Some(Waiting::Held)
        } else if self.secrets_unsaved.contains(target) {
            Some(Waiting::Secret)
        } else {
            (self.typing.contains(target)).then_some(Waiting::Typing)
        }
    }

    /// Whether anything of `target` would be lost if the app closed now.
    pub fn is_unsaved(&self, target: &Target) -> bool {
        self.waiting(target).is_some()
    }

    /// The unsaved targets, in the order of `closing::dirty_targets`: requests, folders,
    /// collection, environments.
    pub fn unsaved_targets(&self) -> Vec<Target> {
        let held = (self.stale.keys()).filter(|t| self.waiting(t) == Some(Waiting::Held));
        let secret =
            (self.secrets_unsaved.iter()).filter(|t| self.waiting(t) == Some(Waiting::Secret));
        let typing = (self.typing.iter()).filter(|t| self.waiting(t) == Some(Waiting::Typing));
        let mut targets = dirty_targets(&self.content);
        targets.extend(held.chain(secret).chain(typing).cloned());
        let environments = &self.content.environments;
        targets.sort_by_cached_key(|target| match target {
            Target::Request(path) => (0, Some(path.clone()), 0),
            Target::Folder(path) => (1, Some(path.clone()), 0),
            Target::Collection => (2, None, 0),
            Target::Environment(name) => (
                3,
                None,
                environments
                    .iter()
                    .position(|e| &e.name == name)
                    .unwrap_or(0),
            ),
        });
        targets
    }

    /// The targets with held edits whose item the app can't show any more, since its file is
    /// gone or no longer loads, sorted by file.
    pub fn held_for_gone(&self) -> Vec<Target> {
        let mut gone: Vec<Target> = (self.stale.keys())
            .filter(|t| self.dirty(t).is_none())
            .cloned()
            .collect();
        gone.sort_by_cached_key(|target| match target {
            Target::Request(path) => path.as_str().to_owned(),
            Target::Folder(path) => format!("{}/folder.yml", path.as_str()),
            Target::Collection => "opencollection.yml".to_owned(),
            Target::Environment(name) => format!("environments/{name}.yml"),
        });
        gone
    }

    // Whether the document of `target` has unsaved edits, or `None` without a view of it.
    fn dirty(&self, target: &Target) -> Option<bool> {
        let content = &self.content;
        match target {
            Target::Request(path) => content.requests.get(path).map(|v| v.dirty),
            Target::Folder(path) => content.folders.get(path).map(|v| v.dirty),
            Target::Collection => Some(content.collection.dirty),
            Target::Environment(name) => (content.environments.iter())
                .find(|e| &e.name == name)
                .map(|e| e.dirty),
        }
    }
}

/// The `.env` names a target's secret fields know: those `.env` defines, and those its unsaved
/// draft holds a value for until it is saved.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DotenvNames {
    /// Keys `.env` defines.
    pub stored: Arc<std::collections::BTreeSet<String>>,
    /// Names held for the target's draft.
    pub held: std::collections::BTreeSet<String>,
}

impl DotenvNames {
    /// Where the secret `.env` name `name` lives, or None when it is neither held nor stored.
    pub fn home(&self, name: &str) -> Option<SecretHome> {
        if self.held.contains(name) {
            Some(SecretHome::Held)
        } else {
            self.stored.contains(name).then_some(SecretHome::Stored)
        }
    }
}

/// Where a secret field's `.env` value is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SecretHome {
    /// Held by the unsaved draft; written to `.env` when it is saved.
    Held,
    /// In `.env`.
    Stored,
}

/// Views from the previous build, reused for every key not touched since.
#[derive(Default)]
pub struct SnapshotCache {
    requests: HashMap<ItemPath, Arc<RequestView>>,
    folders: HashMap<ItemPath, Arc<ConfigView>>,
    collection: Option<Arc<ConfigView>>,
    environments: HashMap<String, Arc<EnvView>>,
    touched: HashSet<Target>,
    all: bool,
}

impl SnapshotCache {
    /// An empty cache; the first build creates every view.
    pub fn new() -> Self {
        Self::default()
    }

    /// Rebuild `target`'s view at the next build. A folder or the collection also drops the
    /// request and folder views, whose inherited auth text names its auth and display name.
    pub fn touch(&mut self, target: &Target) {
        if matches!(target, Target::Folder(_) | Target::Collection) {
            self.requests.clear();
            self.folders.clear();
        }
        self.touched.insert(target.clone());
    }

    /// Rebuild every view at the next build.
    pub fn touch_all(&mut self) {
        self.all = true;
    }

    /// The content of `c`. Rows are always rebuilt; a view is reused unless touched, and the
    /// cache keeps only the views of this build, so removed items do not linger.
    pub fn build(&mut self, c: &Collection) -> Content {
        self.build_with(c, &HashSet::new(), &HashMap::new(), &HashMap::new())
    }

    /// As [`SnapshotCache::build`], showing every target in `changed` as
    /// [`DiskState::Changed`], each environment with its stamp in `env_reloads`, and each
    /// request, folder and the collection with its stamp in `reloads`. A caller that changes a
    /// target's membership or stamp touches it.
    pub fn build_with(
        &mut self,
        c: &Collection,
        changed: &HashSet<Target>,
        env_reloads: &HashMap<String, u64>,
        reloads: &HashMap<Target, u64>,
    ) -> Content {
        let mut walk = Walk {
            cache: self,
            collection: c,
            changed,
            reloads,
            rows: Vec::new(),
            requests: HashMap::new(),
            folders: HashMap::new(),
        };
        walk.folder(c.tree(), 0);
        // Drafts get views so their tabs can edit them, but no rows: the sidebar lists files.
        for draft in c.drafts() {
            if let Some(path) = c.item_path(draft.path()) {
                let view = walk.request(&path, draft);
                walk.requests.insert(path, view);
            }
        }
        let Walk {
            rows,
            requests,
            folders,
            ..
        } = walk;

        let collection = match &self.collection {
            Some(view) if self.fresh(&Target::Collection) => Arc::clone(view),
            _ => Arc::new(overlay(
                collection_view(c),
                changed,
                reloads,
                &Target::Collection,
            )),
        };
        let environments: Vec<Arc<EnvView>> = c
            .environments()
            .iter()
            .map(|env| {
                let target = Target::Environment(env.name().to_owned());
                // A sibling's edit can change which parents loop and what is inherited, so a
                // kept view is reused only while its refusals and inheritance still hold.
                let refused = refused_parents(c, env);
                let inheritance = c
                    .inherited_variables(env.name(), &env.variables())
                    .unwrap_or_default();
                let holds = |view: &EnvView| {
                    view.refused_parents == refused
                        && view.inherited == inheritance.variables
                        && view.inherited_warning == inheritance.warning
                };
                match self.environments.get(env.name()) {
                    Some(view) if self.fresh(&target) && holds(view) => Arc::clone(view),
                    Some(view) if self.fresh(&target) => Arc::new(EnvView {
                        refused_parents: refused,
                        inherited: inheritance.variables,
                        inherited_warning: inheritance.warning,
                        ..(**view).clone()
                    }),
                    _ => {
                        let view = env_view(env);
                        let disk = mark(changed, &target, view.disk);
                        let reloaded = env_reloads.get(env.name()).copied().unwrap_or(0);
                        Arc::new(EnvView {
                            disk,
                            reloaded,
                            refused_parents: refused,
                            inherited: inheritance.variables,
                            inherited_warning: inheritance.warning,
                            ..view
                        })
                    }
                }
            })
            .collect();

        let mut load_errors: Vec<LoadErrorView> = c
            .load_errors()
            .iter()
            .map(|e| LoadErrorView {
                path: e
                    .path()
                    .strip_prefix(c.root())
                    .unwrap_or(e.path())
                    .to_path_buf(),
                message: e.message().to_owned(),
                kind: load_error_kind(c, e.path()),
            })
            .collect();
        load_errors.sort_by(|a, b| a.path.cmp(&b.path));

        self.requests = requests;
        self.folders = folders;
        self.collection = Some(Arc::clone(&collection));
        self.environments = environments
            .iter()
            .map(|v| (v.name.clone(), Arc::clone(v)))
            .collect();
        self.touched.clear();
        self.all = false;

        Content {
            rows: rows.into(),
            requests: Arc::new(self.requests.clone()),
            folders: Arc::new(self.folders.clone()),
            collection,
            environments: environments.into(),
            load_errors: load_errors.into(),
            dirs: c.watch_dirs().into(),
        }
    }

    /// Whether a cached view for `target` may be reused.
    fn fresh(&self, target: &Target) -> bool {
        !self.all && !self.touched.contains(target)
    }
}

/// One depth-first pass over the tree, collecting rows and the new view maps.
struct Walk<'a> {
    cache: &'a SnapshotCache,
    collection: &'a Collection,
    changed: &'a HashSet<Target>,
    reloads: &'a HashMap<Target, u64>,
    rows: Vec<Row>,
    requests: HashMap<ItemPath, Arc<RequestView>>,
    folders: HashMap<ItemPath, Arc<ConfigView>>,
}

impl Walk<'_> {
    /// The view of the request at `path`, reused from the cache while still fresh.
    fn request(&self, path: &ItemPath, request: &RequestFile) -> Arc<RequestView> {
        let target = Target::Request(path.clone());
        match self.cache.requests.get(path) {
            Some(v) if self.cache.fresh(&target) => Arc::clone(v),
            _ => {
                let view = request_view(path, request, self.collection);
                let disk = mark(self.changed, &target, view.disk);
                let reloaded = self.reloads.get(&target).copied().unwrap_or(0);
                Arc::new(RequestView {
                    disk,
                    reloaded,
                    ..view
                })
            }
        }
    }

    fn folder(&mut self, folder: &Folder, depth: usize) {
        for sibling in folder.siblings() {
            // An item whose path is not a valid ItemPath cannot be addressed by a command.
            let Some(path) = self.collection.item_path(sibling.path()) else {
                continue;
            };
            let orderable = sibling.is_orderable();
            match sibling {
                Sibling::Folder(sub) => {
                    let target = Target::Folder(path.clone());
                    let view = match self.cache.folders.get(&path) {
                        Some(v) if self.cache.fresh(&target) => Arc::clone(v),
                        _ => Arc::new(overlay(
                            folder_view(sub, &path, self.collection),
                            self.changed,
                            self.reloads,
                            &target,
                        )),
                    };
                    self.rows.push(Row {
                        path: path.clone(),
                        kind: RowKind::Folder,
                        name: sub.name().to_owned(),
                        depth,
                        dirty: view.dirty,
                        disk: mark(self.changed, &target, sub.disk_state().into()),
                        unsupported: None,
                        orderable,
                    });
                    self.folders.insert(path, view);
                    self.folder(sub, depth + 1);
                }
                // A request kind the app cannot open yet lists as a row with no view.
                Sibling::Request(request) if unopenable(request).is_some() => {
                    self.rows.push(Row {
                        disk: mark(
                            self.changed,
                            &Target::Request(path.clone()),
                            request.disk_state().into(),
                        ),
                        path,
                        kind: RowKind::Opaque,
                        name: request.name().to_owned(),
                        depth,
                        dirty: request.is_dirty(),
                        unsupported: unopenable(request),
                        orderable,
                    });
                }
                Sibling::Request(request) => {
                    let view = self.request(&path, request);
                    self.rows.push(Row {
                        path: path.clone(),
                        kind: RowKind::Request,
                        name: view.name.clone(),
                        depth,
                        dirty: view.dirty,
                        disk: view.disk,
                        unsupported: None,
                        orderable,
                    });
                    self.requests.insert(path, view);
                }
                Sibling::Opaque(item) => self.rows.push(Row {
                    disk: mark(
                        self.changed,
                        &Target::Request(path.clone()),
                        DiskState::Present,
                    ),
                    path,
                    kind: RowKind::Opaque,
                    name: item.name().to_owned(),
                    depth,
                    dirty: item.is_dirty(),
                    unsupported: Unsupported::from_type(item.kind()),
                    orderable,
                }),
                _ => {}
            }
        }
    }
}

/// The unsupported kind `request` lists as, or `None` when the app opens it.
pub(crate) fn unopenable(request: &RequestFile) -> Option<Unsupported> {
    match request.kind() {
        // An MCP item opens once its transport is one the app can connect over.
        RequestKind::Mcp if request.mcp_transport().is_none() => Some(Unsupported::Mcp),
        _ => None,
    }
}

/// `state`, unless the target is marked as changed on disk.
fn mark(changed: &HashSet<Target>, target: &Target, state: DiskState) -> DiskState {
    if changed.contains(target) {
        DiskState::Changed
    } else {
        state
    }
}

// `view` with its changed-on-disk mark and reload stamp.
fn overlay(
    view: ConfigView,
    changed: &HashSet<Target>,
    reloads: &HashMap<Target, u64>,
    target: &Target,
) -> ConfigView {
    let disk = mark(changed, target, view.disk);
    let reloaded = reloads.get(target).copied().unwrap_or(0);
    ConfigView {
        disk,
        reloaded,
        ..view
    }
}

fn request_view(path: &ItemPath, r: &RequestFile, collection: &Collection) -> RequestView {
    // Only drafts are kept across restarts, so only they pay for the blanked copy.
    let (snapshot, blanks_credentials) = if path.is_draft() {
        let (snapshot, blanks) = r.snapshot_and_blanks();
        (Some(Arc::new(snapshot)), blanks)
    } else {
        (None, false)
    };
    let inherited = collection.inherited_auth(path);
    let auth = r.auth();
    let effective = match &auth {
        AuthSpec::Inherit => inherited.auth(),
        own => own,
    };
    let auth_header = effective.sets_header().map(str::to_owned);
    // A session request keeps no params block, so none are derived from its URL query.
    let websocket = r.kind() == RequestKind::Websocket;
    let (params, query_mismatch) = if r.kind().is_session() {
        (Vec::new(), None)
    } else {
        (r.shown_params(), r.query_mismatch())
    };
    let ws = websocket.then(|| WsView {
        settings: r.ws_settings(),
        messages: r.ws_messages(),
    });
    let transport = (r.kind() == RequestKind::Mcp).then(|| r.mcp_transport());
    let mcp = transport.flatten().map(|transport| McpView {
        transport,
        command: r.mcp_command(),
        args: r.mcp_args(),
        cwd: r.mcp_cwd(),
        env: r.mcp_env(),
        calls: r.mcp_calls(),
    });
    let scripts = ScriptCode::of(|p| r.script(p));
    let assertions = r.assertions();
    let grpc = (r.kind() == RequestKind::Grpc).then(|| GrpcView {
        method: r.grpc_method(),
        method_type: r.grpc_method_type(),
        proto_path: r.grpc_proto_path(),
        messages: r.grpc_messages(),
        // Only the phases a run executes on a gRPC item earn the note; HTTP-phase scripts never run.
        runs_nothing: !assertions.is_empty()
            || [
                r.script(ScriptPhase::BeforeCallStart),
                r.script(ScriptPhase::AfterCallEnd),
                scripts.tests.clone(),
            ]
            .iter()
            .any(|code| !code.trim().is_empty()),
    });
    let sio = (r.kind() == RequestKind::SocketIo).then(|| SioView {
        namespace: r.sio_namespace(),
        path: r.sio_path(),
        connect_auth: r.sio_connect_auth(),
        settings: r.sio_settings(),
        messages: r.sio_messages(),
    });
    RequestView {
        name: r.name().to_owned(),
        kind: r.kind(),
        method: r.method().to_owned(),
        url: r.url().to_owned(),
        params,
        query_mismatch,
        headers: r.headers(),
        body: r.body(),
        auth,
        auth_header,
        inherited_auth: inherit_text(&inherited, collection),
        inherited_headers: crate::inherited_headers_section::inherited_rows(collection, path),
        vars: r.vars(),
        post_response_vars: r.post_response_vars(),
        assertions,
        settings: r.settings(),
        omitted_headers: r.omitted_headers(),
        docs: r.docs(),
        scripts,
        unrun_scripts: r.unrun_scripts(),
        tags: r.tags(),
        seq: r.seq(),
        dirty: r.is_dirty(),
        disk: r.disk_state().into(),
        reloaded: 0,
        draft: path.is_draft(),
        examples: r.examples(),
        snapshot,
        blanks_credentials,
        ws,
        mcp,
        grpc,
        sio,
    }
}

/// A folder without `folder.yml` shows its directory name and empty settings.
fn folder_view(f: &Folder, path: &ItemPath, collection: &Collection) -> ConfigView {
    let inherited_auth = inherit_text(&collection.inherited_auth(path), collection);
    match f.file() {
        Some(file) => ConfigView {
            name: file.name().map(str::to_owned),
            headers: file.headers(),
            auth: file.auth(),
            inherited_auth,
            vars: file.vars(),
            post_response_vars: file.post_response_vars(),
            docs: file.docs(),
            tags: file.tags(),
            scripts: ScriptCode::of(|p| file.script(p)),
            dirty: file.is_dirty(),
            disk: file.disk_state().into(),
            reloaded: 0,
            network: None,
            presets: None,
            protobuf: None,
            contract: None,
            clean_contract: None,
        },
        None => ConfigView {
            name: Some(f.name().to_owned()),
            headers: Vec::new(),
            auth: AuthSpec::None,
            inherited_auth,
            vars: Vec::new(),
            post_response_vars: Vec::new(),
            docs: String::new(),
            tags: Vec::new(),
            scripts: ScriptCode::default(),
            dirty: false,
            disk: f.disk_state().into(),
            reloaded: 0,
            network: None,
            presets: None,
            protobuf: None,
            contract: None,
            clean_contract: None,
        },
    }
}

fn collection_view(c: &Collection) -> ConfigView {
    let file = c.file();
    let network = file.network();
    ConfigView {
        presets: Some(file.presets()),
        network: Some(network),
        protobuf: Some(file.protobuf()),
        contract: Some(file.contract()),
        clean_contract: file.contract_when_unchanged(),
        name: file.name().map(str::to_owned),
        headers: file.headers(),
        auth: file.auth(),
        inherited_auth: String::new(),
        vars: file.vars(),
        post_response_vars: file.post_response_vars(),
        docs: file.docs(),
        tags: Vec::new(),
        scripts: ScriptCode::of(|p| file.script(p)),
        dirty: file.is_dirty(),
        disk: file.disk_state().into(),
        reloaded: 0,
    }
}

fn env_view(e: &Environment) -> EnvView {
    EnvView {
        name: e.name().to_owned(),
        variables: e.variables(),
        color: e.color(),
        extends: e.extends(),
        refused_parents: Vec::new(),
        inherited: Vec::new(),
        inherited_warning: None,
        dirty: e.is_dirty(),
        disk: e.disk_state().into(),
        reloaded: 0,
    }
}

/// Whether the failure at `path` is a request file, a directory or another collection file.
fn load_error_kind(c: &Collection, path: &Path) -> LoadErrorKind {
    if c.item_path(path)
        .is_some_and(|item| c.is_broken_item(&item))
    {
        LoadErrorKind::Item
    } else if path.is_dir() {
        LoadErrorKind::Directory
    } else {
        LoadErrorKind::File
    }
}
