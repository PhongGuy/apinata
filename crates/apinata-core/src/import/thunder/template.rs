//! Thunder Client's `{{#name}}` system variables and `{{x | filter}}` pipes.

/// `text` with each system variable that has a counterpart renamed to it, and the templates
/// that have none (other system variables, filters), first-seen order, no repeats. Those stay
/// as written, so they are left undefined and never sent as literal text.
pub(super) fn rewrite(text: &str) -> (String, Vec<String>) {
    let mut out = String::with_capacity(text.len());
    let mut unmapped: Vec<String> = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find("{{") {
        let after = &rest[open + 2..];
        let Some(close) = after.find("}}") else {
            break;
        };
        let inner = &after[..close];
        out.push_str(&rest[..open]);
        match system(inner.trim()) {
            Some(name) => {
                out.push_str("{{");
                out.push_str(name);
                out.push_str("}}");
            }
            None => {
                let whole = &rest[open..open + 2 + close + 2];
                let foreign = inner.trim_start().starts_with('#') || inner.contains('|');
                if foreign && !unmapped.iter().any(|u| u == whole) {
                    unmapped.push(whole.to_owned());
                }
                out.push_str(whole);
            }
        }
        rest = &after[close + 2..];
    }
    out.push_str(rest);
    (out, unmapped)
}

/// The note detail for templates `rewrite` found no counterpart for.
pub(super) fn unmapped_detail(unmapped: &[String]) -> String {
    match unmapped {
        [one] => format!("uses {one}, which has no counterpart; give it a value"),
        many => format!(
            "uses {}, which have no counterpart; give each a value",
            many.join(", ")
        ),
    }
}

/// The dynamic variable a system variable maps to; `None` for any other template.
fn system(inner: &str) -> Option<&'static str> {
    let (head, args) = match inner.split_once(',') {
        Some((head, args)) => (head.trim(), Some(args.trim())),
        None => (inner, None),
    };
    match (head, args) {
        ("#guid", None) => Some("$guid"),
        ("#email", None) => Some("$randomEmail"),
        ("#bool", None) => Some("$randomBoolean"),
        ("#name", None) => Some("$randomFullName"),
        ("#dateISO", None) => Some("$isoTimestamp"),
        // Only the Unix-seconds format has a counterpart; plain `#date` is milliseconds.
        ("#date", Some("'X'" | "\"X\"")) => Some("$timestamp"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::rewrite;

    #[test]
    fn maps_system_variables_and_reports_the_rest() {
        let cases: [(&str, &str, &[&str]); 7] = [
            ("plain {{x}}", "plain {{x}}", &[]),
            ("{{#guid}}{{ #bool }}", "{{$guid}}{{$randomBoolean}}", &[]),
            ("{{#date, 'X'}}", "{{$timestamp}}", &[]),
            ("{{#date}}", "{{#date}}", &["{{#date}}"]),
            (
                "{{#number, 1, 5}}{{a | upper}}{{#number, 1, 5}}",
                "{{#number, 1, 5}}{{a | upper}}{{#number, 1, 5}}",
                &["{{#number, 1, 5}}", "{{a | upper}}"],
            ),
            ("{{open", "{{open", &[]),
            ("a}}b{{", "a}}b{{", &[]),
        ];
        for (input, text, names) in cases {
            let (got, found) = rewrite(input);
            assert_eq!(
                (
                    got.as_str(),
                    found.iter().map(String::as_str).collect::<Vec<_>>()
                ),
                (text, names.to_vec()),
                "{input}"
            );
        }
    }
}
