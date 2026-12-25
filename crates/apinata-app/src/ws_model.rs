//! A tab's WebSocket session: the connect attempt, the pump that copies the session's events
//! into the tab's log, the ordered send queue, and the phase the badge shows.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use apinata_core::{
    ClosedBy, EmitSource, ExecError, ItemPath, SecretMask, SioDisconnect, VarContext, WsBatch,
    WsDirection, WsError, WsEvent, WsEventKind, WsOptions, WsOutgoing, WsSession, WsState,
};
use gpui_kit::{AsyncApp, Context, Entity, Task, WeakEntity};

use crate::command::{Command, WsPrepared};
use crate::executor;
use crate::response_pane::no_token_warnings;
use crate::settings;
use crate::tokio_bridge;
use crate::workspace::Workspace;
use crate::ws_log::WsLog;
use crate::ws_messages;

/// Where the tab's connection stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WsPhase {
    /// Never connected, or a connect was dropped.
    Idle,
    /// The draft is being resolved or the handshake is running.
    Connecting,
    /// Messages can be sent.
    Open,
    /// A polite close was asked for.
    Closing,
    /// The connection ended.
    Closed {
        /// The close code, if one was exchanged.
        code: Option<u16>,
        /// The close reason.
        reason: String,
        /// Who ended it.
        by: ClosedBy,
    },
    /// The connection could not be opened, for this short reason.
    Failed(String),
    /// The Socket.IO session ended, for this reason, after its Disconnected row.
    Disconnected(SioDisconnect),
}

/// How the current Socket.IO session said it ended, read when its Closed event arrives.
enum SioEnd {
    Refused(String),
    Disconnected(SioDisconnect),
}

/// What a raw send on a Socket.IO session leaves as the send error.
pub const SIO_EVENTS_ONLY: &str = "A Socket.IO session sends saved events only";
/// What an emit on a WebSocket session leaves as the send error.
pub const EMIT_NEEDS_SIO: &str = "Only a Socket.IO session emits events";
/// What Emit all leaves when no saved event has a name.
pub const NO_EVENT: &str = "No saved event has a name";

/// Characters of a failure or close reason the badge shows before cutting it.
const BADGE_REASON_CHARS: usize = 36;

/// Why a connect attempt failed: a short reason for the badge, the whole text for the log, and
/// the URL it tried once one was resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectFailure {
    url: Option<String>,
    reason: String,
    detail: String,
}

impl From<String> for ConnectFailure {
    fn from(message: String) -> ConnectFailure {
        ConnectFailure {
            url: None,
            reason: message.clone(),
            detail: message,
        }
    }
}

impl From<&str> for ConnectFailure {
    fn from(message: &str) -> ConnectFailure {
        message.to_owned().into()
    }
}

impl ConnectFailure {
    /// A handshake to `url` that ended in `error`. A connect failure reads as the HTTP send's
    /// hint does, and a refused handshake by its status alone.
    fn handshake(url: &str, error: &ExecError) -> ConnectFailure {
        let text = error.to_string();
        let reason = match error {
            ExecError::Handshake { message, .. } => message
                .split_once(" failed: ")
                .map_or_else(|| message.clone(), |(_, why)| why.to_owned()),
            _ => match error.send_failure() {
                Some((_, title)) => title.to_owned(),
                None => text.clone(),
            },
        };
        ConnectFailure {
            url: Some(url.to_owned()),
            reason,
            detail: error.hinted_line().unwrap_or(text),
        }
    }
}

/// One tab's connection and its log. Dropping the model drops its session, which closes politely.
pub struct WsModel {
    workspace: Entity<Workspace>,
    phase: WsPhase,
    log: WsLog,
    attempt: u64,
    session: Option<Arc<WsSession>>,
    connecting: Option<Task<()>>,
    pump: Option<Task<()>>,
    context: Option<VarContext>,
    sends: Option<async_channel::Sender<SendJob>>,
    queue: Option<Task<()>>,
    send_error: Option<String>,
    sio: bool,
    mask: Option<Arc<SecretMask>>,
    end: Option<SioEnd>,
    warnings: Vec<String>,
}

/// One send asked of the queue; saved messages are read from the draft when their turn comes.
enum SendJob {
    Selected {
        root: PathBuf,
        item: ItemPath,
    },
    All {
        root: PathBuf,
        item: ItemPath,
    },
    Text(String),
    Emit {
        root: PathBuf,
        item: ItemPath,
        index: usize,
    },
    EmitAll {
        root: PathBuf,
        item: ItemPath,
    },
}

impl SendJob {
    fn is_emit(&self) -> bool {
        matches!(self, SendJob::Emit { .. } | SendJob::EmitAll { .. })
    }
}

impl WsModel {
    /// A model with no session, connecting through `workspace`'s actors.
    pub fn new(workspace: Entity<Workspace>) -> WsModel {
        WsModel {
            workspace,
            phase: WsPhase::Idle,
            log: WsLog::new(),
            attempt: 0,
            session: None,
            connecting: None,
            pump: None,
            context: None,
            sends: None,
            queue: None,
            send_error: None,
            sio: false,
            mask: None,
            end: None,
            warnings: Vec::new(),
        }
    }

    /// Starts attempt `attempt + 1` for `item`; false, doing nothing, while Connecting, Open or Closing.
    pub fn connect(&mut self, root: &Path, item: ItemPath, cx: &mut Context<Self>) -> bool {
        self.start(root, item, false, cx)
    }

    /// Starts attempt `attempt + 1` for the Socket.IO `item`; false, doing nothing, while live.
    pub fn connect_sio(&mut self, root: &Path, item: ItemPath, cx: &mut Context<Self>) -> bool {
        self.start(root, item, true, cx)
    }

    /// Whether the latest attempt was a Socket.IO connect.
    pub fn is_sio(&self) -> bool {
        self.sio
    }

    // Both connects share one attempt; the mode picks the kind check, target and handshake, and
    // is recorded before any await so the tab knows what it is connecting.
    fn start(&mut self, root: &Path, item: ItemPath, sio: bool, cx: &mut Context<Self>) -> bool {
        if self.is_live() {
            return false;
        }
        self.attempt += 1;
        let attempt = self.attempt;
        self.session = None;
        self.pump = None;
        self.drop_queue();
        self.send_error = None;
        self.sio = sio;
        self.mask = None;
        self.warnings.clear();
        self.restart_log(cx);
        self.phase = WsPhase::Connecting;
        cx.notify();
        let exec = executor::shared(cx).filter(|_| tokio_bridge::is_running(cx));
        let Some(exec) = exec else {
            let failure = "the HTTP client is not ready".into();
            self.finish_connect(attempt, Err(failure), cx);
            return true;
        };
        let root = root.to_path_buf();
        self.connecting = Some(cx.spawn(async move |this, cx| {
            let Some(result) = open_session(&this, attempt, &root, item, sio, exec, cx).await
            else {
                return;
            };
            let _ = this.update(cx, |m, cx| m.finish_connect(attempt, result, cx));
        }));
        true
    }

    /// Open: polite close (Closing until the Closed event). Connecting: drops the attempt, back to Idle.
    pub fn disconnect(&mut self, cx: &mut Context<Self>) {
        match self.phase {
            WsPhase::Connecting => {
                // Dropping the task aborts the handshake; a session that already arrived closes on drop.
                self.connecting = None;
                self.pump = None;
                self.session = None;
                self.drop_queue();
                self.attempt += 1;
                self.phase = WsPhase::Idle;
                cx.notify();
            }
            WsPhase::Open => {
                self.phase = WsPhase::Closing;
                // Without the runtime no close can run or report back, so the tab ends the
                // session itself rather than wait in Closing.
                if let Some(session) = self.session.clone()
                    && !close_detached(session, cx)
                {
                    self.session = None;
                    self.drop_queue();
                    self.phase = WsPhase::Closed {
                        code: None,
                        reason: String::new(),
                        by: ClosedBy::Client,
                    };
                }
                cx.notify();
            }
            _ => {}
        }
    }

    /// Applies a connect result; one for an attempt other than the current Connecting one is
    /// ignored and its session closed.
    pub fn finish_connect(
        &mut self,
        attempt: u64,
        result: Result<WsSession, ConnectFailure>,
        cx: &mut Context<Self>,
    ) {
        if attempt != self.attempt || self.phase != WsPhase::Connecting {
            if let Ok(session) = result {
                let _ = close_detached(Arc::new(session), cx);
            }
            return;
        }
        // This may run inside the connecting task itself, so it is let finish rather than cancelled.
        if let Some(task) = self.connecting.take() {
            task.detach();
        }
        match result {
            // No session ever logged, so the attempt and its whole error become the log's rows,
            // with whatever the target hid masked out of both.
            Err(mut failure) => {
                if let Some(mask) = &self.mask {
                    failure.reason = mask.redact(&failure.reason);
                    failure.detail = mask.redact(&failure.detail);
                }
                let at = SystemTime::now();
                let info = |seq, kind, data| {
                    WsEvent::new(seq, at, WsDirection::Info, kind, data, 0, false)
                };
                let mut events: Vec<_> = (failure.url)
                    .map(|url| info(0, WsEventKind::Connecting, url))
                    .into_iter()
                    .collect();
                events.push(info(
                    events.len() as u64,
                    WsEventKind::Error,
                    failure.detail,
                ));
                self.log.absorb(&WsBatch::new(events, 0));
                self.phase = WsPhase::Failed(failure.reason);
            }
            Ok(session) => {
                let session = Arc::new(session);
                self.session = Some(Arc::clone(&session));
                self.start_queue(Arc::clone(&session), cx);
                self.pump =
                    Some(cx.spawn(async move |this, cx| pump(this, session, attempt, cx).await));
            }
        }
        cx.notify();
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

    /// Queues the selected saved message of `item`'s current draft.
    pub fn send_selected(&mut self, root: &Path, item: ItemPath, cx: &mut Context<Self>) {
        let root = root.to_path_buf();
        self.enqueue(SendJob::Selected { root, item }, cx);
    }

    /// Queues every saved message whose data is not blank, in file order.
    pub fn send_all(&mut self, root: &Path, item: ItemPath, cx: &mut Context<Self>) {
        let root = root.to_path_buf();
        self.enqueue(SendJob::All { root, item }, cx);
    }

    /// Queues `text` as an untitled text message, resolved in the connect's context.
    pub fn send_text(&mut self, text: String, cx: &mut Context<Self>) {
        self.enqueue(SendJob::Text(text), cx);
    }

    /// Queues saved event `index` of `item`'s current draft.
    pub fn emit(&mut self, root: &Path, item: ItemPath, index: usize, cx: &mut Context<Self>) {
        let root = root.to_path_buf();
        self.enqueue(SendJob::Emit { root, item, index }, cx);
    }

    /// Queues every saved event with a non-blank name, in file order.
    pub fn emit_all(&mut self, root: &Path, item: ItemPath, cx: &mut Context<Self>) {
        let root = root.to_path_buf();
        self.enqueue(SendJob::EmitAll { root, item }, cx);
    }

    /// Why the last send sent nothing: "Connect first" when not Open, "Select a message first",
    /// "No message has data", `NO_EVENT`, `SIO_EVENTS_ONLY`, `EMIT_NEEDS_SIO`, or the resolution
    /// error (masked on a Socket.IO session). Cleared when a send goes out.
    pub fn send_error(&self) -> Option<&str> {
        self.send_error.as_deref()
    }

    /// [`Self::send_error`] as the pane draws and announces it.
    pub fn shown_send_error(&self) -> Option<String> {
        self.send_error.clone().map(crate::ui::display_safe)
    }

    // A Socket.IO session only emits saved events and a WebSocket one only sends frames, so a
    // job of the other kind is refused before it reaches the queue.
    fn enqueue(&mut self, job: SendJob, cx: &mut Context<Self>) {
        let error = match &self.sends {
            Some(_) if self.sio != job.is_emit() && self.phase == WsPhase::Open => {
                Some(if self.sio {
                    SIO_EVENTS_ONLY
                } else {
                    EMIT_NEEDS_SIO
                })
            }
            Some(sends) if self.phase == WsPhase::Open => {
                sends.try_send(job).is_err().then_some("Connect first")
            }
            _ => Some("Connect first"),
        };
        if let Some(error) = error {
            self.set_send_error(Some(error.into()), cx);
        }
    }

    fn set_send_error(&mut self, error: Option<String>, cx: &mut Context<Self>) {
        if self.send_error != error {
            self.send_error = error;
            cx.notify();
        }
    }

    // One task drains the session's queue, finishing each job's preparation and send before the
    // next, so messages leave in the order they were asked for.
    fn start_queue(&mut self, session: Arc<WsSession>, cx: &mut Context<Self>) {
        let (sends, jobs) = async_channel::unbounded();
        let context = self.context.clone();
        self.sends = Some(sends);
        self.queue = Some(cx.spawn(async move |this, cx| {
            while let Ok(job) = jobs.recv().await {
                if run_job(&this, &session, context.as_ref(), job, cx)
                    .await
                    .is_none()
                {
                    return;
                }
            }
        }));
    }

    fn drop_queue(&mut self) {
        self.sends = None;
        self.queue = None;
        self.context = None;
    }

    /// The current attempt's number; each connect and each dropped attempt counts one.
    pub fn attempt(&self) -> u64 {
        self.attempt
    }

    /// Whether the model holds a session, directly or through its send queue.
    pub fn has_session(&self) -> bool {
        self.session.is_some() || self.queue.is_some()
    }

    /// Adds a batch of the current session's events to the log and follows its opening and close.
    pub fn absorb(&mut self, batch: &WsBatch, cx: &mut Context<Self>) {
        self.log.absorb(batch);
        for event in &batch.events {
            // A Socket.IO refusal or disconnect names why the session ends; the Closed that
            // follows it then reads as that reason instead of a bare transport close.
            match &event.kind {
                WsEventKind::Opened { .. }
                    if matches!(self.phase, WsPhase::Idle | WsPhase::Connecting) =>
                {
                    self.phase = WsPhase::Open;
                }
                WsEventKind::ConnectError { message } => {
                    self.end = Some(SioEnd::Refused(message.clone()));
                }
                WsEventKind::Disconnected { reason } => {
                    self.end = Some(SioEnd::Disconnected(*reason));
                }
                WsEventKind::Closed { code, reason, by } => {
                    self.phase = match self.end.take() {
                        Some(SioEnd::Refused(message)) => WsPhase::Failed(message),
                        Some(SioEnd::Disconnected(reason)) => WsPhase::Disconnected(reason),
                        None => WsPhase::Closed {
                            code: *code,
                            reason: reason.clone(),
                            by: *by,
                        },
                    };
                }
                _ => {}
            }
        }
        cx.notify();
    }

    /// Starts a new log generation, read from the next session's first event.
    pub fn restart_log(&mut self, cx: &mut Context<Self>) {
        self.log.restart();
        self.end = None;
        cx.notify();
    }

    /// Where the connection stands.
    pub fn phase(&self) -> &WsPhase {
        &self.phase
    }

    /// Whether a connection is being made, is open or is closing.
    pub fn is_live(&self) -> bool {
        matches!(
            self.phase,
            WsPhase::Connecting | WsPhase::Open | WsPhase::Closing
        )
    }

    /// The tab's log of every session it opened.
    pub fn log(&self) -> &WsLog {
        &self.log
    }

    /// Empties the log; the session, if any, keeps running.
    pub fn clear_log(&mut self, cx: &mut Context<Self>) {
        self.log.clear();
        cx.notify();
    }
}

/// The badge text of a phase. A close or failure reason is the peer's text, so its hidden
/// characters are marked; the phase keeps it as it came.
pub fn badge(phase: &WsPhase) -> String {
    let text = match phase {
        WsPhase::Idle => "Not connected".into(),
        WsPhase::Connecting => "Connecting".into(),
        WsPhase::Open => "Open".into(),
        WsPhase::Closing => "Closing".into(),
        WsPhase::Closed {
            by: ClosedBy::Dropped,
            ..
        } => "Dropped".into(),
        WsPhase::Closed {
            code: Some(code),
            reason,
            ..
        } if reason.is_empty() => format!("Closed {code}"),
        WsPhase::Closed {
            code: Some(code),
            reason,
            ..
        } => format!("Closed {code} {}", badge_reason(reason)),
        WsPhase::Closed { code: None, .. } => "Closed".into(),
        WsPhase::Failed(reason) => format!("Failed: {}", badge_reason(reason)),
        WsPhase::Disconnected(SioDisconnect::ServerDisconnect) => "Disconnected by server".into(),
        WsPhase::Disconnected(SioDisconnect::ClientDisconnect) => "Disconnected".into(),
        WsPhase::Disconnected(reason) => format!("Disconnected: {}", reason.as_str()),
    };
    crate::ui::display_safe(text)
}

// A reason cut to `BADGE_REASON_CHARS` with an ellipsis, so the badge never squeezes the search.
pub(crate) fn badge_reason(reason: &str) -> String {
    cut_reason(reason, BADGE_REASON_CHARS)
}

// `reason` cut to `chars` characters with an ellipsis.
pub(crate) fn cut_reason(reason: &str, chars: usize) -> String {
    match reason.char_indices().nth(chars) {
        Some((end, _)) => format!("{}…", &reason[..end]),
        None => reason.to_owned(),
    }
}

/// Resolves the item's current draft and runs the handshake on the tokio runtime.
/// `None` when the model went away meanwhile.
async fn open_session(
    this: &WeakEntity<WsModel>,
    attempt: u64,
    root: &Path,
    item: ItemPath,
    sio: bool,
    exec: Arc<apinata_core::Executor>,
    cx: &mut AsyncApp,
) -> Option<Result<WsSession, ConnectFailure>> {
    let prepared = match prepare(this, root, item, sio, cx).await? {
        Ok(prepared) => prepared,
        Err(message) => return Some(Err(message.into())),
    };
    // Typed text is resolved later in this same context, so the model keeps it for the queue.
    let context = this
        .update(cx, |m, cx| {
            let context = settings::with_send_settings(&prepared.context, cx);
            if m.attempt == attempt {
                m.context = Some(context.clone());
            }
            context
        })
        .ok()?;
    // The failure is masked in `finish_connect`, which reads the mask kept for this attempt;
    // the error names the host as the URL parser wrote it, so a secret there needs it too.
    let keep_mask = |hidden: &[String], cx: &mut AsyncApp| {
        let mask = Arc::new(SecretMask::new(hidden));
        this.update(cx, |m, _| {
            if m.attempt == attempt {
                m.mask = Some(mask);
            }
        })
    };
    let (url, handshake) = if sio {
        #[expect(clippy::disallowed_methods, reason = "on the UI thread until #1758")]
        let target = match apinata_core::prepare_sio(&prepared.file, &context) {
            Ok(target) => target,
            Err(e) => {
                let unsent = no_token_warnings(&e, &prepared.file, &context);
                this.update(cx, |m, cx| m.keep_warnings(attempt, &unsent, cx))
                    .ok()?;
                return Some(Err(crate::response_pane::resolve_line(&e).into()));
            }
        };
        keep_mask(&target.hidden_values(), cx).ok()?;
        this.update(cx, |m, cx| m.keep_warnings(attempt, &target.warnings(), cx))
            .ok()?;
        let url = target.url().to_owned();
        let task = cx.update(|cx| {
            tokio_bridge::spawn(cx, async move {
                exec.connect_sio(&target, WsOptions::new()).await
            })
        });
        (url, task)
    } else {
        #[expect(clippy::disallowed_methods, reason = "on the UI thread until #1758")]
        let target = match apinata_core::prepare_ws(&prepared.file, &context) {
            Ok(target) => target,
            Err(e) => {
                let unsent = no_token_warnings(&e, &prepared.file, &context);
                this.update(cx, |m, cx| m.keep_warnings(attempt, &unsent, cx))
                    .ok()?;
                return Some(Err(crate::response_pane::resolve_line(&e).into()));
            }
        };
        keep_mask(&target.hidden_values(), cx).ok()?;
        this.update(cx, |m, cx| m.keep_warnings(attempt, &target.warnings(), cx))
            .ok()?;
        let url = target.url().to_owned();
        let task = cx.update(|cx| {
            tokio_bridge::spawn(cx, async move {
                exec.connect_ws(&target, WsOptions::new()).await
            })
        });
        (url, task)
    };
    Some(match handshake.await {
        Ok(Ok(session)) => Ok(session),
        Ok(Err(e)) => Err(ConnectFailure::handshake(&url, &e)),
        Err(e) => Err(e.to_string().into()),
    })
}

/// Prepares and sends one job, recording why it sent nothing or clearing that once it went out.
/// `None` when the model went away.
async fn run_job(
    this: &WeakEntity<WsModel>,
    session: &Arc<WsSession>,
    context: Option<&VarContext>,
    job: SendJob,
    cx: &mut AsyncApp,
) -> Option<()> {
    let outgoing = match job {
        SendJob::Selected { root, item } => resolve_saved(this, &root, item, false, cx).await?,
        SendJob::All { root, item } => resolve_saved(this, &root, item, true, cx).await?,
        SendJob::Emit { root, item, index } => {
            return emit_saved(this, session, &root, item, Some(index), cx).await;
        }
        SendJob::EmitAll { root, item } => {
            return emit_saved(this, session, &root, item, None, cx).await;
        }
        SendJob::Text(text) => {
            let Some(context) = context.cloned() else {
                return report(this, Err("Connect first".into()), cx);
            };
            let session = Arc::clone(session);
            let sent = cx
                .update(|cx| {
                    tokio_bridge::spawn(cx, async move { session.send_text(text, &context).await })
                })
                .await;
            return report(this, sent_outcome(sent), cx);
        }
    };
    let messages = match outgoing {
        Ok(messages) => messages,
        Err(message) => return report(this, Err(message), cx),
    };
    for message in messages {
        let session = Arc::clone(session);
        let sent = cx
            .update(|cx| tokio_bridge::spawn(cx, async move { session.send(message).await }))
            .await;
        report(this, sent_outcome(sent), cx)?;
    }
    Some(())
}

/// Emits saved event `index`, or every event with a name, from `item`'s current draft, so an
/// edit made after Connect is what goes out. Core resolves each emit and logs a bad one; its
/// error, masked, stops the job. `None` when the model went away.
async fn emit_saved(
    this: &WeakEntity<WsModel>,
    session: &Arc<WsSession>,
    root: &Path,
    item: ItemPath,
    index: Option<usize>,
    cx: &mut AsyncApp,
) -> Option<()> {
    let mask = this.read_with(cx, |m, _| m.mask.clone()).ok()?;
    let masked = |message: String| match &mask {
        Some(mask) => mask.redact(&message),
        None => message,
    };
    let prepared = match prepare(this, root, item, true, cx).await? {
        Ok(prepared) => prepared,
        Err(message) => return report(this, Err(masked(message)), cx),
    };
    let context = this
        .update(cx, |_, cx| {
            settings::with_send_settings(&prepared.context, cx)
        })
        .ok()?;
    let indices: Vec<usize> = match index {
        Some(index) => vec![index],
        None => (prepared.file.sio_messages().iter().enumerate())
            .filter(|(_, m)| !m.event.trim().is_empty())
            .map(|(i, _)| i)
            .collect(),
    };
    if indices.is_empty() {
        return report(this, Err(NO_EVENT.into()), cx);
    }
    let file = Arc::new(prepared.file);
    for index in indices {
        let (session, file, context) = (Arc::clone(session), Arc::clone(&file), context.clone());
        let sent = cx
            .update(|cx| {
                tokio_bridge::spawn(cx, async move {
                    session
                        .emit_from(&file, EmitSource::Saved(index), &context)
                        .await
                })
            })
            .await;
        let outcome = sent_outcome(sent).map_err(masked);
        let refused = outcome.is_err();
        report(this, outcome, cx)?;
        if refused {
            break;
        }
    }
    Some(())
}

/// What a send leaves under the composer: its resolution error, nothing once it went out, and
/// no change for any other failure, since the log already shows the close or timeout behind it.
fn sent_outcome(
    sent: Result<Result<u64, WsError>, tokio_bridge::JoinError>,
) -> Result<bool, String> {
    match sent {
        Ok(Ok(_)) => Ok(true),
        Ok(Err(WsError::Resolve(e))) => Err(crate::response_pane::resolve_line(&e)),
        _ => Ok(false),
    }
}

/// Records `outcome` on the model; `None` when the model went away.
fn report(
    this: &WeakEntity<WsModel>,
    outcome: Result<bool, String>,
    cx: &mut AsyncApp,
) -> Option<()> {
    this.update(cx, |m, cx| match outcome {
        Ok(true) => m.set_send_error(None, cx),
        Ok(false) => {}
        Err(message) => m.set_send_error(Some(message), cx),
    })
    .ok()
}

/// Asks the collection's actor for `item`'s current draft and its variables, checked as a
/// Socket.IO item when `sio`, else as a WebSocket one. The outer `None` means the model went away.
async fn prepare(
    this: &WeakEntity<WsModel>,
    root: &Path,
    item: ItemPath,
    sio: bool,
    cx: &mut AsyncApp,
) -> Option<Result<WsPrepared, String>> {
    let (reply, answer) = async_channel::bounded(1);
    let sent = this
        .update(cx, |m, cx| {
            m.workspace.update(cx, |w, cx| {
                let command = if sio {
                    Command::SioPrepare { item, reply }
                } else {
                    Command::WsPrepare { item, reply }
                };
                w.send(root, command, cx)
            })
        })
        .ok()?;
    if sent.is_none() {
        return Some(Err("the collection is not open".into()));
    }
    Some(match answer.recv().await {
        Ok(result) => result,
        Err(_) => Err("the collection was closed".into()),
    })
}

/// Resolves the selected saved message, or every non-blank one, from `item`'s current draft.
/// The outer `None` means the model went away.
async fn resolve_saved(
    this: &WeakEntity<WsModel>,
    root: &Path,
    item: ItemPath,
    all: bool,
    cx: &mut AsyncApp,
) -> Option<Result<Vec<WsOutgoing>, String>> {
    let prepared = match prepare(this, root, item, false, cx).await? {
        Ok(prepared) => prepared,
        Err(message) => return Some(Err(message)),
    };
    let context = this
        .update(cx, |_, cx| {
            settings::with_send_settings(&prepared.context, cx)
        })
        .ok()?;
    let list = prepared.file.ws_messages();
    let indices: Vec<usize> = if all {
        let filled: Vec<usize> = (list.iter().enumerate())
            .filter(|(_, m)| !m.data.trim().is_empty())
            .map(|(i, _)| i)
            .collect();
        if filled.is_empty() {
            return Some(Err("No message has data".into()));
        }
        filled
    } else {
        match ws_messages::selected(&list) {
            Some(index) => vec![index],
            None => return Some(Err("Select a message first".into())),
        }
    };
    // Every message is resolved before any is sent, so a bad one holds back the whole job.
    let resolved = indices
        .into_iter()
        .map(|index| {
            apinata_core::ws_message(&prepared.file, &context, index).map_err(|e| {
                let e = e.with_hint(|name| context.undefined_hint(&prepared.file, name));
                crate::response_pane::resolve_line(&e)
            })
        })
        .collect();
    Some(resolved)
}

/// Copies the session's events into the model until the session closes or the attempt changes.
async fn pump(this: WeakEntity<WsModel>, session: Arc<WsSession>, attempt: u64, cx: &mut AsyncApp) {
    // State is read before the drain: core records Closed before it flips the state, so a drain
    // that follows a Closed reading has every event, and the loop ends after it.
    loop {
        let closed = session.state() == WsState::Closed;
        let Ok(Some(next)) =
            this.read_with(cx, |m, _| (m.attempt == attempt).then(|| m.log.next_seq()))
        else {
            return;
        };
        let batch = session.events_since(next);
        if this.update(cx, |m, cx| m.absorb(&batch, cx)).is_err() || closed {
            let _ = this.update(cx, |m, _| {
                // The send queue holds the session too, so both go for its ring to be freed.
                if m.attempt == attempt {
                    m.session = None;
                    m.drop_queue();
                }
            });
            return;
        }
        session.changed().await;
    }
}

/// Closes `session` politely on the tokio runtime, owned by no one; false when the runtime is
/// already gone and nothing could be started.
fn close_detached(session: Arc<WsSession>, cx: &mut Context<WsModel>) -> bool {
    let running = tokio_bridge::is_running(cx);
    if running {
        tokio_bridge::spawn(cx, async move { session.close().await }).detach();
    }
    running
}
