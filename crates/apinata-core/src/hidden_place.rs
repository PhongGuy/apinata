//! Finds a hidden character in a place of a resolved request and names the variable it came from.
//! Every place of a send reports through one [`HiddenScan`], which lists a bounded number.

use std::collections::HashSet;
use std::fmt;
use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher, Hash};

use crate::hidden_char::{display_safe, is_direction_control, standalone_hidden};
use crate::interpolate::{Vars, literal_text, lookup, placeholders};
use crate::js;
use crate::resolve::Warning;

/// Where in a resolved request a hidden character sits. A header or a form field is named as
/// the request file spells it, or not at all (`None`) when its name holds a secret.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum HiddenPlace {
    /// The URL as interpolated, before it is parsed.
    Url,
    /// The name of this header.
    HeaderName(Option<String>),
    /// The value of this header.
    HeaderValue(Option<String>),
    /// The name of this form or multipart field.
    FieldName(Option<String>),
    /// The text value of this form or multipart field.
    FieldValue(Option<String>),
    /// The path of a file this multipart field sends.
    FieldFile(Option<String>),
    /// A text body, or a GraphQL query with its variables.
    Body,
    /// An auth input, named by its field from a fixed list and never by what it holds.
    Auth(&'static str),
    /// A place of a request a script sent itself, which has no file to name a variable from.
    ScriptSend(Box<HiddenPlace>),
    /// A place of a request a script ran from the collection, named by its path in it or
    /// not at all (`None`) when the path holds a secret.
    RanRequest {
        /// The request's path in the collection.
        path: Option<String>,
        /// Where in that request the character sits.
        inner: Box<HiddenPlace>,
    },
}

impl HiddenPlace {
    /// Drops a header or field label that holds any of `secrets`, so the place is named
    /// without it.
    pub(crate) fn mask(&mut self, secrets: &[String]) {
        let leaks =
            |label: &String| (secrets.iter()).any(|s| !s.is_empty() && label.contains(s.as_str()));
        let label = match self {
            HiddenPlace::HeaderName(label)
            | HiddenPlace::HeaderValue(label)
            | HiddenPlace::FieldName(label)
            | HiddenPlace::FieldValue(label)
            | HiddenPlace::FieldFile(label) => label,
            HiddenPlace::Url | HiddenPlace::Body | HiddenPlace::Auth(_) => return,
            HiddenPlace::ScriptSend(inner) => return inner.mask(secrets),
            HiddenPlace::RanRequest { path, inner } => {
                inner.mask(secrets);
                path
            }
        };
        if label.as_ref().is_some_and(leaks) {
            *label = None;
        }
    }
}

impl fmt::Display for HiddenPlace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (part, kind, label) = match self {
            HiddenPlace::Url => return f.write_str("the URL"),
            HiddenPlace::Body => return f.write_str("the body"),
            HiddenPlace::Auth(field) => return write!(f, "the {field}"),
            HiddenPlace::ScriptSend(inner) => {
                return write!(f, "{inner} of a request a script sent");
            }
            HiddenPlace::RanRequest { path, inner } => {
                return match (path, inner.as_ref()) {
                    (Some(path), HiddenPlace::ScriptSend(sent)) => {
                        let path = Shown(path);
                        write!(
                            f,
                            "{sent} of a request the scripts of request \"{path}\" sent"
                        )
                    }
                    (Some(path), inner) => {
                        write!(
                            f,
                            "{inner} of request \"{}\" that a script ran",
                            Shown(path)
                        )
                    }
                    // With no request to name, a send of its scripts reads as any script's.
                    (None, HiddenPlace::ScriptSend(_)) => write!(f, "{inner}"),
                    (None, inner) => write!(f, "{inner} of a request a script ran"),
                };
            }
            HiddenPlace::HeaderName(label) => ("name", "header", label),
            HiddenPlace::HeaderValue(label) => ("value", "header", label),
            HiddenPlace::FieldName(label) => ("name", "form field", label),
            HiddenPlace::FieldValue(label) => ("value", "form field", label),
            HiddenPlace::FieldFile(label) => ("file path", "form field", label),
        };
        match label {
            Some(label) => write!(f, "the {part} of {kind} \"{}\"", Shown(label)),
            None => write!(f, "the {part} of a {kind} whose name holds a secret"),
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
        let safe = one_line(self.0);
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

/// `text` as a warning quotes it: hidden characters made visible, a line break or other
/// control drawn as U+FFFD, and a quote or backslash escaped, so a name a script or a file
/// chose can neither end its quotes nor start a line that reads as another warning.
fn one_line(text: &str) -> String {
    let mut shown = String::with_capacity(text.len());
    for c in display_safe(text).chars() {
        match c {
            '"' | '\\' => shown.extend(['\\', c]),
            c if c.is_control() => shown.push('\u{fffd}'),
            c => shown.push(c),
        }
    }
    shown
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
    /// Drops the place's label and the variable name when either spells one of `secrets`,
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
            Some(name) => write!(f, ", from variable \"{}\"", one_line(name)),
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

/// The finding for `text` of a request a script sent, when it holds a character of `class`.
/// Such text is built at run time, so no variable is named.
pub(crate) fn script_send_finding(
    place: impl FnOnce() -> HiddenPlace,
    text: &str,
    class: HiddenClass,
) -> Option<HiddenFinding> {
    let (code_point, more) = first_hidden(text, class)?;
    Some(HiddenFinding {
        place: HiddenPlace::ScriptSend(Box::new(place())),
        code_point,
        more,
        variable: None,
    })
}

/// What the scripts of one row found in the requests they sent and ran. It keeps the first
/// [`MAX_HIDDEN_PLACES`] distinct findings and only a hash of each later one, so a script
/// that loops costs eight bytes per new place and nothing per repeat.
#[derive(Default)]
pub(crate) struct HiddenSink {
    listed: Vec<HiddenFinding>,
    omitted_seen: HashSet<u64>,
}

impl HiddenSink {
    /// Keeps `finding` unless it is known already.
    pub(crate) fn record(&mut self, finding: HiddenFinding) {
        if self.listed.contains(&finding) {
            return;
        }
        if self.listed.len() < MAX_HIDDEN_PLACES {
            self.listed.push(finding);
        } else {
            self.omitted_seen.insert(hash_of(&finding));
        }
    }

    /// Takes the hidden-character warnings of the row of the request at `path`, which a
    /// script ran. A finding the row took from a request run deeper keeps that request's
    /// name, so only the innermost one is named. The places the row counted without
    /// listing are counted once per `path`, however often it is run.
    pub(crate) fn absorb(&mut self, path: &str, warnings: &[Warning]) {
        for warning in warnings {
            match warning {
                Warning::HiddenCharacter(finding) => {
                    let mut finding = finding.as_ref().clone();
                    if !matches!(finding.place, HiddenPlace::RanRequest { .. }) {
                        finding.place = HiddenPlace::RanRequest {
                            path: Some(path.to_owned()),
                            inner: Box::new(finding.place),
                        };
                    }
                    self.record(finding);
                }
                Warning::HiddenCharactersOmitted(count) => {
                    let unlisted = (0..*count).map(|nth| hash_of(&("unlisted", path, nth)));
                    self.omitted_seen.extend(unlisted);
                }
                _ => {}
            }
        }
    }

    /// Takes on what `earlier` holds, for a row whose phases ran on two hosts. The findings
    /// are masked against `secrets`, what the earlier host's scripts read, which the later
    /// host never learns.
    pub(crate) fn adopt(&mut self, earlier: &HiddenSink, secrets: &[String]) {
        for finding in &earlier.listed {
            let mut finding = finding.clone();
            finding.mask(secrets);
            self.record(finding);
        }
        self.omitted_seen.extend(&earlier.omitted_seen);
    }

    /// Adds what the sink holds to `warnings`, the row's own: each finding masked against
    /// `secrets`, repeats dropped, the row kept to [`MAX_HIDDEN_PLACES`] with its own places
    /// first, and everything unlisted counted in the row's one closing warning.
    pub(crate) fn report(&self, warnings: &mut Vec<Warning>, secrets: &[String]) {
        let mut seen: HashSet<HiddenFinding> = (warnings.iter())
            .filter_map(|warning| match warning {
                Warning::HiddenCharacter(finding) => Some(finding.as_ref().clone()),
                _ => None,
            })
            .collect();
        let mut omitted = self.omitted_seen.len();
        for finding in &self.listed {
            let mut finding = finding.clone();
            finding.mask(secrets);
            if seen.contains(&finding) {
                continue;
            }
            if seen.len() < MAX_HIDDEN_PLACES {
                warnings.push(Warning::HiddenCharacter(Box::new(finding.clone())));
            } else {
                omitted += 1;
            }
            seen.insert(finding);
        }
        if omitted == 0 {
            return;
        }
        let counted = warnings.iter_mut().find_map(|warning| match warning {
            Warning::HiddenCharactersOmitted(count) => Some(count),
            _ => None,
        });
        match counted {
            Some(count) => *count += omitted,
            None => warnings.push(Warning::HiddenCharactersOmitted(omitted)),
        }
    }
}

/// A 64-bit hash of `value`, the same for equal values throughout the process.
fn hash_of(value: &impl Hash) -> u64 {
    BuildHasherDefault::<DefaultHasher>::default().hash_one(value)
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
        HiddenClass::Direction => counted(direction_controls(text)),
    }
}

/// The direction controls of `text`, in order. All nine start with the byte `E2`, which
/// starts nothing shorter, so the text is searched by byte and clean text is never decoded.
fn direction_controls(text: &str) -> impl Iterator<Item = char> {
    let bytes = text.as_bytes();
    let mut from = 0;
    std::iter::from_fn(move || {
        loop {
            let lead = from + bytes.get(from..)?.iter().position(|b| *b == 0xe2)?;
            from = lead + 1;
            let candidate = matches!(
                (bytes.get(lead + 1), bytes.get(lead + 2)),
                (Some(0x80), Some(0xaa..=0xae)) | (Some(0x81), Some(0xa6..=0xa9))
            );
            let found = candidate.then(|| text[lead..].chars().next()).flatten();
            if let Some(c) = found.filter(|c| is_direction_control(*c)) {
                return Some(c);
            }
        }
    })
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
    let literal = literal_text(text);
    // A direction control is a cluster of its own wherever it sits, so a long body that
    // holds one is searched and not segmented.
    if is_direction_control(c) {
        return literal.contains(c);
    }
    hidden_chars(&literal).any(|found| found == c)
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
    use super::{
        HiddenClass, HiddenFinding, HiddenPlace, HiddenScan, HiddenSink, MAX_HIDDEN_PLACES,
        script_send_finding, source_variable,
    };
    use crate::interpolate::Vars;
    use crate::resolve::Warning;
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
    fn the_byte_search_finds_exactly_the_direction_controls() {
        use super::direction_controls;
        use crate::hidden_char::is_direction_control;
        // Every scalar value on its own, between two-byte neighbours and at the very end.
        for c in (0..=0x10ffff).filter_map(char::from_u32) {
            let wanted: Vec<char> = Some(c)
                .filter(|c| is_direction_control(*c))
                .into_iter()
                .collect();
            for text in [
                format!("{c}"),
                format!("\u{e9}{c}\u{e9}"),
                format!("\u{2028}{c}"),
            ] {
                let found: Vec<char> = direction_controls(&text).collect();
                assert_eq!(found, wanted, "U+{:04X}", u32::from(c));
            }
        }
        let found: String = direction_controls("\u{202e}a\u{200d}\u{2066}\u{2069}\u{e2}").collect();
        assert_eq!(found, "\u{202e}\u{2066}\u{2069}");
        assert_eq!(direction_controls("").next(), None);
    }

    #[test]
    fn a_direction_control_stands_alone_next_to_anything() {
        use super::{hidden_chars, holds_alone};
        // After a letter, before a combining mark, inside an emoji sequence and a joined word.
        let around = [
            ("a", "b"),
            ("e", "\u{301}"),
            ("\u{1f468}\u{200d}", "\u{200d}\u{1f469}"),
            ("\u{0645}\u{06cc}\u{200c}", "\u{062e}"),
            ("", ""),
        ];
        for c in ('\u{202a}'..='\u{202e}').chain('\u{2066}'..='\u{2069}') {
            for (before, after) in around {
                let text = format!("{before}{c}{after}");
                assert!(hidden_chars(&text).any(|found| found == c), "{text:?}");
                assert!(holds_alone(&text, c), "{text:?}");
                assert!(!holds_alone(&format!("{before}{after}{{{{v}}}}"), c));
            }
        }
    }

    #[test]
    fn a_field_label_that_holds_a_secret_is_dropped_and_an_auth_place_has_none() {
        let secrets = ["TOPSECRET9".to_owned()];
        for make in [
            HiddenPlace::FieldName,
            HiddenPlace::FieldValue,
            HiddenPlace::FieldFile,
        ] {
            let mut place = make(Some("x-TOPSECRET9".to_owned()));
            place.mask(&secrets);
            assert_eq!(place, make(None));
            assert!(
                place
                    .to_string()
                    .ends_with("of a form field whose name holds a secret")
            );
            let mut place = make(Some("plain".to_owned()));
            place.mask(&secrets);
            assert_eq!(place, make(Some("plain".to_owned())));
        }
        let mut place = HiddenPlace::Auth("password of basic auth");
        place.mask(&secrets);
        assert_eq!(place.to_string(), "the password of basic auth");
        assert_eq!(HiddenPlace::Body.to_string(), "the body");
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

    /// A zero-width space in the value of script-sent header `name`.
    fn sent_header(name: &str) -> HiddenFinding {
        let place = || HiddenPlace::HeaderValue(Some(name.to_owned()));
        script_send_finding(place, "v\u{200b}", HiddenClass::All).expect("found")
    }

    fn ran(path: Option<&str>, inner: HiddenPlace) -> HiddenPlace {
        HiddenPlace::RanRequest {
            path: path.map(str::to_owned),
            inner: Box::new(inner),
        }
    }

    fn shown(warnings: &[Warning]) -> Vec<String> {
        warnings.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn a_script_send_checks_a_body_for_direction_controls_only() {
        let body = || HiddenPlace::Body;
        assert_eq!(
            script_send_finding(body, "a\u{200b}b", HiddenClass::Direction),
            None
        );
        let found = script_send_finding(body, "a\u{202e}b\u{2066}", HiddenClass::Direction);
        let found = found.expect("found");
        assert_eq!((found.code_point, found.more), ('\u{202e}', 1));
        assert_eq!(found.variable, None);
        assert_eq!(
            found.to_string(),
            "hidden character U+202E and 1 more in the body of a request a script sent"
        );
    }

    #[test]
    fn a_ran_request_is_named_by_its_path_or_not_at_all() {
        let sent = HiddenPlace::ScriptSend(Box::new(HiddenPlace::Url));
        for (place, text) in [
            (
                ran(Some("users/get.yml"), HiddenPlace::Url),
                "the URL of request \"users/get.yml\" that a script ran",
            ),
            (
                ran(Some("users/get.yml"), sent.clone()),
                "the URL of a request the scripts of request \"users/get.yml\" sent",
            ),
            (
                ran(None, HiddenPlace::Url),
                "the URL of a request a script ran",
            ),
            (ran(None, sent), "the URL of a request a script sent"),
        ] {
            assert_eq!(place.to_string(), text);
        }
        let long = ran(Some(&"p".repeat(100)), HiddenPlace::Body);
        let cut = format!("{}\u{2026}", "p".repeat(63));
        assert_eq!(
            long.to_string(),
            format!("the body of request \"{cut}\" that a script ran")
        );
    }

    #[test]
    fn masking_reaches_the_path_and_the_label_inside_a_wrapper() {
        let secrets = ["TOPSECRET".to_owned()];
        let label = || Some("X-TOPSECRET".to_owned());
        let mut place = ran(
            Some("a/TOPSECRET.yml"),
            HiddenPlace::ScriptSend(Box::new(HiddenPlace::HeaderName(label()))),
        );
        place.mask(&secrets);
        let bare = HiddenPlace::ScriptSend(Box::new(HiddenPlace::HeaderName(None)));
        assert_eq!(place, ran(None, bare));
        assert!(!format!("{place} {place:?}").contains("TOPSECRET"));
        let mut kept = ran(Some("a/b.yml"), HiddenPlace::FieldValue(label()));
        kept.mask(&secrets);
        assert_eq!(kept, ran(Some("a/b.yml"), HiddenPlace::FieldValue(None)));
    }

    #[test]
    fn the_sink_lists_each_place_once_and_counts_past_the_limit_without_repeats() {
        let mut sink = HiddenSink::default();
        for _round in 0..3 {
            for i in 0..20 {
                sink.record(sent_header(&format!("X-{i}")));
            }
        }
        assert_eq!(sink.listed.len(), MAX_HIDDEN_PLACES);
        assert_eq!(sink.omitted_seen.len(), 12);
        let mut warnings = vec![Warning::EncodeUrlIgnored];
        sink.report(&mut warnings, &[]);
        assert_eq!(warnings.len(), 10);
        assert_eq!(warnings[9], Warning::HiddenCharactersOmitted(12));
    }

    #[test]
    fn the_rows_own_places_fill_the_limit_first_and_its_closing_count_grows() {
        let vars = Vars::default();
        let mut own = HiddenScan::new(&vars);
        for i in 0..10 {
            let place = || HiddenPlace::HeaderValue(Some(format!("X-{i}")));
            own.check(place, "a\u{200b}", &[], HiddenClass::All);
        }
        let mut warnings = own.finish(&[]);
        let before = shown(&warnings);
        let mut sink = HiddenSink::default();
        sink.record(sent_header("X-S"));
        sink.report(&mut warnings, &[]);
        assert_eq!(shown(&warnings)[..8], before[..8]);
        assert_eq!(warnings[8], Warning::HiddenCharactersOmitted(3));
        assert_eq!(warnings.len(), 9);
    }

    #[test]
    fn labels_that_read_the_same_once_masked_are_reported_once() {
        let mut sink = HiddenSink::default();
        sink.record(sent_header("X-TOPSECRET-a"));
        sink.record(sent_header("X-TOPSECRET-b"));
        let mut warnings = Vec::new();
        sink.report(&mut warnings, &["TOPSECRET".to_owned()]);
        assert_eq!(
            shown(&warnings),
            [
                "hidden character U+200B in the value of a header whose name holds a secret of a request a script sent"
            ]
        );
    }

    #[test]
    fn absorbing_a_row_names_its_request_once_and_counts_its_unlisted_places_once() {
        let url = HiddenFinding {
            place: HiddenPlace::Url,
            code_point: '\u{200b}',
            more: 0,
            variable: Some("id".to_owned()),
        };
        let deeper = HiddenFinding {
            place: ran(Some("deep/b.yml"), HiddenPlace::Body),
            ..url.clone()
        };
        let row = [
            Warning::HiddenCharacter(Box::new(url)),
            Warning::HiddenCharacter(Box::new(deeper)),
            Warning::EncodeUrlIgnored,
            Warning::HiddenCharactersOmitted(4),
        ];
        let mut sink = HiddenSink::default();
        for _ in 0..5 {
            sink.absorb("a.yml", &row);
        }
        let mut warnings = Vec::new();
        sink.report(&mut warnings, &[]);
        assert_eq!(
            shown(&warnings),
            [
                "hidden character U+200B in the URL of request \"a.yml\" that a script ran, from variable \"id\"",
                "hidden character U+200B in the body of request \"deep/b.yml\" that a script ran, from variable \"id\"",
                "hidden characters in 4 more places are not listed",
            ]
        );
        // The same count from another request is four more places.
        sink.absorb("c.yml", &row[3..]);
        let mut warnings = Vec::new();
        sink.report(&mut warnings, &[]);
        assert_eq!(warnings[2], Warning::HiddenCharactersOmitted(8));
    }

    #[test]
    fn a_label_is_quoted_on_one_line() {
        let place = HiddenPlace::HeaderName(Some("a\"b\nc\\d\te\u{202e}".to_owned()));
        assert_eq!(
            place.to_string(),
            "the name of header \"a\\\"b\u{fffd}c\\\\d\u{fffd}e\u{fffd}\""
        );
        let finding = HiddenFinding {
            place: HiddenPlace::Url,
            code_point: '\u{200b}',
            more: 0,
            variable: Some("a\"\nb".to_owned()),
        };
        assert!(
            finding
                .to_string()
                .ends_with("from variable \"a\\\"\u{fffd}b\"")
        );
    }

    #[test]
    fn adopting_masks_against_what_the_earlier_host_read() {
        let mut earlier = HiddenSink::default();
        earlier.record(sent_header("X-TOPSECRET"));
        let mut later = HiddenSink::default();
        later.adopt(&earlier, &["TOPSECRET".to_owned()]);
        assert!(!format!("{:?}", later.listed).contains("TOPSECRET"));
    }

    #[test]
    fn adopting_an_earlier_sink_keeps_its_places_and_its_count() {
        let mut earlier = HiddenSink::default();
        for i in 0..10 {
            earlier.record(sent_header(&format!("X-{i}")));
        }
        let mut later = HiddenSink::default();
        later.adopt(&earlier, &[]);
        later.record(sent_header("X-0"));
        later.record(sent_header("X-9"));
        let mut warnings = Vec::new();
        later.report(&mut warnings, &[]);
        assert_eq!(warnings.len(), 9);
        assert_eq!(warnings[8], Warning::HiddenCharactersOmitted(2));
    }
}
