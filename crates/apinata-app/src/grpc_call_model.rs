//! A tab's gRPC call: the start attempt, the pump that copies the call's events into the tab's
//! log, and the phase the badge shows.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use apinata_core::{
    CancelHandle, GrpcBatch, GrpcError, GrpcEvent, GrpcEventKind, GrpcMethodType, GrpcOptions,
    GrpcSession, GrpcState, ItemPath, SecretMask, VarContext, default_grpc_messages, grpc_message,
    grpc_status_name, prepare_grpc, prepare_grpc_connection,
};
use gpui_kit::{AsyncApp, Context, Entity, Task, WeakEntity};

use crate::executor;
use crate::grpc_log::GrpcTabLog;
use crate::grpc_model::{
    DraftAnswer, GrpcModel, SchemaInputs, ask_draft, draft_answer, prepare_draft,
};
use crate::oauth2_signin;
use crate::settings;
use crate::tokio_bridge;
use crate::workspace::Workspace;
use crate::ws_model::badge_reason;

/// Why a unary or server-streaming call sent nothing.
pub const NO_MESSAGE: &str = "No message to send (blank messages are skipped).";
/// Why a card was not sent: no call streams its input yet.
pub const START_FIRST: &str = "Start the call first.";
/// Why a card was not sent: the call's request stream was ended.
pub const STREAM_CLOSED: &str = "The request stream is closed.";

/// Where the tab's call stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GrpcCallPhase {
    /// No call started yet.
    Idle,
    /// The schema, the draft or the call's token is being made ready.
    Starting,
    /// The call runs and its request stream is open.
    Open,
    /// The request stream is closed; replies may still arrive.
    HalfClosed,
    /// The call ended with this status.
    Ended {
        /// The gRPC status code.
        status: i32,
        /// The status message.
        message: String,
    },
    /// The call could not start, or ended without a status, for this reason.
    Failed(String),
}

/// One tab's gRPC call and its log. Dropping the model drops its session, which aborts the call.
pub struct GrpcCallModel {
    workspace: Entity<Workspace>,
    schema: Entity<GrpcModel>,
    phase: GrpcCallPhase,
    log: GrpcTabLog,
    attempt: u64,
    session: Option<Arc<GrpcSession>>,
    starting: Option<Task<()>>,
    /// Stops the start attempt's work on the runtime, an OAuth 2 step included.
    cancel: Option<CancelHandle>,
    pump: Option<Task<()>>,
    kind: Option<GrpcMethodType>,
    send_error: Option<String>,
    /// The data of the call's last `Error` event, for a call that ends without a status.
    last_error: Option<String>,
    /// The streaming call's job queue and the task draining it; both go with the session.
    jobs: Option<async_channel::Sender<CallJob>>,
    queue: Option<Task<()>>,
    /// End stream was asked for, so later cards are refused before the stream reports it.
    input_ended: bool,
    warnings: Vec<String>,
}

/// A card to send or the end of the request stream, run in the order asked for.
enum CallJob {
    Message {
        root: PathBuf,
        item: ItemPath,
        index: usize,
    },
    HalfClose,
}

/// A started call: its session, its kind, why its message, if any, failed to go out, and the
/// variables and mask its later cards resolve and report with.
struct Started {
    session: GrpcSession,
    kind: GrpcMethodType,
    send_error: Option<String>,
    context: VarContext,
    mask: Arc<SecretMask>,
}

impl GrpcCallModel {
    /// A model with no call, preparing through `workspace` and calling with `schema`'s schema.
    pub fn new(workspace: Entity<Workspace>, schema: Entity<GrpcModel>) -> GrpcCallModel {
        GrpcCallModel {
            workspace,
            schema,
            phase: GrpcCallPhase::Idle,
            log: GrpcTabLog::new(),
            attempt: 0,
            session: None,
            starting: None,
            cancel: None,
            pump: None,
            kind: None,
            send_error: None,
            last_error: None,
            jobs: None,
            queue: None,
            input_ended: false,
            warnings: Vec::new(),
        }
    }

    /// Starts attempt `attempt + 1`; false, doing nothing, while live.
    pub fn start(&mut self, root: &Path, item: ItemPath, cx: &mut Context<Self>) -> bool {
        if self.is_live() {
            return false;
        }
        self.attempt += 1;
        let attempt = self.attempt;
        self.log.restart();
        self.session = None;
        self.pump = None;
        self.drop_queue();
        self.input_ended = false;
        self.kind = None;
        self.send_error = None;
        self.last_error = None;
        self.warnings.clear();
        self.phase = GrpcCallPhase::Starting;
        cx.notify();
        let cancel = CancelHandle::new();
        self.cancel = Some(cancel.clone());
        let snapshot = self.workspace.read(cx).snapshot(root, cx);
        let Some(inputs) = snapshot.and_then(|s| SchemaInputs::of(&s, &item)) else {
            self.finish_start(attempt, Err("the gRPC request is not open".into()), cx);
            return true;
        };
        let exec = executor::shared(cx).filter(|_| tokio_bridge::is_running(cx));
        let Some(exec) = exec else {
            let failure = Err("the HTTP client is not ready".into());
            self.finish_start(attempt, failure, cx);
            return true;
        };
        // The draft is asked for now, so the call keeps the URL and metadata of this click even
        // when they are edited while the schema loads.
        let draft = self
            .workspace
            .update(cx, |w, cx| ask_draft(w, root, item.clone(), cx));
        // The schema model sees the current inputs first, so a load still running for an older
        // URL or proto is dropped rather than handed to this call.
        let schema = self.schema.update(cx, |m, cx| {
            m.note_inputs(root, item.clone(), inputs.clone(), cx);
            m.schema_for_send(root, item.clone(), inputs, cx)
        });
        self.starting = Some(cx.spawn(async move |this, cx| {
            let call = open_call(&this, attempt, draft, schema, exec, cancel, cx);
            let Some(result) = call.await else {
                return;
            };
            let _ = this.update(cx, |m, cx| m.finish_start(attempt, result, cx));
        }));
        true
    }

    /// The send-time warnings of the request this attempt resolved, as displayed; empty
    /// until it resolves and for a clean request.
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// Keeps `warnings` as those of attempt `attempt`, unless it has been replaced.
    fn keep_warnings(
        &mut self,
        attempt: u64,
        warnings: &[apinata_core::Warning],
        cx: &mut Context<Self>,
    ) {
        if attempt == self.attempt {
            self.warnings = crate::response_pane::warning_texts(warnings);
            cx.notify();
        }
    }

    /// Applies a start result; one for an attempt other than the current one is dropped.
    fn finish_start(
        &mut self,
        attempt: u64,
        result: Result<Started, String>,
        cx: &mut Context<Self>,
    ) {
        if attempt != self.attempt || self.phase != GrpcCallPhase::Starting {
            return;
        }
        // This may run inside the start task itself, so it is let finish rather than cancelled.
        if let Some(task) = self.starting.take() {
            task.detach();
        }
        self.cancel = None;
        match result {
            // No session ever logged, so the reason becomes the log's one row.
            Err(message) => {
                let row = GrpcEvent::new(
                    0,
                    SystemTime::now(),
                    GrpcEventKind::Error,
                    message.clone(),
                    0,
                    false,
                );
                self.log.absorb(&GrpcBatch::new(vec![row], 0));
                self.phase = GrpcCallPhase::Failed(message);
            }
            Ok(started) => {
                let session = Arc::new(started.session);
                self.session = Some(Arc::clone(&session));
                self.kind = Some(started.kind);
                self.send_error = started.send_error;
                self.phase = GrpcCallPhase::Open;
                if streams(started.kind) {
                    let call = CallInputs {
                        session: Arc::clone(&session),
                        context: started.context,
                        mask: started.mask,
                    };
                    self.start_queue(call, cx);
                }
                self.pump =
                    Some(cx.spawn(async move |this, cx| pump(this, session, attempt, cx).await));
            }
        }
        cx.notify();
    }

    // One task drains the queue, finishing each card's resolution and send before the next, so
    // cards leave in click order and the half-close follows every card asked for before it.
    fn start_queue(&mut self, call: CallInputs, cx: &mut Context<Self>) {
        let (jobs, queued) = async_channel::unbounded();
        self.jobs = Some(jobs);
        let workspace = self.workspace.downgrade();
        self.queue = Some(cx.spawn(async move |this, cx| {
            while let Ok(job) = queued.recv().await {
                if run_job(&this, &workspace, &call, job, cx).await.is_none() {
                    return;
                }
            }
        }));
    }

    fn drop_queue(&mut self) {
        self.jobs = None;
        self.queue = None;
    }

    /// Queues card `index` of `item`'s current draft on the open stream. Not Open: `send_error`
    /// becomes START_FIRST (Idle, Starting, Ended, Failed) or STREAM_CLOSED (HalfClosed, or
    /// Open after End stream was asked for).
    pub fn send_message(
        &mut self,
        root: &Path,
        item: ItemPath,
        index: usize,
        cx: &mut Context<Self>,
    ) {
        let refusal = match (&self.phase, &self.jobs) {
            (GrpcCallPhase::Open, Some(_)) if self.input_ended => STREAM_CLOSED,
            (GrpcCallPhase::Open, Some(jobs)) => {
                let job = CallJob::Message {
                    root: root.to_path_buf(),
                    item,
                    index,
                };
                if jobs.try_send(job).is_ok() {
                    return;
                }
                START_FIRST
            }
            (GrpcCallPhase::HalfClosed, Some(_)) => STREAM_CLOSED,
            _ => START_FIRST,
        };
        self.set_send_error(Some(refusal.to_owned()), cx);
    }

    /// Queues the half-close behind every queued send; nothing unless Open.
    pub fn half_close(&mut self, _cx: &mut Context<Self>) {
        if self.phase == GrpcCallPhase::Open
            && let Some(jobs) = &self.jobs
        {
            self.input_ended = jobs.try_send(CallJob::HalfClose).is_ok();
        }
    }

    /// Whether the started call streams its input (client or bidi).
    pub fn streams_input(&self) -> bool {
        self.kind.is_some_and(streams)
    }

    fn set_send_error(&mut self, error: Option<String>, cx: &mut Context<Self>) {
        if self.send_error != error {
            self.send_error = error;
            cx.notify();
        }
    }

    /// Starting: drops the attempt, fires its cancel handle, back to Idle. Open or HalfClosed:
    /// cancels the live call, which ends CANCELLED. Otherwise nothing.
    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        match self.phase {
            GrpcCallPhase::Starting => {
                // The bumped attempt drops a start result that still lands from the runtime.
                self.starting = None;
                if let Some(cancel) = self.cancel.take() {
                    cancel.cancel();
                }
                self.attempt += 1;
                self.phase = GrpcCallPhase::Idle;
                cx.notify();
            }
            GrpcCallPhase::Open | GrpcCallPhase::HalfClosed => {
                // The pump logs the CANCELLED status the session records and ends the call.
                if let Some(session) = self.session.clone()
                    && tokio_bridge::is_running(cx)
                {
                    tokio_bridge::spawn(cx, async move { session.cancel().await }).detach();
                }
            }
            _ => {}
        }
    }

    /// Where the call stands.
    pub fn phase(&self) -> &GrpcCallPhase {
        &self.phase
    }

    /// The number of the latest start; a new call restarts its events' seqs.
    pub fn attempt(&self) -> u64 {
        self.attempt
    }

    /// Whether a call is starting, open or half-closed.
    pub fn is_live(&self) -> bool {
        matches!(
            self.phase,
            GrpcCallPhase::Starting | GrpcCallPhase::Open | GrpcCallPhase::HalfClosed
        )
    }

    /// The started call's kind, as the schema gave it.
    pub fn call_kind(&self) -> Option<GrpcMethodType> {
        self.kind
    }

    /// Adds a batch of the call's events to the log; a status ends the call.
    pub fn absorb(&mut self, batch: &GrpcBatch, cx: &mut Context<Self>) {
        self.log.absorb(batch);
        for event in &batch.events {
            match &event.kind {
                GrpcEventKind::Trailers {
                    status, message, ..
                } => {
                    self.phase = GrpcCallPhase::Ended {
                        status: *status,
                        message: message.clone(),
                    };
                }
                GrpcEventKind::Error => self.last_error = Some(event.data.clone()),
                _ => {}
            }
        }
        cx.notify();
    }

    /// The tab's log of the current call.
    pub fn log(&self) -> &GrpcTabLog {
        &self.log
    }

    /// Empties the log; the call, if any, keeps running.
    pub fn clear_log(&mut self, cx: &mut Context<Self>) {
        self.log.clear();
        cx.notify();
    }

    /// Why the call's message was not sent, masked.
    pub fn send_error(&self) -> Option<&str> {
        self.send_error.as_deref()
    }

    /// Follows the session's state once its events are in, unless a status already ended it.
    fn follow_state(&mut self, state: GrpcState, cx: &mut Context<Self>) {
        if matches!(self.phase, GrpcCallPhase::Ended { .. }) {
            return;
        }
        self.phase = match state {
            GrpcState::Open => GrpcCallPhase::Open,
            GrpcState::HalfClosed => GrpcCallPhase::HalfClosed,
            _ => GrpcCallPhase::Failed(
                (self.last_error.clone())
                    .unwrap_or_else(|| "the call ended without a status".to_owned()),
            ),
        };
        cx.notify();
    }
}

/// "Not sent", "Starting", "Open", "Waiting for the reply" (HalfClosed), the status name with
/// ": message" when there is one, or "Failed: " plus the reason cut as `ws_model::badge_reason` cuts.
pub fn call_badge(phase: &GrpcCallPhase) -> String {
    // The status message and a failure are the server's text.
    let text = match phase {
        GrpcCallPhase::Idle => "Not sent".to_owned(),
        GrpcCallPhase::Starting => "Starting".to_owned(),
        GrpcCallPhase::Open => "Open".to_owned(),
        GrpcCallPhase::HalfClosed => "Waiting for the reply".to_owned(),
        GrpcCallPhase::Ended { status, message } if message.is_empty() => {
            grpc_status_name(*status).to_owned()
        }
        GrpcCallPhase::Ended { status, message } => {
            format!("{}: {message}", grpc_status_name(*status))
        }
        GrpcCallPhase::Failed(reason) => format!("Failed: {}", badge_reason(reason)),
    };
    crate::ui::display_safe(text)
}

/// The call's deadline: `request_timeout` for a unary call, none for the streaming kinds.
pub fn call_deadline(kind: GrpcMethodType, request_timeout: Option<Duration>) -> Option<Duration> {
    match kind {
        GrpcMethodType::Unary => request_timeout,
        _ => None,
    }
}

/// Waits for the draft asked for at Send and the schema, resolves the message, then starts the
/// call on the tokio runtime and sends a single-message kind's message. `None` when the model
/// went away.
async fn open_call(
    this: &WeakEntity<GrpcCallModel>,
    attempt: u64,
    draft: DraftAnswer,
    schema: Task<Result<apinata_core::GrpcSchema, String>>,
    exec: Arc<apinata_core::Executor>,
    cancel: CancelHandle,
    cx: &mut AsyncApp,
) -> Option<Result<Started, String>> {
    let prepared = match draft_answer(draft).await {
        Ok(prepared) => prepared,
        Err(message) => return Some(Err(message)),
    };
    let (context, how, timeout) = this
        .update(cx, |_, cx| {
            let context = settings::with_send_settings(&prepared.context, cx);
            let timeout = settings::request_timeout(cx);
            (context, oauth2_signin::authorize_options(cx), timeout)
        })
        .ok()?;
    let file = prepared.file;
    // Kept before the schema loads, so a failed reflection still shows them.
    #[expect(clippy::disallowed_methods, reason = "on the UI thread until #1758")]
    let connection = prepare_grpc_connection(&file, &context);
    if let Ok(connection) = connection {
        this.update(cx, |m, cx| {
            m.keep_warnings(attempt, &connection.warnings(), cx);
        })
        .ok()?;
    }
    let schema = match schema.await {
        Ok(schema) => schema,
        Err(message) => return Some(Err(message)),
    };
    // Until the call target exists, its connection side names the values to hide.
    let early_mask = || {
        #[expect(clippy::disallowed_methods, reason = "on the UI thread until #1758")]
        let hidden = prepare_grpc_connection(&file, &context)
            .map(|t| t.hidden_values())
            .unwrap_or_default();
        SecretMask::new(&hidden)
    };
    let rpc = file.grpc_method();
    let Some(kind) = schema.method_type(&rpc) else {
        return Some(Err(GrpcError::UnknownMethod { method: rpc }.to_string()));
    };
    // A single-message kind resolves its message now, so a bad one fails before connecting.
    let single = matches!(
        kind,
        GrpcMethodType::Unary | GrpcMethodType::ServerStreaming
    );
    let outgoing = if single {
        let Some(&index) = default_grpc_messages(&file, kind).first() else {
            return Some(Err(NO_MESSAGE.to_owned()));
        };
        match grpc_message(&file, &context, index) {
            Ok(outgoing) => Some(outgoing),
            Err(e) => {
                let e = e.with_hint(|name| context.undefined_hint(&file, name));
                let line = crate::response_pane::resolve_line(&e);
                return Some(Err(early_mask().redact(&line)));
            }
        }
    } else {
        None
    };
    #[expect(clippy::disallowed_methods, reason = "on the UI thread until #1758")]
    let target = match prepare_grpc(&file, &context) {
        Ok(target) => target,
        Err(e) => {
            let line = crate::response_pane::resolve_line(&e);
            return Some(Err(early_mask().redact(&line)));
        }
    };
    let mask = SecretMask::new(&target.hidden_values());
    this.update(cx, |m, cx| m.keep_warnings(attempt, &target.warnings(), cx))
        .ok()?;
    let options = GrpcOptions::new(schema)
        .authorize(how)
        .deadline(call_deadline(kind, timeout))
        .cancel_handle(cancel);
    let work = cx.update(|cx| {
        tokio_bridge::spawn(cx, async move {
            let session = (exec.call_grpc(&target, options).await)
                .map_err(|e| mask.redact(&e.to_string()))?;
            // Only a message of ours that failed cancels the call; a call the server already
            // ended keeps its own status in the log.
            let mut send_error = None;
            if let Some(outgoing) = outgoing
                && let Err(e @ (GrpcError::Message { .. } | GrpcError::Resolve(_))) =
                    session.send(outgoing).await
            {
                send_error = Some(mask.redact(&e.to_string()));
                session.cancel().await;
            }
            Ok(Started {
                session,
                kind,
                send_error,
                context,
                mask: Arc::new(mask),
            })
        })
    });
    Some(
        work.await
            .unwrap_or_else(|_| Err("the call stopped before it started".into())),
    )
}

/// Whether a call of `kind` takes its messages one card at a time after it starts.
fn streams(kind: GrpcMethodType) -> bool {
    matches!(
        kind,
        GrpcMethodType::ClientStreaming | GrpcMethodType::BidiStreaming
    )
}

/// What a streaming call's queue needs: the session and the variables and mask of its start.
struct CallInputs {
    session: Arc<GrpcSession>,
    context: VarContext,
    mask: Arc<SecretMask>,
}

/// Runs one job. A card resolves from the current draft in the start's variables; a resolution
/// or fit error lands under the composer, a card that went out clears it, and an ended or
/// half-closed stream is left to the log. `None` when the model went away.
async fn run_job(
    this: &WeakEntity<GrpcCallModel>,
    workspace: &WeakEntity<Workspace>,
    call: &CallInputs,
    job: CallJob,
    cx: &mut AsyncApp,
) -> Option<()> {
    let session = Arc::clone(&call.session);
    let (root, item, index) = match job {
        CallJob::HalfClose => {
            let closed =
                cx.update(|cx| tokio_bridge::spawn(cx, async move { session.half_close().await }));
            let _ = closed.await;
            return Some(());
        }
        CallJob::Message { root, item, index } => (root, item, index),
    };
    let outcome = match prepare_draft(workspace, &root, item, cx).await? {
        Err(message) => Err(message),
        Ok(fresh) => match grpc_message(&fresh.file, &call.context, index) {
            Err(e) => {
                let e = e.with_hint(|name| call.context.undefined_hint(&fresh.file, name));
                Err(call.mask.redact(&crate::response_pane::resolve_line(&e)))
            }
            Ok(outgoing) => {
                let sent = cx
                    .update(|cx| {
                        tokio_bridge::spawn(cx, async move { session.send(outgoing).await })
                    })
                    .await;
                match sent {
                    Ok(Ok(_)) => Ok(true),
                    Ok(Err(e @ (GrpcError::Message { .. } | GrpcError::Resolve(_)))) => {
                        Err(call.mask.redact(&e.to_string()))
                    }
                    _ => Ok(false),
                }
            }
        },
    };
    this.update(cx, |m, cx| match outcome {
        Ok(true) => m.set_send_error(None, cx),
        Ok(false) => {}
        Err(message) => m.set_send_error(Some(message), cx),
    })
    .ok()
}

/// Copies the call's events into the model until the call ends or the attempt changes.
async fn pump(
    this: WeakEntity<GrpcCallModel>,
    session: Arc<GrpcSession>,
    attempt: u64,
    cx: &mut AsyncApp,
) {
    // State is read before the drain: core records the status before it marks the call Ended,
    // so a drain that follows an Ended reading holds the terminal event.
    loop {
        let state = session.state();
        let Ok(Some(next)) =
            this.read_with(cx, |m, _| (m.attempt == attempt).then(|| m.log.next_seq()))
        else {
            return;
        };
        let batch = session.events_since(next);
        let followed = this.update(cx, |m, cx| {
            m.absorb(&batch, cx);
            m.follow_state(state, cx);
            if state == GrpcState::Ended {
                m.session = None;
                m.drop_queue();
            }
        });
        if followed.is_err() || state == GrpcState::Ended {
            return;
        }
        session.changed().await;
    }
}
