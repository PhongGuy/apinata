//! Sending one request from a tab: plan it on the collection actor, run it on the tokio
//! bridge with the session's shared executor, and hold the outcome for the response pane.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use apinata_core::sse::SseEvent;
use apinata_core::{
    AssertionOutcome, CancelHandle, DraftSnapshot, ExecError, ExecutionMode, ItemPath, Outcome,
    RecheckRefused, RequestFile, RequestKind, RequestResult, Response, RunError, RunEvent,
    RunOptions, StreamLimits, VarContext, Verdict, known_secrets, recheck_assertions,
};
use gpui_kit::{
    App, AppContext as _, AsyncApp, Context, Entity, Global, Task, WeakEntity, WeakFocusHandle,
};

use crate::body_section;
use crate::command::{Command, PlanError, Planned};
use crate::contract_load::resolve_contract;
use crate::executor;
use crate::last_response::{self, KeptDigests, SendExtra, Stored};
use crate::live_stream::{EventTimes, LiveStream};
use crate::prompt_vars::{PromptMemory, prompt_answers};
use crate::run_prep::{self, PlanAnswer};
use crate::script_gate::{Gated, Prepared, prepare};
use crate::scrub;
use crate::settings;
use crate::tokio_bridge;
use crate::workspace::Workspace;

/// The note after a retry that loaded the description.
pub const CONTRACT_LOADED: &str = "Description loaded. Send again to check this response.";

/// Where a tab's send stands.
#[derive(Clone)]
pub enum SendState {
    /// Nothing sent yet.
    Idle,
    /// Planning or in flight.
    Sending,
    /// The final hop's headers arrived and its body is open; the data is in `SendModel::live`.
    Streaming,
    /// Cancelled before the run started.
    Cancelled,
    /// No run happened: a plan error, a closed collection or no HTTP client.
    Failed(String),
    /// The run reported a result, whatever its outcome.
    Done(Arc<RequestResult>),
}

/// Where a shown result came from when it was kept from an earlier run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Restored {
    /// When the kept response was saved.
    pub saved_at: SystemTime,
    /// Whether its body was too large to keep.
    pub body_dropped: bool,
    /// Whether a secret was scrubbed from its kept body.
    pub body_masked: bool,
    /// The places, among its headers, of the values a secret was scrubbed from.
    pub masked_headers: Vec<usize>,
    /// Keyed digests of those values' true text, when the send was kept with a key.
    pub header_digests: Option<KeptDigests>,
    /// Whether a hop of the send skipped the certificate check; a kept response has no hops.
    pub tls_unverified: bool,
    /// Whether its HTML preview shows no secret; a locked one shows the masked source.
    pub preview_clean: bool,
}

/// One tab's send: at most one at a time, cancellable while planning or in flight.
pub struct SendModel {
    workspace: Entity<Workspace>,
    state: SendState,
    cancel: Option<CancelHandle>,
    running: bool,
    // A prompt-variable or trust dialog is open for this send.
    waiting: bool,
    task: Option<Task<()>>,
    since: Option<Instant>,
    keep_as: Option<(PathBuf, ItemPath)>,
    // The method of the send's request, for the failure list.
    method: String,
    // The secrets the send's context held once its prompts were answered. A later wait can
    // outlast one, and the result knows only those of the exchange itself.
    secrets: Vec<String>,
    // The scrub set of the send on screen, for comparing it with a kept one; empty when the
    // shown result was kept (already scrubbed).
    shown_secrets: Vec<String>,
    // A draft's request as planned, kept with its send once scrubbed.
    snapshot: Option<DraftSnapshot>,
    // The invalid-JSON note of the send in flight, then of the result it produced.
    pending_json_note: Option<String>,
    json_note: Option<SentNote>,
    // The same for the note saying why the send was not checked against the description.
    pending_contract_note: Option<String>,
    contract_note: Option<SentNote>,
    // A Retry of the description load; a press while it runs is ignored.
    contract_retry: Option<Task<()>>,
    restored: Option<Restored>,
    // The latest (state, restored) while an older kept send is shown, and that send's seq.
    stash: Option<(SendState, Option<Restored>)>,
    viewing: Option<u64>,
    // When the latest result arrived, and the same for the latest while an older send is shown.
    finished_at: Option<SystemTime>,
    latest_finished_at: Option<SystemTime>,
    // Sticky: the tab has sent or restored a kept result, so its response pane stays open.
    ever_shown: bool,
    // The collection root of the latest send, for the error block's environment.
    root: Option<PathBuf>,
    // The open response body; `Some` only while Streaming.
    live: Option<LiveStream>,
    // The send as it stood when the stream started, for the hops before it; `Some` with `live`.
    live_sent: Option<Arc<RequestResult>>,
    // The events the live view held when the stream ended, for a view until the final parse.
    ended_events: Vec<SseEvent>,
    // When each of those events arrived, so the finished view keeps their times.
    ended_times: EventTimes,
    // The run reported the end of the body, so Stop can no longer end just the read.
    body_ended: bool,
    // The seq the store kept a live result as, once it answers, and the wait for that answer.
    kept: Option<(std::sync::Weak<RequestResult>, last_response::KeptAs)>,
    kept_task: Option<Task<()>>,
    // The control the next send's sign-in dialog hands focus back to; each send takes it.
    sign_in_opener: Option<WeakFocusHandle>,
    // The result a re-check produced, so its script tests can say they are the send's.
    rechecked: Option<std::sync::Weak<RequestResult>>,
    // `Some` only while a re-check runs.
    recheck_task: Option<Task<()>>,
    // The newest re-check asked for while one runs.
    recheck_next: Option<WaitingRecheck>,
}

impl SendModel {
    /// An idle model sending through the collections open in `workspace`.
    pub fn new(workspace: Entity<Workspace>) -> Self {
        SendModel {
            workspace,
            state: SendState::Idle,
            cancel: None,
            running: false,
            waiting: false,
            task: None,
            since: None,
            keep_as: None,
            method: String::new(),
            secrets: Vec::new(),
            shown_secrets: Vec::new(),
            snapshot: None,
            pending_json_note: None,
            json_note: None,
            pending_contract_note: None,
            contract_note: None,
            contract_retry: None,
            restored: None,
            stash: None,
            viewing: None,
            finished_at: None,
            latest_finished_at: None,
            ever_shown: false,
            root: None,
            live: None,
            live_sent: None,
            ended_events: Vec::new(),
            ended_times: EventTimes::default(),
            body_ended: false,
            kept: None,
            kept_task: None,
            sign_in_opener: None,
            rechecked: None,
            recheck_task: None,
            recheck_next: None,
        }
    }

    /// Makes the next send's sign-in dialog, if it opens one, hand focus to `opener` on closing.
    pub fn sign_in_returns_to(&mut self, opener: Option<WeakFocusHandle>) {
        self.sign_in_opener = opener;
    }

    /// The workspace this model sends through.
    pub fn workspace(&self) -> &Entity<Workspace> {
        &self.workspace
    }

    /// The collection root of the latest send, if any.
    pub fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    /// Back to idle when an error or cancellation is shown (`Failed`, `Cancelled`, or `Done`
    /// with no response); a received response, whatever its status, and a send in flight stay.
    pub fn clear_error(&mut self, cx: &mut Context<Self>) {
        let stale = |state: &SendState| match state {
            SendState::Failed(_) | SendState::Cancelled => true,
            SendState::Done(r) => r.response.is_none(),
            SendState::Idle | SendState::Sending | SendState::Streaming => false,
        };
        // While an older kept send is shown, the failure waits in the stash for Back to latest.
        if let Some((latest, restored)) = &mut self.stash
            && stale(latest)
        {
            *latest = SendState::Idle;
            *restored = None;
            cx.notify();
        }
        if stale(&self.state) {
            self.finish(SendState::Idle, cx);
        }
    }

    /// Drops the shown result, back to `Idle`, because the request it answered was replaced.
    /// A send in flight is left alone.
    pub fn clear_result(&mut self, cx: &mut Context<Self>) {
        if self.is_sending() {
            return;
        }
        self.leave_history();
        self.restored = None;
        self.shown_secrets.clear();
        self.finish(SendState::Idle, cx);
    }

    /// Whether this tab has sent or restored a kept result; once true it never goes back.
    pub fn ever_shown(&self) -> bool {
        self.ever_shown
    }

    /// The current state.
    pub fn state(&self) -> &SendState {
        &self.state
    }

    /// Whether a send is planning or in flight, its body still arriving or not.
    pub fn is_sending(&self) -> bool {
        matches!(self.state, SendState::Sending | SendState::Streaming)
    }

    /// Whether a send is under way and its run has not started.
    pub fn is_planning(&self) -> bool {
        matches!(self.state, SendState::Sending) && !self.running
    }

    /// Whether the response headers are in and the body is still open.
    pub fn is_streaming(&self) -> bool {
        matches!(self.state, SendState::Streaming)
    }

    /// Whether the run reported the end of the open response body (only while streaming).
    pub fn body_ended(&self) -> bool {
        self.body_ended
    }

    /// The events the live view held when the last stream ended; empty otherwise.
    pub fn ended_events(&self) -> &[SseEvent] {
        &self.ended_events
    }

    /// When each event of the last ended stream arrived; empty otherwise.
    pub fn ended_times(&self) -> &EventTimes {
        &self.ended_times
    }

    /// The live view of a streaming body, if one is open.
    pub fn live(&self) -> Option<&LiveStream> {
        self.live.as_ref()
    }

    /// The streaming send as it stood at its final response's headers, with the hops before
    /// it, while the stream is open.
    pub fn live_sent(&self) -> Option<&Arc<RequestResult>> {
        self.live_sent.as_ref()
    }

    /// Whether a prompt-variable or trust dialog is open for this send.
    pub fn is_waiting(&self) -> bool {
        self.waiting
    }

    /// How long the current send has been under way; `None` while not sending or before the
    /// plan is handed to the run.
    pub fn elapsed(&self) -> Option<Duration> {
        self.since.map(|t| t.elapsed())
    }

    /// Sends `item` of the collection at `root` as a one-request run of its current draft.
    /// Returns `false`, doing nothing, while a send is already under way; failures to start
    /// become `Failed` states.
    pub fn send(&mut self, root: &Path, item: ItemPath, cx: &mut Context<Self>) -> bool {
        let key = last_response::keeps(root, &item).then(|| (root.to_path_buf(), item.clone()));
        self.send_keyed(root, item, key, cx)
    }

    /// Sends `item` as `send` does, keeping a response under `key` (a collection root and the
    /// item path it is stored as); `None` keeps nothing.
    pub fn send_keyed(
        &mut self,
        root: &Path,
        item: ItemPath,
        key: Option<(PathBuf, ItemPath)>,
        cx: &mut Context<Self>,
    ) -> bool {
        let opener = self.sign_in_opener.take();
        if self.is_sending() {
            return false;
        }
        let shown = self.shown();
        self.ever_shown = true;
        self.root = Some(root.to_path_buf());
        let draft = key.as_ref().is_some_and(|(_, k)| k.is_draft());
        self.keep_as = key;
        self.method = String::new();
        self.secrets = Vec::new();
        self.snapshot = None;
        self.pending_json_note = None;
        self.pending_contract_note = None;
        self.restored = None;
        self.leave_history();
        let Some(exec) = executor::shared(cx) else {
            self.finish(SendState::Failed("the HTTP client is not ready".into()), cx);
            return true;
        };
        let (reply, answer) = async_channel::bounded(1);
        let sent = self
            .workspace
            .update(cx, |w, cx| w.send(root, Command::Plan { item, reply }, cx));
        if sent.is_none() {
            self.finish(SendState::Failed("the collection is not open".into()), cx);
            return true;
        }
        let cancel = CancelHandle::new();
        self.cancel = Some(cancel.clone());
        self.state = SendState::Sending;
        self.since = None;
        cx.notify();
        let root = root.to_path_buf();
        self.task = Some(cx.spawn(async move |this, cx| {
            let mut planned = match await_plan(answer).await {
                Ok(planned) => planned,
                Err(msg) => {
                    return drop(this.update(cx, |m, cx| m.finish(SendState::Failed(msg), cx)));
                }
            };
            // Prompt variables are asked for once, before the scripts gate; Cancel sends nothing.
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
                    return drop(this.update(cx, |m, cx| m.put_back(shown, cx)));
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
            // Another tab can replace a secret while the description loads or a question is open.
            let secrets = context_secrets(&planned.context);
            // Read before the plan moves into the run.
            let file = planned.plan.requests().next();
            let method = file.map(|f| f.method().to_owned()).unwrap_or_default();
            let snapshot = file.filter(|_| draft).map(RequestFile::snapshot);
            let json_note = file.and_then(|f| body_section::sent_json_note(&f.body()));
            // Only an HTTP request is checked against the description. A description that
            // cannot be loaded leaves a note and never holds the send back.
            let http = file.is_some_and(|f| f.kind() == RequestKind::Http);
            let workspace = this.read_with(cx, |m, _| m.workspace.clone()).ok();
            let (contract, contract_note) = match workspace {
                Some(workspace) if http => resolve_contract(&workspace, &root, false, cx).await,
                _ => (None, None),
            };
            let _ = this.update(cx, |m, _| {
                m.method = method;
                m.secrets = secrets;
                m.snapshot = snapshot;
                m.pending_json_note = json_note;
                m.pending_contract_note = contract_note;
            });
            let Gated { scripts, admitted } = match prepare(root, &planned, cx) {
                Prepared::Ready(gated) => gated,
                Prepared::Ask(question) => {
                    let _ = this.update(cx, |m, cx| m.wait(true, cx));
                    question.ask(cx).await
                }
            };
            let (tx, rx) = async_channel::unbounded::<RunEvent>();
            let on_event = Box::new(move |event: RunEvent| drop(tx.try_send(event)));
            // The timer starts here, as the plan is handed to the run. This is also the last look:
            // a send ended meanwhile, or whose model is gone, sends nothing.
            let begin = |m: &mut SendModel, cx: &mut Context<SendModel>| {
                if !m.is_planning() {
                    return false;
                }
                m.running = true;
                m.waiting = false;
                m.since = Some(Instant::now());
                cx.notify();
                true
            };
            if !this.update(cx, begin).unwrap_or(false) {
                return;
            }
            let run = cx.update(|cx| {
                let opts = RunOptions::new()
                    .authorize(crate::oauth2_signin::authorize_options_from(opener, cx))
                    .execution_mode(ExecutionMode::Standalone)
                    .scripts(scripts)
                    .contract(contract)
                    .stream(StreamLimits::new());
                let run =
                    apinata_core::run(planned.plan, planned.context, exec, opts, cancel, on_event);
                tokio_bridge::spawn(cx, run)
            });
            drain(this, rx, cx).await;
            drop(run);
            admitted.save(cx).await;
        }));
        true
    }

    /// Cancels the send. While planning it is dropped at once and shows `Cancelled`; in
    /// flight the run is cancelled and reports its own `Cancelled` outcome.
    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        if !self.is_sending() {
            return;
        }
        if self.running {
            if let Some(cancel) = &self.cancel {
                cancel.cancel();
            }
        } else {
            self.task = None;
            self.finish(SendState::Cancelled, cx);
        }
    }

    /// Ends the open response body, keeping what arrived. Does nothing unless streaming. Once
    /// the run has reported the end of the body only post-response work is left, and Stop
    /// cancels it like any cancel.
    pub fn stop(&mut self, cx: &mut Context<Self>) {
        if !self.is_streaming() {
            return;
        }
        if self.body_ended {
            self.cancel(cx);
        } else if let Some(cancel) = &self.cancel {
            cancel.stop();
        }
    }

    /// Shows a run started elsewhere: `Sending` until its first request result, then each
    /// `RequestFinished` replaces the shown result, ending on the last; `Failed` if the
    /// channel closes without one. `cancel` has no effect on a followed run.
    pub fn follow(&mut self, events: async_channel::Receiver<RunEvent>, cx: &mut Context<Self>) {
        self.follow_with(events, None, cx);
    }

    /// Follows a run as `follow` does, with its `cancel` handle so `cancel` and `stop` reach it.
    pub fn follow_with(
        &mut self,
        events: async_channel::Receiver<RunEvent>,
        cancel: Option<CancelHandle>,
        cx: &mut Context<Self>,
    ) {
        self.cancel = cancel;
        self.ever_shown = true;
        self.state = SendState::Sending;
        self.since = Some(Instant::now());
        self.running = true;
        self.keep_as = None;
        self.restored = None;
        self.leave_history();
        cx.notify();
        self.task = Some(cx.spawn(async move |this, cx| drain(this, events, cx).await));
    }

    /// Shows `result` as `show` does, as a result of the collection at `root`, so the error
    /// block reads that collection's environment.
    pub fn show_at(&mut self, root: &Path, result: Arc<RequestResult>, cx: &mut Context<Self>) {
        self.root = Some(root.to_path_buf());
        self.show(result, cx);
    }

    /// Shows `result` as `Done`, dropping any send or followed run under way.
    pub fn show(&mut self, result: Arc<RequestResult>, cx: &mut Context<Self>) {
        let result = with_cut_head(result);
        self.ever_shown = true;
        self.task = None;
        self.keep_as = None;
        self.restored = None;
        self.shown_secrets.clear();
        self.leave_history();
        self.finish(SendState::Done(result), cx);
    }

    /// Shows a kept result as `Done` with its `Restored` facts; ignored unless the state is `Idle`.
    /// While an older send is shown over an `Idle` latest, it becomes the latest instead.
    pub fn restore(
        &mut self,
        result: Arc<RequestResult>,
        restored: Restored,
        cx: &mut Context<Self>,
    ) {
        if !self.ever_shown {
            self.ever_shown = true;
            cx.notify();
        }
        if let Some(stash) = &mut self.stash {
            if matches!(stash.0, SendState::Idle) {
                *stash = (SendState::Done(result), Some(restored));
            }
            return;
        }
        if !matches!(self.state, SendState::Idle) {
            return;
        }
        self.restored = Some(restored);
        self.shown_secrets.clear();
        self.track_restored(cx);
        self.finish(SendState::Done(result), cx);
    }

    /// Shows kept send `seq` read-only, keeping the latest to go back to; ignored while sending.
    /// The `newest` kept send is the latest itself when the latest is that live send, a kept
    /// result or nothing, so it is shown with nothing to go back to.
    pub fn view_kept(&mut self, seq: u64, stored: Stored, newest: bool, cx: &mut Context<Self>) {
        if self.is_sending() {
            return;
        }
        if newest {
            let (latest, restored) = match &self.stash {
                Some((state, restored)) => (state, restored.is_some()),
                None => (&self.state, self.restored.is_some()),
            };
            let live = match latest {
                SendState::Done(shown) => self.kept.as_ref().is_some_and(|(sent, kept)| {
                    !restored && kept.seq == seq && std::ptr::eq(sent.as_ptr(), Arc::as_ptr(shown))
                }),
                _ => false,
            };
            if live {
                self.back_to_latest(cx);
                return;
            }
            if restored || matches!(latest, SendState::Idle) {
                self.leave_history();
                self.latest_finished_at = None;
                self.show_stored(stored, cx);
                return;
            }
        }
        if self.stash.is_none() {
            self.stash = Some((self.state.clone(), self.restored.clone()));
            self.latest_finished_at = self.finished_at;
        }
        self.viewing = Some(seq);
        self.show_stored(stored, cx);
    }

    // Puts a kept send on screen with its kept-result facts.
    fn show_stored(&mut self, stored: Stored, cx: &mut Context<Self>) {
        self.restored = Some(Restored {
            saved_at: stored.saved_at,
            body_dropped: stored.body_dropped,
            body_masked: stored.body_masked,
            masked_headers: stored.masked_headers,
            header_digests: stored.header_digests,
            tls_unverified: stored.tls_unverified,
            preview_clean: stored.preview_clean,
        });
        self.shown_secrets.clear();
        self.track_restored(cx);
        self.finish(SendState::Done(Arc::new(stored.result)), cx);
    }

    /// Shows the latest again; does nothing unless an older send is shown.
    pub fn back_to_latest(&mut self, cx: &mut Context<Self>) {
        if let Some((state, restored)) = self.stash.take() {
            self.viewing = None;
            self.restored = restored;
            let latest = self.latest_finished_at.take();
            self.finish(state, cx);
            self.finished_at = latest;
        }
    }

    /// The kept send the store made of the live result on screen; `None` before the store
    /// answers, for a result it did not keep, and for a kept result shown from history.
    pub fn kept_as(&self) -> Option<last_response::KeptAs> {
        let (sent, kept) = self.kept.as_ref()?;
        let SendState::Done(shown) = &self.state else {
            return None;
        };
        let live = self.restored.is_none() && self.viewing.is_none();
        (live && std::ptr::eq(sent.as_ptr(), Arc::as_ptr(shown))).then_some(*kept)
    }

    /// The seq of the older send shown, if one is.
    pub fn viewing(&self) -> Option<u64> {
        self.viewing
    }

    /// The secret values scrubbed from the send on screen; empty for a kept result.
    pub fn shown_secrets(&self) -> &[String] {
        &self.shown_secrets
    }

    fn leave_history(&mut self) {
        self.stash = None;
        self.viewing = None;
    }

    // Registers this model so clearing the store can take its kept result off screen.
    fn track_restored(&self, cx: &mut Context<Self>) {
        let me = cx.entity().downgrade();
        let models = &mut cx.default_global::<RestoredModels>().0;
        models.retain(|m| m.upgrade().is_some());
        if !models.iter().any(|m| m.entity_id() == me.entity_id()) {
            models.push(me);
        }
    }

    /// Drops a shown kept result, back to `Idle`; does nothing unless `restored()` is `Some`.
    pub fn forget_restored(&mut self, cx: &mut Context<Self>) {
        self.leave_history();
        if self.restored.take().is_some() {
            self.state = SendState::Idle;
            cx.notify();
        }
    }

    /// When the shown result ended: the time a kept one was saved, else when the send finished
    /// in this session; `None` before any result.
    pub fn ended_at(&self) -> Option<SystemTime> {
        match &self.restored {
            Some(r) => Some(r.saved_at),
            None => self.finished_at,
        }
    }

    /// The kept-result facts of the shown result; `None` once anything else was shown.
    pub fn restored(&self) -> Option<Restored> {
        self.restored.clone()
    }

    /// The note on the shown result when the JSON body it was sent with did not parse.
    pub fn sent_json_note(&self) -> Option<&str> {
        self.shown_note(self.json_note.as_ref())
    }

    /// "Not checked: <reason>" when the shown result was sent with contract checks switched on
    /// and no description could be loaded; `None` otherwise.
    pub fn sent_contract_note(&self) -> Option<&str> {
        self.shown_note(self.contract_note.as_ref())
    }

    /// Loads the collection's description again as the person asked and puts what it found in
    /// the shown result's note: the new "Not checked: ..." text, `CONTRACT_LOADED` when it
    /// loaded, or no note when checks are off. Sends nothing. Does nothing without a shown note.
    pub fn retry_contract(&mut self, cx: &mut Context<Self>) {
        if self.contract_retry.is_some() || self.sent_contract_note().is_none() {
            return;
        }
        let (Some(root), Some(note)) = (self.root.clone(), self.contract_note.as_ref()) else {
            return;
        };
        let noted = std::sync::Weak::clone(&note.result);
        let workspace = self.workspace.clone();
        self.contract_retry = Some(cx.spawn(async move |this, cx| {
            // A closed collection or checks switched off leave nothing to note.
            let sent = workspace.update(cx, |w, cx| w.send(&root, Command::ContractRetry, cx));
            let found = match sent {
                Some(_) => resolve_contract(&workspace, &root, true, cx).await,
                None => (None, None),
            };
            let _ = this.update(cx, |m, cx| {
                m.contract_retry = None;
                // Only the note of the result the retry was asked from takes the answer.
                let ours = m
                    .contract_note
                    .as_ref()
                    .is_some_and(|n| std::ptr::eq(n.result.as_ptr(), noted.as_ptr()));
                if ours {
                    let text = match found {
                        (_, Some(reason)) => Some(reason),
                        (Some(_), None) => Some(CONTRACT_LOADED.to_owned()),
                        (None, None) => None,
                    };
                    match (text, &mut m.contract_note) {
                        (Some(text), Some(note)) => note.text = text,
                        _ => m.contract_note = None,
                    }
                }
                cx.notify();
            });
        }));
    }

    // A note's text while the result it describes is the one shown.
    fn shown_note<'a>(&self, note: Option<&'a SentNote>) -> Option<&'a str> {
        let SendState::Done(shown) = &self.state else {
            return None;
        };
        let note = note?;
        std::ptr::eq(note.result.as_ptr(), Arc::as_ptr(shown)).then_some(note.text.as_str())
    }

    /// Why the shown result's assertions cannot be re-checked; `None` when they can.
    pub fn recheck_refusal(&self) -> Option<RecheckRefused> {
        match &self.state {
            SendState::Done(shown) => shown.recheck_refusal(),
            _ => Some(RecheckRefused::NoResponse),
        }
    }

    /// Whether the shown result's assertions came from a re-check, so its script tests are the
    /// send's own.
    pub fn is_rechecked(&self) -> bool {
        match (&self.state, &self.rechecked) {
            (SendState::Done(shown), Some(r)) => std::ptr::eq(r.as_ptr(), Arc::as_ptr(shown)),
            _ => false,
        }
    }

    /// Re-evaluates the shown result's assertions as `item` in `root` stands at this call,
    /// against the response it kept, off the UI thread; nothing is sent. Does nothing while
    /// sending or when refused. While one runs, only the newest further call waits, and it is
    /// dropped if its result is no longer shown by its turn.
    pub fn recheck(&mut self, root: &Path, item: ItemPath, cx: &mut Context<Self>) {
        let SendState::Done(shown) = &self.state else {
            return;
        };
        if self.recheck_refusal().is_some() {
            return;
        }
        let checked = Arc::clone(shown);
        // Planned at the click even when it has to wait: by its turn the path may be another's.
        let (reply, answer) = async_channel::bounded(1);
        let planned = self
            .workspace
            .update(cx, |w, cx| w.send(root, Command::Plan { item, reply }, cx));
        if planned.is_none() {
            return;
        }
        let memory = self.workspace.read(cx).prompt_memory(root, cx);
        if self.recheck_task.is_some() {
            self.recheck_next = Some(WaitingRecheck {
                checked: Arc::downgrade(&checked),
                answer,
                memory,
            });
        } else {
            self.start_recheck(checked, answer, memory, cx);
        }
    }

    // Judges `checked` by the plan `answer` brings, then gives the waiting re-check its turn.
    fn start_recheck(
        &mut self,
        checked: Arc<RequestResult>,
        answer: PlanAnswer,
        memory: Option<PromptMemory>,
        cx: &mut Context<Self>,
    ) {
        let executor = cx.background_executor().clone();
        let judged = Arc::clone(&checked);
        // A pattern can take seconds and its search cannot be stopped, so all of it runs here.
        let job = cx.background_spawn(async move {
            let planned = await_plan(answer).await.ok()?;
            debug_assert!(
                !executor.is_main_thread(),
                "a re-check would block the UI thread"
            );
            let file = planned.plan.requests().next()?;
            // Prompt variables read the answers last given, since a re-check asks nothing.
            #[expect(clippy::disallowed_methods, reason = "runs on a background thread")]
            let answers: Vec<(String, String)> =
                apinata_core::prompt_labels(file, &planned.context)
                    .into_iter()
                    .filter_map(|label| Some((label.clone(), memory.as_ref()?.get(&label)?)))
                    .collect();
            let context = planned.context.with_prompt_values(answers);
            recheck_assertions(file, &judged, &context).ok()
        });
        self.recheck_task = Some(cx.spawn(async move |this, cx| {
            let assertions = job.await;
            let _ = this.update(cx, |m, cx| {
                if let Some(assertions) = assertions {
                    m.apply_recheck(&checked, assertions, cx);
                }
                m.recheck_task = None;
                m.start_waiting_recheck(cx);
            });
        }));
    }

    /// Whether a re-check is running.
    pub fn is_rechecking(&self) -> bool {
        self.recheck_task.is_some()
    }

    // Starts the waiting re-check, unless the result it was asked on is no longer shown.
    fn start_waiting_recheck(&mut self, cx: &mut Context<Self>) {
        let Some(next) = self.recheck_next.take() else {
            return;
        };
        let SendState::Done(shown) = &self.state else {
            return;
        };
        if std::ptr::eq(next.checked.as_ptr(), Arc::as_ptr(shown)) {
            let checked = Arc::clone(shown);
            self.start_recheck(checked, next.answer, next.memory, cx);
        }
    }

    // Puts the re-checked verdicts on screen, unless another result replaced the one checked.
    fn apply_recheck(
        &mut self,
        checked: &Arc<RequestResult>,
        assertions: Vec<AssertionOutcome>,
        cx: &mut Context<Self>,
    ) {
        let SendState::Done(shown) = &self.state else {
            return;
        };
        if !Arc::ptr_eq(checked, shown) {
            return;
        }
        let mut result = (**shown).clone();
        result.assertions = assertions;
        // Only a judged outcome follows the new verdicts; an errored or cancelled one stands.
        if matches!(result.outcome, Outcome::Passed | Outcome::Failed) {
            let failed = (result.assertions.iter())
                .any(|a| matches!(a.verdict(), Verdict::Fail { .. }))
                || result
                    .tests
                    .iter()
                    .any(|t| matches!(t.verdict, Verdict::Fail { .. }))
                || result.status_failure.is_some()
                // The send's contract checks are kept as they were, so a failed one still fails.
                || result.contract_failed();
            result.outcome = if failed {
                Outcome::Failed
            } else {
                Outcome::Passed
            };
        }
        let old = Arc::as_ptr(shown);
        let result = Arc::new(result);
        // Notes, the kept-send link and a waiting re-check tied to the checked result follow it
        // to the new one.
        if let Some((sent, _)) = &mut self.kept
            && std::ptr::eq(sent.as_ptr(), old)
        {
            *sent = Arc::downgrade(&result);
        }
        if let Some(next) = &mut self.recheck_next
            && std::ptr::eq(next.checked.as_ptr(), old)
        {
            next.checked = Arc::downgrade(&result);
        }
        for note in [&mut self.json_note, &mut self.contract_note] {
            if let Some(note) = note
                && std::ptr::eq(note.result.as_ptr(), old)
            {
                note.result = Arc::downgrade(&result);
            }
        }
        self.rechecked = Some(Arc::downgrade(&result));
        self.state = SendState::Done(result);
        cx.notify();
    }

    /// [`SendModel::restored`] borrowed, for a caller that reads it on every render.
    pub fn restored_ref(&self) -> Option<&Restored> {
        self.restored.as_ref()
    }

    // A send's result is kept once, for the request it was sent as, when it got a response;
    // one that failed on the network goes to the failure list instead.
    fn done(&mut self, result: Arc<RequestResult>, cx: &mut Context<Self>) {
        // A live result ends any history view picked between a followed run's results.
        self.restored = None;
        self.shown_secrets.clear();
        self.leave_history();
        if result.response.is_none()
            && let Some((root, item)) = self.keep_as.take()
        {
            self.snapshot = None;
            let item = self.kept_item(&root, item, cx);
            let method = std::mem::take(&mut self.method);
            let failed = Arc::clone(&result);
            let secrets = std::mem::take(&mut self.secrets);
            // The store also masks the URL by the credentials the result itself carries.
            last_response::record_failure(root, item, failed, method, secrets, None, cx);
        }
        if let Some((root, item)) = self.keep_as.take()
            && result.response.is_some()
        {
            let item = self.kept_item(&root, item, cx);
            let secrets = std::mem::take(&mut self.secrets);
            // The result carries its send's credentials, a token the run fetched included. A
            // draft's snapshot hides every value a live view masks, such as a password typed
            // into the url or a value a script tainted.
            let hidden = last_response::kept_secrets(&secrets, &result);
            let request = self.snapshot.take().map(|mut snap| {
                scrub::scrub_snapshot(&mut snap, &hidden);
                snap.to_json()
            });
            let extra = SendExtra {
                request,
                origin: None,
            };
            // A comparison masks the live side as the store masks the kept one.
            self.shown_secrets = hidden;
            if let Some(answer) =
                last_response::record(root, item, Arc::clone(&result), secrets, extra, cx)
            {
                let sent = Arc::downgrade(&result);
                // A send that lands before this answer drops it; that send is then compared
                // by its masked values, never another send's.
                self.kept_task = Some(cx.spawn(async move |this, cx| {
                    if let Ok(kept) = answer.recv().await {
                        let _ = this.update(cx, |m, cx| {
                            m.kept = Some((sent, kept));
                            cx.notify();
                        });
                    }
                }));
            }
        }
        let result = with_cut_head(result);
        // Each note belongs to this result alone, so a later result never inherits it.
        let note = |text| SentNote {
            result: Arc::downgrade(&result),
            text,
        };
        self.json_note = self.pending_json_note.take().map(note);
        self.contract_note = self.pending_contract_note.take().map(note);
        self.finish(SendState::Done(result), cx);
    }

    // A draft saved while its send was in flight keeps the send under the saved file.
    fn kept_item(&self, root: &Path, item: ItemPath, cx: &App) -> ItemPath {
        if item.is_draft() {
            self.workspace
                .read(cx)
                .saved_as(root, &item)
                .unwrap_or(item)
        } else {
            item
        }
    }

    // What the pane showed before a send, so a cancelled prompt can put it back exactly.
    fn shown(&self) -> Shown {
        Shown {
            state: self.state.clone(),
            restored: self.restored.clone(),
            stash: self.stash.clone(),
            viewing: self.viewing,
            since: self.since,
            keep_as: self.keep_as.clone(),
            ever_shown: self.ever_shown,
        }
    }

    // Never drops `self.task`: the task itself calls this.
    fn put_back(&mut self, shown: Shown, cx: &mut Context<Self>) {
        self.state = shown.state;
        self.restored = shown.restored;
        self.stash = shown.stash;
        self.viewing = shown.viewing;
        self.since = shown.since;
        self.keep_as = shown.keep_as;
        self.ever_shown = shown.ever_shown;
        self.cancel = None;
        self.running = false;
        self.waiting = false;
        // Clearing the store while the prompt was open unregistered this model, and the
        // kept result it would put back is gone with it.
        let me = cx.entity_id();
        let tracked = cx
            .try_global::<RestoredModels>()
            .is_some_and(|g| g.0.iter().any(|m| m.entity_id() == me));
        if !tracked {
            self.forget_restored(cx);
        }
        cx.notify();
    }

    // Never drops `self.task`: the task itself calls this.
    fn finish(&mut self, state: SendState, cx: &mut Context<Self>) {
        if matches!(state, SendState::Done(_)) {
            self.finished_at = Some(SystemTime::now());
        }
        self.state = state;
        self.pending_json_note = None;
        self.pending_contract_note = None;
        let live = self.live.take();
        self.ended_events = live
            .as_ref()
            .map(|l| l.events().to_vec())
            .unwrap_or_default();
        self.live_sent = None;
        self.ended_times = live.map(|l| l.times()).unwrap_or_default();
        self.body_ended = false;
        self.cancel = None;
        self.running = false;
        self.waiting = false;
        self.since = None;
        // The send may have stored cookies, or its scripts changed the jar.
        executor::jar_changed(cx);
        cx.notify();
    }

    // Applies one run event that is not a request result to the streaming state.
    fn stream_event(&mut self, event: RunEvent) {
        // Response events after a result are the next run item's or stale; `live` is Some only
        // while streaming, so they are ignored outside Sending and Streaming.
        if !self.is_sending() {
            return;
        }
        match event {
            RunEvent::ResponseStarted {
                status,
                headers,
                event_stream,
                sent,
                ..
            } => {
                self.live = Some(LiveStream::new(status, headers, event_stream));
                self.live_sent = Some(sent);
                self.body_ended = false;
                if matches!(self.state, SendState::Sending) {
                    self.state = SendState::Streaming;
                }
            }
            RunEvent::ResponseChunk { bytes, .. } => {
                if let Some(live) = &mut self.live {
                    live.push(&bytes);
                }
            }
            RunEvent::ResponseEnded { .. } => self.body_ended = true,
            _ => {}
        }
    }

    fn wait(&mut self, waiting: bool, cx: &mut Context<Self>) {
        self.waiting = waiting;
        cx.notify();
    }
}

// A note tied to the one result it describes.
struct SentNote {
    result: std::sync::Weak<RequestResult>,
    text: String,
}

// A re-check waiting for its turn: the result it was asked on, and what the click planned.
struct WaitingRecheck {
    checked: std::sync::Weak<RequestResult>,
    answer: PlanAnswer,
    memory: Option<PromptMemory>,
}

struct Shown {
    state: SendState,
    restored: Option<Restored>,
    stash: Option<(SendState, Option<Restored>)>,
    viewing: Option<u64>,
    since: Option<Instant>,
    keep_as: Option<(PathBuf, ItemPath)>,
    ever_shown: bool,
}

// Every model that showed a kept result, so clearing the store can take it back off screen.
#[derive(Default)]
struct RestoredModels(Vec<WeakEntity<SendModel>>);

impl Global for RestoredModels {}

/// Forgets the shown kept result in every live model that restored one, pruning dead handles.
pub fn forget_all_restored(cx: &mut App) {
    let models = std::mem::take(&mut cx.default_global::<RestoredModels>().0);
    for model in models.into_iter().filter_map(|m| m.upgrade()) {
        model.update(cx, |m, cx| m.forget_restored(cx));
    }
}

// The sender drops when the run ends, closing the channel; a run that dies before its
// RequestFinished must not leave the model Sending. Queued events are applied in batches of
// up to BATCH, one model update each, so a fast stream redraws once per batch. A body that
// fails mid-read may end with no ResponseEnded, so only RequestFinished leaves Streaming.
const BATCH: usize = 256;

async fn drain(
    this: WeakEntity<SendModel>,
    rx: async_channel::Receiver<RunEvent>,
    cx: &mut AsyncApp,
) {
    while let Ok(first) = rx.recv().await {
        let mut batch = vec![first];
        while batch.len() < BATCH {
            match rx.try_recv() {
                Ok(event) => batch.push(event),
                Err(_) => break,
            }
        }
        let _ = this.update(cx, |m, cx| {
            for event in batch {
                match event {
                    RunEvent::RequestFinished { result, .. } => m.done(result, cx),
                    other => m.stream_event(other),
                }
            }
            cx.notify();
        });
    }
    let _ = this.update(cx, |m, cx| {
        if m.is_sending() {
            m.finish(
                SendState::Failed("the request ended unexpectedly".into()),
                cx,
            );
        }
    });
}

/// The plan the collection actor answers with, or the user-facing reason there is none.
pub(crate) async fn await_plan(
    answer: async_channel::Receiver<Result<Planned, PlanError>>,
) -> Result<Planned, String> {
    match answer.recv().await {
        Ok(Ok(planned)) => Ok(planned),
        Ok(Err(e)) => Err(plan_message(&e)),
        Err(_) => Err("the collection was closed".into()),
    }
}

/// The user-facing text of a plan error: "<path> was not found", else the inner message.
pub fn plan_message(e: &PlanError) -> String {
    match e {
        PlanError::NotFound(path) => format!("{path} was not found"),
        PlanError::Select(msg) | PlanError::Context(msg) => msg.clone(),
    }
}

// Adds each of `values` to `into` unless it is already there, keeping the first order.
pub(crate) fn extend_unique(into: &mut Vec<String>, values: Vec<String>) {
    for value in values {
        if !into.contains(&value) {
            into.push(value);
        }
    }
}

/// The secrets `ctx` holds now, whichever request asks, runtime variables a person marked
/// sensitive included; those under four characters are left out, as every scan does. It matches
/// no certificate domain, so it may run on the UI thread.
pub(crate) fn context_secrets(ctx: &VarContext) -> Vec<String> {
    let mut found = ctx.secret_values();
    let vars = ctx.runtime_vars();
    let marked = vars.entries().into_iter();
    let marked = marked.filter(|var| vars.is_sensitive(var.name()));
    let marked = marked.filter_map(|var| var.value().map(str::to_owned));
    extend_unique(
        &mut found,
        marked.filter(|v| v.chars().count() >= 4).collect(),
    );
    found
}

// Every secret value `file`'s context knows, the set saved examples replace too; none when
// its resolution fails.
#[expect(clippy::disallowed_methods, reason = "runs in a background job")]
pub(crate) fn secret_values(file: &RequestFile, ctx: &VarContext) -> Vec<String> {
    #[cfg(test)]
    crate::run_prep::probe::note_secret_scan();
    known_secrets(file, ctx)
        .map(|found| found.iter().map(|s| s.value().to_owned()).collect())
        .unwrap_or_default()
}

/// `result` with the status and headers a cut-short body carried shown as a bodiless response,
/// so the pane keeps the head under its notice; any other result as it is. The kept send and
/// the failure list read the result before this, so neither stores the stand-in.
fn with_cut_head(result: Arc<RequestResult>) -> Arc<RequestResult> {
    let Some(RunError::Exec(ExecError::BodyCut { url, cut, .. })) = &result.error else {
        return result;
    };
    if result.response.is_some() {
        return result;
    }
    let reason = (http::StatusCode::from_u16(cut.status).ok())
        .and_then(|s| s.canonical_reason())
        .unwrap_or("");
    let mut head = Response::new(cut.status)
        .with_status_text(reason)
        .with_url(url.as_str());
    for (name, value) in &cut.headers {
        head = head.with_header(name, value.as_str());
    }
    let mut shown = (*result).clone();
    shown.response = Some(head);
    Arc::new(shown)
}
