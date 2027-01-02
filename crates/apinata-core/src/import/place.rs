//! Placing an imported collection's items into a folder of an existing collection.
//!
//! The bundle is written like [`write_collection`](super::write_collection) into a scratch
//! directory and its items are copied across; the imported root's settings go onto the
//! folder and its environments are added beside the target's own, so the target's root file
//! is never touched. This is the one routine the CLI and the MCP server share.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::environment::add_environment;
use super::protect::{Held, keep_taken, protect_collection};
use super::write::{placed, push_unset_note, write_staged};
use super::{
    ImportBundle, ImportError, ImportNote, ImportReport, ImportedCollection, ImportedScripts,
};
use crate::collection::{Collection, FOLDER_FILE, ROOT_FILE};
use crate::document::{hash_bytes, read_regular};
use crate::edit::{AuthSpec, KeyValue, Variable};
use crate::error::TreeError;
use crate::in_place::Kind;
use crate::item_path::ItemPath;
use crate::secrets::SecretStore;

/// What [`place_items`] wrote.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Placed {
    /// The folder the items went into.
    pub folder: ItemPath,
    /// Core's report; its `items` are relative to `folder`.
    pub report: ImportReport,
    /// How many of the items are requests, at any depth.
    pub requests: usize,
}

/// Why [`place_bundles`] stopped. Bundles placed before the failing one stay.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum PlaceError {
    /// The `into` folder cannot be used or made ([`ensure_folder`]'s error).
    #[error("{0}")]
    Into(ImportError),
    /// A bundle's own folder could not be created inside `into`.
    #[error("{0}")]
    Folder(TreeError),
    /// A bundle's items could not be written; that bundle's folder was removed if still in place.
    #[error("cannot write the imported items: {0}")]
    Items(ImportError),
}

/// Each bundle as a new folder named after its collection (made unique) inside `into`, created
/// where missing, through [`place_items`]; the collection is reloaded whether or not it succeeds.
pub fn place_bundles(
    collection: &mut Collection,
    into: &[String],
    bundles: &[ImportBundle],
    secrets: &dyn SecretStore,
) -> Result<Vec<Placed>, PlaceError> {
    let outcome = place_each(collection, into, bundles, secrets);
    // Even a failed import may have left files behind that the tree should show or drop.
    collection.catch_up();
    outcome
}

fn place_each(
    collection: &mut Collection,
    into: &[String],
    bundles: &[ImportBundle],
    secrets: &dyn SecretStore,
) -> Result<Vec<Placed>, PlaceError> {
    let into = ensure_folder(collection, into).map_err(PlaceError::Into)?;
    let mut placed = Vec::with_capacity(bundles.len());
    for bundle in bundles {
        let folder = collection
            .create_folder(&into, &bundle.collection.name)
            .map_err(PlaceError::Folder)?;
        match place_items(collection, &folder, bundle, secrets) {
            Ok(one) => placed.push(one),
            Err(e) => {
                let _ = collection.spot(&folder, Kind::Folder).remove_dir_all();
                return Err(PlaceError::Items(e));
            }
        }
    }
    Ok(placed)
}

/// [`ensure_folder`], then [`place_items`]. When either fails, the topmost folder this call made
/// goes again with all in it, and the collection is read again.
pub fn place_in_folder(
    collection: &mut Collection,
    segments: &[String],
    bundle: &ImportBundle,
    secrets: &dyn SecretStore,
) -> Result<Placed, ImportError> {
    let mut made = None;
    let placed = make_folders(collection, segments, &mut made)
        .and_then(|folder| place_items(collection, &folder, bundle, secrets));
    if placed.is_err()
        && let Some(made) = made
    {
        let _ = collection.spot(&made, Kind::Folder).remove_dir_all();
        collection.catch_up();
    }
    placed
}

/// The folder at `segments` under the root, created where missing. Fails with
/// [`ImportError::Folder`] when a name is invalid, passes through a symlink, is a file, or the
/// result resolves outside the collection.
pub fn ensure_folder(
    collection: &mut Collection,
    segments: &[String],
) -> Result<ItemPath, ImportError> {
    make_folders(collection, segments, &mut None)
}

/// [`ensure_folder`], which also puts the topmost folder it creates into `made`, even when it
/// fails later. The disk name can differ from the segment, so only the creation knows it.
fn make_folders(
    collection: &mut Collection,
    segments: &[String],
    made: &mut Option<ItemPath>,
) -> Result<ItemPath, ImportError> {
    let bad = |problem: String| ImportError::Folder { problem };
    let io_error = |path: &Path, source: io::Error| ImportError::Io {
        path: path.to_path_buf(),
        source,
    };
    let root = collection
        .root()
        .canonicalize()
        .map_err(|e| io_error(collection.root(), e))?;
    let mut folder = ItemPath::root();
    for segment in segments {
        let next = folder
            .join(segment)
            .ok_or_else(|| bad(format!("has an invalid folder name: {segment:?}")))?;
        let path = collection.root().join(next.as_str());
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(bad(format!("passes through a symlink: {segment:?}")));
            }
            Ok(meta) if meta.is_dir() => folder = next,
            Ok(_) => {
                return Err(bad(format!("names a file, not a folder: {segment:?}")));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                folder = collection.create_folder(&folder, segment)?;
                made.get_or_insert_with(|| folder.clone());
            }
            Err(e) => return Err(io_error(&path, e)),
        }
    }
    // The checks above look at each name as written; this one looks at where the result is.
    let dir = collection.root().join(folder.as_str());
    let real = dir.canonicalize().map_err(|e| io_error(&dir, e))?;
    if !real.starts_with(&root) {
        return Err(bad("resolves outside the collection".to_owned()));
    }
    Ok(folder)
}

/// Write `bundle` into the existing `folder` of `collection`, then reload. The items go into
/// the folder, the imported root's docs, auth, headers, variables and scripts onto its
/// `folder.yml` (each one present replaces the folder's own), and the environments into the
/// collection as [`add_environment`](super::add_environment) adds them. A credential taken out
/// of the root or an item is kept as a secret variable of every environment (of a new
/// `Environment` when there is none), its value in `secrets`, or noted as not stored. A name
/// already in the folder is refused with [`ImportError::Exists`] and nothing is written. An
/// OpenAPI bundle also records the folder's baseline, which lets a later update find its
/// requests. A failure removes what this call wrote, as far as it is still in place.
pub fn place_items(
    collection: &mut Collection,
    folder: &ItemPath,
    bundle: &ImportBundle,
    secrets: &dyn SecretStore,
) -> Result<Placed, ImportError> {
    let scratch = tempfile::tempdir().map_err(|source| ImportError::Io {
        path: std::env::temp_dir(),
        source,
    })?;
    // New secret names avoid every variable the target or the imported environments declare.
    let mut imported = bundle.collection.clone();
    let declared = collection
        .environments()
        .iter()
        .flat_map(|e| e.variables().into_iter().map(|v| v.name))
        .chain(
            bundle
                .environments
                .iter()
                .flat_map(|e| e.variables.iter().map(|v| v.name.clone())),
        )
        .collect::<Vec<_>>();
    let taken = protect_collection(&mut imported, declared, Held::new(), true);
    // The root's settings go onto the folder, so the staged root stays bare and no note of it
    // names the staged root file.
    let root = take_root(&mut imported);
    let (staged, mut report) =
        write_staged(scratch.path(), &imported, &[], secrets, false, &mut |_| {
            Ok(())
        })?;
    // A folder never records a source, so the staged root's note about one does not apply.
    if let Some(skip) = super::update::unrecorded_note(bundle.collection.spec_from.as_ref()) {
        report.notes.retain(|n| n.detail != skip.detail);
    }
    let dest = collection.root().join(folder.as_str());
    let mut undo = Undo {
        copied: Vec::new(),
        settings: None,
        environments: Vec::new(),
    };
    if let Err(source) = copy_items(staged.root(), &report.items, &dest, &mut undo.copied) {
        undo.run(collection, secrets);
        return Err(match source.kind() {
            io::ErrorKind::AlreadyExists => ImportError::Exists { path: dest },
            _ => ImportError::Io { path: dest, source },
        });
    }
    // The copied files are not in the tree yet.
    collection.catch_up();
    let before = SettingsBefore::read(settings_path(collection, folder));
    match write_root(collection, folder, &root) {
        Ok(file) => {
            undo.settings = before.zip(settings_hash(collection, folder));
            let notes = placed(&root.notes, file);
            report.notes.splice(0..0, notes);
        }
        Err(e) => {
            undo.run(collection, secrets);
            return Err(e);
        }
    }
    for env in &bundle.environments {
        match add_environment(collection, env, secrets) {
            Ok((name, one)) => {
                undo.environments.push(name);
                report.notes.extend(one.notes);
                report.environments.extend(one.environments);
                report.secrets_to_enter.extend(one.secrets_to_enter);
            }
            Err(e) => {
                undo.run(collection, secrets);
                return Err(e);
            }
        }
    }
    if bundle.collection.spec_source {
        let placed: Vec<ItemPath> = report
            .items
            .iter()
            .filter_map(|item| {
                item.as_str()
                    .split('/')
                    .try_fold(folder.clone(), |p, segment| p.join(segment))
            })
            .collect();
        let ids = super::update::spec_operation_ids(&imported.items);
        if let Err(e) = super::write::record_baseline(collection, folder, &placed, &ids) {
            undo.run(collection, secrets);
            return Err(e);
        }
    }
    keep_taken(
        collection,
        &taken,
        Some(secrets),
        &mut report.notes,
        &mut report.secrets_to_enter,
    );
    super::unstored::fold(&mut report.notes);
    // Judged against the target, whose variables and environments the placed requests now use;
    // the target's own requests are not this import's concern.
    let placed: Vec<String> = report
        .items
        .iter()
        .map(|item| format!("{}/{}", folder.as_str(), item.as_str()))
        .map(|p| p.trim_start_matches('/').to_owned())
        .collect();
    let written = |item: &str| {
        placed.iter().any(|p| {
            item == p
                || item
                    .strip_prefix(p.as_str())
                    .is_some_and(|r| r.starts_with('/'))
        })
    };
    push_unset_note(collection, &written, &mut report.notes);
    let requests = report.requests;
    Ok(Placed {
        folder: folder.clone(),
        report,
        requests,
    })
}

/// What a failed placement takes back: the copied top-level paths, the settings file once it was
/// written, with the hash of what it then held, and the environments it added with their stored
/// secrets.
struct Undo {
    copied: Vec<(PathBuf, Kind)>,
    settings: Option<(SettingsBefore, u64)>,
    environments: Vec<String>,
}

impl Undo {
    fn run(&self, collection: &mut Collection, secrets: &dyn SecretStore) {
        // What lies behind a folder that was swapped meanwhile is not this import's, so each step
        // asks the disk again and leaves it alone.
        for (path, kind) in &self.copied {
            let Some(item) = collection.item_path(path) else {
                continue;
            };
            let spot = collection.spot(&item, *kind);
            let _ = match kind {
                Kind::File => spot.remove_file(),
                Kind::Folder => spot.remove_dir_all(),
            };
        }
        if let Some((before, written)) = &self.settings {
            before.restore(collection, *written);
        }
        for name in &self.environments {
            let _ = collection.delete_environment(name, secrets);
        }
        collection.catch_up();
    }
}

/// A folder's settings file right before a placement wrote it.
struct SettingsBefore {
    path: PathBuf,
    /// The file with every link resolved, since a user may have linked it on purpose.
    target: PathBuf,
    /// `None` when there was no file.
    bytes: Option<Vec<u8>>,
}

impl SettingsBefore {
    /// `None` when it can't be told what is there, so nothing is restored later.
    fn read(path: PathBuf) -> Option<SettingsBefore> {
        let (target, bytes) = match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let dir = path.parent()?.canonicalize().ok()?;
                (dir.join(path.file_name()?), None)
            }
            _ => (path.canonicalize().ok()?, Some(read_regular(&path).ok()?)),
        };
        Some(SettingsBefore {
            path,
            target,
            bytes,
        })
    }

    /// Brings the file back to this state, but only while it is the same file and still holds
    /// what hashes to `written`. Anything else there is somebody's own work.
    fn restore(&self, collection: &Collection, written: u64) {
        let Some(item) = collection.item_path(&self.path) else {
            return;
        };
        let spot = collection.spot(&item, Kind::File);
        let is_ours = spot.check().is_ok()
            && self.path.canonicalize().is_ok_and(|now| now == self.target)
            && read_regular(&self.path).is_ok_and(|now| hash_bytes(&now) == written);
        if !is_ours {
            return;
        }
        match &self.bytes {
            Some(bytes) => {
                let _ = fs::write(&self.path, bytes);
            }
            None => {
                let _ = spot.remove_file();
            }
        }
    }
}

/// The hash of what `folder`'s settings file held when it was last read or written.
fn settings_hash(collection: &Collection, folder: &ItemPath) -> Option<u64> {
    if folder.is_root() {
        return collection.file().document().loaded_hash();
    }
    let file = collection.folder(folder)?.file()?;
    file.document().loaded_hash()
}

/// The imported root's own settings and notes, which a placement writes onto the folder.
struct RootSettings {
    docs: String,
    auth: AuthSpec,
    headers: Vec<KeyValue>,
    vars: Vec<Variable>,
    scripts: ImportedScripts,
    notes: Vec<ImportNote>,
}

/// Move the root's settings and notes out of `imported`, leaving it bare.
fn take_root(imported: &mut ImportedCollection) -> RootSettings {
    RootSettings {
        docs: std::mem::take(&mut imported.docs),
        auth: std::mem::replace(&mut imported.auth, AuthSpec::Inherit),
        headers: std::mem::take(&mut imported.headers),
        vars: std::mem::take(&mut imported.vars),
        scripts: std::mem::take(&mut imported.scripts),
        notes: std::mem::take(&mut imported.notes),
    }
}

/// The file that holds `folder`'s settings: its `folder.yml`, or the root file for the root.
fn settings_path(collection: &Collection, folder: &ItemPath) -> PathBuf {
    let dir = collection.root().join(folder.as_str());
    dir.join(if folder.is_root() {
        ROOT_FILE
    } else {
        FOLDER_FILE
    })
}

/// Write `root` onto `folder`'s settings file, each setting present replacing the file's own,
/// and return that file relative to the collection root.
fn write_root(
    collection: &mut Collection,
    folder: &ItemPath,
    root: &RootSettings,
) -> Result<String, ImportError> {
    // Folder and root files share their setters but no trait, so one body serves both.
    macro_rules! apply {
        ($file:expr) => {{
            let file = $file;
            if !root.docs.is_empty() {
                file.set_docs(root.docs.as_str());
            }
            if !matches!(root.auth, AuthSpec::Inherit | AuthSpec::None) {
                file.set_auth(root.auth.clone());
            }
            if !root.headers.is_empty() {
                file.set_headers(root.headers.clone())?;
            }
            if !root.vars.is_empty() {
                file.set_vars(root.vars.clone());
            }
            root.scripts
                .write_with(|phase, code| file.set_script(phase, code));
            file.save()?;
        }};
    }
    if folder.is_root() {
        apply!(collection.file_mut());
        return Ok(ROOT_FILE.to_owned());
    }
    let file = collection
        .folder_file_mut(folder)
        .ok_or_else(|| TreeError::NotFound {
            item: folder.clone(),
        })?;
    apply!(file);
    Ok(format!("{}/{FOLDER_FILE}", folder.as_str()))
}

/// Copy the listed `items` of a staged collection into `dest`, whatever their names start with.
/// What the staging made for itself, such as its root file, is no item and stays behind. Each
/// top-level path made is pushed on `copied`, with what it is, so a failure can undo it.
fn copy_items(
    staged: &Path,
    items: &[ItemPath],
    dest: &Path,
    copied: &mut Vec<(PathBuf, Kind)>,
) -> io::Result<()> {
    // A folder is copied whole, so the first part of each path is enough.
    let names: BTreeSet<&str> = items.iter().filter_map(|i| i.segments().next()).collect();
    for name in names {
        // A top-level name that exists is refused, so nothing already there is overwritten
        // and the undo list holds only paths this call made.
        let to = dest.join(name);
        if fs::symlink_metadata(&to).is_ok() {
            return Err(io::Error::from(io::ErrorKind::AlreadyExists));
        }
        let from = staged.join(name);
        copied.push((to.clone(), Kind::of(from.is_dir())));
        copy_tree(&from, &to)?;
    }
    Ok(())
}

fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    if from.is_dir() {
        fs::create_dir_all(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            copy_tree(&entry.path(), &to.join(entry.file_name()))?;
        }
        Ok(())
    } else {
        fs::copy(from, to).map(|_| ())
    }
}

#[cfg(test)]
mod tests;
