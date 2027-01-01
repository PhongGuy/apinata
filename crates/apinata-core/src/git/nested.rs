//! Repositories of their own inside the collection's repository, which git does not look into.

use std::path::Path;
use std::{iter, slice};

use super::dotenv::printed;
use super::own_files::quoted;
use super::settle::{rel_path, shown_list};
use super::write::under_link;
use super::{GitError, GitOptions, run, twins};

/// The folders in what `ls-files --others -z` printed that are repositories of their own, as git
/// printed them. Only their names end in `/`.
pub(super) fn repositories(listed: &[u8]) -> Vec<Vec<u8>> {
    let names = listed
        .split(|&b| b == 0)
        .filter(|name| name.ends_with(b"/"));
    names.map(<[u8]>::to_vec).collect()
}

/// Whether every untracked path of the whole repository around `root` is such a folder.
pub(super) fn only_repositories(root: &Path, options: &GitOptions) -> Result<bool, GitError> {
    // Without `:/` git lists only what is below `root`.
    let args = [
        "--no-literal-pathspecs",
        "ls-files",
        "--others",
        "--exclude-standard",
        "-z",
        "--",
        ":/",
    ];
    let listed = printed(&args, root, options)?;
    let mut names = listed.split(|&b| b == 0).filter(|name| !name.is_empty());
    Ok(names.all(|name| name.ends_with(b"/")))
}

/// `add -A` for the whole repository without the folders `left`, named as [`repositories`] does.
pub(super) fn add_all_but(
    left: &[Vec<u8>],
    root: &Path,
    options: &GitOptions,
) -> Result<(), GitError> {
    // A write call takes names literally, and the later option wins.
    let args = [
        "--no-literal-pathspecs",
        "add",
        "-A",
        "--pathspec-from-file=-",
        "--pathspec-file-nul",
    ];
    let mut input = b":/\0".to_vec();
    for folder in left {
        input.extend_from_slice(b":(exclude,top,literal)");
        input.extend_from_slice(folder);
        input.push(0);
    }
    let out = run::git_write_input(&args, input, root, options)?;
    match out.status.success() {
        true => Ok(()),
        false => Err(out.failed(&args)),
    }
}

/// A file or submodule that git tracks and that is gone from the disk, its deletion not staged.
pub(super) struct Missing {
    /// Git's own bytes, from the repository's top folder.
    pub(super) path: Vec<u8>,
    /// The content in the index, or the submodule's commit.
    id: String,
    submodule: bool,
}

/// Every [`Missing`] path of the repository at `top`. Links are left out.
pub(super) fn missing(top: &Path, options: &GitOptions) -> Result<Vec<Missing>, GitError> {
    let args = [
        "diff-files",
        "-z",
        "--raw",
        "--no-renames",
        "--no-abbrev",
        "--ignore-submodules=none",
        "--diff-filter=D",
    ];
    let listed = printed(&args, top, options)?;
    let mut fields = listed.split(|&b| b == 0).filter(|field| !field.is_empty());
    let mut found = Vec::new();
    while let Some(meta) = fields.next() {
        // `:<old mode> <new mode> <old id> <new id> <letter>`, then the path.
        let parts: Vec<&[u8]> = meta.split(|&b| b == b' ').collect();
        let (&[mode, _, id, ..], Some(path)) = (&parts[..], fields.next()) else {
            let why = "git listed the missing files in an unknown way";
            return Err(GitError::Malformed(why.to_owned()));
        };
        let submodule = mode == b":160000";
        if submodule || mode.starts_with(b":100") {
            found.push(Missing {
                path: path.to_vec(),
                id: String::from_utf8_lossy(id).into_owned(),
                submodule,
            });
        }
    }
    Ok(found)
}

/// What is missing from its place while a repository that no commit takes holds the same.
pub(super) struct Moved {
    /// At least one file, or one submodule.
    paths: Vec<Vec<u8>>,
    submodule: bool,
    /// The repository's folder, without a `/` at its end.
    folder: Vec<u8>,
}

/// Look for `missing` paths in the repositories `folders`, named as [`repositories`] does. A file
/// counts when it lies there as it did in some folder above it, with the content git has; a
/// submodule when its commit is there. Only the first repository with a match is told. Whether
/// somebody moved it there can't be known, and what can't be read is an error.
pub(super) fn moved_into(
    missing: &[Missing],
    folders: &[Vec<u8>],
    top: &Path,
    options: &GitOptions,
) -> Result<Option<Moved>, GitError> {
    let mut places = Vec::new();
    for file in missing.iter().filter(|file| !file.submodule) {
        for folder in folders {
            for name in below(&file.path, folder) {
                if holds_text(top, &name)? {
                    places.push(Place { file, folder, name });
                }
            }
        }
    }
    let same = same_content(places, top, options)?;
    // The order of `missing`, not the one in which git was asked.
    let first = missing.iter().find_map(|file| {
        let mut same = same.iter();
        same.find(|place| place.file.path == file.path)
    });
    if let Some(first) = first {
        let here = |file: &&Missing| {
            let mut same = same.iter();
            same.any(|place| place.folder == first.folder && place.file.path == file.path)
        };
        return Ok(Some(Moved {
            paths: missing
                .iter()
                .filter(here)
                .map(|f| f.path.clone())
                .collect(),
            submodule: false,
            folder: bare(first.folder),
        }));
    }
    for module in missing.iter().filter(|module| module.submodule) {
        for folder in folders {
            if has_commit(top, folder, &module.id, options)? {
                return Ok(Some(Moved {
                    paths: vec![module.path.clone()],
                    submodule: true,
                    folder: bare(folder),
                }));
            }
        }
    }
    Ok(None)
}

/// A file in one of the repositories that may be the missing `file`.
struct Place<'a> {
    file: &'a Missing,
    folder: &'a [u8],
    name: Vec<u8>,
}

/// Where `path` would be had any folder above it become `folder`. The top folder is not one of
/// them: a clone or worktree of this repository has every file there.
fn below(path: &[u8], folder: &[u8]) -> impl Iterator<Item = Vec<u8>> {
    let slashes = path.iter().enumerate().filter(|&(_, &b)| b == b'/');
    slashes.map(move |(at, _)| [folder, &path[at + 1..]].concat())
}

/// Whether a file that is not empty is at git's path `name`, and no link leads there.
fn holds_text(top: &Path, name: &[u8]) -> Result<bool, GitError> {
    // A name this system cannot have is at no path here.
    let Ok(rel) = rel_path(name) else {
        return Ok(false);
    };
    match top.join(&rel).symlink_metadata() {
        Ok(meta) => Ok(meta.is_file() && meta.len() > 0 && !under_link(top, &rel)),
        Err(e) if twins::not_there(&e) => Ok(false),
        Err(e) => Err(GitError::Io(e)),
    }
}

/// Those of `places` whose content is the missing file's, as it is or as `git add` would store it.
fn same_content<'a>(
    mut places: Vec<Place<'a>>,
    top: &Path,
    options: &GitOptions,
) -> Result<Vec<Place<'a>>, GitError> {
    let mut same = Vec::new();
    let as_it_is = ["hash-object", "--no-filters", "--stdin-paths"];
    let as_added = ["hash-object", "--stdin-paths"];
    for args in [&as_it_is[..], &as_added] {
        if places.is_empty() {
            break;
        }
        let names = places
            .iter()
            .flat_map(|place| quoted(&place.name))
            .collect();
        let out = run::git_input(args, names, top, options)?;
        let ids = String::from_utf8_lossy(&out.stdout);
        let ids: Vec<&str> = ids.lines().collect();
        if !out.status.success() || ids.len() != places.len() {
            return Err(out.failed(args));
        }
        let (found, other): (Vec<_>, Vec<_>) =
            iter::zip(places, ids).partition(|(place, id)| place.file.id == *id);
        same.extend(found.into_iter().map(|(place, _)| place));
        places = other.into_iter().map(|(place, _)| place).collect();
    }
    Ok(same)
}

/// Whether the repository `folder` has the commit `id`.
fn has_commit(top: &Path, folder: &[u8], id: &str, options: &GitOptions) -> Result<bool, GitError> {
    let Ok(rel) = rel_path(&bare(folder)) else {
        return Ok(false);
    };
    // The settings of a submodule that was moved name its old folder, and without one git stops.
    let args = ["--work-tree=.", "cat-file", "-e", id];
    let out = run::git(&args, &top.join(rel), options)?;
    match out.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(out.failed(&args)),
    }
}

/// `folder` as git listed it, without the `/` at its end.
fn bare(folder: &[u8]) -> Vec<u8> {
    folder.strip_suffix(b"/").unwrap_or(folder).to_vec()
}

impl Moved {
    /// Why the automatic commit stops, and every way out. Only team sync makes that commit, so it can
    /// say that sync goes on. To stage a submodule's new place is no way out: without its entry in
    /// `.gitmodules` nobody could fetch it.
    pub(super) fn held_text(&self) -> String {
        let folder = shown_list(slice::from_ref(&self.folder));
        let path = shown_list(&self.paths[..1]);
        if self.submodule {
            return format!(
                "The submodule {path} is missing from its place, and its commit is in {folder}. \
                 Going on would remove it for your team, so nothing is sent. Move it back to {path}, \
                 then use git mv to move it. If your team should lose it, stage its deletion in \
                 Changes. Sync goes on by itself."
            );
        }
        let (gone, them, lose) = match self.paths.len() - 1 {
            0 => (
                format!("{path} is missing from its place, and the same file is"),
                path,
                "the file, stage its deletion",
            ),
            more => {
                let files = if more == 1 { "file" } else { "files" };
                (
                    format!(
                        "{path} and {more} more {files} are missing from their place, and the same \
                         files are"
                    ),
                    "them".to_owned(),
                    "the files, stage their deletions",
                )
            }
        };
        format!(
            "{gone} in {folder}, which is a git repository of its own and is not sent. Going on \
             would delete {them} for your team, so nothing is sent. If you renamed the folder, \
             rename it back, or move {folder}/.git to a folder outside your collection's git \
             repository. If your team should lose {lose} in Changes. Sync goes on by itself."
        )
    }
}

/// Why a move of what `whose` has stops at the repository in the folder `path`, and what to do.
/// The files there may be the person's or an old copy of the team's submodule, so neither is said.
/// When git has `tracked` files there, moving them too would delete them for the team.
pub(super) fn in_the_way_text(whose: &str, path: &str, submodule: bool, tracked: bool) -> String {
    let has = match submodule {
        true => "a submodule at",
        false => "files in",
    };
    // Without its `.git`, or elsewhere in the same repository, the rest would count as new files
    // there, and sync may run halfway.
    let advice = match tracked {
        true => format!(
            "Move {path}/.git to a folder outside your collection's git repository and leave the \
             other files in {path} where they are."
        ),
        false => format!(
            "Move everything in it to a folder outside your collection's git repository, hidden \
             files too and .git last, and leave {path} itself empty."
        ),
    };
    format!(
        "Nothing was changed: {whose} has {has} {path}, but the folder {path} on this computer is \
         a git repository of its own. Going on could change what your team has there. {advice} \
         Then try again."
    )
}
