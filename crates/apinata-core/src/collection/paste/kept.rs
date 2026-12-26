//! The text of a copied file, kept so that a paste can write it with its comments and layout.

use crate::collection::tree::INFO_ORDER;
use crate::document::{Document, OldAuth, hash_bytes, read_regular, set_value};
use crate::yaml::checked::reads_back_as;
use crate::yaml::emit::to_bruno_yaml;
use apinata_format::{Entries, entries_of, read_mapping, same_content};
use std::ops::Range;
use yaml_serde::{Mapping, Value};

/// A file's own text, byte for byte, and whether it has comments.
#[derive(Clone)]
pub(in crate::collection) struct Kept {
    text: String,
    comments: bool,
}

/// Prints nothing of the text, which can hold a token.
impl std::fmt::Debug for Kept {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Kept").finish_non_exhaustive()
    }
}

impl Kept {
    /// The text of `doc`'s file, for a caller that copies its saved content. `None` when loading
    /// dropped an old auth block, whose token must not reach a copy, and when the file is gone,
    /// is not as it was loaded, or is not UTF-8.
    pub(in crate::collection) fn read(doc: &Document) -> Option<Kept> {
        if doc.old_auth() != OldAuth::None {
            return None;
        }
        let loaded = doc.loaded_hash()?;
        let bytes = read_regular(doc.path()).ok()?;
        if hash_bytes(&bytes) != loaded {
            return None;
        }
        String::from_utf8(bytes).ok().map(Kept::new)
    }

    fn new(text: String) -> Kept {
        let comments = has_comments(&text);
        Kept { text, comments }
    }

    pub(in crate::collection) fn text(&self) -> &str {
        &self.text
    }

    pub(in crate::collection) fn has_comments(&self) -> bool {
        self.comments
    }

    /// This text with `name` and `seq` in its `info` and all else as it is, if it then reads as the
    /// same content with those two.
    pub(in crate::collection) fn with_info(&self, name: &str, seq: u64) -> Option<Kept> {
        let mut root = read_mapping(self.text.as_bytes()).ok()?;
        let mut text = self.text.clone();
        for (key, value) in [("name", Value::from(name)), ("seq", Value::from(seq))] {
            if root.get("info").and_then(|info| info.get(key)) == Some(&value) {
                continue;
            }
            let old = root.get("info").and_then(|info| info.get(key)).cloned();
            set_value(&mut root, &["info", key], value, INFO_ORDER);
            let (at, new) = edit(&text, &root, key, old.as_ref())?;
            text.replace_range(at, &new);
        }
        let comments = self.comments;
        reads_back_as(&text, &root).then_some(Kept { text, comments })
    }
}

/// What to replace in `text` so that its `info` says what `root` has for `key`, where it now
/// reads `old`.
fn edit(
    text: &str,
    root: &Mapping,
    key: &str,
    old: Option<&Value>,
) -> Option<(Range<usize>, String)> {
    let info = root.get("info")?.as_mapping()?;
    let Entries { flow, list, .. } = entries_of(text, "info")?;
    let new = scalar(key, info.get(key)?, flow)?;
    let find = |key: &str| list.iter().find(|entry| entry.key == key);
    if let Some(entry) = find(key) {
        // Over several lines the end is not exact, so a comment could go with the old value.
        let at = (entry.value.clone()).filter(|at| !text[at.clone()].contains('\n'))?;
        // The two parsers disagree on some line ends, so what goes must be shown to be the value and
        // nothing more: a plain text reads as itself, and no number, boolean or null has a `#`.
        let said = &text[at.clone()];
        let whole = said.starts_with(['"', '\''])
            || match old? {
                Value::String(old) => old == said,
                _ => said.is_ascii() && !said.contains('#'),
            };
        return whole.then_some((at, new));
    }
    // A new entry goes where the content has it, on a line of its own unless `info` is on one.
    let keys: Vec<&str> = info.keys().filter_map(Value::as_str).collect();
    let own = keys.iter().position(|k| *k == key)?;
    let next = keys.get(own + 1).and_then(|key| find(key));
    let beside = match next {
        Some(next) => next,
        None => find(keys.get(own.checked_sub(1)?)?)?,
    };
    let line = text[..beside.start].rfind('\n').map_or(0, |end| end + 1);
    let indent = &text[line..beside.start];
    let eol = if text[..line].ends_with("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let (at, new) = match (next, flow) {
        (Some(next), true) => (next.start, format!("{key}: {new}, ")),
        (Some(next), false) => (next.start, format!("{key}: {new}{eol}{indent}")),
        (None, true) => (beside.value.clone()?.end, format!(", {key}: {new}")),
        (None, false) => {
            // The range of a value over several lines ends in the line after it.
            let value = beside.value.clone()?;
            let rest = &text[value.start + text[value].trim_end().len()..];
            let left = rest.find('\n').map_or("", |end| &rest[end..]);
            let end = text.len() - left.len();
            // A line ending of two characters stays whole.
            let end = end - usize::from(!left.is_empty() && text[..end].ends_with('\r'));
            (end, format!("{eol}{indent}{key}: {new}"))
        }
    };
    Some((at..at, new))
}

/// `value` on one line, as the writer has it, or quoted inside `{}`, where a comma would end it.
fn scalar(key: &str, value: &Value, flow: bool) -> Option<String> {
    if let (true, Value::String(value)) = (flow, value) {
        return serde_json::to_string(value).ok();
    }
    let written = to_bruno_yaml(&Mapping::from_iter([(key.into(), value.clone())]));
    let new = written.strip_prefix(key)?.strip_prefix(": ")?;
    // Only the line end goes: a name can end in a space of another kind.
    let new = new.trim_end_matches('\n');
    (!new.contains('\n')).then(|| new.to_owned())
}

/// Whether `text` has comments the writer would lose, told by its `#` signs outnumbering those
/// the writer makes of its content. When in doubt the answer is yes, so no comment is lost
/// unnoticed.
pub(in crate::collection) fn has_comments(text: &str) -> bool {
    // Most files have none, and this spares them the parsing.
    if !text.contains('#') {
        return false;
    }
    let Ok(root) = read_mapping(text.as_bytes()) else {
        return true;
    };
    let written = to_bruno_yaml(&root);
    if !same_content(text, &written) {
        return true;
    }
    // An escaped sign is written as a plain one, which would otherwise stand in for a comment's.
    let signs: usize = ["#", "\\x23", "\\u0023", "\\U00000023"]
        .iter()
        .map(|sign| text.matches(sign).count())
        .sum();
    signs > written.matches('#').count()
}

#[cfg(test)]
mod tests;
