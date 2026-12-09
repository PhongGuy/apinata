//! The Socket.IO-only parts of a request file: its connection settings, namespace and messages.

use crate::document::as_seq;
use crate::error::EditError;
use crate::js;
use crate::order;
use crate::request::{RequestFile, RequestKind};
use yaml_serde::Value;

const DEFAULT_PATH: &str = "/socket.io/";
const DEFAULT_NAMESPACE: &str = "/";
const DEFAULT_ACK_TIMEOUT: u64 = 10_000;

/// A Socket.IO request's `settings`, in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct SioSettings {
    /// `settings.timeout`.
    pub timeout: u64,
    /// `settings.ackTimeout`.
    pub ack_timeout: u64,
}

impl SioSettings {
    /// Settings with these values.
    pub fn new(timeout: u64, ack_timeout: u64) -> SioSettings {
        SioSettings {
            timeout,
            ack_timeout,
        }
    }
}

/// One Socket.IO message as the editor shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SioMessage {
    /// The title.
    pub title: String,
    /// Whether this is the message the editor has selected.
    pub selected: bool,
    /// The event name.
    pub event: String,
    /// The arguments as written, a JSON array in text.
    pub args: String,
    /// Whether the server's acknowledgement is requested.
    pub ack: bool,
}

impl SioMessage {
    /// Unselected, no ack requested.
    pub fn new(
        title: impl Into<String>,
        event: impl Into<String>,
        args: impl Into<String>,
    ) -> SioMessage {
        SioMessage {
            title: title.into(),
            selected: false,
            event: event.into(),
            args: args.into(),
            ack: false,
        }
    }
}

impl RequestFile {
    /// `socketio.path`; `/socket.io/` when absent or not a string.
    pub fn sio_path(&self) -> String {
        self.sio_text("path")
            .unwrap_or_else(|| DEFAULT_PATH.to_owned())
    }

    /// `socketio.namespace`; `/` when absent or not a string.
    pub fn sio_namespace(&self) -> String {
        self.sio_text("namespace")
            .unwrap_or_else(|| DEFAULT_NAMESPACE.to_owned())
    }

    /// `socketio.connectAuth` when it is a string.
    pub fn sio_connect_auth(&self) -> Option<String> {
        self.sio_text("connectAuth")
    }

    /// `settings.timeout` (0 when absent) and `settings.ackTimeout` (10000 when absent); a value
    /// that is not a non-negative whole number reads as the default.
    pub fn sio_settings(&self) -> SioSettings {
        if self.kind() != RequestKind::SocketIo {
            return SioSettings::new(0, DEFAULT_ACK_TIMEOUT);
        }
        let read = |key, default| {
            self.document()
                .get(&["settings", key])
                .and_then(as_seq)
                .unwrap_or(default)
        };
        SioSettings::new(read("timeout", 0), read("ackTimeout", DEFAULT_ACK_TIMEOUT))
    }

    /// The entries of `socketio.message`, a lone mapping reading as one entry and a missing key
    /// as empty text or false. A number or flag `title` or `event` reads as its text and `args`
    /// that are not text as compact JSON. Empty for other kinds and when `message` is absent or null.
    pub fn sio_messages(&self) -> Vec<SioMessage> {
        if self.kind() != RequestKind::SocketIo {
            return Vec::new();
        }
        read_sio_messages(self.document().get(&["socketio", "message"]))
    }

    /// Set `socketio.path` unless it already reads as `path`. Anything but a Socket.IO request
    /// is `WrongKind`.
    pub fn set_sio_path(&mut self, path: &str) -> Result<(), EditError> {
        self.require_sio("socketio path")?;
        self.set_sio_text("path", path, self.sio_path() == path);
        Ok(())
    }

    /// Set `socketio.namespace` unless it already reads as `namespace`. The text is not
    /// validated here.
    pub fn set_sio_namespace(&mut self, namespace: &str) -> Result<(), EditError> {
        self.require_sio("namespace")?;
        self.set_sio_text("namespace", namespace, self.sio_namespace() == namespace);
        Ok(())
    }

    /// Set `socketio.connectAuth`, or remove it for `None`; nothing is written when it already
    /// reads as `text`.
    pub fn set_sio_connect_auth(&mut self, text: Option<&str>) -> Result<(), EditError> {
        self.require_sio("connectAuth")?;
        match text {
            Some(text) => {
                let same = self.sio_connect_auth().as_deref() == Some(text);
                self.set_sio_text("connectAuth", text, same);
            }
            None if self.sio_connect_auth().is_some() => {
                self.document_mut().remove(&["socketio", "connectAuth"]);
            }
            None => {}
        }
        Ok(())
    }

    /// Write each settings key that is in the file or changes, in the fixed order; a key absent
    /// from the saved file and set to its default is removed, so undo leaves the file as it was.
    /// Other keys are kept.
    pub fn set_sio_settings(&mut self, settings: SioSettings) -> Result<(), EditError> {
        self.require_sio("socketio settings")?;
        let current = self.sio_settings();
        let pairs = [
            ("timeout", settings.timeout, current.timeout, 0),
            (
                "ackTimeout",
                settings.ack_timeout,
                current.ack_timeout,
                DEFAULT_ACK_TIMEOUT,
            ),
        ];
        for (key, value, old, default) in pairs {
            if value == old {
                continue;
            }
            let keys = ["settings", key];
            if value == default && self.document().get_saved(&keys).is_none() {
                self.document_mut().remove(&keys);
                continue;
            }
            self.document_mut().set(
                &keys,
                Value::Number(value.into()),
                &[order::TOP, order::SIO_SETTINGS],
            );
        }
        // A block the edits drained goes too, unless the saved file has one.
        if self.document().get_saved(&["settings"]).is_none() {
            self.document_mut().remove_if_empty(&["settings"]);
        }
        Ok(())
    }

    /// Replace `socketio.message` with `messages`, each entry written from its five fields in
    /// the reference order; an empty slice removes the key, and an equal list writes nothing.
    /// A list equal to the saved one gets the saved node back, so undo restores its shape.
    pub fn set_sio_messages(&mut self, messages: &[SioMessage]) -> Result<(), EditError> {
        self.require_sio("message")?;
        if messages == self.sio_messages() {
            return Ok(());
        }
        let keys = ["socketio", "message"];
        let saved = self.document().get_saved(&keys).cloned();
        if let Some(node) = saved
            && read_sio_messages(Some(&node)) == messages
        {
            self.document_mut()
                .set(&keys, node, &[order::TOP, order::SOCKETIO]);
            return Ok(());
        }
        if messages.is_empty() {
            self.document_mut().remove(&keys);
            return Ok(());
        }
        let entries = messages
            .iter()
            .map(|m| {
                let values = [
                    Value::from(m.title.as_str()),
                    Value::Bool(m.selected),
                    Value::from(m.event.as_str()),
                    Value::from(m.args.as_str()),
                    Value::Bool(m.ack),
                ];
                let keys = order::SIO_MESSAGE_ENTRY.iter().map(|k| Value::from(*k));
                Value::Mapping(keys.zip(values).collect())
            })
            .collect();
        self.document_mut().set(
            &keys,
            Value::Sequence(entries),
            &[order::TOP, order::SOCKETIO],
        );
        Ok(())
    }

    fn require_sio(&self, field: &str) -> Result<(), EditError> {
        match self.kind() {
            RequestKind::SocketIo => Ok(()),
            kind => Err(EditError::WrongKind {
                field: field.to_owned(),
                kind,
            }),
        }
    }

    fn sio_text(&self, key: &str) -> Option<String> {
        if self.kind() != RequestKind::SocketIo {
            return None;
        }
        let value = self.document().get(&["socketio", key])?;
        value.as_str().map(str::to_owned)
    }

    fn set_sio_text(&mut self, key: &str, text: &str, unchanged: bool) {
        if !unchanged {
            self.document_mut().set(
                &["socketio", key],
                Value::from(text),
                &[order::TOP, order::SOCKETIO],
            );
        }
    }
}

/// The messages a `socketio.message` node reads as; see [`RequestFile::sio_messages`].
fn read_sio_messages(node: Option<&Value>) -> Vec<SioMessage> {
    let flag = |entry: &Value, key| entry.get(key).is_some_and(js::js_truthy);
    sio_entries(node)
        .iter()
        .map(|entry| {
            let name = |key| name_text(entry.get(key)).unwrap_or_default();
            let mut message = SioMessage::new(
                name("title"),
                name("event"),
                args_text(entry.get("args")).unwrap_or_default(),
            );
            message.selected = flag(entry, "selected");
            message.ack = flag(entry, "ack");
            message
        })
        .collect()
}

/// The event entries of a `socketio.message` node: a lone mapping is one event, as a flat
/// WebSocket message is one message.
fn sio_entries(node: Option<&Value>) -> &[Value] {
    match node {
        Some(entry @ Value::Mapping(_)) => std::slice::from_ref(entry),
        Some(Value::Sequence(entries)) => entries.as_slice(),
        _ => &[],
    }
}

/// A `title` or `event` as text: a number as JavaScript spells it (`1.0` is `1`), a flag as the file spells it, absent or null as
/// blank; `None` for a list or mapping, which names nothing.
fn name_text(value: Option<&Value>) -> Option<String> {
    match value {
        None | Some(Value::Null) => Some(String::new()),
        Some(Value::String(text)) => Some(text.clone()),
        Some(Value::Number(n)) => Some(
            n.as_f64()
                .map_or_else(|| n.to_string(), js::number_to_string),
        ),
        Some(Value::Bool(b)) => Some(b.to_string()),
        Some(Value::Tagged(tagged)) => name_text(Some(&tagged.value)),
        Some(Value::Sequence(_) | Value::Mapping(_)) => None,
    }
}

/// `args` as the JSON text the sender parses: text as written and any other value as compact
/// JSON with numbers spelled as JavaScript does, so `args: [1.0]` sends `[1]`; `None` for a
/// value JSON cannot hold.
fn args_text(value: Option<&Value>) -> Option<String> {
    match value {
        None | Some(Value::Null) => Some(String::new()),
        Some(Value::String(text)) => Some(text.clone()),
        Some(other) => serde_json::to_value(other)
            .ok()
            .map(|json| js::stringify(&json)),
    }
}

/// Why loading must refuse a `socketio.message` node: an event field with no text form would
/// read as blank and be lost on the next save.
pub(crate) fn unreadable_sio_field(node: Option<&Value>) -> Option<&'static str> {
    sio_entries(node).iter().find_map(|entry| {
        if name_text(entry.get("title")).is_none() {
            Some("every Socket.IO event's `title` must be text")
        } else if name_text(entry.get("event")).is_none() {
            Some("every Socket.IO event's `event` must be text")
        } else if args_text(entry.get("args")).is_none() {
            Some("every Socket.IO event's `args` must be text or a JSON value")
        } else {
            None
        }
    })
}
