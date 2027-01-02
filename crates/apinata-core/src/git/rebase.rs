//! Pull by merging both tips beside the user's files, then moving branch and files to the result in
//! one step. The merge decides what the files become; a replay of the unpushed commits only keeps
//! them apart, when it ends in the same files. A merge that stops takes a fallback: the local bytes
//! of every conflicted path are kept outside the repository, and the same step goes to the remote
//! tip, with the local changes that did not conflict in one commit on top.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use super::branch::{self, Untracked, lines};
use super::own_files::refuse_own;
use super::renames::is_ancestor;
use super::repo_lock::git_dir;
use super::run::Place;
use super::settle::{MoveLock, Open};
use super::stream::{CancelFlag, StreamError, git_stream};
use super::sync::{
    UpstreamRef, config_value, counts, current_branch, failed, from_fetch, from_git, from_switch,
    known_lock, merge_failed, upstream_of, verify,
};
use super::team_tips::{self, Excuses, has_merges};
use super::twins::{self, Pair};
use super::write::{has_identity, write_timeout};
use super::{GitOptions, SyncError, check_root, redact_url, run, settle};

/// The ref that keeps the branch tip from before the last sync, so nothing local is unreachable.
pub(super) const PRE_SYNC: &str = "refs/apinata/pre-sync";

/// The message of the commit that re-applies the local changes after a conflict.
const FALLBACK_MESSAGE: &str = "Keep local changes after a sync conflict";

/// The message of the commit that takes the place of mine when only their sum goes on the upstream.
const ONE_MESSAGE: &str = "Keep local changes in one commit";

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
    /// The unpushed changes are on the upstream tip: as the commits they were, or as one commit when
    /// only their sum could go there.
    Rebased {
        /// The full id of the new tip.
        to: String,
        /// How many commits sit on top of the upstream tip.
        unpushed: usize,
    },
    /// The merge of both sides stopped; local bytes went to the copies folder, HEAD is the remote
    /// tip plus at most one fallback commit, and `to` is that HEAD.
    Conflicted {
        /// The full id of the new tip.
        to: String,
        /// The paths both sides changed differently, in path order.
        paths: Vec<ConflictPath>,
    },
    /// The team had replaced its history. The branch is on the new one, with what was not sent yet
    /// on top; the commits from before are kept.
    Rewritten {
        /// The new tip.
        to: String,
        /// How many files the team changed or removed since the last shared commit.
        files: usize,
        /// The paths both sides changed; the local bytes are kept as copies.
        conflicts: Vec<ConflictPath>,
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
    /// The local side deleted a file the remote changed, or renamed one and the new name clashes;
    /// the remote file stays.
    DeletedLocally,
}

/// Fetch the upstream of the branch HEAD is on and bring the branch onto it: a fast-forward when
/// nothing is unpushed, otherwise the files that git's merge of both sides gives. The unpushed
/// commits stay apart where a rebase of them ends in the same files, else they become one. A merge
/// that stops falls back to the remote tip, keeping each conflicted path's local bytes under
/// `copies`. A detached HEAD, a missing upstream or an uncommitted change refuses before any ref is
/// touched. A submodule that the person moved is a change; one that the branch moved past, or with
/// only edits inside, isn't, and its folder stays as it is. The tip from before is kept at
/// `refs/apinata/pre-sync`. When the team replaced its history, only what came after the last commit
/// shared with the old one is replayed, which is `Rewritten`; old histories that disagree, and
/// commits that only another branch dropped, are the error of that name. A file in the way that git
/// does not track here is `InTheWay`, a git repository of its own that would be written into is
/// `RepositoryInTheWay`, a submodule that files would replace although it may have commits the
/// branch's version lacks is `SubmoduleInTheWay`, and nothing is moved. Neither is it without a
/// commit in common, which is `NoSharedCommit`, nor when the fallback would drop a file of the team's
/// for a file or folder of mine, which is `FileAgainstFolder`. When another program moves the branch
/// meanwhile, the pull starts over once.
pub fn rebase_pull(
    root: &Path,
    copies: &Path,
    cancel: &CancelFlag,
    opts: &GitOptions,
) -> Result<RebasePulled, SyncError> {
    pull_or_stop(root, copies, cancel, opts).map_err(|stop| *stop.error)
}

/// Why a pull stopped.
pub(crate) struct PullStop {
    pub(crate) error: Box<SyncError>,
    /// The fetch failed, so the error says nothing of what is here.
    pub(crate) fetch: bool,
}

impl From<SyncError> for PullStop {
    fn from(error: SyncError) -> Self {
        Self {
            error: Box::new(error),
            fetch: false,
        }
    }
}

/// [`rebase_pull`] with an error that tells a failed fetch from everything else.
pub(crate) fn pull_or_stop(
    root: &Path,
    copies: &Path,
    cancel: &CancelFlag,
    opts: &GitOptions,
) -> Result<RebasePulled, PullStop> {
    for _ in 0..2 {
        match pull_once(root, copies, cancel, opts) {
            // Dirty with a clean tree: HEAD moved, for one because another window finished the
            // same pull first. That is no edit of the user's.
            Err(stop) if matches!(*stop.error, SyncError::Dirty) => {
                branch::ready(root, opts, Untracked::Refuse).map_err(from_switch)?;
            }
            done => return done,
        }
    }
    Err(
        failed("Another program keeps moving this branch. Try again in a moment.".to_owned())
            .into(),
    )
}

fn pull_once(
    root: &Path,
    copies: &Path,
    cancel: &CancelFlag,
    opts: &GitOptions,
) -> Result<RebasePulled, PullStop> {
    check_root(root).map_err(from_git)?;
    let branch = current_branch(root, opts)?;
    let full = format!("refs/heads/{branch}");
    let Some(local) = verify(root, &full, opts)? else {
        return Err(failed(format!("{branch} has no commits yet; commit first")).into());
    };
    let UpstreamRef {
        remote,
        tracking,
        name: upstream,
        ..
    } = upstream_of(root, &branch, opts)?;
    branch::ready(root, opts, Untracked::Refuse).map_err(from_switch)?;
    write_step(&["update-ref", PRE_SYNC, &local], root, opts)?;
    team_tips::remember_last(root, &local, &remote, &tracking, opts);
    branch::fetch_only(root, &remote, cancel, opts).map_err(|e| PullStop {
        error: Box::new(from_fetch(e)),
        fetch: true,
    })?;
    if cancel.is_cancelled() {
        return Err(SyncError::Cancelled.into());
    }
    team_tips::fetched(root, &remote, opts);
    // A save can land while the fetch runs; it reads as a dirty tree the caller retries, not a
    // failure git's own refusal would report.
    branch::ready(root, opts, Untracked::Refuse).map_err(from_switch)?;
    let Some(tip) = verify(root, &format!("{tracking}^{{commit}}"), opts)? else {
        let gone = Some(upstream);
        return Err(SyncError::NoUpstream { branch, gone }.into());
    };
    let team = team_tips::team(root, &remote, tracking, tip.clone(), opts)?;
    // Before the counts: a server that went back gives nothing to pull there.
    let looked = team_tips::look(root, &remote, &local, Some(&team), Excuses::Count, opts)?;
    if let Some(found) = looked.found {
        // With new ids, what another branch dropped could never be told from my own commits again.
        let ([(dropped_by, base)], false) = (&found.bases[..], found.other) else {
            return Err(team_tips::refusal(
                root,
                &remote,
                &found,
                Some(&team),
                &branch,
                &local,
                opts,
            )
            .into());
        };
        team_tips::keep(root, dropped_by, base, &local, opts)?;
        let done = follow(root, &branch, &local, base, &tip, copies, opts)?;
        team_tips::pulled(root, &team, opts);
        return Ok(done);
    }
    let done = match counts(root, &full, &tip, opts)? {
        (_, 0) => RebasePulled::UpToDate,
        (0, _) => {
            // Only a merge checks signatures, so a user who asks for that keeps git's own.
            if verifies_signatures(root, opts)? {
                refuse_pair(root, &local, &tip, opts)?;
                merge_to(root, &branch, &upstream, &local, &tip, opts)?;
            } else {
                move_to(root, &branch, &local, &tip, opts)?;
            }
            RebasePulled::FastForwarded { to: tip }
        }
        _ => {
            let all = Excuses::Ignore;
            let looked = team_tips::look(root, &remote, &local, Some(&team), all, opts)?;
            if let Some(found) = looked.found {
                return Err(name_a_merge(
                    root,
                    &found.team.name,
                    found.other,
                    &branch,
                    &local,
                    &tip,
                    opts,
                )
                .into());
            }
            replay_onto(root, &branch, &local, &tip, copies, Fold::IfNeeded, opts)?
        }
    };
    team_tips::pulled(root, &team, opts);
    Ok(done)
}

/// The error of a pull that meets commits that `dropped_by` lost and a default branch still holds, of
/// another remote with `elsewhere`. A rebase would copy them. The merge it names keeps their ids, so they
/// are found once that branch drops them.
pub(super) fn name_a_merge(
    root: &Path,
    dropped_by: &str,
    elsewhere: bool,
    branch: &str,
    local: &str,
    tip: &str,
    opts: &GitOptions,
) -> SyncError {
    // A merge in a terminal replaces an ignored file of mine without a word.
    let safe =
        refuse_pair(root, local, tip, opts).and_then(|()| refuse_own(root, local, tip, opts));
    if let Err(e) = safe {
        return e;
    }
    let main = match elsewhere {
        true => "The main branch of another remote",
        false => "The main branch",
    };
    failed(format!(
        "The history of {dropped_by} was replaced, and {branch} has unsent commits that were removed \
         from it. {main} still has them. A rebase would copy them, and \
         Apinata could no longer recognize them. Nothing was changed.\n\
         To take in what is new and keep your commits as they are, run this in the collection's \
         folder: git merge --no-ff {tip:.12}\n\
         If git reports a conflict, git merge --abort takes you back. Then try again."
    ))
}

/// Bring `branch` from the dropped commit `base` to the team's `tip`, replaying only what `local`
/// has after `base`.
pub(super) fn follow(
    root: &Path,
    branch: &str,
    local: &str,
    base: &str,
    tip: &str,
    copies: &Path,
    opts: &GitOptions,
) -> Result<RebasePulled, SyncError> {
    let files = gone_or_changed(root, base, tip, opts)?;
    let done = if base == local {
        move_to(root, branch, local, tip, opts)?;
        let to = tip.to_owned();
        RebasePulled::Rebased { to, unpushed: 0 }
    } else if has_merges(root, base, local, opts)? {
        // A replay would leave out what was changed inside a merge commit.
        if !has_identity(root, opts).map_err(from_git)? {
            return Err(SyncError::NoIdentity);
        }
        let old = Old {
            base,
            replayed: None,
        };
        fall_back(root, branch, local, tip, copies, Some(old), opts)?
    } else {
        replay_onto(root, branch, local, tip, copies, Fold::After(base), opts)?
    };
    let (to, conflicts) = match done {
        RebasePulled::Rebased { to, .. } => (to, Vec::new()),
        RebasePulled::Conflicted { to, paths } => (to, paths),
        other => return Ok(other),
    };
    Ok(RebasePulled::Rewritten {
        to,
        files,
        conflicts,
    })
}

/// How many files of `from` are changed or gone in `to`.
fn gone_or_changed(
    root: &Path,
    from: &str,
    to: &str,
    opts: &GitOptions,
) -> Result<usize, SyncError> {
    // The small `a` leaves out the added ones.
    let args = [
        "diff-tree",
        "-r",
        "--no-renames",
        "--diff-filter=a",
        "--name-only",
        "-z",
        from,
        to,
    ];
    let out = run::git(&args, root, opts).map_err(from_git)?;
    match out.status.success() {
        true => Ok(out.stdout.iter().filter(|&&b| b == 0).count()),
        false => Err(from_git(out.failed(&args))),
    }
}

/// Whether the user has every merged commit's signature checked.
fn verifies_signatures(root: &Path, opts: &GitOptions) -> Result<bool, SyncError> {
    let args = ["config", "--type=bool", "--get", "merge.verifySignatures"];
    Ok(config_value(root, &args, opts)?.as_deref() == Some("true"))
}

/// What `replay_onto` does with my commits.
pub(super) enum Fold<'a> {
    /// They stay apart when their replay gives what the merge of both tips gives.
    IfNeeded,
    /// They become one commit with this message.
    Always(&'a str),
    /// The team replaced its history: only those after this commit are mine, and they become one
    /// when their replay is several commits.
    After(&'a str),
}

/// Bring `local`'s changes onto `remote` as git merges the two, and move `branch` and the files
/// there: as the commits they were when their replay ends in the same files, else as one. A merge
/// that conflicts takes the fallback that keeps the local bytes under `copies`. With a `base`, only
/// what came after it counts, and it becomes one commit when it was several. HEAD must be on `branch`
/// at `local`, else it is `Dirty`.
pub(super) fn replay_onto(
    root: &Path,
    branch: &str,
    local: &str,
    remote: &str,
    copies: &Path,
    fold: Fold<'_>,
    opts: &GitOptions,
) -> Result<RebasePulled, SyncError> {
    // Replayed commits need a committer, and the fallback commit an author too.
    if !has_identity(root, opts).map_err(from_git)? {
        return Err(SyncError::NoIdentity);
    }
    let (base, message) = match fold {
        Fold::IfNeeded => (None, ONE_MESSAGE),
        Fold::Always(message) => (None, message),
        Fold::After(base) => (Some(base), ONE_MESSAGE),
    };
    let bases = match base {
        // Without one, everything the team removed would count as mine and be sent again.
        None => bases(root, local, remote, opts)?,
        Some(_) => Vec::new(),
    };
    // The replay comes first and its errors count: only it has the person's hooks and signing.
    let replayed = match fold {
        Fold::Always(_) => Replayed::Stopped,
        _ => replay(root, local, remote, base, opts)?,
    };
    let old = base.map(|base| Old {
        base,
        replayed: replayed.tip(),
    });
    let tree = match &old {
        None => joined(root, local, remote, &bases, opts)?,
        Some(old) => checked(root, local, remote, old, opts)?,
    };
    let Some(tree) = tree else {
        return fall_back(root, branch, local, remote, copies, old, opts);
    };
    // After a replaced history one of several commits can hold what the team took out.
    let apart = match (replayed.tip(), base) {
        (Some(tip), Some(_)) => ahead(root, remote, tip, opts)? <= 1,
        _ => true,
    };
    let tip = tip_with(
        root,
        remote,
        &tree,
        replayed.tip().filter(|_| apart),
        message,
        opts,
    )?;
    // Counted before the move, so nothing can fail once the files are at the new tip.
    let unpushed = ahead(root, remote, &tip, opts)?;
    move_to(root, branch, local, &tip, opts)?;
    Ok(RebasePulled::Rebased { to: tip, unpushed })
}

/// How many commits `tip` has on top of `remote`.
fn ahead(root: &Path, remote: &str, tip: &str, opts: &GitOptions) -> Result<usize, SyncError> {
    let range = format!("{remote}..{tip}");
    let count = lines(root, &["rev-list", "--count", &range], opts).map_err(from_git)?;
    let count = count.trim();
    count
        .parse()
        .map_err(|_| failed(format!("unexpected rev-list output: {count}")))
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

/// The hooks that git can start in the calls that [`NoHooks`] is for.
const HOOK_EVENTS: [&str; 7] = [
    "reference-transaction",
    "post-index-change",
    "post-checkout",
    "pre-merge-commit",
    "prepare-commit-msg",
    "commit-msg",
    "post-merge",
];

/// The switches that keep the user's hooks out of the calls that only prepare a pull.
struct NoHooks(Vec<OsString>);

impl NoHooks {
    /// The switches for the repository whose absolute git dir is `git_dir`.
    fn new(git_dir: &Path) -> NoHooks {
        // `HEAD` is a regular file, so it can't hold a hook on any system.
        let mut path = OsString::from("core.hooksPath=");
        path.push(git_dir.join("HEAD"));
        let mut switches = vec!["-c".into(), path];
        // Hooks that the config names are not looked up in that path. Older git ignores these.
        for event in HOOK_EVENTS {
            switches.push("-c".into());
            switches.push(format!("hook.{event}.enabled=false").into());
        }
        NoHooks(switches)
    }

    /// The switches, then `args`.
    fn before<S: AsRef<OsStr>>(&self, args: &[S]) -> Vec<OsString> {
        let args = args.iter().map(|arg| arg.as_ref().to_owned());
        self.0.iter().cloned().chain(args).collect()
    }

    /// [`write_step`] with the switches, which its error leaves out.
    fn write_step<S: AsRef<OsStr>>(
        &self,
        args: &[S],
        root: &Path,
        opts: &GitOptions,
    ) -> Result<(), SyncError> {
        let out = run::git_write(&self.before(args), &[], root, opts).map_err(from_git)?;
        match out.status.success() {
            true => Ok(()),
            false => Err(from_git(out.failed(args))),
        }
    }

    /// The trimmed output of git with the switches, which its error leaves out.
    fn output(
        &self,
        args: &[&str],
        place: &Place<'_>,
        input: Option<Vec<u8>>,
        root: &Path,
        opts: &GitOptions,
    ) -> Result<String, SyncError> {
        let out = run::git_at(&self.before(args), place, input, root, opts).map_err(from_git)?;
        match out.status.success() {
            true => Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned()),
            false => Err(from_git(out.failed(args))),
        }
    }
}

/// The absolute git dir of the repository at `root`, or an error when git names none.
fn named_git_dir(root: &Path, opts: &GitOptions) -> Result<PathBuf, SyncError> {
    git_dir(root, opts).ok_or_else(|| failed("git did not name its folder".to_owned()))
}

/// How a replay of the unpushed commits ended.
#[derive(Debug, PartialEq, Eq)]
enum Replayed {
    /// They apply; this is the new tip.
    Clean(String),
    /// Git stopped at a conflict.
    Stopped,
}

impl Replayed {
    fn tip(&self) -> Option<&str> {
        match self {
            Replayed::Clean(tip) => Some(tip),
            Replayed::Stopped => None,
        }
    }
}

/// Where a pull stands after the team replaced its history.
#[derive(Clone, Copy)]
struct Old<'a> {
    /// The last old commit that is in my branch.
    base: &'a str,
    /// The tip of a clean replay of what I have after it, when a merge didn't confirm it.
    replayed: Option<&'a str>,
}

/// Replay `local`'s commits, or only those after `base`, onto `remote` in a temporary worktree.
fn replay(
    root: &Path,
    local: &str,
    remote: &str,
    base: Option<&str>,
    opts: &GitOptions,
) -> Result<Replayed, SyncError> {
    beside(root, local, opts, |at, _, opts| {
        replay_in(at, remote, base, opts)
    })
}

/// Run `steps` in a temporary worktree inside the git dir that is at `start` and holds only its
/// `.gitattributes` files. HEAD, the branch, the index and the user's files stay as they are, and
/// the worktree is gone afterwards. The repository's own folder is no argument of `steps`, and the
/// options they get keep git from looking for one above the worktree. They also get the switches
/// for calls in which no hook may run.
fn beside<T>(
    root: &Path,
    start: &str,
    opts: &GitOptions,
    steps: impl FnOnce(&Path, &NoHooks, &GitOptions) -> Result<T, SyncError>,
) -> Result<T, SyncError> {
    let slow = &opts.clone().timeout(write_timeout(opts.timeout));
    let dir = named_git_dir(root, slow)?;
    let no_hooks = &NoHooks::new(&dir);
    clear_replays(root, &dir, REPLAY, slow);
    // Not removed on drop: the folder and git's record of it are cleared together, by name.
    let at = tempfile::Builder::new()
        .prefix(REPLAY)
        .tempdir_in(&dir)?
        .keep();
    let done = add_replay(no_hooks, root, &at, start, slow).and_then(|()| {
        // Set here for every call inside: without its `.git` file, the folder would lead git to
        // the user's repository around it. The ceiling is for git started by a hook or filter.
        let inside = slow
            .clone()
            .env("GIT_CEILING_DIRECTORIES", &dir)
            .inside(record_of(&at)?, at.clone());
        only_attributes(&at, &inside)?;
        let read = [&SPARSE[..], &["read-tree", "-m", "-u", "HEAD"]].concat();
        no_hooks.write_step(&read, &at, &inside)?;
        let done = steps(&at, no_hooks, &inside)?;
        // Another window may have cleared the worktree, and with it the rules that the steps need.
        if !at.join(".git").try_exists()? {
            return Err(failed(
                "the folder the commits were replayed in was removed".to_owned(),
            ));
        }
        Ok(done)
    });
    if let Some(name) = at.file_name() {
        clear_replays(root, &dir, &name.to_string_lossy(), slow);
    }
    done
}

/// Make the empty folder `at` a worktree at `start` without any file.
fn add_replay(
    no_hooks: &NoHooks,
    root: &Path,
    at: &Path,
    start: &str,
    opts: &GitOptions,
) -> Result<(), SyncError> {
    // With relative paths on, git would rewrite the user's config to say so.
    let add = [
        "-c",
        "worktree.useRelativePaths=false",
        "worktree",
        "add",
        "-q",
        "--no-checkout",
        "--detach",
    ];
    let mut add = add.map(OsStr::new).to_vec();
    add.extend([at.as_os_str(), OsStr::new(start)]);
    no_hooks.write_step(&add, root, opts)
}

/// The folder in which git keeps the worktree `at`, as the `.git` file in it says.
fn record_of(at: &Path) -> Result<PathBuf, SyncError> {
    let text = fs::read_to_string(at.join(".git"))?;
    let path = text
        .strip_prefix("gitdir: ")
        .ok_or_else(|| failed("git made a worktree in an unknown way".to_owned()))?;
    Ok(at.join(path.strip_suffix('\n').unwrap_or(path)))
}

/// The steps of [`replay`] in its worktree `at`.
fn replay_in(
    at: &Path,
    remote: &str,
    base: Option<&str>,
    opts: &GitOptions,
) -> Result<Replayed, SyncError> {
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
        ],
        &match base {
            Some(base) => vec!["--onto", remote, base],
            None => vec![remote],
        },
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

/// The commit that brings `tree` onto `remote`: `remote` itself when it holds just that, else the
/// `replayed` commits when they end in it, else one new commit with `message`.
fn tip_with(
    root: &Path,
    remote: &str,
    tree: &str,
    replayed: Option<&str>,
    message: &str,
    opts: &GitOptions,
) -> Result<String, SyncError> {
    if tree_of(root, remote, opts)? == tree {
        return Ok(remote.to_owned());
    }
    if let Some(tip) = replayed
        && tree_of(root, tip, opts)? == tree
    {
        return Ok(tip.to_owned());
    }
    commit_tree(root, remote, tree, message, opts)
}

/// The tree of the clean replay in `old`, when a merge ends in the same one, else `None`. That merge
/// takes the team's files as a change of the last old commit: with the new history itself, it would
/// bring back what the team removed.
fn checked(
    root: &Path,
    local: &str,
    remote: &str,
    old: &Old<'_>,
    opts: &GitOptions,
) -> Result<Option<String>, SyncError> {
    let Some(tip) = old.replayed else {
        return Ok(None);
    };
    let slow = &opts.clone().timeout(write_timeout(opts.timeout));
    let files = tree_of(root, remote, opts)?;
    // Nobody sees this commit, so it isn't signed: that could ask for a passphrase.
    let theirs = make_commit(root, &[], old.base, &files, "The team's files", slow)?;
    let bases = [old.base.to_owned()];
    let merged = merge_tips(root, local, &theirs, &bases, opts)?;
    let replayed = tree_of(root, tip, opts)?;
    match merged.filter(|tree| *tree == replayed) {
        Some(tree) if explained(root, old.base, local, remote, &tree, opts)? => Ok(Some(tree)),
        _ => Ok(None),
    }
}

/// The tree that joins `local` and `remote`, or `None` when they clash or git's merge can't be
/// explained. Git merges two merge bases that clash into one without a word, so their own merge
/// has to be clean as well, and to start from one commit.
fn joined(
    root: &Path,
    local: &str,
    remote: &str,
    bases: &[String],
    opts: &GitOptions,
) -> Result<Option<String>, SyncError> {
    let Some(tree) = merge_tips(root, local, remote, bases, opts)? else {
        return Ok(None);
    };
    let base = match bases {
        [base] => base.clone(),
        [first, second] => {
            match self::bases(root, first, second, opts) {
                Ok(shared) if shared.len() == 1 => {}
                Ok(_) | Err(SyncError::NoSharedCommit) => return Ok(None),
                Err(err) => return Err(err),
            }
            match merge_tips(root, first, second, &[], opts)? {
                Some(base) => base,
                None => return Ok(None),
            }
        }
        _ => return Ok(None),
    };
    let explained = explained(root, &base, local, remote, &tree, opts)?;
    Ok(explained.then_some(tree))
}

/// Whether `tree`, git's merge of `local` and `remote` from `base`, keeps what each side did. Git
/// can take two files for a rename that nobody made, and then drops one of them without a word. So
/// a path must be as the side that changed it left it. The exception is a change that git took
/// along to a file's new name: one is missing at the old name for each new name that differs.
fn explained(
    root: &Path,
    base: &str,
    local: &str,
    remote: &str,
    tree: &str,
    opts: &GitOptions,
) -> Result<bool, SyncError> {
    let sides = [
        changed(root, base, local, opts)?,
        changed(root, base, remote, opts)?,
    ];
    let merged = changed(root, base, tree, opts)?;
    let paths: BTreeSet<_> = (sides.iter().chain([&merged]))
        .flat_map(BTreeMap::keys)
        .collect();
    // For each side: the other's changes to files it moved away, which the merge lacks there, and
    // how many of its new files the merge has with something else in them.
    let mut lost = [Vec::new(), Vec::new()];
    let mut taken = [0, 0];
    for path in paths {
        let now = merged.get(path);
        let [mine, theirs] = [&sides[0], &sides[1]].map(|side| side.get(path));
        let (side, one) = match (mine, theirs) {
            (Some(l), Some(r)) if !l.same(r) => {
                // Text that both changed is git's to merge, but it has to be there.
                if now.map_or(!l.added, |now| now.mode != GONE) {
                    continue;
                }
                match (l.mode == GONE, r.mode == GONE) {
                    (true, _) => lost[0].push(r),
                    (_, true) => lost[1].push(l),
                    _ => return Ok(false),
                }
                continue;
            }
            (Some(l), None) => (0, l),
            (_, Some(r)) => (1, r),
            (None, None) => return Ok(false),
        };
        if now.is_some_and(|now| now.same(one)) {
            continue;
        }
        let alone = mine.is_none() || theirs.is_none();
        if !(alone && one.added && now.is_some()) {
            return Ok(false);
        }
        taken[side] += 1;
    }
    for (side, lost) in lost.iter().enumerate() {
        let other = &sides[1 - side];
        // A side can have made the other's change itself, in the file under its new name.
        let mut moved: Vec<_> = (sides[side].iter())
            .filter(|(path, new)| new.added && !other.contains_key(*path))
            .filter(|(path, new)| merged.get(*path).is_some_and(|now| now.same(new)))
            .map(|(_, new)| new)
            .collect();
        let mut open = 0;
        for change in lost {
            match moved.iter().position(|new| new.same(change)) {
                Some(at) => {
                    moved.swap_remove(at);
                }
                None => open += 1,
            }
        }
        if open != taken[side] {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The tree of git's merge of `local` into `remote`, or `None` when git stopped or failed. A file
/// that only one side has, counted from `bases`, under a new name, is taken when nothing else is
/// left open. Runs in a temporary worktree inside the git dir that is gone afterwards; HEAD, the
/// branch, the index and the user's files stay as they are.
fn merge_tips(
    root: &Path,
    local: &str,
    remote: &str,
    bases: &[String],
    opts: &GitOptions,
) -> Result<Option<String>, SyncError> {
    beside(root, remote, opts, |at, no_hooks, opts| {
        let write =
            |args: &[&str], input| no_hooks.output(args, &Place::default(), input, at, opts);
        match merge_in(no_hooks, at, local, opts)? {
            Merge::Clean => {}
            Merge::Failed => return Ok(None),
            Merge::Stopped => {
                let mine = changed_since(at, bases, local, opts)?;
                let theirs = changed_since(at, bases, remote, opts)?;
                let Some(entries) = one_sided(at, &mine, &theirs, opts)? else {
                    return Ok(None);
                };
                write(&["update-index", "-z", "--index-info"], Some(entries))?;
            }
        }
        write(&["write-tree"], None).map(Some)
    })
}

/// How git's merge in a worktree ended.
enum Merge {
    Clean,
    /// It left something open.
    Stopped,
    /// It ran, but made no merge.
    Failed,
}

/// Merge `local` into the worktree `at` without a commit. An error only when git did not run to its
/// end.
fn merge_in(
    no_hooks: &NoHooks,
    at: &Path,
    local: &str,
    opts: &GitOptions,
) -> Result<Merge, SyncError> {
    // Git below 2.32 names `ort` but can't merge with it. `recursive` second, since up to 2.47 it
    // doesn't record the base of a file that one side renamed.
    for strategy in ["ort", "recursive"] {
        let merge = [
            &SPARSE[..],
            &[
                "-c",
                "rerere.enabled=false",
                "merge",
                "-q",
                "-s",
                strategy,
                "--no-commit",
                "--no-ff",
                "--no-verify-signatures",
                "--no-autostash",
                local,
            ],
        ]
        .concat();
        let out = run::git(&no_hooks.before(&merge), at, opts).map_err(from_git)?;
        let heads = run::git_paths(at, opts, &["MERGE_HEAD"])
            .ok_or_else(|| failed("git did not name the files of its merge".to_owned()))?;
        if heads.iter().any(|head| head.exists()) {
            return Ok(match out.status.code() {
                Some(0) => Merge::Clean,
                Some(1) => Merge::Stopped,
                _ => Merge::Failed,
            });
        }
    }
    Ok(Merge::Failed)
}

/// What to put into the index of the stopped merge in `at` when all that is open are files that one
/// side renamed and the other deleted, else `None`. Git records those as the base and that side.
fn one_sided(
    at: &Path,
    mine: &BTreeMap<Vec<u8>, Entry>,
    theirs: &BTreeMap<Vec<u8>, Entry>,
    opts: &GitOptions,
) -> Result<Option<Vec<u8>>, SyncError> {
    let args = ["ls-files", "-u", "-z"];
    let out = run::git(&args, at, opts).map_err(from_git)?;
    if !out.status.success() {
        return Err(from_git(out.failed(&args)));
    }
    // Each path with its stages and, without their number, what they hold.
    let mut open: BTreeMap<&[u8], Vec<(u8, &[u8])>> = BTreeMap::new();
    for line in out.stdout.split(|&b| b == 0).filter(|l| !l.is_empty()) {
        // `<mode> <id> <stage>`, a tab, then the path.
        let tab = line.iter().position(|&b| b == b'\t');
        let parts = tab.map(|tab| (&line[..tab], &line[tab + 1..]));
        let Some(([entry @ .., stage], path)) = parts else {
            let line = String::from_utf8_lossy(line);
            return Err(failed(format!("unexpected ls-files output: {line}")));
        };
        open.entry(path).or_default().push((*stage, entry));
    }
    let mut taken = Vec::new();
    for (path, stages) in &open {
        let (by_me, by_them) = (mine.contains_key(*path), theirs.contains_key(*path));
        let entry = match (&stages[..], by_me, by_them) {
            ([(b'1', _), (b'3', entry)], true, false) => entry,
            ([(b'1', _), (b'2', entry)], false, true) => entry,
            _ => return Ok(None),
        };
        taken.extend_from_slice(entry);
        taken.extend_from_slice(b"0\t");
        taken.extend_from_slice(path);
        taken.push(0);
    }
    Ok((!taken.is_empty()).then_some(taken))
}

/// Limit the temporary worktree at `at` to its `.gitattributes` files. Refused when git names a
/// sparse file of any other worktree, since that one would be the user's own.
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
    // Git records there which worktree the folder belongs to, as the path of its `.git` file.
    let record = fs::read_to_string(own.join("gitdir"))?;
    let record = own.join(record.strip_suffix('\n').unwrap_or(&record));
    let belongs = match record.parent() {
        Some(folder) => folder.canonicalize()? == at.canonicalize()?,
        None => false,
    };
    if !belongs {
        return Err(failed(format!(
            "{} belongs to another worktree",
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

/// Move `branch` and the user's files from `local` to `target`, or leave both as they were. A
/// save, a commit or a switch in the way is `Dirty`; an edit that `status` does not show, or a
/// merge the user has open, is `Failed`; two names in `target` that are one file here are `Twins`; a
/// file in the way that git does not track here is `InTheWay`, a git repository of its own that would
/// be written into is `RepositoryInTheWay`.
fn move_to(
    root: &Path,
    branch: &str,
    local: &str,
    target: &str,
    opts: &GitOptions,
) -> Result<(), SyncError> {
    let guard = &lock_moves(root, opts)?;
    move_under(guard, root, branch, local, target, Mover::Reset, opts).map(drop)
}

/// `move_to` with git's fast-forward; `upstream` is its name for the error. It does not look for
/// two names that are one file here, and is `Partial` when git stopped halfway and that could not
/// be undone. Returns the top folder, since the move may have taken `root` with it.
pub(super) fn merge_to(
    root: &Path,
    branch: &str,
    upstream: &str,
    local: &str,
    target: &str,
    opts: &GitOptions,
) -> Result<PathBuf, SyncError> {
    let guard = &lock_moves(root, opts)?;
    let mover = Mover::Merge { upstream };
    move_under(guard, root, branch, local, target, mover, opts)
}

/// The lock that every move and undo in this repository takes.
fn lock_moves(root: &Path, opts: &GitOptions) -> Result<MoveLock, SyncError> {
    let opts = &opts.clone().timeout(write_timeout(opts.timeout));
    settle::take_lock(named_git_dir(root, opts)?).map_err(failed)
}

/// What takes the branch and the files to the target.
#[derive(Clone, Copy)]
enum Mover<'a> {
    Reset,
    /// Git's own fast-forward, with its hooks and its check of signatures.
    Merge {
        upstream: &'a str,
    },
}

/// `move_to` or `merge_to` for a caller that holds the lock. Returns the top folder.
fn move_under(
    guard: &MoveLock,
    root: &Path,
    branch: &str,
    local: &str,
    target: &str,
    mover: Mover<'_>,
    opts: &GitOptions,
) -> Result<PathBuf, SyncError> {
    let opts = &opts.clone().timeout(write_timeout(opts.timeout));
    if let Some(lock) = known_lock(root, Some(branch), opts).map_err(failed)? {
        return Err(SyncError::Busy { lock });
    }
    // One record at most. The caller has settled, so this one is another window's. Where that moved
    // the branch too, `Dirty` has the caller start over, which settles the record.
    if settle::waiting(root, opts).map_err(from_git)? {
        stands(root, branch, local, opts)?;
        return Err(failed(settle::BUSY.to_owned()));
    }
    // Callers of the merge that need this ask for it themselves.
    if let Mover::Reset = mover {
        refuse_pair(root, local, target, opts)?;
    }
    // Asked before the move, which may take the folder `root` with it, also when it fails.
    let top = settle::top_folder(root, opts).map_err(from_git)?;
    let gone = settle::prove(root, guard, local, target, opts);
    let gone = gone.map_err(|e| failed(redact_url(&e)))?;
    stands(root, branch, local, opts)?;
    // After the slow checks and before the move is recorded, so a refusal has nothing to undo.
    refuse_own(root, local, target, opts)?;
    // A file touched but not changed would make the reset refuse; what git thinks of it is no
    // matter.
    let _ = run::git_write(&["update-index", "-q", "--refresh"], &[], root, opts);
    let id = settle::make_ref(root, local, target, opts).map_err(from_git)?;
    // Another program may have committed or switched since; the reset would drop that commit.
    if let Err(e) = stands(root, branch, local, opts) {
        let _ = settle::drop_ref(root, settle::MOVE_REF, &id, opts);
        return Err(e);
    }
    let mut args = vec!["-c", "submodule.recurse=false"];
    args.extend_from_slice(match mover {
        Mover::Reset => &["reset", "-q", "--keep"],
        Mover::Merge { .. } => &["merge", "--ff-only", "--no-autostash"],
    });
    args.push(target);
    // A fresh flag: nothing may stop git while it writes files.
    // Each line is looked at as it comes: only the last ones are kept, and a merge names every file.
    let mut refusal = false;
    let look = &mut |line: &str| refusal |= refused(line);
    let error = match git_stream(&args, root, opts, &CancelFlag::new(), look) {
        // Never `finish`, which would undo the pull if HEAD is back at `local` by now. What could
        // not be closed or removed is still on record, and the next settling call names it.
        Ok(done) if done.success => {
            let _ = settle::moved(&top, guard, &id, (local, target), &gone, opts);
            return Ok(top);
        }
        Ok(done) if refusal => {
            let _ = settle::drop_ref(root, settle::MOVE_REF, &id, opts);
            // An edit git was told not to look at can't be committed, so only git's text helps.
            return Err(match branch::ready(root, opts, Untracked::Refuse) {
                Ok(_) => failed(redact_url(&done.text())),
                Err(e) => from_switch(e),
            });
        }
        Ok(done) => match (mover, run::refused_lock(&done.stderr, root)) {
            // `merge_failed` looks at the index, so the undo has to come first.
            (Mover::Merge { upstream }, _) => {
                let _ = settle::finish(&top, guard, &id, local, target, opts);
                return Err(merge_failed(&top, upstream, &done.text(), opts));
            }
            (Mover::Reset, Some(lock)) => SyncError::Busy { lock },
            (Mover::Reset, None) => failed(redact_url(&done.text())),
        },
        Err(StreamError::Io(e)) => SyncError::Io(e),
        Err(StreamError::Cancelled { .. }) => failed("git was cancelled".to_owned()),
    };
    // An undo that fails keeps the ref, and the next call repeats it; the first error says why.
    let _ = settle::finish(&top, guard, &id, local, target, opts);
    Err(error)
}

/// `Twins` when `target` holds two names that this disk takes for one; `local` says which of them
/// the person can rename.
pub(super) fn refuse_pair(
    root: &Path,
    local: &str,
    target: &str,
    opts: &GitOptions,
) -> Result<(), SyncError> {
    let top = settle::top_folder(root, opts).map_err(from_git)?;
    let found = twins::pair_in(&top, target, opts).map_err(from_git)?;
    let Some(Pair { first, second }) = found else {
        return Ok(());
    };
    // Git compares these names exactly on every disk, and finds a folder too.
    let has = |name: &str| verify(root, &format!("{local}:{name}"), opts);
    let (name, other, here) = match (has(&first)?, has(&second)?) {
        (Some(_), None) => (first, second, true),
        (None, Some(_)) => (second, first, true),
        _ => (first, second, false),
    };
    Err(SyncError::Twins { name, other, here })
}

/// `Dirty` unless HEAD is on `branch` and at `local`, and `Failed` while a merge or conflicts of
/// the user's are open there, which a reset would drop.
pub(super) fn stands(
    root: &Path,
    branch: &str,
    local: &str,
    opts: &GitOptions,
) -> Result<(), SyncError> {
    match current_branch(root, opts) {
        Ok(name) if name == branch => {}
        Ok(_) | Err(SyncError::Detached) => return Err(SyncError::Dirty),
        Err(e) => return Err(e),
    }
    if verify(root, "HEAD", opts)?.as_deref() != Some(local) {
        return Err(SyncError::Dirty);
    }
    let text = match settle::open_work(root, opts).map_err(from_git)? {
        None => return Ok(()),
        Some(Open::Merge) => "A merge is still open here. Finish or abort it, then try again.",
        Some(Open::Conflicts) => {
            "Some files still have conflicts from git. Resolve them, then try again."
        }
    };
    Err(failed(text.to_owned()))
}

/// Whether `line` says that `reset --keep`, `merge --ff-only` or `switch` refused, which all do
/// before they change a file: over the user's work, for a merge over a signature, and for a switch
/// over its branch.
pub(super) fn refused(line: &str) -> bool {
    const REFUSALS: [&str; 17] = [
        "error: Entry '",
        "error: Untracked working tree file '",
        "error: Updating '",
        "fatal: Cannot do a keep reset in the middle of a merge.",
        "error: Your local changes to the following files would be overwritten by merge:",
        "error: The following untracked working tree files would be overwritten by merge:",
        "error: The following untracked working tree files would be removed by merge:",
        "error: Updating the following directories would lose untracked files in them:",
        "error: Merging is not possible because you have unmerged files.",
        "fatal: You have not concluded your merge",
        "fatal: You have not concluded your cherry-pick",
        "error: Your local changes to the following files would be overwritten by checkout:",
        "error: The following untracked working tree files would be overwritten by checkout:",
        "error: The following untracked working tree files would be removed by checkout:",
        "error: you need to resolve your current index first",
        "fatal: cannot switch branch while ",
        "fatal: invalid reference: ",
    ];
    REFUSALS.iter().any(|start| line.starts_with(start))
        || line.starts_with("fatal: '")
            // The second is how git before 2.43 says it.
            && ["' is already used by worktree at '", "' is already checked out at '"]
                .iter()
                .any(|held| line.contains(held))
        || refused_signature(line)
}

/// Whether `line` is git's refusal of a commit for its signature. A hook may start its own words
/// the same way, and it speaks after the files are written.
fn refused_signature(line: &str) -> bool {
    const REASONS: [&str; 3] = [
        "does not have a GPG signature",
        "has a bad GPG signature",
        "has an untrusted GPG signature",
    ];
    let rest = line.strip_prefix("fatal: Commit ");
    rest.and_then(|rest| rest.split_once(' '))
        .is_some_and(|(id, why)| {
            id.bytes().all(|b| b.is_ascii_hexdigit())
                && REASONS.iter().any(|reason| why.starts_with(reason))
        })
}

/// After a merge or a replay that stopped: copy out each conflicted path's local bytes, and only once
/// they are all on disk move to `remote`, with every other local change in one commit on top. `Twins`
/// when that holds two names that are one file here, `FileAgainstFolder` when one of mine takes the
/// place of something on `remote`, `InTheWay` when it would replace a file that git does not track,
/// `RepositoryInTheWay` when it would write into a git repository of its own.
/// An error leaves the copies as they were. What is local and what is the remote's counts from
/// the last commit of the `old` history, or without one from every merge base. With a replay in
/// `old`, what only I changed is a conflict too where the replay left it different: it can hold what
/// the team took out.
fn fall_back(
    root: &Path,
    branch: &str,
    local: &str,
    remote: &str,
    copies: &Path,
    old: Option<Old<'_>>,
    opts: &GitOptions,
) -> Result<RebasePulled, SyncError> {
    let base = old.map(|old| old.base);
    let bases = match base {
        None => bases(root, local, remote, opts)?,
        Some(base) => vec![base.to_owned()],
    };
    let mine = match base {
        None => changed_since(root, &bases, local, opts)?,
        Some(base) => {
            let mut mine = changed(root, base, local, opts)?;
            // A part of the new history that I merged by hand is not mine: what the team deleted
            // since would come back.
            if let Some(merged) = merge_base(root, local, remote, opts)?
                && !is_ancestor(root, &merged, base, opts).map_err(from_git)?
            {
                let since = changed(root, &merged, local, opts)?;
                mine.retain(|path, _| since.contains_key(path));
            }
            mine
        }
    };
    let theirs = changed_since(root, &bases, remote, opts)?;
    // Held to the end: another window's pull must not meet copies that this one may take back.
    let guard = lock_moves(root, opts)?;
    let replayed = match old.and_then(|old| old.replayed) {
        Some(tip) => Some(changed(root, remote, tip, opts)?),
        None => None,
    };
    let kept = |path: &Vec<u8>, l: &Entry| match &replayed {
        Some(all) => (all.get(path)).is_some_and(|r| r.same(l)),
        None => true,
    };
    let alone = |(path, l): &(&Vec<u8>, &Entry)| match theirs.get(*path) {
        None => kept(path, l),
        // The same text on both sides and a mode that only I set.
        Some(r) => base.is_none() && l.id == r.id && l.mode != r.mode && !r.new_mode,
    };
    let mut alone: Vec<_> = mine.iter().filter(alone).collect();
    // A file whose new name clashes would be gone under both names, so it stays at the old one.
    let sent: BTreeSet<_> = alone.iter().map(|(path, _)| *path).collect();
    let clashing = |path: &Vec<u8>| {
        !sent.contains(path)
            && mine.get(path).is_some_and(|l| {
                l.added && l.mode != GONE && theirs.get(path).is_none_or(|r| r.id != l.id)
            })
    };
    let mut held = BTreeSet::new();
    if mine.keys().any(clashing) {
        for base in &bases {
            let moved = renamed(root, base, local, opts)?.into_iter();
            held.extend(moved.filter(|(new, _)| clashing(new)).map(|(_, old)| old));
        }
    }
    alone.retain(|(path, _)| !held.contains(*path));
    let target = match alone.is_empty() {
        true => remote.to_owned(),
        false => commit_on(&guard, root, remote, &alone, opts)?,
    };
    refuse_pair(root, local, &target, opts)?;
    let mut paths = Vec::new();
    let mut texts = Vec::new();
    let mut shown = None;
    for (path, l) in &mine {
        // What the team left alone is there as it was in the last old commit.
        let gone = match theirs.get(path) {
            Some(r) if l.id == r.id => continue,
            Some(r) => r.mode == GONE,
            None if kept(path, l) && !held.contains(path) => continue,
            None => l.added,
        };
        let kind = match (l.mode == GONE, gone) {
            (true, _) => ConflictKind::DeletedLocally,
            (_, true) => ConflictKind::DeletedRemotely,
            _ => ConflictKind::BothChanged,
        };
        // A submodule that both moved has no text to keep. Where git was told to hide it, theirs
        // stays, since a failure would stop every pull.
        if l.mode == SUBMODULE {
            let shown = match &mut shown {
                Some(shown) => shown,
                none => none.insert(listed_since(root, &bases, local, &[], opts)?),
            };
            if !shown.contains_key(path) {
                continue;
            }
        }
        let name = String::from_utf8_lossy(path).into_owned();
        let rel = settle::rel_path(path)
            .map_err(|_| failed(format!("{name} is no file name on this computer")))?;
        let text = match kind {
            ConflictKind::DeletedLocally => None,
            _ => Some(contents(root, &l.id, opts)?),
        };
        texts.push((rel, text));
        paths.push(ConflictPath { path: name, kind });
    }
    // Whatever was saved or committed meanwhile must stop the move before the first copy.
    stands(root, branch, local, opts)?;
    branch::ready(root, opts, Untracked::Refuse).map_err(from_switch)?;
    refuse_own(root, local, &target, opts)?;
    let mut kept = Kept::default();
    for (rel, text) in texts {
        let mark = deleted_marks(copies).join(&rel);
        match text {
            // The mark is empty, its path is the whole message.
            None => kept.put(mark, Some(Vec::new()))?,
            // The newest conflict on a path wins, so a copy replaces an older delete's mark.
            Some(text) => {
                kept.put(copies.join(&rel), Some(text))?;
                kept.put(mark, None)?;
            }
        }
    }
    let moved = move_under(&guard, root, branch, local, &target, Mover::Reset, opts);
    // Once HEAD has left my commit, or may have, these can be the only copies in sight.
    if moved.is_ok() || !head(root, opts).is_ok_and(|at| at == local) {
        kept.files.clear();
        kept.folders.clear();
    }
    moved.map(|_| RebasePulled::Conflicted { to: target, paths })
}

/// The commits that `local` and `remote` are compared with: all of their merge bases, never none.
/// `NoSharedCommit` without one.
pub(super) fn bases(
    root: &Path,
    local: &str,
    remote: &str,
    opts: &GitOptions,
) -> Result<Vec<String>, SyncError> {
    let args = ["merge-base", "--all", local, remote];
    let out = run::git(&args, root, opts).map_err(from_git)?;
    if !matches!(out.status.code(), Some(0 | 1)) {
        return Err(from_git(out.failed(&args)));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let bases: Vec<_> = text.lines().map(str::to_owned).collect();
    match bases.is_empty() {
        true => Err(SyncError::NoSharedCommit),
        false => Ok(bases),
    }
}

/// The last commit that `a` and `b` share, `None` when they share nothing.
fn merge_base(
    root: &Path,
    a: &str,
    b: &str,
    opts: &GitOptions,
) -> Result<Option<String>, SyncError> {
    let args = ["merge-base", a, b];
    let out = run::git(&args, root, opts).map_err(from_git)?;
    match out.status.code() {
        Some(0) => Ok(Some(String::from_utf8_lossy(&out.stdout).trim().to_owned())),
        Some(1) => Ok(None),
        _ => Err(from_git(out.failed(&args))),
    }
}

type Bytes = Option<Vec<u8>>;

/// The copies and marks one pull wrote: each path with what it held before and what it was given,
/// `None` for no file. Dropped, it takes back those that nobody has changed since.
#[derive(Default)]
struct Kept {
    files: Vec<(PathBuf, Bytes, Bytes)>,
    folders: Vec<PathBuf>,
}

impl Kept {
    fn put(&mut self, at: PathBuf, new: Option<Vec<u8>>) -> io::Result<()> {
        let old = held(&at)?;
        if new.is_some() {
            let parents = at.ancestors().skip(1);
            let missing: Vec<_> = parents.take_while(|dir| !dir.exists()).collect();
            let missing = missing.into_iter().rev().map(Path::to_owned);
            self.folders.extend(missing);
        }
        let done = set(&at, new.as_deref());
        self.files.push((at, old, new));
        done
    }
}

impl Drop for Kept {
    fn drop(&mut self) {
        for (at, old, new) in self.files.drain(..).rev() {
            if held(&at).is_ok_and(|now| now == new) {
                let _ = set(&at, old.as_deref());
            }
        }
        // Only an empty folder can be removed this way.
        for folder in self.folders.drain(..).rev() {
            let _ = fs::remove_dir(folder);
        }
    }
}

/// Whether there is no file at a path. The mark of a deleted `a` can be where `a/x` needs a folder.
fn is_missing(err: &io::Error) -> bool {
    use io::ErrorKind::{NotADirectory, NotFound};
    matches!(err.kind(), NotFound | NotADirectory)
}

fn held(at: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(at) {
        Err(e) if is_missing(&e) => Ok(None),
        read => read.map(Some),
    }
}

/// Write `bytes` to `at` through a synced temporary file beside it; `None` removes the file.
fn set(at: &Path, bytes: Option<&[u8]>) -> io::Result<()> {
    let Some(bytes) = bytes else {
        return match fs::remove_file(at) {
            Err(e) if is_missing(&e) => Ok(()),
            done => done,
        };
    };
    let dir = at
        .parent()
        .ok_or_else(|| io::Error::other("a copy needs a parent folder"))?;
    fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    crate::file_replace::persist_over(tmp, at)
}

/// A commit on `remote` with `changes` on top, made in an index of its own: the user's index and
/// files are not touched, and no path is an argument. `FileAgainstFolder` when one of them would
/// take the place of anything else on `remote`.
fn commit_on(
    guard: &MoveLock,
    root: &Path,
    remote: &str,
    changes: &[(&Vec<u8>, &Entry)],
    opts: &GitOptions,
) -> Result<String, SyncError> {
    let opts = &opts.clone().timeout(write_timeout(opts.timeout));
    // Without the lock another holder would clear the folder, and git takes a missing index for
    // an empty one.
    let mut folder = tempfile::Builder::new();
    let folder = folder.prefix(settle::FOLDER).tempdir_in(&guard.dir)?;
    let index = folder.path().join("index");
    let place = Place {
        index: Some(&index),
        work_tree: None,
    };
    let no_hooks = NoHooks::new(&guard.dir);
    let git = |args: &[&str], input| no_hooks.output(args, &place, input, root, opts);
    // Removals go first: such a name may be the folder of a new one.
    let given = changes;
    let mut changes = given.to_vec();
    changes.sort_by_key(|(_, entry)| entry.mode != GONE);
    let mut input = Vec::new();
    for (path, Entry { mode, id, .. }) in changes {
        input.extend_from_slice(format!("{mode} {id}\t").as_bytes());
        input.extend_from_slice(path);
        input.push(0);
    }
    git(&["read-tree", remote], None)?;
    git(&["update-index", "-z", "--index-info"], Some(input))?;
    let tree = git(&["write-tree"], None)?;
    // Before signing, which may ask for a passphrase.
    refuse_dropped(root, remote, &tree, given, opts)?;
    commit_tree(root, remote, &tree, FALLBACK_MESSAGE, opts)
}

/// A commit of `tree` on `parent`, signed when the user has commits signed. No ref names it.
fn commit_tree(
    root: &Path,
    parent: &str,
    tree: &str,
    message: &str,
    opts: &GitOptions,
) -> Result<String, SyncError> {
    let opts = &opts.clone().timeout(write_timeout(opts.timeout));
    // Only `git commit` follows this setting by itself.
    let sign = settle::config_bool(root, "commit.gpgSign", false, opts).map_err(from_git)?;
    let sign = if sign { &["-S"][..] } else { &[] };
    make_commit(root, sign, parent, tree, message, opts)
}

/// `git commit-tree` with `flags`, without a hook.
fn make_commit(
    root: &Path,
    flags: &[&str],
    parent: &str,
    tree: &str,
    message: &str,
    opts: &GitOptions,
) -> Result<String, SyncError> {
    let args = ["-p", parent, "-m", message, tree];
    let args = [&["commit-tree"], flags, &args].concat();
    let no_hooks = NoHooks::new(&named_git_dir(root, opts)?);
    no_hooks.output(&args, &Place::default(), None, root, opts)
}

/// The id of the tree of `commit`.
fn tree_of(root: &Path, commit: &str, opts: &GitOptions) -> Result<String, SyncError> {
    let tree = format!("{commit}^{{tree}}");
    verify(root, &tree, opts)?.ok_or_else(|| failed(format!("git does not know {commit}")))
}

/// `FileAgainstFolder` when `tree` differs from `remote` in a path that is not in `given`: git
/// dropped it for one of those. Changes nothing.
fn refuse_dropped(
    root: &Path,
    remote: &str,
    tree: &str,
    given: &[(&Vec<u8>, &Entry)],
    opts: &GitOptions,
) -> Result<(), SyncError> {
    let given: HashMap<&[u8], &Entry> = given.iter().map(|(p, e)| (p.as_slice(), *e)).collect();
    let differs = changed(root, remote, tree, opts)?;
    let Some(lost) = differs.keys().find(|path| !given.contains_key(&path[..])) else {
        return Ok(());
    };
    let stays = |path: &[u8]| given.get(path).is_some_and(|entry| entry.mode != GONE);
    let mut folders = (0..lost.len()).filter(|&at| lost[at] == b'/');
    let name = match folders.find(|&at| stays(&lost[..at])) {
        Some(at) => &lost[..at],
        None => &lost[..],
    };
    let below = |path: &&[u8]| {
        path.strip_prefix(name)
            .is_some_and(|rest| rest.starts_with(b"/"))
    };
    let mine = stays(name) || given.keys().any(|path| below(path) && stays(path));
    let name = String::from_utf8_lossy(name).into_owned();
    Err(match mine {
        true => SyncError::FileAgainstFolder { name, here: true },
        false => failed(format!(
            "The pull would have dropped {name}, which your team has, so nothing was changed."
        )),
    })
}

/// Git's mode and id of a path in a commit; `GONE` and zeros where the commit lacks it.
struct Entry {
    mode: String,
    id: String,
    /// Whether a commit it was compared with has another mode there, or no such path.
    new_mode: bool,
    /// Whether a commit it was compared with lacks the path.
    added: bool,
}

impl Entry {
    /// Whether both are the same file, or both none.
    fn same(&self, other: &Self) -> bool {
        (&self.mode, &self.id) == (&other.mode, &other.id)
    }
}

const GONE: &str = "000000";
const SUBMODULE: &str = "160000";

/// The paths that differ between `from` and `to`, renames counted as a delete and an add, each
/// as it is in `to`. Submodules that git was told to hide are in it too.
fn changed(
    root: &Path,
    from: &str,
    to: &str,
    opts: &GitOptions,
) -> Result<BTreeMap<Vec<u8>, Entry>, SyncError> {
    listed(root, from, to, &["--ignore-submodules=none"], opts)
}

/// `changed` from each of `bases`, as one list.
fn changed_since(
    root: &Path,
    bases: &[String],
    to: &str,
    opts: &GitOptions,
) -> Result<BTreeMap<Vec<u8>, Entry>, SyncError> {
    listed_since(root, bases, to, &["--ignore-submodules=none"], opts)
}

/// `listed` from each of `bases`, as one list.
fn listed_since(
    root: &Path,
    bases: &[String],
    to: &str,
    flags: &[&str],
    opts: &GitOptions,
) -> Result<BTreeMap<Vec<u8>, Entry>, SyncError> {
    let mut all: BTreeMap<Vec<u8>, Entry> = BTreeMap::new();
    for base in bases {
        for (path, entry) in listed(root, base, to, flags, opts)? {
            // Each list has the path as it is in `to`, so only the comparison can differ.
            let (new_mode, added) = (entry.new_mode, entry.added);
            let seen = all.entry(path).or_insert(entry);
            seen.new_mode |= new_mode;
            seen.added |= added;
        }
    }
    Ok(all)
}

/// `changed` with `flags` for git; without one, what git was told to hide is left out.
fn listed(
    root: &Path,
    from: &str,
    to: &str,
    flags: &[&str],
    opts: &GitOptions,
) -> Result<BTreeMap<Vec<u8>, Entry>, SyncError> {
    let args = [
        &["diff-tree", "-r", "-z", "--no-renames"],
        flags,
        &[from, to],
    ]
    .concat();
    let out = run::git(&args, root, opts).map_err(from_git)?;
    if !out.status.success() {
        return Err(from_git(out.failed(&args)));
    }
    let mut fields = out.stdout.split(|&b| b == 0);
    let mut changed = BTreeMap::new();
    while let (Some(meta), Some(path)) = (fields.next(), fields.next()) {
        // `:<old mode> <new mode> <old id> <new id> <letter>`, then the path.
        let meta = String::from_utf8_lossy(meta);
        let [old_mode, mode, _, id, _] = meta.split(' ').collect::<Vec<_>>()[..] else {
            return Err(failed(format!("unexpected diff-tree output: {meta}")));
        };
        let old_mode = old_mode.trim_start_matches(':');
        let entry = Entry {
            mode: mode.to_owned(),
            id: id.to_owned(),
            new_mode: old_mode != mode,
            added: old_mode == GONE,
        };
        changed.insert(path.to_vec(), entry);
    }
    Ok(changed)
}

/// The files that `to` has under another name than `from`, the new name first.
fn renamed(
    root: &Path,
    from: &str,
    to: &str,
    opts: &GitOptions,
) -> Result<BTreeMap<Vec<u8>, Vec<u8>>, SyncError> {
    let args = ["diff-tree", "-r", "-z", "-M", "--diff-filter=R", from, to];
    let out = run::git(&args, root, opts).map_err(from_git)?;
    if !out.status.success() {
        return Err(from_git(out.failed(&args)));
    }
    // Each is a line about both, the old name and the new one.
    let mut fields = out.stdout.split(|&b| b == 0).map(<[u8]>::to_vec);
    let mut all = BTreeMap::new();
    while let (Some(_), Some(old), Some(new)) = (fields.next(), fields.next(), fields.next()) {
        all.insert(new, old);
    }
    Ok(all)
}

/// The bytes of blob `id`.
fn contents(root: &Path, id: &str, opts: &GitOptions) -> Result<Vec<u8>, SyncError> {
    let args = ["cat-file", "blob", id];
    let out = run::git(&args, root, opts).map_err(from_git)?;
    match out.status.success() {
        true => Ok(out.stdout),
        false => Err(from_git(out.failed(&args))),
    }
}

/// The folder beside `copies` that remembers each conflicted local delete as an empty file at
/// its path, since such a conflict leaves no copy behind to show it after a restart.
pub(crate) fn deleted_marks(copies: &Path) -> PathBuf {
    let mut name = copies.as_os_str().to_owned();
    name.push(".deleted");
    PathBuf::from(name)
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
        let got = replay(&bed.root, &local, &remote, None, &bed.opts).unwrap();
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
        let got = replay(&bed.root, &local, &remote, None, &bed.opts).unwrap();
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
        let got = replay(&bed.root, &local, &remote, None, &bed.opts).unwrap();
        assert!(matches!(got, Replayed::Clean(_)), "{got:?}");
        assert!(bed.left("apinata-replay-").is_empty());
        assert_eq!(worktrees(&bed), 1);
    }

    /// `main` with `mine.txt` and an edit of `f`, and a teammate's edit elsewhere in `f`.
    fn mergeable(bed: &Bed) -> (String, String) {
        let text = |first, last| format!("{first}\n1\n2\n3\n4\n5\n6\n7\n8\n{last}\n");
        let (base, mine, theirs) = (text("a", "b"), text("m", "b"), text("a", "t"));
        forked(
            bed,
            &[("f", Some(base.as_str()))],
            &[("f", Some(mine.as_str())), ("mine.txt", Some("m\n"))],
            &[("f", Some(theirs.as_str()))],
        )
    }

    /// Nothing moved and nothing of the merge is left.
    fn untouched(bed: &Bed, local: &str) {
        assert_eq!(
            (bed.head(), bed.status()),
            (local.to_owned(), String::new())
        );
        assert!(bed.left("apinata-replay-").is_empty());
        assert_eq!(worktrees(bed), 1);
    }

    fn merged(bed: &Bed, local: &str, remote: &str, opts: &GitOptions) -> Option<String> {
        let bases = bases(&bed.root, local, remote, opts).unwrap();
        merge_tips(&bed.root, local, remote, &bases, opts).unwrap()
    }

    #[test]
    fn a_clean_merge_gives_the_tree_of_an_ordinary_one() {
        let bed = Bed::new();
        let (local, remote) = mergeable(&bed);
        let got = merged(&bed, &local, &remote, &bed.opts);
        untouched(&bed, &local);
        bed.git(&["merge", "-q", "-m", "m", &remote]);
        let tree = bed.git(&["rev-parse", "HEAD^{tree}"]).trim().to_owned();
        assert_eq!(got, Some(tree));
    }

    #[test]
    fn files_that_one_side_renamed_are_taken_when_nothing_else_is_open() {
        let long = Some("1\n2\n3\n4\n5\n6\n7\n8\n");
        let base: Edits<'_> = &[("f", long), ("k", Some("k\n"))];
        // Mine, theirs, and the names in the tree, if there is one.
        let rows: [(Edits<'_>, Edits<'_>, Option<&str>); 5] = [
            (&[("f", None), ("g", long)], &[("f", None)], Some("g\nk\n")),
            (&[("f", None)], &[("f", None), ("g", long)], Some("g\nk\n")),
            // Two names for one file.
            (
                &[("f", None), ("g", long)],
                &[("f", None), ("h", long)],
                None,
            ),
            // `f` is in both lists, though its stages are those of a rename.
            (&[("f", Some("mine\n"))], &[("f", None)], None),
            // A clash beside the rename.
            (
                &[("f", None), ("g", long), ("k", Some("mine\n"))],
                &[("f", None), ("k", Some("theirs\n"))],
                None,
            ),
        ];
        for (mine, theirs, want) in rows {
            let bed = Bed::new();
            let (local, remote) = forked(&bed, base, mine, theirs);
            let got = merged(&bed, &local, &remote, &bed.opts);
            let names = got.map(|tree| bed.git(&["ls-tree", "--name-only", &tree]));
            assert_eq!(names.as_deref(), want);
            let got = merge_tips(&bed.root, &local, &remote, &[], &bed.opts).unwrap();
            assert_eq!(got, None, "without bases nothing is one side's");
            untouched(&bed, &local);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_merge_whose_worktree_is_cleared_is_an_error() {
        // During the merge, and once the tree is being written.
        for body in [
            "case \" $* \" in *' merge '*) rm -f .git; exit 1 ;; esac",
            "case \" $* \" in *' write-tree '*) \"$real\" \"$@\"; rm -f .git; exit 0 ;; esac",
        ] {
            let bed = Bed::new();
            let (local, remote) = mergeable(&bed);
            let bases = bases(&bed.root, &local, &remote, &bed.opts).unwrap();
            let opts = bed.with_git(body);
            let got = merge_tips(&bed.root, &local, &remote, &bases, &opts);
            assert!(got.is_err(), "{got:?}");
            untouched(&bed, &local);
        }
    }

    #[test]
    fn the_users_settings_do_not_change_a_merge() {
        let bed = Bed::new();
        let (local, remote) = mergeable(&bed);
        let plain = merged(&bed, &local, &remote, &bed.opts);
        assert!(plain.is_some());
        for (name, value) in [
            ("pull.twohead", "ours"),
            ("merge.ff", "only"),
            ("merge.verifySignatures", "true"),
            ("merge.autoStash", "true"),
            ("rerere.enabled", "true"),
            ("commit.gpgSign", "true"),
            ("gpg.program", "false"),
            ("core.editor", "false"),
        ] {
            bed.git(&["config", name, value]);
            let got = merged(&bed, &local, &remote, &bed.opts);
            assert_eq!(got, plain, "{name}");
        }
        untouched(&bed, &local);
    }

    #[test]
    fn a_merge_runs_no_hook() {
        let bed = Bed::new();
        let (local, remote) = mergeable(&bed);
        let ran = bed.dir().join("ran");
        for hook in [
            "pre-merge-commit",
            "prepare-commit-msg",
            "commit-msg",
            "post-merge",
            "post-checkout",
            "post-index-change",
        ] {
            let at = format!(".git/hooks/{hook}");
            let lines = format!("#!/bin/sh\necho {hook} >> '{}'\nexit 1\n", for_sh(&ran));
            bed.write(&at, &lines);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let mode = fs::Permissions::from_mode(0o755);
                fs::set_permissions(bed.root.join(&at), mode).unwrap();
            }
        }
        let got = merged(&bed, &local, &remote, &bed.opts);
        assert!(got.is_some());
        assert_eq!(fs::read_to_string(&ran).unwrap_or_default(), "");
        // The same hooks do run in a call without the switches. They fail, so the call may too.
        run::git(
            &["checkout", "-q", "--detach", &remote],
            &bed.root,
            &bed.opts,
        )
        .unwrap();
        let control = fs::read_to_string(&ran).unwrap_or_default();
        assert!(control.contains("post-checkout"), "{control:?}");
    }

    /// The hooks that the calls before a pull could start.
    const EVENTS: [&str; 7] = [
        "reference-transaction",
        "post-index-change",
        "post-checkout",
        "pre-merge-commit",
        "prepare-commit-msg",
        "commit-msg",
        "post-merge",
    ];

    /// `path` as a shell script names it on every system.
    fn for_sh(path: &Path) -> String {
        path.to_str().unwrap().replace('\\', "/")
    }

    /// A commit of one new file on `remote`, made as the fallback of a pull makes it.
    fn committed_on(bed: &Bed, remote: &str, opts: &GitOptions) -> String {
        let guard = lock_moves(&bed.root, opts).unwrap();
        let blob = bed.git(&["rev-parse", &format!("{remote}:f")]);
        let entry = Entry {
            mode: "100644".to_owned(),
            id: blob.trim().to_owned(),
            new_mode: false,
            added: true,
        };
        commit_on(
            &guard,
            &bed.root,
            remote,
            &[(&b"kept.txt".to_vec(), &entry)],
            opts,
        )
        .unwrap()
    }

    #[test]
    fn the_hooks_path_is_a_regular_file_in_the_repositorys_own_git_dir() {
        let bed = Bed::new();
        let root = bed.dir().join("with space \u{e9}\u{4e16}/repo");
        fs::create_dir_all(root.parent().unwrap()).unwrap();
        fs::rename(&bed.root, &root).unwrap();
        let bed = bed.moved_to(root);
        bed.commit(&[("a.txt", Some("a\n"))]);
        let linked = bed.dir().join("linked \u{e9}");
        bed.git(&[
            "worktree",
            "add",
            "-q",
            "--detach",
            linked.to_str().unwrap(),
        ]);
        let source = bed.dir().join("source");
        bed.git(&["clone", "-q", ".", source.to_str().unwrap()]);
        bed.git(&[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "--quiet",
            "add",
            source.to_str().unwrap(),
            "sub",
        ]);
        let mut seen = BTreeSet::new();
        for root in [bed.root.clone(), linked, bed.root.join("sub")] {
            let dir = git_dir(&root, &bed.opts).unwrap();
            let args = NoHooks::new(&dir).before(&["rev-parse", "--git-path", "hooks"]);
            let out = run::git(&args, &root, &bed.opts).unwrap();
            assert!(out.status.success(), "{}", root.display());
            let hooks = root.join(run::line_path(&out.stdout).unwrap());
            assert!(hooks.is_file(), "{} is no regular file", hooks.display());
            let hooks = hooks.canonicalize().unwrap();
            assert_eq!(hooks.parent(), Some(&*dir.canonicalize().unwrap()));
            seen.insert(hooks);
        }
        assert_eq!(seen.len(), 3, "each has a git dir of its own");
    }

    /// The subcommand in a logged line of git's arguments; for `worktree`, the one after it.
    #[cfg(target_os = "linux")]
    fn subcommand(line: &str) -> &str {
        let mut words = line.split(' ');
        while let Some(word) = words.next() {
            match word {
                "-c" => drop(words.next()),
                "worktree" => {}
                flag if flag.starts_with("--") => {}
                name => return name,
            }
        }
        ""
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn every_call_that_prepares_a_pull_carries_the_switches() {
        let bed = Bed::new();
        let long = Some("1\n2\n3\n4\n5\n6\n7\n8\n");
        // A rename on one side, so the merge also writes an index entry.
        let (local, remote) = forked(
            &bed,
            &[("f", long), ("k", Some("k\n"))],
            &[("f", None), ("g", long)],
            &[("f", None), ("k", Some("theirs\n"))],
        );
        let side = bed.commit(&[("f", long)]);
        bed.git(&["reset", "-q", "--hard", &local]);
        let log = bed.dir().join("calls");
        let opts = bed.with_git(&format!("printf '%s\\n' \"$*\" >> '{}'", log.display()));
        let git_dir = git_dir(&bed.root, &bed.opts).unwrap();
        let path = format!(" -c core.hooksPath={}/HEAD ", git_dir.display());
        let check = |name: &str, want: &[&str]| {
            let calls = fs::read_to_string(&log).unwrap();
            fs::remove_file(&log).unwrap();
            let mut left = want.to_vec();
            for call in calls.lines() {
                let sub = subcommand(call);
                left.retain(|want| *want != sub);
                if !want.contains(&sub) {
                    continue;
                }
                assert!(call.contains(&path), "{name}: {call}");
                assert_eq!(call.matches("core.hooksPath=").count(), 1, "{name}: {call}");
                for event in EVENTS {
                    let off = format!(" -c hook.{event}.enabled=false ");
                    assert!(call.contains(&off), "{name}, {event}: {call}");
                }
            }
            assert!(left.is_empty(), "{name}: no call of {left:?} in {calls}");
            calls
        };
        assert!(merged(&bed, &local, &remote, &opts).is_some());
        let merge = ["add", "read-tree", "merge", "update-index", "write-tree"];
        check("merge", &merge[..]);
        committed_on(&bed, &side, &opts);
        let commit = ["read-tree", "update-index", "write-tree", "commit-tree"];
        check("commit", &commit);
        replay(&bed.root, &local, &remote, None, &opts).unwrap();
        let calls = check("replay", &["add", "read-tree"]);
        // The rebase itself keeps the user's hooks, which may refuse it.
        let rebase = calls.lines().find(|call| subcommand(call) == "rebase");
        assert!(!rebase.unwrap().contains("hook"), "{rebase:?}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn without_a_git_dir_no_commit_is_made() {
        let bed = Bed::new();
        let tip = bed.commit(&[("a.txt", Some("a\n"))]);
        let log = bed.dir().join("calls");
        let opts = bed.with_git(&format!(
            "printf '%s\\n' \"$*\" >> '{}'\n\
             case \"$*\" in *--absolute-git-dir*) exit 1 ;; esac",
            log.display()
        ));
        let tree = tree_of(&bed.root, &tip, &bed.opts).unwrap();
        let got = make_commit(&bed.root, &[], &tip, &tree, "m", &opts);
        assert!(got.is_err(), "{got:?}");
        let calls = fs::read_to_string(log).unwrap();
        assert!(!calls.contains("commit-tree"), "{calls}");
    }

    #[test]
    fn an_error_names_the_command_without_the_switches() {
        let bed = Bed::new();
        let tip = bed.commit(&[("a.txt", Some("a\n"))]);
        let made = make_commit(&bed.root, &[], &tip, "no-such-tree", "m", &bed.opts);
        let prepared = replay(&bed.root, "no-such-commit", &tip, None, &bed.opts);
        for (error, command) in [
            (made.unwrap_err(), "git commit-tree "),
            (prepared.unwrap_err(), " worktree add "),
        ] {
            let text = error.to_string();
            assert!(text.contains(command), "{text}");
            assert!(!text.contains("hook"), "{text}");
        }
    }

    /// The first two numbers in what `git --version` prints. Text that can't be read counts as the
    /// newest git, so that a test fails on it and does not skip.
    fn version_of(text: &str) -> (u32, u32) {
        let numbers = text.trim().strip_prefix("git version ").and_then(|rest| {
            let mut parts = rest.split(['.', ' ']).map(str::parse);
            Some((parts.next()?.ok()?, parts.next()?.ok()?))
        });
        numbers.unwrap_or((u32::MAX, u32::MAX))
    }

    #[test]
    fn a_version_that_cannot_be_read_counts_as_new() {
        for (text, version) in [
            ("git version 2.98.0\n", (2, 98)),
            ("git version 2.56.1.windows.2\r\n", (2, 56)),
            ("git version 2.50.1 (Apple Git-155)\n", (2, 50)),
            ("git version 2.55-rc1\n", (u32::MAX, u32::MAX)),
            ("git version next\n", (u32::MAX, u32::MAX)),
            ("", (u32::MAX, u32::MAX)),
        ] {
            assert_eq!(version_of(text), version, "{text:?}");
        }
    }

    #[test]
    fn a_hook_from_the_config_stays_out_of_what_prepares_a_pull() {
        let bed = Bed::new();
        let (local, remote) = mergeable(&bed);
        let ran = bed.dir().join("ran");
        for event in EVENTS {
            let command = format!("echo {event} >> '{}'", for_sh(&ran));
            bed.git(&["config", &format!("hook.mark-{event}.command"), &command]);
            bed.git(&["config", &format!("hook.mark-{event}.event"), event]);
        }
        // What ran since the last look.
        let marks = || {
            let text = fs::read_to_string(&ran).unwrap_or_default();
            let _ = fs::remove_file(&ran);
            text
        };
        marks();
        bed.git(&["update-ref", "refs/heads/probe", &local]);
        let version = version_of(&bed.git(&["--version"]));
        if marks().is_empty() {
            assert!(version < (2, 54), "git {version:?} ran no config hook");
            println!("skipped: this git runs no hook from its config");
            return;
        }
        let off = "hook.reference-transaction.enabled=false";
        bed.git(&["-c", off, "update-ref", "refs/heads/probe", &remote]);
        if !marks().is_empty() {
            assert!(version < (2, 55), "git {version:?} ran a hook switched off");
            println!("skipped: this git has no switch for all hooks of one event");
            return;
        }
        let index = bed.dir().join("control-index");
        let place = Place {
            index: Some(&index),
            work_tree: None,
        };
        run::git_at(&["read-tree", &remote], &place, None, &bed.root, &bed.opts).unwrap();
        assert!(marks().contains("post-index-change"), "the control");

        beside(&bed.root, &local, &bed.opts, |_, _, _| Ok(())).unwrap();
        assert_eq!(marks(), "", "preparing a replay");
        assert!(merged(&bed, &local, &remote, &bed.opts).is_some());
        assert_eq!(marks(), "", "a merge");
        committed_on(&bed, &remote, &bed.opts);
        assert_eq!(marks(), "", "a commit");
    }

    // Git below 2.32 knows the name `ort` but can't merge with it.
    #[cfg(unix)]
    #[test]
    fn an_old_git_merges_the_older_way() {
        let bed = Bed::new();
        let (local, remote) = mergeable(&bed);
        let plain = merged(&bed, &local, &remote, &bed.opts);
        let old = "case \"$*\" in *' -s ort '*) echo 'Not yet implemented' >&2; exit 128 ;; esac";
        let got = merged(&bed, &local, &remote, &bed.with_git(old));
        assert_eq!(got, plain);
        untouched(&bed, &local);
    }

    // The filter deletes the temporary worktree's `.git`, as another window's clean-up could.
    // With `core.worktree` set, git would otherwise find the user's own repository above it.
    #[cfg(unix)]
    #[test]
    fn a_replay_that_loses_its_git_file_leaves_the_users_repository() {
        // Git splits its list of ceilings at a colon.
        for folder in ["repo", "a:b/repo"] {
            let mut bed = Bed::new();
            let (local, remote) = forked(
                &bed,
                &[(".gitattributes", Some(".gitattributes filter=gone\n"))],
                &[("mine.txt", Some("m\n"))],
                &[("theirs.txt", Some("t\n"))],
            );
            let root = bed.dir().join(folder);
            fs::create_dir_all(root.parent().unwrap()).unwrap();
            fs::rename(&bed.root, &root).unwrap();
            bed.root = root;
            let smudge = "case \"$PWD\" in */apinata-replay-*) rm -f .git;; esac; cat";
            bed.git(&["config", "filter.gone.smudge", smudge]);
            bed.git(&["config", "core.worktree", bed.root.to_str().unwrap()]);
            let state = || {
                let mut names = bed.left("");
                names.retain(|name| name != "worktrees");
                names.sort();
                (bed.head(), bed.status(), names, bed.git(&["reflog"]))
            };
            let before = state();
            assert_eq!(before.0, local);
            // The caller's own value must not win.
            let opts = bed.opts.clone().env("GIT_CEILING_DIRECTORIES", "/");
            let got = replay(&bed.root, &local, &remote, None, &opts);
            assert!(got.is_err(), "{folder}: {got:?}");
            assert_eq!(state(), before, "{folder}");
            assert!(!bed.root.join("theirs.txt").exists());
            assert!(bed.left("apinata-replay-").is_empty());
        }
    }

    #[test]
    fn the_sparse_file_of_a_users_worktree_is_refused() {
        let bed = Bed::new();
        bed.commit(&[("a.txt", Some("a\n"))]);
        let own = bed.dir().join("own");
        bed.git(&["worktree", "add", "-q", "--detach", own.to_str().unwrap()]);
        // Inside that worktree's git folder and without a `.git`, so git finds the user's.
        let at = bed.root.join(".git/worktrees/own/apinata-replay-x");
        fs::create_dir(&at).unwrap();
        let got = only_attributes(&at, &bed.opts);
        assert!(got.is_err(), "{got:?}");
        assert!(
            !bed.root
                .join(".git/worktrees/own/info/sparse-checkout")
                .exists()
        );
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
        replay(&bed.root, &local, &remote, None, &bed.opts).unwrap();
        assert!(link.symlink_metadata().is_err(), "the link is gone");
        assert_eq!(fs::read_to_string(own.join("a.txt")).unwrap(), "a\n");
        assert_eq!(worktrees(&bed), 2, "the user's worktree is still known");
    }
}

#[cfg(test)]
mod move_tests {
    use super::super::testbed::Bed;
    use super::*;

    const MOVE: &str = "refs/worktree/apinata-move";
    const LEFT: &str = "refs/worktree/apinata-left";

    /// `main` at the first commit; the second also adds `new.txt` and makes folder `d` a file.
    fn two(bed: &Bed) -> (String, String) {
        let local = bed.commit(&[("a.txt", Some("old text\n")), ("d/x", Some("x\n"))]);
        fs::remove_dir_all(bed.root.join("d")).unwrap();
        let target = bed.commit(&[
            ("a.txt", Some("new text\n")),
            ("d", Some("file\n")),
            ("new.txt", Some("theirs\n")),
        ]);
        bed.git(&["reset", "-q", "--hard", &local]);
        (local, target)
    }

    fn nothing_left(bed: &Bed) {
        assert_eq!(bed.git(&["for-each-ref", MOVE, LEFT]), "");
        assert_eq!(bed.left("apinata-move-"), Vec::<String>::new());
    }

    #[test]
    fn only_what_git_says_before_it_touches_a_file_is_a_refusal() {
        let refusals = [
            "error: Your local changes to the following files would be overwritten by checkout:",
            "error: The following untracked working tree files would be overwritten by checkout:",
            "error: The following untracked working tree files would be removed by checkout:",
            "error: Updating the following directories would lose untracked files in them:",
            "error: you need to resolve your current index first",
            "fatal: cannot switch branch while merging",
            "fatal: invalid reference: topic",
            "fatal: 'topic' is already used by worktree at '/tmp/other'",
            "fatal: 'topic' is already checked out at '/tmp/other'",
        ];
        for line in refusals {
            assert!(refused(line), "{line}");
        }
        for line in [
            "fatal: Unable to create '/repo/.git/HEAD.lock': File exists.",
            "error: unable to create file ro/x.yml: Permission denied",
            "fatal: 'topic' could not be written",
            "note: 'topic' is already used by worktree at '/tmp/other'",
        ] {
            assert!(!refused(line), "{line}");
        }
    }

    #[test]
    fn a_move_takes_the_branch_and_the_files() {
        let bed = Bed::new();
        let (local, target) = two(&bed);
        move_to(&bed.root, "main", &local, &target, &bed.opts).unwrap();
        assert_eq!((bed.head(), bed.status()), (target, String::new()));
        assert_eq!(bed.git(&["symbolic-ref", "--short", "HEAD"]), "main\n");
        assert_eq!(bed.read("a.txt"), "new text\n");
        nothing_left(&bed);
    }

    #[test]
    fn work_in_the_way_is_dirty_and_stays() {
        type Do = fn(&Bed);
        let rows: [(&str, Do, &str, &str); 4] = [
            ("edited", |b| b.write("a.txt", "mine\n"), "a.txt", "mine\n"),
            (
                "staged",
                |b| {
                    b.write("a.txt", "mine\n");
                    b.git(&["add", "a.txt"]);
                },
                "a.txt",
                "mine\n",
            ),
            (
                "new file",
                |b| b.write("new.txt", "mine\n"),
                "new.txt",
                "mine\n",
            ),
            (
                "new file in a folder",
                |b| b.write("d/u", "mine\n"),
                "d/u",
                "mine\n",
            ),
        ];
        for (name, change, rel, text) in rows {
            let bed = Bed::new();
            let (local, target) = two(&bed);
            change(&bed);
            let before = bed.status();
            let got = move_to(&bed.root, "main", &local, &target, &bed.opts);
            assert!(matches!(got, Err(SyncError::Dirty)), "{name}: {got:?}");
            assert_eq!(bed.read(rel), text, "{name}");
            assert_eq!((bed.head(), bed.status()), (local, before), "{name}");
            nothing_left(&bed);
        }
    }

    #[test]
    fn another_branch_or_commit_is_dirty() {
        let bed = Bed::new();
        let (local, target) = two(&bed);
        bed.git(&["switch", "-q", "-c", "other"]);
        let got = move_to(&bed.root, "main", &local, &target, &bed.opts);
        assert!(matches!(got, Err(SyncError::Dirty)), "{got:?}");
        bed.git(&["switch", "-q", "main"]);
        let newer = bed.commit(&[("late.txt", Some("late\n"))]);
        let got = move_to(&bed.root, "main", &local, &target, &bed.opts);
        assert!(matches!(got, Err(SyncError::Dirty)), "{got:?}");
        assert_eq!(bed.head(), newer);
        nothing_left(&bed);
    }

    #[test]
    fn a_touched_file_does_not_stop_the_move() {
        let bed = Bed::new();
        let (local, target) = two(&bed);
        let file = fs::File::options()
            .write(true)
            .open(bed.root.join("a.txt"))
            .unwrap();
        let past = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
        file.set_modified(past).unwrap();
        drop(file);
        move_to(&bed.root, "main", &local, &target, &bed.opts).unwrap();
        assert_eq!(bed.head(), target);
    }

    #[test]
    fn a_held_git_lock_is_busy_before_anything_moves() {
        let bed = Bed::new();
        let (local, target) = two(&bed);
        bed.write(".git/refs/heads/main.lock", "");
        let got = move_to(&bed.root, "main", &local, &target, &bed.opts);
        assert!(matches!(got, Err(SyncError::Busy { .. })), "{got:?}");
        assert_eq!((bed.head(), bed.status()), (local, String::new()));
        nothing_left(&bed);
    }

    #[cfg(unix)]
    #[test]
    fn a_lock_that_cannot_be_looked_up_fails_before_anything_moves() {
        let bed = Bed::new();
        let (local, target) = two(&bed);
        let opts = bed.with_git("case \"$*\" in *--git-path*) exit 1;; esac");
        let got = move_to(&bed.root, "main", &local, &target, &opts);
        assert!(
            matches!(&got, Err(SyncError::Failed { stderr }) if stderr.contains("its locks")),
            "{got:?}"
        );
        assert_eq!((bed.head(), bed.status()), (local, String::new()));
        nothing_left(&bed);
    }

    #[test]
    fn a_target_git_cannot_write_fails_before_a_ref_is_made() {
        let bed = Bed::new();
        let (local, _) = two(&bed);
        let target = bed.with_name(&local, "a.txt", "git~1");
        let got = move_to(&bed.root, "main", &local, &target, &bed.opts);
        let Err(SyncError::Failed { stderr }) = got else {
            panic!("git rejects the path: {got:?}");
        };
        assert!(stderr.contains("git~1"), "{stderr}");
        assert_eq!((bed.head(), bed.status()), (local, String::new()));
        nothing_left(&bed);
    }

    #[cfg(unix)]
    #[test]
    fn a_move_that_stops_halfway_is_undone() {
        use std::os::unix::fs::PermissionsExt as _;
        let bed = Bed::new();
        let local = bed.commit(&[("a.txt", Some("old\n")), ("ro/f", Some("old\n"))]);
        let target = bed.commit(&[("a.txt", Some("new\n")), ("ro/f", Some("new\n"))]);
        bed.git(&["reset", "-q", "--hard", &local]);
        let mode = |m| fs::set_permissions(bed.root.join("ro"), fs::Permissions::from_mode(m));
        mode(0o555).unwrap();
        let got = move_to(&bed.root, "main", &local, &target, &bed.opts);
        mode(0o755).unwrap();
        assert!(
            matches!(&got, Err(SyncError::Failed { stderr }) if stderr.contains("ro/f")),
            "{got:?}"
        );
        assert_eq!((bed.head(), bed.status()), (local, String::new()));
        assert_eq!(bed.read("a.txt"), "old\n");
        nothing_left(&bed);
    }

    // Git runs this hook while the move ref is made, so the commit lands between both checks.
    #[cfg(unix)]
    #[test]
    fn a_commit_made_while_the_ref_is_written_is_kept() {
        use std::os::unix::fs::PermissionsExt as _;
        let bed = Bed::new();
        let (local, target) = two(&bed);
        let hook = bed.root.join(".git/hooks/reference-transaction");
        let done = bed.dir().join("done");
        let body = format!(
            "#!/bin/sh\n[ \"$1\" = committed ] || exit 0\ngrep -q {MOVE} || exit 0\n\
             [ -e '{0}' ] && exit 0\n: > '{0}'\n\
             echo late > late.txt && git add late.txt && git commit -q -m late\n",
            done.display()
        );
        fs::create_dir_all(hook.parent().unwrap()).unwrap();
        fs::write(&hook, body).unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        let got = move_to(&bed.root, "main", &local, &target, &bed.opts);
        assert!(matches!(got, Err(SyncError::Dirty)), "{got:?}");
        assert_eq!(bed.git(&["log", "-1", "--format=%s"]), "late\n");
        assert_eq!(bed.read("a.txt"), "old text\n");
        nothing_left(&bed);
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_look_for_own_files_stops_the_move() {
        let bed = Bed::new();
        let (local, target) = two(&bed);
        bed.write(".git/info/exclude", "new.txt\n");
        bed.write("new.txt", "mine\n");
        let opts = bed.with_git("case \"$*\" in *'ls-files -s -z') echo broken >&2; exit 1;; esac");
        let got = move_to(&bed.root, "main", &local, &target, &opts);
        assert!(
            matches!(&got, Err(SyncError::Failed { stderr }) if stderr.contains("broken")),
            "{got:?}"
        );
        assert_eq!((bed.head(), bed.read("new.txt")), (local, "mine\n".into()));
        nothing_left(&bed);
    }

    fn merged(bed: &Bed, local: &str, target: &str, opts: &GitOptions) -> Result<(), SyncError> {
        merge_to(&bed.root, "main", "origin/main", local, target, opts).map(drop)
    }

    #[test]
    fn a_merge_takes_the_branch_and_the_files() {
        let bed = Bed::new();
        let (local, target) = two(&bed);
        merged(&bed, &local, &target, &bed.opts).unwrap();
        assert_eq!((bed.head(), bed.status()), (target, String::new()));
        assert_eq!(bed.git(&["symbolic-ref", "--short", "HEAD"]), "main\n");
        assert_eq!(bed.read("a.txt"), "new text\n");
        nothing_left(&bed);
    }

    // Nothing looks at these files between the refusal of git and the answer.
    #[test]
    fn a_merge_refused_over_an_edit_is_dirty_and_the_edit_stays() {
        for (staged, text) in [(false, "mine\n"), (true, "mine\n"), (false, "")] {
            let bed = Bed::new();
            let (local, target) = two(&bed);
            bed.write("a.txt", text);
            if staged {
                bed.git(&["add", "a.txt"]);
            }
            let before = bed.status();
            let got = merged(&bed, &local, &target, &bed.opts);
            assert!(matches!(got, Err(SyncError::Dirty)), "{staged}: {got:?}");
            assert_eq!(bed.read("a.txt"), text);
            assert_eq!((bed.head(), bed.status()), (local, before));
            nothing_left(&bed);
        }
    }

    // The index has lost the file and the disk has not. An undo would drop what is staged.
    #[test]
    fn a_merge_refused_over_an_untracked_file_keeps_what_is_staged() {
        let bed = Bed::new();
        let local = bed.commit(&[("a.txt", Some("old\n")), ("gone.yml", Some("theirs\n"))]);
        let target = bed.commit(&[("a.txt", Some("new\n")), ("gone.yml", None)]);
        bed.git(&["reset", "-q", "--hard", &local]);
        bed.git(&["rm", "-q", "--cached", "gone.yml"]);
        let before = bed.status();
        let got = merged(&bed, &local, &target, &bed.opts);
        assert!(matches!(got, Err(SyncError::Dirty)), "{got:?}");
        assert_eq!(bed.read("gone.yml"), "theirs\n");
        assert_eq!((bed.head(), bed.status()), (local, before));
        nothing_left(&bed);
    }

    #[cfg(unix)]
    #[test]
    fn a_merge_that_stops_halfway_is_undone() {
        use std::os::unix::fs::PermissionsExt as _;
        let bed = Bed::new();
        let local = bed.commit(&[("a.txt", Some("old\n")), ("ro/f", Some("old\n"))]);
        let target = bed.commit(&[("a.txt", Some("new\n")), ("ro/f", Some("new\n"))]);
        bed.git(&["reset", "-q", "--hard", &local]);
        let mode = |m| fs::set_permissions(bed.root.join("ro"), fs::Permissions::from_mode(m));
        mode(0o555).unwrap();
        let got = merged(&bed, &local, &target, &bed.opts);
        mode(0o755).unwrap();
        assert!(
            matches!(&got, Err(SyncError::Failed { stderr }) if stderr.contains("ro/f")),
            "{got:?}"
        );
        assert_eq!((bed.head(), bed.status()), (local, String::new()));
        assert_eq!(bed.read("a.txt"), "old\n");
        nothing_left(&bed);
    }

    // Git names every file, and only the end of what it says is kept.
    #[test]
    fn a_merge_refused_over_many_files_undoes_nothing() {
        let names: Vec<String> = (0..60).map(|n| format!("f{n:02}.yml")).collect();
        let all = |text| {
            names
                .iter()
                .map(|name| (name.as_str(), text))
                .collect::<Vec<_>>()
        };
        for staged in [false, true] {
            let bed = Bed::new();
            let local = bed.commit(&all(Some("old\n")));
            let target = bed.commit(&all((!staged).then_some("new\n")));
            bed.git(&["reset", "-q", "--hard", &local]);
            for name in &names {
                match staged {
                    true => drop(bed.git(&["rm", "-q", "--cached", name])),
                    // The team's own text, which an undo would take for a move cut short.
                    false => bed.write(name, "new\n"),
                }
            }
            let before = bed.status();
            let got = merged(&bed, &local, &target, &bed.opts);
            assert!(matches!(got, Err(SyncError::Dirty)), "{staged}: {got:?}");
            assert_eq!((bed.head(), bed.status()), (local, before), "{staged}");
            nothing_left(&bed);
        }
    }

    #[test]
    fn a_merge_refused_over_an_open_cherry_pick_undoes_nothing() {
        let bed = Bed::new();
        let (local, target) = two(&bed);
        bed.git(&["update-ref", "CHERRY_PICK_HEAD", &target]);
        bed.write("a.txt", "mine\n");
        bed.git(&["add", "a.txt"]);
        let before = bed.status();
        let got = merged(&bed, &local, &target, &bed.opts);
        assert!(matches!(got, Err(SyncError::Dirty)), "{got:?}");
        assert_eq!((bed.head(), bed.status()), (local, before));
        nothing_left(&bed);
    }

    // The branch moves last, so git has written every file when the hook says no.
    #[cfg(unix)]
    #[test]
    fn a_hook_that_words_its_no_like_git_does_not_stop_the_undo() {
        use std::os::unix::fs::PermissionsExt as _;
        let bed = Bed::new();
        let (local, target) = two(&bed);
        let hook = bed.root.join(".git/hooks/reference-transaction");
        let body = "#!/bin/sh\n[ \"$1\" = prepared ] || exit 0\ngrep -q refs/heads/main || exit 0\n\
                    echo 'fatal: Commit rejected by policy' >&2\nexit 1\n";
        fs::create_dir_all(hook.parent().unwrap()).unwrap();
        fs::write(&hook, body).unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        let got = merged(&bed, &local, &target, &bed.opts);
        assert!(
            matches!(&got, Err(SyncError::Failed { stderr }) if stderr.contains("by policy")),
            "{got:?}"
        );
        assert_eq!((bed.head(), bed.status()), (local, String::new()));
        assert_eq!(bed.read("a.txt"), "old text\n");
        nothing_left(&bed);
    }

    #[test]
    fn only_gits_own_words_about_a_signature_are_a_refusal() {
        for (line, refusal) in [
            ("fatal: Commit 1a2b3c4 does not have a GPG signature.", true),
            (
                "fatal: Commit 1a2b3c4 has a bad GPG signature allegedly by A.",
                true,
            ),
            (
                "fatal: Commit 1a2b3c4 has an untrusted GPG signature, allegedly by A.",
                true,
            ),
            ("fatal: Commit rejected by policy", false),
            (
                "fatal: Commit message does not have a GPG signature.",
                false,
            ),
            ("fatal: Commit 1a2b3c4 is not allowed here", false),
        ] {
            assert_eq!(refused(line), refusal, "{line}");
        }
    }

    // The program that held the file is done by the time git is.
    #[cfg(unix)]
    #[test]
    fn a_file_held_only_while_git_moves_is_removed() {
        use std::os::unix::fs::PermissionsExt as _;
        for merge in [false, true] {
            let bed = Bed::new();
            let local = bed.commit(&[("a.txt", Some("a\n")), ("ro/gone", Some("theirs\n"))]);
            let target = bed.commit(&[("a.txt", Some("new\n")), ("ro/gone", None)]);
            bed.git(&["reset", "-q", "--hard", &local]);
            let locked = fs::Permissions::from_mode(0o555);
            fs::set_permissions(bed.root.join("ro"), locked).unwrap();
            let opts = bed.with_git(
                "case \"$*\" in *' --keep '*|*' --ff-only '*)\n\
                 \"$real\" \"$@\"; code=$?; chmod 755 ro; exit $code ;; esac",
            );
            if merge {
                merged(&bed, &local, &target, &opts).unwrap();
            } else {
                move_to(&bed.root, "main", &local, &target, &opts).unwrap();
            }
            assert!(!bed.root.join("ro").exists(), "merge: {merge}");
            assert_eq!((bed.head(), bed.status()), (target, String::new()));
            nothing_left(&bed);
        }
    }

    #[test]
    fn a_move_waits_for_the_record_of_another() {
        let bed = Bed::new();
        let (local, target) = two(&bed);
        bed.git(&["update-ref", LEFT, &local]);
        let got = move_to(&bed.root, "main", &local, &target, &bed.opts);
        assert!(matches!(got, Err(SyncError::Failed { .. })), "{got:?}");
        assert_eq!((bed.head(), bed.status()), (local, String::new()));
        assert_eq!(bed.git(&["for-each-ref", MOVE]), "");
    }

    // The other window has finished the same pull, so the caller only has to start over.
    #[test]
    fn a_record_of_a_move_that_took_the_branch_is_dirty() {
        let bed = Bed::new();
        let (local, target) = two(&bed);
        bed.git(&["update-ref", LEFT, &local]);
        bed.git(&["reset", "-q", "--hard", &target]);
        let got = move_to(&bed.root, "main", &local, &target, &bed.opts);
        assert!(matches!(got, Err(SyncError::Dirty)), "{got:?}");
        assert_eq!((bed.head(), bed.status()), (target, String::new()));
        assert_ne!(bed.git(&["for-each-ref", LEFT]), "");
        assert_eq!(bed.git(&["for-each-ref", MOVE]), "");
    }

    // HEAD at the start usually means that a move was cut short; here git has said it is done.
    #[cfg(unix)]
    #[test]
    fn a_finished_move_is_not_undone_when_head_is_back_at_its_start() {
        for merge in [false, true] {
            for left in [false, true] {
                let bed = Bed::new();
                let old = [("a.txt", Some("old\n")), ("gone.yml", Some("theirs\n"))];
                let local = bed.commit(&old);
                let target = bed.commit(&[("a.txt", Some("new\n")), ("gone.yml", None)]);
                let index = bed.git(&["ls-files", "-s"]);
                bed.git(&["reset", "-q", "--hard", &local]);
                let stuck = if left {
                    "printf 'theirs\\n' > gone.yml"
                } else {
                    ":"
                };
                let opts = bed.with_git(&format!(
                    "case \"$*\" in *' --keep '*|*' --ff-only '*)\n\
                     \"$real\" \"$@\" || exit; {stuck}\n\
                     exec \"$real\" update-ref refs/heads/main {local} ;; esac"
                ));
                if merge {
                    merged(&bed, &local, &target, &opts).unwrap();
                } else {
                    move_to(&bed.root, "main", &local, &target, &opts).unwrap();
                }
                let row = format!("merge: {merge}, left: {left}");
                assert_eq!(bed.head(), local, "{row}");
                assert_eq!(bed.read("a.txt"), "new\n", "{row}");
                assert_eq!(bed.git(&["ls-files", "-s"]), index, "{row}");
                assert_eq!(bed.root.join("gone.yml").exists(), left, "{row}");
                nothing_left(&bed);
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_move_waits_for_a_record_that_git_cannot_read() {
        let bed = Bed::new();
        let (local, target) = two(&bed);
        let tree = format!("{target}^{{tree}}");
        let id = bed.git(&["commit-tree", &tree, "-p", &local, "-p", &target, "-m", "x"]);
        bed.git(&["update-ref", LEFT, id.trim()]);
        let (folder, file) = id.trim().split_at(2);
        fs::remove_file(bed.root.join(".git/objects").join(folder).join(file)).unwrap();
        let got = move_to(&bed.root, "main", &local, &target, &bed.opts);
        assert!(
            matches!(&got, Err(SyncError::Failed { stderr }) if stderr.contains("cannot read")),
            "{got:?}"
        );
        assert_eq!((bed.head(), bed.status()), (local, String::new()));
        assert_eq!(bed.git(&["for-each-ref", MOVE]), "");
    }
}
