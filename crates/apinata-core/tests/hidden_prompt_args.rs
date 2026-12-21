//! The arguments of an MCP prompt get report the direction controls they carry once variables
//! are filled in, and never the joiners free text holds, nor a secret.

use crate::common::ROOT;
use crate::common::mcp::{McpItem, mcp_item};

use apinata_core::{ContextOptions, McpPromptCall, mcp_prompt};

const PIN: &str = "PIN-77c2-SECRET";

const IN_ARGS: &str = "hidden character U+202E in the prompt arguments, from variable \"note\"";

fn item(options: ContextOptions) -> McpItem {
    let under = "  url: \"http://127.0.0.1:1/mcp\"\n";
    mcp_item(ROOT, "http", under, "", options)
}

fn get(item: &McpItem, args: &[(&str, &str)]) -> McpPromptCall {
    let args: Vec<(String, String)> = (args.iter())
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    mcp_prompt(&item.file, &item.ctx, "summarise", &args).expect("resolves")
}

fn lines(call: &McpPromptCall) -> Vec<String> {
    call.warnings().iter().map(ToString::to_string).collect()
}

#[test]
fn a_direction_override_from_a_variable_warns() {
    let item = item(ContextOptions::new().env_var("note", "x\u{202e}"));
    let call = get(&item, &[("topic", "a {{note}}")]);
    assert_eq!(lines(&call), [IN_ARGS]);
}

#[test]
fn a_zero_width_space_does_not_warn() {
    let item = item(ContextOptions::new().env_var("note", "x\u{200b}"));
    let call = get(&item, &[("topic", "{{note}}"), ("style", "a\u{200d}b")]);
    assert!(call.warnings().is_empty(), "{:?}", lines(&call));
}

#[test]
fn the_same_finding_in_two_arguments_is_listed_once() {
    let item = item(ContextOptions::new().env_var("note", "\u{202e}"));
    let call = get(&item, &[("topic", "{{note}}"), ("style", "{{note}}")]);
    assert_eq!(lines(&call), [IN_ARGS]);
}

#[test]
fn a_secret_never_shows_in_a_warning_or_debug_output() {
    let named = format!("v{PIN}");
    let options = ContextOptions::new()
        .sensitive_env_var("pin", PIN)
        .env_var(named.clone(), "\u{202e}");
    let item = item(options);
    let call = get(
        &item,
        &[("topic", "{{pin}}"), ("style", &format!("{{{{{named}}}}}"))],
    );
    assert_eq!(
        lines(&call),
        ["hidden character U+202E in the prompt arguments"]
    );
    assert!(!format!("{call:?}").contains(PIN));
}
