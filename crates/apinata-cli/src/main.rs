//! The `apinata` command line: argument parsing and the mapping of outcomes to exit codes.

// A binary with no caller to hand an error to: an expect that fires is a bug report naming why.
#![allow(clippy::expect_used)]
// The run future nests the executor's send, whose layout query outgrows the default depth.
#![recursion_limit = "256"]

#[macro_use]
mod out;
mod capture_cmd;
mod check_cmd;
mod collection_arg;
mod contract;
mod convert;
mod env_cmd;
mod example_cmd;
mod export;
mod gen_cmd;
mod git_cmd;
mod graphql_cmd;
mod graphql_query_cmd;
mod grpc_cmd;
mod grpc_out;
mod har_cmd;
mod hosts_cmd;
mod import;
mod init_cmd;
mod interrupt;
mod item_cmd;
mod item_request;
mod load_cmd;
mod ls_cmd;
mod mcp;
mod mcp_call_cmd;
mod mcp_call_out;
mod mock_cmd;
mod network;
mod network_notice;
mod network_secrets;
mod oauth2_cmd;
mod open_cmd;
mod proxy_cmd;
mod query_notice;
mod renames_cmd;
mod replace_cmd;
mod run;
mod search_cmd;
mod self_update;
mod send;
mod show;
mod socketio_cmd;
mod team_cmd;
#[cfg(debug_assertions)]
mod test_store;
mod trust;
mod watch;
mod ws_cmd;
mod ws_out;

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;

use apinata_core::{HttpVersionPolicy, PacSource, StatusRule};
use clap::builder::{PossibleValuesParser, TypedValueParser as _};
use clap::error::{ContextKind, ErrorKind};
use clap::{Parser, Subcommand, ValueEnum};

/// Exit code for a usage, input or setup error, such as a collection that cannot be opened.
const EXIT_USAGE: u8 = 3;

/// Exit code for a connect, call or session that failed, or a tool or server error.
const EXIT_FAILED: u8 = 2;

/// Exit code for Ctrl+C, the shell's 128 plus SIGINT.
const EXIT_INTERRUPTED: u8 = 130;

/// `n` with `noun` in the singular for exactly one and with a regular `s` otherwise.
pub(crate) fn plural(n: usize, noun: &str) -> String {
    if n == 1 {
        format!("{n} {noun}")
    } else {
        format!("{n} {noun}s")
    }
}

#[derive(Parser)]
#[command(
    name = "apinata",
    version,
    about,
    after_help = "`apinata <FOLDER>` opens a collection folder in the desktop app, like `apinata open \
        <FOLDER>`; for a folder named like a command, write `apinata ./run`.\n\n\
        Licences of the bundled Rust crates: THIRD-PARTY-CRATES.md, shipped with each release."
)]
struct Cli {
    /// Hide notices that are not errors, such as a changed-network-settings warning.
    #[arg(short = 'q', long, global = true)]
    quiet: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(clap::Args)]
struct CompletionsArgs {
    /// The shell to generate the script for.
    #[arg(value_enum)]
    shell: clap_complete::Shell,
}

#[derive(Subcommand)]
enum Command {
    /// Create an empty collection in a directory, the same files the desktop app writes.
    #[command(after_help = "Exit codes:\n  \
        0  created\n  \
        3  the directory already holds a collection, is not empty, or could not be written")]
    Init(init_cmd::InitArgs),
    /// Run a collection, a folder in it, or one request file.
    #[command(after_help = "Exit codes:\n    \
        0  all passed\n    \
        1  an assertion, test or contract check failed\n    \
        2  a request errored\n    \
        3  usage error, collection or file that failed to load, an OpenAPI description that could not be loaded, a report file could not be written, or no request matched\n  \
        130  watch stopped with Ctrl+C before any run finished\n  \
        In a load test (--users): 0 clean and every limit met, 1 a limit not met, a failed or errored request (unless --max-error-rate is set), a file that failed to load or a refused host, 3 usage error, an unconfirmed host, a blocked or unsupported request, no request matched, or a report file that could not be written, 130 stopped with Ctrl+C (the partial report still prints)")]
    Run(Box<RunArgs>),
    /// Send one request from a URL and flags, or a curl command, without a collection.
    ///
    /// Prints the response body. Use `--env-var NAME=VALUE` for `{{variables}}`, `-i` to see the
    /// status and headers, and `--save PATH` to also keep the request as a file in a collection.
    #[command(after_help = "Exit codes:\n  \
        0  the request was sent and passed\n  \
        1  --fail-on-status judged the reply a failure\n  \
        2  the request errored\n  \
        3  usage error, an unusable URL or curl command, or a file that could not be written")]
    Send(Box<send::SendArgs>),
    /// Connect to a WebSocket request, send its saved messages and print what arrives.
    #[command(after_help = "Exit codes:\n    \
        0  stopped by --count, --idle, --max-time or a normal close\n    \
        2  the handshake failed, a variable did not resolve, a message was not sent, or the connection closed abnormally or dropped\n    \
        3  usage or collection error, not a WebSocket request, or an unknown --message title\n  \
        130  stopped with Ctrl+C")]
    Ws(Box<ws_cmd::WsArgs>),
    /// Connect to a Socket.IO request, emit its saved events and print what arrives.
    #[command(
        visible_alias = "sio",
        after_help = "Exit codes:\n    \
        0  stopped by --count, --idle, --max-time or a normal disconnect\n    \
        2  the handshake or namespace connect failed, a variable or emit did not resolve, an ack timed out or went unanswered, or the connection closed abnormally, dropped or missed pings\n    \
        3  usage or collection error, not a Socket.IO request, or an unknown --message title\n  \
        130  stopped with Ctrl+C"
    )]
    Socketio(Box<socketio_cmd::SioArgs>),
    /// Call a gRPC request's method with its saved messages and print each event, or list the methods.
    #[command(after_help = "Exit codes:\n    \
        0  the call ended with status OK, or the methods were listed\n    \
        2  the call ended with another status or failed, a variable did not resolve, or the schema could not be loaded\n    \
        3  usage or collection error, not a gRPC request, an unknown --message title, or the wrong number of messages\n  \
        130  stopped with Ctrl+C")]
    Grpc(Box<grpc_cmd::GrpcArgs>),
    /// Connect to an MCP request and list its server's tools, resources and prompts, or call its tools.
    #[command(after_help = "Exit codes:\n    \
        0  listed, and every call returned a result that is not a tool error and passed its checks\n    \
        1  a test or assertion failed\n    \
        2  the server could not be reached or started, a variable did not resolve, a list or call failed or timed out, a tool returned an error, or a script or check errored\n    \
        3  usage or collection error, not an MCP request, a secret or bad shape in the command, bad --args or saved arguments, an unknown --call title, or a stdio request without --allow-stdio\n  \
        130  stopped with Ctrl+C")]
    McpCall(Box<mcp_call_cmd::McpCallArgs>),
    /// Print a shell completion script to stdout.
    #[command(
        after_help = "Install (bash, zsh, fish; elvish and powershell source the output):\n  \
        apinata completions bash > ~/.local/share/bash-completion/completions/apinata\n  \
        apinata completions zsh > ~/.zfunc/_apinata   (~/.zfunc on fpath)\n  \
        apinata completions fish > ~/.config/fish/completions/apinata.fish\n  \
        apinata completions elvish >> ~/.config/elvish/rc.elv\n  \
        apinata completions powershell >> $PROFILE\n\n\
        Exit codes:\n  \
        0  script printed\n  \
        3  usage error (unknown shell)"
    )]
    Completions(CompletionsArgs),
    /// Serve a collection to an AI agent over MCP on stdin and stdout.
    ///
    /// The server offers tools, resources and prompts.
    #[command(after_help = "Exit codes:\n  \
        0  the client disconnected\n  \
        2  the stdio transport failed\n  \
        3  the server could not start (no collection, a bad option or setup failure)")]
    Mcp(McpArgs),
    /// Serve a collection's saved examples as a mock HTTP server on loopback.
    ///
    /// Hits are logged to stdout. If nothing reads stdout (a closed pipe), the server keeps
    /// serving without the log.
    #[command(after_help = "Exit codes:\n  \
        0  stopped by ctrl-c\n  \
        3  the server could not start (usage, collection, bind error, or an unknown or invalid --scenario)")]
    Mock(MockArgs),
    /// Record traffic through a local proxy into a HAR file, with credentials redacted.
    ///
    /// Forward mode records plain HTTP and passes HTTPS through as an unrecorded tunnel unless
    /// --intercept names the host; with --upstream the proxy fronts one API and records it in
    /// clear, HTTPS included. Ctrl+C saves the file. Credentials are redacted by name only,
    /// so review the file before sharing it.
    #[command(after_help = "Exit codes:\n  \
        0  stopped with Ctrl+C and the HAR file written\n  \
        3  usage or setup error: a refused or busy address, --out exists without --force, an existing CA file without --force, a bad --intercept, a bad --upstream, or the HAR file could not be written")]
    Capture(capture_cmd::CaptureArgs),
    /// Manage the hosts a collection may send to from MCP and approve its scripts.
    #[command(after_help = "Exit codes:\n  \
        0  done\n  \
        3  any failure")]
    Trust(TrustArgs),
    /// Check for a newer release and replace this binary after confirmation.
    #[command(after_help = "Exit codes:\n  \
        0  up to date, installed, declined, or not replaceable\n  \
        2  an update is available (--check; the one use of 2 that is not a request failure)\n  \
        3  error")]
    // `self-update` was the first name; release notes and scripts still use it.
    #[command(name = "update", alias = "self-update")]
    SelfUpdate(SelfUpdateArgs),
    /// Import requests from other tools' formats into a collection.
    #[command(after_help = "Exit codes:\n  \
        0  imported (notes, if any, are on stderr)\n  \
        3  the import failed (usage, input, collection or write error)")]
    Import(import::ImportArgs),
    /// Print one request as code for another language or tool.
    #[command(after_help = "Exit codes:\n  \
        0  printed\n  \
        3  usage, collection or resolve error")]
    Gen(GenArgs),
    /// Work with GraphQL: fetch a request's schema by introspection, format or check a query.
    #[command(after_help = "Exit codes:\n  \
        0  printed or written\n  \
        1  the server answered without a schema (an error status, not JSON, GraphQL errors), \
        a syntax error, a validation error, or `fmt --check` found a change\n  \
        2  the request or its token fetch errored (no response)\n  \
        3  usage, collection or resolve error, not a GraphQL request, the file could not \
        be written, or an unreadable query or schema file")]
    Graphql(graphql_cmd::GraphqlArgs),
    /// Export a collection, and optionally its environments, to another tool's format.
    #[command(after_help = "Exit codes:\n  \
        0  exported (notes, if any, are on stderr)\n  \
        3  the export failed (usage, collection or write error)")]
    Export(export::ExportArgs),
    /// Convert a collection in the legacy .bru format to YAML.
    #[command(after_help = "Exit codes:\n  \
        0  converted, planned (--dry-run) or declined\n  \
        3  the conversion failed (usage, legacy format or write error)")]
    Convert(convert::ConvertArgs),
    /// Show what changed in a collection since the last commit.
    #[command(after_help = "Exit codes:\n    \
        0  printed, or no git or no repository (a note on stderr; commit, pull and push exit 3 instead)\n    \
        1  delete-branch refused the branch or git failed to delete it\n    \
        3  git failed, the file is not a request file or is outside the collection, or usage or collection error (clone: bad URL or folder name, or the folder exists)\n  \
        130  a clone, fetch, pull or push was cancelled with Ctrl+C")]
    Git(GitArgs),
    /// Search the text of a collection's requests and its folder and collection scripts.
    #[command(after_help = "Exit codes:\n  \
        0  searched, with or without hits\n  \
        3  usage or collection error, or the JSON could not be written")]
    Search(SearchArgs),
    /// Check a collection for undefined variables, missing files and script errors without sending.
    #[command(after_help = "Exit codes:\n  \
        0  no error findings (warnings do not count)\n  \
        1  at least one error finding\n  \
        3  usage error, collection cannot be opened, unknown --env, or the JSON could not be written")]
    Check(CheckArgs),
    /// Replace text across a collection's requests and its folder and collection scripts; preview
    /// first with --dry-run.
    #[command(after_help = "Exit codes:\n  \
        0  replaced or previewed, with or without matches\n  \
        3  usage or collection error, or a regular expression that is invalid or needs too much work")]
    Replace(ReplaceArgs),
    /// List a collection's folders and requests as a tree.
    #[command(after_help = "Exit codes:\n  \
        0  listed\n  \
        3  usage or collection error, the path is not a folder, or the JSON could not be written")]
    Ls(LsArgs),
    /// Manage a collection's network settings.
    #[command(after_help = "Exit codes:\n  \
        0  listed, set or removed\n  \
        3  usage or collection error, or a refused edit")]
    Network(NetworkCmdArgs),
    /// List, create, copy, rename and delete a collection's environments, set or remove
    /// their variables, and set which environment each extends.
    #[command(after_help = "Exit codes:\n  \
        0  listed, created, copied, renamed, set or removed, or every rename asked for moved\n  \
        1  renames --move or --pick skipped an ambiguous or taken rename\n  \
        3  usage or collection error, an unknown environment, a name that is invalid or taken, \
        an environment another extends, a refused edit, an unknown --since, or a store error")]
    Env(EnvArgs),
    /// Create, copy, rename, move and remove a collection's requests and folders, and change a
    /// folder's or the collection's headers, variables, auth and docs.
    #[command(after_help = "Exit codes:\n  \
        0  created, copied, renamed, moved, removed (a taken name gets a number, as `Find 1`), \
        or a folder updated or left unchanged\n  \
        3  usage or collection error, an unknown path, an invalid name, \
        a move that is not allowed, no trash to remove into, a broken folder.yml, \
        an unknown header or variable to unset, an unknown, taken or ambiguous example name, \
        or a refused edit")]
    Item(ItemArgs),
    /// Show and clear the cached OAuth 2.0 tokens `run` reuses; token values are never shown.
    #[command(after_help = "Exit codes:\n  \
        0  shown, cleared, or nothing to clear\n  \
        3  usage or collection error, an unknown path, auth that is not OAuth 2.0, \
        or settings that do not resolve")]
    Oauth2(OAuth2Args),
    /// Sign in to a team server, show the kept sign-ins, and sign out; tokens are never shown.
    #[command(after_help = "Exit codes:\n    \
        0  signed in, signed out, or every sign-in shown is valid\n    \
        1  signed out, expired, or the server refused the sign-in\n    \
        2  the server could not be reached or its answer was not understood\n    \
        3  usage or local error, such as --no-keychain with sign-in or sign-out, or a team file or keychain failure\n  \
        130  sign-in stopped with Ctrl+C")]
    Team(team_cmd::TeamArgs),
    /// Open a collection folder in the desktop app; `apinata <FOLDER>` does the same.
    #[command(
        after_help = "A folder named like a command opens with `apinata ./run` or \
        `apinata open run`.\n\n\
        Exit codes:\n  \
        0  the app was started\n  \
        3  the path is missing or not a folder, no display, the app was not found, \
        or it could not be started"
    )]
    Open(OpenArgs),
    // A first word that is no subcommand: a folder to open, or a typo.
    #[command(external_subcommand)]
    External(Vec<OsString>),
}

#[derive(clap::Args)]
struct OpenArgs {
    /// The collection folder to open.
    path: OsString,
}

#[derive(clap::Args)]
pub struct OAuth2Args {
    #[command(subcommand)]
    pub action: OAuth2Action,
    /// The collection directory or a directory inside it; defaults to the working directory.
    #[arg(long, global = true)]
    pub collection: Option<PathBuf>,
    /// The environment the tokens were fetched under; tokens are kept per environment. By
    /// default the collection's preset default environment, as for `run`.
    #[arg(long, value_name = "NAME", global = true)]
    pub env: Option<String>,
    /// Use no environment, even when the collection names a default one.
    #[arg(long, conflicts_with = "env", global = true)]
    pub no_env: bool,
    /// Define a variable the auth settings use, like `run --env-var`.
    #[arg(long = "env-var", value_name = "KEY[=VALUE]", value_parser = parse_env_var, global = true)]
    pub env_var: Vec<EnvVar>,
    /// The global environment the tokens were fetched with, as `run --global-env`.
    #[arg(long, value_name = "NAME", global = true)]
    pub global_env: Option<String>,
    /// Set or override a global environment variable, like `run --global-env-var`.
    #[arg(long = "global-env-var", value_name = "KEY[=VALUE]", value_parser = parse_env_var, global = true)]
    pub global_env_var: Vec<EnvVar>,
    /// A workspace folder whose environments `--global-env` can also name, as for `run`.
    #[arg(long, value_name = "DIR", global = true)]
    pub workspace: Option<PathBuf>,
    /// Do not read secret values from the platform keychain.
    #[arg(long, global = true)]
    pub no_keychain: bool,
    /// Print the result as text or as JSON.
    #[arg(long, value_enum, global = true, default_value_t = Format::Text)]
    pub format: Format,
}

/// The token actions. PATH is a request or folder relative to the collection root, such as
/// `users/get.yml` or `users`; `.` is the collection's own auth. Without PATH the action covers
/// every request, folder and collection auth that is OAuth 2.0 of its own.
#[derive(Subcommand)]
pub enum OAuth2Action {
    /// List cached tokens: where the auth is defined, grant, expiry, scope, refresh token.
    Status {
        /// A request or folder path; every OAuth 2.0 auth in the collection when absent.
        path: Option<String>,
    },
    /// Forget the cached tokens of PATH's auth, or of every OAuth 2.0 auth when absent.
    Clear {
        /// A request or folder path; every OAuth 2.0 auth in the collection when absent.
        path: Option<String>,
    },
}

#[derive(clap::Args)]
#[command(override_usage = "apinata ls [OPTIONS] [COLLECTION] [PATH]")]
pub struct LsArgs {
    /// The collection directory, or the folder to list when it is the only argument and no
    /// `--collection` is given and it is not a collection directory (see PATH).
    #[arg(value_name = "COLLECTION")]
    pub first: Option<String>,
    /// The folder to list, relative to the collection root, each segment a directory name or a
    /// folder's display name; defaults to the root. A single argument is the folder unless it
    /// is a directory holding opencollection.yml that the working directory's collection has
    /// no folder of.
    #[arg(value_name = "PATH")]
    pub second: Option<String>,
    /// The collection directory or a directory inside it; defaults to the working directory.
    /// The same as the leading COLLECTION.
    #[arg(long)]
    pub collection: Option<PathBuf>,
    /// Show each request's tags.
    #[arg(long)]
    pub tags: bool,
    /// Print the tree as JSON.
    #[arg(long)]
    pub json: bool,
    /// Levels to list below the folder; 1 shows its direct items, each folder with its item count.
    #[arg(long, value_name = "N")]
    pub depth: Option<usize>,
    /// List at most N of the folder's direct items (1 to 500); more are cut to 500.
    #[arg(long, value_name = "N")]
    pub limit: Option<usize>,
    /// Skip the first N of the folder's direct items, to reach the next page.
    #[arg(long, value_name = "N")]
    pub offset: Option<usize>,
}

#[derive(clap::Args)]
pub struct EnvArgs {
    #[command(subcommand)]
    pub action: EnvAction,
    /// The collection directory or a directory inside it; defaults to the working directory.
    #[arg(long, global = true)]
    pub collection: Option<PathBuf>,
}

#[derive(Subcommand)]
pub enum EnvAction {
    /// List the environment names.
    Ls {
        /// Print the names as JSON.
        #[arg(long)]
        json: bool,
        /// Use the global environments instead of a collection's.
        #[arg(long, conflicts_with = "collection")]
        global: bool,
    },
    /// Show one environment's variables; a secret shows `<secret>`, never its value.
    Show {
        /// The environment's name.
        name: String,
        /// Print the variables as JSON.
        #[arg(long)]
        json: bool,
        /// Accepted for symmetry with `run`; never shown.
        #[arg(long = "env-var", value_name = "KEY[=VALUE]", value_parser = parse_env_var)]
        env_var: Vec<EnvVar>,
        /// Use the global environments instead of a collection's.
        #[arg(long, conflicts_with = "collection")]
        global: bool,
    },
    /// Create or change one variable in an environment file; the other variables stay as they are.
    ///
    /// A plain value that is already set writes nothing. With `--secret` the value is read from
    /// stdin (one line) or a hidden prompt and stored in the keychain, never in the file.
    Set {
        /// The environment's name.
        name: String,
        /// `KEY=VALUE`, or just `KEY` with `--secret`.
        assignment: String,
        /// Keep the value in the secret store, not the file.
        #[arg(long)]
        secret: bool,
        /// Do not use the platform keychain; a secret value then cannot be stored.
        #[arg(long)]
        no_keychain: bool,
        /// Use the global environments instead of a collection's.
        #[arg(long, conflicts_with = "collection")]
        global: bool,
    },
    /// Remove a variable from an environment file.
    Unset {
        /// The environment's name.
        name: String,
        /// The variable to remove.
        key: String,
        /// Allow removing a secret variable, and delete its stored value.
        #[arg(long)]
        secret: bool,
        /// Do not use the platform keychain.
        #[arg(long)]
        no_keychain: bool,
        /// Use the global environments instead of a collection's.
        #[arg(long, conflicts_with = "collection")]
        global: bool,
    },
    /// Create an empty environment; a taken name gets a suffix (`dev copy`, `dev copy 2`).
    New {
        /// The new environment's name.
        name: String,
        /// Print the name used as JSON.
        #[arg(long)]
        json: bool,
        /// Use the global environments instead of a collection's.
        #[arg(long, conflicts_with = "collection")]
        global: bool,
    },
    /// Copy an environment to `<NAME> copy` (suffixed if taken), with its stored secret values.
    Cp {
        /// The environment to copy.
        name: String,
        /// Print the copy's name as JSON.
        #[arg(long)]
        json: bool,
        /// Do not use the platform keychain; the copy's secrets then have no values.
        #[arg(long)]
        no_keychain: bool,
        /// Use the global environments instead of a collection's.
        #[arg(long, conflicts_with = "collection")]
        global: bool,
    },
    /// Rename an environment, move its stored secret values and re-point every `extends` of it.
    Mv {
        /// The environment to rename.
        from: String,
        /// The new name; an existing environment's name is refused.
        to: String,
        /// Do not use the platform keychain; secret values stay under the old name.
        #[arg(long)]
        no_keychain: bool,
        /// Use the global environments instead of a collection's.
        #[arg(long, conflicts_with = "collection")]
        global: bool,
    },
    /// Set which environment this one extends (inherits variables from), or clear it.
    ///
    /// Refused when the parent is the environment itself, has no file, or leads back to it.
    Extends {
        /// The environment to change.
        name: String,
        /// The environment to extend.
        #[arg(required_unless_present = "clear", conflicts_with = "clear")]
        parent: Option<String>,
        /// Extend nothing.
        #[arg(long)]
        clear: bool,
        /// Use the global environments instead of a collection's.
        #[arg(long, conflicts_with = "collection")]
        global: bool,
    },
    /// Delete an environment file and its stored secret values.
    ///
    /// Refused while another environment extends it.
    Rm {
        /// The environment to delete.
        name: String,
        /// Do not use the platform keychain; secret values are left in it.
        #[arg(long)]
        no_keychain: bool,
        /// Use the global environments instead of a collection's.
        #[arg(long, conflicts_with = "collection")]
        global: bool,
    },
    /// List stored secrets the environment's file no longer marks secret.
    ///
    /// `--all` looks across every environment and also lists stored secrets whose environment
    /// has no file, as after a deletion or a rename outside the app. `--old-roots` lists the
    /// collection roots that are gone but still hold stored secrets.
    Orphans {
        /// The environment's name.
        #[arg(required_unless_present_any = ["all", "old_roots"], conflicts_with = "all")]
        name: Option<String>,
        /// List the roots that no longer exist but still hold stored secrets, each with the
        /// command that shows them; works without a collection.
        #[arg(
            long,
            conflicts_with_all = ["name", "all", "no_file", "old_root", "global"]
        )]
        old_roots: bool,
        /// List every environment's, marking those with no file.
        #[arg(long)]
        all: bool,
        /// Take NAME as stored, for an environment that has no file.
        #[arg(long)]
        no_file: bool,
        /// A collection root that no longer exists; its stored names are taken as they are.
        ///
        /// Give the path exactly as it was, resolved, since a path that is gone cannot be
        /// canonicalised. Refused while anything exists there, and with `--collection`.
        #[arg(long, value_name = "PATH", conflicts_with = "global")]
        old_root: Option<PathBuf>,
        /// Print the names as JSON.
        #[arg(long)]
        json: bool,
        /// Use the global environments instead of a collection's.
        #[arg(long, conflicts_with = "collection")]
        global: bool,
    },
    /// List the stored secrets a pulled rename left under an old name, and move them.
    ///
    /// Compares REV with HEAD. Without `--since` it starts at ORIG_HEAD, which a pull sets but
    /// a merge, rebase or reset also moves, so that is a best guess: pass `--since` with the
    /// first id `apinata git pull` printed to be sure. Each rename is ready, ambiguous (more
    /// than one new name, or a guess) or taken (a different value is stored under the new
    /// name, and is never overwritten). Values are never printed.
    Renames {
        /// The commit before the pull.
        #[arg(long, value_name = "REV")]
        since: Option<String>,
        /// Move every ready rename; ambiguous and taken ones are listed as skipped.
        #[arg(long = "move")]
        move_ready: bool,
        /// Move one rename to the new name chosen; repeat for more.
        #[arg(
            long,
            value_name = "FROM_ENV/FROM_VAR=TO_ENV/TO_VAR",
            value_parser = renames_cmd::parse_pick
        )]
        pick: Vec<renames_cmd::Pick>,
    },
    /// Delete stored secrets the environment's file no longer marks secret.
    ///
    /// This cannot be undone, and another git branch may still use them. Asks first.
    Forget {
        /// The environment's name.
        name: String,
        /// The variables whose stored values to delete.
        #[arg(required_unless_present = "all", conflicts_with = "all")]
        variables: Vec<String>,
        /// Delete every stored secret the file no longer marks secret.
        #[arg(long)]
        all: bool,
        /// Take NAME as stored, for an environment that has no file.
        #[arg(long)]
        no_file: bool,
        /// A collection root that no longer exists; its stored names are taken as they are.
        ///
        /// Give the path exactly as it was, resolved, since a path that is gone cannot be
        /// canonicalised. Refused while anything exists there, and with `--collection`.
        #[arg(long, value_name = "PATH", conflicts_with = "global")]
        old_root: Option<PathBuf>,
        /// Use the global environments instead of a collection's.
        #[arg(long, conflicts_with = "collection")]
        global: bool,
        /// Do not ask first.
        #[arg(long)]
        yes: bool,
    },
}

#[derive(clap::Args)]
pub struct ItemArgs {
    #[command(subcommand)]
    pub action: ItemAction,
    /// The collection directory or a directory inside it; defaults to the working directory.
    #[arg(long, global = true)]
    pub collection: Option<PathBuf>,
    /// Print the result as text or as JSON.
    #[arg(long, value_enum, global = true, default_value_t = Format::Text)]
    pub format: Format,
}

/// The item actions. Paths are relative to the collection root, such as `users/get.yml` or
/// `users`; a folder of `""` or `.` is the root.
#[derive(Subcommand)]
pub enum ItemAction {
    /// Create a request from the collection's presets; the file name follows the name.
    New {
        /// The request's display name.
        name: String,
        /// The folder to create it in; defaults to the root.
        #[arg(long = "in", value_name = "FOLDER")]
        parent: Option<String>,
        /// The request's kind; defaults to the collection's preset, else http.
        #[arg(long, value_enum)]
        kind: Option<ItemKindArg>,
        /// The HTTP method; GET for http and POST for graphql when absent.
        #[arg(long)]
        method: Option<String>,
        /// The URL; its query becomes params. Defaults to the collection's preset URL.
        #[arg(long)]
        url: Option<String>,
    },
    /// Create a folder; the directory name follows the name.
    Mkdir {
        /// The folder's display name.
        name: String,
        /// The folder to create it in; defaults to the root.
        #[arg(long = "in", value_name = "FOLDER")]
        parent: Option<String>,
    },
    /// Copy an item, or a folder with everything in it, beside itself under a new name.
    Cp {
        /// The item or folder to copy.
        path: String,
        /// The copy's display name.
        name: String,
    },
    /// Rename a request or folder, with its file or directory.
    Rename {
        /// The request or folder to rename.
        path: String,
        /// The new display name.
        name: String,
    },
    /// Move a request or folder into a folder or beside a sibling, renumbering both places.
    #[command(group(clap::ArgGroup::new("target").required(true).args(["into", "before", "after"])))]
    Mv {
        /// The request or folder to move.
        path: String,
        /// The folder to move it into; `.` or `""` for the root.
        #[arg(long, value_name = "FOLDER")]
        into: Option<String>,
        /// The sibling to place it above.
        #[arg(long, value_name = "SIBLING")]
        before: Option<String>,
        /// The sibling to place it below.
        #[arg(long, value_name = "SIBLING")]
        after: Option<String>,
    },
    /// Move a request or folder (with everything in it) to the trash and renumber its siblings.
    Rm {
        /// The request or folder to remove.
        path: String,
    },
    /// Put back the newest item `rm` (or the MCP `delete_item` tool) moved to the trash from
    /// this collection, in its place among its siblings, which end up numbered 1..n. Refused
    /// when something is at its path.
    Restore {
        /// Put back every request the newest `import --update --prune` removed, newest first,
        /// past any single delete recorded among them. A clash refuses the whole prune, changing
        /// nothing.
        #[arg(long)]
        pruned: bool,
        /// With --pruned: the prune to put back, by the id a refusal lists, wherever it is in
        /// the record.
        #[arg(long, value_name = "ID", requires = "pruned")]
        batch: Option<String>,
    },
    /// Rename a request's saved example, found by its name. Refused when another example
    /// has the new name, or more than one has the old.
    RenameExample {
        /// The request.
        path: String,
        /// The example's current name.
        example: String,
        /// The new name.
        name: String,
    },
    /// Remove a request's saved example, found by its name, so `apinata mock` no longer
    /// serves it. Refused when more than one example has that name.
    RmExample {
        /// The request.
        path: String,
        /// The example's name.
        example: String,
    },
    /// Remove the username and password from the URLs saved examples recorded. The requests'
    /// own URLs are left as they are. Lists what would change unless --write is given.
    ScrubUserinfo {
        /// Save the scrubbed examples.
        #[arg(long)]
        write: bool,
    },
    /// Change the headers, variables, auth or docs a folder (or the collection, with `.`)
    /// gives every request below it.
    ///
    /// Folder and collection values are written into the file as given. Keep a secret in an
    /// environment instead (`apinata env set --secret`, stored in the keychain) and refer to it
    /// as `{{name}}`.
    Folder(Box<FolderArgs>),
    /// Change a request's name, method, URL, params, headers, body, auth, variables,
    /// assertions, settings, docs, tags or position, as MCP's `update_request` does.
    ///
    /// Values are written into the request file as given, `{{variables}}` included. Keep a
    /// secret in an environment instead (`apinata env set --secret`, stored in the keychain)
    /// and refer to it as `{{name}}`.
    Request(Box<RequestArgs>),
}

// `item folder`'s flags; the variant's doc comment is the command's help.
#[derive(clap::Args)]
pub struct FolderArgs {
    /// The folder; `.` or `""` for the collection itself.
    pub path: String,
    /// Set a header: the first one named NAME gets the value and is enabled, else it is
    /// added. The value lands in the git-tracked folder.yml (or opencollection.yml); put a
    /// secret in `apinata env set --secret` and use `{{name}}`.
    #[arg(long = "header", value_name = "NAME=VALUE")]
    pub headers: Vec<String>,
    /// Remove every header named NAME.
    #[arg(long = "unset-header", value_name = "NAME")]
    pub unset_headers: Vec<String>,
    /// Enable every header named NAME.
    #[arg(long = "enable-header", value_name = "NAME")]
    pub enable_headers: Vec<String>,
    /// Disable every header named NAME, applied after --header.
    #[arg(long = "disable-header", value_name = "NAME")]
    pub disable_headers: Vec<String>,
    /// Set a variable as --header sets a header; a typed variable keeps its type. The value
    /// lands in the git-tracked file too; a secret belongs in `apinata env set --secret`.
    #[arg(long = "var", value_name = "NAME=VALUE")]
    pub vars: Vec<String>,
    /// Remove every variable named NAME.
    #[arg(long = "unset-var", value_name = "NAME")]
    pub unset_vars: Vec<String>,
    /// Enable every variable named NAME.
    #[arg(long = "enable-var", value_name = "NAME")]
    pub enable_vars: Vec<String>,
    /// Disable every variable named NAME, applied after --var.
    #[arg(long = "disable-var", value_name = "NAME")]
    pub disable_vars: Vec<String>,
    #[command(flatten)]
    pub auth: AuthArgs,
    /// Set the Markdown docs; blank text removes them.
    #[arg(long, conflicts_with = "docs_file")]
    pub docs: Option<String>,
    /// Set the docs from a file, `-` for standard input.
    #[arg(long, value_name = "FILE")]
    pub docs_file: Option<PathBuf>,
}

/// The auth flags `item folder` and `item request` share; at most one of them sets the auth.
#[derive(clap::Args)]
#[command(group(clap::ArgGroup::new("auth_mode").args(["auth", "bearer", "basic", "digest", "api_key", "auth_json", "auth_json_file"])))]
pub struct AuthArgs {
    /// Set the auth to none, or to inherit the parent folder's or collection's.
    #[arg(long, value_enum, value_name = "MODE")]
    pub auth: Option<FolderAuthArg>,
    /// Use a bearer token. Auth values land in the git-tracked file; pass `{{name}}` for
    /// a secret kept with `apinata env set --secret`.
    #[arg(long, value_name = "TOKEN")]
    pub bearer: Option<String>,
    /// Use basic auth; the password follows the first `:`.
    #[arg(long, value_name = "USER:PASS")]
    pub basic: Option<String>,
    /// Use digest auth; the password follows the first `:`.
    #[arg(long, value_name = "USER:PASS")]
    pub digest: Option<String>,
    /// Use an API key named NAME.
    #[arg(long, value_name = "NAME=VALUE")]
    pub api_key: Option<String>,
    /// Where the API key is sent; a header when absent.
    #[arg(long, value_enum, value_name = "WHERE", requires = "api_key")]
    pub api_key_in: Option<ApiKeyInArg>,
    /// Set any auth mode, OAuth 2.0 included, from JSON in the shape MCP's `read_folder`
    /// and `read_request` show: `{"type": "oauth2", "flow": ..., ...}`.
    #[arg(long, value_name = "JSON")]
    pub auth_json: Option<String>,
    /// Set the auth from a JSON file as --auth-json does, `-` for standard input.
    #[arg(long, value_name = "FILE")]
    pub auth_json_file: Option<PathBuf>,
}

// `item request`'s flags; the variant's doc comment is the command's help. List flags follow
// `item folder`: unsets first, then sets, then the enable and disable toggles.
#[derive(clap::Args)]
pub struct RequestArgs {
    /// The request, such as `users/get.yml`.
    pub path: String,
    /// Set the display name in `info.name`; the file keeps its name (`item rename` renames both).
    #[arg(long)]
    pub name: Option<String>,
    /// Set the HTTP method, such as GET.
    #[arg(long)]
    pub method: Option<String>,
    /// Set the URL; the params are derived from it again, as the app does.
    #[arg(long)]
    pub url: Option<String>,
    /// Set a query param as --header sets a header; the URL's query follows the params.
    #[arg(long = "query", value_name = "NAME=VALUE")]
    pub query: Vec<String>,
    /// Remove every query param named NAME.
    #[arg(long = "unset-query", value_name = "NAME")]
    pub unset_query: Vec<String>,
    /// Enable every query param named NAME.
    #[arg(long = "enable-query", value_name = "NAME")]
    pub enable_query: Vec<String>,
    /// Disable every query param named NAME, applied after --query.
    #[arg(long = "disable-query", value_name = "NAME")]
    pub disable_query: Vec<String>,
    /// Set the value of the path param NAME, which the URL names as `:NAME`.
    #[arg(long = "path-param", value_name = "NAME=VALUE")]
    pub path_params: Vec<String>,
    /// Set a header: the first one named NAME gets the value and is enabled, else it is
    /// added. The value lands in the git-tracked request file; put a secret in
    /// `apinata env set --secret` and use `{{name}}`.
    #[arg(long = "header", value_name = "NAME=VALUE")]
    pub headers: Vec<String>,
    /// Remove every header named NAME.
    #[arg(long = "unset-header", value_name = "NAME")]
    pub unset_headers: Vec<String>,
    /// Enable every header named NAME.
    #[arg(long = "enable-header", value_name = "NAME")]
    pub enable_headers: Vec<String>,
    /// Disable every header named NAME, applied after --header.
    #[arg(long = "disable-header", value_name = "NAME")]
    pub disable_headers: Vec<String>,
    /// Set a request variable as --header sets a header; a typed variable keeps its type.
    #[arg(long = "var", value_name = "NAME=VALUE")]
    pub vars: Vec<String>,
    /// Remove every variable named NAME.
    #[arg(long = "unset-var", value_name = "NAME")]
    pub unset_vars: Vec<String>,
    /// Enable every variable named NAME.
    #[arg(long = "enable-var", value_name = "NAME")]
    pub enable_vars: Vec<String>,
    /// Disable every variable named NAME, applied after --var.
    #[arg(long = "disable-var", value_name = "NAME")]
    pub disable_vars: Vec<String>,
    /// Switch the body mode; a text mode keeps the current text, a list mode its entries.
    #[arg(long, value_enum, value_name = "MODE")]
    pub body_mode: Option<BodyModeArg>,
    /// Set the text of a json, xml, text or sparql body, or a graphql request's query.
    #[arg(long, conflicts_with = "body_file")]
    pub body: Option<String>,
    /// Set the body text from a file as --body does, `-` for standard input.
    #[arg(long, value_name = "FILE")]
    pub body_file: Option<PathBuf>,
    /// Set a graphql request's variables, as JSON text.
    #[arg(long, value_name = "JSON")]
    pub graphql_variables: Option<String>,
    /// Set a form-urlencoded or multipart text field as --header sets a header.
    #[arg(long = "form", value_name = "NAME=VALUE")]
    pub form: Vec<String>,
    /// Set a multipart field to upload files; repeat a NAME to send several.
    #[arg(long = "form-file", value_name = "NAME=PATH")]
    pub form_files: Vec<String>,
    /// Set a multipart field's content type.
    #[arg(long = "form-type", value_name = "NAME=TYPE")]
    pub form_types: Vec<String>,
    /// Remove every form field named NAME.
    #[arg(long = "unset-form", value_name = "NAME")]
    pub unset_form: Vec<String>,
    /// Enable every form field named NAME.
    #[arg(long = "enable-form", value_name = "NAME")]
    pub enable_form: Vec<String>,
    /// Disable every form field named NAME, applied after --form.
    #[arg(long = "disable-form", value_name = "NAME")]
    pub disable_form: Vec<String>,
    /// Send this file as a file body, adding it to the list when absent.
    #[arg(long, value_name = "PATH")]
    pub select_file: Option<String>,
    /// Set a file body entry's content type, adding the entry when absent.
    #[arg(long = "file-type", value_name = "PATH=TYPE")]
    pub file_types: Vec<String>,
    /// Remove a file body entry.
    #[arg(long = "unset-file", value_name = "PATH")]
    pub unset_files: Vec<String>,
    #[command(flatten)]
    pub auth: AuthArgs,
    /// Set an assertion on EXPR, such as `res.status=eq 200`; the operator comes first, then
    /// its value, if any.
    #[arg(long = "assert", value_name = "EXPR=OP [VALUE]")]
    pub asserts: Vec<String>,
    /// Remove every assertion on EXPR.
    #[arg(long = "unset-assert", value_name = "EXPR")]
    pub unset_asserts: Vec<String>,
    /// Enable every assertion on EXPR.
    #[arg(long = "enable-assert", value_name = "EXPR")]
    pub enable_asserts: Vec<String>,
    /// Disable every assertion on EXPR, applied after --assert.
    #[arg(long = "disable-assert", value_name = "EXPR")]
    pub disable_asserts: Vec<String>,
    /// Set the timeout: milliseconds, `unlimited` or `inherit`.
    #[arg(long, value_name = "MS")]
    pub timeout: Option<String>,
    /// Whether the URL is percent-encoded before sending.
    #[arg(long, value_name = "BOOL", action = clap::ArgAction::Set)]
    pub encode_url: Option<bool>,
    /// Whether redirects are followed.
    #[arg(long, value_name = "BOOL", action = clap::ArgAction::Set)]
    pub follow_redirects: Option<bool>,
    /// How many redirects are followed.
    #[arg(long, value_name = "N")]
    pub max_redirects: Option<u32>,
    /// Whether `Authorization` is kept across a redirect.
    #[arg(long, value_name = "BOOL", action = clap::ArgAction::Set)]
    pub forward_auth: Option<bool>,
    /// Set the Markdown docs; blank text removes them.
    #[arg(long, conflicts_with = "docs_file")]
    pub docs: Option<String>,
    /// Set the docs from a file, `-` for standard input.
    #[arg(long, value_name = "FILE")]
    pub docs_file: Option<PathBuf>,
    /// Add a tag.
    #[arg(long = "tag", value_name = "TAG")]
    pub tags: Vec<String>,
    /// Remove a tag.
    #[arg(long = "unset-tag", value_name = "TAG")]
    pub unset_tags: Vec<String>,
    /// Set the position among the folder's items, without renumbering the others.
    #[arg(long, value_name = "N")]
    pub seq: Option<u64>,
    /// Settle a URL and params query mismatch, after every other edit: `url` keeps the URL's
    /// query, `params` rebuilds it from the enabled query params.
    #[arg(long, value_enum, value_name = "SIDE")]
    pub sync_query: Option<SyncQueryArg>,
}

/// The body modes `item request --body-mode` switches to.
#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum BodyModeArg {
    None,
    Json,
    Xml,
    Text,
    Sparql,
    FormUrlencoded,
    Multipart,
    File,
}

/// Which side `item request --sync-query` keeps.
#[derive(Clone, Copy, ValueEnum)]
pub enum SyncQueryArg {
    Url,
    Params,
}

/// The auth modes `item folder --auth` sets without credentials.
#[derive(Clone, Copy, ValueEnum)]
pub enum FolderAuthArg {
    None,
    Inherit,
}

/// Where `item folder --api-key` sends the key.
#[derive(Clone, Copy, ValueEnum)]
pub enum ApiKeyInArg {
    Header,
    Query,
}

/// The kind of request `item new` makes.
#[derive(Clone, Copy, ValueEnum)]
pub enum ItemKindArg {
    Http,
    Graphql,
}

#[derive(clap::Args)]
#[command(override_usage = "apinata replace [OPTIONS] [COLLECTION] <PATTERN> <REPLACEMENT>")]
pub struct ReplaceArgs {
    /// Optionally the collection directory or a directory inside it, then the text to find
    /// (case-insensitively unless --case is given; secret variable values are never matched)
    /// and the text to put in its place (with --regex, `$1`, `${1}`, `$&` and `$$` expand).
    #[arg(value_name = "COLLECTION")]
    pub first: String,
    /// The pattern with a leading collection, the replacement without one.
    #[arg(value_name = "PATTERN")]
    pub second: String,
    /// The replacement when a collection was given first.
    #[arg(value_name = "REPLACEMENT")]
    pub third: Option<String>,
    /// The collection directory or a directory inside it; defaults to the working directory.
    /// The same as the leading COLLECTION.
    #[arg(long)]
    pub collection: Option<PathBuf>,
    /// Treat the pattern as an ECMAScript regular expression.
    #[arg(long)]
    pub regex: bool,
    /// Match letter case exactly.
    #[arg(long)]
    pub case: bool,
    /// List the hits and write nothing.
    #[arg(long)]
    pub dry_run: bool,
    /// Print the hits (with --dry-run) or the report as JSON.
    #[arg(long)]
    pub json: bool,
}

#[derive(clap::Args)]
#[command(override_usage = "apinata search [OPTIONS] [COLLECTION] <QUERY>")]
pub struct SearchArgs {
    /// Optionally the collection directory or a directory inside it, then the text to find,
    /// case-insensitively (secret variable values are never searched).
    #[arg(num_args = 1..=2, value_names = ["COLLECTION", "QUERY"], required = true)]
    pub words: Vec<String>,
    /// The collection directory or a directory inside it; defaults to the working directory.
    /// The same as the leading COLLECTION.
    #[arg(long)]
    pub collection: Option<PathBuf>,
    /// Print the hits as JSON.
    #[arg(long)]
    pub json: bool,
    /// Show at most N hits (1 to 500) and report the total, so a search can read past the cap.
    #[arg(long, value_name = "N")]
    pub limit: Option<usize>,
    /// Skip the first N hits, to reach the next page.
    #[arg(long, value_name = "N")]
    pub offset: Option<usize>,
}

#[derive(clap::Args)]
pub struct CheckArgs {
    /// The collection directory or a directory inside it; defaults to the working directory.
    #[arg(value_name = "COLLECTION")]
    pub path: Option<PathBuf>,
    /// The same as the positional COLLECTION.
    #[arg(long)]
    pub collection: Option<PathBuf>,
    /// Check only this environment; by default every environment is checked.
    #[arg(long, value_name = "NAME")]
    pub env: Option<String>,
    /// Define a variable for the check, like `run --env-var` (`KEY=VALUE` or `KEY` from the environment).
    #[arg(long = "env-var", value_name = "KEY[=VALUE]", value_parser = parse_env_var)]
    pub env_var: Vec<EnvVar>,
    /// Define a global environment variable for the check.
    #[arg(long = "global-env-var", value_name = "KEY[=VALUE]", value_parser = parse_env_var)]
    pub global_env_var: Vec<EnvVar>,
    /// Do not read secret values from the platform keychain; a secret without --env-var then warns.
    #[arg(long)]
    pub no_keychain: bool,
    /// Print the report as JSON.
    #[arg(long)]
    pub json: bool,
}

#[derive(clap::Args)]
pub struct GitArgs {
    #[command(subcommand)]
    pub action: GitAction,
}

#[derive(Subcommand)]
pub enum GitAction {
    /// List the changed files of the collection, then the branch.
    Status {
        /// The collection directory or a directory inside it; defaults to the working directory.
        #[arg(value_name = "COLLECTION")]
        path: Option<PathBuf>,
        /// The same as the positional COLLECTION.
        #[arg(long)]
        collection: Option<PathBuf>,
        /// Print the state as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show the changed sections and a unified diff of one file against the last commit.
    Diff {
        /// The request file, relative to the working directory.
        file: PathBuf,
        /// Print the diff as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Clone a repository into a new folder, showing progress; Ctrl+C cancels and cleans up.
    Clone {
        /// The repository URL (https, http, ssh, file, scp form or a local path).
        url: String,
        /// The folder to create; defaults to the repository name in the working directory. The folder
        /// must not exist yet.
        dir: Option<PathBuf>,
    },
    /// Make a collection outside any repository a new git repository, with `.env` ignored.
    Init {
        /// The collection directory or a directory inside it; defaults to the working directory.
        #[arg(value_name = "COLLECTION")]
        path: Option<PathBuf>,
        /// The same as the positional COLLECTION.
        #[arg(long)]
        collection: Option<PathBuf>,
    },
    /// List the remote branches of the collection's repository.
    Branches {
        /// The collection directory or a directory inside it; defaults to the working directory.
        #[arg(value_name = "COLLECTION")]
        path: Option<PathBuf>,
        /// The same as the positional COLLECTION.
        #[arg(long)]
        collection: Option<PathBuf>,
        /// Fetch every remote first, so branches pushed since the last fetch show up.
        #[arg(long)]
        fetch: bool,
        /// Print the branches as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Check out a remote branch, as `<remote>/<name>` or a unique `<name>`.
    Switch {
        /// The branch to switch to.
        branch: String,
        /// The collection directory or a directory inside it; defaults to the working directory.
        #[arg(long)]
        collection: Option<PathBuf>,
    },
    /// Delete a local branch; one with commits on no other branch needs --force.
    DeleteBranch {
        /// The local branch to delete.
        name: String,
        /// Delete it even though its commits are on no other branch.
        #[arg(long)]
        force: bool,
        /// The collection directory or a directory inside it; defaults to the working directory.
        #[arg(long)]
        collection: Option<PathBuf>,
    },
    /// Fetch the upstream, then fast-forward the current branch; never merges or rebases.
    Pull {
        /// The collection directory or a directory inside it; defaults to the working directory.
        #[arg(long)]
        collection: Option<PathBuf>,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Push the current branch to its upstream; never forces.
    Push {
        /// The collection directory or a directory inside it; defaults to the working directory.
        #[arg(long)]
        collection: Option<PathBuf>,
        /// Publish the branch under its own name on REMOTE and track it.
        #[arg(long, value_name = "REMOTE")]
        set_upstream: Option<String>,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Commit collection changes locally, running the repository's hooks; nothing is pushed.
    Commit {
        /// The commit message; its first line is the subject.
        #[arg(short, long)]
        message: String,
        /// Stage the whole collection first.
        #[arg(long, conflicts_with = "paths")]
        all: bool,
        /// Files or folders to stage first, relative to the working directory. With neither these
        /// nor --all, what is already staged is committed.
        #[arg(value_name = "PATH")]
        paths: Vec<PathBuf>,
        /// The collection directory or a directory inside it; defaults to the working directory.
        #[arg(long)]
        collection: Option<PathBuf>,
        /// Print the new commit as JSON.
        #[arg(long)]
        json: bool,
    },
}

#[derive(clap::Args)]
pub struct GenArgs {
    /// The request file.
    pub path: PathBuf,
    /// What to write: curl, httpie, wget, raw-http, python-requests, python-http-client,
    /// js-fetch, node-axios, node-http, go, powershell, php-curl, ruby-net-http, rust-reqwest,
    /// java-httpclient, kotlin-okhttp, csharp-httpclient or swift-urlsession.
    #[arg(long)]
    pub target: apinata_core::Target,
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
}

#[derive(clap::Args)]
pub struct SelfUpdateArgs {
    /// Only report whether an update is available.
    #[arg(long)]
    pub check: bool,
    /// Install without asking.
    #[arg(long, conflicts_with = "check")]
    pub yes: bool,
    /// Print the `--check` result as text or as JSON.
    #[arg(long, value_enum, default_value_t = Format::Text, requires = "check")]
    pub format: Format,
}

#[derive(clap::Args)]
pub struct TrustArgs {
    #[command(subcommand)]
    pub action: TrustAction,
    /// The collection directory or a directory inside it; defaults to the working directory.
    #[arg(long, global = true)]
    pub collection: Option<PathBuf>,
    /// The trust file to edit instead of the per-user one; a test seam.
    #[arg(long, global = true, hide = true)]
    pub trust_file: Option<PathBuf>,
    /// The script trust file to edit instead of the per-user one; a test seam.
    #[arg(long, global = true, hide = true)]
    pub script_trust_file: Option<PathBuf>,
}

#[derive(Subcommand)]
pub enum TrustAction {
    /// Trust a host for the collection, taking it off the denied list.
    Add { host: String },
    /// Deny a host for the collection, taking it off the trusted list.
    Deny { host: String },
    /// Take a host off both of the collection's lists.
    Remove { host: String },
    /// Print the collection's trusted hosts, then its denied hosts.
    List,
    /// Print the collection's unapproved scripts and approve them after confirmation.
    Scripts {
        /// Approve without asking.
        #[arg(long)]
        yes: bool,
    },
}

#[derive(clap::Args)]
pub struct NetworkCmdArgs {
    #[command(subcommand)]
    pub action: NetworkAction,
}

#[derive(Subcommand)]
pub enum NetworkAction {
    /// Send chosen host names to chosen addresses instead of their DNS answer.
    Hosts(HostsArgs),
    /// Show or set the collection's proxy.
    Proxy(ProxyArgs),
    /// List, set and remove the client certificates offered to matching hosts.
    Cert(CertArgs),
    /// Move a literal proxy password and certificate passphrases from the collection file
    /// into `.env`, leaving `{{process.env.NAME}}` references behind.
    MoveSecrets {
        /// The collection directory or a directory inside it; defaults to the working directory.
        #[arg(long)]
        collection: Option<PathBuf>,
    },
}

#[derive(clap::Args)]
pub struct ProxyArgs {
    #[command(subcommand)]
    pub action: ProxyAction,
    /// The collection directory or a directory inside it; defaults to the working directory.
    #[arg(long, global = true)]
    pub collection: Option<PathBuf>,
}

#[derive(Subcommand)]
pub enum ProxyAction {
    /// Print the proxy mode and a custom proxy's fields; a literal password is never shown.
    Show,
    /// Use a custom proxy. Flags left out keep the values the file already holds.
    ///
    /// A password is never a plain flag value: `--password` takes only a `{{variable}}`
    /// reference, and `--password-stdin` reads one line from stdin (or a hidden prompt) and
    /// stores it in `.env`.
    Set {
        /// `http`, `https`, `socks4` or `socks5`.
        #[arg(long)]
        protocol: Option<String>,
        /// The proxy host.
        #[arg(long)]
        host: Option<String>,
        /// The proxy port, 1 to 65535; empty for the protocol default.
        #[arg(long)]
        port: Option<String>,
        /// Comma separated hosts that skip the proxy.
        #[arg(long)]
        bypass: Option<String>,
        /// The proxy user name.
        #[arg(long)]
        username: Option<String>,
        /// The password as a `{{variable}}` reference.
        #[arg(long, conflicts_with = "password_stdin")]
        password: Option<String>,
        /// Read the password from stdin or a hidden prompt and store it in `.env`.
        #[arg(long)]
        password_stdin: bool,
        /// Remove the user name and password.
        #[arg(long, conflicts_with_all = ["username", "password", "password_stdin"])]
        no_auth: bool,
    },
    /// Connect directly, keeping the custom fields in the file.
    Off,
    /// Use the global proxy setting again, the default.
    Clear,
}

#[derive(clap::Args)]
pub struct CertArgs {
    #[command(subcommand)]
    pub action: CertAction,
    /// The collection directory or a directory inside it; defaults to the working directory.
    #[arg(long, global = true)]
    pub collection: Option<PathBuf>,
}

#[derive(Subcommand)]
pub enum CertAction {
    /// Print each certificate as `domain -> kind files`; a literal passphrase is never shown.
    List,
    /// Offer a certificate to hosts matching a domain (`*` wildcards allowed), replacing that
    /// domain's entry. Give `--cert` and `--key`, or `--pfx`.
    ///
    /// A path inside the collection is stored relative to it, and a relative path is read
    /// from the collection. A passphrase is never a plain flag value: `--passphrase` takes
    /// only a `{{variable}}` reference, and `--passphrase-stdin` stores the value in `.env`.
    Set {
        domain: String,
        /// The PEM certificate file.
        #[arg(long)]
        cert: Option<String>,
        /// The PEM private key file.
        #[arg(long)]
        key: Option<String>,
        /// The PKCS#12 bundle.
        #[arg(long)]
        pfx: Option<String>,
        /// The passphrase as a `{{variable}}` reference.
        #[arg(long, conflicts_with = "passphrase_stdin")]
        passphrase: Option<String>,
        /// Read the passphrase from stdin or a hidden prompt and store it in `.env`.
        #[arg(long)]
        passphrase_stdin: bool,
        /// Keep the entry in the file but do not use it.
        #[arg(long)]
        disabled: bool,
    },
    /// Remove a domain's certificates.
    Remove { domain: String },
}

#[derive(clap::Args)]
pub struct HostsArgs {
    #[command(subcommand)]
    pub action: HostsAction,
    /// The collection directory or a directory inside it; defaults to the working directory.
    #[arg(long, global = true)]
    pub collection: Option<PathBuf>,
}

#[derive(Subcommand)]
pub enum HostsAction {
    /// Print each host override as `host -> address`.
    List,
    /// Map a host name to one or more comma separated addresses (`ip`, `ip:port`, `[v6]:port`),
    /// replacing the host's row. A port counts only for a URL that names none.
    Set {
        host: String,
        address: String,
        /// Keep the row in the file but do not use it.
        #[arg(long)]
        disabled: bool,
    },
    /// Remove a host's row.
    Remove { host: String },
}

#[derive(clap::Args)]
pub struct McpArgs {
    /// The collection directory or a directory inside it; defaults to the working directory.
    #[arg(value_name = "COLLECTION")]
    pub path: Option<PathBuf>,
    /// The same as the positional COLLECTION.
    #[arg(long)]
    pub collection: Option<PathBuf>,
    /// The default environment, by file name without `.yml`; by default the collection's preset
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
    /// The global environment to use, by file name without `.yml`.
    #[arg(long, value_name = "NAME")]
    pub global_env: Option<String>,
    /// Set or override a global environment variable; repeatable. `KEY=VALUE`, or `KEY` to read the
    /// value from the process environment (empty if set but empty; kept secret).
    #[arg(long = "global-env-var", value_name = "KEY[=VALUE]", value_parser = parse_env_var)]
    pub global_env_var: Vec<EnvVar>,
    /// A workspace folder (holding workspace.yml) whose environments `--global-env` can also
    /// name: `<name> (workspace)` picks the workspace one, a plain name the profile's first.
    /// Ignored without `--global-env`.
    #[arg(long, value_name = "DIR")]
    pub workspace: Option<PathBuf>,
    /// Accept invalid TLS certificates for every request, over its own certificate setting.
    #[arg(long)]
    pub insecure: bool,
    #[command(flatten)]
    pub network: NetworkArgs,
}

#[derive(clap::Args)]
pub struct MockArgs {
    /// The collection directory or a directory inside it.
    #[arg(value_name = "PATH")]
    pub path: Option<PathBuf>,
    /// The same as the positional PATH.
    #[arg(long)]
    pub collection: Option<PathBuf>,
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
    /// The global environment to use, by file name without `.yml`.
    #[arg(long, value_name = "NAME")]
    pub global_env: Option<String>,
    /// Set or override a global environment variable; repeatable. `KEY=VALUE`, or `KEY` to read the
    /// value from the process environment (empty if set but empty; kept secret).
    #[arg(long = "global-env-var", value_name = "KEY[=VALUE]", value_parser = parse_env_var)]
    pub global_env_var: Vec<EnvVar>,
    /// A workspace folder (holding workspace.yml) whose environments `--global-env` can also
    /// name: `<name> (workspace)` picks the workspace one, a plain name the profile's first.
    /// Ignored without `--global-env`.
    #[arg(long, value_name = "DIR")]
    pub workspace: Option<PathBuf>,
    /// The port to listen on; 0 picks a free one.
    #[arg(long, default_value_t = 4010)]
    pub port: u16,
    /// The address to listen on.
    #[arg(long, default_value = "127.0.0.1", value_parser = clap::value_parser!(std::net::IpAddr))]
    pub bind: std::net::IpAddr,
    /// Allow --bind to name an address that is not loopback, exposing the examples to the network.
    #[arg(long)]
    pub allow_non_loopback: bool,
    /// Wait this many milliseconds before every reply.
    #[arg(long, default_value_t = 0, value_name = "MS")]
    pub delay: u64,
    /// Run every request under this fault scenario from the collection's `mockScenarios`;
    /// a request's `x-mock-scenario` header picks another.
    #[arg(long, value_name = "NAME")]
    pub scenario: Option<String>,
    /// Seed the scenarios' random draws, so a run repeats the same faults and latencies.
    #[arg(long, value_name = "N")]
    pub seed: Option<u64>,
    /// Keep at most this many connections open at once; one more is closed unanswered.
    #[arg(
        long,
        value_name = "N",
        default_value_t = apinata_core::mock::DEFAULT_MAX_CONNECTIONS,
        value_parser = clap::builder::RangedU64ValueParser::<usize>::new().range(1..)
    )]
    pub max_connections: usize,
}

#[derive(clap::Args)]
pub struct NetworkArgs {
    /// Trust the CA certificates in this PEM file, in addition to the system's.
    #[arg(long, value_name = "FILE")]
    pub cacert: Option<PathBuf>,
    /// With --cacert, trust only its certificates.
    #[arg(long, requires = "cacert")]
    pub ignore_truststore: bool,
    /// Add client certificates from this JSON file (`{"enabled": true, "certs": [...]}`).
    #[arg(long, value_name = "FILE")]
    pub client_cert_config: Option<PathBuf>,
    /// Ignore every proxy: the collection's and the system's.
    #[arg(long)]
    pub noproxy: bool,
    /// Route requests that inherit the global proxy through this proxy auto-config file (URL or path).
    #[arg(long, value_name = "URL|PATH", value_parser = network::parse_pac_source, conflicts_with = "noproxy")]
    pub proxy_pac: Option<PacSource>,
    /// The HTTP version for every request, over each request's own setting: 1.1 (HTTP/1.1 only, the default for a request without one), auto (HTTP/2 over HTTPS when the server offers it) or 2-prior-knowledge (HTTP/2 without negotiation, also over plain http).
    #[arg(
        long,
        value_name = "VERSION",
        value_parser = PossibleValuesParser::new(["1.1", "auto", "2-prior-knowledge"])
            .try_map(|s| s.parse::<HttpVersionPolicy>())
    )]
    pub http_version: Option<HttpVersionPolicy>,
}

/// The script flags `run` and `mcp-call` share: whether scripts run, how long a phase may take
/// and what they may load, read and write.
#[derive(clap::Args)]
pub struct ScriptArgs {
    /// Let scripts load packages from the collection's node_modules folder.
    #[arg(long)]
    pub allow_packages: bool,
    /// Let scripts read files inside the collection folder.
    #[arg(long)]
    pub allow_fs: bool,
    /// Also let scripts create, change and delete files inside DIR, relative to the collection root.
    #[arg(long, value_name = "DIR")]
    pub allow_fs_write: Option<PathBuf>,
    /// Do not run collection, folder or request scripts; their tests are reported as skipped.
    #[arg(long)]
    pub no_scripts: bool,
    /// The most whole seconds one script phase may take.
    #[arg(long, value_name = "SECS", default_value_t = 30, value_parser = clap::value_parser!(u64).range(1..=86_400))]
    pub script_timeout: u64,
}

#[derive(clap::Args)]
pub struct RunArgs {
    /// The collection directory, a folder inside it, or a request file.
    #[arg(value_name = "PATH")]
    pub path: Option<PathBuf>,
    /// The collection directory or a directory inside it; the same as PATH.
    #[arg(long)]
    pub collection: Option<PathBuf>,
    /// The environment to use, by file name without `.yml`; by default the collection's preset
    /// default environment, when it has one.
    #[arg(long)]
    pub env: Option<String>,
    /// Use no environment, even when the collection names a default one.
    #[arg(long, conflicts_with = "env")]
    pub no_env: bool,
    /// Read the environment from this file instead: an OpenCollection environment or a Postman
    /// environment export, anywhere on disk. It is not copied into the collection, and its
    /// secrets never come from the keychain; supply them with --env-var.
    #[arg(long, value_name = "PATH", conflicts_with_all = ["env", "no_env"])]
    pub env_file: Option<PathBuf>,
    /// Set or override an environment variable; repeatable. `KEY=VALUE`, or `KEY` to read the value
    /// from the process environment (empty if set but empty; kept secret).
    #[arg(long = "env-var", value_name = "KEY[=VALUE]", value_parser = parse_env_var)]
    pub env_var: Vec<EnvVar>,
    /// Do not read secret values from the platform keychain; a secret then needs --env-var.
    #[arg(long)]
    pub no_keychain: bool,
    /// The global environment to use, by file name without `.yml`.
    #[arg(long, value_name = "NAME")]
    pub global_env: Option<String>,
    /// Set or override a global environment variable; repeatable. `KEY=VALUE`, or `KEY` to read the
    /// value from the process environment (empty if set but empty; kept secret).
    #[arg(long = "global-env-var", value_name = "KEY[=VALUE]", value_parser = parse_env_var)]
    pub global_env_var: Vec<EnvVar>,
    /// A workspace folder (holding workspace.yml) whose environments `--global-env` can also
    /// name: `<name> (workspace)` picks the workspace one, a plain name the profile's first.
    /// Ignored without `--global-env`.
    #[arg(long, value_name = "DIR")]
    pub workspace: Option<PathBuf>,
    /// The report format written to stdout. The JSON summary also counts `unverified` (passed
    /// with every check skipped) and `no_tests` (passed with no check), both subsets of `passed`.
    #[arg(long, value_enum, default_value_t = Format::Text)]
    pub format: Format,
    /// Also write the JSON report to this file. `-` writes it to stdout instead and moves the console report to stderr.
    #[arg(long, value_name = "PATH")]
    pub reporter_json: Option<PathBuf>,
    /// Also write a JUnit XML report to this file. `-` writes it to stdout instead and moves the console report to stderr.
    #[arg(long, value_name = "PATH")]
    pub reporter_junit: Option<PathBuf>,
    /// Also write a self-contained HTML report to this file. `-` writes it to stdout instead and moves the console report to stderr.
    #[arg(long, value_name = "PATH")]
    pub reporter_html: Option<PathBuf>,
    /// Leave every header out of the JSON report's `response` objects (-i with --format json,
    /// also in --reporter-json). The printed -i and --body output is unchanged.
    #[arg(long)]
    pub report_omit_headers: bool,
    /// Leave the header NAME, in any case, out of the JSON report's `response` objects; repeat
    /// for more. The printed -i and --body output is unchanged.
    #[arg(long, value_name = "NAME")]
    pub report_omit_header: Vec<String>,
    /// Leave the body out of the JSON report's `response` objects; `body_size` stays. The printed
    /// -i and --body output is unchanged, and assertion values or console lines can still quote it.
    #[arg(long)]
    pub report_omit_body: bool,
    /// Stop after the first failed or errored request.
    #[arg(long)]
    pub bail: bool,
    /// Accept invalid TLS certificates for every request, over its own certificate setting.
    #[arg(long)]
    pub insecure: bool,
    /// Let the collection name body, key and certificate files outside its folder; without it,
    /// such a file is refused and nothing is sent.
    #[arg(long)]
    pub allow_outside_files: bool,
    #[command(flatten)]
    pub scripts: ScriptArgs,
    /// Do not store or send cookies between requests in this run.
    #[arg(long)]
    pub disable_cookies: bool,
    /// Keep cookies between runs in this JSON file (plain text: keep it out of git). Cannot be combined with --disable-cookies.
    #[arg(long, value_name = "FILE", conflicts_with = "disable_cookies")]
    pub cookie_jar: Option<PathBuf>,
    /// Cap every request's timeout at this many whole seconds. The lower of the request's own timeout and this value wins, so a request with a shorter timeout of its own keeps it.
    #[arg(long, value_name = "SECS", value_parser = clap::value_parser!(u64).range(1..=86_400))]
    pub timeout: Option<u64>,
    /// End an event-stream after this many seconds; 0 means no limit.
    #[arg(long, value_name = "SECS", default_value_t = 30)]
    pub stream_max_time: u64,
    /// End an event-stream after about this many events; 0 means no limit.
    #[arg(long, value_name = "N", default_value_t = 10_000)]
    pub stream_max_events: u64,
    /// Cut a response body after this many bytes and say so on stderr; 0 means no limit.
    #[arg(long, value_name = "BYTES", default_value_t = 10 * 1024 * 1024)]
    pub max_body_bytes: u64,
    /// Fetch new OAuth 2.0 tokens instead of using cached ones.
    #[arg(long)]
    pub refetch_tokens: bool,
    /// Pause this many milliseconds between requests. With --users, each user's think time
    /// between requests.
    #[arg(long, value_name = "MS", default_value_t = 0)]
    pub delay: u64,
    /// Send up to N requests of each iteration at once (1 to 64). Each sees the cookies as its
    /// iteration began; results and cookie changes keep run order. Refused when a request sets
    /// post-response variables or its scripts write variables or steer the run.
    #[arg(
        long,
        value_name = "N",
        default_value_t = 1,
        value_parser = clap::value_parser!(u64).range(1..=apinata_core::MAX_PARALLEL as u64),
        conflicts_with = "delay"
    )]
    pub parallel: u64,
    /// Send a request again, up to N more times, when the send fails in transit (timeout, refused connection, reset) or the answer is 502, 503 or 504. A failed assertion, test or script never retries, and scripts, variables and assertions run once, on the last attempt. Only GET, HEAD, OPTIONS, PUT, DELETE and TRACE retry unless --retry-unsafe is given. A run-wide --timeout is not retried.
    #[arg(long, value_name = "N", default_value_t = 0)]
    pub retries: u32,
    /// Pause this many milliseconds before each retry. A Retry-After header on a 502, 503 or 504 (whole seconds or an HTTP date) lengthens the pause when it asks for more; no pause passes 60 seconds.
    #[arg(long, value_name = "MS", default_value_t = 0)]
    pub retry_delay: u64,
    /// Also retry POST and PATCH, which a repeat could apply twice.
    #[arg(long)]
    pub retry_unsafe: bool,
    /// Fail a request whose final reply status is in range, even with no assertions, so the exit code is 1 and the summary names the status. The value is error (400 and above, the default when the flag stands alone), 4xx or 5xx, written with an equals sign: --fail-on-status=4xx. A status that a retry replaced is not judged.
    #[arg(
        long,
        value_name = "RANGE",
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "error"
    )]
    pub fail_on_status: Option<StatusRule>,
    /// Check each HTTP response against the collection's OpenAPI description: status, content
    /// type, required headers and JSON body. A failed check fails its request. With a value,
    /// written with an equals sign (--contract=openapi.yaml or --contract=https://...), that
    /// file or link is the description; without one, the collection's own source is used. The
    /// run stops with exit code 3 before sending anything when the description cannot be loaded.
    #[arg(
        long,
        value_name = "PATH|URL",
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = ""
    )]
    pub contract: Option<String>,
    /// Do not check responses against the OpenAPI description, even when the collection turns
    /// the check on.
    #[arg(long, conflicts_with = "contract")]
    pub no_contract: bool,
    /// Run only requests with one of these comma-separated tags.
    #[arg(long, value_name = "TAGS")]
    pub tags: Option<String>,
    /// Skip requests with one of these comma-separated tags.
    #[arg(long, value_name = "TAGS")]
    pub exclude_tags: Option<String>,
    /// Run only requests that check something: an enabled assertion of their own, or a
    /// `test(...)` call in one of their own scripts. Folder and collection checks do not count.
    /// The others are left out of the run and their count is printed on stderr.
    #[arg(long)]
    pub tests_only: bool,
    /// Run the collection once per row of this CSV file.
    #[arg(long, value_name = "PATH", conflicts_with = "json_file_path")]
    pub csv_file_path: Option<PathBuf>,
    /// Run the collection once per object of this JSON array file.
    #[arg(long, value_name = "PATH")]
    pub json_file_path: Option<PathBuf>,
    /// Run the collection this many times; with a data file, at most this many rows. With
    /// --users, the total across all users.
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..))]
    pub iterations: Option<u32>,
    /// Load test: run N virtual users (1 to 256), each looping over the requests until
    /// --duration or --iterations is reached, or a spike, peak or --stages profile ends, and
    /// print throughput, error rate and latency percentiles.
    #[arg(
        long,
        value_name = "N",
        value_parser = clap::value_parser!(u64).range(1..=apinata_core::MAX_USERS as u64),
        conflicts_with_all = [
            "parallel", "bail", "retries", "retry_delay", "retry_unsafe", "show_response",
            "body", "filter", "output", "reporter_junit", "reporter_html",
            "report_omit_headers", "report_omit_header", "report_omit_body", "keep_secrets",
            "har", "save_example", "watch", "cookie_jar", "verbose", "contract",
        ]
    )]
    pub users: Option<u64>,
    /// Load test wall time, ramp-up included: 30s, 5m, 1h or bare seconds.
    #[arg(long, value_name = "T", value_parser = load_cmd::parse_duration, requires = "users")]
    pub duration: Option<std::time::Duration>,
    /// Load test: start the users evenly over this time instead of all at once. Under
    /// --profile peak, how long the rise to every user takes.
    #[arg(long, value_name = "T", value_parser = load_cmd::parse_duration, requires = "users")]
    pub ramp_up: Option<std::time::Duration>,
    /// Load test: how the users rise and fall. fixed starts them all at once, ramp-up over
    /// --ramp-up, spike holds a base load with a short burst of every user, and peak rises to
    /// every user, holds and falls back to the base.
    #[arg(long, value_name = "KIND", value_enum, requires = "users")]
    pub profile: Option<load_cmd::ProfileArg>,
    /// Load test: the users a spike or peak profile holds outside its burst or peak, below
    /// --users; by default a tenth of --users, at least 1, or 0 when --users is 1.
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u64).range(0..=apinata_core::MAX_USERS as u64), requires = "users")]
    pub base_users: Option<u64>,
    /// Load test: when the spike profile's burst starts; a third of --duration by default.
    #[arg(long, value_name = "T", value_parser = load_cmd::parse_duration, requires = "users")]
    pub spike_at: Option<std::time::Duration>,
    /// Load test: how long the spike profile's burst lasts; a sixth of --duration by default.
    #[arg(long, value_name = "T", value_parser = load_cmd::parse_duration, requires = "users")]
    pub spike_for: Option<std::time::Duration>,
    /// Load test: how long the peak profile holds every user; half of --duration by default.
    #[arg(long, value_name = "T", value_parser = load_cmd::parse_duration, requires = "users")]
    pub hold: Option<std::time::Duration>,
    /// Load test: how long the peak profile takes to fall back to the base; the rise by default.
    #[arg(long, value_name = "T", value_parser = load_cmd::parse_duration, requires = "users")]
    pub ramp_down: Option<std::time::Duration>,
    /// Load test: run these stages in order, each moving to N users over T (0s jumps at once),
    /// such as 0s:5,30s:5,0s:50; up to 32 stages, and the last count holds until --duration.
    #[arg(
        long,
        value_name = "T:N,...",
        value_parser = load_cmd::parse_stages,
        requires = "users",
        conflicts_with_all = [
            "profile", "ramp_up", "base_users", "spike_at", "spike_for", "hold", "ramp_down",
        ]
    )]
    pub stages: Option<load_cmd::StageList>,
    /// Load test: confirm one non-local host the run may reach; repeat for each host. Local
    /// hosts need no confirmation.
    #[arg(long, value_name = "HOST", requires = "users")]
    pub load_host: Vec<String>,
    /// Load test: exit 1 when the 95th percentile latency is above MS milliseconds.
    #[arg(long, value_name = "MS", value_parser = clap::value_parser!(u64).range(1..), requires = "users")]
    pub max_p95: Option<u64>,
    /// Load test: exit 1 when the 99th percentile latency is above MS milliseconds.
    #[arg(long, value_name = "MS", value_parser = clap::value_parser!(u64).range(1..), requires = "users")]
    pub max_p99: Option<u64>,
    /// Load test: exit 1 when the mean latency is above MS milliseconds.
    #[arg(long, value_name = "MS", value_parser = clap::value_parser!(u64).range(1..), requires = "users")]
    pub max_avg: Option<u64>,
    /// Load test: exit 1 when more than PCT percent (0 to 100) of completed requests fail or
    /// error; failed requests within it no longer fail the run on their own.
    #[arg(long, value_name = "PCT", value_parser = load_cmd::parse_percent, requires = "users")]
    pub max_error_rate: Option<f64>,
    /// Load test: exit 1 when fewer than N requests per second complete, counted over the whole
    /// run including ramp-up.
    #[arg(long, value_name = "N", value_parser = load_cmd::parse_rps, requires = "users")]
    pub min_rps: Option<f64>,
    /// Print each network exchange to stderr, with its connection details.
    #[arg(long)]
    pub verbose: bool,
    /// Print each response (status line, headers, blank line, body) to stdout and the verdicts
    /// to stderr. JSON is indented on a terminal and left raw when piped. With --format json
    /// the report gains a `response` object per request instead and stdout stays the report.
    #[arg(short = 'i', long, conflicts_with = "body")]
    pub show_response: bool,
    /// Print only each response body to stdout, verbatim, and the verdicts to stderr; several
    /// requests print their bodies one after another. Cannot be combined with --format json.
    #[arg(long)]
    pub body: bool,
    /// Narrow each printed body (--body or -i) to what a JSONPath (JSON) or XPath (XML) matches,
    /// chosen by the response's content type. A path that can match only one value prints it;
    /// others print an array (JSON) or one node per line (XML); no match prints `[]` or nothing.
    /// Runs after secrets are redacted; -o files stay whole. Cannot be combined with --format json.
    #[arg(long, value_name = "EXPR")]
    pub filter: Option<String>,
    /// Write the response body bytes exactly as received (secrets are not scrubbed) to this
    /// file, the last request's if several run. An existing directory, or a path ending in `/`,
    /// gets one `NNN-<request>.body` per request instead. The file is complete even past
    /// --max-body-bytes (stdout stays capped); a failed transfer leaves no file.
    #[arg(short = 'o', long, value_name = "PATH")]
    pub output: Option<PathBuf>,
    /// Run once, then rerun with the same options whenever a collection file changes, until
    /// Ctrl+C. A run in flight always finishes, and edits made meanwhile cause one rerun.
    /// Ctrl+C exits with the last finished run's code (130 if none finished). Report files
    /// (--reporter-*, -o) are overwritten on every run. Cannot be combined with --format json.
    #[arg(long)]
    pub watch: bool,
    /// Let stdio MCP requests start the local commands their files name; each distinct command
    /// line prints before it runs. The files choose what runs, so never pass this on untrusted
    /// changes such as a fork's pull request. Cannot be combined with --watch.
    #[arg(long, conflicts_with = "watch")]
    pub allow_stdio: bool,
    /// Save the response as an example named NAME in the request file, after the send. PATH
    /// must select exactly one request; with iterations, the last one's response is saved.
    /// Secret values the request knows become placeholders, cookies and credential headers are
    /// masked and a binary body holding a secret is left out.
    #[arg(long, value_name = "NAME", conflicts_with = "watch")]
    pub save_example: Option<String>,
    /// Also write every exchange the run sent to this file as one HAR 1.2 log, each request as
    /// it was sent with secret values, credential headers and derived credentials (OAuth 2.0
    /// tokens, signatures) replaced by `[redacted]`. A send whose binary body holds a secret is
    /// left out and named on stderr. With --watch the file is rewritten on every run.
    #[arg(long, value_name = "FILE")]
    pub har: Option<PathBuf>,
    /// With --save-example, keep the response exactly as received, secret values included.
    #[arg(long, requires = "save_example")]
    pub keep_secrets: bool,
    /// The collection root and request the example goes to, when not the one that runs.
    #[arg(skip)]
    pub example_target: Option<(PathBuf, apinata_core::ItemPath)>,
    #[command(flatten)]
    pub network: NetworkArgs,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Format {
    Text,
    Json,
}

/// One `--env-var` or `--global-env-var` argument. `from_env` marks a value read from the
/// process environment, which counts as a secret wherever it is used.
#[derive(Clone)]
pub struct EnvVar {
    pub key: String,
    pub value: String,
    pub from_env: bool,
}

/// Debug output names the key only, since the value may be a secret.
impl std::fmt::Debug for EnvVar {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EnvVar")
            .field("key", &self.key)
            .finish_non_exhaustive()
    }
}

/// Split `KEY=VALUE` at the first `=`, as the reference CLI's `^([^=]+)=(.*)$` does; a bare `KEY`
/// (an Apinata extension) takes its value from the process environment.
fn parse_env_var(s: &str) -> Result<EnvVar, String> {
    parse_env_var_with(s, |k| std::env::var_os(k))
}

/// [`parse_env_var`] with the environment lookup injected. Errors name the variable, never a value.
fn parse_env_var_with(
    s: &str,
    lookup: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> Result<EnvVar, String> {
    if let Some((key, value)) = s.split_once('=') {
        if key.is_empty() {
            return Err("expected KEY=VALUE or KEY".to_owned());
        }
        return Ok(EnvVar {
            key: key.to_owned(),
            value: value.to_owned(),
            from_env: false,
        });
    }
    if s.is_empty() {
        return Err("expected KEY=VALUE or KEY".to_owned());
    }
    match lookup(s) {
        None => Err(format!("environment variable {s} is not set")),
        Some(v) => v.into_string().map_or_else(
            |_| Err(format!("environment variable {s} is not valid UTF-8")),
            |value| {
                Ok(EnvVar {
                    key: s.to_owned(),
                    value,
                    from_env: true,
                })
            },
        ),
    }
}

/// The build and platform facts for a bug report, labelled as the desktop app labels them, when
/// the arguments are exactly `--version` (or `-V`) and `--verbose` in either order.
fn version_verbose(args: &[std::ffi::OsString]) -> Option<String> {
    let [a, b] = args else { return None };
    let is_version = |s: &std::ffi::OsString| s == "--version" || s == "-V";
    let matches = (is_version(a) && b == "--verbose") || (a == "--verbose" && is_version(b));
    matches.then(|| {
        format!(
            "apinata {}\nCommit: {}\nOS: {}\nArchitecture: {}\nLog: none\n",
            env!("CARGO_PKG_VERSION"),
            option_env!("APINATA_COMMIT").unwrap_or("unknown"),
            std::env::consts::OS,
            std::env::consts::ARCH,
        )
    })
}

fn main() -> ExitCode {
    // Answered before clap, which rejects `--verbose` outside a subcommand.
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    if let Some(text) = version_verbose(&args) {
        out::write_bytes(text.as_bytes());
        return ExitCode::SUCCESS;
    }
    // clap exits 2 on a usage error, which here means "a request was not sent", so map it to 3.
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(e) if e.kind() == ErrorKind::ValueValidation => {
            // clap's own message repeats the rejected value, which may be a secret, so name only
            // the argument and the reason.
            let arg = e
                .get(ContextKind::InvalidArg)
                .map_or_else(String::new, |a| a.to_string());
            let reason = std::error::Error::source(&e).map_or_else(String::new, |r| r.to_string());
            eprintln!("error: invalid value for '{arg}': {reason}");
            return ExitCode::from(EXIT_USAGE);
        }
        Err(e) => {
            let _ = e.print();
            return ExitCode::from(if e.use_stderr() { EXIT_USAGE } else { 0 });
        }
    };
    network_notice::set_quiet(cli.quiet);
    query_notice::set_quiet(cli.quiet);
    let mut args = match cli.command {
        Command::Run(args) => args,
        Command::Completions(args) => {
            let mut command = <Cli as clap::CommandFactory>::command();
            // Generated into memory first: clap_complete panics on a failed write.
            let mut script = Vec::new();
            clap_complete::generate(args.shell, &mut command, "apinata", &mut script);
            out::write_bytes(&script);
            return ExitCode::SUCCESS;
        }
        Command::Send(args) => return send::run(*args),
        Command::Ws(args) => return ws_cmd::run(&args),
        Command::Socketio(args) => return socketio_cmd::run(&args),
        Command::Grpc(args) => return grpc_cmd::run(&args),
        Command::McpCall(args) => return mcp_call_cmd::run(&args),
        Command::Mcp(args) => return mcp::serve(&args),
        Command::Mock(args) => return mock_cmd::run(&args),
        Command::Capture(args) => return capture_cmd::run(&args),
        Command::Trust(args) => return trust::run(&args),
        Command::SelfUpdate(args) => return self_update::run(&args),
        Command::Import(args) => return import::run(&args),
        Command::Gen(args) => return gen_cmd::run(&args),
        Command::Graphql(args) => return graphql_cmd::run(&args),
        Command::Export(args) => return export::run(&args),
        Command::Convert(args) => return convert::run(&args),
        Command::Git(args) => return git_cmd::run(&args),
        Command::Search(args) => return search_cmd::run(&args),
        Command::Check(args) => return check_cmd::run(&args),
        Command::Replace(args) => return replace_cmd::run(&args),
        Command::Init(args) => return init_cmd::run(&args),
        Command::Ls(args) => return ls_cmd::run(&args),
        Command::Env(args) => return env_cmd::run(&args),
        Command::Item(args) => return item_cmd::run(&args),
        Command::Network(args) => return hosts_cmd::run(&args),
        Command::Oauth2(args) => return oauth2_cmd::run(&args),
        Command::Team(args) => return team_cmd::run(&args),
        Command::Open(args) => return open_cmd::run_open(&args.path),
        Command::External(words) => return open_cmd::run_external(&words),
    };
    // Fold `--collection` into the positional so the rest of the run sees one path.
    match collection_arg::require(
        args.path.as_deref(),
        args.collection.as_deref(),
        "`apinata run <PATH>` or `apinata run --collection <DIR>`",
    ) {
        Ok(path) => args.path = Some(path),
        Err(e) => {
            eprintln!("error: {e:#}");
            return ExitCode::from(EXIT_USAGE);
        }
    }
    if let Some(code) = validate(&args) {
        return ExitCode::from(code);
    }
    // Load users share the work across threads; every other run stays on one.
    let mut builder = if args.users.is_some() {
        tokio::runtime::Builder::new_multi_thread()
    } else {
        tokio::runtime::Builder::new_current_thread()
    };
    let runtime = match builder.enable_all().build() {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(EXIT_USAGE);
        }
    };
    if args.watch {
        return ExitCode::from(runtime.block_on(watch::run(&args)));
    }
    if args.users.is_some() {
        return ExitCode::from(runtime.block_on(load_cmd::run(&args)));
    }
    ExitCode::from(runtime.block_on(run_once(&args, None)))
}

impl RunArgs {
    /// The path to run, once `main` has folded `--collection` into it.
    pub fn target(&self) -> &std::path::Path {
        self.path.as_deref().expect("main resolves the run path")
    }

    /// What the --report-omit-* flags leave out of the JSON report's responses.
    pub fn response_detail(&self) -> apinata_core::ResponseDetail {
        let mut detail = apinata_core::ResponseDetail::new();
        if self.report_omit_headers {
            detail = detail.omit_headers();
        }
        for name in &self.report_omit_header {
            detail = detail.omit_header(name.as_str());
        }
        if self.report_omit_body {
            detail = detail.omit_body();
        }
        detail
    }
}

/// The usage errors that cost no request: the exit code to stop with, or None to go ahead.
fn validate(args: &RunArgs) -> Option<u8> {
    // A header name is an RFC 9110 token; anything else could never match, so it is a typo.
    let token = |n: &str| {
        !n.is_empty()
            && n.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
    };
    if let Some(name) = args.report_omit_header.iter().find(|n| !token(n)) {
        eprintln!("error: --report-omit-header {name:?} is not a header name");
        return Some(EXIT_USAGE);
    }
    // Check every report directory now so a typo costs no requests.
    for path in [
        &args.reporter_json,
        &args.reporter_junit,
        &args.reporter_html,
    ]
    .into_iter()
    .flatten()
    .filter(|p| !is_stdout(p))
    {
        // A bare file name has an empty parent, which means the current directory.
        let dir = path.parent().filter(|d| !d.as_os_str().is_empty());
        if let Some(dir) = dir
            && !dir.is_dir()
        {
            eprintln!("error: output directory {} does not exist", dir.display());
            return Some(EXIT_USAGE);
        }
    }
    let claimed = stdout_claims(args);
    if claimed > 1 {
        let flags: Vec<&str> = [
            ("--reporter-json", &args.reporter_json),
            ("--reporter-junit", &args.reporter_junit),
            ("--reporter-html", &args.reporter_html),
        ]
        .into_iter()
        .filter(|(_, p)| p.as_deref().is_some_and(is_stdout))
        .map(|(f, _)| f)
        .collect();
        eprintln!(
            "error: only one reporter can write to stdout with `-`, but {} all do",
            flags.join(" and ")
        );
        return Some(EXIT_USAGE);
    }
    if claimed == 1 {
        let clash = if matches!(args.format, Format::Json) {
            Some("--format json")
        } else if args.body {
            Some("--body")
        } else if args.show_response {
            Some("--show-response")
        } else if args.watch {
            Some("--watch")
        } else {
            None
        };
        if let Some(flag) = clash {
            eprintln!(
                "error: a reporter writing to stdout with `-` cannot be combined with {flag}"
            );
            return Some(EXIT_USAGE);
        }
    }
    if args.body && matches!(args.format, Format::Json) {
        eprintln!("error: --body cannot be combined with --format json");
        return Some(EXIT_USAGE);
    }
    if let Some(expression) = &args.filter {
        // The filter reads printed bodies, so it needs a mode that prints them, and a bad
        // expression costs no request.
        if matches!(args.format, Format::Json) {
            eprintln!("error: --filter cannot be combined with --format json");
            return Some(EXIT_USAGE);
        }
        if !args.body && !args.show_response {
            eprintln!("error: --filter needs --body or -i, which print the response body");
            return Some(EXIT_USAGE);
        }
        if let Err(e) = apinata_core::validate_filter(expression) {
            match e {
                apinata_core::BodyFilterError::InvalidExpression { expression, reason } => {
                    eprintln!("error: invalid --filter '{expression}': {reason}");
                }
                other => eprintln!("error: invalid --filter '{expression}': {other}"),
            }
            return Some(EXIT_USAGE);
        }
    }
    // Concatenated JSON documents would not parse as one.
    if args.watch && matches!(args.format, Format::Json) {
        eprintln!("error: --watch cannot be combined with --format json");
        return Some(EXIT_USAGE);
    }
    None
}

/// A reporter path of `-` means stdout.
fn is_stdout(path: &std::path::Path) -> bool {
    path.as_os_str() == "-"
}

/// How many reporters ask for stdout.
pub(crate) fn stdout_claims(args: &RunArgs) -> usize {
    [
        &args.reporter_json,
        &args.reporter_junit,
        &args.reporter_html,
    ]
    .into_iter()
    .flatten()
    .filter(|p| is_stdout(p))
    .count()
}

/// Write one report to its file, or to stdout for `-` through the shared stdout rules (a
/// closed pipe exits 0, any other failure exits 3); false after printing a file error.
pub(crate) fn write_report(path: &std::path::Path, body: &str) -> bool {
    if is_stdout(path) {
        out::write_bytes(body.as_bytes());
        return true;
    }
    match std::fs::write(path, body) {
        Ok(()) => true,
        Err(e) => {
            eprintln!("error: cannot write report {}: {e}", path.display());
            false
        }
    }
}

/// One complete run: execute, print the report, write the report files; returns the exit code.
async fn run_once(args: &RunArgs, interrupt: Option<&interrupt::Interrupt>) -> u8 {
    // The JSON report carries the response itself, so stdout gets nothing else in that case.
    let mode = match (args.show_response, args.body, args.format) {
        (_, true, _) => show::Mode::Body,
        (true, _, Format::Text) => show::Mode::Head,
        _ => show::Mode::Off,
    };
    let tty = std::io::IsTerminal::is_terminal(&std::io::stdout());
    let show = match show::Show::new(mode, tty, args.filter.clone(), args.output.as_deref()) {
        Ok(show) => show,
        Err(e) => {
            eprintln!("error: {e}");
            return EXIT_USAGE;
        }
    };
    let save_failed = show.failure_flag();
    let jar_failed = std::sync::atomic::AtomicBool::new(false);
    let interrupted = std::sync::atomic::AtomicBool::new(false);
    match run::run(args, show, &jar_failed, interrupt, &interrupted).await {
        Ok(report) => {
            let json = report.to_json();
            match args.format {
                // With the response on stdout the verdicts move aside, so stdout stays pipeable.
                Format::Text if mode != show::Mode::Off || stdout_claims(args) > 0 => {
                    eprint!("{}", report.to_text())
                }
                Format::Text => out!("{}", report.to_text()),
                Format::Json => out!("{json}"),
            }
            // Every requested file is attempted even if an earlier one fails.
            let mut write_failed = save_failed.load(std::sync::atomic::Ordering::Relaxed)
                || jar_failed.load(std::sync::atomic::Ordering::Relaxed);
            if let Some(path) = &args.reporter_json {
                write_failed |= !write_report(path, &json);
            }
            if let Some(path) = &args.reporter_junit {
                let timestamp = junit_stamp(std::time::SystemTime::now());
                let hostname = gethostname::gethostname();
                let xml = report.to_junit(&timestamp, &hostname.to_string_lossy(), args.bail);
                write_failed |= !write_report(path, &xml);
            }
            if let Some(path) = &args.reporter_html {
                let generated = html_stamp(std::time::SystemTime::now());
                write_failed |= !write_report(path, &report.to_html(&generated));
            }
            // A stopped run's partial report is out; the stop decides the exit, not the rows.
            if interrupted.load(std::sync::atomic::Ordering::SeqCst) {
                EXIT_INTERRUPTED
            } else if write_failed {
                EXIT_USAGE
            } else {
                report.exit_code()
            }
        }
        Err(e) => {
            // A script parsing stdout still gets JSON when nothing matched; the exit stays 3.
            if matches!(args.format, Format::Json) && e.is::<run::NothingToRun>() {
                let empty = apinata_core::ResultsReport::new(
                    std::iter::empty::<(String, String)>(),
                    std::iter::empty::<&apinata_core::RequestResult>(),
                );
                out!("{}", empty.to_json());
            }
            eprintln!("error: {e:#}");
            EXIT_USAGE
        }
    }
}

/// A JUnit report's `timestamp`: UTC with milliseconds and no zone suffix.
fn junit_stamp(at: std::time::SystemTime) -> String {
    ws_out::timestamp(at)
        .strftime("%Y-%m-%dT%H:%M:%S%.3f")
        .to_string()
}

/// The HTML report's generated line: UTC to the second, labelled.
fn html_stamp(at: std::time::SystemTime) -> String {
    ws_out::timestamp(at)
        .strftime("%Y-%m-%d %H:%M:%S UTC")
        .to_string()
}

#[cfg(test)]
mod stamp_tests {
    use super::{html_stamp, junit_stamp};
    use std::time::{Duration, UNIX_EPOCH};

    #[test]
    fn report_stamps_are_utc() {
        let at = UNIX_EPOCH + Duration::from_nanos(1_893_553_445_123_999_000);
        assert_eq!(junit_stamp(at), "2030-01-02T03:04:05.123");
        assert_eq!(html_stamp(at), "2030-01-02 03:04:05 UTC");
    }
}

#[cfg(test)]
mod env_var_tests {
    use super::*;
    use std::ffi::OsString;

    fn env(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<OsString> {
        move |k| {
            pairs
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| OsString::from(v))
        }
    }

    #[test]
    fn key_equals_value_splits_at_the_first_equals() {
        let v = parse_env_var_with("A=b=c", env(&[])).unwrap();
        assert_eq!(
            (v.key.as_str(), v.value.as_str(), v.from_env),
            ("A", "b=c", false)
        );
    }

    #[test]
    fn a_bare_key_reads_the_environment_and_is_marked() {
        let v = parse_env_var_with("T", env(&[("T", "x")])).unwrap();
        assert_eq!(
            (v.key.as_str(), v.value.as_str(), v.from_env),
            ("T", "x", true)
        );
        let v = parse_env_var_with("T", env(&[("T", "")])).unwrap();
        assert_eq!((v.value.as_str(), v.from_env), ("", true));
    }

    #[test]
    fn unset_and_empty_key_fail_without_a_value() {
        assert_eq!(
            parse_env_var_with("T", env(&[])).unwrap_err(),
            "environment variable T is not set"
        );
        assert!(parse_env_var_with("=v", env(&[])).is_err());
        assert!(parse_env_var_with("", env(&[])).is_err());
    }
}
