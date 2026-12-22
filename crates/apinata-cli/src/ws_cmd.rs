//! `apinata ws`: connect a WebSocket request through core and print its transcript until the
//! session ends.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{Context, anyhow};
use apinata_core::{
    ClosedBy, ContextOptions, ExecError, RequestFile, RequestKind, ScriptPhase, VarContext, WsEnd,
    WsError, WsOptions, WsSession, WsStops, derived_secrets, prepare_ws, replace_secrets,
};

use crate::import::secret_store;
use crate::ws_out::Printer;
use crate::{
    EXIT_FAILED, EXIT_INTERRUPTED, EXIT_USAGE, EnvVar, NetworkArgs, network, parse_env_var,
    run as run_cmd,
};

// --http-version stays parseable so it can be refused with a reason, but a WebSocket
// handshake has no HTTP version to pick, so the help does not offer it.
#[derive(clap::Args)]
#[command(mut_arg("http_version", |a| a.hide(true)))]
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
    /// Stop after this many seconds of listening once the sends are done (default 30, none with --follow).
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
pub(crate) type Failure = (u8, String);

pub(crate) fn usage(e: anyhow::Error) -> Failure {
    (EXIT_USAGE, format!("{e:#}"))
}

/// Canonicalises `path`, opens its collection with the env flags and client certificates, and
/// returns the context target and a clone of the request file; a missing or failed file is exit 3.
pub(crate) fn open_item(
    path: &Path,
    env: Option<&str>,
    no_env: bool,
    env_var: &[EnvVar],
    no_keychain: bool,
    network: &NetworkArgs,
) -> Result<(run_cmd::Target, RequestFile), Failure> {
    let canonical = std::fs::canonicalize(path)
        .with_context(|| format!("cannot open {}", path.display()))
        .map_err(usage)?;
    let options = ContextOptions::new()
        .client_certificates(network::client_certificates(network).map_err(usage)?)
        .secrets(secret_store(no_keychain));
    let target = run_cmd::open_at(&canonical, env, no_env, env_var, &BTreeSet::new(), options)
        .map_err(usage)?;
    let collection = &target.collection;
    let Some(file) = (collection.item_path(&canonical)).and_then(|item| collection.request(&item))
    else {
        // A file that failed to load says why; anything else under the root is no request.
        let error = (collection.load_errors().iter()).find(|e| e.path() == canonical);
        let message = error.map_or("not a request file", |e| e.message());
        return Err((EXIT_USAGE, format!("{}: {message}", path.display())));
    };
    let file = file.clone();
    Ok((target, file))
}

/// Resolve the item, open the session and print it until it ends; the exit code on success.
fn connect(args: &WsArgs) -> Result<u8, Failure> {
    // The WebSocket handshake is always HTTP/1.1, so a forced version would be silently ignored.
    if args.network.http_version.is_some() {
        let message = "--http-version does not apply to WebSocket requests";
        return Err((EXIT_USAGE, message.to_owned()));
    }
    let (target, file) = open_item(
        &args.path,
        args.env.as_deref(),
        args.no_env,
        &args.env_var,
        args.no_keychain,
        &args.network,
    )?;
    let word = apinata_core::shell_word(&args.path.to_string_lossy());
    if file.kind() == RequestKind::SocketIo {
        return Err((
            EXIT_USAGE,
            format!(
                "{} is a Socket.IO request, not a WebSocket request; connect to it with `apinata socketio {word}`",
                args.path.display()
            ),
        ));
    }
    if file.kind() == RequestKind::Grpc {
        return Err((
            EXIT_USAGE,
            format!(
                "{} is a gRPC request, not a WebSocket request; call it with `apinata grpc {word}`",
                args.path.display()
            ),
        ));
    }
    if file.kind() == RequestKind::Mcp {
        return Err((
            EXIT_USAGE,
            format!(
                "{} is an MCP request, not a WebSocket request; call it with `apinata mcp-call {word}`",
                args.path.display()
            ),
        ));
    }
    if file.kind() != RequestKind::Websocket {
        return Err((
            EXIT_USAGE,
            format!(
                "{} is a {} request, not a WebSocket request; send it with `apinata run {word}`",
                args.path.display(),
                file.kind().label()
            ),
        ));
    }
    let chosen = chosen_messages(&file, args).map_err(usage)?;
    // Scripts and tests are saved with the item but only HTTP requests run them; say so once.
    let phases = [
        ScriptPhase::PreRequest,
        ScriptPhase::PostResponse,
        ScriptPhase::Tests,
    ];
    if phases
        .into_iter()
        .any(|p| !file.script(p).trim().is_empty())
    {
        eprintln!("note: scripts and tests do not run on WebSocket requests");
    }
    let ws_target = match prepare_ws(&file, &target.ctx) {
        Ok(ws_target) => ws_target,
        Err(e) => {
            if let Err(e) = crate::out::unsent_session_warnings(&e, &file, &target.ctx, args.json) {
                return Ok(crate::out::exit_code_for(&e));
            }
            return Err((EXIT_FAILED, crate::out::resolve_text(&e)));
        }
    };
    if let Err(e) = crate::out::session_warnings(&ws_target.warnings(), args.json) {
        return Ok(crate::out::exit_code_for(&e));
    }

    let (executor, runtime) = network::executor_and_runtime(&args.network).map_err(usage)?;
    let send =
        async |session: &WsSession| send_all(session, &chosen, &args.text, &target.ctx).await;
    drive(
        &runtime,
        executor.connect_ws(&ws_target, WsOptions::new()),
        ws_target.request().sensitive_values(),
        send,
        stops(args.count, args.idle, args.max_time, args.follow),
        args.json,
    )
}

/// Connects, sends and prints a session until it ends, with Ctrl+C watched throughout; the exit
/// code, or the handshake error masked with every `hidden` value.
pub(crate) fn drive(
    runtime: &tokio::runtime::Runtime,
    connect: impl Future<Output = Result<WsSession, ExecError>>,
    hidden: &[String],
    send: impl AsyncFnOnce(&WsSession),
    stops: WsStops,
    json: bool,
) -> Result<u8, Failure> {
    runtime.block_on(async {
        // Ctrl+C is watched from before the handshake: its first poll in the select below
        // installs the handler, so an interrupt at any point ends with 130 and a polite close.
        let interrupted = async {
            let _ = tokio::signal::ctrl_c().await;
        };
        tokio::pin!(interrupted);
        let connected = tokio::select! {
            biased;
            () = &mut interrupted => None,
            r = connect => Some(r),
        };
        let Some(connected) = connected else {
            eprintln!("ended: interrupted (0 received)");
            return Ok(EXIT_INTERRUPTED);
        };
        // Session events are masked in core; only a handshake error needs hiding here.
        let session = connected.map_err(|e| {
            let line = e.hinted_line().unwrap_or_else(|| e.to_string());
            (
                EXIT_FAILED,
                replace_secrets(&line, &derived_secrets(hidden)),
            )
        })?;
        // Sends share the Ctrl+C watch; an interrupt there hands collect a cancel that is
        // already due, so it closes politely and reports what arrived so far.
        let sent_all = tokio::select! {
            biased;
            () = &mut interrupted => false,
            () = send(&session) => true,
        };
        let mut printer = Printer::new(json);
        let sink = |b: &_| printer.batch(b);
        let end = if sent_all {
            session.collect(stops, sink, &mut interrupted).await
        } else {
            session.collect(stops, sink, std::future::ready(())).await
        };
        eprintln!(
            "ended: {} ({} received)",
            end_name(&end),
            printer.received()
        );
        Ok(exit_code(&end, &printer))
    })
}

/// The indexes of `file.ws_messages()` to send: `--message` titles in the order given, none
/// with `--no-messages`, else every message whose data is not blank, in file order.
/// An unknown title is an error naming it and listing the titles there are.
fn chosen_messages(file: &RequestFile, args: &WsArgs) -> anyhow::Result<Vec<usize>> {
    let messages = file.ws_messages();
    if args.no_messages {
        return Ok(Vec::new());
    }
    if args.message.is_empty() {
        let filled = messages.iter().enumerate();
        return Ok(filled
            .filter(|(_, m)| !m.data.trim().is_empty())
            .map(|(i, _)| i)
            .collect());
    }
    args.message
        .iter()
        .map(|title| {
            messages
                .iter()
                .position(|m| &m.title == title)
                .ok_or_else(|| {
                    let titles: Vec<&str> = messages.iter().map(|m| m.title.as_str()).collect();
                    unknown_title(title, &titles)
                })
        })
        .collect()
}

/// `no saved message is titled "<title>"; the titles are: "a", "b"`, or `...; this request has
/// no titled messages` when `titles` holds no non-empty title.
pub(crate) fn unknown_title(title: &str, titles: &[&str]) -> anyhow::Error {
    // A flat-form message has an empty title, which no --message can name.
    let named: Vec<String> = titles
        .iter()
        .filter(|t| !t.is_empty())
        .map(|t| format!("{t:?}"))
        .collect();
    let known = if named.is_empty() {
        "this request has no titled messages".to_owned()
    } else {
        format!("the titles are: {}", named.join(", "))
    };
    anyhow!("no saved message is titled {title:?}; {known}")
}

/// Send the chosen saved messages, then each `--text`. A message that does not resolve is
/// already an `Error` event, so sending goes on; a closed or stalled connection ends it.
async fn send_all(session: &WsSession, chosen: &[usize], texts: &[String], ctx: &VarContext) {
    for &index in chosen {
        match session.send_saved(index, ctx).await {
            Ok(_) | Err(WsError::Resolve(_)) => {}
            Err(_) => return,
        }
    }
    for text in texts {
        match session.send_text(text.clone(), ctx).await {
            Ok(_) | Err(WsError::Resolve(_)) => {}
            Err(_) => return,
        }
    }
}

/// `--count` when given; `--idle` or 2000 ms; `--max-time` or 30 s. Under --follow: no idle,
/// no count, and a max only when `--max-time` was given.
pub(crate) fn stops(
    count: Option<u64>,
    idle: Option<u64>,
    max_time: Option<u64>,
    follow: bool,
) -> WsStops {
    let max = Duration::from_secs(max_time.unwrap_or(30));
    if follow {
        return match max_time {
            Some(_) => WsStops::new().max(max),
            None => WsStops::new(),
        };
    }
    let mut stops = WsStops::new()
        .idle(Duration::from_millis(idle.unwrap_or(2000)))
        .max(max);
    if let Some(n) = count {
        stops = stops.count(usize::try_from(n).unwrap_or(usize::MAX));
    }
    stops
}

/// The word the `ended:` line names for why collection stopped.
pub(crate) fn end_name(end: &WsEnd) -> &'static str {
    match end {
        WsEnd::Count => "count",
        WsEnd::Idle => "idle",
        WsEnd::MaxTime => "max time",
        WsEnd::Cancelled => "interrupted",
        _ => "closed",
    }
}

/// 130 for Ctrl+C; 0, or 2 for an `Error` event, or a `WsEnd::Closed` by the server with a
/// code other than 1000, 1001 or none, or one `by: Dropped`.
pub(crate) fn exit_code(end: &WsEnd, printer: &Printer) -> u8 {
    if *end == WsEnd::Cancelled {
        return EXIT_INTERRUPTED;
    }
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
