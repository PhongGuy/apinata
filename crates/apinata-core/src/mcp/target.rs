//! Resolving an MCP item to its connect target.

use std::cell::RefCell;
use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

use super::launch::{LaunchKey, McpEnvVar, McpLaunch, digest};
use crate::context::VarContext;
use crate::dynamic::Generator;
use crate::error::ResolveError;
use crate::interpolate::{interpolate_tracked, placeholders};
use crate::mcp_edit::McpTransport;
use crate::request::{RequestFile, RequestKind};
use crate::resolve::{
    ResolvedRequest, SendAuth, Warning, prepare_unchecked, resolve_prepared, session_warnings,
};
use crate::session_log::Redactor;
use crate::ws::target::hidden_values;

/// How long connecting may take when the item's `timeout` is zero.
const DEFAULT_CONNECT: Duration = Duration::from_secs(10);
/// How long one request after connect may take when the item's `callTimeout` is zero.
const DEFAULT_CALL: Duration = Duration::from_secs(30);

/// An MCP item resolved for connecting: its HTTP endpoint or stdio command line, and the
/// session's timeouts.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct McpTarget {
    endpoint: Endpoint,
    connect_timeout: Duration,
    call_timeout: Duration,
    /// The values [`McpTarget::add_hidden`] joined.
    added: Vec<String>,
}

/// Where the session talks to its server. The launch's own `Debug` hides env values.
#[derive(Debug, Clone)]
enum Endpoint {
    Http {
        request: Box<ResolvedRequest>,
        url: String,
    },
    Stdio(McpLaunch),
}

impl McpTarget {
    pub(crate) fn stdio(
        launch: McpLaunch,
        connect_timeout: Duration,
        call_timeout: Duration,
    ) -> McpTarget {
        McpTarget {
            endpoint: Endpoint::Stdio(launch),
            connect_timeout,
            call_timeout,
            added: Vec::new(),
        }
    }

    /// The endpoint URL as shown, with userinfo dropped and credentials hidden; HTTP only.
    pub fn url(&self) -> Option<&str> {
        match &self.endpoint {
            Endpoint::Http { url, .. } => Some(url),
            Endpoint::Stdio(_) => None,
        }
    }

    /// The resolved request the session posts to: its URL, headers and network settings; HTTP
    /// only.
    pub fn request(&self) -> Option<&ResolvedRequest> {
        match &self.endpoint {
            Endpoint::Http { request, .. } => Some(request),
            Endpoint::Stdio(_) => None,
        }
    }

    /// What the resolved endpoint request does not honour or should be looked at, as an HTTP
    /// send reports it; never that scripts or actions did not run. Empty for stdio.
    pub fn warnings(&self) -> Vec<Warning> {
        match &self.endpoint {
            // What the scripts read masks at any length; the request's own values by length.
            Endpoint::Http { request, .. } => {
                session_warnings(request, &self.added, &self.hidden_values())
            }
            Endpoint::Stdio(_) => Vec::new(),
        }
    }

    /// The command line the session runs; stdio only.
    pub fn launch(&self) -> Option<&McpLaunch> {
        match &self.endpoint {
            Endpoint::Http { .. } => None,
            Endpoint::Stdio(launch) => Some(launch),
        }
    }

    /// How long connecting and initializing may take.
    pub fn connect_timeout(&self) -> Duration {
        self.connect_timeout
    }

    /// How long each request after connect may take.
    pub fn call_timeout(&self) -> Duration {
        self.call_timeout
    }

    /// The target with its call timeout lowered to `cap` when that is shorter.
    pub(crate) fn cap_call_timeout(mut self, cap: Option<Duration>) -> McpTarget {
        if let Some(cap) = cap.filter(|cap| self.call_timeout > *cap) {
            self.call_timeout = cap;
        }
        self
    }

    /// Every value the session must never show: for HTTP the sensitive variables, auth secrets
    /// and the tokens derived from them; for stdio the env values that read a secret and
    /// each secret they read, bare.
    pub fn hidden_values(&self) -> Vec<String> {
        let mut hidden = match &self.endpoint {
            Endpoint::Http { request, .. } => hidden_values(request),
            Endpoint::Stdio(launch) => {
                let mut hidden: Vec<String> = Vec::new();
                for row in launch.env().iter().filter(|row| row.secret) {
                    let found = std::iter::once(&row.value).chain(&row.read_secrets);
                    for value in found.filter(|v| !v.is_empty()) {
                        if !hidden.contains(value) {
                            hidden.push(value.clone());
                        }
                    }
                }
                hidden
            }
        };
        for value in &self.added {
            if !hidden.contains(value) {
                hidden.push(value.clone());
            }
        }
        hidden
    }

    /// Joins `values` (what scripts read) to the target's hidden values; over HTTP the shown
    /// URL is masked with them too.
    pub(crate) fn add_hidden(&mut self, values: &[String]) {
        for value in values.iter().filter(|v| !v.is_empty()) {
            if !self.added.contains(value) {
                self.added.push(value.clone());
            }
        }
        let mask = Redactor::new(&self.hidden_values());
        if let Endpoint::Http { request, url } = &mut self.endpoint {
            *url = mask.with_urls(request.url_mask()).redact_url(request.url());
        }
    }

    /// The launch's digest under `key`; `None` for HTTP.
    pub(crate) fn launch_digest(&self, key: &LaunchKey) -> Option<String> {
        self.launch().map(|launch| digest(key, launch))
    }
}

/// Resolves an MCP item to its connect target: for HTTP its URL, headers and auth resolved as
/// for an HTTP send, for stdio its command, arguments, working directory and env.
///
/// Fails with [`ResolveError::NotMcp`] for any other kind, [`ResolveError::McpNoTransport`]
/// when the transport is missing or unknown. For stdio it fails with
/// [`ResolveError::McpNoCommand`], [`ResolveError::McpSecretInLaunch`] when anything but env
/// reads a secret, [`ResolveError::McpEnvName`], [`ResolveError::McpCwd`] and
/// [`ResolveError::McpCommandLine`] when the command is a whole command line. For HTTP it fails with
/// [`ResolveError::UnsupportedAuth`] for an auth mode that signs each hop,
/// [`ResolveError::InvalidUrl`] for a scheme other than `http` or `https`. Either fails with
/// the errors of [`resolve`](crate::resolve) otherwise. `root` is the collection root.
pub fn prepare_mcp(
    file: &RequestFile,
    vars: &VarContext,
    root: &Path,
) -> Result<McpTarget, ResolveError> {
    prepare_mcp_seeded(file, vars, root, None)
}

/// [`prepare_mcp`], with a stdio command line drawing its dynamic values from `seed` when
/// given, so two resolves of one line agree. HTTP targets ignore the seed.
pub(crate) fn prepare_mcp_seeded(
    file: &RequestFile,
    vars: &VarContext,
    root: &Path,
    seed: Option<(u64, SystemTime)>,
) -> Result<McpTarget, ResolveError> {
    if file.kind() != RequestKind::Mcp {
        return Err(ResolveError::NotMcp { kind: file.kind() });
    }
    let transport = file.mcp_transport().ok_or(ResolveError::McpNoTransport)?;
    let hint = |e: ResolveError| e.with_hint(|name| vars.undefined_hint(file, name));
    let settings = file.mcp_settings();
    // Zero means the default, and the context's default timeout is deliberately not consulted.
    let or_default = |ms, default| match ms {
        0 => default,
        ms => Duration::from_millis(ms),
    };
    let connect_timeout = or_default(settings.timeout, DEFAULT_CONNECT);
    let call_timeout = or_default(settings.call_timeout, DEFAULT_CALL);
    if transport == McpTransport::Stdio {
        let launch = resolve_launch(file, vars, root, seed).map_err(hint)?;
        return Ok(McpTarget::stdio(launch, connect_timeout, call_timeout));
    }
    let mut prepared = prepare_unchecked(file, vars).map_err(hint)?;
    prepared.set_timeout(Some(connect_timeout));
    let request = resolve_prepared(prepared, vars).map_err(hint)?;
    // rmcp sends each message itself, so an auth that signs every hop cannot be applied.
    if let Some(auth) = request.send_auth() {
        return Err(ResolveError::UnsupportedAuth {
            kind: per_hop_kind(auth).to_owned(),
        });
    }
    let mask = Redactor::new(&hidden_values(&request)).with_urls(request.url_mask());
    let scheme = request.url().split_once(':').map(|(s, _)| s);
    if !scheme.is_some_and(|s| s.eq_ignore_ascii_case("http") || s.eq_ignore_ascii_case("https")) {
        // A sensitive value may sit in the path too, which the query masking does not reach.
        return Err(ResolveError::InvalidUrl {
            url: mask.cut_url(request.url()),
        });
    }
    Ok(McpTarget {
        endpoint: Endpoint::Http {
            url: mask.redact_url(request.url()),
            request: Box::new(request),
        },
        connect_timeout,
        call_timeout,
        added: Vec::new(),
    })
}

/// Resolves a stdio item's command line. Each field gets its own tracker, so a secret is
/// pinned to the field that read it: env may carry one, while the command, an argument or the
/// working directory would put it on the process's command line or in a path.
fn resolve_launch(
    file: &RequestFile,
    vars: &VarContext,
    root: &Path,
    seed: Option<(u64, SystemTime)>,
) -> Result<McpLaunch, ResolveError> {
    let (lookup, names) = vars.lookup_for(file);
    let generator =
        RefCell::new(seed.map_or_else(|| vars.generator(), |(s, now)| Generator::seeded(s, now)));
    let expand = |text: &str| {
        let tracker = vars.tracker(names.clone());
        let value = interpolate_tracked(text, &lookup, Some(&tracker), &generator)?;
        Ok::<_, ResolveError>((value, tracker.into_values()))
    };
    let plain = |text: &str, field: String| match expand(text)? {
        (value, read) if read.is_empty() => Ok(value),
        _ => Err(ResolveError::McpSecretInLaunch { field }),
    };
    let program = plain(&file.mcp_command(), "command".to_owned())?;
    if program.trim().is_empty() {
        return Err(ResolveError::McpNoCommand);
    }
    let args = file
        .mcp_args()
        .iter()
        .enumerate()
        .map(|(i, arg)| plain(arg, format!("argument {}", i + 1)))
        .collect::<Result<Vec<_>, _>>()?;
    let cwd = match file.mcp_cwd() {
        Some(text) => plain(&text, "working directory".to_owned())?,
        None => String::new(),
    };
    let cwd_error = |message: String| ResolveError::McpCwd {
        path: cwd.clone(),
        message,
    };
    let dir = fs::canonicalize(root.join(&cwd)).map_err(|e| cwd_error(e.to_string()))?;
    if !dir.is_dir() {
        return Err(cwd_error("it is not a directory".to_owned()));
    }
    // A program is run as given and never split, so one holding whitespace that names no file
    // is a whole command line; refusing it here keeps it from being approved and then failing.
    if is_command_line(&program, &dir) {
        return Err(ResolveError::McpCommandLine { program });
    }
    // A later row of the same name replaces the earlier one where that one stood, as a shell
    // assignment would.
    let mut env: Vec<McpEnvVar> = Vec::new();
    for row in file.mcp_env().into_iter().filter(|row| row.enabled) {
        if row.name.is_empty() || row.name.contains(['=', '\0']) {
            return Err(ResolveError::McpEnvName { name: row.name });
        }
        let (value, read) = expand(&row.value)?;
        let mut resolved = McpEnvVar::new(&row.name, &value);
        resolved.variables = placeholders(&row.value)
            .into_iter()
            .map(|(_, name)| name.to_owned())
            .collect();
        resolved.secret = !read.is_empty();
        resolved.read_secrets = read;
        match env.iter_mut().find(|seen| seen.name == row.name) {
            Some(seen) => *seen = resolved,
            None => env.push(resolved),
        }
    }
    Ok(McpLaunch::new(program, args, dir, env))
}

/// Whether `program` holds whitespace and is no file, as given or under the working directory.
fn is_command_line(program: &str, cwd: &Path) -> bool {
    program.contains(char::is_whitespace)
        && !Path::new(program).is_file()
        && !cwd.join(program).is_file()
}

/// The auth type as a request file writes it, for a mode the executor signs per hop.
fn per_hop_kind(auth: &SendAuth) -> &'static str {
    match auth {
        SendAuth::Digest { .. } => "digest",
        SendAuth::AwsV4(_) => "awsv4",
        SendAuth::OAuth1(_) => "oauth1",
        SendAuth::Wsse { .. } => "wsse",
        SendAuth::Ntlm { .. } => "ntlm",
        SendAuth::EdgeGrid(_) => "edgegrid",
        SendAuth::Hawk(_) => "hawk",
    }
}
