//! What an MCP session returns, and how rmcp's model maps onto it.
//!
//! Nothing here exposes rmcp or serde: the public types hold plain strings, with JSON kept as
//! compact text, and the conversions from rmcp's model are crate-private.

use rmcp::model::{
    CallToolResult, ContentBlock, GetPromptResult, Prompt, Resource, ResourceContents, Role, Tool,
};

use crate::ExecError;
use crate::connect_hint::ReachFailure;
use crate::mcp::launch::LaunchConsent;
use crate::ws::event::{RING_BYTES, RING_EVENTS};

/// How a session keeps its event log.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct McpOptions {
    pub(crate) max_events: usize,
    pub(crate) max_bytes: usize,
    pub(crate) consent: Option<LaunchConsent>,
}

impl McpOptions {
    /// Keeps 10,000 events or 32 MiB.
    #[must_use]
    pub fn new() -> McpOptions {
        McpOptions {
            max_events: RING_EVENTS,
            max_bytes: RING_BYTES,
            consent: None,
        }
    }

    /// Keeps at most `max_events` events and `max_bytes` bytes of them.
    #[must_use]
    pub fn ring(mut self, max_events: usize, max_bytes: usize) -> McpOptions {
        self.max_events = max_events;
        self.max_bytes = max_bytes;
        self
    }

    /// Lets the session spawn the one command line `consent` covers.
    #[must_use]
    pub fn consent(mut self, consent: LaunchConsent) -> McpOptions {
        self.consent = Some(consent);
        self
    }
}

impl Default for McpOptions {
    fn default() -> McpOptions {
        McpOptions::new()
    }
}

/// What the server said about itself when the session started.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct McpServerInfo {
    /// The server's programmatic name.
    pub name: String,
    /// The server's version.
    pub version: String,
    /// The server's display title, if it gave one.
    pub title: Option<String>,
    /// The protocol version both sides agreed on.
    pub protocol_version: String,
    /// The server's usage instructions, if it gave any.
    pub instructions: Option<String>,
    /// Which lists the server declared in its capabilities.
    pub offers: McpOffers,
}

/// Which lists the server declared in its capabilities.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct McpOffers {
    /// The server declared tools.
    pub tools: bool,
    /// The server declared resources.
    pub resources: bool,
    /// The server declared prompts.
    pub prompts: bool,
}

impl McpOffers {
    /// Offers with each flag given.
    #[must_use]
    pub fn new(tools: bool, resources: bool, prompts: bool) -> McpOffers {
        McpOffers {
            tools,
            resources,
            prompts,
        }
    }
}

/// A tool the server offers.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct McpTool {
    /// The name a call uses.
    pub name: String,
    /// The display title, if any.
    pub title: Option<String>,
    /// What the tool does, if the server says.
    pub description: Option<String>,
    /// The JSON Schema of the tool's arguments, as compact JSON.
    pub input_schema_json: String,
}

/// A resource the server offers.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct McpResource {
    /// The resource's URI.
    pub uri: String,
    /// The resource's programmatic name.
    pub name: String,
    /// What the resource holds, if the server says.
    pub description: Option<String>,
    /// The resource's MIME type, if known.
    pub mime_type: Option<String>,
}

/// One argument a prompt takes.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct McpPromptArgument {
    /// The argument's name.
    pub name: String,
    /// What the argument is for, if the server says.
    pub description: Option<String>,
    /// Whether the prompt needs it.
    pub required: bool,
}

/// A prompt template the server offers.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct McpPrompt {
    /// The prompt's name.
    pub name: String,
    /// What the prompt does, if the server says.
    pub description: Option<String>,
    /// The arguments it takes, in the server's order.
    pub arguments: Vec<McpPromptArgument>,
}

/// One block of a tool result.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum McpContent {
    /// Plain text.
    Text {
        /// The text.
        text: String,
    },
    /// An image, base64-encoded.
    Image {
        /// The image's MIME type.
        mime_type: String,
        /// The base64 bytes.
        data: String,
    },
    /// Audio, base64-encoded.
    Audio {
        /// The audio's MIME type.
        mime_type: String,
        /// The base64 bytes.
        data: String,
    },
    /// An embedded resource; `text` is `None` for a binary one.
    Resource {
        /// The resource's URI.
        uri: String,
        /// The resource's MIME type, if given.
        mime_type: Option<String>,
        /// The resource's text, if it is text.
        text: Option<String>,
    },
    /// A link to a resource the server offers.
    ResourceLink {
        /// The linked resource's URI.
        uri: String,
        /// The linked resource's name.
        name: String,
    },
    /// A block kind this version does not know.
    Other {
        /// The block's `type`.
        kind: String,
        /// The whole block as compact JSON.
        json: String,
    },
}

impl McpContent {
    /// The block as compact MCP content JSON, so a viewer that does not know a kind can still
    /// show it whole.
    pub fn json(&self) -> String {
        use serde_json::{Map, Value, json};
        let value = match self {
            McpContent::Text { text } => json!({"type": "text", "text": text}),
            McpContent::Image { mime_type, data } => {
                json!({"type": "image", "mimeType": mime_type, "data": data})
            }
            McpContent::Audio { mime_type, data } => {
                json!({"type": "audio", "mimeType": mime_type, "data": data})
            }
            McpContent::Resource {
                uri,
                mime_type,
                text,
            } => {
                // Absent fields stay out rather than reading as null.
                let mut resource = Map::new();
                resource.insert("uri".into(), Value::from(uri.as_str()));
                if let Some(m) = mime_type {
                    resource.insert("mimeType".into(), Value::from(m.as_str()));
                }
                if let Some(t) = text {
                    resource.insert("text".into(), Value::from(t.as_str()));
                }
                json!({"type": "resource", "resource": resource})
            }
            McpContent::ResourceLink { uri, name } => {
                json!({"type": "resource_link", "uri": uri, "name": name})
            }
            McpContent::Other { json, .. } => return json.clone(),
        };
        compact(&value)
    }
}

/// What a tool call returned.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct McpCallResult {
    /// Whether the tool reported a failure.
    pub is_error: bool,
    /// The result's blocks, in order.
    pub content: Vec<McpContent>,
    /// The structured result as compact JSON, if the tool gave one.
    pub structured_json: Option<String>,
}

/// Who a prompt message speaks as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum McpRole {
    /// The person or client asking.
    User,
    /// The model answering.
    Assistant,
}

/// One message of a prompt the server returned.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct McpPromptMessage {
    /// Who the message speaks as.
    pub role: McpRole,
    /// The message's single block.
    pub content: McpContent,
}

/// What getting a prompt returned.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct McpPromptResult {
    /// The server's description of the prompt, if it gave one.
    pub description: Option<String>,
    /// The prompt's messages, in order.
    pub messages: Vec<McpPromptMessage>,
}

// The data types are non-exhaustive, so other crates build them through these.
impl McpServerInfo {
    /// Server info with every field given; `offers` default to all true.
    #[must_use]
    pub fn new(
        name: String,
        version: String,
        title: Option<String>,
        protocol_version: String,
        instructions: Option<String>,
    ) -> McpServerInfo {
        McpServerInfo {
            name,
            version,
            title,
            protocol_version,
            instructions,
            offers: McpOffers::new(true, true, true),
        }
    }

    /// The same info with the server's declared `offers`.
    #[must_use]
    pub fn with_offers(self, offers: McpOffers) -> McpServerInfo {
        McpServerInfo { offers, ..self }
    }
}

impl McpTool {
    /// A tool with every field given.
    #[must_use]
    pub fn new(
        name: String,
        title: Option<String>,
        description: Option<String>,
        input_schema_json: String,
    ) -> McpTool {
        McpTool {
            name,
            title,
            description,
            input_schema_json,
        }
    }
}

impl McpResource {
    /// A resource with every field given.
    #[must_use]
    pub fn new(
        uri: String,
        name: String,
        description: Option<String>,
        mime_type: Option<String>,
    ) -> McpResource {
        McpResource {
            uri,
            name,
            description,
            mime_type,
        }
    }
}

impl McpPromptArgument {
    /// A prompt argument with every field given.
    #[must_use]
    pub fn new(name: String, description: Option<String>, required: bool) -> McpPromptArgument {
        McpPromptArgument {
            name,
            description,
            required,
        }
    }
}

impl McpPrompt {
    /// A prompt with every field given.
    #[must_use]
    pub fn new(
        name: String,
        description: Option<String>,
        arguments: Vec<McpPromptArgument>,
    ) -> McpPrompt {
        McpPrompt {
            name,
            description,
            arguments,
        }
    }
}

impl McpCallResult {
    /// A call result with every field given.
    #[must_use]
    pub fn new(
        is_error: bool,
        content: Vec<McpContent>,
        structured_json: Option<String>,
    ) -> McpCallResult {
        McpCallResult {
            is_error,
            content,
            structured_json,
        }
    }
}

impl McpPromptMessage {
    /// A prompt message with every field given.
    #[must_use]
    pub fn new(role: McpRole, content: McpContent) -> McpPromptMessage {
        McpPromptMessage { role, content }
    }
}

impl McpPromptResult {
    /// A prompt result with every field given.
    #[must_use]
    pub fn new(description: Option<String>, messages: Vec<McpPromptMessage>) -> McpPromptResult {
        McpPromptResult {
            description,
            messages,
        }
    }
}

/// Why an MCP operation failed.
#[derive(Debug, Clone, thiserror::Error)]
#[non_exhaustive]
pub enum McpError {
    /// The request around the session could not be built or checked.
    #[error(transparent)]
    Exec(#[from] ExecError),
    /// A header row names one the transport owns.
    #[error("the header `{name}` is set by the MCP transport and cannot be set on the request")]
    ReservedHeader {
        /// The header as the row spells it.
        name: String,
    },
    /// A stdio item's command line has no consent matching it exactly, so nothing ran.
    #[error("the local command `{program}` has not been approved to run")]
    ConsentRequired {
        /// The program the item would run.
        program: String,
    },
    /// No random key could be made to check a stdio item's consent, so nothing ran.
    #[error("refused to start a local command: {message}")]
    NoLaunchKey {
        /// Why the key could not be made.
        message: String,
    },
    /// A stdio item's program could not be started.
    #[error("could not start `{program}`: {message}{}", hint.as_deref().map(|h| format!(" ({h})")).unwrap_or_default())]
    Spawn {
        /// The program as resolved.
        program: String,
        /// Why it did not start.
        message: String,
        /// What may fix it, when something is known.
        hint: Option<String>,
    },
    /// The server process ended before initialize finished.
    #[error(
        "the MCP server exited before it answered ({status}){}",
        stderr_tail(stderr)
    )]
    Exited {
        /// How it ended, as the platform words it.
        status: String,
        /// Its last 20 stderr lines, masked, joined by newlines.
        stderr: String,
    },
    /// The session could not be opened.
    #[error("could not connect to the MCP server at {url}: {message}")]
    Connect {
        /// The shown URL.
        url: String,
        /// What went wrong, masked.
        message: String,
        /// The short line, masked, when the server could not be reached at all.
        reach: Option<ReachFailure>,
    },
    /// The server speaks the older HTTP+SSE transport.
    #[error("this server uses the older HTTP+SSE transport, which is not supported")]
    LegacySse {
        /// The shown URL.
        url: String,
    },
    /// The server answered 401 and wants OAuth.
    #[error("the server at {url} wants OAuth sign-in, which is not supported yet")]
    OAuthRequired {
        /// The shown URL.
        url: String,
    },
    /// The server did not answer in time.
    #[error("the MCP server did not answer within {ms} ms")]
    TimedOut {
        /// The timeout in milliseconds.
        ms: u64,
    },
    /// The server answered with a JSON-RPC error.
    #[error("the server answered with error {code}: {message}")]
    Server {
        /// The JSON-RPC error code.
        code: i32,
        /// The server's message, masked.
        message: String,
    },
    /// Tool arguments were not a JSON object.
    #[error("the tool arguments are not a JSON object: {message}")]
    InvalidArguments {
        /// Why they were refused.
        message: String,
    },
    /// The reply stream ended without the result.
    #[error(
        "the server's reply stream closed before the result arrived; a message over 16 MiB ends it this way"
    )]
    NoAnswer,
    /// A list kept returning a next-page cursor.
    #[error("the server kept paging past {max} pages")]
    TooManyPages {
        /// The page limit.
        max: usize,
    },
    /// The session has ended.
    #[error("the MCP session is closed")]
    Closed,
    /// The server's answer did not fit the protocol.
    #[error("unexpected answer from the MCP server: {message}")]
    Protocol {
        /// What did not fit.
        message: String,
    },
}

impl McpError {
    /// The short line for a connect that could not reach the server; `None` otherwise.
    pub fn reach_failure(&self) -> Option<&ReachFailure> {
        match self {
            McpError::Connect { reach, .. } => reach.as_ref(),
            _ => None,
        }
    }
}

/// The end of the early-exit message: the server's last stderr lines, or that it wrote none.
fn stderr_tail(stderr: &str) -> String {
    match stderr.is_empty() {
        true => " and wrote nothing to stderr".to_owned(),
        false => format!(": {stderr}"),
    }
}

/// `value` as compact JSON; a value serde cannot write (never for parsed JSON) gives `null`.
fn compact<T: serde::Serialize + ?Sized>(value: &T) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "null".to_owned())
}

/// A block kind this version does not map, keeping its `type` and its JSON.
fn other<T: serde::Serialize>(value: &T, fallback: &str) -> McpContent {
    let json = serde_json::to_value(value).unwrap_or_default();
    let kind = json
        .get("type")
        .and_then(serde_json::Value::as_str)
        .unwrap_or(fallback)
        .to_owned();
    McpContent::Other {
        kind,
        json: compact(&json),
    }
}

pub(crate) fn content_from(block: ContentBlock) -> McpContent {
    match block {
        ContentBlock::Text(t) => McpContent::Text { text: t.text },
        ContentBlock::Image(i) => McpContent::Image {
            mime_type: i.mime_type,
            data: i.data,
        },
        ContentBlock::Audio(a) => McpContent::Audio {
            mime_type: a.mime_type,
            data: a.data,
        },
        ContentBlock::Resource(embedded) => resource_contents_from(embedded.resource),
        ContentBlock::ResourceLink(link) => McpContent::ResourceLink {
            uri: link.uri,
            name: link.name,
        },
        unknown => other(&unknown, "unknown"),
    }
}

/// One resource's contents; a blob keeps its URI and type but no text.
pub(crate) fn resource_contents_from(contents: ResourceContents) -> McpContent {
    match contents {
        ResourceContents::TextResourceContents {
            uri,
            mime_type,
            text,
            ..
        } => McpContent::Resource {
            uri,
            mime_type,
            text: Some(text),
        },
        ResourceContents::BlobResourceContents { uri, mime_type, .. } => McpContent::Resource {
            uri,
            mime_type,
            text: None,
        },
        unknown => other(&unknown, "resource"),
    }
}

pub(crate) fn prompt_result_from(result: GetPromptResult) -> McpPromptResult {
    McpPromptResult {
        description: result.description,
        messages: result
            .messages
            .into_iter()
            .map(|m| McpPromptMessage {
                role: match m.role {
                    Role::User => McpRole::User,
                    Role::Assistant => McpRole::Assistant,
                },
                content: content_from(m.content),
            })
            .collect(),
    }
}

pub(crate) fn call_result_from(result: CallToolResult) -> McpCallResult {
    McpCallResult {
        is_error: result.is_error.unwrap_or(false),
        structured_json: result.structured_content.as_ref().map(compact),
        content: result.content.into_iter().map(content_from).collect(),
    }
}

pub(crate) fn tool_from(tool: Tool) -> McpTool {
    McpTool {
        name: tool.name.into_owned(),
        title: tool.title,
        description: tool.description.map(std::borrow::Cow::into_owned),
        input_schema_json: compact(&*tool.input_schema),
    }
}

pub(crate) fn resource_from(resource: Resource) -> McpResource {
    McpResource {
        uri: resource.uri,
        name: resource.name,
        description: resource.description,
        mime_type: resource.mime_type,
    }
}

pub(crate) fn prompt_from(prompt: Prompt) -> McpPrompt {
    McpPrompt {
        name: prompt.name,
        description: prompt.description,
        arguments: prompt
            .arguments
            .unwrap_or_default()
            .into_iter()
            .map(|a| McpPromptArgument {
                name: a.name,
                description: a.description,
                required: a.required.unwrap_or(false),
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rmcp::model::{CallToolResult, ContentBlock, Resource};
    use serde_json::json;

    #[test]
    fn content_blocks_map_to_their_kinds() {
        assert_eq!(
            content_from(ContentBlock::text("hi")),
            McpContent::Text {
                text: "hi".to_owned()
            }
        );
        assert_eq!(
            content_from(ContentBlock::image("aGk=", "image/png")),
            McpContent::Image {
                mime_type: "image/png".to_owned(),
                data: "aGk=".to_owned()
            }
        );
        assert_eq!(
            content_from(ContentBlock::embedded_text("file:///a.txt", "body")),
            McpContent::Resource {
                uri: "file:///a.txt".to_owned(),
                mime_type: Some("text/plain".to_owned()),
                text: Some("body".to_owned()),
            }
        );
        assert_eq!(
            content_from(ContentBlock::ResourceLink(Resource::new("file:///b", "b"))),
            McpContent::ResourceLink {
                uri: "file:///b".to_owned(),
                name: "b".to_owned()
            }
        );
    }

    #[test]
    fn a_call_result_keeps_its_error_flag_and_structured_json() {
        let mut ok = CallToolResult::success(vec![ContentBlock::text("5")]);
        ok.structured_content = Some(json!({"sum": 5}));
        let mapped = call_result_from(ok);
        assert!(!mapped.is_error);
        assert_eq!(mapped.structured_json.as_deref(), Some(r#"{"sum":5}"#));
        let failed = call_result_from(CallToolResult::error(vec![ContentBlock::text("no")]));
        assert!(failed.is_error);
        assert_eq!(failed.structured_json, None);
    }

    #[test]
    fn error_texts_name_the_unsupported_cases() {
        let url = "http://127.0.0.1:1/mcp".to_owned();
        assert_eq!(
            McpError::LegacySse { url: url.clone() }.to_string(),
            "this server uses the older HTTP+SSE transport, which is not supported"
        );
        assert_eq!(
            McpError::OAuthRequired { url }.to_string(),
            "the server at http://127.0.0.1:1/mcp wants OAuth sign-in, which is not supported yet"
        );
    }
}
