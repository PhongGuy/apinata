//! The `apinata ws` transcript: each event of a WebSocket session as one stamped line. Only
//! counters are kept, so a long session costs no memory here.

use apinata_core::{ClosedBy, WsBatch, WsEvent, WsEventKind};
use chrono::{DateTime, Local};

/// The sink `collect` feeds: prints each batch and counts what it saw.
pub struct Printer {
    received: u64,
    errored: bool,
}

impl Printer {
    /// A printer for text lines; `json` selects JSON lines once that form exists.
    pub fn new(_json: bool) -> Printer {
        Printer {
            received: 0,
            errored: false,
        }
    }

    /// The `collect` sink: an eviction line when `batch.dropped > 0`, then one line per event.
    pub fn batch(&mut self, batch: &WsBatch) {
        if batch.dropped > 0 {
            outln!("{} * {} events dropped", stamp(Local::now()), batch.dropped);
        }
        for event in &batch.events {
            match event.kind {
                WsEventKind::Received { .. } => self.received += 1,
                WsEventKind::Error => self.errored = true,
                _ => {}
            }
            outln!("{}", text_line(event));
        }
    }

    pub fn received(&self) -> u64 {
        self.received
    }

    /// True once an `Error` event printed.
    pub fn errored(&self) -> bool {
        self.errored
    }
}

/// Local wall-clock time to the millisecond, the stamp every line starts with.
fn stamp(at: DateTime<Local>) -> String {
    at.format("%H:%M:%S%.3f").to_string()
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
        WsEventKind::Sent { title, .. } => match title {
            Some(t) if !t.is_empty() => format!("> [{}] {data}", escape(t)),
            _ => format!("> {data}"),
        },
        WsEventKind::Received { binary: true } => {
            format!("< [binary {} bytes] {data}", event.size)
        }
        WsEventKind::Received { .. } => format!("< {data}"),
        WsEventKind::Closed { code, reason, by } => closed(*code, reason, *by),
        _ => format!("! {data}"),
    };
    let cut = if event.truncated {
        format!(" [cut, {} bytes]", event.size)
    } else {
        String::new()
    };
    format!("{} {body}{cut}", stamp(event.at.into()))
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
fn escape(text: &str) -> String {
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
