//! The `apinata ws` transcript: each event of a WebSocket session as one stamped line. Only
//! counters are kept, so a long session costs no memory here.

use apinata_core::{ClosedBy, Warning, WsBatch, WsDirection, WsEvent, WsEventKind};
use jiff::tz::TimeZone;
use serde_json::{Value, json};
use std::time::SystemTime;

/// The sink `collect` feeds: prints each batch and counts what it saw.
pub struct Printer {
    json: bool,
    received: u64,
    errored: bool,
}

impl Printer {
    /// A printer for text lines, or for one JSON object per line when `json` is set.
    pub fn new(json: bool) -> Printer {
        Printer {
            json,
            received: 0,
            errored: false,
        }
    }

    /// The `collect` sink: an eviction line when `batch.dropped > 0`, then one line per event.
    pub fn batch(&mut self, batch: &WsBatch) {
        if batch.dropped > 0 {
            outln!(
                "{}",
                eviction_line(batch.dropped, SystemTime::now(), self.json)
            );
        }
        for event in &batch.events {
            match event.kind {
                WsEventKind::Received { .. } | WsEventKind::Event { .. } => self.received += 1,
                WsEventKind::Error
                | WsEventKind::ConnectError { .. }
                | WsEventKind::AckTimedOut { .. }
                | WsEventKind::AckUnanswered { .. } => self.errored = true,
                _ => {}
            }
            if self.json {
                outln!("{}", json_line(event));
            } else {
                outln!("{}", text_line(event));
            }
        }
    }

    pub fn received(&self) -> u64 {
        self.received
    }

    /// True once an `Error`, a refused connect or a missing ack printed.
    pub fn errored(&self) -> bool {
        self.errored
    }
}

/// Local wall-clock time to the millisecond, the stamp every line starts with.
pub(crate) fn stamp(at: SystemTime) -> String {
    local(at).strftime("%H:%M:%S%.3f").to_string()
}

/// `at` in the system's zone.
pub(crate) fn local(at: SystemTime) -> jiff::ZonedDateTime {
    timestamp(at).to_zoned_datetime(TimeZone::system())
}

/// `at` in UTC with milliseconds, the `at` of every JSON event line.
pub(crate) fn utc_millis(at: SystemTime) -> String {
    timestamp(at).strftime("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

/// `at` as a timestamp, clamped to the years -9999 to 9999 the formats can write.
pub(crate) fn timestamp(at: SystemTime) -> jiff::Timestamp {
    jiff::Timestamp::try_from(at).unwrap_or(if at > std::time::UNIX_EPOCH {
        jiff::Timestamp::MAX
    } else {
        jiff::Timestamp::MIN
    })
}

/// Text `HH:MM:SS.mmm * N events dropped` (local time of `at`, the same stamp as event lines),
/// or JSON `{"dropped":N}` with no other field.
pub(crate) fn eviction_line(dropped: u64, at: SystemTime, json: bool) -> String {
    if json {
        json!({ "dropped": dropped }).to_string()
    } else {
        format!("{} * {dropped} events dropped", stamp(at))
    }
}

/// One event as a JSON object: the common fields, then the fields its kind carries.
fn json_line(event: &WsEvent) -> String {
    let direction = match event.direction {
        WsDirection::Outgoing => "outgoing",
        WsDirection::Incoming => "incoming",
        _ => "info",
    };
    let mut line = json!({
        "seq": event.seq,
        "at": utc_millis(event.at),
        "direction": direction,
        "data": event.data,
        "size": event.size,
        "truncated": event.truncated,
    });
    let (kind, extra) = match &event.kind {
        WsEventKind::Connecting => ("connecting", json!({})),
        WsEventKind::Opened {
            status, protocol, ..
        } => ("opened", json!({ "status": status, "protocol": protocol })),
        WsEventKind::Sent {
            title,
            message_type,
            ..
        } => (
            "sent",
            json!({ "title": shown_title(title.as_deref()), "message_type": message_type }),
        ),
        WsEventKind::Received { binary } => ("received", json!({ "binary": binary })),
        WsEventKind::Closed { code, reason, by } => {
            let by = match by {
                ClosedBy::Server => "server",
                ClosedBy::Client => "client",
                _ => "dropped",
            };
            (
                "closed",
                json!({ "code": code, "reason": reason, "by": by }),
            )
        }
        WsEventKind::Connected { sid } => ("connected", json!({ "sid": sid })),
        WsEventKind::ConnectError { message } => ("connect_error", json!({ "message": message })),
        WsEventKind::Emitted {
            title,
            event,
            ack_id,
            ..
        } => (
            "emitted",
            json!({ "title": shown_title(title.as_deref()), "event": event, "ack_id": ack_id }),
        ),
        WsEventKind::Event {
            event,
            ack_requested,
            attachments,
            ..
        } => (
            "event",
            json!({ "event": event, "ack_requested": ack_requested, "attachments": attachments }),
        ),
        WsEventKind::Ack { id, of_seq } => ("ack", json!({ "ack_id": id, "of": of_seq })),
        WsEventKind::AckTimedOut { id, of_seq } => {
            ("ack_timed_out", json!({ "ack_id": id, "of": of_seq }))
        }
        WsEventKind::AckUnanswered { id, of_seq } => {
            ("ack_unanswered", json!({ "ack_id": id, "of": of_seq }))
        }
        WsEventKind::Disconnected { reason } => {
            ("disconnected", json!({ "reason": reason.as_str() }))
        }
        _ => ("error", json!({})),
    };
    line["kind"] = Value::from(kind);
    if let (Value::Object(line), Value::Object(extra)) = (&mut line, extra) {
        line.extend(extra);
    }
    with_warnings_json(&mut line, sent_warnings(&event.kind));
    line.to_string()
}

/// The hidden-character warnings a sent message or emitted event carries.
fn sent_warnings(kind: &WsEventKind) -> &[Warning] {
    match kind {
        WsEventKind::Sent { warnings, .. } | WsEventKind::Emitted { warnings, .. } => warnings,
        _ => &[],
    }
}

/// Adds `warnings` to an event's JSON under `warnings`, left out when there are none.
pub(crate) fn with_warnings_json(line: &mut Value, warnings: &[Warning]) {
    if !warnings.is_empty() {
        let shown: Vec<String> = warnings.iter().map(ToString::to_string).collect();
        line["warnings"] = Value::from(shown);
    }
}

/// `line` with one indented `!` line under it per warning.
pub(crate) fn with_warning_lines(mut line: String, warnings: &[Warning]) -> String {
    for warning in warnings {
        line.push_str("\n  ! ");
        line.push_str(&escape(&warning.to_string()));
    }
    line
}

/// One event as `stamp marker text`, with a cut payload marked by its wire size.
fn text_line(event: &WsEvent) -> String {
    let data = escape(&event.data);
    let body = match &event.kind {
        WsEventKind::Connecting => format!("* connecting {data}"),
        WsEventKind::Opened { protocol, .. } => match protocol {
            Some(p) => format!("* opened {data} (protocol {})", escape(p)),
            None => format!("* opened {data}"),
        },
        WsEventKind::Sent { title, .. } => match shown_title(title.as_deref()) {
            Some(t) => format!("> [{}] {data}", escape(t)),
            None => format!("> {data}"),
        },
        WsEventKind::Received { binary: true } => {
            format!("< [binary {} bytes] {data}", event.size)
        }
        WsEventKind::Received { .. } => format!("< {data}"),
        WsEventKind::Closed { code, reason, by } => closed(*code, reason, *by),
        WsEventKind::Connected { .. } => format!("* connected {data}"),
        WsEventKind::ConnectError { message } => format!("! connect error {}", escape(message)),
        WsEventKind::Emitted {
            title,
            event,
            ack_id,
            ..
        } => {
            let mut line = match shown_title(title.as_deref()) {
                Some(t) => format!("> [{}] {} {data}", escape(t), event_name(event)),
                None => format!("> {} {data}", event_name(event)),
            };
            if let Some(id) = ack_id {
                line.push_str(&format!(" (ack {id})"));
            }
            line
        }
        WsEventKind::Event {
            event,
            ack_requested,
            ..
        } => {
            let asked = if *ack_requested {
                " (ack requested)"
            } else {
                ""
            };
            format!("< {} {data}{asked}", event_name(event))
        }
        WsEventKind::Ack { id, .. } => format!("< ack {id} {data}"),
        WsEventKind::AckTimedOut { id, .. } => format!("! ack {id} timed out: {data}"),
        WsEventKind::AckUnanswered { id, .. } => format!("! ack {id} unanswered: {data}"),
        WsEventKind::Disconnected { reason } => match data.as_str() {
            "" => format!("* disconnected {}", reason.as_str()),
            d => format!("* disconnected {}: {d}", reason.as_str()),
        },
        _ => format!("! {data}"),
    };
    let cut = if event.truncated {
        format!(" [cut, {} bytes]", event.size)
    } else {
        String::new()
    };
    let line = format!("{} {body}{cut}", stamp(event.at));
    with_warning_lines(line, sent_warnings(&event.kind))
}

/// A Socket.IO event name, JSON-quoted so spaces and control characters stay unambiguous.
fn event_name(event: &str) -> String {
    escape(&serde_json::Value::from(event).to_string())
}

/// A sent message's title, with an empty one treated as untitled in both output forms.
fn shown_title(title: Option<&str>) -> Option<&str> {
    title.filter(|t| !t.is_empty())
}

/// The close line: who closed it with the code and reason present, or a dropped connection.
fn closed(code: Option<u16>, reason: &str, by: ClosedBy) -> String {
    let reason = escape(reason);
    let side = match by {
        ClosedBy::Server => "server",
        ClosedBy::Client => "client",
        _ => {
            return match reason.as_str() {
                "" => "* connection dropped".to_owned(),
                r => format!("* connection dropped {r}"),
            };
        }
    };
    let mut line = format!("* closed by {side}");
    if let Some(code) = code {
        line.push_str(&format!(" {code}"));
    }
    if !reason.is_empty() {
        line.push(' ');
        line.push_str(&reason);
    }
    line
}

/// `text` with control characters escaped (`\n`, `\t`, `\u{1}`), so every event stays one line.
pub(crate) fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_control() {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{eviction_line, json_line};
    use apinata_core::{GrpcEvent, GrpcEventKind, WsDirection, WsEvent, WsEventKind};
    use std::time::{Duration, SystemTime};

    const TZ_CHILD: &str = "APINATA_WS_OUT_TZ_CHILD";
    const THIS_TEST: &str = "ws_out::tests::local_stamps_follow_the_zone_and_keep_milliseconds";

    fn at_nanos(n: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_nanos(n)
    }

    #[test]
    fn json_events_are_stamped_in_utc_with_milliseconds() {
        let at = at_nanos(1_893_553_445_123_999_000);
        let kind = WsEventKind::Received { binary: false };
        let ws = WsEvent::new(1, at, WsDirection::Incoming, kind, "x".into(), 1, false);
        let ws: serde_json::Value = serde_json::from_str(&json_line(&ws)).unwrap();
        assert_eq!(ws["at"], "2030-01-02T03:04:05.123Z");
        let grpc = GrpcEvent::new(1, at, GrpcEventKind::Received, "{}".into(), 2, false);
        let grpc: serde_json::Value =
            serde_json::from_str(&crate::grpc_out::json_line(&grpc)).unwrap();
        assert_eq!(grpc["at"], "2030-01-02T03:04:05.123Z");
    }

    // The zone is set in a child process, so the shared test process keeps its own.
    #[test]
    fn local_stamps_follow_the_zone_and_keep_milliseconds() {
        if std::env::var_os(TZ_CHILD).is_some() {
            let winter = at_nanos(1_893_553_445_123_999_000);
            assert_eq!(
                eviction_line(2, winter, false),
                "04:04:05.123 * 2 events dropped"
            );
            let summer = at_nanos(1_909_224_000_500_000_000);
            assert_eq!(
                eviction_line(2, summer, false),
                "14:00:00.500 * 2 events dropped"
            );
            assert_eq!(
                crate::watch::rerun_line(winter),
                "--- rerun at 04:04:05 ---"
            );
            return;
        }
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", THIS_TEST, "--test-threads=1"])
            .env(TZ_CHILD, "1")
            .env("TZ", "Europe/Berlin")
            .output()
            .expect("the test binary re-runs");
        let out = String::from_utf8_lossy(&child.stdout);
        assert!(child.status.success() && out.contains("1 passed"), "{out}");
    }

    #[test]
    fn eviction_lines_have_a_fixed_format() {
        let at = SystemTime::UNIX_EPOCH + Duration::from_millis(86_400_000 + 1_234);
        let stamp = super::local(at).strftime("%H:%M:%S%.3f").to_string();
        assert_eq!(stamp.len(), 12);
        assert_eq!(
            eviction_line(3, at, false),
            format!("{stamp} * 3 events dropped")
        );
        assert_eq!(
            eviction_line(1, at, false),
            format!("{stamp} * 1 events dropped")
        );
        let json: serde_json::Value =
            serde_json::from_str(&eviction_line(3, at, true)).expect("json");
        assert_eq!(json, serde_json::json!({"dropped": 3}));
    }
}
