//! The tab's bounded copy of a WebSocket session's events, and how each event reads as a row.

use std::collections::VecDeque;

use apinata_core::{ClosedBy, WsBatch, WsDirection, WsEvent, WsEventKind};

use crate::body_text::{beautify_json, format_size};
use crate::log_feed::clock_label;
use crate::response_pane::warning_texts;
use crate::ui;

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

    /// Indexes of the rows whose shown text holds `query`, ignoring case.
    pub fn find(&self, query: &str) -> Vec<usize> {
        let query = query.to_lowercase();
        (0..self.rows.len())
            .filter(|&i| self.matches(i, &query))
            .collect()
    }

    /// Whether kept row `ix`'s shown text holds `needle`, which is already lowercase: its label
    /// as drawn (an ack's included), its preview, and its expanded data.
    pub fn matches(&self, ix: usize, needle: &str) -> bool {
        let holds = |text: &str| text.to_lowercase().contains(needle);
        // Every field searched comes from core's masked event, and the data covers both the
        // preview and the expanded body; only a refused connect previews text kept outside it.
        self.rows.get(ix).is_some_and(|(g, e)| {
            needle.is_empty()
                || holds(&self.row_label(*g, e))
                || holds(&e.data)
                || matches!(&e.kind, WsEventKind::ConnectError { message } if holds(message))
        })
    }

    /// Kept row `ix`, oldest first, with its generation.
    pub fn entry(&self, ix: usize) -> Option<(u64, &WsEvent)> {
        self.rows.get(ix).map(|(g, e)| (*g, e))
    }

    /// The kept event of generation `generation` with seq `seq`, if not yet evicted.
    pub fn emit_of(&self, generation: u64, seq: u64) -> Option<&WsEvent> {
        // Rows stay in (generation, seq) order, since Clear and eviction only drop from the front.
        let ix = self
            .rows
            .partition_point(|(g, e)| (*g, e.seq) < (generation, seq));
        self.rows
            .get(ix)
            .filter(|(g, e)| (*g, e.seq) == (generation, seq))
            .map(|(_, e)| e)
    }

    /// Kept row `ix` as the pane draws it; an ack names its emit's title and event, or its seq.
    pub fn row(&self, ix: usize) -> Option<WsRow> {
        let (generation, event) = self.entry(ix)?;
        let mut row = ws_row(event);
        if matches!(event.kind, WsEventKind::Ack { .. }) {
            row.label = ui::display_safe(self.row_label(generation, event));
        }
        Some(row)
    }

    /// The label `event` of `generation` is drawn with, naming an ack's emit.
    fn row_label(&self, generation: u64, event: &WsEvent) -> String {
        let mut text = label(event);
        if let WsEventKind::Ack { of_seq, .. } = event.kind {
            let emit = self
                .emit_of(generation, of_seq)
                .and_then(|e| match &e.kind {
                    WsEventKind::Emitted { title, event, .. } => {
                        Some(emitted_name(title.as_deref(), event))
                    }
                    _ => None,
                });
            text.push_str(" for ");
            text.push_str(&emit.unwrap_or_else(|| format!("#{of_seq}")));
        }
        text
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
    /// Whether the row reports a failure: an error, a refused connect, a missing ack, or an error
    /// disconnect.
    pub error: bool,
    /// The warnings a sent message or emitted event carried, one display line each.
    pub warnings: Vec<String>,
}

impl WsRow {
    /// The row with the hidden characters of its label and preview marked. Every pane builds
    /// its rows through this, since both are untrusted text drawn and announced as they are.
    pub(crate) fn display_safe(mut self) -> WsRow {
        self.label = ui::display_safe(self.label);
        self.preview = ui::display_safe(self.preview);
        self.warnings = self.warnings.into_iter().map(ui::display_safe).collect();
        self
    }
}

/// The row for `event`: direction marker, clock time, kind label, one-line preview and wire size.
pub fn ws_row(event: &WsEvent) -> WsRow {
    let marker = match event.direction {
        WsDirection::Outgoing => "↑",
        WsDirection::Incoming => "↓",
        _ => "·",
    };
    let size = match event.kind {
        WsEventKind::Sent { .. }
        | WsEventKind::Received { .. }
        | WsEventKind::Emitted { .. }
        | WsEventKind::Event { .. }
        | WsEventKind::Ack { .. } => format_size(event.size),
        _ => String::new(),
    };
    let error = match &event.kind {
        WsEventKind::Error
        | WsEventKind::ConnectError { .. }
        | WsEventKind::AckTimedOut { .. }
        | WsEventKind::AckUnanswered { .. } => true,
        WsEventKind::Disconnected { reason } => reason.is_error(),
        _ => false,
    };
    WsRow {
        marker,
        time: clock_label(event.at),
        label: label(event),
        // A close row's label already carries the reason that core also stores as its data, and
        // a connect row's namespace is its label; a refused connect shows the server's message.
        preview: match &event.kind {
            WsEventKind::Closed { .. } | WsEventKind::Connected { .. } => String::new(),
            WsEventKind::ConnectError { message } => preview(message),
            _ => preview(&event.data),
        },
        size,
        truncated: event.truncated,
        error,
        warnings: match &event.kind {
            WsEventKind::Sent { warnings, .. } | WsEventKind::Emitted { warnings, .. } => {
                warning_texts(warnings)
            }
            _ => Vec::new(),
        },
    }
    .display_safe()
}

/// The event's full text as the expanded row shows it: JSON pretty-printed when it parses.
pub fn expanded(event: &WsEvent) -> String {
    beautify_json(&event.data).unwrap_or_else(|_| event.data.clone())
}

fn label(event: &WsEvent) -> String {
    match &event.kind {
        WsEventKind::Connecting => "Connecting".to_owned(),
        WsEventKind::Opened { protocol, .. } => match protocol {
            Some(p) => format!("Connected ({p})"),
            None => "Connected".to_owned(),
        },
        WsEventKind::Sent {
            title,
            message_type,
            ..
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
        WsEventKind::Error => "Error".to_owned(),
        WsEventKind::Connected { .. } => format!("Connected {}", event.data).trim_end().to_owned(),
        WsEventKind::ConnectError { .. } => "Connect error".to_owned(),
        WsEventKind::Emitted {
            title,
            event,
            ack_id,
            ..
        } => {
            let name = emitted_name(title.as_deref(), event);
            match ack_id {
                Some(id) => format!("{name} (ack {id})"),
                None => name,
            }
        }
        WsEventKind::Event {
            event,
            ack_requested,
            ..
        } => {
            if *ack_requested {
                format!("\"{event}\" (ack requested)")
            } else {
                format!("\"{event}\"")
            }
        }
        WsEventKind::Ack { id, .. } => format!("ack {id}"),
        WsEventKind::AckTimedOut { id, .. } => format!("ack {id} timed out"),
        WsEventKind::AckUnanswered { id, .. } => format!("ack {id} unanswered"),
        WsEventKind::Disconnected { reason } => format!("Disconnected: {}", reason.as_str()),
        // A kind core adds later reads as a plain event, never as a failure.
        _ => "Event".to_owned(),
    }
}

/// An emitted event's name with its saved title in front, as `[title] "event"`.
fn emitted_name(title: Option<&str>, event: &str) -> String {
    match title {
        Some(t) => format!("[{t}] \"{event}\""),
        None => format!("\"{event}\""),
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
