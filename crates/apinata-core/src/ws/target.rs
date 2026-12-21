//! Resolving a WebSocket item to its handshake target and its saved messages.

use std::fmt;
use std::time::Duration;

use crate::context::VarContext;
use crate::error::ResolveError;
use crate::hidden_place::{HiddenClass, HiddenFinding, HiddenPlace};
use crate::request::{RequestFile, RequestKind};
#[cfg(test)]
use crate::resolve::hidden_found;
use crate::resolve::{
    ResolvedRequest, Warning, expand_text_found, prepare_unchecked, resolve_prepared,
    session_warnings,
};
use crate::session_log::Redactor;
use crate::subscription::handshake::offered;

/// The handshake timeout when neither the item nor the context names one.
const DEFAULT_HANDSHAKE: Duration = Duration::from_secs(30);

/// A WebSocket item resolved for connecting: the handshake request and the session settings.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct WsTarget {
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

    /// Every value the session must never show: sensitive variables, auth secrets and the
    /// tokens derived from them, for a shell that masks its own text as the session does.
    pub fn hidden_values(&self) -> Vec<String> {
        hidden_values(&self.request)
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
}

/// A saved message with its data resolved against the variables in force at send time.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct WsOutgoing {
    title: Option<String>,
    message_type: String,
    data: String,
    hidden: Vec<String>,
    found: Vec<HiddenFinding>,
}

// The payload and hidden values may be secrets, so Debug shows only the payload length.
impl fmt::Debug for WsOutgoing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WsOutgoing")
            .field("title", &self.title)
            .field("message_type", &self.message_type)
            .field("data_len", &self.data.len())
            .finish_non_exhaustive()
    }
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

    /// An outgoing message with these parts, its direction controls found with no variable
    /// to name. Every message the crate sends is built through [`Self::checked`].
    #[cfg(test)]
    pub(crate) fn new(
        title: Option<String>,
        message_type: String,
        data: String,
        hidden: Vec<String>,
    ) -> WsOutgoing {
        let found = hidden_found(&data, HiddenPlace::Message, HiddenClass::Direction);
        WsOutgoing::checked(title, message_type, data, hidden, found)
    }

    /// An outgoing message whose findings were made as it was expanded.
    pub(crate) fn checked(
        title: Option<String>,
        message_type: String,
        data: String,
        hidden: Vec<String>,
        found: Vec<HiddenFinding>,
    ) -> WsOutgoing {
        WsOutgoing {
            title,
            message_type,
            data,
            hidden,
            found,
        }
    }

    /// The sensitive values the data took, to scrub from anything shown.
    pub(crate) fn hidden(&self) -> &[String] {
        &self.hidden
    }

    /// The hidden characters the data holds, not yet masked.
    pub(crate) fn found(&self) -> &[HiddenFinding] {
        &self.found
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
        url: ws_shown(&request, &hidden_values(&request)),
        protocols: offered(request.headers()),
        handshake_timeout,
        keep_alive: (settings.keep_alive_interval > 0)
            .then(|| Duration::from_millis(settings.keep_alive_interval)),
        request,
    })
}

/// The URL of `request` with userinfo dropped and every hidden value redacted in whatever form
/// the URL spells it, then shown as `ws` or `wss`. The rest of the query stays readable.
pub(crate) fn ws_shown(request: &ResolvedRequest, hidden: &[String]) -> String {
    let mask = Redactor::new(hidden).with_urls(request.url_mask());
    let hidden = mask.redact_url(request.url());
    match hidden.split_once(':') {
        Some(("http", rest)) => format!("ws:{rest}"),
        Some(("https", rest)) => format!("wss:{rest}"),
        _ => hidden,
    }
}

/// Every value the handshake request carries that a session must never show: sensitive
/// variables, auth secrets and the credentials derived from them.
pub(crate) fn hidden_values(request: &ResolvedRequest) -> Vec<String> {
    let mut hidden = request.sensitive_values().to_vec();
    hidden.extend_from_slice(request.auth_secrets());
    hidden.extend_from_slice(request.derived());
    hidden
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
    let (data, hidden, found) = expand_message(file, vars, &message.data)?;
    let title = (!message.title.is_empty()).then_some(message.title);
    Ok(WsOutgoing::checked(
        title,
        message.message_type,
        data,
        hidden,
        found,
    ))
}

/// Expands a message's `text`, finding its direction controls; joiners and the like are
/// ordinary in free text.
pub(crate) fn expand_message(
    file: &RequestFile,
    vars: &VarContext,
    text: &str,
) -> Result<(String, Vec<String>, Vec<HiddenFinding>), ResolveError> {
    expand_text_found(
        file,
        vars,
        text,
        HiddenPlace::Message,
        HiddenClass::Direction,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Collection, ContextOptions};

    #[test]
    fn hidden_values_hold_a_sensitive_header_and_a_literal_auth_secret() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let root = "opencollection: \"1.0.0\"\ninfo:\n  name: t\n";
        let item = "info:\n  name: w\n  type: websocket\nwebsocket:\n  url: ws://127.0.0.1:1/\n  headers:\n    - name: X-Key\n      value: \"{{token}}\"\n  auth:\n    type: apikey\n    key: k\n    value: s3cr3tv4lue\n    placement: query\n";
        std::fs::write(dir.path().join("opencollection.yml"), root).expect("write");
        std::fs::write(dir.path().join("w.yml"), item).expect("write");
        let c = Collection::open(dir.path()).expect("opens");
        let options = ContextOptions::new().sensitive_env_var("token", "t0ken-value");
        let vars = VarContext::new(&c, options).expect("context");
        let file = RequestFile::load(dir.path().join("w.yml")).expect("loads");
        let target = prepare_ws(&file, &vars).expect("resolves");
        let hidden = hidden_values(target.request());
        for value in ["t0ken-value", "s3cr3tv4lue"] {
            assert!(hidden.iter().any(|h| h == value), "{value}: {hidden:?}");
        }
    }

    #[test]
    fn a_shell_reads_every_hidden_value_including_a_bearer_token() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let root = "opencollection: \"1.0.0\"\ninfo:\n  name: t\n";
        let item = "info:\n  name: w\n  type: websocket\nwebsocket:\n  url: ws://127.0.0.1:1/\n  headers:\n    - name: X-Key\n      value: \"{{token}}\"\n  auth:\n    type: bearer\n    token: b34rer-t0ken\n";
        std::fs::write(dir.path().join("opencollection.yml"), root).expect("write");
        std::fs::write(dir.path().join("w.yml"), item).expect("write");
        let c = Collection::open(dir.path()).expect("opens");
        let options = ContextOptions::new().sensitive_env_var("token", "t0ken-value");
        let vars = VarContext::new(&c, options).expect("context");
        let file = RequestFile::load(dir.path().join("w.yml")).expect("loads");
        let target = prepare_ws(&file, &vars).expect("resolves");
        assert_eq!(target.hidden_values(), hidden_values(target.request()));
        for value in ["t0ken-value", "b34rer-t0ken"] {
            let hidden = target.hidden_values();
            assert!(hidden.iter().any(|h| h == value), "{value}: {hidden:?}");
        }
    }

    #[test]
    fn debug_of_an_outgoing_message_shows_neither_payload_nor_hidden_values() {
        let out = WsOutgoing::new(
            Some("login".to_string()),
            "json".to_string(),
            "{\"token\":\"s3cr3t-payload\"}".to_string(),
            vec!["s3cr3t-hidden".to_string()],
        );
        let shown = format!("{out:?}");
        assert!(!shown.contains("s3cr3t"), "{shown}");
        assert!(shown.contains("login") && shown.contains("json"), "{shown}");
    }
}
