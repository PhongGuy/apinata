//! The tab's bounded copy of a gRPC call's events, and how each event reads as a row.

use apinata_core::{GrpcBatch, GrpcEvent, GrpcEventKind};

use crate::body_text::{beautify_json, format_size};
use crate::live_stream::preview;
use crate::log_feed::clock_label;
use crate::response_pane::warning_texts;
use crate::tab_log::{TabEvent, TabLog};
use crate::ws_log::WsRow;

/// The newest events of the tab's current gRPC call.
pub type GrpcTabLog = TabLog<GrpcEvent>;

impl TabEvent for GrpcEvent {
    type Batch = GrpcBatch;

    fn seq(&self) -> u64 {
        self.seq
    }

    fn data_len(&self) -> usize {
        self.data.len()
    }

    fn split(batch: &GrpcBatch) -> (&[GrpcEvent], u64) {
        (&batch.events, batch.dropped)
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
        warnings: match &event.kind {
            GrpcEventKind::Sent { warnings, .. } => warning_texts(warnings),
            _ => Vec::new(),
        },
    }
    .display_safe()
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
