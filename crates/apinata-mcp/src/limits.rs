//! Size limits on the path and environment arguments of every tool.
//!
//! The check reads the raw arguments by name before a tool runs, so a tool cannot take one of
//! these arguments and miss it, and the refusal names the size and never the text.

use serde_json::{Map, Value};

/// The longest path a tool takes, in bytes: the usual limit on a file path.
pub(crate) const PATH_LIMIT: usize = 4096;
/// The longest environment name a tool takes, in bytes.
pub(crate) const ENVIRONMENT_LIMIT: usize = 256;

/// What a limited argument holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// A path, or a list of them.
    Path,
    /// An environment's name.
    Environment,
}

/// Arguments limited on every tool that takes one under that name.
const LIMITED: &[(&str, Kind)] = &[
    ("path", Kind::Path),
    ("parent", Kind::Path),
    ("inside", Kind::Path),
    ("before", Kind::Path),
    ("after", Kind::Path),
    ("into", Kind::Path),
    ("paths", Kind::Path),
    ("take_spec", Kind::Path),
    ("environment", Kind::Environment),
    ("env", Kind::Environment),
    ("extends", Kind::Environment),
];

/// Arguments that name an environment on these tools only, where the same word elsewhere is
/// some other text.
const ENVIRONMENT_TOOLS: &[(&str, &[&str])] = &[
    ("read_environment", &["name"]),
    ("create_environment", &["name"]),
    ("duplicate_environment", &["name"]),
    ("rename_environment", &["from", "to"]),
    ("delete_environment", &["name"]),
    ("update_environment", &["name"]),
    ("read_global_environment", &["name"]),
    ("create_global_environment", &["name"]),
    ("duplicate_global_environment", &["name"]),
    ("rename_global_environment", &["from", "to"]),
    ("update_global_environment", &["name"]),
];

/// Tools whose `path` is a cookie's path, which a server sets and no file system bounds.
const COOKIE_TOOLS: &[&str] = &["set_cookie", "delete_cookie"];

/// What `tool`'s argument `name` is limited as, if it is.
pub(crate) fn kind(tool: &str, name: &str) -> Option<Kind> {
    if name == "path" && COOKIE_TOOLS.contains(&tool) {
        return None;
    }
    if let Some((_, kind)) = LIMITED.iter().find(|(limited, _)| *limited == name) {
        return Some(*kind);
    }
    ENVIRONMENT_TOOLS
        .iter()
        .any(|(t, names)| *t == tool && names.contains(&name))
        .then_some(Kind::Environment)
}

/// The longest field list a `take_spec` entry may carry after its path, in bytes.
const FIELD_LIST_LIMIT: usize = 256;

/// The bytes of `text` that count against the limit of the argument `name`: all of it, but a
/// `take_spec` entry without its field list, which is short and holds no path separator.
fn measured(name: &str, text: &str) -> usize {
    match text.rsplit_once(':') {
        Some((path, list))
            if name == "take_spec"
                && list.len() <= FIELD_LIST_LIMIT
                && !list.contains(['/', '.']) =>
        {
            path.len()
        }
        _ => text.len(),
    }
}

/// Why a call of `tool` with `args` is refused: a path or environment name over its limit.
/// `writes` says the tool writes collection files, so the refusal adds that nothing was written.
pub(crate) fn refused(
    tool: &str,
    writes: bool,
    args: Option<&Map<String, Value>>,
) -> Option<String> {
    let args = args?;
    // Paths are checked before environment names, so the answer does not follow the key order.
    [Kind::Path, Kind::Environment]
        .into_iter()
        .find_map(|wanted| {
            args.iter()
                .filter(|(name, _)| kind(tool, name) == Some(wanted))
                .find_map(|(name, value)| over(tool, writes, wanted, name, value))
        })
}

/// The refusal for one limited argument, if its value is over the limit of its kind.
fn over(tool: &str, writes: bool, kind: Kind, name: &str, value: &Value) -> Option<String> {
    let (limit, noun) = match kind {
        Kind::Path => (PATH_LIMIT, "a path of at most 4096 bytes"),
        Kind::Environment => (
            ENVIRONMENT_LIMIT,
            "an environment name of at most 256 bytes",
        ),
    };
    // A value of another type is left for the tool's own argument error.
    let (subject, size) = match value {
        Value::String(text) if matches!(name, "path" | "environment") => {
            (format!("the {name}"), text.len())
        }
        Value::String(text) => (format!("`{name}`"), text.len()),
        Value::Array(entries) => (
            format!("a `{name}` entry"),
            entries
                .iter()
                .filter_map(Value::as_str)
                .map(|entry| measured(name, entry))
                .max()?,
        ),
        _ => return None,
    };
    let tail = if writes { "; nothing was written" } else { "" };
    (size > limit).then(|| format!("{subject} is {size} bytes; {tool} takes {noun}{tail}"))
}

/// Every argument limited by tool and not by name alone.
#[cfg(test)]
pub(crate) fn per_tool() -> impl Iterator<Item = (&'static str, &'static str)> {
    ENVIRONMENT_TOOLS
        .iter()
        .flat_map(|(tool, names)| names.iter().map(move |name| (*tool, *name)))
}

/// Text arguments whose name or description reads like a path or an environment yet hold
/// something else, by tool. Only the guard test reads it.
#[cfg(test)]
pub(crate) const NOT_LIMITED: &[(&str, &str)] = &[
    ("capture_import", "name"),
    ("delete_cookie", "path"),
    ("import_collection", "name"),
    ("grpc_methods", "method"),
    ("import_collection", "group_by"),
    ("run_folder", "tags"),
    ("run_load", "tags"),
    ("send_request", "body_filter"),
    ("set_cookie", "path"),
];

/// Whether an argument's name or description suggests a path or an environment name.
#[cfg(test)]
pub(crate) fn reads_like_one(name: &str, description: &str) -> bool {
    let description = description.to_lowercase();
    ["path", "env", "folder", "parent", "dir"]
        .iter()
        .any(|word| name.contains(word))
        || ["path", "folder", "environment", "sibling", "item"]
            .iter()
            .any(|word| description.contains(word))
}
