//! Resolving a Socket.IO item to its handshake target and its emits.

use std::fmt;
use std::time::Duration;

use serde_json::Value;
use url::Url;

use crate::execute::error_urls::ErrorUrls;

use crate::context::VarContext;
use crate::error::ResolveError;
use crate::hidden_at::json_hidden_suffix;
use crate::hidden_place::{HiddenClass, HiddenFinding, HiddenPlace};
use crate::request::{RequestFile, RequestKind};
use crate::resolve::{
    ResolvedRequest, Warning, expand_text, expand_text_found, prepare_unchecked, resolve_prepared,
    session_warnings,
};
use crate::ws::target::{hidden_values, ws_shown};

/// The handshake timeout when neither the item nor the context names one.
const DEFAULT_HANDSHAKE: Duration = Duration::from_secs(30);
/// The acknowledgement timeout when the item sets none.
const DEFAULT_ACK: Duration = Duration::from_secs(10);
/// Event names Socket.IO reserves, which a client may not emit.
const RESERVED: [&str; 6] = [
    "connect",
    "connect_error",
    "disconnect",
    "disconnecting",
    "newListener",
    "removeListener",
];

/// A Socket.IO item resolved for connecting: the handshake request and the session settings.
#[derive(Clone)]
#[non_exhaustive]
pub struct SioTarget {
    file: RequestFile,
    request: ResolvedRequest,
    url: String,
    handshake_timeout: Duration,
    namespace: String,
    connect_auth: Option<Value>,
    ack_timeout: Duration,
    extra_hidden: Vec<String>,
}

// The auth and the request may hold secrets, so Debug shows only the settings.
impl fmt::Debug for SioTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SioTarget")
            .field("url", &self.url)
            .field("namespace", &self.namespace)
            .field("handshake_timeout", &self.handshake_timeout)
            .field("ack_timeout", &self.ack_timeout)
            .finish_non_exhaustive()
    }
}

impl SioTarget {
    /// The `ws` or `wss` URL as shown, with every hidden value redacted.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// The handshake request: a `GET` to the `http` or `https` engine URL, timed by the
    /// handshake timeout.
    pub fn request(&self) -> &ResolvedRequest {
        &self.request
    }

    /// How long the handshake may take.
    pub fn handshake_timeout(&self) -> Duration {
        self.handshake_timeout
    }

    /// The namespace to connect to.
    pub fn namespace(&self) -> &str {
        &self.namespace
    }

    /// How long an emit waits for its acknowledgement.
    pub fn ack_timeout(&self) -> Duration {
        self.ack_timeout
    }

    /// Every value the session must never show: the request's, what the path, namespace and
    /// connect auth expanded from sensitive variables, and the auth's string values.
    pub fn hidden_values(&self) -> Vec<String> {
        let mut hidden = hidden_values(&self.request);
        hidden.extend(self.extra_hidden.iter().cloned());
        hidden
    }

    /// What the resolved handshake request does not honour or should be looked at, as an
    /// HTTP send reports it; never that scripts or actions did not run, which the session kind decides.
    pub fn warnings(&self) -> Vec<Warning> {
        session_warnings(&self.request, &[], &self.hidden_values())
    }

    /// The item this target was resolved from.
    pub(crate) fn file(&self) -> &RequestFile {
        &self.file
    }

    /// The connect auth object, when the item has one.
    pub(crate) fn connect_auth(&self) -> Option<&Value> {
        self.connect_auth.as_ref()
    }
}

/// Where an emit comes from: a saved message by index, or text typed at the prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum EmitSource {
    /// The saved message at this index.
    Saved(usize),
    /// An event typed ad hoc; `args` is JSON array text.
    AdHoc {
        /// The event name.
        event: String,
        /// The arguments as a JSON array in text; blank means none.
        args: String,
        /// Whether to wait for the server's acknowledgement.
        ack: bool,
    },
}

/// An emit with its variables resolved at send time.
#[derive(Clone, PartialEq)]
#[non_exhaustive]
pub struct SioOutgoing {
    title: Option<String>,
    event: String,
    values: Vec<Value>,
    args: String,
    ack: bool,
    hidden: Vec<String>,
    found: Vec<HiddenFinding>,
}

// The arguments and hidden values may be secrets, so Debug shows only the arguments' length.
impl fmt::Debug for SioOutgoing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SioOutgoing")
            .field("title", &self.title)
            .field("ack", &self.ack)
            .field("args_len", &self.args.len())
            .finish_non_exhaustive()
    }
}

impl SioOutgoing {
    /// The message title; `None` for an ad hoc emit.
    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    /// The event name.
    pub fn event(&self) -> &str {
        &self.event
    }

    /// The arguments as a compact JSON array.
    pub fn args(&self) -> &str {
        &self.args
    }

    /// Whether the server's acknowledgement is awaited.
    pub fn ack(&self) -> bool {
        self.ack
    }

    /// The arguments, one value each.
    pub(crate) fn values(&self) -> &[Value] {
        &self.values
    }

    /// The sensitive values the emit took, to scrub from anything shown.
    pub(crate) fn hidden(&self) -> &[String] {
        &self.hidden
    }

    /// The hidden characters the event name and arguments hold, not yet masked.
    pub(crate) fn found(&self) -> &[HiddenFinding] {
        &self.found
    }
}

/// Resolves a Socket.IO item to its handshake target.
///
/// Fails with [`ResolveError::NotSocketIo`] for any other kind, with [`ResolveError::InvalidSioPath`],
/// [`ResolveError::InvalidNamespace`] or [`ResolveError::InvalidConnectAuth`] for a bad setting,
/// and with the errors of [`resolve`](crate::resolve) otherwise. The first failure wins.
pub fn prepare_sio(file: &RequestFile, vars: &VarContext) -> Result<SioTarget, ResolveError> {
    if file.kind() != RequestKind::SocketIo {
        return Err(ResolveError::NotSocketIo { kind: file.kind() });
    }
    let hint = |e: ResolveError| e.with_hint(|name| vars.undefined_hint(file, name));
    let settings = file.sio_settings();
    // Zero means unset, so the context's default applies, and a handshake is never unbounded.
    let handshake_timeout = match settings.timeout {
        0 => vars.default_timeout().unwrap_or(DEFAULT_HANDSHAKE),
        ms => Duration::from_millis(ms),
    };
    let ack_timeout = match settings.ack_timeout {
        0 => DEFAULT_ACK,
        ms => Duration::from_millis(ms),
    };
    let mut prepared = prepare_unchecked(file, vars).map_err(hint)?;
    prepared.set_timeout(Some(handshake_timeout));
    let mut request = resolve_prepared(prepared, vars).map_err(hint)?;

    // Errors name the written text, never the expansion, so a secret cannot reach them.
    let written_path = file.sio_path();
    let (path, mut extra_hidden) = expand_text(file, vars, &written_path)?;
    if !path.starts_with('/') {
        return Err(ResolveError::InvalidSioPath { path: written_path });
    }
    let written_namespace = file.sio_namespace();
    let (namespace, hidden) = expand_text(file, vars, &written_namespace)?;
    extra_hidden.extend(hidden);
    if !namespace.starts_with('/') || namespace.contains(',') {
        return Err(ResolveError::InvalidNamespace {
            namespace: written_namespace,
        });
    }
    let connect_auth = match file.sio_connect_auth() {
        Some(text) => {
            let (expanded, hidden) = expand_text(file, vars, &text)?;
            extra_hidden.extend(hidden);
            let auth = parse_auth(&expanded, &extra_hidden)?;
            string_leaves(&auth, &mut extra_hidden);
            Some(auth)
        }
        None => None,
    };

    let engine = engine_url(&request, &path)?;
    request.set_sent_url(engine, &path, &extra_hidden);
    let mut hidden = hidden_values(&request);
    hidden.extend(extra_hidden.iter().cloned());
    Ok(SioTarget {
        file: file.clone(),
        url: ws_shown(&request, &hidden),
        request,
        handshake_timeout,
        namespace,
        connect_auth,
        ack_timeout,
        extra_hidden,
    })
}

/// `url` with `path` as its path and its query kept but for `EIO` and `transport`, then
/// `EIO=4&transport=websocket`; user pairs keep their written encoding.
fn engine_url(request: &ResolvedRequest, path: &str) -> Result<String, ResolveError> {
    let mut parsed = Url::parse(request.url()).map_err(|_| ResolveError::InvalidUrl {
        url: ErrorUrls::of(request).show(request.url()),
    })?;
    parsed.set_path(path);
    let kept: Vec<String> = parsed
        .query()
        .unwrap_or_default()
        .split('&')
        .filter(|pair| !pair.is_empty())
        .filter(|pair| !matches!(pair.split('=').next(), Some("EIO" | "transport")))
        .map(str::to_owned)
        .collect();
    let mut query = kept.join("&");
    if !query.is_empty() {
        query.push('&');
    }
    query.push_str("EIO=4&transport=websocket");
    parsed.set_query(Some(&query));
    Ok(parsed.into())
}

/// The connect auth text as a JSON object; the reason never quotes its content, and names a
/// hidden character the parser stopped at unless a value of `secrets` covers it.
fn parse_auth(text: &str, secrets: &[String]) -> Result<Value, ResolveError> {
    let invalid = |reason: String| ResolveError::InvalidConnectAuth { reason };
    let value: Value = serde_json::from_str(text).map_err(|e| {
        let hidden = json_hidden_suffix(text, 0..text.len(), &e, secrets);
        invalid(format!("it is not JSON: {e}{hidden}"))
    })?;
    match value {
        Value::Object(_) => Ok(value),
        _ => Err(invalid("it is not an object".to_owned())),
    }
}

/// Every string value inside `value`, which a server may echo back.
fn string_leaves(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(s) => out.push(s.clone()),
        Value::Array(items) => items.iter().for_each(|v| string_leaves(v, out)),
        Value::Object(map) => map.values().for_each(|v| string_leaves(v, out)),
        _ => {}
    }
}

/// Resolves an emit of a Socket.IO item against the variables in force at send time.
///
/// Fails with [`ResolveError::NotSocketIo`] for another kind, [`ResolveError::NoMessage`] when a
/// saved index has none, [`ResolveError::InvalidEmit`] for an empty or reserved event name or
/// arguments that are not a JSON array, and with the variable errors of [`resolve`](crate::resolve).
pub fn sio_emit(
    file: &RequestFile,
    vars: &VarContext,
    source: &EmitSource,
) -> Result<SioOutgoing, ResolveError> {
    if file.kind() != RequestKind::SocketIo {
        return Err(ResolveError::NotSocketIo { kind: file.kind() });
    }
    let (title, written_event, written_args, ack) = match source {
        EmitSource::Saved(index) => {
            let m = file
                .sio_messages()
                .into_iter()
                .nth(*index)
                .ok_or(ResolveError::NoMessage { index: *index })?;
            (
                (!m.title.is_empty()).then_some(m.title),
                m.event,
                m.args,
                m.ack,
            )
        }
        EmitSource::AdHoc { event, args, ack } => (None, event.clone(), args.clone(), *ack),
    };
    let invalid = |reason: String| ResolveError::InvalidEmit {
        event: written_event.clone(),
        reason,
    };
    // A name is matched exactly, so any hidden character in it counts; the arguments are
    // free text, where only a direction control misleads.
    let (event, mut hidden, mut found) = expand_text_found(
        file,
        vars,
        &written_event,
        HiddenPlace::EventName,
        HiddenClass::All,
    )?;
    if event.is_empty() {
        return Err(invalid("the event name is empty".to_owned()));
    }
    if RESERVED.contains(&event.as_str()) {
        return Err(invalid(format!("`{event}` is reserved by Socket.IO")));
    }
    let (text, more, in_args) = expand_text_found(
        file,
        vars,
        &written_args,
        HiddenPlace::Message,
        HiddenClass::Direction,
    )?;
    hidden.extend(more);
    found.extend(in_args);
    // The whole text is kept: a secret the trim cut through is only found in it.
    let untrimmed = text;
    let from = untrimmed.len() - untrimmed.trim_start().len();
    let text = untrimmed.trim();
    let values = if text.is_empty() {
        Vec::new()
    } else {
        match serde_json::from_str::<Value>(text) {
            Ok(Value::Array(items)) => items,
            Ok(_) => return Err(invalid("the args must be a JSON array".to_owned())),
            Err(e) => {
                let read = from..from + text.len();
                let named = json_hidden_suffix(&untrimmed, read, &e, &hidden);
                return Err(invalid(format!("the args are not JSON: {e}{named}")));
            }
        }
    };
    // A value's Display is its compact JSON, and cannot fail.
    let args = Value::Array(values.clone()).to_string();
    Ok(SioOutgoing {
        title,
        event,
        values,
        args,
        ack,
        hidden,
        found,
    })
}
