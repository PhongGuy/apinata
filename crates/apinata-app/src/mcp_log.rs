//! The tab's bounded copy of an MCP session's events, and how each event reads as a row.

use std::collections::VecDeque;

use apinata_core::{McpBatch, McpDirection, McpEvent, McpEventKind};

use crate::body_text::{beautify_json, format_size};
use crate::log_feed::clock_label;
use crate::ws_log::{LOG_BYTES, LOG_EVENTS, WsRow, preview};

/// The newest events of the tab's current MCP session.
#[derive(Debug)]
pub struct McpTabLog {
    rows: VecDeque<McpEvent>,
    bytes: usize,
    next_seq: u64,
    dropped: u64,
    max_events: usize,
    max_bytes: usize,
}

impl Default for McpTabLog {
    fn default() -> Self {
        Self::new()
    }
}

impl McpTabLog {
    /// A log with the same caps as the WebSocket log.
    pub fn new() -> McpTabLog {
        Self::with_caps(LOG_EVENTS, LOG_BYTES)
    }

    /// A log that keeps at most `max_events` events and `max_bytes` bytes of their data.
    pub fn with_caps(max_events: usize, max_bytes: usize) -> McpTabLog {
        McpTabLog {
            rows: VecDeque::new(),
            bytes: 0,
            next_seq: 0,
            dropped: 0,
            max_events,
            max_bytes,
        }
    }

    /// The seq to read the session's events from next.
    pub fn next_seq(&self) -> u64 {
        self.next_seq
    }

    /// Appends the batch's events not yet held, then evicts the oldest past the caps.
    pub fn absorb(&mut self, batch: &McpBatch) {
        self.dropped += batch.dropped;
        // A batch may repeat events an earlier read already returned; only newer seqs count.
        for event in &batch.events {
            if event.seq < self.next_seq {
                continue;
            }
            self.next_seq = event.seq + 1;
            self.bytes += event.data.len();
            self.rows.push_back(event.clone());
        }
        // The newest event stays even when it alone is over the byte cap.
        while self.rows.len() > self.max_events
            || (self.bytes > self.max_bytes && self.rows.len() > 1)
        {
            let Some(old) = self.rows.pop_front() else {
                break;
            };
            self.bytes -= old.data.len();
            self.dropped += 1;
        }
    }

    /// Empties the log to read a new session from seq 0.
    pub fn restart(&mut self) {
        self.rows.clear();
        self.bytes = 0;
        self.next_seq = 0;
        self.dropped = 0;
    }

    /// Every kept event, oldest first.
    pub fn events(&self) -> impl ExactSizeIterator<Item = &McpEvent> {
        self.rows.iter()
    }

    /// Events lost to the session's ring or to this log's caps.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }
}

/// The row for `event`: direction marker, clock time, method or lifecycle label, preview and size.
pub fn mcp_row(event: &McpEvent) -> WsRow {
    let marker = match event.direction {
        McpDirection::Outgoing => "↑",
        McpDirection::Incoming => "↓",
        _ => "·",
    };
    let size = match event.kind {
        McpEventKind::Sent { .. }
        | McpEventKind::Received { .. }
        | McpEventKind::Notification { .. } => format_size(event.size),
        _ => String::new(),
    };
    WsRow {
        marker,
        time: clock_label(event.at),
        label: label(&event.kind),
        preview: preview(&event.data),
        size,
        truncated: event.truncated,
        error: false,
    }
}

/// The full text of `event` for an expanded row: its data, pretty-printed when it is JSON.
pub fn mcp_expanded(event: &McpEvent) -> String {
    beautify_json(&event.data).unwrap_or_else(|_| event.data.clone())
}

fn label(kind: &McpEventKind) -> String {
    match kind {
        McpEventKind::Sent { method } | McpEventKind::Received { method } => {
            method.clone().unwrap_or_else(|| "response".to_owned())
        }
        McpEventKind::Notification { method } => method.clone(),
        McpEventKind::Refused { method } => format!("Refused {method}"),
        McpEventKind::Stdout => "stdout".to_owned(),
        McpEventKind::Stderr => "stderr".to_owned(),
        McpEventKind::Error => "Error".to_owned(),
        McpEventKind::Connecting => "Connecting".to_owned(),
        McpEventKind::Connected => "Connected".to_owned(),
        McpEventKind::Closed => "Closed".to_owned(),
        _ => "Event".to_owned(),
    }
}
