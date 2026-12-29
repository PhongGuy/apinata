//! The person's own files that git does not track here, which a pull must never replace.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::branch::{self, Untracked};
use super::dotenv::printed;
use super::settle::{self, shown};
use super::sync::{failed, from_git, from_switch};
use super::twins::{self, Entry};
use super::{GitOptions, SwitchError, SyncError, run};

/// `InTheWay` when moving the files from `local` to `target` would replace a file of the person's
/// that git does not track here; `Dirty` when git also shows changes. Changes nothing.
pub(super) fn refuse_own(
    root: &Path,
    local: &str,
    target: &str,
    opts: &GitOptions,
) -> Result<(), SyncError> {
    let top = settle::top_folder(root, opts).map_err(from_git)?;
    let moved = moved(&top, local, target, opts)?;
    let mut hits = BTreeMap::new();
    for new in &moved.new {
        if let Some((rel, file)) = in_place(&top, new)? {
            hits.insert(rel, new.file.as_ref().filter(|_| file));
        }
    }
    // Nearly every pull ends here, so the index is read only when something is there.
    if hits.is_empty() {
        return Ok(());
    }
    let index = Index::read(&top, &moved.deleted, opts)?;
    let mut own = BTreeSet::new();
    let mut files = Vec::new();
    for (rel, file) in hits {
        match (own_at(&top, &rel, &index)?, file) {
            (Some(_), Some(file)) => files.push(file),
            (name, _) => own.extend(name),
        }
    }
    own.extend(differing(&top, files, opts)?);
    if own.is_empty() {
        return Ok(());
    }
    // A change that git shows too is the caller's to commit first.
    branch::ready(root, opts, Untracked::Refuse).map_err(from_switch)?;
    Err(SyncError::InTheWay {
        paths: own.into_iter().collect(),
    })
}

/// `WouldOverwrite` when a switch from HEAD to `target` would write at a submodule's path where the
/// disk has a file or link, or has one in the place of a folder above it. Git replaces that without
/// a look, whatever flag it gets, and shows no change there when submodules are hidden. The same for
/// a file in the submodule's folder that nothing tracks, when the switch puts a file or link in its
/// place. Changes nothing.
pub(super) fn refuse_over_submodule(
    root: &Path,
    target: &str,
    opts: &GitOptions,
) -> Result<(), SwitchError> {
    let paths = in_place_of_submodules(root, target, opts).map_err(|e| match e {
        SyncError::Io(e) => SwitchError::Io(e),
        SyncError::Busy { lock } => SwitchError::Busy { lock },
        SyncError::Failed { stderr } => SwitchError::Failed { stderr },
        other => SwitchError::Failed {
            stderr: other.to_string(),
        },
    })?;
    match paths.is_empty() {
        true => Ok(()),
        false => Err(SwitchError::WouldOverwrite { paths }),
    }
}

fn in_place_of_submodules(
    root: &Path,
    target: &str,
    opts: &GitOptions,
) -> Result<Vec<String>, SyncError> {
    let top = settle::top_folder(root, opts).map_err(from_git)?;
    // A branch without a commit has no submodule.
    let Some(head) = settle::full_id(&top, "HEAD", opts).map_err(from_git)? else {
        return Ok(Vec::new());
    };
    let changes = changes(&top, &head, target, opts)?;
    let written = |sub: &Change| {
        changes.iter().any(|change| {
            let below = change.path.strip_prefix(&sub.path[..]);
            change.letter != b'D' && below.is_some_and(|rest| matches!(rest, [] | [b'/', ..]))
        })
    };
    let mut paths = Vec::new();
    for sub in changes.iter().filter(|change| change.over_submodule) {
        if !written(sub) {
            continue;
        }
        let new = New {
            rel: rel_path(&sub.path)?,
            submodule: sub.letter != b'T',
            file: None,
        };
        let Some((rel, _)) = in_place(&top, &new)? else {
            continue;
        };
        let meta = top.join(&rel).symlink_metadata();
        if meta.map_err(|e| no_look(&rel, &e))?.is_dir() {
            let mut index = Index::read(&top, &[], opts)?;
            // As git has it for every other file that a switch would replace.
            index.system_files_count = true;
            paths.extend(own_at(&top, &rel, &index)?);
        } else {
            paths.push(shown(&rel));
        }
    }
    // One link can stand above several submodules.
    paths.dedup();
    Ok(paths)
}

/// `paths` as git names them, with each folder replaced by the first untracked file in it, one
/// that the system writes only when there is no other. A folder that can't be read stays as it is.
pub(super) fn named(root: &Path, mut paths: Vec<String>, opts: &GitOptions) -> Vec<String> {
    let Ok(top) = settle::top_folder(root, opts) else {
        return paths;
    };
    let is_folder = |path: &String| {
        let meta = top.join(path).symlink_metadata();
        meta.is_ok_and(|meta| meta.is_dir())
    };
    if !paths.iter().any(is_folder) {
        return paths;
    }
    let Ok(mut index) = Index::read(&top, &[], opts) else {
        return paths;
    };
    for system_files_count in [false, true] {
        index.system_files_count = system_files_count;
        for path in paths.iter_mut().filter(|path| is_folder(path)) {
            if let Ok(Some(own)) = first_own(&top, Path::new(path), &index) {
                *path = own;
            }
        }
    }
    paths
}

/// The first five of `paths`, then "and N more".
pub(crate) fn path_list(paths: &[String]) -> String {
    const SHOWN: usize = 5;
    let mut list = paths[..paths.len().min(SHOWN)].join(", ");
    if paths.len() > SHOWN {
        list.push_str(&format!(" and {} more", paths.len() - SHOWN));
    }
    list
}

/// The mode of a submodule.
const SUBMODULE: &[u8] = b"160000";

/// A regular file of the target: its path as git has it, and the id of its content.
struct Blob {
    name: Vec<u8>,
    id: String,
}

/// Where a move may write something git does not have there yet, or changes a submodule: git
/// replaces what is at one without a look.
struct New {
    rel: PathBuf,
    /// What is written: a submodule leaves a folder in its place alone.
    submodule: bool,
    /// Set when a regular file is written, but not where git has a submodule: whatever file is
    /// there is the person's.
    file: Option<Blob>,
}

struct Moved {
    new: Vec<New>,
    /// The paths that only the first of the two commits has.
    deleted: Vec<PathBuf>,
}

/// A path that differs between two commits.
struct Change {
    path: Vec<u8>,
    /// Git's letter for it: added, deleted, modified, or of another type.
    letter: u8,
    over_submodule: bool,
    mode: Vec<u8>,
    id: String,
}

fn changes(
    top: &Path,
    local: &str,
    target: &str,
    opts: &GitOptions,
) -> Result<Vec<Change>, SyncError> {
    let args = [
        "diff-tree",
        "-r",
        "-z",
        "--raw",
        "--no-renames",
        "--no-abbrev",
        "--ignore-submodules=none",
        local,
        target,
        // Or git asks whether `HEAD` means a file of that name.
        "--",
    ];
    let raw = printed(&args, top, opts).map_err(from_git)?;
    let mut fields = fields(&raw);
    let mut changes = Vec::new();
    while let Some(meta) = fields.next() {
        // `:<old mode> <new mode> <old id> <new id> <letter>`, then the path.
        let parts: Vec<_> = meta.split(|&b| b == b' ').collect();
        let ([old, mode, _, id, letter], Some(path)) = (&parts[..], fields.next()) else {
            let text = "git listed the changed files in an unknown way";
            return Err(failed(text.to_owned()));
        };
        changes.push(Change {
            path: path.to_vec(),
            letter: letter.first().copied().unwrap_or_default(),
            over_submodule: old.strip_prefix(b":").unwrap_or(old) == SUBMODULE,
            mode: mode.to_vec(),
            id: String::from_utf8_lossy(id).into_owned(),
        });
    }
    Ok(changes)
}

fn moved(top: &Path, local: &str, target: &str, opts: &GitOptions) -> Result<Moved, SyncError> {
    let (mut new, mut deleted) = (Vec::new(), Vec::new());
    for change in changes(top, local, target, opts)? {
        let over_submodule = change.over_submodule;
        let is_file = matches!(&change.mode[..], b"100644" | b"100755") && !over_submodule;
        match change.letter {
            b'T' | b'M' if !over_submodule => {}
            b'A' | b'T' | b'M' => new.push(New {
                rel: rel_path(&change.path)?,
                submodule: change.mode == SUBMODULE,
                file: is_file.then_some(Blob {
                    name: change.path,
                    id: change.id,
                }),
            }),
            // A name this system cannot have is at no path here.
            b'D' => deleted.extend(settle::rel_path(&change.path)),
            _ => {}
        }
    }
    Ok(Moved { new, deleted })
}

/// What has to go before `new` can be written: what is there, or the highest file or link in the
/// place of a folder above it, and whether that is a regular file at the very path of `new`. No
/// link is followed.
fn in_place(top: &Path, new: &New) -> Result<Option<(PathBuf, bool)>, SyncError> {
    let rel = new.rel.as_path();
    let mut above: Vec<&Path> = twins::above(rel).collect();
    above.reverse();
    for part in above.into_iter().chain([rel]) {
        match top.join(part).symlink_metadata() {
            Ok(meta) if meta.is_dir() && (part != rel || new.submodule) => {}
            Ok(meta) => return Ok(Some((part.to_owned(), part == rel && meta.is_file()))),
            Err(e) if twins::not_there(&e) => return Ok(None),
            Err(e) => return Err(no_look(part, &e)),
        }
    }
    Ok(None)
}

/// Whether the system writes this file by itself, over and over, and nobody would miss it.
fn from_system(rel: &Path) -> bool {
    rel.file_name().is_some_and(|name| {
        [".DS_Store", "Thumbs.db", "desktop.ini"]
            .iter()
            .any(|own| name.eq_ignore_ascii_case(own))
    })
}

/// The names of the `files` whose content on disk is not the one git has for them, neither as it
/// is nor as `git add` would store it. One that git cannot read counts too.
fn differing(
    top: &Path,
    mut files: Vec<&Blob>,
    opts: &GitOptions,
) -> Result<Vec<String>, SyncError> {
    let as_it_is = ["hash-object", "--no-filters", "--stdin-paths"];
    let as_added = ["hash-object", "--stdin-paths"];
    for args in [&as_it_is[..], &as_added] {
        if files.is_empty() {
            break;
        }
        let names = files.iter().flat_map(|file| quoted(&file.name)).collect();
        // Git stops at the first file it cannot read, with the ids so far already printed.
        let out = run::git_input(args, names, top, opts).map_err(from_git)?;
        let ids = String::from_utf8_lossy(&out.stdout);
        let mut ids = ids.lines();
        files.retain(|file| ids.next() != Some(file.id.as_str()));
    }
    let names = files.iter().map(|file| String::from_utf8_lossy(&file.name));
    Ok(names.map(Cow::into_owned).collect())
}

/// `name` as a quoted line that git reads back exactly, whatever is in it.
fn quoted(name: &[u8]) -> Vec<u8> {
    let bytes: String = name.iter().map(|byte| format!("\\{byte:03o}")).collect();
    format!("\"{bytes}\"\n").into_bytes()
}

/// [`first_own`], asked of the submodule when `rel` is inside one.
fn own_at(top: &Path, rel: &Path, index: &Index<'_>) -> Result<Option<String>, SyncError> {
    let mut above: Vec<&Path> = twins::above(rel).collect();
    above.reverse();
    for folder in above {
        if index.tracked(top, folder)?.is_some() {
            let rest = rel.strip_prefix(folder).unwrap_or(rel);
            return own_in_submodule(top, folder, rest, index);
        }
    }
    first_own(top, rel, index)
}

/// [`own_at`] for `rest` in the submodule `folder`, everything in it when `rest` is empty. A
/// submodule that keeps its repository in the folder is the answer itself.
fn own_in_submodule(
    top: &Path,
    folder: &Path,
    rest: &Path,
    outer: &Index<'_>,
) -> Result<Option<String>, SyncError> {
    let (at, opts) = (top.join(folder), outer.opts);
    let mut index = match at.join(".git").symlink_metadata() {
        Ok(meta) if meta.is_file() => Index::of_submodule(&at, opts)?,
        Ok(_) => return Ok(Some(shown(folder))),
        // Git started there would answer for the repository above, and nothing there is tracked.
        Err(e) if twins::not_there(&e) => Index::new(&[], opts),
        Err(e) => return Err(no_look(folder, &e)),
    };
    index.system_files_count = outer.system_files_count;
    let own = match rest.as_os_str().is_empty() {
        true => first_inside(&at, rest, &index)?,
        false => own_at(&at, rest, &index)?,
    };
    Ok(own.map(|name| format!("{}/{name}", shown(folder))))
}

/// The first file at or below `rel` that the index does not have; a repository of its own there is
/// named by its folder. `None` when nothing would be lost. No link is followed.
fn first_own(top: &Path, rel: &Path, index: &Index<'_>) -> Result<Option<String>, SyncError> {
    let at = top.join(rel);
    match at.symlink_metadata() {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) if from_system(rel) && !index.system_files_count => return Ok(None),
        // Git does not track what is there instead of a submodule's folder.
        Ok(_) => {
            let tracked = index.tracked(top, rel)? == Some(Kind::File);
            return Ok((!tracked).then(|| shown(rel)));
        }
        Err(e) if twins::not_there(&e) => return Ok(None),
        Err(e) => return Err(no_look(rel, &e)),
    }
    if index.tracked(top, rel)?.is_some() {
        return own_in_submodule(top, rel, Path::new(""), index);
    }
    if entry(top, &rel.join(".git"))?.is_some() {
        return Ok(Some(shown(rel)));
    }
    first_inside(top, rel, index)
}

/// [`first_own`] for everything in the folder `rel`, in the order of the names.
fn first_inside(top: &Path, rel: &Path, index: &Index<'_>) -> Result<Option<String>, SyncError> {
    let list = || -> io::Result<Vec<OsString>> {
        let names = fs::read_dir(top.join(rel))?.map(|entry| Ok(entry?.file_name()));
        names.collect()
    };
    let mut names = list().map_err(|e| no_look(rel, &e))?;
    names.sort();
    for name in names {
        // At the top of a submodule this file only says where its repository is.
        if rel.as_os_str().is_empty() && name == ".git" {
            continue;
        }
        if let Some(own) = first_own(top, &rel.join(name), index)? {
            return Ok(Some(own));
        }
    }
    Ok(None)
}

/// What git has at a path; a link counts as a file.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    File,
    Submodule,
}

/// What git tracks in the files at one top folder.
struct Index<'a> {
    opts: &'a GitOptions,
    /// Whether a file that the system writes by itself is the person's too.
    system_files_count: bool,
    paths: HashMap<PathBuf, Kind>,
    /// The paths by [`twins::key`], for a disk that ignores case.
    by_key: HashMap<String, Vec<PathBuf>>,
    /// Where the disk keeps the files that the move deletes.
    gone: HashSet<Entry>,
}

impl<'a> Index<'a> {
    fn new(names: &[(Kind, &[u8])], opts: &'a GitOptions) -> Index<'a> {
        let (mut paths, mut by_key) = (HashMap::new(), HashMap::<_, Vec<_>>::new());
        for (kind, name) in names {
            let Ok(rel) = settle::rel_path(name) else {
                continue;
            };
            // A file with conflicts is listed once for each side.
            if paths.insert(rel.clone(), *kind).is_none() {
                by_key.entry(twins::key(name)).or_default().push(rel);
            }
        }
        Index {
            opts,
            system_files_count: false,
            paths,
            by_key,
            gone: HashSet::new(),
        }
    }

    fn read(top: &Path, deleted: &[PathBuf], opts: &'a GitOptions) -> Result<Index<'a>, SyncError> {
        let raw = printed(&["ls-files", "-s", "-z"], top, opts).map_err(from_git)?;
        let names: Vec<_> = fields(&raw).filter_map(staged).collect();
        let mut index = Index::new(&names, opts);
        for rel in deleted {
            if index.paths.get(rel) != Some(&Kind::Submodule) {
                index.gone.extend(entry(top, rel)?);
            }
        }
        Ok(index)
    }

    /// The files of the submodule at `top` that are as its index has them. A mark that tells git
    /// not to look at a file hides an edit from `status`, so such a file is left out too.
    fn of_submodule(top: &Path, opts: &'a GitOptions) -> Result<Index<'a>, SyncError> {
        let marked = printed(&["ls-files", "-v", "-s", "-z"], top, opts).map_err(from_git)?;
        let args = [
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=no",
            "--no-renames",
            "--ignore-submodules=all",
        ];
        let status = printed(&args, top, opts).map_err(from_git)?;
        // Two letters and a space, then the path.
        let edited: HashSet<_> = fields(&status).filter_map(|line| line.get(3..)).collect();
        let names = fields(&marked).filter_map(|line| staged(line.strip_prefix(b"H ")?));
        let names: Vec<_> = names.filter(|(_, name)| !edited.contains(name)).collect();
        Ok(Index::new(&names, opts))
    }

    /// What git has for the entry of the disk at `rel`, under this name or, on a disk that takes
    /// both for one, under another.
    fn tracked(&self, top: &Path, rel: &Path) -> Result<Option<Kind>, SyncError> {
        if let Some(kind) = self.paths.get(rel) {
            return Ok(Some(*kind));
        }
        let Some(there) = entry(top, rel)? else {
            return Ok(None);
        };
        if self.gone.contains(&there) {
            return Ok(Some(Kind::File));
        }
        let key = twins::key(shown(rel).as_bytes());
        for other in self.by_key.get(&key).into_iter().flatten() {
            if entry(top, other)?.as_ref() == Some(&there) {
                return Ok(self.paths.get(other).copied());
            }
        }
        Ok(None)
    }
}

/// The kind and the path in a line of `ls-files -s`: `<mode> <id> <stage>`, a tab, the path.
fn staged(line: &[u8]) -> Option<(Kind, &[u8])> {
    let tab = line.iter().position(|&b| b == b'\t')?;
    let kind = match line.starts_with(SUBMODULE) {
        true => Kind::Submodule,
        false => Kind::File,
    };
    Some((kind, &line[tab + 1..]))
}

/// The parts of what git prints under `-z`.
fn fields(raw: &[u8]) -> impl Iterator<Item = &[u8]> {
    raw.split(|&b| b == 0).filter(|field| !field.is_empty())
}

fn entry(top: &Path, rel: &Path) -> Result<Option<Entry>, SyncError> {
    twins::entry(&top.join(rel)).map_err(|e| no_look(rel, &e))
}

fn rel_path(path: &[u8]) -> Result<PathBuf, SyncError> {
    settle::rel_path(path).map_err(|_| {
        let name = String::from_utf8_lossy(path);
        failed(format!("{name} is no file name on this computer"))
    })
}

fn no_look(rel: &Path, why: &io::Error) -> SyncError {
    failed(format!("{} cannot be looked up: {why}", shown(rel)))
}
