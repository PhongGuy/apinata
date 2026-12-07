//! How `apinata mcp-call` prints a session: lists and call results as text on stdout, the
//! connect line and failures on stderr, every line masked against the target's secrets.

use std::fmt::Write as _;

use apinata_core::{
    McpCallResult, McpContent, McpPrompt, McpResource, McpServerInfo, McpTool, NamedSecret,
    replace_secrets,
};

use crate::out;

/// Which step failed, for its `error:` line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Tools,
    Resources,
    Prompts,
    Call,
}

/// The one writer of a run once its target is known.
pub struct Printer {
    secrets: Vec<NamedSecret>,
}

impl Printer {
    /// Text output masked against `secrets`. JSON Lines are not printed yet, so `_json` is
    /// accepted and text is written either way.
    pub fn new(_json: bool, secrets: Vec<NamedSecret>) -> Printer {
        Printer { secrets }
    }

    /// The stderr `connected:` line.
    pub fn server(&mut self, info: &McpServerInfo) -> std::io::Result<()> {
        self.note(&format!(
            "connected: {} {} (protocol {})",
            info.name, info.version, info.protocol_version
        ));
        Ok(())
    }

    pub fn tools(&mut self, tools: &[McpTool]) -> std::io::Result<()> {
        let rows = tools
            .iter()
            .map(|t| row(&[Some(t.name.as_str()), t.description.as_deref()]));
        self.section("tools", rows)
    }

    pub fn resources(&mut self, resources: &[McpResource]) -> std::io::Result<()> {
        let rows = resources.iter().map(|r| {
            row(&[
                Some(r.uri.as_str()),
                Some(r.name.as_str()),
                r.mime_type.as_deref(),
            ])
        });
        self.section("resources", rows)
    }

    pub fn prompts(&mut self, prompts: &[McpPrompt]) -> std::io::Result<()> {
        let rows = prompts
            .iter()
            .map(|p| row(&[Some(p.name.as_str()), p.description.as_deref()]));
        self.section("prompts", rows)
    }

    /// A call's header, its blocks and its structured output; a tool error also says so on
    /// stderr.
    pub fn result(
        &mut self,
        title: Option<&str>,
        tool: &str,
        result: &McpCallResult,
    ) -> std::io::Result<()> {
        let mut text = match title {
            Some(title) => format!("# {title} (tool {tool})\n"),
            None => format!("# tool {tool}\n"),
        };
        for block in &result.content {
            match block {
                McpContent::Text { text: body } => push_line(&mut text, body),
                McpContent::Image { mime_type, data } => {
                    let _ = writeln!(
                        text,
                        "[image {mime_type}, {} base64 characters]",
                        data.len()
                    );
                }
                McpContent::Audio { mime_type, data } => {
                    let _ = writeln!(
                        text,
                        "[audio {mime_type}, {} base64 characters]",
                        data.len()
                    );
                }
                McpContent::Resource {
                    uri, text: body, ..
                } => {
                    let _ = writeln!(text, "[resource {uri}]");
                    if let Some(body) = body {
                        push_line(&mut text, body);
                    }
                }
                McpContent::ResourceLink { uri, name } => {
                    let _ = writeln!(text, "[link {uri} {name}]");
                }
                McpContent::Other { kind, json } => {
                    let _ = writeln!(text, "[{kind}] {json}");
                }
                // A block kind added to core later still prints something rather than nothing.
                _ => text.push_str("[unknown block]\n"),
            }
        }
        if let Some(json) = &result.structured_json {
            let _ = writeln!(text, "structured: {json}");
        }
        self.stdout(&text)?;
        if result.is_error {
            let name = title.unwrap_or(tool);
            self.note(&format!("error: {name} returned a tool error"));
        }
        Ok(())
    }

    /// The stderr `error:` line for a failed list or call.
    pub fn step_error(
        &mut self,
        step: Step,
        title: Option<&str>,
        tool: Option<&str>,
        message: &str,
    ) -> std::io::Result<()> {
        let what = match step {
            Step::Tools => "listing tools".to_owned(),
            Step::Resources => "listing resources".to_owned(),
            Step::Prompts => "listing prompts".to_owned(),
            Step::Call => title.or(tool).unwrap_or("call").to_owned(),
        };
        self.note(&format!("error: {what}: {message}"));
        Ok(())
    }

    /// One masked line on stderr, in either output mode.
    pub fn note(&self, line: &str) {
        eprintln!("{}", replace_secrets(line, &self.secrets));
    }

    fn section(&mut self, name: &str, rows: impl Iterator<Item = String>) -> std::io::Result<()> {
        let mut text = format!("{name}:\n");
        let before = text.len();
        for line in rows {
            let _ = writeln!(text, "  {line}");
        }
        if text.len() == before {
            text.push_str("  (none)\n");
        }
        self.stdout(&text)
    }

    fn stdout(&self, text: &str) -> std::io::Result<()> {
        out::try_write(format_args!("{}", replace_secrets(text, &self.secrets)))
    }
}

/// The present fields of a list row, two spaces apart.
fn row(fields: &[Option<&str>]) -> String {
    let present: Vec<&str> = fields.iter().flatten().copied().collect();
    present.join("  ")
}

/// `body` as written, ending in exactly one newline of its own.
fn push_line(text: &mut String, body: &str) {
    text.push_str(body);
    if !body.ends_with('\n') {
        text.push('\n');
    }
}
