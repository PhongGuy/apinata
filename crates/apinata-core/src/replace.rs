//! Replacing text across a collection's requests and its folder and collection scripts,
//! through the same edit setters the editor uses so unchanged bytes stay byte-identical.

use crate::collection::{Collection, FOLDER_FILE, ROOT_FILE};
use crate::document::Document;
use crate::edit::{BodySpec, KeyValue, MultipartValue, Param, ParamKind};
use crate::error::SaveError;
use crate::item_path::ItemPath;
use crate::regex::RegexPool;
use crate::request::RequestFile;
use crate::script::ScriptPhase;
use crate::search::{
    CONFIG_PHASES, Matcher, SEARCHED_PHASES, SearchError, SearchField, SearchHit, SearchItem,
    SearchOptions, walk_order,
};
use std::collections::HashMap;

/// How much a replace touches.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ReplaceScope {
    /// Every match in every searched field.
    All,
    /// Only the first match in the field the hit describes: its item, field and key.
    Hit(SearchHit),
}

impl ReplaceScope {
    /// Every match everywhere.
    pub fn all() -> Self {
        ReplaceScope::All
    }

    /// The first match in the field of `hit`. The hit must come from a search run after the
    /// last change to the collection; a field that no longer holds a match is left alone.
    pub fn hit(hit: SearchHit) -> Self {
        ReplaceScope::Hit(hit)
    }
}

/// What a replace did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ReplaceReport {
    /// Matches replaced, in files that were saved.
    pub replaced: usize,
    /// Files rewritten: requests, folder.yml and opencollection.yml.
    pub files_changed: usize,
    /// Item paths of the rewritten files in walk order (a folder's as `<folder>/folder.yml`,
    /// the collection's as `opencollection.yml`); skipped and failed ones are absent.
    pub changed_paths: Vec<ItemPath>,
    /// Names of items with matches that were left alone because they hold unsaved edits.
    pub skipped_unsaved: Vec<String>,
    /// Items that could not be edited or saved, with the reason; each is left as on disk.
    pub failed: Vec<(String, String)>,
    /// A script changed, so its new hash asks for trust again.
    pub scripts_changed: bool,
}

impl ReplaceReport {
    /// One line for a toast or a terminal.
    pub fn summary(&self) -> String {
        let files = if self.files_changed == 1 {
            "file"
        } else {
            "files"
        };
        let mut out = format!(
            "Replaced {} in {} {files}",
            self.replaced, self.files_changed
        );
        if !self.skipped_unsaved.is_empty() {
            out.push_str(&format!(
                "; skipped {} with unsaved edits",
                self.skipped_unsaved.len()
            ));
        }
        if self.scripts_changed {
            out.push_str("; scripts changed, they will ask for trust again");
        }
        if !self.failed.is_empty() {
            out.push_str(&format!("; {} failed", self.failed.len()));
        }
        out
    }
}

/// The searched fields of one request, copied out so they can be edited and written back.
/// It mirrors the request walk in `search.rs`, which must cover exactly the same fields; the
/// config script walk there is mirrored by `Editor::scripts`.
struct Model {
    name: String,
    url: String,
    params: Vec<Param>,
    headers: Vec<KeyValue>,
    body: BodySpec,
    scripts: Vec<(ScriptPhase, String)>,
    docs: String,
}

/// Which setters a pass over a model needs.
#[derive(Default)]
struct Touched {
    name: bool,
    url: bool,
    params: bool,
    headers: bool,
    body: bool,
    scripts: Vec<ScriptPhase>,
    docs: bool,
}

/// What a replace will write to one item, worked out before any item is saved.
struct Edit {
    item: SearchItem,
    path: ItemPath,
    name: String,
    /// The hash of the file's bytes the edit was worked out from. Settling one item's conflict
    /// can reload others, and an edit of older text must not be written over the new.
    loaded: Option<u64>,
    change: Change,
    count: usize,
}

enum Change {
    Request {
        model: Model,
        touched: Touched,
    },
    /// A folder's or the collection's scripts, only those that changed.
    Scripts(Vec<(ScriptPhase, String)>),
}

/// Applies one replacement to fields in search order, counting what it changed.
struct Editor<'a> {
    matcher: &'a Matcher,
    replacement: &'a str,
    target: Option<&'a SearchHit>,
    pool: &'a mut RegexPool,
    count: usize,
    done: bool,
    /// Fields passed so far in this request, per field and key, to tell repeats apart.
    seen: HashMap<(SearchField, Option<String>), usize>,
}

impl<'a> Editor<'a> {
    fn new(
        matcher: &'a Matcher,
        replacement: &'a str,
        target: Option<&'a SearchHit>,
        pool: &'a mut RegexPool,
    ) -> Self {
        Editor {
            matcher,
            replacement,
            target,
            pool,
            count: 0,
            done: false,
            seen: HashMap::new(),
        }
    }

    fn apply(
        &mut self,
        field: SearchField,
        key: Option<&str>,
        text: &mut String,
    ) -> Result<bool, SearchError> {
        let slot = self
            .seen
            .entry((field, key.map(str::to_owned)))
            .or_default();
        let occurrence = *slot;
        *slot += 1;
        if self.done {
            return Ok(false);
        }
        if let Some(t) = self.target
            && (t.field != field || t.key.as_deref() != key || t.occurrence != occurrence)
        {
            return Ok(false);
        }
        let first_only = self.target.is_some();
        let replaced = (self.matcher).replace(text, self.replacement, first_only, self.pool)?;
        let Some((new, n)) = replaced else {
            return Ok(false);
        };
        *text = new;
        self.count += n;
        self.done = first_only;
        Ok(true)
    }

    fn model(&mut self, m: &mut Model) -> Result<Touched, SearchError> {
        use SearchField::*;
        let mut t = Touched {
            name: self.apply(Name, None, &mut m.name)?,
            url: self.apply(Url, None, &mut m.url)?,
            ..Touched::default()
        };
        for p in m.params.iter_mut().filter(|p| p.kind == ParamKind::Path) {
            let key = p.name.clone();
            t.params |= self.apply(PathParam, Some(&key), &mut p.name)?;
            t.params |= self.apply(PathParam, Some(&key), &mut p.value)?;
        }
        for h in &mut m.headers {
            let key = h.name.clone();
            t.headers |= self.apply(HeaderName, Some(&key), &mut h.name)?;
            t.headers |= self.apply(HeaderValue, Some(&key), &mut h.value)?;
        }
        t.body = self.body(&mut m.body)?;
        for (phase, code) in &mut m.scripts {
            if self.apply(Script, Some(phase.as_str()), code)? {
                t.scripts.push(*phase);
            }
        }
        t.docs = self.apply(Docs, None, &mut m.docs)?;
        Ok(t)
    }

    /// The scripts of a folder or the collection that changed, with their new code.
    fn scripts(
        &mut self,
        script: impl Fn(ScriptPhase) -> String,
    ) -> Result<Vec<(ScriptPhase, String)>, SearchError> {
        let mut changed = Vec::new();
        for phase in CONFIG_PHASES {
            let mut code = script(phase);
            if self.apply(SearchField::Script, Some(phase.as_str()), &mut code)? {
                changed.push((phase, code));
            }
        }
        Ok(changed)
    }

    fn body(&mut self, body: &mut BodySpec) -> Result<bool, SearchError> {
        use SearchField::Body;
        let mut changed = false;
        match body {
            BodySpec::Json(t) | BodySpec::Xml(t) | BodySpec::Text(t) | BodySpec::Sparql(t) => {
                changed |= self.apply(Body, None, t)?;
            }
            BodySpec::FormUrlEncoded(fields) => {
                for f in fields {
                    let key = f.name.clone();
                    changed |= self.apply(Body, Some(&key), &mut f.name)?;
                    changed |= self.apply(Body, Some(&key), &mut f.value)?;
                }
            }
            BodySpec::Multipart(fields) => {
                for f in fields {
                    let key = f.name.clone();
                    changed |= self.apply(Body, Some(&key), &mut f.name)?;
                    match &mut f.value {
                        MultipartValue::Text(t) => changed |= self.apply(Body, Some(&key), t)?,
                        // Search offers an empty value for files; counting it keeps the
                        // occurrence indexes of the two walks equal.
                        _ => {
                            self.apply(Body, Some(&key), &mut String::new())?;
                        }
                    }
                }
            }
            BodySpec::Graphql { query, variables } => {
                changed |= self.apply(Body, Some("query"), query)?;
                changed |= self.apply(Body, Some("variables"), variables)?;
            }
            _ => {}
        }
        Ok(changed)
    }
}

impl Model {
    fn of(r: &RequestFile) -> Self {
        Model {
            name: r.name().to_owned(),
            url: r.url().to_owned(),
            params: r.params(),
            headers: r.headers(),
            body: r.body(),
            scripts: SEARCHED_PHASES.iter().map(|&p| (p, r.script(p))).collect(),
            docs: r.docs(),
        }
    }

    /// Write the touched parts back. Headers go first: they are the one setter that can fail,
    /// so a refusal leaves nothing half applied. Params precede the URL so a URL whose implied
    /// params changed re-derives them from the edited ones.
    fn write(self, r: &mut RequestFile, t: &Touched) -> Result<(), crate::EditError> {
        if t.headers {
            r.set_headers(self.headers)?;
        }
        if t.name {
            r.set_name(self.name);
        }
        if t.params {
            r.set_params(self.params);
        }
        if t.url {
            r.replace_url(self.url);
        }
        if t.body {
            r.set_body(self.body);
        }
        for (phase, code) in self.scripts {
            if t.scripts.contains(&phase) {
                r.set_script(phase, code);
            }
        }
        if t.docs {
            r.set_docs(self.docs);
        }
        Ok(())
    }
}

impl Collection {
    /// Replace `query` with `replacement` in the fields [`search_with`](Self::search_with)
    /// covers, request fields and folder and collection scripts alike, saving each changed
    /// file through its edit setters so the rest of its bytes stay as they were. In regex mode
    /// `$1`..`$99`, `${n}`, `$&` and `$$` expand in the replacement. Files with unsaved edits
    /// are skipped and named; one that cannot be edited or saved is reloaded from disk and
    /// reported in `failed`, as is one whose newer text was read from disk while an earlier file
    /// was saved. Fails only for a pattern that is invalid or needs more work than the limit
    /// allows on any item, before anything changes. A URL replace rewrites an existing `params`
    /// block only when it changed the params the URL implies, and never adds one.
    pub fn replace(
        &mut self,
        query: &str,
        replacement: &str,
        options: &SearchOptions,
        scope: ReplaceScope,
    ) -> Result<ReplaceReport, SearchError> {
        self.replace_in(query, replacement, options, scope, RegexPool::new())
    }

    /// [`replace`](Self::replace) with every field spending from `pool`. All edits are worked
    /// out before the first is made, so a limit reached on the last item leaves each file as it
    /// was, in memory and on disk.
    pub(crate) fn replace_in(
        &mut self,
        query: &str,
        replacement: &str,
        options: &SearchOptions,
        scope: ReplaceScope,
        mut pool: RegexPool,
    ) -> Result<ReplaceReport, SearchError> {
        let matcher = Matcher::new(query, options)?;
        let mut report = ReplaceReport::default();
        if matcher.is_blank() {
            return Ok(report);
        }
        let target = match &scope {
            ReplaceScope::Hit(h) => Some(h),
            _ => None,
        };
        let mut edits = Vec::new();
        for (item, path) in walk_order(self) {
            if target.is_some_and(|t| t.item != item || t.path != path) {
                continue;
            }
            let mut editor = Editor::new(&matcher, replacement, target, &mut pool);
            edits.extend(self.plan_edit(item, path, &mut editor)?);
        }
        for edit in edits {
            self.write_edit(edit, &mut report);
        }
        Ok(report)
    }

    /// The document an edit of `item` goes to; `None` when the item, or a folder's
    /// `folder.yml`, is not loaded.
    fn searched_document(&self, item: SearchItem, path: &ItemPath) -> Option<&Document> {
        match item {
            SearchItem::Request => self.request(path).map(RequestFile::document),
            SearchItem::Folder => self.folder(path)?.document(),
            SearchItem::Collection => Some(self.file().document()),
        }
    }

    /// The edit of one item; `None` when nothing in it matched. A folder without a loaded file
    /// is passed over, so no `folder.yml` is ever created.
    fn plan_edit(
        &self,
        item: SearchItem,
        path: ItemPath,
        editor: &mut Editor<'_>,
    ) -> Result<Option<Edit>, SearchError> {
        let Some(loaded) = self
            .searched_document(item, &path)
            .map(Document::loaded_hash)
        else {
            return Ok(None);
        };
        let planned = match item {
            SearchItem::Request => match self.request(&path) {
                Some(request) => {
                    let mut model = Model::of(request);
                    let touched = editor.model(&mut model)?;
                    Some((request.name(), Change::Request { model, touched }))
                }
                None => None,
            },
            SearchItem::Folder => match self.folder(&path).and_then(|f| Some((f, f.file()?))) {
                Some((folder, file)) => {
                    let scripts = editor.scripts(|phase| file.script(phase))?;
                    Some((folder.name(), Change::Scripts(scripts)))
                }
                None => None,
            },
            SearchItem::Collection => {
                let scripts = editor.scripts(|phase| self.file().script(phase))?;
                Some((self.name(), Change::Scripts(scripts)))
            }
        };
        let count = editor.count;
        Ok(planned.filter(|_| count > 0).map(|(name, change)| Edit {
            name: name.to_owned(),
            item,
            path,
            loaded,
            change,
            count,
        }))
    }

    /// Save one edit, unless its item holds unsaved edits or is no longer what the edit was
    /// worked out from. Working it out again could hit a limit after other files were saved.
    fn write_edit(&mut self, edit: Edit, report: &mut ReplaceReport) {
        let now = self
            .searched_document(edit.item, &edit.path)
            .map(|doc| (doc.is_dirty(), doc.loaded_hash()));
        match now {
            Some((true, _)) => report.skipped_unsaved.push(edit.name),
            Some((false, loaded)) if loaded == edit.loaded => match edit.change {
                Change::Request { model, touched } => {
                    self.write_request(edit.path, edit.name, model, &touched, edit.count, report)
                }
                Change::Scripts(scripts) => self.write_config(
                    edit.item, &edit.path, edit.name, scripts, edit.count, report,
                ),
            },
            _ => {
                let file = match edit.item {
                    SearchItem::Request => Some(edit.path),
                    SearchItem::Folder => edit.path.join(FOLDER_FILE),
                    SearchItem::Collection => ItemPath::new(ROOT_FILE),
                };
                let path = file.map_or_else(|| self.root().to_owned(), |f| f.to_path(self.root()));
                let reason = SaveError::Conflict { path }.to_string();
                report.failed.push((edit.name, reason));
            }
        }
    }

    /// Save one request's edit through its setters.
    fn write_request(
        &mut self,
        path: ItemPath,
        name: String,
        model: Model,
        touched: &Touched,
        count: usize,
        report: &mut ReplaceReport,
    ) {
        let Some(request) = self.request_mut(&path) else {
            return;
        };
        let outcome = model
            .write(request, touched)
            .map_err(|e| e.to_string())
            .and_then(|()| request.save().map_err(|e| e.to_string()));
        match outcome {
            Ok(()) => {
                report.replaced += count;
                report.files_changed += 1;
                report.changed_paths.push(path);
                report.scripts_changed |= !touched.scripts.is_empty();
            }
            Err(reason) => {
                // Drop the half-edited model by reading the file back.
                let reason = match RequestFile::load(request.path()) {
                    Ok(fresh) => {
                        *request = fresh;
                        reason
                    }
                    Err(e) => format!(
                        "{reason}; reloading it also failed ({e}), so memory may still hold the edit"
                    ),
                };
                report.failed.push((name, reason));
            }
        }
    }

    /// Save the changed scripts of a folder's `folder.yml` or of `opencollection.yml`.
    fn write_config(
        &mut self,
        item: SearchItem,
        path: &ItemPath,
        name: String,
        scripts: Vec<(ScriptPhase, String)>,
        count: usize,
        report: &mut ReplaceReport,
    ) {
        let edits = scripts.into_iter();
        let (file_path, saved, shown) = if item == SearchItem::Collection {
            let file = self.file_mut();
            edits.for_each(|(phase, code)| file.set_script(phase, code));
            (
                file.path().to_owned(),
                file.save(),
                ItemPath::new(ROOT_FILE),
            )
        } else {
            let Some(file) = self.folder_file_mut(path) else {
                return;
            };
            edits.for_each(|(phase, code)| file.set_script(phase, code));
            (file.path().to_owned(), file.save(), path.join(FOLDER_FILE))
        };
        match saved {
            Ok(()) => {
                report.replaced += count;
                report.files_changed += 1;
                report.changed_paths.extend(shown);
                report.scripts_changed = true;
            }
            Err(e) => {
                // Drop the unsaved edit by settling the file against the disk again.
                let reason = match self.revert(&file_path) {
                    Ok(()) => e.to_string(),
                    Err(err) => format!(
                        "{e}; reloading it also failed ({err}), so memory may still hold the edit"
                    ),
                };
                report.failed.push((name, reason));
            }
        }
    }
}
