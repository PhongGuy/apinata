//! A team whose history was replaced: the last commits dropped, one taken out, or a new start.
#![cfg_attr(not(unix), allow(dead_code, unused_imports))]

use crate::git_branch::cloned;
use crate::git_support::{Sandbox, real_git, write};
use crate::git_sync::{clean, local_commit, logged, rev, unborn, wrapped};
use crate::team_rebase::{base_with, edit, teammate};

use std::fs;
use std::path::{Path, PathBuf};

use apinata_core::{
    CancelFlag, ConflictKind, Pulled, Pushed, RebasePulled, SyncError, WayOut, pull, push,
    rebase_pull, squash_unpushed,
};

pub const KINDS: [&str; 3] = ["last", "purged", "root"];
pub const SECRET: &str = "sk-live-7f3a";

/// A clone whose `main` holds the base, then `s.yml` with the secret, then `z.txt`.
pub fn shared(sb: &Sandbox) -> PathBuf {
    let col = base_with(sb, &[("s.yml", Some("token: sk-live-7f3a\n"))]);
    teammate(sb, &[("z.txt", Some("z\n"))]);
    sb.git(&col, &["pull", "-q", "--ff-only"]);
    col
}

/// Replace the history of [`shared`] on the server: `last` drops both commits, `purged` only the
/// one with the secret, and `root` starts anew without it.
pub fn rewrite(sb: &Sandbox, how: &str) {
    let seed = sb.path().join("seed");
    let git = |args: &[&str]| sb.git(&seed, args);
    git(&["switch", "-q", "main"]);
    match how {
        "last" => {
            git(&["reset", "-q", "--hard", "HEAD~2"]);
        }
        "purged" => {
            git(&["rebase", "-q", "--onto", "HEAD~2", "HEAD~1", "main"]);
        }
        "root" => {
            git(&["checkout", "-q", "--orphan", "new"]);
            git(&["rm", "-q", "-f", "s.yml"]);
            git(&["commit", "-q", "-m", "new"]);
            git(&["branch", "-q", "-M", "main"]);
        }
        other => panic!("no such rewrite: {other}"),
    }
    git(&["push", "-q", "--force", "origin", "main"]);
}

pub fn hand(sb: &Sandbox, col: &Path) -> Result<Pulled, SyncError> {
    pull(col, &CancelFlag::new(), &sb.options())
}

/// The way out and the old commits from the refusal, which must name `main`.
pub fn refused<T: std::fmt::Debug>(got: Result<T, SyncError>) -> (WayOut, Vec<String>) {
    match got {
        Err(SyncError::Rewritten {
            branch, bases, way, ..
        }) if branch == "main" => (*way, bases.into_vec()),
        other => panic!("expected Rewritten, got {other:?}"),
    }
}

/// Run the command a refusal names.
pub fn run_named(sb: &Sandbox, col: &Path, way: &WayOut) {
    let command = way.to_string();
    let args: Vec<&str> = command.split(' ').skip(1).collect();
    sb.git(col, &args);
}

#[test]
fn a_hand_pull_names_the_way_on_and_changes_nothing() {
    for how in KINDS {
        for own in [false, true] {
            let sb = Sandbox::new();
            let col = shared(&sb);
            let old = rev(&sb, &col, "HEAD");
            if own {
                local_commit(&sb, &col, "mine.txt");
            }
            let head = rev(&sb, &col, "HEAD");
            rewrite(&sb, how);
            let error = hand(&sb, &col).unwrap_err();
            let text = error.to_string();
            let (way, bases) = refused::<()>(Err(error));
            assert_eq!(bases, [old.as_str()], "{how} {own}");
            assert_eq!(rev(&sb, &col, "HEAD"), head);
            assert!(clean(&sb, &col) && col.join("s.yml").is_file());
            let start = "Your team replaced the history of main. Nothing was changed or sent. ";
            assert!(text.starts_with(start), "{text}");
            let tip = rev(&sb, &col, "origin/main");
            let command = format!("git rebase --onto {} {}", &tip[..12], &old[..12]);
            assert!(text.contains(&format!("folder: {command}\nRun it while main is")));
            assert_eq!(way.to_string(), command);

            run_named(&sb, &col, &way);
            hand(&sb, &col).unwrap();
            assert!(!col.join("s.yml").exists(), "{how} {own}");
            assert_eq!(col.join("mine.txt").is_file(), own);
        }
    }
}

#[test]
fn a_rewrite_fetched_by_another_program_is_seen() {
    let sb = Sandbox::new();
    let col = shared(&sb);
    rewrite(&sb, "last");
    sb.git(&col, &["fetch", "-q"]);
    sb.git(&col, &["fetch", "-q"]);
    refused(hand(&sb, &col));
}

/// Git's own clean-up empties the log of a branch that has not moved for 90 days.
#[test]
fn an_emptied_reflog_stops_nothing() {
    let sb = Sandbox::new();
    let col = shared(&sb);
    write(&col, ".git/logs/refs/remotes/origin/main", "");
    hand(&sb, &col).unwrap();
    rewrite(&sb, "last");
    refused(hand(&sb, &col));
}

#[test]
fn the_first_rewrite_after_a_fresh_clone_is_seen() {
    let sb = Sandbox::new();
    shared(&sb);
    sb.git(sb.path(), &["clone", "-q", "origin.git", "fresh"]);
    let fresh = sb.path().join("fresh");
    rewrite(&sb, "last");
    sb.git(&fresh, &["fetch", "-q"]);
    refused(hand(&sb, &fresh));
}

/// The names of the kept commits; `mine` comes before `team`.
pub fn kept(sb: &Sandbox, col: &Path) -> Vec<String> {
    let args = [
        "for-each-ref",
        "--format=%(refname)",
        "refs/apinata/rewritten/",
    ];
    sb.git(col, &args).lines().map(str::to_owned).collect()
}

#[test]
fn a_revert_is_no_rewrite() {
    let sb = Sandbox::new();
    let col = shared(&sb);
    let seed = sb.path().join("seed");
    sb.git(&seed, &["revert", "--no-edit", "HEAD~1"]);
    sb.git(&seed, &["push", "-q", "origin", "main"]);
    hand(&sb, &col).unwrap();
    assert!(!col.join("s.yml").exists());
    assert!(kept(&sb, &col).is_empty());
}

#[test]
fn the_old_commits_are_kept_once_and_outlive_gits_clean_up() {
    let sb = Sandbox::new();
    let col = shared(&sb);
    rewrite(&sb, "last");
    refused(hand(&sb, &col));
    refused(hand(&sb, &col));
    let names = kept(&sb, &col);
    assert_eq!(names.len(), 2, "{names:?}");
    assert!(names[0].ends_with("/mine") && names[1].ends_with("/team"));
    sb.git(&col, &["reset", "-q", "--hard", "@{u}"]);
    sb.git(&col, &["reflog", "expire", "--expire=all", "--all"]);
    sb.git(&col, &["gc", "-q", "--prune=now"]);
    let text = sb.git(&col, &["show", &format!("{}:s.yml", names[1])]);
    assert!(text.contains(SECRET));
}

#[test]
fn a_rewrite_without_a_reflog_is_seen() {
    let sb = Sandbox::new();
    let col = shared(&sb);
    sb.git(&col, &["config", "core.logAllRefUpdates", "false"]);
    fs::remove_dir_all(col.join(".git/logs")).unwrap();
    hand(&sb, &col).unwrap();
    rewrite(&sb, "last");
    sb.git(&col, &["fetch", "-q"]);
    refused(hand(&sb, &col));
}

#[cfg(unix)]
#[test]
fn a_note_that_cannot_be_written_stops_no_pull() {
    let sb = Sandbox::new();
    let col = shared(&sb);
    let hook = "#!/bin/sh\n[ \"$1\" = prepared ] && grep -q refs/apinata/ && exit 1\nexit 0\n";
    sb.fake_tool("dest/col/.git/hooks", "reference-transaction", hook);
    let tip = teammate(&sb, &[("x.txt", Some("x\n"))]);
    assert_eq!(hand(&sb, &col).unwrap().to, tip);
}

/// Everything any branch on the server holds, as patches.
pub fn sent(sb: &Sandbox) -> String {
    let args = ["log", "-p", "--format=", "--branches"];
    sb.git(&sb.path().join("origin.git"), &args)
}

pub fn send(sb: &Sandbox, col: &Path) -> Result<Pushed, SyncError> {
    push(col, None, &CancelFlag::new(), &sb.options())
}

fn reason<T: std::fmt::Debug>(got: Result<T, SyncError>) -> String {
    match got {
        Err(SyncError::Rejected { reason, .. }) => reason,
        other => panic!("expected Rejected, got {other:?}"),
    }
}

/// Push from `col` to a second server that is one commit behind, and still fetch from the first.
pub fn mirror(sb: &Sandbox, col: &Path) -> PathBuf {
    let args = ["clone", "-q", "--bare", "origin.git", "mirror.git"];
    sb.git(sb.path(), &args);
    let mirror = sb.path().join("mirror.git");
    sb.git(&mirror, &["update-ref", "refs/heads/main", "main~1"]);
    let url = mirror.to_str().unwrap();
    sb.git(col, &["remote", "set-url", "--push", "origin", url]);
    mirror
}

#[test]
fn a_push_after_an_unseen_rewrite_is_refused() {
    for how in KINDS {
        let sb = Sandbox::new();
        let col = shared(&sb);
        local_commit(&sb, &col, "mine.txt");
        rewrite(&sb, how);
        assert_eq!(reason(send(&sb, &col)), "fetch first", "{how}");
        sb.git(&col, &["fetch", "-q"]);
        refused(send(&sb, &col));
        assert_eq!(kept(&sb, &col).len(), 2);
        // A merge in a terminal holds the new tip, so git itself would take this push.
        if how != "root" {
            sb.git(&col, &["merge", "-q", "-m", "both", "origin/main"]);
            refused(send(&sb, &col));
        }
        assert!(!sent(&sb).contains(SECRET), "{how}");
    }
}

#[cfg(unix)]
#[test]
fn a_rewrite_between_the_look_and_the_push_is_refused() {
    let sb = Sandbox::new();
    let col = shared(&sb);
    local_commit(&sb, &col, "mine.txt");
    let bare = sb.path().join("origin.git");
    let base = rev(&sb, &bare, "main~2");
    let rewind = format!(
        "'{}' --git-dir='{}' update-ref refs/heads/main {base}",
        real_git().display(),
        bare.display()
    );
    let (opts, _) = wrapped(&sb, "race", "push", &rewind, "");
    let got = push(&col, None, &CancelFlag::new(), &opts);
    assert_eq!(reason(got), "fetch first");
    assert_eq!(rev(&sb, &bare, "main"), base);
}

#[cfg(unix)]
#[test]
fn a_push_names_the_commit_and_the_tip_it_expects() {
    let sb = Sandbox::new();
    let col = shared(&sb);
    let tip = rev(&sb, &col, "HEAD");
    local_commit(&sb, &col, "mine.txt");
    let mine = rev(&sb, &col, "HEAD");
    let (opts, log) = wrapped(&sb, "log", "none", ":", "");
    push(&col, None, &CancelFlag::new(), &opts).unwrap();
    let text = logged(&log);
    let pushes: Vec<&str> = text.lines().filter(|l| l.contains(" push ")).collect();
    assert_eq!(pushes.len(), 1, "{text}");
    let lease = format!("--force-with-lease=refs/heads/main:{tip}");
    assert!(pushes[0].contains(&lease), "{}", pushes[0]);
    let target = format!("{mine}:refs/heads/main");
    assert!(pushes[0].ends_with(&target), "{}", pushes[0]);
}

/// Git is stopped before it pushes, so none of these servers is asked for.
#[cfg(unix)]
#[test]
fn https_and_ssh_of_one_server_keep_the_lease() {
    let sb = Sandbox::new();
    let col = shared(&sb);
    local_commit(&sb, &col, "mine.txt");
    let (opts, log) = wrapped(&sb, "log", "push", "exit 1", "");
    let url = "https://team.invalid/core/api.git";
    sb.git(&col, &["remote", "set-url", "origin", url]);
    for (to, lease) in [
        ("git@team.invalid:core/api.git", true),
        ("git@other.invalid:core/api.git", false),
    ] {
        sb.git(&col, &["remote", "set-url", "--push", "origin", to]);
        let _ = fs::remove_file(&log);
        push(&col, None, &CancelFlag::new(), &opts).unwrap_err();
        let text = logged(&log);
        assert!(text.contains(" push "), "{text}");
        assert_eq!(text.contains("--force-with-lease="), lease, "{to}: {text}");
    }
}

#[test]
fn a_mirror_behind_is_pushed_to() {
    let sb = Sandbox::new();
    let col = shared(&sb);
    let mirror = mirror(&sb, &col);
    local_commit(&sb, &col, "mine.txt");
    send(&sb, &col).unwrap();
    assert_eq!(rev(&sb, &mirror, "main"), rev(&sb, &col, "HEAD"));
}

#[test]
fn my_push_to_another_server_is_no_rewrite_after_a_fetch() {
    let sb = Sandbox::new();
    let col = shared(&sb);
    mirror(&sb, &col);
    local_commit(&sb, &col, "mine.txt");
    let head = rev(&sb, &col, "HEAD");
    send(&sb, &col).unwrap();
    // The fetch puts the tracking ref back to where the first server is.
    sb.git(&col, &["fetch", "-q"]);
    hand(&sb, &col).unwrap();
    let copies = sb.path().join("copies");
    let got = rebase_pull(&col, &copies, &CancelFlag::new(), &sb.options());
    assert_eq!(got.unwrap(), RebasePulled::UpToDate);
    send(&sb, &col).unwrap();
    assert_eq!(rev(&sb, &col, "HEAD"), head);
    assert!(col.join("mine.txt").is_file() && kept(&sb, &col).is_empty());
    rewrite(&sb, "last");
    refused(hand(&sb, &col));
}

#[test]
fn a_rewrite_on_one_remote_leaves_the_other_alone() {
    let sb = Sandbox::new();
    let col = shared(&sb);
    let args = ["clone", "-q", "--bare", "origin.git", "fork.git"];
    sb.git(sb.path(), &args);
    let fork = sb.path().join("fork.git");
    sb.git(&col, &["remote", "add", "fork", fork.to_str().unwrap()]);
    sb.git(&col, &["fetch", "-q", "fork"]);
    let args = ["switch", "-q", "-c", "work", "--track", "fork/main"];
    sb.git(&col, &args);
    local_commit(&sb, &col, "mine.txt");
    rewrite(&sb, "last");
    sb.git(&col, &["fetch", "-q", "origin"]);
    send(&sb, &col).unwrap();
    assert_eq!(rev(&sb, &fork, "main"), rev(&sb, &col, "HEAD"));
}

#[test]
fn the_kept_commits_and_the_note_are_never_sent() {
    let sb = Sandbox::new();
    let col = shared(&sb);
    rewrite(&sb, "last");
    let (way, _) = refused(hand(&sb, &col));
    run_named(&sb, &col, &way);
    hand(&sb, &col).unwrap();
    local_commit(&sb, &col, "mine.txt");
    send(&sb, &col).unwrap();
    let note = sb.git(&col, &["for-each-ref", "refs/apinata/team"]);
    assert!(!note.is_empty());
    assert_eq!(kept(&sb, &col).len(), 2);
    let bare = sb.path().join("origin.git");
    assert!(sb.git(&bare, &["for-each-ref", "refs/apinata"]).is_empty());
    assert!(!sent(&sb).contains(SECRET));
}

/// A clone `cut` with one commit. Without `--no-local`, git ignores the depth for a path.
fn shallow(sb: &Sandbox) -> PathBuf {
    let args = ["clone", "-q", "--no-local", "--depth", "1"];
    sb.git(sb.path(), &[&args[..], &["origin.git", "cut"]].concat());
    let cut = sb.path().join("cut");
    let asked = ["rev-parse", "--is-shallow-repository"];
    assert_eq!(sb.git(&cut, &asked).trim(), "true");
    cut
}

pub fn publish(sb: &Sandbox, col: &Path) -> Result<Pushed, SyncError> {
    push(col, Some("origin"), &CancelFlag::new(), &sb.options())
}

/// On `b`, made from `a`, after `a` was amended and pushed again from here.
fn stacked(sb: &Sandbox, b_is_published: bool) -> PathBuf {
    let col = cloned(sb);
    sb.git(&col, &["switch", "-q", "-c", "a"]);
    local_commit(sb, &col, "a.yml");
    publish(sb, &col).unwrap();
    sb.git(&col, &["switch", "-q", "-c", "b"]);
    local_commit(sb, &col, "b.yml");
    if b_is_published {
        publish(sb, &col).unwrap();
    }
    sb.git(&col, &["switch", "-q", "a"]);
    sb.git(&col, &["commit", "-q", "--amend", "-m", "again"]);
    sb.git(&col, &["push", "-q", "--force", "origin", "a"]);
    sb.git(&col, &["switch", "-q", "b"]);
    col
}

#[test]
fn a_new_branch_with_dropped_commits_is_not_published() {
    for how in KINDS {
        let sb = Sandbox::new();
        let col = shared(&sb);
        sb.git(&col, &["switch", "-q", "-c", "topic"]);
        local_commit(&sb, &col, "mine.txt");
        // Nobody has fetched the rewrite here yet.
        rewrite(&sb, how);
        let (way, _) = refused(publish(&sb, &col));
        assert!(!sent(&sb).contains(SECRET), "{how}");
        run_named(&sb, &col, &way);
        publish(&sb, &col).unwrap();
        assert!(col.join("mine.txt").is_file());
        assert!(!sent(&sb).contains(SECRET), "{how}");
    }
}

#[test]
fn a_stacked_branch_is_published_after_its_command() {
    let sb = Sandbox::new();
    let col = stacked(&sb, false);
    let error = publish(&sb, &col).unwrap_err();
    let text = error.to_string();
    let start = "The history of a was replaced, and b still holds commits that were removed from \
                 it. Nothing was sent. To take them out and keep the commits you made after them, run \
                 this in the collection's folder: git rebase --onto ";
    assert!(text.starts_with(start), "{text}");
    let SyncError::Rewritten {
        way, other: true, ..
    } = error
    else {
        panic!("{error:?}");
    };
    run_named(&sb, &col, &way);
    assert!(publish(&sb, &col).unwrap().upstream_set);
    assert!(col.join("a.yml").is_file() && col.join("b.yml").is_file());
}

#[test]
fn a_published_stack_is_not_refused() {
    let sb = Sandbox::new();
    let col = stacked(&sb, true);
    local_commit(&sb, &col, "more.yml");
    send(&sb, &col).unwrap();
}

#[test]
fn my_own_purge_still_stops_my_other_branches() {
    let sb = Sandbox::new();
    let col = shared(&sb);
    sb.git(&col, &["branch", "topic"]);
    let purge = ["rebase", "-q", "--onto", "HEAD~2", "HEAD~1", "main"];
    sb.git(&col, &purge);
    sb.git(&col, &["push", "-q", "--force", "origin", "main"]);
    sb.git(&col, &["switch", "-q", "topic"]);
    refused(publish(&sb, &col));
    assert!(!sent(&sb).contains(SECRET));
}

#[test]
fn commits_that_another_team_branch_holds_are_not_dropped() {
    let sb = Sandbox::new();
    let col = shared(&sb);
    let seed = sb.path().join("seed");
    sb.git(&seed, &["push", "-q", "origin", "main:backup"]);
    sb.git(&col, &["switch", "-q", "-c", "topic"]);
    rewrite(&sb, "last");
    assert!(publish(&sb, &col).unwrap().upstream_set);
}

/// `backup` still has the commits, so only the look at my own upstream finds them.
#[test]
fn a_rewrite_is_seen_while_another_branch_holds_the_commits() {
    let sb = Sandbox::new();
    let col = shared(&sb);
    let old = rev(&sb, &col, "HEAD");
    let seed = sb.path().join("seed");
    sb.git(&seed, &["push", "-q", "origin", "main:backup"]);
    rewrite(&sb, "last");
    sb.git(&col, &["fetch", "-q"]);
    assert_eq!(refused(hand(&sb, &col)).1, [old.as_str()]);
    assert_eq!(refused(send(&sb, &col)).1, [old.as_str()]);
    assert_eq!(kept(&sb, &col).len(), 2);
}

#[test]
fn what_is_no_rewrite_is_sent() {
    let sb = Sandbox::new();
    let first = unborn(&sb);
    local_commit(&sb, &first, "first.txt");
    publish(&sb, &first).unwrap();
    local_commit(&sb, &first, "second.txt");
    send(&sb, &first).unwrap();

    let col = shared(&sb);
    let cut = shallow(&sb);
    local_commit(&sb, &cut, "cut.txt");
    send(&sb, &cut).unwrap();

    hand(&sb, &col).unwrap();
    sb.git(&col, &["switch", "-q", "-c", "topic"]);
    local_commit(&sb, &col, "topic.txt");
    publish(&sb, &col).unwrap();
    local_commit(&sb, &col, "more.txt");
    send(&sb, &col).unwrap();
}

/// A clone that merged the old history with the new one in a terminal, and then the team replaced
/// it once more: two old tips that disagree.
pub fn disagree(sb: &Sandbox) -> PathBuf {
    let col = shared(sb);
    rewrite(sb, "purged");
    sb.git(&col, &["fetch", "-q"]);
    sb.git(&col, &["merge", "-q", "-m", "both", "origin/main"]);
    local_commit(sb, &col, "mine.txt");
    let seed = sb.path().join("seed");
    sb.git(&seed, &["reset", "-q", "--hard", "HEAD~1"]);
    local_commit(sb, &seed, "n.txt");
    sb.git(&seed, &["push", "-q", "--force", "origin", "main"]);
    col
}

#[test]
fn old_tips_that_disagree_are_refused_and_the_named_command_gets_out() {
    let sb = Sandbox::new();
    let col = disagree(&sb);
    write(&col, ".git/info/exclude", ".env\n");
    write(&col, ".env", "TOKEN=mine\n");
    let head = rev(&sb, &col, "HEAD");
    let error = hand(&sb, &col).unwrap_err();
    let text = error.to_string();
    assert!(text.contains("can't tell which commits here are only yours"));
    assert!(text.contains("\nRun it while main is checked out, before you"));
    assert!(text.contains("\nYour old files stay on this computer"));
    let (way, bases) = refused::<()>(Err(error));
    assert_eq!(bases.len(), 2);
    assert_eq!(rev(&sb, &col, "HEAD"), head);
    assert!(clean(&sb, &col));
    assert_eq!(kept(&sb, &col).len(), 4);
    run_named(&sb, &col, &way);
    assert_eq!(rev(&sb, &col, "HEAD"), rev(&sb, &col, "origin/main"));
    hand(&sb, &col).unwrap();
    let env = fs::read_to_string(col.join(".env")).unwrap();
    assert_eq!(env, "TOKEN=mine\n");
}

#[test]
fn a_merge_of_my_own_is_named_after_the_command() {
    let sb = Sandbox::new();
    let col = shared(&sb);
    sb.git(&col, &["switch", "-q", "-c", "side"]);
    local_commit(&sb, &col, "side.txt");
    sb.git(&col, &["switch", "-q", "main"]);
    sb.git(&col, &["merge", "-q", "--no-ff", "-m", "mine", "side"]);
    rewrite(&sb, "last");
    let text = hand(&sb, &col).unwrap_err().to_string();
    let last = "What you changed inside a merge commit is not carried over; check it afterwards.";
    assert_eq!(text.lines().last(), Some(last), "{text}");
}

#[test]
fn a_conflict_can_be_aborted() {
    let sb = Sandbox::new();
    let col = shared(&sb);
    write(&col, "s.yml", "token: sk-live-7f3a\nname: mine\n");
    sb.commit_all(&col, "mine");
    let head = rev(&sb, &col, "HEAD");
    rewrite(&sb, "purged");
    let error = hand(&sb, &col).unwrap_err();
    assert!(error.to_string().contains("git rebase --abort"));
    let (way, _) = refused::<()>(Err(error));
    let command = way.to_string();
    let args: Vec<&str> = command.split(' ').skip(1).collect();
    sb.git_fails(&col, &args);
    sb.git(&col, &["rebase", "--abort"]);
    assert!(rev(&sb, &col, "HEAD") == head && clean(&sb, &col));
}

/// Merge a teammate's branch `zed`, which holds a secret of its own, into the checked-out branch.
pub fn merge_zed(sb: &Sandbox, col: &Path) {
    let seed = sb.path().join("seed");
    sb.git(&seed, &["switch", "-q", "-c", "zed", "main~2"]);
    edit(sb, &seed, &[("k.yml", Some("key: zed-secret\n"))]);
    sb.git(&seed, &["push", "-q", "origin", "zed"]);
    sb.git(col, &["fetch", "-q", "origin"]);
    let args = ["merge", "-q", "--no-ff", "-m", "zed", "origin/zed"];
    sb.git(col, &args);
}

/// Take the secret out of `zed` on the server.
pub fn purge_zed(sb: &Sandbox) {
    let args = ["push", "-q", "--force", "origin", "zed~1:zed"];
    sb.git(&sb.path().join("seed"), &args);
}

/// The unsent files in a kept pair, as the guide lists them.
pub fn unsent(sb: &Sandbox, col: &Path) -> String {
    let names = kept(sb, col);
    let mut args = vec![
        "log",
        "--no-merges",
        "--name-only",
        "--format=",
        names[0].as_str(),
    ];
    args.push("--not");
    args.extend(
        names
            .iter()
            .filter(|n| n.ends_with("/team"))
            .map(String::as_str),
    );
    args.push("--remotes");
    sb.git(col, &args).trim().to_owned()
}

/// Commits that are still on the server could be removed there before the command is run.
#[test]
fn a_range_with_a_teammates_commits_names_the_reset() {
    for live_branch in [false, true] {
        let sb = Sandbox::new();
        let col = shared(&sb);
        local_commit(&sb, &col, "mine.txt");
        if live_branch {
            merge_zed(&sb, &col);
        }
        rewrite(&sb, "purged");
        sb.git(&col, &["fetch", "-q"]);
        if !live_branch {
            sb.git(&col, &["merge", "-q", "-m", "both", "origin/main"]);
        }
        let (way, bases) = refused(hand(&sb, &col));
        assert!(matches!(way, WayOut::Reset { .. }), "{way:?}");
        assert_eq!(bases.len(), 1);
        run_named(&sb, &col, &way);
        assert_eq!(rev(&sb, &col, "HEAD"), rev(&sb, &col, "origin/main"));
        assert_eq!(unsent(&sb, &col), "mine.txt");
    }
}

#[test]
fn terminal_pulls_keep_the_rebase() {
    let sb = Sandbox::new();
    let col = shared(&sb);
    local_commit(&sb, &col, "one.txt");
    teammate(&sb, &[("t.txt", Some("t\n"))]);
    sb.git(&col, &["pull", "-q", "--no-rebase", "--no-edit"]);
    local_commit(&sb, &col, "two.txt");
    let seed = sb.path().join("seed");
    let purge = ["rebase", "-q", "--onto", "HEAD~3", "HEAD~2", "main"];
    sb.git(&seed, &purge);
    sb.git(&seed, &["push", "-q", "--force", "origin", "main"]);
    let (way, _) = refused(hand(&sb, &col));
    assert!(matches!(way, WayOut::Rebase { .. }), "{way:?}");
    run_named(&sb, &col, &way);
    send(&sb, &col).unwrap();
    assert!(col.join("one.txt").is_file() && col.join("two.txt").is_file());
    assert!(!sent(&sb).contains(SECRET));
}

/// A rebase after one base would give the other branch's removed commits new ids.
#[test]
fn two_replaced_branches_name_the_reset() {
    let sb = Sandbox::new();
    let col = shared(&sb);
    local_commit(&sb, &col, "mine.txt");
    merge_zed(&sb, &col);
    rewrite(&sb, "purged");
    purge_zed(&sb);
    assert_eq!(refused(hand(&sb, &col)).1.len(), 2);
    refused(send(&sb, &col));
    // A new branch from here is stopped as well, and gets the same way out.
    sb.git(&col, &["switch", "-q", "-c", "topic"]);
    let (way, bases) = refused(publish(&sb, &col));
    assert!(matches!(way, WayOut::Reset { .. }) && bases.len() == 2);
    run_named(&sb, &col, &way);
    publish(&sb, &col).unwrap();
    assert_eq!(unsent(&sb, &col), "mine.txt");
    let all = sent(&sb);
    assert!(!all.contains(SECRET) && !all.contains("zed-secret"));
}

pub fn team(sb: &Sandbox, col: &Path) -> Result<RebasePulled, SyncError> {
    let copies = sb.path().join("copies");
    rebase_pull(col, &copies, &CancelFlag::new(), &sb.options())
}

/// How many files the team changed or removed, and what clashed.
fn followed(got: Result<RebasePulled, SyncError>) -> (usize, Vec<(String, ConflictKind)>) {
    match got {
        Ok(RebasePulled::Rewritten {
            files, conflicts, ..
        }) => (
            files,
            conflicts.into_iter().map(|c| (c.path, c.kind)).collect(),
        ),
        other => panic!("expected Rewritten, got {other:?}"),
    }
}

/// `go` follows each kind of rewrite, with and without work of my own, and nothing dropped is sent.
fn nothing_comes_back(go: fn(&Sandbox, &Path) -> Result<RebasePulled, SyncError>) {
    for how in KINDS {
        for own in [false, true] {
            let sb = Sandbox::new();
            let col = shared(&sb);
            let before = rev(&sb, &col, "HEAD");
            if own {
                local_commit(&sb, &col, "mine.txt");
                local_commit(&sb, &col, "more.txt");
            }
            rewrite(&sb, how);
            let files = if how == "last" { 2 } else { 1 };
            assert_eq!(followed(go(&sb, &col)), (files, vec![]), "{how} {own}");
            assert!(clean(&sb, &col) && !col.join("s.yml").exists());
            assert_eq!(col.join("z.txt").exists(), how != "last");
            assert_eq!(col.join("mine.txt").exists(), own);
            assert_eq!(col.join("more.txt").exists(), own);
            assert_eq!(rev(&sb, &col, &kept(&sb, &col)[1]), before);
            send(&sb, &col).unwrap();
            assert!(!sent(&sb).contains(SECRET), "{how} {own}");
            // The next round is an ordinary one.
            assert_eq!(team(&sb, &col).unwrap(), RebasePulled::UpToDate);
            assert_eq!(kept(&sb, &col).len(), 2);
        }
    }
}

#[test]
fn dropped_last_commits_stay_gone() {
    nothing_comes_back(team);
}

#[test]
fn my_edit_of_a_purged_file_is_a_clash() {
    let sb = Sandbox::new();
    let col = shared(&sb);
    let mine = "token: sk-live-7f3a\nname: mine\n";
    edit(
        &sb,
        &col,
        &[("s.yml", Some(mine)), ("mine.txt", Some("m\n"))],
    );
    rewrite(&sb, "purged");
    let clash = ("s.yml".to_owned(), ConflictKind::DeletedRemotely);
    assert_eq!(followed(team(&sb, &col)), (1, vec![clash]));
    let copy = fs::read_to_string(sb.path().join("copies/s.yml")).unwrap();
    assert_eq!(copy, mine);
    assert!(col.join("mine.txt").is_file());
    send(&sb, &col).unwrap();
    assert!(!sent(&sb).contains(SECRET));
}

#[test]
fn work_inside_a_merge_commit_survives() {
    let sb = Sandbox::new();
    let col = shared(&sb);
    sb.git(&col, &["switch", "-q", "-c", "side"]);
    local_commit(&sb, &col, "side.txt");
    sb.git(&col, &["switch", "-q", "main"]);
    local_commit(&sb, &col, "mine.txt");
    sb.git(&col, &["merge", "-q", "--no-commit", "--no-ff", "side"]);
    local_commit(&sb, &col, "merge.txt");
    let head = rev(&sb, &col, "HEAD");
    rewrite(&sb, "purged");

    let nobody = sb.options().env("GIT_COMMITTER_NAME", "");
    let copies = sb.path().join("copies");
    let got = rebase_pull(&col, &copies, &CancelFlag::new(), &nobody);
    assert!(matches!(got, Err(SyncError::NoIdentity)), "{got:?}");
    assert_eq!(rev(&sb, &col, "HEAD"), head);

    assert_eq!(followed(team(&sb, &col)), (1, vec![]));
    for name in ["side.txt", "mine.txt", "merge.txt", "z.txt"] {
        assert!(col.join(name).is_file(), "{name}");
    }
    assert!(!col.join("s.yml").exists());
}

fn deleted_after_my_merge(go: fn(&Sandbox, &Path) -> Result<RebasePulled, SyncError>) {
    let sb = Sandbox::new();
    let col = shared(&sb);
    rewrite(&sb, "purged");
    teammate(&sb, &[("n.txt", Some("n\n"))]);
    sb.git(&col, &["fetch", "-q"]);
    sb.git(&col, &["merge", "-q", "-m", "both", "origin/main"]);
    local_commit(&sb, &col, "mine.txt");
    teammate(&sb, &[("n.txt", None)]);
    assert_eq!(followed(go(&sb, &col)), (1, vec![]));
    assert!(!col.join("n.txt").exists());
    assert!(col.join("mine.txt").is_file());
}

#[test]
fn a_file_deleted_after_my_merge_stays_gone() {
    deleted_after_my_merge(team);
}

/// Fetched with `--depth 1` twice, the two tips share nothing that is here, which says nothing
/// about the server.
#[test]
fn a_cut_in_a_shallow_clone_is_no_rewrite() {
    let sb = Sandbox::new();
    shared(&sb);
    let cut = shallow(&sb);
    teammate(&sb, &[("x.txt", Some("x\n"))]);
    hand(&sb, &cut).unwrap();
    teammate(&sb, &[("y.txt", Some("y\n"))]);
    teammate(&sb, &[("w.txt", Some("w\n"))]);
    sb.git(&cut, &["fetch", "-q", "--depth", "1"]);
    let got = hand(&sb, &cut);
    assert!(matches!(got, Err(SyncError::Diverged { .. })), "{got:?}");
}

/// After a server went back to an old state, an admin puts the kept one back.
#[test]
fn a_kept_tip_put_back_reaches_everyone() {
    let sb = Sandbox::new();
    let col = shared(&sb);
    let before = rev(&sb, &col, "HEAD");
    rewrite(&sb, "last");
    followed(team(&sb, &col));
    let back = format!("{}:refs/heads/main", kept(&sb, &col)[1]);
    sb.git(&col, &["push", "-q", "origin", &back]);
    let to = before.clone();
    assert_eq!(team(&sb, &col).unwrap(), RebasePulled::FastForwarded { to });
    assert_eq!(rev(&sb, &col, "HEAD"), before);
}

pub fn squash(sb: &Sandbox, col: &Path) -> Result<RebasePulled, SyncError> {
    let copies = sb.path().join("copies");
    let cancel = CancelFlag::new();
    squash_unpushed(col, "Save changes", &copies, &cancel, &sb.options())
}

#[test]
fn a_squash_brings_nothing_back() {
    nothing_comes_back(squash);
}

#[test]
fn a_squash_leaves_a_deleted_file_gone() {
    deleted_after_my_merge(squash);
}

#[test]
fn a_squash_sends_no_dropped_commit() {
    let sb = Sandbox::new();
    let col = shared(&sb);
    // Two commits that cancel out: nothing of mine is left to put on the new history.
    edit(&sb, &col, &[("mine.txt", Some("m\n"))]);
    edit(&sb, &col, &[("mine.txt", None)]);
    rewrite(&sb, "purged");
    assert_eq!(followed(squash(&sb, &col)), (1, vec![]));
    assert_eq!(rev(&sb, &col, "HEAD"), rev(&sb, &col, "origin/main"));
    send(&sb, &col).unwrap();
    assert!(!sent(&sb).contains(SECRET));
}

#[test]
fn a_second_worktree_follows_too() {
    let sb = Sandbox::new();
    let col = shared(&sb);
    sb.git(&col, &["config", "core.logAllRefUpdates", "false"]);
    fs::remove_dir_all(col.join(".git/logs")).unwrap();
    team(&sb, &col).unwrap();
    let add = ["worktree", "add", "-q", "--track", "-b", "side"];
    let args = [&add[..], &["../side", "origin/main"]].concat();
    sb.git(&col, &args);
    let side = sb.path().join("dest/side");
    local_commit(&sb, &side, "mine.txt");
    rewrite(&sb, "last");
    followed(squash(&sb, &col));
    followed(squash(&sb, &side));
    assert!(side.join("mine.txt").is_file() && !side.join("s.yml").exists());
    send(&sb, &side).unwrap();
    assert!(!sent(&sb).contains(SECRET));
}

#[test]
fn a_pull_with_two_replaced_branches_moves_nothing() {
    for go in [team, squash] {
        let sb = Sandbox::new();
        let col = shared(&sb);
        local_commit(&sb, &col, "mine.txt");
        merge_zed(&sb, &col);
        rewrite(&sb, "purged");
        purge_zed(&sb);
        let head = rev(&sb, &col, "HEAD");
        assert_eq!(refused(go(&sb, &col)).1.len(), 2);
        assert_eq!(refused(send(&sb, &col)).1.len(), 2);
        assert!(rev(&sb, &col, "HEAD") == head && clean(&sb, &col));
    }
}

#[cfg(unix)]
#[test]
fn nothing_moves_when_the_old_commits_cannot_be_kept() {
    let hook =
        "#!/bin/sh\n[ \"$1\" = prepared ] && grep -q refs/apinata/rewritten/ && exit 1\nexit 0\n";
    for go in [team, squash] {
        for twice in [false, true] {
            let sb = Sandbox::new();
            let col = if twice {
                disagree(&sb)
            } else {
                let col = shared(&sb);
                local_commit(&sb, &col, "mine.txt");
                rewrite(&sb, "last");
                col
            };
            let head = rev(&sb, &col, "HEAD");
            sb.fake_tool("dest/col/.git/hooks", "reference-transaction", hook);
            let got = go(&sb, &col);
            assert!(matches!(got, Err(SyncError::Failed { .. })), "{got:?}");
            assert_eq!(rev(&sb, &col, "HEAD"), head);
            assert!(col.join("mine.txt").is_file() && clean(&sb, &col));
        }
    }
}

/// On `topic`, which was published before `main` had the secret, with my unsent commits. `main` is
/// merged in, or `topic` was moved `forward` onto it. Then `main` was replaced.
pub fn took_in_main(sb: &Sandbox, how: &str, forward: bool) -> PathBuf {
    let col = shared(sb);
    sb.git(&col, &["switch", "-q", "-c", "topic", "HEAD~2"]);
    if forward {
        publish(sb, &col).unwrap();
        sb.git(&col, &["merge", "-q", "--ff-only", "main"]);
    } else {
        local_commit(sb, &col, "topic.txt");
        publish(sb, &col).unwrap();
        local_commit(sb, &col, "before.txt");
        let args = ["merge", "-q", "--no-ff", "-m", "take main", "main"];
        sb.git(&col, &args);
    }
    local_commit(sb, &col, "mine.txt");
    rewrite(sb, how);
    sb.git(&col, &["fetch", "-q"]);
    col
}

/// A teammate adds a commit to `topic` on the server.
pub fn push_to_topic(sb: &Sandbox) {
    let seed = sb.path().join("seed");
    sb.git(&seed, &["fetch", "-q"]);
    sb.git(&seed, &["switch", "-q", "topic"]);
    local_commit(sb, &seed, "theirs.txt");
    sb.git(&seed, &["push", "-q", "origin", "topic"]);
}

/// The text and the way out of a refusal that is only about another branch, `name`.
fn refused_for<T: std::fmt::Debug>(name: &str, got: Result<T, SyncError>) -> (String, WayOut) {
    let error = got.unwrap_err();
    let text = error.to_string();
    match error {
        SyncError::Rewritten {
            branch,
            way,
            other: true,
            ..
        } if branch == name => (text, *way),
        other => panic!("expected Rewritten, got {other:?}"),
    }
}

#[test]
fn a_merged_branch_that_was_purged_is_not_sent() {
    for how in KINDS {
        let sb = Sandbox::new();
        let col = took_in_main(&sb, how, false);
        let head = rev(&sb, &col, "HEAD");
        let (text, way) = refused_for("main", send(&sb, &col));
        assert_eq!(rev(&sb, &col, "HEAD"), head);
        let start = "The history of main was replaced, and topic still holds commits that were \
                     removed from it. Nothing was sent.";
        assert!(text.starts_with(start), "{text}");
        assert!(matches!(way, WayOut::Reset { .. }), "{how}: {way:?}");
        run_named(&sb, &col, &way);
        assert_eq!(rev(&sb, &col, "HEAD"), rev(&sb, &col, "origin/topic"));
        let files = unsent(&sb, &col);
        let mut files: Vec<&str> = files.split_whitespace().collect();
        files.sort();
        assert_eq!(files, ["before.txt", "mine.txt"], "{how}");
        local_commit(&sb, &col, "mine.txt");
        send(&sb, &col).unwrap();
        assert!(!sent(&sb).contains(SECRET), "{how}");
    }
}

/// A replay would put the old commits of `main` on the teammate's under new ids.
#[test]
fn a_teammates_push_does_not_launder_a_merged_branch() {
    for go in [team, squash] {
        let sb = Sandbox::new();
        let col = took_in_main(&sb, "purged", false);
        push_to_topic(&sb);
        let head = rev(&sb, &col, "HEAD");
        for _ in 0..2 {
            refused_for("main", go(&sb, &col));
            assert!(rev(&sb, &col, "HEAD") == head && clean(&sb, &col));
        }
        let (_, way) = refused_for("main", send(&sb, &col));
        run_named(&sb, &col, &way);
        assert_eq!(go(&sb, &col).unwrap(), RebasePulled::UpToDate);
        assert!(col.join("theirs.txt").is_file());
        assert!(!sent(&sb).contains(SECRET));
    }
}

/// The new `main` holds all that `topic` had published, so my commits can go on it.
#[test]
fn a_branch_moved_onto_the_old_main_goes_on_the_new_one() {
    let sb = Sandbox::new();
    let col = took_in_main(&sb, "purged", true);
    let (_, way) = refused_for("main", send(&sb, &col));
    assert!(matches!(way, WayOut::Rebase { .. }), "{way:?}");
    run_named(&sb, &col, &way);
    send(&sb, &col).unwrap();
    assert!(col.join("mine.txt").is_file() && !col.join("s.yml").exists());
    assert!(!sent(&sb).contains(SECRET));
}

#[test]
fn two_merged_branches_go_back_to_my_published_state() {
    let sb = Sandbox::new();
    let col = shared(&sb);
    sb.git(&col, &["switch", "-q", "-c", "topic", "HEAD~2"]);
    local_commit(&sb, &col, "topic.txt");
    publish(&sb, &col).unwrap();
    sb.git(&col, &["merge", "-q", "--no-ff", "-m", "main", "main"]);
    merge_zed(&sb, &col);
    rewrite(&sb, "purged");
    purge_zed(&sb);
    sb.git(&col, &["fetch", "-q"]);
    let (_, way) = refused_for("main", send(&sb, &col));
    assert!(matches!(way, WayOut::Reset { .. }), "{way:?}");
    run_named(&sb, &col, &way);
    assert_eq!(rev(&sb, &col, "HEAD"), rev(&sb, &col, "origin/topic"));
}

#[test]
fn a_branch_deleted_on_the_server_stops_no_push() {
    let sb = Sandbox::new();
    let col = stacked(&sb, true);
    sb.git(&col, &["push", "-q", "origin", ":a"]);
    sb.git(&col, &["fetch", "-q", "--prune"]);
    local_commit(&sb, &col, "more.yml");
    send(&sb, &col).unwrap();
}

/// Merged and then deleted on the server, amended without me, or moved on: nothing I hold was removed.
#[test]
fn what_others_do_with_their_branches_stops_nothing() {
    for go in [team, squash, |sb: &Sandbox, col: &Path| {
        hand(sb, col).map(|_| RebasePulled::UpToDate)
    }] {
        let sb = Sandbox::new();
        let col = shared(&sb);
        merge_zed(&sb, &col);
        let seed = sb.path().join("seed");
        sb.git(&seed, &["switch", "-q", "main"]);
        sb.git(&seed, &["merge", "-q", "--no-ff", "-m", "zed", "zed"]);
        sb.git(&seed, &["push", "-q", "origin", "main"]);
        sb.git(&seed, &["switch", "-q", "-c", "amended"]);
        local_commit(&sb, &seed, "a.txt");
        sb.git(&seed, &["push", "-q", "origin", "amended"]);
        sb.git(&col, &["reset", "-q", "--hard", "HEAD~1"]);
        go(&sb, &col).unwrap();
        local_commit(&sb, &col, "mine.txt");
        sb.git(&seed, &["commit", "-q", "--amend", "-m", "again"]);
        sb.git(
            &seed,
            &["push", "-q", "--force", "origin", "amended", ":zed"],
        );
        go(&sb, &col).unwrap();
        send(&sb, &col).unwrap();
        assert!(kept(&sb, &col).is_empty());
        assert!(sent(&sb).contains("mine.txt"));
    }
}

/// On `work`, which goes to my fork, with the first remote's `main` merged in.
fn on_a_fork(sb: &Sandbox) -> PathBuf {
    let col = shared(sb);
    let args = ["clone", "-q", "--bare", "origin.git", "fork.git"];
    sb.git(sb.path(), &args);
    let fork = sb.path().join("fork.git");
    sb.git(&fork, &["update-ref", "refs/heads/main", "main~2"]);
    sb.git(&col, &["remote", "add", "fork", fork.to_str().unwrap()]);
    sb.git(&col, &["fetch", "-q", "fork"]);
    let args = ["switch", "-q", "-c", "work", "--track", "fork/main"];
    sb.git(&col, &args);
    local_commit(sb, &col, "mine.txt");
    sb.git(&col, &["merge", "-q", "--no-ff", "-m", "take main", "main"]);
    col
}

fn only_mine_is_on_the_fork(sb: &Sandbox) {
    let fork = sb.path().join("fork.git");
    let all = sb.git(&fork, &["log", "-p", "--format=", "--branches"]);
    assert!(all.contains("mine.txt") && !all.contains(SECRET));
}

#[test]
fn an_upstream_purge_stops_a_push_to_the_fork() {
    let sb = Sandbox::new();
    send(&sb, &on_a_fork(&sb)).unwrap();

    let sb = Sandbox::new();
    let col = on_a_fork(&sb);
    rewrite(&sb, "purged");
    sb.git(&col, &["fetch", "-q", "origin"]);
    let head = rev(&sb, &col, "HEAD");
    refused_for("origin/main", team(&sb, &col));
    let (text, way) = refused_for("origin/main", send(&sb, &col));
    assert!(text.starts_with("The history of origin/main was replaced, and work still"));
    assert_eq!(rev(&sb, &col, "HEAD"), head);
    run_named(&sb, &col, &way);
    send(&sb, &col).unwrap();
    only_mine_is_on_the_fork(&sb);
}

/// Only a pull on another branch looked before git forgot what the first remote had.
#[test]
fn an_upstream_purge_is_remembered_for_the_fork() {
    let sb = Sandbox::new();
    let col = on_a_fork(&sb);
    rewrite(&sb, "purged");
    sb.git(&col, &["fetch", "-q", "origin"]);
    let args = ["switch", "-q", "-c", "clean", "--track", "fork/main"];
    sb.git(&col, &args);
    hand(&sb, &col).unwrap();
    assert!(kept(&sb, &col).is_empty());
    sb.git(&col, &["reflog", "expire", "--expire=all", "--all"]);
    sb.git(&col, &["switch", "-q", "work"]);
    refused_for("origin/main", team(&sb, &col));
    let (_, way) = refused_for("origin/main", send(&sb, &col));
    assert!(matches!(way, WayOut::Rebase { .. }), "{way:?}");
    run_named(&sb, &col, &way);
    send(&sb, &col).unwrap();
    only_mine_is_on_the_fork(&sb);
}

/// `zed` could still be purged on the first remote, and a rebase would have hidden its commits.
#[test]
fn a_live_branch_of_another_remote_names_the_reset() {
    let sb = Sandbox::new();
    let col = on_a_fork(&sb);
    merge_zed(&sb, &col);
    rewrite(&sb, "purged");
    sb.git(&col, &["fetch", "-q", "origin"]);
    let (_, way) = refused_for("origin/main", send(&sb, &col));
    assert!(matches!(way, WayOut::Reset { .. }), "{way:?}");
    run_named(&sb, &col, &way);
    assert_eq!(rev(&sb, &col, "HEAD"), rev(&sb, &col, "fork/main"));
    let files = unsent(&sb, &col);
    assert_eq!(files, "mine.txt");
}

/// The fork is behind, has a branch of its own, and is set to the first remote's state by force.
#[test]
fn remotes_that_differ_stop_nothing() {
    for go in [team, squash] {
        let sb = Sandbox::new();
        let col = on_a_fork(&sb);
        sb.git(&col, &["push", "-q", "fork", "main:theirs"]);
        sb.git(&col, &["config", "remote.old.proxy", ""]);
        go(&sb, &col).unwrap();
        send(&sb, &col).unwrap();
        sb.git(&col, &["switch", "-q", "main"]);
        teammate(&sb, &[("t.txt", Some("t\n"))]);
        go(&sb, &col).unwrap();
        sb.git(&col, &["push", "-q", "--force", "fork", "main"]);
        local_commit(&sb, &col, "own.txt");
        go(&sb, &col).unwrap();
        hand(&sb, &col).unwrap();
        send(&sb, &col).unwrap();
        sb.git(&col, &["switch", "-q", "-c", "topic"]);
        publish(&sb, &col).unwrap();
        push(&col, Some("fork"), &CancelFlag::new(), &sb.options()).unwrap();
        assert!(kept(&sb, &col).is_empty());
    }
}

/// `backup` had a commit that I never sent to my own upstream, and was then set to the new history.
#[test]
fn work_that_only_a_backup_dropped_is_not_left_out_silently() {
    for other_remote in [false, true] {
        for go in [team, squash] {
            let sb = Sandbox::new();
            let col = shared(&sb);
            local_commit(&sb, &col, "one.txt");
            let (remote, branch) = if other_remote {
                let args = ["clone", "-q", "--bare", "origin.git", "backup.git"];
                sb.git(sb.path(), &args);
                let url = sb.path().join("backup.git");
                let args = ["remote", "add", "backup", url.to_str().unwrap()];
                sb.git(&col, &args);
                ("backup", "main")
            } else {
                ("origin", "backup")
            };
            let to = |from: &str| format!("{from}:refs/heads/{branch}");
            sb.git(&col, &["push", "-q", remote, &to("main")]);
            local_commit(&sb, &col, "two.txt");
            let head = rev(&sb, &col, "HEAD");
            rewrite(&sb, "purged");
            sb.git(&col, &["fetch", "-q", "origin"]);
            sb.git(&col, &["push", "-q", "--force", remote, &to("origin/main")]);
            assert_eq!(refused(go(&sb, &col)).1.len(), 2, "{remote}");
            assert_eq!(rev(&sb, &col, "HEAD"), head);
            for got in [send(&sb, &col).map(|_| ()), hand(&sb, &col).map(|_| ())] {
                let (way, _) = refused(got);
                assert!(matches!(way, WayOut::Reset { .. }), "{way:?}");
            }
            let mine = kept(&sb, &col);
            assert!(mine[0].ends_with("/mine") && rev(&sb, &col, &mine[0]) == head);
        }
    }
}

/// Another remote that starts as a copy of the first one, with its main branch known.
fn copied_to(sb: &Sandbox, col: &Path, name: &str) -> String {
    let bare = format!("{name}.git");
    sb.git(sb.path(), &["clone", "-q", "--bare", "origin.git", &bare]);
    let url = sb.path().join(&bare).to_str().unwrap().to_owned();
    sb.git(col, &["remote", "add", name, &url]);
    sb.git(col, &["fetch", "-q", name]);
    // Only a newer git sets it with a fetch.
    sb.git(col, &["remote", "set-head", name, "--auto"]);
    url
}

fn to_the_fork(sb: &Sandbox, col: &Path) -> Result<Pushed, SyncError> {
    push(col, Some("fork"), &CancelFlag::new(), &sb.options())
}

/// Bob's `dev` was merged into the first remote's `main`, and then he pushed it anew. I am on `work`,
/// which goes to my fork, with that `main` in it and a commit of mine.
pub fn reused(sb: &Sandbox, how: &str, forward: bool, published: bool) -> PathBuf {
    let col = shared(sb);
    copied_to(sb, &col, "fork");
    let bob = copied_to(sb, &col, "bob");
    let args = ["switch", "-q", "-c", "work", "--no-track", "origin/main"];
    sb.git(&col, &args);
    if published {
        to_the_fork(sb, &col).unwrap();
    }
    let seed = sb.path().join("seed");
    let git = |args: &[&str]| sb.git(&seed, args);
    git(&["switch", "-q", "-c", "dev", "main"]);
    local_commit(sb, &seed, "one.txt");
    local_commit(sb, &seed, "two.txt");
    git(&["push", "-q", &bob, "dev"]);
    sb.git(&col, &["fetch", "-q", "bob"]);
    git(&["switch", "-q", "main"]);
    match forward {
        true => git(&["merge", "-q", "--ff-only", "dev"]),
        false => git(&["merge", "-q", "--no-ff", "-m", "dev", "dev"]),
    };
    git(&["push", "-q", "origin", "main"]);
    git(&["switch", "-q", "dev"]);
    match how {
        "old base" => {
            git(&["reset", "-q", "--hard", "HEAD~2"]);
            local_commit(sb, &seed, "other.txt");
        }
        "set back" => {
            git(&["reset", "-q", "--hard", "HEAD~1"]);
        }
        "amended" => {
            git(&["commit", "-q", "--amend", "-m", "again"]);
        }
        other => panic!("no such way: {other}"),
    }
    git(&["push", "-q", "--force", &bob, "dev"]);
    for name in ["origin", "bob"] {
        sb.git(&col, &["fetch", "-q", name]);
    }
    sb.git(&col, &["merge", "-q", "--ff-only", "origin/main"]);
    local_commit(sb, &col, "mine.txt");
    col
}

#[test]
fn a_branch_reused_after_its_merge_stops_nothing() {
    for how in ["old base", "set back", "amended"] {
        for forward in [false, true] {
            for published in [false, true] {
                let sb = Sandbox::new();
                let col = reused(&sb, how, forward, published);
                let head = rev(&sb, &col, "HEAD");
                let sent = if published {
                    assert_eq!(team(&sb, &col).unwrap(), RebasePulled::UpToDate);
                    send(&sb, &col)
                } else {
                    to_the_fork(&sb, &col)
                };
                assert_eq!(sent.unwrap().to, head, "{how} {forward} {published}");
                assert!(kept(&sb, &col).is_empty());
            }
        }
    }
}

#[test]
fn my_own_reused_branch_does_not_stop_the_fork_sync() {
    let sb = Sandbox::new();
    let col = shared(&sb);
    let fork = copied_to(&sb, &col, "fork");
    sb.git(&col, &["switch", "-q", "-c", "feat"]);
    local_commit(&sb, &col, "feat.txt");
    to_the_fork(&sb, &col).unwrap();
    let seed = sb.path().join("seed");
    sb.git(&seed, &["fetch", "-q", &fork, "feat"]);
    let args = ["merge", "-q", "--no-ff", "-m", "feat", "FETCH_HEAD"];
    sb.git(&seed, &args);
    sb.git(&seed, &["push", "-q", "origin", "main"]);
    let args = ["switch", "-q", "-C", "feat", "--no-track", "main"];
    sb.git(&col, &args);
    local_commit(&sb, &col, "next.txt");
    sb.git(&col, &["push", "-q", "--force", "fork", "feat"]);
    sb.git(&col, &["switch", "-q", "main"]);
    hand(&sb, &col).unwrap();
    to_the_fork(&sb, &col).unwrap();
    local_commit(&sb, &col, "mine.txt");
    send(&sb, &col).unwrap();
}

/// Bob has not taken the new history over, or keeps the old one on purpose.
#[test]
fn a_purged_main_is_found_although_a_fork_holds_it() {
    let sb = Sandbox::new();
    let col = on_a_fork(&sb);
    sb.git(&col, &["remote", "set-head", "fork", "--auto"]);
    copied_to(&sb, &col, "bob");
    rewrite(&sb, "purged");
    sb.git(&col, &["fetch", "-q", "origin"]);
    refused_for("origin/main", team(&sb, &col));
    let (_, way) = refused_for("origin/main", send(&sb, &col));
    run_named(&sb, &col, &way);
    send(&sb, &col).unwrap();
    let all = sb.git(
        &sb.path().join("fork.git"),
        &["log", "-p", "--format=", "--branches"],
    );
    assert!(!all.contains(SECRET));
}

/// Bob's `main` holds all of the old `dev`, which had the old `main` below it.
#[test]
fn a_purge_of_both_is_found_behind_a_reused_branch() {
    let sb = Sandbox::new();
    let col = on_a_fork(&sb);
    sb.git(&col, &["remote", "set-head", "fork", "--auto"]);
    let seed = sb.path().join("seed");
    sb.git(&seed, &["switch", "-q", "-c", "dev", "main"]);
    local_commit(&sb, &seed, "dev.txt");
    sb.git(&seed, &["push", "-q", "origin", "dev"]);
    let bob = copied_to(&sb, &col, "bob");
    sb.git(&seed, &["push", "-q", &bob, "dev:main"]);
    for name in ["origin", "bob"] {
        sb.git(&col, &["fetch", "-q", name]);
    }
    let args = ["merge", "-q", "--no-ff", "-m", "dev", "origin/dev"];
    sb.git(&col, &args);
    rewrite(&sb, "purged");
    let args = ["push", "-q", "--force", "origin", "main:dev"];
    sb.git(&seed, &args);
    sb.git(&col, &["fetch", "-q", "origin"]);
    let got = send(&sb, &col);
    let Err(SyncError::Rewritten { branch, way, .. }) = got else {
        panic!("expected Rewritten, got {got:?}");
    };
    assert!(["origin/main", "origin/dev"].contains(&branch.as_str()));
    run_named(&sb, &col, &way);
    send(&sb, &col).unwrap();
    let fork = sb.path().join("fork.git");
    let all = sb.git(&fork, &["log", "-p", "--format=", "--branches"]);
    assert!(!all.contains(SECRET));
}

#[test]
fn an_unmerged_branch_that_was_purged_still_stops() {
    let sb = Sandbox::new();
    let col = shared(&sb);
    copied_to(&sb, &col, "fork");
    let bob = copied_to(&sb, &col, "bob");
    let seed = sb.path().join("seed");
    sb.git(&seed, &["switch", "-q", "-c", "dev", "main"]);
    edit(&sb, &seed, &[("k.yml", Some("key: bobs-secret\n"))]);
    sb.git(&seed, &["push", "-q", &bob, "dev"]);
    sb.git(&col, &["fetch", "-q", "bob"]);
    let args = ["switch", "-q", "-c", "work", "--no-track", "bob/dev"];
    sb.git(&col, &args);
    local_commit(&sb, &col, "mine.txt");
    sb.git(&seed, &["push", "-q", "--force", &bob, "main:dev"]);
    sb.git(&col, &["fetch", "-q", "bob"]);
    let (_, way) = refused_for("bob/dev", to_the_fork(&sb, &col));
    run_named(&sb, &col, &way);
    to_the_fork(&sb, &col).unwrap();
    let fork = sb.path().join("fork.git");
    let all = sb.git(&fork, &["log", "-p", "--format=", "--branches"]);
    assert!(all.contains("mine.txt") && !all.contains("bobs-secret"));
}

/// Git has forgotten what `dev` was by the time `main` loses it too.
#[test]
fn an_excused_drop_is_remembered() {
    let sb = Sandbox::new();
    let col = reused(&sb, "old base", false, true);
    hand(&sb, &col).unwrap();
    let seed = sb.path().join("seed");
    let args = ["push", "-q", "--force", "origin", "main~1:main"];
    sb.git(&seed, &args);
    sb.git(&col, &["fetch", "-q", "origin"]);
    sb.git(&col, &["reflog", "expire", "--expire=all", "--all"]);
    refused_for("bob/dev", send(&sb, &col));
}

#[test]
fn without_a_known_main_branch_nothing_is_excused() {
    for name in ["origin", "bob"] {
        let sb = Sandbox::new();
        let col = reused(&sb, "old base", false, true);
        sb.git(&col, &["remote", "set-head", name, "--delete"]);
        refused_for("bob/dev", send(&sb, &col));
    }
}

/// A teammate's commit on my branch in the fork, with `name` in it.
fn pushed_to_work(sb: &Sandbox, name: &str) {
    let seed = sb.path().join("seed");
    let fork = sb.path().join("fork.git");
    let fork = fork.to_str().unwrap();
    sb.git(&seed, &["fetch", "-q", fork, "work"]);
    sb.git(&seed, &["switch", "-q", "--detach", "FETCH_HEAD"]);
    local_commit(sb, &seed, name);
    sb.git(&seed, &["push", "-q", fork, "HEAD:work"]);
}

const BOBS_IS_ELSEWHERE: &str = "The history of bob/dev was replaced, and work has unsent commits \
    that were removed from it. The main branch of another remote still has them. A rebase";

fn by_team_pull(sb: &Sandbox, col: &Path) -> String {
    team(sb, col).unwrap_err().to_string()
}

/// The merge that a pull names instead of copying the commits, once it is run.
fn merged_as_named(sb: &Sandbox, col: &Path, start: &str, go: fn(&Sandbox, &Path) -> String) {
    let head = rev(sb, col, "HEAD");
    let text = go(sb, col);
    assert!(text.starts_with(start), "{text}");
    assert!(rev(sb, col, "HEAD") == head && clean(sb, col));
    let (_, command) = text.split_once("folder: git ").unwrap();
    let args: Vec<&str> = command.lines().next().unwrap().split(' ').collect();
    assert_eq!(args[0], "merge");
    sb.git(col, &args);
}

#[test]
fn a_team_pull_does_not_copy_an_excused_drop() {
    let sb = Sandbox::new();
    let col = reused(&sb, "old base", false, true);
    sb.git(&col, &["config", "merge.ff", "only"]);
    pushed_to_work(&sb, "theirs.txt");
    merged_as_named(&sb, &col, BOBS_IS_ELSEWHERE, by_team_pull);
    assert_eq!(team(&sb, &col).unwrap(), RebasePulled::UpToDate);
    send(&sb, &col).unwrap();
    for name in ["theirs.txt", "mine.txt", "one.txt"] {
        sb.git(&col, &["show", &format!("fork/work:{name}")]);
    }
}

#[test]
fn an_excused_drop_is_found_after_the_named_merge() {
    let sb = Sandbox::new();
    let col = reused(&sb, "old base", false, true);
    pushed_to_work(&sb, "theirs.txt");
    merged_as_named(&sb, &col, BOBS_IS_ELSEWHERE, by_team_pull);
    let args = ["push", "-q", "--force", "origin", "main~1:main"];
    sb.git(&sb.path().join("seed"), &args);
    sb.git(&col, &["fetch", "-q", "origin"]);
    let got = send(&sb, &col);
    assert!(
        matches!(&got, Err(SyncError::Rewritten { other: true, .. })),
        "{got:?}"
    );
}

#[test]
fn a_squash_does_not_fold_an_excused_drop() {
    let sb = Sandbox::new();
    let col = reused(&sb, "old base", false, true);
    let head = rev(&sb, &col, "HEAD");
    let (_, way) = refused_for("bob/dev", squash(&sb, &col));
    assert_eq!(rev(&sb, &col, "HEAD"), head);
    assert!(matches!(way, WayOut::Reset { .. }), "{way}");
    run_named(&sb, &col, &way);
    sb.git(&col, &["merge", "-q", "--ff-only", "origin/main"]);
    send(&sb, &col).unwrap();
    assert!(
        kept(&sb, &col)
            .iter()
            .any(|name| rev(&sb, &col, name) == head)
    );
}

#[test]
fn the_named_merge_replaces_no_file_of_mine() {
    let sb = Sandbox::new();
    let col = reused(&sb, "old base", false, true);
    pushed_to_work(&sb, "own.txt");
    write(&col, ".git/info/exclude", "own.txt\n");
    write(&col, "own.txt", "mine\n");
    let got = team(&sb, &col);
    let Err(SyncError::InTheWay { paths }) = got else {
        panic!("{got:?}");
    };
    assert_eq!(paths, ["own.txt"]);
}

/// A fetch doesn't move the remote's HEAD here, so the former main branch still counts as that one.
#[test]
fn an_outdated_main_branch_is_a_known_limit() {
    let sb = Sandbox::new();
    let col = shared(&sb);
    copied_to(&sb, &col, "fork");
    let seed = sb.path().join("seed");
    sb.git(&seed, &["switch", "-q", "-c", "trunk", "main"]);
    local_commit(&sb, &seed, "purged.txt");
    sb.git(&seed, &["push", "-q", "origin", "trunk"]);
    let bob = copied_to(&sb, &col, "bob");
    sb.git(&seed, &["push", "-q", &bob, "trunk:main"]);
    let origin = sb.path().join("origin.git");
    let args = ["symbolic-ref", "HEAD", "refs/heads/trunk"];
    sb.git(&origin, &args);
    for name in ["origin", "bob"] {
        sb.git(&col, &["fetch", "-q", name]);
    }
    let args = ["switch", "-q", "-c", "work", "--no-track", "origin/trunk"];
    sb.git(&col, &args);
    sb.git(&seed, &["push", "-q", "--force", "origin", "main:trunk"]);
    sb.git(&col, &["fetch", "-q", "origin"]);
    let checked = |main: &str| {
        sb.git(&col, &["remote", "set-head", "origin", main]);
        to_the_fork(&sb, &col)
    };
    refused_for("origin/trunk", checked("trunk"));
    checked("main").unwrap();
}

/// The way out of a refusal because my own upstream, `dev`, dropped commits.
fn dev_refused<T: std::fmt::Debug>(got: Result<T, SyncError>) -> WayOut {
    match got {
        Err(SyncError::Rewritten {
            branch,
            way,
            other: false,
            ..
        }) if branch == "dev" => *way,
        other => panic!("expected Rewritten, got {other:?}"),
    }
}

/// Merge what `main` is on the server into my branch.
fn take_main(sb: &Sandbox, col: &Path) {
    sb.git(col, &["fetch", "-q"]);
    sb.git(col, &["merge", "-q", "-m", "take main", "origin/main"]);
}

/// On `dev`, whose `one.txt` and `two.txt` were merged into `main` on the server. Then I started it
/// anew, pushed that by force and took `main` in, which is not sent yet. The pushes are git's own, so
/// nothing of ours has looked.
pub fn my_reused(sb: &Sandbox, how: &str, forward: bool) -> PathBuf {
    let col = cloned(sb);
    sb.git(&col, &["switch", "-q", "-c", "dev"]);
    local_commit(sb, &col, "one.txt");
    local_commit(sb, &col, "two.txt");
    sb.git(&col, &["push", "-q", "-u", "origin", "dev"]);
    merge_dev(sb, forward);
    start_anew(sb, &col, how);
    take_main(sb, &col);
    col
}

/// The team merges `dev` as it is on the server into `main`.
fn merge_dev(sb: &Sandbox, forward: bool) {
    let seed = sb.path().join("seed");
    let git = |args: &[&str]| sb.git(&seed, args);
    git(&["fetch", "-q"]);
    git(&["switch", "-q", "main"]);
    match forward {
        true => git(&["merge", "-q", "--ff-only", "origin/dev"]),
        false => git(&["merge", "-q", "--no-ff", "-m", "dev", "origin/dev"]),
    };
    git(&["push", "-q", "origin", "main"]);
}

fn start_anew(sb: &Sandbox, col: &Path, how: &str) {
    match how {
        "old base" => {
            sb.git(col, &["reset", "-q", "--hard", "HEAD~2"]);
            local_commit(sb, col, "new.txt");
        }
        "set back" => {
            sb.git(col, &["reset", "-q", "--hard", "HEAD~1"]);
        }
        "amended" => {
            sb.git(col, &["commit", "-q", "--amend", "-m", "again"]);
        }
        other => panic!("no such way: {other}"),
    }
    sb.git(col, &["push", "-q", "--force", "origin", "dev"]);
}

/// Take the merge of `dev` out of `main` on the server.
fn purge_main(sb: &Sandbox) {
    let args = ["push", "-q", "--force", "origin", "main~1:main"];
    sb.git(&sb.path().join("seed"), &args);
}

#[test]
fn my_reused_branch_takes_main_in() {
    for how in ["old base", "set back", "amended"] {
        for forward in [false, true] {
            let sb = Sandbox::new();
            let col = my_reused(&sb, how, forward);
            let head = rev(&sb, &col, "HEAD");
            assert_eq!(hand(&sb, &col).unwrap().to, head, "{how} {forward}");
            assert_eq!(team(&sb, &col).unwrap(), RebasePulled::UpToDate);
            assert_eq!(send(&sb, &col).unwrap().to, head, "{how} {forward}");
            local_commit(&sb, &col, "more.txt");
            send(&sb, &col).unwrap();
            assert!(kept(&sb, &col).is_empty());
        }
    }
}

#[test]
fn the_named_reset_and_a_new_merge_can_be_sent() {
    let sb = Sandbox::new();
    let col = my_reused(&sb, "old base", false);
    sb.git(&col, &["remote", "set-head", "origin", "--delete"]);
    let way = dev_refused(send(&sb, &col));
    assert!(matches!(way, WayOut::Reset { .. }), "{way}");
    run_named(&sb, &col, &way);
    sb.git(&col, &["remote", "set-head", "origin", "--auto"]);
    take_main(&sb, &col);
    hand(&sb, &col).unwrap();
    send(&sb, &col).unwrap();
    assert!(col.join("two.txt").is_file() && col.join("new.txt").is_file());
}

#[test]
fn a_purge_of_both_branches_stops_my_reused_branch() {
    let sb = Sandbox::new();
    let col = my_reused(&sb, "old base", false);
    purge_main(&sb);
    sb.git(&col, &["fetch", "-q"]);
    dev_refused(send(&sb, &col));
    dev_refused(hand(&sb, &col));
    assert!(!sent(&sb).contains("two.txt"));
}

#[test]
fn without_a_known_main_my_own_drop_counts() {
    let sb = Sandbox::new();
    let col = my_reused(&sb, "old base", false);
    sb.git(&col, &["remote", "set-head", "origin", "--delete"]);
    dev_refused(send(&sb, &col));
    sb.git(&col, &["remote", "set-head", "origin", "--auto"]);
    send(&sb, &col).unwrap();
}

/// `two.txt` was on `dev` too, but only `one.txt` reached `main`: either on top of it, or in a second
/// start of `dev` beside it.
#[test]
fn part_of_a_drop_in_main_excuses_nothing() {
    for beside in [false, true] {
        let sb = Sandbox::new();
        let col = cloned(&sb);
        sb.git(&col, &["switch", "-q", "-c", "dev"]);
        local_commit(&sb, &col, "one.txt");
        sb.git(&col, &["push", "-q", "-u", "origin", "dev"]);
        merge_dev(&sb, false);
        if beside {
            sb.git(&col, &["reset", "-q", "--hard", "HEAD~1"]);
        }
        local_commit(&sb, &col, "two.txt");
        sb.git(&col, &["push", "-q", "--force", "origin", "dev"]);
        sb.git(&col, &["branch", "old"]);
        sb.git(&col, &["fetch", "-q"]);
        sb.git(&col, &["reset", "-q", "--hard", "origin/main~1"]);
        local_commit(&sb, &col, "new.txt");
        sb.git(&col, &["push", "-q", "--force", "origin", "dev"]);
        sb.git(&col, &["merge", "-q", "-m", "old", "old"]);
        take_main(&sb, &col);
        dev_refused(send(&sb, &col));
        dev_refused(hand(&sb, &col));
        assert!(!sent(&sb).contains("two.txt"), "{beside}");
    }
}

/// A clone that knew nothing of the purge pushed the old `main` again. A `release` branch that kept the
/// commits all the time says nothing about `main`.
#[test]
fn a_main_that_dropped_it_once_excuses_nothing() {
    for release in [false, true] {
        let sb = Sandbox::new();
        let col = my_reused(&sb, "old base", false);
        let old = rev(&sb, &col, "origin/main");
        if release {
            let args = ["push", "-q", "origin", "main:refs/heads/release"];
            sb.git(&sb.path().join("seed"), &args);
        }
        purge_main(&sb);
        sb.git(&col, &["fetch", "-q"]);
        dev_refused(send(&sb, &col));
        let args = ["push", "-q", "origin", &format!("{old}:refs/heads/main")];
        sb.git(&col, &args);
        sb.git(&col, &["fetch", "-q"]);
        assert_eq!(rev(&sb, &col, "origin/main"), old);
        dev_refused(send(&sb, &col));
        dev_refused(hand(&sb, &col));
    }
}

/// The server's main branch is gone, and nothing took its place.
#[test]
fn a_server_without_a_main_branch_gets_nothing() {
    let sb = Sandbox::new();
    let col = my_reused(&sb, "old base", false);
    let bare = sb.path().join("origin.git");
    sb.git(&bare, &["update-ref", "-d", "refs/heads/main"]);
    let text = send(&sb, &col).unwrap_err().to_string();
    let start =
        "The server doesn't say which branch is the main branch of origin. Nothing was sent.";
    assert!(text.starts_with(start), "{text}");
    let command = text.lines().find_map(|line| line.strip_prefix("git "));
    let args: Vec<&str> = command.unwrap().split(' ').collect();
    sb.git(&col, &args);
    dev_refused(send(&sb, &col));
    assert!(!sent(&sb).contains("two.txt"));
}

/// Git has forgotten what `dev` was by the time `main` loses it too. Only a pull, or only a push that was
/// told to pull first, had looked before.
#[test]
fn my_excused_drop_is_remembered() {
    for pulled in [true, false] {
        let sb = Sandbox::new();
        let col = my_reused(&sb, "old base", false);
        if pulled {
            hand(&sb, &col).unwrap();
        } else {
            teammate(&sb, &[("later.txt", Some("l\n"))]);
            assert_eq!(reason(send(&sb, &col)), "fetch first");
            sb.git(
                &sb.path().join("seed"),
                &["reset", "-q", "--hard", "HEAD~1"],
            );
        }
        purge_main(&sb);
        sb.git(&col, &["fetch", "-q"]);
        sb.git(&col, &["reflog", "expire", "--expire=all", "--all"]);
        dev_refused(send(&sb, &col));
    }
}

/// What the first server's `main` holds says nothing about the second one.
#[test]
fn two_servers_excuse_nothing() {
    let sb = Sandbox::new();
    let col = my_reused(&sb, "old base", false);
    // The old tip of `dev` is known from my own push, which counts for one server only.
    hand(&sb, &col).unwrap();
    let args = ["clone", "-q", "--bare", "origin.git", "mirror.git"];
    sb.git(sb.path(), &args);
    let mirror = sb.path().join("mirror.git");
    let args = ["remote", "set-url", "--push", "origin"];
    sb.git(&col, &[&args[..], &[mirror.to_str().unwrap()]].concat());
    dev_refused(send(&sb, &col));
    dev_refused(hand(&sb, &col));
}

#[test]
fn a_pull_names_a_merge_for_my_reused_branch() {
    for go in [by_team_pull, |sb: &Sandbox, col: &Path| {
        hand(sb, col).unwrap_err().to_string()
    }] {
        let sb = Sandbox::new();
        let col = my_reused(&sb, "old base", false);
        let head = rev(&sb, &col, "HEAD");
        let seed = sb.path().join("seed");
        sb.git(&seed, &["fetch", "-q"]);
        sb.git(&seed, &["switch", "-q", "dev"]);
        local_commit(&sb, &seed, "theirs.txt");
        sb.git(&seed, &["push", "-q", "origin", "dev"]);
        let start = "The history of dev was replaced, and dev has unsent commits that were removed from \
                 it. The main branch still has them. A rebase";
        merged_as_named(&sb, &col, start, go);
        sb.git(&col, &["merge-base", "--is-ancestor", &head, "HEAD"]);
        assert_eq!(team(&sb, &col).unwrap(), RebasePulled::UpToDate);
        send(&sb, &col).unwrap();
        for name in ["theirs.txt", "new.txt", "two.txt"] {
            sb.git(&col, &["show", &format!("origin/dev:{name}")]);
        }
    }
}

#[test]
fn a_squash_folds_nothing_that_main_holds() {
    let sb = Sandbox::new();
    let col = my_reused(&sb, "old base", false);
    local_commit(&sb, &col, "mine.txt");
    let head = rev(&sb, &col, "HEAD");
    let way = dev_refused(squash(&sb, &col));
    assert!(rev(&sb, &col, "HEAD") == head && clean(&sb, &col));
    assert!(matches!(way, WayOut::Reset { .. }), "{way}");
    run_named(&sb, &col, &way);
    take_main(&sb, &col);
    send(&sb, &col).unwrap();
    assert!(
        kept(&sb, &col)
            .iter()
            .any(|name| rev(&sb, &col, name) == head)
    );
}

/// The last fetch says that `main` holds `two.txt`; only the server can tell that it was purged.
#[test]
fn a_purge_of_main_that_was_not_fetched_sends_nothing() {
    let sb = Sandbox::new();
    let col = my_reused(&sb, "old base", false);
    purge_main(&sb);
    assert_eq!(reason(send(&sb, &col)), "fetch first");
    sb.git(&col, &["fetch", "-q"]);
    dev_refused(send(&sb, &col));
    assert!(!sent(&sb).contains("two.txt"));
}

#[test]
fn main_moved_on_and_a_pull_lets_the_push_through() {
    let sb = Sandbox::new();
    let col = my_reused(&sb, "old base", false);
    teammate(&sb, &[("later.txt", Some("l\n"))]);
    assert_eq!(reason(send(&sb, &col)), "fetch first");
    hand(&sb, &col).unwrap();
    assert_eq!(send(&sb, &col).unwrap().to, rev(&sb, &col, "HEAD"));
}

/// `trunk` is the main branch now, with what `main` holds or without it. `main` itself is still there.
#[test]
fn another_main_branch_on_the_server_names_set_head() {
    for (from, holds) in [("main", true), ("main~1", false)] {
        let sb = Sandbox::new();
        let col = my_reused(&sb, "old base", false);
        let trunk = format!("{from}:refs/heads/trunk");
        sb.git(&sb.path().join("seed"), &["push", "-q", "origin", &trunk]);
        let args = ["symbolic-ref", "HEAD", "refs/heads/trunk"];
        sb.git(&sb.path().join("origin.git"), &args);
        let before = rev(&sb, &sb.path().join("origin.git"), "dev");
        let text = send(&sb, &col).unwrap_err().to_string();
        let start = "The main branch of origin is another one now. Nothing was sent.";
        assert!(text.starts_with(start), "{text}");
        assert_eq!(rev(&sb, &sb.path().join("origin.git"), "dev"), before);
        let commands = text.lines().filter_map(|line| line.strip_prefix("git "));
        let commands: Vec<&str> = commands.collect();
        assert_eq!(commands.len(), 2, "{text}");
        for command in commands {
            sb.git(&col, &command.split(' ').collect::<Vec<_>>());
        }
        match holds {
            true => assert_eq!(send(&sb, &col).unwrap().to, rev(&sb, &col, "HEAD")),
            false => drop(dev_refused(send(&sb, &col))),
        }
    }
}

#[cfg(unix)]
#[test]
fn only_an_excused_drop_asks_the_server() {
    let sb = Sandbox::new();
    let col = my_reused(&sb, "old base", false);
    let (opts, log) = wrapped(&sb, "log", "none", ":", "");
    let asked = || {
        push(&col, None, &CancelFlag::new(), &opts).unwrap();
        let text = logged(&log);
        fs::remove_file(&log).unwrap();
        text.lines().filter(|l| l.contains(" ls-remote ")).count()
    };
    assert_eq!(asked(), 1);
    local_commit(&sb, &col, "more.txt");
    assert_eq!(asked(), 0);
}
