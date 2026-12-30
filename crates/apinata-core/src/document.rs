//! An order-preserving YAML document backing a typed file view.

use crate::error::{FileError, SaveError};
use crate::file_replace::{Fingerprint, install_temp, remove_temp};
use crate::info_text::with_info;
use crate::order;
use crate::request::RequestKind;
use crate::yaml::checked::to_checked_yaml;
use std::hash::{DefaultHasher, Hasher};
use std::path::{Path, PathBuf};
use yaml_serde::{Mapping, Value};

/// Whether `path`, following links, is a pipe, socket or device, where an open can wait forever.
pub(crate) fn is_special_file(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| !meta.is_file() && !meta.is_dir())
}

fn not_regular() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::NotFound, "not a regular file")
}

/// Options that open for reading without waiting on a pipe or device, and without a tty
/// becoming the controlling terminal.
fn nonblocking_read() -> std::fs::OpenOptions {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(
        &mut options,
        libc::O_NONBLOCK | libc::O_NOCTTY,
    );
    options
}

/// `path` opened for reading, following links. A pipe, socket or device is `NotFound`: one seen
/// before the open is never opened, since opening some devices acts, and the opened handle
/// decides for one swapped in after that look. Reading a directory fails as it always does.
pub(crate) fn open_regular(path: &Path) -> std::io::Result<std::fs::File> {
    if is_special_file(path) {
        return Err(not_regular());
    }
    open_checked(path)
}

/// `path` opened without waiting and refused from the opened handle when not regular.
fn open_checked(path: &Path) -> std::io::Result<std::fs::File> {
    let file = match nonblocking_read().open(path) {
        Ok(file) => file,
        // A socket refuses the open itself.
        Err(_) if is_special_file(path) => return Err(not_regular()),
        Err(e) => return Err(e),
    };
    let kind = file.metadata()?.file_type();
    if !kind.is_file() && !kind.is_dir() {
        return Err(not_regular());
    }
    Ok(file)
}

/// [`open_regular`] for async callers.
pub(crate) async fn open_regular_async(path: &Path) -> std::io::Result<tokio::fs::File> {
    let seen = tokio::fs::metadata(path).await;
    if seen.is_ok_and(|meta| !meta.is_file() && !meta.is_dir()) {
        return Err(not_regular());
    }
    let file = match tokio::fs::OpenOptions::from(nonblocking_read())
        .open(path)
        .await
    {
        Ok(file) => file,
        Err(_) if is_special_file(path) => return Err(not_regular()),
        Err(e) => return Err(e),
    };
    let kind = file.metadata().await?.file_type();
    if !kind.is_file() && !kind.is_dir() {
        return Err(not_regular());
    }
    Ok(file)
}

/// The bytes at `path`, read through [`open_regular`].
pub(crate) fn read_regular(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut open_regular(path)?, &mut bytes)?;
    Ok(bytes)
}

/// [`read_regular`] as UTF-8 text; other bytes are `InvalidData`.
pub(crate) fn read_regular_text(path: &Path) -> std::io::Result<String> {
    String::from_utf8(read_regular(path)?)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

/// A parsed file whose root is always a mapping.
#[derive(Clone)]
pub(crate) struct Document {
    path: PathBuf,
    root: Mapping,
    /// The tree as loaded or last saved; dirtiness is a difference from it.
    saved: Mapping,
    /// Hash of the bytes last read from or written to disk, for conflict detection; `None` for
    /// a file not yet on disk.
    loaded_hash: Option<u64>,
    /// The old auth block in the bytes behind `loaded_hash` that loading left out.
    old_auth: OldAuth,
    /// Hash of the foreign content last reported as a conflict, so a repeat event stays quiet.
    conflict_hash: Option<u64>,
    disk: DiskState,
    /// A new-request draft with no file of its own: every write is refused.
    in_memory: bool,
    /// Dirty whatever the tree holds, until a successful save; a restored draft sets it.
    unsaved: bool,
    /// The first edit refused for the request's kind; every write fails until it is discarded.
    refused: Option<(&'static str, RequestKind)>,
}

/// What the disk holds for an open document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum DiskState {
    /// The file loads as this document.
    Present,
    /// The file is gone; a save recreates it and its missing directories.
    Removed,
    /// The file no longer loads; a save conflicts until it is overwritten.
    Broken,
}

/// An old auth block that loading dropped because the file has a current one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum OldAuth {
    None,
    /// It reads as the current one, though numbers can differ in digits that reading loses.
    Same,
    Differs,
}

/// Shows the path and dirty state only, so a wrapper type never prints request content.
impl std::fmt::Debug for Document {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Document")
            .field("path", &self.path)
            .field("dirty", &self.is_dirty())
            .finish_non_exhaustive()
    }
}

pub(crate) use apinata_format::bound_expansion;

impl Document {
    /// Read and parse `path`, rejecting anything that is not a tag-free mapping.
    pub(crate) fn load(path: &Path) -> Result<Document, FileError> {
        let bytes = read_regular(path).map_err(|e| FileError::new(path, e.to_string()))?;
        Document::parse(path, bytes)
    }

    /// Parse `bytes` as the content of `path`, under the same rules as [`Document::load`].
    pub(crate) fn parse(path: &Path, bytes: Vec<u8>) -> Result<Document, FileError> {
        let loaded_hash = hash_bytes(&bytes);
        let root = apinata_format::read_mapping(&bytes)
            .map_err(|e| FileError::new(path, e.to_string()))?;
        Ok(Document {
            path: path.to_path_buf(),
            saved: root.clone(),
            root,
            loaded_hash: Some(loaded_hash),
            old_auth: OldAuth::None,
            conflict_hash: None,
            disk: DiskState::Present,
            in_memory: false,
            unsaved: false,
            refused: None,
        })
    }

    /// A file not yet on disk: dirty until saved; the save refuses a file that appeared at `path`.
    pub(crate) fn new(path: PathBuf, root: Mapping) -> Document {
        Document {
            path,
            root,
            saved: Mapping::new(),
            loaded_hash: None,
            old_auth: OldAuth::None,
            conflict_hash: None,
            disk: DiskState::Present,
            in_memory: false,
            unsaved: false,
            refused: None,
        }
    }

    /// A file kept only in memory whose saved baseline is `root`, so it starts clean. Saving
    /// it fails with `Io` (`NotFound`).
    pub(crate) fn draft(path: PathBuf, root: Mapping) -> Document {
        Document {
            path,
            saved: root.clone(),
            root,
            loaded_hash: None,
            old_auth: OldAuth::None,
            conflict_hash: None,
            disk: DiskState::Present,
            in_memory: true,
            unsaved: false,
            refused: None,
        }
    }

    /// Write `root` in Bruno's format to `path`, which must not exist (`create_new`), and
    /// return the document as saved. A text that would not read back fails with `InvalidData`
    /// before the file is made, and a failed write leaves no partial file behind.
    pub(crate) fn create(path: &Path, root: Mapping) -> std::io::Result<Document> {
        Document::create_then(path, root, |_| Ok(()))
    }

    /// [`Document::create`], with `finish` run on the written file before it is closed. When
    /// `finish` fails, the file is removed as after a failed write.
    pub(crate) fn create_then(
        path: &Path,
        root: Mapping,
        finish: impl FnOnce(&std::fs::File) -> std::io::Result<()>,
    ) -> std::io::Result<Document> {
        let text = to_checked_yaml(&root)?;
        create_text(path, &text, finish)?;
        Ok(Document {
            path: path.to_path_buf(),
            saved: root.clone(),
            root,
            loaded_hash: Some(hash_bytes(text.as_bytes())),
            old_auth: OldAuth::None,
            conflict_hash: None,
            disk: DiskState::Present,
            in_memory: false,
            unsaved: false,
            refused: None,
        })
    }

    /// Point the document at `path` after the file was renamed on disk.
    pub(crate) fn set_path(&mut self, path: PathBuf) {
        self.path = path;
    }

    /// Follow a rename on disk: the path prefix `from` became `to`.
    pub(crate) fn relocate(&mut self, from: &Path, to: &Path) {
        self.path = rebase(&self.path, from, to);
    }

    /// The path the document was loaded from.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// Follow `keys` through nested mappings.
    pub(crate) fn get(&self, keys: &[&str]) -> Option<&Value> {
        let (first, rest) = keys.split_first()?;
        rest.iter()
            .try_fold(self.root.get(*first)?, |v, k| v.get(*k))
    }

    /// The value at `keys` in the snapshot last loaded or saved.
    pub(crate) fn get_saved(&self, keys: &[&str]) -> Option<&Value> {
        let (first, rest) = keys.split_first()?;
        rest.iter()
            .try_fold(self.saved.get(*first)?, |v, k| v.get(*k))
    }

    /// The tree as last loaded or saved, without unsaved edits.
    pub(crate) fn saved(&self) -> &Mapping {
        &self.saved
    }

    /// Whether an edit has changed the document since it was loaded or last saved.
    pub(crate) fn is_dirty(&self) -> bool {
        self.refused.is_some() || self.unsaved || !same_tree(&self.root, &self.saved)
    }

    /// Record an edit refused for the request's kind; the first refusal is the one reported.
    pub(crate) fn refuse(&mut self, field: &'static str, kind: RequestKind) {
        self.refused.get_or_insert((field, kind));
    }

    /// Keep the document dirty until it is saved, whatever its tree holds.
    pub(crate) fn mark_unsaved(&mut self) {
        self.unsaved = true;
    }

    /// Let the tree alone decide dirtiness again, as after a save.
    pub(crate) fn clear_unsaved(&mut self) {
        self.unsaved = false;
    }

    /// Set the value at `keys`, creating missing mappings on the way. A new key is placed by
    /// Bruno's writer order; `order[i]` is that order for the mapping at depth `i`. Setting a
    /// value equal to the current one leaves the document clean.
    pub(crate) fn set(&mut self, keys: &[&str], value: Value, order: &[&[&str]]) {
        set_in(&mut self.root, keys, value, order, 0);
    }

    /// Remove the key at `keys`, leaving its parents and its neighbours' order alone. Returns
    /// whether anything was there.
    pub(crate) fn remove(&mut self, keys: &[&str]) -> bool {
        remove_in(&mut self.root, keys)
    }

    /// Move an early-preview `runtime.auth` under `root_key`, in the snapshot and the draft alike
    /// so the document stays clean. An `auth` already under the root wins; the legacy key is
    /// dropped either way, so the next save writes only the current place. Dropping one
    /// beside a current one is remembered for [`Document::old_auth`].
    pub(crate) fn migrate_runtime_auth(&mut self, root_key: &str) {
        for tree in [&mut self.root, &mut self.saved] {
            let Some(Value::Mapping(runtime)) = tree.get_mut("runtime") else {
                continue;
            };
            let Some(legacy) = runtime.shift_remove("auth") else {
                continue;
            };
            if runtime.is_empty() {
                tree.shift_remove("runtime");
            }
            if legacy.is_null() {
                continue;
            }
            let current = tree
                .get(root_key)
                .and_then(|r| r.get("auth"))
                .filter(|a| !a.is_null());
            if let Some(current) = current {
                let dropped = if *current == legacy {
                    OldAuth::Same
                } else {
                    OldAuth::Differs
                };
                // Either tree can hold one, and the worse answer stands.
                self.old_auth = self.old_auth.max(dropped);
            } else {
                let orders: &[&[&str]] = &[order::TOP, order::children_of(root_key)];
                set_in(tree, &[root_key, "auth"], legacy, orders, 0);
            }
        }
    }

    /// Remove the mapping at `keys` only when it is empty, so a drained section disappears.
    pub(crate) fn remove_if_empty(&mut self, keys: &[&str]) -> bool {
        let empty = self
            .get(keys)
            .and_then(Value::as_mapping)
            .is_some_and(Mapping::is_empty);
        empty && self.remove(keys)
    }

    /// Set the list at `keys` like `set`; an empty list removes the key, as Bruno omits it.
    pub(crate) fn set_list(&mut self, keys: &[&str], items: Vec<Value>, order: &[&[&str]]) {
        if items.is_empty() {
            self.remove(keys);
        } else {
            self.set(keys, Value::Sequence(items), order);
        }
    }

    /// Write the document back in Bruno's format, unless it is clean or the file changed on
    /// disk since it was read. The write goes through a hidden temp file and an atomic rename;
    /// the conflict check is not atomic with it, so a small race window remains.
    pub(crate) fn save(&mut self) -> Result<(), SaveError> {
        if !self.is_dirty() {
            return Ok(());
        }
        let root = self.root.clone();
        self.write_tree(&root, false)?;
        self.saved = root;
        self.unsaved = false;
        Ok(())
    }

    /// Write the draft past the conflict check, even when clean, replacing whatever the file
    /// holds now or recreating it.
    pub(crate) fn save_overwrite(&mut self) -> Result<(), SaveError> {
        let root = self.root.clone();
        self.write_tree(&root, true)?;
        self.saved = root;
        self.unsaved = false;
        Ok(())
    }

    /// Drop the unsaved edits, so the draft is the snapshot last loaded or saved.
    pub(crate) fn discard_draft(&mut self) {
        self.root = self.saved.clone();
        self.refused = None;
    }

    /// What the disk holds for this document.
    pub(crate) fn disk_state(&self) -> DiskState {
        self.disk
    }

    /// The file is gone. Forgetting its hash makes a plain save recreate it, but never over a
    /// file that reappeared.
    pub(crate) fn mark_removed(&mut self) {
        self.disk = DiskState::Removed;
        self.loaded_hash = None;
        self.old_auth = OldAuth::None;
    }

    /// The file no longer loads. The hash is kept, so a plain save conflicts.
    pub(crate) fn mark_broken(&mut self) {
        self.disk = DiskState::Broken;
    }

    /// Set `info.<key>`, or remove it for `None`, in the file, the saved snapshot and the draft.
    /// Other unsaved edits stay unsaved. In the file only that value changes; one that has no safe
    /// place for it is written afresh. `order` places a new key as in [`Document::set`].
    ///
    /// Fails as a save does, and for a removed document with `Io` (`NotFound`). Nothing changes
    /// then, on the disk or here.
    pub(crate) fn write_info(
        &mut self,
        key: &str,
        value: Option<Value>,
        order: &[&[&str]],
    ) -> Result<(), SaveError> {
        if self.disk == DiskState::Removed {
            return Err(removed_error(&self.path));
        }
        let keys = &["info", key];
        let mut snapshot = self.saved.clone();
        if change_value(&mut snapshot, keys, value.clone(), order) {
            if !self.edit_info(&[(key, value.clone())], order)? {
                self.write_tree(&snapshot, false)?;
            }
            self.saved = snapshot;
        }
        change_value(&mut self.root, keys, value, order);
        Ok(())
    }

    /// Make `changes` to `info` in the file's own text, after the conflict check. Returns whether
    /// that was possible; if not, nothing was written.
    fn edit_info(
        &mut self,
        changes: &[(&str, Option<Value>)],
        order: &[&[&str]],
    ) -> Result<bool, SaveError> {
        self.check_allowed()?;
        let Some(loaded) = self.loaded_hash else {
            return Ok(false);
        };
        let io_err = |source| SaveError::Io {
            path: self.path.clone(),
            source,
        };
        let conflict = || SaveError::Conflict {
            path: self.path.clone(),
        };
        let target = std::fs::canonicalize(&self.path).map_err(io_err)?;
        let seen = Fingerprint::of(&target);
        // Read once: the bytes that are checked are the ones that are edited.
        let bytes = read_regular(&target).map_err(|source| match source.kind() {
            std::io::ErrorKind::NotFound => conflict(),
            _ => io_err(source),
        })?;
        if hash_bytes(&bytes) != loaded {
            return Err(conflict());
        }
        let text = String::from_utf8(bytes).ok();
        let Some(text) = text.and_then(|text| with_info(&text, changes, order)) else {
            return Ok(false);
        };
        let permissions = std::fs::metadata(&target).map_err(io_err)?.permissions();
        replace_text(&target, &text, Some(permissions), Some(seen)).map_err(io_err)?;
        // `old_auth` stays: an old auth block is still in the file, and its token must not reach
        // a copy.
        self.wrote(&text);
        Ok(true)
    }

    /// The file now holds `text`.
    fn wrote(&mut self, text: &str) {
        self.loaded_hash = Some(hash_bytes(text.as_bytes()));
        self.conflict_hash = None;
        self.disk = DiskState::Present;
    }

    /// Set the list at `keys`, or remove the key when it is empty, in the saved snapshot and write
    /// that; only once it is written is the draft changed too. Other unsaved edits stay unsaved.
    /// A removed document fails with `Io` (`NotFound`) rather than coming back from the snapshot.
    pub(crate) fn write_through_list(
        &mut self,
        keys: &[&str],
        items: Vec<Value>,
        order: &[&[&str]],
    ) -> Result<(), SaveError> {
        if self.disk == DiskState::Removed {
            return Err(removed_error(&self.path));
        }
        let value = (!items.is_empty()).then_some(Value::Sequence(items));
        let mut snapshot = self.saved.clone();
        if change_value(&mut snapshot, keys, value.clone(), order) {
            self.write_tree(&snapshot, false)?;
            self.saved = snapshot;
        }
        change_value(&mut self.root, keys, value, order);
        Ok(())
    }

    /// `Conflict` when the file no longer holds the bytes last read or written; for a document
    /// never on disk, when anything has appeared at its path. A pipe, socket or device over the
    /// file is `Conflict`, unopened. `Io` when the file cannot be read.
    pub(crate) fn check_unchanged(&self) -> Result<(), SaveError> {
        let unchanged = match self.loaded_hash {
            None => std::fs::symlink_metadata(&self.path).is_err(),
            Some(loaded) => match read_regular(&self.path) {
                Ok(bytes) => hash_bytes(&bytes) == loaded,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
                Err(source) => {
                    return Err(SaveError::Io {
                        path: self.path.clone(),
                        source,
                    });
                }
            },
        };
        if unchanged {
            Ok(())
        } else {
            Err(SaveError::Conflict {
                path: self.path.clone(),
            })
        }
    }

    /// The refusals a save would give for the file as it is: `Io` when it is gone or can't be read,
    /// `Conflict` when it changed, `Refused` for a refused edit. Nothing is written.
    pub(crate) fn check_writable(&self) -> Result<(), SaveError> {
        self.check_allowed()?;
        // A save resolves the path first, so a missing file is `Io` and not a conflict.
        if self.loaded_hash.is_some() {
            std::fs::canonicalize(&self.path).map_err(|source| SaveError::Io {
                path: self.path.clone(),
                source,
            })?;
        }
        self.check_unchanged()
    }

    /// Refuses a write of a refused edit or of an in-memory draft, whatever the disk holds.
    pub(crate) fn check_allowed(&self) -> Result<(), SaveError> {
        let path = || self.path.clone();
        if let Some((field, kind)) = self.refused {
            return Err(SaveError::Refused {
                path: path(),
                field,
                kind,
            });
        }
        if self.in_memory {
            let source = std::io::Error::new(std::io::ErrorKind::NotFound, "a draft has no file");
            return Err(SaveError::Io {
                path: path(),
                source,
            });
        }
        Ok(())
    }

    /// Write `tree` to the file after the conflict check, which `force` skips, recording the
    /// new bytes' hash. The caller decides which tree becomes the saved snapshot. An in-memory
    /// draft is never written.
    fn write_tree(&mut self, tree: &Mapping, force: bool) -> Result<(), SaveError> {
        self.check_allowed()?;
        let io_err = |source| SaveError::Io {
            path: self.path.clone(),
            source,
        };
        // Checked before anything on the disk is looked at, so a refused save changes nothing.
        let text = to_checked_yaml(tree).map_err(io_err)?;
        // Every later failure may come from a file that took the place of a folder on the way.
        let io_err = |source| match file_in_the_way(&self.path) {
            Some(folder) => SaveError::FolderIsFile {
                path: self.path.clone(),
                folder,
            },
            None => io_err(source),
        };
        // A removed file may have taken its directories with it.
        if self.disk == DiskState::Removed
            && let Some(parent) = self.path.parent()
        {
            std::fs::create_dir_all(parent).map_err(io_err)?;
        }
        // The target is fingerprinted before the conflict check, so an edit made after the check
        // ends a rename that has to wait.
        let (target, permissions, seen) = if force {
            // No conflict check, but an existing file is still written through any symlink and
            // keeps its permissions.
            if std::fs::symlink_metadata(&self.path).is_ok() {
                let target = std::fs::canonicalize(&self.path).map_err(io_err)?;
                let permissions = std::fs::metadata(&target).map_err(io_err)?.permissions();
                (target, Some(permissions), None)
            } else {
                (self.path.clone(), None, None)
            }
        } else {
            match self.loaded_hash {
                // A new file may only be created where nothing exists, not even a dangling link.
                None => {
                    let seen = Fingerprint::of(&self.path);
                    if std::fs::symlink_metadata(&self.path).is_ok() {
                        return Err(SaveError::Conflict {
                            path: self.path.clone(),
                        });
                    }
                    (self.path.clone(), None, Some(seen))
                }
                Some(_) => {
                    // Write through a symlink to its target, so the link itself survives the rename.
                    let target = std::fs::canonicalize(&self.path).map_err(io_err)?;
                    let seen = Fingerprint::of(&target);
                    self.check_unchanged()?;
                    let permissions = std::fs::metadata(&target).map_err(io_err)?.permissions();
                    (target, Some(permissions), Some(seen))
                }
            }
        };
        replace_text(&target, &text, permissions, seen).map_err(io_err)?;
        self.wrote(&text);
        self.old_auth = OldAuth::None;
        Ok(())
    }

    /// Take a just-created file as this draft's saved state, keeping the draft's edits.
    pub(crate) fn adopt_saved(&mut self, written: Document) {
        self.saved = written.saved;
        self.loaded_hash = written.loaded_hash;
        self.old_auth = written.old_auth;
        self.disk = written.disk;
    }

    /// Forget the conflicting content last reported, once the file matches the saved state again.
    pub(crate) fn clear_conflict(&mut self) {
        self.conflict_hash = None;
    }

    /// The draft tree.
    pub(crate) fn mapping(&self) -> &Mapping {
        &self.root
    }

    /// Replace the whole draft tree; the saved snapshot is untouched.
    pub(crate) fn set_mapping(&mut self, root: Mapping) {
        self.root = root;
    }

    /// Whether the draft tree is `other`, key order included.
    pub(crate) fn holds(&self, other: &Mapping) -> bool {
        same_tree(&self.root, other)
    }

    /// Hash of the bytes last read from or written to disk; `None` for a file not yet on disk.
    pub(crate) fn loaded_hash(&self) -> Option<u64> {
        self.loaded_hash
    }

    /// Whether the file, as last read, has settings this document does not: an old auth block
    /// that differs from the current one.
    pub(crate) fn left_out(&self) -> bool {
        self.old_auth == OldAuth::Differs
    }

    /// The old auth block in the file, as last read, that this document does not have.
    pub(crate) fn old_auth(&self) -> OldAuth {
        self.old_auth
    }

    /// Take what a fresh load of the same file means for this one. The checks run from the
    /// cheapest no-op to the real change, so a format-only rewrite never reads as seq-only and
    /// a seq-only change never conflicts with a draft.
    pub(crate) fn refresh(&mut self, fresh: Document) -> Refresh {
        // A fresh load means the file is back, whatever happens to the draft.
        self.disk = DiskState::Present;
        // Any load that matches the saved state ends the conflict, so its content can conflict again.
        if self.loaded_hash == fresh.loaded_hash {
            self.conflict_hash = None;
            return Refresh::Unchanged;
        }
        if same_tree(&self.saved, &fresh.saved) {
            self.conflict_hash = None;
            self.loaded_hash = fresh.loaded_hash;
            self.old_auth = fresh.old_auth;
            return Refresh::Unchanged;
        }
        // Seq is sidebar order the app writes itself, so a seq-only change merges silently by design.
        if same_tree(&without_seq(&self.saved), &without_seq(&fresh.saved)) {
            // The saved copy always takes the fresh seq. The draft follows only when its seq was
            // not edited, so an unsaved seq edit survives and its save still lands.
            let draft_follows = self.root.get("info").and_then(|i| i.get("seq"))
                == self.saved.get("info").and_then(|i| i.get("seq"));
            let fresh_seq = fresh.get(&["info", "seq"]);
            let mut trees = vec![&mut self.saved];
            if draft_follows {
                trees.push(&mut self.root);
            }
            for tree in trees {
                match fresh_seq {
                    Some(seq) => {
                        let info_order: &[&[&str]] = &[order::TOP, order::INFO];
                        set_in(tree, &["info", "seq"], seq.clone(), info_order, 0);
                    }
                    None => {
                        if let Some(Value::Mapping(info)) = tree.get_mut("info") {
                            info.shift_remove("seq");
                        }
                    }
                }
            }
            self.conflict_hash = None;
            self.loaded_hash = fresh.loaded_hash;
            self.old_auth = fresh.old_auth;
            return Refresh::SeqOnly;
        }
        if self.is_dirty() {
            if self.conflict_hash == fresh.loaded_hash {
                return Refresh::Unchanged;
            }
            self.conflict_hash = fresh.loaded_hash;
            return Refresh::Conflict;
        }
        *self = fresh;
        Refresh::Replaced
    }
}

/// What [`Document::refresh`] did with a fresh load.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refresh {
    /// Same bytes, or the same content in another format.
    Unchanged,
    /// A clean document took the fresh content.
    Replaced,
    /// Only `info.seq` differed; the snapshot and the draft both took it.
    SeqOnly,
    /// A dirty document kept its draft; its next save conflicts.
    Conflict,
}

fn without_seq(tree: &Mapping) -> Mapping {
    let mut tree = tree.clone();
    if let Some(Value::Mapping(info)) = tree.get_mut("info") {
        info.shift_remove("seq");
    }
    tree
}

/// A list entry's known keys in Bruno's form and writer order; `None` marks a key Bruno omits.
pub(crate) type Fields = Vec<(&'static str, Option<Value>)>;

/// The YAML an entry was read from and the fields it parsed to, so an entry that was not
/// changed is written back exactly as read.
#[derive(Clone)]
pub(crate) struct Origin {
    raw: Value,
    read: Fields,
}

impl Origin {
    pub(crate) fn new(raw: Value, read: Fields) -> Origin {
        Origin { raw, read }
    }

    /// Whether two entries were read from the same YAML, key order included; two entries
    /// built in code (no origin) count as the same.
    pub(crate) fn same(a: Option<&Origin>, b: Option<&Origin>) -> bool {
        match (a, b) {
            (Some(a), Some(b)) => same_value(&a.raw, &b.raw),
            (None, None) => true,
            _ => false,
        }
    }
}

impl std::fmt::Debug for Origin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Origin").finish_non_exhaustive()
    }
}

/// The YAML for one list entry. Unchanged fields (`read == fields`) return `raw` as is.
/// Otherwise start from `raw` when it is a mapping (else an empty one): `Some` values are put in
/// place or by `order`, `None` keys removed, so unknown keys stay where they were.
pub(crate) fn write_entry(origin: Option<&Origin>, fields: Fields, order: &[&str]) -> Value {
    if let Some(origin) = origin
        && origin.read == fields
    {
        return origin.raw.clone();
    }
    let mut map = match origin.map(|o| &o.raw) {
        Some(Value::Mapping(map)) => map.clone(),
        _ => Mapping::new(),
    };
    for (key, value) in fields {
        match value {
            Some(value) => put(&mut map, key, value, order),
            None => {
                map.shift_remove(key);
            }
        }
    }
    Value::Mapping(map)
}

/// Like [`write_entry`], but a field that still reads as it did keeps the node it was read from,
/// so a value the reader could not model (a mapping where text was expected) is never replaced
/// by the default it read as. Only fields that changed, or keys the entry lacked, are written.
pub(crate) fn write_entry_keeping(
    origin: Option<&Origin>,
    fields: Fields,
    order: &[&str],
) -> Value {
    let Some(origin) = origin else {
        return write_entry(None, fields, order);
    };
    if origin.read == fields {
        return origin.raw.clone();
    }
    let kept = fields
        .into_iter()
        .map(|(key, value)| {
            let unchanged = origin.read.iter().any(|(k, v)| *k == key && *v == value);
            match origin.raw.get(key) {
                Some(raw) if unchanged => (key, Some(raw.clone())),
                _ => (key, value),
            }
        })
        .collect();
    write_entry(Some(origin), kept, order)
}

/// Structural equality that also respects mapping key order, which `Mapping`'s own `==` ignores
/// but the written file does not.
fn same_tree(a: &Mapping, b: &Mapping) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b.iter())
            .all(|((ka, va), (kb, vb))| same_value(ka, kb) && same_value(va, vb))
}

fn same_value(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Mapping(a), Value::Mapping(b)) => same_tree(a, b),
        (Value::Sequence(a), Value::Sequence(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same_value(a, b))
        }
        _ => a == b,
    }
}

/// Write `text` to the new file `path`, which must not exist, and run `finish` on it before it is
/// closed. A failed write or `finish` leaves no file behind.
pub(crate) fn create_text(
    path: &Path,
    text: &str,
    finish: impl FnOnce(&std::fs::File) -> std::io::Result<()>,
) -> std::io::Result<()> {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    let written = file.write_all(text.as_bytes()).and_then(|()| finish(&file));
    // Closed first: Windows may refuse to remove an open file.
    drop(file);
    if written.is_err() {
        let _ = std::fs::remove_file(path);
    }
    written
}

/// Replace `target` with `text` through a temporary file beside it, which gets `permissions` and is
/// removed if that fails. `seen` is what `target` was when it was checked, as in [`install_temp`].
fn replace_text(
    target: &Path,
    text: &str,
    permissions: Option<std::fs::Permissions>,
    seen: Option<Fingerprint>,
) -> std::io::Result<()> {
    let temp = temp_path(target);
    // A fresh file, so whatever sits at the temp name, a pipe included, is never opened.
    let _ = std::fs::remove_file(&temp);
    // A name that is taken again belongs to another save, so nothing is removed then.
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)?;
    let written = std::io::Write::write_all(&mut file, text.as_bytes())
        .and_then(|()| permissions.map_or(Ok(()), |permissions| file.set_permissions(permissions)));
    drop(file);
    if let Err(source) = written {
        remove_temp(&temp);
        return Err(source);
    }
    install_temp(&temp, target, seen)
}

/// `.<file>.apinata-tmp` beside `path`; never ends in `.yml`, so a directory walk skips it.
pub(crate) fn temp_path(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    path.with_file_name(format!(".{name}.apinata-tmp"))
}

/// SipHash with fixed keys: stable within a process, which is all conflict detection needs.
pub(crate) fn hash_bytes(bytes: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    hasher.write(bytes);
    hasher.finish()
}

/// `path` with its prefix `from` replaced by `to`; `from` itself maps to `to` exactly, since
/// joining an empty rest would add a trailing separator. Other paths are returned as they are.
pub(crate) fn rebase(path: &Path, from: &Path, to: &Path) -> PathBuf {
    match path.strip_prefix(from) {
        Ok(rest) if rest.as_os_str().is_empty() => to.to_path_buf(),
        Ok(rest) => to.join(rest),
        Err(_) => path.to_path_buf(),
    }
}

/// What stands where a folder above `path` has to be, when that is not a folder: the nearest
/// thing above it that exists. `None` when that is a folder, or a link that leads nowhere.
fn file_in_the_way(path: &Path) -> Option<PathBuf> {
    let mut above = path.ancestors().skip(1);
    let nearest = above.find(|p| std::fs::symlink_metadata(p).is_ok())?;
    let there = std::fs::metadata(nearest).ok()?;
    (!there.is_dir()).then(|| nearest.to_path_buf())
}

/// The refusal of a write-through to a document whose file is gone.
fn removed_error(path: &Path) -> SaveError {
    SaveError::Io {
        path: path.to_path_buf(),
        source: std::io::Error::new(std::io::ErrorKind::NotFound, "the file was removed"),
    }
}

/// Remove the key at `keys` under `map`, leaving its parents and its neighbours' order alone.
/// Returns whether anything was there.
fn remove_in(mut map: &mut Mapping, keys: &[&str]) -> bool {
    let Some((last, parents)) = keys.split_last() else {
        return false;
    };
    for key in parents {
        match map.get_mut(*key) {
            Some(Value::Mapping(child)) => map = child,
            _ => return false,
        }
    }
    // `Mapping::remove` swap-removes and would reorder the file.
    map.shift_remove(*last).is_some()
}

/// [`Document::set`] for a bare tree, such as a copy about to be written as a new file.
pub(crate) fn set_value(map: &mut Mapping, keys: &[&str], value: Value, order: &[&[&str]]) {
    set_in(map, keys, value, order, 0);
}

/// Set the value at `keys` in a bare tree, or remove it for `None`. Returns whether that changed
/// anything.
pub(crate) fn change_value(
    map: &mut Mapping,
    keys: &[&str],
    value: Option<Value>,
    order: &[&[&str]],
) -> bool {
    match value {
        Some(value) => set_in(map, keys, value, order, 0),
        None => remove_in(map, keys),
    }
}

/// Set `keys` under `map`, returning whether anything changed.
fn set_in(map: &mut Mapping, keys: &[&str], value: Value, order: &[&[&str]], depth: usize) -> bool {
    let Some((key, rest)) = keys.split_first() else {
        return false;
    };
    let here = order.get(depth).copied().unwrap_or(&[]);
    if rest.is_empty() {
        if map.get(*key) == Some(&value) {
            return false;
        }
        put(map, key, value, here);
        return true;
    }
    if !map.get(*key).is_some_and(Value::is_mapping) {
        put(map, key, Value::Mapping(Mapping::new()), here);
    }
    match map.get_mut(*key) {
        Some(Value::Mapping(child)) => set_in(child, rest, value, order, depth + 1),
        _ => false,
    }
}

/// Replace `key` in place, or insert it where Bruno's writer order puts it: right after the last
/// present key that precedes it, else right before the first present key that follows it, else
/// at the end. Keys outside `order` keep their place.
fn put(map: &mut Mapping, key: &str, value: Value, order: &[&str]) {
    if map.contains_key(key) {
        map.insert(Value::from(key), value);
        return;
    }
    let rank = |k: &Value| k.as_str().and_then(|k| order.iter().position(|o| *o == k));
    let mut entries: Vec<(Value, Value)> = std::mem::take(map).into_iter().collect();
    let index = match order.iter().position(|o| *o == key) {
        None => entries.len(),
        Some(own) => {
            let before = entries
                .iter()
                .rposition(|(k, _)| rank(k).is_some_and(|r| r < own));
            let after = entries
                .iter()
                .position(|(k, _)| rank(k).is_some_and(|r| r > own));
            match (before, after) {
                (Some(i), _) => i + 1,
                (None, Some(i)) => i,
                (None, None) => entries.len(),
            }
        }
    };
    entries.insert(index, (Value::from(key), value));
    *map = entries.into_iter().collect();
}

/// A non-negative whole number, accepting `2.0` as JavaScript's `Number.isInteger` does.
pub(crate) fn as_seq(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| {
        let f = value.as_f64()?;
        // 2^53 is the largest range where every integer is exact in an f64.
        (f >= 0.0 && f.fract() == 0.0 && f <= 9_007_199_254_740_992.0).then_some(f as u64)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::order;
    use tempfile::TempDir;

    const RUNTIME: &str = "info:\n  name: r\nhttp:\n  method: GET\n  url: u\nruntime:\n  variables:\n    - name: a\n      value: \"1\"\n  scripts:\n    - type: tests\n      code: x\nsettings:\n  timeout: 0\n";

    fn load(text: &str) -> (TempDir, Document) {
        let dir = TempDir::new().expect("tempdir");
        let path = dir.path().join("r.yml");
        std::fs::write(&path, text).expect("write");
        let doc = Document::load(&path).expect("loads");
        (dir, doc)
    }

    // Past the look before the open, as for a pipe swapped in after it: the pipe is opened
    // without waiting and refused from the opened handle.
    #[cfg(unix)]
    #[test]
    fn an_opened_pipe_is_refused_without_waiting() {
        let dir = TempDir::new().expect("tempdir");
        let pipe = dir.path().join("p");
        crate::hang_guard::mkfifo(&pipe);
        let path = pipe.clone();
        let opened = crate::hang_guard::off_the_pipe(&pipe, move || open_checked(&path).map(drop));
        let error = opened.expect_err("a pipe is no regular file");
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
        assert_eq!(error.to_string(), "not a regular file");
    }

    #[cfg(unix)]
    #[test]
    fn a_char_device_is_refused() {
        let device = Path::new("/dev/null");
        for error in [
            read_regular(device).expect_err("seen before the open"),
            open_checked(device)
                .map(drop)
                .expect_err("seen from the handle"),
        ] {
            assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
            assert_eq!(error.to_string(), "not a regular file");
        }
    }

    #[test]
    fn a_regular_file_opens_and_reads() {
        let dir = TempDir::new().expect("tempdir");
        let path = dir.path().join("f");
        std::fs::write(&path, "text").expect("write");
        assert_eq!(read_regular(&path).expect("reads"), b"text");
        assert!(
            read_regular(dir.path()).is_err(),
            "a directory has no bytes"
        );
    }

    fn keys(map: &Mapping) -> Vec<&str> {
        map.keys()
            .map(|k| k.as_str().expect("string key"))
            .collect()
    }

    fn yaml(text: &str) -> Value {
        yaml_serde::from_str(text).expect("yaml")
    }

    fn fields(name: &str, disabled: bool) -> Fields {
        vec![
            ("name", Some(Value::from(name))),
            ("value", Some(Value::from("v"))),
            ("disabled", disabled.then(|| Value::Bool(true))),
        ]
    }

    const ENTRY: &[&str] = &["name", "value", "description", "disabled"];

    #[test]
    fn alias_expansion_bomb_is_refused_quickly() {
        let dir = TempDir::new().expect("tempdir");
        let path = dir.path().join("r.yml");
        std::fs::write(
            &path,
            format!(
                "info:\n  name: r\n{}",
                crate::import::yaml_prepass::hostile_yaml()
            ),
        )
        .expect("write");
        let started = std::time::Instant::now();
        let err = Document::load(&path).expect_err("refused");
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
        assert!(err.to_string().contains("too large"), "{err}");
    }

    #[test]
    fn debug_never_shows_the_content() {
        let (_dir, doc) = load(
            "info:\n  name: r\nhttp:\n  headers:\n    - name: Authorization\n      value: Bearer s3cret\n",
        );
        let shown = format!("{doc:?}");
        assert!(shown.contains("r.yml"), "{shown}");
        assert!(
            !shown.contains("s3cret") && !shown.contains("Authorization"),
            "{shown}"
        );
    }

    #[test]
    fn remove_deletes_one_key_and_keeps_the_order_of_the_rest() {
        let (_dir, mut doc) = load(RUNTIME);
        assert!(doc.remove(&["runtime", "variables"]));
        assert!(doc.is_dirty());
        let runtime = doc
            .get(&["runtime"])
            .and_then(Value::as_mapping)
            .expect("runtime");
        assert_eq!(keys(runtime), ["scripts"]);
        assert_eq!(keys(&doc.root), ["info", "http", "runtime", "settings"]);
    }

    #[test]
    fn removing_a_missing_key_changes_nothing() {
        let (_dir, mut doc) = load(RUNTIME);
        assert!(!doc.remove(&["runtime", "assertions"]));
        assert!(!doc.remove(&["nothing", "here"]));
        assert!(!doc.remove(&[]));
        assert!(!doc.is_dirty());
    }

    #[test]
    fn removing_a_middle_key_keeps_its_neighbours_in_place() {
        let (_dir, mut doc) = load(RUNTIME);
        assert!(doc.remove(&["http"]));
        assert_eq!(keys(&doc.root), ["info", "runtime", "settings"]);
    }

    #[test]
    fn remove_if_empty_removes_only_an_empty_mapping() {
        let (_dir, mut doc) = load(RUNTIME);
        assert!(!doc.remove_if_empty(&["runtime"]));
        doc.remove(&["runtime", "variables"]);
        doc.remove(&["runtime", "scripts"]);
        assert!(doc.remove_if_empty(&["runtime"]));
        assert_eq!(keys(&doc.root), ["info", "http", "settings"]);
        assert!(!doc.remove_if_empty(&["settings"]));
    }

    #[test]
    fn set_list_writes_a_new_list_where_bruno_puts_it() {
        let (_dir, mut doc) = load(RUNTIME);
        doc.set_list(
            &["runtime", "assertions"],
            vec![yaml("expression: res.status\noperator: eq\nvalue: \"200\"")],
            &[order::TOP, order::children_of("runtime")],
        );
        let runtime = doc
            .get(&["runtime"])
            .and_then(Value::as_mapping)
            .expect("runtime");
        assert_eq!(keys(runtime), ["variables", "scripts", "assertions"]);
    }

    #[test]
    fn set_list_with_no_items_removes_the_key() {
        let (_dir, mut doc) = load(RUNTIME);
        doc.set_list(
            &["runtime", "variables"],
            Vec::new(),
            &[order::TOP, order::children_of("runtime")],
        );
        assert!(doc.get(&["runtime", "variables"]).is_none());
        doc.set_list(
            &["http", "headers"],
            Vec::new(),
            &[order::TOP, order::children_of("http")],
        );
        assert!(doc.get(&["http", "headers"]).is_none());
        assert_eq!(
            keys(
                doc.get(&["http"])
                    .and_then(Value::as_mapping)
                    .expect("http")
            ),
            ["method", "url"]
        );
    }

    #[test]
    fn a_list_is_not_written_to_a_file_known_to_be_gone() {
        let (_dir, mut doc) = load(RUNTIME);
        std::fs::remove_file(doc.path()).expect("rm");
        doc.mark_removed();
        let error = doc
            .write_through_list(&["examples"], vec![yaml("name: e")], &[order::TOP])
            .expect_err("gone");
        let SaveError::Io { source, .. } = &error else {
            panic!("{error:?}")
        };
        assert_eq!(source.kind(), std::io::ErrorKind::NotFound);
        assert!(!doc.path().exists(), "the file is not made again");
        assert!(doc.get(&["examples"]).is_none());
    }

    #[test]
    fn a_list_refused_with_a_conflict_leaves_the_draft_as_it_was() {
        let (_dir, mut doc) = load(RUNTIME);
        doc.set(&["http", "url"], Value::from("mine"), &[order::TOP]);
        let (draft, saved) = (doc.root.clone(), doc.saved.clone());
        std::fs::write(doc.path(), "theirs").expect("write");
        let error = doc
            .write_through_list(&["examples"], vec![yaml("name: e")], &[order::TOP])
            .expect_err("changed");
        assert!(matches!(error, SaveError::Conflict { .. }), "{error:?}");
        assert!(doc.root == draft && doc.saved == saved);
        let text = std::fs::read_to_string(doc.path()).expect("read");
        assert_eq!(text, "theirs");
    }

    #[test]
    fn setting_the_same_list_leaves_the_document_clean() {
        let (_dir, mut doc) = load(RUNTIME);
        let same = doc
            .get(&["runtime", "variables"])
            .and_then(Value::as_sequence)
            .expect("list")
            .clone();
        doc.set_list(
            &["runtime", "variables"],
            same,
            &[order::TOP, order::children_of("runtime")],
        );
        assert!(!doc.is_dirty());
    }

    #[test]
    fn an_unchanged_entry_writes_its_original_value() {
        let raw = yaml("value: v\nx-extra: 1\nname: n\n");
        let origin = Origin::new(raw.clone(), fields("n", false));
        assert_eq!(write_entry(Some(&origin), fields("n", false), ENTRY), raw);
        // Even a value that is not a mapping survives when nothing changed.
        let odd = Value::from("just text");
        let origin = Origin::new(odd.clone(), fields("", false));
        assert_eq!(write_entry(Some(&origin), fields("", false), ENTRY), odd);
    }

    #[test]
    fn a_changed_entry_keeps_unknown_keys_and_places_new_ones_in_bruno_order() {
        let raw = yaml("name: n\nx-extra: 1\nvalue: v\n");
        let origin = Origin::new(raw, fields("n", false));
        let written = write_entry(Some(&origin), fields("m", true), ENTRY);
        let map = written.as_mapping().expect("mapping");
        assert_eq!(keys(map), ["name", "x-extra", "value", "disabled"]);
        assert_eq!(map.get("name"), Some(&Value::from("m")));
        assert_eq!(map.get("disabled"), Some(&Value::Bool(true)));
    }

    #[test]
    fn a_field_set_to_none_is_removed() {
        let raw = yaml("name: n\nvalue: v\ndisabled: true\n");
        let origin = Origin::new(raw, fields("n", true));
        let written = write_entry(Some(&origin), fields("n", false), ENTRY);
        assert_eq!(
            keys(written.as_mapping().expect("mapping")),
            ["name", "value"]
        );
    }

    #[test]
    fn a_new_entry_is_built_in_field_order_without_absent_keys() {
        let written = write_entry(None, fields("n", false), ENTRY);
        assert_eq!(written, yaml("name: n\nvalue: v\n"));
        assert_eq!(
            keys(written.as_mapping().expect("mapping")),
            ["name", "value"]
        );
    }

    #[test]
    fn a_changed_entry_that_was_not_a_mapping_becomes_a_fresh_one() {
        let origin = Origin::new(Value::from("just text"), fields("", false));
        let written = write_entry(Some(&origin), fields("n", false), ENTRY);
        assert_eq!(written, yaml("name: n\nvalue: v\n"));
    }
}

#[cfg(test)]
mod new_file_tests {
    use super::*;
    use tempfile::TempDir;

    fn named(name: &str) -> Mapping {
        let mut root = Mapping::new();
        root.insert(Value::from("name"), Value::from(name));
        root
    }

    #[test]
    fn a_new_document_is_dirty_and_written_on_save() {
        let dir = TempDir::new().expect("tempdir");
        let path = dir.path().join("e.yml");
        let mut doc = Document::new(path.clone(), named("e"));
        assert!(doc.is_dirty());
        assert!(!path.exists(), "nothing is written before save");
        doc.save().expect("saves");
        assert_eq!(std::fs::read_to_string(&path).expect("read"), "name: e\n");
        assert!(!doc.is_dirty());
        doc.set(&["name"], Value::from("f"), &[&["name"]]);
        doc.save().expect("a second save checks the bytes it wrote");
        assert_eq!(std::fs::read_to_string(&path).expect("read"), "name: f\n");
    }

    #[test]
    fn a_new_document_never_replaces_a_file_that_appeared() {
        let dir = TempDir::new().expect("tempdir");
        let path = dir.path().join("e.yml");
        let mut doc = Document::new(path.clone(), named("e"));
        std::fs::write(&path, "name: theirs\n").expect("write");
        assert!(matches!(doc.save(), Err(SaveError::Conflict { .. })));
        assert_eq!(
            std::fs::read_to_string(&path).expect("read"),
            "name: theirs\n"
        );
    }

    #[test]
    fn a_renamed_file_is_saved_at_its_new_path() {
        let dir = TempDir::new().expect("tempdir");
        let old = dir.path().join("a.yml");
        let new = dir.path().join("b.yml");
        std::fs::write(&old, "name: a\n").expect("write");
        let mut doc = Document::load(&old).expect("loads");
        std::fs::rename(&old, &new).expect("rename");
        doc.set_path(new.clone());
        doc.set(&["name"], Value::from("b"), &[&["name"]]);
        doc.save().expect("saves");
        assert_eq!(doc.path(), new.as_path());
        assert_eq!(std::fs::read_to_string(&new).expect("read"), "name: b\n");
        assert!(!old.exists());
    }
}

#[cfg(test)]
mod disk_state_tests {
    use super::*;
    use tempfile::TempDir;

    const NAME: &[&[&str]] = &[&["name"]];

    /// A document loaded from `e.yml` holding `name: a`, then edited to `name: b`.
    fn edited(dir: &TempDir, rel: &str) -> Document {
        let path = dir.path().join(rel);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(&path, "name: a\n").expect("write");
        let mut doc = Document::load(&path).expect("loads");
        doc.set(&["name"], Value::from("b"), NAME);
        doc
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).expect("read")
    }

    #[test]
    fn a_loaded_document_is_present() {
        let dir = TempDir::new().expect("tempdir");
        assert_eq!(edited(&dir, "e.yml").disk_state(), DiskState::Present);
    }

    #[test]
    fn a_removed_document_saves_by_recreating_its_file_and_directories() {
        let dir = TempDir::new().expect("tempdir");
        let mut doc = edited(&dir, "f/g/e.yml");
        std::fs::remove_dir_all(dir.path().join("f")).expect("rm");
        doc.mark_removed();
        assert_eq!(doc.disk_state(), DiskState::Removed);
        doc.save().expect("recreates");
        assert_eq!(read(&dir.path().join("f/g/e.yml")), "name: b\n");
        assert_eq!(doc.disk_state(), DiskState::Present);
        assert!(!doc.is_dirty());
    }

    #[test]
    fn a_removed_document_never_replaces_a_file_that_reappeared() {
        let dir = TempDir::new().expect("tempdir");
        let mut doc = edited(&dir, "e.yml");
        doc.mark_removed();
        std::fs::write(dir.path().join("e.yml"), "name: theirs\n").expect("write");
        assert!(matches!(doc.save(), Err(SaveError::Conflict { .. })));
        assert_eq!(read(&dir.path().join("e.yml")), "name: theirs\n");
    }

    #[test]
    fn a_broken_file_conflicts_on_save_and_is_replaced_by_an_overwrite() {
        let dir = TempDir::new().expect("tempdir");
        let mut doc = edited(&dir, "e.yml");
        let path = dir.path().join("e.yml");
        std::fs::write(&path, "name: [").expect("write");
        doc.mark_broken();
        assert_eq!(doc.disk_state(), DiskState::Broken);
        assert!(matches!(doc.save(), Err(SaveError::Conflict { .. })));
        assert_eq!(read(&path), "name: [");
        doc.save_overwrite().expect("overwrites");
        assert_eq!(read(&path), "name: b\n");
        assert_eq!(doc.disk_state(), DiskState::Present);
        assert!(!doc.is_dirty());
        doc.set(&["name"], Value::from("c"), NAME);
        doc.save().expect("a plain save works again");
        assert_eq!(read(&path), "name: c\n");
    }

    #[test]
    fn an_overwrite_replaces_a_changed_file_and_writes_even_when_clean() {
        let dir = TempDir::new().expect("tempdir");
        let mut doc = edited(&dir, "e.yml");
        let path = dir.path().join("e.yml");
        std::fs::write(&path, "name: theirs\n").expect("write");
        doc.save_overwrite().expect("overwrites");
        assert_eq!(read(&path), "name: b\n");
        std::fs::write(&path, "name: theirs\n").expect("write");
        assert!(!doc.is_dirty());
        doc.save_overwrite()
            .expect("overwrites a clean document too");
        assert_eq!(read(&path), "name: b\n");
    }

    #[test]
    fn an_overwrite_recreates_a_removed_file() {
        let dir = TempDir::new().expect("tempdir");
        let mut doc = edited(&dir, "f/e.yml");
        std::fs::remove_dir_all(dir.path().join("f")).expect("rm");
        doc.mark_removed();
        doc.save_overwrite().expect("recreates");
        assert_eq!(read(&dir.path().join("f/e.yml")), "name: b\n");
    }

    #[cfg(unix)]
    #[test]
    fn an_overwrite_writes_through_a_symlink() {
        let dir = TempDir::new().expect("tempdir");
        let target = dir.path().join("target.yml");
        std::fs::write(&target, "name: a\n").expect("write");
        let link = dir.path().join("e.yml");
        std::os::unix::fs::symlink(&target, &link).expect("symlink");
        let mut doc = Document::load(&link).expect("loads");
        doc.set(&["name"], Value::from("b"), NAME);
        std::fs::write(&target, "name: theirs\n").expect("write");
        doc.save_overwrite().expect("overwrites");
        assert!(
            std::fs::symlink_metadata(&link)
                .expect("lstat")
                .is_symlink()
        );
        assert_eq!(read(&target), "name: b\n");
    }

    #[test]
    fn discarding_the_draft_leaves_the_document_clean() {
        let dir = TempDir::new().expect("tempdir");
        let mut doc = edited(&dir, "e.yml");
        doc.discard_draft();
        assert!(!doc.is_dirty());
        assert_eq!(doc.get(&["name"]), Some(&Value::from("a")));
    }

    #[test]
    fn a_fresh_load_makes_a_removed_or_broken_document_present_again() {
        let dir = TempDir::new().expect("tempdir");
        let mut doc = edited(&dir, "e.yml");
        let path = dir.path().join("e.yml");
        doc.mark_broken();
        assert_eq!(
            doc.refresh(Document::load(&path).expect("loads")),
            Refresh::Unchanged
        );
        assert_eq!(doc.disk_state(), DiskState::Present);
        doc.mark_removed();
        assert_eq!(
            doc.refresh(Document::load(&path).expect("loads")),
            Refresh::Unchanged
        );
        assert_eq!(doc.disk_state(), DiskState::Present);
        assert!(doc.is_dirty(), "the draft survives");
        doc.save().expect("the reloaded hash lets a save through");
    }
}

#[cfg(test)]
mod write_info_tests;
