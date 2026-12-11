//! Argument and result documents for the capture tools, and the one capture a server may run.
//! Core's capture types stay out of the tool schemas.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use apinata_core::capture::{CaptureEvent, CaptureHandle};
use apinata_core::export::HarExchange;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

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

/// How to point a client at a proxy started at `proxy`.
pub(crate) fn how_to_use(proxy: &str, reverse: bool) -> String {
    if reverse {
        format!("Point the app's base URL at {proxy}")
    } else {
        format!("Set {proxy} as the app's HTTP proxy; HTTPS passes through unrecorded")
    }
}
