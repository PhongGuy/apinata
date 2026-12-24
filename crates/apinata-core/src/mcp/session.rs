//! An open MCP session and how one is opened, over streamable HTTP or a consented child.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use reqwest::header::{HeaderName, HeaderValue};
use rmcp::model::{CallToolRequestParams, GetPromptRequestParams, ReadResourceRequestParams};
use rmcp::service::{ClientCacheConfig, Peer, RunningService, ServiceError};
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::{RoleClient, ServiceExt as _};
use tokio::time::Instant;

use super::child::{ChildGuard, GRACE, spawn};
use super::client::{
    Logged, Probe, Refuser, Startup, classify_connect, legacy_sse, map_service_error,
    version_refusal,
};
use super::event::{McpBatch, McpDirection, McpEventKind, McpLog};
use super::launch::{McpLaunch, process_key};
use super::outgoing::{McpOutgoing, McpPromptCall};
use super::target::McpTarget;
use super::types::{
    McpCallResult, McpContent, McpError, McpOffers, McpOptions, McpPrompt, McpPromptResult,
    McpResource, McpServerInfo, McpTool, call_result_from, prompt_from, prompt_result_from,
    resource_contents_from, resource_from, tool_from,
};
use crate::execute::{ExecError, Executor};
use crate::session_log::Redactor;
use crate::url_mask::UrlMask;

/// The largest single message the session accepts, as JSON or as one SSE event.
const MAX_MESSAGE: usize = 16 << 20;

/// The most pages one list follows before giving up on a server that never stops paging.
const MAX_PAGES: usize = 100;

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
    // The service sits behind a lock only so `close` can take it; requests go through the
    // cloned peer and never wait on that lock.
    service: tokio::sync::Mutex<Option<RunningService<RoleClient, Refuser>>>,
    peer: Peer<RoleClient>,
    closed: AtomicBool,
    call_timeout: Duration,
    log: Arc<McpLog>,
    /// The URL parts a transport failure must not name.
    urls: UrlMask,
    info: McpServerInfo,
    // Declared after the service so the service drops first; dropping it kills a stdio child.
    child: std::sync::Mutex<Option<ChildGuard>>,
    // Set by `kill`, so a close already winding the child down drops it at once.
    killed: tokio::sync::watch::Sender<bool>,
}

impl std::fmt::Debug for McpSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpSession")
            .field("server", &self.info.name)
            .field("closed", &self.closed.load(Ordering::Acquire))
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

    /// Returns once the log holds an event with seq at least `seq`, or at once when the
    /// session has ended. Many waiters may wait at once.
    pub async fn changed(&self, seq: u64) {
        let mut rx = self.log.subscribe();
        let _ = rx.wait_for(|&(next, closed)| next > seq || closed).await;
    }

    /// Every tool the server offers, following its pages up to 100.
    ///
    /// Fails with [`McpError::TooManyPages`] past that, [`McpError::TimedOut`] past the call
    /// timeout, [`McpError::Server`] for a JSON-RPC error and [`McpError::Closed`] after `close`
    /// or `kill`, including one that lands while the request waits.
    pub async fn list_tools(&self) -> Result<Vec<McpTool>, McpError> {
        let list = self
            .request(self.peer.list_all_tools_with_max_pages(MAX_PAGES))
            .await?;
        Ok(list.items.into_iter().map(tool_from).collect())
    }

    /// Every resource the server offers; fails as [`McpSession::list_tools`] does.
    pub async fn list_resources(&self) -> Result<Vec<McpResource>, McpError> {
        let list = self
            .request(self.peer.list_all_resources_with_max_pages(MAX_PAGES))
            .await?;
        Ok(list.items.into_iter().map(resource_from).collect())
    }

    /// Every prompt the server offers; fails as [`McpSession::list_tools`] does.
    pub async fn list_prompts(&self) -> Result<Vec<McpPrompt>, McpError> {
        let list = self
            .request(self.peer.list_all_prompts_with_max_pages(MAX_PAGES))
            .await?;
        Ok(list.items.into_iter().map(prompt_from).collect())
    }

    /// The contents of `uri`, each as [`McpContent::Resource`]; fails as
    /// [`McpSession::list_tools`] does.
    ///
    /// Dropping the returned future before it answers sends `notifications/cancelled` for the
    /// request and leaves the session open.
    pub async fn read_resource(&self, uri: &str) -> Result<Vec<McpContent>, McpError> {
        let params = ReadResourceRequestParams::new(uri);
        let result = self.request(self.peer.read_resource(params)).await?;
        Ok(result
            .contents
            .into_iter()
            .map(resource_contents_from)
            .collect())
    }

    /// Gets a resolved prompt after teaching the log its hidden values, so the sent row is
    /// masked; fails as [`McpSession::list_tools`] does.
    ///
    /// Dropping the returned future before it answers sends `notifications/cancelled` for the
    /// request and leaves the session open.
    pub async fn get_prompt(&self, prompt: &McpPromptCall) -> Result<McpPromptResult, McpError> {
        self.log.learn(prompt.hidden());
        let mut params = GetPromptRequestParams::new(prompt.name());
        if !prompt.args().is_empty() {
            let map = prompt
                .args()
                .iter()
                .map(|(k, v)| (k.clone(), serde_json::Value::String(v.clone())))
                .collect();
            params = params.with_arguments(map);
        }
        let result = self.request(self.peer.get_prompt(params)).await?;
        Ok(prompt_result_from(result))
    }

    /// Calls `name` with `args_json`, a JSON object or blank for none, within the call timeout.
    ///
    /// Arguments that are not a JSON object fail with [`McpError::InvalidArguments`] before
    /// anything is sent. A tool's own error is a result with `is_error` set; a call past the
    /// timeout is cancelled on the server and fails with [`McpError::TimedOut`].
    ///
    /// Dropping the returned future before it answers sends `notifications/cancelled` for the
    /// request and leaves the session open.
    pub async fn call_tool(&self, name: &str, args_json: &str) -> Result<McpCallResult, McpError> {
        let mut params = CallToolRequestParams::new(name.to_owned());
        if !args_json.trim().is_empty() {
            let map = serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(args_json)
                .map_err(|e| McpError::InvalidArguments {
                    // serde quotes the value it choked on, which may be a secret.
                    message: self.log.mask().redact(&e.to_string()),
                })?;
            params = params.with_arguments(map);
        }
        // Dropping the call on timeout makes rmcp send `notifications/cancelled` for it.
        let result = self.request(self.peer.call_tool(params)).await?;
        Ok(call_result_from(result))
    }

    /// Calls a resolved call's tool as [`McpSession::call_tool`] does, after teaching the log
    /// the sensitive values expanded into its arguments so the sent row is masked.
    ///
    /// Dropping the returned future before it answers sends `notifications/cancelled` for the
    /// request and leaves the session open.
    pub async fn call(&self, call: &McpOutgoing) -> Result<McpCallResult, McpError> {
        self.log.learn(call.hidden());
        self.call_tool(call.tool(), call.args_json()).await
    }

    /// Ends the session, waiting at most the call timeout for it to wind down; a stdio child
    /// then gets 2 s to exit before its group is killed. A second call does nothing.
    pub async fn close(&self) {
        let mut service = self.service.lock().await;
        if let Some(mut running) = service.take() {
            // The flag and the event go in first, so a request cut off by the close reads as
            // closed and a shutdown that overruns still leaves the session marked ended. A
            // kill that came first has already recorded the end.
            if !self.closed.swap(true, Ordering::AcqRel) {
                self.log
                    .record(McpDirection::Info, McpEventKind::Closed, String::new(), 0);
            }
            let _ = running.close_with_timeout(self.call_timeout).await;
            // A stdio child gets a bounded chance to exit once its input ends; the guard is
            // taken out first so no lock is held while it winds down.
            let guard = self
                .child
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            // A kill while the child winds down drops the shutdown, and with it the guard.
            if let Some(guard) = guard {
                let mut killed = self.killed.subscribe();
                tokio::select! {
                    () = guard.shutdown() => {}
                    _ = killed.wait_for(|&k| k) => {}
                }
            }
        }
    }

    /// Ends the session at once without waiting and without a runtime: marks it closed,
    /// records Closed unless a close already did, and kills a stdio child's process group.
    /// A later `close` still winds down the service but records nothing more. A kill during
    /// a close that is already giving a stdio child its grace ends that wait and kills the
    /// child's group at once.
    pub fn kill(&self) {
        if !self.closed.swap(true, Ordering::AcqRel) {
            self.log
                .record(McpDirection::Info, McpEventKind::Closed, String::new(), 0);
        }
        // Dropping the guard kills the group; the service lock is never touched, so a close
        // that is mid-shutdown cannot hold this up.
        let guard = self
            .child
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        drop(guard);
        self.killed.send_replace(true);
    }

    /// Whether `close` or `kill` has ended the session.
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    /// Runs one request under the call timeout and names its failure.
    async fn request<T>(
        &self,
        work: impl Future<Output = Result<T, ServiceError>>,
    ) -> Result<T, McpError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(McpError::Closed);
        }
        // The request ends with the session: once the log records Closed, a request still
        // waiting fails at once instead of running on to its timeout. An answer that is
        // already in wins the tie.
        let mut ended = self.log.subscribe();
        let work = async {
            tokio::select! {
                biased;
                result = work => Some(result),
                _ = ended.wait_for(|&(_, closed)| closed) => None,
            }
        };
        match tokio::time::timeout(self.call_timeout, work).await {
            Ok(None) => Err(McpError::Closed),
            Ok(Some(Ok(value))) => Ok(value),
            Ok(Some(Err(e))) => Err(map_service_error(
                e,
                self.closed.load(Ordering::Acquire),
                &self.log.mask(),
                &self.urls,
            )),
            Err(_) => Err(McpError::TimedOut {
                ms: u64::try_from(self.call_timeout.as_millis()).unwrap_or(u64::MAX),
            }),
        }
    }
}

/// The header rows as the transport takes them. The resolver has already folded names that
/// differ only in case, so each row is a distinct header.
fn transport_headers(
    rows: &[(String, String)],
) -> Result<HashMap<HeaderName, HeaderValue>, McpError> {
    let invalid = |name: &str| ExecError::InvalidRequest {
        message: format!("the header `{name}` cannot be sent"),
    };
    rows.iter()
        .map(|(name, value)| {
            let key = HeaderName::from_bytes(name.as_bytes()).map_err(|_| invalid(name))?;
            let value = HeaderValue::from_bytes(value.as_bytes()).map_err(|_| invalid(name))?;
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
    /// 401, [`McpError::LegacySse`] for an HTTP+SSE server, [`McpError::TimedOut`] past the
    /// connect timeout and [`McpError::Connect`] otherwise.
    pub async fn connect_mcp(
        &self,
        target: &McpTarget,
        options: McpOptions,
    ) -> Result<McpSession, McpError> {
        if let Some(launch) = target.launch() {
            return connect_stdio(target, launch, options).await;
        }
        let (Some(request), Some(url)) = (target.request(), target.url()) else {
            return Err(McpError::Exec(ExecError::InvalidRequest {
                message: "the MCP target has no endpoint".into(),
            }));
        };
        let deadline = Instant::now() + target.connect_timeout();
        let rows = request.headers();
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
            url.to_owned(),
            0,
        );
        let client = self.mcp_client(request).await?;
        let headers = transport_headers(rows)?;
        let config = StreamableHttpClientTransportConfig::with_uri(request.url())
            .custom_headers(headers.clone())
            .max_json_response_size(MAX_MESSAGE)
            .max_sse_event_size(MAX_MESSAGE)
            .reinit_on_expired_session(false);
        let transport = StreamableHttpClientTransport::with_client(client.clone(), config);
        let logged = Logged::new(transport, Arc::clone(&log));
        let refuser = Refuser::new(Arc::clone(&log));
        let timed_out = || McpError::TimedOut {
            ms: u64::try_from(target.connect_timeout().as_millis()).unwrap_or(u64::MAX),
        };
        let service = match tokio::time::timeout_at(deadline, refuser.serve(logged)).await {
            Err(_) => return Err(timed_out()),
            Ok(Ok(service)) => service,
            // A refusal that an HTTP+SSE server would give is probed for that server with
            // whatever is left of the same deadline.
            Ok(Err(e)) => {
                match classify_connect(&e, url, &Redactor::new(&hidden), request.url_mask()) {
                    Startup::Failed(err) => return Err(err),
                    Startup::MaybeLegacy(message) => {
                        let headers = headers.into_iter().collect();
                        return Err(
                            match legacy_sse(&client, request.url(), &headers, deadline).await {
                                Probe::Legacy => McpError::LegacySse {
                                    url: url.to_owned(),
                                },
                                Probe::NotLegacy => McpError::Connect {
                                    url: url.to_owned(),
                                    message,
                                    reach: None,
                                },
                                Probe::OutOfTime => timed_out(),
                            },
                        );
                    }
                }
            }
        };
        no_cache(&service).await;
        Ok(McpSession::started(service, target, log, None))
    }
}

/// Opens a session to a stdio server. The consent gate comes before anything else, so a
/// command line nobody approved never runs; a failed or late initialize drops the guard,
/// which kills the child, and a child that exited first is reported with its stderr.
async fn connect_stdio(
    target: &McpTarget,
    launch: &McpLaunch,
    options: McpOptions,
) -> Result<McpSession, McpError> {
    // Without a process key no consent can be checked, so the reason is said instead.
    process_key().map_err(|message| McpError::NoLaunchKey { message })?;
    if !options.consent.as_ref().is_some_and(|c| c.matches(target)) {
        return Err(McpError::ConsentRequired {
            program: launch.program().to_owned(),
        });
    }
    let log = Arc::new(McpLog::new(options.max_events, options.max_bytes));
    // Learned before the spawn so the child's very first stdout line is already masked.
    log.learn(&target.hidden_values());
    log.record(
        McpDirection::Info,
        McpEventKind::Connecting,
        launch.program().to_owned(),
        0,
    );
    let (transport, mut guard) = spawn(launch, Arc::clone(&log))?;
    let logged = Logged::new(transport, Arc::clone(&log));
    let refuser = Refuser::new(Arc::clone(&log));
    let service = match tokio::time::timeout(target.connect_timeout(), refuser.serve(logged)).await
    {
        Ok(Ok(service)) => service,
        // A server that died explains itself better through its status and stderr than
        // through the closed pipe rmcp saw. One whose version was refused did not die: it ends
        // because the refusal closed its input.
        Ok(Err(e)) => {
            if let Some(text) = version_refusal(&e) {
                return Err(McpError::Connect {
                    url: launch.program().to_owned(),
                    message: log.mask().redact(&text),
                    reach: None,
                });
            }
            return Err(match guard.exit_status(GRACE).await {
                Some(status) => McpError::Exited {
                    status: status.to_string(),
                    stderr: log.mask().redact(&guard.stderr_tail().await.join("\n")),
                },
                None => McpError::Connect {
                    url: launch.program().to_owned(),
                    message: log.mask().redact(&e.to_string()),
                    reach: None,
                },
            });
        }
        Err(_) => {
            return Err(McpError::TimedOut {
                ms: u64::try_from(target.connect_timeout().as_millis()).unwrap_or(u64::MAX),
            });
        }
    };
    no_cache(&service).await;
    Ok(McpSession::started(service, target, log, Some(guard)))
}

/// Turns off rmcp's response cache, which would answer a list or read from a stale copy and
/// hide what the server says now.
async fn no_cache(service: &RunningService<RoleClient, Refuser>) {
    service
        .peer()
        .set_response_cache_config(ClientCacheConfig::disabled())
        .await;
}

impl McpSession {
    /// The session around an initialized service, logging that it connected.
    fn started(
        service: RunningService<RoleClient, Refuser>,
        target: &McpTarget,
        log: Arc<McpLog>,
        child: Option<ChildGuard>,
    ) -> McpSession {
        let info = match service.peer_info() {
            Some(peer) => {
                let (name, version, title) = match &peer.server_info {
                    Some(i) => (i.name.clone(), i.version.clone(), i.title.clone()),
                    None => (String::new(), String::new(), None),
                };
                let caps = &peer.capabilities;
                let offers = McpOffers::new(
                    caps.tools.is_some(),
                    caps.resources.is_some(),
                    caps.prompts.is_some(),
                );
                McpServerInfo::new(
                    name,
                    version,
                    title,
                    peer.protocol_version.to_string(),
                    peer.instructions.clone(),
                )
                .with_offers(offers)
            }
            None => McpServerInfo::new(String::new(), String::new(), None, String::new(), None),
        };
        log.record(
            McpDirection::Info,
            McpEventKind::Connected,
            format!("{} {}", info.name, info.version),
            0,
        );
        McpSession {
            peer: service.peer().clone(),
            service: tokio::sync::Mutex::new(Some(service)),
            closed: AtomicBool::new(false),
            call_timeout: target.call_timeout(),
            log,
            urls: (target.request()).map_or_else(UrlMask::default, |r| r.url_mask().clone()),
            info,
            child: std::sync::Mutex::new(child),
            killed: tokio::sync::watch::Sender::new(false),
        }
    }
}
