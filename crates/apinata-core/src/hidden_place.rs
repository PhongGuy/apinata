//! Finds a hidden character in a place of a resolved request and names the variable it came from.
//! Every place of a send reports through one [`HiddenScan`], which lists a bounded number.

use std::cell::OnceCell;
use std::collections::HashSet;
use std::fmt::{self, Write as _};
use std::hash::{BuildHasher, Hash, RandomState};
use std::sync::OnceLock;

use crate::hidden_char::{display_safe, is_direction_control, standalone_hidden};
use crate::interpolate::{Vars, literal_text, lookup, placeholders};
use crate::js;
use crate::network::PacWarning;
use crate::resolve::Warning;
use crate::secret_names::wide_searched;
use crate::secret_scrub::SCRUBBED;
use crate::session_log::Redactor;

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
    /// The name of this additional parameter of an OAuth 2 token request.
    TokenParamName(Option<String>),
    /// The value of this additional parameter of an OAuth 2 token request.
    TokenParamValue(Option<String>),
    /// The name of this additional parameter of an OAuth 2 authorization request.
    AuthorizeParamName(Option<String>),
    /// The value of this additional parameter of an OAuth 2 authorization request.
    AuthorizeParamValue(Option<String>),
    /// The JSON arguments of an MCP tool call.
    ToolArguments,
    /// The argument values of an MCP prompt get.
    PromptArguments,
    /// A message a session sent: its text, its Socket.IO arguments or its gRPC JSON.
    Message,
    /// The name of a Socket.IO event a session emitted.
    EventName,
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
    /// The label this place is named by, and the place it wraps.
    fn parts_mut(&mut self) -> (Option<&mut Option<String>>, Option<&mut HiddenPlace>) {
        match self {
            HiddenPlace::HeaderName(label)
            | HiddenPlace::HeaderValue(label)
            | HiddenPlace::FieldName(label)
            | HiddenPlace::FieldValue(label)
            | HiddenPlace::FieldFile(label)
            | HiddenPlace::TokenParamName(label)
            | HiddenPlace::TokenParamValue(label)
            | HiddenPlace::AuthorizeParamName(label)
            | HiddenPlace::AuthorizeParamValue(label) => (Some(label), None),
            HiddenPlace::Url
            | HiddenPlace::Body
            | HiddenPlace::Auth(_)
            | HiddenPlace::ToolArguments
            | HiddenPlace::PromptArguments
            | HiddenPlace::Message
            | HiddenPlace::EventName => (None, None),
            HiddenPlace::ScriptSend(inner) => (None, Some(inner)),
            HiddenPlace::RanRequest { path, inner } => (Some(path), Some(inner)),
        }
    }

    /// Drops every label and path that `mask` finds a secret in, so the place is named
    /// without it. A label as long as a finding keeps one may have been cut.
    #[cfg(test)]
    pub(crate) fn mask(&mut self, mask: &LabelMask) {
        self.mask_kept(mask, MAX_LABEL_CHARS);
    }

    /// As [`Self::mask`], for labels that are whole up to `whole` characters.
    fn mask_kept(&mut self, mask: &LabelMask, whole: usize) {
        let (label, inner) = self.parts_mut();
        if let Some(label) = label
            && label
                .as_deref()
                .is_some_and(|label| mask.leaks(label, whole))
        {
            *label = None;
        }
        if let Some(inner) = inner {
            inner.mask_kept(mask, whole);
        }
    }

    /// Cuts every label and path to `chars` characters and one more.
    fn clip(&mut self, chars: usize) {
        let (label, inner) = self.parts_mut();
        if let Some(Some(label)) = label {
            clip(label, chars);
        }
        if let Some(inner) = inner {
            inner.clip(chars);
        }
    }
}

impl fmt::Display for HiddenPlace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (part, article, kind, label) = match self {
            HiddenPlace::Url => return f.write_str("the URL"),
            HiddenPlace::Body => return f.write_str("the body"),
            HiddenPlace::ToolArguments => return f.write_str("the tool arguments"),
            HiddenPlace::PromptArguments => return f.write_str("the prompt arguments"),
            HiddenPlace::Message => return f.write_str("the message"),
            HiddenPlace::EventName => return f.write_str("the event name"),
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
            HiddenPlace::HeaderName(label) => ("name", "a", "header", label),
            HiddenPlace::HeaderValue(label) => ("value", "a", "header", label),
            HiddenPlace::FieldName(label) => ("name", "a", "form field", label),
            HiddenPlace::FieldValue(label) => ("value", "a", "form field", label),
            HiddenPlace::FieldFile(label) => ("file path", "a", "form field", label),
            HiddenPlace::TokenParamName(label) => ("name", "an", "OAuth 2 parameter", label),
            HiddenPlace::TokenParamValue(label) => ("value", "an", "OAuth 2 parameter", label),
            HiddenPlace::AuthorizeParamName(label) => {
                ("name", "an", "OAuth 2 authorization parameter", label)
            }
            HiddenPlace::AuthorizeParamValue(label) => {
                ("value", "an", "OAuth 2 authorization parameter", label)
            }
        };
        match label {
            Some(label) => write!(f, "the {part} of {kind} \"{}\"", Shown(label)),
            None => write!(
                f,
                "the {part} of {article} {kind} whose name holds a secret"
            ),
        }
    }
}

/// The most characters of a label a warning shows; a longer one ends in an ellipsis.
const MAX_LABEL_CHARS: usize = 64;

/// The most characters of a name a sink keeps to judge it by once the row's values are known.
const MAX_KEPT_CHARS: usize = 256;

/// Cuts `label` to one character more than `chars`, which still tells that there was more.
fn clip(label: &mut String, chars: usize) {
    if let Some((end, _)) = label.char_indices().nth(chars + 1) {
        label.truncate(end);
        label.shrink_to_fit();
    }
}

/// A name as a warning quotes it, on one line: hidden characters made visible, a control
/// drawn as U+FFFD and a quote or backslash escaped. A long name is cut between characters,
/// never inside an escape, and ends in an ellipsis.
pub(crate) struct Shown<'a>(pub(crate) &'a str);

impl fmt::Display for Shown<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let safe = display_safe(self.0);
        let width = |c: char| if matches!(c, '"' | '\\') { 2 } else { 1 };
        let whole: usize = safe.chars().map(width).sum();
        let room = match whole > MAX_LABEL_CHARS {
            true => MAX_LABEL_CHARS - 1,
            false => MAX_LABEL_CHARS,
        };
        let mut used = 0;
        for c in safe.chars() {
            used += width(c);
            if used > room {
                break;
            }
            match c {
                '"' | '\\' => {
                    f.write_char('\\')?;
                    f.write_char(c)?;
                }
                c if c.is_control() => f.write_char('\u{fffd}')?,
                c => f.write_char(c)?,
            }
        }
        match whole > MAX_LABEL_CHARS {
            true => f.write_char('\u{2026}'),
            false => Ok(()),
        }
    }
}

/// Decides whether a name spells a secret, raw or in a form a redactor knows it by
/// (percent-encoded, base64, hex). The forms are built when a name is first judged, so a
/// send with nothing to name pays nothing.
pub(crate) struct LabelMask<'a> {
    values: &'a [String],
    redactor: OnceCell<Redactor>,
}

impl<'a> LabelMask<'a> {
    pub(crate) fn new(values: &'a [String]) -> Self {
        LabelMask {
            values,
            redactor: OnceCell::new(),
        }
    }

    /// Whether `label` holds one of the values. A label longer than `whole` characters was
    /// cut, so what it held cannot be told: it leaks whenever there is a value to hold.
    fn leaks(&self, label: &str, whole: usize) -> bool {
        if label.is_empty() || self.values.iter().all(String::is_empty) {
            return false;
        }
        let redactor = self.redactor.get_or_init(|| Redactor::new(self.values));
        redactor.holds(label.as_bytes()) || label.chars().count() > whole
    }
}

/// The values a row's scripts read, then those of `hides`, what the row hides besides, that
/// can stand for a secret inside a name; a short ASCII one is in too many names.
pub(crate) fn label_secrets(read: &[String], hides: &[String]) -> Vec<String> {
    let long = hides.iter().filter(|v| wide_searched(v));
    read.iter().chain(long).cloned().collect()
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
    /// Drops the place's labels and the variable name where `mask` finds a secret, which a
    /// script can put there by naming a header or a variable after a value it read.
    pub(crate) fn mask(&mut self, mask: &LabelMask) {
        self.mask_kept(mask, MAX_LABEL_CHARS);
    }

    /// As [`Self::mask`], for names that are whole up to `whole` characters.
    fn mask_kept(&mut self, mask: &LabelMask, whole: usize) {
        self.place.mask_kept(mask, whole);
        if (self.variable.as_deref()).is_some_and(|name| mask.leaks(name, whole)) {
            self.variable = None;
        }
    }

    /// Cuts the names the finding holds to `chars` characters and one more.
    fn clip(&mut self, chars: usize) {
        self.place.clip(chars);
        if let Some(name) = &mut self.variable {
            clip(name, chars);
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
            Some(name) => write!(f, ", from variable \"{}\"", Shown(name)),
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

/// The most warnings of ran requests one row lists, apart from its hidden-character places.
pub(crate) const MAX_RAN_WARNINGS: usize = 8;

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

    /// The findings as checked, unmasked, for a session to mask once it knows every value.
    pub(crate) fn into_found(self) -> Vec<HiddenFinding> {
        self.found
    }

    /// The warnings of the send, in the order checked: each finding masked against `secrets`,
    /// repeats dropped, the first [`MAX_HIDDEN_PLACES`] listed and the rest counted.
    pub(crate) fn finish(self, secrets: &[String]) -> Vec<Warning> {
        let mask = LabelMask::new(secrets);
        let mut seen = HashSet::new();
        let mut listed = Vec::new();
        let mut omitted = 0;
        for mut finding in self.found {
            finding.mask_kept(&mask, usize::MAX);
            finding.clip(MAX_LABEL_CHARS);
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

/// A part of a request a script sent, with the header's name where it is one.
#[derive(Clone, Copy, Hash)]
pub(crate) enum SentPart<'a> {
    Url,
    Body,
    HeaderName(&'a str),
    HeaderValue(&'a str),
}

/// A hidden character in a part of a request a script sent. It borrows the script's text,
/// so finding one allocates nothing.
#[derive(Clone, Copy)]
pub(crate) struct SentHit<'a> {
    part: SentPart<'a>,
    code_point: char,
    more: usize,
}

impl<'a> SentHit<'a> {
    /// The hit in `text`, the text of `part`. A body is free text, checked for direction
    /// controls only.
    pub(crate) fn of(part: SentPart<'a>, text: &str) -> Option<Self> {
        let class = match part {
            SentPart::Body => HiddenClass::Direction,
            _ => HiddenClass::All,
        };
        let (code_point, more) = first_hidden(text, class)?;
        Some(SentHit {
            part,
            code_point,
            more,
        })
    }

    /// What a sink keeps of the hit: masked by `mask` on the whole name, which is then cut
    /// to what the sink judges again. Such text is built at run time, so no variable is named.
    fn kept(&self, mask: &LabelMask) -> Kept {
        let place = match self.part {
            SentPart::Url => HiddenPlace::Url,
            SentPart::Body => HiddenPlace::Body,
            SentPart::HeaderName(name) => HiddenPlace::HeaderName(Some(name.to_owned())),
            SentPart::HeaderValue(name) => HiddenPlace::HeaderValue(Some(name.to_owned())),
        };
        let mut finding = HiddenFinding {
            place: HiddenPlace::ScriptSend(Box::new(place)),
            code_point: self.code_point,
            more: self.more,
            variable: None,
        };
        finding.mask_kept(mask, usize::MAX);
        finding.clip(MAX_KEPT_CHARS);
        Kept {
            finding,
            whole: MAX_KEPT_CHARS,
        }
    }
}

/// The most places a sink tells apart. Past it a place met again is counted again, which
/// only raises the count of the closing warning.
pub(crate) const MAX_SINK_KEYS: usize = 4096;

/// A finding a sink lists, with the length up to which its names are whole. A name of a
/// script's own send is kept longer than a warning shows, to be judged when the row ends.
#[derive(Debug, Clone, PartialEq)]
struct Kept {
    finding: HiddenFinding,
    whole: usize,
}

impl Kept {
    /// The finding as a row shows it: masked by `mask`, then cut to a warning's length.
    fn shown(&self, mask: &LabelMask) -> HiddenFinding {
        let mut finding = self.finding.clone();
        finding.mask_kept(mask, self.whole);
        finding.clip(MAX_LABEL_CHARS);
        finding
    }
}

/// What the scripts of one row found in the requests they sent and ran: the first
/// [`MAX_HIDDEN_PLACES`] findings and [`MAX_RAN_WARNINGS`] other warnings of ran requests,
/// a count of the others of each, and a bounded set of hashes that keeps a repeat from
/// counting. Its size does not grow with what a script does.
#[derive(Default)]
pub(crate) struct HiddenSink {
    listed: Vec<Kept>,
    seen: HashSet<u64>,
    omitted: usize,
    ran: Vec<Warning>,
    ran_omitted: usize,
}

impl HiddenSink {
    /// Takes the place `key` stands for as `places` places, unless it is known already. The
    /// finding is only built while the list has room for it.
    fn note(&mut self, key: u64, places: usize, build: impl FnOnce() -> Option<Kept>) -> Noted {
        if self.seen.contains(&key) {
            return Noted::Known;
        }
        let noted = match self.seen.len() < MAX_SINK_KEYS {
            true => {
                self.seen.insert(key);
                Noted::New
            }
            false => Noted::Untold,
        };
        let listed = (self.listed.len() < MAX_HIDDEN_PLACES)
            .then(build)
            .flatten();
        match listed {
            // Two names can mask to one finding, which takes one place of the list.
            Some(kept) if self.listed.contains(&kept) => {}
            Some(kept) => self.listed.push(kept),
            None => self.omitted = self.omitted.saturating_add(places),
        }
        noted
    }

    /// Takes the findings of one message a session sent and returns the warnings it shows:
    /// each masked against `secrets`, only those new to the session listed, at most
    /// [`MAX_HIDDEN_PLACES`], and those it can no longer tell apart counted in one line.
    pub(crate) fn note_message(
        &mut self,
        found: &[HiddenFinding],
        secrets: &[String],
    ) -> Vec<Warning> {
        if found.is_empty() {
            return Vec::new();
        }
        let mask = LabelMask::new(secrets);
        let mut listed = Vec::new();
        let mut omitted = 0usize;
        for finding in found {
            let mut finding = finding.clone();
            finding.mask_kept(&mask, usize::MAX);
            finding.clip(MAX_LABEL_CHARS);
            let key = hash_of(&("message", &finding));
            let kept = || {
                Some(Kept {
                    finding: finding.clone(),
                    whole: MAX_LABEL_CHARS,
                })
            };
            match self.note(key, 1, kept) {
                Noted::Known => {}
                Noted::New if listed.len() < MAX_HIDDEN_PLACES => {
                    listed.push(Warning::HiddenCharacter(Box::new(finding)));
                }
                Noted::New | Noted::Untold => omitted += 1,
            }
        }
        if omitted > 0 {
            listed.push(Warning::HiddenCharactersOmitted(omitted));
        }
        listed
    }

    /// Takes the warning `key` stands for as `count` warnings, unless it is known already,
    /// listing it while the ran warnings have room. One warning can arrive under two keys
    /// (wrapped here and lifted from deeper), so it is built even when the list is full.
    fn note_ran(&mut self, key: u64, count: usize, build: impl FnOnce() -> Option<Warning>) {
        if self.seen.contains(&key) {
            return;
        }
        if self.seen.len() < MAX_SINK_KEYS {
            self.seen.insert(key);
        }
        match build() {
            Some(warning) if self.ran.contains(&warning) => {}
            Some(warning) if self.ran.len() < MAX_RAN_WARNINGS => self.ran.push(warning),
            _ => self.ran_omitted = self.ran_omitted.saturating_add(count),
        }
    }

    /// Takes a hit in a request a script sent.
    pub(crate) fn note_sent(&mut self, hit: SentHit<'_>, mask: &LabelMask) {
        let key = hash_of(&("sent", hit.part, hit.code_point, hit.more));
        self.note(key, 1, || Some(hit.kept(mask)));
    }

    /// Takes the warnings of the row of the request at `path`, which a script ran. A warning
    /// from a request run deeper keeps that request's name. What the row counted without
    /// listing is counted once for each row of `path` that listed other warnings or gave
    /// another count.
    pub(crate) fn absorb(&mut self, path: &str, warnings: &[Warning]) {
        // What the row lists tells one run from another, so only a repeated row is one set.
        let listed: Vec<&HiddenFinding> = (warnings.iter())
            .filter_map(|warning| match warning {
                Warning::HiddenCharacter(finding) => Some(finding.as_ref()),
                _ => None,
            })
            .collect();
        let ran: Vec<&Warning> = (warnings.iter())
            .filter(|warning| !is_hidden(warning))
            .filter(|warning| !matches!(warning, Warning::RanRequestWarningsOmitted(_)))
            .collect();
        for warning in warnings {
            match warning {
                Warning::HiddenCharacter(finding) => {
                    let deeper = matches!(finding.place, HiddenPlace::RanRequest { .. });
                    let key = match deeper {
                        true => hash_of(&("ran", finding)),
                        false => hash_of(&("ran", path, finding)),
                    };
                    self.note(key, 1, || {
                        let mut finding = finding.as_ref().clone();
                        if !deeper {
                            finding.place = HiddenPlace::RanRequest {
                                path: Some(path.to_owned()),
                                inner: Box::new(finding.place),
                            };
                        }
                        finding.clip(MAX_LABEL_CHARS);
                        Some(Kept {
                            finding,
                            whole: MAX_LABEL_CHARS,
                        })
                    });
                }
                Warning::HiddenCharactersOmitted(count) => {
                    self.note(hash_of(&("unlisted", path, &listed, count)), *count, || {
                        None
                    });
                }
                Warning::RanRequestWarningsOmitted(count) => {
                    let key = hash_of(&("ran-unlisted", path, &ran, count));
                    self.note_ran(key, *count, || None);
                }
                // Lifted from deeper, it already names the request that gave it.
                Warning::RanRequest { .. } => {
                    let key = hash_of(&("ran-warn", warning));
                    self.note_ran(key, 1, || Some(ran_clipped(warning.clone())));
                }
                _ => {
                    let key = hash_of(&("ran-warn", path, warning));
                    self.note_ran(key, 1, || {
                        Some(ran_clipped(Warning::RanRequest {
                            path: Some(path.into()),
                            warning: Box::new(warning.clone()),
                        }))
                    });
                }
            }
        }
    }

    /// Takes on what `earlier` holds, for a row whose phases ran on two hosts. The findings
    /// are masked by `mask`, made of what the earlier host's scripts read, which the later
    /// host never learns.
    pub(crate) fn adopt(&mut self, earlier: &HiddenSink, mask: &LabelMask) {
        for kept in &earlier.listed {
            let mut kept = kept.clone();
            kept.finding.mask_kept(mask, kept.whole);
            // Places the earlier reads mask alike take one line, as in `note`.
            if self.listed.contains(&kept) {
                continue;
            }
            match self.listed.len() < MAX_HIDDEN_PLACES {
                true => self.listed.push(kept),
                false => self.omitted = self.omitted.saturating_add(1),
            }
        }
        for warning in &earlier.ran {
            let warning = ran_masked(warning, mask);
            if self.ran.contains(&warning) {
                continue;
            }
            match self.ran.len() < MAX_RAN_WARNINGS {
                true => self.ran.push(warning),
                false => self.ran_omitted = self.ran_omitted.saturating_add(1),
            }
        }
        let room = MAX_SINK_KEYS.saturating_sub(self.seen.len());
        self.seen.extend(earlier.seen.iter().take(room));
        self.omitted = self.omitted.saturating_add(earlier.omitted);
        self.ran_omitted = self.ran_omitted.saturating_add(earlier.ran_omitted);
    }

    /// Adds what the sink holds to `warnings`, the row's own: each finding masked by `mask`,
    /// repeats dropped, the row kept to [`MAX_HIDDEN_PLACES`] with its own places first, and
    /// everything unlisted counted in the row's one closing warning.
    pub(crate) fn report(&self, warnings: &mut Vec<Warning>, mask: &LabelMask) {
        let mut seen: HashSet<HiddenFinding> = (warnings.iter())
            .filter_map(|warning| match warning {
                Warning::HiddenCharacter(finding) => Some(finding.as_ref().clone()),
                _ => None,
            })
            .collect();
        let mut omitted = self.omitted;
        for kept in &self.listed {
            let finding = kept.shown(mask);
            if seen.contains(&finding) {
                continue;
            }
            if seen.len() < MAX_HIDDEN_PLACES {
                warnings.push(Warning::HiddenCharacter(Box::new(finding.clone())));
            } else {
                omitted = omitted.saturating_add(1);
            }
            seen.insert(finding);
        }
        if omitted > 0 {
            let counted = warnings.iter_mut().find_map(|warning| match warning {
                Warning::HiddenCharactersOmitted(count) => Some(count),
                _ => None,
            });
            match counted {
                Some(count) => *count = count.saturating_add(omitted),
                None => warnings.push(Warning::HiddenCharactersOmitted(omitted)),
            }
        }
        self.report_ran(warnings, mask);
    }

    /// As [`Self::report`], for the other warnings of ran requests and their own count.
    fn report_ran(&self, warnings: &mut Vec<Warning>, mask: &LabelMask) {
        let mut listed = (warnings.iter())
            .filter(|warning| matches!(warning, Warning::RanRequest { .. }))
            .count();
        let mut omitted = self.ran_omitted;
        for warning in &self.ran {
            let warning = ran_masked(warning, mask);
            if warnings.contains(&warning) {
                continue;
            }
            if listed < MAX_RAN_WARNINGS {
                warnings.push(warning);
                listed += 1;
            } else {
                omitted = omitted.saturating_add(1);
            }
        }
        if omitted == 0 {
            return;
        }
        let counted = warnings.iter_mut().find_map(|warning| match warning {
            Warning::RanRequestWarningsOmitted(count) => Some(count),
            _ => None,
        });
        match counted {
            Some(count) => *count = count.saturating_add(omitted),
            None => warnings.push(Warning::RanRequestWarningsOmitted(omitted)),
        }
    }
}

/// What a sink made of a place: known already, new to it, or new past what it can tell apart.
enum Noted {
    Known,
    New,
    Untold,
}

fn is_hidden(warning: &Warning) -> bool {
    matches!(
        warning,
        Warning::HiddenCharacter(_) | Warning::HiddenCharactersOmitted(_)
    )
}

/// `warning`, a [`Warning::RanRequest`], with its path cut to what a warning shows and one
/// character more, which still tells that it was cut.
fn ran_clipped(mut warning: Warning) -> Warning {
    if let Warning::RanRequest {
        path: Some(path), ..
    } = &mut warning
    {
        let mut cut = path.to_string();
        clip(&mut cut, MAX_LABEL_CHARS);
        *path = cut.into();
    }
    warning
}

/// `warning`, a [`Warning::RanRequest`], with its path dropped where `mask` finds a secret in
/// it, and a proxy auto-config text, the only free text a warning carries, redacted whole.
fn ran_masked(warning: &Warning, mask: &LabelMask) -> Warning {
    let mut warning = warning.clone();
    let Warning::RanRequest {
        path,
        warning: inner,
    } = &mut warning
    else {
        return warning;
    };
    if path
        .as_deref()
        .is_some_and(|p| mask.leaks(p, MAX_LABEL_CHARS))
    {
        *path = None;
    }
    if let Warning::ProxyAutoConfig(
        PacWarning::Fetch { message: text }
        | PacWarning::Script { message: text }
        | PacWarning::Answer { answer: text },
    ) = inner.as_mut()
        && mask.leaks(text, usize::MAX)
    {
        *text = SCRUBBED.to_owned();
    }
    warning
}

/// A 64-bit hash of `value`, the same for equal values throughout the process. The key is
/// drawn once per process, so no name can be built to collide with another.
fn hash_of(value: &impl Hash) -> u64 {
    static KEY: OnceLock<RandomState> = OnceLock::new();
    KEY.get_or_init(RandomState::new).hash_one(value)
}

/// The hidden characters of `text` that stand alone, in order.
fn hidden_chars(text: &str) -> impl Iterator<Item = char> {
    standalone_hidden(text).map(|found| found.c)
}

/// The first character of `class` in `text` and how many more follow it.
pub(crate) fn first_hidden(text: &str, class: HiddenClass) -> Option<(char, usize)> {
    fn counted(mut found: impl Iterator<Item = char>) -> Option<(char, usize)> {
        let first = found.next()?;
        Some((first, found.count()))
    }
    match class {
        HiddenClass::All => counted(hidden_chars(text)),
        HiddenClass::Direction => counted(direction_controls(text)),
    }
}

/// `text` with every hidden character that stands alone taken out, and nothing else changed.
pub(crate) fn without_hidden(text: &str) -> String {
    let mut kept = String::with_capacity(text.len());
    let mut from = 0;
    for found in standalone_hidden(text) {
        kept.push_str(&text[from..found.at]);
        from = found.at + found.c.len_utf8();
    }
    kept.push_str(&text[from..]);
    kept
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
        HiddenClass, HiddenFinding, HiddenPlace, HiddenScan, HiddenSink, LabelMask,
        MAX_HIDDEN_PLACES, MAX_KEPT_CHARS, MAX_LABEL_CHARS, MAX_RAN_WARNINGS, MAX_SINK_KEYS,
        SentHit, SentPart, label_secrets, source_variable,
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
            place.mask(&LabelMask::new(&secrets));
            assert_eq!(place, make(None));
            assert!(
                place
                    .to_string()
                    .ends_with("of a form field whose name holds a secret")
            );
            let mut place = make(Some("plain".to_owned()));
            place.mask(&LabelMask::new(&secrets));
            assert_eq!(place, make(Some("plain".to_owned())));
        }
        let mut place = HiddenPlace::Auth("password of basic auth");
        place.mask(&LabelMask::new(&secrets));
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

    const MARKED: &str = "v\u{200b}";

    /// A zero-width space in the value of script-sent header `name`.
    fn sent_header(name: &str) -> SentHit<'_> {
        SentHit::of(SentPart::HeaderValue(name), MARKED).expect("found")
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

    fn reported(sink: &HiddenSink, secrets: &[String]) -> Vec<Warning> {
        let mut warnings = Vec::new();
        sink.report(&mut warnings, &LabelMask::new(secrets));
        warnings
    }

    #[test]
    fn a_script_send_checks_a_body_for_direction_controls_only() {
        assert!(SentHit::of(SentPart::Body, "a\u{200b}b").is_none());
        assert!(SentHit::of(SentPart::Url, "a\u{200b}b").is_some());
        let hit = SentHit::of(SentPart::Body, "a\u{202e}b\u{2066}").expect("found");
        let found = hit.kept(&LabelMask::new(&[])).shown(&LabelMask::new(&[]));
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
        let mask = LabelMask::new(&secrets);
        let label = || Some("X-TOPSECRET".to_owned());
        let mut place = ran(
            Some("a/TOPSECRET.yml"),
            HiddenPlace::ScriptSend(Box::new(HiddenPlace::HeaderName(label()))),
        );
        place.mask(&mask);
        let bare = HiddenPlace::ScriptSend(Box::new(HiddenPlace::HeaderName(None)));
        assert_eq!(place, ran(None, bare));
        assert!(!format!("{place} {place:?}").contains("TOPSECRET"));
        let mut kept = ran(Some("a/b.yml"), HiddenPlace::FieldValue(label()));
        kept.mask(&mask);
        assert_eq!(kept, ran(Some("a/b.yml"), HiddenPlace::FieldValue(None)));
    }

    // The forms a script can give a secret: percent-encoded, base64 and hex, in any place.
    #[test]
    fn an_encoded_secret_is_found_in_every_kind_of_name() {
        let secrets = ["p@ss w0rd".to_owned()];
        let mask = LabelMask::new(&secrets);
        for form in [
            "p@ss w0rd",
            "p%40ss%20w0rd",
            "p%40ss+w0rd",
            "cEBzcyB3MHJk",
            "704073732077307264",
            "704073732077307264".to_uppercase().as_str(),
        ] {
            let label = || Some(format!("X-{form}"));
            let places: [fn(Option<String>) -> HiddenPlace; 5] = [
                HiddenPlace::HeaderName,
                HiddenPlace::HeaderValue,
                HiddenPlace::FieldName,
                HiddenPlace::FieldValue,
                HiddenPlace::FieldFile,
            ];
            for make in places {
                let mut finding = HiddenFinding {
                    place: ran(label().as_deref(), make(label())),
                    code_point: '\u{200b}',
                    more: 0,
                    variable: label(),
                };
                finding.mask(&mask);
                assert_eq!(finding.place, ran(None, make(None)), "{form}");
                assert_eq!(finding.variable, None, "{form}");
            }
        }
        let mut plain = HiddenPlace::HeaderName(Some("X-Password".to_owned()));
        plain.mask(&mask);
        assert_eq!(
            plain,
            HiddenPlace::HeaderName(Some("X-Password".to_owned()))
        );
    }

    // A value the row only hides must be long enough to stand for a secret in a name.
    #[test]
    fn a_short_hidden_value_does_not_unname_a_label() {
        let read = ["7".to_owned()];
        let hides = [
            "1".to_owned(),
            "v1".to_owned(),
            "abc".to_owned(),
            "abcd".to_owned(),
        ];
        let secrets = label_secrets(&read, &hides);
        assert_eq!(secrets, ["7", "abcd"]);
        let mask = LabelMask::new(&secrets);
        for (name, masked) in [
            ("X-Api-V1", false),
            ("X-abc", false),
            ("X-abcd", true),
            ("X-7", true),
        ] {
            let mut place = HiddenPlace::HeaderName(Some(name.to_owned()));
            place.mask(&mask);
            assert_eq!(place == HiddenPlace::HeaderName(None), masked, "{name}");
        }
    }

    #[test]
    fn a_finding_keeps_a_long_name_cut() {
        let name = format!("X-{}TAIL", "n".repeat(300));
        let finding = sent_header(&name)
            .kept(&LabelMask::new(&[]))
            .shown(&LabelMask::new(&[]));
        let HiddenPlace::ScriptSend(inner) = &finding.place else {
            panic!("{finding:?}");
        };
        let HiddenPlace::HeaderValue(Some(label)) = inner.as_ref() else {
            panic!("{finding:?}");
        };
        assert_eq!(label.chars().count(), MAX_LABEL_CHARS + 1);
        assert!(!format!("{finding:?}").contains("TAIL"));
        // The request's own places are kept cut as well, the variable's name included.
        let held = format!("V{}TAIL", "n".repeat(300));
        let mut vars = Vars::default();
        vars.insert(held.clone(), json!(MARKED));
        let mut scan = HiddenScan::new(&vars);
        let place = || HiddenPlace::FieldValue(Some(name.clone()));
        let written = format!("{{{{{held}}}}}");
        scan.check(place, MARKED, &[&written], HiddenClass::All);
        let warnings = scan.finish(&[]);
        assert!(
            shown(&warnings)[0].contains("from variable"),
            "{warnings:?}"
        );
        assert!(!format!("{warnings:?}").contains("TAIL"));
    }

    /// How many characters the label of `finding`'s innermost place keeps; `None` when it
    /// has none.
    fn label_chars(finding: &HiddenFinding) -> Option<usize> {
        let mut place = &finding.place;
        loop {
            match place {
                HiddenPlace::ScriptSend(inner) | HiddenPlace::RanRequest { inner, .. } => {
                    place = inner;
                }
                HiddenPlace::HeaderName(label)
                | HiddenPlace::HeaderValue(label)
                | HiddenPlace::FieldName(label)
                | HiddenPlace::FieldValue(label)
                | HiddenPlace::FieldFile(label) => {
                    return label.as_ref().map(|l| l.chars().count());
                }
                _ => return None,
            }
        }
    }

    // A warning would cut such a name inside the secret and show its start. The name is
    // judged whole, so it is left out for the secret and shown, cut, for any other value.
    #[test]
    fn a_name_cut_inside_a_secret_is_not_named() {
        let name = format!("{}TOPSECRET-VALUE", "n".repeat(MAX_LABEL_CHARS - 5));
        let line = line_of(&name, &["TOPSECRET-VALUE".to_owned()]);
        assert!(line.contains("whose name holds a secret"), "{line}");
        assert!(!line.contains("TOPS"), "{line}");
        let other = line_of(&name, &["other-value".to_owned()]);
        assert!(other.contains("nTOPS\u{2026}\""), "{other}");
    }

    // The same holds for the spellings a script can give the value before the cut.
    #[test]
    fn a_name_cut_inside_an_encoded_secret_is_not_named() {
        let secret = "TOPSECRET-VALUE-0123456789-abcdefghij-KLMN";
        let hex: String = secret.bytes().map(|b| format!("{b:02x}")).collect();
        let escaped: String = secret.bytes().map(|b| format!("%{b:02X}")).collect();
        let spaced: String = secret.chars().flat_map(|c| [c, '\u{200b}']).collect();
        for spelled in [hex.clone(), hex.to_uppercase(), escaped, spaced] {
            let name = format!("X{spelled}");
            let line = line_of(&name, &[secret.to_owned()]);
            assert!(
                line.contains("whose name holds a secret"),
                "{spelled}: {line}"
            );
            let other = line_of(&name, &["other-value".to_owned()]);
            assert!(other.contains("\u{2026}\""), "{spelled}: {other}");
        }
    }

    // No start of a value shows at a cut, however short, in any spelling, and whenever the
    // value is learnt; the sink keeps such a name whole, to judge it.
    #[test]
    fn a_name_cut_one_character_into_a_secret_is_not_named() {
        let secret = "k@y w0rd";
        let secrets = [secret.to_owned()];
        let hex: String = secret.bytes().map(|b| format!("{b:02x}")).collect();
        for spelled in [secret, "k%40y%20w0rd", "a0B5IHcwcmQ=", hex.as_str()] {
            for lead in [62, 63, 64] {
                let name = format!("{}{spelled}", "n".repeat(lead));
                let mut sink = HiddenSink::default();
                sink.note_sent(sent_header(&name), &LabelMask::new(&[]));
                let kept = label_chars(&sink.listed[0].finding);
                assert_eq!(kept, Some(name.chars().count()), "{name}");
                let lines = shown(&reported(&sink, &secrets));
                assert!(
                    lines[0].contains("whose name holds a secret"),
                    "{spelled} {lead}: {lines:?}"
                );
            }
        }
        let mut sink = HiddenSink::default();
        sink.note_sent(sent_header(&"m".repeat(70)), &LabelMask::new(&[]));
        let cut = format!("\"{}\u{2026}\"", "m".repeat(63));
        assert!(shown(&reported(&sink, &secrets))[0].contains(&cut));
    }

    /// The one line a row shows for a script-sent header `name`, its values learnt afterwards.
    /// The sink keeps the name to its own bound and the row's warning to a warning's.
    fn line_of(name: &str, values: &[String]) -> String {
        let mut sink = HiddenSink::default();
        sink.note_sent(sent_header(name), &LabelMask::new(&[]));
        let whole = name.chars().count();
        let kept = label_chars(&sink.listed[0].finding);
        assert_eq!(kept, Some(whole.min(MAX_KEPT_CHARS + 1)), "{name}");
        let warnings = reported(&sink, values);
        let Warning::HiddenCharacter(finding) = &warnings[0] else {
            panic!("{warnings:?}");
        };
        let named = label_chars(finding);
        assert!(
            named.is_none_or(|n| n == whole.min(MAX_LABEL_CHARS + 1)),
            "{warnings:?}"
        );
        shown(&warnings).remove(0)
    }

    // A name is judged whole when the value is learnt, so any spelling found uncut is found.
    #[test]
    fn a_long_name_is_judged_whole_against_a_value_learnt_later() {
        let secrets = ["k@y w0rd".to_owned()];
        for name in [
            format!("{}%6B@y w0rd", "n".repeat(57)),
            format!("{}%6b%40y%20w0rd", "n".repeat(57)),
            format!("{}6b 40 79 20 77 30 72 64", "n".repeat(50)),
            format!("{}6b4079207730726{}", "n".repeat(50), "4"),
        ] {
            let line = line_of(&name, &secrets);
            assert!(line.contains("whose name holds a secret"), "{name}: {line}");
        }
        let cut = format!("\"{}\u{2026}\"", "m".repeat(63));
        assert!(line_of(&"m".repeat(70), &secrets).contains(&cut));
        // An empty value is no secret, and says nothing about a cut name.
        assert!(line_of(&"m".repeat(70), &[String::new()]).contains(&cut));
    }

    // Past what the sink keeps of a name, it cannot be judged: it is named only when the
    // row has nothing to hide.
    #[test]
    fn a_name_longer_than_the_sink_keeps_is_named_only_with_nothing_to_hide() {
        let name = format!("{}k@y", "n".repeat(300));
        let cut = format!("\"{}\u{2026}\"", "n".repeat(63));
        assert!(line_of(&name, &[]).contains(&cut));
        let line = line_of(&name, &["other-value".to_owned()]);
        assert!(line.contains("whose name holds a secret"), "{line}");
    }

    // A name that reaches a sink cut, or passes from one host's sink to the next, is judged
    // by the same rule; the sink keeps no more of a name than it judges.
    #[test]
    fn a_cut_name_is_left_out_through_absorb_and_adopt_when_there_is_a_value() {
        let secrets = ["other-value".to_owned()];
        let long = "p".repeat(300);
        let url = HiddenFinding {
            place: HiddenPlace::Url,
            code_point: '\u{200b}',
            more: 0,
            variable: None,
        };
        let mut ran_long = HiddenSink::default();
        ran_long.absorb(&long, &[Warning::HiddenCharacter(Box::new(url))]);
        let named = format!(
            "of request \"{}\u{2026}\" that a script ran",
            "p".repeat(63)
        );
        assert!(shown(&reported(&ran_long, &[]))[0].ends_with(&named));
        let line = shown(&reported(&ran_long, &secrets)).remove(0);
        assert!(
            line.ends_with("the URL of a request a script ran"),
            "{line}"
        );

        let mut earlier = HiddenSink::default();
        earlier.note_sent(sent_header(&long), &LabelMask::new(&[]));
        let kept = format!("{:?}", earlier.listed);
        assert!(kept.contains(&"p".repeat(MAX_KEPT_CHARS + 1)), "{kept}");
        assert!(!kept.contains(&"p".repeat(MAX_KEPT_CHARS + 2)), "{kept}");
        let mut later = HiddenSink::default();
        later.adopt(&earlier, &LabelMask::new(&secrets));
        let line = shown(&reported(&later, &[])).remove(0);
        assert!(line.contains("whose name holds a secret"), "{line}");
    }

    // Redacting such a value changes nothing, which must not read as the name not holding it.
    #[test]
    fn a_secret_spelled_as_the_redaction_marker_is_found_in_a_name() {
        let secrets = ["[redacted]".to_owned()];
        let mut place = HiddenPlace::HeaderName(Some("X-[redacted]".to_owned()));
        place.mask(&LabelMask::new(&secrets));
        assert_eq!(place, HiddenPlace::HeaderName(None));
        let mut plain = HiddenPlace::HeaderName(Some("X-redacted".to_owned()));
        plain.mask(&LabelMask::new(&secrets));
        assert_eq!(
            plain,
            HiddenPlace::HeaderName(Some("X-redacted".to_owned()))
        );
    }

    #[test]
    fn a_short_hidden_value_that_is_not_ascii_still_counts() {
        let hides = ["\u{e9}1".to_owned(), "v1".to_owned()];
        assert_eq!(label_secrets(&[], &hides), ["\u{e9}1"]);
    }

    // Names that read the same once masked take one place of the eight, not one each.
    #[test]
    fn names_that_mask_alike_leave_room_for_other_places() {
        let secrets = ["TOPSECRET".to_owned()];
        let mask = LabelMask::new(&secrets);
        let mut sink = HiddenSink::default();
        for i in 0..8 {
            sink.note_sent(sent_header(&format!("X-TOPSECRET-{i}")), &mask);
        }
        sink.note_sent(sent_header("X-Other"), &mask);
        let lines = shown(&reported(&sink, &secrets));
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines[1].contains("\"X-Other\""), "{lines:?}");
    }

    #[test]
    fn a_cut_never_splits_an_escape() {
        let name = format!("{}\"y", "x".repeat(62));
        let place = HiddenPlace::HeaderName(Some(name));
        let cut = format!("{}\u{2026}", "x".repeat(62));
        assert_eq!(place.to_string(), format!("the name of header \"{cut}\""));
        let fits = format!("{}\\", "x".repeat(62));
        let place = HiddenPlace::HeaderName(Some(fits));
        let whole = format!("{}\\\\", "x".repeat(62));
        assert_eq!(place.to_string(), format!("the name of header \"{whole}\""));
    }

    #[test]
    fn the_sink_lists_each_place_once_and_counts_past_the_limit_without_repeats() {
        let mask = LabelMask::new(&[]);
        let mut sink = HiddenSink::default();
        for _round in 0..3 {
            for i in 0..20 {
                sink.note_sent(sent_header(&format!("X-{i}")), &mask);
            }
        }
        assert_eq!(sink.listed.len(), MAX_HIDDEN_PLACES);
        assert_eq!(sink.omitted, 12);
        let mut warnings = vec![Warning::EncodeUrlIgnored];
        sink.report(&mut warnings, &mask);
        assert_eq!(warnings.len(), 10);
        assert_eq!(warnings[9], Warning::HiddenCharactersOmitted(12));
    }

    // The sink's size is fixed, whatever a script sends; only its count goes on growing.
    #[test]
    fn a_million_distinct_places_leave_the_sink_at_its_bound() {
        let mask = LabelMask::new(&[]);
        let mut sink = HiddenSink::default();
        let mut name = String::new();
        for i in 0..1_000_000 {
            name.clear();
            name.push_str("X-");
            name.push_str(&i.to_string());
            sink.note_sent(sent_header(&name), &mask);
        }
        assert_eq!(sink.listed.len(), MAX_HIDDEN_PLACES);
        assert_eq!(sink.seen.len(), MAX_SINK_KEYS);
        assert!(
            sink.seen.capacity() <= 2 * MAX_SINK_KEYS,
            "{}",
            sink.seen.capacity()
        );
        let warnings = reported(&sink, &[]);
        assert_eq!(warnings.len(), MAX_HIDDEN_PLACES + 1);
        let unlisted = 1_000_000 - MAX_HIDDEN_PLACES;
        assert_eq!(warnings[8], Warning::HiddenCharactersOmitted(unlisted));
        // Sixteen rows up a chain of ran requests, each sink is as small and says the same.
        let mut row = warnings;
        for depth in 0..16 {
            let mut above = HiddenSink::default();
            for _again in 0..3 {
                above.absorb(&format!("level-{depth}.yml"), &row);
            }
            assert!(above.seen.len() <= MAX_HIDDEN_PLACES + 1);
            row = reported(&above, &[]);
            assert_eq!(row.len(), MAX_HIDDEN_PLACES + 1);
            assert_eq!(row[8], Warning::HiddenCharactersOmitted(unlisted));
        }
        assert!(shown(&row)[0].ends_with("the scripts of request \"level-0.yml\" sent"));
    }

    // Past its bound the sink cannot tell a repeat, so the count may run high, never low.
    #[test]
    fn past_its_bound_the_sink_counts_a_repeat_again() {
        let mask = LabelMask::new(&[]);
        let mut sink = HiddenSink::default();
        let total = MAX_SINK_KEYS + 100;
        for _round in 0..2 {
            for i in 0..total {
                sink.note_sent(sent_header(&format!("X-{i}")), &mask);
            }
        }
        assert_eq!(sink.seen.len(), MAX_SINK_KEYS);
        assert_eq!(sink.omitted, total - MAX_HIDDEN_PLACES + 100);
    }

    #[test]
    fn the_rows_own_places_fill_the_limit_first_and_its_closing_count_grows() {
        let vars = Vars::default();
        let mut own = HiddenScan::new(&vars);
        for i in 0..10 {
            let place = || HiddenPlace::HeaderValue(Some(format!("X-{i}")));
            own.check(place, MARKED, &[], HiddenClass::All);
        }
        let mut warnings = own.finish(&[]);
        let before = shown(&warnings);
        let mask = LabelMask::new(&[]);
        let mut sink = HiddenSink::default();
        sink.note_sent(sent_header("X-S"), &mask);
        sink.report(&mut warnings, &mask);
        assert_eq!(shown(&warnings)[..8], before[..8]);
        assert_eq!(warnings[8], Warning::HiddenCharactersOmitted(3));
        assert_eq!(warnings.len(), 9);
    }

    #[test]
    fn labels_that_read_the_same_once_masked_are_reported_once() {
        let mask = LabelMask::new(&[]);
        let mut sink = HiddenSink::default();
        sink.note_sent(sent_header("X-TOPSECRET-a"), &mask);
        sink.note_sent(sent_header("X-TOPSECRET-b"), &mask);
        assert_eq!(
            shown(&reported(&sink, &["TOPSECRET".to_owned()])),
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
        assert_eq!(
            shown(&reported(&sink, &[])),
            [
                "hidden character U+200B in the URL of request \"a.yml\" that a script ran, from variable \"id\"",
                "hidden character U+200B in the body of request \"deep/b.yml\" that a script ran, from variable \"id\"",
                "hidden characters in 4 more places are not listed",
                "from request \"a.yml\": encodeUrl: false is not supported; the URL is normalized",
            ]
        );
        // The same count from another request is four more places.
        sink.absorb("c.yml", &row[3..]);
        assert_eq!(reported(&sink, &[])[2], Warning::HiddenCharactersOmitted(8));
    }

    // Names built to collide under a known key could hide a place, so the key is the process's own.
    #[test]
    fn the_sink_hashes_with_a_key_of_its_own_process() {
        use super::hash_of;
        use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
        let value = ("sent", "X-A", '\u{200b}', 0_usize);
        assert_eq!(hash_of(&value), hash_of(&value));
        // A random key equals the fixed one with odds of one in 2^64.
        let fixed = BuildHasherDefault::<DefaultHasher>::default().hash_one(value);
        assert_ne!(hash_of(&value), fixed);
    }

    // Run twice with different data, a request leaves out two sets of places, even when
    // both counts are the same; the same row seen again is still one set.
    #[test]
    fn two_runs_of_a_request_that_found_different_places_count_both_left_out() {
        let finding = |code_point| HiddenFinding {
            place: HiddenPlace::Url,
            code_point,
            more: 0,
            variable: None,
        };
        let row = |code_point| {
            [
                Warning::HiddenCharacter(Box::new(finding(code_point))),
                Warning::HiddenCharactersOmitted(4),
            ]
        };
        let mut sink = HiddenSink::default();
        sink.absorb("a.yml", &row('\u{200b}'));
        sink.absorb("a.yml", &row('\u{202e}'));
        sink.absorb("a.yml", &row('\u{202e}'));
        assert_eq!(sink.omitted, 8);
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
        let none = LabelMask::new(&[]);
        let mut earlier = HiddenSink::default();
        earlier.note_sent(sent_header("X-TOPSECRET"), &none);
        let read = ["TOPSECRET".to_owned()];
        let mut later = HiddenSink::default();
        later.adopt(&earlier, &LabelMask::new(&read));
        assert!(!format!("{:?}", later.listed).contains("TOPSECRET"));
    }

    // Two places that mask alike only once the earlier reads are known take one line, so
    // the line left free still lists a later place.
    #[test]
    fn places_that_mask_alike_when_adopted_take_one_line() {
        let none = LabelMask::new(&[]);
        let mut earlier = HiddenSink::default();
        earlier.note_sent(sent_header("X-TOPSECRET-a"), &none);
        earlier.note_sent(sent_header("X-TOPSECRET-b"), &none);
        for i in 0..6 {
            earlier.note_sent(sent_header(&format!("X-{i}")), &none);
        }
        let read = ["TOPSECRET".to_owned()];
        let mut later = HiddenSink::default();
        later.adopt(&earlier, &LabelMask::new(&read));
        later.note_sent(sent_header("X-Late"), &none);
        let lines = shown(&reported(&later, &read));
        assert_eq!(lines.len(), MAX_HIDDEN_PLACES, "{lines:?}");
        assert!(lines[7].contains("\"X-Late\""), "{lines:?}");
    }

    #[test]
    fn adopting_an_earlier_sink_keeps_its_places_and_its_count() {
        let mask = LabelMask::new(&[]);
        let mut earlier = HiddenSink::default();
        for i in 0..10 {
            earlier.note_sent(sent_header(&format!("X-{i}")), &mask);
        }
        let mut later = HiddenSink::default();
        later.adopt(&earlier, &mask);
        later.note_sent(sent_header("X-0"), &mask);
        later.note_sent(sent_header("X-9"), &mask);
        assert_eq!(reported(&later, &[]).len(), 9);
        assert_eq!(
            reported(&later, &[])[8],
            Warning::HiddenCharactersOmitted(2)
        );
    }

    fn message_finding(more: usize) -> HiddenFinding {
        HiddenFinding {
            place: HiddenPlace::Message,
            code_point: '\u{202e}',
            more,
            variable: None,
        }
    }

    // Past the keys a session can tell apart, a message shows one counted line and the
    // session's own summary stays bounded.
    #[test]
    fn a_message_past_the_key_cap_gets_a_single_omitted_line() {
        let mut sink = HiddenSink::default();
        for more in 0..MAX_SINK_KEYS {
            let warnings = sink.note_message(&[message_finding(more)], &[]);
            assert_eq!(warnings.len(), 1, "{more}");
        }
        assert!(sink.note_message(&[message_finding(0)], &[]).is_empty());
        let past = [
            message_finding(MAX_SINK_KEYS),
            message_finding(MAX_SINK_KEYS + 1),
        ];
        let warnings = sink.note_message(&past, &[]);
        assert_eq!(warnings, [Warning::HiddenCharactersOmitted(2)]);
        assert_eq!(sink.seen.len(), MAX_SINK_KEYS);
        assert_eq!(sink.listed.len(), MAX_HIDDEN_PLACES);
    }

    fn ran_warning(path: Option<&str>, warning: Warning) -> Warning {
        Warning::RanRequest {
            path: path.map(Into::into),
            warning: Box::new(warning),
        }
    }

    #[test]
    fn a_warning_repeated_across_a_loop_is_reported_once_and_attributed() {
        let mut sink = HiddenSink::default();
        for _ in 0..200 {
            sink.absorb("a.yml", &[Warning::EncodeUrlIgnored]);
        }
        let warnings = reported(&sink, &[]);
        assert_eq!(
            warnings,
            [ran_warning(Some("a.yml"), Warning::EncodeUrlIgnored)]
        );
        assert_eq!(
            warnings[0].to_string(),
            "from request \"a.yml\": encodeUrl: false is not supported; the URL is normalized"
        );
    }

    #[test]
    fn nine_kinds_list_eight_and_count_the_ninth() {
        let kinds = [
            Warning::ScriptsNotRun,
            Warning::ActionsNotRun,
            Warning::EncodeUrlIgnored,
            Warning::UrlCredentialsDropped,
            Warning::OAuth2TokenExpired,
            Warning::AwsV4Unsigned,
            Warning::AwsProfileUnavailable,
            Warning::NtlmProxyUnauthorized,
            Warning::McpPreRequestNotRun,
        ];
        let mut sink = HiddenSink::default();
        sink.absorb("a.yml", &kinds);
        let warnings = reported(&sink, &[]);
        assert_eq!(warnings.len(), MAX_RAN_WARNINGS + 1, "{warnings:?}");
        assert_eq!(warnings[8], Warning::RanRequestWarningsOmitted(1));
        assert_eq!(
            warnings[8].to_string(),
            "1 more warning of requests a script ran is not listed"
        );
    }

    // The ran warnings have their own budget, so hidden findings never crowd them out.
    #[test]
    fn hidden_findings_and_ran_warnings_are_capped_apart() {
        let mut sink = HiddenSink::default();
        for i in 0..10 {
            sink.note_sent(sent_header(&format!("X-{i}")), &LabelMask::new(&[]));
        }
        sink.absorb("a.yml", &[Warning::EncodeUrlIgnored]);
        let warnings = reported(&sink, &[]);
        assert!(warnings.contains(&ran_warning(Some("a.yml"), Warning::EncodeUrlIgnored)));
        assert!(warnings.contains(&Warning::HiddenCharactersOmitted(2)));
    }

    #[test]
    fn a_warning_lifted_from_deeper_keeps_its_request_and_one_wrapper() {
        let deeper = ran_warning(Some("inner.yml"), Warning::OAuth2TokenExpired);
        let mut sink = HiddenSink::default();
        sink.absorb("outer.yml", std::slice::from_ref(&deeper));
        sink.absorb("other.yml", std::slice::from_ref(&deeper));
        assert_eq!(reported(&sink, &[]), [deeper]);
    }

    // One count per run that counted, not one per repeat of the same run.
    #[test]
    fn a_deeper_count_is_counted_once_per_distinct_run() {
        let row = |kind: Warning| {
            [
                ran_warning(Some("in.yml"), kind),
                Warning::RanRequestWarningsOmitted(3),
            ]
        };
        let mut sink = HiddenSink::default();
        for _ in 0..5 {
            sink.absorb("a.yml", &row(Warning::EncodeUrlIgnored));
        }
        sink.absorb("a.yml", &row(Warning::ActionsNotRun));
        assert_eq!(
            reported(&sink, &[]).last(),
            Some(&Warning::RanRequestWarningsOmitted(6))
        );
    }

    #[test]
    fn adopting_carries_the_ran_warnings_and_their_count() {
        let mut earlier = HiddenSink::default();
        earlier.absorb(
            "a.yml",
            &[
                Warning::EncodeUrlIgnored,
                Warning::RanRequestWarningsOmitted(2),
            ],
        );
        let mut later = HiddenSink::default();
        later.absorb("a.yml", &[Warning::EncodeUrlIgnored]);
        later.adopt(&earlier, &LabelMask::new(&[]));
        assert_eq!(
            reported(&later, &[]),
            [
                ran_warning(Some("a.yml"), Warning::EncodeUrlIgnored),
                Warning::RanRequestWarningsOmitted(2),
            ]
        );
    }

    // The row's own list comes first; what it holds already is not listed twice, and its
    // closing count takes the sink's.
    #[test]
    fn reporting_skips_what_the_row_holds_and_fixes_its_count() {
        let mut sink = HiddenSink::default();
        sink.absorb(
            "a.yml",
            &[
                Warning::EncodeUrlIgnored,
                Warning::RanRequestWarningsOmitted(1),
            ],
        );
        let mut warnings = vec![
            ran_warning(Some("a.yml"), Warning::EncodeUrlIgnored),
            Warning::RanRequestWarningsOmitted(4),
        ];
        sink.report(&mut warnings, &LabelMask::new(&[]));
        assert_eq!(
            warnings,
            [
                ran_warning(Some("a.yml"), Warning::EncodeUrlIgnored),
                Warning::RanRequestWarningsOmitted(5),
            ]
        );
    }

    // A full list still knows a warning it lists, whichever key it arrives under.
    #[test]
    fn a_full_list_does_not_count_a_warning_it_lists() {
        let kinds = [
            Warning::ScriptsNotRun,
            Warning::ActionsNotRun,
            Warning::EncodeUrlIgnored,
            Warning::UrlCredentialsDropped,
            Warning::OAuth2TokenExpired,
            Warning::AwsV4Unsigned,
            Warning::AwsProfileUnavailable,
            Warning::NtlmProxyUnauthorized,
        ];
        let mut sink = HiddenSink::default();
        sink.absorb("a.yml", &kinds);
        sink.absorb(
            "b.yml",
            &[ran_warning(Some("a.yml"), Warning::ScriptsNotRun)],
        );
        assert_eq!(reported(&sink, &[]).len(), MAX_RAN_WARNINGS);
    }

    #[test]
    fn a_proxy_message_holding_a_secret_is_redacted() {
        use crate::network::PacWarning;
        let secrets = ["TOPSECRET".to_owned()];
        let mut sink = HiddenSink::default();
        sink.absorb(
            "a/TOPSECRET.yml",
            &[
                Warning::ProxyAutoConfig(PacWarning::Script {
                    message: "bad TOPSECRET".to_owned(),
                }),
                Warning::ProxyAutoConfig(PacWarning::Answer {
                    answer: "PROXY ok".to_owned(),
                }),
            ],
        );
        let lines = shown(&reported(&sink, &secrets));
        assert_eq!(
            lines,
            [
                "from a request a script ran: proxy auto-config script failed: [redacted]; \
                 connected directly",
                "from a request a script ran: proxy auto-config answered \"PROXY ok\", which \
                 is not a usable proxy; connected directly",
            ]
        );
    }
}
