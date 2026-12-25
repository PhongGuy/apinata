//! Running a folder or a whole collection from a runner tab: plan it on the collection
//! actor, run it on the tokio bridge with the shared executor, and track each row.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use apinata_core::{
    CancelHandle, CookieInfo, CookieJar, Executor, ItemPath, IterationData, LaunchConsent,
    MAX_PARALLEL, McpPlan, McpTarget, PlanOptions, RequestFile, RequestKind, RequestResult,
    ResultsReport, RunEvent, RunOptions, StatusRule, StreamLimits, Summary, TagFilter, VarContext,
    iteration_total, rerun_slots,
};
use gpui_kit::{AnyWindowHandle, App, AsyncApp, Context, Entity, Task, WeakEntity};
use serde::{Deserialize, Serialize};

use crate::app::AppState;
use crate::command::Planned;
use crate::contract_load::resolve_contract;
use crate::executor;
use crate::last_response::{self, SendExtra};
use crate::mcp_launch::{self, LaunchAnswer, LaunchRow};
use crate::mcp_launch_dialog::{self, Question, open_list};
use crate::mcp_model::close_question;
use crate::prompt_vars::prompt_answers;
use crate::run_launch::{
    Approved, MidRunAsk, RunLaunchAnswer, SKIP_NOTE, approved_for, declined_items, launch_groups,
    launch_notes, mid_answer_of, mid_run_ask, pending_launches, run_answer_of, run_ask,
    run_consent, run_mid_ask,
};
use crate::run_prep::{self, PlanAnswer};
use crate::script_gate::{Gated, Prepared, dialog_window, prepare};
use crate::send_model::{context_secrets, extend_unique, plan_message};
use crate::session::SavedRunnerOptions;
use crate::settings;
use crate::tokio_bridge;
use crate::workspace::Workspace;

/// Where one planned request stands.
#[derive(Debug, Clone)]
pub enum RowState {
    /// Not started yet.
    Queued,
    /// Being resolved and sent.
    Running,
    /// Ended, whatever its outcome.
    Done(Arc<RequestResult>),
}

/// One planned request of a run.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct RunRow {
    /// The request's item path.
    pub path: ItemPath,
    /// The request's name.
    pub name: String,
    /// The request's HTTP method.
    pub method: String,
    /// Where it stands.
    pub state: RowState,
    /// The zero-based data row it runs under; `None` in a run without a data file.
    pub iteration: Option<usize>,
    /// Its result came from "Re-run failed", folded into the run in place of the earlier one.
    pub rerun: bool,
    /// The saved call of an MCP item it runs; `None` for every other request.
    pub call: Option<RunCall>,
}

/// One saved call of an MCP item, as a run row names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunCall {
    /// The call's position in the item's saved calls.
    pub index: usize,
    /// The call's title, empty when it has none.
    pub title: String,
}

/// One request an idle runner will send, as the plan lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedRow {
    /// The request's item path.
    pub path: ItemPath,
    /// The request's name.
    pub name: String,
    /// The request's HTTP method.
    pub method: String,
    /// The saved call of an MCP item it runs; `None` for every other request.
    pub call: Option<RunCall>,
}

// The row's saved call: its index in the item and that call's title.
fn run_call(request: &RequestFile, call: Option<usize>) -> Option<RunCall> {
    let index = call?;
    let title = (request.mcp_calls().get(index)).map_or_else(String::new, |c| c.title.clone());
    Some(RunCall { index, title })
}

/// Where a run stands as a whole.
#[derive(Debug, Clone)]
pub enum RunState {
    /// Nothing started yet.
    Idle,
    /// Waiting for the collection actor's plan.
    Planning,
    /// The plan is running.
    Running,
    /// Every request ended; a cancelled run ends here too.
    Finished(Summary),
    /// Cancelled before the plan arrived.
    Cancelled,
    /// No run happened: a plan error, a closed collection or no HTTP client.
    Failed(String),
}

/// The failure shown when the collection never answers the plan.
pub const PLAN_UNANSWERED: &str = "the collection closed before the run was planned";

/// What a runner runs: one folder (or the whole collection at the root) or a selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunTarget {
    /// A folder, or `ItemPath::root()` for the whole collection.
    Scope(ItemPath),
    /// A selection of requests and folders, in the order given.
    Items(Vec<ItemPath>),
}

/// Which cookie jar a run reads and fills.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunCookies {
    /// The jar every send shares, as a manual send uses it.
    #[default]
    Shared,
    /// A jar of the run's own that starts empty.
    Empty,
    /// A jar of the run's own that starts as a copy of the shared one.
    Copy,
}

/// A runner tab's run of one folder, or of the whole collection at `ItemPath::root()`.
pub struct RunnerModel {
    workspace: Entity<Workspace>,
    root: PathBuf,
    target: RunTarget,
    bail: bool,
    delay_ms: u64,
    /// How many requests of an iteration the next run keeps in flight at once.
    parallel: usize,
    retries: u32,
    retry_delay_ms: u64,
    retry_unsafe: bool,
    fail_on_status: Option<StatusRule>,
    iteration_count: Option<usize>,
    tags: String,
    exclude_tags: String,
    /// Whether the next run keeps only requests that check something.
    tests_only: bool,
    data_file: Option<PathBuf>,
    run_cookies: RunCookies,
    keep_cookies: bool,
    keep_variables: bool,
    state: RunState,
    rows: Vec<RunRow>,
    // The plan's rows as the first data row runs them; each later data row repeats them.
    template: Vec<RunRow>,
    // Where each of this run's sends lands in `rows`, indexed as the run's own events count them.
    slots: Vec<usize>,
    // A re-run folds into the earlier rows: the run state it started from, and each row it
    // took over with what that row held, put back when the re-run never settles it.
    rerun_of: Option<RunState>,
    replaced: Vec<(usize, RunRow)>,
    iteration: usize,
    load_errors: Vec<String>,
    // Requests of a type the app cannot send yet, one note each, apart from real load errors.
    skipped: Vec<String>,
    // The same errors as (relative path, message), the shape the exported report carries.
    load_error_rows: Vec<(String, String)>,
    // The plan's skipped files in that shape, a note in the exported report.
    skipped_file_rows: Vec<(String, String)>,
    unsaved: Vec<String>,
    cancel: Option<CancelHandle>,
    // A prompt-variable or trust dialog is open for this run.
    waiting: bool,
    // The local-command question open for this run, withdrawn when the run is cancelled.
    asking: Option<(AnyWindowHandle, Question)>,
    // Why this run went out unchecked though contract checks are switched on.
    contract_note: Option<String>,
    task: Option<Task<()>>,
    // The saved plan with each request's effective tags and whether it checks anything,
    // unfiltered, and that filtered by the current tags and tests-only choice; refiltered on
    // every edit so typing never waits on the actor.
    planned: Vec<(PlannedRow, Vec<String>, bool)>,
    preview: Vec<PlannedRow>,
    preview_loaded: bool,
    // The chosen data file as last read: its rows, or why it cannot be read.
    data: Option<Result<IterationData, String>>,
    // The rows the shown run iterated over, which name its iteration headers.
    ran_data: Option<IterationData>,
    preview_task: Option<Task<()>>,
    // The parsed tags, exclude tags and data file the shown rows ran with.
    ran_with: RunChoice,
    // Each planned request's file by path, for the kind and the method of a finished send.
    run_files: HashMap<ItemPath, RequestFile>,
    // The secrets every planned request substitutes, found before the first one goes out: a
    // response or a failed URL can hold a secret that only another request of the run knows.
    run_secrets: Vec<String>,
    // Each row (as an index into `rows`) waiting out the pause before a retry, with the attempt
    // about to start and the most there may be; a parallel run can have several at once.
    retrying: HashMap<usize, (u32, u32)>,
    // What the last fresh run kept of its own, so "Re-run failed" continues it: its jar and
    // whether that goes back into the shared one, and its forked variables.
    own_jar: Option<(Arc<CookieJar>, bool)>,
    fork_run: bool,
    forked: Option<VarContext>,
    // The own jar's cookies as this pass started, so keeping writes back only what it changed.
    jar_before: Vec<CookieInfo>,
    // Cancel was pressed while this pass was sending, so its cookies are not kept.
    cancelled: bool,
}

// The plan run `n` at a time, or why it cannot be, with the way back to a sequential run.
fn parallel_plan(
    plan: apinata_core::RunPlan,
    n: usize,
    ctx: &VarContext,
    scripts: bool,
) -> Result<apinata_core::RunPlan, String> {
    plan.parallel(n, ctx, scripts)
        .map_err(|e| format!("{e}; set Parallel to 1 to run it in turn"))
}

type RunChoice = (
    Vec<String>,
    Vec<String>,
    Option<PathBuf>,
    u64,
    bool,
    Option<usize>,
    (u32, u64, bool),
    Option<StatusRule>,
    bool,
    usize,
);

impl RunnerModel {
    /// An idle runner for `target` in the collection at `root`.
    pub fn new(workspace: Entity<Workspace>, root: PathBuf, target: ItemPath) -> Self {
        Self::with_target(workspace, root, RunTarget::Scope(target))
    }

    /// An idle runner for a selection of items in the collection at `root`.
    pub fn for_items(workspace: Entity<Workspace>, root: PathBuf, items: Vec<ItemPath>) -> Self {
        Self::with_target(workspace, root, RunTarget::Items(items))
    }

    fn with_target(workspace: Entity<Workspace>, root: PathBuf, target: RunTarget) -> Self {
        RunnerModel {
            workspace,
            root,
            target,
            bail: false,
            delay_ms: 0,
            parallel: 1,
            retries: 0,
            retry_delay_ms: 0,
            retry_unsafe: false,
            fail_on_status: None,
            iteration_count: None,
            tags: String::new(),
            exclude_tags: String::new(),
            tests_only: false,
            data_file: None,
            run_cookies: RunCookies::Shared,
            keep_cookies: false,
            keep_variables: true,
            state: RunState::Idle,
            rows: Vec::new(),
            template: Vec::new(),
            slots: Vec::new(),
            rerun_of: None,
            replaced: Vec::new(),
            iteration: 0,
            load_errors: Vec::new(),
            skipped: Vec::new(),
            load_error_rows: Vec::new(),
            skipped_file_rows: Vec::new(),
            unsaved: Vec::new(),
            cancel: None,
            waiting: false,
            asking: None,
            contract_note: None,
            task: None,
            planned: Vec::new(),
            preview: Vec::new(),
            preview_loaded: false,
            data: None,
            ran_data: None,
            preview_task: None,
            ran_with: Default::default(),
            run_files: HashMap::new(),
            run_secrets: Vec::new(),
            retrying: HashMap::new(),
            own_jar: None,
            jar_before: Vec::new(),
            cancelled: false,
            fork_run: false,
            forked: None,
        }
    }

    /// The collection root.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The selected environment of the runner's collection.
    pub fn selected_environment(&self, cx: &App) -> Option<String> {
        self.workspace.read(cx).selected_environment(&self.root, cx)
    }

    /// The workspace the runner reads its collection and environments from.
    pub fn workspace(&self) -> &Entity<Workspace> {
        &self.workspace
    }

    /// The global environment a run would use, whether a profile or a workspace one.
    pub fn effective_global(&self, cx: &App) -> Option<String> {
        self.workspace
            .read(cx)
            .effective_global()
            .map(|(_, name)| name)
    }

    /// What this runner runs.
    pub fn target(&self) -> &RunTarget {
        &self.target
    }

    /// Whether the next run stops after its first failed or errored request.
    pub fn bail(&self) -> bool {
        self.bail
    }

    /// Sets bail for the next run.
    pub fn set_bail(&mut self, bail: bool, cx: &mut Context<Self>) {
        self.bail = bail;
        self.save_options(cx);
        cx.notify();
    }

    /// The pause between requests of the next run, in milliseconds.
    pub fn delay_ms(&self) -> u64 {
        self.delay_ms
    }

    /// Sets the pause between requests for the next run.
    pub fn set_delay_ms(&mut self, ms: u64, cx: &mut Context<Self>) {
        self.delay_ms = ms;
        self.save_options(cx);
        cx.notify();
    }

    /// How many requests of an iteration the next run keeps in flight at once; 1 sends them in turn.
    pub fn parallel(&self) -> usize {
        self.parallel
    }

    /// Sets the next run's parallel degree, held to 1 to [`MAX_PARALLEL`].
    pub fn set_parallel(&mut self, n: usize, cx: &mut Context<Self>) {
        self.parallel = n.clamp(1, MAX_PARALLEL);
        self.save_options(cx);
        cx.notify();
    }

    /// The extra attempts the next run gives a request that fails in transit; 0 turns retries off.
    pub fn retries(&self) -> u32 {
        self.retries
    }

    /// Sets the retries of the next run.
    pub fn set_retries(&mut self, retries: u32, cx: &mut Context<Self>) {
        self.retries = retries;
        self.save_options(cx);
        cx.notify();
    }

    /// The pause before each retry of the next run, in milliseconds.
    pub fn retry_delay_ms(&self) -> u64 {
        self.retry_delay_ms
    }

    /// Sets the pause before each retry for the next run.
    pub fn set_retry_delay_ms(&mut self, ms: u64, cx: &mut Context<Self>) {
        self.retry_delay_ms = ms;
        self.save_options(cx);
        cx.notify();
    }

    /// Whether the next run also retries POST and PATCH.
    pub fn retry_unsafe(&self) -> bool {
        self.retry_unsafe
    }

    /// Sets whether the next run also retries POST and PATCH.
    pub fn set_retry_unsafe(&mut self, on: bool, cx: &mut Context<Self>) {
        self.retry_unsafe = on;
        self.save_options(cx);
        cx.notify();
    }

    /// The reply statuses that fail a request in the next run; `None`, the default, judges none.
    pub fn fail_on_status(&self) -> Option<StatusRule> {
        self.fail_on_status
    }

    /// Sets which reply statuses fail a request in the next run.
    pub fn set_fail_on_status(&mut self, rule: Option<StatusRule>, cx: &mut Context<Self>) {
        self.fail_on_status = rule;
        self.save_options(cx);
        cx.notify();
    }

    /// The iteration count of the next run; `None`, the default, adds no limit.
    pub fn iteration_count(&self) -> Option<usize> {
        self.iteration_count
    }

    /// Sets the iteration count of the next run, `None` for no limit; zero becomes one.
    pub fn set_iteration_count(&mut self, n: Option<usize>, cx: &mut Context<Self>) {
        self.iteration_count = n.map(|n| n.max(1));
        self.save_options(cx);
        cx.notify();
    }

    /// The comma-separated tags the next run keeps, as typed.
    pub fn tags(&self) -> &str {
        &self.tags
    }

    /// Sets the tags the next run keeps.
    pub fn set_tags(&mut self, text: String, cx: &mut Context<Self>) {
        self.tags = text;
        self.refilter();
        cx.notify();
    }

    /// The tags and exclude tags as the filter the next run narrows by.
    pub fn tag_filter(&self) -> TagFilter {
        TagFilter::new(
            TagFilter::parse_list(&self.tags),
            TagFilter::parse_list(&self.exclude_tags),
        )
    }

    /// Whether the next run keeps only requests that check something.
    pub fn tests_only(&self) -> bool {
        self.tests_only
    }

    /// Sets whether the next run keeps only requests that check something.
    pub fn set_tests_only(&mut self, on: bool, cx: &mut Context<Self>) {
        self.tests_only = on;
        self.refilter();
        cx.notify();
    }

    /// The comma-separated tags the next run skips, as typed.
    pub fn exclude_tags(&self) -> &str {
        &self.exclude_tags
    }

    /// Sets the tags the next run skips.
    pub fn set_exclude_tags(&mut self, text: String, cx: &mut Context<Self>) {
        self.exclude_tags = text;
        self.refilter();
        cx.notify();
    }

    /// Which cookie jar the next run reads and fills.
    pub fn run_cookies(&self) -> RunCookies {
        self.run_cookies
    }

    /// Sets which cookie jar the next run reads and fills.
    pub fn set_run_cookies(&mut self, cookies: RunCookies, cx: &mut Context<Self>) {
        self.run_cookies = cookies;
        self.save_options(cx);
        cx.notify();
    }

    /// Whether a run on its own jar puts its cookies into the shared jar when it finishes.
    pub fn keep_cookies(&self) -> bool {
        self.keep_cookies
    }

    /// Sets whether a run on its own jar puts its cookies into the shared jar.
    pub fn set_keep_cookies(&mut self, on: bool, cx: &mut Context<Self>) {
        self.keep_cookies = on;
        self.save_options(cx);
        cx.notify();
    }

    /// Whether variable values the next run sets stay in the collection; off, the run works
    /// on a copy of them that it drops.
    pub fn keep_variables(&self) -> bool {
        self.keep_variables
    }

    /// Sets whether variable values the next run sets stay in the collection.
    pub fn set_keep_variables(&mut self, on: bool, cx: &mut Context<Self>) {
        self.keep_variables = on;
        self.save_options(cx);
        cx.notify();
    }

    /// The CSV or JSON file whose rows the next run iterates over, if any.
    pub fn data_file(&self) -> Option<&Path> {
        self.data_file.as_deref()
    }

    /// Whether the data file is set but no longer exists.
    pub fn data_file_missing(&self) -> bool {
        self.data_file.as_deref().is_some_and(|p| !p.exists())
    }

    // The session key of this runner's options; a selection has none and is never remembered.
    fn saved_key(&self) -> Option<String> {
        match &self.target {
            RunTarget::Scope(item) => Some(item.as_str().to_owned()),
            RunTarget::Items(_) => None,
        }
    }

    /// Applies the options saved for this runner. Restoring writes nothing back, and a
    /// data file that has gone missing is kept so the view can say so.
    pub fn restore_options(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.saved_key() else { return };
        let saved = {
            let session = self.workspace.read(cx).session().read(cx).get();
            session
                .collections
                .get(&self.root)
                .and_then(|c| c.runners.get(&key))
                .cloned()
        };
        let Some(saved) = saved else { return };
        self.bail = saved.bail;
        self.delay_ms = saved.delay_ms;
        self.parallel = saved.parallel.unwrap_or(1).clamp(1, MAX_PARALLEL);
        self.retries = saved.retries;
        self.retry_delay_ms = saved.retry_delay_ms;
        self.retry_unsafe = saved.retry_unsafe;
        self.fail_on_status = saved.fail_on_status;
        self.iteration_count = saved.iteration_count.map(|n| n.max(1));
        self.data_file = saved.data_file;
        self.run_cookies = saved.run_cookies;
        self.keep_cookies = saved.keep_cookies;
        self.keep_variables = !saved.fork_variables;
        self.data = self.data_file.as_deref().map(read_data);
        cx.notify();
    }

    // Remembers the current options in the session; all-default options drop the entry.
    fn save_options(&self, cx: &mut Context<Self>) {
        let Some(key) = self.saved_key() else { return };
        if self.root.to_str().is_none() {
            return;
        }
        let options = SavedRunnerOptions {
            bail: self.bail,
            delay_ms: self.delay_ms,
            retries: self.retries,
            retry_delay_ms: self.retry_delay_ms,
            retry_unsafe: self.retry_unsafe,
            fail_on_status: self.fail_on_status,
            iteration_count: self.iteration_count,
            // The session file stores paths as strings, so a path that is not UTF-8 stays out.
            data_file: self.data_file.clone().filter(|p| p.to_str().is_some()),
            run_cookies: self.run_cookies,
            keep_cookies: self.keep_cookies,
            fork_variables: !self.keep_variables,
            parallel: (self.parallel > 1).then_some(self.parallel),
        };
        let session = self.workspace.read(cx).session().clone();
        let stored = session
            .read(cx)
            .get()
            .collections
            .get(&self.root)
            .and_then(|c| c.runners.get(&key));
        let wanted = (options != SavedRunnerOptions::default()).then_some(&options);
        if stored == wanted {
            return;
        }
        let root = self.root.clone();
        session.update(cx, |p, cx| {
            p.update(cx, |s| match wanted {
                Some(o) => {
                    s.collections
                        .entry(root)
                        .or_default()
                        .runners
                        .insert(key, o.clone());
                }
                None => {
                    if let Some(c) = s.collections.get_mut(&root) {
                        c.runners.remove(&key);
                    }
                }
            })
        });
    }

    /// Sets or clears the next run's data file.
    pub fn set_data_file(&mut self, path: Option<PathBuf>, cx: &mut Context<Self>) {
        self.data_file = path;
        // Read at once so the view can show its rows or its error before any Run.
        self.data = self.data_file.as_deref().map(read_data);
        self.save_options(cx);
        cx.notify();
    }

    /// Asks the actor for the saved plan (`Command::PlanSaved`) and keeps it for the preview.
    pub fn refresh_preview(&mut self, cx: &mut Context<Self>) {
        let (sent, answer) = self.send_plan(cx);
        if sent.is_none() {
            self.preview_task = None;
            return self.keep_plan(Vec::new(), cx);
        }
        // Replacing the task drops, and so cancels, an older refresh.
        self.preview_task = Some(cx.spawn(async move |this, cx| {
            let planned = match answer.recv().await {
                Ok(Ok(Planned { plan, .. })) => {
                    let tested: Vec<ItemPath> =
                        plan.clone().retain_tested().items().cloned().collect();
                    (plan.items())
                        .zip(plan.requests())
                        .zip(plan.calls())
                        .zip(plan.tags())
                        .map(|(((path, request), call), tags)| {
                            let row = PlannedRow {
                                path: path.clone(),
                                name: request.name().to_owned(),
                                method: request.method().to_owned(),
                                call: run_call(request, call),
                            };
                            (row, tags.to_vec(), tested.contains(path))
                        })
                        .collect()
                }
                _ => Vec::new(),
            };
            let _ = this.update(cx, |m, cx| m.keep_plan(planned, cx));
        }));
    }

    // Asks the actor for the saved plan of the target; `None` means the collection is gone.
    fn send_plan(&self, cx: &mut Context<Self>) -> (Option<u64>, PlanAnswer) {
        run_prep::send_plan(
            &self.workspace,
            &self.root,
            &self.target,
            PlanOptions::new()
                .grpc(true)
                .mcp(McpPlan::new().stdio(true)),
            cx,
        )
    }

    /// The kept plan under the current tags and exclude tags, in run order.
    pub fn preview(&self) -> &[PlannedRow] {
        &self.preview
    }

    /// The data rows each request runs for, when a readable data file is set: its rows
    /// capped by the iteration count.
    pub fn preview_rounds(&self) -> Option<usize> {
        match &self.data {
            Some(Ok(data)) => Some(iteration_total(Some(data), self.iteration_count)),
            _ => None,
        }
    }

    /// The chosen data file's row count and its first row's column names, when it reads.
    pub fn data_summary(&self) -> Option<(usize, Vec<&str>)> {
        let Some(Ok(data)) = &self.data else {
            return None;
        };
        let columns = (data.row(0).unwrap_or_default().iter())
            .map(|(column, _)| column.as_str())
            .collect();
        Some((data.len(), columns))
    }

    /// Why the chosen data file cannot be read, as Run would report it.
    pub fn data_error(&self) -> Option<&str> {
        match &self.data {
            Some(Err(why)) => Some(why),
            _ => None,
        }
    }

    /// The data row the shown run bound for iteration `index`, as (column, value) pairs.
    pub fn iteration_row(&self, index: usize) -> Option<&[(String, String)]> {
        self.ran_data.as_ref()?.row(index)
    }

    /// Whether the saved plan has arrived at least once, so the preview is not just empty.
    pub fn preview_loaded(&self) -> bool {
        self.preview_loaded
    }

    /// Whether the next run includes request `item`; the choice is shared by every runner of
    /// the collection.
    pub fn is_checked(&self, item: &ItemPath, cx: &App) -> bool {
        self.workspace.read(cx).run_checked(&self.root, item)
    }

    /// Includes `items` in, or leaves them out of, the next run of this collection's runners.
    pub fn set_checked(&mut self, items: &[ItemPath], on: bool, cx: &mut Context<Self>) {
        let root = self.root.clone();
        self.workspace
            .update(cx, |w, _| w.set_run_checked(&root, items, on));
        cx.notify();
    }

    /// The collection's folder names as the sidebar shows them, by item path.
    pub fn folder_names(&self, cx: &App) -> HashMap<String, String> {
        let Some(snapshot) = self.workspace.read(cx).snapshot(&self.root, cx) else {
            return HashMap::new();
        };
        (snapshot.content.rows.iter())
            .filter(|row| row.kind == crate::snapshot::RowKind::Folder)
            .map(|row| (row.path.as_str().to_owned(), row.name.clone()))
            .collect()
    }

    /// How many of the previewed requests are checked.
    pub fn checked_count(&self, cx: &App) -> usize {
        let unchecked = self.workspace.read(cx).run_unchecked(&self.root);
        // An MCP item previews one row per call but is checked as one item.
        let mut seen: Vec<&ItemPath> = Vec::new();
        for row in &self.preview {
            if !unchecked.contains(&row.path) && !seen.contains(&&row.path) {
                seen.push(&row.path);
            }
        }
        seen.len()
    }

    fn keep_plan(&mut self, planned: Vec<(PlannedRow, Vec<String>, bool)>, cx: &mut Context<Self>) {
        self.planned = planned;
        self.preview_loaded = true;
        self.refilter();
        cx.notify();
    }

    fn refilter(&mut self) {
        let filter = self.tag_filter();
        self.preview = (self.planned.iter())
            .filter(|(_, tags, tested)| filter.matches(tags) && (*tested || !self.tests_only))
            .map(|(row, _, _)| row.clone())
            .collect();
    }

    /// Whether the shown rows ran with other tags, exclude tags, data file, delay, bail or retries
    /// than are set now.
    pub fn results_stale(&self) -> bool {
        !self.rows.is_empty() && self.ran_with != self.choice()
    }

    fn choice(&self) -> RunChoice {
        let tags = TagFilter::parse_list(&self.tags);
        let exclude = TagFilter::parse_list(&self.exclude_tags);
        (
            tags,
            exclude,
            self.data_file.clone(),
            self.delay_ms,
            self.bail,
            self.iteration_count,
            (self.retries, self.retry_delay_ms, self.retry_unsafe),
            self.fail_on_status,
            self.tests_only,
            self.parallel,
        )
    }

    /// The finished run as the report the CLI would write for it, or `None` until a run has
    /// finished. A request the run never reached has no result and is not in it.
    pub fn export_report(&self) -> Option<ResultsReport> {
        if !matches!(self.state, RunState::Finished(_)) {
            return None;
        }
        let results = self.rows.iter().filter_map(|row| match &row.state {
            RowState::Done(result) => Some(result.as_ref()),
            _ => None,
        });
        let report = ResultsReport::new(self.load_error_rows.clone(), results);
        Some(report.with_skipped_files(self.skipped_file_rows.clone()))
    }

    /// Whether a run is under way and has sent nothing yet.
    pub(crate) fn is_planning(&self) -> bool {
        matches!(self.state, RunState::Planning)
    }

    /// Whether the shown run stopped at its first failure.
    pub fn ran_with_bail(&self) -> bool {
        self.ran_with.4
    }

    /// The run's state.
    pub fn state(&self) -> &RunState {
        &self.state
    }

    /// The attempt about to start and the most there may be, for row `ix` while it waits out
    /// the pause before a retry; `None` otherwise.
    pub fn retrying(&self, ix: usize) -> Option<(u32, u32)> {
        self.retrying.get(&ix).copied()
    }

    /// The planned requests in run order.
    pub fn rows(&self) -> &[RunRow] {
        &self.rows
    }

    /// The plan's load errors as "{path relative to root}: {message}".
    pub fn load_errors(&self) -> &[String] {
        &self.load_errors
    }

    /// One note per request of a type the app cannot send yet, naming it as skipped, then one
    /// counting the requests a tests-only run left out.
    pub fn skipped(&self) -> &[String] {
        &self.skipped
    }

    /// Names of the requests in the run's scope that had unsaved edits when Run was pressed,
    /// in path order; the run sends their saved files instead.
    pub fn unsaved(&self) -> &[String] {
        &self.unsaved
    }

    /// Whether a run is planning or running.
    pub fn is_running(&self) -> bool {
        matches!(self.state, RunState::Planning | RunState::Running)
    }

    /// The run's "Not checked: <reason>" note; `None` when the run was checked or checking is
    /// off. Cleared when a run starts.
    pub fn contract_note(&self) -> Option<&str> {
        self.contract_note.as_deref()
    }

    /// Whether a prompt-variable or trust dialog is open for this run.
    pub fn is_waiting(&self) -> bool {
        self.waiting
    }

    /// The distinct request paths that failed in the finished run (see
    /// [`RequestResult::is_failure`]), in row order; empty until a run has finished.
    pub fn failed_items(&self) -> Vec<ItemPath> {
        if !matches!(self.state, RunState::Finished(_)) {
            return Vec::new();
        }
        let mut items: Vec<ItemPath> = Vec::new();
        for row in &self.rows {
            if let RowState::Done(result) = &row.state
                && result.is_failure()
                && !items.contains(&row.path)
            {
                items.push(row.path.clone());
            }
        }
        items
    }

    /// Starts a fresh run, clearing the last one's rows. Returns `false`, doing nothing,
    /// while a run is under way; failures to start become `Failed` states.
    /// With every previewed request unchecked there is nothing to run, and it does nothing.
    pub fn start(&mut self, cx: &mut Context<Self>) -> bool {
        if self.preview_loaded && !self.preview.is_empty() && self.checked_count(cx) == 0 {
            return false;
        }
        self.start_with(None, cx)
    }

    /// Runs again only the requests that failed in the finished run, with the same options
    /// and every data row for those requests, and folds each result into the run in place of
    /// the earlier one, marked as re-run. Returns `false`, doing nothing, while a run is under
    /// way or when nothing failed.
    pub fn rerun_failed(&mut self, cx: &mut Context<Self>) -> bool {
        let failed = self.failed_items();
        if self.is_running() || failed.is_empty() {
            return false;
        }
        self.start_with(Some(failed), cx)
    }

    // `only` narrows this one run to those items through core's plan selection; `start`
    // passes `None`, so a normal run is always the full plan.
    fn start_with(&mut self, only: Option<Vec<ItemPath>>, cx: &mut Context<Self>) -> bool {
        if self.is_running() {
            return false;
        }
        // A re-run keeps the earlier run's rows and load errors, which it folds into.
        self.rerun_of = only.is_some().then(|| self.state.clone());
        self.contract_note = None;
        if only.is_none() {
            self.rows.clear();
            self.load_errors.clear();
            self.skipped.clear();
            self.load_error_rows.clear();
            self.skipped_file_rows.clear();
        }
        self.ran_with = self.choice();
        (self.template, self.slots, self.replaced) = (Vec::new(), Vec::new(), Vec::new());
        self.iteration = 0;
        self.unsaved = self.unsaved_names(cx);
        // Run reads the file afresh, and the field's preview follows what it found.
        self.data = self.data_file.as_deref().map(read_data);
        let data = match self.data.clone().transpose() {
            Ok(data) => data,
            Err(why) => {
                self.finish(RunState::Failed(why), cx);
                return true;
            }
        };
        self.ran_data = data.clone();
        // A parallel run sends without pauses, so a delay would be silently dropped.
        if self.parallel > 1 && self.delay_ms > 0 {
            let why = "A parallel run cannot pause between requests: set the delay to 0, or \
                       Parallel to 1";
            self.finish(RunState::Failed(why.into()), cx);
            return true;
        }
        let filter = self.tag_filter();
        let Some(shared) = executor::shared(cx) else {
            self.finish(RunState::Failed("the HTTP client is not ready".into()), cx);
            return true;
        };
        if only.is_none() {
            self.choose_isolation(&shared, cx);
        }
        // Built from the current shared executor on every pass, so changed preferences apply.
        let exec = match &self.own_jar {
            Some((jar, _)) => Arc::new(shared.with_cookie_jar(Arc::clone(jar))),
            None => shared,
        };
        self.jar_before = (self.own_jar.as_ref()).map_or_else(Vec::new, |(jar, _)| jar.list());
        self.cancelled = false;
        let (fork_run, reuse) = (self.fork_run, self.forked.clone());
        let unchecked = self.workspace.read(cx).run_unchecked(&self.root);
        let (sent, answer) = self.send_plan(cx);
        if sent.is_none() {
            self.finish(RunState::Failed(PLAN_UNANSWERED.into()), cx);
            return true;
        }
        let cancel = CancelHandle::new();
        self.cancel = Some(cancel.clone());
        self.state = RunState::Planning;
        cx.notify();
        let (root, bail, delay) = (self.root.clone(), self.bail, self.delay_ms);
        let (retries, retry_delay, retry_unsafe) =
            (self.retries, self.retry_delay_ms, self.retry_unsafe);
        let count = self.iteration_count;
        let (fail_on_status, tests_only) = (self.fail_on_status, self.tests_only);
        let parallel = self.parallel;
        self.task = Some(cx.spawn(async move |this, cx| {
            // A reply channel that closes unanswered means the actor is gone.
            let planned = match answer.recv().await {
                Ok(Ok(planned)) => planned,
                Ok(Err(e)) => {
                    let failed = RunState::Failed(plan_message(&e));
                    return drop(this.update(cx, |m, cx| m.finish(failed, cx)));
                }
                Err(_) => {
                    let failed = RunState::Failed(PLAN_UNANSWERED.into());
                    return drop(this.update(cx, |m, cx| m.finish(failed, cx)));
                }
            };
            // Filtered first, so the script question and the rows see only the kept requests.
            let Planned { plan, context } = planned;
            // A forked run works on copies of the variables; its re-run plans afresh but keeps
            // working on those copies.
            let context = match (fork_run, reuse) {
                (true, Some(fork)) => context.with_variables_of(&fork),
                (true, None) => {
                    let fork = context.fork_variables();
                    let kept = fork.clone();
                    let _ = this.update(cx, |m, _| m.forked = Some(kept));
                    fork
                }
                (false, _) => context,
            };
            // Post-response variables rule a parallel run out whatever the answers, so that
            // is refused before anything is asked; scripts are judged once the gate decides.
            let plan = run_prep::narrow(plan, &filter, tests_only, &unchecked)
                .and_then(|plan| parallel_plan(plan, parallel, &context, false));
            let plan = match plan {
                Ok(plan) => plan,
                Err(why) => {
                    let failed = RunState::Failed(why);
                    return drop(this.update(cx, |m, cx| m.finish(failed, cx)));
                }
            };
            let mut planned = Planned {
                plan: match &only {
                    Some(items) => plan.retain_items(items),
                    None => plan,
                },
                context,
            };
            // One question covers every kept request: the union of their prompts in plan
            // order. A cancel here, by button or by `cancel()`, starts nothing.
            let (scanned, labels) = cx.update(|cx| run_prep::scan_labels(planned, cx)).await;
            planned = scanned;
            if !this.read_with(cx, |m, _| m.is_planning()).unwrap_or(false) {
                return;
            }
            if !labels.is_empty() {
                let memory = this
                    .update(cx, |m, cx| m.workspace.read(cx).prompt_memory(&root, cx))
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                let _ = this.update(cx, |m, cx| m.wait(true, cx));
                let Some(answers) = prompt_answers(labels, memory, cx).await else {
                    return drop(this.update(cx, |m, cx| m.finish(RunState::Cancelled, cx)));
                };
                let _ = this.update(cx, |m, cx| m.wait(false, cx));
                planned.context = planned.context.with_prompt_values(answers);
            }
            // Requests that inherit their timeout take the Preferences default.
            if let Ok(context) = this.update(cx, |_, cx| {
                settings::with_send_settings(&planned.context, cx)
            }) {
                planned.context = context;
            }
            let Gated { scripts, admitted } = match prepare(root.clone(), &planned, cx) {
                Prepared::Ready(gated) => gated,
                Prepared::Ask(question) => {
                    let _ = this.update(cx, |m, cx| m.wait(true, cx));
                    let gated = question.ask(cx).await;
                    let _ = this.update(cx, |m, cx| m.wait(false, cx));
                    gated
                }
            };
            let Planned { plan, context } = planned;
            let plan = match parallel_plan(plan, parallel, &context, scripts.is_enabled()) {
                Ok(plan) => plan,
                Err(why) => {
                    let failed = RunState::Failed(why);
                    return drop(this.update(cx, |m, cx| m.finish(failed, cx)));
                }
            };
            let planned = Planned { plan, context };
            // Stdio lines are resolved per data row off the main thread, and every line not
            // stored as Always is asked about once; nothing spawns before the answer.
            let (trust, window) = cx.update(|cx| {
                let trust = cx
                    .try_global::<AppState>()
                    .and_then(|s| s.approvals.read(cx).script_trust().map(Path::to_path_buf));
                (trust, dialog_window(cx))
            });
            let scripts_on = scripts.is_enabled();
            let (mut planned, launches) = cx
                .background_executor()
                .spawn({
                    let (root, trust, data) = (root.clone(), trust.clone(), data.clone());
                    async move {
                        let launches = pending_launches(
                            &planned.plan,
                            &planned.context,
                            data.as_ref(),
                            count,
                            &root,
                            trust.as_deref(),
                            scripts_on,
                        );
                        (planned, launches)
                    }
                })
                .await;
            let mut remember_note = None;
            let approved = if launches.ask.is_empty() && launches.hidden.is_empty() {
                approved_for(RunLaunchAnswer::ThisRun, &launches)
            } else {
                let fail = |this: &WeakEntity<Self>, cx: &mut AsyncApp| {
                    let why = "Running local commands needs approval in a window";
                    drop(this.update(cx, |m, cx| m.finish(RunState::Failed(why.into()), cx)));
                };
                let Some(window) = window else {
                    return fail(&this, cx);
                };
                let names: Vec<(ItemPath, String)> = (planned.plan.items().cloned())
                    .zip(planned.plan.requests().map(|r| r.name().to_owned()))
                    .collect();
                let name = |p: &ItemPath| {
                    (names.iter().find(|(q, _)| q == p))
                        .map_or_else(|| p.as_str().to_owned(), |(_, n)| n.clone())
                };
                let ask = run_ask(trust.is_some(), &launches);
                let (groups, notes) = (launch_groups(&launches, name), launch_notes(&launches));
                let question = ask.clone();
                let Ok((answer, asked)) =
                    window.update(cx, |_, w, cx| open_list(question, groups, notes, w, cx))
                else {
                    return fail(&this, cx);
                };
                let _ = this.update(cx, |m, cx| {
                    m.asking = Some((window, asked));
                    m.wait(true, cx);
                });
                // A withdrawn question drops its sender, so a closed channel is a Cancel.
                let index = answer.recv().await.ok();
                let _ = this.update(cx, |m, cx| {
                    m.asking = None;
                    m.wait(false, cx);
                });
                let picked = index.map_or(RunLaunchAnswer::Cancel, |i| run_answer_of(&ask, i));
                if picked == RunLaunchAnswer::Cancel || cancel.is_cancelled() {
                    return drop(this.update(cx, |m, cx| m.finish(RunState::Cancelled, cx)));
                }
                if picked == RunLaunchAnswer::Without {
                    let Planned { plan, context } = planned;
                    let plan = plan.skip_items(&declined_items(&launches), SKIP_NOTE);
                    planned = Planned { plan, context };
                }
                // Always stores exactly the listed lines; a failed write still runs them once.
                if let (RunLaunchAnswer::Always, Some(path)) = (picked, &trust) {
                    for line in &launches.ask {
                        if let Err(e) = mcp_launch::remember(path, &root, &line.target) {
                            remember_note = Some(format!(
                                "The approval could not be remembered: {e}. It covers this run only."
                            ));
                            break;
                        }
                    }
                }
                approved_for(picked, &launches)
            };
            // One description serves the whole run, resolved before its first request and
            // only when an HTTP request will be checked. A failed load leaves a note and the
            // run goes out unchecked.
            let http = (planned.plan.requests()).any(|r| r.kind() == RequestKind::Http);
            let workspace = this.read_with(cx, |m, _| m.workspace.clone()).ok();
            let contract = match workspace {
                Some(workspace) if http => {
                    let (contract, note) = resolve_contract(&workspace, &root, false, cx).await;
                    let _ = this.update(cx, |m, _| m.contract_note = note);
                    contract
                }
                _ => None,
            };
            // The secrets are gathered before the first request goes out. One that does not resolve
            // yet, for want of a data row or a token, adds none; its own result carries them later.
            let (planned, mut secrets) = cx.update(|cx| run_prep::scan_secrets(planned, cx)).await;
            if !this.read_with(cx, |m, _| m.is_planning()).unwrap_or(false) {
                return;
            }
            // One approved set serves the consent and the mid-run question, so a yes given
            // mid-run covers the later iterations' connects.
            let approved: Approved = Arc::new(Mutex::new(approved));
            let consent = run_consent(Arc::clone(&approved), root.clone(), trust.clone());
            // Unbounded: a full channel would refuse a question without asking it.
            let (ask_tx, ask_rx) = async_channel::unbounded::<MidRunAsk>();
            let mid = MidAsks {
                window,
                asks: ask_rx,
                approved,
                root: root.clone(),
                trust,
                cancel: cancel.clone(),
                declined: Mutex::default(),
            };
            let _ = this.update(cx, |m, cx| {
                m.template = planned
                    .plan
                    .items()
                    .zip(planned.plan.requests())
                    .zip(planned.plan.calls())
                    .map(|((path, request), call)| RunRow {
                        path: path.clone(),
                        name: request.name().to_owned(),
                        method: request.method().to_owned(),
                        state: RowState::Queued,
                        iteration: (data.is_some() || count.is_some()).then_some(0),
                        rerun: false,
                        call: run_call(request, call),
                    })
                    .collect();
                m.place(m.template.clone());
                m.run_files = (planned.plan.items().cloned())
                    .zip(planned.plan.requests().cloned())
                    .collect();
                // Another tab can set a secret after the job read a request, and a later response
                // can still hold it.
                extend_unique(&mut secrets, context_secrets(&planned.context));
                m.run_secrets = secrets;
                // A file the sidebar lists as a type the app cannot send is a skip, named as the
                // sidebar names it; anything else is a load error with its path.
                if m.rerun_of.is_some() {
                    m.state = RunState::Running;
                    return cx.notify();
                }
                let snapshot = m.workspace.read(cx).snapshot(&m.root, cx);
                let rows = snapshot.as_ref().map_or(&[][..], |s| &s.content.rows[..]);
                // A row the app cannot send names its kind; WebSocket and Socket.IO requests open but never
                // run, and MCP requests run only sequentially (parallel runs skip them with core's reason).
                let skip_note =
                    |r: &crate::snapshot::Row, e: &apinata_core::FileError| match r.unsupported {
                        Some(kind) => Some(kind.skip_note(&r.name)),
                        None => {
                            let view = snapshot.as_ref()?.content.requests.get(&r.path)?;
                            match view.kind {
                                apinata_core::RequestKind::Websocket => Some(format!(
                                    "{} (WebSocket) was skipped: WebSocket requests are not run",
                                    r.name
                                )),
                                apinata_core::RequestKind::Mcp => {
                                    Some(format!("{} (MCP) was skipped: {}", r.name, e.message()))
                                }
                                apinata_core::RequestKind::SocketIo => Some(format!(
                                    "{} (Socket.IO) was skipped: Socket.IO requests are not run",
                                    r.name
                                )),
                                _ => None,
                            }
                        }
                    };
                let (mut errors, mut skipped) = (Vec::new(), Vec::new());
                for e in planned.plan.load_errors() {
                    let row = rows.iter().find(|r| r.path.to_path(&m.root) == e.path());
                    match row.and_then(|r| skip_note(r, e)) {
                        Some(note) => skipped.push(note),
                        None => {
                            let path = e.path().strip_prefix(&m.root).unwrap_or(e.path());
                            errors.push(format!("{}: {}", path.display(), e.message()));
                        }
                    }
                }
                // A file the runner skips is a note, named as the sidebar names it when it can be.
                for e in planned.plan.skipped_files() {
                    let row = rows.iter().find(|r| r.path.to_path(&m.root) == e.path());
                    match row.and_then(|r| skip_note(r, e)) {
                        Some(note) => skipped.push(note),
                        None => {
                            let path = e.path().strip_prefix(&m.root).unwrap_or(e.path());
                            skipped.push(format!(
                                "{} was skipped: {}",
                                path.display(),
                                e.message()
                            ));
                        }
                    }
                }
                let dropped = planned.plan.untested_dropped();
                if dropped > 0 {
                    let noun = if dropped == 1 { "request" } else { "requests" };
                    skipped.push(format!("Skipped {dropped} {noun} without tests"));
                }
                (m.load_errors, m.skipped) = (errors, skipped);
                m.load_error_rows = report_rows(&m.root, planned.plan.load_errors());
                m.skipped_file_rows = report_rows(&m.root, planned.plan.skipped_files());
                m.state = RunState::Running;
                cx.notify();
            });
            if let Some(note) = remember_note {
                let _ = this.update(cx, |m, cx| {
                    m.skipped.push(note);
                    cx.notify();
                });
            }
            let mut opts = RunOptions::new()
                .mcp_consent(consent)
                .mcp_ask(run_mid_ask(ask_tx))
                .bail(bail)
                .scripts(scripts)
                .contract(contract)
                .delay(Duration::from_millis(delay))
                .retries(retries)
                .retry_delay(Duration::from_millis(retry_delay))
                .retry_unsafe(retry_unsafe)
                .fail_on_status(fail_on_status)
                .stream(
                    StreamLimits::new()
                        .max_duration(Some(Duration::from_secs(30)))
                        .max_events(Some(10_000)),
                );
            if let Some(data) = data {
                opts = opts.iterations(data);
            }
            if let Some(count) = count {
                opts = opts.iteration_count(count);
            }
            let (tx, rx) = async_channel::unbounded::<RunEvent>();
            let on_event = Box::new(move |event: RunEvent| drop(tx.try_send(event)));
            let run = cx.update(|cx| {
                let run =
                    apinata_core::run(planned.plan, planned.context, exec, opts, cancel, on_event);
                tokio_bridge::spawn(cx, run)
            });
            // The answering task lives exactly as long as the run; a question sent after it
            // is dropped finds the channel closed and is refused.
            let asks = cx.spawn({
                let this = this.clone();
                async move |cx| answer_mid_asks(this, mid, cx).await
            });
            drain(this, rx, cx).await;
            drop(run);
            drop(asks);
            admitted.save(cx).await;
        }));
        true
    }

    /// Cancels the run. While planning it is dropped at once and shows `Cancelled`; while
    /// running the remaining requests are cancelled and the run ends with its summary.
    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        match self.state {
            RunState::Planning => {
                self.task = None;
                if let Some((window, question)) = self.asking.take() {
                    close_question(window, question, cx);
                }
                self.finish(RunState::Cancelled, cx);
            }
            RunState::Running => {
                self.cancelled = true;
                if let Some(cancel) = &self.cancel {
                    cancel.cancel();
                }
                if let Some((window, question)) = self.asking.take() {
                    close_question(window, question, cx);
                }
            }
            _ => {}
        }
    }

    // A fresh run's cookie jar, chosen by the cookie option, and its variable choice; both are
    // kept so "Re-run failed" continues the same run.
    fn choose_isolation(&mut self, shared: &Executor, cx: &mut App) {
        self.fork_run = !self.keep_variables;
        self.forked = None;
        let jar = match self.run_cookies {
            RunCookies::Shared => None,
            RunCookies::Empty => Some(CookieJar::default()),
            RunCookies::Copy => {
                let jar = CookieJar::default();
                copy_cookies(
                    shared.cookies().list(),
                    &jar,
                    "copied into the run's jar",
                    cx,
                );
                Some(jar)
            }
        };
        self.own_jar = jar.map(|jar| (Arc::new(jar), self.keep_cookies));
    }

    // The dirty saved requests at or under any target item; a draft has no file, so no run
    // could include it. A folder prefix ends at a `/` so `users` never claims `users2/`.
    fn unsaved_names(&self, cx: &App) -> Vec<String> {
        let Some(snapshot) = self.workspace.read(cx).snapshot(&self.root, cx) else {
            return Vec::new();
        };
        let items: Vec<&ItemPath> = match &self.target {
            RunTarget::Scope(item) => vec![item],
            RunTarget::Items(items) => items.iter().collect(),
        };
        let covers = |p: &ItemPath| {
            items.iter().any(|t| {
                t.is_root() || p == *t || p.as_str().starts_with(&format!("{}/", t.as_str()))
            })
        };
        let mut dirty: Vec<_> = (snapshot.content.requests.iter())
            .filter(|(p, r)| r.dirty && !p.is_draft() && covers(p))
            .collect();
        dirty.sort_by(|a, b| a.0.as_str().cmp(b.0.as_str()));
        dirty.into_iter().map(|(_, r)| r.name.clone()).collect()
    }

    // Lays one data row's sends into `rows`. A normal run starts from no rows, so each is
    // appended; a re-run takes over the earlier row with the same request and data row.
    fn place(&mut self, fresh: Vec<RunRow>) {
        let rerun = self.rerun_of.is_some();
        let earlier: Vec<_> = self
            .rows
            .iter()
            .map(|r| (&r.path, r.iteration, r.call.as_ref().map(|c| c.index)))
            .collect();
        let again: Vec<_> = (fresh.iter())
            .map(|r| (&r.path, r.iteration, r.call.as_ref().map(|c| c.index)))
            .collect();
        let found = rerun_slots(&earlier, &again);
        for (row, slot) in fresh.into_iter().zip(found) {
            let row = RunRow { rerun, ..row };
            match slot.filter(|_| rerun) {
                Some(ix) => {
                    let earlier = std::mem::replace(&mut self.rows[ix], row);
                    self.replaced.push((ix, earlier));
                    self.slots.push(ix);
                }
                None => {
                    self.slots.push(self.rows.len());
                    self.rows.push(row);
                }
            }
        }
    }

    // Never drops `self.task`: the task itself calls this.
    fn finish(&mut self, state: RunState, cx: &mut Context<Self>) {
        // A row the re-run never sent or cancelled keeps the earlier run's result, and the
        // merged rows are recounted; a re-run cancelled before it started leaves the run as it was.
        for (ix, earlier) in std::mem::take(&mut self.replaced) {
            if !matches!(&self.rows[ix].state, RowState::Done(r) if r.is_settled()) {
                self.rows[ix] = earlier;
            }
        }
        let state = match (self.rerun_of.take(), state) {
            (Some(before), RunState::Finished(now)) => {
                let done = self.rows.iter().filter_map(|row| match &row.state {
                    RowState::Done(result) => Some(result.as_ref()),
                    _ => None,
                });
                // The stop still explains the run while a request it left unsent stays unsent.
                let earlier = match before {
                    RunState::Finished(s) => s.stop,
                    _ => None,
                };
                let mut summary = Summary::of(done);
                summary.stop = now.stop.or(earlier).filter(|_| summary.skipped > 0);
                RunState::Finished(summary)
            }
            (Some(before), RunState::Cancelled) => before,
            (_, state) => state,
        };
        // A pass on its own jar that ran to its end puts the cookies it set or changed into the
        // shared jar when asked to; cookies it deleted stay in the shared jar.
        if let (RunState::Finished(_), false, Some((jar, true)), Some(shared)) =
            (&state, self.cancelled, &self.own_jar, executor::shared(cx))
        {
            let changed = (jar.list().into_iter())
                .filter(|c| !self.jar_before.contains(c))
                .collect();
            copy_cookies(changed, shared.cookies(), "kept from the run", cx);
        }
        self.state = state;
        self.retrying.clear();
        self.cancel = None;
        self.waiting = false;
        // The run's requests and scripts may have changed the jar.
        executor::jar_changed(cx);
        cx.notify();
    }

    fn wait(&mut self, waiting: bool, cx: &mut Context<Self>) {
        self.waiting = waiting;
        cx.notify();
    }

    // Keeps a finished send as a run, or a network failure in the failure list. The store adds
    // the credentials the result carries, a token the run fetched included, to the run's own.
    fn record(&self, result: Arc<RequestResult>, cx: &App) {
        // History keeps HTTP sends only. The kind check also catches a gRPC or MCP call that
        // never started, which carries no outcome but would be filed as a failure.
        let file = self.run_files.get(&result.path);
        if result.grpc.is_some()
            || result.mcp.is_some()
            || file.is_some_and(|f| matches!(f.kind(), RequestKind::Grpc | RequestKind::Mcp))
        {
            return;
        }
        let secrets = self.run_secrets.clone();
        if result.response.is_none() {
            let method = file.map(|f| f.method().to_owned()).unwrap_or_default();
            let (item, origin) = (result.path.clone(), Some(last_response::RUN_ORIGIN.into()));
            let root = self.root.clone();
            last_response::record_failure(root, item, result, method, secrets, origin, cx);
            return;
        }
        let extra = SendExtra {
            request: None,
            origin: Some(last_response::RUN_ORIGIN.into()),
        };
        let item = result.path.clone();
        let _ = last_response::record(self.root.clone(), item, result, secrets, extra, cx);
    }

    /// Folds one event of the run into the rows; the run's own channel calls it.
    pub fn apply(&mut self, event: RunEvent, cx: &mut Context<Self>) {
        // Each later iteration gets its own queued copy of the plan's rows, so its events
        // never overwrite the rows of an earlier one.
        let at = |index: usize, m: &Self| {
            let sent = index + m.iteration * m.template.len();
            m.slots.get(sent).copied()
        };
        match event {
            RunEvent::Retrying {
                index, attempt, of, ..
            } => {
                if let Some(ix) = at(index, self) {
                    self.retrying.insert(ix, (attempt, of));
                }
            }
            RunEvent::IterationStarted { index, .. } => {
                self.retrying.clear();
                self.iteration = index;
                if index > 0 {
                    let fresh: Vec<RunRow> = (self.template.iter())
                        .map(|row| RunRow {
                            state: RowState::Queued,
                            iteration: Some(index),
                            ..row.clone()
                        })
                        .collect();
                    self.place(fresh);
                }
            }
            // A row's own start or finish ends its pause; other rows keep theirs.
            RunEvent::RequestStarted { index, .. } => {
                let ix = at(index, self);
                if let Some(ix) = ix {
                    self.retrying.remove(&ix);
                }
                if let Some(row) = ix.and_then(|ix| self.rows.get_mut(ix)) {
                    row.state = RowState::Running;
                }
            }
            RunEvent::RequestFinished { index, result } => {
                let ix = at(index, self);
                if let Some(ix) = ix {
                    self.retrying.remove(&ix);
                }
                // Every send is kept once, a re-run's included: a re-run that fails again is a
                // second send, so History lists it as its own, later row.
                self.record(Arc::clone(&result), cx);
                if let Some(row) = ix.and_then(|ix| self.rows.get_mut(ix)) {
                    row.state = RowState::Done(result);
                }
            }
            RunEvent::Finished { summary } => return self.finish(RunState::Finished(summary), cx),
            // A run's stdio session joins the app's live set, so quitting mid-run kills its child.
            RunEvent::McpStarted { session, .. } => {
                crate::mcp_launches::track_weak(session, &self.root, cx);
            }
            _ => {}
        }
        cx.notify();
    }
}

/// Each file as (path relative to `root`, message), slash-joined like the CLI, so the exported
/// report reads the same on every platform.
fn report_rows(root: &Path, files: &[apinata_core::FileError]) -> Vec<(String, String)> {
    (files.iter())
        .map(|e| {
            let rel = e.path().strip_prefix(root).unwrap_or(e.path());
            let path = (rel.components())
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            (path, e.message().to_owned())
        })
        .collect()
}

// Inserts `cookies` into `jar`, noting in the console each one the jar refuses, by name only.
fn copy_cookies(cookies: Vec<CookieInfo>, jar: &CookieJar, what: &str, cx: &mut App) {
    for cookie in cookies {
        let (name, domain) = (cookie.name.clone(), cookie.domain.clone());
        if let Err(e) = jar.insert(cookie) {
            let text = format!("Cookie {name} for {domain} was not {what}: {e}");
            crate::log_feed::ensure(cx).note("Runner", apinata_core::ConsoleLevel::Warn, &text);
        }
    }
}

// Reads and parses a data file: JSON when its extension is `.json` in any case, else CSV.
fn read_data(path: &Path) -> Result<IterationData, String> {
    let name = path
        .file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy();
    let fail = |why: String| format!("cannot read data file {name}: {why}");
    let text = std::fs::read_to_string(path).map_err(|e| fail(e.to_string()))?;
    let json = path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"));
    let parsed = if json {
        IterationData::from_json(&text)
    } else {
        IterationData::from_csv(&text)
    };
    parsed.map_err(|e| fail(e.to_string()))
}

/// What a run's mid-run questions are answered with.
pub struct MidAsks {
    /// The window the questions open in; `None` refuses every question.
    pub window: Option<AnyWindowHandle>,
    /// The run's questions.
    pub asks: async_channel::Receiver<MidRunAsk>,
    /// The run's approved lines, the set its consent reads.
    pub approved: Approved,
    /// The collection root.
    pub root: PathBuf,
    /// The trust file Always is stored in; `None` offers no Always.
    pub trust: Option<PathBuf>,
    /// The run's own handle, the one `RunnerModel::cancel` cancels.
    pub cancel: CancelHandle,
    /// Lines refused during this run; asked again, they are refused without a dialog.
    pub declined: Mutex<Vec<LaunchConsent>>,
}

/// Answers each question until the channel closes: `None` without opening when `cancel` is
/// cancelled, else the dialog's answer.
pub async fn answer_mid_asks(this: WeakEntity<RunnerModel>, job: MidAsks, cx: &mut AsyncApp) {
    while let Ok(MidRunAsk {
        target,
        rows,
        reply,
    }) = job.asks.recv().await
    {
        let consent = answer_mid_ask(&this, &job, &target, rows, cx).await;
        // The run may have moved on (cancelled), so nobody hearing the answer is fine.
        let _ = reply.send(consent);
    }
}

// One question: a cancelled run or a missing window refuses without opening. The cancel is
// checked again once the question is registered, since a cancel in between saw nothing to
// withdraw.
async fn answer_mid_ask(
    this: &WeakEntity<RunnerModel>,
    job: &MidAsks,
    target: &McpTarget,
    rows: Vec<LaunchRow>,
    cx: &mut AsyncApp,
) -> Option<LaunchConsent> {
    if job.cancel.is_cancelled() {
        return None;
    }
    // A line already declined or approved this run answers without a dialog.
    let known = LaunchConsent::for_collection(&job.root, target);
    if let Some(line) = &known {
        if job
            .declined
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(line)
        {
            return None;
        }
        if job
            .approved
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(line)
        {
            return known;
        }
    }
    let window = job.window?;
    let ask = mid_run_ask(job.trust.is_some(), &rows);
    let question = ask.clone();
    let (answer, asked) = window
        .update(cx, |_, w, cx| {
            mcp_launch_dialog::open(question, rows, w, cx)
        })
        .ok()?;
    let registered = this.update(cx, |m, _| m.asking = Some((window, asked.clone())));
    if registered.is_err() || job.cancel.is_cancelled() {
        let _ = this.update(cx, |m, _| m.asking = None);
        cx.update(|cx| close_question(window, asked, cx));
        return None;
    }
    // A withdrawn question drops its sender, so a closed channel is a Cancel.
    let index = answer.recv().await.ok();
    let _ = this.update(cx, |m, _| m.asking = None);
    let picked = index.map_or(LaunchAnswer::Cancel, |i| mid_answer_of(&ask, i));
    if picked == LaunchAnswer::Cancel || job.cancel.is_cancelled() {
        // Only a real pick of Don't start it is remembered; a withdrawn question is not.
        if index.is_some() && !job.cancel.is_cancelled() {
            job.decline(known);
        }
        return None;
    }
    if let (LaunchAnswer::Always, Some(path)) = (picked, &job.trust) {
        match mcp_launch::remember(path, &job.root, target) {
            Ok(consent) => return Some(job.approve(consent)),
            Err(e) => {
                let note =
                    format!("The approval could not be remembered: {e}. It covers this run only.");
                let _ = this.update(cx, |m, cx| {
                    m.skipped.push(note);
                    cx.notify();
                });
            }
        }
    }
    LaunchConsent::for_collection(&job.root, target).map(|c| job.approve(c))
}

impl MidAsks {
    // A no joins the run's declined set once, so later iterations are refused silently.
    fn decline(&self, line: Option<LaunchConsent>) {
        let Some(line) = line else { return };
        let mut set = self.declined.lock().unwrap_or_else(PoisonError::into_inner);
        if !set.contains(&line) {
            set.push(line);
        }
    }

    // A yes joins the run's approved set, so later connects of the same line do not ask.
    fn approve(&self, consent: LaunchConsent) -> LaunchConsent {
        let mut set = self.approved.lock().unwrap_or_else(PoisonError::into_inner);
        if !set.contains(&consent) {
            set.push(consent.clone());
        }
        consent
    }
}

// The sender drops when the run ends, closing the channel; a run that dies before its
// Finished event must not leave the model Running.
async fn drain(
    this: WeakEntity<RunnerModel>,
    rx: async_channel::Receiver<RunEvent>,
    cx: &mut AsyncApp,
) {
    while let Ok(event) = rx.recv().await {
        let _ = this.update(cx, |m, cx| m.apply(event, cx));
    }
    let _ = this.update(cx, |m, cx| {
        if m.is_running() {
            m.finish(RunState::Failed("the run ended unexpectedly".into()), cx);
        }
    });
}
