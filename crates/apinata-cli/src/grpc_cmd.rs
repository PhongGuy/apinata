//! `apinata grpc`: load a gRPC request's schema through core and list its methods.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, anyhow};
use apinata_core::{
    AuthorizeOptions, CancelHandle, ContextOptions, ExecOptions, Executor, RequestKind,
    SchemaSource, SecretMask, prepare_grpc_connection,
};

use crate::grpc_out::Printer;
use crate::import::secret_store;
use crate::{EXIT_USAGE, EnvVar, NetworkArgs, network, out, parse_env_var, run as run_cmd};

/// Exit code for a schema that could not be loaded, or a variable that did not resolve.
const EXIT_FAILED: u8 = 2;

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
    #[arg(long)]
    pub list: bool,
    /// Print one JSON object per event instead of text lines.
    #[arg(long)]
    pub json: bool,
    #[command(flatten)]
    pub network: NetworkArgs,
}

pub fn run(args: &GrpcArgs) -> ExitCode {
    ExitCode::from(match list(args) {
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

/// Check the item, load its schema and print the methods; the exit code on success.
fn list(args: &GrpcArgs) -> Result<u8, Failure> {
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
    if !args.list {
        let message = "pass --list; calling a method is not available yet";
        return Err((EXIT_USAGE, message.to_owned()));
    }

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
    let failed = |e: apinata_core::ResolveError| {
        let e = e.with_hint(|name| ctx.undefined_hint(file, name));
        (EXIT_FAILED, e.to_string())
    };
    let schema = runtime.block_on(async {
        // The token is fetched first so reflection carries it; schema loading never fetches one.
        let how = AuthorizeOptions::new();
        if let Err(e) = (executor.prepare_auth(file, ctx, &how, &CancelHandle::new())).await {
            // The connection side names the values to hide even before a token exists.
            let hidden = prepare_grpc_connection(file, ctx)
                .map(|t| t.hidden_values())
                .unwrap_or_default();
            return Err((EXIT_FAILED, SecretMask::new(&hidden).redact(&e.to_string())));
        }
        let grpc_target = prepare_grpc_connection(file, ctx).map_err(failed)?;
        let mask = SecretMask::new(&grpc_target.hidden_values());
        let schema_failed =
            |e: apinata_core::GrpcSchemaError| (EXIT_FAILED, mask.redact(&e.to_string()));
        let source = SchemaSource::for_item(file, collection, ctx).map_err(schema_failed)?;
        (executor.grpc_schema(&grpc_target, source).await).map_err(schema_failed)
    })?;
    match Printer::new(args.json).methods(&schema.services()) {
        Ok(()) => Ok(0),
        Err(e) => {
            let code = out::exit_code_for(&e);
            if code != 0 {
                eprintln!("error: cannot write output: {e}");
            }
            Ok(code)
        }
    }
}
