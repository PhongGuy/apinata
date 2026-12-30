//! Tells an entry on disk from another one that has its name, or that a link leads to, and
//! removes or renames an entry only while it is the one that was loaded.

use crate::collection::settings_name::{has_kind, settings_part};
use crate::collection::{
    ENVIRONMENTS_DIR, FOLDER_FILE, Ignore, ROOT_FILE, WORKSPACE_FILE, is_environment_file,
};
use crate::document::read_regular_text;
use crate::error::{DiskAction, TreeError};
use crate::item_path::ItemPath;
use crate::workspace_file::is_workspace_text;
use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, ErrorKind};
use std::iter;
use std::path::{Path, PathBuf};

#[cfg(test)]
pub(crate) mod tests;

/// What an entry was when it was loaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    File,
    Folder,
}

impl Kind {
    pub(crate) fn of(is_folder: bool) -> Kind {
        if is_folder { Kind::Folder } else { Kind::File }
    }
}

/// An entry as it was loaded, removed and renamed only through its own calls. Each asks the disk
/// again right before, since another program may have put something else there.
#[derive(Debug)]
pub(crate) enum Spot<'a> {
    /// The file or folder of an item in the collection at `root`.
    Item {
        root: &'a Path,
        item: &'a ItemPath,
        kind: Kind,
        /// What the collection ignores, to refuse an item that is settings by now; `None` for
        /// settings that are removed on purpose.
        ignore: Option<&'a Ignore>,
    },
    /// The file of an environment, and the folder it was read from with every link resolved;
    /// `None` when that could not be told.
    Environment {
        path: &'a Path,
        parent: Option<&'a Path>,
    },
}

/// Why an entry was left alone, or what the call on it failed with.
#[derive(Debug)]
pub(crate) enum Refusal {
    /// It, or a folder above it, is no longer what was loaded.
    Changed,
    /// The folder it was to go to, or one above that, is no longer a real folder.
    TargetChanged { folder: ItemPath },
    /// Windows reads its path as another one.
    UnsafeName,
    /// A file system call failed at `path`.
    Io { path: PathBuf, source: io::Error },
}

impl Refusal {
    /// The error for `item`, to which `action` did not happen.
    pub(crate) fn for_item(self, item: &ItemPath, action: DiskAction) -> TreeError {
        let item = item.clone();
        match self {
            Refusal::Changed => TreeError::ChangedOnDisk { item, action },
            Refusal::TargetChanged { folder } => TreeError::TargetChangedOnDisk { folder },
            Refusal::UnsafeName => TreeError::UnsafeName { item, action },
            Refusal::Io { path, source } => TreeError::Io { path, source },
        }
    }
}

impl Spot<'_> {
    /// Refuses what would reach another entry: a way through a linked folder, a name that its
    /// folder lists in another spelling, or on Windows a name it reads as another. Refuses what is
    /// settings by now, too. A linked file passes, since only the link is acted on, and so does
    /// what is missing, which the caller judges.
    pub(crate) fn check(&self) -> Result<(), Refusal> {
        let (root, item, kind, ignore) = match *self {
            Spot::Item {
                root,
                item,
                kind,
                ignore,
            } => (root, item, kind, ignore),
            Spot::Environment { path, parent } => return check_environment(path, parent),
        };
        check_kinds(root, item, kind)?;
        // Always a fresh listing, since an old answer could let the wrong entry go.
        if Listings::default().alias(root, item)?.is_some() {
            return Err(Refusal::Changed);
        }
        match ignore.map_or(Ok(None), |ignore| settings_part(ignore, item)) {
            Ok(None) => Ok(()),
            Ok(Some(_)) => Err(Refusal::Changed),
            Err(source) => Err(Refusal::Io {
                path: item.to_path(root),
                source,
            }),
        }
    }

    /// Removes the file, or the link that stands for it.
    pub(crate) fn remove_file(&self) -> Result<(), Refusal> {
        self.checked(|path| fs::remove_file(path))
    }

    /// Removes the folder, which must be empty.
    pub(crate) fn remove_dir(&self) -> Result<(), Refusal> {
        self.checked(|path| fs::remove_dir(path))
    }

    /// Removes the folder with everything in it, never following a link there.
    pub(crate) fn remove_dir_all(&self) -> Result<(), Refusal> {
        self.checked(|path| fs::remove_dir_all(path))
    }

    /// Renames the entry to `to`, once the folders on the way there are checked too. The caller
    /// asks [`is_free`] first, since a rename replaces a file that has the name.
    pub(crate) fn rename(&self, to: &Spot<'_>) -> Result<(), Refusal> {
        #[cfg(test)]
        hook::run(self.path())?;
        self.check()?;
        // An environment stays in its folder, which was just checked.
        if let Spot::Item { root, item, .. } = *to {
            if cfg!(windows) && windows_reads_another_name(item.segments()) {
                return Err(Refusal::UnsafeName);
            }
            check_target(root, &item.parent().unwrap_or_else(ItemPath::root))?;
        }
        let path = self.path();
        fs::rename(&path, to.path()).map_err(|source| Refusal::Io { path, source })
    }

    fn path(&self) -> PathBuf {
        match *self {
            Spot::Item { root, item, .. } => item.to_path(root),
            Spot::Environment { path, .. } => path.to_path_buf(),
        }
    }

    /// Runs `call` on the entry's path right after the check.
    fn checked(&self, call: impl FnOnce(&Path) -> io::Result<()>) -> Result<(), Refusal> {
        let path = self.path();
        #[cfg(test)]
        hook::run(path.clone())?;
        self.check()?;
        call(&path).map_err(|source| Refusal::Io { path, source })
    }
}

/// Refuses unless `item` is still a `kind` and each folder above it a real one. A missing entry
/// passes, and so does another spelling of a name.
fn check_kinds(root: &Path, item: &ItemPath, kind: Kind) -> Result<(), Refusal> {
    if cfg!(windows) && windows_reads_another_name(item.segments()) {
        return Err(Refusal::UnsafeName);
    }
    let mut at = Some(item.clone());
    while let Some(path) = at.filter(|p| !p.is_root()) {
        let full = path.to_path(root);
        let in_place = match fs::symlink_metadata(&full) {
            // A link whose target is gone or out of reach was a loaded file too.
            Ok(meta) if kind == Kind::File && path == *item => {
                meta.is_file()
                    || (meta.is_symlink() && !fs::metadata(&full).is_ok_and(|m| m.is_dir()))
            }
            Ok(meta) => meta.is_dir(),
            // A folder above a missing entry may still be a link, so the walk goes on.
            Err(e) if e.kind() == ErrorKind::NotFound => true,
            Err(e) if e.kind() == ErrorKind::NotADirectory => false,
            Err(source) => return Err(Refusal::Io { path: full, source }),
        };
        if !in_place {
            return Err(Refusal::Changed);
        }
        at = path.parent();
    }
    Ok(())
}

/// The folder may be a link the user set up, so it has to lead where it led, not be a real one.
/// Where that can't be told, only a real folder passes. The file must be listed there by its exact
/// name; a missing one passes.
fn check_environment(path: &Path, parent: Option<&Path>) -> Result<(), Refusal> {
    let dir = path.parent().unwrap_or(path);
    let led_there =
        dir.is_dir() && parent.is_some_and(|was| fs::canonicalize(dir).is_ok_and(|now| now == was));
    if !led_there {
        match fs::symlink_metadata(dir) {
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Ok(meta) if parent.is_none() && meta.is_dir() => {}
            _ => return Err(Refusal::Changed),
        }
    }
    // A linked environment file is never loaded, so one here was swapped in.
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => {}
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Ok(_) => return Err(Refusal::Changed),
        Err(source) => {
            return Err(Refusal::Io {
                path: path.to_path_buf(),
                source,
            });
        }
    }
    // Where names ignore case, the disk finds the file under its old spelling too.
    let names = names_in(dir).map_err(|source| Refusal::Io {
        path: dir.to_path_buf(),
        source,
    })?;
    match path.file_name().is_some_and(|name| names.contains(name)) {
        true => Ok(()),
        false => Err(Refusal::Changed),
    }
}

/// Refuses unless each folder from the root down to `dir`, itself included, is a real one. A
/// missing one passes, as in [`Spot::check`], and so does one under another spelling, since what
/// goes into it lands in the same folder.
pub(crate) fn check_folders(root: &Path, dir: &ItemPath) -> Result<(), Refusal> {
    check_kinds(root, dir, Kind::Folder)
}

/// [`check_folders`] for the folder an entry is to go to, which a refusal then names.
pub(crate) fn check_target(root: &Path, dir: &ItemPath) -> Result<(), Refusal> {
    check_folders(root, dir).map_err(|refusal| match refusal {
        Refusal::Changed => Refusal::TargetChanged {
            folder: dir.clone(),
        },
        refusal => refusal,
    })
}

/// What is at a path that is looked up name by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileAt {
    /// Nothing, or a folder above it is missing.
    Missing,
    /// A file, under that exact name.
    File,
    /// The disk finds it, or a folder above it, although the folder lists another spelling.
    Renamed,
    /// It, or a folder above it, is a link.
    Linked,
    /// It is no file, or something above it is no folder.
    NotAFile,
}

/// Looks up `rel`, separated by `/`, below `root`, always in fresh listings. It takes any name a
/// file can have, also one that [`ItemPath`] refuses.
pub(crate) fn file_at(root: &Path, rel: &str) -> Result<FileAt, Refusal> {
    let parts: Vec<&str> = rel.split('/').collect();
    if cfg!(windows) && windows_reads_another_name(parts.iter().copied()) {
        return Err(Refusal::UnsafeName);
    }
    let mut dir = root.to_path_buf();
    for (ix, name) in parts.iter().enumerate() {
        let full = dir.join(name);
        let meta = match fs::symlink_metadata(&full) {
            Ok(meta) => meta,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(FileAt::Missing),
            Err(source) => return Err(Refusal::Io { path: full, source }),
        };
        let names = names_in(&dir).map_err(|source| Refusal::Io { path: dir, source })?;
        if !names.contains(OsStr::new(name)) && !is_settings(&parts, ix, &full, &meta) {
            return Ok(FileAt::Renamed);
        }
        if meta.is_symlink() {
            return Ok(FileAt::Linked);
        }
        let last = ix + 1 == parts.len();
        if !(if last { meta.is_file() } else { meta.is_dir() }) {
            return Ok(FileAt::NotAFile);
        }
        dir = full;
    }
    Ok(FileAt::File)
}

/// Whether part `ix` of the path `parts`, which the disk finds at `full` in another spelling, is
/// what a collection reads as settings in any spelling. What can't be told is none.
fn is_settings(parts: &[&str], ix: usize, full: &Path, meta: &fs::Metadata) -> bool {
    let so_far = &parts[..=ix];
    let is_read = match so_far {
        // The root has no `folder.yml`, and what lies in `environments` is no folder of the tree.
        [FOLDER_FILE] => false,
        [dir, _, ..] if dir.eq_ignore_ascii_case(ENVIRONMENTS_DIR) => false,
        // The folder counts for its environments alone, not for other files in it.
        [ENVIRONMENTS_DIR] => matches!(parts, [_, name] if is_environment_file(name)),
        // A request may be called so too.
        [WORKSPACE_FILE] => read_regular_text(full).is_ok_and(|text| is_workspace_text(&text)),
        _ => found_by_lookup(so_far),
    };
    is_read && has_kind(parts[ix], meta)
}

/// Whether Windows reads a name as another one. It drops a dot or a space at the end, so a delete
/// of `x.` would take its neighbour `x`, and a `\` or `:` inside a name leads to another place.
fn windows_reads_another_name<'a>(mut names: impl Iterator<Item = &'a str>) -> bool {
    names.any(|s| s.ends_with(['.', ' ']) || s.contains(['\\', ':']))
}

/// How the folders on the way to an entry are found on the disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Walk {
    /// Each is a real folder.
    Real,
    /// A link or a file is in the place of one.
    Swapped,
    /// One is missing.
    Gone,
}

/// Looks at every folder from `full` down to `dir`. Outer folders are asked first, as an inner one
/// is looked up through them. `Real` when `dir` is above `full`.
pub(crate) fn walk_folders(full: &Path, dir: &Path) -> io::Result<Walk> {
    let within: Vec<&Path> = dir
        .ancestors()
        .take_while(|dir| dir.starts_with(full))
        .collect();
    for dir in within.into_iter().rev() {
        match fs::symlink_metadata(dir) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return Ok(Walk::Swapped),
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Walk::Gone),
            Err(e) => return Err(e),
        }
    }
    Ok(Walk::Real)
}

/// What keeps a trashed item from going back, as [`restore_blocker`] finds it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct RestoreBlocker {
    /// What is in the way: a folder above the item, or the item's own path when that is taken.
    pub at: ItemPath,
    /// What is wrong there.
    pub why: BlockedBy,
}

/// Why a [`RestoreBlocker`] is in the way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum BlockedBy {
    /// Something has the item's name.
    Taken,
    /// The folder is missing or not a real one.
    NotAFolder,
    /// What is in the folder can't be looked up, for lack of permission as a rule.
    Unreadable,
}

/// What keeps a trashed `item` from going back into the collection at `root`: the outermost
/// folder above it that is missing, not a real one or can't be looked into, else the item itself
/// when its name is taken. `None` says it can go back.
pub fn restore_blocker(root: &Path, item: &ItemPath) -> Option<RestoreBlocker> {
    let blocked = |at: ItemPath, why| Some(RestoreBlocker { at, why });
    // With a file in a folder's place nothing is below it, which no permission changes.
    let is_gone =
        |e: &io::Error| matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory);
    // Only the root may be a link, as a collection can be opened through one.
    match fs::metadata(root) {
        Ok(meta) if meta.is_dir() => {}
        Err(e) if !is_gone(&e) => {
            return blocked(ItemPath::root(), BlockedBy::Unreadable);
        }
        _ => return blocked(ItemPath::root(), BlockedBy::NotAFolder),
    }
    let mut parts: Vec<ItemPath> = iter::successors(Some(item.clone()), ItemPath::parent)
        .filter(|part| !part.is_root())
        .collect();
    // Outer folders first, as an inner one is looked up through them.
    parts.reverse();
    for part in parts {
        let found = fs::symlink_metadata(part.to_path(root));
        let why = match found {
            Err(e) if e.kind() != ErrorKind::NotFound => {
                // The folder a name is in is what keeps it from being looked up.
                let dir = part.parent().unwrap_or_else(ItemPath::root);
                return blocked(dir, BlockedBy::Unreadable);
            }
            Ok(_) if part == *item => BlockedBy::Taken,
            Err(_) if part == *item => return None,
            Ok(meta) if meta.is_dir() => continue,
            _ => BlockedBy::NotAFolder,
        };
        return blocked(part, why);
    }
    None
}

/// Whether `to` is free for `from`: nothing is there, or it is the same entry under a spelling
/// that a rename gives it, as in a case-only rename on Windows or a Mac. Where such a rename does
/// nothing the name is taken. A link at `to` takes it, whatever it leads to.
pub(crate) fn is_free(from: &Path, to: &Path) -> io::Result<bool> {
    if from == to {
        return Ok(true);
    }
    match fs::symlink_metadata(to) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(true),
        Err(e) => Err(e),
        // A hard link is the same file too, but then the folder lists `to` itself.
        Ok(_) => Ok(same_entry(from, to) && !is_listed(to)),
    }
}

/// Whether the folder of `path` lists that exact name; true when it can't be read, so that the
/// name counts as taken.
pub(crate) fn is_listed(path: &Path) -> bool {
    lists(path).unwrap_or(true)
}

/// Whether the folder of `path` lists its exact name; an error when it can't be read.
pub(crate) fn lists(path: &Path) -> io::Result<bool> {
    let name = path.file_name().unwrap_or(OsStr::new(""));
    let names = path.parent().map(names_in).transpose()?;
    Ok(names.is_none_or(|names| names.contains(name)))
}

/// The names the folder `dir` lists; an error when any of them can't be read.
fn names_in(dir: &Path) -> io::Result<HashSet<OsString>> {
    fs::read_dir(dir)?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect()
}

/// The names folders list, kept for one pass over the disk.
#[derive(Debug, Default)]
pub(crate) struct Listings {
    names: HashMap<PathBuf, HashSet<OsString>>,
}

impl Listings {
    /// The outermost part of `item` that the disk finds although its folder doesn't list that
    /// exact name, as `f` once the folder is called `F` where names ignore case. A folder that
    /// can't be listed is an error, since it says nothing about its names.
    pub(crate) fn alias(
        &mut self,
        root: &Path,
        item: &ItemPath,
    ) -> Result<Option<ItemPath>, Refusal> {
        let mut parts: Vec<ItemPath> = iter::successors(Some(item.clone()), ItemPath::parent)
            .filter(|part| !part.is_root())
            .collect();
        parts.reverse();
        for part in parts {
            let full = part.to_path(root);
            let (dir, name) = (full.parent().unwrap_or(root), OsStr::new(part.file_name()));
            let kept = self.names.get(dir);
            if kept.is_some_and(|names| names.contains(name)) {
                continue;
            }
            let segments: Vec<&str> = part.segments().collect();
            match fs::symlink_metadata(&full) {
                // A folder called `Folder.yml` is no settings, so for it the spelling counts.
                Ok(meta) if found_by_lookup(&segments) && has_kind(part.file_name(), &meta) => {
                    continue;
                }
                Ok(_) => {}
                // What is below a missing entry is missing too.
                Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                    return Ok(None);
                }
                Err(source) => return Err(Refusal::Io { path: full, source }),
            }
            // The entry may be newer than the kept listing, so only a fresh one can deny it.
            let names = names_in(dir).map_err(|source| Refusal::Io {
                path: dir.to_path_buf(),
                source,
            })?;
            let listed = names.contains(name);
            self.names.insert(dir.to_path_buf(), names);
            if !listed {
                return Ok(Some(part));
            }
        }
        Ok(None)
    }
}

/// Whether opening a collection asks the disk for this name instead of taking it from a listing.
/// Settings are loaded however they are spelled, so their spelling never makes them another entry.
fn found_by_lookup(segments: &[&str]) -> bool {
    // An environment called `folder` is taken from a listing, as any other.
    if matches!(segments, [ENVIRONMENTS_DIR, _]) {
        return false;
    }
    matches!(
        segments,
        [ROOT_FILE | WORKSPACE_FILE | ".env" | ENVIRONMENTS_DIR] | [.., FOLDER_FILE]
    )
}

/// What the disk says about two names.
#[cfg(any(unix, test))]
#[derive(Debug, Clone, Copy)]
struct Names {
    one_entry: bool,
    is_folder: bool,
    links: u64,
    differ_in_case: bool,
}

#[cfg(any(unix, test))]
impl Names {
    /// Whether renaming one to the other changes how the entry is spelled. `respells` says that
    /// the system does so at all; even then it leaves two hard links of one file as they are.
    fn can_swap(self, respells: bool) -> bool {
        let one_link = self.is_folder || self.links == 1;
        respells && self.one_entry && (one_link || self.differ_in_case)
    }
}

/// Whether both paths are spellings of one file or folder that a rename can swap, asked of the
/// entries themselves and never of what a link leads to; false when that can't be told. Always
/// false on Linux, where a rename between two names of one entry succeeds and does nothing.
#[cfg(unix)]
fn same_entry(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    let (Ok(x), Ok(y)) = (fs::symlink_metadata(a), fs::symlink_metadata(b)) else {
        return false;
    };
    let names = Names {
        one_entry: (x.dev(), x.ino()) == (y.dev(), y.ino()),
        is_folder: x.is_dir(),
        links: x.nlink(),
        differ_in_case: differ_in_case(a, b),
    };
    names.can_swap(!cfg!(target_os = "linux"))
}

/// Whether both paths are one name in one folder but for its case, the only two spellings of an
/// entry that Windows has.
fn differ_in_case(a: &Path, b: &Path) -> bool {
    let lower = |path: &Path| Some(path.file_name()?.to_str()?.to_lowercase());
    a.parent() == b.parent() && lower(a).is_some_and(|a| lower(b) == Some(a))
}

/// Whether both paths reach one file or folder, asked of the entries themselves and never of
/// what a link leads to; false when that can't be told.
#[cfg(windows)]
fn same_entry(a: &Path, b: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt as _;
    // A drive may give no numbers, or one number twice, so they never decide alone.
    if !differ_in_case(a, b) {
        return false;
    }
    /// Opens a folder too.
    const BACKUP_SEMANTICS: u32 = 0x0200_0000;
    /// Opens a link or a junction itself.
    const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    // Asking for no access opens a file that another program holds as well.
    let handle = |path| {
        let file = fs::OpenOptions::new()
            .access_mode(0)
            .custom_flags(BACKUP_SEMANTICS | OPEN_REPARSE_POINT)
            .open(path)?;
        same_file::Handle::from_file(file)
    };
    // Both stay open while they are compared, since a number is only then sure to be unique.
    matches!((handle(a), handle(b)), (Ok(a), Ok(b)) if a == b)
}

/// Lets a test act in the moment before an entry is checked and then removed or renamed.
#[cfg(test)]
pub(crate) mod hook {
    use super::{Path, PathBuf, Refusal, io};
    use std::cell::RefCell;

    type Hook = Box<dyn FnMut(&Path) -> io::Result<()>>;

    thread_local! {
        static HOOK: RefCell<Option<Hook>> = const { RefCell::new(None) };
    }

    /// Takes the hook out when dropped.
    pub(crate) struct Set(());

    impl Drop for Set {
        fn drop(&mut self) {
            HOOK.with_borrow_mut(Option::take);
        }
    }

    /// Runs `hook` on this thread before each removal or rename is checked, with the entry's path.
    /// An error fails the call.
    #[must_use]
    pub(crate) fn set(hook: impl FnMut(&Path) -> io::Result<()> + 'static) -> Set {
        HOOK.set(Some(Box::new(hook)));
        Set(())
    }

    pub(super) fn run(path: PathBuf) -> Result<(), Refusal> {
        let ran = HOOK.with_borrow_mut(|hook| hook.as_mut().map_or(Ok(()), |hook| hook(&path)));
        ran.map_err(|source| Refusal::Io { path, source })
    }
}
