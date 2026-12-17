//! How `apinata mcp-call` prints a session: lists and call results as text on stdout, the
//! connect line and failures on stderr, or with `--json` one object per step on stdout. Every
//! line is masked against the run's secrets.

use std::fmt::Write as _;
use std::sync::{Mutex, PoisonError};

use apinata_core::{
    McpCallResult, McpContent, McpPrompt, McpResource, McpServerInfo, McpTool, NamedSecret,
    ResultsReport, derived_secrets, replace_secrets,
};

use serde::Serialize;
use serde_json::Value;

use crate::out;

/// Which step failed, for its `error:` line or object.
#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    Tools,
    Resources,
    Prompts,
    Call,
}

/// The one writer of a run. It learns the run's secrets as they become known, so it is shared
/// with the session's callbacks.
pub struct Printer {
    json: bool,
    secrets: Mutex<Masked>,
}

/// Every value hidden so far, and the secrets built from them.
#[derive(Default)]
struct Masked {
    values: Vec<String>,
    secrets: Vec<NamedSecret>,
}

impl Printer {
    /// Text output, or JSON Lines when `json` is set; nothing is masked until `hide` is called.
    pub fn new(json: bool) -> Printer {
        Printer {
            json,
            secrets: Mutex::default(),
        }
    }

    /// Also mask `values` from now on; values under four characters are ignored.
    pub fn hide(&self, values: &[String]) {
        let mut masked = self.secrets.lock().unwrap_or_else(PoisonError::into_inner);
        let before = masked.values.len();
        for value in values {
            if !masked.values.contains(value) {
                masked.values.push(value.clone());
            }
        }
        // Rebuilt over every value seen, so the longest still masks first.
        if masked.values.len() != before {
            masked.secrets = derived_secrets(&masked.values);
        }
    }

    fn masked(&self, text: &str) -> String {
        let masked = self.secrets.lock().unwrap_or_else(PoisonError::into_inner);
        replace_secrets(text, &masked.secrets)
    }

    /// The stderr `connected:` line, or the `server` object.
    pub fn server(&self, info: &McpServerInfo) -> std::io::Result<()> {
        if self.json {
            return self.object(&Line::Server {
                name: &info.name,
                version: &info.version,
                title: info.title.as_deref(),
                protocol_version: &info.protocol_version,
                instructions: info.instructions.as_deref(),
            });
        }
        self.note(&format!(
            "connected: {} {} (protocol {})",
            info.name, info.version, info.protocol_version
        ));
        Ok(())
    }

    pub fn tools(&self, tools: &[McpTool]) -> std::io::Result<()> {
        if self.json {
            let tools = tools.iter().map(|t| ToolDto {
                name: &t.name,
                title: t.title.as_deref(),
                description: t.description.as_deref(),
                input_schema: parsed(&t.input_schema_json),
            });
            return self.object(&Line::Tools {
                tools: tools.collect(),
            });
        }
        let rows = tools
            .iter()
            .map(|t| row(&[Some(t.name.as_str()), t.description.as_deref()]));
        self.section("tools", rows)
    }

    pub fn resources(&self, resources: &[McpResource]) -> std::io::Result<()> {
        if self.json {
            let resources = resources.iter().map(|r| ResourceDto {
                uri: &r.uri,
                name: &r.name,
                description: r.description.as_deref(),
                mime_type: r.mime_type.as_deref(),
            });
            return self.object(&Line::Resources {
                resources: resources.collect(),
            });
        }
        let rows = resources.iter().map(|r| {
            row(&[
                Some(r.uri.as_str()),
                Some(r.name.as_str()),
                r.mime_type.as_deref(),
            ])
        });
        self.section("resources", rows)
    }

    pub fn prompts(&self, prompts: &[McpPrompt]) -> std::io::Result<()> {
        if self.json {
            let prompts = prompts.iter().map(|p| PromptDto {
                name: &p.name,
                description: p.description.as_deref(),
                arguments: (p.arguments.iter())
                    .map(|a| PromptArgumentDto {
                        name: &a.name,
                        description: a.description.as_deref(),
                        required: a.required,
                    })
                    .collect(),
            });
            return self.object(&Line::Prompts {
                prompts: prompts.collect(),
            });
        }
        let rows = prompts
            .iter()
            .map(|p| row(&[Some(p.name.as_str()), p.description.as_deref()]));
        self.section("prompts", rows)
    }

    /// A call's header, its blocks and its structured output; a tool error also says so on
    /// stderr. In JSON a tool error is only its `result` object's `is_error`.
    pub fn result(
        &self,
        title: Option<&str>,
        tool: &str,
        result: &McpCallResult,
    ) -> std::io::Result<()> {
        if self.json {
            return self.object(&Line::Result {
                title,
                tool,
                is_error: result.is_error,
                content: result.content.iter().map(content).collect(),
                structured: result.structured_json.as_deref().map(parsed),
            });
        }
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

    /// The judged rows as `ResultsReport::to_text`, masked, on stdout; text mode only.
    pub fn report(&self, report: &ResultsReport) -> std::io::Result<()> {
        if self.json {
            return Ok(());
        }
        self.stdout(&report.to_text())
    }

    /// The `checks` object for one judged row, its report embedded as one line; JSON mode only.
    /// `tool` is `None` for the session row of a bare list.
    pub fn checks(
        &self,
        title: Option<&str>,
        tool: Option<&str>,
        report: &ResultsReport,
    ) -> std::io::Result<()> {
        if !self.json {
            return Ok(());
        }
        // The report renders pretty-printed, so it is parsed back to keep one object per line.
        let report = serde_json::from_str(&report.to_json()).map_err(std::io::Error::other)?;
        self.object(&Line::Checks {
            title,
            tool,
            report,
        })
    }

    /// The stderr `error:` line, or the `error` object, for a failed list or call.
    pub fn step_error(
        &self,
        step: Step,
        title: Option<&str>,
        tool: Option<&str>,
        message: &str,
    ) -> std::io::Result<()> {
        if self.json {
            return self.object(&Line::Error {
                step,
                title,
                tool,
                message,
            });
        }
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
        eprintln!("{}", self.masked(line));
    }

    fn section(&self, name: &str, rows: impl Iterator<Item = String>) -> std::io::Result<()> {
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

    /// One object as a line; masking the serialized text keeps it valid JSON, since a secret's
    /// JSON-escaped form is replaced whole.
    fn object(&self, line: &Line) -> std::io::Result<()> {
        let text = serde_json::to_string(line).map_err(std::io::Error::other)?;
        self.stdout(&format!("{text}\n"))
    }

    fn stdout(&self, text: &str) -> std::io::Result<()> {
        out::try_write(format_args!("{}", self.masked(text)))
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

/// One JSON Lines object, tagged by `type`; absent options serialize as `null`.
#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Line<'a> {
    Server {
        name: &'a str,
        version: &'a str,
        title: Option<&'a str>,
        protocol_version: &'a str,
        instructions: Option<&'a str>,
    },
    Tools {
        tools: Vec<ToolDto<'a>>,
    },
    Resources {
        resources: Vec<ResourceDto<'a>>,
    },
    Prompts {
        prompts: Vec<PromptDto<'a>>,
    },
    Result {
        title: Option<&'a str>,
        tool: &'a str,
        is_error: bool,
        content: Vec<ContentDto<'a>>,
        structured: Option<Value>,
    },
    Checks {
        title: Option<&'a str>,
        tool: Option<&'a str>,
        report: Value,
    },
    Error {
        step: Step,
        title: Option<&'a str>,
        tool: Option<&'a str>,
        message: &'a str,
    },
}

#[derive(Serialize)]
struct ToolDto<'a> {
    name: &'a str,
    title: Option<&'a str>,
    description: Option<&'a str>,
    input_schema: Value,
}

#[derive(Serialize)]
struct ResourceDto<'a> {
    uri: &'a str,
    name: &'a str,
    description: Option<&'a str>,
    mime_type: Option<&'a str>,
}

#[derive(Serialize)]
struct PromptDto<'a> {
    name: &'a str,
    description: Option<&'a str>,
    arguments: Vec<PromptArgumentDto<'a>>,
}

#[derive(Serialize)]
struct PromptArgumentDto<'a> {
    name: &'a str,
    description: Option<&'a str>,
    required: bool,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ContentDto<'a> {
    Text {
        text: &'a str,
    },
    Image {
        mime_type: &'a str,
        data: &'a str,
    },
    Audio {
        mime_type: &'a str,
        data: &'a str,
    },
    Resource {
        uri: &'a str,
        mime_type: Option<&'a str>,
        text: Option<&'a str>,
    },
    ResourceLink {
        uri: &'a str,
        name: &'a str,
    },
    Other {
        kind: &'a str,
        json: Value,
    },
}

fn content(block: &McpContent) -> ContentDto<'_> {
    match block {
        McpContent::Text { text } => ContentDto::Text { text },
        McpContent::Image { mime_type, data } => ContentDto::Image { mime_type, data },
        McpContent::Audio { mime_type, data } => ContentDto::Audio { mime_type, data },
        McpContent::Resource {
            uri,
            mime_type,
            text,
        } => ContentDto::Resource {
            uri,
            mime_type: mime_type.as_deref(),
            text: text.as_deref(),
        },
        McpContent::ResourceLink { uri, name } => ContentDto::ResourceLink { uri, name },
        McpContent::Other { kind, json } => ContentDto::Other {
            kind,
            json: parsed(json),
        },
        // A block kind added to core later still prints something rather than nothing.
        _ => ContentDto::Other {
            kind: "unknown",
            json: Value::Null,
        },
    }
}

/// `text` as parsed JSON, or as a string when it does not parse.
fn parsed(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_owned()))
}
