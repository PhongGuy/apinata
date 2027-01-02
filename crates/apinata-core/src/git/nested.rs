//! Repositories of their own inside the collection's repository, which git does not look into.

use std::ffi::OsString;
use std::path::{Component, Path};
use std::{io, iter, slice};

use super::dotenv::printed;
use super::own_files::{path_list, quoted};
use super::settle::{full_id, rel_path, shown_list};
use super::write::under_link;
use super::{GitError, GitOptions, run, twins};
use crate::shell_word::shell_word;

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

/// `add -A` for the whole repository without the folders `left`: repositories, named as
/// [`repositories`] does, and submodules, without a `/` at the end.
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
#[derive(Clone)]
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
/// submodule when its repository is there. A copy of the whole collection holds no moved files. Only
/// the first repository with a match is told. Whether somebody moved it there can't be known, and
/// what can't be read is an error.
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
    let mut same = same_content(places, top, options)?;
    if !same.is_empty() {
        let roots = roots(top, options)?;
        for folder in folders {
            let matches = same.iter().any(|place| place.folder == folder);
            if matches && !roots.is_empty() && has_all(top, folder, &roots, options)? {
                same.retain(|place| place.folder != folder);
            }
        }
    }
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
            if is_copy_of(top, folder, module, options)? {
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
        Err(e) => Err(no_look(name, &e)),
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

/// The commits without a parent that HEAD goes back to; none before the first commit.
fn roots(top: &Path, options: &GitOptions) -> Result<Vec<String>, GitError> {
    let Some(head) = full_id(top, "HEAD", options)? else {
        return Ok(Vec::new());
    };
    let listed = printed(&["rev-list", "--max-parents=0", &head], top, options)?;
    let listed = String::from_utf8_lossy(&listed);
    Ok(listed.lines().map(str::to_owned).collect())
}

/// Whether the repository `folder` is the one of the submodule `module`: it has the commit, or git
/// made it for that place. A submodule with a `.git` folder of its own doesn't say where it
/// belongs, so there it counts that HEAD's history had its commit at that place.
fn is_copy_of(
    top: &Path,
    folder: &[u8],
    module: &Missing,
    options: &GitOptions,
) -> Result<bool, GitError> {
    if has_all(top, folder, slice::from_ref(&module.id), options)? {
        return Ok(true);
    }
    let Ok(place) = rel_path(&module.path) else {
        return Ok(false);
    };
    let args = ["config", "--get", "core.worktree"];
    let Some(out) = git_in(top, folder, &args, None, options)? else {
        return Ok(false);
    };
    match out.status.code() {
        Some(0) => {
            let args = ["rev-parse", "--absolute-git-dir"];
            let dir = git_in(top, folder, &args, None, options)?;
            let dir = dir.filter(|dir| dir.status.success());
            let dir = dir.and_then(|dir| run::line_path(&dir.stdout));
            let (Some(mut at), Some(tree)) = (dir, run::line_path(&out.stdout)) else {
                let why = format!("git did not say where {} belongs", told(folder));
                return Err(GitError::Malformed(why));
            };
            // By name only, since the place itself is gone.
            for part in tree.components() {
                match part {
                    Component::CurDir => {}
                    Component::ParentDir => {
                        at.pop();
                    }
                    other => at.push(other),
                }
            }
            Ok(at == top.join(place))
        }
        Some(1) => was_at(top, folder, &place, options),
        _ => Err(out.failed(&args)),
    }
}

/// Whether HEAD's history ever had the commit that is checked out in `folder` as a submodule at
/// `place`.
fn was_at(top: &Path, folder: &[u8], place: &Path, options: &GitOptions) -> Result<bool, GitError> {
    let args = ["rev-parse", "--verify", "-q", "HEAD"];
    let here = git_in(top, folder, &args, None, options)?;
    let here = here.filter(|here| here.status.success());
    let (Some(here), Some(head)) = (here, full_id(top, "HEAD", options)?) else {
        return Ok(false);
    };
    let here = String::from_utf8_lossy(&here.stdout);
    let here = here.trim();
    // A repository with another kind of ids can't be the submodule, and git's log refuses its id.
    if here.len() != head.len() {
        return Ok(false);
    }
    let find = format!("--find-object={here}");
    // The person's settings could follow renames, hide submodules or what the first commit brought,
    // or add signatures to the list. `-m` looks at what a merge changed.
    let args = [
        "--literal-pathspecs",
        "-c",
        "log.follow=false",
        "-c",
        "log.showRoot=true",
        "-c",
        "log.diffMerges=separate",
        "log",
        "-1",
        "-m",
        "--format=%H",
        "--no-show-signature",
        "--full-history",
        "--ignore-submodules=none",
        &find,
        &head,
        "--",
    ];
    let mut args: Vec<OsString> = args.into_iter().map(OsString::from).collect();
    args.push(place.into());
    let out = run::git(&args, top, options)?;
    match out.status.success() {
        true => Ok(!out.stdout.trim_ascii().is_empty()),
        false => Err(out.failed(&args)),
    }
}

/// Whether the repository `folder` has every commit of `ids`.
fn has_all(
    top: &Path,
    folder: &[u8],
    ids: &[String],
    options: &GitOptions,
) -> Result<bool, GitError> {
    let args = ["cat-file", "--batch-check"];
    let input = ids.iter().flat_map(|id| format!("{id}\n").into_bytes());
    let Some(out) = git_in(top, folder, &args, Some(input.collect()), options)? else {
        return Ok(false);
    };
    let text = String::from_utf8_lossy(&out.stdout);
    if !out.status.success() || text.lines().count() != ids.len() {
        return Err(out.failed(&args));
    }
    Ok(!text.lines().any(|line| line.ends_with(" missing")))
}

/// Git in the repository `folder`; `None` when this system can't have a folder of that name.
fn git_in(
    top: &Path,
    folder: &[u8],
    args: &[&str],
    input: Option<Vec<u8>>,
    options: &GitOptions,
) -> Result<Option<run::Output>, GitError> {
    let Ok(rel) = rel_path(&bare(folder)) else {
        return Ok(None);
    };
    // The settings of a submodule that was moved name its old folder, and without one git stops.
    let args = [&["--work-tree=."], args].concat();
    let out = run::git_input(&args, input.unwrap_or_default(), &top.join(rel), options);
    out.map(Some).map_err(|e| match e {
        GitError::Io(e) => no_look(folder, &e),
        other => other,
    })
}

/// The error about git's path `name`, which could not be looked up.
fn no_look(name: &[u8], why: &io::Error) -> GitError {
    let text = format!("{} cannot be looked up: {why}", told(name));
    GitError::Io(io::Error::new(why.kind(), text))
}

/// Git's path `name` as the person reads it.
fn told(name: &[u8]) -> String {
    shown_list(&[bare(name)])
}

/// The name of `folder` for a list, read lossily and without the `/` at its end.
pub(super) fn plain(folder: &[u8]) -> String {
    String::from_utf8_lossy(&bare(folder)).into_owned()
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
        let (gone, back) = (self.gone_text(), self.back_text());
        if self.submodule {
            let remove = self.remove_text();
            return format!(
                "The {gone}. Going on would remove it for your team, so nothing is sent. {back} If \
                 your team should lose it, {remove} Sync goes on by itself."
            );
        }
        let (them, lose) = match self.paths.len() {
            1 => (told(&self.paths[0]), "the file, stage its deletion"),
            _ => ("them".to_owned(), "the files, stage their deletions"),
        };
        format!(
            "{gone}, which is a git repository of its own and is not sent. Going on would delete \
             {them} for your team, so nothing is sent. {back} If your team should lose {lose} in \
             Changes. Sync goes on by itself."
        )
    }

    /// Why nothing was staged, and every way out. No team may be involved. Paths are named as the
    /// collection at git's `prefix` has them, so that they can be staged as they are written.
    pub(super) fn not_staged_text(&self, prefix: &[u8]) -> String {
        let inside = |path: &Vec<u8>| path.strip_prefix(prefix).unwrap_or(path).to_vec();
        let seen = Moved {
            paths: self.paths.iter().map(inside).collect(),
            submodule: self.submodule,
            folder: inside(&self.folder),
        };
        let (gone, back) = (seen.gone_text(), seen.back_text());
        if self.submodule {
            let remove = self.remove_text();
            return format!(
                "Nothing was staged: the {gone}, which is left out. Going on would stage only that \
                 it is gone. {back} If it should go, {remove} Then try again."
            );
        }
        let (they, go) = match self.paths.len() {
            1 => ("it is", "the file should go, stage it"),
            _ => ("they are", "the files should go, stage each of them"),
        };
        format!(
            "Nothing was staged: {gone}, which is a git repository of its own and is left out. \
             Going on would stage only that {they} gone. {back} If {go} by its own name."
        )
    }

    /// What is missing and where it is now, without a dot at the end.
    fn gone_text(&self) -> String {
        let folder = told(&self.folder);
        let path = told(&self.paths[0]);
        if self.submodule {
            return format!(
                "submodule {path} is missing from its place, and its repository is in {folder}"
            );
        }
        match self.paths.len() - 1 {
            0 => {
                format!("{path} is missing from its place, and the same file is in {folder}")
            }
            more => {
                let files = if more == 1 { "file" } else { "files" };
                format!(
                    "{path} and {more} more {files} are missing from their place, and the same \
                     files are in {folder}"
                )
            }
        }
    }

    /// How to take the missing submodule out of git. Changes lists no submodules, so it is a command,
    /// and git refuses that while `.gitmodules` has changes that aren't staged.
    fn remove_text(&self) -> String {
        let path = shell_word(&told(&self.paths[0]));
        format!(
            "run git rm --cached {path} in the top folder of your collection's git repository. If \
             git asks you to stage .gitmodules, do that first."
        )
    }

    /// How to undo the move, or to make it one that git follows.
    fn back_text(&self) -> String {
        if self.submodule {
            let path = told(&self.paths[0]);
            return format!("Move it back to {path}, then use git mv to move it.");
        }
        let folder = told(&self.folder);
        format!(
            "If you renamed the folder, rename it back, or move {folder}/.git to a folder outside \
             your collection's git repository. Either way, everything in the folder is part of the \
             next commit, so first move out what should stay yours."
        )
    }
}

/// Says that `folders` were left out, to a member of a `team` or for a plain commit. `None`
/// without any.
pub fn own_repositories_text(folders: &[String], team: bool) -> Option<String> {
    let sent = if team { " or sent to your team" } else { "" };
    let list = path_list(folders);
    Some(match folders.len() {
        0 => return None,
        1 => format!(
            "{list} is a git repository of its own, so it is not committed{sent}. Your copy stays \
             here. To add it on purpose, use git submodule add."
        ),
        _ => format!(
            "{list} are git repositories of their own, so they are not committed{sent}. Your \
             copies stay here. To add one on purpose, use git submodule add."
        ),
    })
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

/// What to copy, and to where, before `git submodule update` may replace it.
pub(super) const IGNORED_FILES: &str =
    "the files there that git ignores to a folder outside your collection's git repository";

/// Why a move of what `whose` has stops at the submodule in the folder `path`, and what to do. Moving
/// the folder away would break its link to its git folder, so the commits have to be pushed.
pub(super) fn submodule_in_the_way_text(whose: &str, path: &str) -> String {
    format!(
        "Nothing was changed: {whose} has one or more files in the place of the submodule {path}, and \
         the folder {path} on this computer may have commits that your branch's version of it lacks. \
         Commit and push what you changed in it or in a submodule inside it. Copy \
         {IGNORED_FILES}, since the next step \
         may replace them. Then run git submodule update --init --recursive --checkout with its name \
         in the top folder of your git repository, and try again."
    )
}
