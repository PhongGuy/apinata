//! A single request file.

use crate::assertion::Assertion;
use crate::document::{DiskState, Document, as_seq};
use crate::error::{FileError, SaveError};
use crate::js;
use crate::order;
use crate::post_response::{PostResponseVar, post_response_vars_in};
use crate::script::ScriptPhase;
use std::path::Path;
use yaml_serde::Value;

/// The protocol of a request file, named by its `info.type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RequestKind {
    /// A plain HTTP request under the `http` key.
    Http,
    /// A GraphQL request under the `graphql` key.
    Graphql,
    /// A WebSocket request under the `websocket` key.
    Websocket,
    /// A Socket.IO request under the `socketio` key.
    SocketIo,
    /// An MCP server session under the `mcp` key.
    Mcp,
    /// A gRPC call under the `grpc` key.
    Grpc,
}

impl RequestKind {
    /// The kind an `info.type` names; `None` for a type that is not modelled as a request.
    pub(crate) fn from_type(name: &str) -> Option<RequestKind> {
        match name {
            "http" => Some(RequestKind::Http),
            "graphql" => Some(RequestKind::Graphql),
            "websocket" => Some(RequestKind::Websocket),
            "socketio" => Some(RequestKind::SocketIo),
            "mcp" => Some(RequestKind::Mcp),
            "grpc" => Some(RequestKind::Grpc),
            _ => None,
        }
    }

    /// The kind's `info.type`, which is also the top-level key that holds the request.
    pub(crate) fn key(self) -> &'static str {
        match self {
            RequestKind::Http => "http",
            RequestKind::Graphql => "graphql",
            RequestKind::Websocket => "websocket",
            RequestKind::SocketIo => "socketio",
            RequestKind::Mcp => "mcp",
            RequestKind::Grpc => "grpc",
        }
    }

    /// The kind's display name: `HTTP`, `GraphQL`, `WebSocket`, `Socket.IO`, `MCP` or `gRPC`.
    pub fn label(self) -> &'static str {
        match self {
            RequestKind::Http => "HTTP",
            RequestKind::Graphql => "GraphQL",
            RequestKind::Websocket => "WebSocket",
            RequestKind::SocketIo => "Socket.IO",
            RequestKind::Mcp => "MCP",
            RequestKind::Grpc => "gRPC",
        }
    }

    /// WebSocket, Socket.IO, MCP or gRPC: a kind that holds a session and is never sent as a plain
    /// HTTP request.
    pub fn is_session(self) -> bool {
        // Exhaustive on purpose: a new kind must decide here whether it is a session.
        match self {
            RequestKind::Websocket
            | RequestKind::SocketIo
            | RequestKind::Mcp
            | RequestKind::Grpc => true,
            RequestKind::Http | RequestKind::Graphql => false,
        }
    }

    /// Whether items of this kind keep `runtime.assertions`: every kind but WebSocket and
    /// Socket.IO, whose messages have no single result to judge.
    pub fn has_assertions(self) -> bool {
        // Exhaustive on purpose: a new kind must decide here whether it takes assertions.
        match self {
            RequestKind::Http | RequestKind::Graphql | RequestKind::Mcp | RequestKind::Grpc => true,
            RequestKind::Websocket | RequestKind::SocketIo => false,
        }
    }

    /// The script phases an item of this kind keeps, in run order. Socket items
    /// keep the HTTP phases but run none of them.
    pub fn script_phases(self) -> &'static [ScriptPhase] {
        match self {
            RequestKind::Grpc => &[
                ScriptPhase::BeforeCallStart,
                ScriptPhase::AfterCallEnd,
                ScriptPhase::Tests,
            ],
            RequestKind::Mcp => &[
                ScriptPhase::BeforeConnect,
                ScriptPhase::PostResponse,
                ScriptPhase::Tests,
                ScriptPhase::AfterClose,
            ],
            _ => &[
                ScriptPhase::PreRequest,
                ScriptPhase::PostResponse,
                ScriptPhase::Tests,
            ],
        }
    }

    /// WebSocket or Socket.IO: a kind that is never sent as a plain HTTP request.
    pub fn is_socket(self) -> bool {
        matches!(self, RequestKind::Websocket | RequestKind::SocketIo)
    }
}

/// A request file opened from disk.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct RequestFile {
    file_name: String,
    doc: Document,
}

impl RequestFile {
    /// Load one request file: an absent or `http` `info.type` needs an `http` mapping, `graphql`
    /// needs a `graphql` mapping, `websocket`, `socketio`, `mcp` and `grpc` take an absent or
    /// mapping key of their own name, and any other type is refused by name. A Socket.IO
    /// `message` that is a scalar, or a list holding an entry that is not a mapping, is refused
    /// too, as is a gRPC `message` that is neither text nor a list. A WebSocket `message` that
    /// is a non-blank scalar, or a WebSocket or gRPC list entry that is not a mapping, is refused.
    /// So is a message field its reader would empty: a list or mapping where text or a flag
    /// belongs, Socket.IO `args` that JSON cannot hold, or a WebSocket entry body that is not a
    /// mapping.
    pub fn load(path: impl AsRef<Path>) -> Result<RequestFile, FileError> {
        let path = path.as_ref();
        RequestFile::checked(Document::load(path)?)
    }

    /// Accept a parsed document as a request under the rules of [`RequestFile::load`].
    pub(crate) fn checked(mut doc: Document) -> Result<RequestFile, FileError> {
        let path = doc.path().to_path_buf();
        let path = path.as_path();
        let key = match doc.get(&["info", "type"]) {
            None => "http",
            Some(kind) => match kind.as_str() {
                Some("http") => "http",
                Some("graphql") => "graphql",
                Some("websocket") => "websocket",
                Some("socketio") => "socketio",
                Some("mcp") => "mcp",
                Some("grpc") => "grpc",
                Some(other) => return Err(unsupported(path, other)),
                None => {
                    let shown = yaml_serde::to_string(kind)
                        .map_or_else(|_| "?".to_owned(), |s| s.trim().to_owned());
                    return Err(unsupported(path, &shown));
                }
            },
        };
        // A session file without its key loads as an empty request.
        let absent_ok =
            matches!(key, "websocket" | "socketio" | "mcp" | "grpc") && doc.get(&[key]).is_none();
        if !absent_ok && !doc.get(&[key]).is_some_and(|v| v.is_mapping()) {
            return Err(FileError::new(
                path,
                format!("the file has no `{key}` mapping"),
            ));
        }
        // Reading a scalar as no events would let the first save erase it.
        if key == "socketio"
            && doc
                .get(&["socketio", "message"])
                .is_some_and(|m| !(m.is_null() || m.is_mapping() || m.is_sequence()))
        {
            return Err(FileError::new(
                path,
                "`socketio.message` must be a list of events",
            ));
        }
        // A list entry that is not an event would read as a blank one and be erased by a save.
        if key == "socketio"
            && doc
                .get(&["socketio", "message"])
                .and_then(Value::as_sequence)
                .is_some_and(|entries| entries.iter().any(|e| !(e.is_null() || e.is_mapping())))
        {
            return Err(FileError::new(
                path,
                "every `socketio.message` entry must be an event mapping",
            ));
        }
        // An event field with no text form is refused rather than read as blank and lost.
        if key == "socketio"
            && let Some(problem) =
                crate::sio_edit::unreadable_sio_field(doc.get(&["socketio", "message"]))
        {
            return Err(FileError::new(path, problem));
        }
        // A gRPC message reads as text or a list; anything else would read as none and be erased.
        if key == "grpc"
            && doc
                .get(&["grpc", "message"])
                .is_some_and(|m| !(m.is_null() || m.is_string() || m.is_sequence()))
        {
            return Err(FileError::new(
                path,
                "`grpc.message` must be text or a list of messages",
            ));
        }
        // WebSocket and gRPC give a bare value no meaning as a message: it would read as an
        // empty one and the next save would erase it. Null and blank text hold nothing to lose.
        if key == "websocket"
            && doc.get(&["websocket", "message"]).is_some_and(|m| {
                !(m.is_null() || m.is_mapping() || m.is_sequence() || m.as_str() == Some(""))
            })
        {
            return Err(FileError::new(
                path,
                "`websocket.message` must be a message mapping or a list of them",
            ));
        }
        if matches!(key, "websocket" | "grpc")
            && doc
                .get(&[key, "message"])
                .and_then(Value::as_sequence)
                .is_some_and(|entries| entries.iter().any(|e| !(e.is_null() || e.is_mapping())))
        {
            return Err(FileError::new(
                path,
                format!("every `{key}.message` entry must be a message mapping"),
            ));
        }
        if let Some(problem) = doc
            .get(&[key, "message"])
            .and_then(|node| message_field_problem(key, node))
        {
            return Err(FileError::new(path, problem));
        }
        doc.migrate_runtime_auth(key);
        Ok(RequestFile::from_document(doc))
    }

    /// Wrap a document already known to be an `http`, `graphql`, `websocket`, `socketio`, `mcp` or
    /// `grpc` request.
    pub(crate) fn from_document(doc: Document) -> RequestFile {
        let file_name = doc
            .path()
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        RequestFile { file_name, doc }
    }

    /// The request's protocol, read from `info.type` on each call so a rebuilt document cannot
    /// disagree with it.
    pub fn kind(&self) -> RequestKind {
        let named = self.doc.get(&["info", "type"]).and_then(Value::as_str);
        named
            .and_then(RequestKind::from_type)
            .unwrap_or(RequestKind::Http)
    }

    /// The top-level key holding the request: `http`, `graphql`, `websocket`, `socketio`,
    /// `mcp` or `grpc`, following `kind()`.
    pub(crate) fn root_key(&self) -> &'static str {
        self.kind().key()
    }

    /// The key under the root that holds the request's headers: a gRPC call keeps them as
    /// `metadata`.
    pub(crate) fn headers_key(&self) -> &'static str {
        match self.kind() {
            RequestKind::Grpc => "metadata",
            _ => "headers",
        }
    }

    /// The path the file was loaded from.
    pub fn path(&self) -> &Path {
        self.doc.path()
    }

    /// The parsed request file.
    pub(crate) fn document(&self) -> &Document {
        &self.doc
    }

    /// The parsed request file, for an edit.
    pub(crate) fn document_mut(&mut self) -> &mut Document {
        &mut self.doc
    }

    pub(crate) fn into_document(self) -> Document {
        self.doc
    }

    /// Follow a rename on disk: the path prefix `from` became `to`.
    pub(crate) fn relocate(&mut self, from: &Path, to: &Path) {
        self.doc.relocate(from, to);
        self.file_name = self
            .doc
            .path()
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    }

    /// The file's name, extension included.
    pub fn file_name(&self) -> &str {
        &self.file_name
    }

    /// `info.name`, else the file stem (also used when `info.name` is not a string).
    pub fn name(&self) -> &str {
        self.doc
            .get(&["info", "name"])
            .and_then(|v| v.as_str())
            .or_else(|| self.doc.path().file_stem().and_then(|s| s.to_str()))
            .unwrap_or("")
    }

    /// `info.seq` when present and a non-negative integer.
    pub fn seq(&self) -> Option<u64> {
        self.doc.get(&["info", "seq"]).and_then(as_seq)
    }

    /// The `runtime.assertions` entries in file order, disabled ones included.
    pub fn assertions(&self) -> Vec<Assertion> {
        self.doc
            .get(&["runtime", "assertions"])
            .and_then(Value::as_sequence)
            .map_or_else(Vec::new, |list| {
                list.iter().map(Assertion::from_yaml).collect()
            })
    }

    /// The request's `runtime.actions` post-response variables in file order, disabled ones
    /// included.
    pub fn post_response_vars(&self) -> Vec<PostResponseVar> {
        post_response_vars_in(self.doc.get(&["runtime", "actions"]))
    }

    /// The root's `method`, else `GET` for HTTP and `POST` for GraphQL; always `WS` for a
    /// WebSocket request, `SIO` for a Socket.IO one, `MCP` for an MCP one and `gRPC` for a gRPC
    /// one, whose RPC path is not a method.
    pub fn method(&self) -> &str {
        let default = match self.kind() {
            RequestKind::Graphql => "POST",
            RequestKind::Http => "GET",
            RequestKind::Websocket => return "WS",
            RequestKind::SocketIo => return "SIO",
            RequestKind::Mcp => return "MCP",
            RequestKind::Grpc => return "gRPC",
        };
        self.doc
            .get(&[self.root_key(), "method"])
            .and_then(|v| v.as_str())
            .unwrap_or(default)
    }

    /// The root's `url`, else the empty string.
    pub fn url(&self) -> &str {
        self.doc
            .get(&[self.root_key(), "url"])
            .and_then(|v| v.as_str())
            .unwrap_or("")
    }

    /// Set `info.name`.
    pub fn set_name(&mut self, name: impl Into<String>) {
        self.doc.set(
            &["info", "name"],
            Value::String(name.into()),
            &[order::TOP, order::children_of("info")],
        );
    }

    /// Set the root's `method`.
    pub fn set_method(&mut self, method: impl Into<String>) {
        if self.refuse_ws("method") {
            return;
        }
        let key = self.root_key();
        self.doc.set(
            &[key, "method"],
            Value::String(method.into()),
            &[order::TOP, order::children_of(key)],
        );
    }

    /// Set `info.seq`.
    pub fn set_seq(&mut self, seq: u64) {
        self.doc.set(
            &["info", "seq"],
            Value::Number(seq.into()),
            &[order::TOP, order::children_of("info")],
        );
    }

    /// Whether a setter has changed the file since it was loaded or last saved.
    pub fn is_dirty(&self) -> bool {
        self.doc.is_dirty()
    }

    /// What the disk holds for this request; only a dirty request outlives its file.
    pub fn disk_state(&self) -> DiskState {
        self.doc.disk_state()
    }

    /// Write pending edits in Bruno's format. Does nothing when clean, and fails with
    /// [`SaveError::Conflict`] when the file changed on disk since it was loaded or last saved,
    /// and with [`SaveError::FolderIsFile`] when a file stands where its folder was.
    pub fn save(&mut self) -> Result<(), SaveError> {
        self.doc.save()
    }
}

fn unsupported(path: &Path, shown: &str) -> FileError {
    FileError::new(
        path,
        format!(
            "unsupported request type `{shown}`, only `http`, `graphql`, `websocket`, `socketio`, `mcp` and `grpc` are supported"
        ),
    )
}

/// The first message field under `{key}.message` that its reader would empty, described for
/// the load error. Every message is rewritten whole when any one is edited, so such a field
/// would be erased by the next save.
fn message_field_problem(key: &str, node: &Value) -> Option<String> {
    let entries = match node {
        Value::Sequence(entries) => entries.as_slice(),
        Value::Mapping(_) if key == "socketio" => std::slice::from_ref(node),
        Value::Mapping(_) if key == "websocket" => {
            return body_problem(node, "").map(|p| format!("`websocket.message`: {p}"));
        }
        _ => return None,
    };
    let (texts, flags): (&[&str], &[&str]) = match key {
        "websocket" => (&["title"], &["selected"]),
        "grpc" => (&["title", "message"], &[]),
        _ => (&[], &["selected", "ack"]),
    };
    entries.iter().enumerate().find_map(|(i, entry)| {
        let problem = texts
            .iter()
            .find_map(|field| text_problem(entry.get(*field)?, field))
            .or_else(|| {
                flags.iter().find_map(|field| {
                    let flag = entry.get(*field)?;
                    (flag.is_sequence() || flag.is_mapping())
                        .then(|| format!("`{field}` must be true or false"))
                })
            })
            .or_else(|| match (key, entry.get("message")) {
                ("websocket", Some(body @ Value::Mapping(_))) => body_problem(body, "message."),
                ("websocket", Some(body)) if !(body.is_null() || body.as_str() == Some("")) => {
                    Some("`message` must be a mapping with `type` and `data`".to_owned())
                }
                _ => None,
            });
        problem.map(|p| format!("`{key}.message` entry {}: {p}", i + 1))
    })
}

/// A WebSocket body's `type` and `data` are read as text.
fn body_problem(body: &Value, prefix: &str) -> Option<String> {
    ["type", "data"]
        .iter()
        .find_map(|field| text_problem(body.get(*field)?, &format!("{prefix}{field}")))
}

fn text_problem(value: &Value, field: &str) -> Option<String> {
    js::yaml_to_string(value)
        .is_none()
        .then(|| format!("`{field}` must be text, not a list or mapping"))
}
