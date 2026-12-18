//! Keeps the mask markers of results out of what a tool writes.
//!
//! A string holding a marker is kept only when the stored document holds the same string, or
//! holds the value it masks, which is then put back. Any other marker is refused, so a masked
//! read sent back never replaces a real value.

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use crate::redact::{REDACTED, Redactor, SECRET};

/// Every marker a result can carry in place of a value; the last is core's, which masks
/// response credential headers, cookies and captured exchanges.
pub(crate) const MARKERS: [&str; 3] = [SECRET, REDACTED, CORE_REDACTED];
const CORE_REDACTED: &str = "[redacted]";

/// Tools that store caller text with nothing stored to compare it with, each with the
/// arguments it stores. A marker in one of those is refused before the tool runs.
pub(crate) const STORES_NEW_TEXT: &[(&str, &[&str])] = &[
    ("create_request", &["name", "method", "url"]),
    ("create_folder", &["name"]),
    ("clone_request", &["name"]),
    ("clone_folder", &["name"]),
    ("rename_item", &["name"]),
    ("import_request", &["name", "text"]),
    ("import_collection", &["into", "name", "text"]),
    ("capture_import", &["into", "name"]),
    ("replace", &["replacement"]),
    ("save_example", &["name", "description"]),
    // Its headers are checked where they are masked, since a masked cookie is its own form.
    (
        "add_example",
        &["name", "description", "status_text", "body"],
    ),
    ("rename_example", &["name"]),
    ("create_environment", &["name"]),
    ("rename_environment", &["to"]),
    ("create_global_environment", &["name"]),
    ("rename_global_environment", &["to"]),
    ("set_runtime_variable", &["name", "value"]),
    ("set_cookie", &["url", "name", "value", "domain", "path"]),
];

/// Tools that replace stored sections, which put a masked entry back from what is stored.
#[cfg(test)]
pub(crate) const RESTORES: &[&str] = &[
    "update_request",
    "update_folder",
    "update_environment",
    "update_global_environment",
];

/// Whether `text` holds a marker.
pub(crate) fn has_marker(text: &str) -> bool {
    MARKERS.iter().any(|marker| text.contains(marker))
}

/// `text` with every marker taken out.
pub(crate) fn without_markers(text: &str) -> String {
    MARKERS
        .iter()
        .fold(text.to_owned(), |text, marker| text.replace(marker, ""))
}

/// The refusal for a marker in the argument at `at`; it never repeats the value.
pub(crate) fn refusal(at: &str) -> String {
    format!(
        "`{at}` holds a mask marker (`{SECRET}`, `{REDACTED}` or `{CORE_REDACTED}`): the value \
         was masked when it was read, so this is not the real value. Give the value as a `{{{{variable}}}}` \
         reference, or leave it unchanged; nothing was written."
    )
}

/// Why a call of `tool` with `args` is refused: a marker in an argument the tool would store.
pub(crate) fn refused(tool: &str, args: Option<&Map<String, Value>>) -> Option<String> {
    let (_, stored) = STORES_NEW_TEXT.iter().find(|(name, _)| *name == tool)?;
    let args = args?;
    stored
        .iter()
        .find_map(|key| first_marker(args.get(*key)?, key))
        .map(|at| refusal(&at))
}

fn any_marker(value: &Value) -> bool {
    match value {
        Value::String(text) => has_marker(text),
        Value::Array(items) => items.iter().any(any_marker),
        Value::Object(map) => map.iter().any(|(k, v)| has_marker(k) || any_marker(v)),
        _ => false,
    }
}

fn join(at: &str, key: &str) -> String {
    if at.is_empty() {
        key.to_owned()
    } else {
        format!("{at}.{key}")
    }
}

/// The path of the first string or key under `value` that holds a marker.
fn first_marker(value: &Value, at: &str) -> Option<String> {
    if !any_marker(value) {
        return None;
    }
    match value {
        Value::Array(items) => (items.iter().enumerate())
            .find_map(|(i, item)| first_marker(item, &format!("{at}[{i}]"))),
        Value::Object(map) => map.iter().find_map(|(key, item)| {
            let at = join(at, key);
            if has_marker(key) {
                Some(at)
            } else {
                first_marker(item, &at)
            }
        }),
        _ => Some(at.to_owned()),
    }
}

/// `sent` with every masked string put back from `stored`, read only when `sent` holds a
/// marker; `None` when it holds none. The top-level `skip` keys name things and are left as
/// sent. A marker that is neither what `stored` holds nor its masked form is refused, naming
/// its place under the argument `root` (empty when `sent` is the arguments themselves).
pub(crate) fn restored<T, S>(
    sent: &T,
    stored: impl FnOnce() -> Result<S, String>,
    seen: &Redactor,
    skip: &[&str],
    root: &str,
) -> Result<Option<T>, String>
where
    T: Serialize + DeserializeOwned,
    S: Serialize,
{
    let mut value = serde_json::to_value(sent).map_err(|e| e.to_string())?;
    let mut kept = Vec::new();
    if let Value::Object(map) = &mut value {
        for key in skip {
            kept.extend(map.remove(*key).map(|v| ((*key).to_owned(), v)));
        }
    }
    if !any_marker(&value) {
        return Ok(None);
    }
    let stored = serde_json::to_value(stored()?).map_err(|e| e.to_string())?;
    restore(&mut value, Some(&stored), seen, root)?;
    if let Value::Object(map) = &mut value {
        map.extend(kept);
    }
    serde_json::from_value(value)
        .map(Some)
        .map_err(|e| e.to_string())
}

/// Put back each masked string of `sent` from the string at the same place in `stored`.
fn restore(
    sent: &mut Value,
    stored: Option<&Value>,
    seen: &Redactor,
    at: &str,
) -> Result<(), String> {
    match sent {
        Value::String(text) if has_marker(text) => match stored {
            Some(Value::String(held)) if held == text => Ok(()),
            Some(Value::String(held)) if seen.scrub(held) == *text => {
                text.clone_from(held);
                Ok(())
            }
            _ => Err(refusal(at)),
        },
        Value::Array(items) => {
            let stored = stored
                .and_then(Value::as_array)
                .map_or(&[] as &[Value], Vec::as_slice);
            restore_entries(items, stored, seen, at)
        }
        Value::Object(map) => {
            for (key, item) in map.iter_mut() {
                let at = join(at, key);
                if has_marker(key) {
                    return Err(refusal(&at));
                }
                if any_marker(item) {
                    restore(item, stored.and_then(|s| s.get(key)), seen, &at)?;
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// The keys that say which entry of a list an object is.
const IDENTITY: [&str; 3] = ["name", "title", "expression"];

/// Whether `sent` can be the stored entry `held` read back: every identity key it carries
/// unmasked reads the same there.
fn same_entry(sent: &Value, held: &Value) -> bool {
    IDENTITY.iter().all(|key| match sent.get(key) {
        Some(Value::String(id)) if !has_marker(id) => held.get(key) == sent.get(key),
        _ => true,
    })
}

/// Restore each masked entry of a list from the stored entry it reads as, so an entry may
/// move or change its other fields. Fits that hold different values are told apart by place
/// only when every other entry is the stored one at its place; otherwise they are refused,
/// as is no fit.
fn restore_entries(
    items: &mut [Value],
    stored: &[Value],
    seen: &Redactor,
    at: &str,
) -> Result<(), String> {
    // The stored list entry for entry: each unmasked entry is the stored one at its place.
    let in_place = |(item, held): (&Value, &Value)| match any_marker(item) {
        true => same_entry(item, held),
        false => item == held,
    };
    let aligned = items.len() == stored.len() && items.iter().zip(stored).all(in_place);
    for (i, item) in items.iter_mut().enumerate() {
        if !any_marker(item) {
            continue;
        }
        let at = format!("{at}[{i}]");
        let fit = |held: &Value| {
            let mut attempt = item.clone();
            (same_entry(item, held) && restore(&mut attempt, Some(held), seen, &at).is_ok())
                .then_some(attempt)
        };
        let mut fits = stored.iter().filter_map(&fit);
        let found = match fits.next() {
            Some(first) if fits.all(|other| other == first) => Some(first),
            Some(_) if aligned => stored.get(i).and_then(&fit),
            _ => None,
        };
        match found {
            Some(found) => *item = found,
            None => return Err(refusal(&first_marker(item, &at).unwrap_or(at))),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn seen() -> Redactor {
        let mut seen = Redactor::default();
        seen.add_value("hunter-22x");
        seen
    }

    fn run(sent: Value, stored: Value) -> Result<Option<Value>, String> {
        restored(&sent, || Ok(stored), &seen(), &["path"], "")
    }

    #[test]
    fn the_list_holds_the_marker_core_writes() {
        let masked = apinata_core::mask_response_header("authorization", "Bearer abc");
        assert_eq!(masked, CORE_REDACTED);
        let shown = crate::redact::request_headers(&[("Authorization".into(), "x".into())]);
        assert!(MARKERS.contains(&shown[0].1.as_str()));
    }

    #[test]
    fn a_document_without_a_marker_is_not_rebuilt() {
        let sent = json!({"path": "<secret>.yml", "docs": "a < b", "tags": ["<b>"]});
        assert_eq!(run(sent, json!({})), Ok(None));
    }

    #[test]
    fn a_masked_string_is_put_back_and_a_stored_marker_is_kept() {
        let stored = json!({"url": "http://h/hunter-22x", "docs": "<redacted>", "n": 1});
        let sent = json!({"path": "r.yml", "url": "http://h/<secret>", "docs": "<redacted>"});
        let back = run(sent, stored).expect("restores").expect("rebuilt");
        assert_eq!(
            back,
            json!({"path": "r.yml", "url": "http://h/hunter-22x", "docs": "<redacted>"})
        );
    }

    #[test]
    fn a_changed_or_new_marker_is_refused_by_path_without_the_value() {
        let stored = json!({"url": "http://h/hunter-22x", "auth": {"token": "hunter-22x"}});
        for (sent, at) in [
            (json!({"url": "http://other/<secret>"}), "`url`"),
            (json!({"docs": "<secret>"}), "`docs`"),
            (json!({"auth": {"token": "<redacted>"}}), "`auth.token`"),
            (json!({"auth": {"<secret>": "x"}}), "`auth.<secret>`"),
            (json!({"tags": ["a", "<secret>"]}), "`tags[1]`"),
        ] {
            let err = run(sent, stored.clone()).expect_err("refused");
            assert!(err.contains(at), "{err}");
            assert!(!err.contains("hunter-22x"), "{err}");
        }
    }

    #[test]
    fn a_masked_entry_follows_its_name_wherever_it_moved() {
        let stored = json!({"headers": [
            {"name": "A", "value": "hunter-22x", "enabled": true},
            {"name": "B", "value": "Bearer hunter-22x", "enabled": true},
        ]});
        let sent = json!({"headers": [
            {"name": "New", "value": "1", "enabled": true},
            {"name": "B", "value": "Bearer <secret>", "enabled": false},
            {"name": "A", "value": "<secret>", "enabled": true},
        ]});
        let back = run(sent, stored.clone())
            .expect("restores")
            .expect("rebuilt");
        assert_eq!(
            back["headers"],
            json!([
                {"name": "New", "value": "1", "enabled": true},
                {"name": "B", "value": "Bearer hunter-22x", "enabled": false},
                {"name": "A", "value": "hunter-22x", "enabled": true},
            ])
        );
        // The masked value under another name is not that entry read back.
        let renamed = json!({"headers": [{"name": "C", "value": "<secret>", "enabled": true}]});
        let err = run(renamed, stored).expect_err("refused");
        assert!(err.contains("`headers[0].value`"), "{err}");
    }

    #[test]
    fn same_named_entries_restore_by_place_and_refuse_when_they_cannot_be_told_apart() {
        let stored = json!({"headers": [
            {"name": "K", "value": "hunter-22x"},
            {"name": "K", "value": "hunter-22x "},
        ]});
        let both = json!({"headers": [
            {"name": "K", "value": "<secret>"},
            {"name": "K", "value": "<secret> "},
        ]});
        let back = run(both, stored.clone())
            .expect("restores")
            .expect("rebuilt");
        assert_eq!(back, stored);
        // One of the two sent alone could be either, so neither value is picked for it.
        let one = json!({"headers": [{"name": "K", "value": "<secret>"}]});
        let two = json!({"headers": [
            {"name": "K", "value": "hunter-22x"},
            {"name": "K", "value": "HUNTER-22X"},
        ]});
        let err = run(one, two).expect_err("refused");
        assert!(err.contains("`headers[0].value`"), "{err}");
        let stored = json!({"args": ["x", "hunter-22x", "HUNTER-22X"]});
        let err = run(json!({"args": ["<secret>"]}), stored).expect_err("refused");
        assert!(err.contains("`args[0]`"), "{err}");
    }

    #[test]
    fn entries_masked_alike_restore_by_place_only_in_the_list_as_stored() {
        let stored = json!({"headers": [
            {"name": "K", "value": "hunter-22x"},
            {"name": "K", "value": "HUNTER-22X"},
        ], "args": ["--a", "hunter-22x", "--b", "HUNTER-22X"]});
        let masked = json!({"name": "K", "value": "<secret>"});
        let echoed =
            json!({"headers": [masked, masked], "args": ["--a", "<secret>", "--b", "<secret>"]});
        let back = run(echoed, stored.clone())
            .expect("restores")
            .expect("rebuilt");
        assert_eq!(back, stored);
        // A moved or replaced neighbour means the places no longer say which value is which.
        for sent in [
            json!({"args": ["--b", "<secret>", "--a", "<secret>"]}),
            json!({"headers": [masked, {"name": "K", "value": "new"}]}),
        ] {
            let err = run(sent, stored.clone()).expect_err("refused");
            assert!(err.contains("holds a mask marker"), "{err}");
        }
    }

    #[test]
    fn an_unnamed_entry_is_found_by_its_masked_text() {
        let stored = json!({"args": ["--token", "hunter-22x"]});
        let sent = json!({"args": ["--verbose", "--token", "<secret>"]});
        let back = run(sent, stored).expect("restores").expect("rebuilt");
        assert_eq!(back["args"], json!(["--verbose", "--token", "hunter-22x"]));
    }

    #[test]
    fn only_listed_arguments_of_a_listed_tool_are_refused() {
        let args = json!({"pattern": "<secret>", "replacement": "{{token}}"});
        assert_eq!(refused("replace", args.as_object()), None);
        let args = json!({"pattern": "x", "replacement": "a <redacted>"});
        let message = refused("replace", args.as_object()).expect("refused");
        assert!(message.contains("`replacement`"), "{message}");
        let args = json!({"path": "<secret>.yml"});
        assert_eq!(refused("delete_item", args.as_object()), None);
        assert_eq!(refused("create_folder", None), None);
    }
}
