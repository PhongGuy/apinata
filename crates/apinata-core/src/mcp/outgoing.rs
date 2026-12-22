//! Resolving a saved or typed MCP tool call to checked JSON arguments, and a prompt's typed
//! arguments to expanded text.

use std::fmt;

use crate::context::VarContext;
use crate::error::ResolveError;
use crate::hidden_at::json_hidden_at;
use crate::hidden_place::{HiddenClass, HiddenPlace};
use crate::js;
use crate::request::{RequestFile, RequestKind};
use crate::resolve::{Warning, expand_text_checked, mask_hidden};

// Debug shows sizes only, since the arguments may hold expanded secrets.
impl fmt::Debug for McpOutgoing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("McpOutgoing")
            .field("tool", &self.tool)
            .field("args_bytes", &self.args_json.len())
            .field("hidden", &self.hidden.len())
            .field("warnings", &self.warnings)
            .finish()
    }
}

/// A tool call ready to send: the tool and its expanded, checked arguments.
#[derive(Clone)]
#[non_exhaustive]
pub struct McpOutgoing {
    tool: String,
    args_json: String,
    hidden: Vec<String>,
    warnings: Vec<Warning>,
}

impl McpOutgoing {
    /// The tool to call.
    pub fn tool(&self) -> &str {
        &self.tool
    }

    /// The expanded arguments, checked to be a JSON object; `{}` for blank text.
    pub fn args_json(&self) -> &str {
        &self.args_json
    }

    /// The sensitive values expanded into the arguments, for the session log and any printed
    /// output to mask.
    pub fn hidden(&self) -> &[String] {
        &self.hidden
    }

    /// The hidden direction controls the arguments carry, with no secret named.
    pub fn warnings(&self) -> &[Warning] {
        &self.warnings
    }
}

/// The saved call at `index` (into [`RequestFile::mcp_calls`]), expanded and checked.
///
/// Fails with [`ResolveError::NotMcp`] for any other kind, [`ResolveError::NoMessage`] past
/// the last call, [`ResolveError::UndefinedVariable`] for an unknown variable,
/// [`ResolveError::McpArgsJson`] when the expanded text is not JSON and
/// [`ResolveError::McpArgsNotObject`] when it is JSON but not an object.
pub fn mcp_call(
    file: &RequestFile,
    vars: &VarContext,
    index: usize,
) -> Result<McpOutgoing, ResolveError> {
    if file.kind() != RequestKind::Mcp {
        return Err(ResolveError::NotMcp { kind: file.kind() });
    }
    let call = file
        .mcp_calls()
        .into_iter()
        .nth(index)
        .ok_or(ResolveError::NoMessage { index })?;
    outgoing(file, vars, index, call.title, call.tool, &call.arguments)
}

/// Typed arguments for `tool`, resolved as a saved call is; errors use index 0 and the tool
/// name as the title.
pub fn mcp_call_text(
    file: &RequestFile,
    vars: &VarContext,
    tool: &str,
    text: &str,
) -> Result<McpOutgoing, ResolveError> {
    if file.kind() != RequestKind::Mcp {
        return Err(ResolveError::NotMcp { kind: file.kind() });
    }
    outgoing(file, vars, 0, tool.to_owned(), tool.to_owned(), text)
}

/// Expands `raw` and checks the result is a JSON object, blank text becoming `{}`.
fn outgoing(
    file: &RequestFile,
    vars: &VarContext,
    index: usize,
    title: String,
    tool: String,
    raw: &str,
) -> Result<McpOutgoing, ResolveError> {
    // Arguments are free JSON text, so only a direction control is worth a warning.
    let (text, hidden, warnings) = expand_text_checked(
        file,
        vars,
        raw,
        HiddenPlace::ToolArguments,
        HiddenClass::Direction,
    )?;
    // The check runs on the expanded text and its error carries only the title, so a secret
    // that breaks the JSON never reaches the message.
    let args_json = if js::js_trim(&text).is_empty() {
        "{}".to_owned()
    } else if let Err(e) = serde_json::from_str::<serde::de::IgnoredAny>(&text) {
        return Err(ResolveError::McpArgsJson {
            index,
            title,
            hidden: json_hidden_at(&text, &e, &hidden),
        });
    } else if !text.trim_start().starts_with('{') {
        return Err(ResolveError::McpArgsNotObject { index, title });
    } else {
        text
    };
    Ok(McpOutgoing {
        tool,
        args_json,
        hidden,
        warnings,
    })
}

/// A prompt request ready to send: its name and expanded arguments.
#[derive(Clone)]
#[non_exhaustive]
pub struct McpPromptCall {
    name: String,
    args: Vec<(String, String)>,
    hidden: Vec<String>,
    warnings: Vec<Warning>,
}

// Debug shows sizes only, since the argument values may hold expanded secrets.
impl fmt::Debug for McpPromptCall {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("McpPromptCall")
            .field("name", &self.name)
            .field("args", &self.args.len())
            .field("hidden", &self.hidden.len())
            .field("warnings", &self.warnings)
            .finish()
    }
}

impl McpPromptCall {
    /// The prompt to get.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The arguments as name and expanded value, in the order given.
    pub fn args(&self) -> &[(String, String)] {
        &self.args
    }

    /// The sensitive values expanded into the arguments, for the session log to mask.
    pub fn hidden(&self) -> &[String] {
        &self.hidden
    }

    /// The hidden direction controls the argument values carry, with no secret named.
    pub fn warnings(&self) -> &[Warning] {
        &self.warnings
    }
}

/// Expands each argument value of prompt `name`.
///
/// Fails with [`ResolveError::NotMcp`] for another kind and [`ResolveError::UndefinedVariable`]
/// for an unknown variable.
pub fn mcp_prompt(
    file: &RequestFile,
    vars: &VarContext,
    name: &str,
    args: &[(String, String)],
) -> Result<McpPromptCall, ResolveError> {
    if file.kind() != RequestKind::Mcp {
        return Err(ResolveError::NotMcp { kind: file.kind() });
    }
    let mut hidden = Vec::new();
    let mut warnings = Vec::new();
    let mut expanded = Vec::with_capacity(args.len());
    for (key, raw) in args {
        // Values are free text, so only a direction control is worth a warning.
        let (value, found, warned) = expand_text_checked(
            file,
            vars,
            raw,
            HiddenPlace::PromptArguments,
            HiddenClass::Direction,
        )?;
        hidden.extend(found);
        warnings.extend(warned);
        expanded.push((key.clone(), value));
    }
    // Masking against every argument's secrets also lists a finding shared by two once.
    mask_hidden(&mut warnings, &hidden);
    Ok(McpPromptCall {
        name: name.to_owned(),
        args: expanded,
        hidden,
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Collection, ContextOptions};

    #[test]
    fn a_sensitive_value_in_the_arguments_is_kept_for_masking() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let root = "opencollection: \"1.0.0\"\ninfo:\n  name: t\n";
        let item = "info:\n  name: m\n  type: mcp\nmcp:\n  transport: http\n  url: http://127.0.0.1:1/mcp\n  calls:\n    - title: one\n      tool: hello\n      arguments: '{\"k\": \"{{pw}}\"}'\n";
        std::fs::write(dir.path().join("opencollection.yml"), root).expect("write");
        std::fs::write(dir.path().join("m.yml"), item).expect("write");
        let c = Collection::open(dir.path()).expect("opens");
        let options = ContextOptions::new().sensitive_env_var("pw", "s3cr3t-value");
        let vars = VarContext::new(&c, options).expect("context");
        let file = RequestFile::load(dir.path().join("m.yml")).expect("loads");
        let call = mcp_call(&file, &vars, 0).expect("resolves");
        assert_eq!(call.hidden(), ["s3cr3t-value"]);
    }
}
