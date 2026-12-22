//! The checks of one response against its matched operation: status, content type, required
//! headers and JSON body. Each check that cannot be decided is skipped, never passed.

use super::validate::{EvalBounds, cut_reason, validate};
use super::{ContractCheck, ContractCheckKind, ContractVerdict, SchemaFailure, push_segment};
use crate::content_type_conflict::media_type;
use crate::import::openapi::refs::{Resolved, Resolver};
use crate::import::openapi::version::Version;
use crate::response::Response;
use serde_json::{Map, Value};

/// Check `response` against the operation object at `op_pointer` in `root`, sent as `method`.
pub(crate) fn run(
    root: &Value,
    version: Version,
    op_pointer: &str,
    method: &str,
    response: &Response,
) -> Vec<ContractCheck> {
    let responses = root
        .pointer(op_pointer)
        .and_then(|op| op.get("responses"))
        .and_then(Value::as_object);
    // A description silent about responses says nothing to break; only a declared map fails.
    let Some(responses) = responses else {
        let reason = "the description declares no responses for this operation";
        return vec![skipped(
            ContractCheckKind::Status,
            reason,
            Some(op_pointer.to_owned()),
        )];
    };
    let Some((code, raw)) = declared(responses, response.status()) else {
        let failure = failure(
            format!("{op_pointer}/responses"),
            "status is not declared for this operation",
        );
        return vec![failed(ContractCheckKind::Status, vec![failure])];
    };
    let mut checks = vec![check(ContractCheckKind::Status, ContractVerdict::Pass)];
    let mut entry = format!("{op_pointer}/responses");
    push_segment(&mut entry, code);

    // HEAD, informational, 204 and 304 responses carry no body to check.
    let status = response.status();
    let bodied = !method.eq_ignore_ascii_case("HEAD")
        && !(100..200).contains(&status)
        && status != 204
        && status != 304;
    let mut resolver = Resolver::new(root, version);
    let resolved = resolver.target(raw, "");
    if let Some(cut) = resolved.cut {
        let kind = if bodied {
            ContractCheckKind::ContentType
        } else {
            ContractCheckKind::Headers
        };
        checks.push(skipped(kind, cut_reason(cut), Some(entry)));
        return checks;
    }
    let pointer = pointer_of(&resolved, entry);
    let object = resolved.value.as_object();
    let headers = object.and_then(|o| headers(&mut resolver, o, &pointer, response));
    if !bodied {
        checks.extend(headers);
        return checks;
    }
    let (content_type, media) = content_type(object, &pointer, response);
    checks.push(content_type);
    checks.extend(headers);
    if let Some((key, media)) = media {
        checks.push(body(root, version, &pointer, key, media, response));
    }
    checks
}

/// The response entry for `status`: the exact code, then its `<digit>XX` range in any case,
/// then `default`.
fn declared(responses: &Map<String, Value>, status: u16) -> Option<(&String, &Value)> {
    let exact = status.to_string();
    let digit = exact.chars().next();
    let range = |key: &str| {
        key.len() == 3 && key.chars().next() == digit && key[1..].eq_ignore_ascii_case("XX")
    };
    responses
        .iter()
        .find(|(k, _)| **k == exact)
        .or_else(|| responses.iter().find(|(k, _)| range(k)))
        .or_else(|| responses.iter().find(|(k, _)| *k == "default"))
}

/// The pointer a resolved value lives at: its last `$ref` hop, else `entry`.
fn pointer_of(resolved: &Resolved<'_>, entry: String) -> String {
    match resolved.followed.last() {
        Some(hop) => hop.trim_start_matches('#').to_owned(),
        None => entry,
    }
}

/// The required headers (other than `Content-Type`) the response lacks; `None` when the
/// response object requires none and no header entry was cut.
fn headers(
    resolver: &mut Resolver<'_>,
    object: &Map<String, Value>,
    pointer: &str,
    response: &Response,
) -> Option<ContractCheck> {
    let entries = object.get("headers")?.as_object()?;
    let mut reported = false;
    let mut failures = Vec::new();
    let mut cut = None;
    for (name, raw) in entries {
        if name.eq_ignore_ascii_case("content-type") {
            continue;
        }
        let mut entry = format!("{pointer}/headers");
        push_segment(&mut entry, name);
        let header = resolver.target(raw, "");
        if let Some(c) = header.cut {
            reported = true;
            cut.get_or_insert((cut_reason(c), entry));
            continue;
        }
        if header.value.get("required") != Some(&Value::Bool(true)) {
            continue;
        }
        reported = true;
        let present = (response.headers().iter()).any(|(n, _)| n.eq_ignore_ascii_case(name));
        if !present {
            let at = pointer_of(&header, entry);
            failures.push(failure(
                format!("{at}/required"),
                "required header is missing",
            ));
        }
    }
    if !reported {
        return None;
    }
    // A missing header stands even when another entry could not be read.
    Some(match cut {
        Some((reason, at)) if failures.is_empty() => {
            skipped(ContractCheckKind::Headers, reason, Some(at))
        }
        _ if failures.is_empty() => check(ContractCheckKind::Headers, ContractVerdict::Pass),
        _ => failed(ContractCheckKind::Headers, failures),
    })
}

/// The content type check, and when it passes, the matched `content` key and media object.
fn content_type<'v>(
    object: Option<&'v Map<String, Value>>,
    pointer: &str,
    response: &Response,
) -> (ContractCheck, Option<(&'v str, &'v Value)>) {
    let kind = ContractCheckKind::ContentType;
    let Some(content) = object
        .and_then(|o| o.get("content"))
        .and_then(Value::as_object)
    else {
        let reason = "the description declares no body for this response";
        return (skipped(kind, reason, Some(pointer.to_owned())), None);
    };
    let at = format!("{pointer}/content");
    let has_body =
        !response.body().is_empty() || response.size() > 0 || response.body_file().is_some();
    let header = (response.headers().iter()).find(|(n, _)| n == "content-type");
    let Some((_, value)) = header else {
        if !has_body {
            return (skipped(kind, "the response has no body", None), None);
        }
        let fail = failure(at, "the response has no Content-Type");
        return (failed(kind, vec![fail]), None);
    };
    // Exact media type first, then the `type/*` range, then `*/*`.
    let media = media_type(value);
    let range = format!("{}/*", media.split('/').next().unwrap_or_default());
    let found = [media.as_str(), range.as_str(), "*/*"]
        .into_iter()
        .find_map(|want| (content.iter()).find(|(key, _)| media_type(key) == want));
    match found {
        Some((key, media)) => (check(kind, ContractVerdict::Pass), Some((key, media))),
        None => {
            let fail = failure(at, "content type is not declared for this response");
            (failed(kind, vec![fail]), None)
        }
    }
}

/// The body check for the media object at `content/<key>` of the response at `pointer`.
fn body(
    root: &Value,
    version: Version,
    pointer: &str,
    key: &str,
    media: &Value,
    response: &Response,
) -> ContractCheck {
    let kind = ContractCheckKind::Body;
    let mut at = format!("{pointer}/content");
    push_segment(&mut at, key);
    let declared = media_type(key);
    if declared != "application/json" && !declared.ends_with("+json") {
        return skipped(kind, "only JSON bodies are checked", Some(at));
    }
    if response.truncated() {
        return skipped(kind, "the body was cut short", None);
    }
    if response.body_file().is_some() || (response.body().is_empty() && response.size() > 0) {
        return skipped(kind, "the body was not kept", None);
    }
    let Some(schema) = media.get("schema") else {
        return skipped(kind, "no schema is declared for this body", Some(at));
    };
    let schema_at = format!("{at}/schema");
    let text = response.text();
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let value: Value = match serde_json::from_str(text) {
        Ok(value) => value,
        // serde_json's nesting limit is a limit of the reader, not a broken body.
        Err(e) if e.to_string().starts_with("recursion limit exceeded") => {
            let reason = "the body nests deeper than the JSON reader allows";
            return skipped(kind, reason, None);
        }
        Err(_) => return failed(kind, vec![failure(schema_at, "the body is not JSON")]),
    };
    let result = validate(
        root,
        version,
        schema,
        &schema_at,
        &value,
        EvalBounds::DEFAULT,
    );
    ContractCheck {
        kind,
        verdict: result.verdict(),
        failures: result.failures,
    }
}

fn check(kind: ContractCheckKind, verdict: ContractVerdict) -> ContractCheck {
    ContractCheck {
        kind,
        verdict,
        failures: Vec::new(),
    }
}

fn failed(kind: ContractCheckKind, failures: Vec<SchemaFailure>) -> ContractCheck {
    ContractCheck {
        kind,
        verdict: ContractVerdict::Fail,
        failures,
    }
}

pub(super) fn skipped(
    kind: ContractCheckKind,
    reason: &str,
    schema_path: Option<String>,
) -> ContractCheck {
    check(
        kind,
        ContractVerdict::Skipped {
            reason: reason.to_owned(),
            schema_path,
        },
    )
}

/// A failure of the response as a whole, at `schema_path` in the description.
fn failure(schema_path: String, reason: &str) -> SchemaFailure {
    SchemaFailure {
        instance_path: String::new(),
        schema_path,
        reason: reason.to_owned(),
    }
}
