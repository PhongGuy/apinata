//! Size limits on every string a tool accepts.
//!
//! Each string leaf of a tool's arguments has a class: a kind with a limit, free of a limit of
//! its own, or outside the limits. The check reads the raw arguments before a tool runs, so a
//! tool cannot take a string and miss it, and a refusal names the place and the size, never
//! the text.

use std::collections::HashMap;

use serde_json::{Map, Value};

use Class::{Free, Limited, Outside};
use Kind::{Name, Note, Path, Text, Url};

/// The longest path a tool takes, in bytes: the usual limit on a file path.
pub(crate) const PATH_LIMIT: usize = 4096;
/// The longest environment name a tool takes, in bytes.
pub(crate) const ENVIRONMENT_LIMIT: usize = 256;
/// The longest name, title, tag or other short token, in bytes.
pub(crate) const NAME_LIMIT: usize = 1024;
/// The longest URL, in bytes: far past what a server accepts in a request line.
pub(crate) const URL_LIMIT: usize = 64 * 1024;
/// The longest description, commit message, query or pattern, in bytes.
pub(crate) const NOTE_LIMIT: usize = 64 * 1024;
/// The longest body, docs text, message or value, in bytes: escaped as JSON it still fits
/// the transport's line limit.
pub(crate) const TEXT_LIMIT: usize = 2 * 1024 * 1024;
/// The most text one call carries, in bytes: half the transport's line limit.
pub(crate) const CALL_LIMIT: usize = 8 * 1024 * 1024;

/// What a limited string holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Kind {
    /// A path, or a list of them.
    Path,
    /// An environment's name.
    Environment,
    /// A name, title, tag or short token.
    Name,
    /// A URL or a part of one.
    Url,
    /// A description, commit message, query or pattern.
    Note,
    /// A body, docs text, message or value.
    Text,
}

impl Kind {
    /// The most bytes a string of this kind may have.
    pub(crate) fn limit(self) -> usize {
        match self {
            Kind::Path => PATH_LIMIT,
            Kind::Environment => ENVIRONMENT_LIMIT,
            Kind::Name => NAME_LIMIT,
            Kind::Url => URL_LIMIT,
            Kind::Note => NOTE_LIMIT,
            Kind::Text => TEXT_LIMIT,
        }
    }

    /// What a refusal says the tool takes.
    fn noun(self) -> &'static str {
        match self {
            Kind::Path => "a path of at most 4096 bytes",
            Kind::Environment => "an environment name of at most 256 bytes",
            Kind::Name => "a name of at most 1024 bytes",
            Kind::Url => "a URL of at most 64 KiB",
            Kind::Note => "a short text of at most 64 KiB",
            Kind::Text => "a text of at most 2 MiB",
        }
    }
}

/// How a string leaf of a tool's arguments is treated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Class {
    /// Refused over its kind's limit.
    Limited(Kind),
    /// No limit of its own, for the reason given; it counts against the call's total.
    Free(&'static str),
    /// Neither limited nor counted, for the reason given.
    Outside(&'static str),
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

/// What `tool`'s top-level argument `name` is limited as a path or an environment name, if
/// it is.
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

const SELECTS: &str = "names something stored, which may be longer than a new one may be";
const OWN: &str = "the tool checks it itself and says so in its description";
const CORE: &str = "core refuses a query over its own limit, and nothing is stored";
const IMPORT: &str = "a description to import runs to megabytes; the transport bounds it";

/// Leaves classed the same on every tool that has one. A leaf is its place in the arguments:
/// `[]` is a list entry, `{key}` a map's key and `{}` a map's value.
const COMMON: &[(&str, Class)] = &[
    ("name", Limited(Name)),
    ("description", Limited(Note)),
    ("method", Limited(Name)),
    ("url", Limited(Url)),
    ("format", Limited(Name)),
    ("docs", Limited(Text)),
    ("tags[]", Limited(Name)),
    ("exclude_tags[]", Limited(Name)),
    ("fail_on_status", Limited(Name)),
    ("vars{key}", Limited(Name)),
    ("vars{}", Limited(Text)),
    ("vars[].name", Limited(Name)),
    ("vars[].type", Limited(Name)),
    ("vars[].value", Limited(Text)),
    ("headers[].name", Limited(Name)),
    ("headers[].value", Limited(Text)),
    ("set[].name", Limited(Name)),
    ("set[].type", Limited(Name)),
    ("set[].value", Limited(Text)),
    ("remove[]", Free(SELECTS)),
    ("messages[]", Free(SELECTS)),
];

/// Leaves classed for one tool, which win over `COMMON`.
const BY_TOOL: &[(&str, &[(&str, Class)])] = &[
    (
        "add_example",
        &[
            ("name", Free(OWN)),
            ("description", Free(OWN)),
            ("status_text", Free(OWN)),
            ("body", Free(OWN)),
            ("headers[].name", Free(OWN)),
            ("headers[].value", Free(OWN)),
        ],
    ),
    (
        "capture_start",
        &[("hosts[]", Limited(Name)), ("upstream", Limited(Url))],
    ),
    ("clear_cookies", &[("domain", Free(SELECTS))]),
    ("clear_runtime_variables", &[("names[]", Free(SELECTS))]),
    (
        "delete_cookie",
        &[
            ("domain", Free(SELECTS)),
            ("name", Free(SELECTS)),
            ("path", Free(SELECTS)),
        ],
    ),
    ("delete_example", &[("example", Free(SELECTS))]),
    ("generate_code", &[("target", Limited(Name))]),
    ("git_commit", &[("message", Limited(Note))]),
    ("git_switch_branch", &[("branch", Limited(Name))]),
    ("graphql_format", &[("query", Free(CORE))]),
    (
        "graphql_validate",
        &[("query", Free(CORE)), ("schema", Free(CORE))],
    ),
    ("grpc_call", &[("data[]", Limited(Text))]),
    (
        "import_collection",
        &[("text", Outside(IMPORT)), ("group_by", Limited(Name))],
    ),
    ("import_request", &[("text", Outside(IMPORT))]),
    ("list_secret_renames", &[("since", Limited(Name))]),
    (
        "mcp_call",
        &[("call", Free(SELECTS)), ("tool", Limited(Name))],
    ),
    ("mock_start", &[("scenario", Free(SELECTS))]),
    ("rename_example", &[("example", Free(SELECTS))]),
    (
        "replace",
        &[("pattern", Limited(Note)), ("replacement", Limited(Text))],
    ),
    ("restore_pruned", &[("batch", Limited(Name))]),
    ("search", &[("query", Limited(Note))]),
    ("send_request", &[("body_filter", Limited(Note))]),
    (
        "set_cookie",
        &[
            ("domain", Limited(Name)),
            ("path", Limited(Url)),
            ("value", Limited(Text)),
        ],
    ),
    ("set_runtime_variable", &[("value", Limited(Text))]),
    (
        "update_request",
        &[
            ("assertions[].description", Limited(Note)),
            ("assertions[].expression", Limited(Note)),
            ("assertions[].operator", Limited(Name)),
            ("assertions[].value", Limited(Text)),
            ("body.mode", Limited(Name)),
            ("body.text", Limited(Text)),
            ("body.query", Limited(Text)),
            ("body.variables", Limited(Text)),
            ("body.fields[].name", Limited(Name)),
            ("body.fields[].content_type", Limited(Name)),
            ("body.fields[].value", Limited(Text)),
            ("body.fields[].value.text", Limited(Text)),
            ("body.fields[].value.paths[]", Limited(Path)),
            ("body.files[].path", Limited(Path)),
            ("body.files[].content_type", Limited(Name)),
            ("params[].name", Limited(Name)),
            ("params[].value", Limited(Text)),
            ("websocket.messages[].title", Limited(Name)),
            ("websocket.messages[].type", Limited(Name)),
            ("websocket.messages[].data", Limited(Text)),
            ("socketio.namespace", Limited(Url)),
            ("socketio.path", Limited(Url)),
            ("socketio.connect_auth", Limited(Text)),
            ("socketio.messages[].title", Limited(Name)),
            ("socketio.messages[].event", Limited(Name)),
            ("socketio.messages[].args", Limited(Text)),
            ("grpc.method", Limited(Name)),
            ("grpc.proto_path", Limited(Path)),
            ("grpc.messages[].title", Limited(Name)),
            ("grpc.messages[].message", Limited(Text)),
            ("mcp.command", Limited(Note)),
            ("mcp.cwd", Limited(Path)),
            ("mcp.args[]", Limited(Text)),
            ("mcp.env[].name", Limited(Name)),
            ("mcp.env[].value", Limited(Text)),
            ("mcp.calls[].title", Limited(Name)),
            ("mcp.calls[].tool", Limited(Name)),
            ("mcp.calls[].arguments", Limited(Text)),
        ],
    ),
    ("ws_exchange", &[("text[]", Limited(Text))]),
];

/// Arguments whose every string, at any depth, has one class: a document with many fields of
/// one sort, or JSON of any shape.
const SUBTREES: &[(&str, &str, Class)] = &[
    ("update_request", "auth", Limited(Text)),
    ("update_folder", "auth", Limited(Text)),
    ("run_folder", "data[]", Limited(Text)),
    ("mcp_call", "arguments", Free(OWN)),
];

/// Tools that take a patch of a stored document. Their strings are checked by the tool
/// against that document, since one it already holds may be sent back.
pub(crate) const PATCHES: &[&str] = &[
    "update_request",
    "update_folder",
    "update_environment",
    "update_global_environment",
];

/// The class of `tool`'s leaf by its own row, ahead of any subtree it lies in.
fn listed(tool: &str, leaf: &str) -> Option<Class> {
    let top = leaf.strip_suffix("[]").unwrap_or(leaf);
    if !top.contains(['.', '[', '{'])
        && let Some(kind) = kind(tool, top)
    {
        return Some(Limited(kind));
    }
    let own = BY_TOOL
        .iter()
        .filter(|(t, _)| *t == tool)
        .flat_map(|(_, rows)| rows.iter());
    own.chain(COMMON)
        .find(|(row, _)| *row == leaf)
        .map(|(_, class)| *class)
}

/// Whether `leaf` is `root` or lies beneath it.
fn within(leaf: &str, root: &str) -> bool {
    leaf.strip_prefix(root)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(['.', '[', '{']))
}

/// How `tool` treats the string at `leaf`, if the leaf is classed.
pub(crate) fn class(tool: &str, leaf: &str) -> Option<Class> {
    listed(tool, leaf).or_else(|| {
        SUBTREES
            .iter()
            .find(|(t, root, _)| *t == tool && within(leaf, root))
            .map(|(_, _, class)| *class)
    })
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

/// Why a call of `tool` with `args` is refused: a string over its limit, or more text than
/// one call takes. `writes` says the tool writes collection files, so the refusal adds that
/// nothing was written. A patch tool's other strings are left to [`checked`].
pub(crate) fn refused(
    tool: &str,
    writes: bool,
    args: Option<&Map<String, Value>>,
) -> Option<String> {
    let args = args?;
    // Paths are checked before environment names, so the answer does not follow the key order.
    let named = [Kind::Path, Kind::Environment]
        .into_iter()
        .find_map(|wanted| {
            args.iter()
                .filter(|(name, _)| kind(tool, name) == Some(wanted))
                .find_map(|(name, value)| over(tool, writes, wanted, name, value))
        });
    if named.is_some() || PATCHES.contains(&tool) {
        return named;
    }
    Scan::new(tool, None).run(args).map(|m| ended(m, writes))
}

/// Refuse a patch `sent` to `tool` that brings in a string over its limit or more text than
/// one call takes. A string the `stored` document holds in a place of the same kind is
/// neither limited nor counted, as often as it is held, so what was read can be sent back.
/// `stored` has the shape of the patch.
pub(crate) fn checked(
    tool: &str,
    sent: &Value,
    stored: impl FnOnce() -> Result<Value, String>,
) -> Result<(), String> {
    let Some(sent) = sent.as_object() else {
        return Ok(());
    };
    // The stored document is read only when the patch alone does not pass.
    if Scan::new(tool, None).run(sent).is_none() {
        return Ok(());
    }
    let stored = stored()?;
    let mut held = HashMap::new();
    hold(tool, &stored, "", &mut held);
    match Scan::new(tool, Some(held)).run(sent) {
        Some(message) => Err(ended(message, true)),
        None => Ok(()),
    }
}

fn ended(message: String, writes: bool) -> String {
    let tail = if writes { "; nothing was written" } else { "" };
    format!("{message}{tail}")
}

/// The strings a patch may send back, each with the kind of its place and how often held.
type Held<'a> = HashMap<Kind, HashMap<&'a str, usize>>;

/// Count each string of `stored` that sits at a limited leaf of `tool`, under its kind.
fn hold<'a>(tool: &str, stored: &'a Value, leaf: &str, held: &mut Held<'a>) {
    match stored {
        Value::String(text) => {
            if let Some(Limited(kind)) = class(tool, leaf) {
                *held.entry(kind).or_default().entry(text).or_default() += 1;
            }
        }
        Value::Array(items) => {
            let leaf = format!("{leaf}[]");
            items.iter().for_each(|item| hold(tool, item, &leaf, held));
        }
        Value::Object(map) => {
            for (key, item) in map {
                let leaf = if leaf.is_empty() {
                    key.clone()
                } else {
                    format!("{leaf}.{key}")
                };
                hold(tool, item, &leaf, held);
            }
        }
        _ => {}
    }
}

/// One pass over a call's arguments: the first string over its limit and the bytes of all.
struct Scan<'a> {
    tool: &'a str,
    /// What of the stored document may still be sent back.
    held: Option<Held<'a>>,
    total: usize,
    /// The first string over its limit: what to call it, its size and its kind.
    over: Option<(String, usize, Kind)>,
}

impl<'a> Scan<'a> {
    fn new(tool: &'a str, held: Option<Held<'a>>) -> Self {
        Scan {
            tool,
            held,
            total: 0,
            over: None,
        }
    }

    /// The refusal for `args`, without its ending, if they do not pass.
    fn run(mut self, args: &Map<String, Value>) -> Option<String> {
        for (name, value) in args {
            // A path or environment name was judged by its own rules; here it only counts.
            match kind(self.tool, name) {
                Some(_) => self.tally(value),
                None => self.walk(value, name, name),
            }
        }
        let tool = self.tool;
        if let Some((subject, size, kind)) = self.over {
            let noun = kind.noun();
            return Some(format!("{subject} is {size} bytes; {tool} takes {noun}"));
        }
        let what = if self.held.is_some() {
            "new text"
        } else {
            "text"
        };
        (self.total > CALL_LIMIT).then(|| {
            format!(
                "the arguments hold {} bytes of {what}; {tool} takes at most 8 MiB in one call",
                self.total
            )
        })
    }

    /// Count the strings of `value` without judging any.
    fn tally(&mut self, value: &Value) {
        match value {
            Value::String(text) => self.total += text.len(),
            Value::Array(items) => items.iter().for_each(|item| self.tally(item)),
            _ => {}
        }
    }

    /// Visit `value`, whose leaf is `leaf` and whose place in this call is `at`.
    fn walk(&mut self, value: &Value, leaf: &str, at: &str) {
        match value {
            Value::String(text) => self.string(text, leaf, || format!("`{at}`")),
            Value::Array(items) => {
                let leaf = format!("{leaf}[]");
                for (i, item) in items.iter().enumerate() {
                    self.walk(item, &leaf, &format!("{at}[{i}]"));
                }
            }
            Value::Object(map) => {
                let keys = format!("{leaf}{{key}}");
                let values = format!("{leaf}{{}}");
                let is_map = listed(self.tool, &keys).is_some();
                for (key, item) in map {
                    // A map's key is a name, and a key of free-form JSON is text like the rest.
                    self.measure(key, &keys, || format!("a key of `{at}`"));
                    // A key too long to be a name is not repeated in a later refusal.
                    let shown = if key.len() > 64 { "*" } else { key };
                    let at = format!("{at}.{shown}");
                    if is_map {
                        self.walk(item, &values, &at);
                    } else {
                        self.walk(item, &format!("{leaf}.{key}"), &at);
                    }
                }
            }
            _ => {}
        }
    }

    /// Measure a string value, unless the stored document still holds it under its kind.
    fn string(&mut self, text: &str, leaf: &str, subject: impl FnOnce() -> String) {
        if let Some(held) = self.held.as_mut()
            && let Some(Limited(kind)) = class(self.tool, leaf)
            && let Some(left) = held
                .get_mut(&kind)
                .and_then(|of_kind| of_kind.get_mut::<str>(text))
            && *left > 0
        {
            *left -= 1;
            return;
        }
        self.measure(text, leaf, subject);
    }

    /// Count one string or key, and note it when it is the first over its limit.
    fn measure(&mut self, text: &str, leaf: &str, subject: impl FnOnce() -> String) {
        let kind = match class(self.tool, leaf) {
            Some(Outside(_)) => return,
            Some(Limited(kind)) => Some(kind),
            Some(Free(_)) | None => None,
        };
        self.total += text.len();
        if let Some(kind) = kind
            && text.len() > kind.limit()
            && self.over.is_none()
        {
            self.over = Some((subject(), text.len(), kind));
        }
    }
}

/// The refusal for one top-level path or environment name, if it is over its limit.
fn over(tool: &str, writes: bool, kind: Kind, name: &str, value: &Value) -> Option<String> {
    let (limit, noun) = (kind.limit(), kind.noun());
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
    (size > limit).then(|| {
        ended(
            format!("{subject} is {size} bytes; {tool} takes {noun}"),
            writes,
        )
    })
}

/// Every row of the tables, as the tool it is for (`None` for any) and its leaf or subtree.
#[cfg(test)]
pub(crate) fn rows() -> impl Iterator<Item = (Option<&'static str>, &'static str)> {
    let env = ENVIRONMENT_TOOLS
        .iter()
        .flat_map(|(tool, names)| names.iter().map(move |name| (Some(*tool), *name)));
    let own = BY_TOOL
        .iter()
        .flat_map(|(tool, rows)| rows.iter().map(move |(leaf, _)| (Some(*tool), *leaf)));
    let trees = SUBTREES.iter().map(|(tool, root, _)| (Some(*tool), *root));
    let common = COMMON.iter().map(|(leaf, _)| (None, *leaf));
    env.chain(own).chain(trees).chain(common)
}

/// One place in a tool's input schema where a string may be sent.
#[cfg(test)]
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Leaf {
    pub(crate) at: String,
    /// The schema names every text it takes, so any other fails to parse.
    pub(crate) closed: bool,
}

/// Every string leaf of an input `schema`, a place that takes any JSON counting as one.
#[cfg(test)]
pub(crate) fn leaves(schema: &Value) -> Vec<Leaf> {
    fn types(node: &Map<String, Value>) -> Vec<&str> {
        match node.get("type") {
            Some(Value::String(t)) => vec![t.as_str()],
            Some(Value::Array(all)) => all.iter().filter_map(Value::as_str).collect(),
            _ => Vec::new(),
        }
    }
    fn walk(root: &Value, node: &Value, at: &str, open: &mut Vec<String>, out: &mut Vec<Leaf>) {
        let leaf = |closed| Leaf {
            at: at.to_owned(),
            closed,
        };
        let node = match node {
            Value::Object(node) => node,
            // `true` takes any JSON.
            Value::Bool(true) => return out.push(leaf(false)),
            _ => return,
        };
        let closed = node.contains_key("enum") || node.contains_key("const");
        let shaped = ["$ref", "anyOf", "oneOf", "allOf", "properties", "items"]
            .iter()
            .any(|key| node.contains_key(*key));
        let types = types(node);
        if types.contains(&"string") || closed || (types.is_empty() && !shaped) {
            out.push(leaf(closed));
        }
        if let Some(Value::String(target)) = node.get("$ref")
            && !open.contains(target)
        {
            let name = target.rsplit('/').next().unwrap_or_default();
            let found = root.get("$defs").and_then(|defs| defs.get(name));
            open.push(target.clone());
            walk(root, found.expect("a known $ref"), at, open, out);
            open.pop();
        }
        for key in ["anyOf", "oneOf", "allOf", "prefixItems"] {
            let at = if key == "prefixItems" {
                format!("{at}[]")
            } else {
                at.to_owned()
            };
            for option in node
                .get(key)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                walk(root, option, &at, open, out);
            }
        }
        for (name, field) in node
            .get("properties")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            let at = if at.is_empty() {
                name.clone()
            } else {
                format!("{at}.{name}")
            };
            walk(root, field, &at, open, out);
        }
        if let Some(items) = node.get("items") {
            walk(root, items, &format!("{at}[]"), open, out);
        }
        let extra = node.get("additionalProperties");
        if let Some(extra) = extra.filter(|extra| extra.as_bool() != Some(false)) {
            out.push(Leaf {
                at: format!("{at}{{key}}"),
                closed: false,
            });
            walk(root, extra, &format!("{at}{{}}"), open, out);
        }
    }
    let mut out = Vec::new();
    walk(schema, schema, "", &mut Vec::new(), &mut out);
    out.sort();
    // A place that takes both a named text and any text is open.
    out.dedup_by(|next, kept| next.at == kept.at);
    out
}

/// Arguments that hold `text` at `leaf` and nothing else of size.
#[cfg(test)]
pub(crate) fn sample(leaf: &str, text: &str) -> Map<String, Value> {
    use serde_json::json;

    // The leaf is read from its end, wrapping the text one step at a time.
    let mut value = json!(text);
    let mut rest = leaf;
    loop {
        if let Some(outer) = rest.strip_suffix("[]") {
            (value, rest) = (json!(["ok", value]), outer);
        } else if let Some(outer) = rest.strip_suffix("{}") {
            (value, rest) = (json!({"k": value}), outer);
        } else if let Some(outer) = rest.strip_suffix("{key}") {
            (value, rest) = (json!({text: "v"}), outer);
        } else if let Some((outer, name)) = rest.rsplit_once('.') {
            (value, rest) = (json!({name: value}), outer);
        } else {
            return Map::from_iter([(rest.to_owned(), value)]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn args(value: Value) -> Map<String, Value> {
        value.as_object().expect("an object").clone()
    }

    #[test]
    fn a_leaf_is_classed_by_its_tool_before_the_common_rows_and_subtrees() {
        assert_eq!(class("create_request", "name"), Some(Limited(Name)));
        assert_eq!(class("add_example", "name"), Some(Free(OWN)));
        assert_eq!(
            class("read_environment", "name"),
            Some(Limited(Kind::Environment))
        );
        assert_eq!(class("git_commit", "paths[]"), Some(Limited(Path)));
        assert_eq!(class("set_cookie", "path"), Some(Limited(Url)));
        assert_eq!(class("update_request", "auth.token"), Some(Limited(Text)));
        assert_eq!(
            class("update_request", "auth.params[].name"),
            Some(Limited(Text))
        );
        assert_eq!(class("update_request", "authority"), None);
        assert_eq!(
            class("update_request", "body.files[].path"),
            Some(Limited(Path))
        );
        assert_eq!(class("read_request", "body.files[].path"), None);
    }

    #[test]
    fn a_sample_holds_the_text_at_its_leaf() {
        assert_eq!(Value::Object(sample("a", "x")), json!({"a": "x"}));
        assert_eq!(
            Value::Object(sample("a.b[].c", "x")),
            json!({"a": {"b": ["ok", {"c": "x"}]}})
        );
        assert_eq!(Value::Object(sample("v{}", "x")), json!({"v": {"k": "x"}}));
        assert_eq!(
            Value::Object(sample("v{key}", "x")),
            json!({"v": {"x": "v"}})
        );
    }

    #[test]
    fn a_refusal_names_the_place_in_this_call_and_never_the_text() {
        let long = "s".repeat(NAME_LIMIT + 1);
        let sent = args(json!({"path": "r.yml", "tags": ["a", "b", long]}));
        assert_eq!(
            refused("run_folder", false, Some(&sent)).as_deref(),
            Some("`tags[2]` is 1025 bytes; run_folder takes a name of at most 1024 bytes")
        );
        let sent = args(json!({"data": [{}, {"row": {long.clone(): [long]}}]}));
        assert_eq!(
            refused("run_folder", false, Some(&sent)),
            None,
            "any JSON beneath is a text"
        );
        let big = "s".repeat(TEXT_LIMIT + 1);
        let sent = args(json!({"data": [{}, {"k".repeat(65): {"deep": [big]}}]}));
        assert_eq!(
            refused("run_folder", false, Some(&sent)).as_deref(),
            Some("`data[1].*.deep[0]` is 2097153 bytes; run_folder takes a text of at most 2 MiB")
        );
    }

    #[test]
    fn a_free_string_counts_against_the_call_and_an_outside_one_does_not() {
        let big = "s".repeat(CALL_LIMIT + 1);
        let sent = args(json!({"path": "r.yml", "example": big}));
        assert_eq!(
            refused("delete_example", true, Some(&sent)).as_deref(),
            Some(
                "the arguments hold 8388614 bytes of text; delete_example takes at most 8 MiB \
                 in one call; nothing was written"
            )
        );
        let sent = args(json!({"text": big}));
        assert_eq!(refused("import_request", true, Some(&sent)), None);
    }

    #[test]
    fn the_call_limit_itself_passes() {
        let quarter = "s".repeat(TEXT_LIMIT);
        let vars =
            json!({"a": quarter, "b": quarter, "c": quarter, "d": "s".repeat(TEXT_LIMIT - 4)});
        let sent = args(json!({"vars": vars}));
        assert_eq!(refused("send_request", false, Some(&sent)), None);
        let vars =
            json!({"a": quarter, "b": quarter, "c": quarter, "d": "s".repeat(TEXT_LIMIT - 3)});
        let sent = args(json!({"vars": vars}));
        let message = refused("send_request", false, Some(&sent)).expect("refused");
        assert!(
            message.starts_with("the arguments hold 8388609 bytes"),
            "{message}"
        );
    }

    #[test]
    fn a_patch_tool_is_checked_against_its_stored_document_only() {
        let long = "s".repeat(NAME_LIMIT + 1);
        let sent = json!({"path": "r.yml", "headers": [{"name": long, "value": "v"}]});
        assert_eq!(refused("update_request", true, sent.as_object()), None);
        let none = || Ok(json!({}));
        assert_eq!(
            checked("update_request", &sent, none).unwrap_err(),
            "`headers[0].name` is 1025 bytes; update_request takes a name of at most 1024 \
             bytes; nothing was written"
        );
        let held = || Ok(json!({"headers": [{"name": long, "value": "old"}]}));
        assert_eq!(checked("update_request", &sent, held), Ok(()));
    }

    #[test]
    fn a_stored_string_is_carried_only_as_often_as_it_is_held() {
        let long = "s".repeat(NAME_LIMIT + 1);
        let twice = json!({"path": "r.yml", "tags": [long, long]});
        let held = || Ok(json!({"tags": [long]}));
        assert_eq!(
            checked("update_request", &twice, held).unwrap_err(),
            "`tags[1]` is 1025 bytes; update_request takes a name of at most 1024 bytes; \
             nothing was written"
        );
    }

    #[test]
    fn a_stored_string_is_not_carried_to_a_place_of_another_kind() {
        let long = "s".repeat(NAME_LIMIT + 1);
        let sent = json!({"path": "r.yml", "tags": [long]});
        // Neither a text the request holds nor a name in a section no patch writes is a tag.
        let held = || Ok(json!({"docs": long, "examples": [{"name": long}]}));
        assert_eq!(
            checked("update_request", &sent, held).unwrap_err(),
            "`tags[0]` is 1025 bytes; update_request takes a name of at most 1024 bytes; \
             nothing was written"
        );
        let moved = json!({"path": "r.yml", "name": long});
        let held = || Ok(json!({"tags": [long]}));
        assert_eq!(checked("update_request", &moved, held), Ok(()));
    }

    #[test]
    fn the_stored_document_is_not_read_for_a_patch_that_passes_alone() {
        let sent = json!({"path": "r.yml", "docs": "short"});
        let stored = || Err("not read".to_owned());
        assert_eq!(checked("update_request", &sent, stored), Ok(()));
        let sent = json!({"path": "r.yml", "docs": "d".repeat(TEXT_LIMIT + 1)});
        let stored = || Err("the file is gone".to_owned());
        assert_eq!(
            checked("update_request", &sent, stored).unwrap_err(),
            "the file is gone"
        );
    }

    #[test]
    fn carried_text_does_not_count_against_the_call() {
        let big = "s".repeat(TEXT_LIMIT);
        let rows: Vec<Value> = (0..5)
            .map(|i| json!({"name": format!("h{i}"), "value": big}))
            .collect();
        let sent = json!({"path": "r.yml", "headers": rows});
        let empty = || Ok(json!({}));
        let message = checked("update_request", &sent, empty).unwrap_err();
        assert!(
            message.starts_with("the arguments hold 10485") && message.contains(" of new text; "),
            "{message}"
        );
        let held = || Ok(json!({"headers": sent["headers"]}));
        assert_eq!(checked("update_request", &sent, held), Ok(()));
    }
}
