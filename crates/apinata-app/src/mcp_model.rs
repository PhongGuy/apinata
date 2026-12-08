//! A tab's MCP session: the connect attempt with its tool listing, the pump that copies the
//! session's events into the tab's log, the tools and selection, the per-tool argument drafts
//! with the one call in flight, and the phase the badge shows.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::SystemTime;

use apinata_core::{
    ItemPath, McpBatch, McpDirection, McpError, McpEvent, McpEventKind, McpOptions, McpServerInfo,
    McpSession, McpTool, NamedSecret, derived_secrets, replace_secrets,
};
use gpui_kit::{AsyncApp, Context, Entity, Task, WeakEntity};

use crate::command::{Command, McpPrepared};
use crate::executor;
use crate::mcp_log::McpTabLog;
use crate::mcp_result::{ResultBlock, result_blocks};
use crate::settings;
use crate::tokio_bridge;
use crate::workspace::Workspace;
use crate::ws_model::badge_reason;

/// Where the tab's session stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpPhase {
    /// Never connected, or a connect was dropped.
    Idle,
    /// The draft is being resolved, or the session is starting and listing its tools.
    Connecting,
    /// Tools can be called.
    Open,
    /// A close was asked for.
    Closing,
    /// The session ended.
    Closed,
    /// The session could not be opened, for this reason.
    Failed(String),
}

/// How the last tool call ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpCallOutcome {
    /// The server answered; `is_error` marks a tool that reported its own failure.
    Done {
        /// The tool that was called.
        tool: String,
        /// Whether the tool reported a failure.
        is_error: bool,
        /// The result's blocks, masked.
        blocks: Vec<ResultBlock>,
    },
    /// The call never got an answer: a bad draft, a timeout or a broken session.
    Failed {
        /// The tool that was called.
        tool: String,
        /// Why, masked.
        message: String,
    },
}

/// Why a connect attempt failed, with the URL it tried once one was resolved.
struct ConnectFailure {
    url: Option<String>,
    message: String,
}

impl From<String> for ConnectFailure {
    fn from(message: String) -> ConnectFailure {
        ConnectFailure { url: None, message }
    }
}

/// What a good connect hands the model: the session, its tool listing, and the values the
/// target hides.
struct Connected {
    session: McpSession,
    tools: Result<Vec<McpTool>, String>,
    hidden: Vec<String>,
}

/// One tab's session and its log. Dropping the model drops its session.
pub struct McpModel {
    workspace: Entity<Workspace>,
    phase: McpPhase,
    log: McpTabLog,
    attempt: u64,
    session: Option<Arc<McpSession>>,
    connecting: Option<Task<()>>,
    pump: Option<Task<()>>,
    tools: Vec<McpTool>,
    tools_error: Option<String>,
    selected: Option<String>,
    /// The values the connect target hides, kept to mask what tool calls bring back.
    hidden: Vec<String>,
    /// Argument text per tool name, as typed.
    drafts: HashMap<String, String>,
    calling: Option<Task<()>>,
    last_call: Option<McpCallOutcome>,
}

impl McpModel {
    /// A model with no session, connecting through `workspace`'s actors.
    pub fn new(workspace: Entity<Workspace>) -> McpModel {
        McpModel {
            workspace,
            phase: McpPhase::Idle,
            log: McpTabLog::new(),
            attempt: 0,
            session: None,
            connecting: None,
            pump: None,
            tools: Vec::new(),
            tools_error: None,
            selected: None,
            hidden: Vec::new(),
            drafts: HashMap::new(),
            calling: None,
            last_call: None,
        }
    }

    /// Where the session stands.
    pub fn phase(&self) -> &McpPhase {
        &self.phase
    }

    /// What the server said about itself, while the model holds its session.
    pub fn server(&self) -> Option<&McpServerInfo> {
        self.session.as_deref().map(McpSession::server_info)
    }

    /// The tools the open session listed.
    pub fn tools(&self) -> &[McpTool] {
        &self.tools
    }

    /// The selected tool's name.
    pub fn selected_tool(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    /// Selects the tool `name`; ignored unless the session listed it.
    pub fn select_tool(&mut self, name: &str, cx: &mut Context<Self>) {
        if self.tools.iter().any(|t| t.name == name) && self.selected.as_deref() != Some(name) {
            self.selected = Some(name.to_owned());
            cx.notify();
        }
    }

    /// The log of the tab's current session.
    pub fn log(&self) -> &McpTabLog {
        &self.log
    }

    /// Connecting, Open or Closing.
    pub fn is_live(&self) -> bool {
        matches!(
            self.phase,
            McpPhase::Connecting | McpPhase::Open | McpPhase::Closing
        )
    }

    /// Why listing the tools failed on the open session, if it did.
    pub fn tools_error(&self) -> Option<&str> {
        self.tools_error.as_deref()
    }

    /// The argument text typed for `tool`; `{}` until set.
    pub fn args_for(&self, tool: &str) -> String {
        self.drafts
            .get(tool)
            .cloned()
            .unwrap_or_else(|| "{}".to_owned())
    }

    /// Keeps `text` as `tool`'s argument draft.
    pub fn set_args(&mut self, tool: &str, text: String, cx: &mut Context<Self>) {
        if self.drafts.get(tool) != Some(&text) {
            self.drafts.insert(tool.to_owned(), text);
            cx.notify();
        }
    }

    /// Whether a tool call is in flight.
    pub fn is_calling(&self) -> bool {
        self.calling.is_some()
    }

    /// How the last call ended.
    pub fn last_call(&self) -> Option<&McpCallOutcome> {
        self.last_call.as_ref()
    }

    /// Calls the selected tool with its draft; false, doing nothing, unless Open with a
    /// tool selected and no call in flight.
    pub fn call(&mut self, root: &Path, item: ItemPath, cx: &mut Context<Self>) -> bool {
        let (Some(tool), Some(session)) = (self.selected.clone(), self.session.clone()) else {
            return false;
        };
        if self.phase != McpPhase::Open || self.calling.is_some() {
            return false;
        }
        let text = self.args_for(&tool);
        let hidden = self.hidden.clone();
        let attempt = self.attempt;
        let root = root.to_path_buf();
        self.calling = Some(cx.spawn(async move |this, cx| {
            let call = CallJob {
                root,
                item,
                session,
                tool,
                text,
                hidden,
            };
            let Some(outcome) = run_call(&this, call, cx).await else {
                return;
            };
            let _ = this.update(cx, |m, cx| m.finish_call(attempt, outcome, cx));
        }));
        cx.notify();
        true
    }

    /// Records a call's outcome unless the attempt it ran on has since been replaced.
    fn finish_call(&mut self, attempt: u64, outcome: McpCallOutcome, cx: &mut Context<Self>) {
        if attempt != self.attempt {
            return;
        }
        // This runs inside the call task itself, so it is let finish rather than cancelled.
        if let Some(task) = self.calling.take() {
            task.detach();
        }
        self.last_call = Some(outcome);
        cx.notify();
    }

    /// Starts a session for `item` with a fresh log; false, doing nothing, while Connecting,
    /// Open or Closing.
    pub fn connect(&mut self, root: &Path, item: ItemPath, cx: &mut Context<Self>) -> bool {
        if self.is_live() {
            return false;
        }
        self.attempt += 1;
        let attempt = self.attempt;
        self.session = None;
        self.pump = None;
        self.calling = None;
        self.tools.clear();
        self.tools_error = None;
        self.hidden.clear();
        self.log.restart();
        self.phase = McpPhase::Connecting;
        cx.notify();
        let exec = executor::shared(cx).filter(|_| tokio_bridge::is_running(cx));
        let Some(exec) = exec else {
            let failure = "the HTTP client is not ready".to_owned().into();
            self.finish_connect(attempt, Err(failure), cx);
            return true;
        };
        let root = root.to_path_buf();
        self.connecting = Some(cx.spawn(async move |this, cx| {
            let Some(result) = open_session(&this, &root, item, exec, cx).await else {
                return;
            };
            let _ = this.update(cx, |m, cx| m.finish_connect(attempt, result, cx));
        }));
        true
    }

    /// Open: Closing, then Closed on the Closed event. Connecting: drops the attempt, Idle.
    pub fn disconnect(&mut self, cx: &mut Context<Self>) {
        match self.phase {
            McpPhase::Connecting => {
                // Dropping the task aborts the connect; a session that already arrived closes on drop.
                self.connecting = None;
                self.pump = None;
                self.calling = None;
                self.session = None;
                self.attempt += 1;
                self.phase = McpPhase::Idle;
                cx.notify();
            }
            McpPhase::Open => {
                self.calling = None;
                self.phase = McpPhase::Closing;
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
    fn finish_connect(
        &mut self,
        attempt: u64,
        result: Result<Connected, ConnectFailure>,
        cx: &mut Context<Self>,
    ) {
        if attempt != self.attempt || self.phase != McpPhase::Connecting {
            if let Ok(connected) = result {
                close_detached(Arc::new(connected.session), cx);
            }
            return;
        }
        // This may run inside the connecting task itself, so it is let finish rather than cancelled.
        if let Some(task) = self.connecting.take() {
            task.detach();
        }
        match result {
            // No session ever logged, so the attempt and its whole error become the log's rows.
            Err(failure) => {
                let at = SystemTime::now();
                let info = |seq, kind, data| {
                    McpEvent::new(seq, at, McpDirection::Info, kind, data, 0, false)
                };
                let mut events: Vec<_> = (failure.url)
                    .map(|url| info(0, McpEventKind::Connecting, url))
                    .into_iter()
                    .collect();
                events.push(info(
                    events.len() as u64,
                    McpEventKind::Error,
                    failure.message.clone(),
                ));
                self.log.absorb(&McpBatch::new(events, 0));
                self.phase = McpPhase::Failed(failure.message);
            }
            Ok(connected) => {
                match connected.tools {
                    Ok(tools) => self.tools = tools,
                    Err(message) => self.tools_error = Some(message),
                }
                // A selection survives a reconnect while the server still lists that tool.
                let kept =
                    (self.selected.as_ref()).filter(|s| self.tools.iter().any(|t| &t.name == *s));
                self.selected = kept
                    .cloned()
                    .or_else(|| self.tools.first().map(|t| t.name.clone()));
                self.hidden = connected.hidden;
                let session = Arc::new(connected.session);
                self.session = Some(Arc::clone(&session));
                self.phase = McpPhase::Open;
                self.pump =
                    Some(cx.spawn(async move |this, cx| pump(this, session, attempt, cx).await));
            }
        }
        cx.notify();
    }

    /// Adds a batch of the current session's events to the log; true when it ended the session.
    fn absorb(&mut self, batch: &McpBatch, cx: &mut Context<Self>) -> bool {
        self.log.absorb(batch);
        let closed = batch
            .events
            .last()
            .is_some_and(|e| e.kind == McpEventKind::Closed);
        if closed {
            self.phase = McpPhase::Closed;
            self.session = None;
        }
        cx.notify();
        closed
    }
}

/// The badge text of a phase, naming the server once connected.
pub fn badge(phase: &McpPhase, server: Option<&McpServerInfo>) -> String {
    match phase {
        McpPhase::Idle => "Not connected".into(),
        McpPhase::Connecting => "Connecting…".into(),
        McpPhase::Open => match server {
            Some(info) => format!("Connected to {} {}", info.name, info.version),
            None => "Connected".into(),
        },
        McpPhase::Closing => "Closing…".into(),
        McpPhase::Closed => "Closed".into(),
        McpPhase::Failed(reason) => badge_reason(reason),
    }
}

/// Resolves the item's current draft, then on the tokio runtime starts the session and lists
/// its tools. `None` when the model went away meanwhile.
async fn open_session(
    this: &WeakEntity<McpModel>,
    root: &Path,
    item: ItemPath,
    exec: Arc<apinata_core::Executor>,
    cx: &mut AsyncApp,
) -> Option<Result<Connected, ConnectFailure>> {
    let prepared = match prepare(this, root, item, cx).await? {
        Ok(prepared) => prepared,
        Err(message) => return Some(Err(message.into())),
    };
    let context = this
        .update(cx, |_, cx| {
            settings::with_send_settings(&prepared.context, cx)
        })
        .ok()?;
    let target = match apinata_core::prepare_mcp(&prepared.file, &context, root) {
        Ok(target) => target,
        Err(e) => return Some(Err(e.to_string().into())),
    };
    let url = target.url().map(str::to_owned);
    let hidden = target.hidden_values();
    let work = cx.update(|cx| {
        tokio_bridge::spawn(cx, async move {
            let session = exec.connect_mcp(&target, McpOptions::new()).await?;
            // A failed listing leaves a usable session; its exchange is already in the log.
            let tools = session.list_tools().await.map_err(|e| e.to_string());
            Ok::<_, McpError>((session, tools))
        })
    });
    Some(match work.await {
        Ok(Ok((session, tools))) => Ok(Connected {
            session,
            tools,
            hidden,
        }),
        Ok(Err(e)) => Err(ConnectFailure {
            url,
            message: e.to_string(),
        }),
        Err(e) => Err(e.to_string().into()),
    })
}

/// One tool call's inputs, taken from the model when the call starts.
struct CallJob {
    root: std::path::PathBuf,
    item: ItemPath,
    session: Arc<McpSession>,
    tool: String,
    text: String,
    hidden: Vec<String>,
}

/// Resolves the draft against the item's current variables, then sends it on the tokio
/// runtime. A draft that fails to resolve never reaches the session. Every block and message
/// is masked with the connect target's and the arguments' hidden values. `None` when the model
/// went away meanwhile.
async fn run_call(
    this: &WeakEntity<McpModel>,
    job: CallJob,
    cx: &mut AsyncApp,
) -> Option<McpCallOutcome> {
    let CallJob {
        root,
        item,
        session,
        tool,
        text,
        mut hidden,
    } = job;
    let failed = |message: String, secrets: &[NamedSecret]| McpCallOutcome::Failed {
        tool: tool.clone(),
        message: replace_secrets(&message, secrets),
    };
    let prepared = match prepare(this, &root, item, cx).await? {
        Ok(prepared) => prepared,
        Err(message) => return Some(failed(message, &derived_secrets(&hidden))),
    };
    let context = this
        .update(cx, |_, cx| {
            settings::with_send_settings(&prepared.context, cx)
        })
        .ok()?;
    let outgoing = match apinata_core::mcp_call_text(&prepared.file, &context, &tool, &text) {
        Ok(outgoing) => outgoing,
        Err(e) => return Some(failed(e.to_string(), &derived_secrets(&hidden))),
    };
    hidden.extend(outgoing.hidden().iter().cloned());
    let secrets = derived_secrets(&hidden);
    let work =
        cx.update(|cx| tokio_bridge::spawn(cx, async move { session.call(&outgoing).await }));
    Some(match work.await {
        Ok(Ok(result)) => McpCallOutcome::Done {
            tool: tool.clone(),
            is_error: result.is_error,
            blocks: result_blocks(&result, &secrets),
        },
        Ok(Err(e)) => failed(e.to_string(), &secrets),
        Err(e) => failed(e.to_string(), &secrets),
    })
}

/// Asks the collection's actor for `item`'s current draft and its variables. The outer `None`
/// means the model went away.
async fn prepare(
    this: &WeakEntity<McpModel>,
    root: &Path,
    item: ItemPath,
    cx: &mut AsyncApp,
) -> Option<Result<McpPrepared, String>> {
    let (reply, answer) = async_channel::bounded(1);
    let sent = this
        .update(cx, |m, cx| {
            m.workspace.update(cx, |w, cx| {
                w.send(root, Command::McpPrepare { item, reply }, cx)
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

/// Copies the session's events into the model until a batch ends with Closed or the attempt
/// changes, waking whenever the session's log grows.
async fn pump(
    this: WeakEntity<McpModel>,
    session: Arc<McpSession>,
    attempt: u64,
    cx: &mut AsyncApp,
) {
    loop {
        let Ok(Some(next)) =
            this.read_with(cx, |m, _| (m.attempt == attempt).then(|| m.log.next_seq()))
        else {
            return;
        };
        let batch = session.events_since(next);
        let waiting = this.update(cx, |m, cx| {
            (!m.absorb(&batch, cx)).then(|| m.log.next_seq())
        });
        let Ok(Some(next)) = waiting else {
            return;
        };
        session.changed(next).await;
    }
}

/// Closes `session` on the tokio runtime, owned by no one.
fn close_detached(session: Arc<McpSession>, cx: &mut Context<McpModel>) {
    if tokio_bridge::is_running(cx) {
        tokio_bridge::spawn(cx, async move { session.close().await }).detach();
    }
}
