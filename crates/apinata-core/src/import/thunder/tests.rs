//! Declarative test rows to assertions, and `set-env-var` rows to post-response variables.

use super::model::{TestRow, text};
use super::tree::Scope;
use crate::import::{DocumentError, NoteKind};
use crate::{Assertion, PostResponseVar};
use serde::Deserialize;
use serde_json::Value;

/// What a list of test rows became.
#[derive(Clone, Default)]
pub(super) struct Converted {
    pub(super) assertions: Vec<Assertion>,
    pub(super) vars: Vec<PostResponseVar>,
}

impl Converted {
    pub(super) fn is_empty(&self) -> bool {
        self.assertions.is_empty() && self.vars.is_empty()
    }

    /// How many entries each request below receives.
    pub(super) fn len(&self) -> usize {
        self.assertions.len() + self.vars.len()
    }

    /// These entries followed by `below`'s.
    pub(super) fn and(&self, below: &Converted) -> Converted {
        let mut out = self.clone();
        out.assertions.extend(below.assertions.iter().cloned());
        out.vars.extend(below.vars.iter().cloned());
        out
    }
}

/// One row's counterpart, or why it has none.
enum Row {
    Assert(Assertion),
    Var(PostResponseVar),
    Drop,
}

/// The rows of `member`, each noted when it is dropped or sets a variable.
pub(super) fn rows(
    rows: Option<Vec<Value>>,
    member: &str,
    scope: &mut Scope,
) -> Result<Converted, DocumentError> {
    let mut out = Converted::default();
    for (i, raw) in rows.unwrap_or_default().into_iter().enumerate() {
        let at = format!("{member}[{i}]");
        let row = match TestRow::deserialize(raw) {
            Ok(row) => row,
            Err(e) => {
                scope.note(&at, NoteKind::Dropped, format!("not imported: {e}"))?;
                continue;
            }
        };
        scope.entry()?;
        scope.rest(row.rest, || format!("{at}."))?;
        let [kind, custom, action] = [row.kind, row.custom, row.action].map(text);
        let value = scope.value(text(row.value), || format!("{at}.value"))?;
        let (row, as_number) = convert(&kind, &custom, &action, &value);
        if as_number {
            let detail =
                format!("compared as the number {value}; a JSON string \"{value}\" will not match");
            scope.note(&at, NoteKind::Converted, detail)?;
        }
        match row {
            Row::Assert(a) => out.assertions.push(a),
            Row::Var(v) => {
                let detail = format!(
                    "imported as the post-response variable `{}`: it sets a runtime value, not \
                     the environment",
                    v.name()
                );
                scope.note(&at, NoteKind::Converted, detail)?;
                out.vars.push(v);
            }
            Row::Drop => {
                let quoted: Vec<&str> = [&kind, &custom, &action, &value]
                    .into_iter()
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .collect();
                let detail = format!(
                    "the test `{}` has no counterpart; not imported",
                    quoted.join(" ")
                );
                scope.note(&at, NoteKind::Dropped, detail)?;
            }
        }
    }
    Ok(out)
}

/// The row's counterpart, and whether a JSON query compares its value as a number.
fn convert(kind: &str, custom: &str, action: &str, value: &str) -> (Row, bool) {
    let setto = action == "setto";
    if kind == "set-env-var" || (kind == "json-query" && setto) {
        let row = match (source(custom), target(value)) {
            (Some(expression), Some(name)) => Row::Var(PostResponseVar::new(name, expression)),
            _ => Row::Drop,
        };
        return (row, false);
    }
    let Some(left) = left_side(kind, custom) else {
        return (Row::Drop, false);
    };
    let mut as_number = false;
    let (operator, right) = match action {
        "isjson" => ("isJson", None),
        "istype" => match value.trim().to_ascii_lowercase().as_str() {
            "string" => ("isString", None),
            "number" => ("isNumber", None),
            "boolean" => ("isBoolean", None),
            "array" => ("isArray", None),
            "null" => ("isNull", None),
            _ => return (Row::Drop, false),
        },
        _ => {
            let operator = match action {
                "equal" => "eq",
                "notequal" => "neq",
                "contains" => "contains",
                "notcontains" => "notContains",
                "count" => "length",
                "<" => "lt",
                "<=" => "lte",
                ">" => "gt",
                ">=" => "gte",
                _ => return (Row::Drop, false),
            };
            // Header values are always strings and the containment checks compare text, so
            // those right sides are quoted even when they read as numbers.
            let as_text =
                left.starts_with("res.headers") || matches!(operator, "contains" | "notContains");
            as_number = kind == "json-query"
                && matches!(operator, "eq" | "neq")
                && is_number(value)
                && !as_text;
            (operator, Some(literal(value, as_text)))
        }
    };
    (
        Row::Assert(Assertion::new(left, operator, right)),
        as_number,
    )
}

/// The response expression a test row's type and query read.
fn left_side(kind: &str, custom: &str) -> Option<String> {
    match kind {
        "res-code" => Some("res.status".to_owned()),
        "res-time" => Some("res.responseTime".to_owned()),
        "res-body" => Some("res.body".to_owned()),
        "json-query" => json_path(custom),
        // A header check stores the header name as the row's type.
        name if is_header_name(name) => Some(header(name)),
        _ => None,
    }
}

/// `json.a[0]` as `res.body.a[0]`; a filter pipe has no counterpart.
fn json_path(custom: &str) -> Option<String> {
    let custom = custom.trim();
    if custom.contains('|') {
        return None;
    }
    let rest = custom.strip_prefix("json")?;
    let path_ok = rest.is_empty()
        || rest.starts_with('[')
        || (rest.starts_with('.') && rest.len() > 1 && !rest.ends_with('.'));
    path_ok.then(|| format!("res.body{rest}"))
}

fn is_header_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with("res-")
        && !matches!(name, "json-query" | "set-env-var" | "custom-header")
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

fn header(name: &str) -> String {
    format!("res.headers[\"{}\"]", name.to_ascii_lowercase())
}

/// The response value a `set-env-var` row reads: a JSON path or a header. Cookies, the
/// whole text, literals and the `delete` and `null` keywords have no counterpart.
fn source(custom: &str) -> Option<String> {
    let custom = custom.trim();
    if let Some(name) = custom.strip_prefix("header.") {
        return is_header_name(name).then(|| header(name));
    }
    json_path(custom)
}

/// The variable a `{{name}}` or `{{name, scope}}` target names.
fn target(value: &str) -> Option<String> {
    let inner = value.trim().strip_prefix("{{")?.strip_suffix("}}")?;
    let name = inner.split(',').next().unwrap_or("").trim();
    let valid = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'));
    valid.then(|| name.to_owned())
}

/// A right side: unless `as_text`, numbers and the `true`, `false` and `null` keywords as
/// they are; anything else in double quotes. The evaluator strips exactly one outer pair, so
/// quotes inside need no escaping, and a backslash escape would make it need JavaScript.
fn literal(value: &str, as_text: bool) -> String {
    if !as_text && (is_number(value) || matches!(value, "true" | "false" | "null")) {
        value.to_owned()
    } else {
        format!("\"{value}\"")
    }
}

/// Whether `value` is a plain decimal number, such as `200` or `-1.5`.
fn is_number(value: &str) -> bool {
    let digits = value.strip_prefix('-').unwrap_or(value);
    let (int, frac) = digits.split_once('.').unwrap_or((digits, "0"));
    !int.is_empty()
        && !frac.is_empty()
        && int.bytes().all(|b| b.is_ascii_digit())
        && frac.bytes().all(|b| b.is_ascii_digit())
}

#[cfg(test)]
mod unit {
    use super::*;

    #[test]
    fn literals_keep_numbers_and_keywords_and_quote_text() {
        // The evaluator strips exactly one outer pair of quotes, so inner quotes need no
        // escaping; a backslash would make the value need JavaScript.
        for (input, text, want) in [
            ("200", false, "200"),
            ("200", true, "\"200\""),
            ("-1.5", false, "-1.5"),
            ("true", false, "true"),
            ("null", false, "null"),
            ("abc", false, "\"abc\""),
            ("1.", false, "\"1.\""),
            ("say \"hi\"", false, "\"say \"hi\"\""),
            ("it's \"x\"", false, "\"it's \"x\"\""),
            ("\"x\"", false, "\"\"x\"\""),
            ("", false, "\"\""),
        ] {
            assert_eq!(literal(input, text), want, "{input}");
        }
    }

    #[test]
    fn json_paths_need_the_json_root() {
        assert_eq!(json_path("json").as_deref(), Some("res.body"));
        assert_eq!(json_path("json[0].a").as_deref(), Some("res.body[0].a"));
        assert_eq!(json_path("json.").as_deref(), None);
        assert_eq!(json_path("jsonx").as_deref(), None);
        assert_eq!(json_path("data.a").as_deref(), None);
    }
}
