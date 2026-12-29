//! The person's own files that git does not track here, which a pull must never replace.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::branch::{self, Untracked};
use super::dotenv::printed;
use super::settle::{self, shown};
use super::sync::{failed, from_git, from_switch};
use super::twins::{self, Entry};
use super::{GitOptions, SyncError};

/// `InTheWay` when moving the files from `local` to `target` would replace a file of the person's
/// that git does not track here; `Dirty` when git also shows changes. Changes nothing.
pub(super) fn refuse_own(
    root: &Path,
    local: &str,
    target: &str,
    opts: &GitOptions,
) -> Result<(), SyncError> {
    let top = settle::top_folder(root, opts).map_err(from_git)?;
    let Moved { added, deleted } = moved(&top, local, target, opts)?;
    let mut hits = BTreeSet::new();
    for path in &added {
        hits.extend(in_place(&top, path)?);
    }
    // Nearly every pull ends here, so the index is read only when something is there.
    if hits.is_empty() {
        return Ok(());
    }
    let index = Index::read(&top, &deleted, opts)?;
    let mut own = BTreeSet::new();
    for rel in hits {
        own.extend(first_own(&top, &rel, &index)?);
    }
    if own.is_empty() {
        return Ok(());
    }
    // A change that git shows too is the caller's to commit first.
    branch::ready(root, opts, Untracked::Refuse).map_err(from_switch)?;
    Err(SyncError::InTheWay {
        paths: own.into_iter().collect(),
    })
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

/// The paths that only one of two commits has.
struct Moved {
    added: Vec<PathBuf>,
    deleted: Vec<PathBuf>,
}

fn moved(top: &Path, local: &str, target: &str, opts: &GitOptions) -> Result<Moved, SyncError> {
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
    ];
    let raw = printed(&args, top, opts).map_err(from_git)?;
    let mut fields = raw.split(|&b| b == 0).filter(|field| !field.is_empty());
    let (mut added, mut deleted) = (Vec::new(), Vec::new());
    while let Some(meta) = fields.next() {
        // `:<old mode> <new mode> <old id> <new id> <letter>`, then the path.
        let parts: Vec<_> = meta.split(|&b| b == b' ').collect();
        let ([_, _, _, _, letter], Some(path)) = (&parts[..], fields.next()) else {
            let text = "git listed the changed files in an unknown way";
            return Err(failed(text.to_owned()));
        };
        match *letter {
            b"A" => added.push(rel_path(path)?),
            // A name this system cannot have is at no path here.
            b"D" => deleted.extend(settle::rel_path(path)),
            _ => {}
        }
    }
    Ok(Moved { added, deleted })
}

/// What has to go before a file can be written at `rel`: what is there, or the highest file or link
/// in the place of a folder above it. No link is followed.
fn in_place(top: &Path, rel: &Path) -> Result<Option<PathBuf>, SyncError> {
    let mut above: Vec<&Path> = twins::above(rel).collect();
    above.reverse();
    for part in above.into_iter().chain([rel]) {
        match top.join(part).symlink_metadata() {
            Ok(meta) if meta.is_dir() && part != rel => {}
            Ok(_) => return Ok(Some(part.to_owned())),
            Err(e) if twins::not_there(&e) => return Ok(None),
            Err(e) => return Err(no_look(part, &e)),
        }
    }
    Ok(None)
}

/// The first file at or below `rel` that the index does not have; a repository of its own there is
/// named by its folder. `None` when nothing would be lost. No link is followed.
fn first_own(top: &Path, rel: &Path, index: &Index) -> Result<Option<String>, SyncError> {
    let at = top.join(rel);
    match at.symlink_metadata() {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return Ok((!index.has(top, rel)?).then(|| shown(rel))),
        Err(e) if twins::not_there(&e) => return Ok(None),
        Err(e) => return Err(no_look(rel, &e)),
    }
    if entry(top, &rel.join(".git"))?.is_some() {
        return Ok(Some(shown(rel)));
    }
    first_inside(top, rel, index)
}

/// [`first_own`] for everything in the folder `rel`, in the order of the names.
fn first_inside(top: &Path, rel: &Path, index: &Index) -> Result<Option<String>, SyncError> {
    let list = || -> io::Result<Vec<OsString>> {
        let names = fs::read_dir(top.join(rel))?.map(|entry| Ok(entry?.file_name()));
        names.collect()
    };
    let mut names = list().map_err(|e| no_look(rel, &e))?;
    names.sort();
    for name in names {
        if let Some(own) = first_own(top, &rel.join(name), index)? {
            return Ok(Some(own));
        }
    }
    Ok(None)
}

/// What git tracks in the files at one top folder.
struct Index {
    paths: HashSet<PathBuf>,
    /// The paths by [`twins::key`], for a disk that ignores case.
    by_key: HashMap<String, Vec<PathBuf>>,
    /// Where the disk keeps the paths that the move deletes.
    gone: HashSet<Entry>,
}

impl Index {
    fn read(top: &Path, deleted: &[PathBuf], opts: &GitOptions) -> Result<Index, SyncError> {
        let raw = printed(&["ls-files", "-z"], top, opts).map_err(from_git)?;
        let names = raw.split(|&b| b == 0).filter(|name| !name.is_empty());
        let (mut paths, mut by_key) = (HashSet::new(), HashMap::<_, Vec<_>>::new());
        for name in names {
            let Ok(rel) = settle::rel_path(name) else {
                continue;
            };
            // A file with conflicts is listed once for each side.
            if paths.insert(rel.clone()) {
                by_key.entry(twins::key(name)).or_default().push(rel);
            }
        }
        let mut gone = HashSet::new();
        for rel in deleted {
            gone.extend(entry(top, rel)?);
        }
        Ok(Index {
            paths,
            by_key,
            gone,
        })
    }

    /// Whether git tracks what the disk has at `rel`, under this name or, on a disk that takes
    /// both for one, under another.
    fn has(&self, top: &Path, rel: &Path) -> Result<bool, SyncError> {
        if self.paths.contains(rel) {
            return Ok(true);
        }
        let Some(there) = entry(top, rel)? else {
            return Ok(false);
        };
        if self.gone.contains(&there) {
            return Ok(true);
        }
        let key = twins::key(shown(rel).as_bytes());
        for other in self.by_key.get(&key).into_iter().flatten() {
            if entry(top, other)?.as_ref() == Some(&there) {
                return Ok(true);
            }
        }
        Ok(false)
    }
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
