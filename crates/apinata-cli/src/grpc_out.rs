//! The `apinata grpc` output: the method list, and each event of a call as one stamped line.
//! Every write goes through `out::try_write`, so a failed write returns to the command instead
//! of ending the process past a live call. Only counters are kept, so a long call costs nothing.

use std::time::SystemTime;

use apinata_core::{GrpcBatch, GrpcEvent, GrpcEventKind, GrpcService, Warning, grpc_status_name};
use serde_json::{Value, json};

use crate::out::try_write;
use crate::ws_out::{
    escape, eviction_line, stamp, utc_millis, with_warning_lines, with_warnings_json,
};

/// Prints the command's output as text lines, or as JSON when `json` is set, and counts what
/// a call's events said.
pub struct Printer {
    json: bool,
    next_seq: u64,
    received: u64,
    status: Option<i32>,
    errored: bool,
}

impl Printer {
    /// A printer for text lines, or for JSON when `json` is set.
    pub fn new(json: bool) -> Printer {
        Printer {
            json,
            next_seq: 0,
            received: 0,
            status: None,
            errored: false,
        }
    }

    /// An eviction line when `batch.dropped > 0`, then one line per event; the counters move
    /// past every event printed.
    pub fn batch(&mut self, batch: &GrpcBatch) -> std::io::Result<()> {
        if batch.dropped > 0 {
            let line = eviction_line(batch.dropped, SystemTime::now(), self.json);
            try_write(format_args!("{line}\n"))?;
        }
        for event in &batch.events {
            self.next_seq = event.seq + 1;
            match &event.kind {
                GrpcEventKind::Received => self.received += 1,
                GrpcEventKind::Trailers { status, .. } => self.status = Some(*status),
                GrpcEventKind::Error => self.errored = true,
                _ => {}
            }
            let line = if self.json {
                json_line(event)
            } else {
                text_line(event)
            };
            try_write(format_args!("{line}\n"))?;
        }
        Ok(())
    }

    /// The seq of the first event not printed yet.
    pub fn next_seq(&self) -> u64 {
        self.next_seq
    }

    /// How many messages arrived.
    pub fn received(&self) -> u64 {
        self.received
    }

    /// The status the trailers carried, once they arrived.
    pub fn status(&self) -> Option<i32> {
        self.status
    }

    /// True once an `Error` event printed.
    pub fn errored(&self) -> bool {
        self.errored
    }

    /// The --list output: one `<path> <kind>` line per method, or one JSON object of services.
    pub fn methods(&self, services: &[GrpcService]) -> std::io::Result<()> {
        if self.json {
            let services: Vec<_> = services
                .iter()
                .map(|s| {
                    let methods: Vec<_> = (s.methods.iter())
                        .map(|m| json!({"name": m.name, "path": m.path, "kind": m.kind.as_str()}))
                        .collect();
                    json!({"name": s.name, "methods": methods})
                })
                .collect();
            return try_write(format_args!("{}\n", json!({ "services": services })));
        }
        for method in services.iter().flat_map(|s| &s.methods) {
            try_write(format_args!("{} {}\n", method.path, method.kind.as_str()))?;
        }
        Ok(())
    }
}

/// One event as a JSON object: the shared keys in a fixed order, then the kind's own fields.
pub(crate) fn json_line(event: &GrpcEvent) -> String {
    let mut line = json!({
        "seq": event.seq,
        "at": utc_millis(event.at),
        "data": event.data,
        "size": event.size,
        "truncated": event.truncated,
    });
    let (kind, extra) = match &event.kind {
        GrpcEventKind::Connecting => ("connecting", json!({})),
        GrpcEventKind::Headers { metadata } => {
            ("headers", json!({ "metadata": metadata_json(metadata) }))
        }
        GrpcEventKind::Sent { index, .. } => ("sent", json!({ "index": index })),
        GrpcEventKind::Received => ("received", json!({})),
        GrpcEventKind::Trailers {
            status,
            message,
            metadata,
        } => (
            "trailers",
            json!({
                "status": status,
                "status_name": grpc_status_name(*status),
                "message": message,
                "metadata": metadata_json(metadata),
            }),
        ),
        _ => ("error", json!({})),
    };
    line["kind"] = Value::from(kind);
    if let (Value::Object(line), Value::Object(extra)) = (&mut line, extra) {
        line.extend(extra);
    }
    with_warnings_json(&mut line, sent_warnings(&event.kind));
    line.to_string()
}

/// The hidden-character warnings a sent message carries.
fn sent_warnings(kind: &GrpcEventKind) -> &[Warning] {
    match kind {
        GrpcEventKind::Sent { warnings, .. } => warnings,
        _ => &[],
    }
}

/// Metadata as `[{"name": .., "value": ..}]`, keeping repeated names apart.
fn metadata_json(metadata: &[(String, String)]) -> Value {
    (metadata.iter())
        .map(|(name, value)| json!({ "name": name, "value": value }))
        .collect()
}

/// One event as `stamp marker text`, with a cut payload marked by its wire size.
fn text_line(event: &GrpcEvent) -> String {
    let data = escape(&event.data);
    let body = match &event.kind {
        GrpcEventKind::Connecting => format!("* connecting {data}"),
        GrpcEventKind::Headers { metadata } => format!("* headers {}", pairs(metadata)),
        GrpcEventKind::Sent { .. } => format!("> {data}"),
        GrpcEventKind::Received => format!("< {data}"),
        GrpcEventKind::Trailers { metadata, .. } if !metadata.is_empty() => {
            format!("* status {data} [{}]", pairs(metadata))
        }
        GrpcEventKind::Trailers { .. } => format!("* status {data}"),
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

/// Metadata as `name: value, name: value`, escaped to stay on one line.
fn pairs(metadata: &[(String, String)]) -> String {
    let shown: Vec<String> = (metadata.iter())
        .map(|(name, value)| format!("{}: {}", escape(name), escape(value)))
        .collect();
    shown.join(", ")
}
