//! Single `info` entries edited in a file's text, with every other byte left alone.

use crate::document::{as_seq, change_value};
use crate::order;
use crate::yaml::checked::reads_back_as;
use crate::yaml::emit::to_bruno_yaml;
use apinata_format::{Entries, Entry, entries_of, read_mapping};
use std::ops::Range;
use yaml_serde::{Mapping, Value};

/// `text` with each `info` entry set, or removed for `None`, and nothing else changed. `order` is
/// the writer's, which places a missing key. `None` when there is no safe place for a change, or
/// when the result would not read as the content of `text` with those changes.
pub(crate) fn with_info(
    text: &str,
    changes: &[(&str, Option<Value>)],
    order: &[&[&str]],
) -> Option<String> {
    let mut root = read_mapping(text.as_bytes()).ok()?;
    let mut new = text.to_owned();
    for (key, value) in changes {
        let info = root.get("info")?.as_mapping()?;
        if info.get(*key) != value.as_ref() {
            new = changed(&new, &mut root, key, value.as_ref(), order)?;
        }
    }
    reads_back_as(&new, &root).then_some(new)
}

/// Whether `now` is exactly `own` with the `seq` of `now` put in, as a renumbering does it.
/// `false` when either text doesn't read, `now` has no whole, non-negative `seq`, or `own` can't
/// be edited.
pub(crate) fn same_but_seq(own: &str, now: &str) -> bool {
    let order = &[order::TOP, order::INFO];
    let renumbered = || {
        let now = read_mapping(now.as_bytes()).ok()?;
        let seq = Value::from(as_seq(now.get("info")?.get("seq")?)?);
        let mut root = read_mapping(own.as_bytes()).ok()?;
        // Written even over an equal value: `0x3` that became 2 and then 3 again is now `3`.
        let new = changed(own, &mut root, "seq", Some(&seq), order)?;
        reads_back_as(&new, &root).then_some(new)
    };
    renumbered().is_some_and(|new| new == now)
}

/// `text` with one entry of its `info` written anew or removed, and `root`, its content, with the
/// same change.
fn changed(
    text: &str,
    root: &mut Mapping,
    key: &str,
    value: Option<&Value>,
    order: &[&[&str]],
) -> Option<String> {
    let old = root.get("info")?.as_mapping()?.get(key).cloned();
    change_value(root, &["info", key], value.cloned(), order);
    let (at, new) = match value {
        Some(_) => put(text, root, key, old.as_ref())?,
        None => (removal(text, key, &old?)?, String::new()),
    };
    let mut changed = text.to_owned();
    changed.replace_range(at, &new);
    Some(changed)
}

/// What to replace in `text` so that its `info` says what `root` has for `key`, where it now
/// reads `old`.
fn put(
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
        return Some((value_place(text, entry, old?)?, new));
    }
    // A new entry goes where the content has it, on a line of its own unless `info` is on one.
    let keys: Vec<&str> = info.keys().filter_map(Value::as_str).collect();
    let own = keys.iter().position(|k| *k == key)?;
    let next = keys.get(own + 1).and_then(|key| find(key));
    let beside = match next {
        Some(next) => next,
        None => find(keys.get(own.checked_sub(1)?)?)?,
    };
    let line = line_start(text, beside.start);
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
            // A line ending of two characters stays whole, and a lone `\r` stays the last one.
            let end = end - usize::from(text[..end].ends_with('\r'));
            (end, format!("{eol}{indent}{key}: {new}"))
        }
    };
    Some((at..at, new))
}

/// What to take out of `text` so that its `info` has no `key`, which now reads `old`: the exact
/// inverse of [`put`]. Only for an entry that has its line to itself.
fn removal(text: &str, key: &str, old: &Value) -> Option<Range<usize>> {
    let Entries { flow, list, .. } = entries_of(text, "info")?;
    let index = list.iter().position(|entry| entry.key == key)?;
    let entry = &list[index];
    let value = value_place(text, entry, old)?;
    let blank = |text: &str| text.bytes().all(|b| matches!(b, b' ' | b'\t'));
    let line = line_start(text, entry.start);
    let rest = &text[value.end..];
    let (behind, end) = match rest.find('\n') {
        Some(at) => (&rest[..at], value.end + at + 1),
        None => (rest, text.len()),
    };
    let behind = behind.strip_suffix('\r').unwrap_or(behind);
    let alone = !text[entry.start..value.end].contains('\n')
        && blank(&text[line..entry.start])
        && blank(behind);
    if flow || !alone {
        return None;
    }
    if index + 1 < list.len() {
        return Some(line..end);
    }
    // The last entry was put in behind the line above, so what ends its own line stays.
    let above = text[..line].strip_suffix('\n')?;
    let above = above.strip_suffix('\r').unwrap_or(above);
    Some(above.len()..value.end + behind.len())
}

/// Where the value of `entry` stands, which reads `old`. `None` when it has no place of its own
/// or runs over several lines, where its end is not exact and a comment could go with it.
fn value_place(text: &str, entry: &Entry, old: &Value) -> Option<Range<usize>> {
    let at = (entry.value.clone()).filter(|at| !text[at.clone()].contains('\n'))?;
    // The two parsers disagree on some line ends, so what goes must be shown to be the value and
    // nothing more: a plain text reads as itself, and no number, boolean or null has a `#`.
    let said = &text[at.clone()];
    let whole = said.starts_with(['"', '\''])
        || match old {
            Value::String(old) => old == said,
            _ => said.is_ascii() && !said.contains('#'),
        };
    whole.then_some(at)
}

/// Where the line that `at` is in starts.
fn line_start(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |end| end + 1)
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

#[cfg(test)]
pub(crate) mod tests;
