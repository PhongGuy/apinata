//! The `grpc_call` tool's arguments, message choice, sending and result.
//!
//! The tool in `server.rs` drives the call; this module picks what to send, sends it, and
//! turns each batch of the session's events into scrubbed event docs and counters.

use std::collections::BTreeMap;
use std::time::Duration;

use apinata_core::{
    GrpcBatch, GrpcError, GrpcEvent, GrpcEventKind, GrpcMetadataValue, GrpcMethodType, GrpcSession,
    GrpcTarget, RequestFile, VarContext, grpc_status_name, normalize_host,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::redact::Redactor;
use crate::ws::{in_range, stamp};

/// Received messages after which reading stops and the call is cancelled.
pub(crate) const RECEIVED_CAP: u64 = 100;
/// The most of one event's `data` a result carries.
const DATA_CAP: usize = 64 * 1024;
/// The most a result's serialized `events` array may take.
const EVENTS_CAP: usize = 1024 * 1024;

/// Arguments of `grpc_call`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct GrpcCallArgs {
    /// The gRPC request's item path, relative to the collection root.
    pub path: String,
    /// The environment to resolve variables from; the collection's default when absent.
    pub environment: Option<String>,
    /// Variables that override every other source for this call.
    #[serde(default)]
    pub vars: BTreeMap<String, String>,
    /// Which saved messages to send: a list of titles sends those in that order; `[]` sends
    /// none. When absent and no `data` is given, the saved messages that are not blank.
    pub messages: Option<Vec<String>>,
    /// Message JSON texts to send after the titled ones.
    #[serde(default)]
    pub data: Vec<String>,
    /// The call's deadline in milliseconds (30000 when absent).
    #[schemars(range(min = 1, max = 60000))]
    pub max_ms: Option<u64>,
}

/// `max_ms` as a duration, refused outside 1 to 60000.
pub(crate) fn deadline(args: &GrpcCallArgs) -> Result<Duration, String> {
    in_range("max_ms", args.max_ms, 30_000, 60_000).map(Duration::from_millis)
}

/// A `host` metadata value naming another host than `target.origin()`, if any.
///
/// The counterpart of a fronted `Host` header on a send: the policy judges the URL's host,
/// so a call must not quietly present itself to the server as another one.
pub(crate) fn fronted_metadata(target: &GrpcTarget) -> Option<String> {
    let url_host = normalize_host(target.origin());
    target
        .metadata()
        .iter()
        .filter(|entry| entry.name == "host")
        .find_map(|entry| match &entry.value {
            GrpcMetadataValue::Text(value) if normalize_host(value) != url_host => {
                Some(value.clone())
            }
            _ => None,
        })
}

/// One message to send: a saved message by index, or JSON text.
pub(crate) enum Outgoing {
    Saved(usize),
    Data(String),
}

/// The messages the caller named: each title's saved message (even a blank one), then each
/// `data` text. `None` when neither argument was given; an unknown title is an error.
pub(crate) fn named(
    file: &RequestFile,
    args: &GrpcCallArgs,
) -> Result<Option<Vec<Outgoing>>, String> {
    if args.messages.is_none() && args.data.is_empty() {
        return Ok(None);
    }
    let saved = file.grpc_messages();
    let titles = args.messages.as_deref().unwrap_or_default();
    let mut chosen = Vec::with_capacity(titles.len() + args.data.len());
    for title in titles {
        let Some(index) = saved.iter().position(|m| &m.title == title) else {
            // An untitled message cannot be named, so it is left out of the list.
            let known: Vec<String> = (saved.iter())
                .filter(|m| !m.title.is_empty())
                .map(|m| format!("`{}`", m.title))
                .collect();
            let known = if known.is_empty() {
                "this request has no titled messages".to_owned()
            } else {
                format!("the titles are {}", known.join(", "))
            };
            return Err(format!(
                "no message titled `{title}`; {known}; nothing was sent"
            ));
        };
        chosen.push(Outgoing::Saved(index));
    }
    chosen.extend(args.data.iter().cloned().map(Outgoing::Data));
    Ok(Some(chosen))
}

/// What `rpc` sends: the named messages, or by default the saved messages that are not
/// blank, in file order, all of them for a method that streams its input and only the first
/// otherwise. Nothing to send, or more than one message for a single-message method, is an
/// error.
pub(crate) fn chosen(
    file: &RequestFile,
    args: &GrpcCallArgs,
    rpc: &str,
    kind: GrpcMethodType,
) -> Result<Vec<Outgoing>, String> {
    let streams_in = matches!(
        kind,
        GrpcMethodType::ClientStreaming | GrpcMethodType::BidiStreaming
    );
    let chosen = match named(file, args)? {
        Some(chosen) => chosen,
        None => {
            let saved = file.grpc_messages();
            let filled = (saved.iter().enumerate())
                .filter(|(_, m)| !m.message.trim().is_empty())
                .map(|(i, _)| Outgoing::Saved(i));
            if streams_in {
                filled.collect()
            } else {
                filled.take(1).collect()
            }
        }
    };
    if chosen.is_empty() {
        return Err(
            "this request has no messages to send (blank saved messages are skipped); \
             pass data; nothing was sent"
                .to_owned(),
        );
    }
    if !streams_in && chosen.len() > 1 {
        let (kind, n) = (kind.as_str(), chosen.len());
        return Err(format!(
            "{rpc} is a {kind} method and takes one message; {n} were chosen; nothing was sent"
        ));
    }
    Ok(chosen)
}

/// Sends each chosen message in order, then half-closes; stops at the first failure and
/// returns it, so nothing after it is sent.
pub(crate) async fn send_all(
    session: &GrpcSession,
    chosen: &[Outgoing],
    vars: &VarContext,
) -> Result<(), GrpcError> {
    for message in chosen {
        match message {
            Outgoing::Saved(i) => session.send_saved(*i, vars).await?,
            Outgoing::Data(json) => session.send_text(json.clone(), vars).await?,
        };
    }
    session.half_close().await;
    Ok(())
}

/// The result of `grpc_call`.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub(crate) struct GrpcCallDoc {
    /// The URL called, with secrets scrubbed.
    pub url: String,
    /// The method as `/package.Service/Method`.
    pub method: String,
    /// Why the call ended: `status` (the server's status arrived), `count` (100 messages were
    /// received and the call was cancelled) or `error`.
    pub end: String,
    /// The status code, when `end` is `status`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<i32>,
    /// The status code's name, such as `OK`, when `end` is `status`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_name: Option<String>,
    /// The call's events in order.
    pub events: Vec<GrpcEventDoc>,
    /// Messages sent.
    pub sent: u64,
    /// Messages received.
    pub received: u64,
    /// Events not in `events`.
    pub dropped: u64,
    /// Notes about the call.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// One event of the call.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub(crate) struct GrpcEventDoc {
    /// Position in the call, from 0.
    pub seq: u64,
    /// When it happened, RFC 3339 UTC with milliseconds.
    pub at: String,
    /// `connecting`, `headers`, `sent`, `received`, `trailers` or `error`.
    pub kind: String,
    /// The payload as text (a message as JSON), scrubbed.
    pub data: String,
    /// The payload's size on the wire in bytes.
    pub size: u64,
    /// Whether `data` was cut.
    pub truncated: bool,
    /// The saved message's index, on `sent`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<u64>,
    /// The metadata, on `headers` and `trailers`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Vec<MetadataDoc>>,
    /// The status code, on `trailers`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<i32>,
    /// The status code's name, on `trailers`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_name: Option<String>,
    /// The status message, on `trailers`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// One metadata entry; a repeated name is a separate entry.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub(crate) struct MetadataDoc {
    /// The metadata name.
    pub name: String,
    /// The value, scrubbed.
    pub value: String,
}

/// The read loop's sink: scrubbed event docs, counters and the last status seen.
pub(crate) struct Collector<'a> {
    redactor: &'a Redactor,
    events: Vec<GrpcEventDoc>,
    /// The serialized size of `events`, brackets and separators included.
    bytes: usize,
    dropped: u64,
    sent: u64,
    received: u64,
    status: Option<i32>,
}

impl<'a> Collector<'a> {
    /// An empty sink that scrubs every text with `redactor`.
    pub(crate) fn new(redactor: &'a Redactor) -> Collector<'a> {
        Collector {
            redactor,
            events: Vec::new(),
            bytes: 1,
            dropped: 0,
            sent: 0,
            received: 0,
            status: None,
        }
    }

    /// Counts, scrubs and keeps `batch`'s events while they fit in 1 MiB; returns true right
    /// after the 100th received message, ignoring the rest of the batch.
    pub(crate) fn batch(&mut self, batch: &GrpcBatch) -> bool {
        self.dropped += batch.dropped;
        for event in &batch.events {
            match &event.kind {
                GrpcEventKind::Sent { .. } => self.sent += 1,
                GrpcEventKind::Received => self.received += 1,
                GrpcEventKind::Trailers { status, .. } => self.status = Some(*status),
                _ => {}
            }
            let doc = self.event_doc(event);
            self.keep(doc);
            if matches!(event.kind, GrpcEventKind::Received) && self.received >= RECEIVED_CAP {
                return true;
            }
        }
        false
    }

    /// Keeps `doc` unless the serialized array, with its separator, would pass the cap.
    fn keep(&mut self, doc: GrpcEventDoc) {
        let len = serde_json::to_vec(&doc).map_or(usize::MAX, |v| v.len());
        match self.bytes.checked_add(len + 1) {
            Some(total) if total <= EVENTS_CAP => {
                self.bytes = total;
                self.events.push(doc);
            }
            _ => self.dropped += 1,
        }
    }

    /// The last trailers' status code, if any arrived.
    pub(crate) fn status(&self) -> Option<i32> {
        self.status
    }

    /// The result; `url`, `method` and `warnings` arrive scrubbed. `status` is reported only
    /// when `end` is `status`.
    pub(crate) fn doc(
        self,
        url: String,
        method: String,
        end: &str,
        status: Option<i32>,
        warnings: Vec<String>,
    ) -> GrpcCallDoc {
        let status = status.filter(|_| end == "status");
        GrpcCallDoc {
            url,
            method,
            end: end.to_owned(),
            status,
            status_name: status.map(|s| grpc_status_name(s).to_owned()),
            events: self.events,
            sent: self.sent,
            received: self.received,
            dropped: self.dropped,
            warnings,
        }
    }

    /// One event as its doc, with every text that leaves the tool scrubbed.
    fn event_doc(&self, event: &GrpcEvent) -> GrpcEventDoc {
        let (data, truncated) = self
            .redactor
            .scrub_cut(&event.data, DATA_CAP, event.truncated);
        let mut doc = GrpcEventDoc {
            seq: event.seq,
            at: stamp(event.at),
            kind: String::new(),
            data,
            size: event.size,
            truncated,
            index: None,
            metadata: None,
            status: None,
            status_name: None,
            message: None,
        };
        doc.kind = match &event.kind {
            GrpcEventKind::Connecting => "connecting",
            GrpcEventKind::Headers { metadata } => {
                doc.metadata = Some(self.metadata(metadata));
                "headers"
            }
            GrpcEventKind::Sent { index } => {
                doc.index = Some(*index);
                "sent"
            }
            GrpcEventKind::Received => "received",
            GrpcEventKind::Trailers {
                status,
                message,
                metadata,
            } => {
                doc.metadata = Some(self.metadata(metadata));
                doc.status = Some(*status);
                doc.status_name = Some(grpc_status_name(*status).to_owned());
                doc.message = Some(self.redactor.scrub(message));
                "trailers"
            }
            _ => "error",
        }
        .to_owned();
        doc
    }

    /// Metadata pairs as docs with each value scrubbed.
    fn metadata(&self, pairs: &[(String, String)]) -> Vec<MetadataDoc> {
        (pairs.iter())
            .map(|(name, value)| MetadataDoc {
                name: name.clone(),
                value: self.redactor.scrub(value),
            })
            .collect()
    }
}
