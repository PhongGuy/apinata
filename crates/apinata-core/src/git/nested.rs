//! Repositories of their own inside the collection's repository, which git does not look into.

use std::path::Path;

use super::dotenv::printed;
use super::{GitError, GitOptions, run};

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
