//! The tab's bounded copy of an MCP session's events, and how each event reads as a row.

use apinata_core::{McpBatch, McpDirection, McpEvent, McpEventKind};

use crate::body_text::{beautify_json, format_size};
use crate::log_feed::clock_label;
use crate::tab_log::{TabEvent, TabLog};
use crate::ws_log::{WsRow, preview};

/// The newest events of the tab's current MCP session.
pub type McpTabLog = TabLog<McpEvent>;

impl TabEvent for McpEvent {
    type Batch = McpBatch;

    fn seq(&self) -> u64 {
        self.seq
    }

    fn data_len(&self) -> usize {
        self.data.len()
    }

    fn split(batch: &McpBatch) -> (&[McpEvent], u64) {
        (&batch.events, batch.dropped)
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
        warnings: Vec::new(),
    }
    .display_safe()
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
