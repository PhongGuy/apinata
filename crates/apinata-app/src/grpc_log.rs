//! The tab's bounded copy of a gRPC call's events, and how each event reads as a row.

use std::collections::VecDeque;

use apinata_core::{GrpcBatch, GrpcEvent, GrpcEventKind};

use crate::body_text::{beautify_json, format_size};
use crate::live_stream::preview;
use crate::log_feed::clock_label;
use crate::ws_log::{LOG_BYTES, LOG_EVENTS, WsRow};

/// The newest events of the tab's current gRPC call.
#[derive(Debug)]
pub struct GrpcTabLog {
    rows: VecDeque<GrpcEvent>,
    bytes: usize,
    next_seq: u64,
    dropped: u64,
    appended: u64,
    evicted: u64,
    max_events: usize,
    max_bytes: usize,
}

impl Default for GrpcTabLog {
    fn default() -> Self {
        Self::new()
    }
}

impl GrpcTabLog {
    /// A log with the same caps as the WebSocket log.
    pub fn new() -> GrpcTabLog {
        Self::with_caps(LOG_EVENTS, LOG_BYTES)
    }

    /// A log that keeps at most `max_events` events and `max_bytes` bytes of their data.
    pub fn with_caps(max_events: usize, max_bytes: usize) -> GrpcTabLog {
        GrpcTabLog {
            rows: VecDeque::new(),
            bytes: 0,
            next_seq: 0,
            dropped: 0,
            appended: 0,
            evicted: 0,
            max_events,
            max_bytes,
        }
    }

    /// The seq to read the call's events from next.
    pub fn next_seq(&self) -> u64 {
        self.next_seq
    }

    /// Appends the batch's events not yet held, then evicts the oldest past the caps.
    pub fn absorb(&mut self, batch: &GrpcBatch) {
        self.dropped += batch.dropped;
        // A batch may repeat events an earlier read already returned; only newer seqs count.
        for event in &batch.events {
            if event.seq < self.next_seq {
                continue;
            }
            self.next_seq = event.seq + 1;
            self.bytes += event.data.len();
            self.rows.push_back(event.clone());
            self.appended += 1;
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
            self.evicted += 1;
        }
    }

    /// Empties the log to read a new call from seq 0.
    pub fn restart(&mut self) {
        self.evicted += self.rows.len() as u64;
        self.rows.clear();
        self.bytes = 0;
        self.next_seq = 0;
        self.dropped = 0;
    }

    /// Empties the shown rows and the dropped count; the read cursor stays so old events do not
    /// return.
    pub fn clear(&mut self) {
        self.evicted += self.rows.len() as u64;
        self.rows.clear();
        self.bytes = 0;
        self.dropped = 0;
    }

    /// Every kept event, oldest first.
    pub fn events(&self) -> impl ExactSizeIterator<Item = &GrpcEvent> {
        self.rows.iter()
    }

    /// Events lost to the call's ring or to this log's caps.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Events ever appended; with [`GrpcTabLog::evicted`] it numbers rows across evictions.
    pub fn appended(&self) -> u64 {
        self.appended
    }

    /// Events ever removed from the front, by the caps, Clear or a new call.
    pub fn evicted(&self) -> u64 {
        self.evicted
    }
}

/// The row for `event`: direction marker, clock time, lifecycle or status label, preview and size.
pub fn grpc_row(event: &GrpcEvent) -> WsRow {
    let (marker, size) = match event.kind {
        GrpcEventKind::Sent { .. } => ("↑", format_size(event.size)),
        GrpcEventKind::Received => ("↓", format_size(event.size)),
        _ => ("·", String::new()),
    };
    let label = match &event.kind {
        GrpcEventKind::Connecting => "Connecting".to_owned(),
        GrpcEventKind::Headers { .. } => "Headers".to_owned(),
        GrpcEventKind::Sent { .. } | GrpcEventKind::Received => String::new(),
        GrpcEventKind::Trailers { .. } => event.data.clone(),
        GrpcEventKind::Error => "Error".to_owned(),
        _ => "Event".to_owned(),
    };
    let preview = match metadata(&event.kind) {
        Some(pairs) => pairs
            .iter()
            .map(|(name, value)| format!("{name}: {value}"))
            .collect::<Vec<_>>()
            .join(", "),
        None => preview(&event.data),
    };
    WsRow {
        marker,
        time: clock_label(event.at),
        label,
        preview,
        size,
        truncated: event.truncated,
        error: false,
    }
}

/// The full text of `event`: metadata one pair per line, messages pretty-printed when JSON.
pub fn grpc_expanded(event: &GrpcEvent) -> String {
    match metadata(&event.kind) {
        Some(pairs) if !pairs.is_empty() => pairs
            .iter()
            .map(|(name, value)| format!("{name}: {value}"))
            .collect::<Vec<_>>()
            .join("\n"),
        Some(_) => event.data.clone(),
        None => match event.kind {
            GrpcEventKind::Sent { .. } | GrpcEventKind::Received => {
                beautify_json(&event.data).unwrap_or_else(|_| event.data.clone())
            }
            _ => event.data.clone(),
        },
    }
}

fn metadata(kind: &GrpcEventKind) -> Option<&[(String, String)]> {
    match kind {
        GrpcEventKind::Headers { metadata } | GrpcEventKind::Trailers { metadata, .. } => {
            Some(metadata)
        }
        _ => None,
    }
}
