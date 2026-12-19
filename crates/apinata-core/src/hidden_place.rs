//! Finds a hidden character in a resolved URL or header and names the variable it came from.
//! Every place of a send reports through one [`HiddenScan`], which lists a bounded number.

use std::collections::HashSet;
use std::fmt;

use crate::hidden_char::{display_safe, is_direction_control, standalone_hidden};
use crate::interpolate::{Vars, literal_text, lookup, placeholders};
use crate::js;
use crate::resolve::Warning;

/// Where in a resolved request a hidden character sits. A header is named as the request
/// file spells it, or not at all (`None`) when its name holds a secret.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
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
            Some(label) => write!(f, "the {part} of header \"{}\"", Shown(label)),
            None => write!(f, "the {part} of a header whose name holds a secret"),
        }
    }
}

/// The most characters of a label a warning shows; a longer one ends in an ellipsis.
const MAX_LABEL_CHARS: usize = 64;

/// A label as a warning prints it: made visible, then cut by char so a long name cannot
/// bury the line.
struct Shown<'a>(&'a str);

impl fmt::Display for Shown<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let safe = display_safe(self.0);
        match safe.char_indices().nth(MAX_LABEL_CHARS) {
            None => f.write_str(&safe),
            Some(_) => {
                let cut = safe.char_indices().nth(MAX_LABEL_CHARS - 1);
                let end = cut.map_or(safe.len(), |(at, _)| at);
                write!(f, "{}\u{2026}", &safe[..end])
            }
        }
    }
}

/// The most variables followed while looking for the one that holds a character.
const MAX_FOLLOWED: usize = 64;

/// One place of a resolved request that holds a hidden character, and what is known of it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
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

/// Which hidden characters a place is checked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HiddenClass {
    /// Every character that stands alone, as an editor marks them.
    All,
    /// Only the direction controls, for free text where the others are ordinary.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "no free-text place reports yet")
    )]
    Direction,
}

/// The most places one send lists; the rest are counted in one closing warning.
pub(crate) const MAX_HIDDEN_PLACES: usize = 8;

/// Collects the hidden-character findings of one send. A place is only built once its text
/// holds such a character, so a clean send allocates nothing here.
pub(crate) struct HiddenScan<'a> {
    vars: &'a Vars,
    found: Vec<HiddenFinding>,
}

impl<'a> HiddenScan<'a> {
    pub(crate) fn new(vars: &'a Vars) -> Self {
        HiddenScan {
            vars,
            found: Vec::new(),
        }
    }

    /// Records `resolved` when it holds a character of `class`. `written` are the texts
    /// before interpolation, searched in order for the variable to name.
    pub(crate) fn check(
        &mut self,
        place: impl FnOnce() -> HiddenPlace,
        resolved: &str,
        written: &[&str],
        class: HiddenClass,
    ) {
        let Some((code_point, more)) = first_hidden(resolved, class) else {
            return;
        };
        self.found.push(HiddenFinding {
            place: place(),
            code_point,
            more,
            variable: source_variable(code_point, written, self.vars),
        });
    }

    /// The warnings of the send, in the order checked: each finding masked against `secrets`,
    /// repeats dropped, the first [`MAX_HIDDEN_PLACES`] listed and the rest counted.
    pub(crate) fn finish(self, secrets: &[String]) -> Vec<Warning> {
        let mut seen = HashSet::new();
        let mut listed = Vec::new();
        let mut omitted = 0;
        for mut finding in self.found {
            finding.mask(secrets);
            if seen.contains(&finding) {
                continue;
            }
            if listed.len() < MAX_HIDDEN_PLACES {
                seen.insert(finding.clone());
                listed.push(Warning::HiddenCharacter(Box::new(finding)));
            } else {
                seen.insert(finding);
                omitted += 1;
            }
        }
        if omitted > 0 {
            listed.push(Warning::HiddenCharactersOmitted(omitted));
        }
        listed
    }
}

/// The hidden characters of `text` that stand alone, in order.
fn hidden_chars(text: &str) -> impl Iterator<Item = char> {
    standalone_hidden(text).map(|found| found.c)
}

/// The first character of `class` in `text` and how many more follow it.
fn first_hidden(text: &str, class: HiddenClass) -> Option<(char, usize)> {
    fn counted(mut found: impl Iterator<Item = char>) -> Option<(char, usize)> {
        let first = found.next()?;
        Some((first, found.count()))
    }
    match class {
        HiddenClass::All => counted(hidden_chars(text)),
        HiddenClass::Direction => counted(text.chars().filter(|c| is_direction_control(*c))),
    }
}

/// The variable whose own text holds `c` standing alone, for the first of the `written` texts
/// that accounts for it. `None` when that text holds it literally or none of them leads to it.
fn source_variable(c: char, written: &[&str], vars: &Vars) -> Option<String> {
    for text in written {
        if holds_alone(text, c) {
            return None;
        }
        if let Some(name) = variable_behind(c, text, vars) {
            return Some(name);
        }
    }
    None
}

/// Whether the literal text of `text`, its placeholders aside, holds `c` standing alone.
fn holds_alone(text: &str, c: char) -> bool {
    hidden_chars(&literal_text(text)).any(|found| found == c)
}

/// The variable whose own text holds `c` standing alone, reached from the placeholders of
/// `written` breadth first.
fn variable_behind(c: char, written: &str, vars: &Vars) -> Option<String> {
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
        if holds_alone(&text, c) {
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
    use super::{HiddenClass, HiddenPlace, HiddenScan, source_variable};
    use crate::interpolate::Vars;
    use serde_json::json;
    use std::cell::Cell;

    fn vars(value: serde_json::Value) -> Vars {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn variables_that_name_each_other_end_the_search() {
        let vars = vars(json!({ "a": "{{b}}", "b": "{{a}}" }));
        assert_eq!(source_variable('\u{202e}', &["{{a}}"], &vars), None);
    }

    #[test]
    fn a_joiner_bound_into_a_word_is_not_taken_for_the_one_standing_alone() {
        let persian = "\u{0645}\u{06cc}\u{200c}\u{062e}";
        let vars = vars(json!({ "a": persian, "b": "\u{200c}x" }));
        assert_eq!(
            source_variable('\u{200c}', &["{{a}}{{b}}"], &vars).as_deref(),
            Some("b")
        );
        let written = format!("{persian}{{{{b}}}}");
        assert_eq!(
            source_variable('\u{200c}', &[&written], &vars).as_deref(),
            Some("b")
        );
    }

    #[test]
    fn a_path_into_an_object_is_named_as_the_placeholder_wrote_it() {
        let vars = vars(json!({ "user": { "name": "a\u{200b}b" } }));
        assert_eq!(
            source_variable('\u{200b}', &["x {{user.name}}"], &vars).as_deref(),
            Some("user.name")
        );
    }

    #[test]
    fn a_clean_text_never_builds_its_place() {
        let vars = vars(json!({ "a": "plain" }));
        let built = Cell::new(0);
        let place = || {
            built.set(built.get() + 1);
            HiddenPlace::HeaderValue(Some("X-A".to_owned()))
        };
        let mut scan = HiddenScan::new(&vars);
        // Persian with its non-joiner is ordinary text, so it counts as clean too.
        for text in ["plain", "", "\u{0645}\u{06cc}\u{200c}\u{062e}"] {
            scan.check(place, text, &["{{a}}"], HiddenClass::All);
            scan.check(place, text, &["{{a}}"], HiddenClass::Direction);
        }
        assert_eq!(built.get(), 0);
        assert_eq!(scan.found.capacity(), 0);
        assert_eq!(scan.finish(&[]), []);
        let mut scan = HiddenScan::new(&vars);
        scan.check(place, "a\u{200b}b", &[], HiddenClass::All);
        assert_eq!(built.get(), 1);
        assert_eq!(scan.finish(&[]).len(), 1);
    }

    #[test]
    fn the_direction_class_reports_only_direction_controls() {
        let vars = vars(json!({}));
        let mut scan = HiddenScan::new(&vars);
        // A zero-width space, a right-to-left mark and a byte order mark are ordinary there.
        let text = "a\u{200b}b\u{200f}c\u{feff}";
        scan.check(|| HiddenPlace::Url, text, &[], HiddenClass::Direction);
        assert_eq!(scan.finish(&[]), []);
        let mut scan = HiddenScan::new(&vars);
        let text = "a\u{200b}b\u{202e}c\u{2066}";
        scan.check(|| HiddenPlace::Url, text, &[], HiddenClass::Direction);
        let shown: Vec<String> = scan.finish(&[]).iter().map(ToString::to_string).collect();
        assert_eq!(shown, ["hidden character U+202E and 1 more in the URL"]);
    }

    #[test]
    fn the_variable_is_searched_for_in_every_written_text() {
        let vars = vars(json!({ "id": "4\u{200b}2", "host": "x.test" }));
        let written = ["http://{{host}}/users/:id", "{{id}}"];
        assert_eq!(
            source_variable('\u{200b}', &written, &vars).as_deref(),
            Some("id")
        );
        let written = ["http://{{host}}/users/:id", "4\u{200b}{{id}}"];
        assert_eq!(source_variable('\u{200b}', &written, &vars), None);
        // The URL's own variable is named even when a later text holds the character itself.
        let written = ["http://x.test/{{id}}/:n", "4\u{200b}"];
        assert_eq!(
            source_variable('\u{200b}', &written, &vars).as_deref(),
            Some("id")
        );
    }
}
