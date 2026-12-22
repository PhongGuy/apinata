//! `apinata grpc`: load a gRPC request's schema through core, then list its methods or call
//! the item's method and print the call until it ends.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{Context, anyhow};
use apinata_core::{
    AuthorizeOptions, CancelHandle, Collection, ContextOptions, ExecOptions, Executor, GrpcError,
    GrpcMethodType, GrpcOptions, GrpcSession, GrpcState, RequestFile, RequestKind, SchemaSource,
    ScriptPhase, SecretMask, VarContext, default_grpc_messages, prepare_grpc,
    prepare_grpc_connection,
};

use crate::grpc_out::Printer;
use crate::import::secret_store;
use crate::{
    EXIT_FAILED, EXIT_INTERRUPTED, EXIT_USAGE, EnvVar, NetworkArgs, network, out, parse_env_var,
    run as run_cmd,
};

// --http-version stays parseable so it can be refused with a reason, but gRPC always runs
// over HTTP/2, so the help does not offer it.
#[derive(clap::Args)]
#[command(mut_arg("http_version", |a| a.hide(true)))]
pub struct GrpcArgs {
    /// The gRPC request file.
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
    /// Print the schema's services and methods instead of calling.
    #[arg(long, conflicts_with_all = ["message", "data", "max_time"])]
    pub list: bool,
    /// Send the saved message with this title; repeatable, sent in the order given.
    #[arg(long = "message", value_name = "TITLE", value_parser = clap::builder::NonEmptyStringValueParser::new())]
    pub message: Vec<String>,
    /// Send this JSON after the titled messages; repeatable. Variables are expanded.
    #[arg(long = "data", value_name = "JSON")]
    pub data: Vec<String>,
    /// The call's deadline in seconds.
    #[arg(long, value_name = "S", value_parser = clap::value_parser!(u64).range(1..=86_400))]
    pub max_time: Option<u64>,
    /// Print one JSON object per event instead of text lines.
    #[arg(long)]
    pub json: bool,
    #[command(flatten)]
    pub network: NetworkArgs,
}

pub fn run(args: &GrpcArgs) -> ExitCode {
    ExitCode::from(match execute(args) {
        Ok(code) => code,
        Err((code, message)) => {
            eprintln!("error: {message}");
            code
        }
    })
}

/// A failure: its exit code and the message to print.
type Failure = (u8, String);

fn usage(e: anyhow::Error) -> Failure {
    (EXIT_USAGE, format!("{e:#}"))
}

/// Check the item, load its schema, then print the methods or make the call; the exit code
/// once output started.
fn execute(args: &GrpcArgs) -> Result<u8, Failure> {
    if args.network.http_version.is_some() {
        let message = "--http-version does not apply to gRPC requests, which always use HTTP/2";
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
    let Some(file) = (collection.item_path(&path)).and_then(|item| collection.request(&item))
    else {
        // A file that failed to load says why; anything else under the root is no request.
        let error = (collection.load_errors().iter()).find(|e| e.path() == path);
        let message = error.map_or("not a request file", |e| e.message());
        return Err((EXIT_USAGE, format!("{}: {message}", args.path.display())));
    };
    if file.kind() != RequestKind::Grpc {
        return Err((
            EXIT_USAGE,
            format!(
                "{} is a {} request, not a gRPC request",
                args.path.display(),
                file.kind().label()
            ),
        ));
    }
    // Titles are checked before anything connects, so a typo costs no round trip.
    let named = if args.list {
        None
    } else {
        named(file, args).map_err(usage)?
    };

    let mut exec = ExecOptions::new().network(network::settings(&args.network));
    if let Some(check) = crate::network_notice::check() {
        exec = exec.network_check(check);
    }
    let executor = Executor::new(exec).map_err(|e| usage(anyhow!(e)))?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| usage(anyhow!(e)))?;
    let ctx = &target.ctx;
    let auth_cancel = CancelHandle::new();
    runtime.block_on(async {
        // Ctrl+C is watched from the first poll: before the call starts it only ends the run
        // (dropping the setup future aborts a token fetch or schema load), with no call to
        // name; during the call it cancels it and the events still due are printed.
        let interrupted = async {
            let _ = tokio::signal::ctrl_c().await;
        };
        tokio::pin!(interrupted);
        let started = tokio::select! {
            biased;
            () = &mut interrupted => None,
            started = start(args, file, collection, ctx, &executor, named, &auth_cancel) => Some(started),
        };
        let Some(started) = started else {
            eprintln!("stopped: interrupted");
            return Ok(EXIT_INTERRUPTED);
        };
        let (session, chosen) = match started? {
            Started::Listed(code) => return Ok(code),
            Started::Called(session, chosen) => (*session, chosen),
        };

        // The printing side decides when the call is over: sending never finishes the select
        // on its own, so a closed stdout stops the sends too.
        let mut printer = Printer::new(args.json);
        let send_failed = std::cell::Cell::new(false);
        let sending = async {
            // Only a message of ours that failed cancels the call, flagged before the cancel so
            // the ended line never shows the status that causes; a call the server already
            // ended just stops the sends and keeps its own status.
            if let Err(GrpcError::Message { .. } | GrpcError::Resolve(_)) =
                send_all(&session, &chosen, ctx).await
            {
                send_failed.set(true);
                session.cancel().await;
            }
            std::future::pending::<()>().await
        };
        let printed = tokio::select! {
            biased;
            () = &mut interrupted => None,
            printed = follow(&session, &mut printer) => Some(printed),
            () = sending => Some(Ok(())),
        };
        let interrupted = printed.is_none();
        let printed = match printed {
            Some(printed) => printed,
            None => {
                session.cancel().await;
                follow(&session, &mut printer).await
            }
        };
        if let Err(e) = printed {
            drop(session); // aborts the call before the process exits
            return Ok(write_failed(&e));
        }
        let end = End {
            status: printer.status(),
            errored: printer.errored(),
            send_failed: send_failed.get(),
            interrupted,
            received: printer.received(),
        };
        eprintln!("{}", end.line());
        Ok(exit_code(&printer, interrupted))
    })
}

/// The gRPC status code a cancelled call ends with.
const CANCELLED: i32 = 1;

/// What the run saw by the time the call ended, for the `ended:` line.
struct End {
    status: Option<i32>,
    errored: bool,
    send_failed: bool,
    interrupted: bool,
    received: u64,
}

impl End {
    /// `ended: NAME (N received)`: the status, `error` without one, or `interrupted`; a status
    /// that came with an `Error` event adds `, a message failed`, as the exit code is then 2.
    fn line(&self) -> String {
        // A message that failed cancels the call, and only the CANCELLED that causes is ours;
        // any other status reached the call first and is the server's real answer.
        let ours = self.send_failed && self.status == Some(CANCELLED);
        let status = self.status.filter(|_| !ours && !self.interrupted);
        let name = match status {
            _ if self.interrupted => "interrupted",
            Some(code) => apinata_core::grpc_status_name(code),
            None => "error",
        };
        let failed = if status.is_some() && self.errored {
            ", a message failed"
        } else {
            ""
        };
        format!("ended: {name} ({} received{failed})", self.received)
    }
}

/// How the run got past its setup: a method list already printed (with its exit code), or a
/// live call with the messages to send on it.
enum Started {
    Listed(u8),
    Called(Box<GrpcSession>, Vec<Outgoing>),
}

/// Makes the token ready, loads the schema, then prints the list or starts the call.
async fn start(
    args: &GrpcArgs,
    file: &RequestFile,
    collection: &Collection,
    ctx: &VarContext,
    executor: &Executor,
    named: Option<Vec<Outgoing>>,
    auth_cancel: &CancelHandle,
) -> Result<Started, Failure> {
    let failed = |e: apinata_core::ResolveError| {
        let e = e.with_hint(|name| ctx.undefined_hint(file, name));
        (EXIT_FAILED, out::resolve_text(&e))
    };
    // A listing keeps its one JSON object, so its warnings go to stderr.
    let json_lines = args.json && !args.list;
    // The token is fetched first so reflection carries it; schema loading never fetches one.
    let how = AuthorizeOptions::new();
    if let Err(e) = (executor.prepare_auth(file, ctx, &how, auth_cancel)).await {
        // The connection side names the values to hide even before a token exists.
        let hidden = prepare_grpc_connection(file, ctx)
            .map(|t| t.hidden_values())
            .unwrap_or_default();
        // Nothing was sent, so only the hidden characters of the request are still true of it;
        // a fetch that was cancelled lists none.
        let unsent = match e {
            apinata_core::OAuth2Error::Cancelled => Vec::new(),
            _ => apinata_core::unsent_hidden_warnings(file, ctx),
        };
        if let Err(e) = out::session_warnings(&unsent, json_lines) {
            return Ok(Started::Listed(write_failed(&e)));
        }
        return Err((EXIT_FAILED, SecretMask::new(&hidden).redact(&e.to_string())));
    }
    let grpc_target = prepare_grpc_connection(file, ctx).map_err(failed)?;
    // Said before the schema loads, so a failed reflection or call still shows them.
    if let Err(e) = out::session_warnings(&grpc_target.warnings(), json_lines) {
        return Ok(Started::Listed(write_failed(&e)));
    }
    let mask = SecretMask::new(&grpc_target.hidden_values());
    let schema_failed =
        |e: apinata_core::GrpcSchemaError| (EXIT_FAILED, mask.redact(&e.to_string()));
    let source = SchemaSource::for_item(file, collection, ctx).map_err(schema_failed)?;
    let schema = (executor.grpc_schema(&grpc_target, source).await).map_err(schema_failed)?;
    if args.list {
        let listed = Printer::new(args.json).methods(&schema.services());
        return Ok(Started::Listed(
            listed.map_or_else(|e| write_failed(&e), |()| 0),
        ));
    }

    // A blank or malformed method fails here with its own fix, before the schema is asked
    // about it; the method's shape then comes from the schema, which the server honours.
    let call_target = prepare_grpc(file, ctx).map_err(failed)?;
    let rpc = file.grpc_method();
    let Some(kind) = schema.method_type(&rpc) else {
        return Err((
            EXIT_FAILED,
            GrpcError::UnknownMethod { method: rpc }.to_string(),
        ));
    };
    let chosen = to_send(file, &rpc, kind, named).map_err(usage)?;
    if !file.assertions().is_empty() || scripted(file) {
        eprintln!("note: scripts and assertions run in `apinata run`, not on a single gRPC call");
    }
    let mut options = GrpcOptions::new(schema).authorize(AuthorizeOptions::new());
    options = options.deadline(args.max_time.map(Duration::from_secs));
    let session = (executor.call_grpc(&call_target, options).await).map_err(|e| {
        let mask = SecretMask::new(&call_target.hidden_values());
        (EXIT_FAILED, mask.redact(&e.to_string()))
    })?;
    Ok(Started::Called(Box::new(session), chosen))
}

/// The exit code for a failed stdout write, saying why unless the reader just went away.
fn write_failed(e: &std::io::Error) -> u8 {
    let code = out::exit_code_for(e);
    if code != 0 {
        eprintln!("error: cannot write output: {e}");
    }
    code
}

/// True when a phase a collection run executes on a gRPC item has code in it.
/// HTTP-phase scripts are left out: no gRPC send runs them, so the note would be false.
fn scripted(file: &RequestFile) -> bool {
    let phases = [
        ScriptPhase::Tests,
        ScriptPhase::BeforeCallStart,
        ScriptPhase::AfterCallEnd,
    ];
    phases
        .into_iter()
        .any(|p| !file.script(p).trim().is_empty())
}

/// What to send.
enum Outgoing {
    Saved(usize),
    Data(String),
}

/// Phase 1, before the runtime starts: the `--message` titles (an unknown title is an error
/// listing the titles) then each `--data`; `None` when neither flag was given.
fn named(file: &RequestFile, args: &GrpcArgs) -> anyhow::Result<Option<Vec<Outgoing>>> {
    if args.message.is_empty() && args.data.is_empty() {
        return Ok(None);
    }
    let messages = file.grpc_messages();
    let mut chosen = Vec::with_capacity(args.message.len() + args.data.len());
    for title in &args.message {
        let Some(index) = messages.iter().position(|m| &m.title == title) else {
            // An untitled message cannot be named, so it is left out of the list.
            let titles: Vec<String> = (messages.iter())
                .filter(|m| !m.title.is_empty())
                .map(|m| format!("{:?}", m.title))
                .collect();
            let known = if titles.is_empty() {
                "this request has no titled messages".to_owned()
            } else {
                format!("the titles are: {}", titles.join(", "))
            };
            return Err(anyhow!("no saved message is titled {title:?}; {known}"));
        };
        chosen.push(Outgoing::Saved(index));
    }
    chosen.extend(args.data.iter().cloned().map(Outgoing::Data));
    Ok(Some(chosen))
}

/// Phase 2, once the schema gives the method's shape: `named`'s list, or the default set (the
/// saved messages that are not blank, in file order; only the first for a unary or
/// server-streaming method); then the count check.
fn to_send(
    file: &RequestFile,
    rpc: &str,
    kind: GrpcMethodType,
    named: Option<Vec<Outgoing>>,
) -> anyhow::Result<Vec<Outgoing>> {
    let streams_in = matches!(
        kind,
        GrpcMethodType::ClientStreaming | GrpcMethodType::BidiStreaming
    );
    let chosen = match named {
        Some(chosen) => chosen,
        None => (default_grpc_messages(file, kind).into_iter())
            .map(Outgoing::Saved)
            .collect(),
    };
    if chosen.is_empty() {
        return Err(anyhow!(
            "this request has no messages to send (blank saved messages are skipped); pass --data JSON"
        ));
    }
    if !streams_in && chosen.len() > 1 {
        let (kind, n) = (kind.as_str(), chosen.len());
        return Err(anyhow!(
            "{rpc} is a {kind} method and takes one message; {n} were chosen"
        ));
    }
    Ok(chosen)
}

/// Prints every event from the printer's next seq on until the call has ended. The state is
/// read before the events, so the last batch read after `Ended` holds the terminal event.
/// A failed stdout write ends it at once with that error.
async fn follow(session: &GrpcSession, printer: &mut Printer) -> std::io::Result<()> {
    loop {
        let ended = session.state() == GrpcState::Ended;
        printer.batch(&session.events_since(printer.next_seq()))?;
        if ended {
            return Ok(());
        }
        session.changed().await;
    }
}

/// Sends each chosen message in order, then half-closes; stops at the first failure and
/// returns it, so nothing after it is sent.
async fn send_all(
    session: &GrpcSession,
    chosen: &[Outgoing],
    vars: &VarContext,
) -> Result<(), GrpcError> {
    for message in chosen {
        match message {
            Outgoing::Saved(i) => session.send_saved(*i, vars).await?,
            Outgoing::Data(json) => session.send_text(json.clone(), vars).await?,
        };
    }
    session.half_close().await;
    Ok(())
}

/// 0 when the call ended with status 0 and no Error event; 130 interrupted; else 2.
fn exit_code(printer: &Printer, interrupted: bool) -> u8 {
    if interrupted {
        EXIT_INTERRUPTED
    } else if printer.status() == Some(0) && !printer.errored() {
        0
    } else {
        EXIT_FAILED
    }
}

#[cfg(test)]
mod tests {
    use super::End;

    fn end(status: Option<i32>, errored: bool, send_failed: bool) -> End {
        End {
            status,
            errored,
            send_failed,
            interrupted: false,
            received: 2,
        }
    }

    #[test]
    fn a_failed_message_on_a_call_that_ended_ok_says_so_on_the_ended_line() {
        assert_eq!(
            end(Some(0), true, false).line(),
            "ended: OK (2 received, a message failed)"
        );
        assert_eq!(end(Some(0), false, false).line(), "ended: OK (2 received)");
    }

    #[test]
    fn the_server_status_wins_over_a_message_that_failed_after_it() {
        // The server ended OK before our cancel, so its status stands.
        assert_eq!(
            end(Some(0), true, true).line(),
            "ended: OK (2 received, a message failed)"
        );
        assert_eq!(end(Some(0), false, true).line(), "ended: OK (2 received)");
        assert_eq!(
            end(Some(7), true, true).line(),
            "ended: PERMISSION_DENIED (2 received, a message failed)"
        );
        // The CANCELLED our own cancel caused is not the server's answer.
        assert_eq!(end(Some(1), true, true).line(), "ended: error (2 received)");
        assert_eq!(end(None, true, true).line(), "ended: error (2 received)");
    }
}
