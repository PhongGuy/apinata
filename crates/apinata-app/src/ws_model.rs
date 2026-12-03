//! A tab's WebSocket session: the connect attempt, the pump that copies the session's events
//! into the tab's log, and the phase the badge shows.

use std::path::Path;
use std::sync::Arc;

use apinata_core::{ClosedBy, ItemPath, WsBatch, WsEventKind, WsOptions, WsSession, WsState};
use gpui_kit::{AsyncApp, Context, Entity, Task, WeakEntity};

use crate::command::{Command, WsPrepared};
use crate::executor;
use crate::settings;
use crate::tokio_bridge;
use crate::workspace::Workspace;
use crate::ws_log::WsLog;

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
    /// The connection could not be opened.
    Failed(String),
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
        }
    }

    /// Starts attempt `attempt + 1` for `item`; false, doing nothing, while Connecting, Open or Closing.
    pub fn connect(&mut self, root: &Path, item: ItemPath, cx: &mut Context<Self>) -> bool {
        if self.is_live() {
            return false;
        }
        self.attempt += 1;
        let attempt = self.attempt;
        self.session = None;
        self.pump = None;
        self.restart_log(cx);
        self.phase = WsPhase::Connecting;
        cx.notify();
        let exec = executor::shared(cx).filter(|_| tokio_bridge::is_running(cx));
        let Some(exec) = exec else {
            self.finish_connect(attempt, Err("the HTTP client is not ready".into()), cx);
            return true;
        };
        let (reply, answer) = async_channel::bounded(1);
        let sent = self.workspace.update(cx, |w, cx| {
            w.send(root, Command::WsPrepare { item, reply }, cx)
        });
        if sent.is_none() {
            self.finish_connect(attempt, Err("the collection is not open".into()), cx);
            return true;
        }
        self.connecting = Some(cx.spawn(async move |this, cx| {
            let Some(result) = open_session(&this, answer, exec, cx).await else {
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
                self.attempt += 1;
                self.phase = WsPhase::Idle;
                cx.notify();
            }
            WsPhase::Open => {
                self.phase = WsPhase::Closing;
                if let Some(session) = self.session.clone() {
                    close_detached(session, cx);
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
        result: Result<WsSession, String>,
        cx: &mut Context<Self>,
    ) {
        if attempt != self.attempt || self.phase != WsPhase::Connecting {
            if let Ok(session) = result {
                close_detached(Arc::new(session), cx);
            }
            return;
        }
        // This may run inside the connecting task itself, so it is let finish rather than cancelled.
        if let Some(task) = self.connecting.take() {
            task.detach();
        }
        match result {
            Err(message) => self.phase = WsPhase::Failed(message),
            Ok(session) => {
                let session = Arc::new(session);
                self.session = Some(Arc::clone(&session));
                self.pump =
                    Some(cx.spawn(async move |this, cx| pump(this, session, attempt, cx).await));
            }
        }
        cx.notify();
    }

    /// The current attempt's number; each connect and each dropped attempt counts one.
    pub fn attempt(&self) -> u64 {
        self.attempt
    }

    /// Whether the model holds a session.
    pub fn has_session(&self) -> bool {
        self.session.is_some()
    }

    /// Adds a batch of the current session's events to the log and follows its opening and close.
    pub fn absorb(&mut self, batch: &WsBatch, cx: &mut Context<Self>) {
        self.log.absorb(batch);
        for event in &batch.events {
            match &event.kind {
                WsEventKind::Opened { .. } if self.phase == WsPhase::Connecting => {
                    self.phase = WsPhase::Open;
                }
                WsEventKind::Closed { code, reason, by } => {
                    self.phase = WsPhase::Closed {
                        code: *code,
                        reason: reason.clone(),
                        by: *by,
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

/// The badge text of a phase.
pub fn badge(phase: &WsPhase) -> String {
    match phase {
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
        } => format!("Closed {code} {reason}"),
        WsPhase::Closed { code: None, .. } => "Closed".into(),
        WsPhase::Failed(message) => format!("Failed: {message}"),
    }
}

/// Resolves the item's current draft and runs the handshake on the tokio runtime.
/// `None` when the model went away meanwhile.
async fn open_session(
    this: &WeakEntity<WsModel>,
    answer: async_channel::Receiver<Result<WsPrepared, String>>,
    exec: Arc<apinata_core::Executor>,
    cx: &mut AsyncApp,
) -> Option<Result<WsSession, String>> {
    let prepared = match answer.recv().await {
        Ok(Ok(prepared)) => prepared,
        Ok(Err(message)) => return Some(Err(message)),
        Err(_) => return Some(Err("the collection was closed".into())),
    };
    let context = this
        .update(cx, |_, cx| {
            settings::with_send_settings(&prepared.context, cx)
        })
        .ok()?;
    let target = match apinata_core::prepare_ws(&prepared.file, &context) {
        Ok(target) => target,
        Err(e) => return Some(Err(e.to_string())),
    };
    let handshake = cx.update(|cx| {
        tokio_bridge::spawn(cx, async move {
            exec.connect_ws(&target, WsOptions::new()).await
        })
    });
    Some(match handshake.await {
        Ok(Ok(session)) => Ok(session),
        Ok(Err(e)) => Err(e.to_string()),
        Err(e) => Err(e.to_string()),
    })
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
                if m.attempt == attempt {
                    m.session = None;
                }
            });
            return;
        }
        session.changed().await;
    }
}

/// Closes `session` politely on the tokio runtime, owned by no one.
fn close_detached(session: Arc<WsSession>, cx: &mut Context<WsModel>) {
    if tokio_bridge::is_running(cx) {
        tokio_bridge::spawn(cx, async move { session.close().await }).detach();
    }
}
