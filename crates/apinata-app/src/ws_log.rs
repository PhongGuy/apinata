//! The tab's bounded copy of a WebSocket session's events, and how each event reads as a row.

use std::collections::VecDeque;

use apinata_core::{ClosedBy, WsBatch, WsDirection, WsEvent, WsEventKind};

use crate::body_text::{beautify_json, format_size};
use crate::log_feed::clock_label;

/// Events the tab keeps.
pub const LOG_EVENTS: usize = 2_000;
/// Event data bytes the tab keeps.
pub const LOG_BYTES: usize = 16 << 20;
/// Characters of a row's preview before it is cut.
const PREVIEW_CHARS: usize = 200;

/// The newest events of every session the tab opened, each keyed by the session's generation.
#[derive(Debug)]
pub struct WsLog {
    rows: VecDeque<(u64, WsEvent)>,
    bytes: usize,
    generation: u64,
    next_seq: u64,
    dropped: u64,
    appended: u64,
    evicted: u64,
    max_events: usize,
    max_bytes: usize,
}

impl Default for WsLog {
    fn default() -> Self {
        Self::new()
    }
}

impl WsLog {
    /// A log with the default caps.
    pub fn new() -> WsLog {
        Self::with_caps(LOG_EVENTS, LOG_BYTES)
    }

    /// A log that keeps at most `max_events` events and `max_bytes` bytes of their data.
    pub fn with_caps(max_events: usize, max_bytes: usize) -> WsLog {
        WsLog {
            rows: VecDeque::new(),
            bytes: 0,
            generation: 0,
            next_seq: 0,
            dropped: 0,
            appended: 0,
            evicted: 0,
            max_events,
            max_bytes,
        }
    }

    /// The current session's generation, counting from 0.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The seq to read the current session's events from.
    pub fn next_seq(&self) -> u64 {
        self.next_seq
    }

    /// Starts a new session's generation and reads it from seq 0; earlier rows stay.
    pub fn restart(&mut self) {
        self.generation += 1;
        self.next_seq = 0;
    }

    /// Appends a batch read from the current session, then evicts the oldest rows past the caps.
    pub fn absorb(&mut self, batch: &WsBatch) {
        self.dropped += batch.dropped;
        if let Some(last) = batch.events.last() {
            self.next_seq = last.seq + 1;
        }
        for event in &batch.events {
            self.bytes += event.data.len();
            self.rows.push_back((self.generation, event.clone()));
            self.appended += 1;
        }
        // The newest row stays even when it alone is over the byte cap, as the core ring does.
        while self.rows.len() > self.max_events
            || (self.bytes > self.max_bytes && self.rows.len() > 1)
        {
            let Some((_, old)) = self.rows.pop_front() else {
                break;
            };
            self.bytes -= old.data.len();
            self.dropped += 1;
            self.evicted += 1;
        }
    }

    /// Every kept event with its generation, oldest first.
    pub fn entries(&self) -> impl ExactSizeIterator<Item = (u64, &WsEvent)> {
        self.rows.iter().map(|(g, e)| (*g, e))
    }

    /// Every kept event, oldest first.
    pub fn events(&self) -> impl ExactSizeIterator<Item = &WsEvent> {
        self.rows.iter().map(|(_, e)| e)
    }

    /// Events lost to the session's ring or to this log's caps.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Empties the rows and the dropped count; the generation and the cursor stay.
    pub fn clear(&mut self) {
        self.evicted += self.rows.len() as u64;
        self.rows.clear();
        self.bytes = 0;
        self.dropped = 0;
    }

    /// Indexes of the events whose label or data hold `query`, ignoring case.
    pub fn find(&self, query: &str) -> Vec<usize> {
        let query = query.to_lowercase();
        (0..self.rows.len())
            .filter(|&i| self.matches(i, &query))
            .collect()
    }

    /// Whether kept row `ix`'s label or data holds `needle`, which is already lowercase.
    pub fn matches(&self, ix: usize, needle: &str) -> bool {
        self.rows.get(ix).is_some_and(|(_, e)| {
            needle.is_empty()
                || label(&e.kind).to_lowercase().contains(needle)
                || e.data.to_lowercase().contains(needle)
        })
    }

    /// Kept row `ix`, oldest first, with its generation.
    pub fn entry(&self, ix: usize) -> Option<(u64, &WsEvent)> {
        self.rows.get(ix).map(|(g, e)| (*g, e))
    }

    /// Rows ever appended; with [`WsLog::evicted`] it numbers rows across evictions.
    pub fn appended(&self) -> u64 {
        self.appended
    }

    /// Rows ever removed from the front, by the caps or by Clear.
    pub fn evicted(&self) -> u64 {
        self.evicted
    }
}

/// One event as the log pane draws it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WsRow {
    /// `↑` sent, `↓` received, `·` a connection event.
    pub marker: &'static str,
    /// The local clock time.
    pub time: String,
    /// What happened: a message's title or type, or the connection event.
    pub label: String,
    /// The data's first line, cut.
    pub preview: String,
    /// The wire size of a message; empty for connection events.
    pub size: String,
    /// Whether the data was cut before it reached the log.
    pub truncated: bool,
}

/// The row for `event`: direction marker, clock time, kind label, one-line preview and wire size.
pub fn ws_row(event: &WsEvent) -> WsRow {
    let marker = match event.direction {
        WsDirection::Outgoing => "↑",
        WsDirection::Incoming => "↓",
        _ => "·",
    };
    let size = match event.kind {
        WsEventKind::Sent { .. } | WsEventKind::Received { .. } => format_size(event.size),
        _ => String::new(),
    };
    WsRow {
        marker,
        time: clock_label(event.at),
        label: label(&event.kind),
        // A close row's label already carries the reason that core also stores as its data.
        preview: match event.kind {
            WsEventKind::Closed { .. } => String::new(),
            _ => preview(&event.data),
        },
        size,
        truncated: event.truncated,
    }
}

/// The event's full text as the expanded row shows it: JSON pretty-printed when it parses.
pub fn expanded(event: &WsEvent) -> String {
    beautify_json(&event.data).unwrap_or_else(|_| event.data.clone())
}

fn label(kind: &WsEventKind) -> String {
    match kind {
        WsEventKind::Connecting => "Connecting".to_owned(),
        WsEventKind::Opened { protocol, .. } => match protocol {
            Some(p) => format!("Connected ({p})"),
            None => "Connected".to_owned(),
        },
        WsEventKind::Sent {
            title,
            message_type,
        } => title.clone().unwrap_or_else(|| message_type.clone()),
        WsEventKind::Received { binary: true } => "binary".to_owned(),
        WsEventKind::Received { binary: false } => String::new(),
        WsEventKind::Closed {
            by: ClosedBy::Dropped,
            ..
        } => "Connection dropped".to_owned(),
        WsEventKind::Closed { code, reason, by } => {
            let mut text = "Closed".to_owned();
            for part in [code.map(|c| c.to_string()), Some(reason.clone())]
                .into_iter()
                .flatten()
                .filter(|p| !p.is_empty())
            {
                text.push(' ');
                text.push_str(&part);
            }
            let who = if *by == ClosedBy::Server {
                "the server"
            } else {
                "you"
            };
            format!("{text}, by {who}")
        }
        _ => "Error".to_owned(),
    }
}

/// The first line of `data`, cut to `PREVIEW_CHARS` characters with an ellipsis.
pub(crate) fn preview(data: &str) -> String {
    let line = data.lines().next().unwrap_or("");
    match line.char_indices().nth(PREVIEW_CHARS) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line.to_owned(),
    }
}
