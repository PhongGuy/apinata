//! The `ws_exchange` tool's arguments, stops, message choice and result.
//!
//! Core's `WsSession::collect` runs the stop loop; this module only turns `until` into its
//! stops and turns each batch it hands over into capped, scrubbed event docs.

use std::collections::BTreeMap;
use std::time::{Duration, SystemTime};

use apinata_core::{
    ClosedBy, RequestFile, WsBatch, WsDirection, WsEnd, WsEvent, WsEventKind, WsStops,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::capped::Capped;
use crate::redact::Redactor;

/// The most of one event's `data` a result carries.
const DATA_CAP: usize = 16 * 1024;
/// The most a result's serialized `events` array may take.
const EVENTS_CAP: usize = 256 * 1024;

/// Arguments of `ws_exchange`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct WsExchangeArgs {
    /// The WebSocket request's item path, relative to the collection root.
    pub path: String,
    /// The environment to resolve variables from; the collection's default when absent.
    pub environment: Option<String>,
    /// Variables that override every other source for this call.
    #[serde(default)]
    pub vars: BTreeMap<String, String>,
    /// Which saved messages to send: `"all"` (the default) sends every one whose data is not
    /// blank, in file order; a list of titles sends those in that order; `[]` sends none.
    pub messages: Option<MessagePick>,
    /// Text messages to send after the saved ones, with variables resolved.
    #[serde(default)]
    pub text: Vec<String>,
    /// When to stop collecting and close the socket.
    #[serde(default)]
    pub until: Until,
}

/// The saved messages to send.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(untagged)]
pub(crate) enum MessagePick {
    /// Every saved message whose data is not blank.
    All(AllWord),
    /// These titles, in this order.
    Titles(Vec<String>),
}

/// The word `all`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum AllWord {
    /// Every saved message.
    All,
}

/// The stops of one exchange; the first one reached ends it.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Until {
    /// Stop after this many received messages (200 when absent).
    #[schemars(range(min = 1, max = 200))]
    pub count: Option<u64>,
    /// Stop after this many milliseconds without a message (2000 when absent).
    #[schemars(range(min = 1, max = 10000))]
    pub idle_ms: Option<u64>,
    /// Stop after this many milliseconds in all (30000 when absent).
    #[schemars(range(min = 1, max = 60000))]
    pub max_ms: Option<u64>,
}

/// Core's stops from `until`: count 200, idle 2000 ms and max 30000 ms when absent. A value
/// outside its range is an error naming the field; the schema's ranges are not enforced on input.
pub(crate) fn stops(until: &Until) -> Result<WsStops, String> {
    let count = in_range("until.count", until.count, 200, 200)?;
    let idle = in_range("until.idle_ms", until.idle_ms, 2000, 10000)?;
    let max = in_range("until.max_ms", until.max_ms, 30000, 60000)?;
    Ok(WsStops::new()
        .count(usize::try_from(count).unwrap_or(usize::MAX))
        .idle(Duration::from_millis(idle))
        .max(Duration::from_millis(max)))
}

/// `value`, or `default` when absent, if it lies in 1 to `max`.
pub(crate) fn in_range(
    name: &str,
    value: Option<u64>,
    default: u64,
    max: u64,
) -> Result<u64, String> {
    match value.unwrap_or(default) {
        v @ 1.. if v <= max => Ok(v),
        v => Err(format!(
            "`{name}` is {v}; it must be 1 to {max}; nothing was sent"
        )),
    }
}

/// An event's time as RFC 3339 in UTC with milliseconds, the shape every event doc carries.
pub(crate) fn stamp(at: SystemTime) -> String {
    let at = jiff::Timestamp::try_from(at).unwrap_or(if at > std::time::UNIX_EPOCH {
        jiff::Timestamp::MAX
    } else {
        jiff::Timestamp::MIN
    });
    at.strftime("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

/// The indexes of the saved messages `pick` names, in sending order. An unknown title is an
/// error listing the titles there are; a flat-form message has no title to name.
pub(crate) fn chosen(file: &RequestFile, pick: Option<&MessagePick>) -> Result<Vec<usize>, String> {
    let messages = file.ws_messages();
    let Some(MessagePick::Titles(titles)) = pick else {
        let filled = messages.iter().enumerate();
        return Ok(filled
            .filter(|(_, m)| !m.data.trim().is_empty())
            .map(|(i, _)| i)
            .collect());
    };
    titles
        .iter()
        .map(|title| {
            messages
                .iter()
                .position(|m| &m.title == title)
                .ok_or_else(|| {
                    let known: Vec<String> = messages
                        .iter()
                        .filter(|m| !m.title.is_empty())
                        .map(|m| format!("`{}`", m.title))
                        .collect();
                    let known = if known.is_empty() {
                        "this request has no titled messages".to_owned()
                    } else {
                        format!("the titles are {}", known.join(", "))
                    };
                    format!("no message titled `{title}`; {known}; nothing was sent")
                })
        })
        .collect()
}

/// The result of `ws_exchange`.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub(crate) struct WsExchangeDoc {
    /// The URL connected to, with secrets scrubbed.
    pub url: String,
    /// The session's events in order, until the size cap.
    pub events: Vec<WsEventDoc>,
    /// Why collecting stopped: `count`, `idle`, `max_time` or `closed`.
    pub end: String,
    /// The close that ended the socket; absent when no close event arrived.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub close: Option<WsCloseDoc>,
    /// Messages sent.
    pub sent: u64,
    /// Messages received.
    pub received: u64,
    /// Events not in `events`: evicted by the session or past the size cap.
    pub dropped: u64,
    /// The request's send-time warnings, as send_request lists them, then notes about the
    /// exchange.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// One event of the session.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub(crate) struct WsEventDoc {
    /// Position in the session, from 0.
    pub seq: u64,
    /// When it happened, RFC 3339 UTC with milliseconds.
    pub at: String,
    /// `outgoing`, `incoming` or `info`.
    pub direction: String,
    /// `connecting`, `opened`, `sent`, `received`, `closed` or `error`.
    pub kind: String,
    /// The payload as text, scrubbed and cut to 16 KiB.
    pub data: String,
    /// The payload's size on the wire in bytes.
    pub size: u64,
    /// Whether `data` was cut.
    pub truncated: bool,
    /// The handshake status, on `opened`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    /// The negotiated subprotocol, on `opened`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
    /// The saved message's title, on `sent`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The message's declared type, on `sent`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_type: Option<String>,
    /// Whether the frame was binary, on `received`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binary: Option<bool>,
    /// The close code, on `closed` when one was exchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<u16>,
    /// The close reason, on `closed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Who ended the connection, on `closed`: `client`, `server` or `dropped`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    /// The hidden characters a sent message held, on `sent` when there are any.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// The close that ended the socket.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub(crate) struct WsCloseDoc {
    /// The close code; absent when no close frame carried one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<u16>,
    /// The close reason, empty when none was given.
    pub reason: String,
    /// `client`, `server` or `dropped`.
    pub by: String,
}

/// The `collect` sink: event docs under the caps, counters, and the close it saw.
pub(crate) struct Collector<'a> {
    redactor: &'a Redactor,
    kept: Capped<WsEventDoc>,
    sent: u64,
    received: u64,
    close: Option<WsCloseDoc>,
}

impl<'a> Collector<'a> {
    /// An empty sink that scrubs every text with `redactor`.
    pub(crate) fn new(redactor: &'a Redactor) -> Collector<'a> {
        Collector {
            redactor,
            kept: Capped::new(EVENTS_CAP),
            sent: 0,
            received: 0,
            close: None,
        }
    }

    /// Count and keep `batch`'s events. Counters and the close see every event; an event whose
    /// doc would push the array past the cap is counted as dropped instead of kept.
    pub(crate) fn batch(&mut self, batch: &WsBatch) {
        self.kept.dropped += batch.dropped;
        for event in &batch.events {
            match &event.kind {
                WsEventKind::Sent { .. } => self.sent += 1,
                WsEventKind::Received { .. } => self.received += 1,
                WsEventKind::Closed { code, reason, by } => {
                    self.close = Some(WsCloseDoc {
                        code: *code,
                        reason: self.redactor.scrub(reason),
                        by: by_name(*by).to_owned(),
                    });
                }
                _ => {}
            }
            let doc = self.event_doc(event);
            self.kept.keep(doc);
        }
    }

    /// The result; `url` and `warnings` arrive scrubbed.
    pub(crate) fn doc(self, url: String, end: &WsEnd, warnings: Vec<String>) -> WsExchangeDoc {
        let end = match end {
            WsEnd::Count => "count",
            WsEnd::Idle => "idle",
            WsEnd::MaxTime => "max_time",
            _ => "closed",
        };
        WsExchangeDoc {
            url,
            events: self.kept.events,
            end: end.to_owned(),
            close: self.close,
            sent: self.sent,
            received: self.received,
            dropped: self.kept.dropped,
            warnings,
        }
    }

    /// One event as its doc, with every text that leaves the tool scrubbed.
    fn event_doc(&self, event: &WsEvent) -> WsEventDoc {
        let direction = match event.direction {
            WsDirection::Outgoing => "outgoing",
            WsDirection::Incoming => "incoming",
            _ => "info",
        };
        let (data, truncated) = self
            .redactor
            .scrub_cut(&event.data, DATA_CAP, event.truncated);
        let mut doc = WsEventDoc {
            seq: event.seq,
            at: stamp(event.at),
            direction: direction.to_owned(),
            kind: String::new(),
            data,
            size: event.size,
            truncated,
            status: None,
            protocol: None,
            title: None,
            message_type: None,
            binary: None,
            code: None,
            reason: None,
            by: None,
            warnings: Vec::new(),
        };
        doc.kind = match &event.kind {
            WsEventKind::Connecting => "connecting",
            WsEventKind::Opened {
                status, protocol, ..
            } => {
                doc.status = Some(*status);
                doc.protocol = protocol.as_deref().map(|p| self.redactor.scrub(p));
                "opened"
            }
            WsEventKind::Sent {
                title,
                message_type,
                warnings,
            } => {
                doc.title = title.clone().filter(|t| !t.is_empty());
                doc.message_type = Some(message_type.clone());
                doc.warnings = (warnings.iter())
                    .map(|w| self.redactor.scrub(&w.to_string()))
                    .collect();
                "sent"
            }
            WsEventKind::Received { binary } => {
                doc.binary = Some(*binary);
                "received"
            }
            WsEventKind::Closed { code, reason, by } => {
                doc.code = *code;
                doc.reason = Some(self.redactor.scrub(reason));
                doc.by = Some(by_name(*by).to_owned());
                "closed"
            }
            _ => "error",
        }
        .to_owned();
        doc
    }
}

/// The name of the side that ended a connection.
fn by_name(by: ClosedBy) -> &'static str {
    match by {
        ClosedBy::Server => "server",
        ClosedBy::Client => "client",
        _ => "dropped",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(data_len: usize) -> WsEventDoc {
        WsEventDoc {
            seq: 0,
            at: "2026-01-01T00:00:00.000Z".to_owned(),
            direction: "incoming".to_owned(),
            kind: "received".to_owned(),
            data: "x".repeat(data_len),
            size: 0,
            truncated: false,
            status: None,
            protocol: None,
            title: None,
            message_type: None,
            binary: None,
            code: None,
            reason: None,
            by: None,
            warnings: Vec::new(),
        }
    }

    fn json_len(value: &impl Serialize) -> usize {
        serde_json::to_vec(value).unwrap().len()
    }

    #[test]
    fn an_event_stamp_is_utc_with_milliseconds() {
        let at = std::time::UNIX_EPOCH + std::time::Duration::from_nanos(1_893_553_445_123_999_000);
        assert_eq!(stamp(at), "2030-01-02T03:04:05.123Z");
        assert_eq!(stamp(std::time::UNIX_EPOCH), "1970-01-01T00:00:00.000Z");
    }

    #[test]
    fn events_fill_the_cap_exactly_and_never_pass_it() {
        // Fill with equal docs, then size a last doc so the array lands on the cap byte for
        // byte: kept docs plus a comma each, minus one, plus the two brackets.
        let redactor = Redactor::default();
        let mut c = Collector::new(&redactor);
        let base = json_len(&doc(0));
        let k = 200;
        for _ in 0..k {
            c.kept.keep(doc(1000));
        }
        let used = k * (base + 1000) + (k - 1) + 2;
        let last = EVENTS_CAP - used - 1 - base;
        c.kept.keep(doc(last));
        assert_eq!(
            c.kept.events.len(),
            k + 1,
            "the doc that fits exactly was dropped"
        );
        assert_eq!(json_len(&c.kept.events), EVENTS_CAP);

        // Any further doc, even an empty one, would pass the cap.
        c.kept.keep(doc(0));
        assert_eq!(c.kept.events.len(), k + 1);
        assert_eq!(c.kept.dropped, 1);
        assert!(json_len(&c.kept.events) <= EVENTS_CAP);
    }
}
