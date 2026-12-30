//! Refreshing an imported collection from a changed spec.

mod baseline;
mod fields;
mod reference;

pub use baseline::SpecBaseline;
pub use fields::{ChangedField, FieldHashes, file_field_hashes, operation_key, spec_field_hashes};
use reference::update_baseline;
pub use reference::{RecordedSpec, SpecLocation, can_update, recorded_spec};
pub(crate) use reference::{record_source, spec_location, unrecorded_note};

use super::protect::{held_names, keep_taken, protect_bundle};
use super::write::{is_kept, kept_reason};
use super::{
    ImportBundle, ImportError, ImportNote, ImportedItem, ImportedRequest, NoteKind, add_request,
};
use crate::collection::{Collection, Folder, Trashed};
use crate::item_path::ItemPath;
use crate::request::{RequestFile, RequestKind};
use crate::script::ScriptPhase;
use crate::trash::Trash;
use fields::refresh_fields;
pub(crate) use fields::write_examples;
use std::collections::{BTreeMap, BTreeSet};

/// How an update treats vanished operations.
#[derive(Clone, Default)]
#[non_exhaustive]
pub struct UpdateOptions {
    /// Move to the trash requests whose operation left the spec, when they are still as generated.
    pub prune: bool,
    /// Update the spec imported into this folder instead of the collection root. `None` is the
    /// root; a folder that does not exist or has no entry reports the no-baseline note.
    pub folder: Option<ItemPath>,
    /// Where each pruned request is recorded so a later restore can bring it back, as a
    /// delete is; `None` records nothing.
    pub trash_log: Option<crate::trash_log::TrashLog>,
    /// The caller undoes each prune itself from the summary's `trashed`, as the app does, so a
    /// prune with no `trash_log` needs no note on how to get it back.
    pub undo_in_session: bool,
    /// Requests whose fields are overwritten with the spec's wherever they differ, edited or
    /// not; a path the update does not match to an operation fails it with
    /// [`ImportError::NotMatched`] before anything is written.
    pub take_spec: Vec<TakeSpec>,
    /// Where the values of credentials the spec writes are kept; `None` keeps none, so each
    /// one is left for the user to enter.
    pub secrets: Option<std::sync::Arc<dyn crate::secrets::SecretStore>>,
}

impl std::fmt::Debug for UpdateOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UpdateOptions")
            .field("prune", &self.prune)
            .field("folder", &self.folder)
            .field("trash_log", &self.trash_log)
            .field("undo_in_session", &self.undo_in_session)
            .field("take_spec", &self.take_spec)
            .field("secrets", &self.secrets.is_some())
            .finish()
    }
}

/// A request, by the path an update summary reports, that takes the spec's values.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct TakeSpec {
    /// The request file, relative to the collection root.
    pub path: ItemPath,
    /// The fields to take; empty takes every spec-owned field.
    pub fields: Vec<ChangedField>,
}

impl TakeSpec {
    /// Every spec-owned field of the request at `path`.
    pub fn request(path: ItemPath) -> TakeSpec {
        TakeSpec {
            path,
            fields: Vec::new(),
        }
    }

    /// Only `fields` of the request at `path`.
    pub fn fields(path: ItemPath, fields: Vec<ChangedField>) -> TakeSpec {
        TakeSpec { path, fields }
    }

    /// Read `PATH` or `PATH:FIELD,FIELD`, fields named by [`ChangedField::id`]; the error says
    /// what is wrong.
    pub fn parse(raw: &str) -> Result<TakeSpec, String> {
        // A suffix after the last colon is a field list only when every name in it is a field.
        if let Some((path, list)) = raw.rsplit_once(':')
            && !list.contains('/')
            && !list.contains('.')
        {
            let fields = list
                .split(',')
                .map(|id| {
                    if id.trim().is_empty() {
                        return Err(format!("empty field name in {list:?}"));
                    }
                    ChangedField::from_id(id.trim()).ok_or_else(|| {
                        let known: Vec<_> = ChangedField::ALL.iter().map(|f| f.id()).collect();
                        format!("unknown field {id}; expected {}", known.join(", "))
                    })
                })
                .collect::<Result<Vec<_>, _>>()?;
            return Ok(TakeSpec::fields(request_path(path)?, fields));
        }
        Ok(TakeSpec::request(request_path(raw)?))
    }

    fn takes(&self, field: ChangedField) -> bool {
        self.fields.is_empty() || self.fields.contains(&field)
    }
}

fn request_path(raw: &str) -> Result<ItemPath, String> {
    ItemPath::new(raw)
        .filter(|p| !p.is_root())
        .ok_or_else(|| format!("invalid request path: {raw:?}"))
}

impl UpdateOptions {
    fn scope(&self) -> ItemPath {
        self.folder.clone().unwrap_or_else(ItemPath::root)
    }
}

/// The baseline of `scope`, `None` when it has none or the folder is gone.
fn scope_baseline(c: &Collection, scope: &ItemPath) -> Option<SpecBaseline> {
    c.folder(scope)?;
    c.file().spec_baseline_in(scope)
}

/// One request whose spec-owned fields were, or would be, refreshed.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct RequestChange {
    /// The request file.
    pub path: ItemPath,
    /// The fields rewritten from the spec, in [`ChangedField`] order.
    pub fields: Vec<ChangedField>,
}

/// What an update did, or with `plan_update` would do.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct UpdateSummary {
    /// New requests, by the path they are (or would be) written to.
    pub added: Vec<ItemPath>,
    /// Requests with refreshed fields.
    pub changed: Vec<RequestChange>,
    /// Matched requests with nothing to refresh.
    pub kept: Vec<ItemPath>,
    /// Requests the spec changed but a spec-owned field was edited locally; those fields stay.
    pub edited: Vec<ItemPath>,
    /// For each of those requests whose edited fields were found, which ones, in
    /// [`ChangedField`] order. A request skipped for unsaved edits has no entry.
    pub edited_fields: Vec<RequestChange>,
    /// Requests that differ from the spec where no generated value is recorded, so it is not
    /// known who changed them; those fields were not refreshed, in [`ChangedField`] order.
    pub differs: Vec<RequestChange>,
    /// Requests whose operation left the spec.
    pub orphaned: Vec<ItemPath>,
    /// Orphans removed, or that would be.
    pub pruned: Vec<ItemPath>,
    /// Each removed orphan as the trash took it, in removal order, for a caller that undoes
    /// the removal itself; always empty from `plan_update`.
    pub trashed: Vec<PrunedRequest>,
    /// Everything that needs a human's attention.
    pub notes: Vec<ImportNote>,
}

/// A request an update moved to the trash, with the spec record the update dropped for it, so
/// an in-session undo can put back both.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct PrunedRequest {
    trashed: Trashed,
    scope: ItemPath,
    key: String,
    hashes: FieldHashes,
    file: Option<String>,
}

impl PrunedRequest {
    /// Where the request was in the collection.
    pub fn item(&self) -> &ItemPath {
        self.trashed.item()
    }

    /// The trashed file, as [`Collection::trash`] reported it.
    pub fn trashed(&self) -> &Trashed {
        &self.trashed
    }

    /// Put the request back as [`Collection::restore_trashed`] does, failing the same way, then
    /// record it as generated again so later updates refresh it. The record is left alone when
    /// the operation is recorded again already or the scope lost its baseline. What goes wrong
    /// once the request is back is a returned warning: a sibling that could not be renumbered,
    /// or a record that cannot be saved, also because the root file holds unsaved edits.
    pub fn restore(
        &self,
        c: &mut Collection,
        bin: &dyn Trash,
    ) -> Result<Vec<String>, crate::error::TreeError> {
        let restored = c.restore_trashed(&self.trashed, bin)?;
        let renumber = restored
            .renumber_failure()
            .map(|why| format!("Restored, but could not renumber the siblings: {why}"));
        Ok(renumber.into_iter().chain(self.record_again(c)).collect())
    }

    /// Record the restored request as generated again; why that could not be done, if so.
    fn record_again(&self, c: &mut Collection) -> Option<String> {
        let mut baseline = scope_baseline(c, &self.scope)?;
        if baseline.get(&self.key).is_some() {
            return None;
        }
        let lost = "Restored, but later updates will leave it alone: its spec record";
        if c.file().is_dirty() {
            return Some(format!(
                "{lost} was not put back, since the collection settings have unsaved edits"
            ));
        }
        let before = baseline.clone();
        baseline.insert(self.key.clone(), self.hashes.clone());
        if let Some(file) = &self.file {
            baseline.set_file(self.key.clone(), file.clone());
        }
        c.file_mut().set_spec_baseline_in(&self.scope, &baseline);
        if let Err(e) = c.file_mut().save() {
            // Back to the saved record, so the root file is not left with an unsaved edit.
            c.file_mut().set_spec_baseline_in(&self.scope, &before);
            return Some(format!("{lost} could not be saved: {e}"));
        }
        None
    }
}

/// Report what updating `c` from `bundle` would do, without writing anything.
pub fn plan_update(
    c: &Collection,
    bundle: &ImportBundle,
    o: &UpdateOptions,
) -> Result<UpdateSummary, ImportError> {
    Ok(plan(c, bundle, o)?.summary)
}

/// Update `c` from `bundle`: refresh unedited spec-owned fields, add new operations, and move
/// the recorded baseline to match. Returns the summary `plan_update` predicted, except that a
/// request that failed to write is moved out of `changed` and `added` into a note; its baseline
/// entry stays as it was and the run continues. With `o.prune`, orphans that are still as
/// generated go to `bin`. A collection with no recorded baseline is left untouched and the
/// summary carries the no-baseline note, whatever `bin` is. Otherwise, when any prune is planned
/// and `bin` is `None` or unavailable, the call returns [`ImportError::TrashUnavailable`]
/// before writing anything.
pub fn apply_update(
    c: &mut Collection,
    bundle: &ImportBundle,
    o: &UpdateOptions,
    bin: Option<&dyn Trash>,
) -> Result<UpdateSummary, ImportError> {
    let (protected, taken) = protect_bundle(bundle, held(c, o));
    let bundle = &protected;
    let Plan {
        mut summary,
        actions,
    } = plan(c, bundle, o)?;
    // Without a baseline the plan is only its note, so that outcome wins over any refusal.
    let scope = o.scope();
    let Some((mut baseline, _)) = update_baseline(c, &scope) else {
        return Ok(summary);
    };
    // Pruned files are only ever moved to the trash, so refuse up front, before any write.
    let prunes = actions.iter().any(|a| matches!(a, Action::Prune { .. }));
    if prunes && !bin.is_some_and(|b| b.available()) {
        return Err(ImportError::TrashUnavailable);
    }
    // Every prune of this run shares one batch id, so one restore can bring them all back.
    let batch = crate::trash_log::new_batch();
    let planned_adds = std::mem::take(&mut summary.added);
    let mut planned_adds = planned_adds.into_iter();
    for action in actions {
        match action {
            Action::Refresh {
                path,
                key,
                fields,
                request,
                hashes,
            } => match refresh_request(c, &path, &request, &fields) {
                Ok(()) => baseline.insert(key, hashes),
                Err(e) => {
                    summary.changed.retain(|ch| ch.path != path);
                    summary
                        .notes
                        .push(note(&key, format!("not updated: {e}"), Some(&path)));
                    rollback(c, &path, &key, &mut summary);
                }
            },
            Action::Adopt { key, hashes } => baseline.insert(key, hashes),
            Action::Add {
                folders,
                name,
                request,
                key,
                operation_id,
            } => {
                let predicted = planned_adds.next();
                // Hash first, so a failure cannot leave a written file without its entry.
                let hashes = spec_field_hashes(&request)?;
                match add_one(c, &scope, &folders, &name, &request) {
                    Ok(real) => {
                        // The plan can only guess the number, so its note gets the real file.
                        let at = predicted.as_ref();
                        let planned = |n: &&mut ImportNote| is_planned(n, &request, at);
                        if let Some(note) = summary.notes.iter_mut().find(planned)
                            && let Some(written) = kept_note(&name, &request, &real)
                        {
                            *note = written;
                        }
                        baseline.insert(key.clone(), hashes);
                        baseline.set_operation_id(key.clone(), operation_id);
                        baseline.set_file(key, real.as_str().to_owned());
                        summary.added.push(real);
                    }
                    Err(e) => {
                        let at = predicted.as_ref();
                        // Nothing has that name now, so what the plan said of it goes.
                        summary.notes.retain(|n| !is_planned(n, &request, at));
                        let source = label_of(&request.method, &request.url);
                        summary
                            .notes
                            .push(note(&source, format!("not added: {e}"), at));
                    }
                }
            }
            Action::Prune { path, key, label } => {
                // As a delete does: hold the log's lock and read the folder again first.
                let record = o.trash_log.as_ref().map(|log| log.locked(c.root()));
                if let Some(parent) = path.parent() {
                    c.refresh_folder(&parent);
                }
                match prune_one(c, &path, bin) {
                    Ok(trashed) => {
                        let hashes = baseline.get(&key).cloned().unwrap_or_default();
                        let file = baseline.file(&key).map(str::to_owned);
                        baseline.remove(&key);
                        if let Some(why) = trashed.renumber_failure() {
                            let detail =
                                format!("removed, but siblings were not renumbered: {why}");
                            summary.notes.push(note(&label, detail, Some(&path)));
                        }
                        // Each prune is its own entry in the run's batch, so a restore can bring back
                        // one or all of them.
                        let recorded = record
                            .as_ref()
                            .map(|record| record.record(&trashed, Some(&batch)));
                        let unrestorable = |why: &str| {
                            format!(
                                "moved to the trash, but it cannot be restored from here: {why}"
                            )
                        };
                        let detail = match recorded {
                            None if o.undo_in_session => None,
                            None => Some(unrestorable("no data directory")),
                            Some(Ok(None)) => None,
                            Some(Ok(Some(replaced))) => Some(replaced),
                            Some(Err(why)) => Some(unrestorable(&why)),
                        };
                        if let Some(detail) = detail {
                            summary.notes.push(note(&label, detail, Some(&path)));
                        }
                        summary.trashed.push(PrunedRequest {
                            trashed,
                            scope: scope.clone(),
                            key: key.clone(),
                            hashes,
                            file,
                        });
                    }
                    Err(e) => {
                        summary.pruned.retain(|p| *p != path);
                        summary
                            .notes
                            .push(note(&label, format!("not pruned: {e}"), Some(&path)));
                    }
                }
            }
            Action::DropStale { key } => {
                baseline.remove(&key);
            }
            // The operation's path moved: its record, file and id move to the new key.
            Action::Rekey { from, to } => {
                if let Some(hashes) = baseline.get(&from).cloned() {
                    let file = baseline.file(&from).map(str::to_owned);
                    let id = baseline.operation_id(&from).map(str::to_owned);
                    baseline.remove(&from);
                    baseline.insert(to.clone(), hashes);
                    baseline.set_operation_id(to.clone(), id);
                    if let Some(file) = file {
                        baseline.set_file(to, file);
                    }
                }
            }
            Action::RecordId { key, id } => baseline.set_operation_id(key, id),
            // A link stands only beside a record, so a failed take of an unrecorded request
            // leaves it unlinked as well.
            Action::Relink { key, path } => {
                if baseline.get(&key).is_some() {
                    baseline.set_file(key, path.as_str().to_owned());
                }
            }
        }
    }
    baseline.drop_unrecorded_ids();
    if baseline != c.file().spec_baseline_in(&scope).unwrap_or_default() {
        c.file_mut().set_spec_baseline_in(&scope, &baseline);
    }
    // The recorded source belongs to the root; an update without one keeps what was recorded.
    if scope.is_root()
        && let Some(spec) = &bundle.collection.spec_from
    {
        let root = c.root().to_path_buf();
        record_source(c.file_mut(), spec, &root);
    }
    if c.file().is_dirty()
        && let Err(e) = c.file_mut().save()
    {
        // Files already went to the trash, so the summary must still reach the caller that
        // can undo them; otherwise the failure is the result, as before.
        if summary.trashed.is_empty() {
            return Err(e.into());
        }
        let detail = format!("updated, but the spec record could not be saved: {e}");
        summary.notes.push(note("opencollection.yml", detail, None));
    }
    // The spec's credentials are written as references; their values join the environments.
    let requests: Vec<_> = taken.into_iter().filter(|t| !t.root).collect();
    keep_taken(
        c,
        &requests,
        o.secrets.as_deref(),
        &mut summary.notes,
        &mut Vec::new(),
    );
    crate::import::unstored::fold(&mut summary.notes);
    Ok(summary)
}

/// Write `fields` into the request and save it.
fn refresh_request(
    c: &mut Collection,
    path: &ItemPath,
    request: &ImportedRequest,
    fields: &[ChangedField],
) -> Result<(), ImportError> {
    let file = c.request_mut(path).ok_or_else(|| {
        ImportError::Tree(crate::error::TreeError::NotFound { item: path.clone() })
    })?;
    refresh_fields(file, request, fields)?;
    file.save()?;
    Ok(())
}

/// Move an orphan to the trash through the tree writers, which renumber its siblings. The
/// result carries the reason the renumbering failed when the file is gone all the same.
fn prune_one(
    c: &mut Collection,
    path: &ItemPath,
    bin: Option<&dyn Trash>,
) -> Result<Trashed, crate::error::TreeError> {
    let Some(bin) = bin else {
        unreachable!("apply_update refuses a prune without a trash before this runs");
    };
    c.trash(path, bin)
}

/// After a failed write, take the disk's content back so a later plan on this collection sees
/// the file, not half-applied edits.
fn rollback(c: &mut Collection, path: &ItemPath, key: &str, summary: &mut UpdateSummary) {
    let Some(full) = c.request(path).map(|f| f.path().to_path_buf()) else {
        return;
    };
    if let Err(e) = c.revert_failed_save(&full) {
        summary.notes.push(note(
            key,
            format!("could not reload after the failed update: {e}"),
            Some(path),
        ));
    }
}

/// Add one request under `base`, reusing an existing folder of the same name at each level.
fn add_one(
    c: &mut Collection,
    base: &ItemPath,
    folders: &[String],
    name: &str,
    request: &ImportedRequest,
) -> Result<ItemPath, ImportError> {
    let mut parent = base.clone();
    for folder in folders {
        let existing = c
            .folder(&parent)
            .and_then(|f| f.folders().iter().find(|d| d.name() == folder))
            .and_then(|d| c.item_path(d.path()));
        parent = match existing {
            Some(p) => p,
            None => c.create_folder(&parent, folder)?,
        };
    }
    add_request(c, &parent, name, request)
}

/// What one spec-owned field needs, from the spec's hash, the file's current hash and the
/// hash recorded at the last import or update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FieldState {
    /// Nothing to do, including "the user edited it but the spec did not change".
    Same,
    /// The file is as generated and the spec moved: write the spec value.
    Refresh,
    /// The user already made it equal to the new spec: only the recorded hash moves.
    Adopt,
    /// The user edited it and the spec moved too: leave it, list the request.
    Edited,
    /// No generated value is recorded and the file differs from the spec: leave it, list it.
    Differs,
}

/// A field with no recorded hash, which only an adopted request has: matching the spec is
/// recorded, differing is reported and left alone.
fn unrecorded_state(spec: &str, file: &str) -> FieldState {
    match (file == spec, spec.is_empty()) {
        (true, true) => FieldState::Same,
        (true, false) => FieldState::Adopt,
        (false, _) => FieldState::Differs,
    }
}

/// First update of a collection only the reference app synced: nothing is known to be
/// generated, so only the fields that already equal the spec are recorded, and the request
/// is tied to its file so later updates find it. On a first update (`adopting`) a taken
/// request is recorded as untaken first, so a take that fails to write leaves that record.
fn adopt(
    path: &ItemPath,
    file: &RequestFile,
    request: &ImportedRequest,
    adopting: bool,
    takes: &dyn Fn(ChangedField) -> bool,
    summary: &mut UpdateSummary,
    actions: &mut Vec<Action>,
) -> Result<(), ImportError> {
    if file.is_dirty() {
        summary.edited.push(path.clone());
        return Ok(());
    }
    let key = operation_key(&request.method, &request.url);
    let spec = spec_field_hashes(request)?;
    let on_file = file_field_hashes(file);
    let mut differing = Vec::new();
    let mut equal = Vec::new();
    let mut untaken = Vec::new();
    let mut refresh = Vec::new();
    let absent = fields::absent_hash();
    for field in ChangedField::ALL {
        let spec_hash = spec.get(field).unwrap_or("");
        let file_hash = on_file.get(field).unwrap_or("");
        // A request with no examples counts as generated without them, so the next update adds
        // the spec's examples as it does for an older baseline; it is not reported as differing.
        let (record, differs) =
            if field == ChangedField::Examples && file_hash == absent && spec_hash != absent {
                (Some(absent.clone()), false)
            } else {
                match unrecorded_state(spec_hash, file_hash) {
                    FieldState::Differs => (None, true),
                    FieldState::Adopt => (Some(spec_hash.to_owned()), false),
                    _ => (None, false),
                }
            };
        if let Some(hash) = &record {
            untaken.push((field, hash.clone()));
        }
        if takes(field) && file_hash != spec_hash {
            refresh.push(field);
            equal.push((field, spec_hash.to_owned()));
            continue;
        }
        if differs {
            differing.push(field);
        }
        if let Some(hash) = record {
            equal.push((field, hash));
        }
    }
    let differs = !differing.is_empty();
    if differs {
        summary.differs.push(RequestChange {
            path: path.clone(),
            fields: differing,
        });
    }
    let hashes = FieldHashes::new(equal);
    if refresh.is_empty() {
        if !differs {
            summary.kept.push(path.clone());
        }
        actions.push(Action::Adopt {
            key: key.clone(),
            hashes,
        });
    } else {
        summary.changed.push(RequestChange {
            path: path.clone(),
            fields: refresh.clone(),
        });
        if adopting {
            actions.push(Action::Adopt {
                key: key.clone(),
                hashes: FieldHashes::new(untaken),
            });
        }
        actions.push(Action::Refresh {
            path: path.clone(),
            key: key.clone(),
            fields: refresh,
            request: request.clone(),
            hashes,
        });
    }
    actions.push(Action::Relink {
        key,
        path: path.clone(),
    });
    Ok(())
}

fn field_state(spec: &str, file: &str, recorded: &str) -> FieldState {
    if file == spec {
        return if spec == recorded {
            FieldState::Same
        } else {
            FieldState::Adopt
        };
    }
    if spec == recorded {
        return FieldState::Same;
    }
    if file == recorded {
        FieldState::Refresh
    } else {
        FieldState::Edited
    }
}

/// The method's own rule: the key already holds the spec's method, so a hand-changed method
/// leaves spec and recorded equal and `field_state` would call it Same. A method that is
/// neither the spec's nor the recorded one is Edited on every run. Without a recorded hash
/// (an older baseline) a matching method is adopted and a differing one is left unreported.
fn method_state(spec: &str, file: &str, recorded: Option<&str>) -> FieldState {
    match recorded {
        None if file == spec => FieldState::Adopt,
        None => FieldState::Same,
        Some(r) if file != spec && file != r => FieldState::Edited,
        Some(r) => field_state(spec, file, r),
    }
}

/// Tree order: a folder's requests in `Folder::requests()` order, then its subfolders.
fn walk<'a>(c: &Collection, folder: &'a Folder, out: &mut Vec<(ItemPath, &'a RequestFile)>) {
    for r in folder.requests() {
        if let Some(path) = c.item_path(r.path()) {
            out.push((path, r));
        }
    }
    for f in folder.folders() {
        walk(c, f, out);
    }
}

/// Why an orphan may not be pruned, or `None` when it may.
fn prune_blocker(f: &RequestFile, recorded: &FieldHashes) -> Option<&'static str> {
    if f.kind() != RequestKind::Http {
        Some("it is not an HTTP request")
    } else if f.is_dirty() {
        Some("it has unsaved edits")
    } else if !matches_recorded(f, recorded) {
        Some("a generated field was edited")
    } else if [
        ScriptPhase::PreRequest,
        ScriptPhase::PostResponse,
        ScriptPhase::Tests,
    ]
    .iter()
    .any(|p| !f.script(*p).trim().is_empty())
    {
        Some("it has scripts")
    } else if !f.assertions().is_empty() || !f.post_response_vars().is_empty() {
        Some("it has assertions or post-response variables")
    } else if !f.examples().is_empty() && recorded.get(ChangedField::Examples).is_none() {
        Some("it has examples")
    } else {
        None
    }
}

/// Whether every recorded hash still equals the file's; an older baseline has no method or
/// examples hash, so those are only compared when one was recorded.
fn matches_recorded(f: &RequestFile, recorded: &FieldHashes) -> bool {
    let now = file_field_hashes(f);
    ChangedField::ALL
        .into_iter()
        .all(|field| match recorded.get(field) {
            Some(h) => now.get(field) == Some(h),
            None => matches!(field, ChangedField::Method | ChangedField::Examples),
        })
}

/// One step of an update; `apply_update` replays exactly what the planner chose.
pub(crate) enum Action {
    Refresh {
        path: ItemPath,
        key: String,
        fields: Vec<ChangedField>,
        request: ImportedRequest,
        hashes: FieldHashes,
    },
    Adopt {
        key: String,
        hashes: FieldHashes,
    },
    Add {
        folders: Vec<String>,
        name: String,
        request: ImportedRequest,
        key: String,
        operation_id: Option<String>,
    },
    Prune {
        path: ItemPath,
        key: String,
        /// The request's method and path, as its notes name it.
        label: String,
    },
    DropStale {
        key: String,
    },
    /// The operation's path changed under the same operationId; its record moves to the new key.
    Rekey {
        from: String,
        to: String,
    },
    /// The spec's operationId of a matched operation, or `None` when it has no unique one.
    RecordId {
        key: String,
        id: Option<String>,
    },
    /// The operation's request was found somewhere other than the recorded file.
    Relink {
        key: String,
        path: ItemPath,
    },
}

pub(crate) struct Plan {
    pub(crate) summary: UpdateSummary,
    pub(crate) actions: Vec<Action>,
}

fn note(source: &str, detail: String, file: Option<&ItemPath>) -> ImportNote {
    let mut n = ImportNote::new(source, NoteKind::Dropped, detail);
    n.file = file.map(|p| p.as_str().to_owned());
    n
}

/// Flatten the bundle depth first into (folder names, request item).
fn bundle_requests<'a>(
    items: &'a [ImportedItem],
    folders: &mut Vec<String>,
    out: &mut Vec<(Vec<String>, &'a super::ImportedRequestItem)>,
) {
    for item in items {
        match item {
            ImportedItem::Request(r) => out.push((folders.clone(), r)),
            ImportedItem::Folder(f) => {
                folders.push(f.name.clone());
                bundle_requests(&f.items, folders, out);
                folders.pop();
            }
        }
    }
}

/// The folders and files the adds planned so far will create, so each later add is named
/// after them as the writes, done in the same order, will name it.
#[derive(Default)]
struct Pending {
    folders: BTreeMap<(ItemPath, String), ItemPath>,
    claimed: BTreeSet<std::path::PathBuf>,
}

/// Where a new request in `folders` would be written, picked as `add_one` picks it: an existing
/// same-name folder is reused, and each new folder or file takes the first free name.
fn predicted_path(
    c: &Collection,
    base: &ItemPath,
    folders: &[String],
    name: &str,
    pending: &mut Pending,
) -> Result<ItemPath, ImportError> {
    let mut path = base.clone();
    let mut current = c.folder(base);
    for folder in folders {
        let existing = current.and_then(|f| f.folders().iter().find(|d| d.name() == folder));
        current = existing;
        path = match existing {
            Some(d) => {
                c.item_path(d.path())
                    .ok_or_else(|| crate::error::TreeError::InvalidName {
                        name: folder.clone(),
                        kept: None,
                    })?
            }
            None => {
                let key = (path.clone(), folder.clone());
                if let Some(made) = pending.folders.get(&key) {
                    made.clone()
                } else {
                    let made = pending.claim(c, &path, folder, true)?;
                    pending.folders.insert(key, made.clone());
                    made
                }
            }
        };
    }
    pending.claim(c, &path, name, false)
}

impl Pending {
    fn claim(
        &mut self,
        c: &Collection,
        parent: &ItemPath,
        name: &str,
        folder: bool,
    ) -> Result<ItemPath, ImportError> {
        let claimed = &self.claimed;
        let made = c.next_item_path(parent, name, folder, &|p| claimed.contains(p))?;
        self.claimed.insert(c.root().join(made.as_str()));
        Ok(made)
    }
}

/// The note that the new request `name` is in the file `path`, because its own file name is
/// kept for settings there; `None` for any other name.
fn kept_note(name: &str, request: &ImportedRequest, path: &ItemPath) -> Option<ImportNote> {
    let folder = path.parent().unwrap_or_else(ItemPath::root);
    if !is_kept(&folder, name, false) {
        return None;
    }
    let reason = kept_reason(name, false);
    let detail = format!("{reason}, so its file is `{path}`; the display name is kept");
    let source = label_of(&request.method, &request.url);
    let mut note = ImportNote::new(&source, NoteKind::Renamed, detail);
    note.file = Some(path.as_str().to_owned());
    Some(note)
}

/// Whether `note` is the [`kept_note`] the plan made for `request` at `path`.
fn is_planned(note: &ImportNote, request: &ImportedRequest, path: Option<&ItemPath>) -> bool {
    note.kind == NoteKind::Renamed
        && note.source == label_of(&request.method, &request.url)
        && note.file.as_deref() == path.map(ItemPath::as_str)
}

/// A request's method and path as notes name it: `GET /pets/:id`, without the base URL
/// (a leading variable or a scheme and host) or the query.
fn label(f: &RequestFile) -> String {
    label_of(f.method(), f.url())
}

fn label_of(method: &str, url: &str) -> String {
    let mut rest = url;
    if let Some(after) = rest.strip_prefix("{{")
        && let Some(end) = after.find("}}")
    {
        rest = &after[end + 2..];
    } else if let Some((_, after)) = rest.split_once("://") {
        rest = after.find('/').map_or("", |at| &after[at..]);
    }
    let path = rest.split(['?', '#']).next().unwrap_or("");
    let path = if path.starts_with('/') {
        path.to_owned()
    } else {
        format!("/{path}")
    };
    format!("{} {path}", method.to_uppercase())
}

/// Each operationId of `items` that names exactly one operation, by operation key.
pub(crate) fn spec_operation_ids(items: &[ImportedItem]) -> BTreeMap<String, String> {
    let mut requests = Vec::new();
    bundle_requests(items, &mut Vec::new(), &mut requests);
    let mut count: BTreeMap<&str, usize> = BTreeMap::new();
    for (_, item) in &requests {
        if let Some(id) = &item.operation_id {
            *count.entry(id).or_default() += 1;
        }
    }
    requests
        .iter()
        .filter_map(|(_, item)| {
            let id = item.operation_id.as_deref()?;
            let key = operation_key(&item.request.method, &item.request.url);
            (count.get(id) == Some(&1)).then(|| (key, id.to_owned()))
        })
        .collect()
}

/// The one recorded operation that had `id` and whose key the spec no longer lists.
fn moved_from<'a>(
    baseline: &'a SpecBaseline,
    id: &str,
    spec_keys: &BTreeSet<String>,
) -> Option<&'a str> {
    let mut found = baseline
        .keys()
        .filter(|k| baseline.operation_id(k) == Some(id));
    let key = found.next()?;
    (found.next().is_none() && !spec_keys.contains(key)).then_some(key)
}

/// The secret names `c` already holds, when `o` can read its secrets.
fn held(c: &Collection, o: &UpdateOptions) -> super::protect::Held {
    o.secrets
        .as_deref()
        .map(|store| held_names(c, store))
        .unwrap_or_default()
}

/// The one planner behind `plan_update` and `apply_update`.
pub(crate) fn plan(
    c: &Collection,
    bundle: &ImportBundle,
    o: &UpdateOptions,
) -> Result<Plan, ImportError> {
    // Credentials become references named as the import named them, so a protected file
    // hashes the same as the spec on every update; a name the collection holds for another
    // value is passed over, the same way each time.
    let (protected, _) = protect_bundle(bundle, held(c, o));
    let bundle = &protected;
    let mut summary = UpdateSummary::default();
    let mut actions = Vec::new();

    // Without a baseline nothing is known to be spec-owned, and adding would duplicate every
    // operation, so the whole update is a no-op with one explanation.
    let scope = o.scope();
    let Some((baseline, adopting)) = update_baseline(c, &scope) else {
        let detail = if scope.is_root() {
            "no update baseline: this collection was not imported from an OpenAPI spec, or by an \
             older version"
                .to_owned()
        } else {
            format!(
                "no update baseline for folder {}: it was not imported from an OpenAPI spec, or \
                 by an older version",
                scope.as_str()
            )
        };
        let skipped = ImportNote::new("opencollection.yml", NoteKind::Skipped, detail);
        summary.notes.push(skipped);
        return Ok(Plan { summary, actions });
    };
    // Only the root records a source, so only a root update says one was not recorded.
    if scope.is_root() {
        summary
            .notes
            .extend(unrecorded_note(bundle.collection.spec_from.as_ref()));
    }

    let mut files = Vec::new();
    if let Some(start) = c.folder(&scope) {
        walk(c, start, &mut files);
    }
    // A scope must not claim requests that belong to a folder strictly inside it which has its
    // own spec entry; for the root that is every folder entry.
    let own = format!("{}/", scope.as_str());
    let owned: Vec<String> = c
        .file()
        .spec_baseline_folders()
        .iter()
        .filter(|f| {
            f.as_str() != scope.as_str() && (scope.is_root() || f.as_str().starts_with(&own))
        })
        .map(|f| format!("{}/", f.as_str()))
        .collect();
    files.retain(|(p, _)| !owned.iter().any(|f| p.as_str().starts_with(f.as_str())));
    let mut by_key: BTreeMap<String, Vec<(ItemPath, &RequestFile)>> = BTreeMap::new();
    let mut by_path: BTreeMap<String, (ItemPath, &RequestFile)> = BTreeMap::new();
    for (path, f) in files {
        if f.kind() == RequestKind::Http {
            by_path.insert(path.as_str().to_owned(), (path.clone(), f));
            by_key
                .entry(operation_key(f.method(), f.url()))
                .or_default()
                .push((path, f));
        }
    }
    for e in c.load_errors() {
        let file = c.item_path(e.path());
        summary.notes.push(note(
            &e.path().display().to_string(),
            format!("could not be read and was skipped: {}", e.message()),
            file.as_ref(),
        ));
    }

    let mut spec_requests = Vec::new();
    bundle_requests(
        &bundle.collection.items,
        &mut Vec::new(),
        &mut spec_requests,
    );
    let mut spec_keys = BTreeSet::new();
    let mut matched = BTreeSet::new();
    // An operation the spec still names by a unique operationId is followed when its path
    // moves; `moved` holds the old keys so they are not reported as orphans too.
    let ids = spec_operation_ids(&bundle.collection.items);
    let every_key: BTreeSet<String> = spec_requests
        .iter()
        .map(|(_, item)| operation_key(&item.request.method, &item.request.url))
        .collect();
    let mut moved = BTreeSet::new();
    let mut pending = Pending::default();
    // Examples were not spec-owned before, and older imports wrote none.
    let absent = fields::absent_hash();
    for (folders, item) in spec_requests {
        let request = &item.request;
        let key = operation_key(&request.method, &request.url);
        if !spec_keys.insert(key.clone()) {
            summary.notes.push(note(
                &key,
                "the spec lists this operation twice; only the first is used (duplicate)"
                    .to_owned(),
                None,
            ));
            continue;
        }
        let id = ids.get(&key).cloned();
        let found = locate(&baseline, &by_path, &by_key, &key)
            .map(|m| (m, key.clone()))
            .or_else(|| {
                let from = moved_from(&baseline, id.as_deref()?, &every_key)?;
                Some((locate(&baseline, &by_path, &by_key, from)?, from.to_owned()))
            });
        let Some((matches, recorded_key)) = found else {
            // A name the writer would refuse is reported here, so the preview says what the
            // write would.
            match predicted_path(c, &scope, &folders, &item.name, &mut pending) {
                Ok(path) => {
                    summary.notes.extend(kept_note(&item.name, request, &path));
                    summary.added.push(path);
                    actions.push(Action::Add {
                        folders,
                        name: item.name.clone(),
                        request: request.clone(),
                        key,
                        operation_id: id,
                    });
                }
                Err(e) => {
                    let source = label_of(&request.method, &request.url);
                    summary
                        .notes
                        .push(note(&source, format!("not added: {e}"), None));
                }
            }
            continue;
        };
        if recorded_key != key {
            moved.insert(recorded_key.clone());
            actions.push(Action::Rekey {
                from: recorded_key.clone(),
                to: key.clone(),
            });
        }
        if baseline.operation_id(&recorded_key) != id.as_deref() {
            actions.push(Action::RecordId {
                key: key.clone(),
                id: id.clone(),
            });
        }
        let (path, file) = &matches[0];
        matched.insert(path.clone());
        let chosen: Vec<&TakeSpec> = o.take_spec.iter().filter(|t| t.path == *path).collect();
        let takes = |field| chosen.iter().any(|t| t.takes(field));
        if file.is_dirty() && !chosen.is_empty() {
            let why = "not taken from the spec: it has unsaved edits".to_owned();
            summary.notes.push(note(&key, why, Some(path)));
        }
        for (extra, _) in &matches[1..] {
            summary.notes.push(note(
                &key,
                format!("duplicate of {}; left alone", path.as_str()),
                Some(extra),
            ));
        }
        // A request found anywhere but its recorded file is relinked, so a renamed or moved
        // file keeps its identity through later edits of its path.
        if baseline.get(&recorded_key).is_some()
            && baseline.file(&recorded_key) != Some(path.as_str())
        {
            actions.push(Action::Relink {
                key: key.clone(),
                path: path.clone(),
            });
        }
        // A request with no record that is named to take the spec is adopted as if first seen.
        if adopting || (baseline.get(&recorded_key).is_none() && !chosen.is_empty()) {
            adopt(
                path,
                file,
                request,
                adopting,
                &takes,
                &mut summary,
                &mut actions,
            )?;
            continue;
        }
        let Some(recorded) = baseline.get(&recorded_key) else {
            summary.kept.push(path.clone());
            summary.notes.push(note(
                &key,
                "not generated by the spec (no baseline entry); left alone".to_owned(),
                Some(path),
            ));
            continue;
        };
        if file.is_dirty() {
            summary.edited.push(path.clone());
            continue;
        }
        let spec_hashes = spec_field_hashes(request)?;
        let file_hashes = file_field_hashes(file);
        let mut refresh = Vec::new();
        let mut edited_in = Vec::new();
        let mut differs_in = Vec::new();
        let mut adopted = false;
        let mut new_hashes = recorded.clone();
        let mut next = Vec::new();
        for field in ChangedField::ALL {
            let spec = spec_hashes.get(field).unwrap_or("");
            let on_file = file_hashes.get(field).unwrap_or("");
            let state = match (field, recorded.get(field)) {
                _ if takes(field) && spec != on_file => FieldState::Refresh,
                (ChangedField::Method, recorded) => method_state(spec, on_file, recorded),
                (ChangedField::Examples, None) => field_state(spec, on_file, &absent),
                (_, Some(recorded)) => field_state(spec, on_file, recorded),
                (_, None) => unrecorded_state(spec, on_file),
            };
            match state {
                FieldState::Same => {}
                FieldState::Refresh => refresh.push(field),
                FieldState::Adopt => adopted = true,
                FieldState::Edited => edited_in.push(field),
                FieldState::Differs => differs_in.push(field),
            }
            if matches!(state, FieldState::Refresh | FieldState::Adopt) {
                next.push((field, spec.to_owned()));
            }
        }
        for (field, hash) in next {
            new_hashes = replace_hash(&new_hashes, field, hash);
        }
        let differs = !differs_in.is_empty();
        if differs {
            summary.differs.push(RequestChange {
                path: path.clone(),
                fields: differs_in,
            });
        }
        let edited = !edited_in.is_empty();
        if edited {
            summary.edited.push(path.clone());
            summary.edited_fields.push(RequestChange {
                path: path.clone(),
                fields: edited_in,
            });
        }
        if !refresh.is_empty() {
            summary.changed.push(RequestChange {
                path: path.clone(),
                fields: refresh.clone(),
            });
            actions.push(Action::Refresh {
                path: path.clone(),
                key,
                fields: refresh,
                request: request.clone(),
                hashes: new_hashes,
            });
        } else {
            if !edited && !differs {
                summary.kept.push(path.clone());
            }
            if adopted {
                actions.push(Action::Adopt {
                    key,
                    hashes: new_hashes,
                });
            }
        }
    }

    // A named request the spec does not reach fails the whole update, so nothing is written.
    if let Some(t) = o.take_spec.iter().find(|t| !matched.contains(&t.path)) {
        return Err(ImportError::NotMatched {
            path: t.path.clone(),
        });
    }

    for key in baseline
        .keys()
        .filter(|k| !spec_keys.contains(*k) && !moved.contains(*k))
    {
        let Some((path, file)) = locate(&baseline, &by_path, &by_key, key).map(|mut m| m.remove(0))
        else {
            if o.prune {
                actions.push(Action::DropStale {
                    key: key.to_owned(),
                });
            }
            continue;
        };
        summary.orphaned.push(path.clone());
        if !o.prune {
            continue;
        }
        // `key` comes from `baseline.keys()`, so the baseline holds an entry for it.
        #[allow(clippy::expect_used)]
        let recorded = baseline.get(key).expect("key comes from the baseline");
        match prune_blocker(file, recorded) {
            None => {
                summary.pruned.push(path.clone());
                actions.push(Action::Prune {
                    path: path.clone(),
                    key: key.to_owned(),
                    label: label(file),
                });
            }
            Some(why) => summary.notes.push(note(
                &label(file),
                format!("not pruned: {why}"),
                Some(&path),
            )),
        }
    }
    Ok(Plan { summary, actions })
}

/// The requests of operation `key`, best match first: the recorded file wherever its method and
/// URL have gone, else the files whose current key is `key`, skipping any file another
/// operation has recorded as its own.
fn locate<'a>(
    baseline: &SpecBaseline,
    by_path: &BTreeMap<String, (ItemPath, &'a RequestFile)>,
    by_key: &BTreeMap<String, Vec<(ItemPath, &'a RequestFile)>>,
    key: &str,
) -> Option<Vec<(ItemPath, &'a RequestFile)>> {
    // A file two keys both claim belongs to neither: a hand-edited baseline must not make one
    // path the target of two actions.
    let claimants = |file: &str| {
        baseline
            .keys()
            .filter(|k| baseline.file(k) == Some(file))
            .count()
    };
    let recorded = baseline
        .file(key)
        .filter(|f| claimants(f) == 1)
        .and_then(|f| by_path.get(f));
    let mut found: Vec<_> = recorded.cloned().into_iter().collect();
    for candidate in by_key.get(key).into_iter().flatten() {
        let file = candidate.0.as_str();
        // Uncontested ownership by another key keeps the file out of this key's fallback.
        let taken = baseline.file(key) != Some(file) && claimants(file) == 1;
        if !taken && recorded.is_none_or(|r| r.0 != candidate.0) {
            found.push(candidate.clone());
        }
    }
    (!found.is_empty()).then_some(found)
}

/// `hashes` with one field's hash replaced.
fn replace_hash(hashes: &FieldHashes, field: ChangedField, hash: String) -> FieldHashes {
    FieldHashes::new(
        hashes
            .iter()
            .filter(|(f, _)| *f != field)
            .map(|(f, h)| (f, h.to_owned()))
            .chain([(field, hash)]),
    )
}
