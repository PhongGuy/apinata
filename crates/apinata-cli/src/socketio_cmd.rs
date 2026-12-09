//! `apinata socketio`: connect a Socket.IO request through core, emit its saved events and print
//! the transcript until the session ends.

use std::path::PathBuf;
use std::process::ExitCode;

use apinata_core::{
    EmitSource, RequestFile, RequestKind, ScriptPhase, VarContext, WsError, WsOptions, WsSession,
    derived_secrets, prepare_sio, replace_secrets,
};

use crate::ws_cmd::{Failure, end_name, exit_code, open_item, stops, usage};
use crate::ws_out::Printer;
use crate::{
    EXIT_FAILED, EXIT_INTERRUPTED, EXIT_USAGE, EnvVar, NetworkArgs, network, parse_env_var,
};

// --http-version stays parseable so it can be refused with a reason, as for `apinata ws`.
#[derive(clap::Args)]
#[command(mut_arg("http_version", |a| a.hide(true)))]
pub struct SioArgs {
    /// The Socket.IO request file.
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

pub fn run(args: &SioArgs) -> ExitCode {
    ExitCode::from(match connect(args) {
        Ok(code) => code,
        Err((code, message)) => {
            eprintln!("error: {message}");
            code
        }
    })
}

/// Resolve the item, open the session, emit and print until it ends; the exit code on success.
fn connect(args: &SioArgs) -> Result<u8, Failure> {
    // The handshake is a WebSocket upgrade, always HTTP/1.1, so a forced version would be ignored.
    if args.network.http_version.is_some() {
        let message = "--http-version does not apply to Socket.IO requests";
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
    refuse_other_kinds(&file, args)?;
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
        eprintln!("note: scripts and tests do not run on Socket.IO requests");
    }
    let sio_target = prepare_sio(&file, &target.ctx).map_err(|e| (EXIT_FAILED, e.to_string()))?;
    let chosen = saved_emits(&file);

    let (executor, runtime) = network::executor_and_runtime(&args.network).map_err(usage)?;
    runtime.block_on(async {
        // Ctrl+C is watched from before the handshake, so an interrupt at any point ends with
        // 130 and a polite close.
        let interrupted = async {
            let _ = tokio::signal::ctrl_c().await;
        };
        tokio::pin!(interrupted);
        let connected = tokio::select! {
            biased;
            () = &mut interrupted => None,
            r = executor.connect_sio(&sio_target, WsOptions::new()) => Some(r),
        };
        let Some(connected) = connected else {
            eprintln!("ended: interrupted (0 received)");
            return Ok(EXIT_INTERRUPTED);
        };
        // Session events are masked in core; the handshake error is masked here with every
        // hidden value, connect auth included.
        let session = connected.map_err(|e| {
            let secrets = derived_secrets(&sio_target.hidden_values());
            let line = e.hinted_line().unwrap_or_else(|| e.to_string());
            (EXIT_FAILED, replace_secrets(&line, &secrets))
        })?;
        // Emits share the Ctrl+C watch; an interrupt there hands collect a cancel that is
        // already due, so it closes politely and reports what arrived so far.
        let sent_all = tokio::select! {
            biased;
            () = &mut interrupted => false,
            () = emit_all(&session, &chosen, &target.ctx) => true,
        };
        let stops = stops(args.count, args.idle, args.max_time, args.follow);
        let mut printer = Printer::new(args.json);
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

/// A usage error naming the command that does handle the item, unless it is a Socket.IO item.
fn refuse_other_kinds(file: &RequestFile, args: &SioArgs) -> Result<(), Failure> {
    let word = apinata_core::shell_word(&args.path.to_string_lossy());
    let (what, hint) = match file.kind() {
        RequestKind::SocketIo => return Ok(()),
        RequestKind::Websocket => (
            "a WebSocket request".to_owned(),
            format!("connect to it with `apinata ws {word}`"),
        ),
        RequestKind::Grpc => (
            "a gRPC request".to_owned(),
            format!("call it with `apinata grpc {word}`"),
        ),
        RequestKind::Mcp => (
            "an MCP request".to_owned(),
            format!("call it with `apinata mcp-call {word}`"),
        ),
        other => (
            format!("a {} request", other.label()),
            format!("send it with `apinata run {word}`"),
        ),
    };
    Err((
        EXIT_USAGE,
        format!(
            "{} is {what}, not a Socket.IO request; {hint}",
            args.path.display()
        ),
    ))
}

/// The indexes of `file.sio_messages()` to emit: every message whose event is not blank, in
/// file order.
fn saved_emits(file: &RequestFile) -> Vec<usize> {
    let messages = file.sio_messages();
    let named = messages.iter().enumerate();
    named
        .filter(|(_, m)| !m.event.trim().is_empty())
        .map(|(i, _)| i)
        .collect()
}

/// Emit the chosen saved messages. One that does not resolve is already an `Error` event, so
/// emitting goes on; a closed or stalled connection ends it.
async fn emit_all(session: &WsSession, chosen: &[usize], ctx: &VarContext) {
    for &index in chosen {
        match session.emit(EmitSource::Saved(index), ctx).await {
            Ok(_) | Err(WsError::Resolve(_)) => {}
            Err(_) => return,
        }
    }
}
