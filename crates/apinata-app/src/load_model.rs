//! A runner tab's load test: plan the target as the runner does, run it as many virtual users
//! on the load runtime, show the figures as they arrive, and keep the final report.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::Duration;

use apinata_core::{
    CancelHandle, Executor, ItemPath, LoadError, LoadEvent, LoadLimits, LoadOptions, LoadReport,
    LoadSnapshot, PlanOptions, RunOptions, TagFilter,
};
use gpui_kit::{App, AsyncApp, Context, Entity, EntityId, Global, Task, WeakEntity};

use crate::command::Planned;
use crate::confirm::{self, Ask, Choice};
use crate::executor;
use crate::prompt_vars::prompt_answers;
use crate::run_prep;
use crate::runner_model::{PLAN_UNANSWERED, RunTarget};
use crate::script_gate::{Gated, Prepared, dialog_window, prepare};
use crate::send_model::plan_message;
use crate::settings;
use crate::tokio_bridge;
use crate::workspace::Workspace;

/// When a load run ends: after a time, or after a number of iterations across all users.
#[derive(Clone, Debug, PartialEq)]
pub enum LoadBound {
    /// Wall time, ramp-up included.
    Duration(Duration),
    /// Iterations in total across all users.
    Iterations(u64),
}

/// Where a load run stands.
#[derive(Clone, Debug)]
pub enum LoadState {
    /// Nothing started yet.
    Idle,
    /// Planning, answering prompts or asking about scripts.
    Planning,
    /// Asking consent for remote hosts.
    Confirming,
    /// The users are sending; `snapshot` is the latest figures.
    Running {
        /// The latest figures; `None` before the first tick.
        snapshot: Option<LoadSnapshot>,
        /// The users the run starts.
        users: usize,
        /// When the run ends.
        bound: LoadBound,
    },
    /// Cancelled; waiting for the partial report.
    Stopping {
        /// The figures when Cancel was pressed, then each later tick.
        snapshot: Option<LoadSnapshot>,
    },
    /// The run ended, cancelled or not.
    Finished(Box<LoadReport>),
    /// The run was refused or could not start.
    Failed(String),
}

/// The app's one load run: the id of the model holding it.
#[derive(Default)]
pub struct LoadSlot(pub Option<EntityId>);

impl Global for LoadSlot {}

/// The load panel's inputs and the state of its one run.
pub struct LoadModel {
    workspace: Entity<Workspace>,
    root: PathBuf,
    target: ItemPath,
    users: usize,
    bound: LoadBound,
    ramp_up: Duration,
    delay_ms: u64,
    remote_hosts: String,
    max_p95_ms: Option<u64>,
    max_p99_ms: Option<u64>,
    max_avg_ms: Option<u64>,
    max_error_pct: Option<f64>,
    min_rps: Option<f64>,
    state: LoadState,
    // Requests in the running plan, which an iteration bound's progress counts against.
    plan_requests: usize,
    cancel: Option<CancelHandle>,
    // Dropping this drops the run future on the load runtime, which stops every user.
    task: Option<Task<()>>,
    // Whether the release hook that frees the slot for a dropped model is in place.
    release_hooked: bool,
}

impl LoadModel {
    /// A model for a load test of `target` in the collection at `root`, with the defaults:
    /// 10 users for 30 seconds, no ramp-up and no delay.
    pub fn new(workspace: Entity<Workspace>, root: PathBuf, target: ItemPath) -> Self {
        Self {
            workspace,
            root,
            target,
            users: 10,
            bound: LoadBound::Duration(Duration::from_secs(30)),
            ramp_up: Duration::ZERO,
            delay_ms: 0,
            remote_hosts: String::new(),
            max_p95_ms: None,
            max_p99_ms: None,
            max_avg_ms: None,
            max_error_pct: None,
            min_rps: None,
            state: LoadState::Idle,
            plan_requests: 0,
            cancel: None,
            task: None,
            release_hooked: false,
        }
    }

    /// Whether no model holds the app's one load run.
    pub fn slot_free(cx: &App) -> bool {
        cx.try_global::<LoadSlot>().is_none_or(|s| s.0.is_none())
    }

    /// The virtual users to start.
    pub fn users(&self) -> usize {
        self.users
    }

    /// Sets the user count unchecked; core refuses a count out of range when the run starts.
    pub fn set_users(&mut self, n: usize, cx: &mut Context<Self>) {
        self.users = n;
        cx.notify();
    }

    /// When the run ends.
    pub fn bound(&self) -> &LoadBound {
        &self.bound
    }

    /// Sets when the run ends.
    pub fn set_bound(&mut self, b: LoadBound, cx: &mut Context<Self>) {
        self.bound = b;
        cx.notify();
    }

    /// How long the users take to all start.
    pub fn ramp_up(&self) -> Duration {
        self.ramp_up
    }

    /// Sets the ramp-up.
    pub fn set_ramp_up(&mut self, d: Duration, cx: &mut Context<Self>) {
        self.ramp_up = d;
        cx.notify();
    }

    /// Each user's pause between requests, in milliseconds.
    pub fn delay_ms(&self) -> u64 {
        self.delay_ms
    }

    /// Sets each user's pause between requests.
    pub fn set_delay_ms(&mut self, ms: u64, cx: &mut Context<Self>) {
        self.delay_ms = ms;
        cx.notify();
    }

    /// The Remote hosts field as typed.
    pub fn remote_hosts(&self) -> &str {
        &self.remote_hosts
    }

    /// Replaces the Remote hosts field.
    pub fn set_remote_hosts(&mut self, text: String, cx: &mut Context<Self>) {
        self.remote_hosts = text;
        cx.notify();
    }

    /// The 95th percentile latency limit in milliseconds.
    pub fn max_p95_ms(&self) -> Option<u64> {
        self.max_p95_ms
    }

    /// Sets or clears the 95th percentile latency limit.
    pub fn set_max_p95_ms(&mut self, v: Option<u64>, cx: &mut Context<Self>) {
        self.max_p95_ms = v;
        cx.notify();
    }

    /// The 99th percentile latency limit in milliseconds.
    pub fn max_p99_ms(&self) -> Option<u64> {
        self.max_p99_ms
    }

    /// Sets or clears the 99th percentile latency limit.
    pub fn set_max_p99_ms(&mut self, v: Option<u64>, cx: &mut Context<Self>) {
        self.max_p99_ms = v;
        cx.notify();
    }

    /// The mean latency limit in milliseconds.
    pub fn max_avg_ms(&self) -> Option<u64> {
        self.max_avg_ms
    }

    /// Sets or clears the mean latency limit.
    pub fn set_max_avg_ms(&mut self, v: Option<u64>, cx: &mut Context<Self>) {
        self.max_avg_ms = v;
        cx.notify();
    }

    /// The error rate limit as a percent, 0 to 100.
    pub fn max_error_pct(&self) -> Option<f64> {
        self.max_error_pct
    }

    /// Sets or clears the error rate limit, in percent.
    pub fn set_max_error_pct(&mut self, v: Option<f64>, cx: &mut Context<Self>) {
        self.max_error_pct = v;
        cx.notify();
    }

    /// The least completed requests per second the run must reach.
    pub fn min_rps(&self) -> Option<f64> {
        self.min_rps
    }

    /// Sets or clears the throughput limit.
    pub fn set_min_rps(&mut self, v: Option<f64>, cx: &mut Context<Self>) {
        self.min_rps = v;
        cx.notify();
    }

    /// The limits as core takes them; the error percent becomes a fraction here.
    pub fn limits(&self) -> LoadLimits {
        let ms = Duration::from_millis;
        let mut limits = LoadLimits::new();
        if let Some(v) = self.max_p95_ms {
            limits = limits.max_p95(ms(v));
        }
        if let Some(v) = self.max_p99_ms {
            limits = limits.max_p99(ms(v));
        }
        if let Some(v) = self.max_avg_ms {
            limits = limits.max_mean(ms(v));
        }
        if let Some(pct) = self.max_error_pct {
            limits = limits.max_error_rate(pct / 100.0);
        }
        if let Some(v) = self.min_rps {
            limits = limits.min_rps(v);
        }
        limits
    }

    /// Where the run stands.
    pub fn state(&self) -> &LoadState {
        &self.state
    }

    /// The requests one iteration of the current or last run sends.
    pub fn plan_requests(&self) -> usize {
        self.plan_requests
    }

    /// Whether a run is between Start and its end: planning, confirming, running or stopping.
    pub fn is_running(&self) -> bool {
        matches!(
            self.state,
            LoadState::Planning
                | LoadState::Confirming
                | LoadState::Running { .. }
                | LoadState::Stopping { .. }
        )
    }

    /// Starts a load run of the target narrowed by `filter` and `tests_only`; false while a
    /// run is already going. Every outcome, refusal included, lands in [`Self::state`].
    pub fn start(&mut self, filter: TagFilter, tests_only: bool, cx: &mut Context<Self>) -> bool {
        if self.is_running() {
            return false;
        }
        // One load run across the app: a slot held by another model refuses this start.
        let id = cx.entity_id();
        if cx
            .try_global::<LoadSlot>()
            .and_then(|s| s.0)
            .is_some_and(|h| h != id)
        {
            return false;
        }
        cx.set_global(LoadSlot(Some(id)));
        if !self.release_hooked {
            self.release_hooked = true;
            cx.on_release(move |_, cx| free_slot(id, cx)).detach();
        }
        let Some(exec) = executor::shared(cx) else {
            self.set_state(LoadState::Failed("the HTTP client is not ready".into()), cx);
            return true;
        };
        let unchecked = self.workspace.read(cx).run_unchecked(&self.root);
        let target = RunTarget::Scope(self.target.clone());
        // A load test leaves gRPC items out and says so in its skip notes.
        let load = PlanOptions::new().load_test(true);
        let (sent, answer) = run_prep::send_plan(&self.workspace, &self.root, &target, load, cx);
        if sent.is_none() {
            self.set_state(LoadState::Failed(PLAN_UNANSWERED.into()), cx);
            return true;
        }
        let cancel = CancelHandle::new();
        self.cancel = Some(cancel.clone());
        self.set_state(LoadState::Planning, cx);
        let root = self.root.clone();
        let (users, bound, ramp) = (self.users, self.bound.clone(), self.ramp_up);
        let delay = Duration::from_millis(self.delay_ms);
        let limits = self.limits();
        let typed = parse_hosts(&self.remote_hosts);
        self.task = Some(cx.spawn(async move |this, cx| {
            let planned = match answer.recv().await {
                Ok(Ok(planned)) => planned,
                Ok(Err(e)) => return fail(&this, plan_message(&e), cx),
                Err(_) => return fail(&this, PLAN_UNANSWERED.into(), cx),
            };
            let Planned { plan, context } = planned;
            let plan = match run_prep::narrow(plan, &filter, tests_only, &unchecked) {
                Ok(plan) => plan,
                Err(why) => return fail(&this, why, cx),
            };
            let mut planned = Planned { plan, context };
            // A cancelled prompt starts nothing and returns the panel to idle.
            let labels = run_prep::prompt_labels_of(&planned);
            if !labels.is_empty() {
                let memory = this
                    .update(cx, |m, cx| m.workspace.read(cx).prompt_memory(&root, cx))
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                let Some(answers) = prompt_answers(labels, memory, cx).await else {
                    return drop(this.update(cx, |m, cx| m.set_state(LoadState::Idle, cx)));
                };
                planned.context = planned.context.with_prompt_values(answers);
            }
            planned.context = cx.update(|cx| settings::with_send_settings(&planned.context, cx));
            // Consent comes before the script question, so a refused run records no trust.
            let question = |hosts: &[String]| load_hosts_ask(hosts, users, &bound, ramp);
            let hosts = match consent(&this, &planned, &exec, typed, question, cx).await {
                Ok(hosts) => hosts,
                Err(why) => {
                    let end = why.map_or(LoadState::Idle, LoadState::Failed);
                    return drop(this.update(cx, |m, cx| m.set_state(end, cx)));
                }
            };
            let Gated { scripts, admitted } = match prepare(root, &planned, cx) {
                Prepared::Ready(gated) => gated,
                Prepared::Ask(question) => question.ask(cx).await,
            };
            let load = match bound.clone() {
                LoadBound::Duration(d) => LoadOptions::new(users).duration(d),
                LoadBound::Iterations(n) => LoadOptions::new(users).iterations(n),
            }
            .ramp_up(ramp)
            .confirm_hosts(hosts)
            .limits(limits);
            let opts = RunOptions::new().delay(delay).scripts(scripts);
            let running = LoadState::Running {
                snapshot: None,
                users,
                bound,
            };
            let requests = planned.plan.requests().count();
            let begin = |m: &mut LoadModel, cx: &mut Context<LoadModel>| {
                m.plan_requests = requests;
                m.set_state(running, cx);
            };
            if this.update(cx, begin).is_err() {
                return;
            }
            // Ticks that find the channel full are dropped: the next one carries newer figures.
            let (tx, rx) = async_channel::bounded::<LoadEvent>(16);
            let on_event = Box::new(move |event: LoadEvent| drop(tx.try_send(event)));
            let Planned { plan, context } = planned;
            let run = apinata_core::run_load(plan, context, exec, opts, load, cancel, on_event);
            let run = cx.update(|cx| tokio_bridge::spawn_load(cx, run));
            while let Ok(event) = rx.recv().await {
                if this.update(cx, |m, cx| m.apply(event, cx)).is_err() {
                    return;
                }
            }
            let end = match run.await {
                Ok(Ok(report)) => LoadState::Finished(Box::new(report)),
                // Hosts seen only after a token fetch or redirect missed the consent dialog, so
                // the person confirms them in the panel and starts over.
                Ok(Err(e @ LoadError::UnconfirmedHosts { .. })) => LoadState::Failed(format!(
                    "{e}. Add these hosts to Remote hosts and start again."
                )),
                Ok(Err(e)) => LoadState::Failed(e.to_string()),
                Err(_) => LoadState::Failed("the load run ended unexpectedly".into()),
            };
            admitted.save(cx).await;
            let _ = this.update(cx, |m, cx| m.set_state(end, cx));
        }));
        true
    }

    /// Cancels the run: before the users start it is dropped and the panel returns to idle;
    /// while they run they stop and the run ends with its partial report.
    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        match &self.state {
            LoadState::Planning | LoadState::Confirming => {
                self.task = None;
                self.cancel = None;
                self.set_state(LoadState::Idle, cx);
            }
            LoadState::Running { snapshot, .. } => {
                let snapshot = snapshot.clone();
                if let Some(cancel) = &self.cancel {
                    cancel.cancel();
                }
                self.set_state(LoadState::Stopping { snapshot }, cx);
            }
            _ => {}
        }
    }

    // `Started` fixes the user count and each tick replaces the figures; the report itself
    // comes from the run's result, so `Finished` is ignored.
    fn apply(&mut self, event: LoadEvent, cx: &mut Context<Self>) {
        match (&mut self.state, event) {
            (LoadState::Running { users, .. }, LoadEvent::Started { users: n }) => *users = n,
            (
                LoadState::Running { snapshot, .. } | LoadState::Stopping { snapshot },
                LoadEvent::Tick(now),
            ) => *snapshot = Some(now),
            _ => return,
        }
        cx.notify();
    }

    // Every way back to rest frees the app's load slot for another model.
    fn set_state(&mut self, state: LoadState, cx: &mut Context<Self>) {
        self.state = state;
        if !self.is_running() {
            free_slot(cx.entity_id(), cx);
        }
        cx.notify();
    }
}

// Frees the load slot only while `id` still holds it.
fn free_slot(id: EntityId, cx: &mut App) {
    if cx.try_global::<LoadSlot>().is_some_and(|s| s.0 == Some(id)) {
        cx.set_global(LoadSlot(None));
    }
}

fn fail(this: &WeakEntity<LoadModel>, why: String, cx: &mut AsyncApp) {
    let _ = this.update(cx, |m, cx| m.set_state(LoadState::Failed(why), cx));
}

/// Host names from the Remote hosts field: split on commas and whitespace, empties dropped,
/// duplicates removed, order kept.
pub fn parse_hosts(text: &str) -> Vec<String> {
    let mut seen = BTreeSet::new();
    text.split(|c: char| c == ',' || c.is_whitespace())
        .filter(|h| !h.is_empty() && seen.insert(*h))
        .map(str::to_owned)
        .collect()
}

/// The per-run consent question; Cancel is the default and the escape answer.
pub fn load_hosts_ask(hosts: &[String], users: usize, bound: &LoadBound, ramp: Duration) -> Ask {
    let n = hosts.len();
    let bound = match bound {
        LoadBound::Duration(d) => format!("for {} s", d.as_secs()),
        LoadBound::Iterations(i) => format!("for {i} iterations"),
    };
    let mut detail = String::new();
    for host in hosts {
        detail.push_str(host);
        detail.push('\n');
    }
    detail.push_str(&format!(
        "{users} users, {bound}, ramp-up {} s",
        ramp.as_secs()
    ));
    Ask {
        title: format!(
            "Send load to {n} remote host{}?",
            if n == 1 { "" } else { "s" }
        )
        .into(),
        detail: Some(detail.into()),
        choices: vec![
            Choice {
                id: "load-confirm-cancel",
                label: "Cancel".into(),
                danger: false,
            },
            Choice {
                id: "load-confirm-start",
                label: "Start load".into(),
                danger: true,
            },
        ],
        default: 0,
        cancel: 0,
    }
}

// Index of "Start load" in `load_hosts_ask`.
const START: usize = 1;

/// The remote hosts this run may reach, once the person agrees; `Err` holds why the run
/// failed, or `None` when it was refused and goes back to idle. Hosts are the plan's plus the
/// typed ones; with none to reach, nothing is asked.
async fn consent(
    this: &WeakEntity<LoadModel>,
    planned: &Planned,
    exec: &Executor,
    typed: Vec<String>,
    question: impl FnOnce(&[String]) -> Ask,
    cx: &mut AsyncApp,
) -> Result<Vec<String>, Option<String>> {
    let mut hosts: BTreeSet<String> =
        apinata_core::load_hosts(&planned.plan, &planned.context, exec.network())
            .into_iter()
            .collect();
    hosts.extend(typed);
    let hosts: Vec<String> = hosts.into_iter().collect();
    // The question would show the host, so a secret in one refuses the run outright.
    let secrets = planned.context.secret_values();
    let leaks = |h: &String| {
        secrets
            .iter()
            .any(|s| !s.is_empty() && h.contains(s.as_str()))
    };
    if hosts.iter().any(leaks) {
        return Err(Some(
            "a load run cannot reach a host taken from a secret variable".into(),
        ));
    }
    if hosts.is_empty() {
        return Ok(hosts);
    }
    let no_window = || Some("no window to ask for host consent in".to_owned());
    let Some(window) = cx.update(|cx| dialog_window(cx)) else {
        return Err(no_window());
    };
    if this
        .update(cx, |m, cx| m.set_state(LoadState::Confirming, cx))
        .is_err()
    {
        return Err(None);
    }
    let spec = question(&hosts);
    let Ok(answer) = window.update(cx, |_, window, cx| confirm::ask(spec, window, cx)) else {
        return Err(no_window());
    };
    match answer.recv().await {
        Ok(START) => Ok(hosts),
        _ => Err(None),
    }
}
