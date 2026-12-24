//! The pieces rmcp is driven with: a transport wrapper that logs every JSON-RPC message, the
//! client handler that refuses the server's requests, and the classification of rmcp's errors.

use std::sync::Arc;

use rmcp::model::{
    ClientCapabilities, ClientConfig, ClientResult, ErrorCode, Implementation, ProtocolVersion,
    ServerNotification, ServerRequest,
};
use rmcp::service::{
    ClientInitializeError, NotificationContext, RequestContext, RxJsonRpcMessage, Service,
    ServiceError, TxJsonRpcMessage,
};
use rmcp::transport::Transport;
use rmcp::transport::streamable_http_client::StreamableHttpError;
use rmcp::{ErrorData, RoleClient};
use serde_json::Value;

use super::event::{McpDirection, McpEventKind, McpLog};
use super::types::McpError;
use crate::connect_hint::ReachFailure;
use crate::execute::connect_cause;
use crate::session_log::Redactor;
use crate::url_mask::UrlMask;

/// A transport that records each message in the session log before passing it on.
pub(crate) struct Logged<T> {
    inner: T,
    log: Arc<McpLog>,
}

/// `message` as compact JSON with its `method` and whether it carries an `id`.
fn describe<M: serde::Serialize>(message: &M) -> (String, Option<String>, bool) {
    let value = serde_json::to_value(message).unwrap_or(Value::Null);
    let method = value
        .get("method")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let has_id = value.get("id").is_some();
    (value.to_string(), method, has_id)
}

impl<T> Logged<T> {
    pub(crate) fn new(inner: T, log: Arc<McpLog>) -> Logged<T> {
        Logged { inner, log }
    }

    fn record_outgoing(&self, item: &TxJsonRpcMessage<RoleClient>) {
        let (text, method, _) = describe(item);
        let size = text.len() as u64;
        self.log.record(
            McpDirection::Outgoing,
            McpEventKind::Sent { method },
            text,
            size,
        );
    }

    fn record_incoming(&self, item: &RxJsonRpcMessage<RoleClient>) {
        // A method with an id is the server's request, without one its notification; neither
        // is a response or error, which carry no method.
        let (text, method, has_id) = describe(item);
        let kind = match method {
            Some(method) if !has_id => McpEventKind::Notification { method },
            method => McpEventKind::Received { method },
        };
        let size = text.len() as u64;
        self.log.record(McpDirection::Incoming, kind, text, size);
    }

    fn record_closed(&self) {
        self.log
            .record(McpDirection::Info, McpEventKind::Closed, String::new(), 0);
    }
}

impl<T: Transport<RoleClient>> Transport<RoleClient> for Logged<T> {
    type Error = T::Error;

    fn send(
        &mut self,
        item: TxJsonRpcMessage<RoleClient>,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send + 'static {
        // The returned future must not borrow self, so the record is made before forwarding.
        self.record_outgoing(&item);
        self.inner.send(item)
    }

    async fn receive(&mut self) -> Option<RxJsonRpcMessage<RoleClient>> {
        let message = self.inner.receive().await;
        match &message {
            Some(m) => self.record_incoming(m),
            None => self.record_closed(),
        }
        message
    }

    async fn close(&mut self) -> Result<(), Self::Error> {
        self.inner.close().await
    }
}

/// The client handler: it advertises no capabilities and answers every server request but
/// a ping with "method not found", noting the refusal in the log.
pub(crate) struct Refuser {
    log: Arc<McpLog>,
}

impl Refuser {
    pub(crate) fn new(log: Arc<McpLog>) -> Refuser {
        Refuser { log }
    }

    fn refuse(&self, method: &str) -> ErrorData {
        self.log.record(
            McpDirection::Info,
            McpEventKind::Refused {
                method: method.to_owned(),
            },
            format!("{method} is not supported by this client"),
            0,
        );
        ErrorData::new(
            ErrorCode::METHOD_NOT_FOUND,
            format!("{method} is not supported by this client"),
            None,
        )
    }
}

// At this layer rather than as a handler, which would answer some requests itself, unlogged.
impl Service<RoleClient> for Refuser {
    async fn handle_request(
        &self,
        request: ServerRequest,
        _context: RequestContext<RoleClient>,
    ) -> Result<ClientResult, ErrorData> {
        match request {
            ServerRequest::PingRequest(_) => Ok(ClientResult::empty(())),
            other => Err(self.refuse(other.method())),
        }
    }

    async fn handle_notification(
        &self,
        _notification: ServerNotification,
        _context: NotificationContext<RoleClient>,
    ) -> Result<(), ErrorData> {
        Ok(())
    }

    fn get_info(&self) -> ClientConfig {
        ClientConfig::new(
            ClientCapabilities::default(),
            Implementation::new("apinata", env!("CARGO_PKG_VERSION")),
        )
        .with_protocol_version(ProtocolVersion::LATEST_WITH_INITIALIZE)
    }
}

type HttpError = StreamableHttpError<reqwest::Error>;

/// What a failed initialize means. `MaybeLegacy` asks the caller to probe for an HTTP+SSE server
/// before giving up with the carried message.
pub(crate) enum Startup {
    Failed(McpError),
    MaybeLegacy(String),
}

/// `e`'s message followed by each of its sources, joined by `": "`.
fn error_chain(e: &dyn std::error::Error) -> String {
    let mut text = e.to_string();
    let mut source = e.source();
    while let Some(cause) = source {
        // Some errors already end with their source's text.
        let cause_text = cause.to_string();
        if !text.ends_with(&cause_text) {
            text.push_str(": ");
            text.push_str(&cause_text);
        }
        source = cause.source();
    }
    text
}

/// `e`'s chain, continued through the client's own error, which rmcp holds without a source.
fn client_chain(e: &HttpError) -> String {
    match e {
        StreamableHttpError::Client(client) => format!("Client error: {}", error_chain(client)),
        other => error_chain(other),
    }
}

/// The plain line for a server that picked a protocol version this client does not speak;
/// `None` for any other failure.
pub(crate) fn version_refusal(e: &ClientInitializeError) -> Option<String> {
    let ClientInitializeError::NoCompatibleProtocolVersion {
        server_supported, ..
    } = e
    else {
        return None;
    };
    let versions: Vec<&str> = server_supported.iter().map(|v| v.as_str()).collect();
    Some(format!(
        "the server chose MCP version {}, which is not supported",
        versions.join(", ")
    ))
}

/// Sorts a failed initialize into a named failure or a hint to probe for the older transport.
/// `url` is the shown URL; every message is masked before it is kept.
pub(crate) fn classify_connect(
    e: &ClientInitializeError,
    url: &str,
    mask: &Redactor,
    urls: &UrlMask,
) -> Startup {
    // rmcp boxes the transport's own error inside `TransportError`; thiserror does not expose it
    // as a source (the field is named `error`), so it is reached by the variant, not the chain.
    let inner = match e {
        ClientInitializeError::TransportError { error, .. } => {
            error.error.downcast_ref::<HttpError>()
        }
        _ => None,
    };
    let connect = |text: String| McpError::Connect {
        url: url.to_owned(),
        message: mask.redact_message(&text, urls),
        reach: None,
    };
    match inner {
        Some(StreamableHttpError::AuthRequired(auth))
            if auth
                .www_authenticate_header
                .trim_start()
                .get(..6)
                .is_some_and(|s| s.eq_ignore_ascii_case("bearer")) =>
        {
            Startup::Failed(McpError::OAuthRequired {
                url: url.to_owned(),
            })
        }
        Some(StreamableHttpError::AuthRequired(_)) => Startup::Failed(connect(
            "the server refused the credentials (HTTP 401)".to_owned(),
        )),
        Some(StreamableHttpError::UnexpectedServerResponse(text)) if text.starts_with("HTTP 4") => {
            Startup::MaybeLegacy(mask.redact_message(text, urls))
        }
        Some(StreamableHttpError::UnexpectedContentType(_)) => {
            Startup::MaybeLegacy(mask.redact_message(&inner_text(inner), urls))
        }
        Some(other) => Startup::Failed(McpError::Connect {
            url: url.to_owned(),
            message: mask.redact_message(&client_chain(other), urls),
            reach: reach_failure(other, url).map(|r| r.masked(|text| mask.redact(text))),
        }),
        None => Startup::Failed(connect(version_refusal(e).unwrap_or_else(|| e.to_string()))),
    }
}

/// The short line when the client's own error is a connect failure or a timeout. rmcp keeps
/// that error in a variant without a source, so it is reached by the variant.
fn reach_failure(e: &HttpError, url: &str) -> Option<ReachFailure> {
    let StreamableHttpError::Client(client) = e else {
        return None;
    };
    if client.is_timeout() {
        Some(ReachFailure::timed_out(url))
    } else if client.is_connect() {
        Some(ReachFailure::new(url, connect_cause(client)))
    } else {
        None
    }
}

fn inner_text(inner: Option<&HttpError>) -> String {
    inner.map(ToString::to_string).unwrap_or_default()
}

/// Names a failed request. `closed` says whether the session was closed, which turns a dropped
/// transport into [`McpError::Closed`] instead of a reply that never came; messages are masked,
/// and a transport's own also as `urls` says.
pub(crate) fn map_service_error(
    e: ServiceError,
    closed: bool,
    mask: &Redactor,
    urls: &UrlMask,
) -> McpError {
    match e {
        ServiceError::McpError(data) => McpError::Server {
            code: data.code.0,
            message: mask.redact(&data.message),
        },
        ServiceError::Timeout { timeout } => McpError::TimedOut {
            ms: u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
        },
        ServiceError::TransportClosed if closed => McpError::Closed,
        ServiceError::TransportClosed => McpError::NoAnswer,
        ServiceError::ListPaginationExceeded { max_pages } => {
            McpError::TooManyPages { max: max_pages }
        }
        other => McpError::Protocol {
            message: mask.redact_message(&error_chain(&other), urls),
        },
    }
}

/// What the older HTTP+SSE transport probe found.
pub(crate) enum Probe {
    Legacy,
    NotLegacy,
    OutOfTime,
}

/// The most of the probe's stream read while waiting for its first event.
const PROBE_BYTES: usize = 4 << 10;

/// GETs `url` asking for an event stream with the item's headers, until `deadline`, and reports
/// whether the first event is the old transport's `endpoint` announcement.
pub(crate) async fn legacy_sse(
    client: &reqwest::Client,
    url: &str,
    headers: &reqwest::header::HeaderMap,
    deadline: tokio::time::Instant,
) -> Probe {
    // A legacy server holds the stream open, so the probe stops at the first event rather than
    // reading to the end; any failure on the way simply means it is not that server.
    let probe = async {
        let mut response = client
            .get(url)
            .headers(headers.clone())
            .header(reqwest::header::ACCEPT, "text/event-stream")
            .send()
            .await
            .ok()?;
        let streams = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(crate::sse::is_event_stream);
        if !response.status().is_success() || !streams {
            return Some(false);
        }
        let mut parser = crate::sse::SseParser::with_max_line(PROBE_BYTES);
        let mut read = 0;
        while read < PROBE_BYTES {
            let chunk = response.chunk().await.ok()??;
            read += chunk.len();
            if let Some(first) = parser.push(&chunk).into_iter().next() {
                return Some(first.event.as_deref() == Some("endpoint"));
            }
        }
        Some(false)
    };
    match tokio::time::timeout_at(deadline, probe).await {
        Err(_) => Probe::OutOfTime,
        Ok(Some(true)) => Probe::Legacy,
        Ok(_) => Probe::NotLegacy,
    }
}
