//! The contract checks of a result, in the shape the tools return.

use crate::redact::Redactor;
use apinata_core::contract::{
    Contract, ContractCheckKind, ContractError, ContractVerdict, MatchedBy, redact_pointer,
};
use apinata_core::import::{SourceFetch, SpecLocation};
use apinata_core::{Collection, FileAccess, RequestResult};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The request label of an approval filed for a refused description fetch.
pub(crate) const CONTRACT_LABEL: &str = "OpenAPI description";

/// What checking needs before a send.
pub(crate) enum Found {
    /// Checking is off.
    Off,
    /// A file source, already loaded.
    Loaded(Contract),
    /// A link source, still to be fetched under host trust.
    Link(String),
}

/// The description `c` is checked against when `wanted` (else the collection's switch) says
/// to check. A file is read inside the collection only. Errors carry no suffix; the caller
/// adds "nothing was sent". Must run on the blocking pool of a tokio runtime.
pub(crate) fn find(c: &Collection, wanted: Option<bool>) -> Result<Found, ContractError> {
    // Off is decided before the source is looked at, so a broken setting cannot block a send
    // that asked for no check.
    if !wanted.unwrap_or_else(|| c.file().contract().enabled) {
        return Ok(Found::Off);
    }
    match Contract::source(c).ok_or(ContractError::NoSource)? {
        // A link is never fetched here: the server fetches it under its host-trust policy.
        SpecLocation::Link(url) => Ok(Found::Link(url)),
        location @ SpecLocation::File(_) => {
            let fetch = SourceFetch::default();
            let load = Contract::load(c, &location, &fetch, FileAccess::Collection);
            tokio::runtime::Handle::current()
                .block_on(load)
                .map(Found::Loaded)
        }
        // A kind of source added later is refused, so it cannot be fetched past host trust.
        _ => Err(ContractError::Read(
            "this kind of source is not supported here".to_owned(),
        )),
    }
}

/// The contract checks made on one response, in the JSON report's shape.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub(crate) struct ContractDoc {
    /// The matched operation, such as `GET /pets/{}`; absent when none matched.
    pub operation: Option<String>,
    /// How the operation was found: `recorded` (the import record), `key` (the written path)
    /// or `path_template` (the path that was sent); absent when none matched.
    pub matched_by: Option<String>,
    /// Each check made, in the order it was made.
    pub checks: Vec<ContractCheckDoc>,
}

/// One check of the response against the matched operation.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub(crate) struct ContractCheckDoc {
    /// `operation`, `status`, `content_type`, `headers` or `body`.
    pub kind: String,
    /// `pass`, `fail` or `skipped`.
    pub verdict: String,
    /// Why a skipped check was skipped; absent otherwise.
    pub reason: Option<String>,
    /// Where in the description a skipped check stopped, when it names a place.
    pub schema_path: Option<String>,
    /// Each place where the response broke the contract; empty unless the check failed.
    pub failures: Vec<ContractFailureDoc>,
}

/// One place where the response broke the contract.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub(crate) struct ContractFailureDoc {
    /// A JSON pointer into the response body, empty for the body itself.
    pub instance_path: String,
    /// A JSON pointer into the description at the keyword that failed.
    pub schema_path: String,
    /// What is wrong, in plain words.
    pub reason: String,
}

/// `result`'s contract report for the agent; `None` when it was not checked. `seen` is the
/// session redactor.
pub(crate) fn doc(result: &RequestResult, seen: &Redactor) -> Option<ContractDoc> {
    let report = result.contract.as_ref()?;
    // Only an instance path holds body keys, which the server chooses. Each key is masked
    // unescaped, with the result's hidden values and the session's: a pointer writes `/` and
    // `~` as escapes, which the scrub of the finished output cannot match.
    let own = result.redactor();
    let redact = |key: &str| seen.scrub(&own(key));
    let checks = (report.checks.iter())
        .map(|c| {
            let (verdict, reason, schema_path) = match &c.verdict {
                ContractVerdict::Pass => ("pass", None, None),
                ContractVerdict::Fail => ("fail", None, None),
                ContractVerdict::Skipped {
                    reason,
                    schema_path,
                } => ("skipped", Some(reason.clone()), schema_path.clone()),
                _ => ("unknown", None, None),
            };
            let kind = match c.kind {
                ContractCheckKind::Operation => "operation",
                ContractCheckKind::Status => "status",
                ContractCheckKind::ContentType => "content_type",
                ContractCheckKind::Headers => "headers",
                ContractCheckKind::Body => "body",
                _ => "unknown",
            };
            ContractCheckDoc {
                kind: kind.to_owned(),
                verdict: verdict.to_owned(),
                reason,
                schema_path,
                failures: (c.failures.iter())
                    .map(|f| ContractFailureDoc {
                        instance_path: redact_pointer(&f.instance_path, redact),
                        schema_path: f.schema_path.clone(),
                        reason: f.reason.clone(),
                    })
                    .collect(),
            }
        })
        .collect();
    let matched_by = report.matched_by.map(|by| match by {
        MatchedBy::Recorded => "recorded",
        MatchedBy::Key => "key",
        MatchedBy::PathTemplate => "path_template",
        _ => "unknown",
    });
    Some(ContractDoc {
        operation: report.operation.clone(),
        matched_by: matched_by.map(str::to_owned),
        checks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use apinata_core::contract::{Contract, WrittenPathFit};
    use apinata_core::{Collection, ItemPath, Outcome, RequestResult, Response};
    use serde_json::json;

    const SPEC: &str = r#"{"openapi":"3.0.3","info":{"title":"p","version":"1"},"paths":{"/pets":{"get":{"responses":{"200":{"description":"ok","content":{"application/json":{"schema":{"type":"object","required":["items"],"properties":{"items":{"type":"array","items":{"type":"object","required":["id"],"properties":{"id":{"type":"integer"}}}}}}}}}}}}}}"#;
    const TYPE_AT: &str = "/paths/~1pets/get/responses/200/content/application~1json/schema/properties/items/items/properties/id/type";

    /// A result for `GET url` answered 200 with `body`, checked against `SPEC`.
    fn checked(url: &str, body: &str) -> RequestResult {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = "opencollection: \"1.0.0\"\ninfo:\n  name: t\n";
        std::fs::write(dir.path().join("opencollection.yml"), root).expect("root");
        let c = Collection::open(dir.path()).expect("opens");
        let contract = Contract::parse(&c, SPEC.as_bytes()).expect("parses");
        let path = ItemPath::new("pets.yml").expect("item path");
        let response = Response::new(200)
            .with_header("Content-Type", "application/json")
            .with_text_body(body);
        let sent = url.replace("{{base}}", "http://127.0.0.1:1");
        let report = contract.check(&path, url, &sent, WrittenPathFit::Exact, "GET", &response);
        let mut result =
            RequestResult::from_parts(path, "pets", Outcome::Failed, Some(response), Vec::new());
        result.contract = Some(report);
        result
    }

    #[test]
    fn an_unchecked_result_has_no_doc() {
        let mut result = checked("{{base}}/pets", "{}");
        result.contract = None;
        assert!(doc(&result, &Redactor::default()).is_none());
    }

    #[test]
    fn a_broken_body_is_a_failed_check_with_its_place_and_reason() {
        let result = checked("{{base}}/pets", r#"{"items":[{"id":1},{"id":"x"}]}"#);
        let got = serde_json::to_value(doc(&result, &Redactor::default()).expect("checked"))
            .expect("json");
        assert_eq!(
            got,
            json!({"operation": "GET /pets", "matched_by": "key", "checks": [
                {"kind": "status", "verdict": "pass", "reason": null, "schema_path": null, "failures": []},
                {"kind": "content_type", "verdict": "pass", "reason": null, "schema_path": null, "failures": []},
                {"kind": "body", "verdict": "fail", "reason": null, "schema_path": null, "failures": [
                    {"instance_path": "/items/1/id", "schema_path": TYPE_AT,
                     "reason": "expected integer, found string"}]}
            ]})
        );
    }

    #[test]
    fn a_request_that_matches_no_operation_is_one_skipped_check_with_its_reason() {
        let result = checked("http://127.0.0.1:1/owners", "{}");
        let got = serde_json::to_value(doc(&result, &Redactor::default()).expect("checked"))
            .expect("json");
        assert_eq!(
            got,
            json!({"operation": null, "matched_by": null, "checks": [
                {"kind": "operation", "verdict": "skipped",
                 "reason": "no operation in the description matches this request",
                 "schema_path": null, "failures": []}
            ]})
        );
    }

    #[test]
    fn a_literal_url_is_matched_by_path_template() {
        let result = checked("http://127.0.0.1:1/pets", r#"{"items":[]}"#);
        let got = doc(&result, &Redactor::default()).expect("checked");
        assert_eq!(got.operation.as_deref(), Some("GET /pets"));
        assert_eq!(got.matched_by.as_deref(), Some("path_template"));
    }
}
