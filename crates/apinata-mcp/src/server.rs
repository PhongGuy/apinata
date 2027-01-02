//! The MCP server: one collection, reloaded from disk before every tool call.

use std::collections::HashSet;
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use apinata_core::capture::{self as core_capture, CaptureEvent, CaptureOptions};
use apinata_core::contract::Contract;
use apinata_core::import::{
    FetchError, SourceFetch, SpecLocation, default_import_name, fetch_source,
};
use apinata_core::mock::{self as core_mock, MockError, MockHandle, MockOptions};
use apinata_core::{
    ApprovalInbox, AuthorizeOptions, CancelFlag, CancelHandle, CaptureRequest, Collection,
    CookieJar, EnvOverlay, ExecError, ExecOptions, ExecutionMode, Executor, Filing, GitOptions,
    IntrospectGuard, IntrospectOptions, ItemPath, LoadEvent, McpTransport, OAuth2Error, Outcome,
    PlanOptions, RequestKind, RunError, RunEvent, RunOptions, RuntimeVars, SCHEMA_BODY_LIMIT,
    ScriptPhase, ScriptTextKind, SecretStore, SyncDirection, TokenCache, WsEnd, WsError, WsOptions,
    assertion_sensitive_values, introspect, prepare_ws, request_secrets, script_texts, send_one,
};
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::tool::ToolCallContext;
use rmcp::handler::server::wrapper::Json;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, GetPromptRequestParams,
    GetPromptResponse, Implementation, ListPromptsResult, ListResourcesResult,
    PaginatedRequestParams, ProgressNotificationParam, ReadResourceRequestParams,
    ReadResourceResponse, ReadResourceResult, ResourceContents, ServerCapabilities, ServerConfig,
    SubscribeRequestParams, UnsubscribeRequestParams,
};
use rmcp::service::{NotificationContext, RequestContext};
use rmcp::{ErrorData, RoleServer, ServerHandler, tool, tool_handler, tool_router};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use crate::apply::{ConfigPatch, RequestPatch};
use crate::capture::{
    self, CaptureImportArgs, CaptureRead, CaptureReadArgs, CaptureSession, CaptureStartArgs,
    CaptureStarted, CaptureStopped,
};
use crate::check::{self, CheckArgs};
use crate::contract::{self, CONTRACT_LABEL, Found};
use crate::cookies::{
    self, ClearArgs, Cleared, CookieDeleted, CookieList, CookieSet, DeleteArgs, SetArgs,
};
use crate::dto::{ConfigDoc, EnvironmentDoc, RequestDoc};
use crate::envs::{self, DeletedEnv, EnvNameResult, GlobalNames, RenameEnvArgs, UpdateEnvArgs};
use crate::examples::{
    self, AddExampleArgs, AddedExample, DeleteExampleArgs, DeletedExample, ExportHarArgs,
    ExportedHar, LastSend, LastSends, RenameExampleArgs, RenamedExample, SaveExampleArgs,
    SavedExample, ScrubArgs, ScrubbedUserinfo,
};
use crate::export::{self, ExportDoc, ExportOpenapiArgs, ExportPostmanArgs};
use crate::generate::{self, GenerateArgs, GeneratedCode};
use crate::git::{
    self, BranchesDoc, CommitArgs, CommitDoc, GitDiffDoc, GitStatusDoc, PulledDoc, PushedDoc,
    SecretRenamesDoc, SinceArgs, SwitchArgs, SwitchedDoc, SyncArgs,
};
use crate::graphql::{self, GraphqlSchemaArgs, GraphqlSchemaDoc};
use crate::graphql_query::{
    self, GraphqlFormatArgs, GraphqlFormatDoc, GraphqlValidateArgs, GraphqlValidateDoc, Source,
};
use crate::grpc::{self, GrpcCallArgs, GrpcCallDoc, GrpcMethodsArgs, GrpcMethodsDoc, TokenFor};
use crate::import_collection::{
    self, FETCH_LABEL, ImportCollectionArgs, ImportedCollections, RecordedSource,
};
use crate::imports::{self, ImportRequestArgs, ImportedRequestResult};
use crate::items::{self, ItemList, ListItemsArgs};
use crate::limits;
use crate::load::{self, LoadArgs, LoadResult};
use crate::markers;
use crate::mcp_call::{self, McpCallArgs, McpCallDoc};
use crate::mock::{self, MockHits, MockHitsArgs, MockStartArgs, MockStarted, MockStopped};
use crate::oauth2::{self, OAuth2TokenArgs, OAuth2TokenDoc, TokenAction};
use crate::params::Parameters;
use crate::policy::{HostTrust, TrustedHosts};
use crate::prompts;
use crate::reads::{self, NameArgs, PathArgs};
use crate::redact::Redactor;
use crate::replace::{self, ReplaceArgs, ReplaceDoc};
use crate::resources::{self, ReadError};
use crate::run::{self, RunArgs, RunResult};
use crate::scripts;
use crate::search::{self, SearchArgs, SearchDoc};
use crate::send::{self, SendArgs, SendResult};
use crate::tree::{
    self, CreateFolderArgs, CreateRequestArgs, Deleted, ItemPathResult, MoveArgs, NameItemArgs,
    RestoredItem, RestoredPrune,
};
use crate::writes;
use crate::ws::{self, Collector, WsExchangeArgs, WsExchangeDoc};
use crate::{McpError, McpOptions};
use apinata_core::{
    GlobalEnvironments, GrpcError, GrpcOptions, GrpcState, GrpcTarget, KEYCHAIN_TIMEOUT,
    LazyKeychain, LoadError, McpOnceCall, McpPlan, McpTarget, McpWhich, REPO_LOCK_WAIT,
    RequestFile, ResolveError, TimeoutStore, prepare_grpc, repo_lock, unsent_hidden_warnings,
};

/// What a client sees when a tool panics; the payload may quote a secret, so it is fixed.
const PANICKED: &str = "internal error: the tool failed unexpectedly";
const REPO_BUSY: &str = "a pull or branch switch is running in the app, or another tool is \
                         changing this collection; try again";

/// Tools that are not read-only (they send, run or change session state) yet write no collection
/// file, so a call to one never changes the resource list.
const NO_FILE_WRITES: &[&str] = &[
    "send_request",
    "run_folder",
    "run_load",
    "mock_start",
    "mock_stop",
    "capture_start",
    "capture_stop",
    "clear_cookies",
    "set_cookie",
    "delete_cookie",
    "oauth2_token",
    "graphql_schema",
    "ws_exchange",
    "grpc_call",
    "grpc_methods",
    "mcp_call",
    "set_runtime_variable",
    "clear_runtime_variables",
    "git_commit",
    "git_push",
    "create_global_environment",
    "duplicate_global_environment",
    "rename_global_environment",
    "update_global_environment",
];

/// Tools that write collection files and so announce a resource change after every call. Only
/// the policy test reads it: any other non-read-only tool notifies by default.
#[cfg(test)]
const WRITES_FILES: &[&str] = &[
    "capture_import",
    "graphql_format",
    "replace",
    "update_request",
    "update_folder",
    "create_request",
    "import_request",
    "import_collection",
    "create_folder",
    "clone_request",
    "clone_folder",
    "rename_item",
    "move_item",
    "delete_item",
    "restore_item",
    "restore_pruned",
    "create_environment",
    "duplicate_environment",
    "rename_environment",
    "delete_environment",
    "update_environment",
    "save_example",
    "add_example",
    "rename_example",
    "delete_example",
    "scrub_example_userinfo",
    "git_switch_branch",
    "git_pull",
];

/// The most response body the executor reads, as the app does.
const BODY_CAP: u64 = 10 * 1024 * 1024;

/// Serves the collection at [`McpOptions::root`] to one MCP client.
#[derive(Clone)]
pub struct ApinataServer {
    collection: Arc<Mutex<Collection>>,
    pub(crate) options: Arc<McpOptions>,
    pub(crate) store: Arc<dyn SecretStore>,
    pub(crate) trust: HostTrust,
    /// Where refused hosts are filed for the user to approve; `None` without a data directory.
    pub(crate) inbox: Option<ApprovalInbox>,
    /// One client for every send, so cookies persist across calls; it asks `trust` per hop.
    pub(crate) exec: Arc<Executor>,
    /// The options `exec` was built from, with the shared jar, so a run can build its own
    /// executor over the same jar and trust.
    exec_options: ExecOptions,
    /// Every sensitive value seen this session; each tool result is scrubbed of all of them.
    seen: Arc<std::sync::Mutex<Redactor>>,
    /// Variables captured after responses; they last as long as the server.
    pub(crate) runtime: RuntimeVars,
    /// Script edits to environment and collection variables; they last as long as `runtime`.
    pub(crate) overlay: EnvOverlay,
    /// OAuth 2.0 tokens, shared by every send this session.
    pub(crate) tokens: TokenCache,
    /// The one loopback mock this session may run; dropping the last clone stops it.
    mock: Arc<Mutex<Option<MockHandle>>>,
    /// The one loopback capture this session may run, and the approvals it filed.
    capture: Arc<Mutex<CaptureSession>>,
    /// Each request's last completed send, unredacted, for `save_example` to scrub and save.
    last_sends: LastSends,
    /// The resource URIs the client subscribed to; shared by every clone of the server.
    subscriptions: Arc<std::sync::Mutex<HashSet<String>>>,
    /// What `resources/list` last showed the client, shared by the tool path and the watcher so
    /// one change is announced once.
    listed: Arc<std::sync::Mutex<Vec<String>>>,
    /// Mutating tool calls in flight; the watcher snapshots only when none is.
    writes: crate::gate::WriteGate,
    /// The file watcher feeding resource notifications; started once, on the first `initialized`.
    watcher: Arc<std::sync::Mutex<Option<crate::watch::WatcherHandle>>>,
    /// Held for the whole of a `run_load` call, so one server runs one load test at a time.
    load_slot: Arc<Mutex<()>>,
    /// Two permits, one per `ws_exchange` call in flight; a third call is refused, not queued.
    ws_slots: Arc<tokio::sync::Semaphore>,
    /// Two permits: a third concurrent `grpc_call` is refused at once.
    grpc_slots: Arc<tokio::sync::Semaphore>,
    tool_router: ToolRouter<Self>,
}

/// What `get_collection` reports: identity, environments and files that failed to load.
#[derive(Serialize, JsonSchema)]
pub(crate) struct CollectionInfo {
    name: String,
    root: String,
    environments: Vec<String>,
    default_environment: Option<String>,
    load_errors: Vec<String>,
}

/// What `list_runtime_variables` reports.
#[derive(Serialize, JsonSchema)]
pub(crate) struct RuntimeVarList {
    variables: Vec<RuntimeVarDoc>,
}

/// `set_runtime_variable`'s arguments.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetRuntimeArgs {
    /// The variable's name, as `{{name}}` refers to it.
    name: String,
    /// The value as text.
    value: String,
}

/// What `set_runtime_variable` reports; the value is never echoed.
#[derive(Serialize, JsonSchema)]
pub(crate) struct RuntimeVarSet {
    name: String,
    /// Whether the name already held a value.
    replaced: bool,
}

/// `restore_pruned`'s arguments.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RestorePrunedArgs {
    /// The prune to put back, by the id a refusal lists; the newest prune when absent.
    #[serde(default)]
    batch: Option<String>,
}

/// `clear_runtime_variables`'s arguments.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ClearRuntimeArgs {
    /// The names to clear; every runtime variable when absent.
    names: Option<Vec<String>>,
}

/// What `clear_runtime_variables` reports.
#[derive(Serialize, JsonSchema)]
pub(crate) struct RuntimeVarsCleared {
    /// How many variables were removed.
    cleared: usize,
}

/// One runtime variable; `value` is `None` for undefined.
#[derive(Serialize, JsonSchema)]
pub(crate) struct RuntimeVarDoc {
    name: String,
    value: Option<String>,
}

impl ApinataServer {
    /// Open the collection at `options.root()`, keeping secret values in the platform keychain,
    /// opened on first use and bounded per call; fails with [`McpError::Open`] when it cannot.
    pub fn new(options: McpOptions) -> Result<ApinataServer, McpError> {
        let keychain = TimeoutStore::new(Arc::new(LazyKeychain::default()), KEYCHAIN_TIMEOUT);
        ApinataServer::with_store(options, Arc::new(keychain))
    }

    /// As [`ApinataServer::new`], keeping secret values in `store` instead of the platform
    /// keychain.
    pub fn with_store(
        options: McpOptions,
        store: Arc<dyn SecretStore>,
    ) -> Result<ApinataServer, McpError> {
        let collection = Collection::open(options.root())?;
        let trust = HostTrust::new(options.root(), options.trust_path());
        let mut exec_options = ExecOptions::new()
            .force_insecure(options.is_insecure())
            .force_http_version(options.http_version_policy())
            .max_body_bytes(Some(BODY_CAP))
            .host_policy(trust.policy())
            .cookie_jar(Arc::new(CookieJar::default()));
        if let Some(settings) = options.network_settings() {
            exec_options = exec_options.network(settings.clone());
        }
        let exec =
            Executor::new(exec_options.clone()).map_err(|e| McpError::Client(e.to_string()))?;
        let inbox = options.approval_path().map(ApprovalInbox::new);
        let mut seen = Redactor::default();
        seen.add_values(options.env_vars().iter().map(|(_, value)| value));
        let tokens = match options.token_cache_path() {
            Some(path) => TokenCache::open(path, Arc::clone(&store)),
            None => TokenCache::in_memory(),
        };
        Ok(ApinataServer {
            collection: Arc::new(Mutex::new(collection)),
            options: Arc::new(options),
            store,
            trust,
            inbox,
            exec: Arc::new(exec),
            exec_options,
            seen: Arc::new(std::sync::Mutex::new(seen)),
            runtime: RuntimeVars::new(),
            overlay: EnvOverlay::new(),
            tokens,
            mock: Arc::new(Mutex::new(None)),
            capture: Arc::default(),
            last_sends: LastSends::default(),
            subscriptions: Arc::new(std::sync::Mutex::new(HashSet::new())),
            listed: Arc::new(std::sync::Mutex::new(Vec::new())),
            writes: crate::gate::WriteGate::default(),
            watcher: Arc::new(std::sync::Mutex::new(None)),
            load_slot: Arc::new(Mutex::new(())),
            ws_slots: Arc::new(tokio::sync::Semaphore::new(2)),
            grpc_slots: Arc::new(tokio::sync::Semaphore::new(2)),
            tool_router: Self::tool_router(),
        })
    }

    /// Accept `uri` only when it names an item the collection holds as it is now.
    async fn check_resource_uri(&self, uri: &str) -> Result<(), ErrorData> {
        let uri = uri.to_owned();
        let known = self
            .with_collection(move |c| {
                Ok(resources::parse(&uri, c.name()).is_some_and(|t| resources::exists(c, &t)))
            })
            .await
            .map_err(|e| self.scrub_error(ErrorData::internal_error(e, None)))?;
        if known {
            Ok(())
        } else {
            Err(ErrorData::invalid_params(
                "not an existing resource of this collection",
                None,
            ))
        }
    }

    /// A clone with its own empty watcher slot, for the notifier task: the task is owned by the
    /// handle in the real slot, so sharing that slot would make a reference cycle.
    pub(crate) fn without_watcher(&self) -> Self {
        let mut clone = self.clone();
        clone.watcher = Arc::new(std::sync::Mutex::new(None));
        clone
    }

    /// The gate counting mutating tool calls in flight.
    pub(crate) fn write_gate(&self) -> crate::gate::WriteGate {
        self.writes.clone()
    }

    /// Remember `listed` as what the client last saw; true when it differs from before.
    pub(crate) fn record_listing(&self, listed: Vec<String>) -> bool {
        let mut last = self.listed.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut *last, listed.clone()) != listed
    }

    /// The resource URIs the client is subscribed to.
    pub(crate) fn subscribed(&self) -> HashSet<String> {
        self.subscriptions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Add `redactor`'s values to those every later tool result is scrubbed of.
    pub(crate) fn remember(&self, redactor: &Redactor) {
        self.seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .merge(redactor);
    }

    /// Add `values` to those every later result is scrubbed of.
    pub(crate) fn learn(&self, values: Vec<String>) {
        let mut learned = Redactor::default();
        learned.add_values(values);
        self.remember(&learned);
    }

    /// A copy of the session redactor, so scrubbing does not hold the lock.
    /// It includes what an in-flight script has read, which the session learns only on return.
    pub(crate) fn seen(&self) -> Redactor {
        let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner()).clone();
        seen.add_values(self.runtime.tainted());
        seen
    }

    // Structured content is scrubbed as JSON and the text block rebuilt from it, as rmcp's
    // `CallToolResult::structured` builds it: scrubbing the text on its own would miss values
    // whose quotes it escapes.
    fn scrub(&self, response: CallToolResponse) -> CallToolResponse {
        let CallToolResponse::Complete(mut result) = response else {
            return response;
        };
        let seen = self.seen();
        if let Some(value) = result.structured_content.as_mut() {
            seen.scrub_json(value);
            result.content = vec![ContentBlock::text(value.to_string())];
        } else {
            for block in &mut result.content {
                if let ContentBlock::Text(text) = block {
                    text.text = seen.scrub(&text.text);
                }
            }
        }
        CallToolResponse::Complete(result)
    }

    /// `error` with every value seen this session scrubbed from its message and data.
    pub(crate) fn scrub_error(&self, mut error: ErrorData) -> ErrorData {
        let seen = self.seen();
        error.message = seen.scrub(&error.message).into();
        if let Some(data) = error.data.as_mut() {
            seen.scrub_json(data);
        }
        error
    }

    /// Reload the collection from disk, then run `f` on it. Core calls block on file IO, so
    /// both run on the blocking pool while this call holds the mutex for their whole duration.
    pub(crate) async fn with_collection<T, F>(&self, f: F) -> Result<T, String>
    where
        T: Send + 'static,
        F: FnOnce(&mut Collection) -> Result<T, String> + Send + 'static,
    {
        self.on_collection(None, f).await
    }

    /// Like [`Self::with_collection`] for a tool that changes files or git state: it also holds
    /// the repository lock, so it never lands mid-way through the app's pull or branch switch.
    pub(crate) async fn with_collection_write<T, F>(&self, f: F) -> Result<T, String>
    where
        T: Send + 'static,
        F: FnOnce(&mut Collection) -> Result<T, String> + Send + 'static,
    {
        let options = self.options.git_options().clone();
        self.on_collection(Some(options), f).await
    }

    // With git options, the repository lock is taken before the reload, so the tool sees the
    // tree as a finished pull or switch left it.
    async fn on_collection<T, F>(&self, lock: Option<GitOptions>, f: F) -> Result<T, String>
    where
        T: Send + 'static,
        F: FnOnce(&mut Collection) -> Result<T, String> + Send + 'static,
    {
        let mut guard = Arc::clone(&self.collection).lock_owned().await;
        tokio::task::spawn_blocking(move || {
            let _repo = match lock {
                Some(options) => Some(
                    repo_lock(guard.root(), REPO_LOCK_WAIT, &options)
                        .map_err(|_| REPO_BUSY.to_owned())?,
                ),
                None => None,
            };
            guard.reload();
            let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| f(&mut guard)));
            outcome.unwrap_or_else(|_| {
                // A panic can leave drafts that a reload keeps; reopening drops them.
                if let Ok(fresh) = Collection::open(guard.root()) {
                    *guard = fresh;
                }
                Err(PANICKED.to_owned())
            })
        })
        .await
        .map_err(|_| PANICKED.to_owned())?
    }

    /// Check where a pull or push would go, then run the sync `f`, both under one hold of the
    /// collection lock so no other tool call runs between them; the client's cancel stops `f`.
    async fn gated_sync<T, F>(
        &self,
        (direction, label, nothing): (SyncDirection, &'static str, &'static str),
        ct: CancellationToken,
        f: F,
    ) -> Result<T, String>
    where
        T: Send + 'static,
        F: FnOnce(&std::path::Path, &CancelFlag, &GitOptions) -> Result<T, String> + Send + 'static,
    {
        let options = self.options.git_options().clone();
        let (trust, inbox) = (self.trust.clone(), self.inbox.clone());
        let cancel = CancelFlag::new();
        let flag = cancel.clone();
        let watch = tokio::spawn(async move {
            ct.cancelled().await;
            flag.cancel();
        });
        let done = self
            .with_collection_write(move |c| {
                let root = c.root();
                let gate = (label, nothing);
                git::check_targets(root, direction, &options, &trust, inbox.as_ref(), gate)?;
                f(root, &cancel, &options)
            })
            .await;
        watch.abort();
        done
    }

    /// Run `f` on a fresh open of the global environments, one call at a time as collection
    /// writes are; nothing in the collection changes.
    pub(crate) async fn with_globals<T, F>(&self, f: F) -> Result<T, String>
    where
        T: Send + 'static,
        F: FnOnce(&mut GlobalEnvironments) -> Result<T, String> + Send + 'static,
    {
        let dir = self
            .options
            .global_environments_dir()
            .map(ToOwned::to_owned);
        self.with_collection(move |_| f(&mut envs::open_globals(dir.as_deref())?))
            .await
    }
}

/// Why an import link could not be fetched.
enum LinkError {
    /// The host policy refused it; the text already says what was and was not sent.
    Refused(String),
    /// Any other failure.
    Failed(String),
}

impl ApinataServer {
    /// The default environment's secret values, which recorded traffic may carry; a failure to
    /// resolve them names `outcome` in place of "nothing was sent".
    async fn capture_secrets(&self, outcome: &'static str) -> Result<Vec<String>, String> {
        let (options, store) = (Arc::clone(&self.options), Arc::clone(&self.store));
        let ctx = self
            .with_collection(move |c| {
                send::context(
                    c,
                    None,
                    &Default::default(),
                    &options,
                    store,
                    RuntimeVars::new(),
                    TokenCache::in_memory(),
                    EnvOverlay::new(),
                )
                .map_err(|e| match e.strip_suffix("; nothing was sent") {
                    Some(stripped) => format!("{stripped}; {outcome}"),
                    None => e,
                })
            })
            .await?;
        Ok(ctx.secret_values())
    }

    /// Fetch an import link under the host-trust policy, with the proxy, CA and insecure flag
    /// sends use. A host that is not trusted files an approval under the request label `label`;
    /// `what` names the link in any other failure.
    async fn fetch_import(&self, url: &str, what: &str, label: &str) -> Result<Vec<u8>, String> {
        (self.fetch_link(url, what, label).await).map_err(|e| match e {
            LinkError::Refused(text) | LinkError::Failed(text) => text,
        })
    }

    /// `fetch_import`, with a host refusal kept apart from any other failure.
    async fn fetch_link(&self, url: &str, what: &str, label: &str) -> Result<Vec<u8>, LinkError> {
        // Read the trust file first so a host approved a moment ago passes.
        self.trust.refresh();
        let policy = self.trust.policy();
        let mut fetch = SourceFetch::default();
        if let Some(settings) = self.options.network_settings() {
            fetch = fetch.network(settings.clone());
        }
        fetch.insecure = self.options.is_insecure();
        let fetch = fetch.host_policy(move |host| policy(host));
        fetch_source(url, &fetch).await.map_err(|e| match e {
            FetchError::HostNotAllowed { host, hop } => LinkError::Refused(
                self.trust
                    .refuse_fetch(&host, hop, label, self.inbox.as_ref()),
            ),
            FetchError::PacNotAllowed { host, hop } => LinkError::Refused(
                self.trust
                    .refuse_pac_fetch(&host, hop, label, self.inbox.as_ref()),
            ),
            other => LinkError::Failed(format!("cannot fetch {what}: {other}")),
        })
    }

    /// The contract a send or run checks against; `None` when checking is off. An `Err` is the
    /// whole tool error.
    async fn contract_for(&self, wanted: Option<bool>) -> Result<Option<Contract>, String> {
        const UNSENT: &str = "nothing was sent";
        let found = self
            .with_collection(move |c| {
                contract::find(c, wanted).map_err(|e| format!("{e}; {UNSENT}"))
            })
            .await?;
        let url = match found {
            Found::Off => return Ok(None),
            Found::Loaded(contract) => return Ok(Some(contract)),
            Found::Link(url) => url,
        };
        // The link goes through the host approval a send to that host would. A refusal says
        // itself which hops went out, so only another failure gets the ending.
        let bytes = self
            .fetch_link(&url, "the OpenAPI description", CONTRACT_LABEL)
            .await
            .map_err(|e| match e {
                LinkError::Refused(text) => text,
                LinkError::Failed(text) => format!("{text}; {UNSENT}"),
            })?;
        self.with_collection(move |c| {
            Contract::parse(c, &bytes)
                .map(Some)
                .map_err(|e| format!("{e}; {UNSENT}"))
        })
        .await
    }

    // One token action, then the fresh status, as the app's token panel does. The reply is built
    // from the status alone; errors go through the send's messages and host refusals.
    async fn token_action(
        &self,
        args: OAuth2TokenArgs,
        ct: CancellationToken,
    ) -> Result<OAuth2TokenDoc, String> {
        let (options, store) = (Arc::clone(&self.options), Arc::clone(&self.store));
        let (runtime, tokens) = (self.runtime.clone(), self.tokens.clone());
        let overlay = self.overlay.clone();
        let (raw, action) = (args.path.clone(), args.action);
        let (ctx, owned) = self
            .with_collection(move |c| {
                let env = args.environment.as_deref();
                let ctx = send::context(
                    c, env, &args.vars, &options, store, runtime, tokens, overlay,
                )?;
                Ok((ctx, oauth2::Owned::of(c, &args.path)?))
            })
            .await?;
        let target = owned.target();
        if !apinata_core::is_oauth2(target, &ctx) {
            return Err(OAuth2Error::NotOAuth2.to_string());
        }
        // Registered first, so a refusal quoting a secret is scrubbed.
        if let Some(file) = owned.file() {
            self.learn(assertion_sensitive_values(file, &ctx));
        }
        self.tokens.load().await;
        let cancel = CancelHandle::new();
        let watcher = {
            let (ct, cancel) = (ct.clone(), cancel.clone());
            tokio::spawn(async move {
                ct.cancelled().await;
                cancel.cancel();
            })
        };
        let acted = match action {
            TokenAction::Status => Ok(None),
            TokenAction::Fetch => {
                self.trust.refresh();
                let how = AuthorizeOptions::new();
                let fetched = self.exec.fetch_token(target, &ctx, &how, &cancel).await;
                fetched.map(|_| None)
            }
            TokenAction::Refresh => {
                self.trust.refresh();
                let refreshed = self.exec.refresh_token(target, &ctx, &cancel).await;
                refreshed.map(|_| None)
            }
            TokenAction::Clear => apinata_core::clear_oauth2_token(target, &ctx)
                .await
                .map(Some),
        };
        watcher.abort();
        if ct.is_cancelled() {
            return Err(OAuth2Error::Cancelled.to_string());
        }
        // A token request lists its hidden characters whether or not a token came back.
        let hidden = match action {
            TokenAction::Fetch | TokenAction::Refresh => {
                apinata_core::oauth2_token_warnings(target, &ctx)
            }
            TokenAction::Status | TokenAction::Clear => Vec::new(),
        };
        let removed = acted.map_err(|e| match e {
            OAuth2Error::Exec(e) => {
                let label = owned.label(&raw);
                let refused = (self.trust).refusal(&e, label, self.inbox.as_ref(), &self.seen());
                with_warnings(refused, &hidden, &self.seen())
            }
            OAuth2Error::Cancelled => OAuth2Error::Cancelled.to_string(),
            e => with_warnings(oauth2::message(&e, &owned, &ctx), &hidden, &self.seen()),
        })?;
        let status = apinata_core::oauth2_status(target, &ctx)
            .map_err(|e| oauth2::message(&e, &owned, &ctx))?;
        let mut doc = oauth2::doc(action, status, removed, &self.tokens.persistence());
        doc.warnings = send_time_warnings(&hidden, &self.seen());
        Ok(doc)
    }
}

/// What the agent is told at `initialize`: what is served, where to start, and what the user
/// must approve.
const INSTRUCTIONS: &str = "Apinata serves one API collection of YAML request files. Start \
    with get_collection or list_items, read a request with read_request before changing it \
    with update_request, and send with send_request or run_folder. Sending to a host that is \
    not local, running a script, and starting a capture with capture_start need the user's \
    approval in the Apinata app; a refusal says so, and the call can be retried once \
    approved. A JavaScript assertion is reported skipped until the user approves it in the app. \
    A value shown as `<secret>`, `<redacted>` or `[redacted]` was masked and is not the real \
    value: an entry \
    sent back to an update tool exactly as read keeps what is stored, and a marker anywhere \
    else in text to be written is refused, so give such a value as a `{{variable}}`. \
    Arguments are size limited: a path takes at most 4096 bytes, an \
    environment name 256 bytes, any other name 1024 bytes, a URL or a \
    short text such as a description 64 KiB, any other text 2 MiB, and one call 8 MiB of text \
    in all; a refusal names the argument and its limit. A longer value a file already holds \
    can be read and sent back unchanged.";

#[tool_router]
impl ApinataServer {
    #[tool(
        description = "Describe the served collection: its name, root directory, environments, \
                       the default environment and any files that failed to load.",
        annotations(read_only_hint = true)
    )]
    async fn get_collection(&self) -> Result<Json<CollectionInfo>, String> {
        let options = Arc::clone(&self.options);
        self.with_collection(move |collection| {
            let default_environment = options.environment_for(collection, None);
            Ok(Json(CollectionInfo {
                name: collection.name().to_owned(),
                root: collection.root().display().to_string(),
                environments: collection
                    .environments()
                    .iter()
                    .map(|env| env.name().to_owned())
                    .collect(),
                default_environment,
                load_errors: collection
                    .load_errors()
                    .iter()
                    .map(ToString::to_string)
                    .collect(),
            }))
        })
        .await
    }

    #[tool(
        description = "List the collection's folders, requests and other items as a tree, in the \
                       order the app shows them. A file that fails to load is listed with kind \
                       `broken` and an `error` saying why; a folder whose `folder.yml` fails \
                       carries an `error` too. Give `path` to list one folder. On a large \
                       collection page instead of listing everything: call with `depth` 1 \
                       first (direct items only; each folder then has a `child_count` and no \
                       `items`), then drill into a folder with `path`. `limit` (at most 500) and \
                       `offset` page a folder's direct items; the reply then has `total` and \
                       `has_more`, and while `has_more` is true call again with `offset` \
                       raised by the page size.",
        annotations(read_only_hint = true)
    )]
    async fn list_items(
        &self,
        Parameters(args): Parameters<ListItemsArgs>,
    ) -> Result<Json<ItemList>, String> {
        self.with_collection(move |collection| items::list(collection, &args).map(Json))
            .await
    }

    #[tool(
        description = "Search the text of the collection's requests (names, URLs, path params, \
                       headers, bodies, scripts and docs) and its folder and collection \
                       scripts. Matching ignores letter case unless \
                       `case` is true, and `query` is literal text unless `regex` is true, \
                       when it is an ECMAScript regular expression (one that is invalid \
                       or needs too much work is an error). Returns at most 500 hits in tree order, with `capped` set when \
                       more matched. To read past 500, give `limit` and `offset`: the reply \
                       then has `total` and `has_more` instead of `capped`, and while \
                       `has_more` is true call again with `offset` raised by the page size. Variables are matched as written, and secret \
                       variable values are never searched.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn search(
        &self,
        Parameters(args): Parameters<SearchArgs>,
    ) -> Result<Json<SearchDoc>, String> {
        self.with_collection(move |c| search::search(c, &args).map(Json))
            .await
    }

    #[tool(
        description = "Check the collection without sending anything: undefined variables, \
                       missing files and certificates, script syntax errors, unparsable \
                       items and duplicate sequence numbers. `env` limits the check to one \
                       environment (an unknown one is an error). Returns the same JSON as \
                       `apinata check --json`. A secret that has a stored value is not reported; secret values are never returned.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn check_collection(
        &self,
        Parameters(args): Parameters<CheckArgs>,
    ) -> Result<Json<serde_json::Map<String, serde_json::Value>>, String> {
        let store = Arc::clone(&self.store);
        self.with_collection(move |c| check::check(c, &args, store).map(Json))
            .await
    }

    #[tool(
        description = "Find and replace text across the collection's requests (names, URLs, \
                       path params, headers, bodies, scripts and docs) and its folder and \
                       collection scripts. dry_run defaults to \
                       true: nothing is written until dry_run is false, and a dry run returns \
                       the hits a real run would change. Matching ignores letter case unless \
                       `case` is true, and `pattern` is literal text unless `regex` is true, \
                       when it is an ECMAScript regular expression whose `$1` groups work in \
                       `replacement` (one that is invalid or needs too much work is an \
                       error). Secret variable values are \
                       never matched. Edits go through the same writer as the editor, so \
                       unchanged bytes stay identical. Changed scripts get new hashes and ask \
                       the user to trust them again. Files with unsaved edits in the app \
                       are not visible: only the files are read, and the app skips those.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    /// Notifies a list change even on a dry run: over-notifying is intended and harmless.
    async fn replace(
        &self,
        Parameters(args): Parameters<ReplaceArgs>,
    ) -> Result<Json<ReplaceDoc>, String> {
        self.with_collection_write(move |c| replace::replace(c, &args).map(Json))
            .await
    }

    #[tool(
        description = "List the hosts this collection may send to without approval (trusted) \
                       and the hosts the user refused (denied), as the Apinata app keeps them.",
        annotations(read_only_hint = true)
    )]
    async fn list_trusted_hosts(&self) -> Json<TrustedHosts> {
        self.trust.refresh();
        Json(self.trust.lists())
    }

    #[tool(
        description = "Start a mock server on 127.0.0.1 that answers with the collection's \
                       saved response examples, and return its URL, routes and usable fault \
                       scenarios. `scenario` makes every request slow, flaky or rate limited \
                       as the collection's scenario of that name says. Only one mock runs at \
                       a time; stop it with `mock_stop`.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = false
        )
    )]
    async fn mock_start(
        &self,
        Parameters(args): Parameters<MockStartArgs>,
    ) -> Result<Json<MockStarted>, String> {
        // Held through `start` so two racing calls cannot both bind.
        let mut slot = self.mock.lock().await;
        if let Some(running) = slot.as_ref() {
            return Err(format!(
                "a mock server is already running at http://{}; call mock_stop first",
                running.addr()
            ));
        }
        let (options, store) = (Arc::clone(&self.options), Arc::clone(&self.store));
        let env = args.env.clone();
        // Fresh runtime state: script-set variables never reach mock routes.
        let ctx = self
            .with_collection(move |c| {
                send::context(
                    c,
                    env.as_deref(),
                    &Default::default(),
                    &options,
                    store,
                    RuntimeVars::new(),
                    TokenCache::in_memory(),
                    EnvOverlay::new(),
                )
                .map_err(|e| match e.strip_suffix("; nothing was sent") {
                    Some(stripped) => stripped.to_owned(),
                    None => e,
                })
            })
            .await?;
        let mut mock_options = MockOptions::new().port(args.port.unwrap_or(0));
        if let Some(ms) = args.delay_ms {
            mock_options = mock_options.delay_ms(ms);
        }
        mock_options = mock_options.scenario(args.scenario);
        if let Some(seed) = args.seed {
            mock_options = mock_options.seed(seed);
        }
        // Route paths and warnings quote resolved URLs, so register every secret before reporting.
        let mut secrets = Redactor::default();
        secrets.add_values(ctx.secret_values());
        self.remember(&secrets);
        let guard = self.collection.lock().await;
        let handle = match core_mock::start(&guard, &ctx, mock_options).await {
            Ok(handle) => handle,
            // A bad scenario name comes back with the names that would work.
            Err(e @ (MockError::UnknownScenario(_) | MockError::InvalidScenario { .. })) => {
                let names = core_mock::scenario_names(&guard);
                return Err(if names.is_empty() {
                    format!("{e}; the collection declares none")
                } else {
                    format!("{e}; usable scenarios: {}", names.join(", "))
                });
            }
            Err(e) => return Err(e.to_string()),
        };
        drop(guard);
        let started = MockStarted {
            url: format!("http://{}", handle.addr()),
            routes: handle.routes().iter().map(Into::into).collect(),
            warnings: handle.warnings().to_vec(),
            scenarios: handle.scenarios(),
        };
        *slot = Some(handle);
        Ok(Json(started))
    }

    #[tool(
        description = "List the requests the running mock server has answered, oldest first, \
                       each with the fault scenario it ran under and the fault injected. Pass \
                       the previous result's `next` as `since` to see only newer ones.",
        annotations(read_only_hint = true)
    )]
    async fn mock_hits(
        &self,
        Parameters(args): Parameters<MockHitsArgs>,
    ) -> Result<Json<MockHits>, String> {
        // The lock is held only long enough to copy the log.
        let (log, refused, unread) = self
            .mock
            .lock()
            .await
            .as_ref()
            .map(|h| (h.hits(), h.refused_connections(), h.unread_answers()))
            .ok_or_else(|| "no mock server is running".to_owned())?;
        Ok(Json(mock::hits_since(
            log,
            args.since.unwrap_or(0),
            refused,
            unread,
        )))
    }

    #[tool(
        description = "Stop the running mock server and release its port.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = false
        )
    )]
    async fn mock_stop(&self) -> Result<Json<MockStopped>, String> {
        // Taking the handle out means a concurrent `mock_hits` sees nothing running.
        let handle = self
            .mock
            .lock()
            .await
            .take()
            .ok_or_else(|| "no mock server is running".to_owned())?;
        let stopped = MockStopped {
            url: format!("http://{}", handle.addr()),
            hits: handle.hits().len(),
        };
        handle.stop().await;
        Ok(Json(stopped))
    }

    #[tool(
        description = "Start a loopback capture proxy on 127.0.0.1 that records the HTTP traffic \
                       sent through it to the listed hosts, for at most `minutes`. The first \
                       call files an approval in the Apinata app and starts nothing; after the \
                       user approves, call again with the same arguments. Each approval starts \
                       one capture. With `upstream` it is a reverse proxy in front of that URL; \
                       without, a forward HTTP proxy through which HTTPS passes unrecorded. Only \
                       one capture runs at a time.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = true
        )
    )]
    async fn capture_start(
        &self,
        Parameters(args): Parameters<CaptureStartArgs>,
    ) -> Result<Json<CaptureStarted>, String> {
        let hosts: Vec<&str> = args.hosts.iter().map(String::as_str).collect();
        let minutes = args.minutes.unwrap_or(capture::DEFAULT_MINUTES);
        let req = CaptureRequest::new(&hosts, minutes, args.upstream.as_deref())
            .map_err(|e| e.to_string())?;
        // Held through `start` so two racing calls cannot both take a grant and bind.
        let mut session = self.capture.lock().await;
        if session.live().await {
            return Err(capture::CAPTURE_RUNNING.to_owned());
        }
        let Some(inbox) = self.inbox.as_ref() else {
            return Err("no approval directory; no capture was requested".to_owned());
        };
        // Recorded traffic may carry the default environment's secrets, so they are learned
        // before a grant is spent; every later result is scrubbed of them.
        self.learn(self.capture_secrets("no capture was started").await?);

        // A host denied since the approval wins: the grant is left untaken to expire on its own.
        if self.trust.denies_any(&req.hosts) {
            return Err(capture::CAPTURE_DENIED.to_owned());
        }
        // Only a grant for an entry this server filed, matching these exact arguments, starts a
        // capture, and taking it deletes it, so one approval starts one capture.
        let root = self.options.root();
        let mut granted = None;
        for (at, entry) in session.filed.iter().enumerate().rev() {
            if inbox
                .take_capture_grant(entry, root, &req)
                .map_err(|e| e.to_string())?
            {
                granted = Some(at);
                break;
            }
        }
        let Some(at) = granted else {
            return match self.trust.request_capture(inbox, &req) {
                Ok(Filing::Written(path)) => {
                    session.filed.push(path);
                    Err(capture::CAPTURE_REQUESTED.to_owned())
                }
                Ok(Filing::Pending) => Err(capture::CAPTURE_PENDING.to_owned()),
                Ok(Filing::Denied) => Err(capture::CAPTURE_DENIED.to_owned()),
                Ok(_) => Err(
                    "the approval request could not be filed; no capture was requested".to_owned(),
                ),
                Err(e) => Err(format!(
                    "the approval request could not be filed ({e}); no capture was requested"
                )),
            };
        };
        session.filed.remove(at);

        // Core's capture has no interception: HTTPS through the forward proxy is tunnelled unrecorded.
        let limit = Duration::from_secs(u64::from(req.minutes) * 60);
        let mut options = CaptureOptions::new()
            .port(args.port.unwrap_or(0))
            .allow_hosts(req.hosts.clone())
            .time_limit(limit);
        if let Some(upstream) = &req.upstream {
            options = options.upstream(upstream.clone());
        }
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = Arc::clone(&events);
        let handle = core_capture::start(options, move |event| {
            if !matches!(event, CaptureEvent::Exchange(_)) {
                log.lock().unwrap_or_else(|e| e.into_inner()).push(event);
            }
        })
        .await
        .map_err(|e| {
            format!(
                "{e}; no capture was started, and its approval was used, so a new approval \
                 is needed"
            )
        })?;
        let proxy = format!("http://{}", handle.addr());
        let started = CaptureStarted {
            how_to_use: capture::how_to_use(&proxy, req.upstream.is_some()),
            proxy,
            hosts: req.hosts,
            upstream: req.upstream,
            expires_at: crate::ws::stamp(SystemTime::now() + limit),
        };
        session.events = events;
        session.last.clear();
        session.last_har.clear();
        session.running = Some(handle);
        Ok(Json(started))
    }

    #[tool(
        description = "Read the capture's recorded exchanges, oldest first, `limit` (1 to 50, \
                       default 20) from `offset`, with its tunnels, refusals and limits. \
                       Credentials and known secrets are masked and bodies cut at 4 KiB. After \
                       capture_stop it reads the stopped recording.",
        annotations(read_only_hint = true)
    )]
    async fn capture_read(
        &self,
        Parameters(args): Parameters<CaptureReadArgs>,
    ) -> Result<Json<CaptureRead>, String> {
        let session = self.capture.lock().await;
        let events = session
            .events
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        // A capture the time limit ended keeps its handle until stopped, but records no more.
        let (running, exchanges) = match &session.running {
            Some(handle) => (capture::stopped_by(&events) == "tool", handle.exchanges()),
            None if !session.last_har.is_empty() => (false, session.last.clone()),
            None => return Err(capture::NO_CAPTURE.to_owned()),
        };
        drop(session);
        capture::read(&args, running, &exchanges, &events, &self.seen()).map(Json)
    }

    #[tool(
        description = "Stop the running capture, close its port, and keep its recording to read \
                       or to import with capture_import. Returns how many exchanges, tunnels \
                       and refusals it saw and whether the tool or the time limit stopped it.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = false
        )
    )]
    async fn capture_stop(&self) -> Result<Json<CaptureStopped>, String> {
        let mut session = self.capture.lock().await;
        if session.running.is_none() && session.last_har.is_empty() {
            return Err(capture::NO_CAPTURE.to_owned());
        }
        session.finish().await;
        // Read after the stop: an expiry fires before it returns or never.
        let events = session
            .events
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        Ok(Json(capture::stopped(session.last.len(), &events)))
    }

    #[tool(
        description = "Import the stopped capture's recording into the collection as requests, \
                       one new folder in `into` (`imports` when absent), named `name` or after \
                       the recording. Needs a stopped capture with at least one exchange. \
                       Returns what import_collection returns.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn capture_import(
        &self,
        Parameters(args): Parameters<CaptureImportArgs>,
    ) -> Result<Json<ImportedCollections>, String> {
        let har = capture::importable(&*self.capture.lock().await)?.to_owned();
        // Core redacted credentials by name only; a known secret sent under an ordinary name is
        // masked by value here, exactly as the app's capture import masks it.
        let secrets = self.capture_secrets("nothing was imported").await?;
        let har = apinata_core::scrub_secret_values(&har, &secrets);
        // The recording goes through import_collection's own HAR path, so placement, secret
        // handling and its errors are the same as importing a HAR file.
        let import: ImportCollectionArgs = serde_json::from_value(serde_json::json!({
            "text": har, "format": "har", "into": args.into, "name": args.name,
        }))
        .map_err(|e| e.to_string())?;
        let plan = import_collection::plan(&import)?;
        let bundles = import_collection::parse(&plan, har.as_bytes(), None, None)?;
        let store = Arc::clone(&self.store);
        self.with_collection_write(move |c| {
            import_collection::place(c, &plan, &bundles, store.as_ref()).map(Json)
        })
        .await
    }

    #[tool(
        description = "List the cookies this session's sends have stored: name, domain, path, \
                       expiry (unix seconds) and flags. Values are never shown.",
        annotations(read_only_hint = true)
    )]
    async fn list_cookies(&self) -> Json<CookieList> {
        Json(cookies::list(self.exec.cookies()))
    }

    #[tool(
        description = "List the runtime variables captured from responses this session, by \
                       name; `value` is null for one holding undefined.",
        annotations(read_only_hint = true)
    )]
    async fn list_runtime_variables(&self) -> Json<RuntimeVarList> {
        let variables = self
            .runtime
            .entries()
            .iter()
            .map(|v| RuntimeVarDoc {
                name: v.name().to_owned(),
                value: v.value().map(str::to_owned),
            })
            .collect();
        Json(RuntimeVarList { variables })
    }

    #[tool(
        description = "Set a runtime variable for this session, as a response capture would, so \
                       the next send_request or run_folder resolves `{{name}}` to `value`. It \
                       changes no file and no secret, and lasts until cleared or the server \
                       stops. The result names the variable and never repeats the value.",
        annotations(
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn set_runtime_variable(
        &self,
        Parameters(args): Parameters<SetRuntimeArgs>,
    ) -> Result<Json<RuntimeVarSet>, ErrorData> {
        // A name outside the shared variable-name rule is a caller mistake, not a tool failure.
        if let Some(problem) = apinata_core::variable_name_problem(&args.name) {
            return Err(self.scrub_error(ErrorData::invalid_params(problem, None)));
        }
        let replaced = self.runtime.entries().iter().any(|v| v.name() == args.name);
        self.runtime.set_text(args.name.clone(), args.value);
        Ok(Json(RuntimeVarSet {
            name: args.name,
            replaced,
        }))
    }

    #[tool(
        description = "Remove the named runtime variables, or every one when `names` is absent, \
                       so lower layers show through again. Returns how many were removed.",
        annotations(destructive_hint = true, open_world_hint = false)
    )]
    async fn clear_runtime_variables(
        &self,
        Parameters(args): Parameters<ClearRuntimeArgs>,
    ) -> Json<RuntimeVarsCleared> {
        let cleared = match args.names {
            Some(names) => names.iter().filter(|n| self.runtime.unset(n)).count(),
            None => {
                let all = self.runtime.len();
                self.runtime.clear();
                all
            }
        };
        Json(RuntimeVarsCleared { cleared })
    }

    #[tool(
        description = "Remove the cookies stored for `domain`, or every cookie when `domain` is \
                       absent. Returns how many were removed.",
        annotations(destructive_hint = true, open_world_hint = false)
    )]
    async fn clear_cookies(&self, Parameters(args): Parameters<ClearArgs>) -> Json<Cleared> {
        Json(cookies::clear(self.exec.cookies(), args.domain.as_deref()))
    }

    #[tool(
        description = "Store one cookie in this session's jar as if a response from `url` had \
                       set it; later sends to a matching domain and path carry it. Contacts no \
                       host. `domain` widens it to that domain and its subdomains and must be \
                       the URL's host or a parent of it; `path` defaults to the URL's \
                       directory; `expires` is unix seconds, absent for a session cookie. The \
                       result describes the cookie as list_cookies does, never with its value.",
        annotations(
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn set_cookie(
        &self,
        Parameters(args): Parameters<SetArgs>,
    ) -> Result<Json<CookieSet>, String> {
        cookies::set(self.exec.cookies(), args)
            .map(Json)
            .map_err(|e| self.seen().scrub(&e))
    }

    #[tool(
        description = "Delete the one cookie with this domain, path and name, as list_cookies \
                       shows them. `removed` is false when nothing matched.",
        annotations(destructive_hint = true, open_world_hint = false)
    )]
    async fn delete_cookie(&self, Parameters(args): Parameters<DeleteArgs>) -> Json<CookieDeleted> {
        Json(cookies::delete(self.exec.cookies(), &args))
    }

    #[tool(
        description = "Read one request file of any kind: method, URL, params, \
                       headers, body, auth, variables, assertions, settings, docs, tags and \
                       seq. Values are as written, variables unresolved, except that a secret \
                       value the session knows shows as `<secret>`. `query_mismatch` is \
                       present when the URL's query and the enabled query params disagree, \
                       naming the params; the URL's query is what a send uses. `examples` \
                       lists the saved response examples (name, description, status), when \
                       there are any. A WebSocket, Socket.IO, gRPC or MCP request has no \
                       params, body or settings; it has its own object instead, present only \
                       for that kind: `websocket` (`settings` in milliseconds and the saved \
                       `messages`), `socketio` (`path`, `namespace`, `connect_auth`, \
                       `settings` and the saved events as `messages`), `grpc` (`method`, \
                       `method_type`, `proto_path` and the saved `messages`; its metadata is \
                       `headers`) or `mcp` (`transport`, the local `command` with its `args`, \
                       `cwd` and `env`, `settings` and the saved `calls`; an HTTP MCP server \
                       uses `url`, `headers` and `auth`).",
        annotations(read_only_hint = true)
    )]
    async fn read_request(
        &self,
        Parameters(args): Parameters<PathArgs>,
    ) -> Result<Json<RequestDoc>, String> {
        self.with_collection(move |collection| reads::request(collection, &args.path).map(Json))
            .await
    }

    #[tool(
        description = "Write one request as code, resolved against an environment and `vars` \
                       as send_request would be, without sending it. `target` is one of the \
                       ids `apinata gen` takes, such as `curl` or `python-requests`; an \
                       unknown one lists them. Secret values appear as `<secret>`. A missing \
                       variable is an error. An OAuth 2.0 token is used only if already cached; fetch one with \
                       oauth2_token. \
                       `warnings` lists what the snippet cannot reproduce, such as scripts \
                       that are not run; it is empty otherwise.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn generate_code(
        &self,
        Parameters(args): Parameters<GenerateArgs>,
        ct: CancellationToken,
    ) -> Result<Json<GeneratedCode>, String> {
        let target = generate::target(&args.target)?;
        let (options, store) = (Arc::clone(&self.options), Arc::clone(&self.store));
        let (runtime, tokens) = (self.runtime.clone(), self.tokens.clone());
        let overlay = self.overlay.clone();
        let (ctx, file) = self
            .with_collection(move |c| {
                let env = args.environment.as_deref();
                let ctx = send::context(
                    c, env, &args.vars, &options, store, runtime, tokens, overlay,
                )?;
                Ok((ctx, send::request_file(c, &args.path)?))
            })
            .await?;
        // Registered first, so an error quoting a secret is scrubbed.
        let mut learned = Redactor::default();
        learned.add_values(assertion_sensitive_values(&file, &ctx));
        self.remember(&learned);
        let resolved = match generate::resolve_once(&file, &ctx) {
            // A token may sit in the on-disk cache but not in memory: load it from the cache
            // only, so generating code never fetches one, then resolve again.
            Err(e) if generate::needs_cached_token(&e) => {
                let how = AuthorizeOptions::new().cache_only(true);
                let cancel = CancelHandle::new();
                let watcher = {
                    let (ct, cancel) = (ct.clone(), cancel.clone());
                    tokio::spawn(async move {
                        ct.cancelled().await;
                        cancel.cancel();
                    })
                };
                let prepared = self.exec.prepare_auth(&file, &ctx, &how, &cancel).await;
                watcher.abort();
                prepared.map_err(|e| send::oauth2_message(&e, &file, &ctx))?;
                generate::resolve_once(&file, &ctx)
            }
            result => result,
        }
        .map_err(|e| send::resolve_message(&e, &file, &ctx))?;
        let mut found = Redactor::default();
        let code = generate::render(&resolved, target, &mut found);
        self.remember(&found);
        // The session's own redactor scrubs what earlier tools learned as well.
        let code = self.seen().scrub(&code);
        Ok(Json(GeneratedCode {
            target: target.id().to_owned(),
            code,
            warnings: resolved
                .warnings()
                .iter()
                .map(ToString::to_string)
                .collect(),
        }))
    }

    #[tool(
        description = "Fetch a GraphQL request's schema by introspection: the request is \
                       resolved against an environment and `vars` as send_request would be \
                       (auth, headers, network settings and the session's cookie jar), then \
                       the standard introspection query is POSTed to its URL. Returns the root \
                       type names, the type count and the schema as SDL (`format` `sdl`, the \
                       default) or the introspection answer as received (`json`), cut to \
                       `max_bytes` (32 KiB default, 1 MiB at most). An error status, a body \
                       that is not JSON or a GraphQL `errors` answer is an error. Only local \
                       hosts and hosts the user trusts are sent to; others need the user's \
                       approval in the Apinata app, which also lets send_request reach them.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = true
        )
    )]
    async fn graphql_schema(
        &self,
        Parameters(args): Parameters<GraphqlSchemaArgs>,
        ct: CancellationToken,
    ) -> Result<Json<GraphqlSchemaDoc>, String> {
        let format = graphql::format(args.format.as_deref())?;
        let (options, store) = (Arc::clone(&self.options), Arc::clone(&self.store));
        let (runtime, tokens) = (self.runtime.clone(), self.tokens.clone());
        let overlay = self.overlay.clone();
        let (item, max_bytes) = (args.path.clone(), args.max_bytes);
        let (ctx, file) = self
            .with_collection(move |c| {
                let env = args.environment.as_deref();
                let ctx = send::context(
                    c, env, &args.vars, &options, store, runtime, tokens, overlay,
                )?;
                Ok((ctx, send::request_file(c, &args.path)?))
            })
            .await?;
        self.trust.refresh();
        // Registered before anything is decided, so a refusal quoting a secret is scrubbed.
        let mut early = Redactor::default();
        early.add_values(assertion_sensitive_values(&file, &ctx));
        self.remember(&early);
        // The send guard registers the resolved request's secrets and refuses a fronted `Host`;
        // the schema executor shares the send executor's jar and host policy, with the schema
        // body limit so a large answer is read whole.
        let guard: IntrospectGuard = {
            let seen = Arc::clone(&self.seen);
            Arc::new(move |req| run::host_guard(req, &seen))
        };
        let exec = Executor::new(
            self.exec_options
                .clone()
                .max_body_bytes(Some(SCHEMA_BODY_LIMIT)),
        )
        .map_err(|e| e.to_string())?;
        let cancel = CancelHandle::new();
        let watcher = {
            let (ct, cancel) = (ct.clone(), cancel.clone());
            tokio::spawn(async move {
                ct.cancelled().await;
                cancel.cancel();
            })
        };
        let options = IntrospectOptions::new().guard(guard);
        let result = introspect(&exec, &file, &ctx, &options, &cancel).await;
        watcher.abort();
        // The placed token and signatures join the session redactor before any text is shown,
        // since the server may echo them in the answer or an error.
        let mut placed = Redactor::default();
        placed.add_values(match &result {
            Ok(answer) => answer.derived_credentials(),
            Err(e) => e.derived_credentials(),
        });
        self.remember(&placed);
        if ct.is_cancelled() {
            return Err("cancelled; the request may not have been sent".to_owned());
        }
        let seen = self.seen();
        match result {
            Ok(answer) => graphql::doc(&answer, format, max_bytes, &seen).map(Json),
            Err(e) => Err(graphql::message(
                e.into_error(),
                &item,
                &file,
                &ctx,
                &self.trust,
                self.inbox.as_ref(),
                &seen,
            )),
        }
    }

    #[tool(
        description = "Open a WebSocket request, send its saved messages and any `text`, \
                       collect what arrives, then close the socket; no socket outlives the \
                       call. The request is resolved against an environment and `vars` as \
                       send_request would be. `messages` `all` (the default) sends every saved \
                       message whose data is not blank; a list of titles sends those; `[]` \
                       sends none. Collecting stops at the first of `until.count` received \
                       messages (200 by default, at most 200), `until.idle_ms` without one \
                       (2000 by default, at most 10000), `until.max_ms` in all (30000 by \
                       default, at most 60000) or a close. Each event's data is cut to 16 KiB \
                       and events past 256 KiB in all are counted in `dropped`. At most two \
                       exchanges run at once. Only local hosts and hosts the user trusts are \
                       connected to; others need the user's approval in the Apinata app, as \
                       for send_request.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = true
        )
    )]
    async fn ws_exchange(
        &self,
        Parameters(args): Parameters<WsExchangeArgs>,
        ct: CancellationToken,
    ) -> Result<Json<WsExchangeDoc>, String> {
        let Ok(_slot) = Arc::clone(&self.ws_slots).try_acquire_owned() else {
            return Err(
                "two ws_exchange calls are already running; retry when one has finished; \
                 nothing was sent"
                    .to_owned(),
            );
        };
        let (options, store) = (Arc::clone(&self.options), Arc::clone(&self.store));
        let (runtime, tokens) = (self.runtime.clone(), self.tokens.clone());
        let overlay = self.overlay.clone();
        let (env, vars, item) = (
            args.environment.clone(),
            args.vars.clone(),
            args.path.clone(),
        );
        let (ctx, file) = self
            .with_collection(move |c| {
                let ctx = send::context(
                    c,
                    env.as_deref(),
                    &vars,
                    &options,
                    store,
                    runtime,
                    tokens,
                    overlay,
                )?;
                Ok((ctx, send::request_file(c, &item)?))
            })
            .await
            .map_err(|e| self.seen().scrub(&e))?;
        // Registered before anything is decided, so a refusal quoting a secret is scrubbed.
        let mut early = Redactor::default();
        early.add_values(assertion_sensitive_values(&file, &ctx));
        self.remember(&early);
        let fail = |e: String| self.seen().scrub(&e);
        let stops = ws::stops(&args.until).map_err(fail)?;
        let chosen = ws::chosen(&file, args.messages.as_ref()).map_err(fail)?;
        self.trust.refresh();
        let target = prepare_ws(&file, &ctx).map_err(|e| {
            // Without a token nothing resolves, so the hidden characters are looked for apart.
            let unsent = match &e {
                ResolveError::OAuth2NoToken { .. } => unsent_hidden_warnings(&file, &ctx),
                _ => Vec::new(),
            };
            let error = fail(send::resolve_message(&e, &file, &ctx));
            with_warnings(error, &unsent, &self.seen())
        })?;
        // Auth secrets and placed tokens join the session before connecting, so a later
        // call's text that echoes them is scrubbed even where its own request hid nothing.
        self.learn(target.hidden_values());
        if let Some(refused) = run::host_guard(target.request(), &self.seen) {
            return Err(with_warnings(
                fail(refused),
                &target.warnings(),
                &self.seen(),
            ));
        }
        let session = self
            .exec
            .connect_ws(&target, WsOptions::new())
            .await
            .map_err(|e| {
                let seen = self.seen();
                let error = seen.scrub(&self.trust.refusal(
                    &e,
                    &args.path,
                    self.inbox.as_ref(),
                    &seen,
                ));
                with_warnings(error, &target.warnings(), &seen)
            })?;
        // A message that does not resolve is already an Error event, so sending goes on; a
        // closed or stalled socket ends the sending and collect reports why.
        'send: {
            for &index in &chosen {
                match session.send_saved(index, &ctx).await {
                    Ok(_) | Err(WsError::Resolve(_)) => {}
                    Err(_) => break 'send,
                }
            }
            for text in &args.text {
                match session.send_text(text.clone(), &ctx).await {
                    Ok(_) | Err(WsError::Resolve(_)) => {}
                    Err(_) => break 'send,
                }
            }
        }
        let seen = self.seen();
        let mut collector = Collector::new(&seen);
        let end = session
            .collect(stops, |b| collector.batch(b), ct.cancelled())
            .await;
        if end == WsEnd::Cancelled {
            return Err("cancelled; the socket was closed".to_owned());
        }
        let url = seen.scrub(target.url());
        // Scripts and assertions belong to the HTTP flow; a WebSocket item keeps them but never
        // runs them.
        let mut warnings = send_time_warnings(&target.warnings(), &seen);
        if scripted_or_asserted(&file) {
            warnings
                .push("scripts, tests and assertions do not run on WebSocket requests".to_owned());
        }
        Ok(Json(collector.doc(url, &end, warnings)))
    }

    #[tool(
        description = "Call a gRPC request's method, send its messages, collect the call's \
                       events until it ends, and return them with the server's status. The \
                       request is resolved against an environment and `vars` as send_request \
                       would be; its schema comes from its proto file or, without one, from \
                       server reflection. A unary or server-streaming method sends the first \
                       saved message that is not blank; a client-streaming or bidirectional \
                       method sends every saved message that is not blank, in file order. \
                       `messages` (saved titles) and `data` (JSON texts) choose the messages \
                       instead, titles first. `max_ms` is the call's deadline (30000 by \
                       default, at most 60000). Reading stops after 100 received messages and \
                       the call is cancelled; each event's data is cut to 64 KiB and events \
                       past 1 MiB in all are counted in `dropped`. At most two calls run at \
                       once. Only local hosts and hosts the user trusts are reached, for the \
                       call and for reflection; others need the user's approval in the \
                       Apinata app, as for send_request.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = true
        )
    )]
    pub(crate) async fn grpc_call(
        &self,
        Parameters(args): Parameters<GrpcCallArgs>,
        ct: CancellationToken,
    ) -> Result<Json<GrpcCallDoc>, String> {
        let Ok(_slot) = Arc::clone(&self.grpc_slots).try_acquire_owned() else {
            return Err(
                "two grpc_call calls are already running; retry when one has finished; \
                 nothing was sent"
                    .to_owned(),
            );
        };
        let item = grpc::ItemArgs {
            path: &args.path,
            environment: args.environment.as_deref(),
            vars: &args.vars,
        };
        let check = |file: &RequestFile| {
            let deadline = grpc::deadline(&args)?;
            grpc::named(file, &args)?;
            Ok(deadline)
        };
        let grpc::Prepared {
            ctx,
            file,
            schema,
            checked: deadline,
            cancel,
            watcher: _watcher,
            ..
        } = grpc::prepare(self, item, TokenFor::Always, check, &ct).await?;
        let fail = |e: String| self.seen().scrub(&e);
        let resolve_failed = |e| fail(send::resolve_message(&e, &file, &ctx));

        let rpc = file.grpc_method();
        let Some(kind) = schema.method_type(&rpc) else {
            let unknown = GrpcError::UnknownMethod { method: rpc };
            return Err(fail(format!("{unknown}; nothing was sent")));
        };
        let chosen = grpc::chosen(&file, &args, &rpc, kind).map_err(fail)?;
        let call_target = prepare_grpc(&file, &ctx).map_err(resolve_failed)?;
        self.learn(call_target.hidden_values());
        // Every refusal from here on has the target at hand, so it names what the target warns of.
        let warned = |error: String| with_warnings(error, &call_target.warnings(), &self.seen());
        grpc::unfronted(&call_target).map_err(|e| warned(fail(e)))?;
        let grpc_options = GrpcOptions::new(schema)
            .authorize(AuthorizeOptions::new())
            .deadline(Some(deadline))
            .cancel_handle(cancel.clone());
        let session = self
            .exec
            .call_grpc(&call_target, grpc_options)
            .await
            .map_err(|e| {
                warned(fail(match e {
                    GrpcError::Resolve(e) => send::resolve_message(&e, &file, &ctx),
                    GrpcError::OAuth2(OAuth2Error::Exec(e)) => grpc::refused(self, &e, &args.path),
                    GrpcError::OAuth2(e) => send::oauth2_message(&e, &file, &ctx),
                    e => format!("{e}; the call was not made"),
                }))
            })?;

        let seen = self.seen();
        let mut collector = grpc::Collector::new(&seen);
        // Sends run beside the reading. Only a message of ours that fails cancels the call,
        // flagged first so the CANCELLED it causes is never reported as the server's status.
        // An atomic, not a Cell: the tool's future must be Send.
        let failed = AtomicBool::new(false);
        let outcome = {
            let sending = async {
                if let Err(GrpcError::Message { .. } | GrpcError::Resolve(_)) =
                    grpc::send_all(&session, &chosen, &ctx).await
                {
                    failed.store(true, Ordering::Relaxed);
                    session.cancel().await;
                }
                std::future::pending::<()>().await
            };
            let reading = async {
                let mut next = 0;
                loop {
                    // The state is read before the events, so the batch read after `Ended`
                    // holds the terminal event.
                    let ended = session.state() == GrpcState::Ended;
                    let batch = session.events_since(next);
                    next = batch.events.last().map_or(next, |e| e.seq + 1);
                    if collector.batch(&batch) {
                        session.cancel().await;
                        return true;
                    }
                    if ended {
                        return false;
                    }
                    session.changed().await;
                }
            };
            tokio::select! {
                biased;
                () = ct.cancelled() => None,
                capped = reading => Some(capped),
                () = sending => unreachable!("sending never finishes"),
            }
        };
        let Some(capped) = outcome else {
            session.cancel().await;
            return Err("cancelled; the call was ended".to_owned());
        };
        // Only a refusal is a tool error; any other executor failure is the call's Error event.
        if let Some(e) = session.exec_failure().filter(ExecError::is_refusal) {
            return Err(grpc::refused(self, &e, &args.path));
        }
        let status = collector.status();
        let end = if capped {
            "count"
        } else if failed.load(Ordering::Relaxed) || status.is_none() {
            "error"
        } else {
            "status"
        };
        let (url, method) = (seen.scrub(call_target.url()), seen.scrub(&rpc));
        // A single call runs no hooks, tests or assertions; run_folder does.
        let mut warnings = send_time_warnings(&call_target.warnings(), &seen);
        if grpc_checked(&file) {
            warnings.push(
                "scripts and assertions run in run_folder, not on a single gRPC call".to_owned(),
            );
        }
        Ok(Json(collector.doc(url, method, end, status, warnings)))
    }

    #[tool(
        description = "Call one tool of an HTTP MCP request and return the result row \
                       run_folder gives it (`item`, with `mcp` only for a saved call), the \
                       `tool` called, and its `answer` (is_error, content blocks, structured \
                       result). Give `call`, a saved call's title or its index from 0, or \
                       `tool` with `arguments`, a JSON object of at most 1 MiB whose \
                       `{{variables}}` resolve as a saved call's do. The request is resolved \
                       against an environment and `vars` as send_request would be. Its \
                       before-connect, after-response, tests and after-close scripts run as in \
                       run_folder, gated like any script, and its assertions are checked. The \
                       answer is cut to `max_answer_bytes` (32 KiB by default, 1 MiB at most) \
                       and reports `total_bytes` and `truncated`; there is no answer when no \
                       call returned. `timeout_secs` (1 to 86400) caps the call's timeout. Only \
                       local hosts and hosts the user trusts are reached; others need the \
                       user's approval in the Apinata app, as for send_request. MCP requests \
                       that run a local command are refused and never started.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = true
        )
    )]
    async fn mcp_call(
        &self,
        Parameters(args): Parameters<McpCallArgs>,
        ct: CancellationToken,
    ) -> Result<Json<McpCallDoc>, String> {
        // Misused arguments cost nothing: they are refused before the collection is read.
        let wanted = mcp_call::wanted(&args)?;
        let exec = match send::timeout_cap(args.timeout_secs)? {
            Some(cap) => Arc::new(
                Executor::new(self.exec_options.clone().timeout_cap(Some(cap)))
                    .map_err(|e| e.to_string())?,
            ),
            None => Arc::clone(&self.exec),
        };
        let (options, store) = (Arc::clone(&self.options), Arc::clone(&self.store));
        let (runtime, tokens) = (self.runtime.clone(), self.tokens.clone());
        let overlay = self.overlay.clone();
        let (item, max_answer, typed) =
            (args.path.clone(), args.max_answer_bytes, args.tool.clone());
        let skip = args.skip_scripts;
        let (ctx, file) = self
            .with_collection(move |c| {
                let env = args.environment.as_deref();
                let ctx = send::context(
                    c, env, &args.vars, &options, store, runtime, tokens, overlay,
                )?;
                Ok((ctx, send::request_file(c, &args.path)?))
            })
            .await?;
        if file.kind() != RequestKind::Mcp {
            return Err(format!(
                "`{item}` is not an MCP request; mcp_call calls MCP requests only; nothing was sent"
            ));
        }
        // Refused before anything resolves, so a local command is never started.
        if file.mcp_transport() == Some(McpTransport::Stdio) {
            return Err(format!(
                "`{item}` is an MCP request that runs a local command; it is not run here; nothing was started"
            ));
        }
        let saved = file.mcp_calls();
        let titles: Vec<String> = saved.iter().map(|c| c.title.clone()).collect();
        let which = mcp_call::chosen(wanted, &titles)?;
        // A typed call names its tool in the arguments; a saved one in the file.
        let tool = match &which {
            McpWhich::Saved(i) => saved[*i].tool.clone(),
            _ => typed.unwrap_or_default(),
        };
        self.trust.refresh();
        // Registered before anything is decided, so a refusal quoting a secret is scrubbed.
        let mut early = Redactor::default();
        early.add_values(assertion_sensitive_values(&file, &ctx));
        self.remember(&early);
        let path = ItemPath::new(&item).ok_or_else(|| format!("`{item}` is not an item path"))?;
        // Scripts run only as approved by exact text, then the Host header is checked, in
        // run_folder's order; either refusal comes before anything connects.
        let texts = script_texts(&file, &ctx);
        let hashes: Vec<String> = (texts.iter())
            .filter(|t| scripts::asks_approval(&t.kind))
            .map(|t| t.hash.clone())
            .collect();
        let scripts = scripts::gate(
            &hashes,
            skip,
            self.options.root(),
            self.options.script_trust_path(),
            self.inbox.as_ref(),
            &item,
        )?;
        // A before-connect script may change the target, so that item is judged at connect.
        let scripted = !skip
            && texts.iter().any(|t| {
                matches!(t.kind, ScriptTextKind::Script { phase, .. } if phase == ScriptPhase::BeforeConnect)
            });
        let (values, refusal) = self
            .with_collection({
                let (path, file, ctx) = (path.clone(), file.clone(), ctx.clone());
                move |c| Ok(run::mcp_precheck(c, &path, &file, &ctx, scripted))
            })
            .await?;
        self.remember(&values);
        if let Some((why, warnings)) = refusal {
            let refused = format!("`{item}`: {why}; nothing was sent");
            return Err(with_warnings(refused, &warnings, &self.seen()));
        }
        // The guards register each resolved request's and session's secrets and refuse a
        // fronted `Host` or a local command, as in a run.
        let opts = RunOptions::new()
            .scripts(scripts)
            .guard({
                let seen = Arc::clone(&self.seen);
                Arc::new(move |req| run::host_guard(req, &seen))
            })
            .mcp_guard({
                let seen = Arc::clone(&self.seen);
                Arc::new(move |t: &McpTarget| run::mcp_guard(t, &seen))
            });
        // A client cancel fires core's handle, which stops a token fetch, a script or the call.
        let cancel = CancelHandle::new();
        let watcher = {
            let (ct, cancel) = (ct.clone(), cancel.clone());
            tokio::spawn(async move {
                ct.cancelled().await;
                cancel.cancel();
            })
        };
        // The token is cached before connecting, so a refused token host fails the call as it
        // stops a run; a before-connect script may change the auth, so that item fetches at setup.
        if !scripted {
            let how = AuthorizeOptions::new();
            if let Err(e) = exec.prepare_auth(&file, &ctx, &how, &cancel).await {
                watcher.abort();
                let error = match e {
                    OAuth2Error::Cancelled => return Err("cancelled; nothing was sent".to_owned()),
                    OAuth2Error::Exec(e) => {
                        self.trust
                            .refusal(&e, &item, self.inbox.as_ref(), &self.seen())
                    }
                    e => format!("`{item}`: {}", send::oauth2_message(&e, &file, &ctx)),
                };
                // No target resolves without the token, so its hidden characters are found apart.
                let unsent = unsent_hidden_warnings(&file, &ctx);
                return Err(with_warnings(error, &unsent, &self.seen()));
            }
        }
        let once = apinata_core::run_mcp_once(
            McpOnceCall::new(path, which),
            &file,
            &ctx,
            &exec,
            &opts,
            &cancel,
            self.options.root(),
        )
        .await;
        watcher.abort();
        let result = &once.result;
        // What the call read is remembered before anything about it is reported.
        let mut read = Redactor::default();
        read.add_values(result.script_sensitive_values());
        read.add_values(result.derived_credentials());
        read.add_values(result.hidden_values());
        self.remember(&read);
        if ct.is_cancelled() || result.outcome == Outcome::Cancelled {
            return Err("cancelled; the request may not have been sent".to_owned());
        }
        let seen = self.seen();
        let exec_error =
            |e: &ExecError, item: &str| self.trust.refusal(e, item, self.inbox.as_ref(), &seen);
        // A host refused to a script's own send is filed for approval, as in a run.
        for refused in result.script_refusals() {
            exec_error(refused, result.path.as_str());
        }
        Ok(Json(McpCallDoc {
            item: run::item_for(result, Some(&file), &ctx, &exec_error, &seen),
            tool,
            answer: (once.answer.as_ref()).map(|a| mcp_call::answer_doc(a, max_answer, &seen)),
        }))
    }

    #[tool(
        description = "List a gRPC request's services and methods with each method's kind \
                       (unary, client-streaming, server-streaming or bidi-streaming), and show \
                       one method's example input JSON: `method` (/package.Service/Method), or \
                       the request's own method when absent. The schema comes from the \
                       request's proto file or, without one, from server reflection. The \
                       services list is capped at 256 KiB and the services left out are \
                       counted in `omitted`. A proto file is read without contacting any host; \
                       reflection reaches only local hosts and hosts the user trusts, and \
                       others need the user's approval in the Apinata app, as for \
                       send_request. Nothing is called.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = true
        )
    )]
    pub(crate) async fn grpc_methods(
        &self,
        Parameters(args): Parameters<GrpcMethodsArgs>,
        ct: CancellationToken,
    ) -> Result<Json<GrpcMethodsDoc>, String> {
        let Ok(_slot) = Arc::clone(&self.grpc_slots).try_acquire_owned() else {
            return Err(
                "two grpc_call or grpc_methods calls are already running; retry when one has \
                 finished; nothing was sent"
                    .to_owned(),
            );
        };
        let item = grpc::ItemArgs {
            path: &args.path,
            environment: args.environment.as_deref(),
            vars: &args.vars,
        };
        let asked = args.method.as_deref();
        let check = |_: &RequestFile| grpc::method_arg(asked);
        let prepared = grpc::prepare(self, item, TokenFor::Reflection, check, &ct).await?;
        Ok(Json(grpc::methods_doc(&prepared, asked, &self.seen())))
    }

    #[tool(
        description = "Format a GraphQL query. Give exactly one of `path` (a GraphQL request: \
                       its saved query is rewritten in place, keeping the variables, and only \
                       when the text changes; returns `changed`) or `query` (raw text; \
                       returns the formatted `query`, nothing is saved). A query that does not \
                       parse is an error and nothing is written. Nothing is sent and no \
                       approval is needed.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = false
        )
    )]
    async fn graphql_format(
        &self,
        Parameters(args): Parameters<GraphqlFormatArgs>,
    ) -> Result<Json<GraphqlFormatDoc>, String> {
        match graphql_query::source(args.path, args.query)? {
            Source::Path(item) => self
                .with_collection_write(move |c| graphql_query::format_saved(c, &item))
                .await
                .map(Json),
            Source::Query(text) => {
                tokio::task::spawn_blocking(move || graphql_query::format_text(&text))
                    .await
                    .map_err(|_| PANICKED.to_owned())?
                    .map(Json)
            }
        }
    }

    #[tool(
        description = "Check a GraphQL query and list its findings with byte offsets and 1-based \
                       line and column. Give exactly one of `path` (a GraphQL request's saved \
                       query) or `query` (raw text). Without `schema` only syntax is checked; \
                       with `schema` (SDL or an introspection JSON answer) the query is also \
                       checked against it, and a deprecated field is a warning. At most 200 \
                       findings are returned, then an `info` entry counting the rest. Nothing \
                       is sent and no approval is needed.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn graphql_validate(
        &self,
        Parameters(args): Parameters<GraphqlValidateArgs>,
    ) -> Result<Json<GraphqlValidateDoc>, String> {
        let source = graphql_query::source(args.path, args.query)?;
        let schema = args.schema;
        let text = match source {
            Source::Path(item) => {
                self.with_collection(move |c| graphql_query::saved_query(c, &item))
                    .await?
            }
            Source::Query(text) => text,
        };
        tokio::task::spawn_blocking(move || {
            let compiled = schema.as_deref().map(graphql_query::compile).transpose()?;
            Ok(Json(graphql_query::validate(&text, compiled.as_ref())))
        })
        .await
        .map_err(|_| PANICKED.to_owned())?
    }

    #[tool(
        description = "Show, fetch, refresh or clear the OAuth 2.0 token of a request (`path` \
                       such as `users/get.yml`), a folder (`users`) or the collection (empty \
                       `path`), as the app's token panel does. `status` reads the cache; \
                       `fetch` gets a new token (client credentials or password; a browser \
                       sign-in must be done in the Apinata app); `refresh` uses the cached \
                       refresh token; `clear` forgets the token. The reply describes the token \
                       (times in unix seconds, scope, whether a refresh token is held) and \
                       never returns a token, secret or password. Only local hosts and hosts \
                       the user trusts are reached; others need the user's approval in the \
                       Apinata app.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = true
        )
    )]
    async fn oauth2_token(
        &self,
        Parameters(args): Parameters<OAuth2TokenArgs>,
        ct: CancellationToken,
    ) -> Result<Json<OAuth2TokenDoc>, String> {
        self.token_action(args, ct)
            .await
            .map(Json)
            .map_err(|e| self.seen().scrub(&e))
    }

    #[tool(
        description = "Read the headers, auth, variables and docs a folder shares with its \
                       requests. An empty `path` reads the collection's own.",
        annotations(read_only_hint = true)
    )]
    async fn read_folder(
        &self,
        Parameters(args): Parameters<PathArgs>,
    ) -> Result<Json<ConfigDoc>, String> {
        self.with_collection(move |collection| reads::folder(collection, &args.path).map(Json))
            .await
    }

    #[tool(
        description = "Read one environment's variables. A secret variable shows its name and \
                       that it is secret, never its value.",
        annotations(read_only_hint = true)
    )]
    async fn read_environment(
        &self,
        Parameters(args): Parameters<NameArgs>,
    ) -> Result<Json<EnvironmentDoc>, String> {
        self.with_collection(move |collection| reads::environment(collection, &args.name).map(Json))
            .await
    }

    #[tool(
        description = "List the collection's files changed since the last commit (modified, \
                       added, deleted, untracked, renamed, conflicted), with the branch. Reads \
                       git only; never writes or fetches.",
        annotations(read_only_hint = true)
    )]
    async fn git_status(&self) -> Result<Json<GitStatusDoc>, String> {
        let options = self.options.git_options().clone();
        self.with_collection(move |collection| git::status(collection.root(), &options).map(Json))
            .await
    }

    #[tool(
        description = "List the stored secrets that renames between `since` (default \
                       ORIG_HEAD) and HEAD left under an old name: each old name, its candidate \
                       new names with what the store holds there, and a status of `ready`, \
                       `ambiguous` or `taken`. Names only; values are never returned. Moving \
                       touches the keychain, so it is not a tool: the user runs `apinata env \
                       renames --move` (or `--pick`) or moves them in the app.",
        annotations(read_only_hint = true)
    )]
    async fn list_secret_renames(
        &self,
        Parameters(args): Parameters<SinceArgs>,
    ) -> Result<Json<SecretRenamesDoc>, String> {
        let options = self.options.git_options().clone();
        let store = Arc::clone(&self.store);
        self.with_collection(move |c| {
            git::secret_renames(c, &args, store.as_ref(), &options).map(Json)
        })
        .await
    }

    #[tool(
        description = "Show one collection file's changed request sections and a line diff \
                       against the last commit. Only .yml and .yaml files inside the collection.",
        annotations(read_only_hint = true)
    )]
    async fn git_diff(
        &self,
        Parameters(args): Parameters<PathArgs>,
    ) -> Result<Json<GitDiffDoc>, String> {
        let options = self.options.git_options().clone();
        self.with_collection(move |collection| {
            git::diff(collection.root(), &args.path, &options).map(Json)
        })
        .await
    }

    #[tool(
        description = "Commit collection changes to the local repository; nothing is pushed. \
                       Send `paths` (collection-relative files or folders, `[\".\"]` for \
                       everything) to stage them first, or leave it out to commit what is \
                       already staged. Refused when `paths` is given and other files are \
                       already staged. A folder is refused while a file in it has a conflict; \
                       name the file itself once it is resolved, beside the folder if the rest \
                       should go in too. A folder that is a git repository of its own is left \
                       out and named in `left_out`; its exact path adds it. A submodule at \
                       another commit than the branch has is left out the same way unless you \
                       moved it there. `note` names submodules committed at a version that \
                       may not include your team's last update. The repository's git hooks \
                       run, and a hook failure is returned as the error. Returns the new \
                       commit's `short_id` and `subject`.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn git_commit(
        &self,
        Parameters(args): Parameters<CommitArgs>,
    ) -> Result<Json<CommitDoc>, String> {
        let options = self.options.git_options().clone();
        self.with_collection_write(move |collection| {
            git::commit_paths(collection.root(), &args, &options).map(Json)
        })
        .await
    }

    #[tool(
        description = "List the repository's branches as of its last fetch: each local branch \
                       with the remote branch it tracks (`<remote>/<name>`) and whether HEAD \
                       is on it, then the remote branches no local branch tracks. Reads git \
                       only; never fetches.",
        annotations(read_only_hint = true)
    )]
    async fn git_branches(&self) -> Result<Json<BranchesDoc>, String> {
        let options = self.options.git_options().clone();
        self.with_collection(move |c| git::list_branches(c.root(), &options).map(Json))
            .await
    }

    #[tool(
        description = "Switch the repository to `branch`: a local branch, or a remote branch \
                       as `<remote>/<name>`, which gets a local branch tracking it. Refused \
                       while a tracked file has uncommitted changes. Untracked files, \
                       ignored ones included, are carried over, and the switch is refused \
                       with their names when the branch holds one of them, or when it would \
                       put files or a submodule into an untracked folder that is a git \
                       repository of its own and that git does not ignore; nothing is stashed \
                       or forced. A submodule of this repository may come back to the copy it \
                       left there, unless git tracks files in the folder or can't read the \
                       copy's commit. `left` in the answer names files that could not be removed \
                       or written here yet; commits, pulls and switches wait for them.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn git_switch_branch(
        &self,
        Parameters(args): Parameters<SwitchArgs>,
    ) -> Result<Json<SwitchedDoc>, String> {
        let options = self.options.git_options().clone();
        self.with_collection_write(move |c| git::switch(c.root(), &args, &options).map(Json))
            .await
    }

    #[tool(
        description = "Fetch the current branch's upstream and fast-forward to it. Refused \
                       with uncommitted changes, when the branches have diverged, or when it \
                       would replace a file that git does not track or put files or a \
                       submodule into an untracked folder that is a git repository of its own \
                       and that git does not ignore; never merges or rebases. A submodule of \
                       this repository may come back to the copy it left there, unless git \
                       tracks files in the folder or can't read the copy's commit. `left` in the \
                       answer names a file that the pull could not remove. A remote on a host that is not local needs that host trusted \
                       for the collection, as sends do; otherwise the user is asked in the \
                       Apinata app and nothing is pulled.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = true
        )
    )]
    async fn git_pull(
        &self,
        Parameters(SyncArgs {}): Parameters<SyncArgs>,
        ct: CancellationToken,
    ) -> Result<Json<PulledDoc>, String> {
        let gate = (SyncDirection::Pull, "git_pull", "nothing was pulled");
        self.gated_sync(gate, ct, git::pull_branch).await.map(Json)
    }

    #[tool(
        description = "Push the current branch to its existing upstream, never forced; a \
                       branch without an upstream must be published in the Apinata app or a \
                       terminal. A remote on a host that is not local needs that host trusted \
                       for the collection, as sends do; otherwise the user is asked in the \
                       Apinata app and nothing is pushed.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = true
        )
    )]
    async fn git_push(
        &self,
        Parameters(SyncArgs {}): Parameters<SyncArgs>,
        ct: CancellationToken,
    ) -> Result<Json<PushedDoc>, String> {
        let gate = (SyncDirection::Push, "git_push", "nothing was pushed");
        self.gated_sync(gate, ct, git::push_branch).await.map(Json)
    }

    #[tool(
        description = "Update one request file of any kind. Send `path` and only the \
                       sections to replace, each in read_request's shape; absent sections stay \
                       as they are. A value read masked (`<secret>`) and sent back as read \
                       keeps what the file holds, also when its entry moved in a list or \
                       changed another field; a `<secret>`, `<redacted>` or `[redacted]` \
                       marker in a new or changed value is refused and nothing is written, so give that value \
                       as a `{{variable}}`. A graphql request takes only a graphql body (a `none` body is \
                       refused): clear it with an empty `query`. A WebSocket, Socket.IO, gRPC \
                       or MCP request takes its own section (`websocket`, `socketio`, `grpc` \
                       or `mcp`), sent whole; another kind's section is refused, and so are a \
                       changed method, params, body or settings there. A new `proto_path` \
                       must be a relative path inside the collection. An `mcp` section's \
                       `transport` must be `stdio` or `http`. When a local command line is \
                       written or changed the result carries `notes`: the Apinata app asks \
                       the user before running the command, and this server never runs it. \
                       When the saved calls of a request that runs a local command change, \
                       `notes` says the app sends them to a command the user may already \
                       have allowed, without asking again. \
                       Returns the request as saved, \
                       whose `query_mismatch` reports a URL and params disagreement left in the \
                       file. Settle one with `sync_query`: `url` keeps the URL's query and \
                       rewrites the query params to match, `params` rebuilds the URL's query from \
                       the enabled query params.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn update_request(
        &self,
        Parameters(patch): Parameters<RequestPatch>,
    ) -> Result<Json<RequestDoc>, String> {
        let seen = self.seen();
        self.with_collection_write(move |collection| {
            writes::update_request(collection, &patch, &seen).map(Json)
        })
        .await
    }

    #[tool(
        description = "Update the headers, auth, variables or docs a folder shares with its \
                       requests. Send `path` (empty for the collection itself) and only the \
                       sections to replace, each in read_folder's shape; absent sections stay \
                       as they are. Masked values are kept or refused as update_request does. \
                       Returns the folder's sections as saved.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn update_folder(
        &self,
        Parameters(patch): Parameters<ConfigPatch>,
    ) -> Result<Json<ConfigDoc>, String> {
        let seen = self.seen();
        self.with_collection_write(move |collection| {
            writes::update_folder(collection, &patch, &seen).map(Json)
        })
        .await
    }
    #[tool(
        description = "Create a request named `name` in the folder `parent` (empty for the \
                       root), of `kind` `http`, `graphql`, `websocket`, `socketio`, `grpc` or `mcp` \
                       (default: the collection's request-type preset, else http). `method` \
                       is for http and graphql only (a GET, or a POST for graphql, when \
                       absent) and is refused with another kind. The URL is `url`, else the \
                       collection's preset URL, else empty. The file name follows the name. \
                       An `mcp` request starts as a local command with no URL, so `url` is \
                       refused with it; fill its `mcp` section with update_request. Returns \
                       its path; fill a WebSocket, Socket.IO or gRPC request's own section \
                       with update_request.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn create_request(
        &self,
        Parameters(args): Parameters<CreateRequestArgs>,
    ) -> Result<Json<ItemPathResult>, String> {
        self.with_collection_write(move |c| tree::create_request(c, &args).map(Json))
            .await
    }

    #[tool(
        description = "Create a request named `name` in the folder `parent` (empty for the \
                       root) from `text`, a command in a supported format: `format` is `auto` \
                       (detect) or `curl`. Only parses: nothing is sent and no file the \
                       command names is read. A secret the command carries (for example \
                       --aws-sigv4 with --user) is stored as a secret variable of \
                       `environment` if given, else of the collection's only environment; a \
                       named environment that does not exist stores nothing, and so do \
                       several environments with none named, or none to choose; the note \
                       says why. The file only ever \
                       holds a placeholder. Returns the request's path and a note for each \
                       part that did not map.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn import_request(
        &self,
        Parameters(args): Parameters<ImportRequestArgs>,
    ) -> Result<Json<ImportedRequestResult>, String> {
        let store = Arc::clone(&self.store);
        self.with_collection_write(move |c| imports::import_request(c, &args, &*store).map(Json))
            .await
    }

    #[tool(
        description = "Import a collection or API description (Postman, OpenAPI or Swagger, \
                       Insomnia, Thunder Client, Hoppscotch, HAR) from `url` (http or https) or from `text`; \
                       give exactly one. A `text` holding a mask marker (`<secret>`, \
                       `<redacted>` or `[redacted]`) is refused, so a masked export is not \
                       imported back. Its requests and folders are added to this collection \
                       as a new folder named after the imported collection, inside `into` \
                       (default `imports`, relative to the root, no `..`, no symlinks). \
                       The imported root's docs, headers, variables, auth and scripts go on \
                       that folder, and its environments are added to this collection. Fetching a URL on \
                       a non-local host needs the user's approval in the Apinata app, the \
                       same as send_request; approving a host there also lets send_request \
                       reach it. Returns the folders written, their counts and a note for \
                       each part that did not map. With `update: true` and an OpenAPI \
                       description, a folder is refreshed instead: the collection root, or the \
                       folder `into` names exactly (an earlier import of the description \
                       recorded its baseline there; it is never created): unedited spec-owned fields are refreshed, new \
                       operations are added, and operations that left the spec are reported \
                       as orphaned. `prune: true` also moves unedited orphans to the system \
                       trash (refused, changing nothing, when no trash is available; the \
                       result's \
                       `pruned_destination` is \"trash\" once files were moved); `dry_run: \
                       true` only reports. A collection with no recorded baseline is left \
                       unchanged and a note says so. The result then lists added, changed, \
                       kept, edited, orphaned and pruned paths; `edited_fields` names the \
                       spec-owned fields found edited per request (such as `method`).",
        annotations(destructive_hint = false, open_world_hint = true)
    )]
    async fn import_collection(
        &self,
        Parameters(args): Parameters<ImportCollectionArgs>,
    ) -> Result<Json<ImportedCollections>, String> {
        let mut plan = import_collection::plan(&args)?;
        let (input, default_name, source) = match (&args.url, &args.text) {
            (Some(url), _) => (
                self.fetch_import(url, "the link", FETCH_LABEL).await?,
                default_import_name(url),
                Some(SpecLocation::Link(url.clone())),
            ),
            (None, Some(text)) => (text.clone().into_bytes(), None, None),
            // An update with no input takes the spec the served collection records.
            (None, None) => {
                let recorded = self.with_collection(import_collection::recorded).await?;
                plan.recorded_grouping(recorded.group_by);
                match recorded.source {
                    RecordedSource::Link(url) => {
                        let what = format!("the recorded spec {url}");
                        (
                            self.fetch_import(&url, &what, FETCH_LABEL).await?,
                            default_import_name(&url),
                            Some(SpecLocation::Link(url)),
                        )
                    }
                    RecordedSource::Read { bytes, name, path } => {
                        (bytes, name, Some(SpecLocation::File(path)))
                    }
                }
            }
        };
        let bundles = import_collection::parse(&plan, &input, default_name, source)?;
        let (bin, log) = (self.options.trash_bin(), self.options.trash_record());
        let store = Arc::clone(&self.store);
        self.with_collection_write(move |c| {
            if plan.is_update() {
                import_collection::update(c, &plan, &bundles, store, bin.as_ref(), log)
            } else {
                import_collection::place(c, &plan, &bundles, store.as_ref())
            }
            .map(Json)
        })
        .await
    }

    #[tool(
        description = "Create a folder named `name` in the folder `parent` (empty for the \
                       root). Returns its path.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn create_folder(
        &self,
        Parameters(args): Parameters<CreateFolderArgs>,
    ) -> Result<Json<ItemPathResult>, String> {
        self.with_collection_write(move |c| tree::create_folder(c, &args).map(Json))
            .await
    }

    #[tool(
        description = "Copy the request, or an item of another type, at `path` beside it, named \
                       `name`. Returns the copy's path.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn clone_request(
        &self,
        Parameters(args): Parameters<NameItemArgs>,
    ) -> Result<Json<ItemPathResult>, String> {
        self.with_collection_write(move |c| tree::clone_request(c, &args).map(Json))
            .await
    }

    #[tool(
        description = "Copy the folder at `path` with everything in it beside it, named \
                       `name`. Returns the copy's path.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn clone_folder(
        &self,
        Parameters(args): Parameters<NameItemArgs>,
    ) -> Result<Json<ItemPathResult>, String> {
        self.with_collection_write(move |c| tree::clone_folder(c, &args).map(Json))
            .await
    }

    #[tool(
        description = "Rename the request or folder at `path` to `name`, renaming its file or \
                       directory to match. Returns the new path.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn rename_item(
        &self,
        Parameters(args): Parameters<NameItemArgs>,
    ) -> Result<Json<ItemPathResult>, String> {
        self.with_collection_write(move |c| tree::rename_item(c, &args).map(Json))
            .await
    }

    #[tool(
        description = "Send one request and return its response: status, headers (credentials \
                       redacted), body text, assertion verdicts and the redirect timeline, where each hop's \
                       `cookies` lists the Set-Cookie names it carried and what the jar did \
                       (`stored`, `removed` or a rejection `reason`), never their values; \
                       `script_cookies` lists the same, with the script's `phase`, for cookies \
                       the request's scripts set or removed; a failed send's error ends with one \
                       `set-cookie` line per such cookie. \
                       An event-stream ends at `stream_max_seconds` (default 30) or \
                       `stream_max_events` (default 10000) and reports `stream_end`. \
                       `error` gives the reason when the run errored though a response arrived, \
                       such as a refused subscription handshake or a subscription the server \
                       ended with an error. A post-response script that throws is a failed entry in \
                       `tests`, not an `error`; a pre-request script error fails the tool call. \
                       `timeout_secs` (1 to 86400) caps the request's timeout; the lower of it \
                       and the request's own applies. \
                       `body_filter` (a JSONPath for JSON, an XPath for XML) returns only the \
                       matched text, so a large list can be read in parts; `total_bytes` stays \
                       the whole body. A response cut at capture may not parse, which \
                       `body.filter_error` reports. \
                       `warnings` names a URL and params query mismatch, if any; the URL's \
                       query is sent. \
                       `warnings` also reports when credentials in the URL were not sent because \
                       the request has path params. \
                       `warnings` names a hidden or direction-changing character in the \
                       resolved URL, a header, a basic auth or query API key input, a form \
                       field or (direction-changing ones only) a text body by its place, its \
                       code point and the variable it came from; the request is sent as \
                       written. \
                       A request an approved script sends or runs is checked the same way and \
                       listed in `warnings` as such; the script itself is never told. \
                       A script's `skipRequest`, `stopExecution` or `setNextRequest` call steers \
                       a run only: this send ignores it and `warnings` says so. \
                       The server's cookie jar is held in memory only: it lasts for the server \
                       process and is never loaded from or saved to disk. \
                       Only local hosts and hosts the user trusts are sent to. \
                       `contract` checks the response against the collection's OpenAPI \
                       description: its status, content type, required headers and JSON body. \
                       Absent, the collection's `extensions.apinata.contract.enabled` decides. \
                       The result's `contract` is null when nothing was checked, else `operation`, \
                       `matched_by` (`recorded`, `key` or `path_template`) and `checks`, each \
                       check with `kind`, `verdict` (`pass`, `fail` or `skipped`), a `reason` \
                       when skipped and `failures` (`instance_path`, `schema_path`, `reason`). \
                       A request is matched to an operation by its import record, by its written \
                       path such as `{{base}}/pets/:id`, or else by the path that was sent \
                       (`path_template`, so `{{base}}/pets/42` is `GET /pets/{}`); hosts are not \
                       compared, so read `operation` after a `path_template` match. A request \
                       that matches no operation, or more than one, gets one skipped `operation` \
                       check. A description \
                       that cannot be loaded is an error and the request is not sent; a \
                       description link on a host that is not local needs the user's approval \
                       like any other host, and until it is approved nothing is sent.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = true
        )
    )]
    async fn send_request(
        &self,
        Parameters(args): Parameters<SendArgs>,
        ct: CancellationToken,
    ) -> Result<Json<SendResult>, String> {
        // Any earlier response is now stale, so only a send that gets one can be saved.
        if let Some(path) = ItemPath::new(&args.path) {
            (self.last_sends.lock().unwrap_or_else(|e| e.into_inner())).remove(&path);
        }
        let (options, store) = (Arc::clone(&self.options), Arc::clone(&self.store));
        let (runtime, tokens) = (self.runtime.clone(), self.tokens.clone());
        let overlay = self.overlay.clone();
        let max_body = args.max_body_bytes.unwrap_or(send::DEFAULT_BODY_BYTES);
        // The engine is picked from the response, so the check is that the expression is valid
        // in either dialect; a typo then costs no request.
        let filter = args.body_filter.clone();
        if let Some(expression) = &filter {
            apinata_core::validate_filter(expression).map_err(|e| match e {
                apinata_core::BodyFilterError::InvalidExpression { expression, reason } => {
                    format!("invalid body_filter '{expression}': {reason}; nothing was sent")
                }
                other => format!("invalid body_filter '{expression}': {other}; nothing was sent"),
            })?;
        }
        // A capped send gets its own executor over the shared jar, like a cookieless run.
        let exec = match send::timeout_cap(args.timeout_secs)? {
            Some(cap) => Arc::new(
                Executor::new(self.exec_options.clone().timeout_cap(Some(cap)))
                    .map_err(|e| e.to_string())?,
            ),
            None => Arc::clone(&self.exec),
        };
        let limits = send::stream_limits(args.stream_max_seconds, args.stream_max_events);
        let (item, skip) = (args.path.clone(), args.skip_scripts);
        let wanted = args.contract;
        let (ctx, file) = self
            .with_collection(move |c| {
                let env = args.environment.as_deref();
                let ctx = send::context(
                    c, env, &args.vars, &options, store, runtime, tokens, overlay,
                )?;
                Ok((ctx, send::request_file(c, &args.path)?))
            })
            .await?;
        match file.kind() {
            RequestKind::Websocket => {
                return Err(format!(
                    "`{item}` is a WebSocket request; open it with ws_exchange; nothing was sent"
                ));
            }
            RequestKind::SocketIo => {
                return Err(format!(
                    "`{item}` is a Socket.IO request; Socket.IO requests cannot be sent yet; nothing was sent"
                ));
            }
            // run_folder skips an item that runs a local command, so only HTTP items go there.
            RequestKind::Mcp if file.mcp_transport() == Some(McpTransport::Stdio) => {
                return Err(format!(
                    "`{item}` is an MCP request that runs a local command; it is not run here; nothing was started"
                ));
            }
            RequestKind::Mcp => {
                return Err(format!(
                    "`{item}` is an MCP request; call one of its tools with mcp_call, or run its saved calls and checks with run_folder on `{item}`; nothing was sent"
                ));
            }
            RequestKind::Grpc => {
                return Err(format!(
                    "`{item}` is a gRPC request; call it with grpc_call; nothing was sent"
                ));
            }
            _ => {}
        }
        // Loaded before the script gate, so a description that cannot be had costs no script
        // approval and no request.
        let contract = self.contract_for(wanted).await?;
        self.trust.refresh();
        // Registered before anything is decided, so a refusal quoting a secret is scrubbed.
        let mut early = Redactor::default();
        early.add_values(assertion_sensitive_values(&file, &ctx));
        self.remember(&early);
        // Scripts run only as approved by exact text; anything else refuses before a byte is sent.
        let hashes: Vec<String> = script_texts(&file, &ctx)
            .into_iter()
            .filter(|t| scripts::asks_approval(&t.kind))
            .map(|t| t.hash)
            .collect();
        let scripts = scripts::gate(
            &hashes,
            skip,
            self.options.root(),
            self.options.script_trust_path(),
            self.inbox.as_ref(),
            &item,
        )?;
        let path = ItemPath::new(&item).ok_or_else(|| format!("`{item}` is not an item path"))?;
        // The guard registers each resolved request's secrets and refuses a fronted `Host`,
        // including one a script set.
        let opts = RunOptions::new()
            .stream(limits)
            .execution_mode(ExecutionMode::Standalone)
            .scripts(scripts)
            .guard({
                let seen = Arc::clone(&self.seen);
                Arc::new(move |req| run::host_guard(req, &seen))
            })
            .contract(contract);
        // A client cancel fires core's handle, which stops a token fetch, a script or the send.
        let cancel = CancelHandle::new();
        let watcher = {
            let (ct, cancel) = (ct.clone(), cancel.clone());
            tokio::spawn(async move {
                ct.cancelled().await;
                cancel.cancel();
            })
        };
        let result = send_one(path.clone(), &file, &ctx, &exec, &opts, &cancel).await;
        watcher.abort();
        // Remembered even when cancelled: a script may already have copied a secret into the
        // server's runtime variables, which later tool results show.
        let mut read = Redactor::default();
        read.add_values(result.script_sensitive_values());
        read.add_values(result.derived_credentials());
        self.remember(&read);
        if ct.is_cancelled() || result.outcome == Outcome::Cancelled {
            return Err("cancelled; the request may not have been sent".to_owned());
        }
        // A host refused to a script's own send is asked for like a refused send's host.
        let seen = self.seen();
        let mut asked: Vec<String> = result
            .script_refusals()
            .iter()
            .map(|e| script_refusal(&self.trust.refusal(e, &item, self.inbox.as_ref(), &seen)))
            .collect();
        asked.extend(scripts::capability_notes(&result));
        if let Some(response) = &result.response {
            // Kept as received with the secrets known now, so a later save_example can scrub it.
            let mut derived = result.derived_credentials().to_vec();
            derived.extend_from_slice(result.script_sensitive_values());
            let secrets = request_secrets(&file, &ctx, &derived).map_err(|e| e.to_string());
            let last = LastSend {
                response: response.clone(),
                secrets,
                ended: std::time::SystemTime::now(),
            };
            (self.last_sends.lock().unwrap_or_else(|e| e.into_inner())).insert(path, last);
            let mut sent = send::send_result(
                &file,
                &ctx,
                &result,
                response,
                max_body,
                filter.as_deref(),
                &seen,
            );
            sent.warnings.extend(asked);
            return Ok(Json(sent));
        }
        // A failed send still says what its scripts did to the jar, as the CLI's lines word it.
        let cookies: Vec<String> = (result.set_cookie_lines().iter())
            .map(|line| seen.scrub(line))
            .collect();
        let left = left_for_the_server(&result);
        let message = match result.error {
            Some(RunError::Resolve(e)) => send::resolve_message(&e, &file, &ctx),
            Some(RunError::Exec(e) | RunError::OAuth2(OAuth2Error::Exec(e))) => {
                self.trust.refusal(&e, &item, self.inbox.as_ref(), &seen)
            }
            Some(RunError::OAuth2(e)) => send::oauth2_message(&e, &file, &ctx),
            Some(RunError::Refused { message }) => message,
            Some(e @ RunError::Script { .. }) => format!("{e}; nothing was sent"),
            Some(other) => format!("{other}; nothing was sent"),
            None => "the request was not sent".to_owned(),
        };
        // An error has no `warnings` list, so the row's warnings follow its message; a
        // request that left for the server did carry its expired token.
        let message = match left {
            true => with_sent_warnings(message, &result.warnings, &seen),
            false => with_warnings(message, &result.warnings, &seen),
        };
        Err(std::iter::once(message)
            .chain(cookies)
            .chain(asked)
            .collect::<Vec<_>>()
            .join("\n"))
    }

    #[tool(
        description = "Save the response the last send_request of `path` got this session as a \
                       named example in the request file, where mock_start serves it and \
                       read_request lists it. Every secret value the request knew is replaced \
                       by its placeholder, cookies and credential headers are masked, and a \
                       binary body holding a secret is left out. Errors when the request was \
                       not sent this session or `name` is blank or taken.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn save_example(
        &self,
        Parameters(args): Parameters<SaveExampleArgs>,
    ) -> Result<Json<SavedExample>, String> {
        let (path, example, description, withheld) = examples::prepare(&self.last_sends, &args)?;
        self.with_collection_write(move |c| {
            let (index, name) = examples::save(c, &path, &args.name, &description, &example)?;
            Ok(Json(SavedExample {
                path: args.path,
                name,
                index,
                body_withheld: withheld,
            }))
        })
        .await
    }

    #[tool(
        description = "Add a response example written by hand to the request at `path`, \
                       sending nothing: `status` (100 to 599) with optional `status_text`, \
                       `headers` and `body`. mock_start serves it and read_request lists it. \
                       The body is saved as written, its kind taken from the Content-Type \
                       header (JSON, XML, HTML, else text); a binary Content-Type with a body \
                       is refused. Every secret value the request knows under `environment` \
                       (the server's default when absent) is replaced by its placeholder and \
                       cookies and credential headers are masked, so the mock serves the \
                       masked text; `masked` names the headers that changed. At most 100 \
                       headers, a body under 2 MiB, a `name` of at most 256 bytes, a \
                       `description` of at most 16 KiB, a `path` of at most 4096 bytes and an \
                       `environment` name of at most 256 bytes. Errors, writing nothing, when \
                       `name` is blank or taken, a value is invalid or over its limit, or the \
                       secret values cannot be checked. A save that cannot write the file \
                       says that the request file was not changed.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn add_example(
        &self,
        Parameters(args): Parameters<AddExampleArgs>,
    ) -> Result<Json<AddedExample>, String> {
        let (options, store) = (Arc::clone(&self.options), Arc::clone(&self.store));
        let (runtime, tokens) = (self.runtime.clone(), self.tokens.clone());
        let overlay = self.overlay.clone();
        // Sizes are checked first, so an oversized call costs no lock and no secret lookup.
        examples::check_sizes(&args)?;
        // What the session learned is masked too, even when no variable holds it.
        let derived = self.seen().values().to_vec();
        // One write lock spans the secret lookup and the save, so both see the same request.
        self.with_collection_write(move |c| {
            let environment = args.environment.clone();
            let ctx = move |c: &Collection| {
                let (env, no_vars) = (environment.as_deref(), Default::default());
                send::unsent_context(c, env, &no_vars, &options, store, runtime, tokens, overlay)
            };
            examples::add(c, args, &derived, ctx).map(Json)
        })
        .await
    }

    #[tool(
        description = "Rename the saved example named `example` of the request at `path` to \
                       `name`, both trimmed. Errors when no example or more than one has that \
                       name, or another example already has `name`.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn rename_example(
        &self,
        Parameters(args): Parameters<RenameExampleArgs>,
    ) -> Result<Json<RenamedExample>, String> {
        self.with_collection_write(move |c| examples::rename(c, args).map(Json))
            .await
    }

    #[tool(
        description = "Remove the saved example named `example` from the request at `path`, so \
                       mock_start no longer serves it. The request file is git-tracked, so git \
                       can bring it back. Errors when no example or more than one has that name.",
        annotations(destructive_hint = true, open_world_hint = false)
    )]
    async fn delete_example(
        &self,
        Parameters(args): Parameters<DeleteExampleArgs>,
    ) -> Result<Json<DeletedExample>, String> {
        self.with_collection_write(move |c| examples::delete(c, args).map(Json))
            .await
    }

    #[tool(
        description = "Return the exchange the last send_request of `path` made this session as \
                       a HAR 1.2 document with one entry, as the app's Export as HAR writes it: \
                       the request as sent, with every secret value, credential header and \
                       derived credential (OAuth 2.0 tokens, signatures) replaced by \
                       `[redacted]`. Each body is cut at `max_body_bytes` (32 KiB when \
                       absent, 1 MiB at most) with a note in the entry's `comment`; a binary \
                       response body gives its type and size only unless `max_body_bytes` is \
                       raised past 32 KiB. Errors when the request was not sent this session \
                       or its binary response body holds a secret.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn export_har(
        &self,
        Parameters(args): Parameters<ExportHarArgs>,
    ) -> Result<Json<ExportedHar>, String> {
        examples::export_har(&self.last_sends, args).map(Json)
    }

    #[tool(
        description = "Export the whole collection as OpenAPI 3.1, the text `apinata export \
                       --format openapi` writes: `json` (the default) or `yaml` in `format`, \
                       environments as servers. Secret values are never part of it. The text \
                       is cut to `max_bytes` (32 KiB default, 1 MiB at most) and `truncated` \
                       says whether it was; `notes` lists what OpenAPI cannot carry. Nothing \
                       is sent or written.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn export_openapi(
        &self,
        Parameters(args): Parameters<ExportOpenapiArgs>,
    ) -> Result<Json<ExportDoc>, String> {
        let format = export::format(args.format.as_deref())?;
        let seen = self.seen();
        self.with_collection(move |c| export::openapi(c, format, args.max_bytes, &seen))
            .await
            .map(Json)
    }

    #[tool(
        description = "Export the whole collection as a Postman v2.1 collection, the text \
                       `apinata export --format postman` writes. Secret values are never part \
                       of it. The text is cut to `max_bytes` (32 KiB default, 1 MiB at most) \
                       and `truncated` says whether it was; `notes` lists what Postman cannot \
                       carry. Scripts are translated to Postman's script API unless \
                       `keep_scripts` is true. Nothing is sent or written.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn export_postman(
        &self,
        Parameters(args): Parameters<ExportPostmanArgs>,
    ) -> Result<Json<ExportDoc>, String> {
        let seen = self.seen();
        let keep = args.keep_scripts.unwrap_or(false);
        self.with_collection(move |c| Ok(export::postman(c, args.max_bytes, keep, &seen)))
            .await
            .map(Json)
    }

    #[tool(
        description = "Remove the username and password from the URLs that saved examples \
                       recorded, in every request file. The requests' own URLs are never \
                       changed. Lists the examples it would change unless `write` is true; \
                       with `write`, only files holding such an example are saved. Reports the \
                       scrubbed URLs, never the removed credentials.",
        annotations(
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn scrub_example_userinfo(
        &self,
        Parameters(args): Parameters<ScrubArgs>,
    ) -> Result<Json<ScrubbedUserinfo>, String> {
        self.with_collection_write(move |c| examples::scrub(c, args.write).map(Json))
            .await
    }

    #[tool(
        description = "Run every request under the folder `path` (a request file runs alone; \
                       empty runs the whole collection) in the app's order, and return each \
                       outcome, status and assertion verdicts, without bodies. `bail` stops at \
                       the first failure; `tags` and `exclude_tags` filter by request tag, \
                       `tests_only` keeps only requests with their own assertions or `test(...)` \
                       calls and reports the rest as `skipped_without_tests`, and \
                       `delay_ms` pauses between requests. `retries` (0 to 10) sends a request again when the send \
                       fails in transit or the answer is 502, 503 or 504, pausing `retry_delay_ms` (a longer \
                       Retry-After wins); POST and PATCH retry only with `retry_unsafe`, and a retried item \
                       reports `attempts`; a run cancelled during the pause before a retry also \
                       reports `last_attempt_error`, the failure of the attempt before. `fail_on_status` (`error` for \
                       400 and above, `4xx` or `5xx`) fails a request whose final reply is in that range even with \
                       no assertions, and the item reports `status_failure`. Reports progress per request; a \
                       cancel stops the run. A skipped result reports `skipped_by`: `bail`, `script_stop`, \
                       `script` or `cancel`. The summary counts `unverified` (passed with every check skipped) \
                       and `no_tests` (passed with no check at all), both subsets of `passed`. Event-streams end at `stream_max_seconds` \
                       (default 30) or `stream_max_events` (default 10000). `timeout_secs` (1 to 86400) caps every \
                       request's timeout, the lower of it and the request's own applying. Only local hosts and hosts the user trusts are \
                       sent to. `iterations` (1 to 100) repeats the run and `data` (inline rows, at most \
                       100, never a file) runs it once per row with each key as a variable; the \
                       result then groups requests per iteration with that iteration's data, and \
                       `results` is empty. `disable_cookies` neither stores nor sends cookies \
                       for that run only. A result carries `query_mismatch` when its request's \
                       URL and params disagree; the URL's query is sent. TLS verification \
                       cannot be turned off here: the host policy decides trust, so there is no \
                       `insecure` option. gRPC items are called with their saved messages and \
                       pass on status OK, or by their tests and assertions when any gave \
                       a pass or fail; their result carries `grpc` (method, status, status_name, \
                       message, sent, received, duration_ms). Their grpc:before-call-start and \
                       grpc:after-call-end hooks and tests run, gated like any script. \
                       MCP items over HTTP run each saved call as its own result, in order over \
                       one session; a call passes unless the tool reports isError, or by its \
                       assertions when any gave a pass or fail, and its result carries `mcp` \
                       (call, title, tool, is_error, duration_ms). Their before-request scripts \
                       do not run. MCP items that run a local command are skipped and never \
                       started. \
                       `contract` checks each HTTP response against the collection's OpenAPI \
                       description: its status, content type, required headers and JSON body. \
                       Absent, the collection's `extensions.apinata.contract.enabled` decides. \
                       The result's `contract` is null when nothing was checked, else `operation`, \
                       `matched_by` (`recorded`, `key` or `path_template`) and `checks`, each \
                       check with `kind`, `verdict` (`pass`, `fail` or `skipped`), a `reason` \
                       when skipped and `failures` (`instance_path`, `schema_path`, `reason`). \
                       A request is matched to an operation by its import record, by its written \
                       path such as `{{base}}/pets/:id`, or else by the path that was sent \
                       (`path_template`, so `{{base}}/pets/42` is `GET /pets/{}`); hosts are not \
                       compared, so read `operation` after a `path_template` match. A request \
                       that matches no operation, or more than one, gets one skipped `operation` \
                       check. A description \
                       that cannot be loaded is an error and the run is not sent; a \
                       description link on a host that is not local needs the user's approval \
                       like any other host, and until it is approved nothing is sent. \
                       A failed check fails its request, and the summary counts the checks as \
                       contract_passed, contract_failed and contract_skipped.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = true
        )
    )]
    async fn run_folder(
        &self,
        Parameters(args): Parameters<RunArgs>,
        context: RequestContext<RoleServer>,
    ) -> Result<Json<RunResult>, String> {
        let (options, store) = (Arc::clone(&self.options), Arc::clone(&self.store));
        let (runtime, tokens) = (self.runtime.clone(), self.tokens.clone());
        let overlay = self.overlay.clone();
        let (data, count) = args.iteration_plan()?;
        let (retries, retry_delay, retry_unsafe) = args.retry_plan()?;
        let status_rule = args.status_rule()?;
        let degree = args.parallel_degree()?;
        // A cookieless run gets its own executor over the shared jar with both switches off, so
        // nothing shared is mutated and concurrent sends keep their cookies.
        let cap = send::timeout_cap(args.timeout_secs)?;
        let exec = if args.disable_cookies || cap.is_some() {
            let mut options = self.exec_options.clone().timeout_cap(cap);
            if args.disable_cookies {
                options = options.store_cookies(false).send_cookies(false);
            }
            Arc::new(Executor::new(options).map_err(|e| e.to_string())?)
        } else {
            Arc::clone(&self.exec)
        };
        let (bail, skip) = (args.bail, args.skip_scripts);
        let (path, delay) = (args.path.clone(), Duration::from_millis(args.delay_ms));
        let filter = args.tag_filter();
        let (tests_only, wanted) = (args.tests_only, args.contract);
        let limits = send::stream_limits(args.stream_max_seconds, args.stream_max_events);
        let plan_filter = filter.clone();
        // Both plans below take the same options, so the run executes exactly what was gated.
        let plan_options = PlanOptions::new().grpc(true).mcp(McpPlan::new());
        let prepare_options = plan_options.clone();
        let (ctx, plan) = self
            .with_collection(move |c| {
                let no_vars = Default::default();
                let env = args.environment.as_deref();
                let ctx =
                    send::context(c, env, &no_vars, &options, store, runtime, tokens, overlay)?;
                // A plan that cannot run in parallel is refused before any approval is filed or
                // token fetched; scripts count as running, since the gate has not ruled yet.
                let plan = run::plan(c, &args.path, &plan_filter, tests_only, &plan_options)?;
                let plan = run::parallel(plan, degree, &ctx, !skip)?;
                Ok((ctx, plan))
            })
            .await?;
        // The description is loaded before the script gate, so a refusal files no script approval.
        let contract = self.contract_for(wanted).await?;
        let requests: Vec<_> = plan
            .items()
            .cloned()
            .zip(plan.requests().cloned())
            .collect();
        self.trust.refresh();
        let mut early = Redactor::default();
        for (_, file) in &requests {
            early.add_values(assertion_sensitive_values(file, &ctx));
        }
        self.remember(&early);
        // One gate for the whole run, decided before any token is fetched or byte sent. Each
        // request's texts are filtered before they are pooled, so a real script is never hidden
        // behind the same text in another request's assertion. A gRPC item's texts are only
        // the hooks and tests it runs, so its inherited HTTP scripts are never filed.
        let mut hashes: Vec<String> = requests
            .iter()
            .flat_map(|(_, file)| script_texts(file, &ctx))
            .filter(|t| scripts::asks_approval(&t.kind))
            .map(|t| t.hash)
            .collect();
        hashes.sort();
        hashes.dedup();
        let scripts = scripts::gate(
            &hashes,
            skip,
            self.options.root(),
            self.options.script_trust_path(),
            self.inbox.as_ref(),
            &path,
        )?;
        // A pre-request script may set auth or headers, so its request is judged at send time;
        // an MCP item's before-connect script does the same for its session, judged at connect.
        // gRPC calls run no pre-request script, so they are checked before the run.
        let scripted: HashSet<ItemPath> = if skip {
            HashSet::new()
        } else {
            requests
                .iter()
                .filter(|(_, file)| {
                    let wanted = match file.kind() {
                        RequestKind::Grpc => return false,
                        RequestKind::Mcp => ScriptPhase::BeforeConnect,
                        _ => ScriptPhase::PreRequest,
                    };
                    script_texts(file, &ctx).iter().any(
                        |t| matches!(t.kind, ScriptTextKind::Script { phase, .. } if phase == wanted),
                    )
                })
                .map(|(item, _)| item.clone())
                .collect()
        };

        // A client cancel fires core's handle, which stops a token fetch or the send in flight
        // and skips the rest.
        let cancel = CancelHandle::new();
        let watcher = {
            let (ct, cancel) = (context.ct.clone(), cancel.clone());
            tokio::spawn(async move {
                ct.cancelled().await;
                cancel.cancel();
            })
        };
        // Every token is in the cache before the first send, so a refused token host stops
        // the run with nothing sent.
        let how = AuthorizeOptions::new();
        for (item, file) in requests.iter().filter(|(item, _)| !scripted.contains(item)) {
            let refused = match exec.prepare_auth(file, &ctx, &how, &cancel).await {
                Ok(()) => continue,
                Err(OAuth2Error::Cancelled) => {
                    watcher.abort();
                    return Err("cancelled; nothing was sent".to_owned());
                }
                Err(OAuth2Error::Exec(e)) => {
                    self.trust
                        .refusal(&e, item.as_str(), self.inbox.as_ref(), &self.seen())
                }
                Err(e) => format!(
                    "`{}`: {}",
                    item.as_str(),
                    send::oauth2_message(&e, file, &ctx)
                ),
            };
            watcher.abort();
            // The item never resolves here, so its hidden characters are looked for apart.
            let unsent = unsent_hidden_warnings(file, &ctx);
            return Err(with_warnings(refused, &unsent, &self.seen()));
        }

        let (redactor, prepared) = self
            .with_collection(move |c| {
                Ok(run::prepare(
                    c,
                    &path,
                    &filter,
                    tests_only,
                    &prepare_options,
                    (degree, !skip),
                    ctx,
                    &scripted,
                ))
            })
            .await
            .inspect_err(|_| watcher.abort())?;
        // Registered before the outcome is looked at, so a refusal quoting a secret is scrubbed.
        self.remember(&redactor);
        let prepared = prepared.inspect_err(|_| watcher.abort())?;

        // The runner reports from a synchronous callback; a channel carries each finished
        // request to this task, which sends it on as a progress notification.
        let (tx, mut finished) = tokio::sync::mpsc::unbounded_channel();
        let on_event = Box::new(move |event: RunEvent| {
            if let RunEvent::RequestFinished { index, result } = event {
                let _ = tx.send((index, result));
            }
        });
        let mut run_options = RunOptions::new();
        if let Some(data) = data.clone() {
            run_options = run_options.iterations(data);
        }
        if let Some(n) = count {
            run_options = run_options.iteration_count(n);
        }
        let running = tokio::spawn(apinata_core::run(
            prepared.plan.clone(),
            prepared.ctx.clone(),
            exec,
            run_options
                .stream(limits)
                .bail(bail)
                .scripts(scripts)
                .delay(delay)
                .retries(retries)
                .retry_delay(retry_delay)
                .retry_unsafe(retry_unsafe)
                .fail_on_status(status_rule)
                .contract(contract)
                .guard({
                    let seen = Arc::clone(&self.seen);
                    Arc::new(move |req| run::host_guard(req, &seen))
                })
                .grpc_guard({
                    let seen = Arc::clone(&self.seen);
                    Arc::new(move |t: &GrpcTarget| run::grpc_guard(t, &seen))
                })
                .mcp_guard({
                    let seen = Arc::clone(&self.seen);
                    Arc::new(move |t: &McpTarget| run::mcp_guard(t, &seen))
                }),
            cancel,
            on_event,
        ));
        let token = context.meta.get_progress_token();
        let total = prepared.plan.requests().count();
        while let Some((index, result)) = finished.recv().await {
            // What a script read is remembered before anything about the result is reported.
            let mut read = Redactor::default();
            read.add_values(result.script_sensitive_values());
            read.add_values(result.derived_credentials());
            read.add_values(result.hidden_values());
            self.remember(&read);
            if let Some(token) = &token {
                let message = self.seen().scrub(&format!(
                    "{}: {}",
                    result.path.as_str(),
                    run::outcome(result.outcome)
                ));
                let progress = ProgressNotificationParam::new(token.clone(), (index + 1) as f64)
                    .with_total(total as f64)
                    .with_message(message);
                let _ = context.peer.notify_progress(progress).await;
            }
        }
        watcher.abort();
        let report = running.await.map_err(|_| PANICKED.to_owned())?;
        let mut read = Redactor::default();
        for result in &report.results {
            read.add_values(result.script_sensitive_values());
            read.add_values(result.derived_credentials());
            read.add_values(result.hidden_values());
        }
        self.remember(&read);
        let seen = self.seen();
        let exec_error =
            |e: &ExecError, item: &str| self.trust.refusal(e, item, self.inbox.as_ref(), &seen);
        // A host refused to a script's own send is filed for approval; the run reports no text.
        // A cancelled request files nothing, as a cancelled send_request does not.
        let finished = report
            .results
            .iter()
            .filter(|r| r.outcome != Outcome::Cancelled);
        for result in finished {
            for refused in result.script_refusals() {
                exec_error(refused, result.path.as_str());
            }
        }
        let items: Vec<_> = report
            .results
            .iter()
            .map(|r| (r.iteration, run::item(r, &prepared, &exec_error, &seen)))
            .collect();
        let (results, iterations) = if data.is_some() || count.is_some() {
            (Vec::new(), Some(run::group(items, data.as_ref(), &seen)))
        } else {
            (items.into_iter().map(|(_, i)| i).collect(), None)
        };
        Ok(Json(RunResult {
            summary: run::summary(&report.summary),
            results,
            iterations,
            load_errors: report.load_errors.iter().map(ToString::to_string).collect(),
            skipped_files: (report.skipped_files.iter())
                .map(ToString::to_string)
                .collect(),
            skipped_without_tests: prepared.plan.untested_dropped(),
        }))
    }

    #[tool(
        description = "Load test the requests under the folder `path` (a request file alone; \
                       empty loads the whole collection): `users` virtual users (1 to 64) each \
                       send the requests in turn for `duration_secs` (1 to 300), or until \
                       `iterations` (1 to 100000) across all users, starting evenly over \
                       `ramp_up_secs`, or following `profile`: `spike` (`base_users`, \
                       `at_secs`, `for_secs`), `peak` (`base_users`, `rise_secs`, `hold_secs`, \
                       `fall_secs`) or `stages` (each `secs` and `users`). Returns the CLI's \
                       JSON report: counts, latency percentiles, errors, why the run stopped \
                       and, for a profile, `by_stage`; `timeline: true` adds the report's \
                       timeline of at most 60 points. Only local hosts are \
                       reached: a load run sends far more than one approval could cover, so a \
                       plan reaching any other host, trusted or not, is refused before anything \
                       is sent or filed. Keep `duration_secs` under the client's tool timeout. \
                       Reports progress once a second; a cancel stops the run. One load run at \
                       a time per server: a second call while one runs is refused. \
                       `delay_ms` pauses each user between requests, `skip_scripts` runs \
                       without scripts, `fail_on_status` (`error`, `4xx` or `5xx`) counts a \
                       reply in range as failed, `tags`, `exclude_tags` and `tests_only` filter \
                       the requests, and `timeout_secs` (1 to 86400) caps every request's \
                       timeout. `max_p95_ms`, `max_p99_ms`, `max_avg_ms`, `max_error_rate_pct` \
                       and `min_rps` set limits; the report's `limits` lists each with whether \
                       it passed.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = true
        )
    )]
    async fn run_load(
        &self,
        Parameters(args): Parameters<LoadArgs>,
        context: RequestContext<RoleServer>,
    ) -> Result<Json<LoadResult>, String> {
        let Ok(_slot) = self.load_slot.try_lock() else {
            return Err(
                "a load run is already in progress on this server; wait for it to finish"
                    .to_owned(),
            );
        };
        let load_options = args.options()?;
        let status_rule = args.status_rule()?;
        let cap = send::timeout_cap(args.timeout_secs)?;
        let exec = if cap.is_some() {
            let options = self.exec_options.clone().timeout_cap(cap);
            Arc::new(Executor::new(options).map_err(|e| e.to_string())?)
        } else {
            Arc::clone(&self.exec)
        };
        let (options, store) = (Arc::clone(&self.options), Arc::clone(&self.store));
        let (runtime, tokens) = (self.runtime.clone(), self.tokens.clone());
        let overlay = self.overlay.clone();
        let skip = args.skip_scripts;
        let delay = Duration::from_millis(args.delay_ms);
        let filter = args.tag_filter();
        let (path, tests_only) = (args.path.clone(), args.tests_only);
        let environment = args.environment.clone();
        self.trust.refresh();
        let (ctx, plan) = self
            .with_collection(move |c| {
                let no_vars = Default::default();
                let env = environment.as_deref();
                let ctx =
                    send::context(c, env, &no_vars, &options, store, runtime, tokens, overlay)?;
                let load = PlanOptions::new().load_test(true);
                let plan = run::plan(c, &path, &filter, tests_only, &load)?;
                Ok((ctx, plan))
            })
            .await?;
        // Every secret is remembered before a host is quoted, since the host list is never
        // redacted and only remembered values are scrubbed from the reply.
        let mut early = Redactor::default();
        early.add_values(ctx.secret_values());
        for file in plan.requests() {
            early.add_values(assertion_sensitive_values(file, &ctx));
        }
        self.remember(&early);
        // Refused before the script gate, so a run that cannot go ahead files no approval.
        let hosts = apinata_core::load_hosts(&plan, &ctx, exec.network());
        if !hosts.is_empty() {
            return Err(load::local_only(&hosts));
        }
        let mut hashes: Vec<String> = plan
            .requests()
            .flat_map(|file| script_texts(file, &ctx))
            .filter(|t| scripts::asks_approval(&t.kind))
            .map(|t| t.hash)
            .collect();
        hashes.sort();
        hashes.dedup();
        let scripts = scripts::gate(
            &hashes,
            skip,
            self.options.root(),
            self.options.script_trust_path(),
            self.inbox.as_ref(),
            &args.path,
        )?;
        // The guard judges each request as sent, so a `Host:` header cannot front a remote
        // origin through a local address.
        let run_options = RunOptions::new()
            .stream(send::stream_limits(None, None))
            .scripts(scripts)
            .delay(delay)
            .fail_on_status(status_rule)
            .guard({
                let seen = Arc::clone(&self.seen);
                Arc::new(move |req| run::host_guard(req, &seen))
            });
        let users = args.users;
        let total = args.duration_secs as f64;
        // A client cancel fires the run's handle, which stops every user's sends.
        let cancel = CancelHandle::new();
        let watcher = {
            let (ct, cancel) = (context.ct.clone(), cancel.clone());
            tokio::spawn(async move {
                ct.cancelled().await;
                cancel.cancel();
            })
        };
        // The runner ticks from a synchronous callback; a channel carries each snapshot to
        // this task, which sends it on as a progress notification.
        let (tx, mut ticks) = tokio::sync::mpsc::unbounded_channel();
        let on_event = Box::new(move |event: LoadEvent| {
            if let LoadEvent::Tick(snapshot) = event {
                let _ = tx.send(snapshot);
            }
        });
        let running = tokio::spawn(apinata_core::run_load(
            plan,
            ctx,
            exec,
            run_options,
            load_options,
            cancel,
            on_event,
        ));
        let token = context.meta.get_progress_token();
        // Progress counts whole seconds and never repeats one, so it only ever rises; ticks in
        // the grace period after the duration stay at the total.
        let mut last_sent = None;
        while let Some(s) = ticks.recv().await {
            let Some(token) = &token else { continue };
            let secs = s.elapsed.as_secs().min(args.duration_secs);
            if last_sent == Some(secs) {
                continue;
            }
            last_sent = Some(secs);
            let message = self.seen().scrub(&load::tick_message(
                s.active_users,
                users,
                s.counts.sent,
                s.counts.errored,
                s.elapsed,
                s.latency.p95,
            ));
            let progress = ProgressNotificationParam::new(token.clone(), secs as f64)
                .with_total(total)
                .with_message(message);
            let _ = context.peer.notify_progress(progress).await;
        }
        watcher.abort();
        let report = running
            .await
            .map_err(|_| PANICKED.to_owned())?
            .map_err(|e| match e {
                // Hosts seen only once tokens are fetched are refused as not local too, since an
                // MCP load run cannot confirm them; local requests may already have gone out.
                LoadError::UnconfirmedHosts { hosts, .. } => load::local_only_after_fetch(&hosts),
                e => e.to_string(),
            })?;
        let parsed = serde_json::from_str(&report.to_json()).map_err(|e| e.to_string())?;
        Ok(Json(args.reply(parsed)))
    }

    #[tool(
        description = "Move the item at `path` into the folder `inside` (empty for the root), \
                       or above the sibling `before`, or below the sibling `after`; give exactly \
                       one. Siblings are renumbered. Returns the new path and whether anything \
                       changed; a place beside an item of an unknown type or a broken file is \
                       refused.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn move_item(
        &self,
        Parameters(args): Parameters<MoveArgs>,
    ) -> Result<Json<tree::Moved>, String> {
        self.with_collection_write(move |c| tree::move_item(c, &args).map(Json))
            .await
    }

    #[tool(
        description = "Move the item at `path` to the trash; a folder goes with everything in \
                       it. Its siblings are renumbered. Refused, changing nothing, when no trash \
                       is available.",
        annotations(destructive_hint = true, open_world_hint = false)
    )]
    async fn delete_item(
        &self,
        Parameters(args): Parameters<PathArgs>,
    ) -> Result<Json<Deleted>, String> {
        let (bin, log) = (self.options.trash_bin(), self.options.trash_record());
        self.with_collection_write(move |c| {
            tree::delete_item(c, &args.path, bin.as_ref(), log.as_ref()).map(Json)
        })
        .await
    }

    #[tool(
        description = "Put back the item the newest `delete_item` (or `apinata item rm`) in this \
                       collection moved to the trash, in its place among its siblings, which \
                       end up numbered 1..n. Refused, changing nothing, when something is at \
                       its path now. Only items this collection deleted are restored, newest \
                       first.",
        annotations(
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn restore_item(&self) -> Result<Json<RestoredItem>, String> {
        let (bin, log) = (self.options.trash_bin(), self.options.trash_record());
        self.with_collection_write(move |c| {
            tree::restore_item(c, bin.as_ref(), log.as_ref()).map(Json)
        })
        .await
    }

    #[tool(
        description = "Put back every request one `import_collection` update with `prune` (or \
                       `apinata import --update --prune`) moved to the trash, newest first, \
                       and number their folders 1..n: the newest prune, or the one `batch` \
                       names, past any other delete in the record. Refused, changing nothing, \
                       when `batch` is unknown, when the newest delete was a single \
                       `delete_item` and `batch` is absent (use `restore_item` for that delete; \
                       the refusal lists the recorded batch ids), or when any item cannot go \
                       back, listing each. If an item turns out to be gone from the trash or \
                       the trash fails, the ones before it stay restored and a warning says \
                       how many remain.",
        annotations(
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn restore_pruned(
        &self,
        Parameters(args): Parameters<RestorePrunedArgs>,
    ) -> Result<Json<RestoredPrune>, String> {
        let (bin, log) = (self.options.trash_bin(), self.options.trash_record());
        self.with_collection_write(move |c| {
            tree::restore_pruned(c, bin.as_ref(), log.as_ref(), args.batch.as_deref()).map(Json)
        })
        .await
    }

    #[tool(
        description = "Create an empty environment named `name`. The name is made safe for a \
                       file name and suffixed if taken. Returns the name used.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn create_environment(
        &self,
        Parameters(args): Parameters<NameArgs>,
    ) -> Result<Json<EnvNameResult>, String> {
        let store = Arc::clone(&self.store);
        self.with_collection_write(move |c| envs::create(c, &args.name, store.as_ref()).map(Json))
            .await
    }

    #[tool(
        description = "Copy the environment `name` (variables, colour, extends and stored \
                       secret values) to a new environment named `<name> copy`, suffixed if \
                       taken. Returns the name used and any steps that could not be finished.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn duplicate_environment(
        &self,
        Parameters(args): Parameters<NameArgs>,
    ) -> Result<Json<EnvNameResult>, String> {
        let store = Arc::clone(&self.store);
        self.with_collection_write(move |c| {
            envs::duplicate(c, &args.name, store.as_ref()).map(Json)
        })
        .await
    }

    #[tool(
        description = "Rename the environment `from` to `to`, moving its secret values and \
                       updating environments that extend it. Returns the new name and any steps \
                       that could not be finished.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn rename_environment(
        &self,
        Parameters(args): Parameters<RenameEnvArgs>,
    ) -> Result<Json<EnvNameResult>, String> {
        let store = Arc::clone(&self.store);
        self.with_collection_write(move |c| envs::rename(c, &args, store.as_ref()).map(Json))
            .await
    }

    #[tool(
        description = "Delete the environment `name`. An environment holding secret variables \
                       is refused; the user deletes it in the Apinata app. One that other \
                       environments extend is refused too, naming them; change their `extends` \
                       first.",
        annotations(destructive_hint = true, open_world_hint = false)
    )]
    async fn delete_environment(
        &self,
        Parameters(args): Parameters<NameArgs>,
    ) -> Result<Json<DeletedEnv>, String> {
        let store = Arc::clone(&self.store);
        self.with_collection_write(move |c| envs::delete(c, &args.name, store.as_ref()).map(Json))
            .await
    }

    #[tool(
        description = "Edit environment `name`: `remove` drops plain variables, then `set` adds \
                       or changes variables (absent fields keep their value). Secret values and \
                       types are never set, shown or removed here; `secret: true` moves a plain \
                       variable's value into the keychain, and is refused when that name already \
                       has a stored value. Two phases: the plain edits are saved \
                       first, then each variable is made secret, so a failure in the second \
                       phase leaves the plain edits saved and the error lists the variables \
                       still plain. `extends` names the environment this one inherits from, \
                       or null to clear it; extending itself, a missing environment or a \
                       cycle is refused. A value sent back as read_environment masked it \
                       (`<secret>`) keeps the stored value; a mask marker in a new or changed \
                       name or value is refused. Returns the environment without secret \
                       values.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn update_environment(
        &self,
        Parameters(args): Parameters<UpdateEnvArgs>,
    ) -> Result<Json<EnvironmentDoc>, String> {
        let (store, seen) = (Arc::clone(&self.store), self.seen());
        self.with_collection_write(move |c| {
            envs::update(c, "update_environment", &args, store.as_ref(), &seen).map(Json)
        })
        .await
    }

    #[tool(
        description = "List the global environments by name: the profile's environments that \
                       every collection can select, outside any collection and not in git.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn list_global_environments(&self) -> Result<Json<GlobalNames>, String> {
        self.with_globals(|g| Ok(Json(envs::list_globals(g)))).await
    }

    #[tool(
        description = "Read one global environment's variables. A secret variable shows its \
                       name and that it is secret, never its value.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn read_global_environment(
        &self,
        Parameters(args): Parameters<NameArgs>,
    ) -> Result<Json<EnvironmentDoc>, String> {
        self.with_globals(move |g| envs::read(g, &args.name).map(Json))
            .await
    }

    #[tool(
        description = "As create_environment, for the global environments.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn create_global_environment(
        &self,
        Parameters(args): Parameters<NameArgs>,
    ) -> Result<Json<EnvNameResult>, String> {
        let store = Arc::clone(&self.store);
        self.with_globals(move |g| envs::create(g, &args.name, store.as_ref()).map(Json))
            .await
    }

    #[tool(
        description = "As duplicate_environment, for the global environments.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn duplicate_global_environment(
        &self,
        Parameters(args): Parameters<NameArgs>,
    ) -> Result<Json<EnvNameResult>, String> {
        let store = Arc::clone(&self.store);
        self.with_globals(move |g| envs::duplicate(g, &args.name, store.as_ref()).map(Json))
            .await
    }

    #[tool(
        description = "As rename_environment, for the global environments.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn rename_global_environment(
        &self,
        Parameters(args): Parameters<RenameEnvArgs>,
    ) -> Result<Json<EnvNameResult>, String> {
        let store = Arc::clone(&self.store);
        self.with_globals(move |g| envs::rename(g, &args, store.as_ref()).map(Json))
            .await
    }

    #[tool(
        description = "As update_environment, for the global environments, under the same \
                       secret rules.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn update_global_environment(
        &self,
        Parameters(args): Parameters<UpdateEnvArgs>,
    ) -> Result<Json<EnvironmentDoc>, String> {
        let (store, seen) = (Arc::clone(&self.store), self.seen());
        self.with_globals(move |g| {
            envs::update(g, "update_global_environment", &args, store.as_ref(), &seen).map(Json)
        })
        .await
    }
}

#[tool_handler]
impl ServerHandler for ApinataServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_resources()
                .enable_resources_list_changed()
                .enable_resources_subscribe()
                .enable_prompts()
                .build(),
        )
        .with_server_info(
            Implementation::new("apinata", env!("CARGO_PKG_VERSION")).with_title("Apinata"),
        )
        .with_instructions(INSTRUCTIONS)
    }

    // The watcher starts once the client has said it is ready, since it needs the peer to push to.
    async fn on_initialized(&self, context: NotificationContext<RoleServer>) {
        let started = self
            .watcher
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some();
        if started {
            return;
        }
        if let Some(handle) = crate::watch::start(self.without_watcher(), context.peer).await {
            let mut slot = self.watcher.lock().unwrap_or_else(|e| e.into_inner());
            // A repeated `initialized` may have raced here; the first watcher stays.
            if slot.is_none() {
                *slot = Some(handle);
            }
        }
    }

    // Resources are scrubbed with the session redactor, as tool results are, after it has learned
    // the collection's secrets: a value pasted into a request file must not reach the client.
    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        let (options, store) = (Arc::clone(&self.options), Arc::clone(&self.store));
        let (mut listed, secrets) = self
            .with_collection(move |c| {
                Ok((
                    resources::list(c),
                    resources::secret_values(c, &options, &store),
                ))
            })
            .await
            .map_err(|e| self.scrub_error(ErrorData::internal_error(e, None)))?;
        self.learn(secrets);
        let seen = self.seen();
        for resource in &mut listed {
            resource.name = seen.scrub(&resource.name);
            resource.title = resource.title.as_deref().map(|t| seen.scrub(t));
        }
        Ok(ListResourcesResult::with_all_items(listed))
    }

    async fn list_prompts(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListPromptsResult, ErrorData> {
        Ok(ListPromptsResult::with_all_items(prompts::list()))
    }

    // The prompt text is scrubbed like a tool result, after the session has learned the secrets.
    async fn get_prompt(
        &self,
        request: GetPromptRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<GetPromptResponse, ErrorData> {
        let (options, store) = (Arc::clone(&self.options), Arc::clone(&self.store));
        let (outcome, secrets) = self
            .with_collection(move |c| {
                let outcome = prompts::get(c, &request.name, request.arguments.as_ref());
                Ok((outcome, resources::secret_values(c, &options, &store)))
            })
            .await
            .map_err(|e| self.scrub_error(ErrorData::internal_error(e, None)))?;
        self.learn(secrets);
        match outcome {
            Ok(mut result) => {
                let seen = self.seen();
                for message in &mut result.messages {
                    if let ContentBlock::Text(text) = &mut message.content {
                        text.text = seen.scrub(&text.text);
                    }
                }
                Ok(result.into())
            }
            Err(message) => Err(self.scrub_error(ErrorData::invalid_params(message, None))),
        }
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        let (options, store) = (Arc::clone(&self.options), Arc::clone(&self.store));
        let uri = request.uri.clone();
        let (outcome, secrets) = self
            .with_collection(move |c| {
                let outcome = match resources::parse(&uri, c.name()) {
                    Some(target) => resources::read(c, &target),
                    None => Err(ReadError::NotFound),
                };
                Ok((outcome, resources::secret_values(c, &options, &store)))
            })
            .await
            .map_err(|e| self.scrub_error(ErrorData::internal_error(e, None)))?;
        self.learn(secrets);
        match outcome {
            Ok(mut document) => {
                self.seen().scrub_json(&mut document);
                let contents = ResourceContents::text(document.to_string(), request.uri)
                    .with_mime_type("application/json");
                Ok(ReadResourceResult::new(vec![contents]).into())
            }
            Err(ReadError::NotFound) => Err(ErrorData::resource_not_found(
                "no such resource in this collection",
                None,
            )),
            Err(ReadError::Failed(e)) => Err(self.scrub_error(ErrorData::internal_error(e, None))),
        }
    }

    // Only URIs that name a resource of this collection can be subscribed to.
    #[allow(deprecated)]
    async fn subscribe(
        &self,
        request: SubscribeRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<(), ErrorData> {
        self.check_resource_uri(&request.uri).await?;
        self.subscriptions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(request.uri);
        Ok(())
    }

    #[allow(deprecated)]
    async fn unsubscribe(
        &self,
        request: UnsubscribeRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<(), ErrorData> {
        self.check_resource_uri(&request.uri).await?;
        self.subscriptions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&request.uri);
        Ok(())
    }

    // Every tool call passes through here, so no result or error reaches the client unscrubbed.
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        // A tool that writes collection files may have changed the listing, even when it then
        // failed, so it is compared with what the client last saw.
        let tool = self.get_tool(&request.name);
        let known = tool.is_some();
        let read_only = tool
            .and_then(|tool| tool.annotations)
            .and_then(|a| a.read_only_hint)
            .unwrap_or(false);
        let mutates = announces_list_change(&request.name, read_only);
        // A mask marker in text a tool would store, or a string over its size limit, is refused
        // here, before the tool runs. An unknown tool is left to the router.
        let arguments = request.arguments.as_ref().filter(|_| known);
        let refused = markers::refused(&request.name, arguments)
            .or_else(|| limits::refused(&request.name, mutates, arguments));
        if let Some(message) = refused {
            let refusal = CallToolResult::error(vec![ContentBlock::text(message)]);
            return Ok(CallToolResponse::Complete(refusal));
        }
        let peer = context.peer.clone();
        // Held until the listing is recorded and announced, even if this call is cancelled.
        let _write = mutates.then(|| self.writes.enter());
        let call = ToolCallContext::new(self, request, context);
        let outcome = self.tool_router.call(call).await;
        if mutates {
            // Even a failed tool may have written files. The listing is read and recorded in one
            // collection pass, so a stale watcher snapshot cannot regress it, and only the side
            // that records a difference announces it.
            let this = self.clone();
            let changed = self
                .with_collection(move |c| Ok(this.record_listing(resources::signature(c))))
                .await
                .unwrap_or(true);
            if changed {
                // The client may have gone away; the tool's own result is still returned.
                let _ = peer.notify_resource_list_changed().await;
            }
        }
        match outcome {
            Ok(response) => Ok(self.scrub(response)),
            Err(error) => Err(self.scrub_error(error)),
        }
    }
}

/// Whether a call to the tool may have changed the resource list, so the client is told to list
/// again: any tool that is not read-only and not known to write no collection file.
fn announces_list_change(name: &str, read_only: bool) -> bool {
    !read_only && !NO_FILE_WRITES.contains(&name)
}

/// Whether the item carries a pre-request, post-response or tests script, or an assertion, none
/// of which a single WebSocket send runs.
fn scripted_or_asserted(file: &RequestFile) -> bool {
    let phases = [
        ScriptPhase::PreRequest,
        ScriptPhase::PostResponse,
        ScriptPhase::Tests,
    ];
    phases.iter().any(|p| !file.script(*p).trim().is_empty()) || !file.assertions().is_empty()
}

/// True when the gRPC item has assertions or code in a phase a collection run executes on it.
/// HTTP-phase scripts are left out: no gRPC send runs them.
fn grpc_checked(file: &RequestFile) -> bool {
    let phases = [
        ScriptPhase::BeforeCallStart,
        ScriptPhase::AfterCallEnd,
        ScriptPhase::Tests,
    ];
    phases.iter().any(|p| !file.script(*p).trim().is_empty()) || !file.assertions().is_empty()
}

/// A tool error with the target's send-time warnings after it, since an error has no
/// `warnings` list and a failed connect is when they explain the most. For a request that
/// never left; [`with_sent_warnings`] is for one that did.
pub(crate) fn with_warnings(
    error: String,
    warnings: &[apinata_core::Warning],
    seen: &Redactor,
) -> String {
    // "The expired token was sent anyway" is untrue of a call that was never made.
    let said: Vec<_> = (warnings.iter())
        .filter(|w| **w != apinata_core::Warning::OAuth2TokenExpired)
        .cloned()
        .collect();
    with_sent_warnings(error, &said, seen)
}

/// Whether a failed send's request reached a server: a hop of it was answered, or it broke
/// off after the connection was made. A refusal, a failed connect and a timeout, which may
/// have come before the connection, do not count.
fn left_for_the_server(result: &apinata_core::RequestResult) -> bool {
    let broke_off = result.unanswered.is_some()
        && matches!(
            result.error,
            Some(RunError::Exec(ExecError::Transport { .. }))
        );
    broke_off || !result.timeline.is_empty()
}

/// [`with_warnings`] for a request that left for the server, so every warning is true of it.
fn with_sent_warnings(
    error: String,
    warnings: &[apinata_core::Warning],
    seen: &Redactor,
) -> String {
    (send_time_warnings(warnings, seen).iter())
        .fold(error, |text, warning| format!("{text}; warning: {warning}"))
}

/// A session target's send-time warnings as text, scrubbed like every other line of a result.
fn send_time_warnings(warnings: &[apinata_core::Warning], seen: &Redactor) -> Vec<String> {
    (warnings.iter())
        .map(|warning| seen.scrub(&warning.to_string()))
        .collect()
}

/// Marks a host refusal as one of a script's own requests, since the request itself was sent.
fn script_refusal(message: &str) -> String {
    format!("a script's own request was not sent: {message}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const ROOT: &str = "opencollection: \"1.0.0\"\ninfo:\n  name: shop\n";

    /// A server whose secrets live in memory, so no test touches the machine's keychain.
    fn open_server(options: McpOptions) -> Result<ApinataServer, McpError> {
        ApinataServer::with_store(options, Arc::new(apinata_core::MemoryStore::new()))
    }

    fn collection() -> tempfile::TempDir {
        let dir = tempfile::TempDir::new().expect("tempdir");
        fs::write(dir.path().join("opencollection.yml"), ROOT).expect("write");
        dir
    }

    // The notifier task must not keep the watcher slot alive: once the session ends and the
    // last outside clone is gone, the slot (and the OS watcher in it) has to be freed.
    #[tokio::test]
    async fn ending_the_session_frees_the_watcher_slot() {
        use rmcp::ServiceExt;
        use std::time::Duration;

        let dir = collection();
        let server = open_server(McpOptions::new(dir.path())).expect("opens");
        let slot = Arc::downgrade(&server.watcher);
        let (server_io, client_io) = tokio::io::duplex(64 * 1024);
        let serving = tokio::spawn(async move {
            let running = server.serve(server_io).await.expect("serves");
            let _ = running.waiting().await;
        });
        let client = ().serve(client_io).await.expect("client connects");

        // The watcher starts after the client's `initialized`, so wait for the slot to fill.
        let started = async {
            loop {
                if let Some(slot) = slot.upgrade()
                    && slot.lock().unwrap_or_else(|e| e.into_inner()).is_some()
                {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(10), started)
            .await
            .expect("the watcher starts");

        client.cancel().await.expect("client stops");
        serving.await.expect("server task ends");
        let freed = async {
            while slot.upgrade().is_some() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(10), freed)
            .await
            .expect("the watcher slot is freed");
    }

    #[test]
    fn protocol_errors_are_scrubbed_in_message_and_data() {
        let dir = collection();
        let options = McpOptions::new(dir.path()).env_var("key", "cli-Secret-5");
        let server = ApinataServer::new(options).expect("opens");
        let error = ErrorData::invalid_params(
            "bad value cli-Secret-5",
            Some(serde_json::json!({"echo": "cli-Secret-5"})),
        );
        let scrubbed = server.scrub_error(error);
        assert_eq!(scrubbed.message, "bad value <secret>");
        assert_eq!(scrubbed.data, Some(serde_json::json!({"echo": "<secret>"})));
    }

    #[test]
    fn remembered_values_are_scrubbed_from_later_errors() {
        let dir = collection();
        let server = open_server(McpOptions::new(dir.path())).expect("opens");
        let mut sent = Redactor::default();
        sent.add_value("req-Token-77");
        server.remember(&sent);
        let scrubbed = server.scrub_error(ErrorData::invalid_params("saw req-Token-77", None));
        assert_eq!(scrubbed.message, "saw <secret>");
    }

    #[test]
    fn new_refuses_a_directory_without_opencollection_yml() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let err = open_server(McpOptions::new(dir.path()))
            .err()
            .expect("refused");
        assert!(matches!(err, McpError::Open(_)), "{err}");
    }

    /// A new tool must choose: read-only, or listed as writing files or not.
    #[test]
    fn every_tool_is_read_only_or_listed_for_the_notification_policy() {
        let dir = collection();
        let server = open_server(McpOptions::new(dir.path())).expect("opens");
        let tools = server.tool_router.list_all();
        let mut unsorted = Vec::new();
        for tool in &tools {
            let read_only = tool.annotations.as_ref().and_then(|a| a.read_only_hint) == Some(true);
            let name = tool.name.as_ref();
            let (quiet, writes) = (NO_FILE_WRITES.contains(&name), WRITES_FILES.contains(&name));
            assert!(!(quiet && writes), "{name} is on both lists");
            assert!(
                !(read_only && (quiet || writes)),
                "{name} is read-only and listed"
            );
            if !read_only && !quiet && !writes {
                unsorted.push(name.to_owned());
            }
        }
        assert!(
            unsorted.is_empty(),
            "list these in NO_FILE_WRITES or WRITES_FILES: {unsorted:?}"
        );
        for listed in NO_FILE_WRITES.iter().chain(WRITES_FILES) {
            assert!(
                tools.iter().any(|t| t.name == *listed),
                "{listed} is not a tool"
            );
        }
    }

    /// Every string a tool's schema takes must be classed in limits.rs: limited as a kind, or
    /// listed as free or outside with its reason. A limited one passes at its limit and is
    /// refused one byte over.
    #[test]
    fn every_string_argument_is_size_limited_or_listed() {
        use limits::Class;
        use serde_json::{Value, json};

        let dir = collection();
        let server = open_server(McpOptions::new(dir.path())).expect("opens");
        let tools = server.tool_router.list_all();
        let mut found = Vec::new();
        let (mut limited, mut unsorted) = (0, Vec::new());
        for tool in &tools {
            let name = tool.name.as_ref();
            let schema = Value::Object((*tool.input_schema).clone());
            for leaf in limits::leaves(&schema) {
                let class = limits::class(name, &leaf.at);
                found.push((name, leaf.at.clone()));
                let kind = match class {
                    Some(Class::Limited(kind)) if !leaf.closed => kind,
                    Some(Class::Free(why) | Class::Outside(why)) => {
                        assert!(!why.is_empty(), "{name} {} has no reason", leaf.at);
                        continue;
                    }
                    None if !leaf.closed => {
                        unsorted.push(format!("{name} {}", leaf.at));
                        continue;
                    }
                    _ => continue,
                };
                limited += 1;
                let call = |size: usize| {
                    let args = limits::sample(&leaf.at, &"x".repeat(size));
                    let patch = Value::Object(args.clone());
                    limits::refused(name, false, Some(&args)).or_else(|| {
                        let patches = limits::PATCHES.contains(&name);
                        let stored = || Ok(json!({}));
                        (patches.then(|| limits::checked(name, &patch, stored).err())).flatten()
                    })
                };
                let limit = kind.limit();
                assert_eq!(call(limit), None, "{name} {} at its limit", leaf.at);
                let refusal = call(limit + 1).unwrap_or_else(|| panic!("{name} {} over", leaf.at));
                let size = format!(" is {} bytes; {name} takes a", limit + 1);
                assert!(refusal.contains(&size), "{name} {}: {refusal}", leaf.at);
            }
        }
        assert!(limited > 150, "only {limited} limited leaves");
        assert!(
            unsorted.is_empty(),
            "class these in limits.rs, as limited or with a reason not to be: {unsorted:#?}"
        );
        // A row for a leaf no tool has any more is stale.
        for (tool, row) in limits::rows() {
            let beneath = |at: &str| {
                at.strip_prefix(row)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with(['.', '[', '{']))
            };
            let known =
                (found.iter()).any(|(name, at)| tool.is_none_or(|t| t == *name) && beneath(at));
            assert!(known, "{tool:?} has no string at {row}");
        }
    }

    /// A new tool that is not read-only must choose how it treats a mask marker in its
    /// arguments: refuse it in the text it stores, restore it, or store no caller text.
    #[test]
    fn every_writing_tool_is_listed_for_the_marker_policy() {
        // These send, remove, move or copy, or write only to git; none stores text the caller
        // typed in a file or in session state.
        const STORES_NOTHING_TYPED: &[&str] = &[
            "send_request",
            "run_folder",
            "run_load",
            "mock_start",
            "mock_stop",
            "capture_start",
            "capture_stop",
            "clear_cookies",
            "delete_cookie",
            "oauth2_token",
            "graphql_schema",
            "ws_exchange",
            "grpc_call",
            "grpc_methods",
            "mcp_call",
            "clear_runtime_variables",
            "delete_environment",
            "delete_example",
            "delete_item",
            "duplicate_environment",
            "duplicate_global_environment",
            "git_commit",
            "git_pull",
            "git_push",
            "git_switch_branch",
            "graphql_format",
            "move_item",
            "restore_item",
            "restore_pruned",
            "scrub_example_userinfo",
        ];
        let dir = collection();
        let server = open_server(McpOptions::new(dir.path())).expect("opens");
        let tools = server.tool_router.list_all();
        let guarded: Vec<&str> = (markers::STORES_NEW_TEXT.iter().map(|(name, _)| *name))
            .chain(markers::RESTORES.iter().copied())
            .collect();
        let mut unsorted = Vec::new();
        for tool in &tools {
            let read_only = tool.annotations.as_ref().and_then(|a| a.read_only_hint) == Some(true);
            let name = tool.name.as_ref();
            let listed = guarded.contains(&name) || STORES_NOTHING_TYPED.contains(&name);
            if !read_only && !listed {
                unsorted.push(name.to_owned());
            }
        }
        assert!(
            unsorted.is_empty(),
            "list these in markers.rs or as storing nothing typed: {unsorted:?}"
        );
        for listed in guarded.iter().chain(STORES_NOTHING_TYPED) {
            assert!(
                tools.iter().any(|t| t.name == *listed),
                "{listed} is not a tool"
            );
        }
    }

    /// The deterministic guarantee behind the policy; the integration test can only miss by
    /// passing early.
    #[test]
    fn only_file_writing_tools_announce_a_list_change() {
        for name in NO_FILE_WRITES {
            assert!(!announces_list_change(name, false), "{name} must be quiet");
        }
        for name in WRITES_FILES {
            assert!(announces_list_change(name, false), "{name} must announce");
        }
        assert!(!announces_list_change("get_collection", true));
        assert!(!announces_list_change("replace", true));
    }

    #[tokio::test]
    async fn get_collection_reports_name_environments_and_default() {
        let dir = collection();
        fs::create_dir(dir.path().join("environments")).expect("mkdir");
        fs::write(
            dir.path().join("environments/dev.yml"),
            "name: dev\nvariables: []\n",
        )
        .expect("write");
        let server = open_server(McpOptions::new(dir.path()).env("dev")).expect("opens");
        let Json(info) = server.get_collection().await.expect("ok");
        assert_eq!(info.name, "shop");
        assert_eq!(info.root, dir.path().display().to_string());
        assert_eq!(info.environments, ["dev"]);
        assert_eq!(info.default_environment.as_deref(), Some("dev"));
        assert!(info.load_errors.is_empty());
    }

    #[tokio::test]
    async fn every_call_sees_the_disk_as_it_is_now() {
        let dir = collection();
        let server = open_server(McpOptions::new(dir.path())).expect("opens");
        let Json(before) = server.get_collection().await.expect("ok");
        assert!(before.environments.is_empty());
        // Another process (the app, git, an editor) changes the collection between calls.
        fs::write(
            dir.path().join("opencollection.yml"),
            ROOT.replace("shop", "store"),
        )
        .expect("write");
        fs::create_dir(dir.path().join("environments")).expect("mkdir");
        fs::write(dir.path().join("environments/prod.yml"), "name: prod\n").expect("write");
        fs::write(dir.path().join("broken.yml"), "info: [unclosed\n").expect("write");
        let Json(after) = server.get_collection().await.expect("ok");
        assert_eq!(after.name, "store");
        assert_eq!(after.environments, ["prod"]);
        assert_eq!(after.load_errors.len(), 1, "{:?}", after.load_errors);
        assert!(
            after.load_errors[0].contains("broken.yml"),
            "{:?}",
            after.load_errors
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn calls_are_serialised_on_the_collection() {
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        let dir = collection();
        let server = open_server(McpOptions::new(dir.path())).expect("opens");
        let inside = Arc::new(AtomicUsize::new(0));
        let mut calls = tokio::task::JoinSet::new();
        for _ in 0..8 {
            let (server, inside) = (server.clone(), Arc::clone(&inside));
            calls.spawn(async move {
                server
                    .with_collection(move |_| {
                        // A second closure running now would find the counter above zero.
                        let others = inside.fetch_add(1, SeqCst);
                        std::thread::sleep(std::time::Duration::from_millis(5));
                        inside.fetch_sub(1, SeqCst);
                        Ok(others)
                    })
                    .await
            });
        }
        while let Some(joined) = calls.join_next().await {
            assert_eq!(joined.expect("joins").expect("ok"), 0);
        }
    }

    #[tokio::test]
    async fn a_panicking_tool_reports_a_fixed_error_and_frees_the_collection() {
        let dir = collection();
        let server = open_server(McpOptions::new(dir.path())).expect("opens");
        let err = server
            .with_collection::<(), _>(|_| panic!("sentinel-s3cr3t"))
            .await
            .expect_err("panic surfaces as an error");
        assert!(!err.contains("sentinel-s3cr3t"), "{err}");
        assert!(err.starts_with("internal error"), "{err}");
        let Json(info) = server.get_collection().await.expect("next call runs");
        assert_eq!(info.name, "shop");
    }

    #[tokio::test]
    async fn a_panic_after_an_edit_leaves_no_draft_behind() {
        let dir = collection();
        let request = "info:\n  name: r\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: http://localhost/a\n";
        fs::write(dir.path().join("r.yml"), request).expect("write");
        let server = open_server(McpOptions::new(dir.path())).expect("opens");
        let path = apinata_core::ItemPath::new("r.yml").expect("path");
        let edited = path.clone();
        let err = server
            .with_collection::<(), _>(move |c| {
                c.request_mut(&edited).expect("request").set_method("POST");
                panic!("after the edit")
            })
            .await
            .expect_err("panic surfaces as an error");
        assert!(err.starts_with("internal error"), "{err}");
        let (dirty, method) = server
            .with_collection(move |c| {
                let r = c.request(&path).expect("request");
                Ok((r.is_dirty(), r.method().to_owned()))
            })
            .await
            .expect("next call runs");
        assert_eq!((dirty, method.as_str()), (false, "GET"));
    }

    // The load waits on the collection, which another tool may hold for seconds, so a cancel
    // ends the call at once instead of queuing behind it.
    #[tokio::test]
    async fn a_grpc_call_cancelled_while_the_collection_loads_ends_at_once() {
        use std::time::Duration;

        let dir = collection();
        let state = tempfile::TempDir::new().expect("tempdir");
        let options = McpOptions::new(dir.path())
            .trust_file(state.path().join("trusted-hosts.json"))
            .without_approval_dir();
        let server = open_server(options).expect("opens");
        let _busy = Arc::clone(&server.collection).lock_owned().await;
        let args = GrpcCallArgs {
            path: "g.yml".to_owned(),
            environment: None,
            vars: std::collections::BTreeMap::new(),
            messages: None,
            data: Vec::new(),
            max_ms: None,
        };
        let ct = CancellationToken::new();
        ct.cancel();
        let ended = tokio::time::timeout(
            Duration::from_secs(5),
            server.grpc_call(Parameters(args), ct),
        )
        .await
        .expect("the call waited for the collection");
        assert_eq!(ended.err().as_deref(), Some("cancelled; nothing was sent"));
    }

    #[tokio::test]
    async fn grpc_methods_cancelled_while_the_collection_loads_ends_at_once() {
        use std::time::Duration;

        let dir = collection();
        let state = tempfile::TempDir::new().expect("tempdir");
        let options = McpOptions::new(dir.path())
            .trust_file(state.path().join("trusted-hosts.json"))
            .without_approval_dir();
        let server = open_server(options).expect("opens");
        let _busy = Arc::clone(&server.collection).lock_owned().await;
        let args = grpc::GrpcMethodsArgs {
            path: "g.yml".to_owned(),
            environment: None,
            vars: std::collections::BTreeMap::new(),
            method: None,
        };
        let ct = CancellationToken::new();
        ct.cancel();
        let ended = tokio::time::timeout(
            Duration::from_secs(5),
            server.grpc_methods(Parameters(args), ct),
        )
        .await
        .expect("the call waited for the collection");
        assert_eq!(ended.err().as_deref(), Some("cancelled; nothing was sent"));
    }

    #[tokio::test]
    async fn add_example_masks_a_value_only_the_session_learned() {
        let dir = collection();
        let request = "info:\n  name: r\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: http://127.0.0.1:9/ping\n";
        fs::write(dir.path().join("r.yml"), request).expect("write");
        let server = open_server(McpOptions::new(dir.path())).expect("opens");
        server.learn(vec!["session-Learned-42".to_owned()]);
        let args: examples::AddExampleArgs = serde_json::from_value(serde_json::json!({
            "path": "r.yml",
            "name": "leaky",
            "status": 200,
            "headers": [{"name": "X-Echo", "value": "session-Learned-42"}],
            "body": "token=session-Learned-42"
        }))
        .expect("arguments");
        let added = match server.add_example(Parameters(args)).await {
            Ok(json) => json.0,
            Err(e) => panic!("{e}"),
        };
        assert_eq!(added.masked, ["X-Echo"]);
        let disk = fs::read_to_string(dir.path().join("r.yml")).expect("read");
        assert!(!disk.contains("session-Learned-42"), "{disk}");
    }
}
