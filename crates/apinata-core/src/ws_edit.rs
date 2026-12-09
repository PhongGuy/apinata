//! The WebSocket-only parts of a request file: its connection settings and its messages.

use crate::document::as_seq;
use crate::error::EditError;
use crate::js;
use crate::order;
use crate::request::{RequestFile, RequestKind};
use yaml_serde::{Mapping, Value};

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

/// One WebSocket message as the editor shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct WsMessage {
    /// The title; empty only for the flat form's single message.
    pub title: String,
    /// Whether this is the message the editor has selected.
    pub selected: bool,
    /// The type as written; `text` when absent or empty.
    pub message_type: String,
    /// The payload.
    pub data: String,
}

impl WsMessage {
    /// An unselected message with these fields.
    pub fn new(
        title: impl Into<String>,
        message_type: impl Into<String>,
        data: impl Into<String>,
    ) -> WsMessage {
        WsMessage {
            title: title.into(),
            selected: false,
            message_type: message_type.into(),
            data: data.into(),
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
    /// The messages under `websocket.message`: a mapping is one untitled message unless its
    /// data is blank, a list gives one message per entry. Empty for other kinds.
    pub fn ws_messages(&self) -> Vec<WsMessage> {
        if self.kind() != RequestKind::Websocket {
            return Vec::new();
        }
        read_ws_messages(self.document().get(&["websocket", "message"]))
    }

    /// Deselect every message and append a selected empty `json` one; returns its index.
    pub fn add_ws_message(&mut self) -> Result<usize, EditError> {
        let mut messages = self.ws_messages_for_edit()?;
        for m in &mut messages {
            m.selected = false;
        }
        let index = messages.len();
        let mut added = WsMessage::new(format!("message {}", index + 1), "json", "");
        added.selected = true;
        messages.push(added);
        self.write_ws_messages(&messages);
        Ok(index)
    }

    /// Remove the message at `index`.
    pub fn remove_ws_message(&mut self, index: usize) -> Result<(), EditError> {
        self.edit_ws_message(index, |messages| {
            messages.remove(index);
        })
    }

    /// Retitle the message at `index`, trimmed; a blank title falls back to `message N`.
    pub fn rename_ws_message(&mut self, index: usize, title: &str) -> Result<(), EditError> {
        let title = match js::js_trim(title) {
            "" => format!("message {}", index + 1),
            trimmed => trimmed.to_owned(),
        };
        self.edit_ws_message(index, |messages| messages[index].title = title)
    }

    /// Move the message at `from` so it sits at `to`; both must name a message.
    pub fn move_ws_message(&mut self, from: usize, to: usize) -> Result<(), EditError> {
        let len = self.ws_messages_for_edit()?.len();
        if to >= len {
            return Err(EditError::NoMessage { index: to });
        }
        self.edit_ws_message(from, |messages| {
            let moved = messages.remove(from);
            messages.insert(to, moved);
        })
    }

    /// Make the message at `index` the only selected one.
    pub fn select_ws_message(&mut self, index: usize) -> Result<(), EditError> {
        self.edit_ws_message(index, |messages| {
            for (i, m) in messages.iter_mut().enumerate() {
                m.selected = i == index;
            }
        })
    }

    /// Set the type of the message at `index`.
    pub fn set_ws_message_type(
        &mut self,
        index: usize,
        message_type: &str,
    ) -> Result<(), EditError> {
        self.edit_ws_message(index, |messages| {
            messages[index].message_type = message_type.to_owned();
        })
    }

    /// Set the data of the message at `index`; it never names a flat message.
    pub fn set_ws_message_data(&mut self, index: usize, data: &str) -> Result<(), EditError> {
        self.edit_ws_message(index, |messages| messages[index].data = data.to_owned())
    }

    /// Replace the messages with `messages`, written by the reference rule (flat for one
    /// untitled message with content, else a list). `WrongKind` for anything but WebSocket;
    /// a list equal to `ws_messages()` changes nothing and leaves the file clean.
    pub fn set_ws_messages(&mut self, messages: &[WsMessage]) -> Result<(), EditError> {
        if self.ws_messages_for_edit()? == messages {
            return Ok(());
        }
        // A list equal to the saved one gets the saved node back, so undo restores its shape.
        let saved = self
            .document()
            .get_saved(&["websocket", "message"])
            .cloned();
        match saved {
            Some(node) if read_ws_messages(Some(&node)) == messages => {
                self.document_mut().set(
                    &["websocket", "message"],
                    node,
                    &[order::TOP, order::WEBSOCKET],
                );
            }
            _ => self.write_ws_messages(messages),
        }
        Ok(())
    }

    /// The messages, or `WrongKind` for anything but a WebSocket request.
    fn ws_messages_for_edit(&self) -> Result<Vec<WsMessage>, EditError> {
        let kind = self.kind();
        if kind != RequestKind::Websocket {
            return Err(EditError::WrongKind {
                field: "message".to_owned(),
                kind,
            });
        }
        Ok(self.ws_messages())
    }

    /// Check the kind and that `index` names a message, apply `change` and write the result.
    fn edit_ws_message(
        &mut self,
        index: usize,
        change: impl FnOnce(&mut Vec<WsMessage>),
    ) -> Result<(), EditError> {
        let mut messages = self.ws_messages_for_edit()?;
        if index >= messages.len() {
            return Err(EditError::NoMessage { index });
        }
        change(&mut messages);
        self.write_ws_messages(&messages);
        Ok(())
    }

    /// Writes `messages` as the reference stringify does: exactly one untitled message with
    /// content is flat, anything else a list with `selected` always written; none removes the key.
    pub(crate) fn write_ws_messages(&mut self, messages: &[WsMessage]) {
        let keys = ["websocket", "message"];
        let value = match messages {
            [] => {
                self.document_mut().remove(&keys);
                return;
            }
            [only]
                if js::js_trim(&only.title).is_empty() && !js::js_trim(&only.data).is_empty() =>
            {
                message_body(only)
            }
            _ => Value::Sequence(
                messages
                    .iter()
                    .enumerate()
                    .map(|(i, m)| {
                        let title = match m.title.is_empty() {
                            true => format!("message {}", i + 1),
                            false => m.title.clone(),
                        };
                        let values = [title.into(), Value::Bool(m.selected), message_body(m)];
                        let entry = order::WS_MESSAGE_ENTRY.iter().map(|k| Value::from(*k));
                        Value::Mapping(entry.zip(values).collect())
                    })
                    .collect(),
            ),
        };
        self.document_mut()
            .set(&keys, value, &[order::TOP, order::WEBSOCKET]);
    }
}

/// The messages a `websocket.message` node reads as; see [`RequestFile::ws_messages`].
fn read_ws_messages(node: Option<&Value>) -> Vec<WsMessage> {
    match node {
        Some(body @ Value::Mapping(_)) => {
            let (message_type, data) = read_body(Some(body));
            match js::js_trim(&data).is_empty() {
                true => Vec::new(),
                false => vec![WsMessage::new("", message_type, data)],
            }
        }
        Some(Value::Sequence(entries)) => entries
            .iter()
            .enumerate()
            .map(|(i, entry)| {
                let title = entry
                    .get("title")
                    .and_then(Value::as_str)
                    .filter(|t| !t.is_empty())
                    .map_or_else(|| format!("message {}", i + 1), str::to_owned);
                let (message_type, data) = read_body(entry.get("message"));
                let mut message = WsMessage::new(title, message_type, data);
                message.selected = entry.get("selected") == Some(&Value::Bool(true));
                message
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// The `type` and `data` of a message body; type defaults to `text`, data to "".
fn read_body(body: Option<&Value>) -> (String, String) {
    let field = |key| body.and_then(|b| b.get(key));
    let message_type = field("type")
        .and_then(js::yaml_to_string)
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| "text".to_owned());
    let data = field("data")
        .and_then(js::yaml_to_string)
        .unwrap_or_default();
    (message_type, data)
}

/// One message body, its keys in the reference order.
fn message_body(m: &WsMessage) -> Value {
    let kind = if m.message_type.is_empty() {
        "text"
    } else {
        m.message_type.as_str()
    };
    let values = [kind.into(), m.data.clone().into()];
    let keys = order::WS_MESSAGE.iter().map(|k| Value::from(*k));
    Value::Mapping(keys.zip(values).collect::<Mapping>())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    fn corpus_file(rel: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/reference/2026-12-03-websocket-parity")
            .join(rel)
    }

    // List to flat cannot happen through the setters (a blank rename falls back to `message N`),
    // so the writer rule is pinned here against the reference bytes.
    #[test]
    fn one_untitled_message_with_content_is_written_flat() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("r.yml");
        std::fs::copy(corpus_file("normalized/synthetic/ws-list.yml"), &path).unwrap();
        let mut r = RequestFile::load(&path).unwrap();
        r.write_ws_messages(&[WsMessage::new("", "text", "hello")]);
        r.save().unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            std::fs::read_to_string(corpus_file("expected/ws-list-to-flat.yml")).unwrap()
        );
    }
}
