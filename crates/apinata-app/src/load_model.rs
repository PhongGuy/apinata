//! A runner tab's load test: plan the target as the runner does, run it as many virtual users
//! on the load runtime, show the figures as they arrive, and keep the final report.

use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::Duration;

use apinata_core::{
    CancelHandle, ItemPath, LoadError, LoadEvent, LoadLimits, LoadOptions, LoadPoint, LoadProfile,
    LoadReport, LoadSnapshot, LoadStage, PlanOptions, PlannedPoint, ProfileKind, RunOptions,
    TagFilter, load_secs,
};
use gpui_kit::{App, AsyncApp, Context, Entity, EntityId, Global, Task, WeakEntity};

use crate::command::Planned;
use crate::confirm::{self, Ask, Choice};
use crate::executor;
use crate::load_chart::{ChartPoint, Seen, latency_ms, users_text};
use crate::prompt_vars::prompt_answers;
use crate::run_prep;
use crate::runner_model::{PLAN_UNANSWERED, RunTarget};
use crate::script_gate::{Gated, Prepared, dialog_window, prepare};
use crate::send_model::plan_message;
use crate::settings;
use crate::tokio_bridge;
use crate::workspace::Workspace;

// The profile fields' labels, shared so a refusal names a field as the panel shows it.
pub(crate) const SPIKE_AT: &str = "Spike at (s)";
pub(crate) const SPIKE_FOR: &str = "Spike for (s)";
pub(crate) const RAMP_UP: &str = "Ramp-up (s)";
pub(crate) const HOLD: &str = "Hold (s)";

/// When a load run ends: after a time, or after a number of iterations across all users.
#[derive(Clone, Debug, PartialEq)]
pub enum LoadBound {
    /// Wall time, ramp-up included.
    Duration(Duration),
    /// Iterations in total across all users.
    Iterations(u64),
}

/// The optional fields of a spike or peak; `None` takes core's default.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProfileFields {
    /// The users outside the burst or peak.
    pub base_users: Option<usize>,
    /// When the spike starts.
    pub spike_at: Option<Duration>,
    /// How long the spike lasts.
    pub spike_for: Option<Duration>,
    /// How long the rise to the peak takes.
    pub rise: Option<Duration>,
    /// How long the peak holds.
    pub hold: Option<Duration>,
    /// How long the fall from the peak takes.
    pub fall: Option<Duration>,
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
        /// The buckets the run will have; empty when only iterations end it.
        planned: Vec<PlannedPoint>,
    },
    /// Cancelled; waiting for the partial report.
    Stopping {
        /// The figures when Cancel was pressed, then each later tick.
        snapshot: Option<LoadSnapshot>,
        /// The users the run started.
        users: usize,
        /// When the run would have ended.
        bound: LoadBound,
        /// The buckets the run would have had; empty when only iterations end it.
        planned: Vec<PlannedPoint>,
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
    profile: ProfileKind,
    ramp_up: Duration,
    profile_fields: ProfileFields,
    delay_ms: u64,
    remote_hosts: String,
    max_p95_ms: Option<u64>,
    max_p99_ms: Option<u64>,
    max_avg_ms: Option<u64>,
    max_error_pct: Option<f64>,
    min_rps: Option<f64>,
    state: LoadState,
    // The timeline points taken out of each tick, so the snapshot holds none.
    points: Vec<LoadPoint>,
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
    /// 10 users for 30 seconds, the fixed profile and no delay.
    pub fn new(workspace: Entity<Workspace>, root: PathBuf, target: ItemPath) -> Self {
        Self {
            workspace,
            root,
            target,
            users: 10,
            bound: LoadBound::Duration(Duration::from_secs(30)),
            profile: ProfileKind::Fixed,
            ramp_up: Duration::ZERO,
            profile_fields: ProfileFields::default(),
            delay_ms: 0,
            remote_hosts: String::new(),
            max_p95_ms: None,
            max_p99_ms: None,
            max_avg_ms: None,
            max_error_pct: None,
            min_rps: None,
            state: LoadState::Idle,
            points: Vec::new(),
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

    /// How the users rise and fall over the run.
    pub fn profile(&self) -> ProfileKind {
        self.profile
    }

    /// Picks the profile; the fields of the others keep their values but no longer count.
    pub fn set_profile(&mut self, kind: ProfileKind, cx: &mut Context<Self>) {
        self.profile = kind;
        cx.notify();
    }

    /// The spike and peak fields.
    pub fn profile_fields(&self) -> &ProfileFields {
        &self.profile_fields
    }

    /// Changes the spike and peak fields unchecked; core refuses a bad one when the run starts.
    pub fn edit_profile(&mut self, edit: impl FnOnce(&mut ProfileFields), cx: &mut Context<Self>) {
        edit(&mut self.profile_fields);
        cx.notify();
    }

    /// How long the users take to all start under the ramp-up profile.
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

    /// The run as core takes it: users, bound, the picked profile with only its own fields, and
    /// limits. Confirmed hosts are not part of it.
    pub fn options(&self) -> LoadOptions {
        let options = LoadOptions::new(self.users).limits(self.limits());
        let options = match self.bound {
            LoadBound::Duration(d) => options.duration(d),
            LoadBound::Iterations(n) => options.iterations(n),
        };
        let fields = &self.profile_fields;
        let set = |profile, value, with: fn(LoadProfile, Duration) -> LoadProfile| match value {
            Some(d) => with(profile, d),
            None => profile,
        };
        let based = |profile: LoadProfile| match fields.base_users {
            Some(n) => profile.base(n),
            None => profile,
        };
        match self.profile {
            ProfileKind::RampUp => options.ramp_up(self.ramp_up),
            ProfileKind::Spike => {
                let spike = based(LoadProfile::spike());
                let spike = set(spike, fields.spike_at, LoadProfile::at);
                options.profile(set(spike, fields.spike_for, LoadProfile::hold))
            }
            ProfileKind::Peak => {
                let peak = based(LoadProfile::peak());
                let peak = set(peak, fields.rise, LoadProfile::rise);
                let peak = set(peak, fields.hold, LoadProfile::hold);
                options.profile(set(peak, fields.fall, LoadProfile::fall))
            }
            ProfileKind::Fixed => options,
            // The panel has no field for any other kind; without stages core refuses it.
            _ => options.profile(LoadProfile::stages(Vec::new())),
        }
    }

    /// What the run would do as one sentence, or why core refuses it.
    pub fn preview(&self) -> Result<String, String> {
        match self.options().resolved_stages() {
            Ok(stages) => Ok(profile_text(&stages, &self.bound)),
            Err(e) => Err(refusal(&e)),
        }
    }

    /// Where the run stands.
    pub fn state(&self) -> &LoadState {
        &self.state
    }

    /// The points received in the current or last run, oldest first.
    pub fn points(&self) -> &[LoadPoint] {
        &self.points
    }

    /// What the chart shows: the plan before a run, the run so far and the plan ahead while it
    /// goes, and the report's timeline after it.
    pub fn figures(&self) -> Vec<ChartPoint> {
        match &self.state {
            // Both lists start at the first bucket and share its width, so the plan carries on
            // where the measured points stop.
            LoadState::Running { planned, .. } | LoadState::Stopping { planned, .. } => {
                let ahead = planned.get(self.points.len()..).unwrap_or_default();
                (self.points.iter().map(measured))
                    .chain(ahead.iter().map(unmeasured))
                    .collect()
            }
            LoadState::Finished(report) => report.timeline.points.iter().map(measured).collect(),
            _ => (self.options().planned_points())
                .map(|plan| plan.iter().map(unmeasured).collect())
                .unwrap_or_default(),
        }
    }

    /// Whether the finished run outlasted the buckets core keeps.
    pub fn figures_cut(&self) -> bool {
        matches!(&self.state, LoadState::Finished(report) if report.timeline.truncated)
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

    // Whether a run is under way that has asked for no consent and sent nothing yet.
    fn is_planning(&self) -> bool {
        matches!(self.state, LoadState::Planning)
    }

    /// Whether a run is under way and has sent nothing yet, waiting for consent included.
    pub(crate) fn is_unsent(&self) -> bool {
        matches!(self.state, LoadState::Planning | LoadState::Confirming)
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
        self.points.clear();
        // Settings core refuses fail here, before a plan, a prompt or a consent question.
        let options = self.options();
        let ahead = match options.planned_points() {
            Ok(ahead) => ahead,
            Err(e) => {
                self.set_state(LoadState::Failed(refusal(&e)), cx);
                return true;
            }
        };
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
        let (users, bound, kind) = (self.users, self.bound.clone(), self.profile);
        // The ramp the run really has: zero unless the ramp-up profile is picked.
        let ramp = options.shape().ramp_up;
        let delay = Duration::from_millis(self.delay_ms);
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
            let planned = Planned { plan, context };
            let (mut planned, labels) = cx.update(|cx| run_prep::scan_labels(planned, cx)).await;
            if !this.read_with(cx, |m, _| m.is_planning()).unwrap_or(false) {
                return;
            }
            // A cancelled prompt starts nothing and returns the panel to idle.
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
            // The prompt answers and the settings decide which hosts the plan reaches.
            // Another tab can replace a secret meanwhile, so the values from before count too.
            let known = planned.context.secret_values();
            let scan = cx.update(|cx| run_prep::scan_hosts(planned, &exec, cx));
            let (planned, mut hosts) = scan.await;
            if !this.read_with(cx, |m, _| m.is_planning()).unwrap_or(false) {
                return;
            }
            hosts.extend(typed);
            // Consent comes before the script question, so a refused run records no trust.
            let question = |hosts: &[String]| load_hosts_ask(hosts, users, &bound, kind, ramp);
            let hosts = match consent(&this, &planned, known, hosts, question, cx).await {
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
            let load = options.confirm_hosts(hosts);
            let opts = RunOptions::new().delay(delay).scripts(scripts);
            let running = LoadState::Running {
                snapshot: None,
                users,
                bound,
                planned: ahead,
            };
            let requests = planned.plan.requests().count();
            // The last look before the plan is handed over: a run ended meanwhile sends nothing.
            let begin = |m: &mut LoadModel, cx: &mut Context<LoadModel>| {
                if !m.is_unsent() {
                    return false;
                }
                m.plan_requests = requests;
                m.set_state(running, cx);
                true
            };
            if !this.update(cx, begin).unwrap_or(false) {
                return;
            }
            let (on_event, rx) = event_relay();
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
        match &mut self.state {
            LoadState::Planning | LoadState::Confirming => {
                self.task = None;
                self.cancel = None;
                self.set_state(LoadState::Idle, cx);
            }
            LoadState::Running {
                snapshot,
                users,
                bound,
                planned,
            } => {
                let stopping = LoadState::Stopping {
                    snapshot: snapshot.take(),
                    users: *users,
                    bound: bound.clone(),
                    planned: std::mem::take(planned),
                };
                if let Some(cancel) = &self.cancel {
                    cancel.cancel();
                }
                self.set_state(stopping, cx);
            }
            _ => {}
        }
    }

    // `Started` fixes the user count; each tick replaces the figures and adds its points. The
    // report comes from the run's result, so `Finished` is ignored.
    fn apply(&mut self, event: LoadEvent, cx: &mut Context<Self>) {
        match (&mut self.state, event) {
            (LoadState::Running { users, .. }, LoadEvent::Started { users: n }) => *users = n,
            (
                LoadState::Running { snapshot, .. } | LoadState::Stopping { snapshot, .. },
                LoadEvent::Tick(mut now),
            ) => {
                self.points.append(&mut now.points);
                *snapshot = Some(now);
            }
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

/// A run's event callback and the bounded channel it feeds. An event that finds the channel full
/// is dropped, but a tick's points wait for the next tick.
pub fn event_relay() -> (
    Box<dyn FnMut(LoadEvent) + Send>,
    async_channel::Receiver<LoadEvent>,
) {
    let (tx, rx) = async_channel::bounded(16);
    // Core caps a run's points, which bounds this too. Points still here at the end are in the
    // report, which is all the finished chart reads.
    let mut held: Vec<LoadPoint> = Vec::new();
    let relay = move |mut event: LoadEvent| {
        // Points that waited are older, so they go ahead of the tick's own.
        if let LoadEvent::Tick(now) = &mut event {
            held.append(&mut now.points);
            std::mem::swap(&mut held, &mut now.points);
        }
        if let Err(refused) = tx.try_send(event)
            && let LoadEvent::Tick(now) = refused.into_inner()
        {
            held = now.points;
        }
    };
    (Box::new(relay), rx)
}

fn measured(point: &LoadPoint) -> ChartPoint {
    ChartPoint {
        end: point.start.saturating_add(point.width),
        target: point.target_users,
        seen: Some(Seen {
            active: point.active_users,
            sent: point.counts.sent,
            error_pct: point.counts.error_rate() * 100.0,
            p95_ms: (point.latency.as_ref()).map(|l| latency_ms(l.p95)),
        }),
    }
}

fn unmeasured(point: &PlannedPoint) -> ChartPoint {
    ChartPoint {
        end: point.end,
        target: point.target_users,
        seen: None,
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

/// Why core refused the settings; a missing timing is named by its field in the panel.
pub fn refusal(e: &LoadError) -> String {
    let LoadError::ProfileTiming {
        option, profile, ..
    } = e
    else {
        return e.to_string();
    };
    let field = match *option {
        "at" => SPIKE_AT,
        "hold" if *profile == ProfileKind::Spike.as_str() => SPIKE_FOR,
        "hold" => HOLD,
        "rise" => RAMP_UP,
        _ => return e.to_string(),
    };
    format!("the {profile} profile needs {field} when the run has no duration")
}

/// The stages as one sentence that starts with a capital or a count. When they end before
/// `bound`, it closes with the users kept until then, or with the end of the run when none are
/// left.
pub fn profile_text(stages: &[LoadStage], bound: &LoadBound) -> String {
    let mut parts = Vec::new();
    let mut users = 0;
    let mut total = Duration::ZERO;
    for stage in stages {
        let (from, over) = (users, stage.duration());
        users = stage.users();
        total = total.saturating_add(over);
        // A stage without length is a step: it only sets the count the next part starts from.
        if over.is_zero() {
            continue;
        }
        let over = load_secs(over);
        parts.push(match users.cmp(&from) {
            Ordering::Equal => format!("{} for {over}", users_text(users)),
            Ordering::Greater => format!("rise from {from} to {} over {over}", users_text(users)),
            Ordering::Less => format!("fall from {from} to {users} users over {over}"),
        });
    }
    let until = match bound {
        LoadBound::Duration(d) => (total < *d).then(|| load_secs(*d)),
        LoadBound::Iterations(1) => Some("1 iteration is done".to_owned()),
        LoadBound::Iterations(n) => Some(format!("{n} iterations are done")),
    };
    if let Some(until) = until {
        // Core ends a run whose profile leaves no users, yet its iterations can run out first.
        parts.push(match (users, bound) {
            (0, LoadBound::Duration(_)) => "the run ends".to_owned(),
            (0, LoadBound::Iterations(_)) => format!("the run ends, or sooner once {until}"),
            (n, _) => format!("{} until {until}", users_text(n)),
        });
    }
    let mut text = parts.join(", then ");
    // A sentence that opens with a count has no letter to raise.
    if let Some(first) = text.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    text
}

/// The per-run consent question; Cancel is the default and the escape answer.
pub fn load_hosts_ask(
    hosts: &[String],
    users: usize,
    bound: &LoadBound,
    kind: ProfileKind,
    ramp: Duration,
) -> Ask {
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
    detail.push_str(&match kind {
        ProfileKind::Fixed | ProfileKind::RampUp => {
            format!("{users} users, {bound}, ramp-up {} s", ramp.as_secs())
        }
        kind => format!("up to {users} users, {bound}, {} profile", kind.as_str()),
    });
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
/// failed, or `None` when it was refused and goes back to idle. `hosts` are the plan's plus the
/// typed ones; with none to reach, nothing is asked. A host holding one of the `known` secrets or
/// one of the plan's current ones fails the run.
async fn consent(
    this: &WeakEntity<LoadModel>,
    planned: &Planned,
    known: Vec<String>,
    hosts: BTreeSet<String>,
    question: impl FnOnce(&[String]) -> Ask,
    cx: &mut AsyncApp,
) -> Result<Vec<String>, Option<String>> {
    let hosts: Vec<String> = hosts.into_iter().collect();
    // The question would show the host, so a secret in one refuses the run outright.
    let current = planned.context.secret_values();
    let leaks = |h: &String| {
        (known.iter().chain(&current)).any(|s| !s.is_empty() && h.contains(s.as_str()))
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
