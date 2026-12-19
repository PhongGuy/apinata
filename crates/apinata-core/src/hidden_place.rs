//! Finds a hidden character in a resolved URL or header and names the variable it came from.

use std::fmt;

use crate::hidden_char::{display_safe, standalone_hidden};
use crate::interpolate::{Vars, literal_text, lookup, placeholders};
use crate::js;
use crate::resolve::Warning;

/// Where in a resolved request a hidden character sits. A header is named as the request
/// file spells it, so no resolved secret is quoted.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum HiddenPlace {
    /// The URL as interpolated, before it is parsed.
    Url,
    /// The name of this header.
    HeaderName(String),
    /// The value of this header.
    HeaderValue(String),
}

impl fmt::Display for HiddenPlace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HiddenPlace::Url => f.write_str("the URL"),
            HiddenPlace::HeaderName(label) => {
                write!(f, "the name of header \"{}\"", display_safe(label))
            }
            HiddenPlace::HeaderValue(label) => {
                write!(f, "the value of header \"{}\"", display_safe(label))
            }
        }
    }
}

/// The most variables followed while looking for the one that holds a character.
const MAX_FOLLOWED: usize = 64;

/// The warning for `resolved` at `place`, if it holds a hidden character that stands alone.
/// `written` is the text before interpolation, searched for the variable to name.
pub(crate) fn finding(
    place: HiddenPlace,
    resolved: &str,
    written: Option<&str>,
    vars: &Vars,
) -> Option<Warning> {
    let (code_point, more) = first_hidden(resolved)?;
    let variable = written.and_then(|written| source_variable(code_point, written, vars));
    Some(Warning::HiddenCharacter {
        place,
        code_point,
        more,
        variable,
    })
}

/// The first standalone hidden character of `text` and how many more follow it.
fn first_hidden(text: &str) -> Option<(char, usize)> {
    let mut found = standalone_hidden(text).map(|(_, c)| c);
    let first = found.next()?;
    Some((first, found.count()))
}

/// The variable whose own text holds `c`, reached from the placeholders of `written` breadth
/// first. `None` when `written` holds it literally or no variable followed does.
fn source_variable(c: char, written: &str, vars: &Vars) -> Option<String> {
    if literal_text(written).contains(c) {
        return None;
    }
    let names = |text: &str| -> Vec<String> {
        (placeholders(text).into_iter())
            .map(|(_, name)| name.to_owned())
            .collect()
    };
    let mut queue = names(written);
    let mut next = 0;
    while let Some(name) = queue.get(next).cloned() {
        next += 1;
        if next > MAX_FOLLOWED {
            break;
        }
        let Some(value) = lookup(&name, vars) else {
            continue;
        };
        let text = js::to_text(value);
        if literal_text(&text).contains(c) {
            return Some(name);
        }
        for inner in names(&text) {
            if !queue.contains(&inner) {
                queue.push(inner);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::source_variable;
    use crate::interpolate::Vars;
    use serde_json::json;

    fn vars(value: serde_json::Value) -> Vars {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn variables_that_name_each_other_end_the_search() {
        let vars = vars(json!({ "a": "{{b}}", "b": "{{a}}" }));
        assert_eq!(source_variable('\u{202e}', "{{a}}", &vars), None);
    }

    #[test]
    fn a_path_into_an_object_is_named_as_the_placeholder_wrote_it() {
        let vars = vars(json!({ "user": { "name": "a\u{200b}b" } }));
        assert_eq!(
            source_variable('\u{200b}', "x {{user.name}}", &vars).as_deref(),
            Some("user.name")
        );
    }
}
