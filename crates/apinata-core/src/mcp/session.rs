//! An open MCP session and how one is opened over streamable HTTP.

use std::collections::HashMap;
use std::sync::Arc;

use reqwest::header::{HeaderName, HeaderValue};
use rmcp::service::RunningService;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::{RoleClient, ServiceExt as _};
use tokio::time::Instant;

use super::client::{Logged, Refuser, Startup, classify_connect};
use super::event::{McpBatch, McpDirection, McpEventKind, McpLog};
use super::target::McpTarget;
use super::types::{McpError, McpOptions, McpServerInfo};
use crate::execute::{ExecError, Executor};

/// The largest single message the session accepts, as JSON or as one SSE event.
const MAX_MESSAGE: usize = 16 << 20;

/// Headers the streamable-HTTP transport sets itself; a row naming one is refused.
const RESERVED: [&str; 4] = [
    "accept",
    "mcp-session-id",
    "mcp-protocol-version",
    "last-event-id",
];

/// A live MCP session: the server's identity and the masked log of everything exchanged.
#[non_exhaustive]
pub struct McpSession {
    service: RunningService<RoleClient, Refuser>,
    log: Arc<McpLog>,
    info: McpServerInfo,
}

impl std::fmt::Debug for McpSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpSession")
            .field("server", &self.info.name)
            .field("closed", &self.service.is_closed())
            .finish_non_exhaustive()
    }
}

impl McpSession {
    /// What the server said about itself when the session started.
    pub fn server_info(&self) -> &McpServerInfo {
        &self.info
    }

    /// Events with seq at least `seq`, and how many of those were already evicted.
    pub fn events_since(&self, seq: u64) -> McpBatch {
        self.log.since(seq)
    }
}

/// The header rows as the transport takes them, repeated names joined with `, ` in row order.
fn transport_headers(
    rows: &[(String, String)],
) -> Result<HashMap<HeaderName, HeaderValue>, McpError> {
    let invalid = |name: &str| ExecError::InvalidRequest {
        message: format!("the header `{name}` cannot be sent"),
    };
    let mut joined: Vec<(HeaderName, String)> = Vec::new();
    for (name, value) in rows {
        let key = HeaderName::from_bytes(name.as_bytes()).map_err(|_| invalid(name))?;
        match joined.iter_mut().find(|(k, _)| *k == key) {
            Some((_, v)) => {
                v.push_str(", ");
                v.push_str(value);
            }
            None => joined.push((key, value.clone())),
        }
    }
    joined
        .into_iter()
        .map(|(key, value)| {
            let value = HeaderValue::from_str(&value).map_err(|_| invalid(key.as_str()))?;
            Ok((key, value))
        })
        .collect()
}

impl Executor {
    /// Opens an MCP session to `target` over streamable HTTP: the route is judged as for an
    /// HTTP send, then the client initializes with no capabilities.
    ///
    /// Fails with [`McpError::ReservedHeader`] before any I/O for a header the transport owns,
    /// [`McpError::Exec`] when the route is refused, [`McpError::OAuthRequired`] for a bearer
    /// 401, [`McpError::TimedOut`] past the connect timeout and [`McpError::Connect`] otherwise.
    pub async fn connect_mcp(
        &self,
        target: &McpTarget,
        options: McpOptions,
    ) -> Result<McpSession, McpError> {
        let deadline = Instant::now() + target.connect_timeout();
        let rows = target.request().headers();
        if let Some((name, _)) = rows
            .iter()
            .find(|(n, _)| RESERVED.iter().any(|r| n.eq_ignore_ascii_case(r)))
        {
            return Err(McpError::ReservedHeader { name: name.clone() });
        }
        let log = Arc::new(McpLog::new(options.max_events, options.max_bytes));
        // Credentials in headers are hidden whatever produced them, so the log never shows them.
        let mut hidden = target.hidden_values();
        hidden.extend(
            rows.iter()
                .filter(|(n, _)| {
                    n.eq_ignore_ascii_case("authorization")
                        || n.eq_ignore_ascii_case("proxy-authorization")
                })
                .map(|(_, v)| v.clone()),
        );
        log.learn(&hidden);
        log.record(
            McpDirection::Info,
            McpEventKind::Connecting,
            target.url().to_owned(),
            0,
        );
        let client = self.mcp_client(target.request()).await?;
        let config = StreamableHttpClientTransportConfig::with_uri(target.request().url())
            .custom_headers(transport_headers(rows)?)
            .max_json_response_size(MAX_MESSAGE)
            .max_sse_event_size(MAX_MESSAGE)
            .reinit_on_expired_session(false);
        let transport = StreamableHttpClientTransport::with_client(client, config);
        let logged = Logged::new(transport, Arc::clone(&log));
        let refuser = Refuser::new(Arc::clone(&log));
        let timed_out = || McpError::TimedOut {
            ms: u64::try_from(target.connect_timeout().as_millis()).unwrap_or(u64::MAX),
        };
        let service = match tokio::time::timeout_at(deadline, refuser.serve(logged)).await {
            Err(_) => return Err(timed_out()),
            Ok(Ok(service)) => service,
            // The older transport's probe has not landed, so a possible legacy server fails
            // with what initialize reported.
            Ok(Err(e)) => match classify_connect(&e, target.url(), &log.mask()) {
                Startup::Failed(err) => return Err(err),
                Startup::MaybeLegacy(message) => {
                    return Err(McpError::Connect {
                        url: target.url().to_owned(),
                        message,
                    });
                }
            },
        };
        let info = match service.peer_info() {
            Some(peer) => {
                let (name, version, title) = match &peer.server_info {
                    Some(i) => (i.name.clone(), i.version.clone(), i.title.clone()),
                    None => (String::new(), String::new(), None),
                };
                McpServerInfo::new(
                    name,
                    version,
                    title,
                    peer.protocol_version.to_string(),
                    peer.instructions.clone(),
                )
            }
            None => McpServerInfo::new(String::new(), String::new(), None, String::new(), None),
        };
        log.record(
            McpDirection::Info,
            McpEventKind::Connected,
            format!("{} {}", info.name, info.version),
            0,
        );
        Ok(McpSession { service, log, info })
    }
}
