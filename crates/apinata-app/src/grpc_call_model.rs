//! A tab's gRPC call: the start attempt, the pump that copies the call's events into the tab's
//! log, and the phase the badge shows.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use apinata_core::{
    CancelHandle, GrpcBatch, GrpcError, GrpcEventKind, GrpcMethodType, GrpcOptions, GrpcSession,
    GrpcState, ItemPath, SecretMask, default_grpc_messages, grpc_message, grpc_status_name,
    prepare_grpc, prepare_grpc_connection,
};
use gpui_kit::{AsyncApp, Context, Entity, Task, WeakEntity};

use crate::executor;
use crate::grpc_log::GrpcTabLog;
use crate::grpc_model::{GrpcModel, SchemaInputs, prepare_draft};
use crate::oauth2_signin;
use crate::settings;
use crate::tokio_bridge;
use crate::workspace::Workspace;
use crate::ws_model::badge_reason;

/// Why a unary or server-streaming call sent nothing.
pub const NO_MESSAGE: &str = "No message to send (blank messages are skipped).";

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
}

/// A started call: its session, its kind and why its message, if any, failed to go out.
struct Started {
    session: GrpcSession,
    kind: GrpcMethodType,
    send_error: Option<String>,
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
        self.kind = None;
        self.send_error = None;
        self.last_error = None;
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
        // The schema model sees the current inputs first, so a load still running for an older
        // URL or proto is dropped rather than handed to this call.
        let schema = self.schema.update(cx, |m, cx| {
            m.note_inputs(root, item.clone(), inputs.clone(), cx);
            m.schema_for_send(root, item.clone(), inputs, cx)
        });
        let root = root.to_path_buf();
        let workspace = self.workspace.downgrade();
        self.starting = Some(cx.spawn(async move |this, cx| {
            let Some(result) =
                open_call(&this, &workspace, &root, item, schema, exec, cancel, cx).await
            else {
                return;
            };
            let _ = this.update(cx, |m, cx| m.finish_start(attempt, result, cx));
        }));
        true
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
            Err(message) => self.phase = GrpcCallPhase::Failed(message),
            Ok(started) => {
                let session = Arc::new(started.session);
                self.session = Some(Arc::clone(&session));
                self.kind = Some(started.kind);
                self.send_error = started.send_error;
                self.phase = GrpcCallPhase::Open;
                self.pump =
                    Some(cx.spawn(async move |this, cx| pump(this, session, attempt, cx).await));
            }
        }
        cx.notify();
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
    match phase {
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
    }
}

/// The call's deadline: `request_timeout` for a unary call, none for the streaming kinds.
pub fn call_deadline(kind: GrpcMethodType, request_timeout: Option<Duration>) -> Option<Duration> {
    match kind {
        GrpcMethodType::Unary => request_timeout,
        _ => None,
    }
}

/// Waits for the schema, resolves the draft and its message, then starts the call on the tokio
/// runtime and sends a single-message kind's message. `None` when the model went away.
#[allow(clippy::too_many_arguments)]
async fn open_call(
    this: &WeakEntity<GrpcCallModel>,
    workspace: &WeakEntity<Workspace>,
    root: &Path,
    item: ItemPath,
    schema: Task<Result<apinata_core::GrpcSchema, String>>,
    exec: Arc<apinata_core::Executor>,
    cancel: CancelHandle,
    cx: &mut AsyncApp,
) -> Option<Result<Started, String>> {
    let schema = match schema.await {
        Ok(schema) => schema,
        Err(message) => return Some(Err(message)),
    };
    let prepared = match prepare_draft(workspace, root, item, cx).await? {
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
    // Until the call target exists, its connection side names the values to hide.
    let early_mask = || {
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
                return Some(Err(early_mask().redact(&e.to_string())));
            }
        }
    } else {
        None
    };
    let target = match prepare_grpc(&file, &context) {
        Ok(target) => target,
        Err(e) => return Some(Err(early_mask().redact(&e.to_string()))),
    };
    let mask = SecretMask::new(&target.hidden_values());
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
            })
        })
    });
    Some(
        work.await
            .unwrap_or_else(|_| Err("the call stopped before it started".into())),
    )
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
            }
        });
        if followed.is_err() || state == GrpcState::Ended {
            return;
        }
        session.changed().await;
    }
}
