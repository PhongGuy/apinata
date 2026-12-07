//! Resolving a gRPC item to its call target: the endpoint, the RPC path and the method type.

use base64::Engine as _;
use base64::alphabet;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use url::Url;

use crate::context::VarContext;
use crate::error::ResolveError;
use crate::grpc_edit::GrpcMethodType;
use crate::js;
use crate::request::{RequestFile, RequestKind};
use crate::resolve::{
    AuthPlacement, PreparedRequest, ResolvedRequest, expand_text, prepare_unchecked,
    resolve_prepared,
};
use crate::session_log::Redactor;
use crate::ws::target::hidden_values;

/// Standard base64 that reads a `-bin` value with or without its padding.
const BIN: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

/// A metadata value as it goes on the wire.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum GrpcMetadataValue {
    /// An ASCII value, sent as written.
    Text(String),
    /// The decoded bytes of a `-bin` entry.
    Binary(Vec<u8>),
}

/// One metadata entry of a call.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct GrpcMetadata {
    /// The name, lowercased.
    pub name: String,
    /// The value to send.
    pub value: GrpcMetadataValue,
}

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
    metadata: Vec<GrpcMetadata>,
    left_out: Vec<String>,
    needs_token: bool,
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

    /// The metadata to send: inherited and own entries with lowercased names, auth included.
    pub fn metadata(&self) -> &[GrpcMetadata] {
        &self.metadata
    }

    /// The metadata as shown: credential entries and secret values redacted, binary values
    /// as base64.
    pub fn shown_metadata(&self) -> Vec<(String, String)> {
        let redactor = Redactor::new(&self.hidden_values());
        self.metadata
            .iter()
            .map(|m| {
                let value = match &m.value {
                    GrpcMetadataValue::Text(text) => text.clone(),
                    GrpcMetadataValue::Binary(bytes) => BIN.encode(bytes),
                };
                (m.name.clone(), redactor.redact_header(&m.name, &value))
            })
            .collect()
    }

    /// Whether OAuth 2 applies and no cached token was found, so the call must fetch one.
    pub fn needs_oauth2_token(&self) -> bool {
        self.needs_token
    }

    /// Reserved names inherited from a folder or the collection, lowercased, which the call
    /// leaves out.
    pub fn left_out(&self) -> &[String] {
        &self.left_out
    }
}

/// Resolves a gRPC item to its call target, offline.
///
/// Fails with [`ResolveError::NotGrpc`] for any other kind, [`ResolveError::GrpcNoMethod`] or
/// [`ResolveError::GrpcInvalidMethod`] for the method, [`ResolveError::GrpcLocalSocket`] for a
/// unix socket or named pipe address, [`ResolveError::InvalidUrl`] for another scheme, a query
/// or a fragment, [`ResolveError::GrpcReservedMetadata`] and
/// [`ResolveError::GrpcBinaryMetadata`] for the item's metadata or its auth header,
/// [`ResolveError::GrpcUnsupportedAuth`] for an auth a call cannot carry, and with the errors
/// of [`resolve`](crate::resolve) otherwise. OAuth 2 without a cached token is not an error:
/// the target has no `authorization` and [`GrpcTarget::needs_oauth2_token`] is true.
pub fn prepare_grpc(file: &RequestFile, vars: &VarContext) -> Result<GrpcTarget, ResolveError> {
    if file.kind() != RequestKind::Grpc {
        return Err(ResolveError::NotGrpc { kind: file.kind() });
    }
    let method = rpc_path(&file.grpc_method())?;
    let hint = |e: ResolveError| e.with_hint(|name| vars.undefined_hint(file, name));
    let prepared = prepare_unchecked(file, vars).map_err(hint)?;
    let auth_header = admit_auth(&prepared)?;
    // A missing OAuth 2 token is fetched by the call, so the target is resolved without auth.
    let (request, needs_token) = match resolve_prepared(prepared.clone(), vars) {
        Err(ResolveError::OAuth2NoToken { .. }) => (
            resolve_prepared(prepared.without_auth(), vars).map_err(hint)?,
            true,
        ),
        other => (other.map_err(hint)?, false),
    };
    let url = shown_url(&request);
    let parsed =
        Url::parse(request.url()).map_err(|_| ResolveError::InvalidUrl { url: url.clone() })?;
    // The method path is the whole request target, so a query or fragment has nowhere to go.
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(ResolveError::InvalidUrl { url });
    }
    let prefix = parsed.path().trim_end_matches('/');
    let (metadata, left_out) = call_metadata(file, vars, &request, auth_header.as_deref())?;
    Ok(GrpcTarget {
        tls: parsed.scheme() == "https",
        origin: parsed.origin().ascii_serialization(),
        path: format!("{prefix}{method}"),
        method_type: file.grpc_method_type(),
        metadata,
        left_out,
        needs_token,
        url,
        request,
    })
}

/// Refuses an effective auth a call cannot carry, before anything is interpolated, and
/// returns the header name an apikey writes, as written.
///
/// WSSE is admitted but not placed: its nonce and timestamp belong to the call.
fn admit_auth(prepared: &PreparedRequest) -> Result<Option<String>, ResolveError> {
    let mode = prepared.auth_mode();
    let placement = prepared.auth_placement();
    match (mode, placement) {
        (_, Some(AuthPlacement::Query)) => Err(ResolveError::GrpcUnsupportedAuth {
            mode: format!("{mode} (query)"),
        }),
        ("apikey", Some(AuthPlacement::Header(name))) => Ok(Some(name)),
        ("none" | "basic" | "bearer" | "apikey" | "oauth2" | "wsse", _) => Ok(None),
        (mode, _) => Err(ResolveError::GrpcUnsupportedAuth {
            mode: mode.to_owned(),
        }),
    }
}

/// The call's metadata from the resolved headers, and the inherited reserved names left out.
///
/// A reserved name the item sets itself, or its apikey auth writes, is refused; a header
/// inherited is dropped, so a header an HTTP-minded collection sets never blocks a call.
fn call_metadata(
    file: &RequestFile,
    vars: &VarContext,
    request: &ResolvedRequest,
    auth_header: Option<&str>,
) -> Result<(Vec<GrpcMetadata>, Vec<String>), ResolveError> {
    let own = file.headers().into_iter().filter(|row| row.enabled);
    for written in own
        .map(|row| row.name)
        .chain(auth_header.map(str::to_owned))
    {
        let name = expand_text(file, vars, &written)?.0.to_ascii_lowercase();
        if is_reserved(&name) {
            return Err(ResolveError::GrpcReservedMetadata { name });
        }
    }
    let mut metadata = Vec::new();
    let mut left_out = Vec::new();
    for (name, value) in request.headers() {
        let name = name.to_ascii_lowercase();
        if is_reserved(&name) {
            left_out.push(name);
            continue;
        }
        let value = if name.ends_with("-bin") {
            match BIN.decode(value) {
                Ok(bytes) => GrpcMetadataValue::Binary(bytes),
                Err(_) => return Err(ResolveError::GrpcBinaryMetadata { name }),
            }
        } else {
            GrpcMetadataValue::Text(value.clone())
        };
        metadata.push(GrpcMetadata { name, value });
    }
    Ok((metadata, left_out))
}

/// Whether the transport owns `name` (lowercased): the content type, `te`, every `grpc-`
/// name and the HTTP/2 pseudo-headers.
fn is_reserved(name: &str) -> bool {
    name == "content-type" || name == "te" || name.starts_with("grpc-") || name.starts_with(':')
}

/// The method as `/package.Service/Method`, its leading `/` optional as written; never
/// interpolated, so a placeholder is kept as text.
fn rpc_path(method: &str) -> Result<String, ResolveError> {
    let trimmed = js::js_trim(method);
    if trimmed.is_empty() {
        return Err(ResolveError::GrpcNoMethod);
    }
    let bare = trimmed.strip_prefix('/').unwrap_or(trimmed);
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
