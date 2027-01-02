//! Pasting a request or a folder subtree, copied from the saved files of a source collection,
//! and duplicating a folder beside itself.

mod kept;

use super::durable::{Disk, SystemDisk, synced};
use super::settings_name::is_reserved;
use super::tree::{
    Class, INFO_ORDER, child, create_error, folder_stem, io_error, mapping, new_seq, numbered,
};
use super::{Collection, CopyReceipt, FOLDER_FILE, Folder, LoadedItem, sort_lists, walk};
use crate::document::{Document, create_text, set_value};
use crate::error::TreeError;
use crate::in_place::Kind;
use crate::item_path::ItemPath;
use crate::js::js_trim;
use crate::naming::{NewPlace, create_unique, create_unique_numbered, numbered_apart, suffixed};
use kept::Kept;
pub(super) use kept::has_comments;
use std::borrow::Cow;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use yaml_serde::{Mapping, Value};

/// How many files are written at once when each is synced; one at a time is several times slower.
const WRITERS: usize = 8;

/// What was copied from the source: the saved content of one request or folder subtree.
#[derive(Debug)]
#[non_exhaustive]
pub struct PasteSource {
    collection_root: PathBuf,
    item: ItemPath,
    name: String,
    unsaved: bool,
    /// Whether the original goes once this is pasted, so the copy must be on the disk first.
    cut: bool,
    entry: Arc<Entry>,
    written: Arc<Written>,
}

/// What the last paste of a source wrote. A paste only borrows the source, so it is told here.
#[derive(Debug, Default)]
pub(super) struct Written {
    comments: AtomicBool,
    /// Whether the pasted item's own file was written from its own text.
    top_kept: AtomicBool,
}

impl Written {
    /// Whether the last paste wrote the pasted item's own file from its own text, and so with its
    /// comments. False while nothing was pasted.
    pub(super) fn top_kept(&self) -> bool {
        self.top_kept.load(Ordering::Relaxed)
    }
}

#[derive(Debug)]
pub(super) enum Entry {
    File {
        file_name: String,
        copied: Copied,
    },
    Dir {
        dir_name: String,
        folder_file: Option<Copied>,
        children: Vec<Entry>,
    },
}

impl Entry {
    /// The name of the file or directory that was copied.
    pub(super) fn name(&self) -> &str {
        match self {
            Entry::File { file_name, .. } => file_name,
            Entry::Dir { dir_name, .. } => dir_name,
        }
    }
}

/// The content taken from one file.
#[derive(Debug, Clone)]
pub(super) struct Copied {
    pub(super) content: Mapping,
    /// Hash of the bytes the saved content was read from; `None` for a file not on disk.
    pub(super) hash: Option<u64>,
    /// Whether those bytes have settings that loading left out of the content.
    pub(super) left_out: bool,
    /// The file's own text, when a copy may have it; the writer makes any other copy.
    pub(super) kept: Option<Kept>,
}

/// What to write to one file: its own text where that is kept, else `root` through the writer.
#[derive(Clone, Copy)]
pub(super) struct Body<'a> {
    pub(super) root: &'a Mapping,
    pub(super) kept: Option<&'a Kept>,
}

impl<'a> From<&'a Copied> for Body<'a> {
    fn from(copied: &'a Copied) -> Body<'a> {
        Body {
            root: &copied.content,
            kept: copied.kept.as_ref(),
        }
    }
}

/// A folder to write as a new directory `stem`, shown as `name`.
struct FolderCopy<'a> {
    stem: &'a str,
    name: &'a str,
    seq: u64,
    folder_file: Option<&'a Copied>,
    children: &'a [Entry],
}

impl PasteSource {
    /// The display name of the copied item.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Whether the copied item is a folder.
    pub fn is_folder(&self) -> bool {
        matches!(*self.entry, Entry::Dir { .. })
    }

    /// Whether the source item, or anything under it, had edits that were not saved. The copy
    /// holds the saved content only.
    pub fn has_unsaved_edits(&self) -> bool {
        self.unsaved
    }

    /// Whether the last paste of this wrote comments of the files into another collection.
    pub fn carried_comments(&self) -> bool {
        self.written.comments.load(Ordering::Relaxed)
    }

    /// Mark the source as cut: the receipt lets [`Collection::remove_copied`] remove the original
    /// once the returned source has been pasted. That paste waits until the copy is on the disk.
    pub fn for_cut(mut self) -> (PasteSource, CopyReceipt) {
        self.cut = true;
        let receipt = CopyReceipt::new(Arc::clone(&self.entry), Arc::clone(&self.written));
        (self, receipt)
    }

    /// Tell what a paste wrote: the pasted item's own file from the text `top`, and `children`.
    /// Comments that stay in their `own` collection are no news.
    fn wrote(&self, own: bool, top: Option<&Kept>, children: &[Entry]) {
        let comments = !own && (top.is_some_and(Kept::has_comments) || any_comments(children));
        self.written.comments.store(comments, Ordering::Relaxed);
        self.written
            .top_kept
            .store(top.is_some(), Ordering::Relaxed);
    }
}

/// Whether any file in `entries` keeps a text with comments.
fn any_comments(entries: &[Entry]) -> bool {
    let has = |copied: &Copied| copied.kept.as_ref().is_some_and(Kept::has_comments);
    entries.iter().any(|entry| match entry {
        Entry::File { copied, .. } => has(copied),
        Entry::Dir {
            folder_file,
            children,
            ..
        } => folder_file.as_ref().is_some_and(has) || any_comments(children),
    })
}

/// Which content of each file a snapshot takes: what was last saved (paste) or what the user
/// sees now, unsaved edits included (duplicate).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Content {
    Saved,
    Current,
}

impl Content {
    pub(super) fn of(self, doc: &Document) -> Copied {
        let (content, kept) = match self {
            Content::Saved => (doc.saved(), Kept::read(doc)),
            // The file's text does not have an unsaved edit, so the writer makes that copy.
            Content::Current if doc.is_dirty() => (doc.mapping(), None),
            Content::Current => (doc.mapping(), Kept::read(doc)),
        };
        Copied {
            content: content.clone(),
            hash: doc.loaded_hash(),
            left_out: doc.left_out(),
            kept,
        }
    }
}

/// The content of `folder` and everything under it, and whether any of it is unsaved.
fn snapshot_dir(folder: &Folder, drafts_below: bool, content: Content) -> (Entry, bool) {
    let mut unsaved = drafts_below || folder.file.as_ref().is_some_and(|f| f.is_dirty());
    let mut children = Vec::new();
    for f in folder.folders.iter().filter(|f| !f.removed) {
        let (entry, dirty) = snapshot_dir(f, false, content);
        unsaved |= dirty;
        children.push(entry);
    }
    for r in folder
        .requests
        .iter()
        .filter(|r| r.disk_state() == crate::document::DiskState::Present)
    {
        unsaved |= r.is_dirty();
        children.push(file_entry(r.file_name(), content.of(r.document())));
    }
    for o in &folder.opaque {
        unsaved |= o.is_dirty();
        children.push(file_entry(o.file_name(), content.of(o.document())));
    }
    // A folder.yml that was never written is not part of the saved content, but one edited in
    // memory is part of what the user sees.
    let folder_file = folder
        .file
        .as_ref()
        .filter(|f| {
            f.document().loaded_hash().is_some() || (content == Content::Current && f.is_dirty())
        })
        .map(|f| content.of(f.document()));
    let entry = Entry::Dir {
        dir_name: folder.dir_name.clone(),
        folder_file,
        children,
    };
    (entry, unsaved)
}

fn file_entry(file_name: &str, copied: Copied) -> Entry {
    Entry::File {
        file_name: file_name.to_owned(),
        copied,
    }
}

/// The top `folder.yml` of a written copy: the source's, or a bare folder file when it had
/// none, with the copy's `name` and `seq`.
pub(super) fn top_folder_root(folder_file: Option<&Copied>, name: &str, seq: u64) -> Mapping {
    let mut root = folder_file.map(|f| f.content.clone()).unwrap_or_else(|| {
        mapping(vec![
            (
                "info",
                Value::Mapping(mapping(vec![("type", "folder".into())])),
            ),
            ("request", Value::Mapping(Mapping::new())),
        ])
    });
    set_value(&mut root, &["info", "name"], Value::from(name), INFO_ORDER);
    set_value(
        &mut root,
        &["info", "seq"],
        Value::Number(seq.into()),
        INFO_ORDER,
    );
    root
}

/// `base` with Bruno-style copy suffix number `n`: none for 0, ` (copy)`, ` (copy 2)`...
pub(super) fn copy_name(base: &str, n: u32) -> String {
    match n {
        0 => base.to_owned(),
        1 => format!("{base} (copy)"),
        n => format!("{base} (copy {n})"),
    }
}

impl Collection {
    /// Take the saved content of the request or folder at `item` to paste with
    /// [`Collection::paste`], here or into another collection. Unsaved edits are left out and
    /// reported by [`PasteSource::has_unsaved_edits`].
    ///
    /// Fails with `InvalidMove` for the collection root and `NotFound` for an unknown item or a
    /// draft.
    pub fn paste_source(&self, item: &ItemPath) -> Result<PasteSource, TreeError> {
        if item.is_root() {
            return Err(TreeError::InvalidMove { item: item.clone() });
        }
        let not_found = || TreeError::NotFound { item: item.clone() };
        if self.is_draft(item) {
            return Err(not_found());
        }
        let (entry, name, unsaved) = if let Some(folder) = self.folder(item) {
            let full = item.to_path(&self.root);
            let drafts = self.drafts.iter().any(|d| d.path().starts_with(&full));
            let (entry, unsaved) = snapshot_dir(folder, drafts, Content::Saved);
            (entry, folder.name().to_owned(), unsaved)
        } else if let Some(r) = self.request(item) {
            let entry = file_entry(r.file_name(), Content::Saved.of(r.document()));
            (entry, r.name().to_owned(), r.is_dirty())
        } else if let Some(o) = self.opaque_item(item) {
            let entry = file_entry(o.file_name(), Content::Saved.of(o.document()));
            (entry, o.name().to_owned(), o.is_dirty())
        } else {
            return Err(not_found());
        };
        Ok(PasteSource {
            collection_root: self.root.clone(),
            item: item.clone(),
            name,
            unsaved,
            cut: false,
            entry: Arc::new(entry),
            written: Arc::default(),
        })
    }

    /// Write a copy of `source` into the folder `target` (the root is `ItemPath::root()`). Each
    /// file keeps its own text, comments and layout included, and in the pasted item's own file
    /// only `info.name` and `info.seq` are new. The writer makes a file whose text cannot be kept:
    /// one that changed since it was loaded, that has an old auth block loading left out, or that
    /// has no place for the new name or `seq`.
    ///
    /// A taken file or display name gets ` (copy)`, then ` (copy 2)` and so on, on both the file
    /// and `info.name`. The copy takes the next `seq` among its siblings. Returns the new item's
    /// path. A source from [`PasteSource::for_cut`] is synced to the disk first, where the file
    /// system can do that.
    ///
    /// Fails with `NotFound` for an unknown target folder, `IntoItself` for a folder pasted into
    /// itself or below, `InvalidName` for a path the ignore rule hides, and `Io` when a write
    /// or a sync fails or a copy would not read back (what was written is removed as well as it can
    /// be).
    pub fn paste(
        &mut self,
        target: &ItemPath,
        source: &PasteSource,
    ) -> Result<ItemPath, TreeError> {
        self.paste_onto(&SystemDisk, target, source)
    }

    /// [`Collection::paste`], with the disk that the copy of a cut is synced to.
    fn paste_onto(
        &mut self,
        disk: &dyn Disk,
        target: &ItemPath,
        source: &PasteSource,
    ) -> Result<ItemPath, TreeError> {
        source.written.comments.store(false, Ordering::Relaxed);
        source.written.top_kept.store(false, Ordering::Relaxed);
        let disk = source.cut.then_some(disk);
        let dir = self.folder(target).ok_or_else(|| TreeError::NotFound {
            item: target.clone(),
        })?;
        let own = source.collection_root == self.root;
        let below = target
            .as_str()
            .starts_with(&format!("{}/", source.item.as_str()));
        if own && source.is_folder() && (*target == source.item || below) {
            return Err(TreeError::IntoItself {
                item: source.item.clone(),
            });
        }
        let dir_path = dir.path.clone();
        let place = NewPlace::new(&dir_path, target);
        let siblings = numbered(target, dir);
        let seq = new_seq(target, dir);
        match &*source.entry {
            Entry::File { file_name, copied } => {
                let stem = file_name.strip_suffix(".yml").unwrap_or(file_name);
                let names: Vec<&str> = siblings
                    .iter()
                    .filter(|s| s.class != Class::Folder)
                    .map(|s| s.item.name.as_str())
                    .collect();
                // The candidate sequence never ends, so `find` returns only once a name is free.
                #[allow(clippy::expect_used)]
                let n = (0..)
                    .find(|&n| {
                        let file = format!("{}.yml", copy_name(stem, n));
                        place.is_open(&file)
                            && !names.contains(&copy_name(&source.name, n).as_str())
                    })
                    .expect("an unbounded range has a free name");
                let name = copy_name(&source.name, n);
                let mut root = copied.content.clone();
                set_value(
                    &mut root,
                    &["info", "name"],
                    Value::from(name.as_str()),
                    INFO_ORDER,
                );
                set_value(
                    &mut root,
                    &["info", "seq"],
                    Value::Number(seq.into()),
                    INFO_ORDER,
                );
                let kept = copied.kept.as_ref().and_then(|k| k.with_info(&name, seq));
                let body = Body {
                    root: &root,
                    kept: kept.as_ref(),
                };
                let stem = copy_name(stem, n);
                self.refuse_hidden(&dir_path.join(format!("{stem}.yml")), &name)?;
                let (path, _) =
                    create_unique(place, &stem, Some("yml"), |p| create_synced(p, body, disk))
                        .map_err(|e| create_error(&name, &dir_path, e))?;
                if let Some(disk) = disk
                    && let Err(e) = sync_dir(disk, &dir_path)
                {
                    self.take_back(target, &path, Kind::File);
                    return Err(e);
                }
                source.wrote(own, kept.as_ref(), &[]);
                let made = self.insert_file(target, &path)?;
                // The original of a cut is deleted next, so its copy has to be readable.
                if source.cut && self.request(&made).is_none() && self.opaque_item(&made).is_none()
                {
                    let unread = std::io::Error::other("the copy could not be read back");
                    return Err(io_error(&path, unread));
                }
                Ok(made)
            }
            Entry::Dir {
                dir_name,
                folder_file,
                children,
            } => {
                let names: Vec<&str> = siblings
                    .iter()
                    .filter(|s| s.class == Class::Folder)
                    .map(|s| s.item.name.as_str())
                    .collect();
                // The candidate sequence never ends, so `find` returns only once a name is free.
                #[allow(clippy::expect_used)]
                let n = (0..)
                    .find(|&n| {
                        place.is_open(&copy_name(dir_name, n))
                            && !names.contains(&copy_name(&source.name, n).as_str())
                    })
                    .expect("an unbounded range has a free name");
                let name = copy_name(&source.name, n);
                let stem = copy_name(dir_name, n);
                self.refuse_hidden(&dir_path.join(&stem), &name)?;
                let copy = FolderCopy {
                    stem: &stem,
                    name: &name,
                    seq,
                    folder_file: folder_file.as_ref(),
                    children,
                };
                let (path, kept) = self.write_copy(target, &copy, disk)?;
                source.wrote(own, kept.as_ref(), children);
                self.insert_dir(target, &path)
            }
        }
    }

    /// Copy the folder at `item` with everything in it beside itself as `name` (trimmed), unsaved
    /// edits included and drafts left out. Children keep their names, `seq`s and file names,
    /// but for a file name that is read as settings, which gets a numeric suffix;
    /// the copy takes the next `seq` among its siblings, and its directory is named as
    /// [`Collection::create_folder`] names one; a numeric suffix on it goes on the display name
    /// too. Each file without unsaved edits keeps its own text as in [`Collection::paste`]. The
    /// source is left as it was. Returns the copy's path.
    ///
    /// Fails with `InvalidMove` for the root, `NotFound` unless `item` is a folder,
    /// `InvalidName` for a name `create_folder` refuses, and `Io` when a write fails (the
    /// half-written copy is removed and the tree is untouched).
    pub fn clone_folder(&mut self, item: &ItemPath, name: &str) -> Result<ItemPath, TreeError> {
        let parent = item
            .parent()
            .ok_or_else(|| TreeError::InvalidMove { item: item.clone() })?;
        let not_found = || TreeError::NotFound { item: item.clone() };
        if self.is_draft(item) {
            return Err(not_found());
        }
        let folder = self.folder(item).ok_or_else(not_found)?;
        let (
            Entry::Dir {
                folder_file,
                children,
                ..
            },
            _,
        ) = snapshot_dir(folder, false, Content::Current)
        else {
            unreachable!("a folder snapshots as a directory");
        };
        let name = js_trim(name);
        let stem = folder_stem(&parent, name)?;
        let dir = self.folder(&parent).ok_or_else(not_found)?;
        let seq = new_seq(&parent, dir);
        let dir_path = dir.path.clone();
        self.refuse_hidden(&dir_path.join(&stem), name)?;
        let copy = FolderCopy {
            stem: &stem,
            name,
            seq,
            folder_file: folder_file.as_ref(),
            children: &children,
        };
        let (path, _) = self.write_copy(&parent, &copy, None)?;
        self.insert_dir(&parent, &path)
    }

    /// Write `copy` in the folder `parent`, its directory numbered when the name is taken, and
    /// sync it when there is a `disk`. Returns the directory and the text its `folder.yml` kept.
    /// A failed write or sync removes the whole new directory.
    fn write_copy(
        &self,
        parent: &ItemPath,
        copy: &FolderCopy,
        disk: Option<&dyn Disk>,
    ) -> Result<(PathBuf, Option<Kept>), TreeError> {
        let dir = self.folder(parent).ok_or_else(|| TreeError::NotFound {
            item: parent.clone(),
        })?;
        let place = NewPlace::new(&dir.path, parent);
        let (path, n) =
            create_unique_numbered(place, copy.stem, None, |p, n| fs::create_dir(p).map(|()| n))
                .map_err(|e| create_error(copy.name, &dir.path, e))?;
        // A numbered directory numbers the copy's display name the same way.
        let name = suffixed(copy.name, None, n);
        let root = top_folder_root(copy.folder_file, &name, copy.seq);
        let kept = (copy.folder_file)
            .and_then(|f| f.kept.as_ref())
            .and_then(|k| k.with_info(&name, copy.seq));
        let body = Body {
            root: &root,
            kept: kept.as_ref(),
        };
        let written = child(parent, &path)
            .and_then(|item| write_dir((&path, &item), body, copy.children, disk));
        if let Err(e) = written {
            self.take_back(parent, &path, Kind::Folder);
            return Err(e);
        }
        Ok((path, kept))
    }

    /// Remove the file or folder a failed paste made at `path` in the folder `parent`. It stays
    /// when it is no longer in place; the caller reports the error that led here.
    fn take_back(&self, parent: &ItemPath, path: &Path, kind: Kind) {
        let Ok(item) = child(parent, path) else {
            return;
        };
        let spot = self.spot(&item, kind);
        let _ = match kind {
            Kind::File => spot.remove_file(),
            Kind::Folder => spot.remove_dir_all(),
        };
    }

    /// Load the file just written at `path` into the folder `parent`, as opening would: one that
    /// does not load is there all the same, as a load error.
    pub(super) fn insert_file(
        &mut self,
        parent: &ItemPath,
        path: &Path,
    ) -> Result<ItemPath, TreeError> {
        let item = child(parent, path)?;
        let folder = self.folder_mut(parent).ok_or_else(|| TreeError::NotFound {
            item: parent.clone(),
        })?;
        let error = match LoadedItem::load(path) {
            LoadedItem::Request(request) => {
                folder.requests.push(request);
                None
            }
            LoadedItem::Opaque(opaque, error) => {
                folder.opaque.push(opaque);
                Some(error)
            }
            LoadedItem::Broken(error) => Some(error),
        };
        sort_lists(folder);
        self.add_load_errors(error);
        Ok(item)
    }

    /// Load the directory just written at `path` into the folder `parent`.
    // The caller found `parent` before writing, and a directory name is a single path segment.
    #[allow(clippy::expect_used)]
    fn insert_dir(&mut self, parent: &ItemPath, path: &Path) -> Result<ItemPath, TreeError> {
        let mut errors = Vec::new();
        let folder = walk(path, &self.ignore, &mut errors)
            .map_err(|e| io_error(path, std::io::Error::other(e.to_string())))?;
        let dir_name = folder.dir_name.clone();
        self.add_load_errors(errors);
        let parent_folder = self
            .folder_mut(parent)
            .expect("the parent folder was found before the write");
        parent_folder.folders.push(folder);
        sort_lists(parent_folder);
        Ok(parent
            .join(&dir_name)
            .expect("a directory name is a valid segment"))
    }
}

/// Write `folder.yml` and every child into the existing directory `dir`, which is `item` in the
/// collection. With a `disk`, all of it is synced, and so is the name of `dir` in its parent.
fn write_dir(
    (dir, item): (&Path, &ItemPath),
    folder_file: Body,
    children: &[Entry],
    disk: Option<&dyn Disk>,
) -> Result<(), TreeError> {
    let mut dirs = vec![dir.to_path_buf()];
    let mut files = vec![(dir.join(FOLDER_FILE), folder_file)];
    create_dirs((dir, item), children, &mut dirs, &mut files)?;
    let Some(disk) = disk else {
        return files
            .iter()
            .try_for_each(|(path, body)| write_file(path, *body, None));
    };
    write_synced(&files, disk)?;
    dirs.iter()
        .map(PathBuf::as_path)
        .chain(dir.parent())
        .try_for_each(|dir| sync_dir(disk, dir))
}

/// The file names `children` get in the new folder `item`: their own, but a numbered one where
/// theirs would be read as settings there.
fn child_names<'a>(item: &ItemPath, children: &'a [Entry]) -> Vec<Cow<'a, str>> {
    let mut taken: HashSet<String> = children.iter().map(|c| c.name().to_lowercase()).collect();
    let mut named = |child: &'a Entry| {
        let name = child.name();
        if !is_reserved(item, name) {
            return Cow::Borrowed(name);
        }
        Cow::Owned(match (child, name.strip_suffix(".yml")) {
            (Entry::File { .. }, Some(stem)) => numbered_apart(stem, Some("yml"), &mut taken),
            _ => numbered_apart(name, None, &mut taken),
        })
    };
    children.iter().map(&mut named).collect()
}

/// Create the directories of `children` in `dir`, which is `item` in the collection, adding each
/// to `dirs` and every file still to be written to `files`.
fn create_dirs<'a>(
    (dir, item): (&Path, &ItemPath),
    children: &'a [Entry],
    dirs: &mut Vec<PathBuf>,
    files: &mut Vec<(PathBuf, Body<'a>)>,
) -> Result<(), TreeError> {
    for (entry, name) in children.iter().zip(child_names(item, children)) {
        let path = dir.join(&*name);
        match entry {
            Entry::File { copied, .. } => files.push((path, copied.into())),
            Entry::Dir {
                folder_file,
                children,
                ..
            } => {
                fs::create_dir(&path).map_err(|e| io_error(&path, e))?;
                dirs.push(path.clone());
                if let Some(copied) = folder_file {
                    files.push((path.join(FOLDER_FILE), copied.into()));
                }
                create_dirs((&path, &child(item, &path)?), children, dirs, files)?;
            }
        }
    }
    Ok(())
}

/// Write and sync `files`, several at a time because each sync waits for the disk. Every writer
/// has stopped when this returns, so a caller can remove what a failure left.
fn write_synced(files: &[(PathBuf, Body)], disk: &dyn Disk) -> Result<(), TreeError> {
    let Some((first, _)) = files.first() else {
        return Ok(());
    };
    let next = AtomicUsize::new(0);
    let write = || {
        while let Some((path, body)) = files.get(next.fetch_add(1, Ordering::Relaxed)) {
            if let Err(e) = write_file(path, *body, Some(disk)) {
                // Leaves the other writers nothing more to take.
                next.store(files.len(), Ordering::Relaxed);
                return Err(e);
            }
        }
        Ok(())
    };
    std::thread::scope(|scope| {
        let mut writers = Vec::new();
        for _ in 0..files.len().min(WRITERS) {
            match std::thread::Builder::new().spawn_scoped(scope, write) {
                Ok(writer) => writers.push(writer),
                // The writers that did start take all the files between them.
                Err(e) if writers.is_empty() => return Err(io_error(first, e)),
                Err(_) => break,
            }
        }
        // A writer that panicked may have left its file unwritten, so the copy does not count.
        let died = |_| Err(io_error(first, std::io::Error::other("a writer stopped")));
        // Every writer is joined, since the scope itself panics for one that is not.
        writers
            .into_iter()
            .map(|writer| writer.join().unwrap_or_else(died))
            .fold(Ok(()), Result::and)
    })
}

/// Write `body` to the new file `path`, synced when there is a `disk`.
fn write_file(path: &Path, body: Body, disk: Option<&dyn Disk>) -> Result<(), TreeError> {
    create_synced(path, body, disk).map_err(|e| io_error(path, e))
}

/// Write `body` to `path`, which must not exist. With a `disk` the original goes next, so the
/// file is synced before it is closed. A failure leaves no file behind.
pub(super) fn create_synced(
    path: &Path,
    body: Body,
    disk: Option<&dyn Disk>,
) -> std::io::Result<()> {
    let finish = |file: &fs::File| disk.map_or(Ok(()), |disk| synced(disk.sync_file(file)));
    match body.kept {
        Some(kept) => create_text(path, kept.text(), finish),
        None => Document::create_then(path, body.root.clone(), finish).map(drop),
    }
}

fn sync_dir(disk: &dyn Disk, dir: &Path) -> Result<(), TreeError> {
    synced(disk.sync_dir(dir)).map_err(|e| io_error(dir, e))
}

#[cfg(test)]
mod tests;
