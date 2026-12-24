//! Running a collection: selecting the requests a path names, in Bruno's order.

use crate::assertion::{AssertionOutcome, Verdict, evaluate, evaluate_scripted};
use crate::cancel::CancelHandle;
use crate::collection::{Collection, Folder};
use crate::connect_hint::ReachFailure;
use crate::context::VarContext;
use crate::contract::{Contract, ContractReport, ContractVerdict, written_path_fit};
use crate::cookies::{CookieJar, JarJournal, SetCookie};
use crate::dynamic::draw_seed;
use crate::error::{FileError, ResolveError, UndefinedHint};
use crate::execute::{ExecError, Executor, SendTag};
use crate::grpc::checks::{call_view, decide};
use crate::grpc::event::{GrpcEventKind, grpc_status_name};
use crate::grpc::session::{GrpcError, GrpcOptions, GrpcSession};
use crate::grpc::source::{ProtobufConfig, SchemaSource};
use crate::grpc::target::{
    GrpcTarget, prepare_grpc, prepare_grpc_connection, prepare_grpc_connection_edited,
    prepare_grpc_edited,
};
use crate::grpc_edit::default_grpc_messages;
use crate::item_path::ItemPath;
use crate::iteration_data::{IterationData, iteration_total};
use crate::mcp::checks as mcp_checks;
use crate::mcp::launch::{LaunchConsent, McpLaunch, same_line};
use crate::mcp::outgoing::{McpOutgoing, mcp_call, mcp_call_text};
use crate::mcp::session::McpSession;
use crate::mcp::target::{McpTarget, prepare_mcp_seeded};
use crate::mcp::types::{
    McpCallResult, McpError, McpOptions, McpPrompt, McpResource, McpServerInfo, McpTool,
};
use crate::mcp_edit::McpTransport;
use crate::oauth2::{AuthorizeOptions, OAuth2Error};
use crate::post_response::{VarOutcome, apply_post_response_vars_with};
use crate::prompt::missing_labels;
use crate::request::{RequestFile, RequestKind};
use crate::resolve::{
    ResolvedRequest, Warning, hidden_of_unsent, hidden_of_unsent_file, mask_hidden, prepare,
    resolve_prepared, secrets_now,
};
use crate::response::{CookieOrigin, Hop, Response, SentRequest};
use crate::retry::{Retry, RetryHook, send_with_retries};
use crate::script::expr::Expressions;
use crate::script::grpc_call::{GrpcCallEnd, GrpcMessageAt};
use crate::script::host::{Exchange, HostState};
use crate::script::mcp_call::{McpCallRecord, McpCallView};
use crate::script::segments::{phases, segments};
use crate::script::{
    CapabilityRefusal, ConsoleEntry, ExecutionMode, PhaseEnd, Record, RunnerControl, ScriptOptions,
    ScriptPhase, TestOutcome, scripts_off_tests,
};
use crate::secret_names::{list_credentials, lists_credentials, log_values};
use crate::session_log::{
    ConsoleLine, HoldGuard, Logged, REDACTED, Redactor, SendHold, SendSource,
};
use crate::stream::{HiddenValues, StreamEnd, StreamEvent, StreamLimits, StreamOptions};
use crate::subscription::is_subscription;
use crate::tags::{TagFilter, normalize};
use crate::url_mask::{Parts, UrlMask};
use futures_util::stream::{FuturesUnordered, StreamExt};
use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, PoisonError, Weak};
use std::time::{Duration, Instant, SystemTime};

/// An owned snapshot of what a run sends: the selected requests in run order, the load errors
/// that bear on them in the collection's order, and the selected files the runner skips.
#[derive(Clone)]
#[non_exhaustive]
pub struct RunPlan {
    /// Each member with its tags and, for an MCP item, the index of its saved call.
    requests: Vec<(ItemPath, RequestFile, Vec<String>, Option<usize>)>,
    load_errors: Vec<FileError>,
    /// Selected files the runner does not send, each with a note saying why; never an error.
    skipped_files: Vec<FileError>,
    /// The collection root, which the skip lines name files relative to.
    root: PathBuf,
    untested_dropped: usize,
    /// How many requests of one iteration may be in flight at once; 1 runs them in turn.
    parallel: usize,
    /// The collection's proto files and import paths, kept when the plan holds gRPC members.
    protobuf: ProtobufConfig,
}

/// Which kinds a run plan keeps as members, and for whom it plans, so each skip says why. By
/// default every session kind is skipped.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct PlanOptions {
    grpc: bool,
    load_test: bool,
    mcp: Option<McpPlan>,
}

/// Which MCP items a run plan keeps: HTTP ones, and stdio ones only when allowed.
#[derive(Debug, Clone, Copy, Default)]
#[non_exhaustive]
pub struct McpPlan {
    stdio: bool,
}

impl McpPlan {
    /// A plan that keeps HTTP MCP items and skips stdio ones.
    pub fn new() -> McpPlan {
        McpPlan::default()
    }

    /// Whether stdio MCP items, which run a local command, are kept too.
    pub fn stdio(self, on: bool) -> McpPlan {
        McpPlan { stdio: on }
    }
}

impl PlanOptions {
    /// Options that keep no session kind.
    pub fn new() -> PlanOptions {
        PlanOptions::default()
    }

    /// Keep gRPC items as members, to be called by the run; other session kinds stay skipped.
    pub fn grpc(self, on: bool) -> PlanOptions {
        PlanOptions { grpc: on, ..self }
    }

    /// Keep MCP items under `plan`; without it they stay skipped.
    pub fn mcp(self, plan: McpPlan) -> PlanOptions {
        PlanOptions {
            mcp: Some(plan),
            ..self
        }
    }

    /// Plan for a load test, so a skipped gRPC item says load tests do not run it.
    pub fn load_test(self, on: bool) -> PlanOptions {
        PlanOptions {
            load_test: on,
            ..self
        }
    }

    /// The members `request` becomes, each with its saved call's index (`None` for every kind
    /// but MCP), or why the runner skips it. A kept MCP item yields one member per saved call.
    fn members(&self, request: &RequestFile) -> Result<Vec<Option<usize>>, String> {
        match request.kind() {
            RequestKind::Mcp => {
                let Some(mcp) = self.mcp.filter(|_| !self.load_test) else {
                    return Err(self.skip_reason(RequestKind::Mcp));
                };
                let calls = request.mcp_calls().len();
                if calls == 0 {
                    return Err("it has no saved calls".to_owned());
                }
                if request.mcp_transport() == Some(McpTransport::Stdio) && !mcp.stdio {
                    return Err(STDIO_SKIP.to_owned());
                }
                Ok((0..calls).map(Some).collect())
            }
            RequestKind::Grpc if self.grpc => Ok(vec![None]),
            kind if kind.is_session() => Err(self.skip_reason(kind)),
            _ => Ok(vec![None]),
        }
    }

    /// Why a skipped request of `kind` is not run: the runner sends gRPC and MCP, so only the
    /// caller that left it out can say why.
    fn skip_reason(&self, kind: RequestKind) -> String {
        match kind {
            RequestKind::Grpc if self.load_test => "load tests do not run gRPC requests".to_owned(),
            RequestKind::Grpc => "gRPC requests are not run here".to_owned(),
            RequestKind::Mcp if self.load_test => "load tests do not run MCP requests".to_owned(),
            kind => format!(
                "{} requests are not run; the runner skips them",
                kind.label()
            ),
        }
    }
}

/// The skip note of a stdio MCP item in a run that does not allow local commands.
const STDIO_SKIP: &str = "it runs a local command, which this run does not allow";

/// The skip note of an MCP item in a parallel run, whose concurrent sends cannot share a session.
const PARALLEL_MCP_SKIP: &str = "MCP requests run only in sequential runs";

/// The most requests a parallel run keeps in flight at once.
pub const MAX_PARALLEL: usize = 64;

/// The script calls that read or steer state other requests share, refused in a parallel run.
const SHARED_STATE_CALLS: &[&str] = &[
    "setVar",
    "deleteVar",
    "deleteAllVars",
    "setEnvVar",
    "deleteEnvVar",
    "deleteAllEnvVars",
    "setGlobalEnvVar",
    "deleteGlobalEnvVar",
    "deleteAllGlobalEnvVars",
    "setCollectionVar",
    "deleteCollectionVar",
    "deleteAllCollectionVars",
    "setNextRequest",
    "stopExecution",
    "runRequest",
    "resetOauth2Credential",
];

/// Why a plan cannot run in parallel.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ParallelError {
    /// The degree asked for is zero or above [`MAX_PARALLEL`].
    #[error("a parallel run takes 1 to {MAX_PARALLEL} requests at a time, not {n}")]
    OutOfRange {
        /// The degree that was given.
        n: usize,
    },
    /// A request shares state with the others, so running it alongside them could race.
    #[error("{request} cannot run in parallel: {reason}")]
    Blocked {
        /// The first such request in run order.
        request: ItemPath,
        /// What it shares.
        reason: ParallelBlocker,
    },
}

/// What makes a request share state with the others of a run.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ParallelBlocker {
    /// One of its scripts, its own or a folder's or the collection's, names a call that
    /// writes shared variables or steers the run.
    #[error("its {} script calls {call}", phase.as_str())]
    ScriptCall {
        /// The phase whose script names the call.
        phase: ScriptPhase,
        /// The call's name.
        call: String,
    },
    /// It captures post-response variables, its own or inherited.
    #[error("it sets post-response variables the other requests may read")]
    PostResponseVars,
}

/// What, if anything, keeps `request` from running alongside others; `scripts` says whether
/// its scripts will run at all.
fn parallel_blocker(
    request: &RequestFile,
    ctx: &VarContext,
    scripts: bool,
) -> Option<ParallelBlocker> {
    // A gRPC call captures no post-response variables; only its hooks can share state.
    if request.kind() != RequestKind::Grpc && !ctx.post_response_vars_for(request).is_empty() {
        return Some(ParallelBlocker::PostResponseVars);
    }
    if !scripts {
        return None;
    }
    phases(request).iter().copied().find_map(|phase| {
        segments(request, ctx, phase).iter().find_map(|segment| {
            crate::js_scan::first_name(&segment.code, SHARED_STATE_CALLS).map(|call| {
                ParallelBlocker::ScriptCall {
                    phase,
                    call: call.to_owned(),
                }
            })
        })
    })
}

/// Whether `request` checks something itself: an enabled assertion or a `test(...)` call.
fn has_tests(request: &RequestFile) -> bool {
    request.assertions().iter().any(|a| a.enabled())
        || (phases(request).iter().copied())
            .any(|phase| crate::js_scan::calls_test(&request.script(phase)))
}

impl RunPlan {
    /// The selected requests in run order.
    pub fn requests(&self) -> impl Iterator<Item = &RequestFile> {
        self.requests.iter().map(|(_, request, _, _)| request)
    }

    /// Each member's saved-call index, paired one to one with `items()`; `None` for non-MCP.
    pub fn calls(&self) -> impl Iterator<Item = Option<usize>> + '_ {
        self.requests.iter().map(|(_, _, _, call)| *call)
    }

    /// Without every member of `items`, each item added once to `skipped_files` with `note`.
    pub fn skip_items(mut self, items: &[ItemPath], note: &str) -> RunPlan {
        let (gone, kept) = std::mem::take(&mut self.requests)
            .into_iter()
            .partition::<Vec<_>, _>(|(path, ..)| items.contains(path));
        self.requests = kept;
        // One note per item, on its first member, so several saved calls do not repeat it.
        let mut noted: Vec<&ItemPath> = Vec::new();
        for (path, request, ..) in &gone {
            if !noted.contains(&path) {
                noted.push(path);
                self.skipped_files
                    .push(FileError::new(request.path(), note));
            }
        }
        self
    }

    /// The selected requests' item paths in run order, paired one to one with `requests`.
    pub fn items(&self) -> impl Iterator<Item = &ItemPath> {
        self.requests.iter().map(|(path, _, _, _)| path)
    }

    /// The load errors that bear on the selection, in the collection's order.
    pub fn load_errors(&self) -> &[FileError] {
        &self.load_errors
    }

    /// The selected files the runner skips, such as WebSocket requests, each with a note. A
    /// skip is not a load error and does not change a run's exit code.
    pub fn skipped_files(&self) -> &[FileError] {
        &self.skipped_files
    }

    /// Why a run of this plan would do nothing: `Some` only when no request is selected and no
    /// load error exists (a plan with load errors reports those instead). Skipped files do not
    /// make a plan runnable; their skip lines follow the message, one per line. `filter` is
    /// the one that narrowed the plan, so the message can name it.
    pub fn empty_message(&self, filter: &TagFilter) -> Option<String> {
        if !self.requests.is_empty() || !self.load_errors.is_empty() {
            return None;
        }
        let dropped = self.untested_dropped;
        let reason = match (filter.describe(), dropped) {
            (Some(what), 0) => format!("no requests matched: {what}"),
            (Some(what), n) => {
                format!("no requests matched: {what}; with tests only ({n} skipped)")
            }
            (None, 0) => "no requests to run in the selected path".to_owned(),
            (None, n) => format!("no requests with tests to run ({n} skipped)"),
        };
        Some(
            std::iter::once(reason)
                .chain(self.skip_lines())
                .collect::<Vec<_>>()
                .join("\n"),
        )
    }

    /// One `path (skipped: note)` line per skipped file, the path relative to the collection
    /// root and slash-joined as the run report writes it.
    pub(crate) fn skip_lines(&self) -> impl Iterator<Item = String> + '_ {
        self.skipped_files.iter().map(|e| {
            let rel = e.path().strip_prefix(&self.root).unwrap_or(e.path());
            let path = (rel.components())
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            format!("{path} (skipped: {})", e.message())
        })
    }

    /// Each selected request's effective tags, paired one to one with `items()`.
    pub fn tags(&self) -> impl Iterator<Item = &[String]> {
        self.requests.iter().map(|(_, _, tags, _)| tags.as_slice())
    }

    /// The plan without the requests `filter` rejects; load errors are kept.
    pub fn filter_tags(mut self, filter: &TagFilter) -> RunPlan {
        self.requests.retain(|(_, _, tags, _)| filter.matches(tags));
        self
    }

    /// The plan without the requests whose item path is not in `items`, in the original plan
    /// order. Load errors are kept only when they bear on a kept request, as `plan_selected`
    /// does, and skipped files are dropped, since only requests are chosen. Under a data file
    /// the kept requests still run once per row: this selects items, not iterations.
    pub fn retain_items(mut self, items: &[ItemPath]) -> RunPlan {
        self.requests.retain(|(path, _, _, _)| items.contains(path));
        let kept: Vec<&Path> = self.requests.iter().map(|(_, r, _, _)| r.path()).collect();
        self.load_errors
            .retain(|e| kept.iter().any(|k| affects(e.path(), k)));
        self.skipped_files.clear();
        self
    }

    /// The plan without the requests that check nothing; load errors are kept. A request checks
    /// something when it has an enabled assertion of its own, or one of its own scripts calls
    /// `test(...)`. Folder and collection checks do not count.
    pub fn retain_tested(mut self) -> RunPlan {
        // An MCP item's members are kept or dropped together, so it counts once, on its first call.
        let mut dropped = 0;
        self.requests.retain(|(_, request, _, call)| {
            let keep = has_tests(request);
            if !keep && matches!(call, None | Some(0)) {
                dropped += 1;
            }
            keep
        });
        self.untested_dropped += dropped;
        self
    }

    /// The plan run up to `n` requests at a time within each iteration. Refused when `n` is
    /// outside 1 to [`MAX_PARALLEL`], or, for `n` above 1, when a request shares state with
    /// the others: post-response variables, or a script call that writes runtime,
    /// environment, global or collection variables, steers the run, runs another request or
    /// resets an OAuth 2.0 credential. `scripts` is whether scripts will run; off, only the
    /// post-response variables are checked. A later filter only drops requests, so the
    /// verdict holds.
    pub fn parallel(
        mut self,
        n: usize,
        ctx: &VarContext,
        scripts: bool,
    ) -> Result<RunPlan, ParallelError> {
        if !(1..=MAX_PARALLEL).contains(&n) {
            return Err(ParallelError::OutOfRange { n });
        }
        if n > 1 {
            // A parallel send cannot share an MCP session, so each MCP item leaves the run with
            // one skip line before its scripts are judged.
            let (mcp, rest) = std::mem::take(&mut self.requests)
                .into_iter()
                .partition::<Vec<_>, _>(|(_, _, _, call)| call.is_some());
            self.requests = rest;
            self.skipped_files.extend(
                (mcp.iter())
                    .filter(|(_, _, _, call)| *call == Some(0))
                    .map(|(_, r, _, _)| FileError::new(r.path(), PARALLEL_MCP_SKIP)),
            );
            for (path, request, _, _) in &self.requests {
                if let Some(reason) = parallel_blocker(request, ctx, scripts) {
                    return Err(ParallelError::Blocked {
                        request: path.clone(),
                        reason,
                    });
                }
            }
        }
        self.parallel = n;
        Ok(self)
    }

    /// Whether a member is a stdio MCP item, read unresolved.
    pub fn has_stdio_members(&self) -> bool {
        (self.requests.iter())
            .any(|(_, r, _, call)| call.is_some() && r.mcp_transport() == Some(McpTransport::Stdio))
    }

    /// Whether a skip line says a local command was not allowed.
    pub fn skipped_stdio(&self) -> bool {
        self.skipped_files.iter().any(|e| e.message() == STDIO_SKIP)
    }

    /// How many requests of one iteration may be in flight at once.
    pub fn parallelism(&self) -> usize {
        self.parallel
    }

    /// How many requests [`RunPlan::retain_tested`] dropped.
    pub fn untested_dropped(&self) -> usize {
        self.untested_dropped
    }

    /// The plan narrowed to exactly the requests in `requests`, kept in the plan's run order
    /// whatever order or repeats they are given in. The plan's load errors are all kept, since
    /// its scope is unchanged. An id the plan does not hold (a folder, a request outside it or
    /// one that no longer exists) fails with [`SelectError::NotPlanned`].
    pub fn choose(mut self, requests: &[ItemPath]) -> Result<RunPlan, SelectError> {
        if let Some(item) = requests
            .iter()
            .find(|i| !self.requests.iter().any(|(p, _, _, _)| p == *i))
        {
            return Err(SelectError::NotPlanned { item: item.clone() });
        }
        self.requests
            .retain(|(path, _, _, _)| requests.contains(path));
        Ok(self)
    }
}

/// Shows item paths and an error count only, since request files hold header values and bodies.
impl std::fmt::Debug for RunPlan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let paths: Vec<&str> = self
            .requests
            .iter()
            .map(|(p, _, _, _)| p.as_str())
            .collect();
        f.debug_struct("RunPlan")
            .field("requests", &paths)
            .field("load_errors", &self.load_errors.len())
            .field("skipped_files", &self.skipped_files.len())
            .field("protobuf", &self.protobuf)
            .finish_non_exhaustive()
    }
}

/// Why a path cannot be run.
#[derive(Debug, Clone, thiserror::Error)]
#[non_exhaustive]
pub enum SelectError {
    /// The path lies under `environments/`; environments are chosen, never run.
    #[error("{} is an environment, not a request", path.display())]
    Environment {
        /// The path that was given.
        path: PathBuf,
    },
    /// The path is neither the root, a folder nor a request file of the collection.
    #[error("{} is not the collection, a folder or a request file", path.display())]
    NotAnItem {
        /// The path that was given.
        path: PathBuf,
    },
    /// A chosen request id is not one of the plan's requests.
    #[error("{item} is not a request in this run")]
    NotPlanned {
        /// The id that was given.
        item: ItemPath,
    },
}

impl Collection {
    /// Plan a run of `target`: the root, a folder or a request file, spelled as the root is.
    /// A target that failed to load selects nothing; its error is kept in the plan.
    pub fn plan(&self, target: &Path) -> Result<RunPlan, SelectError> {
        self.plan_with(target, &PlanOptions::new())
    }

    /// `plan` with `options`; `plan(t)` is `plan_with(t, &PlanOptions::new())`.
    pub fn plan_with(&self, target: &Path, options: &PlanOptions) -> Result<RunPlan, SelectError> {
        let selected = self.select(target)?;
        let mut load_errors: Vec<FileError> = self
            .load_errors()
            .iter()
            .filter(|e| affects(e.path(), target))
            .cloned()
            .collect();
        // A session request the options do not keep (WebSocket, Socket.IO, and gRPC or MCP
        // unless kept) is not run and is listed as skipped, never as a load error. A loaded file
        // whose name cannot be an item path (non-UTF-8, or holding `:` or `\`) is not run
        // either, and is reported after the collection's own load errors.
        let mut skipped_files = Vec::new();
        let mut requests = Vec::with_capacity(selected.len());
        for request in selected {
            let calls = match options.members(request) {
                Ok(calls) => calls,
                Err(reason) => {
                    skipped_files.push(FileError::new(request.path(), reason));
                    continue;
                }
            };
            match self.item_path(request.path()) {
                Some(item) => {
                    let tags = self.effective_tags(request);
                    requests.extend(
                        (calls.into_iter())
                            .map(|c| (item.clone(), request.clone(), tags.clone(), c)),
                    );
                }
                None => load_errors.push(FileError::new(
                    request.path(),
                    "the file name cannot be used as an item path, so it is not run",
                )),
            }
        }
        Ok(RunPlan {
            requests,
            load_errors,
            skipped_files,
            root: self.root().to_path_buf(),
            untested_dropped: 0,
            parallel: 1,
            protobuf: if options.grpc {
                self.file().protobuf()
            } else {
                ProtobufConfig::default()
            },
        })
    }

    /// The plan for the requests equal to or under any of `items`, in the collection's run order.
    /// An item that no longer exists or is not a folder or request (opaque, draft, load-error file)
    /// is skipped, never an error, so stale or non-runnable members cannot fail a run.
    pub fn plan_selected(&self, items: &[ItemPath]) -> RunPlan {
        self.plan_selected_with(items, &PlanOptions::new())
    }

    /// [`Collection::plan_selected`] under `options`, so a caller can keep gRPC members.
    pub fn plan_selected_with(&self, items: &[ItemPath], options: &PlanOptions) -> RunPlan {
        // Validity is judged first so a skipped member cannot keep a load error alive.
        let chosen: Vec<PathBuf> = items
            .iter()
            .filter(|i| {
                !i.is_draft()
                    && (i.is_root() || self.folder(i).is_some() || self.request(i).is_some())
            })
            .map(|i| i.to_path(self.root()))
            .collect();
        // Plan the root once and filter, so run order is the plan's and overlaps cannot repeat.
        let Ok(mut plan) = self.plan_with(self.root(), options) else {
            return RunPlan {
                requests: Vec::new(),
                load_errors: Vec::new(),
                skipped_files: Vec::new(),
                root: self.root().to_path_buf(),
                untested_dropped: 0,
                parallel: 1,
                protobuf: ProtobufConfig::default(),
            };
        };
        plan.requests
            .retain(|(_, r, _, _)| chosen.iter().any(|c| r.path().starts_with(c)));
        plan.load_errors
            .retain(|e| chosen.iter().any(|c| affects(e.path(), c)));
        plan.skipped_files
            .retain(|e| chosen.iter().any(|c| e.path().starts_with(c)));
        plan
    }

    /// A request's own tags, then each ancestor folder's from outermost to innermost, each once.
    fn effective_tags(&self, request: &RequestFile) -> Vec<String> {
        let mut tags = request.tags();
        let mut folder = self.tree();
        // Descend through the folders whose directory holds the request; drafts sit in the
        // tree like saved files, so their ancestors are found the same way.
        while let Some(inner) = folder
            .folders()
            .iter()
            .find(|f| request.path().starts_with(f.path()))
        {
            tags.extend(inner.file().map(|f| f.tags()).unwrap_or_default());
            folder = inner;
        }
        normalize(tags)
    }

    /// The requests under `path` in run order; a draft's path selects that draft alone.
    fn select(&self, path: &Path) -> Result<Vec<&RequestFile>, SelectError> {
        if let Some(draft) = self.drafts().find(|d| d.path() == path) {
            return Ok(vec![draft]);
        }
        if let Some(requests) = find(self.tree(), path) {
            return Ok(requests);
        }
        // Environments are chosen, never run, whether or not the file loaded.
        if path.starts_with(self.root().join("environments")) {
            return Err(SelectError::Environment {
                path: path.to_path_buf(),
            });
        }
        // A file that failed to load is reported by the run, so it selects nothing rather than erring.
        if self.load_errors().iter().any(|e| e.path() == path) {
            return Ok(Vec::new());
        }
        Err(SelectError::NotAnItem {
            path: path.to_path_buf(),
        })
    }
}

/// Whether a load error at `file` bears on a run of `selected`: it lies under the selection,
/// or it is the `folder.yml` of an ancestor whose headers, auth and variables the selection inherits.
fn affects(file: &Path, selected: &Path) -> bool {
    let ancestor_folder_file = file.file_name().is_some_and(|n| n == "folder.yml")
        && file.parent().is_some_and(|dir| selected.starts_with(dir));
    file.starts_with(selected) || ancestor_folder_file
}

/// Bruno's run order: depth first, each folder's subfolders before its own requests.
fn collect<'c>(folder: &'c Folder, out: &mut Vec<&'c RequestFile>) {
    for sub in folder.folders() {
        collect(sub, out);
    }
    out.extend(folder.requests());
}

/// The requests `path` selects when it names `folder`, a folder under it or a request file in it.
fn find<'c>(folder: &'c Folder, path: &Path) -> Option<Vec<&'c RequestFile>> {
    if folder.path() == path {
        let mut out = Vec::new();
        collect(folder, &mut out);
        return Some(out);
    }
    if let Some(request) = folder.requests().iter().find(|r| r.path() == path) {
        return Some(vec![request]);
    }
    folder
        .folders()
        .iter()
        .filter(|sub| path.starts_with(sub.path()))
        .find_map(|sub| find(sub, path))
}

/// A check on each resolved request just before it is sent; `Some` refuses it with that message.
pub(crate) type Guard = Arc<dyn Fn(&ResolvedRequest) -> Option<String> + Send + Sync>;

/// A check on each gRPC target before it is reached; `Some` refuses the item with that message.
pub(crate) type GrpcGuard = Arc<dyn Fn(&GrpcTarget) -> Option<String> + Send + Sync>;

/// A check on each MCP item's resolved target before it connects; `Some` refuses the item.
pub(crate) type McpGuard = Arc<dyn Fn(&McpTarget) -> Option<String> + Send + Sync>;

/// How a run behaves.
#[derive(Clone, Default)]
#[non_exhaustive]
pub struct RunOptions {
    bail: bool,
    guard: Option<Guard>,
    grpc_guard: Option<GrpcGuard>,
    mcp_guard: Option<McpGuard>,
    scripts: ScriptOptions,
    mode: ExecutionMode,
    authorize: AuthorizeOptions,
    delay: Duration,
    iterations: Option<IterationData>,
    iteration_count: Option<usize>,
    stream: Option<StreamOptions>,
    ended: Option<Ended>,
    body_files: Option<BodyFiles>,
    retry: Retry,
    on_retry: Option<RetryHook>,
    fail_on_status: Option<StatusRule>,
    contract: Option<Contract>,
    /// Set by a parallel run on its sends, so their scripts refuse shared-state calls.
    parallel: bool,
    /// Set by a load run on its users' sends, so their scripts refuse a credential reset.
    load: bool,
    /// The log hold a parallel run opened for one send, published when its result is released.
    hold: Option<SendHold>,
    mcp_consent: Option<McpConsent>,
    mcp_ask: Option<McpAsk>,
}

/// Which reply statuses fail a request that otherwise passed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum StatusRule {
    /// 400 and above.
    Error,
    /// 400 to 499.
    Client,
    /// 500 and above.
    Server,
}

impl StatusRule {
    /// Whether `status` is in the failing range.
    pub fn matches(self, status: u16) -> bool {
        match self {
            StatusRule::Error => status >= 400,
            StatusRule::Client => (400..500).contains(&status),
            StatusRule::Server => status >= 500,
        }
    }

    /// The name `FromStr` reads back: `error`, `4xx` or `5xx`.
    pub fn as_str(self) -> &'static str {
        match self {
            StatusRule::Error => "error",
            StatusRule::Client => "4xx",
            StatusRule::Server => "5xx",
        }
    }
}

impl fmt::Display for StatusRule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for StatusRule {
    type Err = String;

    fn from_str(s: &str) -> Result<StatusRule, String> {
        match s {
            "error" => Ok(StatusRule::Error),
            "4xx" => Ok(StatusRule::Client),
            "5xx" => Ok(StatusRule::Server),
            other => Err(format!(
                "`{other}` is not a status rule; use error, 4xx or 5xx"
            )),
        }
    }
}

/// Picks the file a request's body is saved to from its run position and item path.
type BodyFiles = Arc<dyn Fn(usize, &ItemPath) -> Option<PathBuf> + Send + Sync>;

/// Called when the final hop's body read has finished.
type Ended = Arc<dyn Fn() + Send + Sync>;

/// Asked for the consent to spawn a stdio MCP target's command line.
type McpConsent = Arc<dyn Fn(&McpTarget) -> Option<LaunchConsent> + Send + Sync>;

/// The answer to an [`McpAsk`]: a consent for the asked line, or `None` to refuse it.
pub type McpAnswer = Pin<Box<dyn Future<Output = Option<LaunchConsent>> + Send>>;

/// Asked mid-run for a stdio line no consent covered at connect.
pub type McpAsk = Arc<dyn Fn(&McpTarget) -> McpAnswer + Send + Sync>;

impl fmt::Debug for RunOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RunOptions")
            .field("bail", &self.bail)
            .field("guard", &self.guard.is_some())
            .field("grpc_guard", &self.grpc_guard.is_some())
            .field("mcp_guard", &self.mcp_guard.is_some())
            .field("scripts", &self.scripts)
            .field("mode", &self.mode)
            .field("authorize", &self.authorize)
            .field("delay", &self.delay)
            .field(
                "iterations",
                &self.iterations.as_ref().map(IterationData::len),
            )
            .field("iteration_count", &self.iteration_count)
            .field("stream", &self.stream.is_some())
            .field("ended", &self.ended.is_some())
            .field("body_files", &self.body_files.is_some())
            .field("retries", &self.retry.retries)
            .field("retry_delay", &self.retry.delay)
            .field("retry_unsafe", &self.retry.unsafe_methods)
            .field("on_retry", &self.on_retry.is_some())
            .field("fail_on_status", &self.fail_on_status)
            .field("contract", &self.contract.is_some())
            .field("parallel", &self.parallel)
            .field("load", &self.load)
            .field("hold", &self.hold.is_some())
            .field("mcp_consent", &self.mcp_consent.is_some())
            .field("mcp_ask", &self.mcp_ask.is_some())
            .finish()
    }
}

impl RunOptions {
    /// The defaults: every request runs whatever the earlier ones did.
    pub fn new() -> RunOptions {
        RunOptions::default()
    }

    /// Asked once per stdio connect for the consent to spawn its command line; the default
    /// refuses every stdio target.
    pub fn mcp_consent(mut self, consent: McpConsent) -> RunOptions {
        self.mcp_consent = Some(consent);
        self
    }

    /// Asked when a stdio line has no consent at connect. Without it, the line is refused.
    pub fn mcp_ask(mut self, ask: McpAsk) -> RunOptions {
        self.mcp_ask = Some(ask);
        self
    }

    /// Reads each response as a stream under `limits` and reports it as [`RunEvent`]s.
    pub fn stream(mut self, limits: StreamLimits) -> RunOptions {
        self.stream = Some(StreamOptions::new().limits(limits));
        self
    }

    /// Saves each top-level request's final body to the file `resolver` names for its run
    /// position and item path; `None` saves nothing. Turns streaming on with default limits when
    /// it is off. The saved file is complete whatever the body cap.
    pub fn body_files(
        mut self,
        resolver: impl Fn(usize, &ItemPath) -> Option<PathBuf> + Send + Sync + 'static,
    ) -> RunOptions {
        self.body_files = Some(Arc::new(resolver));
        if self.stream.is_none() {
            self.stream = Some(StreamOptions::new());
        }
        self
    }

    /// A clone whose stream options carry `sink` and whose body-end hook is `ended`; a plain
    /// clone when streaming is off.
    fn with_stream_sink(
        &self,
        sink: impl Fn(StreamEvent) + Send + Sync + 'static,
        ended: Ended,
    ) -> RunOptions {
        let mut o = self.clone();
        if let Some(s) = o.stream.take() {
            o.stream = Some(s.sink(sink));
            o.ended = Some(ended);
        }
        o
    }

    /// A clone whose sends report each pause before a retry to `hook`.
    fn with_retry_hook(
        &self,
        hook: impl Fn(u32, u32, Duration) + Send + Sync + 'static,
    ) -> RunOptions {
        let mut o = self.clone();
        o.on_retry = Some(Arc::new(hook));
        o
    }

    /// Re-sends a request up to `n` more times when the send fails in transit or is answered
    /// with 502, 503 or 504; zero (the default) never retries. Only the send repeats: scripts,
    /// variables, post-response work, tests and assertions run once, on the last attempt.
    pub fn retries(mut self, n: u32) -> RunOptions {
        self.retry.retries = n;
        self
    }

    /// The pause before each retry; a longer `Retry-After` wins, and no pause passes 60 seconds.
    pub fn retry_delay(mut self, delay: Duration) -> RunOptions {
        self.retry.delay = delay;
        self
    }

    /// Also retries POST and PATCH, which are skipped by default because a repeat can double
    /// their effect.
    pub fn retry_unsafe(mut self, on: bool) -> RunOptions {
        self.retry.unsafe_methods = on;
        self
    }

    /// Fail a request whose final reply status is in `rule`'s range, even with no assertions.
    /// `None` (the default) judges by checks alone.
    pub fn fail_on_status(mut self, rule: Option<StatusRule>) -> RunOptions {
        self.fail_on_status = rule;
        self
    }

    /// Check each answered HTTP request against `contract`; `None` (the default) checks nothing.
    pub fn contract(mut self, contract: Option<Contract>) -> RunOptions {
        self.contract = contract;
        self
    }

    /// Whether the first failed or errored request skips every later one.
    pub fn bail(mut self, bail: bool) -> RunOptions {
        self.bail = bail;
        self
    }

    /// Check each request after it resolves and before it is sent. Returning a message refuses
    /// it: the request errors with [`RunError::Refused`] and nothing is sent.
    #[allow(clippy::type_complexity)]
    pub fn guard(
        mut self,
        guard: Arc<dyn Fn(&ResolvedRequest) -> Option<String> + Send + Sync>,
    ) -> RunOptions {
        self.guard = Some(guard);
        self
    }

    /// Check each gRPC item's connection target before its schema is loaded, and its call
    /// target before the call starts. Returning a message refuses it: the item errors with
    /// [`RunError::Refused`] and nothing is sent. A run with a `guard` and no `grpc_guard`
    /// refuses every gRPC item.
    #[allow(clippy::type_complexity)]
    pub fn grpc_guard(
        mut self,
        guard: Arc<dyn Fn(&GrpcTarget) -> Option<String> + Send + Sync>,
    ) -> RunOptions {
        self.grpc_guard = Some(guard);
        self
    }

    /// Check each MCP item's resolved target before its session connects or its command starts.
    /// Returning a message refuses it: every call row of the item errors with
    /// [`RunError::Refused`] and nothing connects. A run with a `guard` and no `mcp_guard`
    /// refuses every MCP item.
    #[allow(clippy::type_complexity)]
    pub fn mcp_guard(
        mut self,
        guard: Arc<dyn Fn(&McpTarget) -> Option<String> + Send + Sync>,
    ) -> RunOptions {
        self.mcp_guard = Some(guard);
        self
    }

    /// Whether scripts run and under which limits; off by default.
    pub fn scripts(mut self, s: ScriptOptions) -> RunOptions {
        self.scripts = s;
        self
    }

    /// Which caller is sending; a run is [`ExecutionMode::Runner`] by default.
    pub fn execution_mode(mut self, m: ExecutionMode) -> RunOptions {
        self.mode = m;
        self
    }

    /// How each request's oauth2 token may be obtained; [`AuthorizeOptions::new`] by default.
    pub fn authorize(mut self, how: AuthorizeOptions) -> RunOptions {
        self.authorize = how;
        self
    }

    /// Pause between consecutive sent requests; zero (the default) means none.
    pub fn delay(mut self, delay: Duration) -> RunOptions {
        self.delay = delay;
        self
    }

    /// Run the plan once per row, each row bound as [`VarScope::IterationData`](crate::VarScope::IterationData).
    pub fn iterations(mut self, data: IterationData) -> RunOptions {
        self.iterations = Some(data);
        self
    }

    /// The data rows a run iterates over, if any.
    pub(crate) fn data(&self) -> Option<&IterationData> {
        self.iterations.as_ref()
    }

    /// Run at most `n` iterations. Without data that is `n` passes with no row; with data it
    /// caps the rows and never repeats one. `0` is raised to `1`.
    pub fn iteration_count(mut self, n: usize) -> RunOptions {
        self.iteration_count = Some(n.max(1));
        self
    }

    /// These options as a load user sends with them: its scripts refuse a credential reset and
    /// its tokens never need a sign-in.
    pub(crate) fn under_load(mut self) -> RunOptions {
        self.load = true;
        self.authorize = self.authorize.for_load();
        self
    }

    /// How each request's oauth2 token may be obtained.
    pub(crate) fn authorize_options(&self) -> &AuthorizeOptions {
        &self.authorize
    }

    /// The first set option a load run refuses: the user loop owns stopping and repeating.
    pub(crate) fn load_conflict(&self) -> Option<&'static str> {
        if self.bail {
            Some("bail")
        } else if self.retry.retries > 0 {
            Some("retries")
        } else if self.iteration_count.is_some() {
            Some("iterations")
        } else {
            None
        }
    }

    /// Whether the sends run their scripts.
    pub(crate) fn scripts_on(&self) -> bool {
        self.scripts.is_enabled()
    }
}

/// How one request of a run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Outcome {
    /// Sent, and no assertion failed.
    Passed,
    /// Sent, and at least one assertion failed; for a gRPC call, ended with a status other
    /// than OK.
    Failed,
    /// It could not be resolved or sent.
    Errored,
    /// Never resolved or sent, because the run bailed or was cancelled.
    Skipped,
    /// Its send was cancelled while in flight.
    Cancelled,
}

/// Why a request of a run errored.
#[derive(Clone, thiserror::Error)]
#[non_exhaustive]
pub enum RunError {
    /// The request could not be resolved against its variables.
    #[error(transparent)]
    Resolve(ResolveError),
    /// The request could not be sent or its response not read.
    #[error(transparent)]
    Exec(ExecError),
    /// The run's guard refused the resolved request, so it was not sent.
    #[error("{message}")]
    Refused {
        /// Why the guard refused it.
        message: String,
    },
    /// A pre-request script threw, hit a limit or called an unsupported member, so nothing was sent.
    #[error("{} error, {message}", phase.script_label())]
    Script {
        /// The phase whose script failed.
        phase: ScriptPhase,
        /// What went wrong, naming the script's level and line when known.
        message: String,
    },
    /// The request's oauth2 token could not be obtained, so nothing was sent.
    #[error(transparent)]
    OAuth2(OAuth2Error),
    /// A subscription's handshake was refused or its socket ended with an error.
    #[error("{message}")]
    Subscription {
        /// What ended it; the URL it names is redacted.
        message: String,
    },
    /// A gRPC call could not start, a message could not be sent, or the call ended without a
    /// status.
    #[error("{message}")]
    Grpc {
        /// Why, with the call's sensitive values masked.
        message: String,
        /// The short line when the server could not be reached, masked as `message` is.
        reach: Option<ReachFailure>,
    },
    /// An MCP session could not be set up, a call failed, or the server lacks the tool.
    #[error("{message}")]
    Mcp {
        /// Why, with the session's sensitive values masked.
        message: String,
        /// The short line when the server could not be reached, masked as `message` is.
        reach: Option<ReachFailure>,
    },
}

impl RunError {
    /// The suggestion for an undefined variable, whether raised directly or by the oauth2 step.
    pub fn hint(&self) -> Option<&UndefinedHint> {
        match self {
            RunError::Resolve(e) | RunError::OAuth2(OAuth2Error::Resolve(e)) => e.hint(),
            _ => None,
        }
    }

    /// The hint rendered for the command line by [`UndefinedHint::cli_text`].
    pub fn cli_hint(&self) -> Option<String> {
        match self {
            RunError::Resolve(ResolveError::FileOutsideCollection { .. })
            | RunError::Exec(ExecError::FileOutsideCollection { .. })
            | RunError::OAuth2(OAuth2Error::Exec(ExecError::FileOutsideCollection { .. })) => {
                Some("pass --allow-outside-files to read files outside the collection".to_owned())
            }
            RunError::Resolve(e) | RunError::OAuth2(OAuth2Error::Resolve(e)) => e.cli_hint(),
            _ => None,
        }
    }

    /// The short `Couldn't reach host:port: reason` line when the request never reached its
    /// server; `None` for every other error. Its server text is unredacted for an HTTP send.
    pub fn reach_failure(&self) -> Option<ReachFailure> {
        match self {
            RunError::Exec(e) => e.reach_failure(),
            RunError::Grpc { reach, .. } | RunError::Mcp { reach, .. } => reach.clone(),
            _ => None,
        }
    }

    /// The hint rendered for the MCP server by [`UndefinedHint::mcp_text`].
    pub fn mcp_hint(&self) -> Option<String> {
        match self {
            RunError::Resolve(e) | RunError::OAuth2(OAuth2Error::Resolve(e)) => e.mcp_hint(),
            _ => None,
        }
    }
}

// A script's or subscription's message may quote what it read, so Debug shows its length only.
impl fmt::Debug for RunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RunError::Resolve(e) => f.debug_tuple("Resolve").field(e).finish(),
            RunError::Exec(e) => f.debug_tuple("Exec").field(e).finish(),
            RunError::Refused { message } => {
                f.debug_struct("Refused").field("message", message).finish()
            }
            RunError::Script { phase, message } => f
                .debug_struct("Script")
                .field("phase", phase)
                .field("message_len", &message.len())
                .finish(),
            RunError::OAuth2(e) => f.debug_tuple("OAuth2").field(e).finish(),
            RunError::Subscription { message } => f
                .debug_struct("Subscription")
                .field("message_len", &message.len())
                .finish(),
            RunError::Grpc { message, reach } => f
                .debug_struct("Grpc")
                .field("message_len", &message.len())
                .field("reach", reach)
                .finish(),
            RunError::Mcp { message, reach } => f
                .debug_struct("Mcp")
                .field("message_len", &message.len())
                .field("reach", reach)
                .finish(),
        }
    }
}

/// One request's result: its outcome, and whatever of the response and assertions it reached.
#[derive(Clone)]
#[non_exhaustive]
pub struct RequestResult {
    /// The request's item path.
    pub path: ItemPath,
    /// The request's display name.
    pub name: String,
    /// How it ended.
    pub outcome: Outcome,
    /// Why it errored or was cancelled.
    pub error: Option<RunError>,
    /// What the resolved request does not honour.
    pub warnings: Vec<Warning>,
    /// The response, when one arrived.
    pub response: Option<Response>,
    /// The hops a send that got no response completed, in order; an answered send keeps its
    /// hops on the response's timeline instead.
    pub timeline: Vec<Hop>,
    /// The request a send that got no response was still waiting on when it failed.
    pub unanswered: Option<SentRequest>,
    /// The credentials a send that got no response placed, for redaction.
    failed_derived: Vec<String>,
    /// A failed send's error as a script that ran this request reads it.
    error_for_script: Option<String>,
    /// Each post-response variable and what became of it; empty when no response arrived.
    pub post_response_vars: Vec<VarOutcome>,
    /// Each enabled assertion and its verdict, when a response arrived.
    pub assertions: Vec<AssertionOutcome>,
    /// Each script test and script-error entry, in the order the phases recorded them.
    pub tests: Vec<TestOutcome>,
    /// What the scripts logged, capped per request.
    pub console: Vec<ConsoleEntry>,
    /// Sensitive values the scripts read, for callers that redact output.
    script_sensitive: Vec<String>,
    /// Every value the session log hides for this send, the script reads included.
    log_values: Vec<String>,
    /// The secrets the request had before and after this send and the credentials it used, for a
    /// kept copy only: the live views, reports and tools never mask or show them.
    auth_values: Vec<String>,
    /// The parts of the send's URLs that hold what is left of a rewritten secret.
    url_mask: UrlMask,
    /// The host policy's refusals of the scripts' own sends.
    script_refusals: Vec<ExecError>,
    /// The scripts' capability refusals, once each, in the order met.
    capability_refusals: Vec<CapabilityRefusal>,
    /// The cookies the scripts wrote, with their phases, when no response arrived to carry them.
    script_cookies: Vec<(ScriptPhase, SetCookie)>,
    /// The zero-based data row it ran under; `None` when the run had no data file.
    pub iteration: Option<usize>,
    /// The reply status that failed the request under `fail_on_status`; `None` otherwise.
    pub status_failure: Option<u16>,
    /// The rule `status_failure` matched.
    pub(crate) status_rule: Option<StatusRule>,
    /// What the contract check found; `None` when the run had no contract, the request is
    /// not an HTTP request, no response arrived, or a cancel during the pause before a retry
    /// kept the earlier attempt's response.
    pub contract: Option<ContractReport>,
    /// How many times the request was sent; more than one when retries were on.
    attempts: u32,
    /// Set only when a cancel came during the pause before a retry and the attempt before it
    /// failed without a response: that failure, which `error` (the cancel) would otherwise hide.
    pub last_attempt_error: Option<RunError>,
    /// What the scripts asked of the runner; empty outside a run.
    control: RunnerControl,
    /// The person declined a network change before this send, which ends the run.
    network_declined: bool,
    /// A post-response script replaced the body, so the assertions read a body the result does
    /// not keep.
    pub body_edited: bool,
    /// The kept response had a secret removed from its body, a header, the URL or the status
    /// text, so it is not what the assertions read.
    pub response_scrubbed: bool,
    /// The body was too large to keep, so the kept response has none.
    pub body_dropped: bool,
    /// The kept response was saved before these marks were recorded, so none of them can be
    /// trusted.
    pub saved_unmarked: bool,
    // Whether `log_values` is the whole set this send hid; a result rebuilt from kept parts
    // never knows it.
    secrets_known: bool,
    /// The HTML the scripts last handed `bru.visualize`; never kept in history.
    visualization: Option<String>,
    /// How a gRPC call went, once it started; `None` for every other kind.
    pub grpc: Option<GrpcCallSummary>,
    /// Which saved call of an MCP item this row ran and how it went; `None` for other kinds.
    pub mcp: Option<McpCallSummary>,
    /// What skipped the request; `None` unless the outcome is skipped, and for a result rebuilt
    /// from kept parts.
    pub skipped_by: Option<SkipCause>,
}

/// How a run's gRPC call went; `RequestResult::grpc` holds it once the call started.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct GrpcCallSummary {
    /// The method as `/package.Service/Method`.
    pub method: String,
    /// The status code; `None` when no trailers arrived.
    pub status: Option<i32>,
    /// The status code's name, as [`grpc_status_name`] gives it.
    pub status_name: Option<String>,
    /// The status message, masked and with control characters escaped.
    pub message: String,
    /// Messages sent on the call.
    pub sent: u64,
    /// Reply messages received.
    pub received: u64,
    /// From the call's start to its end.
    pub duration: Duration,
}

/// How one saved call of a run's MCP item went; set on every MCP row, skipped rows included.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct McpCallSummary {
    /// The call's index into the item's saved calls.
    pub index: usize,
    /// The saved title, redacted once the row settles.
    pub title: String,
    /// The tool the call names.
    pub tool: String,
    /// Whether the tool reported a failure; `None` when no result arrived.
    pub is_error: Option<bool>,
    /// The `tools/call` round trip only; `None` when no call was made.
    pub duration: Option<Duration>,
}

// The sensitive values a script read are secrets, so Debug shows their count only.
impl fmt::Debug for RequestResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let hidden: Vec<&String> = self.log_values.iter().chain(&self.auth_values).collect();
        let mask = Redactor::new(&hidden).with_urls(&self.url_mask);
        Redactor::fmt_debug_with(mask, &Unmasked(self), f)
    }
}

// The result's Debug fields before what the send hid is masked out of them.
struct Unmasked<'a>(&'a RequestResult);

impl fmt::Debug for Unmasked<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Unmasked(this) = *self;
        f.debug_struct("RequestResult")
            .field("path", &this.path)
            .field("name", &this.name)
            .field("outcome", &this.outcome)
            .field("error", &this.error)
            .field("last_attempt_error", &this.last_attempt_error)
            .field("warnings", &this.warnings)
            .field("response", &this.response)
            .field("timeline", &this.timeline)
            .field("unanswered", &this.unanswered)
            .field("failed_derived", &this.failed_derived.len())
            .field("post_response_vars", &this.post_response_vars)
            .field("assertions", &this.assertions)
            .field("tests", &this.tests)
            .field("console", &this.console)
            .field("script_sensitive", &this.script_sensitive.len())
            .field("log_values", &this.log_values.len())
            .field("auth_values", &this.auth_values.len())
            .field("script_refusals", &this.script_refusals)
            .field("capability_refusals", &this.capability_refusals)
            .field("script_cookies", &this.script_cookies)
            .field("iteration", &this.iteration)
            .field("status_failure", &this.status_failure)
            .field("contract", &this.contract)
            .field("body_edited", &this.body_edited)
            .field("response_scrubbed", &this.response_scrubbed)
            .field("body_dropped", &this.body_dropped)
            .field("saved_unmarked", &this.saved_unmarked)
            .field("grpc", &this.grpc)
            .field("mcp", &this.mcp)
            .field("skipped_by", &this.skipped_by)
            .finish()
    }
}

/// Counts over a run's results.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Summary {
    /// Results in the report, which are in execution order; script jumps can make it differ from
    /// the plan size.
    pub requests: usize,
    /// Requests that passed.
    pub passed: usize,
    /// Passed requests whose checks were all skipped (see [`RequestResult::is_unverified`]); a
    /// subset of `passed`, not an extra outcome.
    pub unverified: usize,
    /// Passed requests with no check at all (see [`RequestResult::has_no_checks`]); a subset of
    /// `passed`, disjoint from `unverified`.
    pub no_tests: usize,
    /// Requests with a failed assertion.
    pub failed: usize,
    /// Requests that could not be resolved or sent.
    pub errored: usize,
    /// Requests never sent because the run bailed or was cancelled.
    pub skipped: usize,
    /// Requests cancelled in flight.
    pub cancelled: usize,
    /// Assertions skipped across every result.
    pub skipped_assertions: usize,
    /// Script tests that passed, script-error entries not counted.
    pub passed_tests: usize,
    /// Script tests that failed, script-error entries not counted.
    pub failed_tests: usize,
    /// Script tests skipped, script-error entries not counted.
    pub skipped_tests: usize,
    /// Contract checks that passed, across every result.
    pub contract_passed: usize,
    /// Contract checks that failed, across every result.
    pub contract_failed: usize,
    /// Contract checks skipped, across every result.
    pub contract_skipped: usize,
    /// Why the run ended before every planned request was sent; `None` when it ran to the end.
    pub stop: Option<RunStop>,
}

/// What ended a run early; every request after it is reported as skipped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RunStop {
    /// A request failed or errored and the run was set to stop on the first failure.
    FirstFailure,
    /// The run was cancelled, or a send it needed was declined.
    Cancelled,
    /// A script stopped the run or jumped nowhere.
    Script,
}

/// What made a request a skipped row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SkipCause {
    /// An earlier request failed or errored and the run stops on the first failure.
    FirstFailure,
    /// The run was cancelled, or a send it needed was declined.
    Cancelled,
    /// A script stopped the run or jumped nowhere.
    ScriptStop,
    /// One of the request's own scripts skipped it.
    ScriptSkip,
}

impl SkipCause {
    /// The word reports use: `bail`, `cancel`, `script_stop` or `script`.
    pub fn as_str(self) -> &'static str {
        match self {
            SkipCause::FirstFailure => "bail",
            SkipCause::Cancelled => "cancel",
            SkipCause::ScriptStop => "script_stop",
            SkipCause::ScriptSkip => "script",
        }
    }

    /// The cause a row gets when the run had already ended as `stop`.
    fn after(stop: RunStop) -> SkipCause {
        match stop {
            RunStop::FirstFailure => SkipCause::FirstFailure,
            RunStop::Cancelled => SkipCause::Cancelled,
            RunStop::Script => SkipCause::ScriptStop,
        }
    }
}

/// What a run produced: the plan's load errors and skipped files, each request's result in run
/// order, and counts.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct RunReport {
    /// The plan's load errors, in the collection's order.
    pub load_errors: Vec<FileError>,
    /// The selected files the runner skipped, each with a note; not errors.
    pub skipped_files: Vec<FileError>,
    /// One result per request run or skipped, in execution order: a request jumped over has
    /// none and a repeated one has several. Each is the allocation its
    /// `RequestFinished` event carried.
    pub results: Vec<Arc<RequestResult>>,
    /// Counts over `results`.
    pub summary: Summary,
}

impl RunReport {
    /// The distinct item paths of the failing results (see [`RequestResult::is_failure`]), in
    /// the order each first failed in `results`, which is execution order. A path that failed in
    /// several iterations or repeats appears once.
    pub fn failed_items(&self) -> Vec<ItemPath> {
        let mut items: Vec<ItemPath> = Vec::new();
        for result in self.results.iter().filter(|r| r.is_failure()) {
            if !items.contains(&result.path) {
                items.push(result.path.clone());
            }
        }
        items
    }

    /// Folds a re-run of some of this run's requests into it: each settled re-run result (see
    /// [`RequestResult::is_settled`]) replaces its counterpart as [`rerun_slots`] matches them,
    /// or is appended when it has none, and the summary is recounted. Returns the indices into
    /// `results` that now hold a re-run result.
    pub fn merge_rerun(&mut self, rerun: RunReport) -> Vec<usize> {
        let earlier: Vec<_> = self
            .results
            .iter()
            .map(|r| (&r.path, r.iteration, r.mcp.as_ref().map(|m| m.index)))
            .collect();
        let again: Vec<_> = rerun
            .results
            .iter()
            .map(|r| (&r.path, r.iteration, r.mcp.as_ref().map(|m| m.index)))
            .collect();
        let slots = rerun_slots(&earlier, &again);
        let mut merged = Vec::new();
        for (result, slot) in rerun.results.into_iter().zip(slots) {
            if !result.is_settled() {
                continue;
            }
            match slot {
                Some(ix) => {
                    self.results[ix] = result;
                    merged.push(ix);
                }
                None => {
                    self.results.push(result);
                    merged.push(self.results.len() - 1);
                }
            }
        }
        // The stop still explains the run while any request it left unsent remains unsent.
        let stop = rerun.summary.stop.or(self.summary.stop);
        self.summary = summarize(&self.results);
        self.summary.stop = stop.filter(|_| self.summary.skipped > 0);
        merged
    }
}

/// For each re-run entry, as (item path, data row, saved call index), the index of the earlier
/// entry it takes the place of: the next unclaimed earlier entry with the same path, data row and
/// call, so a request run several times is matched in order and an MCP row matches by its call. `None` when no earlier entry is left to match.
pub fn rerun_slots(
    earlier: &[(&ItemPath, Option<usize>, Option<usize>)],
    rerun: &[(&ItemPath, Option<usize>, Option<usize>)],
) -> Vec<Option<usize>> {
    let mut claimed = vec![false; earlier.len()];
    rerun
        .iter()
        .map(|key| {
            let ix = (0..earlier.len()).find(|&ix| !claimed[ix] && earlier[ix] == *key)?;
            claimed[ix] = true;
            Some(ix)
        })
        .collect()
}

/// Progress of a run, reported as it happens.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum RunEvent {
    /// A stdio MCP item's session connected, before its first call's row ends.
    McpStarted {
        /// The position of the row that opened the session, in run order within the iteration.
        index: usize,
        /// The session; the run owns it, so it dies when the item's calls end.
        session: Weak<McpSession>,
    },
    /// The run began with `total` requests.
    Started {
        /// The number of planned requests.
        total: usize,
    },
    /// Data row `index` of `total` begins; only an iterated run reports it.
    IterationStarted {
        /// The zero-based row.
        index: usize,
        /// The number of rows.
        total: usize,
    },
    /// The request at `index` is about to be resolved and sent.
    RequestStarted {
        /// Its position in run order within the current iteration.
        index: usize,
        /// Its item path.
        path: ItemPath,
    },
    /// The request at `index` will be sent again after `delay`; reported just before the pause,
    /// once per retry, so N attempts report N-1 times.
    Retrying {
        /// Its position in run order within the current iteration.
        index: usize,
        /// Its item path.
        path: ItemPath,
        /// The attempt about to start, counting the first as 1.
        attempt: u32,
        /// How many attempts there may be: the retries plus the first send.
        of: u32,
        /// The pause before that attempt.
        delay: Duration,
    },
    /// The final response's headers arrived; only a streaming run reports it.
    ResponseStarted {
        /// The request's position in run order within the current iteration.
        index: usize,
        /// The status code.
        status: u16,
        /// The response headers, lowercase names.
        headers: Vec<(String, String)>,
        /// Whether the body is a Server-Sent Events stream.
        event_stream: bool,
        /// The send so far, not its result: no response yet, the hops completed before this
        /// one (such as redirects) on `timeline`, and the redaction its result will apply.
        sent: Arc<RequestResult>,
    },
    /// The next piece of the response body.
    ResponseChunk {
        /// The request's position in run order within the current iteration.
        index: usize,
        /// The bytes received.
        bytes: Vec<u8>,
    },
    /// Bytes of the final body received so far; only a run saving to a file reports it.
    ResponseProgress {
        /// The request's position in run order within the current iteration.
        index: usize,
        /// All bytes received, including those past the body cap.
        received: u64,
        /// The expected size when the server declared one for an unencoded body.
        total: Option<u64>,
    },
    /// The body read ended, before the request's post-response work begins.
    ResponseEnded {
        /// The request's position in run order within the current iteration.
        index: usize,
    },
    /// The request at `index` ended, whether sent or skipped.
    RequestFinished {
        /// Its position in run order within the current iteration.
        index: usize,
        /// How it ended; the report holds the same allocation.
        result: Arc<RequestResult>,
    },
    /// Every request has ended.
    Finished {
        /// Counts over the results.
        summary: Summary,
    },
}

/// The most jumps scripts may make in one run before it ends.
const MAX_JUMPS: usize = 10_000;

/// Where a run goes after a request.
#[derive(Debug, PartialEq, Eq)]
enum Step {
    /// Continue at this plan index; one past the end finishes the run.
    To(usize),
    /// End the run, with a warning for the request that caused it.
    End(Option<Warning>),
}

/// The next step after the request at `current`, given what its scripts asked. A stop wins
/// over a jump; a jump goes to the first request of that name, backwards included.
fn step(names: &[String], current: usize, control: &RunnerControl, jumps: &mut usize) -> Step {
    if control.stop {
        return Step::End(None);
    }
    let Some(next) = &control.next else {
        return Step::To(current + 1);
    };
    let Some(name) = next else {
        return Step::End(None);
    };
    let Some(target) = names.iter().position(|n| n == name) else {
        return Step::End(Some(Warning::NextRequestNotFound));
    };
    if *jumps >= MAX_JUMPS {
        return Step::End(Some(Warning::NextRequestLoop));
    }
    *jumps += 1;
    Step::To(target)
}

/// Run `plan` in order on `exec`, once per data row when the options carry rows, reporting
/// progress to `on_event`, and return every result. The future owns its inputs, so it can be spawned.
pub async fn run(
    plan: RunPlan,
    ctx: VarContext,
    exec: Arc<Executor>,
    opts: RunOptions,
    cancel: CancelHandle,
    mut on_event: Box<dyn FnMut(RunEvent) + Send>,
) -> RunReport {
    on_event(RunEvent::Started {
        total: plan.requests.len(),
    });
    let names: Vec<String> = plan
        .requests
        .iter()
        .map(|(_, r, _, _)| r.name().to_owned())
        .collect();
    let rows = iteration_total(opts.iterations.as_ref(), opts.iteration_count);
    let mut walk = Walk {
        results: Vec::with_capacity(names.len() * rows),
        stop: None,
        jumps: 0,
        sent_any: false,
        sink: None,
        halt: None,
    };
    if opts.iterations.is_none() && opts.iteration_count.is_none() {
        // The single pass is iteration 0 of 1 for variables, but carries no iteration index.
        // A standalone send is no run, so it leaves the iteration variables undefined.
        let row;
        let ctx = if opts.mode == ExecutionMode::Standalone {
            ctx
        } else {
            row = ctx.for_iteration(None, 0, rows);
            row
        };
        // Boxed, so whoever holds or spawns a run carries a pointer and not the whole walk.
        Box::pin(walk.pass(
            &plan,
            &names,
            &ctx,
            None,
            &exec,
            &opts,
            &cancel,
            &mut *on_event,
        ))
        .await;
    } else {
        // A bail, a cancel or a script stop in one iteration ends every later one too, yet each
        // later iteration still walks the plan so its requests are reported as skipped.
        for iteration in 0..rows {
            if opts
                .iterations
                .as_ref()
                .is_some_and(|d| d.row(iteration).is_none())
            {
                break;
            }
            on_event(RunEvent::IterationStarted {
                index: iteration,
                total: rows,
            });
            let ctx = ctx.for_iteration(opts.iterations.as_ref(), iteration, rows);
            Box::pin(walk.pass(
                &plan,
                &names,
                &ctx,
                Some(iteration),
                &exec,
                &opts,
                &cancel,
                &mut *on_event,
            ))
            .await;
        }
    }
    let results = walk.results;
    let mut summary = summarize(&results);
    summary.stop = walk.stop;
    on_event(RunEvent::Finished {
        summary: summary.clone(),
    });
    RunReport {
        load_errors: plan.load_errors,
        skipped_files: plan.skipped_files,
        results,
        summary,
    }
}

/// Where a load user's walk hands each result instead of keeping or announcing it.
pub(crate) type ResultSink = Box<dyn FnMut(usize, &RequestResult) + Send>;

/// What carries over from one iteration's walk of the plan to the next.
pub(crate) struct Walk {
    results: Vec<Arc<RequestResult>>,
    /// What ended the run early, once something has.
    stop: Option<RunStop>,
    /// Script jumps made so far, across every iteration.
    jumps: usize,
    /// Whether any request has been sent, so the delay never precedes the first.
    sent_any: bool,
    /// A load user's result sink; results then are neither kept nor announced.
    sink: Option<ResultSink>,
    /// A load run's halt, which stops the walk before its next request or during a delay.
    halt: Option<CancelHandle>,
}

impl Walk {
    /// A load user's walk: results go to `sink` and `halt` stops it like a cancel.
    pub(crate) fn for_load(sink: ResultSink, halt: CancelHandle) -> Walk {
        Walk {
            results: Vec::new(),
            stop: None,
            jumps: 0,
            sent_any: false,
            sink: Some(sink),
            halt: Some(halt),
        }
    }

    /// Starts a fresh iteration: a load user's previous stop or jumps never carry over.
    pub(crate) fn reset_iteration(&mut self) {
        self.stop = None;
        self.jumps = 0;
    }

    /// What ended the latest pass early, if anything did.
    pub(crate) fn stopped(&self) -> Option<RunStop> {
        self.stop
    }

    fn halted(&self, cancel: &CancelHandle) -> bool {
        cancel.is_cancelled() || self.halt.as_ref().is_some_and(CancelHandle::is_cancelled)
    }

    /// One walk of the plan under `ctx`, marking each result with `iteration`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn pass(
        &mut self,
        plan: &RunPlan,
        names: &[String],
        ctx: &VarContext,
        iteration: Option<usize>,
        exec: &Arc<Executor>,
        opts: &RunOptions,
        cancel: &CancelHandle,
        on_event: &mut (dyn FnMut(RunEvent) + Send),
    ) {
        if plan.parallel > 1 {
            return self
                .pass_parallel(plan, ctx, iteration, exec, opts, cancel, on_event)
                .await;
        }
        let mut index = 0;
        let mut slot: Option<McpSlot> = None;
        while let Some((path, request, _, call)) = plan.requests.get(index) {
            let mut next = index + 1;
            // A member that does not continue the open item closes its session before anything
            // else.
            if let Some(open) = slot.take_if(|s| !call.is_some_and(|c| s.continues(path, c))) {
                open.close(self.halted(cancel)).await;
            }
            // The pause watches the handle, so a cancel during it ends the run at once.
            if self.stop.is_none() && !self.halted(cancel) && self.sent_any && !opts.delay.is_zero()
            {
                let pause = cancel.run(tokio::time::sleep(opts.delay));
                match &self.halt {
                    Some(halt) => drop(halt.run(pause).await),
                    None => drop(pause.await),
                }
            }
            if self.stop.is_none() && self.halted(cancel) {
                self.stop = Some(RunStop::Cancelled);
            }
            // A bail, a cancel or a script that ended the run turns every later request into a
            // skipped result that is never resolved, sent or announced as started.
            let mut result = if let Some(stop) = self.stop {
                let mut skipped = RequestResult::new(path.clone(), request, Outcome::Skipped);
                skipped.skipped_by = Some(SkipCause::after(stop));
                skipped.mcp = call.map(|c| mcp_summary(request, c));
                skipped
            } else {
                on_event(RunEvent::RequestStarted {
                    index,
                    path: path.clone(),
                });
                self.sent_any = true;
                let mut result = if let Some(call) = *call {
                    let send = McpSend {
                        index,
                        path,
                        request,
                        which: McpWhich::Saved(call),
                        ctx,
                        exec,
                        opts,
                        cancel,
                        root: &plan.root,
                        on_event: &mut *on_event,
                        opened: None,
                    };
                    Box::pin(send_mcp(send, &mut slot)).await.result
                } else if request.kind() == RequestKind::Grpc {
                    // Boxed so the call's state never grows the walk's future on the stack.
                    Box::pin(send_grpc(
                        path.clone(),
                        request,
                        ctx,
                        exec,
                        opts,
                        cancel,
                        &plan.protobuf,
                    ))
                    .await
                } else if opts.stream.is_some() {
                    Box::pin(send_streaming_one(
                        index,
                        path.clone(),
                        request,
                        ctx,
                        exec,
                        opts,
                        cancel,
                        on_event,
                    ))
                    .await
                } else {
                    Box::pin(send_retrying_one(
                        index,
                        path.clone(),
                        request,
                        ctx,
                        exec,
                        opts,
                        cancel,
                        on_event,
                    ))
                    .await
                };
                self.stop = stop_after(&result, opts);
                if self.stop.is_none() {
                    match step(names, index, &result.control, &mut self.jumps) {
                        Step::To(to) => next = to,
                        Step::End(warning) => {
                            result.warnings.extend(warning);
                            self.stop = Some(RunStop::Script);
                        }
                    }
                }
                result
            };
            // The item's session ends once the next member does not continue it or the run
            // stops; a session that connected then runs after-close into this, its last row.
            let ends = self.stop.is_some()
                || !plan.requests.get(next).is_some_and(|(p, _, _, c)| {
                    (slot.as_ref()).is_some_and(|s| c.is_some_and(|c| s.continues(p, c)))
                });
            if ends && let Some(open) = slot.take() {
                let killed = result.outcome == Outcome::Cancelled || self.halted(cancel);
                let with = McpClose {
                    request,
                    ctx,
                    exec,
                    opts,
                    cancel,
                };
                if Box::pin(finish_mcp(open, killed, &mut result, with)).await {
                    self.stop = Some(RunStop::Cancelled);
                } else if self.stop.is_none() {
                    self.stop = stop_after(&result, opts);
                }
            }
            result.iteration = iteration;
            if let Some(sink) = &mut self.sink {
                sink(index, &result);
                index = next;
                continue;
            }
            let result = Arc::new(result);
            on_event(RunEvent::RequestFinished {
                index,
                result: Arc::clone(&result),
            });
            self.results.push(result);
            index = next;
        }
        if let Some(open) = slot.take() {
            open.close(self.halted(cancel)).await;
        }
    }
}

impl Walk {
    /// One walk of the plan with up to `plan.parallel` requests in flight, launched in plan
    /// order. Each send reads the jar as the iteration began, through an overlay that records
    /// its changes; finished sends wait until every earlier one has finished, then their
    /// changes are replayed on the jar and their results reported, so both follow plan order.
    /// Progress events of sends in flight interleave, each carrying its index. A bail, a cancel
    /// or a declined host stops new launches; the sends in flight finish and the rest are
    /// skipped, so which requests are skipped depends on which send finished first.
    #[allow(clippy::too_many_arguments)]
    async fn pass_parallel(
        &mut self,
        plan: &RunPlan,
        ctx: &VarContext,
        iteration: Option<usize>,
        exec: &Arc<Executor>,
        opts: &RunOptions,
        cancel: &CancelHandle,
        on_event: &mut (dyn FnMut(RunEvent) + Send),
    ) {
        let opts = RunOptions {
            parallel: true,
            ..opts.clone()
        };
        let total = plan.requests.len();
        let start = exec.cookies().overlay();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut flying = FuturesUnordered::new();
        let mut parked: BTreeMap<usize, Finished> = BTreeMap::new();
        let (mut launched, mut released) = (0, 0);
        loop {
            if self.stop.is_none() && cancel.is_cancelled() {
                self.stop = Some(RunStop::Cancelled);
            }
            while self.stop.is_none() && launched < total && flying.len() < plan.parallel {
                let (path, request, _, _) = &plan.requests[launched];
                on_event(RunEvent::RequestStarted {
                    index: launched,
                    path: path.clone(),
                });
                self.sent_any = true;
                let jar = Arc::new(start.overlay());
                let sender = Arc::new(exec.with_overlay_jar(Arc::clone(&jar)));
                // Each send's log entries wait in its own hold until its result is released,
                // so a log reader sees them in run order too.
                let (hold, guard) = match exec.session_log() {
                    Some(log) => {
                        let (hold, guard) = SendHold::open(log.clone());
                        (Some(hold), Some(guard))
                    }
                    None => (None, None),
                };
                let own = RunOptions {
                    hold,
                    ..opts.clone()
                };
                flying.push(send_parallel_one(
                    launched,
                    path.clone(),
                    request,
                    ctx,
                    &plan.protobuf,
                    (sender, jar),
                    own,
                    cancel,
                    tx.clone(),
                    guard,
                ));
                launched += 1;
            }
            while let Some(finished) = parked.remove(&released) {
                self.release(released, finished, total, iteration, exec, on_event);
                released += 1;
            }
            // Nothing in flight means every launched send is released and no more will launch.
            if flying.is_empty() {
                break;
            }
            tokio::select! {
                biased;
                Some(event) = rx.recv() => on_event(event),
                Some((index, finished)) = flying.next() => {
                    while let Ok(event) = rx.try_recv() {
                        on_event(event);
                    }
                    if self.stop.is_none() {
                        self.stop = stop_after(&finished.result, &opts);
                    }
                    parked.insert(index, finished);
                }
            }
        }
        // Rows left unlaunched with no stop on record can only follow a cancel.
        let cause = self.stop.map_or(SkipCause::Cancelled, SkipCause::after);
        for (index, (path, request, _, _)) in plan.requests.iter().enumerate().skip(released) {
            let mut result = RequestResult::new(path.clone(), request, Outcome::Skipped);
            result.skipped_by = Some(cause);
            let finished = Finished {
                result,
                journal: JarJournal::default(),
                guard: None,
            };
            self.release(index, finished, total, iteration, exec, on_event);
        }
    }

    /// Replays a finished send's cookie changes on the run's jar, publishes its log entries
    /// and reports its result.
    fn release(
        &mut self,
        index: usize,
        finished: Finished,
        total: usize,
        iteration: Option<usize>,
        exec: &Executor,
        on_event: &mut (dyn FnMut(RunEvent) + Send),
    ) {
        let Finished {
            mut result,
            journal,
            guard,
        } = finished;
        if !journal.is_empty() && index + 1 < total {
            result.warnings.push(Warning::ParallelCookiesUnseen);
        }
        exec.cookies().replay(journal);
        drop(guard);
        result.iteration = iteration;
        let result = Arc::new(result);
        on_event(RunEvent::RequestFinished {
            index,
            result: Arc::clone(&result),
        });
        self.results.push(result);
    }
}

/// What ends a run after `result`, as a sequential walk judges it before any script jump.
fn stop_after(result: &RequestResult, opts: &RunOptions) -> Option<RunStop> {
    if result.outcome == Outcome::Cancelled || result.network_declined {
        Some(RunStop::Cancelled)
    } else if opts.bail && matches!(result.outcome, Outcome::Failed | Outcome::Errored) {
        Some(RunStop::FirstFailure)
    } else {
        None
    }
}

/// A send of a parallel run that has ended, waiting for its turn to be reported.
struct Finished {
    result: RequestResult,
    /// The changes it tried to make to the jar.
    journal: JarJournal,
    /// Publishes its log entries when dropped.
    guard: Option<HoldGuard>,
}

/// One send of a parallel run on its own executor and jar overlay, forwarding its progress
/// events to `tx`; returns its index and what it left to report.
#[allow(clippy::too_many_arguments)]
async fn send_parallel_one(
    index: usize,
    path: ItemPath,
    request: &RequestFile,
    ctx: &VarContext,
    protobuf: &ProtobufConfig,
    (exec, jar): (Arc<Executor>, Arc<CookieJar>),
    opts: RunOptions,
    cancel: &CancelHandle,
    tx: tokio::sync::mpsc::UnboundedSender<RunEvent>,
    guard: Option<HoldGuard>,
) -> (usize, Finished) {
    let opts = &opts;
    let mut emit = move |event: RunEvent| {
        let _ = tx.send(event);
    };
    let result = if request.kind() == RequestKind::Grpc {
        Box::pin(send_grpc(path, request, ctx, &exec, opts, cancel, protobuf)).await
    } else if opts.stream.is_some() {
        Box::pin(send_streaming_one(
            index, path, request, ctx, &exec, opts, cancel, &mut emit,
        ))
        .await
    } else {
        Box::pin(send_retrying_one(
            index, path, request, ctx, &exec, opts, cancel, &mut emit,
        ))
        .await
    };
    let journal = jar.take_journal();
    (
        index,
        Finished {
            result,
            journal,
            guard,
        },
    )
}

/// What the body-read sink and the end hook push to the walk.
enum Wire {
    Event(StreamEvent),
    End,
    Retry(u32, u32, Duration),
}

/// [`send_one`] reporting each pause before a retry as [`RunEvent::Retrying`], ahead of the
/// request's own finish.
#[allow(clippy::too_many_arguments)]
async fn send_retrying_one(
    index: usize,
    path: ItemPath,
    request: &RequestFile,
    ctx: &VarContext,
    exec: &Arc<Executor>,
    opts: &RunOptions,
    cancel: &CancelHandle,
    on_event: &mut (dyn FnMut(RunEvent) + Send),
) -> RequestResult {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let opts = opts.with_retry_hook(move |attempt, of, delay| {
        let _ = tx.send((attempt, of, delay));
    });
    let mut announce = |(attempt, of, delay)| {
        on_event(RunEvent::Retrying {
            index,
            path: path.clone(),
            attempt,
            of,
            delay,
        })
    };
    let fut = send_one(path.clone(), request, ctx, exec, &opts, cancel);
    tokio::pin!(fut);
    let result = loop {
        tokio::select! {
            biased;
            Some(retry) = rx.recv() => announce(retry),
            r = &mut fut => break r,
        }
    };
    while let Ok(retry) = rx.try_recv() {
        announce(retry);
    }
    result
}

/// [`send_one`] with a sink attached: response events are forwarded as they arrive, and all of
/// them precede the return, so they come before the request's own finish.
#[allow(clippy::too_many_arguments)]
async fn send_streaming_one(
    index: usize,
    path: ItemPath,
    request: &RequestFile,
    ctx: &VarContext,
    exec: &Arc<Executor>,
    opts: &RunOptions,
    cancel: &CancelHandle,
    on_event: &mut (dyn FnMut(RunEvent) + Send),
) -> RequestResult {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let end_tx = tx.clone();
    let retry_tx = tx.clone();
    let mut opts = opts.with_stream_sink(
        move |e| {
            let _ = tx.send(Wire::Event(e));
        },
        Arc::new(move || {
            let _ = end_tx.send(Wire::End);
        }),
    );
    opts.on_retry = Some(Arc::new(move |attempt, of, delay| {
        let _ = retry_tx.send(Wire::Retry(attempt, of, delay));
    }));
    // The resolver picks this request's file on the clone that carries the sink.
    if let Some(file) = opts.body_files.as_ref().and_then(|pick| pick(index, &path))
        && let Some(s) = opts.stream.take()
    {
        opts.stream = Some(s.body_file(file));
    }
    // The end marker counts only after a start, so a send that failed before headers has none.
    let mut started = false;
    let mut forward = |wire: Wire| match wire {
        Wire::Event(StreamEvent::Started {
            status,
            headers,
            event_stream,
            timeline,
            hidden,
        }) => {
            started = true;
            on_event(RunEvent::ResponseStarted {
                index,
                status,
                headers,
                event_stream,
                sent: Arc::new(RequestResult::in_flight(
                    path.clone(),
                    request,
                    ctx,
                    timeline,
                    hidden,
                )),
            });
        }
        Wire::Event(StreamEvent::Chunk(bytes)) => {
            on_event(RunEvent::ResponseChunk { index, bytes })
        }
        Wire::Event(StreamEvent::Progress { received, total }) => {
            on_event(RunEvent::ResponseProgress {
                index,
                received,
                total,
            })
        }
        Wire::Retry(attempt, of, delay) => on_event(RunEvent::Retrying {
            index,
            path: path.clone(),
            attempt,
            of,
            delay,
        }),
        Wire::End => {
            if started {
                on_event(RunEvent::ResponseEnded { index });
            }
        }
    };
    let fut = send_one(path.clone(), request, ctx, exec, &opts, cancel);
    tokio::pin!(fut);
    let result = loop {
        tokio::select! {
            biased;
            Some(wire) = rx.recv() => forward(wire),
            r = &mut fut => break r,
        }
    };
    // The sender lives in the options until the send returns, so what is queued is all there is.
    while let Ok(wire) = rx.try_recv() {
        forward(wire);
    }
    result
}

/// Calls a gRPC plan member with its saved messages, half-closes, and judges it by its
/// assertions and tests, or by its status when none gave a verdict; a call that cannot start
/// or ends without a status errors. A run cancel cancels the call. With scripts on, the
/// before-call-start hook runs first, and after-call-end and tests run once the call ends.
async fn send_grpc(
    path: ItemPath,
    request: &RequestFile,
    ctx: &VarContext,
    exec: &Arc<Executor>,
    opts: &RunOptions,
    cancel: &CancelHandle,
    protobuf: &ProtobufConfig,
) -> RequestResult {
    let mut result = RequestResult::new(path, request, Outcome::Errored);
    // The guard judges a resolved HTTP request, which a gRPC call never has, so a run that
    // guards its sends without a gRPC check fails closed.
    if opts.guard.is_some() && opts.grpc_guard.is_none() {
        result.error = Some(RunError::Refused {
            message:
                "gRPC requests cannot be checked by this run's guard, so this one was not sent"
                    .to_owned(),
        });
        return result;
    }
    if message_hooks_set(request) {
        result.warnings.push(Warning::GrpcMessageHooksNotRun);
    }
    // A top-level send opens the hold its script log items stage in, as `send_at` does.
    let mut nesting = Nesting::top(opts);
    let mut _hold_guard = None;
    if nesting.hold.is_none()
        && let Some(log) = exec.session_log()
    {
        let (hold, guard) = SendHold::open(log.clone());
        nesting.hold = Some(hold);
        _hold_guard = Some(guard);
    }
    let hold = nesting.hold.clone();
    let mut record = Record::default();
    let send = GrpcSend {
        request,
        ctx,
        exec,
        opts,
        cancel,
        protobuf,
    };
    call_grpc(&mut result, &mut record, send, nesting).await;
    // The call's hidden values join the request's secret candidates. A row that stopped before
    // the call started hides what its target carries, since the start hook saw that metadata.
    let mut hidden = std::mem::take(&mut result.log_values);
    if result.grpc.is_none() {
        hidden.extend(unstarted_hidden(request, ctx, record.state.as_deref()));
    }
    settle(
        &mut result,
        record,
        request,
        ctx,
        opts,
        hold.as_ref(),
        hidden,
    );
    result
}

/// The values a gRPC target as before-call-start left it hides, literal auth included; when
/// that target cannot be resolved, the literal bearer or apikey value the hook could read.
fn unstarted_hidden(
    request: &RequestFile,
    ctx: &VarContext,
    hook: Option<&HostState>,
) -> Vec<String> {
    let edited = hook
        .and_then(HostState::grpc)
        .and_then(|call| call.edited());
    let target = match &edited {
        Some(prepared) => prepare_grpc_connection_edited(request, ctx, prepared.clone()),
        None => prepare_grpc_connection(request, ctx),
    };
    match target {
        Ok(target) => target.hidden_values(),
        Err(_) => edited
            .map(|prepared| prepared.literal_auth_values())
            .unwrap_or_default(),
    }
}

/// The session one MCP item's calls share within a pass: the item, the last call run on it,
/// the values its target hides, and the live session or the setup error its later calls report.
/// A session that connected keeps what it greeted with and every call run on it, for after-close.
/// A slot its before-connect script skipped is `skipped`, and its `setup` is never read.
struct McpSlot {
    path: ItemPath,
    last: usize,
    skipped: bool,
    hidden: Vec<String>,
    /// The target's send-time warnings, taken by the first row that uses the session.
    warnings: Vec<Warning>,
    setup: Result<McpLive, RunError>,
    facts: Option<(McpServerInfo, Vec<String>)>,
    calls: Vec<McpCallRecord>,
}

/// A connected session and the tools it listed.
struct McpLive {
    session: Arc<McpSession>,
    tools: Vec<McpTool>,
}

impl McpSlot {
    /// Whether call `call` of the item at `path` may reuse this session.
    fn continues(&self, path: &ItemPath, call: usize) -> bool {
        self.path == *path && call > self.last
    }

    /// Ends the session: a group kill at once when the run was cancelled, else a bounded close.
    async fn close(self, cancelled: bool) {
        if let Ok(live) = self.setup {
            if cancelled {
                live.session.kill();
            } else {
                Box::pin(live.session.close()).await;
            }
        }
    }
}

/// What one MCP call of a run works from.
struct McpSend<'a> {
    index: usize,
    path: &'a ItemPath,
    request: &'a RequestFile,
    which: McpWhich,
    ctx: &'a VarContext,
    exec: &'a Arc<Executor>,
    opts: &'a RunOptions,
    cancel: &'a CancelHandle,
    root: &'a Path,
    on_event: &'a mut (dyn FnMut(RunEvent) + Send),
    /// What the slot was opened in ahead of this call, when a session opened it first.
    opened: Option<McpOpened>,
}

/// What opening an MCP slot ran in, so the row that carries it continues there: the record
/// before-connect wrote to, the nesting and the open log hold. `stopped` when a cancel ended it.
struct McpOpened {
    record: Record,
    nesting: Nesting,
    guard: Option<HoldGuard>,
    stopped: bool,
}

impl McpOpened {
    /// A fresh record and nesting, with the hold a top-level send stages its log items in.
    fn fresh(exec: &Executor, opts: &RunOptions) -> McpOpened {
        let mut nesting = Nesting::top(opts);
        let mut guard = None;
        if nesting.hold.is_none()
            && let Some(log) = exec.session_log()
        {
            let (hold, open) = SendHold::open(log.clone());
            nesting.hold = Some(hold);
            guard = Some(open);
        }
        McpOpened {
            record: Record::default(),
            nesting,
            guard,
            stopped: false,
        }
    }
}

/// The refusal of a guarded run without an MCP guard: its guard judges a resolved HTTP
/// request, which an MCP call never has, so nothing may connect or spawn.
fn unguarded(opts: &RunOptions) -> Option<RunError> {
    (opts.guard.is_some() && opts.mcp_guard.is_none()).then(|| RunError::Refused {
        message: "MCP requests cannot be checked by this run's guard, so this one was not sent"
            .to_owned(),
    })
}

/// Sets up the session of the item at `path` into `slot`, as the item's first call does, and
/// hands back what the setup ran in. A cancel leaves `slot` empty.
async fn open_mcp(
    path: &ItemPath,
    last: usize,
    root: &Path,
    with: McpClose<'_>,
    started: &mut (dyn FnMut(Weak<McpSession>) + Send),
    slot: &mut Option<McpSlot>,
) -> McpOpened {
    let McpClose {
        request,
        ctx,
        exec,
        opts,
        cancel,
    } = with;
    let mut opened = McpOpened::fresh(exec, opts);
    // Boxed, as a call is, so the session futures never sit on the walk stack.
    let setup = Box::pin(setup_mcp(
        request,
        ctx,
        exec,
        opts,
        cancel,
        root,
        &mut opened.record,
        opened.nesting.clone(),
        started,
    ));
    let (skipped, hidden, warnings, setup) = match setup.await {
        McpSetup::Cancelled => {
            opened.stopped = true;
            return opened;
        }
        McpSetup::Skipped(hidden) => {
            let message = "skipped before connect".to_owned();
            (true, hidden, Vec::new(), Err(RunError::Refused { message }))
        }
        McpSetup::Ready(hidden, warnings, setup) => (false, hidden, warnings, setup),
    };
    let facts = setup.as_ref().ok().map(|live| {
        let names = live.tools.iter().map(|t| t.name.clone()).collect();
        (live.session.server_info().clone(), names)
    });
    *slot = Some(McpSlot {
        path: path.clone(),
        last,
        skipped,
        hidden,
        warnings,
        setup,
        facts,
        calls: Vec::new(),
    });
    opened
}

/// Which call one MCP send makes: a saved call by index into `RequestFile::mcp_calls`, or a
/// named tool with its argument text, expanded and checked as a saved call's is.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum McpWhich {
    /// The saved call at this index.
    Saved(usize),
    /// A tool by name, with arguments as JSON object text that may hold `{{variables}}`.
    Typed {
        /// The tool to call.
        tool: String,
        /// The argument text before expansion.
        args_text: String,
    },
}

// Debug shows sizes only, since the argument text may name or hold secrets.
impl fmt::Debug for McpWhich {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            McpWhich::Saved(index) => f.debug_tuple("Saved").field(index).finish(),
            McpWhich::Typed { tool, args_text } => f
                .debug_struct("Typed")
                .field("tool", tool)
                .field("args_bytes", &args_text.len())
                .finish(),
        }
    }
}

impl McpWhich {
    /// The saved call's index; `None` for a typed call.
    fn saved(&self) -> Option<usize> {
        match self {
            McpWhich::Saved(index) => Some(*index),
            McpWhich::Typed { .. } => None,
        }
    }
}

/// The item an MCP send runs and which call it makes.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct McpOnceCall {
    /// The item's path in its collection.
    pub path: ItemPath,
    /// The call to make.
    pub which: McpWhich,
}

impl McpOnceCall {
    /// Call `which` of the item at `path`.
    pub fn new(path: ItemPath, which: McpWhich) -> McpOnceCall {
        McpOnceCall { path, which }
    }
}

/// One MCP call's row and the tool's answer as received (not masked; mask it with the
/// row's `hidden_values`). `answer` is `None` when no call returned.
#[non_exhaustive]
pub struct McpOnce {
    /// The call's row, as a run would report it.
    pub result: RequestResult,
    /// The tool's answer, when the call returned.
    pub answer: Option<McpCallResult>,
}

// The answer is unmasked and may hold secrets, so Debug shows its size only.
impl fmt::Debug for McpOnce {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let size = |a: &McpCallResult| {
            let blocks: usize = a.content.iter().map(|b| b.json().len()).sum();
            blocks + a.structured_json.as_ref().map_or(0, String::len)
        };
        f.debug_struct("McpOnce")
            .field("result", &self.result)
            .field("answer_bytes", &self.answer.as_ref().map(size))
            .finish()
    }
}

/// Runs one saved or typed call of an MCP item as a one-call session: before-connect, auth, the
/// MCP guard and connect policy, the tool-listed check, judging, then after-close. A typed
/// call's row carries no MCP summary, since it is no saved call.
pub async fn run_mcp_once(
    call: McpOnceCall,
    request: &RequestFile,
    ctx: &VarContext,
    exec: &Arc<Executor>,
    opts: &RunOptions,
    cancel: &CancelHandle,
    root: &Path,
) -> McpOnce {
    let McpOnceCall { path, which } = call;
    let session = McpSessionCall::new(path.clone(), vec![which]);
    let with = McpSessionRun::new(request, ctx, exec, opts, cancel, root);
    let mut row = None;
    let mut keep = |event| {
        if let McpSessionEvent::Call(once) = event {
            row = Some(once);
        }
    };
    Box::pin(run_mcp_session(session, with, &mut keep)).await;
    // Every call reports a row, so this only keeps the path free of a panic.
    row.unwrap_or_else(|| McpOnce {
        result: cancelled_row(path, request, None),
        answer: None,
    })
}

/// The item one MCP session runs, its calls in order, and whether it lists what the server
/// offers before the first call.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct McpSessionCall {
    /// The item's path in its collection.
    pub path: ItemPath,
    /// The calls to make, in order; none makes the session a bare connect or listing.
    pub calls: Vec<McpWhich>,
    /// Whether to list the server's tools, resources and prompts once connected.
    pub list: bool,
}

impl McpSessionCall {
    /// `calls` of the item at `path`, without a listing.
    pub fn new(path: ItemPath, calls: Vec<McpWhich>) -> McpSessionCall {
        McpSessionCall {
            path,
            calls,
            list: false,
        }
    }

    /// Sets whether the session lists what the server offers.
    #[must_use]
    pub fn list(mut self, list: bool) -> McpSessionCall {
        self.list = list;
        self
    }
}

/// What a session runs with: the item's file, its context, the executor, the run options,
/// the cancel handle and the collection root.
#[derive(Clone, Copy)]
#[non_exhaustive]
pub struct McpSessionRun<'a> {
    /// The item's file.
    pub request: &'a RequestFile,
    /// The variables the item resolves with.
    pub ctx: &'a VarContext,
    /// The executor that connects and sends.
    pub exec: &'a Arc<Executor>,
    /// The run options: scripts, guards, consent and token fetching.
    pub opts: &'a RunOptions,
    /// The handle that cancels the session.
    pub cancel: &'a CancelHandle,
    /// The collection root, which a stdio line's paths resolve against.
    pub root: &'a Path,
}

impl<'a> McpSessionRun<'a> {
    /// A session of `request` under `ctx`, sent by `exec` with `opts`, cancelled by `cancel`,
    /// in the collection at `root`.
    pub fn new(
        request: &'a RequestFile,
        ctx: &'a VarContext,
        exec: &'a Arc<Executor>,
        opts: &'a RunOptions,
        cancel: &'a CancelHandle,
        root: &'a Path,
    ) -> McpSessionRun<'a> {
        McpSessionRun {
            request,
            ctx,
            exec,
            opts,
            cancel,
            root,
        }
    }
}

// The file and context hold header values and secrets, so Debug shows the root only.
impl fmt::Debug for McpSessionRun<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("McpSessionRun")
            .field("root", &self.root)
            .finish_non_exhaustive()
    }
}

/// What a listing returned. Resources and prompts each fail on their own, with the session's
/// already masked message; a failed tools list ends the session before any listing.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct McpSessionListing {
    /// The tools the session listed as it connected; empty when the server declares none.
    pub tools: Vec<McpTool>,
    /// The server's resources.
    pub resources: Result<Vec<McpResource>, String>,
    /// The server's prompts.
    pub prompts: Result<Vec<McpPrompt>, String>,
}

/// What one MCP session reports as it runs, in order: connected, listed when asked, then one
/// row per call.
// Each event is built once and handed straight to the callback, so boxing the row saves
// nothing and costs callers a deref.
#[allow(clippy::large_enum_variant)]
#[non_exhaustive]
pub enum McpSessionEvent {
    /// The session connected: what the server said, and the values its target hides.
    Connected {
        /// What the server said about itself.
        info: McpServerInfo,
        /// The values the target hides, to mask in anything printed from here on.
        hidden: Vec<String>,
    },
    /// The listing, when asked for; before any call.
    Listed(McpSessionListing),
    /// One call's final row and answer.
    Call(McpOnce),
}

// The hidden values are secrets and a listing can be long, so Debug shows sizes only.
impl fmt::Debug for McpSessionEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fn size<T>(list: &Result<Vec<T>, String>) -> Result<usize, &'static str> {
            list.as_ref().map(Vec::len).map_err(|_| "error")
        }
        match self {
            McpSessionEvent::Connected { info, hidden } => f
                .debug_struct("Connected")
                .field("info", info)
                .field("hidden", &hidden.len())
                .finish(),
            McpSessionEvent::Listed(listing) => f
                .debug_struct("Listed")
                .field("tools", &listing.tools.len())
                .field("resources", &size(&listing.resources))
                .field("prompts", &size(&listing.prompts))
                .finish(),
            McpSessionEvent::Call(once) => f.debug_tuple("Call").field(once).finish(),
        }
    }
}

/// Runs one session of an MCP item, reporting `Connected`, `Listed` when asked, and one `Call`
/// row per call to `on`. Returns the setup row only when there are no calls to carry it.
pub async fn run_mcp_session(
    call: McpSessionCall,
    with: McpSessionRun<'_>,
    on: &mut (dyn FnMut(McpSessionEvent) + Send),
) -> Option<RequestResult> {
    let McpSessionCall { path, calls, list } = call;
    let McpSessionRun {
        request,
        ctx,
        exec,
        opts,
        cancel,
        root,
    } = with;
    let close = McpClose {
        request,
        ctx,
        exec,
        opts,
        cancel,
    };
    let mut slot = None;
    let mut opened = None;
    // A run whose guard cannot judge MCP opens nothing; each row then reports the refusal.
    if unguarded(opts).is_none() {
        let first = calls.first().and_then(McpWhich::saved).unwrap_or(0);
        let mut started = |_: Weak<McpSession>| {};
        let mut ran = Box::pin(open_mcp(&path, first, root, close, &mut started, &mut slot)).await;
        if let Some(open) = slot.as_ref()
            && let (Some((info, _)), Ok(live)) = (&open.facts, &open.setup)
        {
            on(McpSessionEvent::Connected {
                info: info.clone(),
                hidden: open.hidden.clone(),
            });
            if list {
                match list_mcp(live, cancel).await {
                    Some(listing) => on(McpSessionEvent::Listed(listing)),
                    None => ran.stopped = true,
                }
            }
        }
        opened = Some(ran);
    }
    let Some(last) = calls.len().checked_sub(1) else {
        return Some(Box::pin(bare_mcp(path, opened, slot, close)).await);
    };
    let mut sink = |_: RunEvent| {};
    let mut stopped = false;
    for (index, which) in calls.into_iter().enumerate() {
        let mut once = if stopped {
            McpOnce {
                result: cancelled_row(path.clone(), request, which.saved()),
                answer: None,
            }
        } else {
            let send = McpSend {
                index,
                path: &path,
                request,
                which,
                ctx,
                exec,
                opts,
                cancel,
                root,
                on_event: &mut sink,
                opened: opened.take(),
            };
            Box::pin(send_mcp(send, &mut slot)).await
        };
        stopped = once.result.outcome == Outcome::Cancelled || cancel.is_cancelled();
        // The last row waits for the close, so after-close joins it before it is reported; a
        // cancel on an earlier row kills the session at once.
        if index == last {
            if let Some(open) = slot.take()
                && Box::pin(finish_mcp(open, stopped, &mut once.result, close)).await
            {
                cancelled(&mut once.result);
            }
        } else if stopped && let Some(open) = slot.take() {
            open.close(true).await;
        }
        on(McpSessionEvent::Call(once));
    }
    None
}

/// The row of a call a cancel kept from running, with saved call `call`'s summary.
fn cancelled_row(path: ItemPath, request: &RequestFile, call: Option<usize>) -> RequestResult {
    let mut result = RequestResult::new(path, request, Outcome::Cancelled);
    cancelled(&mut result);
    result.mcp = call.map(|i| mcp_summary(request, i));
    result
}

/// What a listed session shows: the tools setup fetched, then the resources and prompts, each
/// failing on its own. `None` when a cancel cut the listing short.
async fn list_mcp(live: &McpLive, cancel: &CancelHandle) -> Option<McpSessionListing> {
    let resources = cancel.run(Box::pin(live.session.list_resources())).await?;
    let prompts = cancel.run(Box::pin(live.session.list_prompts())).await?;
    Some(McpSessionListing {
        tools: live.tools.clone(),
        resources: resources.map_err(|e| e.to_string()),
        prompts: prompts.map_err(|e| e.to_string()),
    })
}

/// The row of a session that makes no call, which no call row can stand in for: how its setup
/// ended, with before-connect's output, then the close and after-close as a last row gets them.
async fn bare_mcp(
    path: ItemPath,
    opened: Option<McpOpened>,
    mut slot: Option<McpSlot>,
    with: McpClose<'_>,
) -> RequestResult {
    let (request, opts) = (with.request, with.opts);
    let mut row = RequestResult::new(path, request, Outcome::Errored);
    if request.unrun_scripts().contains(&ScriptPhase::PreRequest) {
        row.warnings.push(Warning::McpPreRequestNotRun);
    }
    let Some(opened) = opened else {
        row.error = unguarded(opts);
        return row;
    };
    // The setup's hold is dropped once the row is settled, before after-close opens its own.
    {
        let hold = opened.nesting.hold.as_ref();
        let extra = slot.as_ref().map(|s| s.hidden.clone()).unwrap_or_default();
        row.warnings
            .extend(slot.iter().flat_map(|s| s.warnings.iter().cloned()));
        match slot.as_ref() {
            Some(open) if !opened.stopped => match &open.setup {
                _ if open.skipped => {
                    row.outcome = Outcome::Skipped;
                    row.skipped_by = Some(SkipCause::ScriptSkip);
                }
                // Before-connect's tests are the only checks a session without a call has.
                Ok(_) => row.outcome = mcp_checks::decide(false, &[], &opened.record.tests),
                Err(e) => row.error = Some(e.clone()),
            },
            _ => cancelled(&mut row),
        }
        settle(
            &mut row,
            opened.record,
            request,
            with.ctx,
            opts,
            hold,
            extra,
        );
        drop(opened.guard);
    }
    if let Some(open) = slot.take() {
        let killed = row.outcome == Outcome::Cancelled || with.cancel.is_cancelled();
        if Box::pin(finish_mcp(open, killed, &mut row, with)).await {
            cancelled(&mut row);
        }
    }
    row
}

/// The summary a row of saved call `call` starts from: its title and tool, nothing run yet.
fn mcp_summary(request: &RequestFile, call: usize) -> McpCallSummary {
    let saved = request.mcp_calls().into_iter().nth(call);
    let (title, tool) = saved.map(|c| (c.title, c.tool)).unwrap_or_default();
    McpCallSummary {
        index: call,
        title,
        tool,
        is_error: None,
        duration: None,
    }
}

/// A session failure as a row error, keeping its already masked text and reach line. An
/// executor refusal (a host the policy refuses) keeps its own kind, so shells treat it as a send.
fn mcp_error(e: &McpError) -> RunError {
    match e {
        McpError::Exec(e) => RunError::Exec(e.clone()),
        e => RunError::Mcp {
            message: e.to_string(),
            reach: e.reach_failure().cloned(),
        },
    }
}

/// A connect failure as a row error. A consent refusal of a scripted line names the
/// before-connect script when the line resolved before the script did not resolve or
/// differs from the line it connects with.
fn consent_refusal(
    e: &McpError,
    scripted: bool,
    before: Option<&McpLaunch>,
    target: &McpTarget,
) -> RunError {
    let changed = match (before, target.launch()) {
        (Some(before), Some(after)) => !same_line(before, after),
        _ => true,
    };
    if scripted && changed && matches!(e, McpError::ConsentRequired { .. }) {
        return RunError::Mcp {
            message: format!("{e}: its before-connect script changed the command line"),
            reach: None,
        };
    }
    mcp_error(e)
}

/// Runs one saved or typed call of an MCP item as a row, with the answer when one returned. The
/// item's first call in the pass sets up the session in `slot`, and every later call reuses it
/// or reports its setup error. A call that returned passes; a tool the server did not list fails
/// the row without a call; a call that finds the session dead makes its error the slot's setup
/// error, so nothing reconnects.
async fn send_mcp(send: McpSend<'_>, slot: &mut Option<McpSlot>) -> McpOnce {
    let McpSend {
        index,
        path,
        request,
        which,
        ctx,
        exec,
        opts,
        cancel,
        root,
        on_event,
        opened,
    } = send;
    let mut result = RequestResult::new(path.clone(), request, Outcome::Errored);
    // The item's own before-request script has no request to run before, so say so on each row.
    if request.unrun_scripts().contains(&ScriptPhase::PreRequest) {
        result.warnings.push(Warning::McpPreRequestNotRun);
    }
    // A guarded run without an MCP guard refuses the row before anything connects or spawns.
    if let Some(refusal) = unguarded(opts) {
        result.error = Some(refusal);
        result.mcp = which.saved().map(|i| mcp_summary(request, i));
        return McpOnce {
            result,
            answer: None,
        };
    }
    // A typed call is no saved call, so its row carries no summary; the record still times it.
    let saved = which.saved();
    let mut summary = saved.map(|i| mcp_summary(request, i));
    let (mut is_error, mut duration) = (None, None);
    let mut returned = None;
    let mut extra = Vec::new();
    // The item's first call in the pass sets the session up; a later one, or one whose session
    // was opened ahead of it, only needs the record, nesting and hold its scripts run in.
    let opened = match opened {
        Some(opened) => opened,
        None if slot.is_none() => {
            let mut started = |session| on_event(RunEvent::McpStarted { index, session });
            let with = McpClose {
                request,
                ctx,
                exec,
                opts,
                cancel,
            };
            let last = saved.unwrap_or(0);
            Box::pin(open_mcp(path, last, root, with, &mut started, slot)).await
        }
        None => McpOpened::fresh(exec, opts),
    };
    let McpOpened {
        mut record,
        nesting,
        guard: _hold_guard,
        stopped,
    } = opened;
    let hold = nesting.hold.clone();
    'row: {
        if stopped {
            cancelled(&mut result);
            break 'row;
        }
        let Some(open) = slot.as_mut() else {
            break 'row;
        };
        open.last = saved.unwrap_or(0);
        extra.extend_from_slice(&open.hidden);
        // The session's warnings are said once, on the first row that uses it.
        result.warnings.append(&mut open.warnings);
        if open.skipped {
            result.outcome = Outcome::Skipped;
            result.skipped_by = Some(SkipCause::ScriptSkip);
            break 'row;
        }
        let live = match &open.setup {
            Ok(live) => live,
            Err(e) => {
                result.error = Some(e.clone());
                break 'row;
            }
        };
        let outgoing = match &which {
            McpWhich::Saved(i) => mcp_call(request, ctx, *i),
            McpWhich::Typed { tool, args_text } => mcp_call_text(request, ctx, tool, args_text),
        };
        let outgoing = match outgoing {
            Ok(outgoing) => outgoing,
            Err(e) => {
                let e = e.with_hint(|name| ctx.undefined_hint(request, name));
                result.error = Some(RunError::Resolve(e));
                break 'row;
            }
        };
        extra.extend_from_slice(outgoing.hidden());
        let mut found = outgoing.warnings().to_vec();
        mask_hidden(&mut found, &extra);
        result.warnings.extend(found);
        if !live.tools.iter().any(|t| t.name == outgoing.tool()) {
            result.outcome = Outcome::Failed;
            result.error = Some(RunError::Mcp {
                message: format!("the server offers no tool `{}`", outgoing.tool()),
                reach: None,
            });
            break 'row;
        }
        let started = Instant::now();
        match cancel.run(Box::pin(live.session.call(&outgoing))).await {
            None => cancelled(&mut result),
            // A dead session hands its error to the item's later calls, which then never
            // reach it; dropping the live session reaps a stdio child.
            Some(Err(e @ (McpError::Closed | McpError::NoAnswer))) => {
                let error = mcp_error(&e);
                result.error = Some(error.clone());
                open.setup = Err(error);
            }
            Some(Err(e)) => result.error = Some(mcp_error(&e)),
            Some(Ok(answer)) => {
                let round_trip = started.elapsed();
                duration = Some(round_trip);
                is_error = Some(answer.is_error);
                let judge = McpJudge {
                    request,
                    call: saved,
                    outgoing: &outgoing,
                    answer: &answer,
                    round_trip,
                    hidden: extra.clone(),
                    ctx,
                    exec,
                    opts,
                    cancel,
                    nesting,
                };
                judge_call(judge, &mut result, &mut record).await;
                returned = Some(answer);
            }
        }
    }
    settle(
        &mut result,
        record,
        request,
        ctx,
        opts,
        hold.as_ref(),
        extra,
    );
    if let Some(summary) = &mut summary {
        summary.title = result.redact(&summary.title);
        summary.is_error = is_error;
        summary.duration = duration;
    }
    if let Some(open) = slot.as_mut().filter(|s| s.facts.is_some()) {
        let tool = match &which {
            McpWhich::Saved(_) => summary.as_ref().map(|s| s.tool.clone()).unwrap_or_default(),
            McpWhich::Typed { tool, .. } => tool.clone(),
        };
        open.calls.push(McpCallRecord {
            index: saved,
            title: summary
                .as_ref()
                .map(|s| s.title.clone())
                .unwrap_or_default(),
            tool,
            is_error,
            response_time: duration,
            // The after-close script reads this, so it names no hidden character.
            error: (result.error.as_ref()).map(|e| match e {
                RunError::Resolve(e) => result.redact(&e.script_text()),
                other => result.redact(&other.to_string()),
            }),
        });
    }
    result.mcp = summary;
    McpOnce {
        result,
        answer: returned,
    }
}

/// What judging one answered MCP call works from.
struct McpJudge<'a> {
    request: &'a RequestFile,
    call: Option<usize>,
    outgoing: &'a McpOutgoing,
    answer: &'a McpCallResult,
    round_trip: Duration,
    /// The target's and the call's hidden values (`send_mcp`'s `extra`).
    hidden: Vec<String>,
    ctx: &'a VarContext,
    exec: &'a Arc<Executor>,
    opts: &'a RunOptions,
    cancel: &'a CancelHandle,
    nesting: Nesting,
}

/// Assertions, then with scripts on a fresh host (adopting refusals from `record.state`)
/// running after-response and tests, then the outcome by `mcp_checks::decide`.
async fn judge_call(judge: McpJudge<'_>, result: &mut RequestResult, record: &mut Record) {
    let McpJudge {
        request,
        call,
        outgoing,
        answer,
        round_trip,
        hidden,
        ctx,
        exec,
        opts,
        cancel,
        nesting,
    } = judge;
    let view = mcp_checks::call_view(answer, round_trip);
    result.assertions = mcp_checks::evaluate_call(request, &view, ctx);
    let state = opts.scripts.is_enabled().then(|| {
        let view = McpCallView::new(request, call, outgoing, answer, round_trip, hidden);
        let (mode, guard) = (opts.mode, opts.guard.clone());
        Arc::new(HostState::new(
            ctx,
            request,
            Exchange::mcp(view),
            mode,
            Arc::clone(exec),
            guard,
            cancel.clone(),
            nesting,
        ))
    });
    // The call's phases run on a fresh host, which keeps what before-connect refused.
    if let (Some(earlier), Some(state)) = (&record.state, &state) {
        state.adopt_refusals(earlier);
    }
    record.state.clone_from(&state);
    mcp_phases(
        result,
        record,
        state.as_ref(),
        request,
        ctx,
        answer.is_error,
        opts,
        cancel,
    )
    .await;
}

/// An MCP tool call a shell made on its own session and got an answer to, ready for
/// `check_mcp_call` to judge.
#[derive(Clone)]
#[non_exhaustive]
pub struct McpAnswered {
    outgoing: McpOutgoing,
    answer: McpCallResult,
    round_trip: Duration,
    saved_call: Option<usize>,
    hidden: Vec<String>,
}

impl McpAnswered {
    /// The call as sent, the server's answer and how long it took; not a saved call, nothing hidden.
    pub fn new(outgoing: McpOutgoing, answer: McpCallResult, round_trip: Duration) -> McpAnswered {
        McpAnswered {
            outgoing,
            answer,
            round_trip,
            saved_call: None,
            hidden: Vec::new(),
        }
    }

    /// The saved call this was, by index; `None` (the default) for a call not in the file.
    pub fn saved_call(mut self, index: Option<usize>) -> McpAnswered {
        self.saved_call = index;
        self
    }

    /// The session target's hidden values; the call's own are added inside.
    pub fn hidden(mut self, values: Vec<String>) -> McpAnswered {
        self.hidden = values;
        self
    }
}

/// Judges an MCP call a shell made itself, as a run judges a saved call's row: assertions,
/// then with scripts on the after-response and tests scripts, then the outcome. The result
/// hides the target's and the call's hidden values, and carries an MCP summary only for a
/// saved call. The call itself is not guarded, since it was already made; a script's own sends
/// still go through `opts.guard`.
pub async fn check_mcp_call(
    path: ItemPath,
    request: &RequestFile,
    answered: McpAnswered,
    ctx: &VarContext,
    exec: &Arc<Executor>,
    opts: &RunOptions,
    cancel: &CancelHandle,
) -> RequestResult {
    let McpAnswered {
        outgoing,
        answer,
        round_trip,
        saved_call,
        mut hidden,
    } = answered;
    let mut result = RequestResult::new(path, request, Outcome::Errored);
    // The script log items stage in their own hold, as a run's call does in `send_mcp`.
    let mut nesting = Nesting::top(opts);
    let mut _hold_guard = None;
    if nesting.hold.is_none()
        && let Some(log) = exec.session_log()
    {
        let (hold, guard) = SendHold::open(log.clone());
        nesting.hold = Some(hold);
        _hold_guard = Some(guard);
    }
    let hold = nesting.hold.clone();
    hidden.extend_from_slice(outgoing.hidden());
    let mut found = outgoing.warnings().to_vec();
    mask_hidden(&mut found, &hidden);
    result.warnings.extend(found);
    let mut record = Record::default();
    let judge = McpJudge {
        request,
        call: saved_call,
        outgoing: &outgoing,
        answer: &answer,
        round_trip,
        hidden: hidden.clone(),
        ctx,
        exec,
        opts,
        cancel,
        nesting,
    };
    judge_call(judge, &mut result, &mut record).await;
    settle(
        &mut result,
        record,
        request,
        ctx,
        opts,
        hold.as_ref(),
        hidden,
    );
    result.mcp = saved_call.map(|index| {
        let mut summary = mcp_summary(request, index);
        summary.title = result.redact(&summary.title);
        summary.is_error = Some(answer.is_error);
        summary.duration = Some(round_trip);
        summary
    });
    result
}

/// What an MCP item's after-close script works from.
#[derive(Clone, Copy)]
struct McpClose<'a> {
    request: &'a RequestFile,
    ctx: &'a VarContext,
    exec: &'a Arc<Executor>,
    opts: &'a RunOptions,
    cancel: &'a CancelHandle,
}

/// Closes `open`; when it connected, the run was not cancelled and scripts are on, runs
/// after-close and merges it into `row`. True when a cancel stopped the script (row untouched).
async fn finish_mcp(
    mut open: McpSlot,
    killed: bool,
    row: &mut RequestResult,
    with: McpClose<'_>,
) -> bool {
    let McpClose {
        request,
        ctx,
        exec,
        opts,
        cancel,
    } = with;
    let facts = open.facts.take();
    let calls = std::mem::take(&mut open.calls);
    let hidden = std::mem::take(&mut open.hidden);
    open.close(killed).await;
    let Some((info, tools)) = facts.filter(|_| !killed && opts.scripts.is_enabled()) else {
        return false;
    };
    // The script's log items stage in their own hold, as a call's do in `send_mcp`.
    let mut nesting = Nesting::top(opts);
    let mut _hold_guard = None;
    if nesting.hold.is_none()
        && let Some(log) = exec.session_log()
    {
        let (hold, guard) = SendHold::open(log.clone());
        nesting.hold = Some(hold);
        _hold_guard = Some(guard);
    }
    let hold = nesting.hold.clone();
    let view = McpCallView::session(&info, &tools, &calls, hidden);
    let state = Arc::new(HostState::new(
        ctx,
        request,
        Exchange::mcp(view),
        opts.mode,
        Arc::clone(exec),
        opts.guard.clone(),
        cancel.clone(),
        nesting,
    ));
    let mut record = Record::default();
    let phase = ScriptPhase::AfterClose;
    if let PhaseEnd::Cancelled = record.run(&state, phase, &opts.scripts, cancel).await {
        return true;
    }
    let before = row.console.len();
    state.report_refusals(&mut row.script_refusals, &mut row.capability_refusals);
    merge_after_close(row, record);
    state.report_hidden(&mut row.warnings, &row.log_values);
    if let Some(hold) = &hold {
        stage_console(hold, row, &row.console[before..]);
    }
    false
}

/// Joins after-close's output to the item's last row. Session tests only make a row worse: a
/// failed test fails a passed row, and a throw errors a row that had no error.
fn merge_after_close(row: &mut RequestResult, mut record: Record) {
    let thrown = (record.tests.iter().find(|t| t.script_error)).and_then(|t| match &t.verdict {
        Verdict::Fail { detail, .. } => detail.clone(),
        _ => None,
    });
    let failed = (record.tests.iter()).any(|t| matches!(t.verdict, Verdict::Fail { .. }));
    match thrown {
        Some(message)
            if row.error.is_none() && matches!(row.outcome, Outcome::Passed | Outcome::Failed) =>
        {
            row.outcome = Outcome::Errored;
            row.error = Some(RunError::Script {
                phase: ScriptPhase::AfterClose,
                message,
            });
        }
        _ if failed && row.outcome == Outcome::Passed => row.outcome = Outcome::Failed,
        _ => {}
    }
    row.console.extend(record.console());
    row.tests.append(&mut record.tests);
    row.log_values.extend_from_slice(&record.sensitive);
    row.script_sensitive.append(&mut record.sensitive);
}

/// Runs a returned call's after-response and tests phases, both able to read its assertions,
/// and decides the row by them and `is_error`; a cancel during a phase cancels the row instead.
/// With scripts off (no `state`) the tests `request` would run are recorded as skipped.
#[allow(clippy::too_many_arguments)]
async fn mcp_phases(
    result: &mut RequestResult,
    record: &mut Record,
    state: Option<&Arc<HostState>>,
    request: &RequestFile,
    ctx: &VarContext,
    is_error: bool,
    opts: &RunOptions,
    cancel: &CancelHandle,
) {
    if let Some(state) = state {
        // A call's assertions read its answer, not anything a script sets, so they are settled
        // before the after-response script runs.
        let _ = state.assertions.set(result.assertions.clone());
        let phase = ScriptPhase::PostResponse;
        if let PhaseEnd::Cancelled = record.run(state, phase, &opts.scripts, cancel).await {
            return cancelled(result);
        }
        let phase = ScriptPhase::Tests;
        if let PhaseEnd::Cancelled = record.run(state, phase, &opts.scripts, cancel).await {
            return cancelled(result);
        }
    } else {
        record.tests.extend(scripts_off_tests(request, ctx));
    }
    result.outcome = mcp_checks::decide(is_error, &result.assertions, &record.tests);
}

/// How setting up an MCP item's session for a run ended.
enum McpSetup {
    /// The run was cancelled; nothing is open and the row is cancelled.
    Cancelled,
    /// Before-connect skipped the item, hiding these values; every row is skipped.
    Skipped(Vec<String>),
    /// The values the target hides, its send-time warnings, and the live session or the error
    /// each call reports.
    Ready(Vec<String>, Vec<Warning>, Result<McpLive, RunError>),
}

/// Runs an MCP item's before-connect script into `record`, then resolves, consents to and
/// connects its session for a run. What the script read is hidden by the target from then on.
#[allow(clippy::too_many_arguments)]
async fn setup_mcp(
    request: &RequestFile,
    ctx: &VarContext,
    exec: &Arc<Executor>,
    opts: &RunOptions,
    cancel: &CancelHandle,
    root: &Path,
    record: &mut Record,
    nesting: Nesting,
    started: &mut (dyn FnMut(Weak<McpSession>) + Send),
) -> McpSetup {
    // A scripted stdio line is resolved once before its script too, sharing the real resolve's
    // dynamic values, so a refusal can say whether the script changed the line.
    let scripted = opts.scripts.is_enabled()
        && request.mcp_transport() == Some(McpTransport::Stdio)
        && !request.script(ScriptPhase::BeforeConnect).trim().is_empty();
    let seed = scripted.then(|| ctx.dynamic_seed().unwrap_or_else(draw_seed));
    let before = seed
        .and_then(|s| prepare_mcp_seeded(request, ctx, root, Some(s)).ok())
        .and_then(|t| t.launch().cloned());
    // The script runs before anything resolves, so a variable it sets shapes the target.
    let mut read = Vec::new();
    if opts.scripts.is_enabled() {
        let state = Arc::new(HostState::new(
            ctx,
            request,
            Exchange::mcp(McpCallView::connect()),
            opts.mode,
            Arc::clone(exec),
            opts.guard.clone(),
            cancel.clone(),
            nesting,
        ));
        record.state = Some(Arc::clone(&state));
        let phase = ScriptPhase::BeforeConnect;
        let end = record.run(&state, phase, &opts.scripts, cancel).await;
        read = lock_sensitive(&state);
        match end {
            PhaseEnd::Ran => {}
            PhaseEnd::Failed(message) => {
                return McpSetup::Ready(read, Vec::new(), Err(RunError::Script { phase, message }));
            }
            PhaseEnd::Cancelled => return McpSetup::Cancelled,
        }
        // A skip ends the item unconnected and drops any jump it set.
        if opts.mode != ExecutionMode::Standalone {
            let mut control = state.control.lock().unwrap_or_else(PoisonError::into_inner);
            if control.skip {
                control.next = None;
                return McpSetup::Skipped(read);
            }
        }
    }
    // The token is fetched after the script, so credentials it set are used, and before the
    // target resolves, so the target carries and hides it. Boxed as in `start_grpc`.
    if request.mcp_transport() == Some(McpTransport::Http) {
        let fetch = Box::pin(exec.prepare_auth(request, ctx, opts.authorize_options(), cancel));
        if let Err(e) = fetch.await {
            if cancel.is_cancelled() {
                return McpSetup::Cancelled;
            }
            let error = match e {
                OAuth2Error::Resolve(e) => {
                    RunError::Resolve(e.with_hint(|n| ctx.undefined_hint(request, n)))
                }
                e => RunError::OAuth2(e),
            };
            // No target resolves without the token, so its hidden characters are looked for apart.
            let warnings = hidden_of_unsent_file(request, ctx, &read);
            return McpSetup::Ready(read, warnings, Err(error));
        }
    }
    let mut target = match prepare_mcp_seeded(request, ctx, root, seed) {
        Ok(target) => target.cap_call_timeout(exec.run_timeout_cap()),
        Err(e) => return McpSetup::Ready(read, Vec::new(), Err(RunError::Resolve(e))),
    };
    target.add_hidden(&read);
    let hidden = target.hidden_values();
    let warnings = target.warnings();
    if let Some(message) = opts.mcp_guard.as_ref().and_then(|guard| guard(&target)) {
        return McpSetup::Ready(hidden, warnings, Err(RunError::Refused { message }));
    }
    // Without a consent the connect refuses a stdio target before anything spawns.
    let mut options = McpOptions::new();
    let mut consent = (target.launch().is_some())
        .then(|| opts.mcp_consent.as_ref().and_then(|ask| ask(&target)))
        .flatten();
    // A line no consent covers is put to the run's ask; the connect still checks the answer
    // matches the line it spawns.
    if consent.is_none()
        && target.launch().is_some()
        && let Some(ask) = opts.mcp_ask.as_ref()
    {
        // `cancel.run` builds the question before it checks the token, so check first.
        if cancel.is_cancelled() {
            return McpSetup::Cancelled;
        }
        match cancel.run(ask(&target)).await {
            None => return McpSetup::Cancelled,
            Some(answer) => consent = answer,
        }
    }
    if let Some(consent) = consent {
        options = options.consent(consent);
    }
    let connect = cancel.run(Box::pin(exec.connect_mcp(&target, options)));
    let session = match connect.await {
        None => return McpSetup::Cancelled,
        Some(Ok(session)) => Arc::new(session),
        Some(Err(e)) => {
            let error = consent_refusal(&e, seed.is_some(), before.as_ref(), &target);
            return McpSetup::Ready(hidden, warnings, Err(error));
        }
    };
    // A launched child can outlive the run, so the app gets a handle that cannot keep it alive.
    if target.launch().is_some() {
        started(Arc::downgrade(&session));
    }
    if !session.server_info().offers.tools {
        let live = McpLive {
            session,
            tools: Vec::new(),
        };
        return McpSetup::Ready(hidden, warnings, Ok(live));
    }
    let setup = match cancel.run(Box::pin(session.list_tools())).await {
        None => {
            session.kill();
            return McpSetup::Cancelled;
        }
        Some(Ok(tools)) => Ok(McpLive { session, tools }),
        // A stdio child must not wait for the slot to drop before it is wound down.
        Some(Err(e)) => {
            Box::pin(session.close()).await;
            Err(mcp_error(&e))
        }
    };
    McpSetup::Ready(hidden, warnings, setup)
}

/// What one gRPC send works from.
#[derive(Clone, Copy)]
struct GrpcSend<'a> {
    request: &'a RequestFile,
    ctx: &'a VarContext,
    exec: &'a Arc<Executor>,
    opts: &'a RunOptions,
    cancel: &'a CancelHandle,
    protobuf: &'a ProtobufConfig,
}

/// The steps of [`send_grpc`], leaving the outcome, error, call summary and the call's hidden
/// values (in `log_values`) in `result`.
async fn call_grpc(
    result: &mut RequestResult,
    record: &mut Record,
    send: GrpcSend<'_>,
    nesting: Nesting,
) {
    let GrpcSend {
        request,
        ctx,
        exec,
        opts,
        cancel,
        protobuf: _,
    } = send;
    // With scripts on, before-call-start runs before the token fetch and may edit the
    // metadata, stop the row unsent or skip it.
    let state = opts.scripts.is_enabled().then(|| {
        Arc::new(HostState::new(
            ctx,
            request,
            Exchange::grpc(request, ctx),
            opts.mode,
            Arc::clone(exec),
            opts.guard.clone(),
            cancel.clone(),
            nesting,
        ))
    });
    record.state.clone_from(&state);
    if let Some(state) = &state {
        let phase = ScriptPhase::BeforeCallStart;
        match record.run(state, phase, &opts.scripts, cancel).await {
            PhaseEnd::Ran => {}
            PhaseEnd::Failed(message) => {
                result.error = Some(RunError::Script { phase, message });
                return;
            }
            PhaseEnd::Cancelled => return cancelled(result),
        }
        // A skip ends the row unsent and drops any jump it set.
        if opts.mode != ExecutionMode::Standalone {
            let mut control = state.control.lock().unwrap_or_else(PoisonError::into_inner);
            if control.skip {
                control.next = None;
                result.outcome = Outcome::Skipped;
                result.skipped_by = Some(SkipCause::ScriptSkip);
                return;
            }
        }
    }
    let (call_cancel, _call_guard) = cancel.child_until_dropped();
    let hook = state.as_deref();
    // The target's send-time warnings stand on the row however the start ends.
    let mut warned = Vec::new();
    let started = start_grpc(send, call_cancel, hook, &mut warned).await;
    result.warnings.extend(warned);
    let started = match started {
        Ok(started) => started,
        Err(Some(e)) => {
            result.error = Some(e);
            return;
        }
        Err(None) => return cancelled(result),
    };
    let GrpcStarted {
        session,
        chosen,
        method,
        began,
    } = started;
    let error = send_chosen(&session, &chosen, ctx).await;
    // Waiting watches the run's cancel, which also cancels the call through its child handle.
    // The child handle may end the call before the wait sees the cancel, so the run's own
    // flag decides whether this row was cancelled.
    if error.is_none() {
        cancel.run(session.ended()).await;
    }
    let interrupted = cancel.is_cancelled();
    if interrupted {
        session.cancel().await;
    }
    let duration = began.elapsed();
    // The session masked the status message with the call's hidden values when it logged it.
    let status = session.final_status();
    result.grpc = Some(GrpcCallSummary {
        method,
        status: status.as_ref().map(|(code, _)| *code),
        status_name: (status.as_ref()).map(|(code, _)| grpc_status_name(*code).to_owned()),
        message: (status.as_ref())
            .map(|(_, text)| escape_controls(text))
            .unwrap_or_default(),
        sent: session.sent_count(),
        received: session.received_count(),
        duration,
    });
    // The session holds what the authorized call sent, so a token fetched for it is hidden too.
    result.log_values = session.hidden_values();
    session.hidden_warnings(&mut result.warnings);
    if interrupted {
        cancelled(result);
    } else if let Some(e) = error {
        result.error = Some(e);
    } else if let Some(e) = session.exec_failure() {
        result.error = Some(RunError::Exec(e));
    } else if let Some((code, _)) = status {
        // Only a call that ended with a status reaches the later phases and the assertions,
        // which read how it ended; assertions run whether or not scripts are on.
        let (end, cut) = call_end(&session, duration);
        let view = call_view(&end, cut);
        if let Some(state) = &state {
            if let Some(call) = state.grpc() {
                call.finish(end);
            }
            let phase = ScriptPhase::AfterCallEnd;
            if let PhaseEnd::Cancelled = record.run(state, phase, &opts.scripts, cancel).await {
                return cancelled(result);
            }
        }
        result.assertions = evaluate(request, &view, ctx);
        if let Some(state) = &state {
            let _ = state.assertions.set(result.assertions.clone());
            let phase = ScriptPhase::Tests;
            if let PhaseEnd::Cancelled = record.run(state, phase, &opts.scripts, cancel).await {
                return cancelled(result);
            }
        } else {
            // Scripts off: list the tests script as skipped so the row does not read as unchecked.
            record.tests.extend(scripts_off_tests(request, ctx));
        }
        result.outcome = decide(code != 0, &result.assertions, &record.tests);
    } else {
        let message =
            (session.last_error()).unwrap_or_else(|| "the call ended without a status".to_owned());
        result.error = Some(RunError::Grpc {
            message,
            reach: None,
        });
    }
}

/// The call as the session logged it, and whether a received message was evicted or cut.
fn call_end(session: &GrpcSession, duration: Duration) -> (GrpcCallEnd, bool) {
    let batch = session.events_since(0);
    let mut cut = batch.dropped > 0;
    let mut end = GrpcCallEnd {
        sent: Vec::new(),
        received: Vec::new(),
        status: 0,
        message: String::new(),
        metadata: Vec::new(),
        trailers: Vec::new(),
        duration,
    };
    // A message that is not JSON, such as one cut for display, is kept as its text.
    let data = |text: &str| {
        serde_json::from_str(text).unwrap_or_else(|_| serde_json::Value::String(text.to_owned()))
    };
    for event in batch.events {
        match event.kind {
            GrpcEventKind::Sent { .. } => end.sent.push(GrpcMessageAt {
                data: data(&event.data),
                at: event.at,
            }),
            GrpcEventKind::Received => {
                cut |= event.truncated;
                end.received.push(GrpcMessageAt {
                    data: data(&event.data),
                    at: event.at,
                });
            }
            GrpcEventKind::Headers { metadata } => end.metadata = metadata,
            GrpcEventKind::Trailers {
                status,
                message,
                metadata,
            } => {
                end.status = status;
                end.message = message;
                end.trailers = metadata;
            }
            _ => {}
        }
    }
    (end, cut)
}

/// A gRPC call that has started, with what it will send.
struct GrpcStarted {
    session: GrpcSession,
    chosen: Vec<usize>,
    method: String,
    began: Instant,
}

/// Run the gRPC guard, if any, on `target`; a message becomes a refusal.
fn check_grpc_target(opts: &RunOptions, target: &GrpcTarget) -> Result<(), Option<RunError>> {
    match opts.grpc_guard.as_ref().and_then(|guard| guard(target)) {
        Some(message) => Err(Some(RunError::Refused { message })),
        None => Ok(()),
    }
}

/// Makes the token ready, loads the schema, chooses the saved messages and starts the call, so
/// a choice that fails sends nothing. `hook` is the script state before-call-start left, whose
/// edited metadata is sent and whose read values are hidden. `Err(None)` means the run was
/// cancelled first.
async fn start_grpc(
    send: GrpcSend<'_>,
    call_cancel: CancelHandle,
    hook: Option<&HostState>,
    warned: &mut Vec<Warning>,
) -> Result<GrpcStarted, Option<RunError>> {
    let GrpcSend {
        request,
        ctx,
        exec,
        opts,
        cancel,
        protobuf,
    } = send;
    let hinted =
        |e: ResolveError| RunError::Resolve(e.with_hint(|n| ctx.undefined_hint(request, n)));
    let resolve = |e: ResolveError| Some(hinted(e));
    // Both targets come from the hook's edits; an item it could not prepare is prepared again
    // from the file, so that error surfaces.
    let edited = hook
        .and_then(HostState::grpc)
        .and_then(|call| call.edited());
    let read = hook.map(lock_sensitive).unwrap_or_default();
    let connection_target = || match &edited {
        Some(prepared) => prepare_grpc_connection_edited(request, ctx, prepared.clone()),
        None => prepare_grpc_connection(request, ctx),
    };
    let call_target = || match &edited {
        Some(prepared) => prepare_grpc_edited(request, ctx, prepared.clone()),
        None => prepare_grpc(request, ctx),
    };
    // The token is fetched first, so reflection carries it; the connection side names the
    // values to hide even before a token exists.
    // Boxed so the token fetch's state stays off the stack of the call path above it.
    let fetch = Box::pin(exec.prepare_auth(request, ctx, opts.authorize_options(), cancel));
    if let Err(e) = fetch.await {
        if cancel.is_cancelled() {
            return Err(None);
        }
        // No target resolves without the token, so its hidden characters are looked for apart.
        *warned = match &edited {
            Some(prepared) => hidden_of_unsent(prepared.clone(), ctx, &read),
            None => hidden_of_unsent_file(request, ctx, &read),
        };
        return Err(Some(match e {
            OAuth2Error::Resolve(e) => hinted(e),
            e => RunError::OAuth2(e),
        }));
    }
    let mut connection = connection_target().map_err(resolve)?;
    connection.add_hidden(&read);
    *warned = connection.warnings();
    // Judge the connection before any proto loads or reflection reaches the server.
    check_grpc_target(opts, &connection)?;
    let mask = Redactor::new(&connection.hidden_values());
    let schema_failed = |e: crate::GrpcSchemaError| match e {
        crate::GrpcSchemaError::Refused(e) => RunError::Exec(e),
        e => RunError::Grpc {
            message: mask.redact(&e.to_string()),
            reach: (e.reach_failure().cloned()).map(|r| r.masked(|text| mask.redact(text))),
        },
    };
    let source =
        SchemaSource::for_item_with(request, protobuf, ctx).map_err(|e| Some(schema_failed(e)))?;
    let schema = match cancel.run(exec.grpc_schema(&connection, source)).await {
        None => return Err(None),
        Some(schema) => schema.map_err(|e| Some(schema_failed(e)))?,
    };
    // The method's shape comes from the schema, which the server honours.
    let mut target = call_target().map_err(resolve)?;
    target.add_hidden(&read);
    *warned = target.warnings();
    let method = request.grpc_method();
    let Some(kind) = schema.method_type(&method) else {
        let message = GrpcError::UnknownMethod { method }.to_string();
        return Err(Some(RunError::Grpc {
            message,
            reach: None,
        }));
    };
    if let Some(call) = hook.and_then(HostState::grpc) {
        call.set_method_type(kind);
    }
    let chosen = default_grpc_messages(request, kind);
    if chosen.is_empty() {
        return Err(Some(RunError::Grpc {
            message: "this request has no messages to send (blank saved messages are skipped)"
                .to_owned(),
            reach: None,
        }));
    }
    // The call target is judged again: its metadata may differ from the connection's.
    check_grpc_target(opts, &target)?;
    let hidden = target.hidden_values();
    // The lower of the run-wide timeout and the stream time limit bounds the whole call.
    let stream_limit = (opts.stream.as_ref()).and_then(|s| s.limits.max_duration);
    let deadline = match (exec.run_timeout_cap(), stream_limit) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    };
    let options = GrpcOptions::new(schema)
        .deadline(deadline)
        .authorize(opts.authorize_options().clone())
        .cancel_handle(call_cancel);
    let began = Instant::now();
    let session = match exec.call_grpc(&target, options).await {
        Ok(session) => session,
        Err(_) if cancel.is_cancelled() => return Err(None),
        Err(e) => return Err(Some(grpc_error(e, &Redactor::new(&hidden)))),
    };
    Ok(GrpcStarted {
        session,
        chosen,
        method,
        began,
    })
}

/// Sends each chosen saved message in order, then half-closes. A send the server's end refused
/// is no error, as the status decides; any other failure cancels the call and is returned.
async fn send_chosen(
    session: &GrpcSession,
    chosen: &[usize],
    ctx: &VarContext,
) -> Option<RunError> {
    for &index in chosen {
        match session.send_saved(index, ctx).await {
            Ok(_) => {}
            Err(GrpcError::Ended | GrpcError::HalfClosed) => break,
            Err(e) => {
                session.cancel().await;
                // The session masked any text it hands back, so nothing more is hidden here.
                return Some(grpc_error(e, &Redactor::none()));
            }
        }
    }
    session.half_close().await;
    None
}

/// Whether the item has its own non-blank per-message hook, which a run does not run.
fn message_hooks_set(request: &RequestFile) -> bool {
    let Some(yaml_serde::Value::Sequence(items)) = request.document().get(&["runtime", "scripts"])
    else {
        return false;
    };
    items.iter().any(|item| {
        let kind = item.get("type").and_then(yaml_serde::Value::as_str);
        let code = item.get("code").and_then(yaml_serde::Value::as_str);
        matches!(
            kind,
            Some("grpc:before-message-send" | "grpc:after-message-receive")
        ) && code.is_some_and(|c| !c.trim().is_empty())
    })
}

/// A call or send failure as a run error; a resolve failure keeps its hint.
fn grpc_error(e: GrpcError, mask: &Redactor) -> RunError {
    match e {
        GrpcError::Resolve(e) => RunError::Resolve(e),
        GrpcError::OAuth2(e) => RunError::OAuth2(e),
        e => RunError::Grpc {
            message: mask.redact(&e.to_string()),
            reach: None,
        },
    }
}

/// `text` with each control character written as its Rust escape, so a server's status
/// message cannot move a terminal's cursor or colour its output.
fn escape_controls(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_control() {
                c.escape_default().to_string()
            } else {
                c.to_string()
            }
        })
        .collect()
}

/// Resolve, send and evaluate one request; a resolve failure, an oauth2 token failure, a guard
/// refusal or a send failure makes it `Errored`, except a cancel, which makes it `Cancelled`.
/// With scripts on, the pre-request phase runs before the token fetch and interpolation, and
/// the post-response and tests phases around the assertions; with scripts off, each non-empty
/// tests script is recorded as skipped once a response arrives.
pub async fn send_one(
    path: ItemPath,
    request: &RequestFile,
    ctx: &VarContext,
    exec: &Arc<Executor>,
    opts: &RunOptions,
    cancel: &CancelHandle,
) -> RequestResult {
    send_at(path, request, ctx, exec, opts, cancel, Nesting::top(opts)).await
}

/// The deepest `bru.runRequest` nesting below a top-level send.
pub(crate) const MAX_NESTING: usize = 16;

/// What a send's scripts need to run another request through the same exchange.
#[derive(Clone)]
pub(crate) struct Nesting {
    depth: usize,
    opts: Arc<RunOptions>,
    levels: Arc<[tokio::sync::Mutex<()>]>,
    /// The deadline of the calling phase, which this send's phases may not outlive.
    deadline: Option<Instant>,
    /// The top-level send's hold, staging every log item of the send and its nested sends.
    hold: Option<SendHold>,
}

impl Nesting {
    /// The handle of a top-level send: depth 0, the send's options minus the run-only fields.
    pub(crate) fn top(opts: &RunOptions) -> Nesting {
        let hold = opts.hold.clone();
        let opts = RunOptions {
            bail: false,
            guard: opts.guard.clone(),
            grpc_guard: None,
            mcp_guard: None,
            scripts: opts.scripts.clone(),
            mode: opts.mode,
            authorize: opts.authorize.clone(),
            delay: Duration::ZERO,
            iterations: None,
            iteration_count: None,
            stream: None,
            ended: None,
            body_files: None,
            retry: Retry::default(),
            on_retry: None,
            fail_on_status: None,
            contract: None,
            parallel: opts.parallel,
            load: opts.load,
            hold: None,
            mcp_consent: None,
            mcp_ask: None,
        };
        Nesting {
            depth: 0,
            opts: Arc::new(opts),
            levels: (0..=MAX_NESTING)
                .map(|_| tokio::sync::Mutex::new(()))
                .collect(),
            deadline: None,
            hold,
        }
    }

    /// The deadline this send's phases inherit from the phase that nested it, if any.
    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    /// Whether the send belongs to a parallel run.
    pub(crate) fn parallel(&self) -> bool {
        self.opts.parallel
    }

    /// Whether the send belongs to a load run.
    pub(crate) fn load(&self) -> bool {
        self.opts.load
    }

    /// The hold this send's log items are staged in, when a log is attached.
    pub(crate) fn hold(&self) -> Option<&SendHold> {
        self.hold.as_ref()
    }
}

/// Runs the request at `rel` from a script of the send `state` belongs to, one level deeper,
/// on that send's context, executor and cancel handle, with no phase outliving `deadline`.
/// `Err` is the `{message}` text.
pub(crate) async fn run_nested(
    state: &HostState,
    rel: &str,
    deadline: Option<Instant>,
) -> Result<RequestResult, String> {
    let nesting = &state.nesting;
    let depth = nesting.depth + 1;
    if depth > MAX_NESTING {
        return Err(format!(
            "bru.runRequest: maximum nesting depth ({MAX_NESTING}) exceeded"
        ));
    }
    let (path, request) = nested_target(state.ctx.root(), rel)?;
    // Calls made from one level queue on the next level's lock, so one runtime per level lives.
    let _level = nesting.levels[depth].lock().await;
    let child = Nesting {
        depth,
        deadline,
        ..nesting.clone()
    };
    let opts = Arc::clone(&child.opts);
    // A caller phase that ends drops this future, and the guard then stops the nested run.
    let (cancel, _stop) = state.cancel.child_until_dropped();
    let send = send_at(
        path,
        &request,
        &state.ctx,
        &state.exec,
        &opts,
        &cancel,
        child,
    );
    Ok(Box::pin(send).await)
}

/// The item path and file of the request a script names: `.yml` is added unless present, and
/// any path that is not a loadable request under `root` is refused as written.
fn nested_target(root: &Path, rel: &str) -> Result<(ItemPath, RequestFile), String> {
    let invalid = || format!("bru.runRequest: invalid request path - {rel}");
    let file = if rel.ends_with(".yml") {
        rel.to_owned()
    } else {
        format!("{rel}.yml")
    };
    ItemPath::new(&file).ok_or_else(invalid)?;
    // Both sides are canonicalised so a symlink cannot leave the root; the item path is then
    // taken from the canonical file, which a missing file never reaches.
    let (Ok(canonical_root), Ok(canonical)) =
        (root.canonicalize(), root.join(&file).canonicalize())
    else {
        return Err(invalid());
    };
    let inner = canonical
        .strip_prefix(&canonical_root)
        .map_err(|_| invalid())?;
    let segments: Option<Vec<&str>> = inner.components().map(|c| c.as_os_str().to_str()).collect();
    let path = segments
        .and_then(|s| ItemPath::new(&s.join("/")))
        .ok_or_else(invalid)?;
    let request = RequestFile::load(&canonical).map_err(|_| invalid())?;
    Ok((path, request))
}

/// [`send_one`] at the nesting level `nesting` describes.
async fn send_at(
    path: ItemPath,
    request: &RequestFile,
    ctx: &VarContext,
    exec: &Arc<Executor>,
    opts: &RunOptions,
    cancel: &CancelHandle,
    mut nesting: Nesting,
) -> RequestResult {
    // A top-level send opens the hold its nested sends share; the guard publishes it when this
    // frame ends, so a dropped send still publishes what it staged.
    let mut _guard = None;
    if nesting.depth == 0
        && nesting.hold.is_none()
        && let Some(log) = exec.session_log()
    {
        let (hold, guard) = SendHold::open(log.clone());
        nesting.hold = Some(hold);
        _guard = Some(guard);
    }
    let hold = nesting.hold.clone();
    let mut result = RequestResult::new(path, request, Outcome::Errored);
    // The record collects every phase's entries, so whichever step ends the send, they are kept.
    let mut record = Record::default();
    // Boxed, so the senders that hold this future by value do not carry the whole exchange.
    Box::pin(exchange(
        &mut result,
        &mut record,
        request,
        ctx,
        exec,
        opts,
        cancel,
        nesting,
    ))
    .await;
    settle(
        &mut result,
        record,
        request,
        ctx,
        opts,
        hold.as_ref(),
        Vec::new(),
    );
    result
}

/// What every send does once its phases are over: a late parallel refusal errors it, and the
/// scripts' entries, console lines, runner control and read values reach `result`. The result
/// hides the request's secret candidates plus `extra`; the console lines are staged on `hold`.
fn settle(
    result: &mut RequestResult,
    mut record: Record,
    request: &RequestFile,
    ctx: &VarContext,
    opts: &RunOptions,
    hold: Option<&SendHold>,
    extra: Vec<String>,
) {
    // A shared-state call a parallel run refused after the request was sent errors it now, so
    // a script that caught the refusal cannot pass it off; expressions are checked here too.
    let late = record.parallel_refused.take().or_else(|| {
        let state = record.state.as_ref()?;
        Some((ScriptPhase::Tests, state.take_parallel_refusal()?))
    });
    if let Some((phase, message)) = late
        && result.outcome != Outcome::Cancelled
    {
        result.outcome = Outcome::Errored;
        result.error = Some(RunError::Script { phase, message });
    }
    let scripts_host = record.state.clone();
    // Expressions read after the last phase, so the shared scope is tainted once more here.
    if let Some(state) = &record.state {
        ctx.runtime_vars().taint(&lock_sensitive(state));
        let refused = state.refused.lock().unwrap_or_else(PoisonError::into_inner);
        result.script_refusals = refused.clone();
        let capability = (state.capability_refused.lock()).unwrap_or_else(PoisonError::into_inner);
        result.capability_refusals = capability.clone();
        // The visualization belongs to the send in every mode, unlike runner control below.
        let visualization = (state.visualization.lock()).unwrap_or_else(PoisonError::into_inner);
        result.visualization = visualization.clone();
        // The scripts' cookies join the response they were set around; with no response
        // the result keeps them itself.
        let mut cookies = state.cookies.lock().unwrap_or_else(PoisonError::into_inner);
        let rows = std::mem::take(&mut *cookies);
        match result.response.take() {
            Some(r) => result.response = Some(r.with_script_cookies(rows)),
            None => result.script_cookies = rows,
        }
    }
    // Runner control means something only inside a run; a single send drops it and names
    // each control a script used, once, so the author is not left expecting a skip.
    if let Some(state) = record.state.take() {
        let control = state.control.lock().unwrap_or_else(PoisonError::into_inner);
        if opts.mode == ExecutionMode::Standalone {
            let used = [
                (control.skip, "skipRequest"),
                (control.stop, "stopExecution"),
                (control.next.is_some(), "setNextRequest"),
            ];
            let ignored = used.into_iter().filter(|(used, _)| *used);
            result
                .warnings
                .extend(ignored.map(|(_, name)| Warning::RunControlIgnored(name)));
        } else {
            result.control = control.clone();
        }
    }
    result.console = record.console();
    result.tests = record.tests;
    result.script_sensitive = record.sensitive;
    // The result keeps what the session log hides, so a shell printing script text redacts
    // it as the console dock does. The candidates are read after the taint above.
    result.log_values = log_values(request, ctx);
    result.log_values.extend(extra);
    result.log_values.extend(record.substituted);
    let derived = result.derived_credentials().to_vec();
    result.log_values.extend(derived);
    result
        .log_values
        .extend_from_slice(&result.script_sensitive);
    // Again after the send: its scripts and reply may have replaced what it started with.
    if !opts.load {
        list_credentials(&mut result.auth_values, secrets_now(request, ctx));
    }
    // What the scripts' own requests held joins the row last, masked by all the row hides.
    if let Some(state) = &scripts_host {
        state.report_hidden(&mut result.warnings, &result.log_values);
    }
    // Console lines are collected at the send's end, so they all carry one time. The values
    // scripts read join the hold before its guard drops, so every staged item loses them too.
    if let Some(hold) = hold {
        stage_console(hold, result, &result.console);
    }
}

/// Stages `lines` of `result` on `hold`, all at one time and masked by what `result` hides,
/// and teaches the hold the values its scripts read.
fn stage_console(hold: &SendHold, result: &RequestResult, lines: &[ConsoleEntry]) {
    let at = SystemTime::now();
    let r = Redactor::new(&result.log_values);
    for line in lines {
        let line = ConsoleLine::capture(
            at,
            &result.name,
            Some(line.phase),
            line.level,
            &line.text,
            &r,
        );
        hold.stage(Logged::Console(Arc::new(line)));
    }
    hold.learn(result.script_sensitive_values());
}

/// The steps of [`send_one`], leaving the outcome, error, response and assertions in `result`.
#[allow(clippy::too_many_arguments)]
async fn exchange(
    result: &mut RequestResult,
    record: &mut Record,
    request: &RequestFile,
    ctx: &VarContext,
    exec: &Arc<Executor>,
    opts: &RunOptions,
    cancel: &CancelHandle,
    nesting: Nesting,
) {
    // Before a script or a token refresh replaces any. Nothing keeps a load send's result.
    if !opts.load {
        list_credentials(&mut result.auth_values, secrets_now(request, ctx));
    }
    let prepared = match prepare(request, ctx) {
        Ok(prepared) => prepared,
        Err(e) => {
            result.error = Some(RunError::Resolve(e));
            return;
        }
    };
    // An unanswered prompt stops the request before any script state is built or script runs.
    let labels = missing_labels(request, ctx);
    if !labels.is_empty() {
        result.error = Some(RunError::Resolve(ResolveError::PromptRequired { labels }));
        return;
    }
    let written_host = prepared.written_host();
    // The script host takes `nesting`, so the hold and source are read first.
    let hold = nesting.hold().cloned();
    let source = if nesting.depth > 0 {
        SendSource::Script
    } else if opts.mode == ExecutionMode::Standalone {
        SendSource::Request
    } else {
        SendSource::Runner
    };
    // The pre-request phase edits the prepared templates, which are then interpolated as edited.
    let state = opts.scripts.is_enabled().then(|| {
        Arc::new(HostState::new(
            ctx,
            request,
            Exchange::http(prepared.clone()),
            opts.mode,
            Arc::clone(exec),
            opts.guard.clone(),
            cancel.clone(),
            nesting,
        ))
    });
    record.state.clone_from(&state);
    let prepared = match &state {
        None => prepared,
        Some(state) => {
            match record
                .run(state, ScriptPhase::PreRequest, &opts.scripts, cancel)
                .await
            {
                PhaseEnd::Ran => {}
                PhaseEnd::Failed(message) => {
                    let phase = ScriptPhase::PreRequest;
                    result.error = Some(RunError::Script { phase, message });
                    return;
                }
                PhaseEnd::Cancelled => return cancelled(result),
            }
            match state.http() {
                Some(http) => (http.prepared.lock())
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone(),
                None => prepared,
            }
        }
    };
    // A pre-request skip ends the request before the token fetch and drops any jump it set.
    if let Some(state) = &state
        && opts.mode != ExecutionMode::Standalone
    {
        let mut control = state.control.lock().unwrap_or_else(PoisonError::into_inner);
        if control.skip {
            control.next = None;
            result.outcome = Outcome::Skipped;
            result.skipped_by = Some(SkipCause::ScriptSkip);
            return;
        }
    }
    // The token is fetched here, so its settings see whatever the pre-request phase set.
    // A token fetch joins this send's hold, so its entry publishes with the send's.
    let token_tag = SendTag {
        hold: hold.clone(),
        ..SendTag::default()
    };
    match exec
        .prepare_auth_as(request, ctx, &opts.authorize, cancel, &token_tag)
        .await
    {
        Ok(()) => {}
        Err(OAuth2Error::Cancelled) => return cancelled(result),
        Err(OAuth2Error::Exec(e @ ExecError::NetworkDeclined)) => return declined(result, &e),
        Err(e) => {
            // The token step resolves the request's oauth2 fields itself, so its undefined
            // variables get their hint here, where the request and context are at hand.
            let e = match e {
                OAuth2Error::Resolve(inner) => {
                    OAuth2Error::Resolve(inner.with_hint(|name| ctx.undefined_hint(request, name)))
                }
                other => other,
            };
            // The request never resolves here, so its hidden characters are looked for apart.
            let read = state.as_deref().map(lock_sensitive).unwrap_or_default();
            result.warnings = hidden_of_unsent(prepared, ctx, &read);
            result.error = Some(RunError::OAuth2(e));
            return;
        }
    }
    // Taken from this resolve, since a later one may see other variables or no data row.
    let lists_auth = !opts.load && lists_credentials(prepared.auth_mode());
    let mut resolved = match resolve_prepared(prepared, ctx) {
        Ok(resolved) => resolved,
        Err(e) => {
            result.error = Some(RunError::Resolve(e));
            return;
        }
    };
    if lists_auth {
        let used = resolved.auth_secrets().iter().cloned();
        list_credentials(&mut result.auth_values, used);
    }
    // Read the written path's fit before the send, since a post-response capture may rewrite
    // its variables.
    let path_fit = (opts.contract.is_some() && request.kind() == RequestKind::Http)
        .then(|| written_path_fit(request, ctx));
    // What the scripts read joins the request's secrets before the guard and the executor judge it.
    // Later phases read a GraphQL object body as it was sent.
    if let Some(state) = &state {
        let read = lock_sensitive(state);
        resolved.add_ordinary(request, ctx, &read);
        resolved.add_sensitive_values(&read, &written_host);
        if let Some(http) = state.http() {
            (http.prepared.lock())
                .unwrap_or_else(PoisonError::into_inner)
                .settle_graphql_body(resolved.body());
        }
    }
    // What was substituted, OS environment values included, hides in the result as in the entry.
    record.substituted = resolved.sensitive_values().to_vec();
    result.warnings = resolved.warnings().to_vec();
    if state.is_some() {
        result.warnings.retain(|w| *w != Warning::ScriptsNotRun);
    }
    if let Some(message) = opts.guard.as_ref().and_then(|guard| guard(&resolved)) {
        result.error = Some(RunError::Refused { message });
        return;
    }
    // The entry hides the request's secret candidates and what the scripts read so far.
    let mut extra = Vec::new();
    if exec.session_log().is_some() {
        extra = log_values(request, ctx);
        if let Some(state) = &state {
            extra.extend(lock_sensitive(state));
        }
    }
    result.url_mask = resolved.url_mask().clone();
    let tag = SendTag {
        source,
        extra,
        hold,
        stream: opts.stream.clone(),
        ..SendTag::default()
    };
    // PAC fallbacks join the warnings before the result is judged, so a failed send keeps them.
    let done = send_with_retries(
        exec,
        &resolved,
        cancel,
        &tag,
        opts.retry,
        opts.on_retry.as_ref(),
    )
    .await;
    result.attempts = done.attempts;
    result
        .warnings
        .extend(done.pac.into_iter().map(Warning::ProxyAutoConfig));
    result.timeline = done.failed.timeline;
    result.unanswered = done.failed.unanswered;
    result.failed_derived = done.failed.derived;
    if let Ok(response) = &done.sent {
        result.warnings.extend(response.warnings().iter().cloned());
    }
    // A cancel in the pause before a retry keeps the attempt before it: its response, or its
    // failure in `last_attempt_error`. Nothing after the response runs.
    if done.cancelled {
        result.outcome = Outcome::Cancelled;
        result.error = Some(RunError::Exec(ExecError::Cancelled));
        match done.sent {
            Ok(response) => result.response = Some(response),
            Err(e) => result.last_attempt_error = Some(RunError::Exec(e)),
        }
        return;
    }
    let response = match done.sent {
        Ok(response) => {
            // The body read is over; post-response work starts after this marker.
            if let Some(ended) = &opts.ended {
                ended();
            }
            response
        }
        Err(e @ ExecError::NetworkDeclined) => return declined(result, &e),
        Err(e) => {
            if matches!(e, ExecError::Cancelled) {
                result.outcome = Outcome::Cancelled;
            }
            result.error_for_script =
                Some(e.script_text(&resolved, done.failed.redirected_to.as_deref()));
            result.error = Some(RunError::Exec(e));
            return;
        }
    };
    // Capture before asserting so assertions see the new values through the context. With
    // scripts on, expressions read `res`, so the response is set first.
    let scripted = state.as_ref().map(|state| {
        if let Some(http) = state.http() {
            let _ = http.response.set(response.clone());
        }
        Expressions::new(state, &opts.scripts)
    });
    result.post_response_vars =
        apply_post_response_vars_with(request, &response, ctx, scripted.as_ref());
    // Kept in the result before the later phases, so a cancel there still reports it.
    result.response = Some(response);
    // Checked here, on the final reply as received: before any script can edit the body.
    if let (Some(contract), Some(response), Some(fit)) =
        (&opts.contract, &result.response, path_fit)
    {
        result.contract = Some(contract.check(
            &result.path,
            request.url(),
            resolved.url(),
            fit,
            request.method(),
            response,
        ));
    }
    match &state {
        Some(state) => {
            let phase = ScriptPhase::PostResponse;
            if let PhaseEnd::Cancelled = record.run(state, phase, &opts.scripts, cancel).await {
                return cancelled(result);
            }
        }
        None => {
            record.tests = scripts_off_tests(request, ctx);
        }
    }
    // Assertions read the body a post-response script set; the result keeps the original.
    let effective = state.as_ref().and_then(|s| s.edited_response());
    result.body_edited = effective.is_some();
    if let Some(response) = effective.as_ref().or(result.response.as_ref()) {
        result.assertions = match &scripted {
            Some(scripted) => evaluate_scripted(request, response, ctx, scripted),
            None => evaluate(request, response, ctx),
        };
        // A later phase without scripts records nothing, so the secrets in scope are kept here.
        if let Some(state) = &state {
            record.sensitive = lock_sensitive(state);
        }
    }
    if let Some(state) = &state {
        let _ = state.assertions.set(result.assertions.clone());
    }
    if let Some(state) = &state
        && let PhaseEnd::Cancelled = record
            .run(state, ScriptPhase::Tests, &opts.scripts, cancel)
            .await
    {
        return cancelled(result);
    }
    let failed = result
        .assertions
        .iter()
        .any(|a| matches!(a.verdict(), Verdict::Fail { .. }))
        || record
            .tests
            .iter()
            .any(|t| matches!(t.verdict, Verdict::Fail { .. }));
    // Only the final reply is judged, so a retried 503 that ended in 200 is not a failure.
    if let (Some(rule), Some(response)) = (opts.fail_on_status, &result.response)
        && rule.matches(response.status())
    {
        result.status_failure = Some(response.status());
        result.status_rule = Some(rule);
    }
    result.outcome = if failed || result.status_failure.is_some() || result.contract_failed() {
        Outcome::Failed
    } else {
        Outcome::Passed
    };
    // A subscription that ended in error errors the request, after its transcript was judged.
    if is_subscription(&resolved)
        && let Some(StreamEnd::Error(message)) =
            result.response.as_ref().and_then(Response::stream_end)
    {
        result.error = Some(RunError::Subscription {
            message: message.clone(),
        });
        result.outcome = Outcome::Errored;
    }
}

/// Why [`recheck_assertions`] would not re-evaluate a result's assertions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum RecheckRefused {
    /// The result has no response to check against.
    #[error("There is no response to check against.")]
    NoResponse,
    /// A post-response script changed the body, so the kept body is not what the assertions read.
    #[error(
        "A post-response script changed the body, so the shown response is not what the assertions read. Send again to check."
    )]
    BodyEdited,
    /// The saved response had secrets removed, so it is not what the server sent.
    #[error(
        "The saved response had secrets removed, so it cannot be checked. Send again to check."
    )]
    ResponseScrubbed,
    /// The response was saved before re-check marks were kept, so it may hide either of the above.
    #[error("This response was saved by an older version. Send again to re-check this response.")]
    SavedUnmarked,
}

/// Re-evaluates `request`'s enabled assertions against the response `result` kept, without
/// sending anything.
pub fn recheck_assertions(
    request: &RequestFile,
    result: &RequestResult,
    ctx: &VarContext,
) -> Result<Vec<AssertionOutcome>, RecheckRefused> {
    if let Some(why) = result.recheck_refusal() {
        return Err(why);
    }
    let response = result.response.as_ref().ok_or(RecheckRefused::NoResponse)?;
    // The send's script host is gone, so left sides that need JavaScript are skipped, and
    // script tests keep the verdicts the send gave them.
    if result.body_dropped {
        // With no body kept, it reads as truncated, so body checks skip rather than fail.
        let cut = response.clone().with_truncated(response.size());
        return Ok(evaluate(request, &cut, ctx));
    }
    Ok(evaluate(request, response, ctx))
}

/// Marks `result` cancelled because the person declined a network change, which ends the run.
/// The error keeps the reason, so reports say why nothing was sent.
fn declined(result: &mut RequestResult, e: &ExecError) {
    result.outcome = Outcome::Cancelled;
    result.error = Some(RunError::Exec(e.clone()));
    result.network_declined = true;
}

/// The sensitive values the scripts and expressions of a send have read so far.
fn lock_sensitive(state: &HostState) -> Vec<String> {
    let sensitive = state.sensitive.lock();
    sensitive.unwrap_or_else(PoisonError::into_inner).clone()
}

/// Marks a send cancelled by a script phase, as a cancelled send is marked.
fn cancelled(result: &mut RequestResult) {
    result.outcome = Outcome::Cancelled;
    result.error = Some(RunError::Exec(ExecError::Cancelled));
}

/// Counts each outcome, every skipped assertion, script test and contract check across
/// `results`.
fn summarize(results: &[Arc<RequestResult>]) -> Summary {
    Summary::of(results.iter().map(Arc::as_ref))
}

impl Summary {
    /// Counts each outcome, every skipped assertion, script test and contract check across
    /// `results`, as a run counts its own; a front end that merges runs recounts with it.
    pub fn of<'a>(results: impl IntoIterator<Item = &'a RequestResult>) -> Summary {
        let mut summary = Summary::default();
        for result in results {
            summary.requests += 1;
            summary.count(result);
        }
        summary
    }

    fn count(&mut self, result: &RequestResult) {
        match result.outcome {
            Outcome::Passed => {
                self.passed += 1;
                self.unverified += usize::from(result.is_unverified());
                self.no_tests += usize::from(result.has_no_checks());
            }
            Outcome::Failed => self.failed += 1,
            Outcome::Errored => self.errored += 1,
            Outcome::Skipped => self.skipped += 1,
            Outcome::Cancelled => self.cancelled += 1,
        }
        self.skipped_assertions += result
            .assertions
            .iter()
            .filter(|a| matches!(a.verdict(), Verdict::Skipped { .. }))
            .count();
        for test in result.tests.iter().filter(|t| !t.script_error) {
            match test.verdict {
                Verdict::Pass => self.passed_tests += 1,
                Verdict::Fail { .. } => self.failed_tests += 1,
                Verdict::Skipped { .. } => self.skipped_tests += 1,
            }
        }
        for check in result.contract.iter().flat_map(|c| &c.checks) {
            match check.verdict {
                ContractVerdict::Pass => self.contract_passed += 1,
                ContractVerdict::Fail => self.contract_failed += 1,
                ContractVerdict::Skipped { .. } => self.contract_skipped += 1,
            }
        }
    }
}

impl RequestResult {
    /// Why [`recheck_assertions`] would refuse this result; `None` when it would re-check it.
    pub fn recheck_refusal(&self) -> Option<RecheckRefused> {
        if self.response.is_none() {
            Some(RecheckRefused::NoResponse)
        } else if self.saved_unmarked {
            Some(RecheckRefused::SavedUnmarked)
        } else if self.body_edited {
            Some(RecheckRefused::BodyEdited)
        } else if self.response_scrubbed {
            Some(RecheckRefused::ResponseScrubbed)
        } else {
            None
        }
    }

    /// The sentence naming the reply status that failed the request, when `fail_on_status` did.
    pub fn status_failure_reason(&self) -> Option<String> {
        let code = self.status_failure?;
        let rule = self.status_rule.map_or("error", StatusRule::as_str);
        Some(format!(
            "status {code} is in the fail-on-status range ({rule})"
        ))
    }

    /// Whether the request reached a verdict: it passed, failed or errored. One never sent or
    /// cancelled did not, so a re-run leaves the earlier result in its place.
    pub fn is_settled(&self) -> bool {
        !matches!(self.outcome, Outcome::Skipped | Outcome::Cancelled)
    }

    /// Whether a contract check failed.
    pub fn contract_failed(&self) -> bool {
        self.contract_checks()
            .any(|v| matches!(v, ContractVerdict::Fail))
    }

    // The verdict of each contract check; none when the request was not checked.
    fn contract_checks(&self) -> impl Iterator<Item = &ContractVerdict> {
        self.contract
            .iter()
            .flat_map(|c| c.checks.iter().map(|check| &check.verdict))
    }

    /// How many times the request was sent: one unless retries were on and the send was retried.
    pub fn attempts(&self) -> u32 {
        self.attempts
    }

    /// Whether the request failed in a way worth re-running: it errored, an assertion, a
    /// contract check or a script test failed (script-error entries are not tests, but they
    /// fail the request, so its outcome is `Failed`). A pass with only skipped checks is not a
    /// failure, and a request that was never sent or was cancelled is not one either.
    pub fn is_failure(&self) -> bool {
        matches!(self.outcome, Outcome::Errored | Outcome::Failed)
            || self
                .assertions
                .iter()
                .any(|a| matches!(a.verdict(), Verdict::Fail { .. }))
            || self
                .tests
                .iter()
                .any(|t| !t.script_error && matches!(t.verdict, Verdict::Fail { .. }))
            || self.contract_failed()
    }

    /// Whether no check reached a verdict: no assertion, script test or contract check has a
    /// `Pass` or `Fail` verdict (none at all, or every one `Skipped`); script-error entries are
    /// not tests.
    pub fn is_untested(&self) -> bool {
        let decided = |v: &Verdict| matches!(v, Verdict::Pass | Verdict::Fail { .. });
        !self.assertions.iter().any(|a| decided(a.verdict()))
            && !self
                .tests
                .iter()
                .any(|t| !t.script_error && decided(&t.verdict))
            && !self
                .contract_checks()
                .any(|v| matches!(v, ContractVerdict::Pass | ContractVerdict::Fail))
    }

    /// Whether the request passed only because every check was skipped: at least one assertion,
    /// script test or contract check exists, none reached a verdict. A passed request with no
    /// checks at all is not unverified.
    pub fn is_unverified(&self) -> bool {
        let has_checks = !self.assertions.is_empty()
            || self.tests.iter().any(|t| !t.script_error)
            || self.contract_checks().next().is_some();
        self.outcome == Outcome::Passed && has_checks && self.is_untested()
    }

    /// Whether the request passed with no check at all: no assertion, no script test
    /// (script-error entries are not tests) and no contract check. Disjoint from
    /// [`Self::is_unverified`].
    pub fn has_no_checks(&self) -> bool {
        self.outcome == Outcome::Passed
            && self.assertions.is_empty()
            && self.tests.iter().all(|t| t.script_error)
            && self.contract_checks().next().is_none()
    }

    /// A result rebuilt from kept parts: no error and no warnings.
    pub fn from_parts(
        path: ItemPath,
        name: impl Into<String>,
        outcome: Outcome,
        response: Option<Response>,
        assertions: Vec<AssertionOutcome>,
    ) -> RequestResult {
        RequestResult {
            path,
            name: name.into(),
            outcome,
            error: None,
            warnings: Vec::new(),
            response,
            timeline: Vec::new(),
            unanswered: None,
            failed_derived: Vec::new(),
            error_for_script: None,
            post_response_vars: Vec::new(),
            assertions,
            tests: Vec::new(),
            console: Vec::new(),
            script_sensitive: Vec::new(),
            log_values: Vec::new(),
            auth_values: Vec::new(),
            url_mask: UrlMask::default(),
            script_refusals: Vec::new(),
            capability_refusals: Vec::new(),
            script_cookies: Vec::new(),
            iteration: None,
            status_failure: None,
            status_rule: None,
            contract: None,
            attempts: 1,
            last_attempt_error: None,
            control: RunnerControl::default(),
            network_declined: false,
            body_edited: false,
            response_scrubbed: false,
            body_dropped: false,
            saved_unmarked: false,
            secrets_known: false,
            visualization: None,
            grpc: None,
            mcp: None,
            skipped_by: None,
        }
    }

    /// The result with `values` as the values its send hid, for redaction tests.
    #[cfg(test)]
    pub(crate) fn hiding(mut self, values: &[&str]) -> RequestResult {
        self.log_values = values.iter().map(|v| (*v).to_owned()).collect();
        self.secrets_known = true;
        self
    }

    /// A stream's send at its final response's headers: the hops before it, hidden as the
    /// finished result will hide them, which adds only what the later phases read.
    fn in_flight(
        path: ItemPath,
        request: &RequestFile,
        ctx: &VarContext,
        timeline: Vec<Hop>,
        hidden: HiddenValues,
    ) -> RequestResult {
        let mut sent = RequestResult::new(path, request, Outcome::Errored);
        sent.timeline = timeline;
        sent.log_values = log_values(request, ctx);
        sent.log_values.extend(hidden.0);
        sent.url_mask = hidden.1;
        sent
    }

    /// A result for `request` that has sent nothing, ending as `outcome`.
    fn new(path: ItemPath, request: &RequestFile, outcome: Outcome) -> RequestResult {
        RequestResult {
            path,
            name: request.name().to_owned(),
            outcome,
            error: None,
            warnings: Vec::new(),
            response: None,
            timeline: Vec::new(),
            unanswered: None,
            failed_derived: Vec::new(),
            error_for_script: None,
            post_response_vars: Vec::new(),
            assertions: Vec::new(),
            tests: Vec::new(),
            console: Vec::new(),
            script_sensitive: Vec::new(),
            log_values: Vec::new(),
            auth_values: Vec::new(),
            url_mask: UrlMask::default(),
            script_refusals: Vec::new(),
            capability_refusals: Vec::new(),
            script_cookies: Vec::new(),
            iteration: None,
            status_failure: None,
            status_rule: None,
            contract: None,
            attempts: 1,
            last_attempt_error: None,
            control: RunnerControl::default(),
            network_declined: false,
            body_edited: false,
            response_scrubbed: false,
            body_dropped: false,
            saved_unmarked: false,
            secrets_known: true,
            visualization: None,
            grpc: None,
            mcp: None,
            skipped_by: None,
        }
    }

    /// Every cookie set for this request, each with where it came from, in the order it was
    /// set: the response's rows (see [`Response::set_cookies`]), or with no response the
    /// rows of the cookies its scripts wrote.
    pub fn set_cookies(&self) -> impl Iterator<Item = (CookieOrigin<'_>, &SetCookie)> {
        let own = self
            .script_cookies
            .iter()
            .map(|(phase, c)| (CookieOrigin::Script(*phase), c));
        (self.response.iter().flat_map(Response::set_cookies)).chain(own)
    }

    /// The HTML the send's scripts last passed to `bru.visualize`, unredacted; `None` when no
    /// script did, or the result was rebuilt from kept parts.
    pub fn visualization(&self) -> Option<&str> {
        self.visualization.as_deref()
    }

    /// The sensitive values the scripts read or substituted, for redacting reports and logs.
    pub fn script_sensitive_values(&self) -> &[String] {
        &self.script_sensitive
    }

    /// The values the executor computed for this send (signatures, nonces, tokens), the
    /// response's or, when none arrived, the failed send's.
    pub fn derived_credentials(&self) -> &[String] {
        self.response
            .as_ref()
            .map_or(&self.failed_derived, Response::derived_credentials)
    }

    /// A failed send's error as the script that ran this request reads it: the request's own
    /// URL named with only its userinfo and query values hidden.
    pub(crate) fn error_for_script(&self) -> Option<&str> {
        self.error_for_script.as_deref()
    }

    /// The final URL as the script that ran this request reads it; `None` with no response.
    /// Every form of a value computed for this one send (an OAuth 1 signature in the query)
    /// is masked, so it never enters the script; only this send's values are scanned. A value
    /// the caller already learns as sensitive (a placed OAuth 2 token) stays, as it is tainted.
    pub(crate) fn url_for_script(&self) -> Option<String> {
        let response = self.response.as_ref()?;
        let fresh: Vec<&String> = (response.derived_credentials().iter())
            .filter(|v| !self.script_sensitive.contains(v))
            .collect();
        if fresh.is_empty() {
            return Some(response.url().to_owned());
        }
        Some(Redactor::new(&fresh).redact(response.url()))
    }

    /// `text` with every value the session log hides for this send replaced by `[redacted]`,
    /// for a caller that prints script-derived text such as a test name or an error.
    pub fn redact(&self, text: &str) -> String {
        Redactor::new(&self.log_values).redact(text)
    }

    /// Whether the send is known to have hid no value at all, so no secret can be in its
    /// text in any form. False for a result rebuilt from kept parts, whose secrets are unknown.
    pub fn hides_nothing(&self) -> bool {
        self.secrets_known && self.log_values.is_empty()
    }

    /// Whether this result knows every value its send hid: true for a send made in this
    /// process, false for one rebuilt with [`RequestResult::from_parts`].
    pub fn secrets_known(&self) -> bool {
        self.secrets_known
    }

    /// Every value the session log hides for this send, for a caller that masks kept text
    /// as the live views do; empty for a result rebuilt from kept parts.
    pub fn hidden_values(&self) -> &[String] {
        &self.log_values
    }

    /// The secrets the request's settings held before and after this send and the credentials its
    /// auth used, each at least four characters long, for a caller that keeps the result. Some,
    /// such as a literal bearer token, are not among [`RequestResult::hidden_values`]. Empty for
    /// a load run's sends and for a result rebuilt from kept parts.
    pub fn auth_values(&self) -> &[String] {
        &self.auth_values
    }

    /// Where the values this send hid sit in raw `bytes`, such as a binary body, as sorted and
    /// merged byte ranges; empty when it hid none or its secrets are unknown.
    pub fn hidden_spans(&self, bytes: &[u8]) -> Vec<std::ops::Range<usize>> {
        Redactor::new(&self.log_values).byte_spans(bytes)
    }

    /// [`RequestResult::redact`] for many texts, with the secrets' forms built once.
    pub fn redactor(&self) -> impl Fn(&str) -> String + '_ {
        let redactor = Redactor::new(&self.log_values);
        move |text| redactor.redact(text)
    }

    /// [`RequestResult::redactor`] that also finds each secret as a display shows it: `shown`
    /// turns one text form of a secret into the forms it shows as, such as with invisible
    /// characters left out, and those are masked too.
    pub fn redactor_shown_as(
        &self,
        shown: impl Fn(&str) -> Vec<String>,
    ) -> impl Fn(&str) -> String + '_ {
        let redactor = Redactor::with_shown(&self.log_values, shown);
        move |text| redactor.redact(text)
    }

    /// A header value as the session log shows it: replaced whole for a credential header,
    /// else redacted like [`RequestResult::redact`].
    pub fn redact_header(&self, name: &str, value: &str) -> String {
        let r = Redactor::new(&self.log_values).with_urls(&self.url_mask);
        r.redact_header(name, value)
    }

    /// `value`, a header of one of this send's responses: a Location or Content-Location with
    /// the parts [`RequestResult::hide_url_parts`] hides written `[redacted]`. No value is masked.
    pub fn hide_header_url_parts(&self, name: &str, value: &str) -> String {
        self.url_mask.hide_header(name, value)
    }

    /// A URL as the session log shows it: the whole userinfo dropped, then redacted.
    pub fn redact_url(&self, url: &str) -> String {
        let r = Redactor::new(&self.log_values).with_urls(&self.url_mask);
        r.redact_url(url)
    }

    /// The label of `hop`, one of this send's, as [`Hop::label`] words it, with the parts of its
    /// URL that [`RequestResult::hide_url_parts`] hides written `[redacted]`, then redacted.
    pub fn hop_label(&self, hop: &Hop) -> String {
        let parts = self.url_mask.parts(&hop.url, false);
        let label = match url::Url::parse(&hop.url) {
            Ok(u) if u.host_str().is_some() && parts != Parts::default() => {
                let shown =
                    |hide: bool, text: String| if hide { REDACTED.to_owned() } else { text };
                let host = shown(parts.host, u.host_str().unwrap_or_default().to_owned());
                let port = u
                    .port()
                    .map(|p| format!(":{}", shown(parts.port, p.to_string())));
                let path = u.path().strip_prefix('/').unwrap_or(u.path());
                let path = shown(parts.rest && !path.is_empty(), path.to_owned());
                format!("{host}{}/{path}", port.unwrap_or_default())
            }
            _ => hop.label(),
        };
        self.redact(&label)
    }

    /// `url`, one of this send's, with each part that may hold what is left of a secret that
    /// URL parsing or a redirect rewrote written `[redacted]`. No value is masked.
    pub fn hide_url_parts(&self, url: &str) -> String {
        self.url_mask.hide(url)
    }

    /// The console lines with their text redacted as the session log redacts them.
    pub fn redacted_console(&self) -> Vec<ConsoleEntry> {
        let r = Redactor::new(&self.log_values);
        (self.console.iter())
            .map(|c| ConsoleEntry::new(c.phase, c.level, r.redact(&c.text)))
            .collect()
    }

    /// The host policy's refusals of the scripts' own sends, once per host, so a caller can
    /// ask the user to trust those hosts.
    pub fn script_refusals(&self) -> &[ExecError] {
        &self.script_refusals
    }

    /// What the scripts were refused of the collection's packages and files, once per
    /// capability, phase and reason, caught or not.
    pub fn capability_refusals(&self) -> &[CapabilityRefusal] {
        &self.capability_refusals
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::RunnerControl;

    /// The size of the future `make` returns, without calling it.
    fn future_size<F>(_make: impl FnOnce() -> F) -> usize {
        std::mem::size_of::<F>()
    }

    /// A send's exchange is boxed, so the senders that hold a send by value stay small: a
    /// script's task holds the nested run, and a parallel run holds one send per slot.
    #[test]
    #[allow(unreachable_code, clippy::diverging_sub_expression)]
    fn the_senders_hold_their_exchange_boxed() {
        let never = || -> ! { unreachable!() };
        let nested = future_size(|| run_nested(never(), never(), never()));
        let one = future_size(|| send_one(never(), never(), never(), never(), never(), never()));
        let parallel = future_size(|| {
            send_parallel_one(
                never(),
                never(),
                never(),
                never(),
                never(),
                never(),
                never(),
                never(),
                never(),
                never(),
            )
        });
        let limit = 4 * 1024;
        assert!(
            nested < limit && one < limit && parallel < limit,
            "nested {nested}, one {one}, parallel {parallel}"
        );
    }

    #[test]
    fn a_result_rebuilt_from_parts_never_claims_to_hide_nothing() {
        let path = ItemPath::new("a.yml").unwrap();
        let rebuilt = RequestResult::from_parts(path, "a", Outcome::Passed, None, Vec::new());
        assert!(!rebuilt.secrets_known());
        assert!(!rebuilt.hides_nothing());
    }

    fn answered(response: Response) -> RequestResult {
        let path = ItemPath::new("a.yml").unwrap();
        RequestResult::from_parts(path, "a", Outcome::Passed, Some(response), Vec::new())
    }

    #[test]
    fn a_url_with_no_derived_value_reaches_the_script_unchanged() {
        let url = "http://127.0.0.1:9/p?q=plain%20v&sig=abc%2Bdef";
        let result = answered(Response::new(200).with_url(url));
        assert_eq!(result.url_for_script().as_deref(), Some(url));
    }

    #[test]
    fn a_derived_value_in_the_url_is_masked_for_the_script_in_every_form() {
        let sig = "tR3+xY/9kQ==";
        let url = "http://127.0.0.1:9/p?a=1&oauth_signature=tR3%2BxY%2F9kQ%3D%3D&b=tR3+xY/9kQ==";
        let response = Response::new(200)
            .with_url(url)
            .with_derived_credentials(vec![sig.to_owned()]);
        let shown = answered(response).url_for_script().unwrap();
        assert_eq!(
            shown,
            "http://127.0.0.1:9/p?a=1&oauth_signature=[redacted]&b=[redacted]"
        );
    }

    #[test]
    fn a_derived_value_the_caller_learns_as_sensitive_stays_in_the_url() {
        let url = "http://127.0.0.1:9/p?access=tok-placed-1&oauth_signature=sig-fresh-2";
        let response = Response::new(200)
            .with_url(url)
            .with_derived_credentials(vec!["tok-placed-1".to_owned(), "sig-fresh-2".to_owned()]);
        let mut result = answered(response);
        result.script_sensitive = vec!["tok-placed-1".to_owned()];
        assert_eq!(
            result.url_for_script().as_deref(),
            Some("http://127.0.0.1:9/p?access=tok-placed-1&oauth_signature=[redacted]")
        );
    }

    #[test]
    fn no_response_hands_the_script_no_url() {
        let path = ItemPath::new("a.yml").unwrap();
        let result = RequestResult::from_parts(path, "a", Outcome::Errored, None, Vec::new());
        assert_eq!(result.url_for_script(), None);
    }

    #[test]
    fn each_skip_cause_has_its_report_word() {
        let words = [
            SkipCause::FirstFailure,
            SkipCause::Cancelled,
            SkipCause::ScriptStop,
            SkipCause::ScriptSkip,
        ]
        .map(SkipCause::as_str);
        assert_eq!(words, ["bail", "cancel", "script_stop", "script"]);
    }

    #[test]
    fn hidden_values_are_the_values_the_session_log_hides() {
        let path = ItemPath::new("a.yml").unwrap();
        let mut result = RequestResult::from_parts(path, "a", Outcome::Passed, None, Vec::new());
        assert!(result.hidden_values().is_empty());
        result.log_values = vec!["tainted-value".to_owned()];
        assert_eq!(result.hidden_values(), ["tainted-value".to_owned()]);
    }

    fn plan_with(load_errors: Vec<FileError>) -> RunPlan {
        RunPlan {
            requests: Vec::new(),
            load_errors,
            skipped_files: Vec::new(),
            root: PathBuf::new(),
            untested_dropped: 0,
            parallel: 1,
            protobuf: ProtobufConfig::default(),
        }
    }

    #[test]
    fn an_empty_plan_explains_itself_and_its_skips_unless_load_errors_speak() {
        let none = TagFilter::default();
        let nope = TagFilter::new(vec!["nope".into()], vec![]);
        assert_eq!(
            plan_with(vec![]).empty_message(&nope).as_deref(),
            Some("no requests matched: tags nope")
        );
        assert_eq!(
            plan_with(vec![]).empty_message(&none).as_deref(),
            Some("no requests to run in the selected path")
        );
        let broken = plan_with(vec![FileError::new(Path::new("a.yml"), "bad")]);
        assert_eq!(broken.empty_message(&nope), None);
        let skipping = RunPlan {
            skipped_files: vec![FileError::new(&Path::new("/c").join("ws.yml"), "not run")],
            root: PathBuf::from("/c"),
            ..plan_with(vec![])
        };
        assert_eq!(
            skipping.empty_message(&none).as_deref(),
            Some("no requests to run in the selected path\nws.yml (skipped: not run)")
        );
    }

    #[test]
    fn a_status_message_has_its_control_characters_escaped() {
        assert_eq!(super::escape_controls("a\u{1b}[31mb\n"), "a\\u{1b}[31mb\\n");
    }

    #[test]
    fn steps_follow_runner_control() {
        let names: Vec<String> = ["A", "B", "A"].map(String::from).to_vec();
        let to = |n: Option<&str>| RunnerControl {
            next: Some(n.map(String::from)),
            ..RunnerControl::default()
        };
        let mut jumps = 0;
        assert_eq!(
            step(&names, 0, &RunnerControl::default(), &mut jumps),
            Step::To(1)
        );
        assert_eq!(step(&names, 2, &to(Some("A")), &mut jumps), Step::To(0));
        assert_eq!(step(&names, 0, &to(None), &mut jumps), Step::End(None));
        assert_eq!(
            step(&names, 0, &to(Some("Z")), &mut jumps),
            Step::End(Some(Warning::NextRequestNotFound))
        );
        let stop = RunnerControl {
            stop: true,
            next: Some(Some("B".into())),
            ..RunnerControl::default()
        };
        assert_eq!(step(&names, 0, &stop, &mut jumps), Step::End(None));
        let mut many = MAX_JUMPS;
        assert_eq!(
            step(&names, 0, &to(Some("B")), &mut many),
            Step::End(Some(Warning::NextRequestLoop))
        );
    }
}
