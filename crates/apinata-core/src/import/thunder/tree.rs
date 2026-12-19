//! The flat folder and request lists to the import tree, and each level's own members.

use super::model::{self, Folder, Param, PostReq, PreReq, Request, Root, Settings, Text, text};
use super::template::{rewrite, unmapped_detail};
use super::{auth, body, tests};
use crate::edit::{AuthSpec, BodySpec, KeyValue, ParamKind, VarValue, Variable};
use crate::import::budget::Budget;
use crate::import::{
    DocumentError, ImportNote, ImportedCollection, ImportedFolder, ImportedItem, ImportedRequest,
    ImportedRequestItem, NoteKind,
};
use crate::url_params::build_query_string;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};

/// The export versions whose shape is known.
const VERSIONS: &[&str] = &["1.0", "1.1", "1.2"];

/// How deep folders may nest; the tree is built recursively.
const MAX_DEPTH: usize = 64;

/// A collection export or git-sync collection file.
pub(super) fn root(value: Value, budget: &mut Budget) -> Result<ImportedCollection, DocumentError> {
    let mut referenced = HashSet::new();
    referenced_names(&value, &mut referenced);
    let root: Root = serde_json::from_value(value).map_err(|e| DocumentError::Invalid {
        message: format!("not a Thunder Client collection: {e}"),
    })?;
    let name = [root.collection_name, root.col_name]
        .into_iter()
        .flatten()
        .map(|n| n.0)
        .find(|n| !n.is_empty())
        .unwrap_or_else(|| "Untitled".to_owned());

    let mut scope = Scope::new(budget, &[]);
    if let Some(version) = root.version.map(|v| v.0)
        && !VERSIONS.contains(&version.as_str())
    {
        let detail = format!("version {version} is not a known export version; read as 1.2");
        scope.note("version", NoteKind::Converted, detail)?;
    }
    scope.rest(root.rest, String::new)?;
    let mut level = level(root.settings.unwrap_or_default(), &mut scope)?;
    let (vars, base) = match level.base_url.take() {
        Some(base) => base_url(base, &referenced, &mut scope)?,
        None => (Vec::new(), None),
    };
    let notes = scope.notes;

    let mut unwritten = Vec::new();
    let mut tree = Tree::new(root.folders, root.requests, base, &mut unwritten, budget)?;
    let items = tree.children(None, &mut Vec::new(), &level.tests, &mut unwritten, budget)?;
    Ok(ImportedCollection {
        scripts: Default::default(),
        name,
        docs: level.docs,
        auth: match level.auth {
            AuthSpec::Inherit => AuthSpec::None,
            other => other,
        },
        headers: level.headers,
        vars,
        items,
        notes,
        unwritten,
        spec_source: false,
        spec_from: None,
    })
}

/// The variable names `{{name}}` templates anywhere in the input refer to.
fn referenced_names(value: &Value, out: &mut HashSet<String>) {
    match value {
        Value::String(s) => {
            let mut rest = s.as_str();
            while let Some(open) = rest.find("{{") {
                rest = &rest[open + 2..];
                let Some(close) = rest.find("}}") else { break };
                let name = rest[..close].split([',', '|']).next().unwrap_or("").trim();
                out.insert(name.to_owned());
                rest = &rest[close + 2..];
            }
        }
        Value::Array(items) => items.iter().for_each(|v| referenced_names(v, out)),
        Value::Object(o) => o.values().for_each(|v| referenced_names(v, out)),
        _ => {}
    }
}

/// How relative request URLs reach the collection's base URL.
pub(super) struct Base {
    /// The template written in front of a relative URL.
    prefix: String,
    /// The base URL itself, when it is known here, to join its slashes.
    value: Option<String>,
}

/// A base URL that is one variable is used as the prefix; any other is kept as a collection
/// variable, renamed when the input already refers to a variable of that name.
fn base_url(
    base: String,
    referenced: &HashSet<String>,
    scope: &mut Scope,
) -> Result<(Vec<Variable>, Option<Base>), DocumentError> {
    let at = "settings.options.baseUrl";
    let value = scope.value(base, || at.to_owned())?;
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok((Vec::new(), None));
    }
    let single = trimmed.starts_with("{{")
        && trimmed.ends_with("}}")
        && trimmed.matches("{{").count() == 1
        && !trimmed.contains(['#', '|']);
    if single {
        let detail = "relative request URLs are prefixed with it";
        scope.note(at, NoteKind::Converted, detail)?;
        let base = Base {
            prefix: trimmed.to_owned(),
            value: None,
        };
        return Ok((Vec::new(), Some(base)));
    }
    let name = (1..)
        .map(|n| match n {
            1 => "baseUrl".to_owned(),
            n => format!("baseUrl_{n}"),
        })
        .find(|n| !referenced.contains(n))
        .unwrap_or_default();
    let detail = format!(
        "kept as the collection variable `{name}`; relative request URLs are prefixed with it"
    );
    scope.note(at, NoteKind::Converted, detail)?;
    let var = Variable::new(name.clone(), VarValue::Text(value.clone()));
    let base = Base {
        prefix: format!("{{{{{name}}}}}"),
        value: Some(value),
    };
    Ok((vec![var], Some(base)))
}

impl Base {
    /// `url` behind the base, unless it is absolute or starts with a variable; one slash
    /// joins the two when the base is known.
    fn join(&self, url: String) -> String {
        if is_absolute(&url) || url.starts_with("{{") {
            return url;
        }
        match &self.value {
            Some(base) if base.ends_with('/') && url.starts_with('/') => {
                format!("{}{}", self.prefix, &url[1..])
            }
            Some(base)
                if !base.ends_with('/') && !url.is_empty() && !url.starts_with(['/', '?', '#']) =>
            {
                format!("{}/{url}", self.prefix)
            }
            _ => format!("{}{url}", self.prefix),
        }
    }
}

/// Whether `url` starts with a scheme and `://`.
fn is_absolute(url: &str) -> bool {
    url.split_once("://").is_some_and(|(scheme, _)| {
        scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
    })
}

/// What a collection or folder gives the requests below it.
pub(super) struct Level {
    auth: AuthSpec,
    headers: Vec<KeyValue>,
    docs: String,
    tests: tests::Converted,
    base_url: Option<String>,
}

/// A collection's or folder's settings; its tests are noted once as copied below.
fn level(s: Settings, scope: &mut Scope) -> Result<Level, DocumentError> {
    for key in s.rest.keys() {
        let detail = match key.as_str() {
            "envId" => "the environment attached to the collection is not imported",
            "runOptions" => "run options are not imported",
            _ => "not imported",
        };
        scope.note(&format!("settings.{key}"), NoteKind::Dropped, detail)?;
    }
    let mut headers = pairs(s.headers, "settings.headers", scope)?;
    let (auth, header) = auth::auth(s.auth, "settings.auth", scope)?;
    headers.extend(header);
    let tests = tests::rows(s.tests, "settings.tests", scope)?;
    if !tests.is_empty() {
        let detail = "copied as assertions onto each request below";
        scope.note("settings.tests", NoteKind::Converted, detail)?;
    }
    let mut base_url = None;
    if let Some(options) = s.options {
        scope.rest(options.rest, || "settings.options.".to_owned())?;
        let base = text(options.base_url);
        if !base.trim().is_empty() {
            if scope.trail.is_empty() {
                base_url = Some(base);
            } else {
                let detail = "a folder base URL is not imported";
                scope.note("settings.options.baseUrl", NoteKind::Dropped, detail)?;
            }
        }
    }
    scripts(s.pre_req, s.post_req, "settings.", scope)?;
    Ok(Level {
        auth,
        headers,
        docs: model::lines(s.docs),
        tests,
        base_url,
    })
}

/// Notes for request chaining and scripts, which have no counterpart.
fn scripts(
    pre: Option<PreReq>,
    post: Option<PostReq>,
    prefix: &str,
    scope: &mut Scope,
) -> Result<(), DocumentError> {
    const SCRIPT: &str = "Thunder Client script not imported: it uses the tc API";
    if let Some(pre) = pre {
        scope.rest(pre.rest, || format!("{prefix}preReq."))?;
        if pre
            .run_requests
            .as_ref()
            .is_some_and(|v| !model::is_empty(v))
        {
            let detail = "requests run before this one are not imported";
            scope.note(
                &format!("{prefix}preReq.runRequests"),
                NoteKind::Dropped,
                detail,
            )?;
        }
        if pre
            .inline_scripts
            .as_ref()
            .is_some_and(|v| !model::is_empty(v))
        {
            let at = format!("{prefix}preReq.inlineScripts");
            scope.note(&at, NoteKind::Dropped, SCRIPT)?;
        }
    }
    if let Some(post) = post {
        scope.rest(post.rest, || format!("{prefix}postReq."))?;
        if post
            .inline_scripts
            .as_ref()
            .is_some_and(|v| !model::is_empty(v))
        {
            let at = format!("{prefix}postReq.inlineScripts");
            scope.note(&at, NoteKind::Dropped, SCRIPT)?;
        }
    }
    Ok(())
}

/// Where an entry sits: under the collection or under the folder at this index.
type Parent = Option<usize>;

/// A folder whose own settings are read and whose children are not yet, with the tests its
/// children inherit.
struct OpenFolder {
    folder: ImportedFolder,
    below: tests::Converted,
}

/// Adds the folder `open` to `items` with `below` as its items.
fn close_folder(open: Box<OpenFolder>, below: Vec<ImportedItem>, items: &mut Vec<ImportedItem>) {
    let mut folder = open.folder;
    folder.items = below;
    items.push(ImportedItem::Folder(folder));
}

/// The flat lists, indexed by parent, each entry taken once as the tree is built.
struct Tree {
    folders: Vec<Option<(Folder, Vec<ImportNote>)>>,
    requests: Vec<Option<(Value, Vec<ImportNote>)>>,
    children: HashMap<Parent, (Vec<usize>, Vec<usize>)>,
    base: Option<Base>,
}

/// How a folder's parent chain ends.
#[derive(Clone, Copy, PartialEq)]
enum Chain {
    Unknown,
    Walking,
    Rooted,
    Loop,
    IntoLoop,
}

impl Tree {
    /// Read the folders, place every folder and request under its container, and sort each
    /// container's folders, then requests, by sort number. A folder or request whose container
    /// is missing, or whose folders form a loop, goes to the collection root with a note.
    fn new(
        folders: Option<Vec<Value>>,
        requests: Option<Vec<Value>>,
        base: Option<Base>,
        unwritten: &mut Vec<ImportNote>,
        budget: &mut Budget,
    ) -> Result<Tree, DocumentError> {
        let mut read: Vec<(Folder, Vec<ImportNote>)> = Vec::new();
        for (i, value) in folders.unwrap_or_default().into_iter().enumerate() {
            let own = raw_name(&value);
            match serde_json::from_value::<Folder>(value) {
                Ok(f) => read.push((f, Vec::new())),
                Err(e) => {
                    let detail = format!("folders[{i}] not imported: {e}");
                    unwritten.push(budget.note_at(&[], &[&own], NoteKind::Dropped, detail)?);
                }
            }
        }
        let mut ids: HashMap<String, usize> = HashMap::new();
        for (i, (f, _)) in read.iter().enumerate() {
            if let Some(id) =
                f.id.as_ref()
                    .map(|t| t.0.clone())
                    .filter(|id| !id.is_empty())
            {
                ids.entry(id).or_insert(i);
            }
        }
        let raw_parent: Vec<Result<Parent, String>> = read
            .iter()
            .map(
                |(f, _)| match f.container_id.as_ref().map_or("", |t| t.0.as_str()) {
                    "" => Ok(None),
                    id => ids.get(id).map(|&p| Some(p)).ok_or_else(|| id.to_owned()),
                },
            )
            .collect();

        // Walk each parent chain once, marking every folder on it rooted, in a loop, or leading
        // into one.
        let mut chain = vec![Chain::Unknown; read.len()];
        for start in 0..read.len() {
            let mut path = Vec::new();
            let mut at = start;
            let end = loop {
                match chain[at] {
                    Chain::Rooted => break Chain::Rooted,
                    Chain::Loop | Chain::IntoLoop => break Chain::IntoLoop,
                    Chain::Walking => {
                        // The loop is the walked path from `at` on; the folders before lead in.
                        let start = path.iter().position(|&p| p == at).unwrap_or(0);
                        for &i in &path[start..] {
                            chain[i] = Chain::Loop;
                        }
                        path.truncate(start);
                        break Chain::IntoLoop;
                    }
                    Chain::Unknown => {}
                }
                chain[at] = Chain::Walking;
                path.push(at);
                match raw_parent[at] {
                    Ok(Some(p)) => at = p,
                    _ => break Chain::Rooted,
                }
            };
            for i in path {
                chain[i] = end;
            }
        }

        let mut children: HashMap<Parent, (Vec<usize>, Vec<usize>)> = HashMap::new();
        for (i, (f, notes)) in read.iter_mut().enumerate() {
            let detail = match (&raw_parent[i], chain[i]) {
                (_, Chain::Loop) => {
                    Some("its parent folders form a loop; placed at the collection root".to_owned())
                }
                (_, Chain::IntoLoop) => Some(
                    "its parent folders lead into a loop; placed at the collection root".to_owned(),
                ),
                (Err(missing), _) => Some(format!(
                    "the parent folder `{missing}` is missing; placed at the collection root"
                )),
                (Ok(_), _) => None,
            };
            let parent = match detail {
                Some(detail) => {
                    let own = name(f.name.as_ref());
                    let at = [own.as_str(), "containerId"];
                    notes.push(budget.note_at(&[], &at, NoteKind::Converted, detail)?);
                    None
                }
                None => raw_parent[i].clone().unwrap_or(None),
            };
            children.entry(parent).or_default().0.push(i);
        }
        // Every placed folder must sit within the depth limit, counted along placed parents.
        let placed: HashMap<usize, Parent> = children
            .iter()
            .flat_map(|(p, (fs, _))| fs.iter().map(move |&f| (f, *p)))
            .collect();
        for i in 0..read.len() {
            let (mut depth, mut at) = (1, placed.get(&i).copied().flatten());
            while let Some(p) = at {
                depth += 1;
                if depth > MAX_DEPTH {
                    return Err(DocumentError::Invalid {
                        message: format!("folders nest deeper than {MAX_DEPTH} levels"),
                    });
                }
                at = placed.get(&p).copied().flatten();
            }
        }

        let mut kept: Vec<Option<(Value, Vec<ImportNote>)>> = Vec::new();
        for (i, value) in requests.unwrap_or_default().into_iter().enumerate() {
            if !value.is_object() {
                let detail = format!("requests[{i}] is not a request object; not imported");
                unwritten.push(budget.note_at(&[], &["collection"], NoteKind::Dropped, detail)?);
                continue;
            }
            let own = raw_name(&value);
            let mut notes = Vec::new();
            let parent = match value
                .get("containerId")
                .and_then(Value::as_str)
                .unwrap_or("")
            {
                "" => None,
                id => match ids.get(id) {
                    Some(&p) => Some(p),
                    None => {
                        let detail =
                            format!("the folder `{id}` is missing; placed at the collection root");
                        let at = [own.as_str(), "containerId"];
                        notes.push(budget.note_at(&[], &at, NoteKind::Converted, detail)?);
                        None
                    }
                },
            };
            children.entry(parent).or_default().1.push(kept.len());
            kept.push(Some((value, notes)));
        }

        let folder_sort: Vec<f64> = read.iter().map(|(f, _)| sort_key(f.sort_num)).collect();
        let request_sort: Vec<f64> = kept
            .iter()
            .map(|e| {
                sort_key(
                    e.as_ref()
                        .and_then(|(v, _)| v.get("sortNum"))
                        .and_then(Value::as_f64),
                )
            })
            .collect();
        for (folders, requests) in children.values_mut() {
            folders.sort_by(|a, b| folder_sort[*a].total_cmp(&folder_sort[*b]));
            requests.sort_by(|a, b| request_sort[*a].total_cmp(&request_sort[*b]));
        }
        Ok(Tree {
            folders: read.into_iter().map(Some).collect(),
            requests: kept,
            children,
            base,
        })
    }

    /// The folders, then the requests, placed under `parent`; `seq` counts only those
    /// written. This and `folder` are the two frames a nesting level costs, so neither holds
    /// an item by value. The recursion is bounded by `MAX_DEPTH`.
    fn children(
        &mut self,
        parent: Parent,
        trail: &mut Vec<String>,
        inherited: &tests::Converted,
        unwritten: &mut Vec<ImportNote>,
        budget: &mut Budget,
    ) -> Result<Vec<ImportedItem>, DocumentError> {
        let (folders, requests) = self.children.remove(&parent).unwrap_or_default();
        let mut items = Vec::new();
        for i in folders {
            self.folder(i, &mut items, trail, inherited, unwritten, budget)?;
        }
        self.add_requests(requests, &mut items, trail, inherited, unwritten, budget)?;
        Ok(items)
    }

    /// Adds the requests of one level to `items`, in their sorted order.
    fn add_requests(
        &mut self,
        requests: Vec<usize>,
        items: &mut Vec<ImportedItem>,
        trail: &mut Vec<String>,
        inherited: &tests::Converted,
        unwritten: &mut Vec<ImportNote>,
        budget: &mut Budget,
    ) -> Result<(), DocumentError> {
        for i in requests {
            let Some((value, notes)) = self.requests[i].take() else {
                continue;
            };
            let seq = items.len() as u64 + 1;
            if let Some(r) = self.request(value, notes, seq, trail, inherited, unwritten, budget)? {
                items.push(ImportedItem::Request(r));
            }
        }
        Ok(())
    }

    /// Adds the folder `index` and everything below it to `items`, unless it was placed before.
    fn folder(
        &mut self,
        index: usize,
        items: &mut Vec<ImportedItem>,
        trail: &mut Vec<String>,
        inherited: &tests::Converted,
        unwritten: &mut Vec<ImportNote>,
        budget: &mut Budget,
    ) -> Result<(), DocumentError> {
        let seq = items.len() as u64 + 1;
        let Some(open) = self.open_folder(index, seq, trail, inherited, budget)? else {
            return Ok(());
        };
        let below = self.children(Some(index), trail, &open.below, unwritten, budget);
        trail.pop();
        close_folder(open, below?, items);
        Ok(())
    }

    /// Reads the folder's own settings and pushes its name on `trail`; `None` when the folder
    /// was placed before.
    fn open_folder(
        &mut self,
        index: usize,
        seq: u64,
        trail: &mut Vec<String>,
        inherited: &tests::Converted,
        budget: &mut Budget,
    ) -> Result<Option<Box<OpenFolder>>, DocumentError> {
        let Some((f, mut notes)) = self.folders[index].take() else {
            return Ok(None);
        };
        budget.entry()?;
        let name = name(f.name.as_ref());
        trail.push(name.clone());
        let mut scope = Scope::new(budget, trail);
        scope.rest(f.rest, String::new)?;
        let level = level(f.settings.unwrap_or_default(), &mut scope)?;
        notes.extend(scope.notes);
        Ok(Some(Box::new(OpenFolder {
            below: inherited.and(&level.tests),
            folder: ImportedFolder {
                scripts: Default::default(),
                name,
                seq,
                docs: level.docs,
                auth: level.auth,
                headers: level.headers,
                vars: Vec::new(),
                items: Vec::new(),
                notes,
            },
        })))
    }

    /// A request, or `None` with an unwritten note when it is of another kind or its members
    /// have the wrong types.
    #[allow(clippy::too_many_arguments)]
    fn request(
        &self,
        value: Value,
        mut notes: Vec<ImportNote>,
        seq: u64,
        trail: &mut Vec<String>,
        inherited: &tests::Converted,
        unwritten: &mut Vec<ImportNote>,
        budget: &mut Budget,
    ) -> Result<Option<ImportedRequestItem>, DocumentError> {
        let own = raw_name(&value);
        let mut r: Request = match serde_json::from_value(value) {
            Ok(r) => r,
            Err(e) => {
                let detail = format!("not imported: {e}");
                unwritten.push(budget.note_at(trail, &[&own], NoteKind::Dropped, detail)?);
                return Ok(None);
            }
        };
        let kind = text(r.req_type.take());
        if !kind.is_empty() && !is_http_kind(&kind) {
            let detail = format!("a `{kind}` request is not imported; only HTTP requests are");
            unwritten.push(budget.note_at(trail, &[&own], NoteKind::Skipped, detail)?);
            return Ok(None);
        }
        budget.entry()?;
        trail.push(own);
        let mut scope = Scope::new(budget, trail);
        let request = self.members(r, inherited, &mut scope);
        notes.extend(scope.notes);
        let name = trail.pop().unwrap_or_default();
        Ok(Some(ImportedRequestItem {
            name,
            seq,
            request: request?,
            notes,
            operation_id: None,
        }))
    }

    /// A request's own members, with the tests of the levels above it first.
    fn members(
        &self,
        r: Request,
        inherited: &tests::Converted,
        scope: &mut Scope,
    ) -> Result<ImportedRequest, DocumentError> {
        scope.rest(r.rest, String::new)?;
        let mut url = scope.value(text(r.url), || "url".to_owned())?;
        let params = params(r.params, scope)?;
        for p in params.iter().filter(|p| p.kind == ParamKind::Path) {
            url = path_variable(&url, &p.name);
        }
        if let Some(base) = &self.base {
            url = base.join(url);
        }
        let mut headers = pairs(r.headers, "headers", scope)?;
        let body = body::body(r.body, scope)?;
        let (auth, header) = auth::auth(r.auth, "auth", scope)?;
        headers.extend(header);
        let own = tests::rows(r.tests, "tests", scope)?;
        scripts(r.pre_req, r.post_req, "", scope)?;
        let all = inherited.and(&own);
        for _ in 0..inherited.len() {
            scope.budget.entry()?;
        }
        let method = Some(text(r.method)).filter(|m| !m.trim().is_empty());
        let mut request = ImportedRequest::new(method.unwrap_or_else(|| "GET".to_owned()), url);
        if matches!(body, BodySpec::Graphql { .. }) {
            if !request.method.eq_ignore_ascii_case("POST") {
                let detail = format!("a GraphQL request is sent as POST, not {}", request.method);
                scope.note("method", NoteKind::Converted, detail)?;
            }
            request.method = "POST".to_owned();
            request.kind = crate::request::RequestKind::Graphql;
        }
        request.url = with_query(request.url, &params);
        request.params = params;
        request.headers = headers;
        request.body = body;
        request.auth = auth;
        request.docs = model::lines(r.docs);
        request.assertions = all.assertions;
        request.post_response_vars = all.vars;
        Ok(request)
    }
}

/// A `reqType` naming an HTTP method, as old files write it, or server-sent events, which are
/// a plain GET.
fn is_http_kind(kind: &str) -> bool {
    matches!(
        kind.to_ascii_lowercase().as_str(),
        "get" | "post" | "put" | "patch" | "del" | "delete" | "head" | "options" | "sse"
    )
}

/// Missing sort numbers sort last, keeping their input order.
fn sort_key(n: Option<f64>) -> f64 {
    n.filter(|n| !n.is_nan()).unwrap_or(f64::INFINITY)
}

/// `url` with each `{name}` path variable, not part of a `{{template}}`, as `:name`.
fn path_variable(url: &str, name: &str) -> String {
    let needle = format!("{{{name}}}");
    let mut out = String::with_capacity(url.len());
    let mut rest = url;
    while let Some(at) = rest.find(&needle) {
        let before = rest[..at].ends_with('{');
        let after = rest[at + needle.len()..].starts_with('}');
        out.push_str(&rest[..at]);
        if before || after {
            out.push_str(&needle);
        } else {
            out.push(':');
            out.push_str(name);
        }
        rest = &rest[at + needle.len()..];
    }
    out.push_str(rest);
    out
}

/// `url` with the enabled query params added when it has no query of its own; otherwise
/// the URL already holds them, as Thunder Client keeps the two in step.
fn with_query(url: String, params: &[crate::edit::Param]) -> String {
    if url.contains('?') {
        return url;
    }
    let enabled = params
        .iter()
        .filter(|p| p.enabled && p.kind == ParamKind::Query);
    let query = build_query_string(enabled.map(|p| (p.name.as_str(), p.value.as_str())));
    if query.is_empty() {
        return url;
    }
    match url.split_once('#') {
        Some((head, fragment)) => format!("{head}?{query}#{fragment}"),
        None => format!("{url}?{query}"),
    }
}

/// Query params and path variables in order.
fn params(
    list: Option<Vec<Param>>,
    scope: &mut Scope,
) -> Result<Vec<crate::edit::Param>, DocumentError> {
    let mut out = Vec::new();
    for (i, p) in list.unwrap_or_default().into_iter().enumerate() {
        scope.entry()?;
        scope.rest(p.rest, || format!("params[{i}]."))?;
        let value = scope.value(text(p.value), || format!("params[{i}].value"))?;
        let kind = if p.is_path == Some(true) {
            ParamKind::Path
        } else {
            ParamKind::Query
        };
        let mut param = crate::edit::Param::new(text(p.name), value, kind);
        param.enabled = p.is_disabled != Some(true);
        out.push(param);
    }
    Ok(out)
}

/// Headers or form fields in order, `isDisabled` as not enabled; names stay verbatim and
/// values have their templates rewritten.
pub(super) fn pairs(
    list: Option<Vec<model::Pair>>,
    member: &str,
    scope: &mut Scope,
) -> Result<Vec<KeyValue>, DocumentError> {
    let mut out = Vec::new();
    for (i, p) in list.unwrap_or_default().into_iter().enumerate() {
        scope.entry()?;
        scope.rest(p.rest, || format!("{member}[{i}]."))?;
        let value = scope.value(text(p.value), || format!("{member}[{i}].value"))?;
        let name = scope.value(text(p.name), || format!("{member}[{i}].name"))?;
        let mut entry = KeyValue::new(name, value);
        entry.enabled = p.is_disabled != Some(true);
        out.push(entry);
    }
    Ok(out)
}

fn name(member: Option<&Text>) -> String {
    member
        .map(|n| n.0.clone())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "Untitled".to_owned())
}

/// The name of an entry that may not deserialise, for the source of its note.
fn raw_name(value: &Value) -> String {
    let name = value.get("name").filter(|n| !n.is_null());
    let name = name.and_then(|n| serde_json::from_value::<Text>(n.clone()).ok());
    name.map(|n| n.0)
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "Untitled".to_owned())
}

/// The notes of one collection, folder or request, sourced at its `trail`.
pub(super) struct Scope<'a> {
    pub(super) budget: &'a mut Budget,
    trail: &'a [String],
    pub(super) notes: Vec<ImportNote>,
}

impl<'a> Scope<'a> {
    fn new(budget: &'a mut Budget, trail: &'a [String]) -> Scope<'a> {
        Scope {
            budget,
            trail,
            notes: Vec::new(),
        }
    }

    /// A note on the member at `path`; the collection's members are sourced
    /// `collection / <path>`.
    pub(super) fn note(
        &mut self,
        path: &str,
        kind: NoteKind,
        detail: impl Into<String>,
    ) -> Result<(), DocumentError> {
        let tail: &[&str] = if self.trail.is_empty() {
            &["collection", path]
        } else {
            &[path]
        };
        let note = self.budget.note_at(self.trail, tail, kind, detail)?;
        self.notes.push(note);
        Ok(())
    }

    /// `text` with its system variables renamed; templates with no counterpart add one note
    /// at the path `at` builds.
    pub(super) fn value(
        &mut self,
        text: String,
        at: impl FnOnce() -> String,
    ) -> Result<String, DocumentError> {
        let (text, unmapped) = rewrite(&text);
        if !unmapped.is_empty() {
            let detail = unmapped_detail(&unmapped);
            self.note(&at(), NoteKind::NeedsInput, detail)?;
        }
        Ok(text)
    }

    /// A dropped note for each member no field declares, its path `prefix` then the key.
    pub(super) fn rest(
        &mut self,
        rest: Map<String, Value>,
        prefix: impl Fn() -> String,
    ) -> Result<(), DocumentError> {
        for key in rest.keys() {
            let path = prefix() + key;
            self.note(&path, NoteKind::Dropped, "not imported")?;
        }
        Ok(())
    }

    /// Charge one emitted entry, such as a form field.
    pub(super) fn entry(&mut self) -> Result<(), DocumentError> {
        self.budget.entry()
    }
}

/// Notes sourced from an ancestor trail plus tail names.
trait NoteAt {
    fn note_at(
        &mut self,
        trail: &[String],
        tail: &[&str],
        kind: NoteKind,
        detail: impl Into<String>,
    ) -> Result<ImportNote, DocumentError>;
}

impl NoteAt for Budget {
    /// A note sourced from the `trail` and `tail` names joined by ` / `, charged before its
    /// source is built.
    fn note_at(
        &mut self,
        trail: &[String],
        tail: &[&str],
        kind: NoteKind,
        detail: impl Into<String>,
    ) -> Result<ImportNote, DocumentError> {
        let mut pieces: Vec<&str> = Vec::new();
        for (i, part) in trail
            .iter()
            .map(String::as_str)
            .chain(tail.iter().copied())
            .enumerate()
        {
            if i > 0 {
                pieces.push(" / ");
            }
            pieces.push(part);
        }
        self.note_from(&pieces, kind, detail)
    }
}
