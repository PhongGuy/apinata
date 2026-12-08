//! The `apinata grpc` output: the method list as text lines or one JSON object. Every write
//! goes through `out::try_write`, so a failed write returns to the command instead of ending
//! the process past a live call.

use apinata_core::GrpcService;
use serde_json::json;

use crate::out::try_write;

/// Prints the command's output as text lines, or as JSON when `json` is set.
pub struct Printer {
    json: bool,
}

impl Printer {
    /// A printer for text lines, or for JSON when `json` is set.
    pub fn new(json: bool) -> Printer {
        Printer { json }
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
