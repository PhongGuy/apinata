//! Running collection, folder and request scripts in an embedded QuickJS sandbox.

mod bru;
mod capability;
mod chai;
pub(crate) mod compile;
mod cookies;
mod crypto;
mod crypto_der;
mod crypto_keys;
mod crypto_pss;
pub(crate) mod edit;
mod engine;
pub(crate) mod expr;
mod fs;
mod fs_rules;
mod fs_scope;
mod grant_review;
pub(crate) mod grpc_call;
pub(crate) mod host;
mod host_libs;
pub(crate) mod jwt;
mod libs;
pub(crate) mod mcp_call;
mod module_changes;
mod module_guard;
mod modules;
mod oauth2;
mod package_resolve;
mod packages;
mod pem;
mod req_res;
mod run_request;
pub(crate) mod segments;
mod send;
mod texts;
mod timers;
mod web;

use std::collections::BTreeSet;
use std::fmt;
use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};

use crate::CancelHandle;
use crate::assertion::Verdict;
use crate::script_trust::script_hash;
pub use capability::{CapabilityRefusal, RefusalReason, ScriptCapability, ScriptFs};
pub(crate) use engine::Segment;
pub use engine::own_script_line;
use engine::{Failure, RawVerdict};
pub(crate) use engine::{capped_runtime, is_out_of_memory_text, on_engine_stack};
pub use fs_rules::{WriteFolderError, check_write_folder};
pub use grant_review::{GrantReview, grant_review};
use host::HostState;
pub use mcp_call::mcp_script_members;
pub use module_changes::{ModuleChange, ModuleChangeKind, accepted_record, module_changes};
pub use module_guard::ModuleGuard;
pub use texts::{
    ScriptText, ScriptTextKind, plan_script_texts, plan_script_texts_across, script_texts,
    script_texts_for,
};

/// When a script runs: before the send, after the response, or as tests; a gRPC item runs its
/// before-call-start and after-call-end hooks in place of the first two, and an MCP item adds
/// before-connect and after-close around its session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ScriptPhase {
    /// Before the request is interpolated and sent.
    PreRequest,
    /// After the response arrives, before assertions.
    PostResponse,
    /// After assertions.
    Tests,
    /// Before a gRPC call is resolved and started.
    BeforeCallStart,
    /// After a gRPC call ends, before assertions.
    AfterCallEnd,
    /// Once before an MCP item's session is resolved and connected.
    BeforeConnect,
    /// Once after an MCP item's session closes.
    AfterClose,
}

impl ScriptPhase {
    /// The phase's name: `pre-request`, `post-response`, `tests`, `before-call-start`,
    /// `after-call-end`, `before-connect` or `after-close`.
    pub fn as_str(self) -> &'static str {
        match self {
            ScriptPhase::PreRequest => "pre-request",
            ScriptPhase::PostResponse => "post-response",
            ScriptPhase::Tests => "tests",
            ScriptPhase::BeforeCallStart => "before-call-start",
            ScriptPhase::AfterCallEnd => "after-call-end",
            ScriptPhase::BeforeConnect => "before-connect",
            ScriptPhase::AfterClose => "after-close",
        }
    }

    /// The phase `as_str` names; `None` for any other text.
    pub fn from_name(name: &str) -> Option<ScriptPhase> {
        use ScriptPhase::*;
        [
            PreRequest,
            PostResponse,
            Tests,
            BeforeCallStart,
            AfterCallEnd,
            BeforeConnect,
            AfterClose,
        ]
        .into_iter()
        .find(|p| p.as_str() == name)
    }

    /// How errors name this phase's script: `Pre-request script`, `Post-response script`,
    /// `Test script`, `Before-call-start hook`, `After-call-end hook`, `Before-connect script`
    /// or `After-close script`.
    pub(crate) fn script_label(self) -> &'static str {
        match self {
            ScriptPhase::PreRequest => "Pre-request script",
            ScriptPhase::PostResponse => "Post-response script",
            ScriptPhase::Tests => "Test script",
            ScriptPhase::BeforeCallStart => "Before-call-start hook",
            ScriptPhase::AfterCallEnd => "After-call-end hook",
            ScriptPhase::BeforeConnect => "Before-connect script",
            ScriptPhase::AfterClose => "After-close script",
        }
    }

    /// Whether the phase runs before anything is sent, so a failure there stops the send.
    pub(crate) fn runs_before_send(self) -> bool {
        matches!(
            self,
            ScriptPhase::PreRequest | ScriptPhase::BeforeCallStart | ScriptPhase::BeforeConnect
        )
    }

    /// The `type` of this phase's entries in a file's `scripts` list.
    pub(crate) fn script_type(self) -> &'static str {
        match self {
            ScriptPhase::PreRequest => "before-request",
            ScriptPhase::PostResponse => "after-response",
            ScriptPhase::Tests => "tests",
            ScriptPhase::BeforeCallStart => "grpc:before-call-start",
            ScriptPhase::AfterCallEnd => "grpc:after-call-end",
            ScriptPhase::BeforeConnect => "mcp:before-connect",
            ScriptPhase::AfterClose => "mcp:after-close",
        }
    }
}

/// The `console` method a script called.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ConsoleLevel {
    /// `console.log`.
    Log,
    /// `console.debug`.
    Debug,
    /// `console.info`.
    Info,
    /// `console.warn`.
    Warn,
    /// `console.error`.
    Error,
}

impl ConsoleLevel {
    /// The method's name: `log`, `debug`, `info`, `warn` or `error`.
    pub fn as_str(self) -> &'static str {
        match self {
            ConsoleLevel::Log => "log",
            ConsoleLevel::Debug => "debug",
            ConsoleLevel::Info => "info",
            ConsoleLevel::Warn => "warn",
            ConsoleLevel::Error => "error",
        }
    }
}

/// One line a script logged, formatted as the console would print it.
#[derive(Clone, PartialEq)]
#[non_exhaustive]
pub struct ConsoleEntry {
    /// The phase that logged it.
    pub phase: ScriptPhase,
    /// The method called.
    pub level: ConsoleLevel,
    /// The formatted arguments, joined by one space.
    pub text: String,
}

impl ConsoleEntry {
    /// A line `level` logged in `phase`.
    pub fn new(phase: ScriptPhase, level: ConsoleLevel, text: impl Into<String>) -> ConsoleEntry {
        ConsoleEntry {
            phase,
            level,
            text: text.into(),
        }
    }
}

// A script may log a secret, so Debug shows the text's length only.
impl fmt::Debug for ConsoleEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConsoleEntry")
            .field("phase", &self.phase)
            .field("level", &self.level)
            .field("text_len", &self.text.len())
            .finish()
    }
}

/// One `test()` a script ran, or one entry standing for a script that failed or could not run.
#[derive(Clone, PartialEq)]
#[non_exhaustive]
pub struct TestOutcome {
    /// The phase it ran in.
    pub phase: ScriptPhase,
    /// The test's name, or the entry's label such as `this request's tests`.
    pub name: String,
    /// How it ended.
    pub verdict: Verdict,
    /// Whether it stands for a script that threw or hit a limit; such entries fail the request
    /// but are not counted as tests.
    pub script_error: bool,
}

impl TestOutcome {
    /// A test entry; `script_error` false.
    pub fn new(phase: ScriptPhase, name: impl Into<String>, verdict: Verdict) -> TestOutcome {
        TestOutcome {
            phase,
            name: name.into(),
            verdict,
            script_error: false,
        }
    }

    pub(crate) fn skipped(phase: ScriptPhase, name: String, reason: &str) -> TestOutcome {
        TestOutcome::new(phase, name, Verdict::skipped(reason))
    }
}

// A test's name and messages may quote what the script read, so Debug shows lengths and kinds.
impl fmt::Debug for TestOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let verdict = match self.verdict {
            Verdict::Pass => "pass",
            Verdict::Fail { .. } => "fail",
            Verdict::Skipped { .. } => "skipped",
        };
        f.debug_struct("TestOutcome")
            .field("phase", &self.phase)
            .field("name_len", &self.name.len())
            .field("verdict", &verdict)
            .field("script_error", &self.script_error)
            .finish()
    }
}

/// Which caller is sending, as `req.getExecutionMode()` reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum ExecutionMode {
    /// A single send outside a run.
    Standalone,
    /// One request of a run.
    #[default]
    Runner,
    /// A run from the command line; behaves as `Runner`.
    Cli,
}

/// The packages and file access one phase's scripts receive.
pub(crate) struct PhaseGrants {
    pub(crate) packages: bool,
    pub(crate) fs: ScriptFs,
    /// Whether the options' packages grant is withheld because some segment is not granted.
    pub(crate) unreviewed_packages: bool,
    /// Whether the options' file access is withheld because some segment is not granted.
    pub(crate) unreviewed_fs: bool,
    /// The run's module guard, set only in a granted phase that carries a grant.
    pub(crate) guard: Option<ModuleGuard>,
}

/// Whether scripts run, and the bounds each phase runs under.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ScriptOptions {
    enabled: bool,
    timeout: Duration,
    memory_limit: u64,
    /// The hashes of the texts allowed to run; `None` runs every text.
    approved: Option<BTreeSet<String>>,
    packages: bool,
    fs: ScriptFs,
    /// The hashes of the segments granted packages and files; `None` grants every phase.
    granted: Option<BTreeSet<String>>,
    guard: Option<ModuleGuard>,
}

// Guards compare by identity, since one guard is shared by every phase of a run.
impl PartialEq for ScriptOptions {
    fn eq(&self, other: &ScriptOptions) -> bool {
        let guards = match (&self.guard, &other.guard) {
            (Some(a), Some(b)) => a.same(b),
            (None, None) => true,
            _ => false,
        };
        guards
            && self.enabled == other.enabled
            && self.timeout == other.timeout
            && self.memory_limit == other.memory_limit
            && self.approved == other.approved
            && self.packages == other.packages
            && self.fs == other.fs
            && self.granted == other.granted
    }
}

impl Eq for ScriptOptions {}

impl Default for ScriptOptions {
    fn default() -> ScriptOptions {
        ScriptOptions {
            enabled: false,
            timeout: Duration::from_secs(30),
            memory_limit: 512 * 1024 * 1024,
            approved: None,
            packages: false,
            fs: ScriptFs::Off,
            granted: None,
            guard: None,
        }
    }
}

impl ScriptOptions {
    /// Scripts off, with a 30 s time limit and a 512 MiB memory limit per phase.
    pub fn new() -> ScriptOptions {
        ScriptOptions::default()
    }

    /// Whether scripts run.
    pub fn enabled(mut self, on: bool) -> ScriptOptions {
        self.enabled = on;
        self
    }

    /// The wall time one phase may take, awaited sends and sleeps included.
    pub fn timeout(mut self, t: Duration) -> ScriptOptions {
        self.timeout = t;
        self
    }

    /// The memory one phase's runtime may allocate, in bytes. A value below 2 MiB is raised to
    /// 2 MiB, enough for the engine and a small script, so 0 is not unlimited.
    pub fn memory_limit(mut self, bytes: u64) -> ScriptOptions {
        self.memory_limit = bytes;
        self
    }

    /// Run only segments and expressions whose [`script_hash`] is in `hashes`.
    pub fn only_approved(mut self, hashes: BTreeSet<String>) -> ScriptOptions {
        self.approved = Some(hashes);
        self
    }

    /// Whether `text` may run: always when no approved set is configured.
    pub(crate) fn allows(&self, text: &str) -> bool {
        self.approved
            .as_ref()
            .is_none_or(|hashes| hashes.contains(&script_hash(text)))
    }

    /// Whether scripts may load the collection's packages.
    pub fn packages(mut self, allowed: bool) -> ScriptOptions {
        self.packages = allowed;
        self
    }

    /// What scripts may do with the collection's files.
    pub fn files(mut self, fs: ScriptFs) -> ScriptOptions {
        self.fs = fs;
        self
    }

    /// Give packages and files only to phases whose every segment's [`script_hash`] is in
    /// `granted`, with module loads held to `guard`.
    pub fn grants_only(mut self, granted: BTreeSet<String>, guard: ModuleGuard) -> ScriptOptions {
        self.granted = Some(granted);
        self.guard = Some(guard);
        self
    }

    /// Whether scripts may load packages, as [`ScriptOptions::packages`] set it.
    pub fn allows_packages(&self) -> bool {
        self.packages
    }

    /// The file access scripts have, as [`ScriptOptions::files`] set it.
    pub fn script_fs(&self) -> &ScriptFs {
        &self.fs
    }

    /// The grants a phase of `segments` runs with: the options' own, or with a granted set,
    /// those only when every segment is in it, since one ungranted segment taints the phase.
    pub(crate) fn phase_grants(&self, segments: &[engine::Segment]) -> PhaseGrants {
        let carries_grant = self.packages || self.fs != ScriptFs::Off;
        let granted = self.granted.as_ref().is_none_or(|hashes| {
            segments
                .iter()
                .all(|s| hashes.contains(&script_hash(&s.code)))
        });
        if granted {
            PhaseGrants {
                packages: self.packages,
                fs: self.fs.clone(),
                unreviewed_packages: false,
                unreviewed_fs: false,
                guard: self.guard.clone().filter(|_| carries_grant),
            }
        } else {
            PhaseGrants {
                packages: false,
                fs: ScriptFs::Off,
                unreviewed_packages: self.packages,
                unreviewed_fs: self.fs != ScriptFs::Off,
                guard: None,
            }
        }
    }

    /// Whether an approved set is configured.
    pub(crate) fn restricted(&self) -> bool {
        self.approved.is_some()
    }

    /// Whether scripts run, as [`ScriptOptions::enabled`] set it.
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// The engine's limits for a phase that may log `console` more entries.
    pub(crate) fn limits(&self, console: usize) -> engine::Limits {
        engine::Limits {
            timeout: self.timeout,
            memory: usize::try_from(self.memory_limit).unwrap_or(usize::MAX),
            console,
            outer: None,
        }
    }
}

/// The console entries one request keeps across its phases.
const CONSOLE_CAP: usize = 1_000;

/// What scripts asked of the runner: skip this request, end the run, or jump. `next` is
/// `Some(None)` for `setNextRequest(null)`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct RunnerControl {
    pub(crate) skip: bool,
    pub(crate) stop: bool,
    pub(crate) next: Option<Option<String>>,
}

/// How a phase ended, as far as the send is concerned.
pub(crate) enum PhaseEnd {
    /// It ran to the end, or its failure was recorded as an entry.
    Ran,
    /// The pre-request phase failed with this message, so nothing may be sent.
    Failed(String),
    Cancelled,
}

/// What one request's phases recorded, gathered across them under one console cap.
#[derive(Default)]
pub(crate) struct Record {
    pub(crate) tests: Vec<TestOutcome>,
    pub(crate) console: Vec<ConsoleEntry>,
    pub(crate) sensitive: Vec<String>,
    /// The sensitive values resolution substituted into the request, OS environment included.
    pub(crate) substituted: Vec<String>,
    /// The send's shared state, kept so the runner can read what scripts asked of it.
    pub(crate) state: Option<Arc<HostState>>,
    dropped: Option<(ScriptPhase, usize)>,
    /// The phase and message of a shared-state call a parallel run refused after the
    /// pre-request phase, which errors the send once its phases are over.
    pub(crate) parallel_refused: Option<(ScriptPhase, String)>,
}

/// The entries a tests phase leaves when scripts are off: one skipped "scripts are off" entry
/// per tests segment `request` would run, named as the segment names itself.
pub(crate) fn scripts_off_tests(
    request: &crate::request::RequestFile,
    ctx: &crate::context::VarContext,
) -> Vec<TestOutcome> {
    segments::segments(request, ctx, ScriptPhase::Tests)
        .into_iter()
        .map(|s| TestOutcome::skipped(ScriptPhase::Tests, s.name(), "scripts are off"))
        .collect()
}

impl Record {
    /// Runs `phase`'s scripts for the send `state` describes and records what they produced.
    /// A failure in a later phase becomes an entry; one in a phase before the send is returned.
    pub(crate) async fn run(
        &mut self,
        state: &Arc<HostState>,
        phase: ScriptPhase,
        opts: &ScriptOptions,
        cancel: &CancelHandle,
    ) -> PhaseEnd {
        let segments = segments::segments(&state.request, &state.ctx, phase);
        // A phase without scripts starts no runtime.
        if segments.is_empty() {
            return PhaseEnd::Ran;
        }
        let label = phase.script_label();
        // Fail closed: one unapproved segment keeps the whole phase from running, since later
        // segments may depend on what it would have set.
        if let Some(denied) = segments.iter().find(|s| !opts.allows(&s.code)) {
            if phase.runs_before_send() {
                return PhaseEnd::Failed(format!(
                    "{} is not approved; approve it in the Apinata app",
                    denied.name()
                ));
            }
            let entry = TestOutcome::skipped(phase, label.to_owned(), "the script is not approved");
            self.tests.push(entry);
            return PhaseEnd::Ran;
        }
        // The phase ends by its own limit or its caller's deadline, and so does any run it nests.
        let mut limits = opts.limits(CONSOLE_CAP.saturating_sub(self.console.len()));
        limits.outer = engine::earliest(
            Instant::now().checked_add(limits.timeout),
            state.nesting.deadline(),
        );
        let live = host::PhaseLive::new();
        let ends = live.end_on_drop();
        let grants = opts.phase_grants(&segments);
        let installers = host::installers(state, phase, limits.outer, &grants, &live);
        let run = engine::run_phase(segments, installers, limits, cancel.clone()).await;
        drop(ends);
        self.sensitive = (state.sensitive.lock())
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        state.ctx.runtime_vars().taint(&self.sensitive);
        self.console
            .extend(run.console.into_iter().map(|c| ConsoleEntry {
                phase,
                level: level(c.level),
                text: c.text,
            }));
        if run.dropped > 0 {
            let before = self.dropped.map_or(0, |(_, n)| n);
            self.dropped = Some((phase, before + run.dropped));
        }
        self.tests
            .extend(run.tests.into_iter().map(|t| TestOutcome {
                phase,
                name: t.name,
                verdict: match t.verdict {
                    RawVerdict::Pass => Verdict::Pass,
                    RawVerdict::Fail(m) => Verdict::fail("", Some(m)),
                    RawVerdict::Skipped(m) => Verdict::skipped(m),
                },
                script_error: false,
            }));
        // A refused shared-state call fails the send whether or not the script caught it: the
        // pre-request phase stops it unsent, a later phase errors it at the end.
        if let Some(message) = state.take_parallel_refusal() {
            if phase.runs_before_send() {
                return PhaseEnd::Failed(message);
            }
            self.parallel_refused.get_or_insert((phase, message));
        }
        let failure = run.failure.map(|failure| match failure {
            Failure::Thrown { message } => Failure::Thrown {
                message: state.escaped(message),
            },
            other => other,
        });
        // A thrown error or a hit limit also reaches the console as an error of its phase.
        if let Some(Failure::Thrown { message } | Failure::Limit { message }) = &failure {
            self.console.push(ConsoleEntry {
                phase,
                level: ConsoleLevel::Error,
                text: message.clone(),
            });
        }
        match failure {
            None => PhaseEnd::Ran,
            Some(Failure::Cancelled) => PhaseEnd::Cancelled,
            Some(
                Failure::Thrown { message }
                | Failure::Unsupported { message }
                | Failure::Limit { message },
            ) if phase.runs_before_send() => PhaseEnd::Failed(message),
            Some(Failure::Unsupported { message }) => {
                let entry = TestOutcome::skipped(phase, label.to_owned(), &message);
                self.tests.push(entry);
                PhaseEnd::Ran
            }
            Some(Failure::Thrown { message } | Failure::Limit { message }) => {
                self.tests.push(TestOutcome {
                    phase,
                    name: format!("{label} error"),
                    verdict: Verdict::fail("", Some(message)),
                    script_error: true,
                });
                PhaseEnd::Ran
            }
        }
    }

    /// The console entries, ending with one `warn` entry counting those past the cap.
    pub(crate) fn console(&mut self) -> Vec<ConsoleEntry> {
        let mut console = std::mem::take(&mut self.console);
        if let Some((phase, n)) = self.dropped.take() {
            console.push(ConsoleEntry {
                phase,
                level: ConsoleLevel::Warn,
                text: format!("{n} more console entries were dropped"),
            });
        }
        console
    }
}

fn level(name: &str) -> ConsoleLevel {
    match name {
        "debug" => ConsoleLevel::Debug,
        "info" => ConsoleLevel::Info,
        "warn" => ConsoleLevel::Warn,
        "error" => ConsoleLevel::Error,
        _ => ConsoleLevel::Log,
    }
}
