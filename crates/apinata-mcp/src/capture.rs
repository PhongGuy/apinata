//! Argument and result documents for the capture tools, and the one capture a server may run.
//! Core's capture types stay out of the tool schemas.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use apinata_core::capture::{CaptureEvent, CaptureHandle, CaptureLimit};
use apinata_core::export::HarExchange;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::capped::Capped;
use crate::redact::{self, Redactor};
use crate::send::HeaderDoc;

/// `capture_start`'s arguments.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CaptureStartArgs {
    /// Hosts the proxy may reach, at least one and at most 16, as bare host names or IP
    /// literals.
    #[schemars(length(min = 1, max = 16))]
    pub hosts: Vec<String>,
    /// How long it may run, 1 to 60 minutes; 10 when absent.
    #[schemars(range(min = 1, max = 60))]
    pub minutes: Option<u32>,
    /// Run as a reverse proxy in front of this http(s) URL; its host must be in `hosts`.
    pub upstream: Option<String>,
    /// The loopback port; a free one when absent or 0. Not part of the approval.
    pub port: Option<u16>,
}

/// What `capture_start` returns.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct CaptureStarted {
    /// The proxy's address, such as `http://127.0.0.1:4010`.
    pub proxy: String,
    /// The hosts it may reach, normalised.
    pub hosts: Vec<String>,
    /// The URL it forwards to when it runs as a reverse proxy.
    pub upstream: Option<String>,
    /// When the time limit stops it, RFC 3339 in UTC.
    pub expires_at: String,
    /// How to send traffic through it.
    pub how_to_use: String,
}

/// The time limit when `minutes` is absent.
pub(crate) const DEFAULT_MINUTES: u32 = 10;

pub(crate) const CAPTURE_REQUESTED: &str = "Capture approval requested in the Apinata app; call capture_start again with the same arguments after the user approves.";
pub(crate) const CAPTURE_PENDING: &str = "A capture approval with these arguments is still waiting in the Apinata app; call capture_start again after the user approves.";
pub(crate) const CAPTURE_DENIED: &str =
    "A requested host is denied for this collection; no capture was requested.";
pub(crate) const CAPTURE_RUNNING: &str = "a capture is already running; call capture_stop first";

/// The server's capture state: at most one running proxy, the approvals it filed, and what
/// the last capture saw.
#[derive(Default)]
pub(crate) struct CaptureSession {
    /// The running proxy, if any.
    pub running: Option<CaptureHandle>,
    /// Approval entries this server filed, oldest first; each goes once its grant is taken.
    pub filed: Vec<PathBuf>,
    /// Every event but `Exchange` since the last start; exchanges are read from the handle.
    pub events: Arc<Mutex<Vec<CaptureEvent>>>,
    /// The exchanges of the last stopped capture.
    pub last: Vec<HarExchange>,
    /// The same recording as HAR text.
    pub last_har: String,
}

/// `capture_import`'s arguments.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CaptureImportArgs {
    /// The folder to import into, relative to the root; `imports` when absent.
    pub into: Option<String>,
    /// The imported folder's name; from the recording when absent.
    pub name: Option<String>,
}

impl CaptureSession {
    /// Whether a capture still records. One its time limit ended is finished as capture_stop
    /// finishes it, so its recording stays readable and importable.
    pub(crate) async fn live(&mut self) -> bool {
        if self.running.is_none() {
            return false;
        }
        let expired =
            stopped_by(&self.events.lock().unwrap_or_else(|e| e.into_inner())) == "time_limit";
        if expired {
            self.finish().await;
        }
        !expired
    }

    /// Stop the running capture, keeping its exchanges and HAR text as the last recording.
    pub(crate) async fn finish(&mut self) {
        if let Some(handle) = self.running.take() {
            self.last = handle.exchanges();
            self.last_har = handle.har();
            handle.stop().await;
        }
    }
}

/// `capture_read`'s arguments.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CaptureReadArgs {
    /// The first exchange to return, counted from 0; 0 when absent.
    pub offset: Option<usize>,
    /// How many exchanges to return, 1 to 50; 20 when absent.
    #[schemars(range(min = 1, max = 50))]
    pub limit: Option<usize>,
}

/// What `capture_read` returns.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct CaptureRead {
    /// Whether the proxy still records: false after a stop or once the time limit ended it.
    pub running: bool,
    /// How many exchanges are recorded in all.
    pub total: usize,
    /// The requested page of exchanges, oldest first.
    pub exchanges: Vec<CapturedDoc>,
    /// Tunnels, refusals, reached caps and the time limit, oldest first.
    pub events: Vec<CaptureEventDoc>,
    /// Events left out to keep the result small.
    pub omitted_events: u64,
}

/// One recorded exchange, masked.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct CapturedDoc {
    pub method: String,
    pub url: String,
    pub status: u16,
    pub request_headers: Vec<HeaderDoc>,
    pub response_headers: Vec<HeaderDoc>,
    pub request_body: String,
    pub response_body: String,
    /// Whether either body is cut short.
    pub body_cut: bool,
}

/// Something the proxy did other than record an exchange.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum CaptureEventDoc {
    /// A CONNECT tunnel closed; its traffic was not recorded.
    Tunnel {
        authority: String,
        sent: u64,
        received: u64,
    },
    /// A connection or request was refused without being forwarded.
    Refused { reason: String },
    /// A recording cap was reached: `entries` or `bytes`.
    Limit { which: String },
    /// The time limit stopped the proxy.
    Expired,
}

/// What `capture_stop` returns.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct CaptureStopped {
    pub exchanges: usize,
    pub tunnels: usize,
    pub refused: usize,
    /// `time_limit` when the time limit ended it first, else `tool`.
    pub stopped_by: String,
}

/// The page size when `limit` is absent.
const DEFAULT_LIMIT: usize = 20;
/// The most a read returns.
const MAX_LIMIT: usize = 50;
/// The most a body shows.
const BODY_MAX: usize = 4096;
/// The most the event list may take serialized.
const EVENTS_CAP: usize = 64 * 1024;

pub(crate) const NO_CAPTURE: &str = "no capture; start one with capture_start";
pub(crate) const STOP_FIRST: &str = "stop the capture first; call capture_stop";
pub(crate) const EMPTY_RECORDING: &str = "the recording is empty; nothing to import";

/// The HAR text `capture_import` imports: only a stopped capture that recorded something.
pub(crate) fn importable(session: &CaptureSession) -> Result<&str, &'static str> {
    if session.running.is_some() {
        Err(STOP_FIRST)
    } else if session.last_har.is_empty() {
        Err(NO_CAPTURE)
    } else if session.last.is_empty() {
        Err(EMPTY_RECORDING)
    } else {
        Ok(&session.last_har)
    }
}

/// "time_limit" when the event log holds `Expired`, else "tool".
pub(crate) fn stopped_by(events: &[CaptureEvent]) -> &'static str {
    if events.iter().any(|e| matches!(e, CaptureEvent::Expired)) {
        "time_limit"
    } else {
        "tool"
    }
}

/// The page `args` asks for out of `exchanges`, every value masked by `seen`.
pub(crate) fn read(
    args: &CaptureReadArgs,
    running: bool,
    exchanges: &[HarExchange],
    events: &[CaptureEvent],
    seen: &Redactor,
) -> Result<CaptureRead, String> {
    let limit = args.limit.unwrap_or(DEFAULT_LIMIT);
    if !(1..=MAX_LIMIT).contains(&limit) {
        return Err("limit must be 1 to 50".to_owned());
    }
    let mut kept = Capped::new(EVENTS_CAP);
    for doc in events.iter().filter_map(event_doc) {
        kept.keep(doc);
    }
    Ok(CaptureRead {
        running,
        total: exchanges.len(),
        exchanges: exchanges
            .iter()
            .skip(args.offset.unwrap_or(0))
            .take(limit)
            .map(|x| captured_doc(x, seen))
            .collect(),
        events: kept.events,
        omitted_events: kept.dropped,
    })
}

/// The counts `capture_stop` reports for a recording and its event log.
pub(crate) fn stopped(exchanges: usize, events: &[CaptureEvent]) -> CaptureStopped {
    let count = |f: fn(&CaptureEvent) -> bool| events.iter().filter(|e| f(e)).count();
    CaptureStopped {
        exchanges,
        tunnels: count(|e| matches!(e, CaptureEvent::Tunnel { .. })),
        refused: count(|e| matches!(e, CaptureEvent::Refused { .. })),
        stopped_by: stopped_by(events).to_owned(),
    }
}

// Credential headers and cookies are masked as send results mask them, and bodies cut where a
// secret could be left half shown; the tool result is scrubbed of session secrets on top.
fn captured_doc(x: &HarExchange, seen: &Redactor) -> CapturedDoc {
    let headers = |pairs: Vec<(String, String)>| {
        pairs
            .into_iter()
            .map(|(name, value)| HeaderDoc { name, value })
            .collect()
    };
    let body =
        |bytes: &[u8], cut: bool| seen.scrub_cut(&String::from_utf8_lossy(bytes), BODY_MAX, cut);
    let (request_body, request_cut) = body(&x.request_body, x.request_size.is_some());
    let (response_body, response_cut) = body(
        &x.response_body,
        x.response_truncated || x.response_size.is_some(),
    );
    CapturedDoc {
        method: x.method.clone(),
        url: x.url.clone(),
        status: x.status,
        request_headers: headers(redact::request_headers(&x.request_headers)),
        response_headers: headers(redact::response_headers(&x.response_headers)),
        request_body,
        response_body,
        body_cut: request_cut || response_cut,
    }
}

// Exchanges are read from the recording, and a failed autosave concerns only the app's file.
fn event_doc(event: &CaptureEvent) -> Option<CaptureEventDoc> {
    Some(match event {
        CaptureEvent::Tunnel {
            authority,
            sent,
            received,
            ..
        } => CaptureEventDoc::Tunnel {
            authority: authority.clone(),
            sent: *sent,
            received: *received,
        },
        CaptureEvent::Refused { reason, .. } => CaptureEventDoc::Refused {
            reason: reason.clone(),
        },
        CaptureEvent::Limit(limit) => CaptureEventDoc::Limit {
            which: match limit {
                CaptureLimit::Entries => "entries",
                CaptureLimit::Bytes => "bytes",
                _ => "other",
            }
            .to_owned(),
        },
        CaptureEvent::Expired => CaptureEventDoc::Expired,
        _ => return None,
    })
}

/// How to point a client at a proxy started at `proxy`.
pub(crate) fn how_to_use(proxy: &str, reverse: bool) -> String {
    if reverse {
        format!("Point the app's base URL at {proxy}")
    } else {
        format!("Set {proxy} as the app's HTTP proxy; HTTPS passes through unrecorded")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use apinata_core::capture::CaptureEvent;

    #[tokio::test]
    async fn a_capture_its_time_limit_ended_is_finished_and_kept() {
        use apinata_core::capture::{CaptureOptions, start};
        let mut session = CaptureSession::default();
        let log = Arc::clone(&session.events);
        let options = CaptureOptions::new()
            .port(0)
            .allow_hosts(vec!["127.0.0.1".to_owned()])
            .time_limit(std::time::Duration::from_secs(1));
        let handle = start(options, move |e| log.lock().unwrap().push(e))
            .await
            .expect("start");
        session.running = Some(handle);
        assert!(
            session.live().await,
            "a capture within its time limit is live"
        );
        for _ in 0..100 {
            if stopped_by(&session.events.lock().unwrap()) == "time_limit" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(!session.live().await, "an expired capture is not live");
        assert!(session.running.is_none());
        assert!(!session.last_har.is_empty(), "its recording is kept");
    }

    #[test]
    fn only_a_stopped_recording_with_an_exchange_imports() {
        let mut session = CaptureSession::default();
        assert_eq!(importable(&session), Err(NO_CAPTURE));
        session.last_har = "{}".to_owned();
        assert_eq!(importable(&session), Err(EMPTY_RECORDING));
    }

    #[test]
    fn an_expired_log_reads_as_the_time_limit() {
        assert_eq!(stopped_by(&[]), "tool");
        assert_eq!(stopped_by(&[CaptureEvent::Expired]), "time_limit");
    }
}
