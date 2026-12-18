//! The gRPC-only parts of a request file: the RPC path, its method type, the proto file and the
//! messages. Metadata is the request's headers and goes through the shared header setters.

use crate::error::EditError;
use crate::js;
use crate::order;
use crate::request::{RequestFile, RequestKind};
use yaml_serde::Value;

/// The streaming shape of a gRPC method, as written in `grpc.methodType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum GrpcMethodType {
    /// One request, one response, written `unary`.
    Unary,
    /// A request stream, one response, written `client-streaming`.
    ClientStreaming,
    /// One request, a response stream, written `server-streaming`.
    ServerStreaming,
    /// Streams both ways, written `bidi-streaming`.
    BidiStreaming,
}

impl GrpcMethodType {
    const ALL: [GrpcMethodType; 4] = [
        GrpcMethodType::Unary,
        GrpcMethodType::ClientStreaming,
        GrpcMethodType::ServerStreaming,
        GrpcMethodType::BidiStreaming,
    ];

    /// The name the file writes.
    pub fn as_str(self) -> &'static str {
        match self {
            GrpcMethodType::Unary => "unary",
            GrpcMethodType::ClientStreaming => "client-streaming",
            GrpcMethodType::ServerStreaming => "server-streaming",
            GrpcMethodType::BidiStreaming => "bidi-streaming",
        }
    }

    /// The method type written as `name`, matched exactly; `None` for any other text.
    pub fn from_name(name: &str) -> Option<GrpcMethodType> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == name)
    }
}

/// One message of a gRPC request as the editor shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct GrpcMessage {
    /// The title; a blank one is written as `message N`.
    pub title: String,
    /// The message body, JSON in text.
    pub message: String,
}

impl GrpcMessage {
    /// A message with this title and body.
    pub fn new(title: impl Into<String>, message: impl Into<String>) -> GrpcMessage {
        GrpcMessage {
            title: title.into(),
            message: message.into(),
        }
    }
}

impl RequestFile {
    /// `grpc.method`, the RPC path; empty when absent and for other kinds.
    pub fn grpc_method(&self) -> String {
        self.grpc_text("method").unwrap_or_default()
    }

    /// Set `grpc.method` unless it already reads as `method`. Anything but a gRPC request is
    /// `WrongKind`.
    pub fn set_grpc_method(&mut self, method: &str) -> Result<(), EditError> {
        self.require_grpc("method")?;
        if self.grpc_method() != method {
            self.set_grpc_value("method", Value::from(method));
        }
        Ok(())
    }

    /// `grpc.methodType`; `None` when absent, not one of the four names, or another kind.
    pub fn grpc_method_type(&self) -> Option<GrpcMethodType> {
        GrpcMethodType::from_name(&self.grpc_text("methodType")?)
    }

    /// Set `grpc.methodType`, or remove it for `None`; nothing is written when it already reads
    /// so, which keeps an unknown name until it is replaced or removed.
    pub fn set_grpc_method_type(&mut self, kind: Option<GrpcMethodType>) -> Result<(), EditError> {
        self.require_grpc("method type")?;
        match kind {
            Some(kind) if self.grpc_method_type() != Some(kind) => {
                self.set_grpc_value("methodType", Value::from(kind.as_str()));
            }
            Some(_) => {}
            None => self.remove_grpc_key("methodType"),
        }
        Ok(())
    }

    /// `grpc.protoFilePath`; `None` when absent, blank or another kind.
    pub fn grpc_proto_path(&self) -> Option<String> {
        self.grpc_text("protoFilePath")
            .filter(|path| !js::js_trim(path).is_empty())
    }

    /// Set `grpc.protoFilePath`, or remove it for `None` and for empty text; nothing is written
    /// when it already reads so.
    pub fn set_grpc_proto_path(&mut self, path: Option<&str>) -> Result<(), EditError> {
        self.require_grpc("proto file")?;
        match path.filter(|p| !p.is_empty()) {
            Some(path) if self.grpc_proto_path().as_deref() != Some(path) => {
                self.set_grpc_value("protoFilePath", Value::from(path));
            }
            Some(_) => {}
            None => self.remove_grpc_key("protoFilePath"),
        }
        Ok(())
    }

    /// [`set_grpc_proto_path`](Self::set_grpc_proto_path) for a caller that must stay inside the
    /// collection: a path that is absolute or climbs above the root, under Unix or Windows rules
    /// whatever the host, is `OutsideCollection` and nothing changes, unless it is the path the
    /// file already reads.
    pub fn set_grpc_proto_path_inside(&mut self, path: Option<&str>) -> Result<(), EditError> {
        self.require_grpc("proto file")?;
        let changed = path.filter(|p| self.grpc_proto_path().as_deref() != Some(*p));
        if changed.is_some_and(leaves_collection) {
            return Err(EditError::OutsideCollection {
                field: "proto_path".to_owned(),
            });
        }
        self.set_grpc_proto_path(path)
    }

    /// The messages under `grpc.message`: a non-empty string is one message titled `message 1`,
    /// a list gives one message per entry with a blank title read as `message N`. Empty for
    /// other kinds, null and empty text; loading refuses any other value.
    pub fn grpc_messages(&self) -> Vec<GrpcMessage> {
        read_grpc_messages(self.grpc_value("message"))
    }

    /// Replace `grpc.message`, each entry written as `title, message` with a blank title as
    /// `message N`; an empty slice removes the key, and an equal list writes nothing. A list
    /// equal to the saved one gets the saved node back, so undo restores a plain string.
    pub fn set_grpc_messages(&mut self, messages: &[GrpcMessage]) -> Result<(), EditError> {
        self.require_grpc("messages")?;
        if messages == self.grpc_messages() {
            return Ok(());
        }
        let saved = self.document().get_saved(&["grpc", "message"]).cloned();
        if read_grpc_messages(saved.as_ref()) == messages {
            match saved {
                Some(node) => self.set_grpc_value("message", node),
                None => self.remove_grpc_key("message"),
            }
            return Ok(());
        }
        let entries = messages
            .iter()
            .enumerate()
            .map(|(i, m)| {
                let values = [
                    Value::from(entry_title(&m.title, i)),
                    Value::from(m.message.as_str()),
                ];
                let keys = order::GRPC_MESSAGE_ENTRY.iter().map(|k| Value::from(*k));
                Value::Mapping(keys.zip(values).collect())
            })
            .collect();
        self.document_mut()
            .set_list(&["grpc", "message"], entries, &[order::TOP, order::GRPC]);
        Ok(())
    }

    fn require_grpc(&self, field: &str) -> Result<(), EditError> {
        match self.kind() {
            RequestKind::Grpc => Ok(()),
            kind => Err(EditError::WrongKind {
                field: field.to_owned(),
                kind,
            }),
        }
    }

    fn grpc_value(&self, key: &str) -> Option<&Value> {
        if self.kind() != RequestKind::Grpc {
            return None;
        }
        self.document().get(&["grpc", key])
    }

    fn grpc_text(&self, key: &str) -> Option<String> {
        self.grpc_value(key)?.as_str().map(str::to_owned)
    }

    fn set_grpc_value(&mut self, key: &str, value: Value) {
        self.document_mut()
            .set(&["grpc", key], value, &[order::TOP, order::GRPC]);
    }

    fn remove_grpc_key(&mut self, key: &str) {
        if self.grpc_value(key).is_some() {
            self.document_mut().remove(&["grpc", key]);
        }
    }
}

/// Whether `path` is absolute or climbs above the root it is joined to on Unix or on Windows.
/// Read from the text alone, since the file may be opened on either.
fn leaves_collection(path: &str) -> bool {
    // A backslash is a file-name character on Unix and a separator on Windows; read it as one.
    let separator = |c: char| c == '/' || c == '\\';
    let drive = matches!(path.as_bytes(), [letter, b':', ..] if letter.is_ascii_alphabetic());
    // Counted both ways, since `a\b/../..` is one level deep on Unix and two on Windows.
    drive || path.starts_with(separator) || climbs(path.split(separator)) || climbs(path.split('/'))
}

/// Whether a `..` among `parts` steps above where the path starts.
fn climbs<'a>(parts: impl Iterator<Item = &'a str>) -> bool {
    let mut depth = 0usize;
    for part in parts {
        match part {
            "" | "." => {}
            ".." if depth == 0 => return true,
            ".." => depth -= 1,
            _ => depth += 1,
        }
    }
    false
}

/// The messages a `grpc.message` node reads as; see [`RequestFile::grpc_messages`].
fn read_grpc_messages(node: Option<&Value>) -> Vec<GrpcMessage> {
    match node {
        Some(Value::String(text)) if !text.is_empty() => {
            vec![GrpcMessage::new(entry_title("", 0), text.as_str())]
        }
        Some(Value::Sequence(entries)) => entries
            .iter()
            .enumerate()
            .map(|(i, entry)| {
                let text = |key| entry.get(key).and_then(js::yaml_to_string);
                let title = text("title").unwrap_or_default();
                GrpcMessage::new(entry_title(&title, i), text("message").unwrap_or_default())
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// The reference writer titles an untitled message by its one-based position.
fn entry_title(title: &str, index: usize) -> String {
    match js::js_trim(title).is_empty() {
        true => format!("message {}", index + 1),
        false => title.to_owned(),
    }
}

/// The saved messages a call sends by default, as indexes into `file.grpc_messages()`: the
/// first non-blank one for a unary or server-streaming method, every non-blank one in file
/// order for a client or bidi method.
pub fn default_grpc_messages(file: &RequestFile, kind: GrpcMethodType) -> Vec<usize> {
    let streams_in = matches!(
        kind,
        GrpcMethodType::ClientStreaming | GrpcMethodType::BidiStreaming
    );
    let saved = file.grpc_messages();
    let filled = (saved.iter().enumerate())
        .filter(|(_, m)| !m.message.trim().is_empty())
        .map(|(i, _)| i);
    // A stream takes every filled message; a single-message method only the first.
    if streams_in {
        filled.collect()
    } else {
        filled.take(1).collect()
    }
}
