//! A tool result, a read resource or a got prompt as labelled text blocks, with any echoed
//! secret masked.

use apinata_core::json_text::reindent_json;
use apinata_core::{
    McpCallResult, McpContent, McpPromptResult, McpRole, NamedSecret, replace_secrets,
};

use crate::body_text::format_size;

/// One block of a tool result as the result pane shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResultBlock {
    /// What the block is: its kind, MIME type or URI.
    pub label: String,
    /// The block's text.
    pub body: String,
}

/// The result's content blocks in order, then its structured content, each masked by `secrets`.
pub fn result_blocks(result: &McpCallResult, secrets: &[NamedSecret]) -> Vec<ResultBlock> {
    let mut blocks = content_blocks(&result.content, secrets);
    if let Some(json) = &result.structured_json {
        let body = reindent_json(json).unwrap_or_else(|| json.clone());
        blocks.push(masked("Structured content".to_owned(), body, secrets));
    }
    blocks
}

/// Each content block in order, masked by `secrets`.
pub fn content_blocks(content: &[McpContent], secrets: &[NamedSecret]) -> Vec<ResultBlock> {
    content
        .iter()
        .map(|c| {
            let (label, body) = block(c);
            masked(label, body, secrets)
        })
        .collect()
}

/// The prompt's description, if any, then each message labelled by its role and kind, all
/// masked by `secrets`.
pub fn prompt_blocks(result: &McpPromptResult, secrets: &[NamedSecret]) -> Vec<ResultBlock> {
    let description =
        (result.description.clone()).map(|d| masked("Description".to_owned(), d, secrets));
    let messages = result.messages.iter().map(|m| {
        let role = match m.role {
            McpRole::User => "User",
            McpRole::Assistant => "Assistant",
            _ => "Message",
        };
        let (label, body) = block(&m.content);
        masked(format!("{role} · {label}"), body, secrets)
    });
    description.into_iter().chain(messages).collect()
}

fn masked(label: String, body: String, secrets: &[NamedSecret]) -> ResultBlock {
    ResultBlock {
        label: replace_secrets(&label, secrets),
        body: replace_secrets(&body, secrets),
    }
}

fn block(content: &McpContent) -> (String, String) {
    match content {
        McpContent::Text { text } => match json_container(text) {
            Some(pretty) => ("JSON".to_owned(), pretty),
            None => ("Text".to_owned(), text.clone()),
        },
        McpContent::Image { mime_type, data } => (format!("Image ({mime_type})"), base64(data)),
        McpContent::Audio { mime_type, data } => (format!("Audio ({mime_type})"), base64(data)),
        McpContent::Resource { uri, text, .. } => (
            format!("Resource {uri}"),
            text.clone().unwrap_or_else(|| "binary".to_owned()),
        ),
        McpContent::ResourceLink { uri, name } => {
            ("Resource link".to_owned(), format!("{name} {uri}"))
        }
        McpContent::Other { kind, json } => (kind.clone(), json.clone()),
        // A kind newer than this match still shows whole, as the server sent it.
        unknown => ("Content".to_owned(), unknown.json()),
    }
}

/// Re-indented text when it is a JSON object or array; a bare scalar stays plain text.
fn json_container(text: &str) -> Option<String> {
    let first = text.trim_start().chars().next()?;
    if first != '{' && first != '[' {
        return None;
    }
    reindent_json(text)
}

fn base64(data: &str) -> String {
    format!("{} of base64 data", format_size(data.len() as u64))
}
