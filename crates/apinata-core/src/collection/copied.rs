//! Removing the original of a cut, only as far as its copy holds it.

use super::paste::{Copied, Entry, top_folder_root};
use super::tree::{INFO_ORDER, io_error};
use super::{Collection, FOLDER_FILE, Folder};
use crate::config_file::FolderFile;
use crate::document::{Document, hash_bytes, read_regular, set_value};
use crate::error::TreeError;
use crate::item_path::ItemPath;
use crate::opaque::OpaqueItem;
use crate::request::RequestFile;
use crate::yaml::emit::to_bruno_yaml;
use std::borrow::Cow;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What a cut copied from its original, handed out by [`PasteSource::for_cut`].
/// [`Collection::remove_copied`] removes nothing that is not in it.
///
/// [`PasteSource::for_cut`]: crate::PasteSource::for_cut
#[derive(Clone)]
#[non_exhaustive]
pub struct CopyReceipt {
    entry: Arc<Entry>,
}

/// Prints no content, which may hold secrets.
impl std::fmt::Debug for CopyReceipt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CopyReceipt").finish_non_exhaustive()
    }
}

impl CopyReceipt {
    pub(super) fn new(entry: Arc<Entry>) -> CopyReceipt {
        CopyReceipt { entry }
    }
}

/// An original that was checked whole, in the order it is removed.
struct Found<'a> {
    /// Each file with what it must still hold; a folder's `folder.yml` after all else in it.
    files: Vec<(PathBuf, Cow<'a, Copied>)>,
    /// Inner directories before outer ones.
    dirs: Vec<PathBuf>,
}

impl Collection {
    /// Remove the original of a cut at `item` once its copy is written, then renumber its
    /// siblings as [`Collection::delete`] does. All of it must be in `receipt` and read as it was
    /// copied, or differ only by the app's own renumbering; what is already gone counts as
    /// removed.
    ///
    /// Fails with `UnsavedEdits`, `NotCopied`, `Linked` or `CopyChanged` when the original holds
    /// anything else, `PartlyDeleted` when the removal stops after something is gone, and
    /// otherwise as `delete` does. Nothing is deleted on any error but `PartlyDeleted` and
    /// `DeletedRenumber`.
    pub fn remove_copied(
        &mut self,
        item: &ItemPath,
        receipt: &CopyReceipt,
    ) -> Result<(), TreeError> {
        // Asked first: a failed removal reloads the collection.
        if !item.is_root() && self.has_edits(item) {
            return Err(TreeError::UnsavedEdits { item: item.clone() });
        }
        let removal = self.remove_with(item, |full, is_folder| {
            let found = check(full, item, is_folder, receipt)?;
            remove(full, item, &found)
        })?;
        removal.renumber
    }

    /// Whether `item`, or anything under it, has unsaved edits or is a draft. Edits whose file is
    /// gone count, since they live only here.
    fn has_edits(&self, item: &ItemPath) -> bool {
        let full = item.to_path(&self.root);
        self.drafts.iter().any(|d| d.path().starts_with(&full))
            || self.request(item).is_some_and(RequestFile::is_dirty)
            || self.opaque_item(item).is_some_and(OpaqueItem::is_dirty)
            || self.folder(item).is_some_and(folder_has_edits)
    }
}

fn folder_has_edits(folder: &Folder) -> bool {
    let mut open = vec![folder];
    while let Some(folder) = open.pop() {
        if folder.file.as_ref().is_some_and(FolderFile::is_dirty)
            || folder.requests.iter().any(RequestFile::is_dirty)
            || folder.opaque.iter().any(OpaqueItem::is_dirty)
        {
            return true;
        }
        open.extend(&folder.folders);
    }
    false
}

/// Check that everything at `full` is in `receipt` and reads as it was copied, changing nothing.
/// Names are gathered before any content is judged, so what was not copied is reported first,
/// then links, then a changed file.
fn check<'a>(
    full: &Path,
    item: &ItemPath,
    is_folder: bool,
    receipt: &'a CopyReceipt,
) -> Result<Found<'a>, TreeError> {
    let changed = || TreeError::CopyChanged { item: item.clone() };
    let found = match &*receipt.entry {
        Entry::Dir { .. } if is_folder => list(full, item, &receipt.entry)?,
        Entry::File { copied, .. } if !is_folder => {
            let files = match fs::symlink_metadata(full) {
                Ok(meta) if meta.is_symlink() => {
                    return Err(TreeError::Linked {
                        item: item.clone(),
                        links: Vec::new(),
                    });
                }
                Ok(_) => vec![(full.to_path_buf(), Cow::Borrowed(copied))],
                Err(e) if e.kind() == ErrorKind::NotFound => Vec::new(),
                Err(e) => return Err(io_error(full, e)),
            };
            let dirs = Vec::new();
            Found { files, dirs }
        }
        _ => return Err(changed()),
    };
    for (path, copied) in &found.files {
        if state(path, copied).map_err(|e| io_error(path, e))? == State::Changed {
            return Err(changed());
        }
    }
    Ok(found)
}

/// Everything under the folder `full`, once each entry on the disk is matched with the one that
/// was copied. A link is never followed, and a directory that was not copied is never listed.
fn list<'a>(full: &Path, item: &ItemPath, top: &'a Entry) -> Result<Found<'a>, TreeError> {
    let (mut left, mut links) = (Vec::new(), Vec::new());
    let (mut files, mut folder_files, mut dirs) = (Vec::new(), Vec::new(), Vec::new());
    let mut open = vec![(full.to_path_buf(), String::new(), top)];
    while let Some((dir, prefix, entry)) = open.pop() {
        let Entry::Dir {
            dir_name,
            folder_file,
            children,
        } = entry
        else {
            continue;
        };
        let entries = match fs::read_dir(&dir) {
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            entries => entries.map_err(|e| io_error(&dir, e))?,
        };
        let children: HashMap<&OsStr, &Entry> =
            children.iter().map(|c| (OsStr::new(c.name()), c)).collect();
        for entry in entries {
            let entry = entry.map_err(|e| io_error(&dir, e))?;
            let (name, path) = (entry.file_name(), entry.path());
            let kind = entry.file_type().map_err(|e| io_error(&path, e))?;
            let shown = format!("{prefix}{}", name.to_string_lossy());
            if name == FOLDER_FILE {
                match folder_file {
                    Some(_) if kind.is_symlink() => links.push(shown),
                    Some(copied) if kind.is_file() => {
                        folder_files.push((path, Cow::Borrowed(copied)));
                    }
                    // Renumbering gives a folder without this file a bare one; any other is new.
                    None if kind.is_file() => {
                        let bare = Copied {
                            content: top_folder_root(None, dir_name, 1),
                            hash: None,
                        };
                        match state(&path, &bare).map_err(|e| io_error(&path, e))? {
                            State::Changed => left.push(shown),
                            State::AsCopied => folder_files.push((path, Cow::Owned(bare))),
                            State::Gone => {}
                        }
                    }
                    _ => left.push(shown),
                }
                continue;
            }
            match children.get(name.as_os_str()) {
                Some(_) if kind.is_symlink() => links.push(shown),
                Some(Entry::File { copied, .. }) if kind.is_file() => {
                    files.push((path, Cow::Borrowed(copied)));
                }
                Some(sub @ Entry::Dir { .. }) if kind.is_dir() => {
                    open.push((path, format!("{shown}/"), sub));
                }
                _ => left.push(shown),
            }
        }
        dirs.push(dir);
    }
    if !left.is_empty() {
        left.sort();
        let item = item.clone();
        return Err(TreeError::NotCopied { item, left });
    }
    if !links.is_empty() {
        links.sort();
        let item = item.clone();
        return Err(TreeError::Linked { item, links });
    }
    // A folder is found before what is in it, so the reverse puts inner ones first. With every
    // `folder.yml` after the other files, a removal that stops leaves folders that still load.
    folder_files.reverse();
    dirs.reverse();
    files.extend(folder_files);
    Ok(Found { files, dirs })
}

/// How a copied file is found on the disk.
#[derive(PartialEq, Eq)]
enum State {
    AsCopied,
    Changed,
    Gone,
}

/// Look at the file at `path` itself, never through a link, which counts as a change.
fn state(path: &Path, copied: &Copied) -> std::io::Result<State> {
    let read = fs::symlink_metadata(path).and_then(|meta| {
        if meta.is_file() {
            read_regular(path).map(Some)
        } else {
            Ok(None)
        }
    });
    match read {
        Ok(bytes) => Ok(
            if bytes.is_some_and(|bytes| reads_as_copied(path, bytes, copied)) {
                State::AsCopied
            } else {
                State::Changed
            },
        ),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(State::Gone),
        Err(e) => Err(e),
    }
}

/// Whether `bytes` are those the copy was read from, or what this app writes for that content
/// under another `seq`, as it does when a sibling leaves. Any other rewrite counts as a change,
/// since it may hold a comment the copy lacks.
fn reads_as_copied(path: &Path, bytes: Vec<u8>, copied: &Copied) -> bool {
    if copied.hash == Some(hash_bytes(&bytes)) {
        return true;
    }
    let Ok(text) = String::from_utf8(bytes.clone()) else {
        return false;
    };
    let Ok(now) = Document::parse(path, bytes) else {
        return false;
    };
    let Some(seq) = now.get(&["info", "seq"]) else {
        return false;
    };
    let mut renumbered = copied.content.clone();
    set_value(&mut renumbered, &["info", "seq"], seq.clone(), INFO_ORDER);
    to_bruno_yaml(&renumbered) == text
}

/// Remove what `check` found, one entry at a time, and stop at the first that cannot go. Each file
/// is looked at again right before, since it may have been saved in the meantime; a directory goes
/// only once it is empty, so what arrives late stays.
fn remove(full: &Path, item: &ItemPath, found: &Found) -> Result<(), TreeError> {
    let mut went = false;
    for (path, copied) in &found.files {
        let removed = match state(path, copied) {
            Ok(State::AsCopied) => fs::remove_file(path),
            Ok(State::Gone) => continue,
            Ok(State::Changed) => {
                let changed = TreeError::CopyChanged { item: item.clone() };
                if went {
                    return Err(partly(full, path, ErrorKind::Other, &changed));
                }
                return Err(changed);
            }
            Err(e) => Err(e),
        };
        went |= settle(full, path, removed, went)?;
    }
    for path in &found.dirs {
        went |= settle(full, path, fs::remove_dir(path), went)?;
    }
    Ok(())
}

/// Whether the removal of `path` took anything away: not when it was already gone. A failure is
/// `PartlyDeleted` once something `went`, else `Io`.
fn settle(
    full: &Path,
    path: &Path,
    removed: std::io::Result<()>,
    went: bool,
) -> Result<bool, TreeError> {
    match removed {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) if went => Err(partly(full, path, e.kind(), &e)),
        Err(e) => Err(io_error(path, e)),
    }
}

/// `PartlyDeleted` for the folder `full`, naming the `path` in it that stopped the removal.
fn partly(full: &Path, path: &Path, kind: ErrorKind, why: &dyn std::fmt::Display) -> TreeError {
    TreeError::PartlyDeleted {
        path: full.to_path_buf(),
        source: std::io::Error::new(kind, format!("{}: {why}", path.display())),
    }
}

#[cfg(test)]
mod tests;
