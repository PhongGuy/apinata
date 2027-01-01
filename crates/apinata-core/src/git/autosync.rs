//! The unattended git calls of team sync: commit everything, squash the unpushed range so a
//! refused blob leaves history, read the server's and the last fetch's tip, count unpushed
//! commits, and check or throw away the working tree.

use std::collections::HashSet;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use super::branch::{self, Untracked};
use super::dotenv::{
    Exposed, Linked, exclude_dotenv, first_to_go, folder_in_the_way, hide_dotenv, linked_dotenv,
    release_dotenv, unstage_dotenv,
};
use super::rebase::{
    Fold, PRE_SYNC, bases, follow, head, merge_to, refuse_pair, replay_onto, stands, write_step,
};
use super::settle::{full_id, shown, top_folder};
use super::stream::CancelFlag;
use super::submodules::{self, Index, Look, SubmoduleNotes};
use super::sync::{
    UpstreamRef, counts, current_branch, failed, from_fetch, from_git, from_switch, upstream_of,
    verify,
};
use super::team_tips::{self, Excuses, has_merges};
use super::twins::{self, Pair};
use super::{
    CommitError, CommitOutcome, GitError, GitOptions, RebasePulled, SyncError, check_root, commit,
    nested, redact_url, run, settle_move,
};

/// Stage every change in the repository (`add -A`, so ignored files stay out) and commit it with
/// git's own identity and hooks. `None` when nothing was left to commit. An untracked folder that
/// is a git repository of its own is left out. So is a submodule whose folder is at another commit
/// than the branch has, unless it is clear that the person moved it there. A `.env` that
/// HEAD does not have is never committed: git is made to ignore it, and where that fails nothing
/// is committed and the error is `Unfinished`. While a file has an unresolved conflict, or no
/// branch is checked out, nothing is staged or written either, and the error is `Held`. So it is
/// when a tracked file or submodule is missing from its place and a folder that is left out holds
/// the same. Nothing is staged while HEAD holds two names that are one file on this disk, which is
/// `Twins`, or the index already does, as after a merge, which is `Unfinished`. A rename of the
/// user's that git takes for a second name of one file is unstaged again and is `Unfinished` too.
pub fn commit_all(
    root: &Path,
    message: &str,
    opts: &GitOptions,
) -> Result<Option<CommitOutcome>, CommitError> {
    commit_all_naming(root, message, opts).map(|(made, _)| made)
}

/// What [`commit_all_naming`] left out.
#[derive(Default)]
pub(crate) struct LeftOut {
    /// Repositories of their own, relative to the repository's top folder and without a `/` at the
    /// end.
    pub(crate) folders: Vec<String>,
    pub(crate) submodules: SubmoduleNotes,
}

/// [`commit_all`], which also names what it left out, when nothing was left to commit, too.
pub(crate) fn commit_all_naming(
    root: &Path,
    message: &str,
    opts: &GitOptions,
) -> Result<(Option<CommitOutcome>, LeftOut), CommitError> {
    check_root(root)?;
    // `add -A` would take in whatever a cut-off pull left half written.
    settle_move(root, opts)?;
    let top = &top_folder(root, opts)?;
    no_pair_in_head(top, opts)?;
    let before = no_pair_in_index(top, opts)?;
    let submodules = waits_for_the_person(top, opts)?;
    let repositories = hide_dotenv(top, opts).map_err(uncommitted)?;
    // Its new place is left out, so the commit would only delete it for the team.
    if !repositories.is_empty() {
        let missing = nested::missing(top, opts)?;
        if let Some(moved) = nested::moved_into(&missing, &repositories, top, opts)? {
            return Err(CommitError::Held(moved.held_text()));
        }
    }
    let look = match submodules.is_empty() {
        true => Look::default(),
        false => submodules::look(top, &submodules, opts)?,
    };
    let mut excluded = look.left_out_of(submodules);
    excluded.extend_from_slice(&repositories);
    // All three run before an error counts, since an `add` that fails may have written the index: a
    // pair of ours left staged would pass for one that git staged from then on.
    let staged = match excluded.is_empty() {
        true => write(&["add", "-A"], root, opts),
        false => nested::add_all_but(&excluded, root, opts),
    };
    let secrets = unstage_dotenv(top, opts);
    let twins = twins::unstage_twins(top, before.as_ref(), opts);
    staged?;
    secrets.map_err(uncommitted)?;
    twins?;
    // Exit 1 from a quiet cached diff is the only sign that something is staged.
    let args = ["diff", "--cached", "--quiet"];
    let out = run::git(&args, root, opts)?;
    let made = match out.status.code() {
        Some(0) => None,
        Some(1) => Some(commit(root, message, opts)?),
        _ => return Err(out.failed(&args).into()),
    };
    let left_out = LeftOut {
        folders: repositories
            .iter()
            .map(|name| nested::plain(name))
            .collect(),
        submodules: notes(top, &look, made.is_some(), opts),
    };
    Ok((made, left_out))
}

/// What to tell about the submodules that [`commit_all`] looked at; `made` says that it committed.
fn notes(top: &Path, look: &Look, made: bool, opts: &GitOptions) -> SubmoduleNotes {
    let plain = |path: &Vec<u8>| nested::plain(path);
    let behind = match made {
        // The commit stands, so a failed look is no error. Any of them may be behind then.
        true => submodules::behind(top, &look.moved, opts)
            .unwrap_or_else(|_| look.moved.iter().map(|one| plain(&one.path)).collect()),
        false => Vec::new(),
    };
    let left_out: Vec<String> = look.left.iter().map(plain).collect();
    let top = match left_out.is_empty() && behind.is_empty() {
        true => PathBuf::new(),
        false => top.to_owned(),
    };
    SubmoduleNotes {
        top,
        left_out,
        behind,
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
/// merge passes, since git lists no unmerged file once each one was added. Returns the submodules in
/// the index otherwise.
fn waits_for_the_person(top: &Path, opts: &GitOptions) -> Result<Vec<Vec<u8>>, CommitError> {
    let Index {
        unmerged,
        submodules,
    } = submodules::index(top, opts)?;
    let text = match unmerged.split_first() {
        // Any other error is left for the push to report.
        None => match current_branch(top, opts) {
            Err(SyncError::Detached) => {
                "No branch is checked out here, as in the middle of a rebase, so nothing is sent to \
                 your team. Finish the rebase or switch to a branch. Sync goes on by itself."
                    .to_owned()
            }
            _ => return Ok(submodules),
        },
        Some((path, [])) => format!(
            "{path} has a conflict from git that is not resolved yet, so nothing is sent to your \
             team. Resolve it, then stage it in Changes or run git add. Sync goes on by itself.",
            path = String::from_utf8_lossy(path)
        ),
        Some((path, rest)) => {
            let (path, more) = (String::from_utf8_lossy(path), rest.len());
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

/// Fetch, then fold every unpushed commit into one commit of the branch's current tree and replay
/// that onto the upstream tip, so blobs only the dropped commits held are no longer pushed. The tip
/// from before is kept at `refs/apinata/pre-sync`, and a dirty tree refuses, as do two names on the
/// upstream that are one file on this disk, and a file that git does not track here and the upstream
/// would replace, and `NoSharedCommit` when the two have no commit in common. `FileAgainstFolder` is
/// found while replaying, so nothing is moved onto the upstream, but my commits stay folded into one.
/// With several merge bases they are folded by the merge of both sides, so a refusal leaves them
/// apart. When the team replaced its history, only what came after the last commit shared with the
/// old one is folded, which is `Rewritten`. Old histories that disagree, commits that only another
/// branch dropped, and dropped ones that the main branch holds are the error of that name.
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
    let looked = team_tips::look(root, &remote, &local, Some(&team), Excuses::Ignore, opts)?;
    // Another window may have pulled during the fetch. Going back to the old base would then bring
    // back a file the team deleted, and drop the record of one that is stuck here.
    stands(root, &branch, &local, opts)?;
    let done = match looked.found {
        None => squash_onto(
            root, &branch, &upstream, &local, &tip, copies, message, opts,
        )?,
        Some(found) => {
            // Folded into my commit, what another branch dropped could never be told from my own, and
            // neither could the main branch that I merged when it holds what mine dropped.
            let folds = !found.other && looked.held_by.is_none();
            let ([(dropped_by, base)], true) = (&found.bases[..], folds) else {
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
        merge_to(root, branch, upstream, local, tip, opts)?;
        return Ok(RebasePulled::FastForwarded { to: tip.to_owned() });
    }

    let bases = bases(root, local, tip, opts)?;
    // Back at one of several, the commit would undo what only the others have.
    let [base] = &bases[..] else {
        return replay_onto(
            root,
            branch,
            local,
            tip,
            copies,
            Fold::Always(message),
            opts,
        );
    };
    let Some(squashed) = squash_to(root, local, base, message, opts)? else {
        // The unpushed commits cancel out: what is left is the upstream's own history.
        if base == tip {
            return Ok(RebasePulled::UpToDate);
        }
        // The branch is at `base` here, so a failure has to put it back.
        let moved = refuse_pair(root, local, tip, opts)
            .and_then(|()| merge_to(root, branch, upstream, base, tip, opts));
        if let Err(e) = moved {
            // Back at my commits, a move that is not undone yet would look like a finished one.
            if settle_move(root, opts).is_ok() && stands(root, branch, base, opts).is_ok() {
                write_step(&["reset", "-q", "--soft", local], root, opts)?;
            }
            return Err(e);
        }
        return Ok(RebasePulled::FastForwarded { to: tip.to_owned() });
    };
    if base == tip {
        return Ok(RebasePulled::Rebased {
            to: squashed,
            unpushed: 1,
        });
    }
    replay_onto(root, branch, &squashed, tip, copies, Fold::IfNeeded, opts)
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
/// while ignored files stay. So does every `.env` that `HEAD` does not have, which git is made to
/// ignore first. Where one could be lost the error is `Unfinished`, and its text says what was done
/// and what helps.
pub fn discard_changes(root: &Path, opts: &GitOptions) -> Result<(), GitError> {
    check_root(root)?;
    let top = &top_folder(root, opts)?;
    exclude_dotenv(root, opts).map_err(no_rule)?;
    let mut links = linked_dotenv(top, opts).map_err(undiscarded)?;
    if let Some(linked) = first_to_go(top, &links, opts).map_err(undiscarded)? {
        let (why, advice) = loses(linked);
        return Err(nothing_discarded(&why, &advice));
    }
    if let Some((folder, file)) = folder_in_the_way(top, opts).map_err(undiscarded)? {
        return Err(nothing_discarded(
            &format!(
                "{folder} is a file in your team's collection, and putting it back would delete \
                 {file}, which may hold secrets"
            ),
            "Move that file out of the collection",
        ));
    }
    release_dotenv(top, opts).map_err(undiscarded)?;
    // A submodule is another repository, and a setting could have the reset empty its index too.
    let alone = "submodule.recurse=false";
    write(&["-c", alone, "reset", "-q", "--hard", "HEAD"], root, opts)?;
    // Looked at again: the reset may have brought a link back, and the clean goes by the rules that
    // are on disk now. The links from before count too, since the disk may have changed meanwhile.
    let unclear = |e: GitError| new_files_left(&e.to_string(), "Fix this");
    links.extend(linked_dotenv(top, opts).map_err(unclear)?);
    if let Some(linked) = first_to_go(top, &links, opts).map_err(unclear)? {
        let (why, advice) = loses(linked);
        return Err(new_files_left(&why, &advice));
    }
    // The reset can bring back a rule that shows a `.env` to git again.
    hide_dotenv(top, opts).map_err(still_shown)?;
    // Without `-e` a `.env` saved since that look would go.
    write(&["clean", "-q", "-f", "-d", "-e", ".env"], root, opts)
}

/// The `.env` rule could not be written. Removing a link that leads somewhere would drop the rules
/// of the person's own it leads to, and with them the files those hide.
fn no_rule(e: GitError) -> GitError {
    let kind = match &e {
        GitError::Io(e) => Some(e.kind()),
        _ => None,
    };
    let advice = match kind {
        Some(ErrorKind::InvalidInput) => "Replace the link with a copy of what it leads to",
        Some(ErrorKind::NotFound) => "Remove the link",
        _ => "Fix this",
    };
    nothing_discarded(&e.to_string(), advice)
}

fn undiscarded(e: GitError) -> GitError {
    nothing_discarded(&e.to_string(), "Fix this")
}

/// What is wrong when the end of a `.env` link would go, and the one thing that helps: a link moved
/// away in its stead would leave the file it led to unprotected.
fn loses(linked: &Linked) -> (String, String) {
    let Linked { link, target, .. } = linked;
    let target = shown(target);
    let why = format!("{link} is a link to {target}, which would be deleted and may hold secrets");
    (why, format!("Move {target} out of the collection"))
}

fn still_shown(e: Exposed) -> GitError {
    match e.file {
        Some(file) => new_files_left(
            &format!("git does not ignore {file}, which may hold secrets"),
            "Move that file out of the collection",
        ),
        None => new_files_left(&e.what, e.advice),
    }
}

/// The error of a Discard that stopped before it changed a file. The dialog then offers only Retry,
/// which finds the edits and brings Discard back.
fn nothing_discarded(why: &str, advice: &str) -> GitError {
    let why = why.trim_end().trim_end_matches('.');
    GitError::Unfinished(format!(
        "Nothing was discarded: {why}. {advice}, choose Retry, then Discard again."
    ))
}

/// The error of a Discard that stopped between the reset and the clean.
fn new_files_left(why: &str, advice: &str) -> GitError {
    let why = why.trim_end().trim_end_matches('.');
    GitError::Unfinished(format!(
        "Your edits were undone, but new files were left, because {why}. {advice}, choose Retry, \
         then Discard again."
    ))
}

/// Whether `status --porcelain` lists any change that [`commit_all`] would take; ignored files and
/// untracked folders that are git repositories of their own do not count.
pub fn is_dirty(root: &Path, opts: &GitOptions) -> Result<bool, GitError> {
    check_root(root)?;
    // Untracked files are named explicitly so a user's `status.showUntrackedFiles=no` cannot hide
    // files that the commit's `add -A` would still pick up.
    let args = ["status", "--porcelain", "-z", "--untracked-files=normal"];
    let out = run::git(&args, root, opts)?;
    if !out.status.success() {
        return Err(out.failed(&args));
    }
    let mut entries = out.stdout.split(|&b| b == 0).filter(|e| !e.is_empty());
    match entries.next() {
        None => Ok(false),
        // Git names a folder of new files and one that only holds such a repository alike.
        Some(first) if branch::new_folder(first) && entries.all(branch::new_folder) => {
            Ok(!nested::only_repositories(root, opts)?)
        }
        Some(_) => Ok(true),
    }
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
