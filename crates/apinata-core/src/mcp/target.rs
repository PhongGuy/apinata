//! Resolving an MCP item to its connect target.

use std::path::Path;
use std::time::Duration;

use crate::context::VarContext;
use crate::error::ResolveError;
use crate::mcp_edit::McpTransport;
use crate::request::{RequestFile, RequestKind};
use crate::resolve::{ResolvedRequest, SendAuth, prepare_unchecked, redact_url, resolve_prepared};
use crate::session_log::Redactor;
use crate::ws::target::hidden_values;

/// How long connecting may take when the item's `timeout` is zero.
const DEFAULT_CONNECT: Duration = Duration::from_secs(10);
/// How long one request after connect may take when the item's `callTimeout` is zero.
const DEFAULT_CALL: Duration = Duration::from_secs(30);

/// An HTTP MCP item resolved for connecting: the POST target and the session's timeouts.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct McpTarget {
    request: ResolvedRequest,
    url: String,
    connect_timeout: Duration,
    call_timeout: Duration,
}

impl McpTarget {
    /// The endpoint URL as shown, with userinfo dropped and credentials hidden.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// The resolved request the session posts to: its URL, headers and network settings.
    pub fn request(&self) -> &ResolvedRequest {
        &self.request
    }

    /// How long connecting and initializing may take.
    pub fn connect_timeout(&self) -> Duration {
        self.connect_timeout
    }

    /// How long each request after connect may take.
    pub fn call_timeout(&self) -> Duration {
        self.call_timeout
    }

    /// Every value the session must never show: sensitive variables, auth secrets and the
    /// tokens derived from them.
    pub fn hidden_values(&self) -> Vec<String> {
        hidden_values(&self.request)
    }
}

/// Resolves an MCP item to its connect target, its URL, headers and auth resolved as for an
/// HTTP send.
///
/// Fails with [`ResolveError::NotMcp`] for any other kind, [`ResolveError::McpNoTransport`]
/// when the transport is missing or unknown, [`ResolveError::McpStdioUnsupported`] for stdio,
/// [`ResolveError::UnsupportedAuth`] for an auth mode that signs each hop,
/// [`ResolveError::InvalidUrl`] for a scheme other than `http` or `https`, and with the errors
/// of [`resolve`](crate::resolve) otherwise. `root` is the collection root.
pub fn prepare_mcp(
    file: &RequestFile,
    vars: &VarContext,
    _root: &Path,
) -> Result<McpTarget, ResolveError> {
    if file.kind() != RequestKind::Mcp {
        return Err(ResolveError::NotMcp { kind: file.kind() });
    }
    match file.mcp_transport() {
        None => return Err(ResolveError::McpNoTransport),
        Some(McpTransport::Stdio) => return Err(ResolveError::McpStdioUnsupported),
        Some(McpTransport::Http) => {}
    }
    let hint = |e: ResolveError| e.with_hint(|name| vars.undefined_hint(file, name));
    let settings = file.mcp_settings();
    // Zero means the default, and the context's default timeout is deliberately not consulted.
    let or_default = |ms, default| match ms {
        0 => default,
        ms => Duration::from_millis(ms),
    };
    let connect_timeout = or_default(settings.timeout, DEFAULT_CONNECT);
    let call_timeout = or_default(settings.call_timeout, DEFAULT_CALL);
    let mut prepared = prepare_unchecked(file, vars).map_err(hint)?;
    prepared.set_timeout(Some(connect_timeout));
    let request = resolve_prepared(prepared, vars).map_err(hint)?;
    // rmcp sends each message itself, so an auth that signs every hop cannot be applied.
    if let Some(auth) = request.send_auth() {
        return Err(ResolveError::UnsupportedAuth {
            kind: per_hop_kind(auth).to_owned(),
        });
    }
    let mask = Redactor::new(&hidden_values(&request));
    let scheme = request.url().split_once(':').map(|(s, _)| s);
    if !scheme.is_some_and(|s| s.eq_ignore_ascii_case("http") || s.eq_ignore_ascii_case("https")) {
        // A sensitive value may sit in the path too, which the query masking does not reach.
        return Err(ResolveError::InvalidUrl {
            url: mask.redact(&redact_url(request.url())),
        });
    }
    Ok(McpTarget {
        url: mask.redact_url(request.url()),
        request,
        connect_timeout,
        call_timeout,
    })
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
