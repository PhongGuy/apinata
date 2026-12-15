//! `apinata mcp-call`: connect to an MCP request through core, list what its server offers
//! and run saved or typed tool calls.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context, anyhow};
use apinata_core::{
    CancelHandle, ContextOptions, ExecutionMode, Executor, ItemPath, LaunchConsent, McpAnswered,
    McpLaunch, McpOptions, McpOutgoing, McpSession, RequestFile, RequestKind, RequestResult,
    ResolveError, ResultsReport, RunOptions, VarContext, check_mcp_call, derived_secrets, mcp_call,
    mcp_call_text, prepare_mcp, shell_word,
};

use crate::import::secret_store;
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

/// What the run does once connected: the list when asked, then each call in order.
struct Plan {
    list: bool,
    calls: Vec<Call>,
}

/// One resolved call with its saved title and index; both `None` for `--tool`.
struct Call {
    title: Option<String>,
    index: Option<usize>,
    outgoing: McpOutgoing,
}

/// What judging each answer needs: the item, its context, the executor scripts send through,
/// the run options, the session target's hidden values and the handle Ctrl+C cancels.
struct Judge<'a> {
    item: ItemPath,
    file: &'a RequestFile,
    ctx: &'a VarContext,
    exec: &'a Arc<Executor>,
    opts: RunOptions,
    hidden: Vec<String>,
    cancel: CancelHandle,
}

/// Resolve the item and every call, connect, then run the steps; the exit code on success.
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
    let mcp_target =
        prepare_mcp(file, &target.ctx, collection.root()).map_err(|e| resolve_failure(&e, ""))?;
    let mut hidden = mcp_target.hidden_values();
    let target_hidden = hidden.clone();
    // Every call resolves before anything connects, so a bad one costs no connection.
    let plan = match plan(file, &target.ctx, args, &chosen) {
        Ok(plan) => plan,
        Err((code, message)) => {
            Printer::new(args.json, derived_secrets(&hidden)).note(&format!("error: {message}"));
            return Ok(code);
        }
    };
    // A server may echo back a secret it was sent as an argument, so those are masked too.
    hidden.extend(
        plan.calls
            .iter()
            .flat_map(|c| c.outgoing.hidden().iter().cloned()),
    );
    let printer = Printer::new(args.json, derived_secrets(&hidden));

    // A stdio item shows what it would run before the gate, so a refusal says what it refused.
    let mut mcp_options = McpOptions::new();
    if let Some(launch) = mcp_target.launch() {
        print_launch(&printer, launch);
        if !args.allow_stdio {
            printer.note(&format!(
                "error: {} runs a local command; check the command above, then pass --allow-stdio to run it",
                args.path.display()
            ));
            return Ok(EXIT_USAGE);
        }
        let Some(consent) = LaunchConsent::from_cli_flag(&mcp_target) else {
            printer.note("error: cannot approve the command: no random key could be made");
            return Ok(EXIT_USAGE);
        };
        mcp_options = mcp_options.consent(consent);
    }

    let (executor, runtime) = network::executor_and_runtime(&args.network).map_err(usage)?;
    let executor = Arc::new(executor);
    let cancel = CancelHandle::new();
    let heard = watch_interrupt(cancel.clone()).map_err(usage)?;
    let judge = Judge {
        item,
        file,
        ctx: &target.ctx,
        exec: &executor,
        opts: RunOptions::new()
            .execution_mode(ExecutionMode::Cli)
            .scripts(scripts),
        hidden: target_hidden,
        cancel,
    };
    Ok(runtime.block_on(async {
        // Ctrl+C is watched from before connecting, so an interrupt at any stage drops the
        // session and ends with 130. A watcher that died without hearing one never fires.
        let interrupted = async {
            if heard.await.is_err() {
                std::future::pending::<()>().await;
            }
        };
        tokio::pin!(interrupted);
        let connected = tokio::select! {
            biased;
            () = &mut interrupted => None,
            r = executor.connect_mcp(&mcp_target, mcp_options) => Some(r),
        };
        let session = match connected {
            None => return stopped(&printer),
            Some(Ok(session)) => session,
            Some(Err(e)) => {
                printer.note(&format!("error: {e}"));
                return EXIT_FAILED;
            }
        };
        let code = tokio::select! {
            biased;
            () = &mut interrupted => None,
            code = steps(&session, &plan, &judge, &printer) => Some(code),
        };
        // Dropping the session kills a stdio child's process group before the 130 is returned.
        let Some(code) = code else {
            drop(session);
            return stopped(&printer);
        };
        code
    }))
}

/// Watches Ctrl+C on its own thread, since a check's script can hold the run's only thread:
/// the first interrupt fires the returned receiver, then cancels `cancel` so a running script
/// stops. Returns once the handler is installed, so an early interrupt is not lost.
fn watch_interrupt(cancel: CancelHandle) -> anyhow::Result<tokio::sync::oneshot::Receiver<()>> {
    let (fire, heard) = tokio::sync::oneshot::channel();
    let (ready, installed) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            return;
        };
        runtime.block_on(async move {
            #[cfg(unix)]
            let signal = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt());
            #[cfg(windows)]
            let signal = tokio::signal::windows::ctrl_c();
            let Ok(mut signal) = signal else {
                return;
            };
            let _ = ready.send(());
            signal.recv().await;
            let _ = fire.send(());
            cancel.cancel();
        });
    });
    installed
        .recv()
        .map_err(|_| anyhow!("cannot watch for Ctrl+C"))?;
    Ok(heard)
}

/// The interrupt's last stderr line and exit code.
fn stopped(printer: &Printer) -> u8 {
    printer.note("stopped: interrupted");
    EXIT_INTERRUPTED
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

/// The saved calls in `--call` order, each resolved, then `--tool` with its `--args`.
fn plan(
    file: &RequestFile,
    ctx: &apinata_core::VarContext,
    args: &McpCallArgs,
    chosen: &[usize],
) -> Result<Plan, Failure> {
    let titles = file.mcp_calls();
    let mut calls = Vec::new();
    for &index in chosen {
        let outgoing = mcp_call(file, ctx, index).map_err(|e| resolve_failure(&e, ""))?;
        let title = Some(titles[index].title.clone());
        calls.push(Call {
            title,
            index: Some(index),
            outgoing,
        });
    }
    if let Some(tool) = &args.tool {
        let text = args.args.as_deref().unwrap_or("{}");
        let outgoing =
            mcp_call_text(file, ctx, tool, text).map_err(|e| resolve_failure(&e, "--args: "))?;
        calls.push(Call {
            title: None,
            index: None,
            outgoing,
        });
    }
    let list = args.list || (args.call.is_empty() && args.tool.is_none());
    Ok(Plan { list, calls })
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

/// Runs every step, then closes the session. A failed step only turns the code to 2; a failed
/// stdout write stops at once and leaves the session to be dropped, which kills a stdio child.
async fn steps(session: &McpSession, plan: &Plan, judge: &Judge<'_>, printer: &Printer) -> u8 {
    match try_steps(session, plan, judge, printer).await {
        Ok(code) => {
            session.close().await;
            code
        }
        Err(e) => {
            let code = out::exit_code_for(&e);
            if code != 0 {
                printer.note(&format!("error: cannot write output: {e}"));
            }
            code
        }
    }
}

/// Lists when asked, then makes each call and judges its answer with the request's checks.
/// The judged rows that carry checks print as one report after the last call.
async fn try_steps(
    session: &McpSession,
    plan: &Plan,
    judge: &Judge<'_>,
    printer: &Printer,
) -> std::io::Result<u8> {
    let mut code = 0;
    printer.server(session.server_info())?;
    if plan.list {
        match session.list_tools().await {
            Ok(tools) => printer.tools(&tools)?,
            Err(e) => {
                printer.step_error(Step::Tools, None, None, &e.to_string())?;
                code = EXIT_FAILED;
            }
        }
        match session.list_resources().await {
            Ok(resources) => printer.resources(&resources)?,
            Err(e) => {
                printer.step_error(Step::Resources, None, None, &e.to_string())?;
                code = EXIT_FAILED;
            }
        }
        match session.list_prompts().await {
            Ok(prompts) => printer.prompts(&prompts)?,
            Err(e) => {
                printer.step_error(Step::Prompts, None, None, &e.to_string())?;
                code = EXIT_FAILED;
            }
        }
    }
    let mut judged: Vec<RequestResult> = Vec::new();
    for Call {
        title,
        index,
        outgoing,
    } in &plan.calls
    {
        let started = Instant::now();
        match session.call(outgoing).await {
            Ok(result) => {
                let round_trip = started.elapsed();
                printer.result(title.as_deref(), outgoing.tool(), &result)?;
                if result.is_error {
                    code = EXIT_FAILED;
                }
                let answered = McpAnswered::new(outgoing.clone(), result, round_trip)
                    .saved_call(*index)
                    .hidden(judge.hidden.clone());
                let row = check_mcp_call(
                    judge.item.clone(),
                    judge.file,
                    answered,
                    judge.ctx,
                    judge.exec,
                    &judge.opts,
                    &judge.cancel,
                )
                .await;
                // An interrupt stopped the check; the interrupt arm in `connect` ends the run.
                if judge.cancel.is_cancelled() {
                    std::future::pending::<()>().await;
                }
                // A request with no checks keeps today's output and exit code.
                let checked = !row.assertions.is_empty()
                    || !row.tests.is_empty()
                    || !row.console.is_empty()
                    || row.error.is_some();
                if checked {
                    let report = ResultsReport::new([], [&row]);
                    printer.checks(title.as_deref(), outgoing.tool(), &report)?;
                    code = code.max(report.exit_code());
                    judged.push(row);
                }
            }
            Err(e) => {
                let tool = Some(outgoing.tool());
                printer.step_error(Step::Call, title.as_deref(), tool, &e.to_string())?;
                code = EXIT_FAILED;
            }
        }
    }
    if !judged.is_empty() {
        printer.report(&ResultsReport::new([], judged.iter()))?;
    }
    Ok(code)
}
