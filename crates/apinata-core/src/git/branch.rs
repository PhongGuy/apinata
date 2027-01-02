//! Remotes, fetching and the remote branches of a collection's repository.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::Serialize;

use super::nested;
use super::own_files::{named, path_list, refuse_switch};
use super::rebase::refused;
use super::redact_url;
use super::repo_lock::git_dir;
use super::settle::{self, MoveLock, Waiting};
use super::stream::{CancelFlag, StreamError, git_stream};
use super::submodules;
use super::team_tips;
use super::write::write_timeout;
use super::{
    GitError, GitOptions, busy_message, check_root, head_paths, not_removed_text, run, settle_move,
};

/// A branch on a remote and the local branch that tracks it, if any.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct RemoteBranch {
    /// The remote's name, such as `origin`.
    pub remote: String,
    /// The branch name on that remote.
    pub name: String,
    /// The local branch whose upstream this is.
    pub local: Option<String>,
}

impl RemoteBranch {
    /// A remote branch `remote/name` tracked by `local`.
    pub fn new(
        remote: impl Into<String>,
        name: impl Into<String>,
        local: Option<String>,
    ) -> RemoteBranch {
        RemoteBranch {
            remote: remote.into(),
            name: name.into(),
            local,
        }
    }
}

/// A row of the branch list: a local branch with its upstream, or a remote branch no local
/// branch tracks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Branch {
    /// The local branch, `None` for a remote branch nothing tracks.
    pub local: Option<String>,
    /// The remote branch the local one tracks, or the remote branch of a remote-only row.
    pub upstream: Option<RemoteBranch>,
    /// Whether HEAD is on this local branch.
    pub head: bool,
}

/// Why a fetch did not finish.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum FetchError {
    /// The fetch was cancelled.
    #[error("fetch cancelled")]
    Cancelled,
    /// Another git process holds the repository's lock file at `lock`.
    #[error("{}", busy_message(lock))]
    Busy {
        /// The lock file, such as `.git/HEAD.lock`.
        lock: PathBuf,
    },
    /// Git refused or failed; this is its text.
    #[error("{stderr}")]
    Failed {
        /// Git's error output.
        stderr: String,
    },
    /// Git could not be started or read.
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// Run `git <args>` in `root` and return its stdout, or the failure.
pub(super) fn lines(root: &Path, args: &[&str], opts: &GitOptions) -> Result<String, GitError> {
    let out = run::git(args, root, opts)?;
    if !out.status.success() {
        return Err(out.failed(args));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The names of the repository's remotes, one per `git remote` line.
pub fn remotes(root: &Path, opts: &GitOptions) -> Result<Vec<String>, GitError> {
    check_root(root)?;
    let text = lines(root, &["remote"], opts)?;
    Ok(text.lines().map(str::to_owned).collect())
}

/// Whether git resolves `root` itself as a repository's top level, comparing canonical paths.
pub(crate) fn is_top_level(root: &Path, opts: &GitOptions) -> bool {
    let Ok(text) = lines(root, &["rev-parse", "--show-toplevel"], opts) else {
        return false;
    };
    let top = Path::new(text.trim_end_matches(['\n', '\r']));
    matches!(
        (std::fs::canonicalize(top), std::fs::canonicalize(root)),
        (Ok(top), Ok(root)) if top == root
    )
}

/// The fetch address of `origin` in the repository at `root`; `None` without one.
pub(crate) fn origin_url(root: &Path, opts: &GitOptions) -> Option<String> {
    check_root(root).ok()?;
    let text = lines(root, &["remote", "get-url", "--", "origin"], opts).ok()?;
    Some(text.trim_end_matches(['\n', '\r']).to_owned())
}

/// `git fetch --prune` from `remote`, stopping on `cancel`. Only the name of a configured remote
/// is accepted; anything else is refused without running the fetch.
pub fn fetch(
    root: &Path,
    remote: &str,
    cancel: &CancelFlag,
    opts: &GitOptions,
) -> Result<(), FetchError> {
    fetch_only(root, remote, cancel, opts)?;
    team_tips::fetched(root, remote, opts);
    Ok(())
}

/// [`fetch`] without a note of what the team has now; the caller makes it.
pub(super) fn fetch_only(
    root: &Path,
    remote: &str,
    cancel: &CancelFlag,
    opts: &GitOptions,
) -> Result<(), FetchError> {
    if remote.is_empty() || remote.starts_with('-') {
        return Err(FetchError::Failed {
            stderr: "invalid remote name".to_owned(),
        });
    }
    // Only a configured name: a URL, path or `ext::` command is never handed to git as a remote.
    let configured = remotes(root, opts).map_err(|e| match e {
        GitError::Io(e) => FetchError::Io(e),
        other => FetchError::Failed {
            stderr: redact_url(&other.to_string()),
        },
    })?;
    if !configured.iter().any(|name| name == remote) {
        return Err(FetchError::Failed {
            stderr: format!("{} is not a configured remote", redact_url(remote)),
        });
    }
    match git_stream(
        // Only the named remote is reached: no submodule's own remote and no redirect.
        &[
            "-c",
            "http.followRedirects=false",
            // Git may tidy up right after the fetch. It would forget the tips that this one shows
            // to be removed when they were fetched long ago, before anything could keep them.
            "-c",
            "gc.refs/remotes/*.reflogExpireUnreachable=never",
            "fetch",
            "--prune",
            "--no-recurse-submodules",
            "--",
            remote,
        ],
        root,
        opts,
        cancel,
        &mut |_| {},
    ) {
        Ok(done) if done.success => Ok(()),
        Ok(done) => Err(match run::refused_lock(&done.stderr, root) {
            Some(lock) => FetchError::Busy { lock },
            None => FetchError::Failed {
                stderr: redact_url(&done.stderr),
            },
        }),
        // A git that obeyed TERM released its locks; one killed after the grace may have left one.
        Err(StreamError::Cancelled { killed: true }) => {
            Err(match stale_fetch_lock(root, opts, remote, &configured) {
                Some(lock) => FetchError::Busy { lock },
                None => FetchError::Cancelled,
            })
        }
        Err(StreamError::Cancelled { killed: false }) => Err(FetchError::Cancelled),
        Err(StreamError::Io(e)) => Err(FetchError::Io(e)),
    }
}

/// The first lock a killed fetch from `remote` may have left: a `*.lock` under that remote's
/// ref directory (sorted), then `packed-refs.lock`. Never deleted: whose it is cannot be proven.
fn stale_fetch_lock(
    root: &Path,
    opts: &GitOptions,
    remote: &str,
    configured: &[String],
) -> Option<PathBuf> {
    let names = [
        format!("refs/remotes/{remote}"),
        "packed-refs.lock".to_owned(),
    ];
    let paths = run::git_paths(root, opts, &names)?;
    let [refs, packed] = paths.as_slice() else {
        return None;
    };
    let mut found = Vec::new();
    ref_locks(refs, remote, configured, &mut found);
    found.sort();
    found
        .into_iter()
        .next()
        .or_else(|| packed.exists().then(|| packed.clone()))
}

/// Collect the `*.lock` files under `dir`, the ref directory of remote `name`. A subdirectory
/// that is itself the ref directory of another configured remote (`name/...`) is not this
/// fetch's and is skipped.
fn ref_locks(dir: &Path, name: &str, configured: &[String], found: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let file = entry.file_name().to_string_lossy().into_owned();
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => {
                let nested = format!("{name}/{file}");
                if !configured.contains(&nested) {
                    ref_locks(&entry.path(), &nested, configured, found);
                }
            }
            Ok(_) if file.ends_with(".lock") => found.push(entry.path()),
            _ => {}
        }
    }
}

/// Every remote-tracking branch except `HEAD`, ordered by ref name (so by remote, then branch),
/// each with the local branch that has it as upstream.
pub fn remote_branches(root: &Path, opts: &GitOptions) -> Result<Vec<RemoteBranch>, GitError> {
    check_root(root)?;
    // A local branch with no upstream prints an empty second field and is left out of the map.
    let heads = lines(
        root,
        &[
            "for-each-ref",
            "--format=%(refname)%00%(upstream)",
            "refs/heads",
        ],
        opts,
    )?;
    let tracked: HashMap<&str, &str> = heads
        .lines()
        .filter_map(|l| {
            let (local, upstream) = l.split_once('\0')?;
            Some((upstream, local.strip_prefix("refs/heads/")?))
        })
        .filter(|(upstream, _)| !upstream.is_empty())
        .collect();
    let refs = lines(
        root,
        &["for-each-ref", "--format=%(refname)", "refs/remotes"],
        opts,
    )?;
    // A remote name may hold '/', so the ref is split at the longest configured name that
    // prefixes it, not at the first '/'.
    let mut names = remotes(root, opts)?;
    names.sort_by_key(|n| std::cmp::Reverse(n.len()));
    Ok(refs
        .lines()
        .filter_map(|full| {
            let rest = full.strip_prefix("refs/remotes/")?;
            let (remote, name) = names.iter().find_map(|r| {
                let name = rest.strip_prefix(r.as_str())?.strip_prefix('/')?;
                Some((r.as_str(), name))
            })?;
            (name != "HEAD").then(|| {
                RemoteBranch::new(remote, name, tracked.get(full).map(|l| (*l).to_owned()))
            })
        })
        .collect())
}

/// Every local branch, ordered by name, then every remote branch no local branch tracks (in
/// [`remote_branches`] order). A local branch's upstream is `None` when it tracks nothing, a
/// gone branch or another local branch; `head` marks the branch HEAD is on.
pub fn branches(root: &Path, opts: &GitOptions) -> Result<Vec<Branch>, GitError> {
    let remote = remote_branches(root, opts)?;
    // `%(HEAD)` is `*` on the checked-out branch; a detached or unborn HEAD marks none.
    let heads = lines(
        root,
        &[
            "for-each-ref",
            "--format=%(refname)%00%(upstream)%00%(HEAD)",
            "refs/heads",
        ],
        opts,
    )?;
    let full = |b: &RemoteBranch| format!("refs/remotes/{}/{}", b.remote, b.name);
    let mut rows: Vec<Branch> = heads
        .lines()
        .filter_map(|l| {
            let mut fields = l.split('\0');
            let local = fields.next()?.strip_prefix("refs/heads/")?.to_owned();
            let upstream = fields.next().unwrap_or("");
            Some(Branch {
                local: Some(local),
                upstream: remote.iter().find(|b| full(b) == upstream).cloned(),
                head: fields.next() == Some("*"),
            })
        })
        .collect();
    // A remote branch some local branch tracks is already shown through that branch.
    rows.extend(
        remote
            .into_iter()
            .filter(|b| b.local.is_none())
            .map(|b| Branch {
                local: None,
                upstream: Some(b),
                head: false,
            }),
    );
    Ok(rows)
}

/// Switch to `row`: a local branch is checked out as it is, its upstream untouched; a remote
/// branch nothing tracks goes through [`switch_to_remote`]. Changes to tracked files, a held lock
/// or a branch gone since the listing refuse the switch before git writes anything, and so does an
/// untracked file, ignored or not, that the branch would replace: [`SwitchError::WouldOverwrite`].
/// A git repository of its own that the branch would write into is
/// [`SwitchError::RepositoryInTheWay`], and a submodule that it would replace although that may have
/// commits of the person's is [`SwitchError::SubmoduleInTheWay`]. A switch that stops halfway is
/// undone, by the next call if need be, and a file that could not be removed or written is told in
/// [`Switched::left`].
pub fn switch_branch(
    root: &Path,
    row: &Branch,
    opts: &GitOptions,
) -> Result<Switched, SwitchError> {
    let Some(local) = &row.local else {
        return match &row.upstream {
            Some(upstream) => switch_to_remote(root, upstream, opts),
            None => Err(SwitchError::Failed {
                stderr: "invalid branch".to_owned(),
            }),
        };
    };
    if local.starts_with('-') {
        return Err(SwitchError::Failed {
            stderr: "invalid branch name".to_owned(),
        });
    }
    let passed = ready(root, opts, Untracked::Allow)?;
    let full = local_ref(root, local, opts)?;
    if let Some(lock) = held_lock(root, opts, local, &Mode::Existing) {
        return Err(SwitchError::Busy { lock });
    }
    let done = Switched {
        branch: local.clone(),
        upstream: Upstream::Unchanged,
        left: None,
    };
    let switch = switch_step(local, passed);
    let to = Some(full.as_str());
    run_steps(root, opts, &Mode::Existing, None, to, vec![switch], done)
}

/// The full name of the local branch `local`, which must be there.
fn local_ref(root: &Path, local: &str, opts: &GitOptions) -> Result<String, SwitchError> {
    let full = format!("refs/heads/{local}");
    let text =
        lines(root, &["for-each-ref", "--format=%(refname)", &full], opts).map_err(from_git)?;
    match text.lines().any(|l| l == full) {
        true => Ok(full),
        false => Err(SwitchError::Failed {
            stderr: format!("no local branch named {local}"),
        }),
    }
}

/// Make local branch `name` at HEAD and switch to it. Changes in the working tree and the index
/// come along untouched, and a repository with no commits yet gets `name` as its unborn branch.
/// A name git would not accept as a branch, one starting with `-`, or one already taken is
/// refused, and so is a held lock, all before git writes anything.
pub fn create_branch(root: &Path, name: &str, opts: &GitOptions) -> Result<Switched, SwitchError> {
    let invalid = || SwitchError::Failed {
        stderr: format!("\"{name}\" is not a valid branch name"),
    };
    if name.is_empty() || name.starts_with('-') {
        return Err(invalid());
    }
    check_root(root).map_err(from_git)?;
    // Git expands shorthands such as `@{-1}`, so only a name it echoes back unchanged is literal.
    let args = ["check-ref-format", "--branch", name];
    let checked = run::git(&args, root, opts).map_err(from_git)?;
    if !checked.status.success() || checked.stdout.strip_suffix(b"\n") != Some(name.as_bytes()) {
        return Err(invalid());
    }
    let full = format!("refs/heads/{name}");
    let text =
        lines(root, &["for-each-ref", "--format=%(refname)", &full], opts).map_err(from_git)?;
    if text.lines().any(|l| l == full) {
        return Err(SwitchError::Failed {
            stderr: format!("A branch named {name} already exists"),
        });
    }
    // A new branch at HEAD needs the index, HEAD and its own ref, never the config.
    let names = [
        "index.lock".to_owned(),
        "HEAD.lock".to_owned(),
        format!("{full}.lock"),
    ];
    if let Some(lock) = first_held(root, opts, &names) {
        return Err(SwitchError::Busy { lock });
    }
    let done = Switched {
        branch: name.to_owned(),
        upstream: Upstream::Unchanged,
        left: None,
    };
    let switch = strings(&["switch", "-c", name]);
    // HEAD's commit stays the same, so no file moves.
    run_steps(root, opts, &Mode::Existing, None, None, vec![switch], done)
}

/// A local branch [`delete_branch`] removed: enough to put it back with [`restore_branch`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Deleted {
    /// The branch name.
    pub branch: String,
    /// The full commit id the branch pointed at.
    pub tip: String,
    /// The branch it tracked, such as `origin/main`, if any.
    pub upstream: Option<String>,
    // The `branch.<name>.remote` and `.merge` keys, written back as they were on a restore.
    tracking: Option<(String, String)>,
}

/// Why [`delete_branch`] or [`restore_branch`] did not do it.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum DeleteError {
    /// The branch is the one HEAD is on.
    #[error("You are on this branch; switch to another branch before deleting it")]
    Current,
    /// The branch is checked out in another worktree at `path`.
    #[error("The branch is checked out in the worktree at {}", path.display())]
    Worktree {
        /// The other worktree's folder.
        path: PathBuf,
    },
    /// The branch holds commits on no other branch; `tip` is where it points now, which a
    /// forced delete must name.
    #[error("The branch has commits that are on no other branch")]
    NotMerged {
        /// The branch's full commit id.
        tip: String,
    },
    /// Another git process holds the repository's lock file at `lock`.
    #[error("{}", busy_message(lock))]
    Busy {
        /// The lock file, such as `.git/config.lock`.
        lock: PathBuf,
    },
    /// Git refused or failed; this is its text.
    #[error("{stderr}")]
    Failed {
        /// Git's error output.
        stderr: String,
    },
    /// Git could not be started or read.
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// Delete local branch `name`. The branch HEAD is on, one checked out in another worktree, a
/// name starting with `-`, a missing branch and a held lock are refused before git writes. A
/// branch with commits on no other branch is refused as [`DeleteError::NotMerged`] unless
/// `force` names its current tip, so a branch that moved after that warning is never forced.
pub fn delete_branch(
    root: &Path,
    name: &str,
    force: Option<&str>,
    opts: &GitOptions,
) -> Result<Deleted, DeleteError> {
    if name.is_empty() || name.starts_with('-') {
        return Err(DeleteError::Failed {
            stderr: format!("\"{name}\" is not a valid branch name"),
        });
    }
    check_root(root).map_err(delete_from_git)?;
    let full = format!("refs/heads/{name}");
    let format = "--format=%(refname)%00%(objectname)%00%(upstream:short)";
    let text = lines(root, &["for-each-ref", format, &full], opts).map_err(delete_from_git)?;
    let Some((tip, upstream)) = text.lines().find_map(|l| {
        let mut fields = l.split('\0');
        (fields.next() == Some(full.as_str())).then(|| {
            let tip = fields.next().unwrap_or("").to_owned();
            let upstream = fields.next().filter(|u| !u.is_empty()).map(str::to_owned);
            (tip, upstream)
        })
    }) else {
        return Err(DeleteError::Failed {
            stderr: format!("no local branch named {name}"),
        });
    };
    if current_head(root, opts).as_deref() == Some(full.as_str()) {
        return Err(DeleteError::Current);
    }
    if let Some(path) = worktree_of(root, opts, &full) {
        return Err(DeleteError::Worktree { path });
    }
    let names = [format!("{full}.lock"), "config.lock".to_owned()];
    if let Some(lock) = first_held(root, opts, &names) {
        return Err(DeleteError::Busy { lock });
    }
    let tracking = tracking_keys(root, opts, name);
    let deleted = Deleted {
        branch: name.to_owned(),
        tip: tip.clone(),
        upstream,
        tracking,
    };
    // The safe delete runs first; only a refused one whose tip is the confirmed one is forced.
    match branch_delete(root, opts, "-d", name) {
        Ok(()) => return Ok(deleted),
        Err(DeleteError::NotMerged { .. }) if force == Some(tip.as_str()) => {}
        Err(DeleteError::NotMerged { .. }) => return Err(DeleteError::NotMerged { tip }),
        Err(e) => return Err(e),
    }
    branch_delete(root, opts, "-D", name).map(|()| deleted)
}

/// Put back a branch [`delete_branch`] removed, at the same commit and with the same upstream.
/// A name taken since is refused.
pub fn restore_branch(
    root: &Path,
    deleted: &Deleted,
    opts: &GitOptions,
) -> Result<(), DeleteError> {
    let name = deleted.branch.as_str();
    check_root(root).map_err(delete_from_git)?;
    // An empty old value makes the ref update fail when the name was taken meanwhile.
    let full = format!("refs/heads/{name}");
    let message = "branch: restored after delete";
    let args = ["update-ref", "-m", message, &full, &deleted.tip, ""];
    git_write(root, opts, &args).map_err(|e| match e {
        DeleteError::Failed { .. } if branch_exists(root, opts, &full) => DeleteError::Failed {
            stderr: format!("A branch named {name} already exists"),
        },
        e => e,
    })?;
    if let Some((remote, merge)) = &deleted.tracking {
        for (key, value) in [("remote", remote), ("merge", merge)] {
            let key = format!("branch.{name}.{key}");
            git_write(root, opts, &["config", "--local", &key, value])?;
        }
    }
    Ok(())
}

fn branch_exists(root: &Path, opts: &GitOptions, full: &str) -> bool {
    lines(root, &["for-each-ref", "--format=%(refname)", full], opts)
        .is_ok_and(|text| text.lines().any(|l| l == full))
}

/// The folder of a worktree other than this one that has `full` checked out.
fn worktree_of(root: &Path, opts: &GitOptions, full: &str) -> Option<PathBuf> {
    let text = lines(root, &["worktree", "list", "--porcelain"], opts).ok()?;
    let mut path = None;
    for line in text.lines() {
        if let Some(p) = line.strip_prefix("worktree ") {
            path = Some(PathBuf::from(p));
        } else if line.strip_prefix("branch ") == Some(full) {
            return path;
        }
    }
    None
}

/// The branch's `remote` and `merge` config keys, when both are set.
fn tracking_keys(root: &Path, opts: &GitOptions, name: &str) -> Option<(String, String)> {
    let get = |key: &str| {
        let key = format!("branch.{name}.{key}");
        lines(root, &["config", "--local", "--get", &key], opts)
            .ok()
            .map(|v| v.trim_end_matches('\n').to_owned())
    };
    Some((get("remote")?, get("merge")?))
}

/// Run `git branch <flag> -- name`, reading git's refusal into its kind.
fn branch_delete(
    root: &Path,
    opts: &GitOptions,
    flag: &str,
    name: &str,
) -> Result<(), DeleteError> {
    git_write(root, opts, &["branch", flag, "--", name])
}

/// Run one short git write. Every git call runs under `LC_ALL=C`, so its refusals read the
/// same everywhere: an unmerged branch, a branch another worktree holds, or a held lock.
fn git_write(root: &Path, opts: &GitOptions, args: &[&str]) -> Result<(), DeleteError> {
    let out = run::git(args, root, opts).map_err(delete_from_git)?;
    if out.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    if stderr.contains("is not fully merged") {
        return Err(DeleteError::NotMerged { tip: String::new() });
    }
    if let Some(path) = worktree_in(&stderr) {
        return Err(DeleteError::Worktree { path });
    }
    Err(match run::refused_lock(&stderr, root) {
        Some(lock) => DeleteError::Busy { lock },
        None => DeleteError::Failed {
            stderr: redact_url(stderr.trim()),
        },
    })
}

/// The worktree folder in git's refusal to delete a branch checked out there.
fn worktree_in(stderr: &str) -> Option<PathBuf> {
    let (_, rest) = stderr
        .split_once("used by worktree at '")
        .or_else(|| stderr.split_once("checked out at '"))?;
    let (path, _) = rest.split_once('\'')?;
    Some(PathBuf::from(path))
}

/// A [`GitError`] as a delete error: I/O and a held lock keep their kind.
fn delete_from_git(e: GitError) -> DeleteError {
    match e {
        GitError::Io(e) => DeleteError::Io(e),
        GitError::Busy { lock } => DeleteError::Busy { lock },
        other => DeleteError::Failed {
            stderr: redact_url(&other.to_string()),
        },
    }
}

/// Whether [`ready`] lets untracked files through. A switch does, since git carries them over
/// and refuses one it would overwrite; a pull, rebase or squash does not, except for git
/// repositories of their own, which no commit here would take.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Untracked {
    Allow,
    Refuse,
}

/// The checks every switch, pull, rebase and squash makes first, after undoing a pull that
/// was cut off: `root` is in a repository and nothing in it changed, untracked files aside when
/// `untracked` allows them. An untracked folder that is a git repository of its own is no change
/// either; whether the move would write into it is the caller's to check. Nor is a submodule that
/// the person didn't move: the move leaves its folder alone. Porcelain v1 reports the
/// whole repository, so a change outside `root` also counts. An `add -N` path gone from disk and
/// missing from `HEAD` is no change: git switches over it, and refuses in its own words if the
/// target holds that path. A staged new file gone from disk (`AD`) is a change with a row in the
/// status, so it counts. Returns whether it passed over a submodule that git shows as changed.
pub(super) fn ready(
    root: &Path,
    opts: &GitOptions,
    untracked: Untracked,
) -> Result<bool, SwitchError> {
    check_root(root).map_err(from_git)?;
    // A pull cut off halfway would show here as the user's own changes.
    settle_move(root, opts).map_err(from_git)?;
    let mut args = vec!["status", "--porcelain=v1", "-z"];
    // The user may have told `status` to hide new files, which a reset would still replace.
    if untracked == Untracked::Refuse {
        args.push("--untracked-files=normal");
    }
    let status = run::git(&args, root, opts).map_err(from_git)?;
    if !status.status.success() {
        return Err(from_git(status.failed(&args)));
    }
    // Only ` D` can be excused, so any other entry ends the scan before a rename's second field.
    let mut gone: Vec<&[u8]> = Vec::new();
    let (mut folders, mut submodules) = (false, Vec::new());
    for entry in status.stdout.split(|&b| b == 0).filter(|e| !e.is_empty()) {
        if untracked == Untracked::Allow && entry.starts_with(b"?? ") {
            continue;
        }
        if new_folder(entry) {
            folders = true;
            continue;
        }
        if let Some(path) = submodules::changed(entry, root) {
            submodules.push(path);
            continue;
        }
        gone.push(entry.strip_prefix(b" D ").ok_or(SwitchError::Dirty)?);
    }
    // A folder of new files looks the same in the status.
    if folders && !nested::only_repositories(root, opts).map_err(from_git)? {
        return Err(SwitchError::Dirty);
    }
    if !gone.is_empty() {
        let born = ["rev-parse", "--verify", "-q", "HEAD"];
        let born = run::git(&born, root, opts).map_err(from_git)?;
        let in_head = match born.status.success() {
            true => head_paths(root, opts).ok_or(SwitchError::Dirty)?,
            false => HashSet::new(),
        };
        if gone.iter().any(|path| in_head.contains(*path)) {
            return Err(SwitchError::Dirty);
        }
    }
    match submodules::none_moved(&submodules, root, opts).map_err(from_git)? {
        true => Ok(!submodules.is_empty()),
        false => Err(SwitchError::Dirty),
    }
}

/// Whether `entry` of a porcelain v1 status is an untracked folder.
pub(super) fn new_folder(entry: &[u8]) -> bool {
    entry.starts_with(b"?? ") && entry.ends_with(b"/")
}

/// Why [`switch_branch`] or [`switch_to_remote`] did not switch.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SwitchError {
    /// The working tree has staged or unstaged changes (untracked files do not block a switch).
    #[error("commit or discard your changes before switching branches")]
    Dirty,
    /// Git refused because the switch would overwrite these untracked files, named relative to
    /// the repository's top folder. Nothing was changed.
    #[error("{}", overwrite_message(paths))]
    WouldOverwrite {
        /// The untracked files in the way, ignored ones included; for a folder that a file would
        /// replace, the first untracked file in it.
        paths: Vec<String>,
    },
    /// The move would put files or a submodule into this folder, which is a git repository of its
    /// own and not that submodule's copy; nothing was changed.
    #[error("{}", nested::in_the_way_text("the branch", path, *submodule, *tracked))]
    RepositoryInTheWay {
        /// Relative to the repository's top folder.
        path: String,
        /// Whether a submodule would come to the folder itself, not files below it.
        submodule: bool,
        /// Whether git tracks files in the folder, so that only its `.git` has to leave.
        tracked: bool,
    },
    /// The move would put files in the place of this submodule or into its folder, and that, or a
    /// submodule inside it, may have commits that the branch's version lacks; nothing was changed.
    #[error("{}", nested::submodule_in_the_way_text("the branch", path))]
    SubmoduleInTheWay {
        /// Relative to the repository's top folder.
        path: String,
    },
    /// Another git process holds the repository's lock file at `lock`.
    #[error("{}", busy_message(lock))]
    Busy {
        /// The lock file, such as `.git/HEAD.lock`.
        lock: PathBuf,
    },
    /// A pull or a branch switch is done, but an old file could not be removed here; nothing was
    /// changed.
    #[error("{}", not_removed_text(path, why))]
    NotRemoved {
        /// The file, relative to the repository's top folder.
        path: String,
        /// What the system or git said about it.
        why: String,
    },
    /// Git refused or failed; this is its text.
    #[error("{stderr}")]
    Failed {
        /// Git's error output.
        stderr: String,
    },
    /// Git could not be started or read.
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// A plain sentence naming the untracked files in a switch's way, the first few of a long list.
fn overwrite_message(paths: &[String]) -> String {
    if let [one] = paths {
        return format!(
            "Switching would overwrite the untracked file {one}. Move it, then switch again."
        );
    }
    let list = path_list(paths);
    format!(
        "Switching would overwrite these untracked files: {list}. Move them, then switch again."
    )
}

/// The paths git lists when it refuses a switch over untracked files, `None` for any other
/// refusal: folders that a file would replace, then files. Its wording is fixed because every git
/// call runs under `LC_ALL=C`.
fn overwritten(stderr: &str) -> Option<Vec<String>> {
    const HEADERS: [&str; 2] = [
        "Updating the following directories would lose untracked files in them:",
        "untracked working tree files would be overwritten by",
    ];
    let mut paths = Vec::new();
    let mut listing = false;
    for line in stderr.lines() {
        match line.strip_prefix('\t') {
            Some(path) if listing => paths.push(path.to_owned()),
            _ => listing = HEADERS.iter().any(|header| line.contains(header)),
        }
    }
    (!paths.is_empty()).then_some(paths)
}

/// The local branch a switch landed on and what became of its upstream.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Switched {
    /// The local branch now checked out.
    pub branch: String,
    /// How that branch relates to the picked remote branch.
    pub upstream: Upstream,
    /// Names files that could not be removed or written here and says what to do.
    pub left: Option<String>,
}

/// What a switch did to the upstream of the local branch it landed on.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Upstream {
    /// The branch is new and tracks the picked remote branch.
    Created,
    /// The branch already tracked the picked remote branch.
    Kept,
    /// The branch tracked nothing and now tracks the picked remote branch.
    Set,
    /// The branch tracks another branch, `upstream` (such as `upstream/main`), left unchanged.
    Other {
        /// The short name of the branch it tracks.
        upstream: String,
    },
    /// A local branch was picked or made; its upstream was not touched.
    Unchanged,
}

/// Switch to `branch`: its tracking local branch if one exists, else a same-named local branch
/// (given the upstream when it has none, left as is when it tracks another), else a new local
/// branch that tracks it. Any staged or unstaged change anywhere in the repository refuses the
/// switch, and so does a held lock before git writes anything; untracked files, ignored ones
/// included, are carried over unless the branch holds one of them. A step that fails undoes what
/// this call made, so a refused switch leaves no branch or upstream behind; nothing is stashed,
/// forced or reset.
pub fn switch_to_remote(
    root: &Path,
    branch: &RemoteBranch,
    opts: &GitOptions,
) -> Result<Switched, SwitchError> {
    let failed = |stderr: &str| SwitchError::Failed {
        stderr: stderr.to_owned(),
    };
    let local_dash = branch.local.as_deref().is_some_and(|l| l.starts_with('-'));
    if branch.name.starts_with('-') || branch.remote.starts_with('-') || local_dash {
        return Err(failed("invalid branch name"));
    }
    let passed = ready(root, opts, Untracked::Allow)?;
    let (local, mode) = plan(root, branch, opts)?;
    // Git rewrites the tree before it notices a held HEAD.lock, so locks are checked up front.
    if let Some(lock) = held_lock(root, opts, &local, &mode) {
        return Err(SwitchError::Busy { lock });
    }
    let target = format!("{}/{}", branch.remote, branch.name);
    let tip = match mode {
        // A remote branch that is gone is the reason to give, whatever is in the way.
        Mode::Create | Mode::SetUpstream => {
            let commit = format!("refs/remotes/{target}^{{commit}}");
            Some(lines(root, &["rev-parse", "--verify", &commit], opts).map_err(from_git)?)
        }
        _ => None,
    };
    let to = match (&mode, &tip) {
        (Mode::Create, Some(tip)) => tip.trim().to_owned(),
        _ => format!("refs/heads/{local}"),
    };
    let switch = switch_step(&local, passed);
    let set_upstream = vec![
        "branch".to_owned(),
        format!("--set-upstream-to={target}"),
        "--".to_owned(),
        local.clone(),
    ];
    let steps = match mode {
        Mode::Existing | Mode::Other(_) => vec![switch],
        Mode::SetUpstream => vec![set_upstream, switch],
        // Made at the commit that is checked: by its name the remote branch may be newer by then.
        Mode::Create => vec![
            strings(&["branch", "--no-track", "--", &local, &to]),
            set_upstream,
            switch,
        ],
    };
    let upstream = match &mode {
        Mode::Existing => Upstream::Kept,
        Mode::SetUpstream => Upstream::Set,
        Mode::Create => Upstream::Created,
        Mode::Other(upstream) => Upstream::Other {
            upstream: upstream.clone(),
        },
    };
    let done = Switched {
        branch: local,
        upstream,
        left: None,
    };
    run_steps(root, opts, &mode, tip.as_deref(), Some(&to), steps, done)
}

/// What a switch starts from and goes to, as it was when it was checked.
struct Ends {
    /// The branch HEAD is on; `None` when it is detached.
    before: Option<String>,
    /// HEAD's commit; `None` before the first one.
    local: Option<String>,
    /// The full name of the branch to switch to, and its commit.
    onto: String,
    target: String,
}

impl Ends {
    /// An error when HEAD or the branch to switch to is not where it was.
    fn stand(&self, at: &Path, opts: &GitOptions) -> Result<(), SwitchError> {
        let failed = |stderr: String| Err(SwitchError::Failed { stderr });
        let id = |name: &str| settle::full_id(at, name, opts).map_err(from_git);
        if id("HEAD")? != self.local || current_head(at, opts) != self.before {
            return failed(
                "Another program switched or committed meanwhile. This switch changed no file. \
                 Try again."
                    .to_owned(),
            );
        }
        if id(&self.onto)?.as_deref() != Some(self.target.as_str()) {
            let name = self.name();
            return failed(format!(
                "Another program changed or deleted the branch {name} meanwhile. No file was \
                 changed. Try again."
            ));
        }
        Ok(())
    }

    /// The name of the branch to switch to.
    fn name(&self) -> &str {
        self.onto.strip_prefix("refs/heads/").unwrap_or(&self.onto)
    }

    /// The commit that this switch took HEAD to, where `earlier` is HEAD's reflog from before it. Not
    /// HEAD itself, since a hook or another program can commit or switch right after, and a file
    /// that this takes out of git is no old one. `None` when nobody can tell.
    fn landed(&self, top: &Path, earlier: Option<&[String]>, opts: &GitOptions) -> Option<String> {
        let now = reflog(top, opts);
        let (Some(earlier), Some(now)) = (earlier, now.filter(|now| Some(&now[..]) != earlier))
        else {
            // Nothing is written down, so all that is left is that HEAD is where it should be.
            let head = settle::full_id(top, "HEAD", opts).ok().flatten();
            return head.filter(|head| *head == self.target);
        };
        // The newest come first. The oldest new one is ours if it also says so.
        let (new, old) = now.split_at_checked(now.len().checked_sub(earlier.len())?)?;
        let (commit, words) = new.last().filter(|_| old == earlier)?.split_once(' ')?;
        let from = match &self.before {
            Some(before) => before.strip_prefix("refs/heads/").unwrap_or(before),
            None => self.local.as_deref()?,
        };
        let said = format!("}} checkout: moving from {from} to {}", self.name());
        words.ends_with(&said).then(|| commit.to_owned())
    }

    /// The files that git did not write, as git's paths. By HEAD's own commit: a hook may have gone
    /// on, and a commit would change what is there now.
    fn unwritten(
        &self,
        top: &Path,
        lock: &MoveLock,
        opts: &GitOptions,
    ) -> Result<Vec<Vec<u8>>, String> {
        match (settle::full_id(top, "HEAD", opts), &self.local) {
            (Ok(Some(head)), Some(local)) => settle::unwritten(top, lock, local, &head, opts),
            _ => Err("git finds no commit at HEAD".to_owned()),
        }
    }

    /// What [`Switched::left`] says about the files of [`Ends::unwritten`] when no record holds
    /// commits up for them, so the text has to. `None` as `files` means that git could not say.
    fn missed(&self, files: Option<&[Vec<u8>]>) -> Option<String> {
        let name = self.name();
        match files {
            Some([]) => None,
            Some(files) => Some(format!(
                "The switch to {name} is done, but git could not write {} here. Don't commit yet, \
                 or its old state goes into the version you have checked out. Close programs \
                 that use the file, and check that its folder is writable and that the disk has \
                 space. Then run git restore on it.",
                settle::shown_list(files)
            )),
            None => Some(format!(
                "The switch to {name} is done, but git could not say whether it wrote every file \
                 here. Don't commit yet. Compare the changed files with the last commit first."
            )),
        }
    }

    /// Write the files of [`Ends::unwritten`] now that they are on record, and return what
    /// [`Switched::left`] says about those that still wait.
    fn write_rest(
        &self,
        top: &Path,
        files: Option<&[Vec<u8>]>,
        opts: &GitOptions,
    ) -> Option<String> {
        let name = self.name();
        let (moving, old) = match settle::settle_each(top, opts) {
            Ok(waits) => (waits.moving, waits.old),
            Err(e) => (Some(Waiting::unseen(e, files.map(<[_]>::to_vec))), None),
        };
        let Some(waiting) = moving else {
            return old.map(|e| match e {
                GitError::NotRemoved { path, why } => not_removed_text(&path, &why),
                e => format!(
                    "The switch to {name} is done, and every file of it is written. Apinata still \
                     has to clear away old files, and commits, pulls and switches wait until that is \
                     done. {}",
                    redact_url(&e.to_string())
                ),
            });
        };
        let (state, until) = match waiting.files.as_deref() {
            Some([]) => (
                "Apinata still has to finish it here".to_owned(),
                "that is done",
            ),
            Some(files) => (
                format!("{}: {}", settle::NOT_WRITTEN, settle::shown_list(files)),
                "that is done",
            ),
            None => (
                "git could not say whether every file was written here".to_owned(),
                "Apinata has checked",
            ),
        };
        let text = format!(
            "The switch to {name} is done, but {state}. Commits, pulls and switches wait until \
             {until}. {}",
            waiting.reason()
        );
        let old = match old {
            Some(GitError::NotRemoved { path, why }) => Some(not_removed_text(&path, &why)),
            _ => None,
        };
        joined(Some(text), old)
    }

    /// What [`Switched::left`] says when nobody can tell which commit the switch went to. Such
    /// files are only named: no record holds commits up for them.
    fn unsure(&self, top: &Path, opts: &GitOptions) -> Option<String> {
        let (name, files) = (
            self.name(),
            settle::still_here(top, self.local.as_deref()?, opts),
        );
        match files {
            Ok(files) if files.is_empty() => None,
            Ok(files) => Some(format!(
                "The switch to {name} is done. Not in the version you have checked out, but still \
                 here: {}. Apinata can't tell whether that is old or kept on purpose. Look before \
                 you commit, and delete what is old.",
                path_list(&files)
            )),
            Err(_) => Some(format!(
                "The switch to {name} is done, but git could not say whether old files are still \
                 here. \
                 Look at the new files before you commit, and delete what is old."
            )),
        }
    }
}

/// Both texts of [`Switched::left`], one after the other.
fn joined(missed: Option<String>, old: Option<String>) -> Option<String> {
    match (missed, old) {
        (Some(missed), Some(old)) => Some(format!("{missed} {old}")),
        (missed, old) => missed.or(old),
    }
}

/// A switch whose files move, checked and holding the lock of every move, but not recorded yet.
struct Recorded {
    lock: MoveLock,
    /// Where git runs once files move, since the new branch may lack the folder of the collection.
    top: PathBuf,
    /// HEAD's commit before the switch.
    local: String,
    /// Where the files lie that the new branch does not have.
    gone: Vec<PathBuf>,
    /// Whether git must leave the folders of submodules alone.
    alone: bool,
}

impl Recorded {
    /// Check the switch between `ends` without changing anything. `None` when there is nothing to
    /// record: before the first commit, or when HEAD is at the target already.
    fn begin(root: &Path, ends: &Ends, opts: &GitOptions) -> Result<Option<Self>, SwitchError> {
        let failed = |stderr: String| SwitchError::Failed { stderr };
        let target = ends.target.as_str();
        let Some(local) = ends.local.clone().filter(|local| local != target) else {
            return Ok(None);
        };
        let dir =
            git_dir(root, opts).ok_or_else(|| failed("git did not name its folder".to_owned()))?;
        let lock = settle::take_lock(dir).map_err(failed)?;
        // The caller has settled, so this record is another window's.
        if settle::waiting(root, opts).map_err(from_git)? {
            return Err(failed(settle::BUSY.to_owned()));
        }
        let top = settle::top_folder(root, opts).map_err(from_git)?;
        let gone = settle::prove(root, &lock, &local, target, opts);
        let gone = gone.map_err(|e| failed(redact_url(&e)))?;
        // After the slow check, since git replaces some of these files without a word.
        let alone = refuse_switch(root, target, opts)?;
        Ok(Some(Self {
            lock,
            top,
            local,
            gone,
            alone,
        }))
    }

    /// Record the move, run the switch `step` between `ends`, and close or undo the move. Returns
    /// what [`Switched::left`] says; after an error HEAD did not come to the new branch.
    fn switch(
        self,
        root: &Path,
        step: &[String],
        ends: &Ends,
        opts: &GitOptions,
    ) -> Result<Option<String>, SwitchError> {
        let Self {
            lock,
            top,
            local,
            gone,
            alone,
        } = self;
        let target = ends.target.as_str();
        let careful = alone.then(|| switch_step(ends.name(), true));
        let step = careful.as_deref().unwrap_or(step);
        let id = settle::make_ref(&top, &local, target, opts).map_err(from_git)?;
        let forget = || drop(settle::drop_ref(&top, settle::MOVE_REF, &id, opts));
        // Before the look at both ends, so that nothing gets in between unseen.
        let earlier = reflog(&top, opts);
        // The record is of no use to a switch between other commits.
        if let Err(e) = ends.stand(&top, opts) {
            forget();
            return Err(e);
        }
        // Each line is looked at as it comes, since only the last ones are kept.
        let mut refusal = false;
        let run = write_step(root, step, opts, &mut |line| refusal |= refused(line));
        // Asked before the refusal: a hook, which can print anything, runs once HEAD has moved.
        let onto = Some(&ends.onto);
        let there = || ends.before.as_ref() != onto && current_head(&top, opts).as_ref() == onto;
        let Err(e) = run.or_else(|e| if there() { Ok(()) } else { Err(e) }) else {
            // Never undone from here on. What this can't close the next settling call does.
            // Git reads the branch by itself, so it may have gone to a commit nobody checked.
            let landed = ends.landed(&top, earlier.as_deref(), opts);
            // Asked first, since closing the move can take old files away.
            let files = ends.unwritten(&top, &lock, opts);
            if let Err(e) = &files {
                tracing::warn!(error = %redact_url(e), "the files of a switch could not be checked");
            }
            let files = files.as_deref().ok();
            if files.is_none_or(|files| !files.is_empty()) {
                let moved = (local.as_str(), landed.as_deref());
                match settle::turn_round(&top, &lock, &id, moved, files, opts) {
                    Ok(()) => {
                        drop(lock);
                        let rest = ends.write_rest(&top, files, opts);
                        // Without the commit that the switch went to nobody knows what is old.
                        let old = match landed {
                            Some(_) => None,
                            None => ends.unsure(&top, opts),
                        };
                        return Ok(joined(rest, old));
                    }
                    Err(e) => {
                        let e = redact_url(&e.to_string());
                        tracing::warn!(error = %e, "the files of a switch could not be recorded");
                    }
                }
            }
            let missed = ends.missed(files);
            let _ = match landed {
                Some(there) if there != target => {
                    settle::moved_elsewhere(&top, &lock, &id, &local, &there, opts)
                }
                Some(_) => settle::moved(&top, &lock, &id, (&local, target), &gone, opts),
                // A record of the wrong commit could remove a file that somebody keeps.
                None => {
                    forget();
                    return Ok(joined(missed, ends.unsure(&top, opts)));
                }
            };
            drop(lock);
            let old = match settle_move(&top, opts) {
                Err(GitError::NotRemoved { path, why }) => Some(not_removed_text(&path, &why)),
                _ => None,
            };
            return Ok(joined(missed, old));
        };
        if refusal {
            // No file was touched, so one that looks half written is the person's own.
            forget();
        } else {
            // An undo that fails keeps the ref, and the next call repeats it; git's error says why.
            let _ = settle::finish(&top, &lock, &id, &local, target, opts);
        }
        Err(e)
    }
}

/// Run the planned write steps in order and report `done` once they all succeed. A failing step
/// that still left HEAD on the new branch counts as switched; otherwise what this call made is
/// undone (see [`roll_back`]) and the step's error is returned. `to` is the full ref or commit that
/// the switch goes to, and makes it a recorded move; without it no file may move.
fn run_steps(
    root: &Path,
    opts: &GitOptions,
    mode: &Mode,
    tip: Option<&str>,
    to: Option<&str>,
    steps: Vec<Vec<String>>,
    mut done: Switched,
) -> Result<Switched, SwitchError> {
    let opts = &opts.clone().timeout(write_timeout(opts.timeout));
    let local = done.branch.as_str();
    let onto = format!("refs/heads/{local}");
    let before = current_head(root, opts);
    let ends = match to {
        Some(to) => {
            let commit = format!("{to}^{{commit}}");
            let id = lines(root, &["rev-parse", "--verify", &commit], opts).map_err(from_git)?;
            Some(Ends {
                before: before.clone(),
                local: settle::full_id(root, "HEAD", opts).map_err(from_git)?,
                onto: onto.clone(),
                target: id.trim().to_owned(),
            })
        }
        None => None,
    };
    let mut moving = match &ends {
        Some(ends) => Recorded::begin(root, ends, opts)?,
        None => None,
    };
    let recorded = moving.is_some();
    let top = moving.as_ref().map(|moving| moving.top.clone());
    let at = top.as_deref().unwrap_or(root);
    for step in steps {
        let ends = ends.as_ref().filter(|_| step[0] == SWITCH);
        let stepped = match (ends, moving.take_if(|_| ends.is_some())) {
            (Some(ends), Some(moving)) => moving.switch(root, &step, ends, opts),
            // Without a record no file may move, so both ends must still be the same commit.
            (Some(ends), None) => ends
                .stand(root, opts)
                .and_then(|()| write_step(root, &step, opts, &mut |_| {}))
                .map(|()| None),
            (None, _) => write_step(root, &step, opts, &mut |_| {}).map(|()| None),
        };
        let e = match stepped {
            Ok(left) => {
                done.left = left;
                continue;
            }
            Err(e) => e,
        };
        // A git that moved HEAD and then failed (a post-checkout hook, say) did switch. A recorded
        // switch has looked at that itself.
        let head = current_head(at, opts);
        let on_local = head.as_deref() == Some(onto.as_str());
        if !recorded && on_local && head != before {
            return Ok(done);
        }
        // A branch step refused because the branch exists means another process made it
        // after the plan; it is not this call's to undo.
        let theirs = step[0] == "branch"
            && matches!(&e, SwitchError::Failed { stderr } if stderr.contains("already exists"));
        if !on_local && !theirs {
            roll_back(at, opts, mode, local, tip);
        }
        return Err(e);
    }
    Ok(done)
}

/// How a switch reaches its local branch.
enum Mode {
    /// The branch exists and tracks the picked one (or is the caller's tracking branch).
    Existing,
    /// The branch exists with no upstream and gets the picked one.
    SetUpstream,
    /// The branch exists and tracks this other branch, which stays.
    Other(String),
    /// No such branch; a new one is made to track the picked one.
    Create,
}

const SWITCH: &str = "switch";

/// The step that switches to the branch `local`. With `alone` git must not move the folders of
/// submodules along, as a setting may ask for: where one is changed, or has a copy here already, that
/// would take a commit or an edit of the person's out of sight.
fn switch_step(local: &str, alone: bool) -> Vec<String> {
    let alone: &[&str] = if alone {
        &["--no-recurse-submodules"]
    } else {
        &[]
    };
    strings(&[&[SWITCH, KEEP_IGNORED], alone, &["--", local]].concat())
}

/// Without it, git replaces an ignored file that the branch holds and says nothing.
const KEEP_IGNORED: &str = "--no-overwrite-ignore";

/// The local branch the switch lands on and how, read fresh from the repository unless the
/// caller already named the tracking branch.
fn plan(
    root: &Path,
    branch: &RemoteBranch,
    opts: &GitOptions,
) -> Result<(String, Mode), SwitchError> {
    if let Some(local) = &branch.local {
        local_ref(root, local, opts)?;
        return Ok((local.clone(), Mode::Existing));
    }
    let full = format!("refs/heads/{}", branch.name);
    let format = "--format=%(refname)%00%(upstream)%00%(upstream:short)";
    let text = lines(root, &["for-each-ref", format, &full], opts).map_err(from_git)?;
    // The pattern also matches refs below `full`, so only the exact refname counts.
    let found = text.lines().find_map(|l| {
        let mut fields = l.split('\0');
        (fields.next()? == full).then(|| {
            let upstream = fields.next().unwrap_or("").to_owned();
            (upstream, fields.next().unwrap_or("").to_owned())
        })
    });
    let tracked = format!("refs/remotes/{}/{}", branch.remote, branch.name);
    let mode = match found {
        None => Mode::Create,
        Some((upstream, _)) if upstream == tracked => Mode::Existing,
        Some((upstream, _)) if upstream.is_empty() => Mode::SetUpstream,
        Some((_, short)) => Mode::Other(short),
    };
    Ok((branch.name.clone(), mode))
}

/// The first held lock the planned steps would need: the index and HEAD always, the config when
/// an upstream is written, and the new branch's ref when one is made. `None` when none is held or
/// the lookup fails; a refusal from git still reports a lock then.
fn held_lock(root: &Path, opts: &GitOptions, local: &str, mode: &Mode) -> Option<PathBuf> {
    let mut names = vec!["index.lock".to_owned(), "HEAD.lock".to_owned()];
    if matches!(mode, Mode::Create | Mode::SetUpstream) {
        names.push("config.lock".to_owned());
    }
    if matches!(mode, Mode::Create) {
        names.push(format!("refs/heads/{local}.lock"));
    }
    first_held(root, opts, &names)
}

/// The first of the git-dir lock files `names` that exists, `None` when none does or the
/// lookup fails.
fn first_held(root: &Path, opts: &GitOptions, names: &[String]) -> Option<PathBuf> {
    run::git_paths(root, opts, names)?
        .into_iter()
        .find(|lock| lock.exists())
}

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|a| (*a).to_owned()).collect()
}

/// The ref HEAD points at, `None` when detached or unreadable.
fn current_head(root: &Path, opts: &GitOptions) -> Option<String> {
    let out = run::git(&["symbolic-ref", "-q", "HEAD"], root, opts).ok()?;
    out.status.success().then(|| {
        String::from_utf8_lossy(&out.stdout)
            .trim_end_matches('\n')
            .to_owned()
    })
}

/// HEAD's reflog, the newest entry first: in each line the commit, the time and git's words. Empty
/// without a reflog, and `None` when git can't read it.
fn reflog(top: &Path, opts: &GitOptions) -> Option<Vec<String>> {
    let args = [
        "log",
        "--walk-reflogs",
        "--no-show-signature",
        "--date=raw",
        "--format=%H %gd %gs",
        "HEAD",
        "--",
    ];
    let text = lines(top, &args, opts).ok()?;
    Some(text.lines().map(str::to_owned).collect())
}

/// Run one write step: the switch streams, so a long checkout has no time limit, while the
/// branch edits are short calls. A refusal naming a lock is `Busy`. `on_line` gets each line of the
/// switch's error output.
fn write_step(
    root: &Path,
    args: &[String],
    opts: &GitOptions,
    on_line: &mut dyn FnMut(&str),
) -> Result<(), SwitchError> {
    let error = |stderr: &str| match run::refused_lock(stderr, root) {
        Some(lock) => SwitchError::Busy { lock },
        None => SwitchError::Failed {
            stderr: redact_url(stderr.trim()),
        },
    };
    if args.first().is_some_and(|a| a == SWITCH) {
        return match git_stream(args, root, opts, &CancelFlag::new(), on_line) {
            Ok(done) if done.success => Ok(()),
            Ok(done) => Err(match overwritten(&done.stderr) {
                Some(paths) => SwitchError::WouldOverwrite {
                    paths: named(root, paths, opts),
                },
                None => error(&done.stderr),
            }),
            Err(StreamError::Io(e)) => Err(SwitchError::Io(e)),
            // The flag is never set, so a cancel cannot happen; report it as a failure anyway.
            Err(StreamError::Cancelled { .. }) => Err(SwitchError::Failed {
                stderr: "switch cancelled".to_owned(),
            }),
        };
    }
    let out = run::git(args, root, opts).map_err(from_git)?;
    if out.status.success() {
        Ok(())
    } else {
        Err(error(&String::from_utf8_lossy(&out.stderr)))
    }
}

/// Undo, best effort, what a failed switch made while HEAD stayed off the local branch: a new
/// branch is deleted only at the tip it was made on, then its two tracking keys go; an upstream
/// that was set is unset. Failures here are ignored; the step's own error is what counts.
fn roll_back(root: &Path, opts: &GitOptions, mode: &Mode, local: &str, tip: Option<&str>) {
    let quiet = |args: &[&str]| {
        run::git(args, root, opts)
            .ok()
            .is_some_and(|out| out.status.success())
    };
    match (mode, tip) {
        (Mode::Create, Some(tip)) => {
            let full = format!("refs/heads/{local}");
            if quiet(&["update-ref", "-d", &full, tip.trim()]) {
                for key in ["remote", "merge"] {
                    quiet(&[
                        "config",
                        "--local",
                        "--unset",
                        &format!("branch.{local}.{key}"),
                    ]);
                }
            }
        }
        (Mode::SetUpstream, _) => {
            quiet(&["branch", "--unset-upstream", "--", local]);
        }
        _ => {}
    }
}

/// A [`GitError`] as a switch error: I/O and a held lock keep their kind, everything else
/// carries its text.
pub(super) fn from_git(e: GitError) -> SwitchError {
    match e {
        GitError::Io(e) => SwitchError::Io(e),
        GitError::Busy { lock } => SwitchError::Busy { lock },
        GitError::NotRemoved { path, why } => SwitchError::NotRemoved { path, why },
        other => SwitchError::Failed {
            stderr: redact_url(&other.to_string()),
        },
    }
}

#[cfg(test)]
mod overwrite_tests {
    use super::*;

    #[test]
    fn a_long_list_names_the_first_five_and_counts_the_rest() {
        let paths: Vec<String> = (1..=7).map(|i| format!("f{i}.yml")).collect();
        assert_eq!(
            overwrite_message(&paths),
            "Switching would overwrite these untracked files: f1.yml, f2.yml, f3.yml, f4.yml, \
             f5.yml and 2 more. Move them, then switch again."
        );
    }

    #[test]
    fn only_gits_untracked_overwrite_refusal_is_read_as_one() {
        let refusal = "error: The following untracked working tree files would be overwritten \
                       by checkout:\n\tb.txt\n\td/\u{fc} x.txt\nPlease move or remove them \
                       before you switch branches.\nAborting\n";
        assert_eq!(
            overwritten(refusal),
            Some(vec!["b.txt".to_owned(), "d/\u{fc} x.txt".to_owned()])
        );
        assert_eq!(overwritten("fatal: invalid reference: x\n"), None);
    }

    #[test]
    fn gits_list_of_folders_and_its_list_of_files_are_both_read() {
        let folders = "error: Updating the following directories would lose untracked files in \
                       them:\n\tig\n\n";
        let files = "error: The following untracked working tree files would be overwritten by \
                     checkout:\n\t.env\nPlease move or remove them before you switch branches.\n";
        let read = |text: &str| overwritten(&format!("{text}Aborting\n"));
        assert_eq!(read(folders), Some(vec!["ig".to_owned()]));
        assert_eq!(
            read(&format!("{folders}{files}")),
            Some(vec!["ig".to_owned(), ".env".to_owned()])
        );
    }
}

#[cfg(all(test, target_os = "linux"))]
mod cancel_tests {
    use super::*;
    use crate::git::run::stop_tests::{Repo, fake_git};
    use std::thread;
    use std::time::{Duration, Instant};

    /// A git that ignores TERM: `remote` lists `remotes`, the global config lookup fails, each
    /// `--git-path X` maps to `.git/X`, and `fetch` creates `.git/<lock>` (none when empty) and
    /// hangs.
    fn stubborn_fetch(remotes: &str, lock: &str) -> String {
        let take = if lock.is_empty() {
            String::new()
        } else {
            format!("mkdir -p \"$(dirname .git/{lock})\"; : > .git/{lock}; ")
        };
        format!(
            r#"#!/bin/sh
trap '' TERM
case "$*" in
  *" fetch "*) {take}: > .git/started; sleep 30 ;;
  *" config "*) exit 1 ;;
  *" remote") printf '{remotes}' ;;
  *rev-parse*) prev=; for a in "$@"; do [ "$prev" = --git-path ] && printf '.git/%s\n' "$a"; prev=$a; done ;;
esac
"#
        )
    }

    /// Fetches `origin` under `script` and cancels once the fake fetch has started, checking the
    /// call took no longer than the grace, the lookups and some slack.
    fn cancelled_fetch(repo: &Repo, script: &str) -> Result<(), FetchError> {
        let options = fake_git(repo, script);
        let cancel = CancelFlag::new();
        let started = repo.root.join(".git/started");
        let begun = Instant::now();
        let r = thread::scope(|s| {
            s.spawn(|| {
                let seen = (0..250).any(|_| {
                    thread::sleep(Duration::from_millis(20));
                    started.exists()
                });
                cancel.cancel();
                assert!(seen, "the fake fetch never started");
            });
            fetch(&repo.root, "origin", &cancel, &options)
        });
        assert!(
            begun.elapsed() < Duration::from_secs(12),
            "took {:?}",
            begun.elapsed()
        );
        r
    }

    fn held(repo: &Repo, lock: &str) -> PathBuf {
        repo.root.join(".git").join(lock)
    }

    #[test]
    fn a_killed_fetch_reports_the_ref_or_packed_refs_lock_it_left_and_keeps_it() {
        for name in ["refs/remotes/origin/main.lock", "packed-refs.lock"] {
            let repo = Repo::new();
            match cancelled_fetch(&repo, &stubborn_fetch("origin\\n", name)) {
                Err(FetchError::Busy { lock }) => assert_eq!(lock, held(&repo, name), "{name}"),
                other => panic!("{name}: expected Busy, got {other:?}"),
            }
            assert!(held(&repo, name).exists(), "{name} was deleted");
        }
    }

    #[test]
    fn a_killed_fetch_ignores_locks_of_other_remotes() {
        for name in [
            "refs/remotes/other/x.lock",
            "refs/remotes/origin/sub/x.lock",
        ] {
            let repo = Repo::new();
            let script = stubborn_fetch("origin\\nother\\norigin/sub\\n", name);
            let r = cancelled_fetch(&repo, &script);
            assert!(matches!(r, Err(FetchError::Cancelled)), "{name}: {r:?}");
            assert!(held(&repo, name).exists(), "{name} was deleted");
        }
    }

    #[test]
    fn a_killed_fetch_with_no_lock_left_is_cancelled() {
        let repo = Repo::new();
        let r = cancelled_fetch(&repo, &stubborn_fetch("origin\\n", ""));
        assert!(matches!(r, Err(FetchError::Cancelled)), "{r:?}");
    }
}
