//! Member completion for the script editors: after `bru.`, `req.` or `res.` the menu offers
//! what the script runtime implements, one level deep; MCP scripts also walk `bru.mcp`.

use apinata_core::{ScriptPhase, mcp_script_members};
use gpui_kit::component::input::CompletionProvider;
use gpui_kit::component::{Rope, RopeExt as _};
use gpui_kit::{App, Result, Task, Window};
use lsp_types::{
    CompletionContext, CompletionItem, CompletionItemKind, CompletionResponse, CompletionTextEdit,
    Range, TextEdit,
};

/// Members offered after `bru.`; only what the script runtime implements.
#[rustfmt::skip]
pub const BRU: &[&str] = &[
    "cwd", "getEnvName", "getCollectionName", "isSafeMode", "getProcessEnv", "interpolate",
    "hasVar", "getVar", "setVar", "deleteVar", "deleteAllVars", "getAllVars", "hasEnvVar",
    "getEnvVar", "setEnvVar", "deleteEnvVar", "deleteAllEnvVars", "getAllEnvVars",
    "hasGlobalEnvVar", "getGlobalEnvVar", "setGlobalEnvVar", "deleteGlobalEnvVar",
    "deleteAllGlobalEnvVars", "getAllGlobalEnvVars", "hasCollectionVar", "getCollectionVar",
    "setCollectionVar", "deleteCollectionVar", "deleteAllCollectionVars", "getAllCollectionVars",
    "getFolderVar", "getRequestVar", "runner", "setNextRequest", "getTestResults",
    "getAssertionResults", "cookies", "sleep", "sendRequest", "runRequest", "getOauth2CredentialVar",
    "resetOauth2Credential",
];

/// Members offered after `req.`; only what the script runtime implements.
#[rustfmt::skip]
pub const REQ: &[&str] = &[
    "url", "method", "headers", "body", "timeout", "name", "pathParams", "tags", "getUrl",
    "setUrl", "getHost", "getPath", "getQueryString", "getMethod", "setMethod", "getName",
    "getAuthMode", "getPathParams", "getTags", "getExecutionMode", "getHeaders", "getHeader",
    "setHeader", "deleteHeader", "deleteHeaders", "setHeaders", "getBody", "setBody",
    "getTimeout", "setTimeout", "setMaxRedirects",
];

/// Members offered after `res.`; only what the script runtime implements.
#[rustfmt::skip]
pub const RES: &[&str] = &[
    "status", "statusText", "headers", "body", "responseTime", "url", "getStatus",
    "getStatusText", "getHeader", "getHeaders", "getBody", "getResponseTime", "getUrl", "getSize",
    "setBody",
];

/// Which runtime a script editor writes for: a request's, an MCP call's or a gRPC call's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScriptFlavor {
    /// A script for any kind but MCP.
    Request,
    /// An MCP tool call's script, with `bru.mcp` and no `runRequest`.
    Mcp,
    /// A gRPC call's script, with `bru.grpc` and no `runRequest`.
    Grpc,
}

/// Items at `offset` (bytes) when the text before it is `bru.`, `req.` or `res.` (not part of a
/// longer identifier) plus an identifier prefix; each item's `text_edit` covers that prefix.
pub fn items(text: &Rope, offset: usize) -> Vec<CompletionItem> {
    items_for(text, offset, ScriptFlavor::Request, ScriptPhase::PreRequest)
}

/// `items` for a `flavor` editor of `phase`: Request is `items` unchanged, whatever the phase.
/// Mcp offers after `bru.` the `BRU` members that `phase` runs with (see `mcp_members`); after
/// a dotted path that is a key of `phase`'s `bru.mcp` member table (starting at an identifier
/// boundary), that key's members; nothing else. Grpc offers after `bru.` the `BRU` members
/// but `runRequest`, plus `grpc`, in every phase; nothing else.
pub fn items_for(
    text: &Rope,
    offset: usize,
    flavor: ScriptFlavor,
    phase: ScriptPhase,
) -> Vec<CompletionItem> {
    // Only the cursor's line matters, so copy just that line up to the cursor.
    let point = text.offset_to_point(offset.min(text.len()));
    let line_start = text.line_start_offset(point.row);
    let line = text.slice_line(point.row).to_string();
    let line = &line[..point.column.min(line.len())];
    let prefix = trailing_name(line);
    let Some(before) = line[..line.len() - prefix.len()].strip_suffix('.') else {
        return Vec::new();
    };
    // The whole identifier (or dotted path) before the dot must be the object, so `mybru.`
    // offers nothing.
    let members: Vec<&str> = match flavor {
        ScriptFlavor::Request => match trailing_name(before) {
            "bru" => BRU.to_vec(),
            "req" => REQ.to_vec(),
            "res" => RES.to_vec(),
            _ => return Vec::new(),
        },
        ScriptFlavor::Mcp => mcp_members(trailing_path(before), phase),
        ScriptFlavor::Grpc if trailing_path(before) == "bru" => (BRU.iter().copied())
            .filter(|m| *m != "runRequest")
            .chain(["grpc"])
            .collect(),
        ScriptFlavor::Grpc => return Vec::new(),
    };
    // A member typed in full opens no menu, so Enter after it still breaks the line.
    if members.contains(&prefix) {
        return Vec::new();
    }
    let end = line_start + line.len();
    let start = end - prefix.len();
    let range = Range::new(text.offset_to_position(start), text.offset_to_position(end));
    members
        .iter()
        .filter(|m| m.starts_with(prefix))
        .map(|&m| CompletionItem {
            label: m.to_owned(),
            kind: Some(CompletionItemKind::METHOD),
            text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                range,
                new_text: m.to_owned(),
            })),
            ..Default::default()
        })
        .collect()
}

// No MCP script has another request to run. Before connect and after close sit outside the
// call order, so neither may jump; nothing follows after close, and before connect has no
// `bru.mcp`. Every other phase is an after-call script, and `bru.mcp` walks the core's table.
fn mcp_members(path: &str, phase: ScriptPhase) -> Vec<&'static str> {
    let phase = match phase {
        ScriptPhase::BeforeConnect | ScriptPhase::AfterClose => phase,
        _ => ScriptPhase::PostResponse,
    };
    if path == "bru" {
        let dropped: &[&str] = match phase {
            ScriptPhase::BeforeConnect => &["runRequest", "setNextRequest"],
            ScriptPhase::AfterClose => &["runRequest", "setNextRequest", "runner"],
            _ => &["runRequest"],
        };
        let mut members: Vec<_> = BRU
            .iter()
            .copied()
            .filter(|m| !dropped.contains(m))
            .collect();
        if phase != ScriptPhase::BeforeConnect {
            members.push("mcp");
        }
        return members;
    }
    mcp_script_members(phase)
        .iter()
        .find(|(key, _)| *key == path)
        .map_or_else(Vec::new, |(_, members)| members.to_vec())
}

// The run of identifier characters and dots that ends `text`, so `(bru.mcp` gives `bru.mcp`.
fn trailing_path(text: &str) -> &str {
    let start = text
        .bytes()
        .rposition(|b| !(b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b == b'.'))
        .map_or(0, |i| i + 1);
    &text[start..]
}

// The run of JavaScript identifier characters that ends `text`.
fn trailing_name(text: &str) -> &str {
    let start = text
        .bytes()
        .rposition(|b| !(b.is_ascii_alphanumeric() || b == b'_' || b == b'$'))
        .map_or(0, |i| i + 1);
    &text[start..]
}

/// The script editors' provider for one flavor and phase; triggers on `.` and identifier
/// characters.
pub struct ScriptCompletions {
    /// The runtime the editor writes for.
    pub flavor: ScriptFlavor,
    /// The phase the editor's script runs in.
    pub phase: ScriptPhase,
}

impl CompletionProvider for ScriptCompletions {
    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        _: CompletionContext,
        _: &mut Window,
        _: &mut App,
    ) -> Task<Result<CompletionResponse>> {
        Task::ready(Ok(CompletionResponse::Array(items_for(
            text,
            offset,
            self.flavor,
            self.phase,
        ))))
    }

    fn is_completion_trigger(&self, _: usize, new_text: &str, _: &mut App) -> bool {
        new_text == "."
            || (!new_text.is_empty()
                && new_text
                    .chars()
                    .all(|c| c.is_alphanumeric() || c == '_' || c == '$'))
    }
}
