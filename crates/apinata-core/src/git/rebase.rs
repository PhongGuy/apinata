//! Pull by rebasing unpushed commits onto the upstream, with a fallback for a rebase that stops:
//! the local bytes of every conflicted path are kept outside the repository before the branch is
//! reset to the remote tip, and the local changes that did not conflict are committed on top.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use super::branch::{self, SwitchError, Untracked, lines};
use super::renames::is_ancestor;
use super::repo_lock::git_dir;
use super::stream::{CancelFlag, StreamError, git_stream};
use super::sync::{
    UpstreamRef, counts, current_branch, failed, fast_forward, from_fetch, from_git, from_switch,
    upstream_of, verify,
};
use super::write::{has_identity, write_timeout};
use super::{CommitError, GitOptions, SyncError, check_root, commit, redact_url, run};

/// The ref that keeps the branch tip from before the last sync, so nothing local is unreachable.
pub(super) const PRE_SYNC: &str = "refs/apinata/pre-sync";

/// The message of the commit that re-applies the local changes after a conflict.
const FALLBACK_MESSAGE: &str = "Keep local changes after a sync conflict";

/// What `rebase_pull` and `squash_unpushed` did.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RebasePulled {
    /// The upstream had nothing the branch lacks.
    UpToDate,
    /// The branch had no unpushed commits and now sits at the upstream tip `to`.
    FastForwarded {
        /// The full id of the new tip.
        to: String,
    },
    /// The unpushed commits were replayed on the upstream tip.
    Rebased {
        /// The full id of the new tip.
        to: String,
        /// How many commits sit on top of the upstream tip.
        unpushed: usize,
    },
    /// The rebase stopped; local bytes went to the copies folder, HEAD is the remote tip
    /// plus at most one fallback commit, and `to` is that HEAD.
    Conflicted {
        /// The full id of the new tip.
        to: String,
        /// The paths both sides changed differently, in path order.
        paths: Vec<ConflictPath>,
    },
}

/// One path the local and remote sides changed differently.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ConflictPath {
    /// The path relative to the repository's top, `/`-separated.
    pub path: String,
    /// How the two sides differ.
    pub kind: ConflictKind,
}

/// How the two sides of a conflicted path differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ConflictKind {
    /// Both sides changed the file; the local bytes are kept as a copy.
    BothChanged,
    /// The remote deleted a file the local side changed; the local bytes are kept as a copy.
    DeletedRemotely,
    /// The local side deleted a file the remote changed; the remote file stays.
    DeletedLocally,
}

/// Fetch the upstream of the branch HEAD is on and bring the branch onto it: a fast-forward when
/// nothing is unpushed, otherwise a rebase of the unpushed commits. A rebase that stops falls
/// back to the remote tip, keeping each conflicted path's local bytes under `copies`. A detached
/// HEAD, a missing upstream or any uncommitted change refuses before any ref is touched; the tip
/// from before is kept at `refs/apinata/pre-sync`.
pub fn rebase_pull(
    root: &Path,
    copies: &Path,
    cancel: &CancelFlag,
    opts: &GitOptions,
) -> Result<RebasePulled, SyncError> {
    check_root(root).map_err(from_git)?;
    let branch = current_branch(root, opts)?;
    let full = format!("refs/heads/{branch}");
    let Some(local) = verify(root, &full, opts)? else {
        return Err(failed(format!("{branch} has no commits yet; commit first")));
    };
    let UpstreamRef {
        remote,
        tracking,
        name: upstream,
        ..
    } = upstream_of(root, &branch, opts)?;
    branch::ready(root, opts, Untracked::Refuse).map_err(from_switch)?;
    write_step(&["update-ref", PRE_SYNC, &local], root, opts)?;
    branch::fetch(root, &remote, cancel, opts).map_err(from_fetch)?;
    if cancel.is_cancelled() {
        return Err(SyncError::Cancelled);
    }
    // A save can land while the fetch runs; it reads as a dirty tree the caller retries, not a
    // failure git's own refusal would report.
    branch::ready(root, opts, Untracked::Refuse).map_err(from_switch)?;
    let Some(tip) = verify(root, &format!("{tracking}^{{commit}}"), opts)? else {
        return Err(SyncError::NoUpstream {
            branch,
            gone: Some(upstream),
        });
    };
    match counts(root, &full, &tip, opts)? {
        (_, 0) => Ok(RebasePulled::UpToDate),
        (0, _) => {
            fast_forward(root, &branch, &upstream, &tip, opts)?;
            Ok(RebasePulled::FastForwarded { to: tip })
        }
        _ => replay_onto(root, &local, &tip, copies, opts),
    }
}

/// Replay the commits of `local` onto `remote`; a rebase that stops on a conflict takes the
/// fallback that keeps the local bytes under `copies`. HEAD must be on a branch at `local`.
pub(super) fn replay_onto(
    root: &Path,
    local: &str,
    remote: &str,
    copies: &Path,
    opts: &GitOptions,
) -> Result<RebasePulled, SyncError> {
    // Replayed commits need a committer, and the fallback commit an author too.
    if !has_identity(root, opts).map_err(from_git)? {
        return Err(SyncError::NoIdentity);
    }
    let args = [
        "-c",
        "user.useConfigOnly=true",
        "rebase",
        "--no-autostash",
        "--no-autosquash",
        "--no-update-refs",
        remote,
    ];
    // A fresh flag: a rebase stopped halfway would leave the tree between two histories.
    let done = match git_stream(&args, root, opts, &CancelFlag::new(), &mut |_| {}) {
        Ok(done) => done,
        Err(StreamError::Io(e)) => return Err(SyncError::Io(e)),
        Err(StreamError::Cancelled { .. }) => return Err(failed("rebase cancelled".to_owned())),
    };
    if done.success {
        let range = format!("{remote}..HEAD");
        let count = lines(root, &["rev-list", "--count", &range], opts).map_err(from_git)?;
        let unpushed = count
            .trim()
            .parse()
            .map_err(|_| failed(format!("unexpected rev-list output: {}", count.trim())))?;
        return Ok(RebasePulled::Rebased {
            to: head(root, opts)?,
            unpushed,
        });
    }
    // Only a rebase that left its state folder stopped on a conflict; one refused before it
    // began (a hook, a lock) changed nothing and is reported as it is.
    let stopped = run::git_paths(root, opts, &["rebase-merge", "rebase-apply"])
        .is_some_and(|paths| paths.iter().any(|p| p.exists()));
    if !stopped {
        // A save after the last check makes git refuse over the tree; that is still a dirty tree.
        if let Err(SwitchError::Dirty) = branch::ready(root, opts, Untracked::Refuse) {
            return Err(SyncError::Dirty);
        }
        return Err(match run::refused_lock(&done.stderr, root) {
            Some(lock) => SyncError::Busy { lock },
            None => failed(redact_url(&done.text())),
        });
    }
    write_step(&["rebase", "--abort"], root, opts)?;
    fall_back(root, local, remote, copies, opts)
}

/// How the names of the temporary worktrees in the git dir start.
const REPLAY: &str = "apinata-replay-";

/// Check out nothing but `.gitattributes` files: a `merge=union` rule in them decides whether a
/// commit applies, and no other file is needed to replay one.
const SPARSE: [&str; 8] = [
    "-c",
    "core.sparseCheckout=true",
    "-c",
    "core.sparseCheckoutCone=false",
    "-c",
    "index.sparse=false",
    "-c",
    "submodule.recurse=false",
];

/// Keeps the user's hooks out of the calls that only prepare the temporary worktree.
const NO_HOOKS: [&str; 2] = ["-c", "core.hooksPath=/dev/null"];

/// How a replay of the unpushed commits ended.
#[derive(Debug, PartialEq, Eq)]
enum Replayed {
    /// They apply; this is the new tip.
    Clean(String),
    /// Git stopped at a conflict.
    Stopped,
}

/// Replay `local`'s commits onto `remote` in a temporary worktree inside the git dir. HEAD, the
/// branch, the index and the user's files stay as they are, and the worktree is gone afterwards.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the pull starts using it later in this change")
)]
fn replay(
    root: &Path,
    local: &str,
    remote: &str,
    opts: &GitOptions,
) -> Result<Replayed, SyncError> {
    let slow = &opts.clone().timeout(write_timeout(opts.timeout));
    let dir =
        git_dir(root, slow).ok_or_else(|| failed("git did not name its folder".to_owned()))?;
    clear_replays(root, &dir, REPLAY, slow);
    // Not removed on drop: the folder and git's record of it are cleared together, by name.
    let at = tempfile::Builder::new()
        .prefix(REPLAY)
        .tempdir_in(&dir)?
        .keep();
    let replayed = replay_in(root, &at, local, remote, slow);
    if let Some(name) = at.file_name() {
        clear_replays(root, &dir, &name.to_string_lossy(), slow);
    }
    replayed
}

/// The steps of [`replay`] inside the empty folder `at`, which the caller clears.
fn replay_in(
    root: &Path,
    at: &Path,
    local: &str,
    remote: &str,
    opts: &GitOptions,
) -> Result<Replayed, SyncError> {
    // With relative paths on, git would rewrite the user's config to say so.
    let mut add: Vec<&OsStr> = NO_HOOKS.iter().map(OsStr::new).collect();
    add.extend(
        [
            "-c",
            "worktree.useRelativePaths=false",
            "worktree",
            "add",
            "-q",
            "--no-checkout",
            "--detach",
        ]
        .map(OsStr::new),
    );
    add.extend([at.as_os_str(), OsStr::new(local)]);
    write_step(&add, root, opts)?;
    only_attributes(at, opts)?;
    let read = [&NO_HOOKS[..], &SPARSE, &["read-tree", "-m", "-u", "HEAD"]].concat();
    write_step(&read, at, opts)?;

    let rebase = [
        &SPARSE[..],
        &[
            "-c",
            "user.useConfigOnly=true",
            "-c",
            "rebase.updateRefs=false",
            "rebase",
            "--no-autostash",
            "--no-autosquash",
            remote,
        ],
    ]
    .concat();
    let done = match git_stream(&rebase, at, opts, &CancelFlag::new(), &mut |_| {}) {
        Ok(done) => done,
        Err(StreamError::Io(e)) => return Err(SyncError::Io(e)),
        Err(StreamError::Cancelled { .. }) => return Err(failed("rebase cancelled".to_owned())),
    };
    if done.success {
        let tip = head(at, opts)?;
        // The branch is about to move here, so a tip without the remote's commits is refused.
        if !is_ancestor(at, remote, &tip, opts).map_err(from_git)? {
            return Err(failed("git replayed the commits elsewhere".to_owned()));
        }
        return Ok(Replayed::Clean(tip));
    }
    // Only a rebase that left its state folder stopped on a conflict; a hook or a lock that
    // refused it is reported as it is.
    let stopped = run::git_paths(at, opts, &["rebase-merge", "rebase-apply"])
        .is_some_and(|paths| paths.iter().any(|p| p.exists()));
    if stopped {
        return Ok(Replayed::Stopped);
    }
    Err(match run::refused_lock(&done.stderr, at) {
        Some(lock) => SyncError::Busy { lock },
        None => failed(redact_url(&done.text())),
    })
}

/// Limit the temporary worktree at `at` to its `.gitattributes` files. Refused when git names a
/// sparse file outside the folder of linked worktrees, since that one would be the user's own.
fn only_attributes(at: &Path, opts: &GitOptions) -> Result<(), SyncError> {
    let args = [
        "rev-parse",
        "--git-path",
        "info/sparse-checkout",
        "--git-common-dir",
    ];
    let text = lines(at, &args, opts).map_err(from_git)?;
    let mut named = text.lines().map(|path| at.join(path));
    let (Some(sparse), Some(common)) = (named.next(), named.next()) else {
        return Err(failed(format!(
            "unexpected rev-parse output: {}",
            text.trim()
        )));
    };
    // Git makes no `info` folder, so the folder above it is the one that can be compared.
    let info = sparse
        .parent()
        .ok_or_else(|| io::Error::other("the sparse file needs a parent folder"))?;
    let own = info
        .parent()
        .ok_or_else(|| io::Error::other("the sparse file needs a git folder"))?
        .canonicalize()?;
    let linked = common.join("worktrees").canonicalize()?;
    if own == linked || !own.starts_with(&linked) {
        return Err(failed(format!(
            "git keeps {} outside its worktrees",
            sparse.display()
        )));
    }
    fs::create_dir_all(info)?;
    fs::write(&sparse, ".gitattributes\n")?;
    Ok(())
}

/// Remove every temporary worktree in the git dir `dir` whose name starts with `prefix`, then
/// what git has on record of those. Best effort: what stays is cleared by the next replay.
fn clear_replays(root: &Path, dir: &Path, prefix: &str, opts: &GitOptions) {
    // The folders go first: through a link still there, git would delete the user's worktree.
    clear_folders(dir, prefix);
    let Ok(real) = dir.canonicalize() else {
        return;
    };
    let Ok(list) = lines(root, &["worktree", "list", "--porcelain"], opts) else {
        return;
    };
    for path in list.lines().filter_map(|l| l.strip_prefix("worktree ")) {
        let at = Path::new(path);
        let named = at
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with(prefix));
        let gone = matches!(at.symlink_metadata(), Err(e) if e.kind() == io::ErrorKind::NotFound);
        // One folder has several spellings on Windows and macOS, so the parents are resolved.
        let here = at
            .parent()
            .and_then(|parent| parent.canonicalize().ok())
            .is_some_and(|parent| parent == real);
        if named && gone && here {
            let _ = write_step(&["worktree", "remove", "-f", "-f", path], root, opts);
        }
    }
}

/// Remove every entry of `dir` whose name starts with `prefix`; a link goes, never its target.
/// Best effort: an entry that cannot be removed stays.
pub(super) fn clear_folders(dir: &Path, prefix: &str) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if !entry.file_name().to_string_lossy().starts_with(prefix) {
            continue;
        }
        let path = entry.path();
        // The entry's own type: a link is never a folder here, so nothing is emptied through it.
        let _ = match entry.file_type() {
            Ok(kind) if kind.is_dir() => fs::remove_dir_all(&path),
            // On Windows a link to a folder is removed as a folder.
            Ok(_) => fs::remove_file(&path).or_else(|_| fs::remove_dir(&path)),
            Err(_) => continue,
        };
    }
}

/// After an aborted rebase: copy out each conflicted path's local bytes, and only once they are
/// all on disk reset to `remote` and re-apply every other local change as one commit.
fn fall_back(
    root: &Path,
    local: &str,
    remote: &str,
    copies: &Path,
    opts: &GitOptions,
) -> Result<RebasePulled, SyncError> {
    let base = lines(root, &["merge-base", local, remote], opts).map_err(from_git)?;
    let base = base.trim();
    let mine = changed(root, base, local, opts)?;
    let theirs = changed(root, base, remote, opts)?;
    let mut paths = Vec::new();
    for path in mine.intersection(&theirs) {
        let (l, r) = (
            blob(root, local, path, opts)?,
            blob(root, remote, path, opts)?,
        );
        let kind = match (&l, &r) {
            _ if l == r => continue,
            (None, _) => ConflictKind::DeletedLocally,
            (_, None) => ConflictKind::DeletedRemotely,
            _ => ConflictKind::BothChanged,
        };
        match &l {
            // The newest conflict on a path wins, so a copy replaces an older delete's mark.
            Some(id) => {
                keep_copy(root, id, &copies.join(path), opts)?;
                match fs::remove_file(deleted_marks(copies).join(path)) {
                    Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
                    _ => {}
                }
            }
            None => mark_deleted(&deleted_marks(copies).join(path))?,
        }
        paths.push(ConflictPath {
            path: path.clone(),
            kind,
        });
    }
    write_step(&["reset", "-q", "--hard", remote], root, opts)?;

    // Every local change outside the conflicts goes back on top of the remote tip.
    let (mut restore, mut remove) = (vec![], vec![]);
    for path in mine.iter().filter(|p| !paths.iter().any(|c| &c.path == *p)) {
        match (
            blob(root, local, path, opts)?,
            blob(root, remote, path, opts)?,
        ) {
            (l, r) if l == r => {}
            (Some(_), _) => restore.push(path.as_str()),
            (None, Some(_)) => remove.push(path.as_str()),
            (None, None) => {}
        }
    }
    if !restore.is_empty() {
        write_step(
            &[&["checkout", local, "--"], &restore[..]].concat(),
            root,
            opts,
        )?;
    }
    if !remove.is_empty() {
        write_step(&[&["rm", "-q", "--"], &remove[..]].concat(), root, opts)?;
    }
    if !restore.is_empty() || !remove.is_empty() {
        commit(root, FALLBACK_MESSAGE, opts).map_err(|e| match e {
            CommitError::Git(e) => from_git(e),
            other => failed(other.to_string()),
        })?;
    }
    Ok(RebasePulled::Conflicted {
        to: head(root, opts)?,
        paths,
    })
}

/// The paths that differ between `from` and `to`, renames counted as a delete and an add.
fn changed(
    root: &Path,
    from: &str,
    to: &str,
    opts: &GitOptions,
) -> Result<BTreeSet<String>, SyncError> {
    let args = ["diff", "--name-only", "--no-renames", "-z", from, to];
    let out = run::git(&args, root, opts).map_err(from_git)?;
    if !out.status.success() {
        return Err(from_git(out.failed(&args)));
    }
    Ok(out
        .stdout
        .split(|&b| b == 0)
        .filter(|p| !p.is_empty())
        .map(|p| String::from_utf8_lossy(p).into_owned())
        .collect())
}

/// The blob id of `path` in `tip`, `None` when the path is not there.
fn blob(
    root: &Path,
    tip: &str,
    path: &str,
    opts: &GitOptions,
) -> Result<Option<String>, SyncError> {
    verify(root, &format!("{tip}:{path}"), opts)
}

/// Write blob `id` to `dest` through a synced temporary file beside it, replacing an older copy.
fn keep_copy(root: &Path, id: &str, dest: &Path, opts: &GitOptions) -> Result<(), SyncError> {
    let out = run::git(&["cat-file", "blob", id], root, opts).map_err(from_git)?;
    if !out.status.success() {
        return Err(from_git(out.failed(&["cat-file", "blob", id])));
    }
    let dir = dest
        .parent()
        .ok_or_else(|| io::Error::other("a copy needs a parent folder"))?;
    fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(&out.stdout)?;
    tmp.as_file().sync_all()?;
    crate::file_replace::persist_over(tmp, dest)?;
    Ok(())
}

/// The folder beside `copies` that remembers each conflicted local delete as an empty file at
/// its path, since such a conflict leaves no copy behind to show it after a restart.
pub(crate) fn deleted_marks(copies: &Path) -> PathBuf {
    let mut name = copies.as_os_str().to_owned();
    name.push(".deleted");
    PathBuf::from(name)
}

/// Record one conflicted local delete; the mark is empty, its path is the whole message.
fn mark_deleted(mark: &Path) -> Result<(), SyncError> {
    let dir = mark
        .parent()
        .ok_or_else(|| io::Error::other("a mark needs a parent folder"))?;
    fs::create_dir_all(dir)?;
    fs::File::create(mark)?.sync_all()?;
    Ok(())
}

/// The full id of HEAD.
pub(super) fn head(root: &Path, opts: &GitOptions) -> Result<String, SyncError> {
    verify(root, "HEAD", opts)?.ok_or_else(|| failed("HEAD does not resolve".to_owned()))
}

/// One call that changes the repository; a refusal naming a lock is `Busy`.
pub(super) fn write_step<S: AsRef<OsStr>>(
    args: &[S],
    root: &Path,
    opts: &GitOptions,
) -> Result<(), SyncError> {
    let out = run::git_write(args, &[], root, opts).map_err(from_git)?;
    if out.status.success() {
        Ok(())
    } else {
        Err(from_git(out.failed(args)))
    }
}

#[cfg(test)]
mod replay_tests {
    use super::super::testbed::Bed;
    use super::*;

    type Edits<'a> = &'a [(&'a str, Option<&'a str>)];

    /// `main` at `mine` over `base`, and beside it a commit of `theirs` over the same base.
    fn forked(bed: &Bed, base: Edits<'_>, mine: Edits<'_>, theirs: Edits<'_>) -> (String, String) {
        let start = bed.commit(base);
        let remote = bed.commit(theirs);
        bed.git(&["reset", "-q", "--hard", &start]);
        (bed.commit(mine), remote)
    }

    fn worktrees(bed: &Bed) -> usize {
        let list = bed.git(&["worktree", "list", "--porcelain"]);
        list.lines().filter(|l| l.starts_with("worktree ")).count()
    }

    #[test]
    fn a_clean_replay_equals_an_ordinary_rebase() {
        let bed = Bed::new();
        let base: Edits<'_> = &[
            (".gitattributes", Some("*.log merge=union\n")),
            ("sub/day.log", Some("base\n")),
            ("a.txt", Some("a\n")),
        ];
        let mine: Edits<'_> = &[
            ("sub/day.log", Some("base\nmine\n")),
            ("mine.txt", Some("m\n")),
        ];
        let theirs: Edits<'_> = &[
            ("sub/day.log", Some("base\ntheirs\n")),
            ("theirs.txt", Some("t\n")),
        ];
        let (local, remote) = forked(&bed, base, mine, theirs);
        let got = replay(&bed.root, &local, &remote, &bed.opts).unwrap();
        assert_eq!((bed.head(), bed.status()), (local, String::new()));
        assert!(!bed.root.join("theirs.txt").exists(), "no file was moved");
        assert!(bed.left("apinata-replay-").is_empty());
        assert_eq!(worktrees(&bed), 1);
        // Dates are fixed, so an equal history has an equal id.
        bed.git(&["rebase", "-q", &remote]);
        assert_eq!(got, Replayed::Clean(bed.head()));
    }

    #[test]
    fn a_conflict_stops_the_replay_and_leaves_nothing() {
        let bed = Bed::new();
        let (local, remote) = forked(
            &bed,
            &[("a.txt", Some("a\n"))],
            &[("a.txt", Some("mine\n"))],
            &[("a.txt", Some("theirs\n"))],
        );
        let got = replay(&bed.root, &local, &remote, &bed.opts).unwrap();
        assert_eq!(got, Replayed::Stopped);
        assert_eq!((bed.head(), bed.status()), (local, String::new()));
        assert_eq!(bed.read("a.txt"), "mine\n");
        assert!(bed.left("apinata-replay-").is_empty());
        assert_eq!(worktrees(&bed), 1);
    }

    #[test]
    fn leftover_replay_folders_are_cleared() {
        let bed = Bed::new();
        let (local, remote) = forked(
            &bed,
            &[("a.txt", Some("a\n"))],
            &[("mine.txt", Some("m\n"))],
            &[("theirs.txt", Some("t\n"))],
        );
        let add = ["worktree", "add", "-q", "--no-checkout", "--detach"];
        for name in [".git/apinata-replay-whole", ".git/apinata-replay-gone"] {
            bed.git(&[&add[..], &[name]].concat());
        }
        fs::remove_dir_all(bed.root.join(".git/apinata-replay-gone")).unwrap();
        bed.write(".git/apinata-replay-plain/deep/x", "x");
        bed.write(".git/apinata-replay-file", "x");
        assert_eq!(worktrees(&bed), 3);
        let got = replay(&bed.root, &local, &remote, &bed.opts).unwrap();
        assert!(matches!(got, Replayed::Clean(_)), "{got:?}");
        assert!(bed.left("apinata-replay-").is_empty());
        assert_eq!(worktrees(&bed), 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_named_like_a_replay_folder_is_not_followed() {
        let bed = Bed::new();
        let (local, remote) = forked(
            &bed,
            &[("a.txt", Some("a\n"))],
            &[("mine.txt", Some("m\n"))],
            &[("theirs.txt", Some("t\n"))],
        );
        let own = bed.dir().join("own");
        bed.git(&["worktree", "add", "-q", "--detach", own.to_str().unwrap()]);
        let link = bed.root.join(".git/apinata-replay-link");
        std::os::unix::fs::symlink(&own, &link).unwrap();
        replay(&bed.root, &local, &remote, &bed.opts).unwrap();
        assert!(link.symlink_metadata().is_err(), "the link is gone");
        assert_eq!(fs::read_to_string(own.join("a.txt")).unwrap(), "a\n");
        assert_eq!(worktrees(&bed), 2, "the user's worktree is still known");
    }
}
