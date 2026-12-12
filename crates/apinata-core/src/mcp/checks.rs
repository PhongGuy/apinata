//! How an MCP call is judged: the result seen as a response by assertions, and the shared
//! outcome rule.

use std::time::Duration;

use serde_json::{Map, Value};

use crate::assertion::lhs::reads_call_result;
use crate::assertion::{AssertionOutcome, Verdict, evaluate_with};
use crate::context::VarContext;
use crate::mcp::types::McpCallResult;
use crate::request::RequestFile;
use crate::response::Response;

#[cfg_attr(not(test), expect(unused_imports, reason = "the run row uses it next"))]
pub(crate) use crate::grpc::checks::decide;

/// `{"content": [...], "structuredContent"?: ..., "isError": bool}`, the blocks from `McpContent::json`.
pub(crate) fn result_json(result: &McpCallResult) -> Value {
    let content = (result.content.iter())
        .map(|block| serde_json::from_str(&block.json()).unwrap_or(Value::Null))
        .collect();
    let mut out = Map::new();
    out.insert("content".to_owned(), Value::Array(content));
    if let Some(text) = &result.structured_json {
        // Text that does not parse is kept as a JSON string rather than dropped.
        let value = serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.clone()));
        out.insert("structuredContent".to_owned(), value);
    }
    out.insert("isError".to_owned(), Value::Bool(result.is_error));
    Value::Object(out)
}

/// The call as assertions read it: `result_json` as the body, the round trip as the response time.
#[expect(dead_code, reason = "the run row calls it next")]
pub(crate) fn call_view(result: &McpCallResult, round_trip: Duration) -> Response {
    Response::new(200)
        .with_text_body(result_json(result).to_string())
        .with_response_time(round_trip)
}

/// Every enabled assertion, in file order: a left side other than a `res.body` chain or
/// `res.responseTime` is Skipped; JavaScript sides are Skipped by `evaluate_with`.
#[expect(dead_code, reason = "the run row calls it next")]
pub(crate) fn evaluate_call(
    req: &RequestFile,
    view: &Response,
    ctx: &VarContext,
) -> Vec<AssertionOutcome> {
    let vars = ctx.vars_for(req);
    (req.assertions().iter())
        .filter(|a| a.enabled())
        .flat_map(|a| {
            if reads_call_result(a.expression()) {
                evaluate_with(std::slice::from_ref(a), view, &vars, None)
            } else {
                let why = format!("`{}` has no value on an MCP call", a.expression());
                vec![AssertionOutcome::new(a.clone(), Verdict::skipped(why))]
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assertion::lhs::reads_call_result;
    use crate::assertion::{Assertion, AssertionOutcome, Verdict};
    use crate::mcp::types::McpContent;
    use crate::runner::Outcome;
    use serde_json::json;

    fn result(is_error: bool, structured: Option<&str>) -> McpCallResult {
        McpCallResult {
            is_error,
            content: vec![McpContent::Text {
                text: "3".to_owned(),
            }],
            structured_json: structured.map(str::to_owned),
        }
    }

    #[test]
    fn the_body_is_the_spec_shaped_result() {
        assert_eq!(
            result_json(&result(false, Some(r#"{"sum":3}"#))),
            json!({"content": [{"type": "text", "text": "3"}], "structuredContent": {"sum": 3}, "isError": false})
        );
        assert_eq!(
            result_json(&result(true, None)),
            json!({"content": [{"type": "text", "text": "3"}], "isError": true})
        );
    }

    #[test]
    fn checks_with_a_verdict_decide_before_is_error() {
        let pass = AssertionOutcome::new(
            Assertion::new("res.body.isError", "eq", Some("true".to_owned())),
            Verdict::Pass,
        );
        let skipped = AssertionOutcome::new(
            Assertion::new("res.status", "eq", Some("200".to_owned())),
            Verdict::skipped("`res.status` has no value on an MCP call"),
        );
        assert_eq!(
            decide(true, std::slice::from_ref(&pass), &[]),
            Outcome::Passed
        );
        assert_eq!(
            decide(true, std::slice::from_ref(&skipped), &[]),
            Outcome::Failed
        );
        assert_eq!(
            decide(false, std::slice::from_ref(&skipped), &[]),
            Outcome::Passed
        );
        assert_eq!(decide(true, &[], &[]), Outcome::Failed);
    }

    #[test]
    fn only_body_chains_and_the_round_trip_have_values() {
        assert!(reads_call_result("res.body"));
        assert!(reads_call_result("res.body.content[0].text"));
        assert!(reads_call_result(" res.responseTime "));
        assert!(!reads_call_result("res.status"));
        assert!(!reads_call_result("res.headers.x"));
        assert!(!reads_call_result("res.getBody()"));
    }
}
