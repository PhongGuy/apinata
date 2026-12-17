//! `apinata mcp-call`: connect to an MCP request through core, list what its server offers
//! and run saved or typed tool calls.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, anyhow};
use apinata_core::{
    AuthorizeOptions, CancelHandle, ContextOptions, ExecutionMode, LaunchConsent, McpCallResult,
    McpLaunch, McpSessionCall, McpSessionEvent, McpSessionListing, McpSessionRun, McpTarget,
    McpTransport, McpWhich, Outcome, RequestFile, RequestKind, RequestResult, ResolveError,
    ResultsReport, RunError, RunOptions, ScriptPhase, VarContext, mcp_call, mcp_call_text,
    prepare_mcp, run_mcp_session, shell_word,
};

use crate::import::secret_store;
use crate::interrupt::Interrupt;
use crate::mcp_call_out::{Printer, Step};
use crate::{
    EXIT_FAILED, EXIT_INTERRUPTED, EXIT_USAGE, EnvVar, NetworkArgs, ScriptArgs, network, out,
    parse_env_var, run as run_cmd,
};

// --http-version stays parseable so it can be refused with a reason; an MCP session picks
// its own transport, so the help does not offer it.
#[derive(clap::Args)]
#[command(mut_arg("http_version", |a| a.hide(true)))]
pub struct McpCallArgs {
    /// The MCP request file.
    pub path: PathBuf,
    /// The environment to use, by file name without `.yml`; by default the collection's preset
    /// default environment, when it has one.
    #[arg(long)]
    pub env: Option<String>,
    /// Use no environment, even when the collection names a default one.
    #[arg(long, conflicts_with = "env")]
    pub no_env: bool,
    /// Set or override an environment variable; repeatable. `KEY=VALUE`, or `KEY` to read the value
    /// from the process environment (empty if set but empty; kept secret).
    #[arg(long = "env-var", value_name = "KEY[=VALUE]", value_parser = parse_env_var)]
    pub env_var: Vec<EnvVar>,
    /// Do not read secret values from the platform keychain.
    #[arg(long)]
    pub no_keychain: bool,
    /// Allow a stdio request to start its command on this machine.
    #[arg(long)]
    pub allow_stdio: bool,
    /// List the server's tools, resources and prompts; the default when nothing is called.
    #[arg(long)]
    pub list: bool,
    /// Run the saved call with this title; repeatable, run in the order given.
    #[arg(long = "call", value_name = "TITLE")]
    pub call: Vec<String>,
    /// Call this tool after the saved calls.
    #[arg(long, value_name = "NAME", value_parser = non_blank)]
    pub tool: Option<String>,
    /// The arguments for --tool, a JSON object; `{}` when left out.
    #[arg(long, value_name = "JSON", requires = "tool")]
    pub args: Option<String>,
    /// Print one JSON object per line instead of text.
    #[arg(long)]
    pub json: bool,
    #[command(flatten)]
    pub scripts: ScriptArgs,
    #[command(flatten)]
    pub network: NetworkArgs,
}

/// A tool name with something in it; a name of only spaces would reach the server and fail there.
fn non_blank(text: &str) -> Result<String, String> {
    if text.trim().is_empty() {
        return Err("a tool name cannot be blank".to_owned());
    }
    Ok(text.to_owned())
}

pub fn run(args: &McpCallArgs) -> ExitCode {
    ExitCode::from(match connect(args) {
        Ok(code) => code,
        Err((code, message)) => {
            eprintln!("error: {message}");
            code
        }
    })
}

/// A failure before the target exists: its exit code and the message to print.
type Failure = (u8, String);

fn usage(e: anyhow::Error) -> Failure {
    (EXIT_USAGE, format!("{e:#}"))
}

/// What a call prints under: its saved title, `None` for `--tool`, and its tool name.
struct Label {
    title: Option<String>,
    tool: String,
}

/// Checks what can be checked before connecting, then runs the session through core and
/// prints its events; the exit code on success.
fn connect(args: &McpCallArgs) -> Result<u8, Failure> {
    if args.network.http_version.is_some() {
        let message = "--http-version does not apply to MCP requests";
        return Err((EXIT_USAGE, message.to_owned()));
    }
    let path = std::fs::canonicalize(&args.path)
        .with_context(|| format!("cannot open {}", args.path.display()))
        .map_err(usage)?;
    let options = ContextOptions::new()
        .client_certificates(network::client_certificates(&args.network).map_err(usage)?)
        .secrets(secret_store(args.no_keychain));
    let target = run_cmd::open_at(
        &path,
        args.env.as_deref(),
        args.no_env,
        &args.env_var,
        &BTreeSet::new(),
        options,
    )
    .map_err(usage)?;
    let collection = &target.collection;
    let found = collection.item_path(&path).and_then(|item| {
        let file = collection.request(&item)?;
        Some((item, file))
    });
    let Some((item, file)) = found else {
        // A file that failed to load says why; anything else under the root is no request.
        let error = (collection.load_errors().iter()).find(|e| e.path() == path);
        let message = error.map_or("not a request file", |e| e.message());
        return Err((EXIT_USAGE, format!("{}: {message}", args.path.display())));
    };
    if file.kind() != RequestKind::Mcp {
        return Err((
            EXIT_USAGE,
            format!(
                "{} is a {} request, not an MCP request",
                args.path.display(),
                file.kind().label()
            ),
        ));
    }
    // A bad write folder is a usage error, refused before anything connects.
    let scripts = run_cmd::script_options(&args.scripts, collection.root()).map_err(usage)?;
    let chosen = chosen_calls(file, &args.call).map_err(usage)?;
    // A script that can set a variable defers the checks it could change to the session.
    let scripts_on = !args.scripts.no_scripts;
    let own = |phase| scripts_on && !file.script(phase).trim().is_empty();
    let scripted_connect = own(ScriptPhase::BeforeConnect);
    let scripted_calls =
        scripted_connect || own(ScriptPhase::PostResponse) || own(ScriptPhase::Tests);
    let printer = Arc::new(Printer::new(args.json));
    // Without the flag a stdio item ends below, before any script runs or anything starts.
    let gated = file.mcp_transport() == Some(McpTransport::Stdio) && !args.allow_stdio;
    let mut early = None;
    if !scripted_connect {
        match prepare_mcp(file, &target.ctx, collection.root()) {
            Ok(resolved) => {
                printer.hide(&resolved.hidden_values());
                early = Some(resolved);
            }
            // The session fetches a token that is not cached yet.
            Err(ResolveError::OAuth2NoToken { .. }) => {}
            Err(e) => return Err(resolve_failure(&e, "")),
        }
    } else if gated {
        // The script will not run, so the line is shown only when it resolves without it.
        let resolved = prepare_mcp(file, &target.ctx, collection.root()).ok();
        return Ok(refuse_stdio(&printer, args, resolved.as_ref()));
    }
    // Calls no script can change resolve before anything connects, so a bad one costs no
    // connection. A server may echo back a secret it was sent, so their values are masked too.
    if !scripted_calls
        && let Err((code, message)) = check_calls(file, &target.ctx, args, &chosen, &printer)
    {
        printer.note(&format!("error: {message}"));
        return Ok(code);
    }
    if gated {
        return Ok(refuse_stdio(&printer, args, early.as_ref()));
    }

    let saved = file.mcp_calls();
    let mut calls = Vec::new();
    let mut labels = Vec::new();
    for &index in &chosen {
        calls.push(McpWhich::Saved(index));
        labels.push(Label {
            title: Some(saved[index].title.clone()),
            tool: saved[index].tool.clone(),
        });
    }
    if let Some(tool) = &args.tool {
        let args_text = args.args.clone().unwrap_or_else(|| "{}".to_owned());
        calls.push(McpWhich::Typed {
            tool: tool.clone(),
            args_text,
        });
        labels.push(Label {
            title: None,
            tool: tool.clone(),
        });
    }
    let list = args.list || calls.is_empty();

    let mut opts = RunOptions::new()
        .execution_mode(ExecutionMode::Cli)
        .scripts(scripts)
        .authorize(AuthorizeOptions::new());
    // The flag approves the line core is about to start, asked after the before-connect
    // script, so the line shown is the one that starts. A key that could not be made is
    // noted, so the refusal that follows can say why.
    let no_key = Arc::new(AtomicBool::new(false));
    if args.allow_stdio {
        let no_key = Arc::clone(&no_key);
        let printer = Arc::clone(&printer);
        opts = opts.mcp_consent(Arc::new(move |target: &McpTarget| {
            printer.hide(&target.hidden_values());
            if let Some(launch) = target.launch() {
                print_launch(&printer, launch);
            }
            let consent = LaunchConsent::from_cli_flag(target);
            if consent.is_none() {
                no_key.store(true, Ordering::Relaxed);
            }
            consent
        }));
    }

    let (executor, runtime) = network::executor_and_runtime(&args.network).map_err(usage)?;
    let executor = Arc::new(executor);
    let interrupt = Interrupt::install().map_err(usage)?;
    let cancel = interrupt.cancel_handle();
    let mut shown = Shown {
        printer: &printer,
        labels: &labels,
        cancel: &cancel,
        no_key: &no_key,
        code: 0,
        connected: false,
        said: false,
        next: 0,
        kept: Vec::new(),
        failed: None,
    };
    let ended = runtime.block_on(async {
        let mut on = |event| shown.event(event);
        let call = McpSessionCall::new(item, calls).list(list);
        let with = McpSessionRun::new(
            file,
            &target.ctx,
            &executor,
            &opts,
            &cancel,
            collection.root(),
        );
        // Ctrl+C is watched from before connecting, so an interrupt at any stage drops the
        // session, which kills a stdio child's process group, and ends with 130.
        tokio::select! {
            biased;
            () = interrupt.wait() => None,
            row = run_mcp_session(call, with, &mut on) => Some(row),
        }
    });
    let Some(row) = ended else {
        return Ok(stopped(&printer));
    };
    if let Some(row) = row {
        shown.bare(row);
    }
    Ok(shown.end(&interrupt))
}

/// What one run has printed and decided so far; the session's events arrive through it.
struct Shown<'a> {
    printer: &'a Printer,
    labels: &'a [Label],
    cancel: &'a CancelHandle,
    no_key: &'a AtomicBool,
    /// The highest exit code any step asked for.
    code: u8,
    connected: bool,
    /// Whether the once-only skip or setup line has printed.
    said: bool,
    next: usize,
    /// The rows of the text report printed after the session.
    kept: Vec<RequestResult>,
    /// The first failed stdout write, after which nothing more prints.
    failed: Option<std::io::Error>,
}

impl Shown<'_> {
    fn event(&mut self, event: McpSessionEvent) {
        match event {
            McpSessionEvent::Connected { info, hidden } => {
                self.printer.hide(&hidden);
                self.connected = true;
                self.wrote(|shown| shown.printer.server(&info));
            }
            McpSessionEvent::Listed(listing) => self.wrote(|shown| shown.listed(&listing)),
            McpSessionEvent::Call(once) => {
                let label = self.labels.get(self.next);
                self.next += 1;
                self.wrote(|shown| shown.row(once.result, once.answer.as_ref(), label));
            }
            // An event added to core later prints nothing.
            _ => {}
        }
    }

    /// The row of a session that made no call.
    fn bare(&mut self, row: RequestResult) {
        self.wrote(|shown| shown.row(row, None, None));
    }

    /// Runs one step's printing unless a write already failed. A failed write cancels the
    /// session, so core closes it and a stdio child is killed.
    fn wrote(&mut self, print: impl FnOnce(&mut Self) -> std::io::Result<()>) {
        if self.failed.is_some() {
            return;
        }
        if let Err(e) = print(self) {
            self.cancel.cancel();
            self.failed = Some(e);
        }
    }

    fn fail(&mut self, code: u8) {
        self.code = self.code.max(code);
    }

    fn listed(&mut self, listing: &McpSessionListing) -> std::io::Result<()> {
        self.printer.tools(&listing.tools)?;
        match &listing.resources {
            Ok(resources) => self.printer.resources(resources)?,
            Err(e) => {
                self.printer.step_error(Step::Resources, None, None, e)?;
                self.fail(EXIT_FAILED);
            }
        }
        match &listing.prompts {
            Ok(prompts) => self.printer.prompts(prompts)?,
            Err(e) => {
                self.printer.step_error(Step::Prompts, None, None, e)?;
                self.fail(EXIT_FAILED);
            }
        }
        Ok(())
    }

    /// Prints one row: its answer or its error, then its checks. Without a label it is the
    /// session's own row. A row that carries checks is kept for the report after the session.
    fn row(
        &mut self,
        row: RequestResult,
        answer: Option<&McpCallResult>,
        label: Option<&Label>,
    ) -> std::io::Result<()> {
        // Whatever the row hid is masked before anything of it prints.
        self.printer.hide(row.hidden_values());
        self.printer.hide(row.script_sensitive_values());
        self.printer.hide(row.derived_credentials());
        let title = label.and_then(|l| l.title.as_deref());
        let tool = label.map(|l| l.tool.as_str());
        match row.outcome {
            // An interrupt's last line must stay the last, so a cancelled row says nothing.
            Outcome::Cancelled => return Ok(()),
            Outcome::Skipped => {
                if !std::mem::replace(&mut self.said, true) {
                    self.printer
                        .note("skipped: the before-connect script skipped this request");
                }
                // Only what the script itself logged or tested is worth a skipped row.
                if row.tests.is_empty() && row.console.is_empty() {
                    return Ok(());
                }
            }
            _ => {}
        }
        let skipped = row.outcome == Outcome::Skipped;
        match (answer, &row.error, tool) {
            _ if skipped => {}
            (Some(answer), _, Some(tool)) => {
                self.printer.result(title, tool, answer)?;
                if answer.is_error {
                    self.fail(EXIT_FAILED);
                }
            }
            // Only a session that connected can fail one call; anything earlier is the setup's
            // error, which sits on every row alike.
            (None, Some(e), Some(tool)) if self.connected => {
                if let RunError::Resolve(e) = e {
                    let prefix = if title.is_none() { "--args: " } else { "" };
                    let (code, message) = resolve_failure(e, prefix);
                    self.printer.note(&format!("error: {message}"));
                    self.fail(code);
                } else {
                    let message = e.to_string();
                    self.printer
                        .step_error(Step::Call, title, Some(tool), &message)?;
                    self.fail(EXIT_FAILED);
                }
            }
            (None, Some(e), _) => self.setup_error(e),
            _ => {}
        }
        let checked = skipped
            || !row.assertions.is_empty()
            || !row.tests.is_empty()
            || !row.console.is_empty()
            || !row.warnings.is_empty()
            || (answer.is_some() && row.error.is_some());
        if checked {
            let report = ResultsReport::new([], [&row]);
            self.printer.checks(title, tool, &report)?;
            self.fail(report.exit_code());
            self.kept.push(row);
        }
        Ok(())
    }

    /// The setup's error as one plain line, once however many rows carry it.
    fn setup_error(&mut self, e: &RunError) {
        if std::mem::replace(&mut self.said, true) {
            return;
        }
        let (code, message) = if self.no_key.load(Ordering::Relaxed) {
            let message = "cannot approve the command: no random key could be made";
            (EXIT_USAGE, message.to_owned())
        } else if let RunError::Resolve(e) = e {
            resolve_failure(e, "")
        } else {
            (EXIT_FAILED, e.to_string())
        };
        self.printer.note(&format!("error: {message}"));
        self.fail(code);
    }

    /// Prints the report of the kept rows, then the exit code: a failed write's first, then
    /// an interrupt's, then the highest any step asked for.
    fn end(mut self, interrupt: &Interrupt) -> u8 {
        if self.failed.is_none() && !interrupt.heard() && !self.kept.is_empty() {
            let report = ResultsReport::new([], self.kept.iter());
            self.failed = self.printer.report(&report).err();
        }
        if let Some(e) = &self.failed {
            let code = out::exit_code_for(e);
            if code != 0 {
                self.printer
                    .note(&format!("error: cannot write output: {e}"));
            }
            return code;
        }
        if interrupt.heard() {
            return stopped(self.printer);
        }
        self.code
    }
}

/// The interrupt's last stderr line and exit code.
fn stopped(printer: &Printer) -> u8 {
    printer.note("stopped: interrupted");
    EXIT_INTERRUPTED
}

/// Refuses a stdio item run without `--allow-stdio`: the command line when it resolved, so
/// the refusal says what it refused, then the error line; the exit code.
fn refuse_stdio(printer: &Printer, args: &McpCallArgs, resolved: Option<&McpTarget>) -> u8 {
    let path = args.path.display();
    if let Some(target) = resolved {
        printer.hide(&target.hidden_values());
    }
    if let Some(launch) = resolved.and_then(McpTarget::launch) {
        print_launch(printer, launch);
        printer.note(&format!(
            "error: {path} runs a local command; check the command above, then pass --allow-stdio to run it"
        ));
    } else {
        printer.note(&format!(
            "error: {path} runs a local command that its before-connect script may change; pass --allow-stdio to run it"
        ));
    }
    EXIT_USAGE
}

/// The resolved command line on stderr: program and arguments shell-quoted, then the working
/// directory and one row per env var, with secret rows shown as `****` and a warning after a
/// hidden value whose name makes the program load or run code.
fn print_launch(printer: &Printer, launch: &McpLaunch) {
    for line in launch_lines(launch) {
        printer.note(&line);
    }
}

/// The lines `print_launch` prints, one per entry.
pub(crate) fn launch_lines(launch: &McpLaunch) -> Vec<String> {
    let words: Vec<String> = std::iter::once(launch.program())
        .chain(launch.args().iter().map(String::as_str))
        .map(shell_word)
        .collect();
    let mut lines = vec![
        format!("command: {}", words.join(" ")),
        format!("  in {}", launch.cwd().display()),
    ];
    for row in launch.env() {
        let value = if row.secret { "****" } else { &row.value };
        lines.push(format!("  env {}={value}", row.name));
        if row.hides_code() {
            lines.push(format!(
                "  warning: env {} is hidden and makes the program load or run code from it",
                row.name
            ));
        }
    }
    lines
}

/// Resolves the saved calls in `--call` order, then `--tool` with its `--args`, keeping only
/// the values each hides, which `printer` masks from then on.
fn check_calls(
    file: &RequestFile,
    ctx: &VarContext,
    args: &McpCallArgs,
    chosen: &[usize],
    printer: &Printer,
) -> Result<(), Failure> {
    for &index in chosen {
        let outgoing = mcp_call(file, ctx, index).map_err(|e| resolve_failure(&e, ""))?;
        printer.hide(outgoing.hidden());
    }
    if let Some(tool) = &args.tool {
        let text = args.args.as_deref().unwrap_or("{}");
        let outgoing =
            mcp_call_text(file, ctx, tool, text).map_err(|e| resolve_failure(&e, "--args: "))?;
        printer.hide(outgoing.hidden());
    }
    Ok(())
}

/// An unresolved variable exits 2 with its hint, as `run` and `send` do; any other resolve
/// error is the item's or the arguments' shape and exits 3.
fn resolve_failure(e: &ResolveError, prefix: &str) -> Failure {
    if let ResolveError::UndefinedVariable { .. } = e {
        let message = match e.cli_hint() {
            Some(hint) => format!("{prefix}{e}\nhint: {hint}"),
            None => format!("{prefix}{e}"),
        };
        return (EXIT_FAILED, message);
    }
    (EXIT_USAGE, format!("{prefix}{e}"))
}

/// The indexes of `file.mcp_calls()` named by `titles`, in the order given. An unknown title
/// is an error naming it and listing the titles there are.
fn chosen_calls(file: &RequestFile, titles: &[String]) -> anyhow::Result<Vec<usize>> {
    let calls = file.mcp_calls();
    titles
        .iter()
        .map(|title| {
            // An untitled call cannot be named, so a blank title fails like any unknown one.
            let named = calls
                .iter()
                .position(|c| !c.title.is_empty() && &c.title == title);
            named.ok_or_else(|| {
                let known: Vec<String> = (calls.iter())
                    .filter(|c| !c.title.is_empty())
                    .map(|c| format!("{:?}", c.title))
                    .collect();
                let known = if known.is_empty() {
                    "this request has no titled calls".to_owned()
                } else {
                    format!("the titles are: {}", known.join(", "))
                };
                anyhow!("no saved call is titled {title:?}; {known}")
            })
        })
        .collect()
}
