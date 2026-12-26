//! Removing the original of a cut, only as far as its copy holds it.

use super::paste::{Copied, Entry, Written, has_comments, top_folder_root};
use super::tree::{INFO_ORDER, io_error};
use super::{Collection, FOLDER_FILE, Folder};
use crate::config_file::FolderFile;
use crate::document::{Document, as_seq, hash_bytes, read_regular, set_value};
use crate::error::TreeError;
use crate::item_path::ItemPath;
use crate::opaque::OpaqueItem;
use crate::request::RequestFile;
use crate::yaml::emit::to_bruno_yaml;
use apinata_format::{read_mapping, same_content};
use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap};
use std::ffi::OsStr;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
#[cfg(any(windows, test))]
use std::time::Duration;
use yaml_serde::{Mapping, Value};

/// What a cut copied from its original, handed out by [`PasteSource::for_cut`].
/// [`Collection::remove_copied`] removes nothing that is not in it.
///
/// [`PasteSource::for_cut`]: crate::PasteSource::for_cut
#[derive(Clone)]
#[non_exhaustive]
pub struct CopyReceipt {
    entry: Arc<Entry>,
    written: Arc<Written>,
}

/// Prints no content, which may hold secrets.
impl std::fmt::Debug for CopyReceipt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CopyReceipt").finish_non_exhaustive()
    }
}

impl CopyReceipt {
    pub(super) fn new(entry: Arc<Entry>, written: Arc<Written>) -> CopyReceipt {
        CopyReceipt { entry, written }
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
    /// copied, or differ only by the app's own renumbering, and have no settings or comments that
    /// the copy lacks; what is already gone counts as removed. A renumbered file must also be known
    /// to have had nothing more before that, or it counts as changed; a `folder.yml` that the
    /// renumbering itself made is exempt.
    ///
    /// Fails with `UnsavedEdits`, `NotCopied`, `Linked`, `PartlyCopied` (settings),
    /// `CommentsNotCopied` or `CopyChanged` when the original holds anything else, `PartlyDeleted`
    /// when the removal stops after something is gone, and otherwise as `delete` does. Nothing is
    /// deleted on any error but `PartlyDeleted` and `DeletedRenumber`.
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
/// then links, then settings the copy lacks, then comments it lacks, then a changed file.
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
    let top = if is_folder {
        full.join(FOLDER_FILE)
    } else {
        full.to_path_buf()
    };
    // Every file is judged before any is reported, so that all the copy lacks is named at once.
    let (mut settings, mut comments, mut failed) = (Vec::new(), Vec::new(), None);
    for (path, copied) in &found.files {
        let is_top = *path == top;
        let kept = if is_top {
            receipt.written.top_kept()
        } else {
            copied.kept.is_some()
        };
        let mut beyond = Beyond::Nothing;
        match look(path, copied) {
            Ok((State::AsCopied, bytes)) => {
                beyond = beyond_copy(&bytes, is_top, kept);
                // A rewrite since the copy may have stripped what the copy lacks, so only the text
                // from before it can show that nothing was lost.
                let rewritten = copied.hash.is_some_and(|hash| hash != hash_bytes(&bytes));
                let had_no_more = || {
                    copied.kept.as_ref().is_some_and(|own| {
                        let own = own.text().as_bytes();
                        matches!(beyond_copy(own, is_top, kept), Beyond::Nothing)
                    })
                };
                if rewritten && !had_no_more() {
                    failed.get_or_insert_with(changed);
                }
            }
            Ok((State::Changed, _)) => {
                failed.get_or_insert_with(changed);
            }
            Ok((State::Gone, _)) => {}
            Err(e) => {
                failed.get_or_insert_with(|| io_error(path, e));
            }
        }
        if copied.left_out {
            beyond = Beyond::Settings;
        }
        match beyond {
            Beyond::Settings => settings.push(path_in(full, path)),
            Beyond::Comments => comments.push(path_in(full, path)),
            Beyond::Nothing => {}
        }
    }
    let named = |mut files: Vec<String>| {
        files.sort();
        if is_folder { files } else { Vec::new() }
    };
    if !settings.is_empty() {
        return Err(TreeError::PartlyCopied {
            item: item.clone(),
            files: named(settings),
        });
    }
    if !comments.is_empty() {
        return Err(TreeError::CommentsNotCopied {
            item: item.clone(),
            files: named(comments),
        });
    }
    failed.map_or(Ok(found), Err)
}

/// What an original says that its copy does not.
enum Beyond {
    Settings,
    Comments,
    Nothing,
}

/// What the original `bytes` say beyond their copy. That the original did not change is not
/// enough, since reading and writing drop what they have no form for. `is_top` marks the file whose
/// name and `seq` the paste replaced, and `kept` a copy made from the file's own text.
fn beyond_copy(bytes: &[u8], is_top: bool, kept: bool) -> Beyond {
    if kept && !is_top {
        return Beyond::Nothing;
    }
    let (Ok(text), Ok(root)) = (std::str::from_utf8(bytes), read_mapping(bytes)) else {
        return Beyond::Settings;
    };
    if is_top && !replaced_info_is_ordinary(&root) {
        return Beyond::Settings;
    }
    if kept {
        return Beyond::Nothing;
    }
    if !same_content(text, &to_bruno_yaml(&root)) {
        return Beyond::Settings;
    }
    if has_comments(text) {
        Beyond::Comments
    } else {
        Beyond::Nothing
    }
}

/// Whether what the paste replaced in `info` was a name and a `seq`, or nothing.
fn replaced_info_is_ordinary(root: &Mapping) -> bool {
    let Some(info) = root.get("info").filter(|info| !info.is_null()) else {
        return true;
    };
    let is = |key: &str, ordinary: fn(&Value) -> bool| {
        (info.get(key)).is_none_or(|value| value.is_null() || ordinary(value))
    };
    info.is_mapping() && is("name", Value::is_string) && is("seq", |seq| as_seq(seq).is_some())
}

/// `path` from the item at `full`, with `/`.
fn path_in(full: &Path, path: &Path) -> String {
    let names: Vec<_> = (path.strip_prefix(full).unwrap_or(path).iter())
        .map(OsStr::to_string_lossy)
        .collect();
    names.join("/")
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
                            left_out: false,
                            kept: None,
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
fn state(path: &Path, copied: &Copied) -> io::Result<State> {
    look(path, copied).map(|(state, _)| state)
}

/// [`state`], with the bytes it was judged by when the file reads as copied.
fn look(path: &Path, copied: &Copied) -> io::Result<(State, Vec<u8>)> {
    let read = fs::symlink_metadata(path).and_then(|meta| {
        if meta.is_file() {
            read_regular(path).map(Some)
        } else {
            Ok(None)
        }
    });
    match read {
        Ok(Some(bytes)) if reads_as_copied(path, &bytes, copied) => Ok((State::AsCopied, bytes)),
        Ok(_) => Ok((State::Changed, Vec::new())),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok((State::Gone, Vec::new())),
        Err(e) => Err(e),
    }
}

/// Whether `bytes` are those the copy was read from, or what this app writes for that content
/// under another `seq`, as it does when a sibling leaves. Any other rewrite counts as a change,
/// since it may hold a comment the copy lacks.
fn reads_as_copied(path: &Path, bytes: &[u8], copied: &Copied) -> bool {
    if copied.hash == Some(hash_bytes(bytes)) {
        return true;
    }
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    let Ok(now) = Document::parse(path, bytes.to_vec()) else {
        return false;
    };
    let Some(seq) = now
        .get(&["info", "seq"])
        .filter(|seq| as_seq(seq).is_some())
    else {
        return false;
    };
    let mut renumbered = copied.content.clone();
    set_value(&mut renumbered, &["info", "seq"], seq.clone(), INFO_ORDER);
    to_bruno_yaml(&renumbered) == text
}

/// Whether every folder from `full` down to `dir` is still a real one. A link in their place
/// counts as a change, since what lies beyond it is not the original. Outer folders are asked
/// first, as an inner one is looked up through them. `AsCopied` when `dir` is above `full`.
fn folders_state(full: &Path, dir: &Path) -> io::Result<State> {
    let within: Vec<&Path> = dir
        .ancestors()
        .take_while(|dir| dir.starts_with(full))
        .collect();
    for dir in within.into_iter().rev() {
        match fs::symlink_metadata(dir) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return Ok(State::Changed),
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(State::Gone),
            Err(e) => return Err(e),
        }
    }
    Ok(State::AsCopied)
}

/// Remove what `check` found, one entry at a time, and stop at the first that cannot go. Each file
/// and the folders it is in are looked at again right before, since they may have changed in the
/// meantime; a directory goes only once it is empty, so what arrives late stays.
fn remove(full: &Path, item: &ItemPath, found: &Found) -> Result<(), TreeError> {
    let mut removal = Removing {
        full,
        item,
        went: false,
    };
    for (path, copied) in &found.files {
        let now = match folders_state(full, path.parent().unwrap_or(path)) {
            Ok(State::AsCopied) => state(path, copied),
            folders => folders,
        };
        removal.take(path, now, || fs::remove_file(path))?;
    }
    let files = found.files.iter().map(|(path, _)| path);
    let gone: BTreeSet<&Path> = files.chain(&found.dirs).map(PathBuf::as_path).collect();
    for path in &found.dirs {
        let now = folders_state(full, path);
        removal.take(path, now, || remove_folder(full, path, &gone))?;
    }
    Ok(())
}

/// Remove the directory `dir` of the item at `full`, whose entries in `gone` were removed.
#[cfg(not(windows))]
fn remove_folder(_full: &Path, dir: &Path, _gone: &BTreeSet<&Path>) -> io::Result<()> {
    fs::remove_dir(dir)
}

/// Remove the directory `dir` of the item at `full`, whose entries in `gone` were removed. Waits
/// up to 250 ms for those that linger or for a program that holds `dir`.
#[cfg(windows)]
fn remove_folder(full: &Path, dir: &Path, gone: &BTreeSet<&Path>) -> io::Result<()> {
    remove_emptied(full, dir, gone, std::thread::sleep)
}

/// Remove `dir`, trying again after each `sleep` while it is not empty or held, for as long as it
/// lists nothing but paths of `gone` and no folder from `full` down to it became a link.
#[cfg(any(windows, test))]
fn remove_emptied(
    full: &Path,
    dir: &Path,
    gone: &BTreeSet<&Path>,
    sleep: impl FnMut(Duration),
) -> io::Result<()> {
    let may_pass = |error: &io::Error| {
        #[cfg(windows)]
        if crate::file_replace::is_held_error(error) {
            return true;
        }
        error.kind() == ErrorKind::DirectoryNotEmpty
    };
    let only_gone = || match fs::read_dir(dir) {
        Ok(mut entries) => {
            entries.all(|entry| entry.is_ok_and(|entry| gone.contains(entry.path().as_path())))
        }
        Err(e) => e.kind() == ErrorKind::NotFound,
    };
    // The folders are asked last, right before the next attempt. A `dir` that is gone by now is
    // left to that attempt to report.
    let unchanged =
        || only_gone() && matches!(folders_state(full, dir), Ok(State::AsCopied | State::Gone));
    crate::file_replace::retry(|| remove_dir(full, dir), may_pass, unchanged, sleep)
}

#[cfg(all(test, not(windows)))]
fn remove_dir(_full: &Path, dir: &Path) -> io::Result<()> {
    fs::remove_dir(dir)
}

/// Remove the empty directory `dir`, also when it is read-only, which Windows refuses. It is
/// read-only again if it stays. A flag is never changed through a link in the item at `full`.
#[cfg(windows)]
fn remove_dir(full: &Path, dir: &Path) -> io::Result<()> {
    let denied = match fs::remove_dir(dir) {
        Err(e) if e.kind() == ErrorKind::PermissionDenied => e,
        done => return done,
    };
    let in_place = || matches!(folders_state(full, dir), Ok(State::AsCopied));
    let Ok(flags) = fs::symlink_metadata(dir).map(|meta| meta.permissions()) else {
        return Err(denied);
    };
    if !flags.readonly() || !in_place() {
        return Err(denied);
    }
    let mut writable = flags.clone();
    #[allow(
        clippy::permissions_set_readonly_false,
        reason = "on Windows this only clears the read-only flag"
    )]
    writable.set_readonly(false);
    if fs::set_permissions(dir, writable).is_err() {
        return Err(denied);
    }
    let removed = if in_place() {
        fs::remove_dir(dir)
    } else {
        Err(denied)
    };
    if removed.is_err() && in_place() {
        let _ = fs::set_permissions(dir, flags);
    }
    removed
}

/// A removal under way, and whether anything `went` yet.
struct Removing<'a> {
    full: &'a Path,
    item: &'a ItemPath,
    went: bool,
}

impl Removing<'_> {
    /// Run `remove` for `path` if it is `now` as it was copied; one already gone is no failure.
    /// Any other end is `PartlyDeleted` once something went.
    fn take(
        &mut self,
        path: &Path,
        now: io::Result<State>,
        remove: impl FnOnce() -> io::Result<()>,
    ) -> Result<(), TreeError> {
        let removed = match now {
            Ok(State::AsCopied) => remove(),
            Ok(State::Gone) => return Ok(()),
            Ok(State::Changed) => {
                let item = self.item.clone();
                let changed = TreeError::CopyChanged { item };
                return Err(if self.went {
                    partly(self.full, path, ErrorKind::Other, &changed)
                } else {
                    changed
                });
            }
            Err(e) => Err(e),
        };
        match removed {
            Ok(()) => self.went = true,
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) if self.went => return Err(partly(self.full, path, e.kind(), &e)),
            Err(e) => return Err(io_error(path, e)),
        }
        Ok(())
    }
}

/// `PartlyDeleted` for the folder `full`, naming the `path` in it that stopped the removal.
fn partly(full: &Path, path: &Path, kind: ErrorKind, why: &dyn std::fmt::Display) -> TreeError {
    TreeError::PartlyDeleted {
        path: full.to_path_buf(),
        source: io::Error::new(kind, format!("{}: {why}", path.display())),
    }
}

#[cfg(test)]
mod tests;
