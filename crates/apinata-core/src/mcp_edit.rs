//! The MCP-only parts of a request file: how the server is launched, its settings and the saved
//! tool calls.

use crate::document::{Fields, Origin, as_seq, write_entry_keeping};
use crate::edit::KeyValue;
use crate::error::EditError;
use crate::js;
use crate::order;
use crate::request::{RequestFile, RequestKind};
use std::fmt;
use yaml_serde::Value;

const DEFAULT_TIMEOUT: u64 = 10_000;
const DEFAULT_CALL_TIMEOUT: u64 = 30_000;

/// How an MCP request reaches its server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum McpTransport {
    /// A local process spoken to over its standard streams, written `stdio`.
    Stdio,
    /// A remote server over streamable HTTP, written `http`.
    Http,
}

impl McpTransport {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            McpTransport::Stdio => "stdio",
            McpTransport::Http => "http",
        }
    }
}

/// An MCP request's `settings`, in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct McpSettings {
    /// `settings.timeout`, for connecting.
    pub timeout: u64,
    /// `settings.callTimeout`, for one tool call.
    pub call_timeout: u64,
}

impl McpSettings {
    /// Settings with these values.
    pub fn new(timeout: u64, call_timeout: u64) -> McpSettings {
        McpSettings {
            timeout,
            call_timeout,
        }
    }
}

/// One saved tool call as the editor shows it. It remembers the YAML it was read from, so an
/// untouched call is written back as read and a changed one keeps its unknown keys and every
/// field it did not change, even one that is not the type the editor reads.
#[derive(Clone)]
#[non_exhaustive]
pub struct McpCall {
    /// The title.
    pub title: String,
    /// Whether this is the call the editor has selected.
    pub selected: bool,
    /// The tool name.
    pub tool: String,
    /// The arguments as written, a JSON object in text.
    pub arguments: String,
    origin: Option<Origin>,
}

impl McpCall {
    /// Unselected.
    pub fn new(
        title: impl Into<String>,
        tool: impl Into<String>,
        arguments: impl Into<String>,
    ) -> McpCall {
        McpCall {
            title: title.into(),
            selected: false,
            tool: tool.into(),
            arguments: arguments.into(),
            origin: None,
        }
    }

    /// All four keys in writer order. A sparse entry's origin records the defaults it read as,
    /// so it still counts as untouched and is written back raw.
    fn fields(&self) -> Fields {
        vec![
            ("title", Some(Value::from(self.title.as_str()))),
            ("selected", Some(Value::Bool(self.selected))),
            ("tool", Some(Value::from(self.tool.as_str()))),
            ("arguments", Some(Value::from(self.arguments.as_str()))),
        ]
    }
}

/// Compares the public fields only; where a call was read from does not matter.
impl PartialEq for McpCall {
    fn eq(&self, other: &Self) -> bool {
        (&self.title, self.selected, &self.tool, &self.arguments)
            == (&other.title, other.selected, &other.tool, &other.arguments)
    }
}

impl Eq for McpCall {}

/// Prints the public fields only, so a read call and an equal built one look the same.
impl fmt::Debug for McpCall {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("McpCall")
            .field("title", &self.title)
            .field("selected", &self.selected)
            .field("tool", &self.tool)
            .field("arguments", &self.arguments)
            .finish()
    }
}

impl RequestFile {
    /// `mcp.transport`; `None` when absent or neither `stdio` nor `http`.
    pub fn mcp_transport(&self) -> Option<McpTransport> {
        match self.mcp_text("transport")?.as_str() {
            "stdio" => Some(McpTransport::Stdio),
            "http" => Some(McpTransport::Http),
            _ => None,
        }
    }

    /// `mcp.command`; empty when absent or not a string.
    pub fn mcp_command(&self) -> String {
        self.mcp_text("command").unwrap_or_default()
    }

    /// `mcp.args`, scalars read as text and other entries skipped; empty when not a list.
    pub fn mcp_args(&self) -> Vec<String> {
        match self.mcp_value("args") {
            Some(Value::Sequence(items)) => items.iter().filter_map(js::yaml_to_string).collect(),
            _ => Vec::new(),
        }
    }

    /// `mcp.cwd` when it is a string.
    pub fn mcp_cwd(&self) -> Option<String> {
        self.mcp_text("cwd")
    }

    /// `mcp.env`, read as header rows; empty when not a list.
    pub fn mcp_env(&self) -> Vec<KeyValue> {
        match self.mcp_value("env") {
            Some(Value::Sequence(items)) => items.iter().map(KeyValue::from_yaml).collect(),
            _ => Vec::new(),
        }
    }

    /// `settings.timeout` (10000 when absent) and `settings.callTimeout` (30000 when absent); a
    /// value that is not a non-negative whole number reads as the default.
    pub fn mcp_settings(&self) -> McpSettings {
        if self.kind() != RequestKind::Mcp {
            return McpSettings::new(DEFAULT_TIMEOUT, DEFAULT_CALL_TIMEOUT);
        }
        let read = |key, default| {
            self.document()
                .get(&["settings", key])
                .and_then(as_seq)
                .unwrap_or(default)
        };
        McpSettings::new(
            read("timeout", DEFAULT_TIMEOUT),
            read("callTimeout", DEFAULT_CALL_TIMEOUT),
        )
    }

    /// The entries of `mcp.calls`, a missing key reading as empty text or false. Empty for
    /// other kinds and when `calls` is not a list.
    pub fn mcp_calls(&self) -> Vec<McpCall> {
        let Some(Value::Sequence(entries)) = self.mcp_value("calls") else {
            return Vec::new();
        };
        let text = |entry: &Value, key| {
            entry
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        entries
            .iter()
            .map(|entry| {
                let mut call = McpCall::new(
                    text(entry, "title"),
                    text(entry, "tool"),
                    text(entry, "arguments"),
                );
                call.selected = entry.get("selected") == Some(&Value::Bool(true));
                call.origin = Some(Origin::new(entry.clone(), call.fields()));
                call
            })
            .collect()
    }

    /// Set `mcp.transport` unless it already reads as `transport`. Anything but an MCP request
    /// is `WrongKind`.
    pub fn set_mcp_transport(&mut self, transport: McpTransport) -> Result<(), EditError> {
        self.require_mcp("transport")?;
        let same = self.mcp_transport() == Some(transport);
        self.set_mcp_text("transport", transport.as_str(), same);
        Ok(())
    }

    /// Set `mcp.command` unless it already reads as `command`; the text is not validated here.
    pub fn set_mcp_command(&mut self, command: &str) -> Result<(), EditError> {
        self.require_mcp("command")?;
        self.set_mcp_text("command", command, self.mcp_command() == command);
        Ok(())
    }

    /// Replace `mcp.args`; none removes the key, and an equal list keeps its original scalars.
    pub fn set_mcp_args(&mut self, args: &[String]) -> Result<(), EditError> {
        self.require_mcp("args")?;
        if self.mcp_args() == args {
            return Ok(());
        }
        let items = args.iter().map(|a| Value::from(a.as_str())).collect();
        self.set_mcp_list("args", items);
        Ok(())
    }

    /// Set `mcp.cwd`, or remove it for `None`; nothing is written when it already reads so.
    pub fn set_mcp_cwd(&mut self, cwd: Option<&str>) -> Result<(), EditError> {
        self.require_mcp("cwd")?;
        match cwd {
            Some(cwd) => {
                let same = self.mcp_cwd().as_deref() == Some(cwd);
                self.set_mcp_text("cwd", cwd, same);
            }
            None if self.mcp_value("cwd").is_some() => {
                self.document_mut().remove(&["mcp", "cwd"]);
            }
            None => {}
        }
        Ok(())
    }

    /// Replace `mcp.env` with header-shaped rows, unknown keys of an untouched row kept; none
    /// removes the key.
    pub fn set_mcp_env(&mut self, env: Vec<KeyValue>) -> Result<(), EditError> {
        self.require_mcp("env")?;
        if self.mcp_env() == env {
            return Ok(());
        }
        let items = env.iter().map(KeyValue::to_yaml).collect();
        self.set_mcp_list("env", items);
        Ok(())
    }

    /// Write both settings keys in the reference order unless they already read as `settings`,
    /// so a file without a block never gains one by accident; other keys are kept.
    pub fn set_mcp_settings(&mut self, settings: McpSettings) -> Result<(), EditError> {
        self.require_mcp("mcp settings")?;
        if settings == self.mcp_settings() {
            return Ok(());
        }
        let pairs = [
            ("timeout", settings.timeout),
            ("callTimeout", settings.call_timeout),
        ];
        for (key, value) in pairs {
            self.document_mut().set(
                &["settings", key],
                Value::Number(value.into()),
                &[order::TOP, order::MCP_SETTINGS],
            );
        }
        Ok(())
    }

    /// Replace `mcp.calls`. An untouched entry is written back as read; a changed one keeps its
    /// unknown keys and the nodes of fields it did not change, with missing known keys added in
    /// the reference order. An empty slice removes the
    /// key, and an equal list writes nothing.
    pub fn set_mcp_calls(&mut self, calls: &[McpCall]) -> Result<(), EditError> {
        self.require_mcp("calls")?;
        if calls == self.mcp_calls() {
            return Ok(());
        }
        let entries = calls
            .iter()
            .map(|c| write_entry_keeping(c.origin.as_ref(), c.fields(), order::MCP_CALL_ENTRY))
            .collect();
        self.set_mcp_list("calls", entries);
        Ok(())
    }

    fn require_mcp(&self, field: &str) -> Result<(), EditError> {
        match self.kind() {
            RequestKind::Mcp => Ok(()),
            kind => Err(EditError::WrongKind {
                field: field.to_owned(),
                kind,
            }),
        }
    }

    fn mcp_value(&self, key: &str) -> Option<&Value> {
        if self.kind() != RequestKind::Mcp {
            return None;
        }
        self.document().get(&["mcp", key])
    }

    fn mcp_text(&self, key: &str) -> Option<String> {
        self.mcp_value(key)?.as_str().map(str::to_owned)
    }

    fn set_mcp_text(&mut self, key: &str, text: &str, unchanged: bool) {
        if !unchanged {
            self.document_mut()
                .set(&["mcp", key], Value::from(text), &[order::TOP, order::MCP]);
        }
    }

    fn set_mcp_list(&mut self, key: &str, items: Vec<Value>) {
        self.document_mut()
            .set_list(&["mcp", key], items, &[order::TOP, order::MCP]);
    }
}
