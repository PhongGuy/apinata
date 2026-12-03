//! `apinata ws`: connect a WebSocket request through core and print its transcript until the
//! session ends.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, anyhow};
use apinata_core::{
    ClosedBy, ContextOptions, ExecOptions, Executor, RequestKind, WsEnd, WsOptions, WsStops,
    derived_secrets, prepare_ws, replace_secrets,
};

use crate::import::secret_store;
use crate::ws_out::Printer;
use crate::{EXIT_USAGE, EnvVar, NetworkArgs, network, parse_env_var, run as run_cmd};

/// Exit code for a session that failed to open or ended badly.
const EXIT_FAILED: u8 = 2;

#[derive(clap::Args)]
pub struct WsArgs {
    /// The WebSocket request file.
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
    /// Send only the saved message with this title; repeatable, sent in the order given.
    #[arg(long = "message", value_name = "TITLE", conflicts_with = "no_messages")]
    pub message: Vec<String>,
    /// Send none of the saved messages.
    #[arg(long)]
    pub no_messages: bool,
    /// Send this text after the saved messages; repeatable.
    #[arg(long = "text", value_name = "TEXT")]
    pub text: Vec<String>,
    /// Stop after this many received messages.
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u64).range(1..), conflicts_with = "follow")]
    pub count: Option<u64>,
    /// Stop after this many milliseconds without a received message (default 2000).
    #[arg(long, value_name = "MS", value_parser = clap::value_parser!(u64).range(1..), conflicts_with = "follow")]
    pub idle: Option<u64>,
    /// Stop after this many seconds in total (default 30, none with --follow).
    #[arg(long, value_name = "S", value_parser = clap::value_parser!(u64).range(1..=86_400))]
    pub max_time: Option<u64>,
    /// Keep printing until the server closes or Ctrl+C.
    #[arg(long)]
    pub follow: bool,
    /// Print one JSON object per event instead of text lines.
    #[arg(long)]
    pub json: bool,
    #[command(flatten)]
    pub network: NetworkArgs,
}

pub fn run(args: &WsArgs) -> ExitCode {
    ExitCode::from(match connect(args) {
        Ok(code) => code,
        Err((code, message)) => {
            eprintln!("error: {message}");
            code
        }
    })
}

/// A failure before the session opened: its exit code and the message to print.
type Failure = (u8, String);

fn usage(e: anyhow::Error) -> Failure {
    (EXIT_USAGE, format!("{e:#}"))
}

/// Resolve the item, open the session and print it until it ends; the exit code on success.
fn connect(args: &WsArgs) -> Result<u8, Failure> {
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
    let Some(file) = (collection.item_path(&path)).and_then(|item| collection.request(&item))
    else {
        // A file that failed to load says why; anything else under the root is no request.
        let error = (collection.load_errors().iter()).find(|e| e.path() == path);
        let message = error.map_or("not a request file", |e| e.message());
        return Err((EXIT_USAGE, format!("{}: {message}", args.path.display())));
    };
    if file.kind() != RequestKind::Websocket {
        let word = apinata_core::shell_word(&args.path.to_string_lossy());
        return Err((
            EXIT_USAGE,
            format!(
                "{} is a {} request, not a WebSocket request; send it with `apinata run {word}`",
                args.path.display(),
                file.kind().label()
            ),
        ));
    }
    let ws_target = prepare_ws(file, &target.ctx).map_err(|e| (EXIT_FAILED, e.to_string()))?;

    let mut exec = ExecOptions::new()
        .network(network::settings(&args.network))
        .force_http_version(args.network.http_version);
    if let Some(check) = crate::network_notice::check() {
        exec = exec.network_check(check);
    }
    let executor = Executor::new(exec).map_err(|e| usage(anyhow!(e)))?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| usage(anyhow!(e)))?;
    runtime.block_on(async {
        // Session events are masked in core; only a handshake error needs hiding here.
        let session = executor
            .connect_ws(&ws_target, WsOptions::new())
            .await
            .map_err(|e| {
                let secrets = derived_secrets(ws_target.request().sensitive_values());
                let line = e.hinted_line().unwrap_or_else(|| e.to_string());
                (EXIT_FAILED, replace_secrets(&line, &secrets))
            })?;
        let mut printer = Printer::new(args.json);
        let end = session
            .collect(WsStops::new(), |b| printer.batch(b), std::future::pending())
            .await;
        eprintln!(
            "ended: {} ({} received)",
            end_name(&end),
            printer.received()
        );
        Ok(exit_code(&end, &printer))
    })
}

/// The word the `ended:` line names for why collection stopped.
fn end_name(end: &WsEnd) -> &'static str {
    match end {
        WsEnd::Count => "count",
        WsEnd::Idle => "idle",
        WsEnd::MaxTime => "max time",
        WsEnd::Cancelled => "interrupted",
        _ => "closed",
    }
}

/// 0, or 2 for an `Error` event, or a `WsEnd::Closed` by the server with a code other than
/// 1000, 1001 or none, or one `by: Dropped`.
fn exit_code(end: &WsEnd, printer: &Printer) -> u8 {
    let bad_end = match end {
        WsEnd::Closed {
            by: ClosedBy::Server,
            code,
            ..
        } => !matches!(code, None | Some(1000 | 1001)),
        WsEnd::Closed {
            by: ClosedBy::Client,
            ..
        } => false,
        WsEnd::Closed { .. } => true,
        _ => false,
    };
    if printer.errored() || bad_end {
        EXIT_FAILED
    } else {
        0
    }
}
