//! Resolving a gRPC item to its call target: the endpoint, the RPC path and the method type.

use std::fmt;

use base64::Engine as _;
use base64::alphabet;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use url::Url;

use crate::context::VarContext;
use crate::error::ResolveError;
use crate::grpc_edit::GrpcMethodType;
use crate::hidden_at::json_hidden_at;
use crate::hidden_place::HiddenFinding;
use crate::js;
use crate::request::{RequestFile, RequestKind};
use crate::resolve::{
    AuthPlacement, PreparedRequest, ResolvedRequest, Warning, expand_text, prepare_unchecked,
    resolve_prepared, session_warnings,
};
use crate::secret_names::MIN_CHARS;
use crate::session_log::Redactor;
use crate::ws::target::{expand_message, hidden_values};

/// Standard base64 that reads a `-bin` value with or without its padding.
const BIN: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

/// A metadata value as it goes on the wire.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum GrpcMetadataValue {
    /// An ASCII value, sent as written.
    Text(String),
    /// The decoded bytes of a `-bin` entry.
    Binary(Vec<u8>),
}

/// One metadata entry of a call.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct GrpcMetadata {
    /// The name, lowercased.
    pub name: String,
    /// The value to send.
    pub value: GrpcMetadataValue,
}

/// A gRPC item resolved for calling: where the call goes and what it carries.
#[derive(Clone)]
#[non_exhaustive]
pub struct GrpcTarget {
    request: ResolvedRequest,
    file: RequestFile,
    /// The context the target was resolved in, so a call can fetch its token and re-resolve.
    vars: VarContext,
    rpc: String,
    url: String,
    tls: bool,
    origin: String,
    path: String,
    method_type: Option<GrpcMethodType>,
    metadata: Vec<GrpcMetadata>,
    left_out: Vec<String>,
    needs_token: bool,
    /// The templates the target was resolved from, so a token refresh keeps a hook's edits.
    prepared: PreparedRequest,
    /// The values [`GrpcTarget::add_hidden`] joined, kept for a re-resolved target.
    added: Vec<String>,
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

    /// Whether the target names a method; false for [`prepare_grpc_connection`]'s.
    pub fn has_method(&self) -> bool {
        !self.rpc.is_empty()
    }

    /// The streaming shape the item names, if any.
    pub fn method_type(&self) -> Option<GrpcMethodType> {
        self.method_type
    }

    /// Every value the call must never show: sensitive variables, auth secrets and the tokens
    /// derived from them, for a shell that masks its own text as the session does.
    pub fn hidden_values(&self) -> Vec<String> {
        let mut hidden = hidden_values(&self.request);
        // A `-bin` value goes on the wire as base64 without padding, so a padded base64 secret
        // is also hidden in that form, unless it is too short to mask without hitting other text.
        let unpadded: Vec<String> = hidden
            .iter()
            .filter(|value| value.ends_with('=') && BIN.decode(value.as_str()).is_ok())
            .map(|value| value.trim_end_matches('='))
            .filter(|bare| bare.chars().count() >= MIN_CHARS)
            .filter(|bare| !hidden.iter().any(|value| value == bare))
            .map(str::to_owned)
            .collect();
        hidden.extend(unpadded);
        hidden
    }

    /// What the resolved call's request does not honour or should be looked at, as an
    /// HTTP send reports it; never that scripts or actions did not run, which the session kind decides.
    pub fn warnings(&self) -> Vec<Warning> {
        session_warnings(&self.request, &[], &self.hidden_values())
    }

    /// Joins `values` (what scripts read) to the values the call hides, and shows the URL
    /// again with them masked.
    pub(crate) fn add_hidden(&mut self, values: &[String]) {
        let written_host = self.prepared.written_host();
        self.request.add_ordinary(&self.file, &self.vars, values);
        self.request.add_sensitive_values(values, &written_host);
        self.url = shown_url(&self.request);
        for value in values {
            if !self.added.contains(value) {
                self.added.push(value.clone());
            }
        }
    }

    /// The target resolved again from its templates, as a fresh token needs, keeping the
    /// values joined by [`GrpcTarget::add_hidden`].
    pub(crate) fn re_resolved(&self) -> Result<GrpcTarget, ResolveError> {
        let (file, vars, prepared) = (&self.file, &self.vars, self.prepared.clone());
        let mut fresh = resolve_from(file, vars, prepared, Some(self.rpc.clone()))?;
        fresh.add_hidden(&self.added);
        Ok(fresh)
    }

    /// The resolved request the call's hops are sent from.
    pub(crate) fn request(&self) -> &ResolvedRequest {
        &self.request
    }

    /// The method as `/package.Service/Method`, without the URL's path prefix.
    pub(crate) fn rpc(&self) -> &str {
        &self.rpc
    }

    /// The item the target was resolved from, for resolving its messages at send time.
    pub(crate) fn file(&self) -> &RequestFile {
        &self.file
    }

    /// The context the target was resolved in.
    pub(crate) fn vars(&self) -> &VarContext {
        &self.vars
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

// Debug never prints a metadata value, a message body or a hidden value: a credential or a
// sensitive variable may sit in any of them, and Debug output ends up in logs and panics.
impl fmt::Debug for GrpcMetadataValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GrpcMetadataValue::Text(text) => write!(f, "Text(<{} bytes>)", text.len()),
            GrpcMetadataValue::Binary(bytes) => write!(f, "Binary(<{} bytes>)", bytes.len()),
        }
    }
}

impl fmt::Debug for GrpcMetadata {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GrpcMetadata")
            .field("name", &self.name)
            .field("value", &self.value)
            .finish()
    }
}

impl fmt::Debug for GrpcTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // A sensitive variable may have built the host or the path prefix, so hide both whole.
        let shown = |part: &str| {
            if self.request.sensitive_values().is_empty() {
                part.to_owned()
            } else {
                "<redacted>".to_owned()
            }
        };
        let names: Vec<&str> = self.metadata.iter().map(|m| m.name.as_str()).collect();
        f.debug_struct("GrpcTarget")
            .field("url", &self.url)
            .field("tls", &self.tls)
            .field("origin", &shown(&self.origin))
            .field("path", &shown(&self.path))
            .field("method_type", &self.method_type)
            .field("metadata", &names)
            .field("left_out", &self.left_out)
            .field("needs_token", &self.needs_token)
            .finish()
    }
}

impl fmt::Debug for GrpcOutgoing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GrpcOutgoing")
            .field("title", &self.title)
            .field("json_bytes", &self.json.len())
            .field("hidden", &self.hidden.len())
            .finish()
    }
}

/// One saved message resolved for sending, its JSON checked.
#[derive(Clone)]
#[non_exhaustive]
pub struct GrpcOutgoing {
    index: usize,
    title: String,
    json: String,
    hidden: Vec<String>,
    found: Vec<HiddenFinding>,
}

impl GrpcOutgoing {
    /// The message title, `message N` when the file leaves it blank.
    pub fn title(&self) -> &str {
        &self.title
    }

    /// The resolved text, checked as JSON and otherwise unchanged; `{}` for a blank message.
    pub fn json(&self) -> &str {
        &self.json
    }

    /// The saved message's zero-based index; 0 for a typed one.
    pub(crate) fn index(&self) -> usize {
        self.index
    }

    /// The sensitive values expanded into the message, for the call's log to mask.
    pub(crate) fn hidden(&self) -> &[String] {
        &self.hidden
    }

    /// The direction controls the JSON holds, not yet masked.
    pub(crate) fn found(&self) -> &[HiddenFinding] {
        &self.found
    }
}

/// Resolves the saved message at `index` to JSON text, one at a time so an unused broken
/// message never blocks a call.
///
/// Fails with [`ResolveError::NotGrpc`] for any other kind, [`ResolveError::NoMessage`] past
/// the last message, [`ResolveError::UndefinedVariable`] for an unknown variable and
/// [`ResolveError::GrpcMessageJson`] when the expanded text is not JSON. Whether the JSON must
/// be an object depends on the method's input type, so the call checks that when it sends.
pub fn grpc_message(
    file: &RequestFile,
    vars: &VarContext,
    index: usize,
) -> Result<GrpcOutgoing, ResolveError> {
    if file.kind() != RequestKind::Grpc {
        return Err(ResolveError::NotGrpc { kind: file.kind() });
    }
    let message = file
        .grpc_messages()
        .into_iter()
        .nth(index)
        .ok_or(ResolveError::NoMessage { index })?;
    outgoing(file, vars, index, message.title, &message.message)
}

/// Resolves a typed message's `text` against `file` as a saved one is, titled `typed`; its
/// errors name index 0, since a typed message has no place in the file.
pub(crate) fn outgoing_text(
    file: &RequestFile,
    vars: &VarContext,
    text: &str,
) -> Result<GrpcOutgoing, ResolveError> {
    outgoing(file, vars, 0, "typed".to_owned(), text)
}

/// Expands `raw` and checks the result is JSON, a blank message becoming `{}`.
fn outgoing(
    file: &RequestFile,
    vars: &VarContext,
    index: usize,
    title: String,
    raw: &str,
) -> Result<GrpcOutgoing, ResolveError> {
    let (text, hidden, found) = expand_message(file, vars, raw)?;
    // The check runs on the expanded text, and its error carries only the title, so a secret
    // that breaks the JSON never reaches the message.
    let json = if js::js_trim(&text).is_empty() {
        "{}".to_owned()
    } else if let Err(e) = serde_json::from_str::<serde::de::IgnoredAny>(&text) {
        return Err(ResolveError::GrpcMessageJson {
            index,
            title,
            hidden: json_hidden_at(&text, &e, &hidden),
        });
    } else {
        text
    };
    Ok(GrpcOutgoing {
        index,
        title,
        json,
        hidden,
        found,
    })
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
    resolve_target(file, vars, Some(method))
}

/// Resolves a gRPC item's connection side (URL rules, TLS, metadata, auth) without reading
/// its method, for loading a schema before a method is picked.
///
/// Fails as [`prepare_grpc`] does, except that it never returns [`ResolveError::GrpcNoMethod`]
/// or [`ResolveError::GrpcInvalidMethod`]. The target cannot be called: `call_grpc` refuses it.
pub fn prepare_grpc_connection(
    file: &RequestFile,
    vars: &VarContext,
) -> Result<GrpcTarget, ResolveError> {
    if file.kind() != RequestKind::Grpc {
        return Err(ResolveError::NotGrpc { kind: file.kind() });
    }
    resolve_target(file, vars, None)
}

/// [`prepare_grpc`] from `prepared`, the item's templates as a before-call-start hook left
/// them, in place of the file's own.
pub(crate) fn prepare_grpc_edited(
    file: &RequestFile,
    vars: &VarContext,
    prepared: PreparedRequest,
) -> Result<GrpcTarget, ResolveError> {
    let method = rpc_path(&file.grpc_method())?;
    resolve_from(file, vars, prepared, Some(method))
}

/// [`prepare_grpc_connection`] from `prepared`, as [`prepare_grpc_edited`] reads it.
pub(crate) fn prepare_grpc_connection_edited(
    file: &RequestFile,
    vars: &VarContext,
    prepared: PreparedRequest,
) -> Result<GrpcTarget, ResolveError> {
    resolve_from(file, vars, prepared, None)
}

/// The shared body of both prepares; without a method the RPC is empty and the path is the
/// URL's prefix alone.
fn resolve_target(
    file: &RequestFile,
    vars: &VarContext,
    method: Option<String>,
) -> Result<GrpcTarget, ResolveError> {
    let hint = |e: ResolveError| e.with_hint(|name| vars.undefined_hint(file, name));
    let prepared = prepare_unchecked(file, vars).map_err(hint)?;
    resolve_from(file, vars, prepared, method)
}

/// Resolves the call target from the item's prepared templates.
fn resolve_from(
    file: &RequestFile,
    vars: &VarContext,
    prepared: PreparedRequest,
    method: Option<String>,
) -> Result<GrpcTarget, ResolveError> {
    let method = method.unwrap_or_default();
    let hint = |e: ResolveError| e.with_hint(|name| vars.undefined_hint(file, name));
    let auth_header = admit_auth(&prepared)?;
    // A missing OAuth 2 token is fetched by the call, so the target is resolved without auth.
    let (request, needs_token) = match resolve_prepared(prepared.clone(), vars) {
        Err(ResolveError::OAuth2NoToken { .. }) => (
            resolve_prepared(prepared.clone().without_auth(), vars).map_err(hint)?,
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
        rpc: method,
        file: file.clone(),
        vars: vars.clone(),
        method_type: file.grpc_method_type(),
        metadata,
        left_out,
        needs_token,
        url,
        request,
        prepared,
        added: Vec::new(),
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
            GrpcMetadataValue::Binary(binary_value(&name, value)?)
        } else {
            GrpcMetadataValue::Text(value.clone())
        };
        metadata.push(GrpcMetadata { name, value });
    }
    Ok((metadata, left_out))
}

/// The bytes a `-bin` entry `name` (lowercased) carries, decoded from `value` as base64 with or
/// without padding; the one rule both the call and an editor's mark apply.
pub(crate) fn binary_value(name: &str, value: &str) -> Result<Vec<u8>, ResolveError> {
    BIN.decode(value)
        .map_err(|_| ResolveError::GrpcBinaryMetadata {
            name: name.to_owned(),
        })
}

/// Whether the transport owns `name` (lowercased): the content type, `te`, every `grpc-`
/// name, the HTTP/2 pseudo-headers and the connection headers HTTP/2 forbids.
pub(crate) fn is_reserved(name: &str) -> bool {
    matches!(
        name,
        "content-type"
            | "te"
            | "connection"
            | "keep-alive"
            | "proxy-connection"
            | "transfer-encoding"
            | "upgrade"
    ) || name.starts_with("grpc-")
        || name.starts_with(':')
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
    let mut hidden = Redactor::new(&hidden_values(request))
        .with_urls(request.url_mask())
        .redact_url(request.url());
    // Parsing adds a root path the user never wrote; a gRPC URL is shown as its origin then.
    let bare = Url::parse(request.url())
        .is_ok_and(|u| u.path() == "/" && u.query().is_none() && u.fragment().is_none());
    if bare && hidden.ends_with('/') {
        hidden.pop();
    }
    match hidden.split_once(':') {
        Some(("http", rest)) => format!("grpc:{rest}"),
        Some(("https", rest)) => format!("grpcs:{rest}"),
        _ => hidden,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Collection, ContextOptions};

    /// The hidden values of a target whose `tok-bin` metadata is the sensitive `pw`.
    fn hidden_with(pw: &str) -> Vec<String> {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let root = "opencollection: \"1.0.0\"\ninfo:\n  name: t\n";
        let item = "info:\n  name: g\n  type: grpc\ngrpc:\n  url: grpc://127.0.0.1:1\n  method: /p.S/M\n  metadata:\n    - name: x-key\n      value: \"{{pw}}\"\n";
        std::fs::write(dir.path().join("opencollection.yml"), root).expect("write");
        std::fs::write(dir.path().join("g.yml"), item).expect("write");
        let c = Collection::open(dir.path()).expect("opens");
        let options = ContextOptions::new().sensitive_env_var("pw", pw);
        let vars = VarContext::new(&c, options).expect("context");
        let file = RequestFile::load(dir.path().join("g.yml")).expect("loads");
        prepare_grpc(&file, &vars).expect("target").hidden_values()
    }

    #[test]
    fn a_padded_base64_secret_is_also_hidden_without_its_padding() {
        assert_eq!(hidden_with("c2VjcmV0IQ=="), ["c2VjcmV0IQ==", "c2VjcmV0IQ"]);
    }

    #[test]
    fn an_unpadded_form_under_four_characters_is_not_hidden() {
        assert_eq!(hidden_with("QQ=="), ["QQ=="]);
    }

    #[test]
    fn a_value_that_is_not_base64_keeps_its_trailing_equals() {
        assert_eq!(hidden_with("key="), ["key="]);
        assert_eq!(hidden_with("password=="), ["password=="]);
    }

    #[test]
    fn a_sensitive_value_in_a_message_is_kept_for_masking() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let root = "opencollection: \"1.0.0\"\ninfo:\n  name: t\n";
        let item = "info:\n  name: g\n  type: grpc\ngrpc:\n  url: grpc://127.0.0.1:1\n  method: /p.S/M\n  message:\n    - title: one\n      message: '{\"k\": \"{{pw}}\"}'\n";
        std::fs::write(dir.path().join("opencollection.yml"), root).expect("write");
        std::fs::write(dir.path().join("g.yml"), item).expect("write");
        let c = Collection::open(dir.path()).expect("opens");
        let options = ContextOptions::new().sensitive_env_var("pw", "s3cr3t-value");
        let vars = VarContext::new(&c, options).expect("context");
        let file = RequestFile::load(dir.path().join("g.yml")).expect("loads");
        let message = grpc_message(&file, &vars, 0).expect("resolves");
        assert_eq!(message.hidden(), ["s3cr3t-value"]);
    }
}
