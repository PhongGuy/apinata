//! The unattended git calls of team sync: commit everything, squash the unpushed range so a
//! refused blob leaves history, read the server's and the last fetch's tip, count unpushed
//! commits, and check or throw away the working tree.

use std::collections::HashSet;
use std::path::Path;

use super::branch::{self, Untracked, lines};
use super::dotenv::{Exposed, hide_dotenv, unstage_dotenv};
use super::own_files::refuse_own;
use super::rebase::{PRE_SYNC, follow, head, refuse_pair, replay_onto, write_step};
use super::settle::{full_id, top_folder, unmerged};
use super::stream::CancelFlag;
use super::sync::{
    UpstreamRef, counts, current_branch, failed, fast_forward, from_fetch, from_git, from_switch,
    upstream_of, verify,
};
use super::team_tips::{self, has_merges};
use super::twins::{self, Pair};
use super::{
    CommitError, CommitOutcome, GitError, GitOptions, RebasePulled, SyncError, check_root, commit,
    redact_url, run, settle_move,
};

/// Stage every change in the repository (`add -A`, so ignored files stay out) and commit it with
/// git's own identity and hooks. `None` when nothing was left to commit. A `.env` that HEAD does
/// not have is never committed: git is made to ignore it, and where that fails nothing is
/// committed and the error is `Unfinished`. While a file has an unresolved conflict, or no branch
/// is checked out, nothing is staged or written either, and the error is `Held`. Nor is it while
/// HEAD holds two names that are one file on this disk, which is `Twins`, or the index already
/// does, as after a merge, which is `Unfinished`. A rename of the user's that git takes for a
/// second name of one file is unstaged again and is `Unfinished` too.
pub fn commit_all(
    root: &Path,
    message: &str,
    opts: &GitOptions,
) -> Result<Option<CommitOutcome>, CommitError> {
    check_root(root)?;
    // `add -A` would take in whatever a cut-off pull left half written.
    settle_move(root, opts)?;
    let top = &top_folder(root, opts)?;
    no_pair_in_head(top, opts)?;
    let before = no_pair_in_index(top, opts)?;
    waits_for_the_person(top, opts)?;
    hide_dotenv(top, opts).map_err(uncommitted)?;
    // All three run before an error counts, since an `add` that fails may have written the index: a
    // pair of ours left staged would pass for one that git staged from then on.
    let staged = write(&["add", "-A"], root, opts);
    let secrets = unstage_dotenv(top, opts);
    let twins = twins::unstage_twins(top, before.as_ref(), opts);
    staged?;
    secrets.map_err(uncommitted)?;
    twins?;
    // Exit 1 from a quiet cached diff is the only sign that something is staged.
    let args = ["diff", "--cached", "--quiet"];
    let out = run::git(&args, root, opts)?;
    match out.status.code() {
        Some(0) => Ok(None),
        Some(1) => commit(root, message, opts).map(Some),
        _ => Err(out.failed(&args).into()),
    }
}

/// Answers `Twins` while HEAD holds two names that are one file on this disk: `add -A` would then
/// change or delete one of them.
fn no_pair_in_head(top: &Path, opts: &GitOptions) -> Result<(), CommitError> {
    let Some(head) = full_id(top, "HEAD", opts)? else {
        return Ok(());
    };
    match twins::pair_in(top, &head, opts)? {
        None => Ok(()),
        Some(Pair { first, second }) => Err(CommitError::Twins { first, second }),
    }
}

/// Answers `Unfinished` while the index holds two names that are one file on this disk. Before
/// `add -A` they come from a merge, a pick, a rebase or a person, and taking one out would make
/// the next commit delete that file for everybody. Returns the index's names otherwise, `None`
/// where the disk keeps names apart.
fn no_pair_in_index(top: &Path, opts: &GitOptions) -> Result<Option<HashSet<Vec<u8>>>, GitError> {
    let Some(names) = twins::index_names(top, opts)? else {
        return Ok(None);
    };
    let Some(Pair { first, second }) = twins::pair(names.iter().map(Vec::as_slice)) else {
        return Ok(Some(names.into_iter().collect()));
    };
    Err(GitError::Unfinished(format!(
        "Nothing was committed: {first} and {second} are both in git's index and are the same \
         file on this computer's disk. Don't delete, rename or abort anything here; see the guide."
    )))
}

/// Answers `Held` while a file has an unresolved conflict or no branch is checked out. A finished
/// merge passes, since git lists no unmerged file once each one was added.
fn waits_for_the_person(top: &Path, opts: &GitOptions) -> Result<(), CommitError> {
    let text = match unmerged(top, opts)? {
        // Any other error is left for the push to report.
        None => match current_branch(top, opts) {
            Err(SyncError::Detached) => {
                "No branch is checked out here, as in the middle of a rebase, so nothing is sent to \
                 your team. Finish the rebase or switch to a branch. Sync goes on by itself."
                    .to_owned()
            }
            _ => return Ok(()),
        },
        Some((path, 0)) => format!(
            "{path} has a conflict from git that is not resolved yet, so nothing is sent to your \
             team. Resolve it, then stage it in Changes or run git add. Sync goes on by itself."
        ),
        Some((path, more)) => {
            let files = if more == 1 { "file" } else { "files" };
            format!(
                "{path} and {more} more {files} have conflicts from git that are not resolved \
                 yet, so nothing is sent to your team. Resolve them, then stage them in Changes \
                 or run git add. Sync goes on by itself."
            )
        }
    };
    Err(CommitError::Held(text))
}

fn uncommitted(e: Exposed) -> GitError {
    GitError::Unfinished(format!(
        "Nothing was committed: {}. {}, then try again.",
        e.what.trim_end().trim_end_matches('.'),
        e.advice
    ))
}

/// Fetch, then fold every unpushed commit into one commit of the branch's current tree and
/// replay that onto the upstream tip, so blobs only the dropped commits held are no longer
/// pushed. The tip from before is kept at `refs/apinata/pre-sync`, and a dirty tree refuses, as do
/// two names on the upstream that are one file on this disk, and a file that git does not track here
/// and the upstream would replace. When the team replaced its history, only what came after the last
/// commit shared with the old one is folded, which is `Rewritten`; old histories that disagree are the
/// error of that name.
pub fn squash_unpushed(
    root: &Path,
    message: &str,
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
    team_tips::remember_last(root, &local, &remote, &tracking, opts);
    branch::fetch_only(root, &remote, cancel, opts).map_err(from_fetch)?;
    if cancel.is_cancelled() {
        return Err(SyncError::Cancelled);
    }
    team_tips::fetched(root, &remote, opts);
    let Some(tip) = verify(root, &format!("{tracking}^{{commit}}"), opts)? else {
        return Err(SyncError::NoUpstream {
            branch,
            gone: Some(upstream),
        });
    };
    write_step(&["update-ref", PRE_SYNC, &local], root, opts)?;
    let team = team_tips::team(root, &remote, tracking, tip.clone(), opts)?;
    // Before the counts: a server that went back gives nothing to pull there.
    let found = team_tips::look(root, &remote, &local, Some(&team), opts)?;
    let done = match found.filter(|found| !found.other) {
        None => squash_onto(
            root, &branch, &upstream, &local, &tip, copies, message, opts,
        )?,
        Some(found) => {
            let [(dropped_by, base)] = &found.bases[..] else {
                return Err(team_tips::refusal(
                    root,
                    &remote,
                    &found,
                    Some(&team),
                    &branch,
                    &local,
                    opts,
                ));
            };
            team_tips::keep(root, dropped_by, base, &local, opts)?;
            squash_after(root, &branch, &local, base, &tip, copies, message, opts)?
        }
    };
    team_tips::pulled(root, &team, opts);
    Ok(done)
}

/// [`squash_unpushed`] onto the `tip` of `upstream`, whose history my commits build on.
#[allow(clippy::too_many_arguments)] // one step of the squash, split off for its length
fn squash_onto(
    root: &Path,
    branch: &str,
    upstream: &str,
    local: &str,
    tip: &str,
    copies: &Path,
    message: &str,
    opts: &GitOptions,
) -> Result<RebasePulled, SyncError> {
    let (ahead, behind) = counts(root, local, tip, opts)?;
    if ahead == 0 {
        if behind == 0 {
            return Ok(RebasePulled::UpToDate);
        }
        refuse_pair(root, local, tip, opts)?;
        fast_forward(root, branch, upstream, tip, opts)?;
        return Ok(RebasePulled::FastForwarded { to: tip.to_owned() });
    }

    let base = lines(root, &["merge-base", local, tip], opts).map_err(from_git)?;
    let base = base.trim();
    let Some(squashed) = squash_to(root, local, base, message, opts)? else {
        // The unpushed commits cancel out: what is left is the upstream's own history.
        if base == tip {
            return Ok(RebasePulled::UpToDate);
        }
        // The branch is at `base` here, so a refusal has to put it back.
        let free =
            refuse_pair(root, local, tip, opts).and_then(|()| refuse_own(root, base, tip, opts));
        if let Err(e) = free {
            write_step(&["reset", "-q", "--soft", local], root, opts)?;
            return Err(e);
        }
        fast_forward(root, branch, upstream, tip, opts)?;
        return Ok(RebasePulled::FastForwarded { to: tip.to_owned() });
    };
    if base == tip {
        return Ok(RebasePulled::Rebased {
            to: squashed,
            unpushed: 1,
        });
    }
    replay_onto(root, branch, &squashed, tip, copies, None, opts)
}

/// [`squash_unpushed`] after the team replaced its history: what `local` has after the dropped commit
/// `base` becomes one commit on the new `tip`.
#[allow(clippy::too_many_arguments)] // one step of the squash, split off for its length
fn squash_after(
    root: &Path,
    branch: &str,
    local: &str,
    base: &str,
    tip: &str,
    copies: &Path,
    message: &str,
    opts: &GitOptions,
) -> Result<RebasePulled, SyncError> {
    // A squash would hide a merge from the pull, and files deleted since would come back. The pull
    // makes one commit of a merge by itself.
    if base == local || has_merges(root, base, local, opts)? {
        return follow(root, branch, local, base, tip, copies, opts);
    }
    match squash_to(root, local, base, message, opts)? {
        Some(squashed) => follow(root, branch, &squashed, base, tip, copies, opts),
        None => {
            // They cancel out, so nothing is replayed and the branch only moves.
            write_step(&["reset", "-q", "--soft", local], root, opts)?;
            follow(root, branch, local, local, tip, copies, opts)
        }
    }
}

/// Make one commit on `base` of what the checked-out branch has after it at `local`, and return it.
/// `None` when that is nothing, which leaves the branch at `base`.
fn squash_to(
    root: &Path,
    local: &str,
    base: &str,
    message: &str,
    opts: &GitOptions,
) -> Result<Option<String>, SyncError> {
    write_step(&["reset", "-q", "--soft", base], root, opts)?;
    match commit(root, message, opts) {
        Ok(_) => head(root, opts).map(Some),
        Err(CommitError::NothingStaged) => Ok(None),
        // A refused commit puts the branch back where it was, so nothing is left half squashed.
        Err(e) => {
            write_step(&["reset", "-q", "--soft", local], root, opts)?;
            Err(match e {
                CommitError::Git(e) => from_git(e),
                CommitError::NoIdentity => SyncError::NoIdentity,
                other => failed(other.to_string()),
            })
        }
    }
}

/// The server's tip of the upstream branch, read with `ls-remote` under the call's time limit;
/// `None` when the server has no such branch.
pub fn remote_tip(
    root: &Path,
    cancel: &CancelFlag,
    opts: &GitOptions,
) -> Result<Option<String>, SyncError> {
    check_root(root).map_err(from_git)?;
    let branch = current_branch(root, opts)?;
    let up = upstream_of(root, &branch, opts)?;
    if cancel.is_cancelled() {
        return Err(SyncError::Cancelled);
    }
    let args = ["ls-remote", "--heads", "--", &up.remote, &up.remote_ref];
    let out = run::git(&args, root, opts).map_err(from_git)?;
    if cancel.is_cancelled() {
        return Err(SyncError::Cancelled);
    }
    if !out.status.success() {
        return Err(failed(redact_url(
            String::from_utf8_lossy(&out.stderr).trim(),
        )));
    }
    // The pattern matches by suffix, so only the line naming exactly the upstream ref counts.
    Ok(String::from_utf8_lossy(&out.stdout).lines().find_map(|l| {
        let (oid, name) = l.split_once('\t')?;
        (name == up.remote_ref).then(|| oid.to_owned())
    }))
}

/// The remote-tracking ref's commit as the last fetch left it; `None` when it does not exist.
pub fn tracking_tip(root: &Path, opts: &GitOptions) -> Result<Option<String>, SyncError> {
    check_root(root).map_err(from_git)?;
    let branch = current_branch(root, opts)?;
    let up = upstream_of(root, &branch, opts)?;
    verify(root, &format!("{}^{{commit}}", up.tracking), opts)
}

/// How many commits of the current branch its remote-tracking ref lacks.
pub fn unpushed(root: &Path, opts: &GitOptions) -> Result<usize, SyncError> {
    check_root(root).map_err(from_git)?;
    let branch = current_branch(root, opts)?;
    let up = upstream_of(root, &branch, opts)?;
    let (ahead, _) = counts(root, &format!("refs/heads/{branch}"), &up.tracking, opts)?;
    Ok(ahead)
}

/// Put the working tree back at `HEAD`: edits are reset and untracked files and folders removed,
/// while ignored files such as `.env` stay.
pub fn discard_changes(root: &Path, opts: &GitOptions) -> Result<(), GitError> {
    check_root(root)?;
    write(&["reset", "-q", "--hard", "HEAD"], root, opts)?;
    write(&["clean", "-q", "-f", "-d"], root, opts)
}

/// Whether `status --porcelain` lists any change; ignored files do not count.
pub fn is_dirty(root: &Path, opts: &GitOptions) -> Result<bool, GitError> {
    check_root(root)?;
    // Untracked files are named explicitly so a user's `status.showUntrackedFiles=no` cannot hide
    // files that the commit's `add -A` would still pick up.
    let args = ["status", "--porcelain", "--untracked-files=normal"];
    let out = run::git(&args, root, opts)?;
    if !out.status.success() {
        return Err(out.failed(&args));
    }
    Ok(!out.stdout.is_empty())
}

/// One call that changes the repository, its failure carrying git's text.
fn write(args: &[&str], root: &Path, opts: &GitOptions) -> Result<(), GitError> {
    let out = run::git_write(args, &[], root, opts)?;
    if out.status.success() {
        Ok(())
    } else {
        Err(out.failed(args))
    }
}
