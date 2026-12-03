//! Resolving a WebSocket item to its handshake target and its saved messages.

use std::time::Duration;

use url::Url;

use crate::context::VarContext;
use crate::error::ResolveError;
use crate::request::{RequestFile, RequestKind};
use crate::resolve::{
    ResolvedRequest, expand_text, prepare_unchecked, redact_url, resolve_prepared,
};
use crate::subscription::handshake::offered;

/// The handshake timeout when neither the item nor the context names one.
const DEFAULT_HANDSHAKE: Duration = Duration::from_secs(30);

/// A WebSocket item resolved for connecting: the handshake request and the session settings.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct WsTarget {
    #[expect(dead_code, reason = "connect reads it")]
    file: RequestFile,
    request: ResolvedRequest,
    url: String,
    protocols: Vec<String>,
    handshake_timeout: Duration,
    keep_alive: Option<Duration>,
}

impl WsTarget {
    /// The `ws` or `wss` URL as shown, with sensitive parts redacted.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// The handshake request: a `GET` to the `http` or `https` URL, timed by the handshake timeout.
    pub fn request(&self) -> &ResolvedRequest {
        &self.request
    }

    /// The subprotocols the resolved headers offer.
    pub fn protocols(&self) -> &[String] {
        &self.protocols
    }

    /// How long the handshake may take.
    pub fn handshake_timeout(&self) -> Duration {
        self.handshake_timeout
    }

    /// The ping interval, when the item sets one above zero.
    pub fn keep_alive(&self) -> Option<Duration> {
        self.keep_alive
    }

    /// The item this target was resolved from.
    #[expect(dead_code, reason = "connect reads it")]
    pub(crate) fn file(&self) -> &RequestFile {
        &self.file
    }
}

/// A saved message with its data resolved against the variables in force at send time.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct WsOutgoing {
    title: Option<String>,
    message_type: String,
    data: String,
    hidden: Vec<String>,
}

impl WsOutgoing {
    /// The message title; `None` for the flat form's untitled message.
    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    /// The message type as written: `text`, `json`, `xml` and so on.
    pub fn message_type(&self) -> &str {
        &self.message_type
    }

    /// The resolved payload.
    pub fn data(&self) -> &str {
        &self.data
    }

    /// An outgoing message with these parts.
    pub(crate) fn new(
        title: Option<String>,
        message_type: String,
        data: String,
        hidden: Vec<String>,
    ) -> WsOutgoing {
        WsOutgoing {
            title,
            message_type,
            data,
            hidden,
        }
    }

    /// The sensitive values the data took, to scrub from anything shown.
    #[expect(dead_code, reason = "the session scrubs with it")]
    pub(crate) fn hidden(&self) -> &[String] {
        &self.hidden
    }
}

/// Resolves a WebSocket item to its handshake target.
///
/// Fails with [`ResolveError::NotWebsocket`] for any other kind, and with the errors of
/// [`resolve`](crate::resolve) otherwise, including [`ResolveError::InvalidUrl`] for a scheme
/// other than `ws`, `wss`, `http` or `https`.
pub fn prepare_ws(file: &RequestFile, vars: &VarContext) -> Result<WsTarget, ResolveError> {
    if file.kind() != RequestKind::Websocket {
        return Err(ResolveError::NotWebsocket { kind: file.kind() });
    }
    let hint = |e: ResolveError| e.with_hint(|name| vars.undefined_hint(file, name));
    let settings = file.ws_settings();
    // Zero means unset, so the context's default applies, and a handshake is never unbounded.
    let handshake_timeout = match settings.timeout {
        0 => vars.default_timeout().unwrap_or(DEFAULT_HANDSHAKE),
        ms => Duration::from_millis(ms),
    };
    let mut prepared = prepare_unchecked(file, vars).map_err(hint)?;
    prepared.set_timeout(Some(handshake_timeout));
    let request = resolve_prepared(prepared, vars).map_err(hint)?;
    Ok(WsTarget {
        file: file.clone(),
        url: shown_url(&request),
        protocols: offered(request.headers()),
        handshake_timeout,
        keep_alive: (settings.keep_alive_interval > 0)
            .then(|| Duration::from_millis(settings.keep_alive_interval)),
        request,
    })
}

/// The `ws` or `wss` form of the handshake URL with any userinfo dropped and every sensitive
/// value hidden. The query stays readable, as the item shows it.
fn shown_url(request: &ResolvedRequest) -> String {
    let Ok(mut url) = Url::parse(request.url()) else {
        return redact_url(request.url());
    };
    let _ = url.set_username("");
    let _ = url.set_password(None);
    let text = url.as_str();
    let mut shown = match url.scheme() {
        "http" => format!("ws{}", &text[4..]),
        "https" => format!("wss{}", &text[5..]),
        _ => text.to_owned(),
    };
    for secret in request.sensitive_values() {
        shown = shown.replace(secret.as_str(), "<redacted>");
    }
    shown
}

/// Resolves the saved message at `index` of a WebSocket item.
///
/// Fails with [`ResolveError::NoMessage`] when there is none, and with the variable errors of
/// [`resolve`](crate::resolve) when its data cannot be expanded.
pub fn ws_message(
    file: &RequestFile,
    vars: &VarContext,
    index: usize,
) -> Result<WsOutgoing, ResolveError> {
    let message = file
        .ws_messages()
        .into_iter()
        .nth(index)
        .ok_or(ResolveError::NoMessage { index })?;
    let (data, hidden) = expand_text(file, vars, &message.data)?;
    let title = (!message.title.is_empty()).then_some(message.title);
    Ok(WsOutgoing::new(title, message.message_type, data, hidden))
}
