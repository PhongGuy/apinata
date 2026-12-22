//! The handle a shell holds on a live WebSocket session.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use bytes::Bytes;
use futures_util::{SinkExt as _, StreamExt as _};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::{self, Message};

use crate::context::VarContext;
use crate::error::ResolveError;
use crate::hidden_place::{HiddenFinding, HiddenSink, label_secrets};
use crate::request::{RequestFile, RequestKind};
use crate::resolve::Warning;
use crate::session_log::Redactor;
use crate::sio::target::{EmitSource, SioOutgoing, sio_emit};
use crate::subscription::socket::{close, drain};
use crate::ws::event::{
    ClosedBy, EventRing, NAME_CAP, PREVIEW_CAP, RING_BYTES, RING_EVENTS, WsBatch, WsDirection,
    WsEventKind, WsState, cut, hex_preview,
};
use crate::ws::target::{WsOutgoing, expand_message, ws_message};

/// The largest incoming message or frame a session accepts.
const MAX_INCOMING: usize = 16 << 20;

/// How long a close lets an unfinished write complete before abandoning it without a close frame.
const CLOSE_GRACE: Duration = Duration::from_millis(500);

/// Bounds of a session: how much of its event log is kept and how long a send may take.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct WsOptions {
    max_events: usize,
    max_bytes: usize,
    send_wait: Duration,
}

impl WsOptions {
    /// Keeps 10,000 events or 32 MiB, and gives a send 10 seconds.
    pub fn new() -> WsOptions {
        WsOptions {
            max_events: RING_EVENTS,
            max_bytes: RING_BYTES,
            send_wait: Duration::from_secs(10),
        }
    }

    /// Keeps at most `max_events` events and `max_bytes` bytes of them.
    pub fn ring(mut self, max_events: usize, max_bytes: usize) -> WsOptions {
        self.max_events = max_events;
        self.max_bytes = max_bytes;
        self
    }

    /// Closes the connection when a send takes longer than `wait`.
    pub fn send_timeout(mut self, wait: Duration) -> WsOptions {
        self.send_wait = wait;
        self
    }

    /// How long a send may take before the connection is closed.
    pub(crate) fn send_wait(&self) -> Duration {
        self.send_wait
    }
}

impl Default for WsOptions {
    fn default() -> WsOptions {
        WsOptions::new()
    }
}

/// Why a session operation failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum WsError {
    /// The connection is gone.
    #[error("the WebSocket connection is closed")]
    Closed,
    /// A send outlasted the send timeout, which ends the connection.
    #[error("the send did not finish within {ms} ms, so the connection was closed")]
    TimedOut {
        /// The timeout in milliseconds.
        ms: u64,
    },
    /// The message could not be resolved.
    #[error(transparent)]
    Resolve(#[from] ResolveError),
    /// A raw message was sent on a Socket.IO session.
    #[error("a Socket.IO session sends events with emit, not raw messages")]
    SocketIoRaw,
    /// An emit was asked of a plain WebSocket session.
    #[error("only a Socket.IO session can emit events")]
    NotSocketIo,
}

/// What the handle asks of the task that owns the socket.
pub(crate) enum Command {
    Send {
        outgoing: WsOutgoing,
        reply: oneshot::Sender<Result<u64, WsError>>,
    },
    Emit {
        outgoing: SioOutgoing,
        reply: oneshot::Sender<Result<u64, WsError>>,
    },
    Close,
}

/// The state the socket task writes and every handle reads.
pub(crate) struct Shared {
    ring: Mutex<EventRing>,
    state: Mutex<WsState>,
    /// Bumped on every record and state change, so waiters wake.
    version: watch::Sender<u64>,
    /// Every sensitive value a connect or message has carried, in the order learned.
    hidden: Mutex<Vec<String>>,
    /// The mask built from `hidden`, swapped whole so masking never holds a lock.
    mask: Mutex<Arc<Redactor>>,
    /// The hidden characters the session's messages held, so each is reported once.
    reported: Mutex<HiddenSink>,
}

impl Shared {
    /// An open session with an empty ring bounded by `options`.
    pub(crate) fn new(options: &WsOptions) -> Arc<Shared> {
        Arc::new(Shared {
            ring: Mutex::new(EventRing::new(options.max_events, options.max_bytes)),
            state: Mutex::new(WsState::Open),
            version: watch::Sender::new(0),
            hidden: Mutex::new(Vec::new()),
            mask: Mutex::new(Arc::new(Redactor::none())),
            reported: Mutex::new(HiddenSink::default()),
        })
    }

    /// The warnings a sent message shows for `found`: masked against every value learnt so
    /// far, and only what the session has not reported before.
    pub(crate) fn message_warnings(&self, found: &[HiddenFinding]) -> Vec<Warning> {
        if found.is_empty() {
            return Vec::new();
        }
        let hidden = self.hidden.lock().unwrap_or_else(PoisonError::into_inner);
        let secrets = label_secrets(&[], &hidden);
        drop(hidden);
        (self.reported.lock())
            .unwrap_or_else(PoisonError::into_inner)
            .note_message(found, &secrets)
    }

    /// Adds `values` (empties skipped, duplicates ignored) to what every later event is masked with.
    pub(crate) fn learn(&self, values: &[String]) {
        let mut hidden = self.hidden.lock().unwrap_or_else(PoisonError::into_inner);
        let before = hidden.len();
        for value in values {
            if !value.is_empty() && !hidden.contains(value) {
                hidden.push(value.clone());
            }
        }
        if hidden.len() != before {
            let mask = Arc::new(Redactor::new(&hidden));
            *self.mask.lock().unwrap_or_else(PoisonError::into_inner) = mask;
        }
    }

    /// Records an event stamped now and returns its seq; `None` once `Closed` is recorded.
    pub(crate) fn record(
        &self,
        direction: WsDirection,
        kind: WsEventKind,
        data: String,
        size: u64,
    ) -> Option<u64> {
        self.record_at(SystemTime::now(), direction, kind, data, size)
    }

    /// Records an event stamped `at` and returns its seq; `None` once `Closed` is recorded.
    pub(crate) fn record_at(
        &self,
        at: SystemTime,
        direction: WsDirection,
        kind: WsEventKind,
        mut data: String,
        size: u64,
    ) -> Option<u64> {
        // Mask before the ring cuts the display, with no lock held, so a secret on the cut is
        // never half shown and a huge message never blocks readers.
        let mask = self.mask();
        data = mask.redact(&data);
        let kind = match kind {
            WsEventKind::Opened {
                status,
                headers,
                protocol,
            } => WsEventKind::Opened {
                status,
                headers: headers
                    .into_iter()
                    .map(|(name, value)| {
                        let value = mask.redact_header(&name, &value);
                        (name, value)
                    })
                    .collect(),
                protocol: protocol.map(|p| mask.redact(&p)),
            },
            WsEventKind::Closed { code, reason, by } => WsEventKind::Closed {
                code,
                reason: mask.redact(&reason),
                by,
            },
            WsEventKind::Connected { sid } => WsEventKind::Connected {
                sid: cut(&mask.redact(&sid), NAME_CAP),
            },
            WsEventKind::ConnectError { message } => WsEventKind::ConnectError {
                message: cut(&mask.redact(&message), PREVIEW_CAP),
            },
            WsEventKind::Emitted {
                title,
                event,
                ack_id,
                warnings,
            } => WsEventKind::Emitted {
                title: title.map(|t| cut(&mask.redact(&t), NAME_CAP)),
                event: cut(&mask.redact(&event), NAME_CAP),
                ack_id,
                warnings,
            },
            // The preview comes from the masked data, never from what the caller passed.
            WsEventKind::Event {
                event,
                ack_requested,
                attachments,
                ..
            } => WsEventKind::Event {
                event: cut(&mask.redact(&event), NAME_CAP),
                args_preview: cut(&data, PREVIEW_CAP),
                ack_requested,
                attachments,
            },
            other => other,
        };
        let seq = self
            .ring
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(at, direction, kind, data, size);
        if seq.is_some() {
            self.bump();
        }
        seq
    }

    /// The mask in force now.
    pub(crate) fn mask(&self) -> Arc<Redactor> {
        Arc::clone(&self.mask.lock().unwrap_or_else(PoisonError::into_inner))
    }

    pub(crate) fn set_state(&self, state: WsState) {
        *self.state.lock().unwrap_or_else(PoisonError::into_inner) = state;
        self.bump();
    }

    pub(crate) fn subscribe(&self) -> watch::Receiver<u64> {
        self.version.subscribe()
    }

    fn state(&self) -> WsState {
        *self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn bump(&self) {
        self.version.send_modify(|v| *v = v.wrapping_add(1));
    }
}

/// A live WebSocket connection: send messages, close it, and read its event log.
#[non_exhaustive]
pub struct WsSession {
    shared: Arc<Shared>,
    commands: mpsc::Sender<Command>,
    changes: tokio::sync::Mutex<watch::Receiver<u64>>,
    file: RequestFile,
}

impl std::fmt::Debug for WsSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WsSession")
            .field("state", &self.state())
            .finish_non_exhaustive()
    }
}

impl WsSession {
    /// Sends `message` and returns the seq of its `Sent` event.
    ///
    /// Fails with [`WsError::SocketIoRaw`] on a Socket.IO session, with [`WsError::Closed`] when
    /// the connection is gone, and with [`WsError::TimedOut`] when the send outlasted the send timeout.
    pub async fn send(&self, message: WsOutgoing) -> Result<u64, WsError> {
        self.refuse_raw()?;
        self.ask(|reply| Command::Send {
            outgoing: message,
            reply,
        })
        .await
    }

    /// Resolves `source` against the session's item (`sio_emit`) and emits it; returns the seq of its
    /// `Emitted` event. `NotSocketIo` on a WebSocket session; a resolution failure sends nothing and,
    /// while the session is live, lands as an `Error` event, then returns `WsError::Resolve`.
    pub async fn emit(&self, source: EmitSource, vars: &VarContext) -> Result<u64, WsError> {
        self.emit_from(&self.file, source, vars).await
    }

    /// Resolves saved or ad hoc `source` against `file`, a later draft of the session's item, and
    /// emits it; returns the seq of its `Emitted` event. Only the event, args and ack come from
    /// `file`: the namespace and the connection stay those of the connect. `NotSocketIo` when the
    /// session or `file` is not Socket.IO; a resolution failure sends nothing and, while the
    /// session is live, lands as a masked `Error` event, then returns `WsError::Resolve`.
    pub async fn emit_from(
        &self,
        file: &RequestFile,
        source: EmitSource,
        vars: &VarContext,
    ) -> Result<u64, WsError> {
        if self.file.kind() != RequestKind::SocketIo || file.kind() != RequestKind::SocketIo {
            return Err(WsError::NotSocketIo);
        }
        let outgoing = sio_emit(file, vars, &source).map_err(|e| self.unresolved(e, file, vars))?;
        self.ask(|reply| Command::Emit { outgoing, reply }).await
    }

    /// Hands the task a command carrying a reply channel and waits for its answer.
    async fn ask(
        &self,
        command: impl FnOnce(oneshot::Sender<Result<u64, WsError>>) -> Command,
    ) -> Result<u64, WsError> {
        let (reply, answer) = oneshot::channel();
        self.commands
            .send(command(reply))
            .await
            .map_err(|_| WsError::Closed)?;
        answer.await.unwrap_or(Err(WsError::Closed))
    }

    /// A Socket.IO session speaks only in events, so raw messages stop here.
    fn refuse_raw(&self) -> Result<(), WsError> {
        if self.file.kind() == RequestKind::SocketIo {
            return Err(WsError::SocketIoRaw);
        }
        Ok(())
    }

    /// Resolves `text` against the session's item and sends it as an untitled `text` message.
    pub async fn send_text(&self, text: String, vars: &VarContext) -> Result<u64, WsError> {
        self.refuse_raw()?;
        let resolved = expand_message(&self.file, vars, &text).map(|(data, hidden, found)| {
            WsOutgoing::checked(None, "text".to_owned(), data, hidden, found)
        });
        self.send_resolved(resolved, vars).await
    }

    /// Resolves saved message `index` (`ws_message`) and sends it.
    pub async fn send_saved(&self, index: usize, vars: &VarContext) -> Result<u64, WsError> {
        self.refuse_raw()?;
        self.send_resolved(ws_message(&self.file, vars, index), vars)
            .await
    }

    /// Sends a resolved message. A resolution failure sends nothing and, while the session is
    /// still live, lands as an `Error` event, so `Closed` stays last. A hint each shell words for its
    /// own remedies rides on the returned error only; one worded alike everywhere is in the event too.
    async fn send_resolved(
        &self,
        resolved: Result<WsOutgoing, ResolveError>,
        vars: &VarContext,
    ) -> Result<u64, WsError> {
        match resolved {
            Ok(message) => self.send(message).await,
            Err(e) => Err(self.unresolved(e, &self.file, vars)),
        }
    }

    /// The error for a message of `file` that failed to resolve: `Closed` once the session is, else
    /// the resolution error hinted against `file`, also recorded as an `Error` event so `Closed`
    /// stays last.
    fn unresolved(&self, e: ResolveError, file: &RequestFile, vars: &VarContext) -> WsError {
        if self.state() == WsState::Closed {
            return WsError::Closed;
        }
        let e = e.with_hint(|name| vars.undefined_hint(file, name));
        self.shared
            .record(WsDirection::Info, WsEventKind::Error, e.event_text(), 0);
        WsError::Resolve(e)
    }

    /// Closes the connection and returns once it is closed; at once if it already is.
    pub async fn close(&self) {
        // Subscribe before asking, so the task's state change cannot slip past unseen.
        let mut rx = self.shared.subscribe();
        if self.commands.send(Command::Close).await.is_err() {
            return;
        }
        while self.state() != WsState::Closed {
            if rx.changed().await.is_err() {
                return;
            }
        }
    }

    /// The retained events with seq at least `seq`, and how many of those were evicted.
    pub fn events_since(&self, seq: u64) -> WsBatch {
        self.shared
            .ring
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .since(seq)
    }

    /// Wakes on any record or state change since the last return; at once once Closed.
    /// Waiters on one handle serialise: each call holds the handle's receiver until it returns.
    pub async fn changed(&self) {
        let mut rx = self.changes.lock().await;
        // Once closed nothing more can happen, so a waiter must not sleep forever.
        if self.state() == WsState::Closed {
            rx.borrow_and_update();
            return;
        }
        let _ = rx.changed().await;
    }

    /// The connection's lifecycle state.
    pub fn state(&self) -> WsState {
        self.shared.state()
    }

    /// A change receiver of the caller's own, so no other waiter on this handle can
    /// consume a wake meant for it.
    pub(crate) fn subscribe(&self) -> watch::Receiver<u64> {
        self.shared.subscribe()
    }
}

/// The handle over `shared`; its change receiver is subscribed here, before any task runs.
pub(crate) fn handle(
    shared: Arc<Shared>,
    commands: mpsc::Sender<Command>,
    file: RequestFile,
) -> WsSession {
    let changes = tokio::sync::Mutex::new(shared.subscribe());
    WsSession {
        shared,
        commands,
        changes,
        file,
    }
}

/// Incoming messages and frames capped at 16 MiB.
pub(crate) fn ws_config() -> WebSocketConfig {
    WebSocketConfig::default()
        .max_message_size(Some(MAX_INCOMING))
        .max_frame_size(Some(MAX_INCOMING))
}

/// Spawns the task that owns `ws` and returns its handle (built with `handle`).
pub(crate) fn spawn<S>(
    ws: WebSocketStream<S>,
    shared: Arc<Shared>,
    file: RequestFile,
    keep_alive: Option<Duration>,
    options: &WsOptions,
) -> WsSession
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    // The handle subscribes before the task starts, so no event can predate its receiver.
    let (commands, rx) = mpsc::channel(16);
    let session = handle(Arc::clone(&shared), commands, file);
    // The guard exists before the task does, so even a task dropped unpolled marks Closed.
    let closed = ClosedOnExit(shared);
    tokio::spawn(run(ws, closed, rx, keep_alive, options.send_wait()));
    session
}

/// Marks the session Closed when the socket task ends by any path, a panic included,
/// so `close()` and `changed()` never wait on a task that is gone.
pub(crate) struct ClosedOnExit(pub(crate) Arc<Shared>);

impl Drop for ClosedOnExit {
    fn drop(&mut self) {
        self.0.set_state(WsState::Closed);
    }
}

/// Owns the socket: serves the handle's commands, pings on `keep_alive`, records every
/// message, and ends with exactly one `Closed` event.
async fn run<S: AsyncRead + AsyncWrite + Unpin>(
    mut ws: WebSocketStream<S>,
    closed: ClosedOnExit,
    mut commands: mpsc::Receiver<Command>,
    keep_alive: Option<Duration>,
    send_wait: Duration,
) {
    let shared = &closed.0;
    // A stalled task sends one late ping on waking, not a burst of missed ones.
    let mut ping = keep_alive.map(|every| {
        let mut interval = tokio::time::interval_at(Instant::now() + every, every);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        interval
    });
    // Sends that arrived while a write was stalled, served before anything new.
    let mut queued = VecDeque::new();
    let (code, reason, by) = loop {
        tokio::select! {
            command = async {
                match queued.pop_front() {
                    Some(command) => Some(command),
                    None => commands.recv().await,
                }
            } => match command {
                // A close, or every handle gone: a normal close that waits briefly for the reply.
                None | Some(Command::Close) => {
                    shared.set_state(WsState::Closing);
                    close(&mut ws, 1000).await;
                    break (Some(1000), String::new(), ClosedBy::Client);
                }
                // The handle emits only on a Socket.IO session, whose task is another one.
                Some(Command::Emit { reply, .. }) => {
                    let _ = reply.send(Err(WsError::NotSocketIo));
                }
                Some(Command::Send { outgoing, reply }) => {
                    let frame = Message::text(outgoing.data().to_owned());
                    shared.learn(outgoing.hidden());
                    match write(&mut ws, frame, send_wait, &mut commands, &mut queued).await {
                        Write::Done => {
                            let kind = WsEventKind::Sent {
                                title: outgoing.title().map(str::to_owned),
                                message_type: outgoing.message_type().to_owned(),
                                warnings: shared.message_warnings(outgoing.found()),
                            };
                            let size = outgoing.data().len() as u64;
                            let data = outgoing.data().to_owned();
                            let seq = shared.record(WsDirection::Outgoing, kind, data, size);
                            let _ = reply.send(seq.ok_or(WsError::Closed));
                        }
                        Write::Failed(e) => {
                            let text = format!("the connection was lost while sending: {e}");
                            shared.record(WsDirection::Info, WsEventKind::Error, text, 0);
                            let _ = reply.send(Err(WsError::Closed));
                            break (None, String::new(), ClosedBy::Dropped);
                        }
                        // A peer that stopped reading would stall every later send, so give up.
                        Write::TimedOut => {
                            let ms = u64::try_from(send_wait.as_millis()).unwrap_or(u64::MAX);
                            let text = format!("send timed out after {ms} ms; closing");
                            shared.record(WsDirection::Info, WsEventKind::Error, text, 0);
                            let _ = reply.send(Err(WsError::TimedOut { ms }));
                            break (None, String::new(), ClosedBy::Client);
                        }
                        // The socket is wedged mid-frame, so no close frame can follow it.
                        Write::Interrupted => {
                            record_cut_write(shared, "an unfinished send");
                            let _ = reply.send(Err(WsError::Closed));
                            break (None, String::new(), ClosedBy::Client);
                        }
                    }
                }
            },
            () = async {
                match ping.as_mut() {
                    Some(every) => {
                        every.tick().await;
                    }
                    None => std::future::pending::<()>().await,
                }
            } => {
                let ping = Message::Ping(Bytes::new());
                match write(&mut ws, ping, send_wait, &mut commands, &mut queued).await {
                    Write::Done => {}
                    Write::Interrupted => {
                        record_cut_write(shared, "a keepalive ping");
                        break (None, String::new(), ClosedBy::Client);
                    }
                    Write::Failed(_) | Write::TimedOut => {
                        let text = "the keepalive ping could not be sent".to_owned();
                        shared.record(WsDirection::Info, WsEventKind::Error, text, 0);
                        break (None, String::new(), ClosedBy::Dropped);
                    }
                }
            }
            next = ws.next() => match next {
                Some(Ok(Message::Text(text))) => {
                    let size = text.len() as u64;
                    let kind = WsEventKind::Received { binary: false };
                    shared.record(WsDirection::Incoming, kind, text.as_str().to_owned(), size);
                }
                Some(Ok(Message::Binary(bytes))) => {
                    let kind = WsEventKind::Received { binary: true };
                    // Masked as raw bytes, since a value spelled in hex no longer matches its text forms.
                    let shown = hex_preview(&bytes, &shared.mask());
                    shared.record(WsDirection::Incoming, kind, shown, bytes.len() as u64);
                }
                // tungstenite queues the close reply; draining flushes it.
                Some(Ok(Message::Close(frame))) => {
                    drain(&mut ws).await;
                    break match frame {
                        Some(f) => (Some(u16::from(f.code)), f.reason.as_str().to_owned(), ClosedBy::Server),
                        None => (None, String::new(), ClosedBy::Server),
                    };
                }
                Some(Ok(_)) => {}
                Some(Err(tungstenite::Error::Capacity(_))) => {
                    let text = "the server sent a message over the 16 MiB limit".to_owned();
                    shared.record(WsDirection::Info, WsEventKind::Error, text, 0);
                    break (None, String::new(), ClosedBy::Dropped);
                }
                // A lost connection says why before its Closed, so the tail explains the end.
                Some(Err(e)) => {
                    let text = format!("the connection was lost: {e}");
                    shared.record(WsDirection::Info, WsEventKind::Error, text, 0);
                    break (None, String::new(), ClosedBy::Dropped);
                }
                None => {
                    let text = "the connection was lost without a close frame".to_owned();
                    shared.record(WsDirection::Info, WsEventKind::Error, text, 0);
                    break (None, String::new(), ClosedBy::Dropped);
                }
            },
        }
    };
    let kind = WsEventKind::Closed {
        code,
        reason: reason.clone(),
        by,
    };
    shared.record(WsDirection::Info, kind, reason, 0);
    drop(closed);
}

/// Says why a session closed by the client ends without a close frame: the close cut off `what`.
fn record_cut_write(shared: &Shared, what: &str) {
    let text = format!("the close cut off {what}; no close frame was sent");
    shared.record(WsDirection::Info, WsEventKind::Error, text, 0);
}

/// How a bounded write ended.
pub(crate) enum Write {
    Done,
    Failed(tungstenite::Error),
    TimedOut,
    /// A close came, or every handle went, before the write finished.
    Interrupted,
}

/// Writes `frame` within `send_wait` while still listening to the handle; sends that arrive
/// meanwhile wait in `queued`. A close gives the write `CLOSE_GRACE` to finish, then queues the
/// close to run next, or abandons a write the peer stopped reading.
pub(crate) async fn write<S: AsyncRead + AsyncWrite + Unpin>(
    ws: &mut WebSocketStream<S>,
    frame: Message,
    send_wait: Duration,
    commands: &mut mpsc::Receiver<Command>,
    queued: &mut VecDeque<Command>,
) -> Write {
    let sending = tokio::time::timeout(send_wait, ws.send(frame));
    tokio::pin!(sending);
    loop {
        tokio::select! {
            biased;
            sent = &mut sending => return finished(sent),
            command = commands.recv() => match command {
                None | Some(Command::Close) => break,
                Some(other) => queued.push_back(other),
            },
        }
    }
    match tokio::time::timeout(CLOSE_GRACE, &mut sending).await {
        Ok(sent) => {
            queued.push_front(Command::Close);
            finished(sent)
        }
        Err(_) => Write::Interrupted,
    }
}

/// How a bounded write that ran to its end ended.
fn finished(sent: Result<Result<(), tungstenite::Error>, tokio::time::error::Elapsed>) -> Write {
    match sent {
        Ok(Ok(())) => Write::Done,
        Ok(Err(e)) => Write::Failed(e),
        Err(_) => Write::TimedOut,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ws::event::{WsDirection, WsEvent, WsEventKind};

    fn ws_file() -> RequestFile {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = dir.path().join("w.yml");
        let text = "info:\n  name: w\n  type: websocket\nwebsocket:\n  url: ws://127.0.0.1:1/\n";
        std::fs::write(&path, text).expect("write");
        RequestFile::load(&path).expect("loads")
    }

    fn received(shared: &Shared, data: &str) -> u64 {
        let kind = WsEventKind::Received { binary: false };
        let size = data.len() as u64;
        shared
            .record(WsDirection::Incoming, kind, data.to_owned(), size)
            .expect("open")
    }

    fn outgoing(data: &str) -> WsOutgoing {
        WsOutgoing::new(None, "text".to_owned(), data.to_owned(), Vec::new())
    }

    /// Awaits `wait`, failing the test when it has not finished within a minute.
    async fn bounded<T>(wait: impl Future<Output = T>) -> T {
        match tokio::time::timeout(Duration::from_secs(60), wait).await {
            Ok(out) => out,
            Err(_) => panic!("the wait did not finish within 60 s"),
        }
    }

    /// A handle with no socket task: the test plays the task through the receiver.
    fn detached(options: &WsOptions) -> (WsSession, Arc<Shared>, mpsc::Receiver<Command>) {
        let shared = Shared::new(options);
        let (commands, rx) = mpsc::channel(16);
        (handle(Arc::clone(&shared), commands, ws_file()), shared, rx)
    }

    #[test]
    fn options_default_to_the_spec_bounds_and_a_ten_second_send() {
        let o = WsOptions::new();
        assert_eq!(
            (o.max_events, o.max_bytes, o.send_wait),
            (RING_EVENTS, RING_BYTES, Duration::from_secs(10))
        );
        let o = WsOptions::default()
            .ring(3, 99)
            .send_timeout(Duration::from_millis(5));
        assert_eq!(
            (o.max_events, o.max_bytes, o.send_wait),
            (3, 99, Duration::from_millis(5))
        );
    }

    #[test]
    fn incoming_messages_and_frames_are_capped_at_16_mib() {
        let config = ws_config();
        assert_eq!(
            (config.max_message_size, config.max_frame_size),
            (Some(16 << 20), Some(16 << 20))
        );
    }

    #[tokio::test]
    async fn events_since_reads_the_ring_with_the_option_bounds() {
        let (s, shared, _rx) = detached(&WsOptions::new().ring(3, 1 << 20));
        for n in 0..5 {
            received(&shared, &n.to_string());
        }
        let all = s.events_since(0);
        assert_eq!((all.events.len(), all.dropped), (3, 2));
        assert_eq!(s.events_since(4).events[0].data, "4");
        assert_eq!(s.state(), WsState::Open);
    }

    #[tokio::test]
    async fn record_at_keeps_the_given_time() {
        let (s, shared, _rx) = detached(&WsOptions::new());
        let at = SystemTime::UNIX_EPOCH + Duration::from_secs(7);
        shared.record_at(
            at,
            WsDirection::Info,
            WsEventKind::Connecting,
            "ws://x/".to_owned(),
            0,
        );
        let events: Vec<WsEvent> = s.events_since(0).events;
        assert_eq!((events[0].at, events[0].seq), (at, 0));
    }

    #[tokio::test]
    async fn changed_wakes_on_an_event_and_returns_at_once_once_closed() {
        let (s, shared, _rx) = detached(&WsOptions::new());
        let waiter = async {
            bounded(s.changed()).await;
            s.events_since(0).events.len()
        };
        let (n, _) = tokio::join!(waiter, async {
            tokio::task::yield_now().await;
            received(&shared, "a")
        });
        assert_eq!(n, 1);
        shared.set_state(WsState::Closed);
        for _ in 0..2 {
            tokio::time::timeout(Duration::from_secs(1), s.changed())
                .await
                .expect("returns at once once closed");
        }
    }

    #[tokio::test]
    async fn send_hands_the_message_to_the_task_and_returns_its_reply() {
        let (s, _shared, mut rx) = detached(&WsOptions::new());
        let task = tokio::spawn(async move {
            match rx.recv().await {
                Some(Command::Send { outgoing, reply }) => {
                    let _ = reply.send(Ok(7));
                    outgoing.data().to_owned()
                }
                _ => panic!("expected a send"),
            }
        });
        assert_eq!(bounded(s.send(outgoing("hi"))).await, Ok(7));
        assert_eq!(bounded(task).await.expect("task"), "hi");
    }

    #[tokio::test]
    async fn without_a_task_send_is_closed_and_close_returns_at_once() {
        let (s, _shared, rx) = detached(&WsOptions::new());
        drop(rx);
        assert_eq!(bounded(s.send(outgoing("hi"))).await, Err(WsError::Closed));
        tokio::time::timeout(Duration::from_secs(1), s.close())
            .await
            .expect("close returns at once");
    }

    #[tokio::test]
    async fn close_waits_for_the_task_to_report_closed() {
        let (s, shared, mut rx) = detached(&WsOptions::new());
        tokio::spawn(async move {
            if let Some(Command::Close) = rx.recv().await {
                tokio::task::yield_now().await;
                shared.set_state(WsState::Closed);
            }
        });
        tokio::time::timeout(Duration::from_secs(1), s.close())
            .await
            .expect("closed");
        assert_eq!(s.state(), WsState::Closed);
    }

    use crate::ws::event::ClosedBy;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::DuplexStream;
    use tokio_tungstenite::tungstenite::Message;
    use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
    use tokio_tungstenite::tungstenite::protocol::{CloseFrame, Role};

    type Server = WebSocketStream<DuplexStream>;

    async fn pair(
        buffer: usize,
        keep_alive: Option<Duration>,
        options: WsOptions,
    ) -> (WsSession, Server) {
        let (client, server) = tokio::io::duplex(buffer);
        let client =
            WebSocketStream::from_raw_socket(client, Role::Client, Some(ws_config())).await;
        let server = WebSocketStream::from_raw_socket(server, Role::Server, None).await;
        let shared = Shared::new(&options);
        (
            spawn(client, shared, ws_file(), keep_alive, &options),
            server,
        )
    }

    fn text(data: &str) -> WsOutgoing {
        WsOutgoing::new(
            Some("m".to_owned()),
            "text".to_owned(),
            data.to_owned(),
            Vec::new(),
        )
    }

    /// The events once `done` holds; a minute of virtual time without it fails the test.
    async fn until(s: &WsSession, done: impl Fn(&[WsEvent]) -> bool) -> Vec<WsEvent> {
        let wait = async {
            loop {
                let events = s.events_since(0).events;
                if done(&events) {
                    return events;
                }
                s.changed().await;
            }
        };
        tokio::time::timeout(Duration::from_secs(60), wait)
            .await
            .expect("condition within 60 s")
    }

    fn closed(events: &[WsEvent]) -> bool {
        matches!(
            events.last().map(|e| &e.kind),
            Some(WsEventKind::Closed { .. })
        )
    }

    /// Reads the server side until it ends; the close code the client sent, if any.
    fn serve<S: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
        mut server: WebSocketStream<S>,
    ) -> tokio::task::JoinHandle<Option<u16>> {
        tokio::spawn(async move {
            let mut code = None;
            while let Some(Ok(m)) = server.next().await {
                if let Message::Close(Some(f)) = m {
                    code = Some(u16::from(f.code));
                }
            }
            code
        })
    }

    #[tokio::test(start_paused = true)]
    async fn sends_and_frames_become_events() {
        let (s, mut server) = pair(1 << 16, None, WsOptions::new()).await;
        let seq = bounded(s.send(text("hello"))).await.expect("sent");
        assert_eq!(
            bounded(server.next()).await.expect("frame").expect("ok"),
            Message::text("hello")
        );
        bounded(server.send(Message::text("hi")))
            .await
            .expect("text");
        bounded(server.send(Message::binary(vec![0xde, 0xad])))
            .await
            .expect("binary");
        let events = until(&s, |e| e.len() == 3).await;
        assert_eq!(events[0].seq, seq);
        let sent = WsEventKind::Sent {
            title: Some("m".to_owned()),
            message_type: "text".to_owned(),
            warnings: Vec::new(),
        };
        assert_eq!(
            (
                events[0].direction,
                &events[0].kind,
                events[0].data.as_str(),
                events[0].size
            ),
            (WsDirection::Outgoing, &sent, "hello", 5)
        );
        assert_eq!(
            (&events[1].kind, events[1].data.as_str(), events[1].size),
            (&WsEventKind::Received { binary: false }, "hi", 2)
        );
        assert_eq!(
            (&events[2].kind, events[2].data.as_str(), events[2].size),
            (&WsEventKind::Received { binary: true }, "de ad", 2)
        );
        assert_eq!(s.state(), WsState::Open);
    }

    #[tokio::test(start_paused = true)]
    async fn keepalive_pings_at_the_interval_and_not_without_one() {
        for (keep_alive, want) in [(Some(Duration::from_secs(1)), 3), (None, 0)] {
            let (s, mut server) = pair(1 << 16, keep_alive, WsOptions::new()).await;
            let pings = Arc::new(AtomicUsize::new(0));
            let counted = Arc::clone(&pings);
            tokio::spawn(async move {
                while let Some(Ok(m)) = server.next().await {
                    if m.is_ping() {
                        counted.fetch_add(1, Ordering::SeqCst);
                    }
                }
            });
            tokio::time::sleep(Duration::from_millis(3500)).await;
            assert_eq!(pings.load(Ordering::SeqCst), want, "{keep_alive:?}");
            drop(s);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_peer_that_stops_reading_times_the_send_out_and_closes() {
        let options = WsOptions::new().send_timeout(Duration::from_secs(10));
        let (s, _server) = pair(1024, None, options).await;
        let started = tokio::time::Instant::now();
        let err = bounded(s.send(text(&"x".repeat(64 * 1024))))
            .await
            .expect_err("stalled");
        assert_eq!(err, WsError::TimedOut { ms: 10_000 });
        let waited = started.elapsed();
        assert!(
            waited >= Duration::from_secs(10) && waited < Duration::from_secs(11),
            "{waited:?}"
        );
        let events = until(&s, closed).await;
        let n = events.len();
        assert_eq!(events[n - 2].kind, WsEventKind::Error);
        assert_eq!(events[n - 2].data, "send timed out after 10000 ms; closing");
        assert!(matches!(
            &events[n - 1].kind,
            WsEventKind::Closed {
                code: None,
                by: ClosedBy::Client,
                ..
            }
        ));
        assert_eq!(s.state(), WsState::Closed);
        assert_eq!(bounded(s.send(text("late"))).await, Err(WsError::Closed));
    }

    #[tokio::test(start_paused = true)]
    async fn a_close_during_a_stalled_send_abandons_it_after_the_grace_period() {
        let options = WsOptions::new().send_timeout(Duration::from_secs(10));
        let (s, _server) = pair(1024, None, options).await;
        let s = Arc::new(s);
        let sender = Arc::clone(&s);
        let stalled = tokio::spawn(async move { sender.send(text(&"x".repeat(64 * 1024))).await });
        tokio::time::sleep(Duration::from_millis(100)).await;
        let started = tokio::time::Instant::now();
        bounded(s.close()).await;
        let waited = started.elapsed();
        assert!(
            waited >= CLOSE_GRACE && waited < CLOSE_GRACE + Duration::from_millis(100),
            "{waited:?}"
        );
        assert_eq!(bounded(stalled).await.expect("task"), Err(WsError::Closed));
        assert_ends_mid_send(&s.events_since(0).events, CUT_SEND);
        assert_eq!(s.state(), WsState::Closed);
    }

    const CUT_SEND: &str = "the close cut off an unfinished send; no close frame was sent";
    const CUT_PING: &str = "the close cut off a keepalive ping; no close frame was sent";

    /// The log ends with `reason` for the cut write, then a client close with no code.
    fn assert_ends_mid_send(events: &[WsEvent], reason: &str) {
        let [.., why, last] = events else {
            panic!("{events:?}")
        };
        assert_eq!(
            (&why.kind, why.data.as_str()),
            (&WsEventKind::Error, reason),
            "{events:?}"
        );
        assert!(matches!(
            &last.kind,
            WsEventKind::Closed {
                code: None,
                by: ClosedBy::Client,
                ..
            }
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn a_close_during_a_stalled_keepalive_ping_says_why() {
        let (s, _server) = pair(1024, Some(Duration::from_secs(1)), WsOptions::new()).await;
        // A 1016-byte text is a 1024-byte masked frame, which fills the pipe exactly.
        bounded(s.send(text(&"x".repeat(1016))))
            .await
            .expect("sent");
        tokio::time::sleep(Duration::from_millis(1500)).await;
        bounded(s.close()).await;
        assert_ends_mid_send(&s.events_since(0).events, CUT_PING);
    }

    #[tokio::test(start_paused = true)]
    async fn dropping_the_last_handle_during_a_stalled_send_ends_it_after_the_grace_period() {
        let options = WsOptions::new().send_timeout(Duration::from_secs(10));
        let (client, _server) = tokio::io::duplex(1024);
        let client =
            WebSocketStream::from_raw_socket(client, Role::Client, Some(ws_config())).await;
        let shared = Shared::new(&options);
        let mut changes = shared.subscribe();
        let s = spawn(client, Arc::clone(&shared), ws_file(), None, &options);
        // The only handle lives in the sending task, so aborting it drops the last one.
        let stalled = tokio::spawn(async move { s.send(text(&"x".repeat(64 * 1024))).await });
        tokio::time::sleep(Duration::from_millis(100)).await;
        stalled.abort();
        assert!(bounded(stalled).await.expect_err("aborted").is_cancelled());
        let started = tokio::time::Instant::now();
        bounded(async {
            while shared.state() != WsState::Closed {
                let _ = changes.changed().await;
            }
        })
        .await;
        let waited = started.elapsed();
        assert!(
            waited >= CLOSE_GRACE && waited < CLOSE_GRACE + Duration::from_millis(100),
            "{waited:?}"
        );
        let events = shared
            .ring
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .since(0)
            .events;
        assert_ends_mid_send(&events, CUT_SEND);
    }

    /// A server socket that reads at most 1 KiB every 10 ms: a peer that drains, slowly.
    struct Slow {
        inner: DuplexStream,
        pause: std::pin::Pin<Box<tokio::time::Sleep>>,
    }

    impl AsyncRead for Slow {
        fn poll_read(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
            buf: &mut tokio::io::ReadBuf<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::ready!(self.pause.as_mut().poll(cx));
            let mut bytes = [0u8; 1024];
            let n = buf.remaining().min(bytes.len());
            let mut chunk = tokio::io::ReadBuf::new(&mut bytes[..n]);
            std::task::ready!(std::pin::Pin::new(&mut self.inner).poll_read(cx, &mut chunk))?;
            buf.put_slice(chunk.filled());
            let next = Instant::now() + Duration::from_millis(10);
            self.pause.as_mut().reset(next);
            std::task::Poll::Ready(Ok(()))
        }
    }

    impl AsyncWrite for Slow {
        fn poll_write(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
            data: &[u8],
        ) -> std::task::Poll<std::io::Result<usize>> {
            std::pin::Pin::new(&mut self.inner).poll_write(cx, data)
        }
        fn poll_flush(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::pin::Pin::new(&mut self.inner).poll_flush(cx)
        }
        fn poll_shutdown(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::pin::Pin::new(&mut self.inner).poll_shutdown(cx)
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_close_during_a_draining_send_lets_it_finish_then_closes_normally() {
        let options = WsOptions::new().send_timeout(Duration::from_secs(10));
        let (client, server) = tokio::io::duplex(1024);
        let client =
            WebSocketStream::from_raw_socket(client, Role::Client, Some(ws_config())).await;
        let slow = Slow {
            inner: server,
            pause: Box::pin(tokio::time::sleep(Duration::ZERO)),
        };
        let server = WebSocketStream::from_raw_socket(slow, Role::Server, None).await;
        let seen = serve(server);
        let s = Arc::new(spawn(
            client,
            Shared::new(&options),
            ws_file(),
            None,
            &options,
        ));
        let sender = Arc::clone(&s);
        // 16 KiB at 1 KiB per 10 ms drains in about 160 ms, inside the grace period.
        let draining = tokio::spawn(async move { sender.send(text(&"x".repeat(16 * 1024))).await });
        tokio::time::sleep(Duration::from_millis(20)).await;
        let started = tokio::time::Instant::now();
        bounded(s.close()).await;
        let waited = started.elapsed();
        assert!(
            waited < CLOSE_GRACE + Duration::from_millis(100),
            "{waited:?}"
        );
        assert!(bounded(draining).await.expect("task").is_ok());
        let events = s.events_since(0).events;
        let sent = events
            .iter()
            .filter(|e| matches!(e.kind, WsEventKind::Sent { .. }))
            .count();
        assert_eq!(sent, 1, "{events:?}");
        let [.., sent, last] = events.as_slice() else {
            panic!("{events:?}")
        };
        assert!(matches!(sent.kind, WsEventKind::Sent { .. }), "{events:?}");
        let want = WsEventKind::Closed {
            code: Some(1000),
            reason: String::new(),
            by: ClosedBy::Client,
        };
        assert_eq!(last.kind, want);
        assert_eq!(bounded(seen).await.expect("server"), Some(1000));
    }

    #[tokio::test(start_paused = true)]
    async fn the_servers_close_and_a_dropped_connection_end_the_session() {
        let (s, mut server) = pair(1 << 16, None, WsOptions::new()).await;
        let frame = CloseFrame {
            code: CloseCode::from(4001),
            reason: "bye".into(),
        };
        bounded(server.close(Some(frame))).await.expect("close");
        let events = until(&s, closed).await;
        let last = events.last().expect("closed");
        let want = WsEventKind::Closed {
            code: Some(4001),
            reason: "bye".to_owned(),
            by: ClosedBy::Server,
        };
        assert_eq!((&last.kind, last.data.as_str()), (&want, "bye"));
        assert_eq!(s.state(), WsState::Closed);

        let (s, server) = pair(1 << 16, None, WsOptions::new()).await;
        drop(server);
        let events = until(&s, closed).await;
        let want = WsEventKind::Closed {
            code: None,
            reason: String::new(),
            by: ClosedBy::Dropped,
        };
        assert_eq!(events.last().expect("closed").kind, want);
    }

    #[tokio::test(start_paused = true)]
    async fn close_and_drop_both_send_a_normal_close() {
        let (s, server) = pair(1 << 16, None, WsOptions::new()).await;
        let seen = serve(server);
        bounded(s.close()).await;
        assert_eq!(s.state(), WsState::Closed);
        let want = WsEventKind::Closed {
            code: Some(1000),
            reason: String::new(),
            by: ClosedBy::Client,
        };
        assert_eq!(s.events_since(0).events.last().expect("closed").kind, want);
        assert_eq!(bounded(seen).await.expect("server"), Some(1000));

        let (s, server) = pair(1 << 16, None, WsOptions::new()).await;
        let seen = serve(server);
        drop(s);
        assert_eq!(bounded(seen).await.expect("server"), Some(1000));
    }

    #[tokio::test(start_paused = true)]
    async fn a_socket_task_that_panics_still_leaves_the_session_closed() {
        let (s, shared, _rx) = detached(&WsOptions::new());
        let task = tokio::spawn(async move {
            let _closed = ClosedOnExit(shared);
            panic!("the socket task died");
        });
        assert!(bounded(task).await.expect_err("panicked").is_panic());
        assert_eq!(s.state(), WsState::Closed);
        tokio::time::timeout(Duration::from_secs(1), async {
            s.changed().await;
            bounded(s.close()).await;
        })
        .await
        .expect("waiters return once closed");
    }

    #[tokio::test(start_paused = true)]
    async fn a_lost_connection_logs_why_before_the_dropped_close() {
        let (s, server) = pair(1 << 16, None, WsOptions::new()).await;
        drop(server);
        let events = until(&s, closed).await;
        let [.., why, last] = events.as_slice() else {
            panic!("{events:?}")
        };
        assert_eq!(why.kind, WsEventKind::Error, "{events:?}");
        assert!(
            why.data.starts_with("the connection was lost"),
            "{}",
            why.data
        );
        let want = WsEventKind::Closed {
            code: None,
            reason: String::new(),
            by: ClosedBy::Dropped,
        };
        assert_eq!(last.kind, want);
    }

    #[tokio::test(start_paused = true)]
    async fn a_message_over_the_limit_names_the_limit_and_drops() {
        let (s, mut server) = pair(1 << 16, None, WsOptions::new()).await;
        tokio::spawn(async move {
            let _ = server
                .send(Message::text("x".repeat(MAX_INCOMING + 1)))
                .await;
            while let Some(Ok(_)) = server.next().await {}
        });
        let events = until(&s, closed).await;
        let [.., why, last] = events.as_slice() else {
            panic!("{events:?}")
        };
        assert_eq!(
            (&why.kind, why.data.as_str()),
            (
                &WsEventKind::Error,
                "the server sent a message over the 16 MiB limit"
            )
        );
        assert!(matches!(
            &last.kind,
            WsEventKind::Closed {
                code: None,
                by: ClosedBy::Dropped,
                ..
            }
        ));
        assert!(
            !events
                .iter()
                .any(|e| matches!(e.kind, WsEventKind::Received { .. }))
        );
    }

    /// A socket whose reads never finish and whose writes always fail.
    struct WriteFails;

    impl AsyncRead for WriteFails {
        fn poll_read(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
            _: &mut tokio::io::ReadBuf<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Pending
        }
    }

    impl AsyncWrite for WriteFails {
        fn poll_write(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
            _: &[u8],
        ) -> std::task::Poll<std::io::Result<usize>> {
            std::task::Poll::Ready(Err(std::io::ErrorKind::BrokenPipe.into()))
        }
        fn poll_flush(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }
        fn poll_shutdown(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_write_logs_why_before_the_dropped_close() {
        let ws =
            WebSocketStream::from_raw_socket(WriteFails, Role::Client, Some(ws_config())).await;
        let options = WsOptions::new();
        let s = spawn(ws, Shared::new(&options), ws_file(), None, &options);
        assert_eq!(bounded(s.send(text("x"))).await, Err(WsError::Closed));
        let events = until(&s, closed).await;
        let [.., why, last] = events.as_slice() else {
            panic!("{events:?}")
        };
        assert_eq!(why.kind, WsEventKind::Error, "{events:?}");
        assert!(
            why.data
                .starts_with("the connection was lost while sending"),
            "{}",
            why.data
        );
        let want = WsEventKind::Closed {
            code: None,
            reason: String::new(),
            by: ClosedBy::Dropped,
        };
        assert_eq!(last.kind, want);
    }

    use crate::ws::event::DISPLAY_CAP;

    const SECRET: &str = "s3cr3t-t0ken-value";

    #[tokio::test]
    async fn learned_values_mask_data_and_opened_headers_but_not_size() {
        let (s, shared, _commands) = detached(&WsOptions::new());
        shared.learn(&[SECRET.to_owned(), String::new()]);
        received(&shared, &format!("token is {SECRET}"));
        let opened = WsEventKind::Opened {
            status: 101,
            headers: vec![
                ("x-key".to_owned(), SECRET.to_owned()),
                ("server".to_owned(), "peer".to_owned()),
            ],
            protocol: None,
        };
        shared.record(
            WsDirection::Info,
            opened,
            "101 Switching Protocols".to_owned(),
            0,
        );
        let events = s.events_since(0).events;
        assert_eq!(events[0].data, "token is [redacted]");
        assert_eq!(events[0].size, format!("token is {SECRET}").len() as u64);
        let WsEventKind::Opened { headers, .. } = &events[1].kind else {
            panic!("{:?}", events[1])
        };
        assert!(!headers[0].1.contains(SECRET), "{headers:?}");
        assert_eq!(headers[1], ("server".to_owned(), "peer".to_owned()));
    }

    #[tokio::test]
    async fn a_secret_across_the_display_cut_is_masked_first() {
        let (s, shared, _commands) = detached(&WsOptions::new());
        shared.learn(&[SECRET.to_owned()]);
        received(&shared, &format!("{}{SECRET}", "a".repeat(DISPLAY_CAP - 5)));
        let shown = s.events_since(0).events[0].data.clone();
        assert!(
            !shown.contains(&SECRET[..5]),
            "{}",
            &shown[shown.len() - 20..]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_sent_messages_hidden_values_mask_it_and_every_later_event() {
        let (s, mut server) = pair(1 << 16, None, WsOptions::new()).await;
        let data = format!("key {SECRET}");
        let outgoing = WsOutgoing::new(
            None,
            "text".to_owned(),
            data.clone(),
            vec![SECRET.to_owned()],
        );
        bounded(s.send(outgoing)).await.expect("sent");
        // The wire carries the real value; only the log is masked.
        let echoed = bounded(server.next())
            .await
            .expect("a frame")
            .expect("read");
        assert_eq!(echoed, Message::text(data.clone()));
        bounded(server.send(echoed)).await.expect("echo");
        let events = until(&s, |e| e.len() == 2).await;
        let shown: Vec<&str> = events.iter().map(|e| e.data.as_str()).collect();
        assert_eq!(shown, ["key [redacted]", "key [redacted]"]);
        assert_eq!(events[0].size, data.len() as u64);
    }

    #[tokio::test]
    async fn a_close_reason_and_a_subprotocol_are_masked() {
        let (s, shared, _commands) = detached(&WsOptions::new());
        shared.learn(&[SECRET.to_owned()]);
        let opened = WsEventKind::Opened {
            status: 101,
            headers: Vec::new(),
            protocol: Some(format!("proto-{SECRET}")),
        };
        shared.record(WsDirection::Info, opened, "101".to_owned(), 0);
        let closed = WsEventKind::Closed {
            code: Some(1008),
            reason: format!("bad {SECRET}"),
            by: ClosedBy::Server,
        };
        shared.record(WsDirection::Info, closed, String::new(), 0);
        let events = s.events_since(0).events;
        let WsEventKind::Opened { protocol, .. } = &events[0].kind else {
            panic!("{:?}", events[0])
        };
        assert!(
            !protocol.as_deref().unwrap_or("").contains(SECRET),
            "{protocol:?}"
        );
        let WsEventKind::Closed { reason, .. } = &events[1].kind else {
            panic!("{:?}", events[1])
        };
        assert_eq!(reason, "bad [redacted]");
    }

    /// A session over a duplex pipe that hides `values` from its first event on, as connect does.
    async fn pair_hiding(values: &[String]) -> (WsSession, Server) {
        let (client, server) = tokio::io::duplex(1 << 16);
        let client =
            WebSocketStream::from_raw_socket(client, Role::Client, Some(ws_config())).await;
        let server = WebSocketStream::from_raw_socket(server, Role::Server, None).await;
        let options = WsOptions::new();
        let shared = Shared::new(&options);
        shared.learn(values);
        (spawn(client, shared, ws_file(), None, &options), server)
    }

    fn spaced_hex(bytes: &[u8]) -> String {
        let pairs: Vec<String> = bytes.iter().map(|b| format!("{b:02x}")).collect();
        pairs.join(" ")
    }

    #[tokio::test(start_paused = true)]
    async fn a_secret_inside_a_binary_frame_shows_as_the_marker_in_the_hex() {
        let (s, mut server) = pair_hiding(&[SECRET.to_owned()]).await;
        let mut payload = vec![0xde, 0xad];
        payload.extend_from_slice(SECRET.as_bytes());
        payload.push(0x01);
        let size = payload.len() as u64;
        bounded(server.send(Message::binary(payload)))
            .await
            .expect("binary");
        let events = until(&s, |e| !e.is_empty()).await;
        assert_eq!(events[0].data, "de ad [redacted] 01");
        assert_eq!(events[0].size, size);
    }

    #[tokio::test(start_paused = true)]
    async fn a_secret_across_the_binary_preview_cut_leaves_none_of_its_hex() {
        let (s, mut server) = pair_hiding(&[SECRET.to_owned()]).await;
        // The preview keeps DISPLAY_CAP / 3 + 1 bytes, so the secret starts eight bytes before it ends.
        let mut payload = vec![0xab; DISPLAY_CAP / 3 + 1 - 8];
        payload.extend_from_slice(SECRET.as_bytes());
        payload.extend_from_slice(&[0xab; 64]);
        bounded(server.send(Message::binary(payload)))
            .await
            .expect("binary");
        let events = until(&s, |e| !e.is_empty()).await;
        let shown = &events[0].data;
        assert!(
            !shown.contains(&spaced_hex(&SECRET.as_bytes()[..3])),
            "{}",
            &shown[shown.len() - 40..]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_secret_in_its_utf16_form_inside_a_binary_frame_is_masked() {
        let (s, mut server) = pair_hiding(&[SECRET.to_owned()]).await;
        let wide: Vec<u8> = SECRET.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let mut payload = vec![0x00, 0x01];
        payload.extend_from_slice(&wide);
        bounded(server.send(Message::binary(payload)))
            .await
            .expect("binary");
        let events = until(&s, |e| !e.is_empty()).await;
        assert_eq!(events[0].data, "00 01 [redacted]");
    }

    use crate::ws::collect::{WsEnd, WsStops};

    /// `collect`'s end and every batch its sink saw.
    async fn collected(
        s: &WsSession,
        stops: WsStops,
        cancel: impl std::future::Future<Output = ()>,
    ) -> (WsEnd, Vec<WsBatch>) {
        let mut seen = Vec::new();
        let end = bounded(s.collect(stops, |b| seen.push(b.clone()), cancel)).await;
        (end, seen)
    }

    fn received_data(batches: &[WsBatch]) -> Vec<String> {
        batches
            .iter()
            .flat_map(|b| &b.events)
            .filter(|e| matches!(e.kind, WsEventKind::Received { .. }))
            .map(|e| e.data.clone())
            .collect()
    }

    fn client_close() -> WsEventKind {
        WsEventKind::Closed {
            code: Some(1000),
            reason: String::new(),
            by: ClosedBy::Client,
        }
    }

    #[tokio::test(start_paused = true)]
    async fn count_stops_after_exactly_n_received_even_when_more_wait() {
        let (s, mut server) = pair(1 << 16, None, WsOptions::new()).await;
        for t in ["a", "b", "c"] {
            bounded(server.send(Message::text(t))).await.expect("text");
        }
        until(&s, |e| e.len() == 3).await;
        let closing = serve(server);
        let (end, seen) = collected(&s, WsStops::new().count(2), std::future::pending()).await;
        assert_eq!(end, WsEnd::Count);
        assert_eq!(received_data(&seen), ["a", "b"]);
        let last = seen.last().and_then(|b| b.events.last()).expect("an event");
        assert_eq!(last.kind, client_close());
        assert_eq!(bounded(closing).await.expect("joined"), Some(1000));
    }

    #[tokio::test(start_paused = true)]
    async fn idle_restarts_only_on_a_received_message() {
        let (s, mut server) = pair(1 << 16, None, WsOptions::new()).await;
        let started = tokio::time::Instant::now();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(800)).await;
            bounded(server.send(Message::text("late")))
                .await
                .expect("text");
            while let Some(Ok(_)) = server.next().await {}
        });
        // The send at 1.5 s is outgoing, so the clock still runs from the reply at 0.8 s.
        let send_later = async {
            tokio::time::sleep(Duration::from_millis(1500)).await;
            bounded(s.send(text("out"))).await.expect("sent");
        };
        let stops = WsStops::new().idle(Duration::from_secs(1));
        let ((end, seen), ()) =
            tokio::join!(collected(&s, stops, std::future::pending()), send_later);
        assert_eq!(end, WsEnd::Idle);
        assert_eq!(received_data(&seen), ["late"]);
        let took = started.elapsed();
        assert!(
            took >= Duration::from_millis(1800) && took < Duration::from_millis(1900),
            "{took:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn max_time_ends_and_wins_a_tie_with_idle() {
        for (idle, max, want) in [(1, 1, 1000), (5, 2, 2000)] {
            let (s, server) = pair(1 << 16, None, WsOptions::new()).await;
            let _closing = serve(server);
            let started = tokio::time::Instant::now();
            let stops = WsStops::new()
                .idle(Duration::from_secs(idle))
                .max(Duration::from_secs(max));
            let (end, _) = collected(&s, stops, std::future::pending()).await;
            assert_eq!(end, WsEnd::MaxTime, "idle {idle} s, max {max} s");
            let took = started.elapsed().as_millis();
            assert!(took >= want && took < want + 100, "{took} ms");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_server_close_ends_collection_with_its_code_and_reason() {
        let (s, mut server) = pair(1 << 16, None, WsOptions::new()).await;
        bounded(server.send(Message::text("hi")))
            .await
            .expect("text");
        let frame = CloseFrame {
            code: CloseCode::from(4001),
            reason: "bye".into(),
        };
        bounded(server.close(Some(frame))).await.expect("close");
        let _closing = serve(server);
        let (end, seen) = collected(&s, WsStops::new(), std::future::pending()).await;
        let want = WsEnd::Closed {
            code: Some(4001),
            reason: "bye".to_owned(),
            by: ClosedBy::Server,
        };
        assert_eq!(end, want);
        assert_eq!(received_data(&seen), ["hi"]);
    }

    #[tokio::test(start_paused = true)]
    async fn evictions_reach_the_sink_and_add_up() {
        let (s, mut server) = pair(1 << 16, None, WsOptions::new().ring(3, 1 << 20)).await;
        for i in 0..10 {
            bounded(server.send(Message::text(i.to_string())))
                .await
                .expect("text");
        }
        let frame = CloseFrame {
            code: CloseCode::Normal,
            reason: "bye".into(),
        };
        bounded(server.close(Some(frame))).await.expect("close");
        let _closing = serve(server);
        until(&s, closed).await;
        let (end, seen) = collected(&s, WsStops::new(), std::future::pending()).await;
        assert!(
            matches!(
                end,
                WsEnd::Closed {
                    code: Some(1000),
                    ..
                }
            ),
            "{end:?}"
        );
        let shown: usize = seen.iter().map(|b| b.events.len()).sum();
        let dropped: u64 = seen.iter().map(|b| b.dropped).sum();
        // 10 received and 1 closed; the ring keeps the newest 3.
        assert_eq!((shown, dropped), (3, 8));
    }

    #[tokio::test(start_paused = true)]
    async fn count_zero_ends_at_once() {
        let (s, server) = pair(1 << 16, None, WsOptions::new()).await;
        let closing = serve(server);
        let (end, _) = collected(&s, WsStops::new().count(0), std::future::pending()).await;
        assert_eq!(end, WsEnd::Count);
        assert_eq!(bounded(closing).await.expect("joined"), Some(1000));
    }

    #[tokio::test(start_paused = true)]
    async fn a_dropped_socket_hands_over_the_error_then_the_close() {
        let (s, server) = pair(1 << 16, None, WsOptions::new()).await;
        drop(server);
        let (end, seen) = collected(&s, WsStops::new(), std::future::pending()).await;
        assert!(
            matches!(
                end,
                WsEnd::Closed {
                    code: None,
                    by: ClosedBy::Dropped,
                    ..
                }
            ),
            "{end:?}"
        );
        let kinds: Vec<&WsEventKind> = seen
            .iter()
            .flat_map(|b| &b.events)
            .map(|e| &e.kind)
            .collect();
        assert!(
            matches!(
                kinds.as_slice(),
                [WsEventKind::Error, WsEventKind::Closed { .. }]
            ),
            "{kinds:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_task_that_dies_without_a_close_ends_collection_as_dropped() {
        let (s, shared, _commands) = detached(&WsOptions::new());
        let task = tokio::spawn(async move {
            let _closed = ClosedOnExit(shared);
            panic!("the socket task died");
        });
        assert!(bounded(task).await.expect_err("panicked").is_panic());
        let collecting = collected(&s, WsStops::new(), std::future::pending());
        let (end, seen) = tokio::time::timeout(Duration::from_secs(1), collecting)
            .await
            .expect("collect returns");
        let want = WsEnd::Closed {
            code: None,
            reason: String::new(),
            by: ClosedBy::Dropped,
        };
        assert_eq!(end, want);
        assert!(seen.is_empty(), "{seen:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn cancel_closes_politely_and_hands_over_the_close() {
        let (s, server) = pair(1 << 16, None, WsOptions::new()).await;
        let closing = serve(server);
        let (end, seen) = collected(
            &s,
            WsStops::new(),
            tokio::time::sleep(Duration::from_secs(1)),
        )
        .await;
        assert_eq!(end, WsEnd::Cancelled);
        let kinds: Vec<WsEventKind> = seen
            .iter()
            .flat_map(|b| &b.events)
            .map(|e| e.kind.clone())
            .collect();
        assert_eq!(kinds, [client_close()]);
        assert_eq!(bounded(closing).await.expect("joined"), Some(1000));
    }

    // The task records Closed before it marks the state, so a send resolving in that window
    // sees Open; the ring itself must refuse its Error.
    #[tokio::test(start_paused = true)]
    async fn a_send_failing_between_closed_and_the_state_change_records_nothing() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let root = "opencollection: \"1.0.0\"\ninfo:\n  name: t\n";
        std::fs::write(dir.path().join("opencollection.yml"), root).expect("write");
        let c = crate::Collection::open(dir.path()).expect("opens");
        let vars = VarContext::new(&c, crate::ContextOptions::new()).expect("context");
        let (s, shared, _commands) = detached(&WsOptions::new());
        let close = WsEventKind::Closed {
            code: Some(1000),
            reason: String::new(),
            by: ClosedBy::Server,
        };
        shared.record(WsDirection::Info, close, String::new(), 0);
        assert_eq!(s.state(), WsState::Open);
        let sent = bounded(s.send_text("{{nope}}".to_owned(), &vars)).await;
        assert!(matches!(sent, Err(WsError::Resolve(_))), "{sent:?}");
        let kinds: Vec<WsEventKind> = s
            .events_since(0)
            .events
            .into_iter()
            .map(|e| e.kind)
            .collect();
        assert!(
            matches!(kinds.as_slice(), [WsEventKind::Closed { .. }]),
            "{kinds:?}"
        );
    }

    // An Error offered after the Closed event, as a send racing the close would, is
    // never handed to the sink: collection ends on the Closed itself.
    #[tokio::test(start_paused = true)]
    async fn a_stray_error_after_the_close_is_not_handed_over() {
        let (s, shared, _commands) = detached(&WsOptions::new());
        received(&shared, "hi");
        let close = WsEventKind::Closed {
            code: Some(1000),
            reason: String::new(),
            by: ClosedBy::Server,
        };
        shared.record(WsDirection::Info, close, String::new(), 0);
        shared.record(WsDirection::Info, WsEventKind::Error, "late".to_owned(), 0);
        shared.set_state(WsState::Closed);
        let collecting = collected(&s, WsStops::new(), std::future::pending());
        let (end, seen) = tokio::time::timeout(Duration::from_secs(1), collecting)
            .await
            .expect("collect returns");
        let want = WsEnd::Closed {
            code: Some(1000),
            reason: String::new(),
            by: ClosedBy::Server,
        };
        assert_eq!(end, want);
        let kinds: Vec<&WsEventKind> = seen
            .iter()
            .flat_map(|b| &b.events)
            .map(|e| &e.kind)
            .collect();
        assert!(
            matches!(
                kinds.as_slice(),
                [WsEventKind::Received { .. }, WsEventKind::Closed { .. }]
            ),
            "{kinds:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_stray_error_after_a_cancel_close_is_not_handed_over() {
        let (s, shared, mut commands) = detached(&WsOptions::new());
        // Play the socket task: answer the close, then let a racing send's Error land late.
        tokio::spawn(async move {
            while let Some(c) = commands.recv().await {
                if matches!(c, Command::Close) {
                    let close = WsEventKind::Closed {
                        code: Some(1000),
                        reason: String::new(),
                        by: ClosedBy::Client,
                    };
                    shared.record(WsDirection::Info, close, String::new(), 0);
                    shared.record(WsDirection::Info, WsEventKind::Error, "late".to_owned(), 0);
                    shared.set_state(WsState::Closed);
                }
            }
        });
        let collecting = collected(&s, WsStops::new(), std::future::ready(()));
        let (end, seen) = tokio::time::timeout(Duration::from_secs(1), collecting)
            .await
            .expect("collect returns");
        assert_eq!(end, WsEnd::Cancelled);
        let kinds: Vec<WsEventKind> = seen
            .iter()
            .flat_map(|b| &b.events)
            .map(|e| e.kind.clone())
            .collect();
        assert_eq!(kinds, [client_close()]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_second_waiter_on_the_handle_cannot_starve_collect() {
        let (s, mut server) = pair(1 << 16, None, WsOptions::new()).await;
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            bounded(server.send(Message::text("hi")))
                .await
                .expect("text");
            while let Some(Ok(_)) = server.next().await {}
        });
        // Another shell waits on the same handle and is polled first, so it holds the
        // handle's receiver when the message lands.
        let waiter = async {
            while s.state() != WsState::Closed {
                s.changed().await;
            }
            std::future::pending::<()>().await;
        };
        let collecting = collected(&s, WsStops::new().count(1), std::future::pending());
        let bounded = tokio::time::timeout(Duration::from_secs(5), collecting);
        let (end, seen) = tokio::select! {
            biased;
            () = waiter => unreachable!("the waiter never ends"),
            r = bounded => r.expect("collect sees the message"),
        };
        assert_eq!(end, WsEnd::Count);
        assert_eq!(received_data(&seen), ["hi"]);
    }

    /// One step of a peer that never pauses: a message stamped with its time since `started`,
    /// then the clock moved on 1 ms. Run from the sink, it lands between every drain and the
    /// wait that follows, so a change is ready on every poll.
    fn flood_step(shared: &Shared, started: tokio::time::Instant) {
        received(shared, &started.elapsed().as_millis().to_string());
        let advance = std::pin::pin!(tokio::time::advance(Duration::from_millis(1)));
        // The first poll moves the clock; the yield it then waits on is not needed.
        let _ = advance.poll(&mut std::task::Context::from_waker(std::task::Waker::noop()));
    }

    #[tokio::test(start_paused = true)]
    async fn cancel_ends_collection_during_a_flood() {
        let (s, shared, commands) = detached(&WsOptions::new().ring(1 << 14, 1 << 24));
        drop(commands);
        let started = tokio::time::Instant::now();
        flood_step(&shared, started);
        let cancel = tokio::time::sleep(Duration::from_secs(1));
        let collecting = s.collect(WsStops::new(), |_| flood_step(&shared, started), cancel);
        let end = tokio::time::timeout(Duration::from_secs(30), collecting)
            .await
            .expect("cancel ends the flood before the 30 s bound");
        assert_eq!(end, WsEnd::Cancelled);
        let took = started.elapsed();
        assert!(took < Duration::from_millis(1100), "{took:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn max_time_ends_collection_during_a_flood_and_hands_over_every_earlier_message() {
        let (s, shared, commands) = detached(&WsOptions::new().ring(1 << 14, 1 << 24));
        drop(commands);
        let started = tokio::time::Instant::now();
        flood_step(&shared, started);
        let mut seen = Vec::new();
        let sink = |b: &WsBatch| {
            seen.push(b.clone());
            flood_step(&shared, started);
        };
        let stops = WsStops::new().max(Duration::from_secs(1));
        let collecting = s.collect(stops, sink, std::future::pending());
        let end = tokio::time::timeout(Duration::from_secs(30), collecting)
            .await
            .expect("max time ends the flood before the 30 s bound");
        assert_eq!(end, WsEnd::MaxTime);
        let took = started.elapsed();
        assert!(
            took >= Duration::from_secs(1) && took < Duration::from_millis(1100),
            "{took:?}"
        );
        // Every message stamped before the deadline was recorded before it, so it is owed.
        let before: Vec<String> = received_data(&[s.events_since(0)])
            .into_iter()
            .filter(|d| d.parse::<u128>().is_ok_and(|ms| ms < 1000))
            .collect();
        assert!(before.len() > 900, "{}", before.len());
        let handed = received_data(&seen);
        assert_eq!(handed[..before.len()], before[..]);
    }

    #[test]
    fn a_long_sid_and_emit_title_are_cut_to_the_name_cap() {
        use crate::ws::event::NAME_CAP;
        let shared = Shared::new(&WsOptions::new());
        let long = format!("a{}", "é".repeat(NAME_CAP));
        let connected = WsEventKind::Connected { sid: long.clone() };
        shared
            .record(WsDirection::Incoming, connected, "/chat".to_owned(), 0)
            .expect("open");
        let emitted = WsEventKind::Emitted {
            title: Some(long.clone()),
            event: "e".to_owned(),
            ack_id: None,
            warnings: Vec::new(),
        };
        shared
            .record(WsDirection::Outgoing, emitted, "[]".to_owned(), 2)
            .expect("open");
        // The odd first byte puts the cap inside a two-byte char, so the cut steps back one.
        let want = long[..NAME_CAP - 1].to_owned();
        let events = shared.ring.lock().expect("ring").since(0).events;
        assert_eq!(events[0].kind, WsEventKind::Connected { sid: want.clone() });
        assert_eq!(
            events[1].kind,
            WsEventKind::Emitted {
                title: Some(want),
                event: "e".to_owned(),
                ack_id: None,
                warnings: Vec::new(),
            }
        );
    }

    #[test]
    fn socketio_rows_are_masked_then_cut() {
        use crate::ws::event::{NAME_CAP, PREVIEW_CAP};
        let shared = Shared::new(&WsOptions::new());
        shared.learn(&["s3cret-token".to_owned()]);
        let args = format!("[\"s3cret-token\",\"{}\"]", "x".repeat(1000));
        let event = WsEventKind::Event {
            event: format!("got s3cret-token {}", "é".repeat(200)),
            args_preview: String::new(),
            ack_requested: true,
            attachments: 0,
        };
        shared
            .record(WsDirection::Incoming, event, args, 9)
            .expect("open");
        let emitted = WsEventKind::Emitted {
            title: Some("t s3cret-token".to_owned()),
            event: "e s3cret-token".to_owned(),
            ack_id: Some(3),
            warnings: Vec::new(),
        };
        shared
            .record(WsDirection::Outgoing, emitted, "[]".to_owned(), 2)
            .expect("open");
        let refused = WsEventKind::ConnectError {
            message: format!("s3cret-token {}", "m".repeat(400)),
        };
        shared
            .record(WsDirection::Info, refused, "{}".to_owned(), 0)
            .expect("open");
        let connected = WsEventKind::Connected {
            sid: "s3cret-token".to_owned(),
        };
        shared
            .record(WsDirection::Info, connected, "/chat".to_owned(), 0)
            .expect("open");

        let events = shared.ring.lock().expect("ring").since(0).events;
        let WsEventKind::Event {
            event,
            args_preview,
            ack_requested,
            ..
        } = &events[0].kind
        else {
            panic!("{:?}", events[0].kind);
        };
        assert!(
            event.starts_with("got [redacted] é") && event.len() <= NAME_CAP,
            "{event}"
        );
        assert!(
            args_preview.starts_with("[\"[redacted]\",\"xxx"),
            "{args_preview}"
        );
        assert!(args_preview.len() <= PREVIEW_CAP);
        assert!(*ack_requested);
        assert!(events[0].data.starts_with("[\"[redacted]\""));
        assert_eq!(
            events[1].kind,
            WsEventKind::Emitted {
                title: Some("t [redacted]".to_owned()),
                event: "e [redacted]".to_owned(),
                ack_id: Some(3),
                warnings: Vec::new(),
            }
        );
        let WsEventKind::ConnectError { message } = &events[2].kind else {
            panic!("{:?}", events[2].kind);
        };
        assert!(message.starts_with("[redacted] mmm") && message.len() <= PREVIEW_CAP);
        assert_eq!(
            events[3].kind,
            WsEventKind::Connected {
                sid: "[redacted]".to_owned()
            }
        );
    }
}
