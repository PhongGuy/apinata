//! What a send shares with its script phases, and the installers that expose it to scripts.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Instant;

use super::engine::Installer;
use super::grpc_call::GrpcCall;
use super::mcp_call::McpCallView;
use super::{CapabilityRefusal, ExecutionMode, PhaseGrants, RunnerControl, ScriptPhase};
use crate::CancelHandle;
use crate::assertion::AssertionOutcome;
use crate::context::VarContext;
use crate::cookies::SetCookie;
use crate::execute::{ExecError, Executor};
use crate::hidden_place::{HiddenSink, LabelMask, label_secrets};
use crate::request::RequestFile;
use crate::resolve::{PreparedRequest, Warning};
use crate::response::Response;
use crate::runner::{Guard, Nesting};

const DEFERRED: &str = include_str!("deferred.js");

/// One send's state, shared by every phase of it. The installers of later tasks read and edit
/// it; `send_one` takes the edited request and the sensitive values back out.
pub(crate) struct HostState {
    pub(crate) ctx: VarContext,
    pub(crate) request: RequestFile,
    /// What the send exchanges with its server, which the request and response objects read.
    pub(crate) exchange: Exchange,
    pub(crate) mode: ExecutionMode,
    /// Sensitive values a script read, so callers can redact what it logged.
    pub(crate) sensitive: Arc<Mutex<Vec<String>>>,
    /// The host policy's refusals of a script's own sends, once each, so a caller can ask for them.
    pub(crate) refused: Mutex<Vec<ExecError>>,
    /// The hidden characters found in the requests the scripts sent and ran, for the row.
    pub(crate) hidden: Mutex<HiddenSink>,
    /// The run's executor, guard and cancel handle, which a script's own sends go through.
    pub(crate) exec: Arc<Executor>,
    pub(crate) guard: Option<Guard>,
    pub(crate) cancel: CancelHandle,
    /// What scripts asked of the runner; the runner decides which of it to honour.
    pub(crate) control: Mutex<RunnerControl>,
    /// The request's assertion verdicts, set before the tests phase for `getAssertionResults`.
    pub(crate) assertions: OnceLock<Vec<AssertionOutcome>>,
    /// The send's nesting level, through which `bru.runRequest` runs another request.
    pub(crate) nesting: Nesting,
    /// Each cookie the scripts wrote or removed, with the phase whose script did it, in
    /// write order.
    pub(crate) cookies: Mutex<Vec<(ScriptPhase, SetCookie)>>,
    /// The first shared-state call a script of a parallel run made, which errors the send.
    parallel_refused: Mutex<Option<String>>,
    /// Each distinct capability refusal the scripts met, in the order first met.
    pub(crate) capability_refused: Mutex<Vec<CapabilityRefusal>>,
    /// The HTML a script last handed `bru.visualize`.
    pub(crate) visualization: Mutex<Option<String>>,
    /// Each failed own send's error as the script read it, with the text shown in its place.
    send_errors: Mutex<Vec<(String, String)>>,
}

/// The kind of send a script runs around, with the state its request and response objects use.
pub(crate) enum Exchange {
    Http(Box<HttpExchange>),
    GrpcCall(Box<GrpcCall>),
    McpCall(Box<McpCallView>),
}

/// An HTTP send's script state: the request scripts edit, then the response they read.
pub(crate) struct HttpExchange {
    pub(crate) prepared: Arc<Mutex<PreparedRequest>>,
    /// The response, set once it arrives, for the post-response and tests phases.
    pub(crate) response: OnceLock<Response>,
    /// The body a script set with `res.setBody`, which later phases and the assertions read
    /// in place of the response's own.
    pub(crate) response_body: Mutex<Option<serde_json::Value>>,
}

impl Exchange {
    /// An HTTP send of `prepared`, before its response arrives.
    pub(crate) fn http(prepared: PreparedRequest) -> Exchange {
        Exchange::Http(Box::new(HttpExchange {
            prepared: Arc::new(Mutex::new(prepared)),
            response: OnceLock::new(),
            response_body: Mutex::new(None),
        }))
    }

    /// A gRPC call of `request`, before before-call-start runs.
    pub(crate) fn grpc(request: &RequestFile, ctx: &VarContext) -> Exchange {
        Exchange::GrpcCall(Box::new(GrpcCall::new(request, ctx)))
    }

    /// A returned MCP call, as its after-response and tests scripts see it.
    pub(crate) fn mcp(view: McpCallView) -> Exchange {
        Exchange::McpCall(Box::new(view))
    }
}

impl HostState {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        ctx: &VarContext,
        request: &RequestFile,
        exchange: Exchange,
        mode: ExecutionMode,
        exec: Arc<Executor>,
        guard: Option<Guard>,
        cancel: CancelHandle,
        nesting: Nesting,
    ) -> HostState {
        HostState {
            ctx: ctx.clone(),
            request: request.clone(),
            exchange,
            mode,
            sensitive: Arc::new(Mutex::new(Vec::new())),
            refused: Mutex::new(Vec::new()),
            hidden: Mutex::default(),
            exec,
            guard,
            cancel,
            control: Mutex::new(RunnerControl::default()),
            assertions: OnceLock::new(),
            nesting,
            cookies: Mutex::new(Vec::new()),
            parallel_refused: Mutex::new(None),
            capability_refused: Mutex::new(Vec::new()),
            visualization: Mutex::new(None),
            send_errors: Mutex::new(Vec::new()),
        }
    }

    /// The HTTP side of the send; `None` on a gRPC or MCP call.
    pub(crate) fn http(&self) -> Option<&HttpExchange> {
        match &self.exchange {
            Exchange::Http(http) => Some(http),
            _ => None,
        }
    }

    /// The gRPC call; `None` on any other send.
    pub(crate) fn grpc(&self) -> Option<&GrpcCall> {
        match &self.exchange {
            Exchange::GrpcCall(call) => Some(call),
            _ => None,
        }
    }

    /// The returned MCP call; `None` on any other send.
    pub(crate) fn mcp(&self) -> Option<&McpCallView> {
        match &self.exchange {
            Exchange::McpCall(call) => Some(call),
            _ => None,
        }
    }

    /// Whether this send belongs to a parallel run, where shared state is off limits.
    pub(crate) fn parallel(&self) -> bool {
        self.nesting.parallel()
    }

    /// Whether this send belongs to a load run.
    pub(crate) fn load(&self) -> bool {
        self.nesting.load()
    }

    /// Refuses `what` because of the kind of `run` this is: the refusal is kept so the send
    /// errors even when the script catches it, and the message is returned for the script to throw.
    pub(crate) fn refuse_in(&self, what: &str, run: &str) -> String {
        let message = format!("{what} is not allowed in a {run} run");
        let mut first = self
            .parallel_refused
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        first.get_or_insert_with(|| message.clone());
        message
    }

    /// Keeps `shown` to stand for `read`, the error a script's own send handed it, wherever an
    /// error the script let escape repeats it.
    pub(crate) fn note_send_error(&self, read: &str, shown: String) {
        if read != shown {
            let mut kept = self
                .send_errors
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            kept.push((read.to_owned(), shown));
        }
    }

    /// `message`, an error a script let escape, with each own send's error it repeats shown as
    /// the session log shows it: the script alone is trusted with its URLs.
    pub(crate) fn escaped(&self, message: String) -> String {
        let kept = self
            .send_errors
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        (kept.iter()).fold(message, |text, (read, shown)| text.replace(read, shown))
    }

    /// The refusal made since the last take, if any.
    pub(crate) fn take_parallel_refusal(&self) -> Option<String> {
        self.parallel_refused
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    /// Records `refusal` unless an equal one is already kept, so a caught refusal still
    /// reaches the result once.
    pub(crate) fn refuse_capability(&self, refusal: CapabilityRefusal) {
        let mut kept = self
            .capability_refused
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !kept.contains(&refusal) {
            kept.push(refusal);
        }
    }

    /// Adds the refusals this state kept to `scripts` and `capability`, each once.
    pub(crate) fn report_refusals(
        &self,
        scripts: &mut Vec<ExecError>,
        capability: &mut Vec<CapabilityRefusal>,
    ) {
        let refused = self.refused.lock().unwrap_or_else(PoisonError::into_inner);
        for error in refused.iter() {
            super::send::remember_refusal(scripts, error);
        }
        let kept = (self.capability_refused.lock()).unwrap_or_else(PoisonError::into_inner);
        for refusal in kept.iter() {
            if !capability.contains(refusal) {
                capability.push(*refusal);
            }
        }
    }

    /// Takes on the refusals `earlier` kept, so a send whose phases ran on two hosts still
    /// reports what the first one refused.
    pub(crate) fn adopt_refusals(&self, earlier: &HostState) {
        let mut scripts = self.refused.lock().unwrap_or_else(PoisonError::into_inner);
        let mut capability =
            (self.capability_refused.lock()).unwrap_or_else(PoisonError::into_inner);
        earlier.report_refusals(&mut scripts, &mut capability);
        // This host never learns what the earlier scripts read, so their labels are masked now.
        let read = (earlier.sensitive.lock()).unwrap_or_else(PoisonError::into_inner);
        let found = (earlier.hidden.lock()).unwrap_or_else(PoisonError::into_inner);
        let mut hidden = self.hidden.lock().unwrap_or_else(PoisonError::into_inner);
        hidden.adopt(&found, &LabelMask::new(&read));
    }

    /// Adds what the scripts' own requests held to `warnings`, the row's, with every label
    /// left out that spells a value a script read so far or one of `hides`, what the row
    /// itself hides.
    pub(crate) fn report_hidden(&self, warnings: &mut Vec<Warning>, hides: &[String]) {
        let read = (self.sensitive.lock())
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let secrets = label_secrets(&read, hides);
        let hidden = self.hidden.lock().unwrap_or_else(PoisonError::into_inner);
        hidden.report(warnings, &LabelMask::new(&secrets));
    }

    /// Records a cookie row a script of `phase` made.
    pub(crate) fn record_cookie(&self, phase: ScriptPhase, row: SetCookie) {
        let mut cookies = self.cookies.lock().unwrap_or_else(PoisonError::into_inner);
        cookies.push((phase, row));
    }

    /// The response with the body a script set through `res.setBody`; `None` when none did.
    pub(crate) fn edited_response(&self) -> Option<Response> {
        let http = self.http()?;
        let body = http
            .response_body
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let text = super::req_res::body_text(body.as_ref()?);
        Some(http.response.get()?.clone().with_text_body(text))
    }
}

/// Whether a phase is still running. Host work that can outlive its phase, as a queued
/// promise `fs` call can, checks it and gives up once the phase has ended.
#[derive(Clone)]
pub(crate) struct PhaseLive(Arc<AtomicBool>);

impl PhaseLive {
    pub(crate) fn new() -> PhaseLive {
        PhaseLive(Arc::new(AtomicBool::new(true)))
    }

    pub(crate) fn is_live(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    /// A guard that ends the phase when dropped, however the phase stops.
    pub(crate) fn end_on_drop(&self) -> PhaseEnds {
        PhaseEnds(self.clone())
    }
}

pub(crate) struct PhaseEnds(PhaseLive);

impl Drop for PhaseEnds {
    fn drop(&mut self) {
        self.0.0.store(false, Ordering::Release);
    }
}

/// The installers for one phase, in the order they run; later tasks append theirs here.
/// `deadline` bounds every run the phase nests through `bru.runRequest`; `grants` carries the
/// phase's packages and file access, and `live` tells host work queued by the phase whether it still runs.
pub(crate) fn installers(
    state: &Arc<HostState>,
    phase: ScriptPhase,
    deadline: Option<Instant>,
    grants: &PhaseGrants,
    live: &PhaseLive,
) -> Vec<Installer> {
    // Each kind of send gets its own request view; only HTTP gets `req`, `res` and
    // `bru.runRequest`. Cookies refuse only the calls that need the request URL.
    let mut list: Vec<Installer> = vec![
        Box::new(|ctx| ctx.eval::<(), _>(DEFERRED)),
        super::bru::installer(Arc::clone(state)),
    ];
    match &state.exchange {
        Exchange::Http(_) => {
            let with_res = matches!(phase, ScriptPhase::PostResponse | ScriptPhase::Tests);
            list.push(super::req_res::installer(Arc::clone(state), with_res));
        }
        Exchange::GrpcCall(_) => list.push(super::grpc_call::installer(Arc::clone(state), phase)),
        Exchange::McpCall(_) => list.push(super::mcp_call::installer(Arc::clone(state))),
    }
    list.push(super::chai::installer());
    list.push(super::packages::installer(
        Arc::clone(state),
        phase,
        grants.packages,
        grants.unreviewed_packages,
        grants.guard.clone(),
    ));
    list.push(super::send::installer(Arc::clone(state)));
    if state.http().is_some() {
        list.push(super::run_request::installer(Arc::clone(state), deadline));
    }
    list.extend([
        super::oauth2::installer(Arc::clone(state)),
        super::timers::installer(),
        super::cookies::installer(Arc::clone(state), phase),
        super::libs::installer(),
        super::host_libs::installer(),
        super::crypto::installer(),
        super::jwt::installer(),
        super::web::installer(),
        super::fs::installer(
            Arc::clone(state),
            phase,
            grants.fs.clone(),
            grants.unreviewed_fs,
            live.clone(),
        ),
        super::modules::installer(Arc::clone(state), phase, grants.guard.clone()),
    ]);
    list
}

/// The installers for one expression: `bru`, `req` and `res` over the deferred stubs, with no
/// sends, timers or libraries, so those members throw as unsupported.
pub(crate) fn expression_installers(state: &Arc<HostState>) -> Vec<Installer> {
    vec![
        Box::new(|ctx| ctx.eval::<(), _>(DEFERRED)),
        super::bru::installer(Arc::clone(state)),
        super::req_res::installer(Arc::clone(state), true),
        super::bru::process_env_installer(Arc::clone(state)),
    ]
}
