//! Resolving a gRPC item to its call target: the endpoint, the RPC path and the method type.

use url::Url;

use crate::context::VarContext;
use crate::error::ResolveError;
use crate::grpc_edit::GrpcMethodType;
use crate::js;
use crate::request::{RequestFile, RequestKind};
use crate::resolve::{ResolvedRequest, prepare_unchecked, resolve_prepared};
use crate::session_log::Redactor;
use crate::ws::target::hidden_values;

/// A gRPC item resolved for calling: where the call goes and what it carries.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct GrpcTarget {
    request: ResolvedRequest,
    url: String,
    tls: bool,
    origin: String,
    path: String,
    method_type: Option<GrpcMethodType>,
}

impl GrpcTarget {
    /// The `grpc` or `grpcs` URL as shown, with sensitive parts redacted.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Whether the call goes over TLS.
    pub fn uses_tls(&self) -> bool {
        self.tls
    }

    /// The `http` or `https` origin the call connects to, such as `http://127.0.0.1:50051`.
    pub fn origin(&self) -> &str {
        &self.origin
    }

    /// The HTTP/2 path: the URL path as a prefix, then `/package.Service/Method`.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The streaming shape the item names, if any.
    pub fn method_type(&self) -> Option<GrpcMethodType> {
        self.method_type
    }

    /// Every value the call must never show: sensitive variables, auth secrets and the tokens
    /// derived from them, for a shell that masks its own text as the session does.
    pub fn hidden_values(&self) -> Vec<String> {
        hidden_values(&self.request)
    }
}

/// Resolves a gRPC item to its call target, offline.
///
/// Fails with [`ResolveError::NotGrpc`] for any other kind, [`ResolveError::GrpcNoMethod`] or
/// [`ResolveError::GrpcInvalidMethod`] for the method, [`ResolveError::GrpcLocalSocket`] for a
/// unix socket or named pipe address, [`ResolveError::InvalidUrl`] for another scheme, a query
/// or a fragment, and with the errors of [`resolve`](crate::resolve) otherwise.
pub fn prepare_grpc(file: &RequestFile, vars: &VarContext) -> Result<GrpcTarget, ResolveError> {
    if file.kind() != RequestKind::Grpc {
        return Err(ResolveError::NotGrpc { kind: file.kind() });
    }
    let method = rpc_path(&file.grpc_method())?;
    let hint = |e: ResolveError| e.with_hint(|name| vars.undefined_hint(file, name));
    let prepared = prepare_unchecked(file, vars).map_err(hint)?;
    let request = resolve_prepared(prepared, vars).map_err(hint)?;
    let url = shown_url(&request);
    let parsed =
        Url::parse(request.url()).map_err(|_| ResolveError::InvalidUrl { url: url.clone() })?;
    // The method path is the whole request target, so a query or fragment has nowhere to go.
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(ResolveError::InvalidUrl { url });
    }
    let prefix = parsed.path().trim_end_matches('/');
    Ok(GrpcTarget {
        tls: parsed.scheme() == "https",
        origin: parsed.origin().ascii_serialization(),
        path: format!("{prefix}{method}"),
        method_type: file.grpc_method_type(),
        url,
        request,
    })
}

/// The method as `/package.Service/Method`, its leading `/` optional as written; never
/// interpolated, so a placeholder is kept as text.
fn rpc_path(method: &str) -> Result<String, ResolveError> {
    if js::js_trim(method).is_empty() {
        return Err(ResolveError::GrpcNoMethod);
    }
    let bare = method.strip_prefix('/').unwrap_or(method);
    match bare.split_once('/') {
        Some((service, name)) if !service.is_empty() && !name.is_empty() && !name.contains('/') => {
            Ok(format!("/{bare}"))
        }
        _ => Err(ResolveError::GrpcInvalidMethod {
            method: method.to_owned(),
        }),
    }
}

/// The `grpc` or `grpcs` form of the call URL with every credential hidden.
fn shown_url(request: &ResolvedRequest) -> String {
    let hidden = Redactor::new(&hidden_values(request)).redact_url(request.url());
    match hidden.split_once(':') {
        Some(("http", rest)) => format!("grpc:{rest}"),
        Some(("https", rest)) => format!("grpcs:{rest}"),
        _ => hidden,
    }
}
