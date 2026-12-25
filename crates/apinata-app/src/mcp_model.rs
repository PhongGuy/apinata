//! A tab's MCP session: the connect attempt with its tool listing, the pump that copies the
//! session's events into the tab's log, the tools, resources and prompts with their selections,
//! the argument drafts, the one tool call, read or get in flight, and the phase the badge shows.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use apinata_core::{
    CancelHandle, ExecutionMode, Executor, ItemPath, LaunchConsent, McpAnswered, McpBatch,
    McpDirection, McpError, McpEvent, McpEventKind, McpOptions, McpPrompt, McpResource,
    McpServerInfo, McpSession, McpTarget, McpTool, NamedSecret, RequestResult, RunOptions,
    check_mcp_call, derived_secrets, replace_secrets,
};
use gpui_kit::{AnyWindowHandle, App, AsyncApp, Context, Entity, Subscription, Task, WeakEntity};

use crate::app::AppState;
use crate::approvals::ApprovalsEvent;
use crate::command::{Command, McpPrepared};
use crate::executor;
use crate::mcp_launch::{self, LaunchAnswer, answer_of};
use crate::mcp_launch_dialog::{self, Question};
use crate::mcp_launches;
use crate::mcp_log::McpTabLog;
use crate::mcp_result::{ResultBlock, content_blocks, prompt_blocks, result_blocks};
use crate::script_gate::{self, Gated, Prepared};
use crate::sentence_case::sentence_case;
use crate::settings;
use crate::tokio_bridge;
use crate::ui;
use crate::workspace::Workspace;
use crate::ws_model::cut_reason;

/// What a connect says when the command holds a whole command line instead of a program.
pub const COMMAND_LINE_HELP: &str = "The command includes arguments. Put only the program in the command, such as npx, and each argument in its own row under Process.";

/// Where the tab's session stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpPhase {
    /// Never connected, or a connect was dropped.
    Idle,
    /// The person is being asked whether the item's local command may run.
    Approving,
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

/// Where one of the session's optional lists stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpListing<T> {
    /// Not asked for: no session yet, or the session ended before it answered.
    Unlisted,
    /// Asked for; waiting on the server.
    Listing,
    /// The server does not offer it: undeclared, or it answered -32601.
    NotOffered,
    /// What the server listed.
    Listed(Vec<T>),
    /// The listing failed, for this reason.
    Failed(String),
}

impl<T> McpListing<T> {
    /// A list still waiting on a session that ended is no longer asked for.
    fn abandon(&mut self) {
        if matches!(self, McpListing::Listing) {
            *self = McpListing::Unlisted;
        }
    }
}

/// What a finished request was about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpSubject {
    /// A tool call, by tool name.
    Tool(String),
    /// A resource read, by URI.
    Resource(String),
    /// A prompt get, by prompt name.
    Prompt(String),
}

/// How the last tool call, resource read or prompt get ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpCallOutcome {
    /// The server answered; `is_error` marks a tool that reported its own failure.
    Done {
        /// What was asked for.
        subject: McpSubject,
        /// Whether the tool reported a failure.
        is_error: bool,
        /// The result's blocks, masked.
        blocks: Vec<ResultBlock>,
    },
    /// The request never got an answer: a bad draft, a timeout or a broken session.
    Failed {
        /// What was asked for.
        subject: McpSubject,
        /// Why, masked.
        message: String,
    },
    /// Cancelled before it answered; the session stays open.
    Cancelled {
        /// What was asked for.
        subject: McpSubject,
    },
}

/// Why a connect attempt failed, with the URL it tried once one was resolved, and a short
/// line when the server could not be reached at all.
struct ConnectFailure {
    url: Option<String>,
    message: String,
    summary: Option<String>,
}

impl From<String> for ConnectFailure {
    fn from(message: String) -> ConnectFailure {
        ConnectFailure {
            url: None,
            message,
            summary: None,
        }
    }
}

/// How a connect attempt ended without a session.
enum ConnectEnd {
    /// It could not be opened.
    Failed(ConnectFailure),
    /// The person chose not to run the item's local command.
    Declined,
}

/// What a good connect hands the model: the session, its tool listing, and the values the
/// target hides.
struct Connected {
    session: McpSession,
    /// Whether the session runs a local child, which quit must be able to reach.
    stdio: bool,
    tools: Result<Vec<McpTool>, String>,
    hidden: Vec<String>,
}

/// A tool call's after-call script, tests and assertions, judged once the call answered.
#[derive(Clone)]
pub struct McpChecks {
    /// The judged run row: script output, tests and assertions.
    pub result: Arc<RequestResult>,
    /// Whether the gate turned scripts on for this call.
    pub scripts_ran: bool,
    /// Whether the call had an after-call or tests text for the gate.
    pub had_scripts: bool,
}

/// How long after a request ends a Stop or Escape with none in flight does nothing.
pub const STOP_GRACE: Duration = Duration::from_secs(1);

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
    resources: McpListing<McpResource>,
    prompts: McpListing<McpPrompt>,
    /// The selected resource's URI and prompt's name, kept across reconnects.
    selected_resource: Option<String>,
    selected_prompt: Option<String>,
    /// The resource and prompt listings in flight for the open session.
    listing: Vec<Task<()>>,
    /// The values the connect target hides, kept to mask what tool calls bring back.
    hidden: Vec<String>,
    /// Argument text per tool name, as typed.
    drafts: HashMap<String, String>,
    /// Argument text per prompt and argument name, as typed.
    prompt_drafts: HashMap<(String, String), String>,
    /// The request in flight and what it is about, so only its own button reads as busy.
    calling: Option<(McpSubject, Task<()>)>,
    /// Whether the request in `calling` was handed to the session.
    call_sent: bool,
    /// The grace timer after a request ends, while Stop and Escape do nothing.
    settling: Option<Task<()>>,
    last_call: Option<McpCallOutcome>,
    /// The last call's checks, replaced and cleared together with `last_call`.
    last_checks: Option<McpChecks>,
    /// The last prompt get's argument warnings as displayed, replaced and cleared with `last_call`.
    last_prompt_warnings: Vec<String>,
    /// The window holding the open consent question, closed when the attempt is dropped.
    asking: Option<(AnyWindowHandle, Question)>,
    notice: Option<String>,
    warnings: Vec<String>,
    released: Option<Subscription>,
    /// The collection of the last connect, and whether its target started a local command.
    root: Option<PathBuf>,
    stdio: bool,
    /// Follows forgotten command approvals, so a revoked command's session closes.
    forgotten: Option<Subscription>,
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
            resources: McpListing::Unlisted,
            prompts: McpListing::Unlisted,
            selected_resource: None,
            selected_prompt: None,
            listing: Vec::new(),
            hidden: Vec::new(),
            drafts: HashMap::new(),
            prompt_drafts: HashMap::new(),
            calling: None,
            call_sent: false,
            settling: None,
            last_call: None,
            last_checks: None,
            last_prompt_warnings: Vec::new(),
            asking: None,
            notice: None,
            warnings: Vec::new(),
            released: None,
            root: None,
            stdio: false,
            forgotten: None,
        }
    }

    /// A note about the last connect that is not a failure, such as an approval that could
    /// not be remembered; cleared by the next connect.
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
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

    /// The resources the open session listed, or why there are none.
    pub fn resources(&self) -> &McpListing<McpResource> {
        &self.resources
    }

    /// The prompts the open session listed, or why there are none.
    pub fn prompts(&self) -> &McpListing<McpPrompt> {
        &self.prompts
    }

    /// The selected resource's URI.
    pub fn selected_resource(&self) -> Option<&str> {
        self.selected_resource.as_deref()
    }

    /// Selects the resource at `uri`; ignored unless the session listed it.
    pub fn select_resource(&mut self, uri: &str, cx: &mut Context<Self>) {
        let listed =
            matches!(&self.resources, McpListing::Listed(r) if r.iter().any(|r| r.uri == uri));
        if listed && self.selected_resource.as_deref() != Some(uri) {
            self.selected_resource = Some(uri.to_owned());
            cx.notify();
        }
    }

    /// The selected prompt's name.
    pub fn selected_prompt(&self) -> Option<&str> {
        self.selected_prompt.as_deref()
    }

    /// Selects the prompt `name`; ignored unless the session listed it.
    pub fn select_prompt(&mut self, name: &str, cx: &mut Context<Self>) {
        let listed =
            matches!(&self.prompts, McpListing::Listed(p) if p.iter().any(|p| p.name == name));
        if listed && self.selected_prompt.as_deref() != Some(name) {
            self.selected_prompt = Some(name.to_owned());
            cx.notify();
        }
    }

    /// The log of the tab's current session.
    pub fn log(&self) -> &McpTabLog {
        &self.log
    }

    /// Approving, Connecting, Open or Closing.
    pub fn is_live(&self) -> bool {
        matches!(
            self.phase,
            McpPhase::Approving | McpPhase::Connecting | McpPhase::Open | McpPhase::Closing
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

    /// The draft of argument `arg` of prompt `prompt`; empty when untouched.
    pub fn prompt_arg(&self, prompt: &str, arg: &str) -> String {
        let key = (prompt.to_owned(), arg.to_owned());
        self.prompt_drafts.get(&key).cloned().unwrap_or_default()
    }

    /// Keeps `text` as the draft of argument `arg` of prompt `prompt`.
    pub fn set_prompt_arg(
        &mut self,
        prompt: &str,
        arg: &str,
        text: String,
        cx: &mut Context<Self>,
    ) {
        let key = (prompt.to_owned(), arg.to_owned());
        if self.prompt_drafts.get(&key) != Some(&text) {
            self.prompt_drafts.insert(key, text);
            cx.notify();
        }
    }

    /// Whether a tool call, read or get is in flight.
    pub fn is_calling(&self) -> bool {
        self.calling.is_some()
    }

    /// Whether a tool call or prompt get is being prepared and has not gone to the server.
    pub(crate) fn is_call_unsent(&self) -> bool {
        self.calling.is_some() && !self.call_sent
    }

    /// What the request in flight is about.
    pub fn in_flight(&self) -> Option<&McpSubject> {
        self.calling.as_ref().map(|(subject, _)| subject)
    }

    /// How the last call ended.
    pub fn last_call(&self) -> Option<&McpCallOutcome> {
        self.last_call.as_ref()
    }

    /// The checks the last call ran, when it was a tool call that reached them.
    pub fn last_checks(&self) -> Option<&McpChecks> {
        self.last_checks.as_ref()
    }

    /// The hidden characters the last prompt get's arguments carried, as displayed.
    pub fn last_prompt_warnings(&self) -> &[String] {
        &self.last_prompt_warnings
    }

    /// Calls the selected tool with its draft; false, doing nothing, unless Open with a
    /// listed tool selected and no call in flight.
    pub fn call(&mut self, root: &Path, item: ItemPath, cx: &mut Context<Self>) -> bool {
        let Some(tool) = self.selected.clone() else {
            return false;
        };
        if !self.tools.iter().any(|t| t.name == tool) {
            return false;
        }
        let text = self.args_for(&tool);
        self.start_call(root, item, tool, text, None, cx)
    }

    /// Puts `arguments` in `tool`'s draft, and selects `tool` when the session listed it.
    pub fn load_call(&mut self, tool: &str, arguments: &str, cx: &mut Context<Self>) {
        self.set_args(tool, arguments.to_owned(), cx);
        self.select_tool(tool, cx);
    }

    /// `load_call`, then calls `tool` with that draft even when unlisted; false, doing
    /// nothing, unless Open with the request slot free. `index` is the saved call's place in
    /// the item's call list, which its scripts see when it still names `tool`.
    pub fn run_saved(
        &mut self,
        root: &Path,
        item: ItemPath,
        tool: &str,
        arguments: &str,
        index: Option<usize>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.phase != McpPhase::Open || self.calling.is_some() {
            return false;
        }
        self.load_call(tool, arguments, cx);
        self.start_call(root, item, tool.to_owned(), arguments.to_owned(), index, cx)
    }

    // Calls `tool` with `text` over the open session, unless another request holds the slot.
    fn start_call(
        &mut self,
        root: &Path,
        item: ItemPath,
        tool: String,
        text: String,
        index: Option<usize>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(session) = self.session.clone() else {
            return false;
        };
        if self.phase != McpPhase::Open || self.calling.is_some() {
            return false;
        }
        let attempt = self.attempt;
        let subject = McpSubject::Tool(tool.clone());
        let Some(exec) = executor::shared(cx) else {
            let message = "the HTTP client is not ready".into();
            self.finish_call(
                attempt,
                McpCallOutcome::Failed { subject, message },
                None,
                cx,
            );
            return true;
        };
        let hidden = self.hidden.clone();
        let root = root.to_path_buf();
        let task = cx.spawn(async move |this, cx| {
            let call = CallJob {
                root,
                item,
                session,
                exec,
                tool,
                text,
                index,
                hidden,
            };
            let Some((outcome, checks)) = run_call(&this, call, cx).await else {
                return;
            };
            let _ = this.update(cx, |m, cx| m.finish_call(attempt, outcome, checks, cx));
        });
        self.calling = Some((subject, task));
        self.call_sent = false;
        cx.notify();
        true
    }

    /// The open session, while nothing else is in flight.
    fn idle_session(&self) -> Option<Arc<McpSession>> {
        let idle = self.phase == McpPhase::Open && self.calling.is_none();
        self.session.clone().filter(|_| idle)
    }

    /// Reads the selected resource; false, doing nothing, unless Open with one selected and no
    /// request in flight.
    pub fn read_resource(&mut self, cx: &mut Context<Self>) -> bool {
        let (Some(session), Some(uri)) = (self.idle_session(), self.selected_resource.clone())
        else {
            return false;
        };
        if !matches!(&self.resources, McpListing::Listed(r) if r.iter().any(|r| r.uri == uri)) {
            return false;
        }
        let secrets = derived_secrets(&self.hidden);
        let attempt = self.attempt;
        let target = uri.clone();
        let work = tokio_bridge::spawn(cx, async move { session.read_resource(&target).await });
        let busy = McpSubject::Resource(uri.clone());
        let task = cx.spawn(async move |this, cx| {
            let subject = McpSubject::Resource(uri);
            let outcome = match work.await {
                Ok(Ok(content)) => McpCallOutcome::Done {
                    subject,
                    is_error: false,
                    blocks: content_blocks(&content, &secrets),
                },
                Ok(Err(e)) => failed_outcome(subject, &e.to_string(), &secrets),
                Err(e) => failed_outcome(subject, &e.to_string(), &secrets),
            };
            let _ = this.update(cx, |m, cx| m.finish_call(attempt, outcome, None, cx));
        });
        self.calling = Some((busy, task));
        self.call_sent = true;
        cx.notify();
        true
    }

    /// Gets the selected prompt with its drafts; false, doing nothing, unless Open with one
    /// selected and no request in flight. A blank required argument records a Failed outcome
    /// at once and sends nothing.
    pub fn get_prompt(&mut self, root: &Path, item: ItemPath, cx: &mut Context<Self>) -> bool {
        let (Some(session), Some(name)) = (self.idle_session(), self.selected_prompt.clone())
        else {
            return false;
        };
        let McpListing::Listed(prompts) = &self.prompts else {
            return false;
        };
        let Some(prompt) = prompts.iter().find(|p| p.name == name) else {
            return false;
        };
        // Arguments go in the prompt's own order; a blank optional one is left out.
        let mut args = Vec::new();
        let mut missing = None;
        for arg in &prompt.arguments {
            let draft = self.prompt_arg(&name, &arg.name);
            if !draft.trim().is_empty() {
                args.push((arg.name.clone(), draft));
            } else if arg.required {
                missing = Some(format!("{} is required", arg.name));
                break;
            }
        }
        let attempt = self.attempt;
        if let Some(message) = missing {
            let subject = McpSubject::Prompt(name);
            self.finish_call(
                attempt,
                McpCallOutcome::Failed { subject, message },
                None,
                cx,
            );
            return true;
        }
        let busy = McpSubject::Prompt(name.clone());
        let job = PromptJob {
            root: root.to_path_buf(),
            item,
            session,
            name,
            args,
            hidden: self.hidden.clone(),
        };
        let task = cx.spawn(async move |this, cx| {
            let Some((outcome, warnings)) = run_prompt(&this, job, cx).await else {
                return;
            };
            let _ = this.update(cx, |m, cx| {
                m.finish_call(attempt, outcome, None, cx);
                if attempt == m.attempt {
                    m.last_prompt_warnings = warnings;
                }
            });
        });
        self.calling = Some((busy, task));
        self.call_sent = false;
        cx.notify();
        true
    }

    /// Drops the request in flight, which cancels it on the server, and records it as
    /// Cancelled with no checks; false, doing nothing, when no request is in flight.
    pub fn cancel_call(&mut self, cx: &mut Context<Self>) -> bool {
        // Dropping the task, never detaching it, is what aborts the request and sends the cancel.
        let Some((subject, task)) = self.calling.take() else {
            return false;
        };
        drop(task);
        self.last_call = Some(McpCallOutcome::Cancelled { subject });
        self.last_checks = None;
        self.last_prompt_warnings.clear();
        self.settle(cx);
        cx.notify();
        true
    }

    /// What Stop and Escape do: cancel the request in flight; else nothing within
    /// `STOP_GRACE` of the last one ending; else disconnect a live session. False only when
    /// the session is not live and nothing runs.
    pub fn stop(&mut self, cx: &mut Context<Self>) -> bool {
        if self.cancel_call(cx) {
            return true;
        }
        // A press aimed at a call that just answered must not end the session instead.
        if self.settling.is_some() && self.is_live() {
            return true;
        }
        if self.is_live() {
            self.disconnect(cx);
            return true;
        }
        false
    }

    // Starts the grace window, on the GPUI clock so tests can move past it.
    fn settle(&mut self, cx: &mut Context<Self>) {
        self.settling = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(STOP_GRACE).await;
            let _ = this.update(cx, |m, _| m.settling = None);
        }));
    }

    /// Records a call's outcome and checks unless the attempt it ran on has since been replaced.
    fn finish_call(
        &mut self,
        attempt: u64,
        outcome: McpCallOutcome,
        checks: Option<McpChecks>,
        cx: &mut Context<Self>,
    ) {
        if attempt != self.attempt {
            return;
        }
        // This runs inside the call task itself, so it is let finish rather than cancelled.
        if let Some((_, task)) = self.calling.take() {
            task.detach();
        }
        self.settle(cx);
        self.last_call = Some(outcome);
        self.last_checks = checks;
        self.last_prompt_warnings.clear();
        // An after-call script may have changed cookies through `bru.sendRequest`.
        executor::jar_changed(cx);
        cx.notify();
    }

    /// Starts a session for `item` with a fresh log; false, doing nothing, while Approving,
    /// Connecting, Open or Closing.
    pub fn connect(&mut self, root: &Path, item: ItemPath, cx: &mut Context<Self>) -> bool {
        if self.is_live() {
            return false;
        }
        self.attempt += 1;
        let attempt = self.attempt;
        self.session = None;
        self.pump = None;
        self.calling = None;
        self.settling = None;
        self.tools.clear();
        self.tools_error = None;
        self.listing.clear();
        self.resources = McpListing::Unlisted;
        self.prompts = McpListing::Unlisted;
        self.hidden.clear();
        self.notice = None;
        self.warnings.clear();
        self.last_call = None;
        self.last_checks = None;
        self.last_prompt_warnings.clear();
        self.log.restart();
        self.phase = McpPhase::Connecting;
        self.root = Some(root.to_path_buf());
        self.stdio = false;
        if self.forgotten.is_none()
            && let Some(state) = cx.try_global::<AppState>()
        {
            let approvals = state.approvals.clone();
            self.forgotten = Some(cx.subscribe(&approvals, |m, _, e: &ApprovalsEvent, cx| {
                if let ApprovalsEvent::LaunchesForgotten(root) = e {
                    m.launches_forgotten(root, cx);
                }
            }));
        }
        // A tab closed during the question takes the question with it.
        if self.released.is_none() {
            self.released = Some(cx.on_release(|m: &mut McpModel, cx| {
                if let Some((window, question)) = m.asking.take() {
                    close_question(window, question, cx);
                }
            }));
        }
        cx.notify();
        let exec = executor::shared(cx).filter(|_| tokio_bridge::is_running(cx));
        let Some(exec) = exec else {
            let failure = "the HTTP client is not ready".to_owned().into();
            self.finish_connect(attempt, Err(ConnectEnd::Failed(failure)), cx);
            return true;
        };
        let root = root.to_path_buf();
        self.connecting = Some(cx.spawn(async move |this, cx| {
            let Some(result) = open_session(&this, &root, item, exec, attempt, cx).await else {
                return;
            };
            let _ = this.update(cx, |m, cx| m.finish_connect(attempt, result, cx));
        }));
        true
    }

    /// Open: Closing, then Closed on the Closed event. Approving or Connecting: closes any
    /// question, drops the attempt, Idle.
    pub fn disconnect(&mut self, cx: &mut Context<Self>) {
        match self.phase {
            McpPhase::Approving | McpPhase::Connecting => {
                if let Some((window, question)) = self.asking.take() {
                    close_question(window, question, cx);
                }
                // Dropping the task aborts the connect; a session that already arrived closes on drop.
                self.connecting = None;
                self.pump = None;
                self.calling = None;
                self.settling = None;
                self.session = None;
                self.attempt += 1;
                self.phase = McpPhase::Idle;
                cx.notify();
            }
            McpPhase::Open => {
                self.calling = None;
                self.settling = None;
                self.abandon_lists();
                self.phase = McpPhase::Closing;
                if let Some(session) = self.session.clone() {
                    close_detached(session, cx);
                }
                cx.notify();
            }
            _ => {}
        }
    }

    /// Marks attempt `attempt` as asking `question` in `window`; false, closing that question,
    /// when the attempt is no longer the current Connecting one.
    fn begin_approval(
        &mut self,
        attempt: u64,
        window: AnyWindowHandle,
        question: Question,
        cx: &mut Context<Self>,
    ) -> bool {
        if attempt != self.attempt || self.phase != McpPhase::Connecting {
            close_question(window, question, cx);
            return false;
        }
        self.phase = McpPhase::Approving;
        self.asking = Some((window, question));
        cx.notify();
        true
    }

    /// Back from Approving to Connecting once answered; false when the attempt was replaced.
    fn end_approval(&mut self, attempt: u64, cx: &mut Context<Self>) -> bool {
        if attempt != self.attempt || self.phase != McpPhase::Approving {
            return false;
        }
        self.phase = McpPhase::Connecting;
        self.asking = None;
        cx.notify();
        true
    }

    /// Closes a live stdio session, or the question about one, when `root` is its collection.
    fn launches_forgotten(&mut self, root: &Path, cx: &mut Context<Self>) {
        let live = matches!(
            self.phase,
            McpPhase::Approving | McpPhase::Connecting | McpPhase::Open
        );
        if live && self.stdio && self.root.as_deref().is_some_and(|r| same_root(r, root)) {
            self.disconnect(cx);
        }
    }

    /// Marks attempt `attempt` as one that starts a local command.
    fn mark_stdio(&mut self, attempt: u64) {
        if attempt == self.attempt {
            self.stdio = true;
        }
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

    /// Keeps `note` as the notice of attempt `attempt`, unless it has been replaced.
    fn set_notice(&mut self, attempt: u64, note: String, cx: &mut Context<Self>) {
        if attempt == self.attempt {
            self.notice = Some(note);
            cx.notify();
        }
    }

    /// Applies a connect result; one for an attempt other than the current Connecting one is
    /// ignored and its session closed. Declined goes back to Idle with nothing logged.
    fn finish_connect(
        &mut self,
        attempt: u64,
        result: Result<Connected, ConnectEnd>,
        cx: &mut Context<Self>,
    ) {
        if attempt != self.attempt || self.phase != McpPhase::Connecting {
            // Tracked first, so a quit during the close still kills the child.
            if let Ok(connected) = result {
                let session = Arc::new(connected.session);
                if connected.stdio {
                    let root = self.root.clone().unwrap_or_default();
                    mcp_launches::track(&session, &root, cx);
                }
                close_detached(session, cx);
            }
            return;
        }
        // This may run inside the connecting task itself, so it is let finish rather than cancelled.
        if let Some(task) = self.connecting.take() {
            task.detach();
        }
        match result {
            Err(ConnectEnd::Declined) => self.phase = McpPhase::Idle,
            // No session ever logged, so the attempt and its whole error become the log's rows.
            Err(ConnectEnd::Failed(failure)) => {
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
                // The log keeps the whole error; the badge reads the short line when there is one.
                let shown = failure.summary.unwrap_or(failure.message);
                self.phase = McpPhase::Failed(sentence_case(&shown));
            }
            Ok(connected) => {
                match connected.tools {
                    Ok(tools) => self.tools = tools,
                    Err(message) => self.tools_error = Some(message),
                }
                // A selection survives a reconnect while the server still lists that tool, and
                // a failed or empty listing, which says nothing about it, leaves it alone.
                if !self.tools.is_empty() {
                    let names: Vec<String> = self.tools.iter().map(|t| t.name.clone()).collect();
                    self.selected = keep_or_first(self.selected.take(), &names);
                }
                self.hidden = connected.hidden;
                let session = Arc::new(connected.session);
                if self.stdio {
                    let root = self.root.clone().unwrap_or_default();
                    mcp_launches::track(&session, &root, cx);
                }
                self.session = Some(Arc::clone(&session));
                self.phase = McpPhase::Open;
                self.start_lists(&session, attempt, cx);
                self.pump =
                    Some(cx.spawn(async move |this, cx| pump(this, session, attempt, cx).await));
            }
        }
        cx.notify();
    }

    /// Lists the resources and prompts the server declares, each in its own task so a slow or
    /// failing list holds up neither the tools nor the other list. Undeclared lists send nothing.
    fn start_lists(&mut self, session: &Arc<McpSession>, attempt: u64, cx: &mut Context<Self>) {
        let offers = session.server_info().offers;
        self.resources = if offers.resources {
            let s = Arc::clone(session);
            let work = tokio_bridge::spawn(cx, async move { s.list_resources().await });
            self.listing.push(cx.spawn(async move |this, cx| {
                let listing = listing_of(work.await);
                let _ = this.update(cx, |m, cx| m.finish_resources(attempt, listing, cx));
            }));
            McpListing::Listing
        } else {
            McpListing::NotOffered
        };
        self.prompts = if offers.prompts {
            let s = Arc::clone(session);
            let work = tokio_bridge::spawn(cx, async move { s.list_prompts().await });
            self.listing.push(cx.spawn(async move |this, cx| {
                let listing = listing_of(work.await);
                let _ = this.update(cx, |m, cx| m.finish_prompts(attempt, listing, cx));
            }));
            McpListing::Listing
        } else {
            McpListing::NotOffered
        };
    }

    /// Records the resource listing of the current open attempt, keeping the selection while
    /// the server still lists it or lists nothing.
    fn finish_resources(
        &mut self,
        attempt: u64,
        listing: McpListing<McpResource>,
        cx: &mut Context<Self>,
    ) {
        if attempt != self.attempt || self.phase != McpPhase::Open {
            return;
        }
        let uris = listed_keys(&listing, |r| &r.uri);
        if !uris.is_empty() {
            self.selected_resource = keep_or_first(self.selected_resource.take(), &uris);
        }
        self.resources = listing;
        cx.notify();
    }

    /// Records the prompt listing of the current open attempt, keeping the selection while
    /// the server still lists it or lists nothing.
    fn finish_prompts(
        &mut self,
        attempt: u64,
        listing: McpListing<McpPrompt>,
        cx: &mut Context<Self>,
    ) {
        if attempt != self.attempt || self.phase != McpPhase::Open {
            return;
        }
        let names = listed_keys(&listing, |p| &p.name);
        if !names.is_empty() {
            self.selected_prompt = keep_or_first(self.selected_prompt.take(), &names);
        }
        self.prompts = listing;
        cx.notify();
    }

    /// Drops the listings in flight; a list shown already stays, as the tools do.
    fn abandon_lists(&mut self) {
        self.listing.clear();
        self.resources.abandon();
        self.prompts.abandon();
    }

    /// Adds a batch of the current session's events to the log; true when it ended the session.
    /// Public like the WebSocket and gRPC models' `absorb`, so tests can feed the log directly.
    pub fn absorb(&mut self, batch: &McpBatch, cx: &mut Context<Self>) -> bool {
        self.log.absorb(batch);
        let closed = batch
            .events
            .last()
            .is_some_and(|e| e.kind == McpEventKind::Closed);
        if closed {
            self.phase = McpPhase::Closed;
            self.session = None;
            self.abandon_lists();
        }
        cx.notify();
        closed
    }
}

impl Drop for McpModel {
    // A closed tab ends its local command at once; an HTTP session closes as it drops.
    fn drop(&mut self) {
        if self.stdio
            && let Some(session) = &self.session
        {
            session.kill();
        }
    }
}

/// A list call's result as a listing: -32601 means the server does not offer it.
fn listing_of<T, E: std::fmt::Display>(
    result: Result<Result<Vec<T>, McpError>, E>,
) -> McpListing<T> {
    match result {
        Ok(Ok(items)) => McpListing::Listed(items),
        Ok(Err(McpError::Server { code: -32601, .. })) => McpListing::NotOffered,
        Ok(Err(e)) => McpListing::Failed(e.to_string()),
        Err(e) => McpListing::Failed(e.to_string()),
    }
}

/// The keys of a listing's items, in order; empty unless it is Listed.
fn listed_keys<T>(listing: &McpListing<T>, key: impl Fn(&T) -> &String) -> Vec<String> {
    match listing {
        McpListing::Listed(items) => items.iter().map(|i| key(i).clone()).collect(),
        _ => Vec::new(),
    }
}

/// `kept` while it is still among `keys`, else the first key.
fn keep_or_first(kept: Option<String>, keys: &[String]) -> Option<String> {
    kept.filter(|k| keys.contains(k))
        .or_else(|| keys.first().cloned())
}

/// Whether two collection paths name the same folder, compared as written when either
/// cannot be resolved.
pub(crate) fn same_root(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// Characters of a failure the badge shows before cutting it: room for a short
/// "Couldn't reach host:port: cause" line, with the whole error in the log.
const FAILURE_BADGE_CHARS: usize = 64;

/// The badge text of a phase, naming the server once connected. A failure and a server's name
/// are untrusted, so their hidden characters are marked; the phase itself stays as it was.
pub fn badge(phase: &McpPhase, server: Option<&McpServerInfo>) -> String {
    let text = match phase {
        McpPhase::Idle => "Not connected".into(),
        McpPhase::Approving => "Waiting for approval".into(),
        McpPhase::Connecting => "Connecting…".into(),
        McpPhase::Open => match server {
            Some(info) => format!("Connected to {} {}", info.name, info.version),
            None => "Connected".into(),
        },
        McpPhase::Closing => "Closing…".into(),
        McpPhase::Closed => "Closed".into(),
        McpPhase::Failed(reason) => cut_reason(reason, FAILURE_BADGE_CHARS),
    };
    ui::display_safe(text)
}

/// Resolves the item's current draft, asks before a local command runs, then on the tokio
/// runtime starts the session and lists its tools. `None` when the model went away or the
/// attempt was replaced meanwhile.
async fn open_session(
    this: &WeakEntity<McpModel>,
    root: &Path,
    item: ItemPath,
    exec: Arc<apinata_core::Executor>,
    attempt: u64,
    cx: &mut AsyncApp,
) -> Option<Result<Connected, ConnectEnd>> {
    let failed = |message: String| ConnectEnd::Failed(message.into());
    let prepared = match prepare(this, root, item, cx).await? {
        Ok(prepared) => prepared,
        Err(message) => return Some(Err(failed(message))),
    };
    let context = this
        .update(cx, |_, cx| {
            settings::with_send_settings(&prepared.context, cx)
        })
        .ok()?;
    #[expect(clippy::disallowed_methods, reason = "on the UI thread until #1758")]
    let target = match apinata_core::prepare_mcp(&prepared.file, &context, root) {
        Ok(target) => target,
        Err(apinata_core::ResolveError::McpCommandLine { .. }) => {
            return Some(Err(failed(COMMAND_LINE_HELP.to_owned())));
        }
        Err(e) => {
            let unsent = crate::response_pane::no_token_warnings(&e, &prepared.file, &context);
            this.update(cx, |m, cx| m.keep_warnings(attempt, &unsent, cx))
                .ok()?;
            return Some(Err(failed(crate::response_pane::resolve_line(&e))));
        }
    };
    this.update(cx, |m, cx| m.keep_warnings(attempt, &target.warnings(), cx))
        .ok()?;
    let mut options = McpOptions::new();
    if target.launch().is_some() {
        this.update(cx, |m, _| m.mark_stdio(attempt)).ok()?;
        match consent_for(this, root, &target, attempt, cx).await? {
            Ok(consent) => options = options.consent(consent),
            Err(end) => return Some(Err(end)),
        }
    }
    let url = target.url().map(str::to_owned);
    let hidden = target.hidden_values();
    let stdio = target.launch().is_some();
    let work = cx.update(|cx| {
        tokio_bridge::spawn(cx, async move {
            let session = exec.connect_mcp(&target, options).await?;
            // A failed listing leaves a usable session; its exchange is already in the log.
            let tools = session.list_tools().await.map_err(|e| e.to_string());
            Ok::<_, McpError>((session, tools))
        })
    });
    Some(match work.await {
        Ok(Ok((session, tools))) => Ok(Connected {
            session,
            stdio,
            tools,
            hidden,
        }),
        Ok(Err(e)) => Err(ConnectEnd::Failed(ConnectFailure {
            url,
            message: e.to_string(),
            summary: e.reach_failure().map(ToString::to_string),
        })),
        Err(e) => Err(failed(e.to_string())),
    })
}

/// The consent to start `target`: the recorded one, else the person's answer. `None` when the
/// model went away or the attempt was replaced while asking.
async fn consent_for(
    this: &WeakEntity<McpModel>,
    root: &Path,
    target: &McpTarget,
    attempt: u64,
    cx: &mut AsyncApp,
) -> Option<Result<LaunchConsent, ConnectEnd>> {
    let launch = target.launch()?;
    let failed = |message: &str| ConnectEnd::Failed(message.to_owned().into());
    let (trust, window) = cx.update(|cx| {
        let trust = cx
            .try_global::<AppState>()
            .and_then(|s| s.approvals.read(cx).script_trust().map(Path::to_path_buf));
        (trust, crate::script_gate::dialog_window(cx))
    });
    if let Some(consent) = mcp_launch::approved(trust.as_deref(), root, target) {
        return Some(Ok(consent));
    }
    let Some(window) = window else {
        return Some(Err(failed("Connect needs approval in a window")));
    };
    let rows = mcp_launch::launch_rows(launch);
    // Always is offered only when there is a trust file to remember it in.
    let ask = mcp_launch::launch_ask(trust.is_some(), &rows);
    let question = ask.clone();
    let (answer, asked) = window
        .update(cx, |_, w, cx| {
            mcp_launch_dialog::open(question, rows, w, cx)
        })
        .ok()?;
    if !this
        .update(cx, |m, cx| m.begin_approval(attempt, window, asked, cx))
        .ok()?
    {
        return None;
    }
    let index = answer.recv().await.ok();
    if !this.update(cx, |m, cx| m.end_approval(attempt, cx)).ok()? {
        return None;
    }
    let picked = index.map_or(LaunchAnswer::Cancel, |i| answer_of(&ask, i));
    let once = || {
        LaunchConsent::for_collection(root, target)
            .ok_or_else(|| failed("no random key could be made"))
    };
    Some(match (picked, trust) {
        (LaunchAnswer::Always, Some(path)) => match mcp_launch::remember(&path, root, target) {
            Ok(consent) => Ok(consent),
            Err(e) => {
                let note = format!(
                    "The approval could not be remembered: {e}. It covers this connect only."
                );
                this.update(cx, |m, cx| m.set_notice(attempt, note, cx))
                    .ok()?;
                once()
            }
        },
        (LaunchAnswer::Once | LaunchAnswer::Always, _) => once(),
        (LaunchAnswer::Cancel, _) => Err(ConnectEnd::Declined),
    })
}

/// Withdraws `question` in `window` on the next effect cycle, so a click handler that holds
/// the window is not re-entered; any other dialog stacked with it stays open.
pub(crate) fn close_question(window: AnyWindowHandle, question: Question, cx: &mut App) {
    cx.defer(move |cx| {
        let _ = window.update(cx, |_, w, cx| question.withdraw(w, cx));
    });
}

/// One tool call's inputs, taken from the model when the call starts.
struct CallJob {
    root: std::path::PathBuf,
    item: ItemPath,
    session: Arc<McpSession>,
    exec: Arc<Executor>,
    tool: String,
    text: String,
    index: Option<usize>,
    hidden: Vec<String>,
}

/// Resolves the draft against the item's current variables, gates its after-call and tests
/// texts, sends it on the tokio runtime, then judges the answer there. A draft that fails to
/// resolve never reaches the session. Every block and message is masked with the connect
/// target's and the arguments' hidden values. `None` when the model went away meanwhile.
async fn run_call(
    this: &WeakEntity<McpModel>,
    job: CallJob,
    cx: &mut AsyncApp,
) -> Option<(McpCallOutcome, Option<McpChecks>)> {
    let CallJob {
        root,
        item,
        session,
        exec,
        tool,
        text,
        index,
        hidden,
    } = job;
    let subject = McpSubject::Tool(tool.clone());
    let failed = |message: String, secrets: &[NamedSecret]| {
        (failed_outcome(subject.clone(), &message, secrets), None)
    };
    let (file, context) = match resolve(this, &root, item.clone(), cx).await? {
        Ok(resolved) => resolved,
        Err(message) => return Some(failed(message, &derived_secrets(&hidden))),
    };
    // A call list edited in flight may have put another call at this index.
    let index = index.filter(|&i| file.mcp_calls().get(i).is_some_and(|c| c.tool == tool));
    let outgoing = match apinata_core::mcp_call_text(&file, &context, &tool, &text) {
        Ok(outgoing) => outgoing,
        Err(e) => {
            let e = e.with_hint(|name| context.undefined_hint(&file, name));
            let line = crate::response_pane::resolve_line(&e);
            return Some(failed(line, &derived_secrets(&hidden)));
        }
    };
    let mut masked = hidden.clone();
    masked.extend(outgoing.hidden().iter().cloned());
    let secrets = derived_secrets(&masked);
    // Every text the check may run is offered to the gate, and an Ask is answered before sending.
    let texts = script_gate::call_texts(&item, &file, &context);
    let had_scripts = !texts.is_empty();
    let Gated { scripts, admitted } = match script_gate::prepare_texts(root, texts, cx) {
        Prepared::Ready(gated) => gated,
        Prepared::Ask(question) => question.ask(cx).await,
    };
    let scripts_ran = scripts.is_enabled();
    this.update(cx, |m, _| m.call_sent = true).ok()?;
    let work = cx.update(|cx| {
        tokio_bridge::spawn(cx, async move {
            let started = Instant::now();
            let answer = session.call(&outgoing).await;
            (answer, started.elapsed(), outgoing)
        })
    });
    let (answer, round_trip, outgoing) = match work.await {
        Ok((Ok(answer), round_trip, outgoing)) => (answer, round_trip, outgoing),
        Ok((Err(e), _, _)) => return Some(failed(e.to_string(), &secrets)),
        Err(e) => return Some(failed(e.to_string(), &secrets)),
    };
    let outcome = McpCallOutcome::Done {
        subject: subject.clone(),
        is_error: answer.is_error,
        blocks: result_blocks(&answer, &secrets),
    };
    // The target's values go in as `hidden`; check_mcp_call adds the call's own.
    let answered = McpAnswered::new(outgoing, answer, round_trip)
        .saved_call(index)
        .hidden(hidden);
    let opts = RunOptions::new()
        .execution_mode(ExecutionMode::Standalone)
        .scripts(scripts);
    let check = cx.update(|cx| {
        tokio_bridge::spawn(cx, async move {
            check_mcp_call(
                item,
                &file,
                answered,
                &context,
                &exec,
                &opts,
                &CancelHandle::new(),
            )
            .await
        })
    });
    let checks = (check.await.ok()).map(|result| McpChecks {
        result: Arc::new(result),
        scripts_ran,
        had_scripts,
    });
    admitted.save(cx).await;
    Some((outcome, checks))
}

/// One prompt get's inputs, taken from the model when the get starts.
struct PromptJob {
    root: PathBuf,
    item: ItemPath,
    session: Arc<McpSession>,
    name: String,
    args: Vec<(String, String)>,
    hidden: Vec<String>,
}

/// Resolves the argument drafts against the item's current variables, then gets the prompt on
/// the tokio runtime, masking as `run_call` does, with the arguments' warnings as displayed.
/// `None` when the model went away meanwhile.
async fn run_prompt(
    this: &WeakEntity<McpModel>,
    job: PromptJob,
    cx: &mut AsyncApp,
) -> Option<(McpCallOutcome, Vec<String>)> {
    let PromptJob {
        root,
        item,
        session,
        name,
        args,
        mut hidden,
    } = job;
    let subject = McpSubject::Prompt(name.clone());
    let failed = |message: String, secrets: &[NamedSecret]| {
        failed_outcome(subject.clone(), &message, secrets)
    };
    let (file, context) = match resolve(this, &root, item, cx).await? {
        Ok(resolved) => resolved,
        Err(message) => return Some((failed(message, &derived_secrets(&hidden)), Vec::new())),
    };
    let call = match apinata_core::mcp_prompt(&file, &context, &name, &args) {
        Ok(call) => call,
        Err(e) => {
            let e = e.with_hint(|name| context.undefined_hint(&file, name));
            let line = crate::response_pane::resolve_line(&e);
            return Some((failed(line, &derived_secrets(&hidden)), Vec::new()));
        }
    };
    let warnings = crate::response_pane::warning_texts(call.warnings());
    hidden.extend(call.hidden().iter().cloned());
    let secrets = derived_secrets(&hidden);
    this.update(cx, |m, _| m.call_sent = true).ok()?;
    let work =
        cx.update(|cx| tokio_bridge::spawn(cx, async move { session.get_prompt(&call).await }));
    // Only an answered get shows warnings, so a failed one keeps none.
    Some(match work.await {
        Ok(Ok(result)) => {
            let blocks = prompt_blocks(&result, &secrets);
            let done = McpCallOutcome::Done {
                subject: subject.clone(),
                is_error: false,
                blocks,
            };
            (done, warnings)
        }
        Ok(Err(e)) => (failed(e.to_string(), &secrets), Vec::new()),
        Err(e) => (failed(e.to_string(), &secrets), Vec::new()),
    })
}

/// A Failed outcome for `subject` with `message` masked.
fn failed_outcome(subject: McpSubject, message: &str, secrets: &[NamedSecret]) -> McpCallOutcome {
    McpCallOutcome::Failed {
        subject,
        message: replace_secrets(message, secrets),
    }
}

/// `item`'s current draft with its variables and the app's send settings. The outer `None`
/// means the model went away.
async fn resolve(
    this: &WeakEntity<McpModel>,
    root: &Path,
    item: ItemPath,
    cx: &mut AsyncApp,
) -> Option<Result<(apinata_core::RequestFile, apinata_core::VarContext), String>> {
    let prepared = match prepare(this, root, item, cx).await? {
        Ok(prepared) => prepared,
        Err(message) => return Some(Err(message)),
    };
    let context = this
        .update(cx, |_, cx| {
            settings::with_send_settings(&prepared.context, cx)
        })
        .ok()?;
    Some(Ok((prepared.file, context)))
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

/// Closes `session` on the tokio runtime, owned by no one. With the runtime already gone it
/// is killed instead, which records Closed at once so the tab never waits in Closing.
fn close_detached(session: Arc<McpSession>, cx: &mut Context<McpModel>) {
    if tokio_bridge::is_running(cx) {
        tokio_bridge::spawn(cx, async move { session.close().await }).detach();
    } else {
        session.kill();
    }
}

#[cfg(test)]
mod tests {
    use super::keep_or_first;

    fn keys(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| (*n).to_owned()).collect()
    }

    #[test]
    fn keep_or_first_keeps_a_selection_still_listed_past_the_first() {
        let kept = keep_or_first(Some("b".to_owned()), &keys(&["a", "b", "c"]));
        assert_eq!(kept.as_deref(), Some("b"));
    }

    #[test]
    fn keep_or_first_falls_back_to_the_first_when_the_selection_is_gone() {
        let kept = keep_or_first(Some("gone".to_owned()), &keys(&["a", "b"]));
        assert_eq!(kept.as_deref(), Some("a"));
    }

    #[test]
    fn keep_or_first_clears_when_the_list_is_empty() {
        assert_eq!(keep_or_first(Some("a".to_owned()), &[]), None);
        assert_eq!(keep_or_first(None, &[]), None);
    }
}
