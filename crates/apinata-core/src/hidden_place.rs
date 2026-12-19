//! Finds a hidden character in a resolved URL or header and names the variable it came from.

use std::fmt;

use crate::hidden_char::{display_safe, standalone_hidden};
use crate::interpolate::{Vars, literal_text, lookup, placeholders};
use crate::js;
use crate::resolve::Warning;

/// Where in a resolved request a hidden character sits. A header is named as the request
/// file spells it, or not at all (`None`) when its name holds a secret.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum HiddenPlace {
    /// The URL as interpolated, before it is parsed.
    Url,
    /// The name of this header.
    HeaderName(Option<String>),
    /// The value of this header.
    HeaderValue(Option<String>),
}

impl HiddenPlace {
    /// Drops a header label that holds any of `secrets`, so the place is named without it.
    pub(crate) fn mask(&mut self, secrets: &[String]) {
        let (HiddenPlace::HeaderName(label) | HiddenPlace::HeaderValue(label)) = self else {
            return;
        };
        let leaks =
            |label: &String| (secrets.iter()).any(|s| !s.is_empty() && label.contains(s.as_str()));
        if label.as_ref().is_some_and(leaks) {
            *label = None;
        }
    }
}

impl fmt::Display for HiddenPlace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (part, label) = match self {
            HiddenPlace::Url => return f.write_str("the URL"),
            HiddenPlace::HeaderName(label) => ("name", label),
            HiddenPlace::HeaderValue(label) => ("value", label),
        };
        match label {
            Some(label) => write!(f, "the {part} of header \"{}\"", display_safe(label)),
            None => write!(f, "the {part} of a header whose name holds a secret"),
        }
    }
}

/// The most variables followed while looking for the one that holds a character.
const MAX_FOLLOWED: usize = 64;

/// One place of a resolved request that holds a hidden character, and what is known of it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct HiddenFinding {
    /// Where the character sits.
    pub place: HiddenPlace,
    /// The first such character there.
    pub code_point: char,
    /// How many more such characters the place holds.
    pub more: usize,
    /// The variable whose value holds the character, when one could be found.
    pub variable: Option<String>,
}

impl HiddenFinding {
    /// Drops the header label and the variable name when either spells one of `secrets`,
    /// which a script can do by naming a header or a variable after a value it read.
    pub(crate) fn mask(&mut self, secrets: &[String]) {
        self.place.mask(secrets);
        let leaks = |name: &String| secrets.iter().any(|s| !s.is_empty() && name.contains(s));
        if self.variable.as_ref().is_some_and(leaks) {
            self.variable = None;
        }
    }
}

impl fmt::Display for HiddenFinding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "hidden character U+{:04X}", u32::from(self.code_point))?;
        if self.more > 0 {
            write!(f, " and {} more", self.more)?;
        }
        write!(f, " in {}", self.place)?;
        match &self.variable {
            Some(name) => write!(f, ", from variable \"{}\"", display_safe(name)),
            None => Ok(()),
        }
    }
}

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
    Some(Warning::HiddenCharacter(Box::new(HiddenFinding {
        place,
        code_point,
        more,
        variable,
    })))
}

/// The hidden characters of `text` that stand alone, in order.
fn hidden_chars(text: &str) -> impl Iterator<Item = char> {
    standalone_hidden(text).map(|found| found.c)
}

/// The first standalone hidden character of `text` and how many more follow it.
fn first_hidden(text: &str) -> Option<(char, usize)> {
    let mut found = hidden_chars(text);
    let first = found.next()?;
    Some((first, found.count()))
}

/// The variable whose own text holds `c` standing alone, reached from the placeholders of `written` breadth
/// first. `None` when `written` holds it literally or no variable followed does.
fn source_variable(c: char, written: &str, vars: &Vars) -> Option<String> {
    if hidden_chars(&literal_text(written)).any(|found| found == c) {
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
        if hidden_chars(&literal_text(&text)).any(|found| found == c) {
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
    fn a_joiner_bound_into_a_word_is_not_taken_for_the_one_standing_alone() {
        let persian = "\u{0645}\u{06cc}\u{200c}\u{062e}";
        let vars = vars(json!({ "a": persian, "b": "\u{200c}x" }));
        assert_eq!(
            source_variable('\u{200c}', "{{a}}{{b}}", &vars).as_deref(),
            Some("b")
        );
        let written = format!("{persian}{{{{b}}}}");
        assert_eq!(
            source_variable('\u{200c}', &written, &vars).as_deref(),
            Some("b")
        );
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
