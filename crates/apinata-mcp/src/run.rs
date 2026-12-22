//! `run_folder`: plan a run, re-resolve every planned request for the run's sensitive set and
//! `Host` check, then run it with core's runner and report outcomes without bodies.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::Duration;

use apinata_core::{
    Collection, GrpcTarget, ItemPath, IterationData, MAX_PARALLEL, McpTarget, OAuth2Error, Outcome,
    ParallelBlocker, ParallelError, PlanOptions, RequestFile, RequestKind, RequestResult,
    ResolvedRequest, RunError, RunPlan, Summary, TagFilter, VarContext, assertion_sensitive_values,
    prepare_grpc_connection, prepare_mcp, resolve,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::contract::ContractDoc;
use crate::dto::{self, QueryMismatchDoc};
use crate::redact::Redactor;
use crate::scripts::{self, ConsoleDoc, TestDoc};
use crate::send::{self, AssertionDoc, VarDoc};

/// `run_folder`'s arguments.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RunArgs {
    /// A folder or request item path; `""` runs the whole collection.
    pub path: String,
    /// The environment to resolve against; the server's default when absent.
    pub environment: Option<String>,
    /// Stop at the first failed or errored request, skipping the rest.
    #[serde(default)]
    pub bail: bool,
    /// Run without scripts; script tests are reported as skipped.
    #[serde(default)]
    pub skip_scripts: bool,
    /// Milliseconds to pause between requests.
    #[serde(default)]
    pub delay_ms: u64,
    /// Send a request again, up to this many more times (0 to 10), when the send fails in transit
    /// or the answer is 502, 503 or 504. A failed assertion, test or script never retries; only
    /// GET, HEAD, OPTIONS, PUT, DELETE and TRACE retry unless `retry_unsafe` is set.
    #[serde(default)]
    pub retries: u32,
    /// Milliseconds to pause before each retry; a longer `Retry-After` wins, and no pause passes 60 seconds.
    #[serde(default)]
    pub retry_delay_ms: u64,
    /// Also retry POST and PATCH, which a repeat could apply twice.
    #[serde(default)]
    pub retry_unsafe: bool,
    /// Fail a request whose final reply status is in range even with no assertions: `error`
    /// (400 and above), `4xx` or `5xx`. Off when omitted.
    #[serde(default)]
    pub fail_on_status: Option<String>,
    /// Run only requests with one of these tags (own or inherited from folders).
    #[serde(default)]
    pub tags: Vec<String>,
    /// Skip requests with one of these tags.
    #[serde(default)]
    pub exclude_tags: Vec<String>,
    /// Run only requests that check something: an enabled assertion of their own, or a
    /// `test(...)` call in one of their own scripts. Folder and collection checks do not count.
    #[serde(default)]
    pub tests_only: bool,
    /// For event-streams, end each after this many seconds; 30 when absent, 1 to 300.
    #[schemars(range(min = 1))]
    pub stream_max_seconds: Option<u64>,
    /// For event-streams, end each after this many events; 10000 when absent, 1 to 100000.
    #[schemars(range(min = 1))]
    pub stream_max_events: Option<u64>,
    /// Cap every request's timeout at this many seconds, 1 to 86400. The lower of a request's own
    /// timeout and this value applies; a request with none gets the cap.
    #[schemars(range(min = 1, max = 86400))]
    pub timeout_secs: Option<u64>,
    /// Run the folder this many times, 1 to 100 (the iteration cap). With `data`, at most one
    /// pass per row. Each pass sees `iteration` (from 0) and `iterationCount`.
    #[schemars(range(min = 1, max = 100))]
    pub iterations: Option<u64>,
    /// Rows of iteration data, one object per pass, at most 100. Each key becomes a variable
    /// for that pass; values bind as strings (numbers as JavaScript prints them, null as empty,
    /// arrays and objects as JSON). Inline only: the tool never reads a data file.
    pub data: Option<Vec<serde_json::Map<String, serde_json::Value>>>,
    /// Neither store `Set-Cookie` headers nor send the jar's cookies during this run.
    #[serde(default)]
    pub disable_cookies: bool,
    /// Send up to this many requests of each iteration at once, 1 to 64; 1 (the default) sends
    /// them in turn. Refused, sending nothing, with `delay_ms`, or when a request could see
    /// another's effects: post-response variables, or a script that writes variables or steers
    /// the run. Results stay in run order. Each request reads the cookies as its iteration
    /// began; a change it makes reaches the next iteration, and its result warns.
    #[schemars(range(min = 1, max = 64))]
    pub parallel: Option<u64>,
    /// Check each HTTP response against the collection's OpenAPI description: `true` checks,
    /// `false` does not, absent follows the collection's `extensions.apinata.contract.enabled`.
    /// A failed check fails its request. When checking is on and the description cannot be
    /// loaded, the call is an error and the run is not sent.
    pub contract: Option<bool>,
}

/// The most passes one `run_folder` call may make, and the most data rows it may carry.
pub(crate) const MAX_ITERATIONS: u64 = 100;

/// The most retries one request may be given.
pub(crate) const MAX_RETRIES: u32 = 10;

impl RunArgs {
    /// The `fail_on_status` rule, or the message naming the bad value.
    pub(crate) fn status_rule(&self) -> Result<Option<apinata_core::StatusRule>, String> {
        let Some(text) = &self.fail_on_status else {
            return Ok(None);
        };
        text.parse()
            .map(Some)
            .map_err(|e| format!("`fail_on_status`: {e}"))
    }

    /// The run's iteration data and pass count, checked against the cap. Rows go through core's
    /// JSON data parser, so values bind exactly as the CLI's `--json-file-path` binds them.
    pub(crate) fn iteration_plan(&self) -> Result<(Option<IterationData>, Option<usize>), String> {
        let count = match self.iterations {
            Some(0) => return Err("`iterations` must be at least 1".to_owned()),
            Some(n) if n > MAX_ITERATIONS => {
                return Err(format!(
                    "`iterations` is {n}; a run is capped at {MAX_ITERATIONS} iterations"
                ));
            }
            other => other.map(|n| n as usize),
        };
        let data = match &self.data {
            None => None,
            Some(rows) if rows.len() as u64 > MAX_ITERATIONS => {
                return Err(format!(
                    "`data` has {} rows; a run is capped at {MAX_ITERATIONS} iterations",
                    rows.len()
                ));
            }
            Some(rows) => {
                let text = serde_json::to_string(rows).map_err(|e| e.to_string())?;
                Some(IterationData::from_json(&text).map_err(|e| format!("`data`: {e}"))?)
            }
        };
        Ok((data, count))
    }
}

impl RunArgs {
    /// How many requests may be in flight at once, checked against the range and the delay.
    pub(crate) fn parallel_degree(&self) -> Result<usize, String> {
        let n = self.parallel.unwrap_or(1);
        if !(1..=MAX_PARALLEL as u64).contains(&n) {
            return Err(format!("`parallel` is {n}; it takes 1 to {MAX_PARALLEL}"));
        }
        if n > 1 && self.delay_ms > 0 {
            return Err("`parallel` above 1 cannot be combined with `delay_ms`".to_owned());
        }
        Ok(n as usize)
    }
}

/// `plan` run `n` at a time, or the refusal; `scripts` is whether scripts may run, so a
/// refusal over a script call points at `skip_scripts`.
pub(crate) fn parallel(
    plan: RunPlan,
    n: usize,
    ctx: &VarContext,
    scripts: bool,
) -> Result<RunPlan, String> {
    plan.parallel(n, ctx, scripts).map_err(|e| match e {
        ParallelError::Blocked {
            reason: ParallelBlocker::ScriptCall { .. },
            ..
        } => format!("{e}; nothing was sent. Run it without `parallel`, or pass `skip_scripts`"),
        e => format!("{e}; nothing was sent"),
    })
}

impl RunArgs {
    /// The retry settings, checked against the cap.
    pub(crate) fn retry_plan(&self) -> Result<(u32, Duration, bool), String> {
        if self.retries > MAX_RETRIES {
            return Err(format!(
                "`retries` is {}; a request is capped at {MAX_RETRIES} retries",
                self.retries
            ));
        }
        Ok((
            self.retries,
            Duration::from_millis(self.retry_delay_ms),
            self.retry_unsafe,
        ))
    }
}

impl RunArgs {
    /// The run's tag filter, each tag trimmed and empties dropped as the CLI does.
    pub(crate) fn tag_filter(&self) -> TagFilter {
        let clean = |tags: &[String]| tags.iter().flat_map(|t| TagFilter::parse_list(t)).collect();
        TagFilter::new(clean(&self.tags), clean(&self.exclude_tags))
    }
}

/// Counts over a run's results.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub(crate) struct RunSummary {
    pub requests: usize,
    pub passed: usize,
    /// Passed requests whose checks were all skipped; a subset of `passed`.
    pub unverified: usize,
    /// Passed requests with no check at all; a subset of `passed`.
    pub no_tests: usize,
    pub failed: usize,
    pub errored: usize,
    /// Requests never sent (the run bailed or was cancelled).
    pub skipped: usize,
    pub cancelled: usize,
    /// Contract checks that passed, across every result.
    #[serde(default)]
    pub contract_passed: usize,
    /// Contract checks that failed, across every result.
    #[serde(default)]
    pub contract_failed: usize,
    /// Contract checks that were skipped, across every result.
    #[serde(default)]
    pub contract_skipped: usize,
}

/// One request's outcome: `passed`, `failed`, `errored`, `skipped` or `cancelled`.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub(crate) struct RunItem {
    pub path: String,
    pub name: String,
    pub outcome: String,
    /// What skipped the request: `bail`, `script_stop`, `script` or `cancel`; absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped_by: Option<String>,
    pub status: Option<u16>,
    /// How many times the request was sent; absent when once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempts: Option<u32>,
    pub error: Option<String>,
    /// Why a reply status failed the request under `fail_on_status`; absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_failure: Option<String>,
    /// The failure of the attempt before a cancel that came during the pause before a retry;
    /// absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_attempt_error: Option<String>,
    pub assertions: Vec<AssertionDoc>,
    pub post_response_vars: Vec<VarDoc>,
    pub tests: Vec<TestDoc>,
    /// The contract checks made on the response; `null` when it was not checked.
    pub contract: Option<ContractDoc>,
    pub console: Vec<ConsoleDoc>,
    /// How an event-stream ended; absent for an ordinary response.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stream_end: Option<String>,
    /// The count of events parsed from a streamed body.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub events: Option<usize>,
    /// Present when the request's URL query and enabled query params disagree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query_mismatch: Option<QueryMismatchDoc>,
    /// What the send noted without failing, such as cookie changes a parallel run's other
    /// requests could not see; absent when none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// How a gRPC item's call went; absent for every other kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grpc: Option<GrpcRunDoc>,
    /// Which saved call an MCP row ran and how it answered; absent for every other kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp: Option<McpRunDoc>,
}

/// How a gRPC item's call went; absent for every other kind and for a call that never started.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub(crate) struct GrpcRunDoc {
    /// The method as `/package.Service/Method`.
    pub method: String,
    /// The gRPC status code; absent when no trailers arrived.
    pub status: Option<i32>,
    /// The status code's name, such as `OK` or `NOT_FOUND`.
    pub status_name: Option<String>,
    /// The status message, with secret values masked.
    pub message: String,
    /// Messages sent on the call.
    pub sent: u64,
    /// Reply messages received.
    pub received: u64,
    /// Milliseconds from the call's start to its end.
    pub duration_ms: u64,
}

/// Which saved call an MCP row ran and how it answered; absent for every other kind.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub(crate) struct McpRunDoc {
    /// The call's index into the item's saved calls, from 0.
    pub call: usize,
    /// The saved title, with secret values masked; may be empty.
    pub title: String,
    /// The tool the call names.
    pub tool: String,
    /// Whether the tool reported a failure; absent when no result arrived.
    pub is_error: Option<bool>,
    /// Milliseconds of the `tools/call` round trip; absent when no call was made.
    pub duration_ms: Option<u64>,
}

/// What `run_folder` returns; no bodies.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub(crate) struct RunResult {
    pub summary: RunSummary,
    /// Every request's outcome in run order; empty when the run iterated (see `iterations`).
    pub results: Vec<RunItem>,
    /// For a run with `iterations` or `data`: one entry per pass, absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iterations: Option<Vec<IterationDoc>>,
    pub load_errors: Vec<String>,
    /// Selected files the runner skipped, such as WebSocket requests or MCP items that run a
    /// local command, each with why; absent when none. A skip is a note, not an error.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped_files: Vec<String>,
    /// How many requests `tests_only` left out because they check nothing; absent when none.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub skipped_without_tests: usize,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// One pass of an iterated run: its data row and the requests it ran.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub(crate) struct IterationDoc {
    /// The pass number, from 0.
    pub index: usize,
    /// The row's variables as strings; empty when the run has no data.
    pub data: serde_json::Map<String, serde_json::Value>,
    pub results: Vec<RunItem>,
}

/// A planned run with its sensitive set and each request file, for judging results.
pub(crate) struct PreparedRun {
    pub plan: RunPlan,
    pub ctx: VarContext,
    pub files: HashMap<ItemPath, RequestFile>,
}

/// The run of `path`: the folder or request it names, or the whole collection for `""`, keeping
/// only the requests `filter` keeps, and of those only the ones with checks when `tests_only`.
/// `options` decides which session kinds join the run rather than being skipped.
pub(crate) fn plan(
    c: &Collection,
    path: &str,
    filter: &TagFilter,
    tests_only: bool,
    options: &PlanOptions,
) -> Result<RunPlan, String> {
    let target = if path.is_empty() {
        c.root().to_path_buf()
    } else {
        match ItemPath::new(path) {
            Some(item) => c.root().join(item.as_str()),
            None => return Err(format!("`{path}` is not an item path")),
        }
    };
    let plan = c.plan_with(&target, options).map_err(|e| e.to_string())?;
    let plan = plan.filter_tags(filter);
    Ok(if tests_only {
        plan.retain_tested()
    } else {
        plan
    })
}

/// Plan the run of `path` under `filter` and re-resolve each planned request: its sensitive values
/// and assertion values join the run's set, and a `Host` header naming another host refuses the
/// whole run before anything is sent. A request that fails to resolve is left for the run to
/// report, unless it has a `Host` header. A capture can still change a header mid-run, so each
/// request is checked again as it is sent (see [`host_guard`]); `scripted` requests, whose
/// pre-request script (or, for an MCP item, before-connect script) may set headers, are left
/// to that check alone. The plan runs `degree` at a
/// time, as [`parallel`] shapes it with `scripts`. The redactor comes back on success and failure
/// alike.
#[allow(clippy::too_many_arguments)] // one selection, its run shape and the pre-run state
pub(crate) fn prepare(
    c: &Collection,
    path: &str,
    filter: &TagFilter,
    tests_only: bool,
    options: &PlanOptions,
    (degree, scripts): (usize, bool),
    ctx: VarContext,
    scripted: &HashSet<ItemPath>,
) -> (Redactor, Result<PreparedRun, String>) {
    let mut redactor = Redactor::default();
    let plan = match plan(c, path, filter, tests_only, options) {
        Ok(plan) => plan,
        Err(e) => return (redactor, Err(e)),
    };
    // A run that would send nothing is refused as a tool error, as the CLI refuses it.
    if let Some(message) = plan.empty_message(filter) {
        return (redactor, Err(message));
    }
    // Shaped before any check, so members a parallel run skips are never judged.
    let plan = match parallel(plan, degree, &ctx, scripts) {
        Ok(plan) => plan,
        Err(e) => return (redactor, Err(e)),
    };
    // Every request's sensitive values join the set before any refusal is decided.
    let mut fronting = None;
    let mut files = HashMap::new();
    for (item, file) in plan.items().zip(plan.requests()) {
        redactor.add_values(assertion_sensitive_values(file, &ctx));
        // A gRPC item is judged by its connection target, the same `host` metadata check its
        // call faces again at send time; one that fails to resolve is left for the run to report.
        let refusal = if file.kind() == RequestKind::Grpc {
            prepare_grpc_connection(file, &ctx).ok().and_then(|target| {
                redactor.add_values(target.hidden_values());
                let value = crate::grpc::fronted_metadata(&target)?;
                let why = format!("the Host metadata `{value}` differs from the URL's host");
                Some((why, target.warnings()))
            })
        } else if file.kind() == RequestKind::Mcp {
            let (values, refusal) = mcp_precheck(c, item, file, &ctx, scripted.contains(item));
            redactor.merge(&values);
            refusal
        } else {
            match resolve(file, &ctx) {
                Ok(resolved) => {
                    redactor.add_values(resolved.sensitive_values());
                    redactor.add_basic_auth(resolved.headers());
                    redactor.add_basic_auth(&send::url_basic_auth(resolved.url()));
                    let checked = !scripted.contains(item);
                    (send::fronted(&resolved).filter(|_| checked)).map(|host| {
                        let why = format!("the Host header `{host}` differs from the URL's host");
                        (why, resolved.warnings().to_vec())
                    })
                }
                Err(_) if scripted.contains(item) => None,
                Err(_) if has_host_header(c, item, file) => Some((
                    "the Host header could not be checked before the run".to_owned(),
                    Vec::new(),
                )),
                Err(_) => None,
            }
        };
        if fronting.is_none()
            && let Some((why, warnings)) = refusal
        {
            let refused = format!("`{}`: {why}; nothing was sent", item.as_str());
            fronting = Some((refused, warnings));
        }
        files.insert(item.clone(), file.clone());
    }
    // The refused item's warnings follow the refusal, scrubbed of every item's values.
    if let Some((refused, warnings)) = fronting {
        let refused = crate::server::with_warnings(refused, &warnings, &redactor);
        return (redactor, Err(refused));
    }
    let run = PreparedRun { plan, ctx, files };
    (redactor, Ok(run))
}

/// The pre-connect check of one MCP item: its target's values come back to be remembered,
/// and an item without a before-connect script (`scripted` false) whose Host header names
/// another host, or whose Host header cannot be checked, is refused with the reason and the
/// warnings of the target it was judged by.
pub(crate) fn mcp_precheck(
    c: &Collection,
    item: &ItemPath,
    file: &RequestFile,
    ctx: &VarContext,
    scripted: bool,
) -> (Redactor, Option<(String, Vec<apinata_core::Warning>)>) {
    // Judged by the connect target, as `mcp_guard` judges it again at connect. A before-connect
    // script may change the target, so a scripted item is left to connect.
    match prepare_mcp(file, ctx, c.root()) {
        Ok(target) => {
            let refusal = (target.request().and_then(send::fronted))
                .filter(|_| !scripted)
                .map(|host| {
                    let why = format!("the Host header `{host}` differs from the URL's host");
                    (why, target.warnings())
                });
            (mcp_values(&target), refusal)
        }
        Err(_) if scripted => (Redactor::default(), None),
        Err(_) if has_host_header(c, item, file) => (
            Redactor::default(),
            Some((
                "the Host header could not be checked before the run".to_owned(),
                Vec::new(),
            )),
        ),
        Err(_) => (Redactor::default(), None),
    }
}

/// Whether a `Host` header, in any case, is enabled on `file` or on the folders and collection
/// it inherits headers from.
fn has_host_header(c: &Collection, item: &ItemPath, file: &RequestFile) -> bool {
    let mut headers = file.headers();
    headers.extend(c.file().headers());
    let mut folder = item.parent();
    while let Some(path) = folder {
        if let Some(f) = c.folder(&path).and_then(|f| f.file()) {
            headers.extend(f.headers());
        }
        folder = path.parent();
    }
    headers
        .iter()
        .any(|h| h.enabled && h.name.trim().eq_ignore_ascii_case("host"))
}

/// The send-time check of each run request: its sensitive values join `seen` first, since a
/// request that resolved only after a capture was never registered before the run; then a
/// `Host` header naming a host other than its URL's refuses it.
pub(crate) fn host_guard(req: &ResolvedRequest, seen: &Mutex<Redactor>) -> Option<String> {
    let mut found = Redactor::default();
    found.add_values(req.sensitive_values());
    found.add_basic_auth(req.headers());
    found.add_basic_auth(&send::url_basic_auth(req.url()));
    seen.lock().unwrap_or_else(|e| e.into_inner()).merge(&found);
    send::fronted(req).map(|host| {
        format!("the Host header `{host}` differs from the URL's host; nothing was sent")
    })
}

/// The send-time check of each gRPC call: the target's hidden values join `seen` first, then a
/// `host` metadata value naming another host than the URL's refuses it.
pub(crate) fn grpc_guard(target: &GrpcTarget, seen: &Mutex<Redactor>) -> Option<String> {
    let mut found = Redactor::default();
    found.add_values(target.hidden_values());
    seen.lock().unwrap_or_else(|e| e.into_inner()).merge(&found);
    crate::grpc::fronted_metadata(target).map(|value| {
        format!("the Host metadata `{value}` differs from the URL's host; nothing was sent")
    })
}

/// The connect-time check of each MCP item: its target's hidden values, sensitive values and
/// basic-auth values join `seen` first; then a stdio target, or a Host header naming another
/// host than the URL's, refuses it. The refusal texts are fixed and never quote a value.
pub(crate) fn mcp_guard(target: &McpTarget, seen: &Mutex<Redactor>) -> Option<String> {
    let found = mcp_values(target);
    seen.lock().unwrap_or_else(|e| e.into_inner()).merge(&found);
    if target.launch().is_some() {
        return Some(
            "MCP requests that run a local command are not run here; nothing was started".into(),
        );
    }
    target
        .request()
        .and_then(send::fronted)
        .map(|_| "the Host header differs from the URL's host; nothing was sent".to_owned())
}

/// The values an MCP target must never show: its hidden values and, over HTTP, its request's
/// sensitive and basic-auth values.
fn mcp_values(target: &McpTarget) -> Redactor {
    let mut found = Redactor::default();
    found.add_values(target.hidden_values());
    if let Some(req) = target.request() {
        found.add_values(req.sensitive_values());
        found.add_basic_auth(req.headers());
        found.add_basic_auth(&send::url_basic_auth(req.url()));
    }
    found
}

/// The run's summary in the tool's shape.
pub(crate) fn summary(s: &Summary) -> RunSummary {
    RunSummary {
        requests: s.requests,
        passed: s.passed,
        unverified: s.unverified,
        no_tests: s.no_tests,
        failed: s.failed,
        errored: s.errored,
        skipped: s.skipped,
        cancelled: s.cancelled,
        contract_passed: s.contract_passed,
        contract_failed: s.contract_failed,
        contract_skipped: s.contract_skipped,
    }
}

/// An outcome as the tool spells it.
pub(crate) fn outcome(o: Outcome) -> &'static str {
    match o {
        Outcome::Passed => "passed",
        Outcome::Failed => "failed",
        Outcome::Errored => "errored",
        Outcome::Skipped => "skipped",
        Outcome::Cancelled => "cancelled",
        _ => "unknown",
    }
}

/// One result in the tool's shape; `exec_error` answers a send failure (and files approvals),
/// and `seen` is the session redactor.
pub(crate) fn item(
    result: &RequestResult,
    run: &PreparedRun,
    exec_error: &dyn Fn(&apinata_core::ExecError, &str) -> String,
    seen: &Redactor,
) -> RunItem {
    let file = run.files.get(&result.path);
    item_for(result, file, &run.ctx, exec_error, seen)
}

/// One result in the tool's shape, for the request `file` resolved against `ctx`; without the
/// file, resolve errors are told plainly and no assertions are listed.
pub(crate) fn item_for(
    result: &RequestResult,
    file: Option<&RequestFile>,
    ctx: &VarContext,
    exec_error: &dyn Fn(&apinata_core::ExecError, &str) -> String,
    seen: &Redactor,
) -> RunItem {
    let describe = |e: &RunError| match (e, file) {
        (RunError::Resolve(e), Some(file)) => send::resolve_message(e, file, ctx),
        (RunError::Exec(e), _) => exec_error(e, result.path.as_str()),
        (RunError::OAuth2(OAuth2Error::Exec(e)), _) => exec_error(e, result.path.as_str()),
        (RunError::OAuth2(OAuth2Error::Resolve(e)), Some(file)) => {
            send::resolve_message(e, file, ctx)
        }
        (other, _) => other.to_string(),
    };
    let error = result.error.as_ref().map(describe);
    // The tool result is scrubbed of every sensitive value afterwards, this text included.
    let last_attempt_error = result.last_attempt_error.as_ref().map(describe);
    let (stream_end, events) = result
        .response
        .as_ref()
        .map_or((None, None), send::stream_fields);
    RunItem {
        path: result.path.as_str().to_owned(),
        name: result.name.clone(),
        outcome: outcome(result.outcome).to_owned(),
        skipped_by: result.skipped_by.map(|c| c.as_str().to_owned()),
        status: result.response.as_ref().map(|r| r.status()),
        attempts: (result.attempts() > 1).then(|| result.attempts()),
        error,
        status_failure: result.status_failure_reason(),
        last_attempt_error,
        assertions: match file {
            Some(file) => result
                .assertions
                .iter()
                .map(|a| send::assertion_doc(a, file, ctx))
                .collect(),
            None => Vec::new(),
        },
        post_response_vars: result
            .post_response_vars
            .iter()
            .map(send::var_doc)
            .collect(),
        tests: scripts::test_docs(result),
        contract: crate::contract::doc(result, seen),
        console: scripts::console_docs(result),
        stream_end,
        events,
        query_mismatch: file.and_then(dto::query_mismatch_doc),
        warnings: (result.warnings.iter().map(ToString::to_string))
            .chain(scripts::capability_notes(result))
            .collect(),
        grpc: result.grpc.as_ref().map(|g| GrpcRunDoc {
            method: g.method.clone(),
            status: g.status,
            status_name: g.status_name.clone(),
            message: g.message.clone(),
            sent: g.sent,
            received: g.received,
            duration_ms: u64::try_from(g.duration.as_millis()).unwrap_or(u64::MAX),
        }),
        mcp: result.mcp.as_ref().map(|m| McpRunDoc {
            call: m.index,
            title: m.title.clone(),
            tool: m.tool.clone(),
            is_error: m.is_error,
            duration_ms: m
                .duration
                .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX)),
        }),
    }
}

/// Group a run's items by pass. Every pass that ran gets an entry with its data row, values
/// scrubbed of the run's sensitive set; passes that never started (a bail) have none.
pub(crate) fn group(
    items: Vec<(Option<usize>, RunItem)>,
    data: Option<&IterationData>,
    seen: &Redactor,
) -> Vec<IterationDoc> {
    let mut docs: Vec<IterationDoc> = Vec::new();
    for (iteration, item) in items {
        let index = iteration.unwrap_or(0);
        if docs.last().is_none_or(|d| d.index != index) {
            let row = data.and_then(|d| d.row(index)).unwrap_or(&[]);
            docs.push(IterationDoc {
                index,
                data: row
                    .iter()
                    .map(|(k, v)| (k.clone(), serde_json::Value::String(seen.scrub(v))))
                    .collect(),
                results: Vec::new(),
            });
        }
        if let Some(doc) = docs.last_mut() {
            doc.results.push(item);
        }
    }
    docs
}

#[cfg(test)]
mod tests {
    use super::*;
    use apinata_core::{
        CancelHandle, ContextOptions, ExecOptions, Executor, RunEvent, RunOptions, prepare_grpc,
        prepare_mcp, run,
    };
    use std::sync::Arc;

    /// Runs one GET to `url` with a 30 s retry pause, cancels once the pause starts, and
    /// returns the item the tool reports for it.
    async fn cancelled_item(url: &str) -> serde_json::Value {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let root = "opencollection: \"1.0.0\"\ninfo:\n  name: t\n";
        let req = format!(
            "info:\n  name: r\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"{url}\"\n"
        );
        std::fs::write(dir.path().join("opencollection.yml"), root).expect("root");
        std::fs::write(dir.path().join("r.yml"), req).expect("request");
        let c = Collection::open(dir.path()).expect("opens");
        let plan = c.plan(dir.path()).expect("plan");
        let ctx = VarContext::new(&c, ContextOptions::new()).expect("context");
        let exec = Arc::new(Executor::new(ExecOptions::new()).expect("client"));
        let cancel = CancelHandle::new();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let on_event = Box::new(move |e: RunEvent| {
            if let RunEvent::Retrying { .. } = e {
                let _ = tx.send(());
            }
        });
        let options = RunOptions::new()
            .retries(2)
            .retry_delay(Duration::from_secs(30));
        let prepared = PreparedRun {
            plan: plan.clone(),
            ctx: ctx.clone(),
            files: HashMap::new(),
        };
        let task = tokio::spawn(run(plan, ctx, exec, options, cancel.clone(), on_event));
        tokio::time::timeout(Duration::from_secs(10), rx.recv())
            .await
            .expect("a retry is announced");
        cancel.cancel();
        let report = tokio::time::timeout(Duration::from_secs(10), task)
            .await
            .expect("run ends at once")
            .expect("joins");
        let refuse = |e: &apinata_core::ExecError, _: &str| e.to_string();
        let item = item(&report.results[0], &prepared, &refuse, &Redactor::default());
        serde_json::to_value(item).expect("serializes")
    }

    #[tokio::test]
    async fn a_cancel_in_the_pause_carries_the_failure_of_the_attempt_before() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let url = format!("http://127.0.0.1:{}/", l.local_addr().expect("addr").port());
        std::thread::spawn(move || {
            while let Ok((conn, _)) = l.accept() {
                drop(conn);
            }
        });
        let item = cancelled_item(&url).await;
        assert_eq!(item["outcome"], "cancelled", "{item}");
        assert_eq!(item["error"], "cancelled", "{item}");
        assert!(
            item["last_attempt_error"]
                .as_str()
                .is_some_and(|e| e.contains("error sending request")),
            "{item}"
        );
    }

    #[tokio::test]
    async fn a_cancel_after_a_502_keeps_the_status_and_has_no_last_attempt_error() {
        use wiremock::matchers::any;
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let s = MockServer::start().await;
        Mock::given(any())
            .respond_with(ResponseTemplate::new(502))
            .mount(&s)
            .await;
        let item = cancelled_item(&s.uri()).await;
        assert_eq!(item["outcome"], "cancelled", "{item}");
        assert_eq!(item["status"], 502, "{item}");
        assert!(item.get("last_attempt_error").is_none(), "{item}");
    }

    /// `g.yml`, a gRPC item at `grpc://127.0.0.1:1` with `under` in its `grpc` block.
    fn grpc_collection(under: &str) -> (tempfile::TempDir, Collection) {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let root = "opencollection: \"1.0.0\"\ninfo:\n  name: t\n";
        let item = format!(
            "info:\n  name: g\n  type: grpc\n  seq: 1\ngrpc:\n  url: \"grpc://127.0.0.1:1\"\n  method: /echo.Echo/Unary\n{under}"
        );
        std::fs::write(dir.path().join("opencollection.yml"), root).expect("root");
        std::fs::write(dir.path().join("g.yml"), item).expect("item");
        let c = Collection::open(dir.path()).expect("opens");
        (dir, c)
    }

    const FRONTED: &str = "  metadata:\n    - name: x-secret\n      value: \"{{pw}}\"\n    - name: host\n      value: other.test\n";

    fn secret_context(c: &Collection) -> VarContext {
        let options = ContextOptions::new().sensitive_env_var("pw", "s3cr3t-value");
        VarContext::new(c, options).expect("context")
    }

    #[test]
    fn the_grpc_guard_learns_secrets_then_refuses_a_fronted_host() {
        let (_dir, c) = grpc_collection(FRONTED);
        let ctx = secret_context(&c);
        let file = c
            .request(&ItemPath::new("g.yml").expect("item"))
            .expect("g.yml");
        let target = prepare_grpc(file, &ctx).expect("resolves");
        let seen = Mutex::new(Redactor::default());
        assert_eq!(
            grpc_guard(&target, &seen).as_deref(),
            Some("the Host metadata `other.test` differs from the URL's host; nothing was sent")
        );
        let shown = seen.lock().expect("seen").scrub("got s3cr3t-value");
        assert!(!shown.contains("s3cr3t-value"), "{shown}");
    }

    #[test]
    fn the_grpc_guard_passes_a_target_without_host_metadata() {
        let under = "  metadata:\n    - name: x-secret\n      value: \"{{pw}}\"\n";
        let (_dir, c) = grpc_collection(under);
        let ctx = secret_context(&c);
        let file = c
            .request(&ItemPath::new("g.yml").expect("item"))
            .expect("g.yml");
        let target = prepare_grpc(file, &ctx).expect("resolves");
        let seen = Mutex::new(Redactor::default());
        assert_eq!(grpc_guard(&target, &seen), None);
        let shown = seen.lock().expect("seen").scrub("got s3cr3t-value");
        assert!(!shown.contains("s3cr3t-value"), "{shown}");
    }

    #[test]
    fn prepare_refuses_a_run_whose_grpc_item_fronts_another_host() {
        let (_dir, c) = grpc_collection(FRONTED);
        let ctx = secret_context(&c);
        let (redactor, prepared) = prepare(
            &c,
            "",
            &TagFilter::default(),
            false,
            &PlanOptions::new().grpc(true),
            (1, true),
            ctx,
            &HashSet::new(),
        );
        assert_eq!(
            prepared.err().as_deref(),
            Some(
                "`g.yml`: the Host metadata `other.test` differs from the URL's host; nothing was sent"
            )
        );
        assert!(!redactor.scrub("s3cr3t-value").contains("s3cr3t-value"));
    }

    #[test]
    fn plan_keeps_grpc_items_only_when_the_options_ask() {
        let (_dir, c) = grpc_collection("");
        let filter = TagFilter::default();
        let off = plan(&c, "", &filter, false, &PlanOptions::new()).expect("plans");
        assert_eq!((off.requests().count(), off.skipped_files().len()), (0, 1));
        let on = plan(&c, "", &filter, false, &PlanOptions::new().grpc(true)).expect("plans");
        assert_eq!((on.requests().count(), on.skipped_files().len()), (1, 0));
    }

    #[test]
    fn the_mcp_guard_refuses_a_stdio_target() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let root = "opencollection: \"1.0.0\"\ninfo:\n  name: t\n";
        let item = "info:\n  name: m\n  type: mcp\n  seq: 1\nmcp:\n  transport: stdio\n  command: touch\n  args:\n    - marker\n";
        std::fs::write(dir.path().join("opencollection.yml"), root).expect("root");
        std::fs::write(dir.path().join("m.yml"), item).expect("item");
        let c = Collection::open(dir.path()).expect("opens");
        let ctx = VarContext::new(&c, ContextOptions::new()).expect("context");
        let file = c
            .request(&ItemPath::new("m.yml").expect("item"))
            .expect("m.yml");
        let target = prepare_mcp(file, &ctx, c.root()).expect("resolves");
        let seen = Mutex::new(Redactor::default());
        assert_eq!(
            mcp_guard(&target, &seen).as_deref(),
            Some("MCP requests that run a local command are not run here; nothing was started")
        );
    }
}
