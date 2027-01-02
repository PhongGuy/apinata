//! Operations that change a repository: stage, unstage and commit collection files.

use std::ffi::OsString;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use serde::Serialize;

use super::dotenv::printed;
use super::settle::{top_folder, unmerged_among, unmerged_paths};
use super::submodules::{self, Look};
use super::{
    FileStatus, GitError, GitOptions, StageState, SubmoduleNotes, check_root, is_not_a_repo,
    nested, run, settle_move, show_prefix, status,
};

/// The most paths `CommitError::StagedOutside` lists.
const OUTSIDE_LIST_CAP: usize = 20;

/// The most bytes of git's output `CommitError::Failed` carries.
const OUTPUT_CAP: usize = 8192;

/// The least time a write may take: hooks, filters and a cold cache can be slow.
const MIN_WRITE_TIMEOUT: Duration = Duration::from_secs(120);

/// The commit that [`commit`] recorded.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct CommitOutcome {
    /// The abbreviated id of the new `HEAD`.
    pub short_id: String,
    /// The first line of the message.
    pub subject: String,
}

/// What [`stage`] left out because a folder among its paths holds it, relative to the collection,
/// and what it has to tell about submodules.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Staged {
    /// Files with an unresolved conflict.
    pub conflicts: Vec<PathBuf>,
    /// Folders that are repositories of their own, without a `/` at the end.
    pub repositories: Vec<PathBuf>,
    /// Submodules that a folder among the paths holds and that are at another commit than the index.
    /// Named from the repository's top folder, unlike the other lists.
    pub submodules: SubmoduleNotes,
}

/// Why [`commit`] did not record a commit.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CommitError {
    /// The message is empty or only whitespace.
    #[error("the commit message is empty")]
    EmptyMessage,
    /// Some file in the collection is conflicted.
    #[error("resolve the conflicted files before committing")]
    Conflicted,
    /// Files outside the collection are staged, and a commit would record them too.
    #[error("{count} staged file(s) lie outside the collection")]
    StagedOutside {
        /// Repository-root-relative paths as git prints them, at most 20.
        paths: Vec<PathBuf>,
        /// The total number of staged files outside the collection.
        count: usize,
    },
    /// No file inside the collection is staged.
    #[error("nothing in the collection is staged")]
    NothingStaged,
    /// Git refused the commit; its output, hooks included.
    #[error("{output}")]
    Failed {
        /// Git's stdout then stderr, trimmed.
        output: String,
    },
    /// The commit outlived its time limit.
    #[error("git did not finish within the time limit; the commit may have completed")]
    Timeout,
    /// Git has no author or committer name and email, so the commit did not run.
    #[error("git needs your name and email before it can commit")]
    NoIdentity,
    /// An automatic commit waits for the person: a file has an unresolved conflict, no branch is
    /// checked out, or a file or submodule is missing from its place while a git repository of its own,
    /// which is not committed, holds the same. Nothing was staged or committed.
    #[error("{0}")]
    Held(String),
    /// HEAD holds two names that are one file on this disk, so an automatic commit would change or
    /// delete one of them for everybody.
    #[error(
        "{first} and {second} are the same file on this computer's disk. Team sync stopped so \
         that neither is lost. Don't rename or delete them here; see the guide."
    )]
    Twins {
        /// The name git lists first.
        first: String,
        /// The other name.
        second: String,
    },
    /// A preflight git call failed.
    #[error(transparent)]
    Git(#[from] GitError),
}

/// Commit what is staged in the collection at `root`, using git's own identity, hooks and
/// message cleanup. The author and committer are whatever git is configured with, and hooks run
/// as git runs them, their output returned in `Failed`. Refused with `EmptyMessage`,
/// `Conflicted`, `StagedOutside`, `NothingStaged` or `NoIdentity` before git commits. A
/// `Timeout` may still have produced the commit. A pull that was cut off is undone first,
/// which unstages the files of that pull.
pub fn commit(
    root: &Path,
    message: &str,
    options: &GitOptions,
) -> Result<CommitOutcome, CommitError> {
    if message.trim().is_empty() {
        return Err(CommitError::EmptyMessage);
    }
    check_root(root)?;
    settle_move(root, options)?;
    let prefix = show_prefix(root, options)?;
    let current = status(root, &prefix, usize::MAX, options)?;
    if current
        .files
        .values()
        .any(|f| matches!(f, FileStatus::Conflicted))
    {
        return Err(CommitError::Conflicted);
    }

    // Everything staged is committed, so the index must hold only collection files.
    let args = ["diff", "--cached", "--name-only", "--no-renames", "-z"];
    let out = run::git(&args, root, options)?;
    if !out.status.success() {
        return Err(out.failed(&args).into());
    }
    let staged: Vec<String> = out
        .stdout
        .split(|b| *b == 0)
        .filter(|p| !p.is_empty())
        .map(|p| String::from_utf8_lossy(p).into_owned())
        .collect();
    let outside: Vec<&String> = staged.iter().filter(|p| !p.starts_with(&prefix)).collect();
    if !outside.is_empty() {
        return Err(CommitError::StagedOutside {
            paths: outside
                .iter()
                .take(OUTSIDE_LIST_CAP)
                .map(PathBuf::from)
                .collect(),
            count: outside.len(),
        });
    }
    if staged.is_empty() {
        return Err(CommitError::NothingStaged);
    }
    if !has_identity(root, options)? {
        return Err(CommitError::NoIdentity);
    }

    // `-m` and the message are separate entries so a leading dash stays data.
    let args: Vec<OsString> = vec![
        "commit".into(),
        "-q".into(),
        "--cleanup=whitespace".into(),
        "-m".into(),
        message.into(),
    ];
    let commit_options = options.clone().timeout(write_timeout(options.timeout));
    let out = match run::git_write(&args, &["user.useConfigOnly=true"], root, &commit_options) {
        Ok(out) => out,
        Err(GitError::Timeout) => return Err(CommitError::Timeout),
        Err(e) => return Err(e.into()),
    };
    if !out.status.success() {
        // Hook output is returned verbatim and never filtered.
        return Err(CommitError::Failed {
            output: cap_output(&out.stdout, &out.stderr),
        });
    }

    let args = ["rev-parse", "--short", "HEAD"];
    let out = run::git(&args, root, options)?;
    if !out.status.success() {
        return Err(out.failed(&args).into());
    }
    Ok(CommitOutcome {
        short_id: String::from_utf8_lossy(&out.stdout).trim().to_owned(),
        subject: message
            .trim()
            .lines()
            .next()
            .unwrap_or_default()
            .trim()
            .to_owned(),
    })
}

/// Where [`set_identity`] saves the name and email.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum IdentityScope {
    /// The repository's own config.
    Repository,
    /// The user's global git config, which every repository without its own reads.
    AllRepositories,
}

/// Save `name` and `email` as git's `user.name` and `user.email` at `scope` for the repository
/// holding the collection `root`. A value that is blank, starts with `-`, or holds a line break,
/// NUL, `<` or `>` is `Malformed` and git does not run. `AllRepositories` writes the global
/// config that `GIT_CONFIG_GLOBAL` names, else the user's own. When the email cannot be written
/// the name at that scope is put back as it was, and the error is git's.
pub fn set_identity(
    root: &Path,
    name: &str,
    email: &str,
    scope: IdentityScope,
    options: &GitOptions,
) -> Result<(), GitError> {
    check_identity_value("name", name)?;
    check_identity_value("email", email)?;
    check_root(root)?;
    let scope = match scope {
        IdentityScope::Repository => "--local",
        IdentityScope::AllRepositories => "--global",
    };
    // The name at this scope from before, so a refused email leaves the config as it was.
    let earlier = run::git(&["config", scope, "--get", "user.name"], root, options)?;
    let earlier = earlier.status.success().then(|| {
        let text = String::from_utf8_lossy(&earlier.stdout);
        text.strip_suffix('\n').unwrap_or(&text).to_owned()
    });
    // Each value is its own argument after `--`, so nothing in it reaches a shell or an option.
    let set = |key: &str, value: &str| -> Result<(), GitError> {
        let args = ["config", scope, "--", key, value];
        let out = run::git(&args, root, options)?;
        if out.status.success() {
            Ok(())
        } else {
            Err(out.failed(&args))
        }
    };
    set("user.name", name)?;
    if let Err(e) = set("user.email", email) {
        // Best effort: the email's own failure is what the caller needs to hear.
        let _ = match &earlier {
            Some(old) => set("user.name", old),
            None => run::git(&["config", scope, "--unset", "user.name"], root, options).map(drop),
        };
        return Err(e);
    }
    Ok(())
}

/// Refuses a value git would mangle into an ident line or a reader would take for an option.
fn check_identity_value(what: &str, value: &str) -> Result<(), GitError> {
    let why = if value.trim().is_empty() {
        "is empty"
    } else if value.starts_with('-') {
        "cannot start with -"
    } else if value.contains(['\n', '\r', '\0', '<', '>']) {
        "cannot contain a line break, NUL, < or >"
    } else {
        return Ok(());
    };
    Err(GitError::Malformed(format!("the {what} {why}")))
}

/// Whether git has an author and a committer identity from config or the environment, never a
/// guess from the host. Any failure counts as none: the commit would fail the same way.
pub(super) fn has_identity(root: &Path, options: &GitOptions) -> Result<bool, GitError> {
    for var in ["GIT_AUTHOR_IDENT", "GIT_COMMITTER_IDENT"] {
        let out = run::git(
            &["-c", "user.useConfigOnly=true", "var", var],
            root,
            options,
        )?;
        if !out.status.success() {
            return Ok(false);
        }
    }
    Ok(true)
}

/// stdout, newline, stderr, lossy UTF-8, trimmed; the last 8192 bytes on a char boundary.
fn cap_output(stdout: &[u8], stderr: &[u8]) -> String {
    let mut text = String::from_utf8_lossy(stdout).into_owned();
    text.push('\n');
    text.push_str(&String::from_utf8_lossy(stderr));
    let text = text.trim();
    if text.len() <= OUTPUT_CAP {
        return text.to_owned();
    }
    // Git's verdict and hook failures come last, so the tail is what survives.
    let mut start = text.len() - OUTPUT_CAP;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..].to_owned()
}

/// A write's time limit: the configured one, but at least 120 seconds.
pub(super) fn write_timeout(configured: Duration) -> Duration {
    configured.max(MIN_WRITE_TIMEOUT)
}

/// The files below `paths` (relative to the collection `root`) that git lists as unmerged, less
/// those a path names exactly. Path rules as for [`stage`]. Changes nothing.
pub fn conflicts_under(
    root: &Path,
    paths: &[impl AsRef<Path>],
    options: &GitOptions,
) -> Result<Vec<PathBuf>, GitError> {
    let Some(specs) = checked(root, paths)? else {
        return Ok(Vec::new());
    };
    let given: Vec<PathBuf> = paths.iter().map(|p| plain(p.as_ref())).collect();
    // Git does the matching: on macOS it composes the names in its arguments, so a folder that
    // looks unrelated here may be the one that `add` takes.
    let files = unmerged_among(root, &specs, options)?;
    Ok(files
        .iter()
        .map(|name| os_path(name))
        .filter(|file| !given.contains(file))
        .collect())
}

/// Why a commit that would stage `files`, which [`conflicts_under`] found, is refused; `None`
/// without any.
pub fn conflict_refusal(files: &[PathBuf]) -> Option<String> {
    let (first, more) = files.split_first()?;
    let first = first.display();
    let others = match more.len() {
        0 => {
            return Some(format!(
                "{first} still has a conflict from git, so nothing was staged or committed. \
                 Resolve it, then commit it by its own name."
            ));
        }
        1 => "1 more file".to_owned(),
        n => format!("{n} more files"),
    };
    Some(format!(
        "{first} and {others} still have conflicts from git, so nothing was staged or \
         committed. Resolve them, then name each file."
    ))
}

/// `path` without a leading `./`; empty for the collection itself.
fn plain(path: &Path) -> PathBuf {
    path.components()
        .filter(|c| !matches!(c, Component::CurDir))
        .collect()
}

/// The files in the NUL-separated list `out`, as git names them.
fn listed(out: &[u8]) -> impl Iterator<Item = PathBuf> + '_ {
    out.split(|b| *b == 0)
        .filter(|p| !p.is_empty())
        .map(os_path)
}

/// A name from git as one of this system's.
fn os_path(name: &[u8]) -> PathBuf {
    #[cfg(unix)]
    let path = <std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(name).into();
    #[cfg(not(unix))]
    let path = String::from_utf8_lossy(name).into_owned().into();
    path
}

/// Whether `spec` lies in one of `folders`, and is not that folder itself.
fn below(spec: &OsString, folders: &[PathBuf]) -> bool {
    let spec = plain(Path::new(spec));
    let mut folders = folders.iter();
    folders.any(|folder| spec != *folder && spec.starts_with(folder))
}

/// `specs` split into the folders that hold a file of `left`, and the rest.
fn split_wide(specs: Vec<OsString>, left: &[PathBuf]) -> (Vec<OsString>, Vec<OsString>) {
    specs.into_iter().partition(|spec| {
        let spec = plain(Path::new(spec));
        left.iter().any(|file| file.starts_with(&spec))
    })
}

/// The files that the git call `list` finds in `folders`, less those above, below or equal to one
/// of `left`. Git's own exclusions cannot do this: `add` stages an unmerged file that is excluded
/// by its exact name.
fn beside(
    root: &Path,
    list: &[&str],
    folders: &[OsString],
    left: &[PathBuf],
    options: &GitOptions,
) -> Result<Vec<OsString>, GitError> {
    if folders.is_empty() {
        return Ok(Vec::new());
    }
    let mut args: Vec<OsString> = vec!["--literal-pathspecs".into()];
    args.extend(list.iter().map(OsString::from));
    args.push("--".into());
    args.extend(folders.iter().cloned());
    // Telling a changed file from a touched one may run its filters, so the write's limit applies.
    let options = options.clone().timeout(write_timeout(options.timeout));
    let out = run::git(&args, root, &options)?;
    if !out.status.success() {
        return Err(out.failed(&args));
    }
    let mut found: Vec<OsString> = listed(&out.stdout)
        .filter(|path| {
            !left
                .iter()
                .any(|l| path.starts_with(l) || l.starts_with(path))
        })
        .map(PathBuf::into_os_string)
        .collect();
    found.sort();
    found.dedup();
    Ok(found)
}

/// Like [`run_write`], with `paths` on stdin, since a whole collection may not fit in argv. Does
/// nothing without paths: to git an empty list means everything.
fn run_listed(
    args: &[&str],
    paths: &[OsString],
    root: &Path,
    options: &GitOptions,
) -> Result<(), GitError> {
    if paths.is_empty() {
        return Ok(());
    }
    let mut args = args.to_vec();
    args.extend(["--pathspec-from-file=-", "--pathspec-file-nul"]);
    let mut input = Vec::new();
    for path in paths {
        input.extend_from_slice(path.as_encoded_bytes());
        input.push(0);
    }
    let options = options.clone().timeout(write_timeout(options.timeout));
    let out = run::git_write_input(&args, input, root, &options)?;
    match out.status.success() {
        true => Ok(()),
        false => Err(out.failed(&args)),
    }
}

/// Stage `paths` (relative to the collection `root`), including deletions and new files, as
/// `git add -A`. A path that is absolute, empty or contains `..` is `Malformed` and git does not
/// run; names are literal, never pathspec patterns. No paths is a no-op. A path gone from disk
/// whose deletion is already wholly staged is left out, since git would refuse it and with it the
/// rest; if that leaves nothing the call is a no-op. A path under a symlink is dropped from the
/// index, since to git it is gone whatever the link's target holds. A pull that was cut
/// off is undone first.
///
/// Leaves out the unmerged files and the untracked repositories that a folder among `paths` holds,
/// and returns them. A path that names one exactly stages it, which tells git that the file is
/// resolved. A submodule in such a folder that is at another commit than the index is staged only
/// if it is clear that the person moved it there; otherwise it is left out and returned too, unless
/// a path names it exactly. `Unfinished`, with nothing staged, when one folder among `paths` holds
/// such a repository and a tracked path that is missing while the repository has the same. When
/// something is left out and git fails on a file, part of the paths may be staged.
pub fn stage(
    root: &Path,
    paths: &[impl AsRef<Path>],
    options: &GitOptions,
) -> Result<Staged, GitError> {
    let Some(mut specs) = checked(root, paths)? else {
        return Ok(Staged::default());
    };
    settle_move(root, options)?;
    let mut done = Staged {
        conflicts: conflicts_under(root, paths, options)?,
        repositories: Vec::new(),
        submodules: SubmoduleNotes::default(),
    };
    let gone = |path: &Path| {
        matches!(root.join(path).symlink_metadata(),
            Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory))
    };
    if paths.iter().any(|p| gone(p.as_ref())) {
        let prefix = show_prefix(root, options)?;
        let current = status(root, &prefix, usize::MAX, options)?;
        let settled = |path: &Path| {
            gone(path)
                && current.files.get(path) == Some(&FileStatus::Deleted)
                && current.stage.get(path) == Some(&StageState::Staged)
        };
        specs.retain(|spec| !settled(Path::new(spec)));
        if specs.is_empty() {
            return Ok(done);
        }
    }
    // `git add` refuses a path beyond a symlink, and with it the whole call, so those go apart.
    let (mut linked, specs): (Vec<OsString>, Vec<OsString>) = specs
        .into_iter()
        .partition(|spec| under_link(root, Path::new(spec)));
    if !done.conflicts.is_empty() {
        // Letting go of a whole folder would also settle the conflicts below it, so git names the
        // files one by one.
        linked = beside(
            root,
            &["ls-files", "-z", "-c"],
            &linked,
            &done.conflicts,
            options,
        )?;
    }
    if !specs.is_empty() {
        // Git waits on a pipe where it reads attributes or ignore rules. Reads of those rules
        // that open no file's content and run no filters end that wait under the caller's own
        // limit, long before the write's floor would: ignore rules above each path, the walk
        // below it, then the attributes of every path the walk found.
        let mut args: Vec<OsString> = ["check-ignore", "--no-index", "--"]
            .into_iter()
            .map(OsString::from)
            .collect();
        args.extend(specs.iter().cloned());
        // Only a timeout or a missing git matters here; the add reports anything else.
        run::git(&args, root, options)?;
        let walk = [
            "--literal-pathspecs",
            "ls-files",
            "-z",
            "-t",
            "-s",
            "-o",
            "--exclude-standard",
            "--",
        ];
        let mut args: Vec<OsString> = walk.into_iter().map(OsString::from).collect();
        // Given a path in a repository, git lists the repository no more, also for a folder above.
        let asked: Vec<PathBuf> = specs.iter().map(|spec| plain(Path::new(spec))).collect();
        let widest = specs.iter().filter(|spec| !below(spec, &asked));
        args.extend(widest.cloned());
        let walked = run::git(&args, root, options)?;
        // Without the list nobody knows which folders have to stay out.
        if !walked.status.success() {
            return Err(walked.failed(&args));
        }
        let mut listed = submodules::listed(&walked.stdout)?;
        let given: Vec<PathBuf> = paths.iter().map(|p| plain(p.as_ref())).collect();
        let mut repositories = nested::repositories(&listed.untracked);
        let folders: Vec<PathBuf> = repositories.iter().map(|name| os_path(name)).collect();
        let (inside, specs): (Vec<OsString>, Vec<OsString>) =
            specs.into_iter().partition(|spec| below(spec, &folders));
        repositories.retain(|folder| !given.contains(&os_path(folder)));
        repositories.sort();
        repositories.dedup();
        if !repositories.is_empty() {
            refuse_moved(root, &given, &repositories, options)?;
        }
        done.repositories = repositories
            .iter()
            .map(|folder| plain(&os_path(folder)))
            .collect();
        listed
            .submodules
            .retain(|name| !given.contains(&os_path(name)));
        // A folder among the paths holds the rest. One that is named is staged as it is.
        let found = match listed.submodules.is_empty() {
            true => None,
            false => Some(submodules_inside(root, &listed.submodules, options)?),
        };
        run::git_input(
            &["check-attr", "-a", "--stdin", "-z"],
            listed.names,
            root,
            options,
        )?;
        // Alone these stage nothing and a wrong one is refused. Beside the repository's own name git
        // could pass that over.
        run_listed(&["add", "-A"], &inside, root, options)?;
        let out = found.as_ref().map_or(&[][..], |found| &found.out);
        let left = [&done.conflicts[..], &done.repositories, out].concat();
        if left.is_empty() {
            let mut args: Vec<OsString> = vec!["add".into(), "-A".into(), "--".into()];
            args.extend(specs);
            run_write(&args, root, options)?;
        } else {
            linked.extend(stage_beside(root, specs, &left, options)?);
        }
        if let Some(found) = found {
            done.submodules = submodules::notes(&found.top, &found.look, true, Vec::new(), options);
        }
    }
    if !linked.is_empty() {
        // `-f` lets go of staged content nothing else holds; `--cached` leaves the disk alone.
        let rm = ["rm", "-r", "-f", "-q", "--cached", "--ignore-unmatch", "--"];
        let mut args: Vec<OsString> = rm.into_iter().map(OsString::from).collect();
        args.extend(linked);
        run_write(&args, root, options)?;
    }
    Ok(done)
}

/// The submodules that the folders among the paths of [`stage`] hold.
struct Inside {
    /// The repository's top folder.
    top: PathBuf,
    look: Look,
    /// All but those the person moved, deleted or replaced, relative to the collection.
    out: Vec<PathBuf>,
}

/// Look who moved each of `submodules`, which git listed from `root`.
fn submodules_inside(
    root: &Path,
    submodules: &[Vec<u8>],
    options: &GitOptions,
) -> Result<Inside, GitError> {
    let top = top_folder(root, options)?;
    let prefix = raw_prefix(root, options)?;
    let named = submodules.iter().map(|name| [&prefix[..], name].concat());
    let named: Vec<Vec<u8>> = named.collect();
    let look = submodules::look(&top, &named, options)?;
    let out = look.left_out_of(named);
    let out = out.iter().map(|path| os_path(&path[prefix.len()..]));
    Ok(Inside {
        out: out.collect(),
        top,
        look,
    })
}

/// The path of `root` from the repository's top folder in git's own bytes, with a `/` at the end;
/// empty at the top.
fn raw_prefix(root: &Path, options: &GitOptions) -> Result<Vec<u8>, GitError> {
    let mut prefix = printed(&["rev-parse", "--show-prefix"], root, options)?;
    if prefix.last() == Some(&b'\n') {
        prefix.pop();
    }
    Ok(prefix)
}

/// Refuse when one of the paths `given` holds a tracked path that is missing and also one of
/// `repositories`, as git listed them from `root`, that has the same: only the deletion would be
/// staged. A missing path that is itself among `given` is meant.
fn refuse_moved(
    root: &Path,
    given: &[PathBuf],
    repositories: &[Vec<u8>],
    options: &GitOptions,
) -> Result<(), GitError> {
    // Comparing contents may run filters, so the write's limit applies.
    let options = &options.clone().timeout(write_timeout(options.timeout));
    let top = top_folder(root, options)?;
    let prefix = raw_prefix(root, options)?;
    let prefix = prefix.as_slice();
    let mut missing = nested::missing(&top, options)?;
    let here = |path: &[u8]| path.strip_prefix(prefix).map(os_path);
    missing.retain(|gone| here(&gone.path).is_some_and(|path| !given.contains(&path)));
    for folder in given {
        let inside = repositories
            .iter()
            .filter(|own| os_path(own).starts_with(folder));
        let repositories: Vec<Vec<u8>> = inside.map(|own| [prefix, own].concat()).collect();
        if repositories.is_empty() {
            continue;
        }
        let mut missing = missing.clone();
        missing.retain(|gone| here(&gone.path).is_some_and(|path| path.starts_with(folder)));
        if let Some(moved) = nested::moved_into(&missing, &repositories, &top, options)? {
            return Err(GitError::Unfinished(moved.not_staged_text(prefix)));
        }
    }
    Ok(())
}

/// Stage `specs` where a folder among them may hold a file of `left`, which stay unmerged. Returns
/// the tracked files found under a symlink, which are still to be dropped from the index.
fn stage_beside(
    root: &Path,
    specs: Vec<OsString>,
    left: &[PathBuf],
    options: &GitOptions,
) -> Result<Vec<OsString>, GitError> {
    let (folders, rest) = split_wide(specs, left);
    // The paths as given go first, so a wrong one is refused before anything is staged.
    run_listed(&["add", "-A"], &rest, root, options)?;
    let find = |list: &[&str]| beside(root, list, &folders, left, options);
    // Listed only now: a deletion staged above is no longer a path that `add -u` knows.
    let (linked, tracked): (Vec<OsString>, Vec<OsString>) = find(&["ls-files", "-z", "-m"])?
        .into_iter()
        .partition(|path| under_link(root, Path::new(path)));
    let untracked = find(&["ls-files", "-z", "-o", "--exclude-standard"])?;
    // `-u` takes a tracked file in an ignored folder, which `-A` refuses. Neither is forced, so a
    // file ignored since the listing stays out.
    run_listed(&["add", "-u"], &tracked, root, options)?;
    run_listed(&["add", "-A"], &untracked, root, options)?;
    Ok(linked)
}

/// Whether a parent of `path`, inside `root`, is a symlink.
pub(super) fn under_link(root: &Path, path: &Path) -> bool {
    path.ancestors()
        .skip(1)
        .filter(|parent| !parent.as_os_str().is_empty())
        .any(|parent| {
            root.join(parent)
                .symlink_metadata()
                .is_ok_and(|m| m.file_type().is_symlink())
        })
}

/// Unstage `paths` (relative to the collection `root`) as `git reset -q`; the old name of a
/// staged rename among them is reset too, so the pair separates. Path rules as for [`stage`].
/// An unmerged file is never touched, named or not, since a reset would make git forget the
/// conflict.
/// Outside a repository the error is `Failed`; without git, `Io` of kind `NotFound`.
pub fn unstage(
    root: &Path,
    paths: &[impl AsRef<Path>],
    options: &GitOptions,
) -> Result<(), GitError> {
    let Some(mut specs) = checked(root, paths)? else {
        return Ok(());
    };
    // A staged rename shows as one entry under its new name; resetting only that name would
    // leave the deletion of the old one staged, so the old names join the reset.
    let prefix = match show_prefix(root, options) {
        Ok(prefix) => prefix,
        Err(e) if is_not_a_repo(&e) => {
            return Err(GitError::Failed {
                command: "git rev-parse --show-prefix".to_owned(),
                stderr: "not a git repository".to_owned(),
            });
        }
        Err(e) => return Err(e),
    };
    let current = status(root, &prefix, usize::MAX, options)?;
    for (path, file) in &current.files {
        if let FileStatus::Renamed { from } = file
            && paths.iter().any(|p| {
                let p = p.as_ref();
                p.as_os_str() == "." || path.starts_with(p)
            })
        {
            specs.push(from.clone().into_os_string());
        }
    }
    let left: Vec<PathBuf> = unmerged_paths(root, options)?
        .iter()
        .map(|name| os_path(name))
        .collect();
    if left.is_empty() {
        let mut args: Vec<OsString> = vec!["reset".into(), "-q".into(), "--".into()];
        args.extend(specs);
        return run_write(&args, root, options);
    }
    specs.retain(|spec| !left.contains(&plain(Path::new(spec))));
    let (folders, mut files) = split_wide(specs, &left);
    // Git's settings can hide a staged submodule from the list, so it is asked for by option.
    let list = [
        "diff",
        "--cached",
        "--name-only",
        "--no-renames",
        "--ignore-submodules=none",
        "--relative",
        "-z",
    ];
    files.extend(beside(root, &list, &folders, &left, options)?);
    run_listed(&["reset", "-q"], &files, root, options)
}

/// The pathspecs for `paths` after the root and path checks; `None` when there are none.
fn checked(root: &Path, paths: &[impl AsRef<Path>]) -> Result<Option<Vec<OsString>>, GitError> {
    check_root(root)?;
    for path in paths {
        check_relative(path.as_ref())?;
    }
    if paths.is_empty() {
        return Ok(None);
    }
    Ok(Some(
        paths
            .iter()
            .map(|p| p.as_ref().as_os_str().to_owned())
            .collect(),
    ))
}

/// Lexical check: non-empty, relative, and never leaving the collection.
pub(super) fn check_relative(path: &Path) -> Result<(), GitError> {
    let bad = path.as_os_str().is_empty()
        || path.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        });
    if bad {
        return Err(GitError::Malformed(format!(
            "{} is not a path inside the collection",
            path.display()
        )));
    }
    Ok(())
}

/// One stage or unstage call, under the same time floor as a commit.
pub(super) fn run_write(
    args: &[OsString],
    root: &Path,
    options: &GitOptions,
) -> Result<(), GitError> {
    let options = options.clone().timeout(write_timeout(options.timeout));
    let out = run::git_write(args, &[], root, &options)?;
    if out.status.success() {
        Ok(())
    } else {
        Err(out.failed(args))
    }
}

#[cfg(test)]
mod tests {
    #[cfg_attr(not(unix), allow(unused_imports))]
    use super::{GitOptions, cap_output, stage, unstage, write_timeout};
    use std::time::Duration;

    #[test]
    fn output_joins_trims_and_keeps_the_tail() {
        assert_eq!(cap_output(b"out\n", b"err\n"), "out\n\nerr");
        assert_eq!(cap_output(b"", b"  only err \n"), "only err");
        let long = format!("{}TAIL", "x".repeat(10_000));
        let capped = cap_output(b"", long.as_bytes());
        assert!(capped.len() <= 8192 && capped.ends_with("TAIL"));
        let wide = "\u{e9}".repeat(5_000); // two bytes each
        let capped = cap_output(wide.as_bytes(), b"");
        assert!(capped.len() <= 8192 && capped.chars().all(|c| c == '\u{e9}'));
    }

    #[test]
    fn every_write_gets_at_least_two_minutes() {
        assert_eq!(
            write_timeout(Duration::from_secs(10)),
            Duration::from_secs(120)
        );
        assert_eq!(
            write_timeout(Duration::from_secs(300)),
            Duration::from_secs(300)
        );
    }

    /// Sleeps one second in `add` and `reset`; answers the reads stage and unstage make first,
    /// the rule probes among them, at once.
    #[cfg(unix)]
    const SLOW_WRITE_GIT: &str = r#"#!/bin/sh
case "$*" in
  *rev-parse*) printf '\n' ;;
  *status*) printf '# branch.oid (initial)\000'; printf '# branch.head main\000' ;;
  *" add "*|*" reset "*) sleep 1 ;;
esac
"#;

    #[cfg(unix)]
    #[test]
    fn stage_and_unstage_run_under_the_write_floor() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let git = bin.join("git");
        std::fs::write(&git, SLOW_WRITE_GIT).unwrap();
        std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();
        let options = GitOptions::new()
            .timeout(Duration::from_millis(300))
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()));
        let root = dir.path();
        let r = stage(root, &["a.yml"], &options);
        assert!(r.is_ok(), "stage: {r:?}");
        let r = unstage(root, &["a.yml"], &options);
        assert!(r.is_ok(), "unstage: {r:?}");
    }
}
