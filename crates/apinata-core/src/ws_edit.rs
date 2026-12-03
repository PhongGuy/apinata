//! The WebSocket-only parts of a request file: its connection settings.

use crate::document::as_seq;
use crate::error::EditError;
use crate::order;
use crate::request::{RequestFile, RequestKind};
use yaml_serde::Value;

/// A WebSocket request's `settings`, in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct WsSettings {
    /// `settings.timeout`.
    pub timeout: u64,
    /// `settings.keepAliveInterval`.
    pub keep_alive_interval: u64,
}

impl WsSettings {
    /// Settings with these values.
    pub fn new(timeout: u64, keep_alive_interval: u64) -> WsSettings {
        WsSettings {
            timeout,
            keep_alive_interval,
        }
    }
}

impl RequestFile {
    /// `settings.timeout` and `settings.keepAliveInterval`; absent or not a non-negative whole
    /// number reads 0.
    pub fn ws_settings(&self) -> WsSettings {
        let read = |key| {
            self.document()
                .get(&["settings", key])
                .and_then(as_seq)
                .unwrap_or(0)
        };
        WsSettings::new(read("timeout"), read("keepAliveInterval"))
    }

    /// Write both settings keys in the reference order unless they already read as `settings`,
    /// so a file without a block never gains one by accident; other keys are kept. Anything but
    /// a WebSocket request is `WrongKind`.
    pub fn set_ws_settings(&mut self, settings: WsSettings) -> Result<(), EditError> {
        let kind = self.kind();
        if kind != RequestKind::Websocket {
            return Err(EditError::WrongKind {
                field: "websocket settings".to_owned(),
                kind,
            });
        }
        if settings == self.ws_settings() {
            return Ok(());
        }
        let pairs = [
            ("timeout", settings.timeout),
            ("keepAliveInterval", settings.keep_alive_interval),
        ];
        for (key, value) in pairs {
            self.document_mut().set(
                &["settings", key],
                Value::Number(value.into()),
                &[order::TOP, order::WS_SETTINGS],
            );
        }
        Ok(())
    }
}
