//! `mcp_call`'s pure parts: its arguments, which call they pick and the capped answer.

use std::collections::BTreeMap;

use apinata_core::{McpCallResult, McpContent, McpWhich};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::redact::Redactor;
use crate::run::RunItem;
use crate::send::{DEFAULT_BODY_BYTES, MAX_BODY_BYTES};

/// `mcp_call`'s arguments.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct McpCallArgs {
    /// The MCP item's path, such as `tools/server.yml`.
    pub path: String,
    /// The environment to resolve against; the server's default when absent.
    pub environment: Option<String>,
    /// Runtime variable overrides, applied over the environment.
    #[serde(default)]
    pub vars: BTreeMap<String, String>,
    /// The saved call to send: its title, or its index from 0. Give this or `tool`.
    #[schemars(with = "Option<CallRef>")]
    pub call: Option<Value>,
    /// A tool to call by name instead of a saved call. Give this or `call`.
    pub tool: Option<String>,
    /// The arguments for `tool`, as a JSON object that may hold `{{variables}}`; `{}` when
    /// absent, 1 MiB at most.
    pub arguments: Option<serde_json::Map<String, Value>>,
    /// Call without running scripts.
    #[serde(default)]
    pub skip_scripts: bool,
    /// Cap the item's timeout at this many seconds, 1 to 86400. The lower of the item's own
    /// timeout and this value applies; an item with none gets the cap.
    #[schemars(range(min = 1, max = 86400))]
    pub timeout_secs: Option<u64>,
    /// The most answer bytes to return; 32 KiB when absent, 1 MiB at most.
    pub max_answer_bytes: Option<u64>,
}

/// A saved call, named by its index from 0 or by its title.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(untagged)]
pub(crate) enum CallRef {
    /// The saved call's index, from 0.
    Index(usize),
    /// The saved call's title.
    Title(String),
}

/// What the arguments ask for, judged before the file is read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Wanted {
    /// A saved call.
    Call(CallRef),
    /// A tool by name, with its arguments as compact JSON text.
    Tool { tool: String, args_text: String },
}

/// The tool's answer, masked and cut to the budget.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub(crate) struct McpAnswerDoc {
    /// Whether the tool reported a failure.
    pub is_error: bool,
    /// The answer's content blocks as MCP content JSON, in order, as many as fit.
    pub content: Vec<Value>,
    /// The structured result; absent when the tool gave none or it did not fit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structured: Option<Value>,
    /// The whole answer's size in bytes, before any cut.
    pub total_bytes: u64,
    /// Whether some of the answer was cut or left out.
    pub truncated: bool,
}

/// `mcp_call`'s result.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub(crate) struct McpCallDoc {
    /// The call's result row, as `run_folder` reports it.
    pub item: RunItem,
    /// The tool that was called.
    pub tool: String,
    /// The tool's answer; absent when no call returned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<McpAnswerDoc>,
}

/// What `args` ask for: a saved call or a named tool with its argument text. Any misuse is an
/// error saying nothing was sent.
pub(crate) fn wanted(args: &McpCallArgs) -> Result<Wanted, String> {
    match (&args.call, &args.tool) {
        (Some(_), Some(_)) => Err("give `call` or `tool`, not both; nothing was sent".into()),
        (None, None) => {
            Err("give `call` (a saved call's title or index) or `tool`; nothing was sent".into())
        }
        (Some(_), None) if args.arguments.is_some() => {
            Err("`arguments` go with `tool`; a saved call sends its own; nothing was sent".into())
        }
        (Some(call), None) => call_ref(call).map(Wanted::Call),
        (None, Some(tool)) => {
            if tool.trim().is_empty() {
                return Err("`tool` is blank; nothing was sent".into());
            }
            let args_text = match &args.arguments {
                Some(map) => serde_json::to_string(map).map_err(|e| e.to_string())?,
                None => "{}".to_owned(),
            };
            if args_text.len() as u64 > MAX_BODY_BYTES {
                return Err("`arguments` is over the 1 MiB limit; nothing was sent".into());
            }
            Ok(Wanted::Tool {
                tool: tool.clone(),
                args_text,
            })
        }
    }
}

/// `call` read as a whole number from 0 or a title; anything else names `call` in the error.
fn call_ref(call: &Value) -> Result<CallRef, String> {
    let index = call.as_u64().and_then(|i| usize::try_from(i).ok());
    match (index, call) {
        (Some(i), _) => Ok(CallRef::Index(i)),
        (None, Value::String(title)) => Ok(CallRef::Title(title.clone())),
        _ => Err("`call` is a saved call's title or its index from 0; nothing was sent".into()),
    }
}

/// The call `wanted` names among an item's saved calls, whose titles are `titles`. A title
/// picks the first call with that non-blank title, as the CLI's `--call` does.
pub(crate) fn chosen(wanted: Wanted, titles: &[String]) -> Result<McpWhich, String> {
    match wanted {
        Wanted::Tool { tool, args_text } => Ok(McpWhich::Typed { tool, args_text }),
        Wanted::Call(CallRef::Index(i)) if i < titles.len() => Ok(McpWhich::Saved(i)),
        Wanted::Call(CallRef::Index(i)) => Err(format!(
            "there is no saved call {i}; this request has {}; nothing was sent",
            titles.len()
        )),
        Wanted::Call(CallRef::Title(title)) => titles
            .iter()
            .position(|t| !t.is_empty() && *t == title)
            .map(McpWhich::Saved)
            .ok_or_else(|| {
                let known: Vec<String> = (titles.iter())
                    .filter(|t| !t.is_empty())
                    .map(|t| format!("{t:?}"))
                    .collect();
                let known = if known.is_empty() {
                    "this request has no titled calls".to_owned()
                } else {
                    format!("the titles are: {}", known.join(", "))
                };
                format!("no saved call is titled {title:?}; {known}; nothing was sent")
            }),
    }
}

/// The answer bytes to return: `max`, 32 KiB when absent, 1 MiB at most.
pub(crate) fn answer_budget(max: Option<u64>) -> usize {
    usize::try_from(max.unwrap_or(DEFAULT_BODY_BYTES).min(MAX_BODY_BYTES)).unwrap_or(usize::MAX)
}

/// `answer` masked by `seen` and cut to the budget `max` names. Parts are kept in order while
/// they fit, measured after masking; the first that does not is cut if it is text and left out
/// otherwise, and every part after it is left out.
pub(crate) fn answer_doc(
    answer: &McpCallResult,
    max: Option<u64>,
    seen: &Redactor,
) -> McpAnswerDoc {
    let mut left = answer_budget(max);
    let (mut content, mut total, mut truncated) = (Vec::new(), 0u64, false);
    for block in &answer.content {
        let json = block.json();
        let (raw, size) = match block {
            McpContent::Text { text } => (text.len(), seen.scrub(text).len()),
            _ => (json.len(), masked_json(&json, seen).to_string().len()),
        };
        total += raw as u64;
        if truncated {
            continue;
        }
        if size <= left {
            left -= size;
            content.push(masked_json(&json, seen));
            continue;
        }
        truncated = true;
        if let McpContent::Text { text } = block {
            let cut = scrub_within(seen, text, left);
            content.push(serde_json::json!({"type": "text", "text": cut}));
        }
    }
    let mut structured = None;
    if let Some(text) = &answer.structured_json {
        total += text.len() as u64;
        let masked = masked_json(text, seen);
        if !truncated && masked.to_string().len() <= left {
            structured = Some(masked);
        } else {
            truncated = true;
        }
    }
    McpAnswerDoc {
        is_error: answer.is_error,
        content,
        structured,
        total_bytes: total,
        truncated,
    }
}

/// `text` scrubbed and cut to at most `left` bytes. A cut can end in a `<secret>` marker that
/// overruns its limit, so the limit shrinks by the overrun until the result fits.
fn scrub_within(seen: &Redactor, text: &str, left: usize) -> String {
    let mut limit = left;
    loop {
        let (cut, _) = seen.scrub_cut(text, limit, false);
        if cut.len() <= left {
            return cut;
        }
        if limit == 0 {
            return String::new();
        }
        limit = limit.saturating_sub(cut.len() - left);
    }
}

/// `json` parsed and masked; text that does not parse is kept whole as a JSON string.
fn masked_json(json: &str, seen: &Redactor) -> Value {
    let mut value = serde_json::from_str(json).unwrap_or_else(|_| Value::from(json));
    seen.scrub_json(&mut value);
    value
}

#[cfg(test)]
mod tests {
    use super::*;
    use apinata_core::{McpCallResult, McpContent, McpWhich};
    use serde_json::json;

    fn args(value: Value) -> McpCallArgs {
        serde_json::from_value(value).expect("valid arguments")
    }

    fn names(titles: &[&str]) -> Vec<String> {
        titles.iter().map(|t| (*t).to_owned()).collect()
    }

    fn text(t: &str) -> McpContent {
        McpContent::Text { text: t.to_owned() }
    }

    #[test]
    fn a_call_and_a_tool_are_one_or_the_other() {
        let cases = [
            (
                json!({"path": "m.yml", "call": 0, "tool": "add"}),
                "give `call` or `tool`, not both; nothing was sent",
            ),
            (
                json!({"path": "m.yml"}),
                "give `call` (a saved call's title or index) or `tool`; nothing was sent",
            ),
            (
                json!({"path": "m.yml", "call": "sum", "arguments": {}}),
                "`arguments` go with `tool`; a saved call sends its own; nothing was sent",
            ),
            (
                json!({"path": "m.yml", "tool": "  "}),
                "`tool` is blank; nothing was sent",
            ),
        ];
        for (given, text) in cases {
            assert_eq!(wanted(&args(given)).err().as_deref(), Some(text));
        }
    }

    #[test]
    fn a_call_that_is_neither_an_index_nor_a_title_is_named_in_the_error() {
        let text = "`call` is a saved call's title or its index from 0; nothing was sent";
        for call in [json!(-1), json!(1.5), json!(true), json!([0])] {
            let given = args(json!({"path": "m.yml", "call": call}));
            assert_eq!(wanted(&given).err().as_deref(), Some(text), "{call}");
        }
        let given = args(json!({"path": "m.yml", "call": 2}));
        assert_eq!(wanted(&given), Ok(Wanted::Call(CallRef::Index(2))));
        let given = args(json!({"path": "m.yml", "call": "sum"}));
        assert_eq!(
            wanted(&given),
            Ok(Wanted::Call(CallRef::Title("sum".into())))
        );
    }

    #[test]
    fn a_tools_arguments_become_compact_text_and_default_to_an_empty_object() {
        let w = wanted(&args(
            json!({"path": "m.yml", "tool": "add", "arguments": {"a": 2}}),
        ));
        assert_eq!(
            w,
            Ok(Wanted::Tool {
                tool: "add".into(),
                args_text: r#"{"a":2}"#.into()
            })
        );
        let w = wanted(&args(json!({"path": "m.yml", "tool": "add"})));
        assert_eq!(
            w,
            Ok(Wanted::Tool {
                tool: "add".into(),
                args_text: "{}".into()
            })
        );
    }

    #[test]
    fn arguments_over_one_mib_are_refused() {
        let big = "x".repeat(MAX_BODY_BYTES as usize);
        let w = wanted(&args(
            json!({"path": "m.yml", "tool": "add", "arguments": {"t": big}}),
        ));
        assert_eq!(
            w.err().as_deref(),
            Some("`arguments` is over the 1 MiB limit; nothing was sent")
        );
    }

    #[test]
    fn a_saved_call_is_chosen_by_index_or_first_matching_title() {
        let titles = names(&["", "sum", "sum"]);
        assert_eq!(
            chosen(Wanted::Call(CallRef::Index(2)), &titles),
            Ok(McpWhich::Saved(2))
        );
        assert_eq!(
            chosen(Wanted::Call(CallRef::Title("sum".into())), &titles),
            Ok(McpWhich::Saved(1))
        );
        assert_eq!(
            chosen(Wanted::Call(CallRef::Index(3)), &titles)
                .err()
                .as_deref(),
            Some("there is no saved call 3; this request has 3; nothing was sent")
        );
        assert_eq!(
            chosen(Wanted::Call(CallRef::Title(String::new())), &titles)
                .err()
                .as_deref(),
            Some(
                "no saved call is titled \"\"; the titles are: \"sum\", \"sum\"; nothing was sent"
            )
        );
        assert_eq!(
            chosen(Wanted::Call(CallRef::Title("x".into())), &names(&[""]))
                .err()
                .as_deref(),
            Some(
                "no saved call is titled \"x\"; this request has no titled calls; nothing was sent"
            )
        );
        let typed = Wanted::Tool {
            tool: "add".into(),
            args_text: "{}".into(),
        };
        assert_eq!(
            chosen(typed, &titles),
            Ok(McpWhich::Typed {
                tool: "add".into(),
                args_text: "{}".into()
            })
        );
    }

    #[test]
    fn an_answer_that_fits_is_whole() {
        let answer = McpCallResult::new(false, vec![text("3")], Some(r#"{"sum":3.0}"#.into()));
        let doc = answer_doc(&answer, None, &Redactor::default());
        assert_eq!(doc.content, [json!({"type": "text", "text": "3"})]);
        assert_eq!(doc.structured, Some(json!({"sum": 3.0})));
        assert_eq!(
            (doc.is_error, doc.truncated, doc.total_bytes),
            (false, false, 12)
        );
    }

    #[test]
    fn a_text_block_past_the_budget_is_cut() {
        let long = "a".repeat(100);
        let answer = McpCallResult::new(true, vec![text(&long), text("later")], None);
        let doc = answer_doc(&answer, Some(40), &Redactor::default());
        assert_eq!(
            doc.content,
            [json!({"type": "text", "text": "a".repeat(40)})]
        );
        assert_eq!(
            (doc.is_error, doc.truncated, doc.total_bytes),
            (true, true, 105)
        );
    }

    #[test]
    fn a_block_or_structured_result_that_does_not_fit_is_left_out_with_all_after_it() {
        let image = McpContent::Image {
            mime_type: "image/png".into(),
            data: "x".repeat(100),
        };
        let size = image.json().len() as u64;
        let answer = McpCallResult::new(false, vec![image, text("hi")], None);
        let doc = answer_doc(&answer, Some(50), &Redactor::default());
        assert!(doc.content.is_empty());
        assert_eq!((doc.truncated, doc.total_bytes), (true, size + 2));
        let answer = McpCallResult::new(false, vec![text("3")], Some(r#"{"sum":3.0}"#.into()));
        let doc = answer_doc(&answer, Some(1), &Redactor::default());
        assert_eq!(doc.content, [json!({"type": "text", "text": "3"})]);
        assert_eq!((doc.structured, doc.truncated), (None, true));
    }

    #[test]
    fn hidden_values_are_masked_in_every_part() {
        let mut seen = Redactor::default();
        seen.add_values(["s3cret-value"]);
        let answer = McpCallResult::new(
            false,
            vec![text("token s3cret-value")],
            Some(r#"{"k":"s3cret-value"}"#.into()),
        );
        let doc = answer_doc(&answer, None, &seen);
        assert_eq!(
            doc.content,
            [json!({"type": "text", "text": "token <secret>"})]
        );
        assert_eq!(doc.structured, Some(json!({"k": "<secret>"})));
    }

    /// The bytes `doc` returns, counted as `answer_doc` counts them.
    fn used(doc: &McpAnswerDoc) -> usize {
        let blocks: usize = (doc.content.iter())
            .map(|b| match b["text"].as_str() {
                Some(text) => text.len(),
                None => b.to_string().len(),
            })
            .sum();
        blocks + doc.structured.as_ref().map_or(0, |s| s.to_string().len())
    }

    #[test]
    fn a_secret_shorter_than_its_mask_never_pushes_the_answer_past_the_budget() {
        let mut seen = Redactor::default();
        seen.add_values(["k3y9"]);
        let short = "k3y9".repeat(3);
        let long = "ab k3y9 ".repeat(20);
        let structured = Some(r#"{"k":"k3y9"}"#.to_owned());
        for (blocks, structured, max) in [
            (vec![text(&short)], None, 12),
            (vec![text(&short)], None, 20),
            (vec![text(&long)], None, 40),
            (vec![text(&long)], None, 13),
            (vec![text("hi")], structured.clone(), 14),
            (vec![text(&short), text(&long)], structured, 30),
        ] {
            let answer = McpCallResult::new(false, blocks, structured);
            let doc = answer_doc(&answer, Some(max), &seen);
            let shown = serde_json::to_string(&doc.content).expect("json");
            assert!(used(&doc) <= max as usize, "{max}: {shown}");
            assert!(!shown.contains("k3y9"), "{shown}");
            assert!(doc.truncated, "{max}: {shown}");
        }
    }

    #[test]
    fn the_answer_budget_defaults_to_32_kib_and_stops_at_1_mib() {
        assert_eq!(answer_budget(None), 32 * 1024);
        assert_eq!(answer_budget(Some(10)), 10);
        assert_eq!(answer_budget(Some(u64::MAX)), 1024 * 1024);
    }
}
