//! The text of a document, handed out only once it reads back as that document.

use super::emit::{key_text, to_bruno_yaml};
use std::collections::HashSet;
use std::io::{self, ErrorKind};
use yaml_serde::{Mapping, Number, Value};

/// A text holding this fails the check, for tests of content that otherwise always reads back.
#[cfg(test)]
pub(crate) const UNREADABLE: &str = "apinata-test-unreadable";

/// The text the writer makes of `doc`, once reading it as a collection file gives `doc` again.
/// Fails with `InvalidData`; the message may name the key, never the value.
pub(crate) fn to_checked_yaml(doc: &Mapping) -> io::Result<String> {
    let text = to_bruno_yaml(doc);
    // The reader's own message is dropped, because it can quote content.
    let read = apinata_format::read_mapping(text.as_bytes()).ok();
    #[cfg(test)]
    let read = read.filter(|_| !text.contains(UNREADABLE));

    let place = match read {
        Some(read) => match map_difference(doc, &read) {
            None => return Ok(text),
            Some(place) => place.shown(),
        },
        None => keys_written_alike(doc)
            .map_or_else(|| "place not known".to_owned(), |place| place.shown()),
    };
    Err(io::Error::new(
        ErrorKind::InvalidData,
        format!("not saved: the file would not read back correctly ({place})"),
    ))
}

/// Whether reading `text` as a collection file gives `doc`, order included.
pub(crate) fn reads_back_as(text: &str, doc: &Mapping) -> bool {
    apinata_format::read_mapping(text.as_bytes())
        .is_ok_and(|read| map_difference(doc, &read).is_none())
}

/// Where in a document something is. It starts at the value itself, and each caller adds its own
/// step on the way out, so nothing is built while all is well.
#[derive(Default)]
struct Place {
    /// `.key` or `[index]`, innermost first.
    steps: Vec<String>,
}

impl Place {
    fn in_item(mut self, index: usize) -> Self {
        self.steps.push(format!("[{index}]"));
        self
    }

    /// A key that cannot be shown safely ends the path before it, so what lies below is dropped.
    fn in_key(mut self, key: &Value) -> Self {
        match shown_key(key) {
            Some(key) => self.steps.push(format!(".{key}")),
            None => self.steps.clear(),
        }
        self
    }

    fn shown(&self) -> String {
        let path: String = self.steps.iter().rev().map(String::as_str).collect();
        if path.is_empty() {
            return "top level".to_owned();
        }
        path.strip_prefix('.').unwrap_or(&path).to_owned()
    }
}

/// `key` as the file spells it, or `None` when it has a character outside printable ASCII or is
/// a list or mapping, which holds values of its own.
fn shown_key(key: &Value) -> Option<String> {
    match key {
        // The text itself is judged, since its spelling may hide a character behind an escape.
        Value::String(s) if !s.bytes().all(|b| matches!(b, b' '..=b'~')) => None,
        Value::Sequence(_) | Value::Mapping(_) | Value::Tagged(_) => None,
        _ => Some(key_text(key)),
    }
}

/// Where `b`, read back, first says something else than `a`. Order counts.
fn map_difference(a: &Mapping, b: &Mapping) -> Option<Place> {
    if a.len() != b.len() {
        return Some(Place::default());
    }
    a.iter()
        .zip(b)
        .find_map(|((key, value), (read_key, read))| {
            // A key that changed has no name to trust, so the mapping is named instead.
            if difference(key, read_key).is_some() {
                return Some(Place::default());
            }
            difference(value, read).map(|place| place.in_key(key))
        })
}

/// [`map_difference`] for any two values. Only what was read back limits how deep this goes, and
/// the reader bounds that.
fn difference(a: &Value, b: &Value) -> Option<Place> {
    let same = match (a, b) {
        (Value::Mapping(a), Value::Mapping(b)) => return map_difference(a, b),
        (Value::Sequence(a), Value::Sequence(b)) if a.len() == b.len() => {
            return a
                .iter()
                .zip(b)
                .enumerate()
                .find_map(|(i, (a, b))| difference(a, b).map(|place| place.in_item(i)));
        }
        (Value::Null, Value::Null) => true,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::String(a), Value::String(b)) => a == b,
        (Value::Number(a), Value::Number(b)) => same_number(a, b),
        _ => false,
    };
    (!same).then(Place::default)
}

/// Integers must match digit for digit. A whole float is written without a fraction and read as
/// an integer, so a pair with a float in it is compared as floats.
fn same_number(a: &Number, b: &Number) -> bool {
    if !a.is_f64() && !b.is_f64() {
        return a == b;
    }
    match (a.as_f64(), b.as_f64()) {
        (Some(a), Some(b)) => a == b || (a.is_nan() && b.is_nan()),
        _ => false,
    }
}

/// The outermost mapping with two keys that are written alike, such as `1` and `1.0`, which the
/// reader refuses as one key given twice. A mapping inside a key names the one that holds the key.
fn keys_written_alike(map: &Mapping) -> Option<Place> {
    let mut seen = HashSet::new();
    if !map.keys().all(|key| seen.insert(key_text(key))) {
        return Some(Place::default());
    }
    map.iter().find_map(|(key, value)| {
        if alike_within(key).is_some() {
            return Some(Place::default());
        }
        alike_within(value).map(|place| place.in_key(key))
    })
}

/// [`keys_written_alike`] for the mappings in any value.
fn alike_within(value: &Value) -> Option<Place> {
    match value {
        Value::Mapping(map) => keys_written_alike(map),
        Value::Sequence(seq) => seq
            .iter()
            .enumerate()
            .find_map(|(i, item)| alike_within(item).map(|place| place.in_item(i))),
        _ => None,
    }
}

#[cfg(test)]
mod caller_tests;
#[cfg(test)]
mod tests;
