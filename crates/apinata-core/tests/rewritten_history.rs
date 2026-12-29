//! A team whose history was replaced: the last commits dropped, one taken out, or a new start.
#![cfg_attr(not(unix), allow(dead_code, unused_imports))]

use crate::git_branch::cloned;
use crate::git_support::{Sandbox, real_git, write};
use crate::git_sync::{clean, local_commit, logged, rev, unborn, wrapped};
use crate::team_rebase::{base_with, teammate};

use std::fs;
use std::path::{Path, PathBuf};

use apinata_core::{
    CancelFlag, Pulled, Pushed, RebasePulled, SyncError, WayOut, pull, push, rebase_pull,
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

fn hand(sb: &Sandbox, col: &Path) -> Result<Pulled, SyncError> {
    pull(col, &CancelFlag::new(), &sb.options())
}

/// The way out and the old commits from the refusal, which must name `main`.
pub fn refused<T: std::fmt::Debug>(got: Result<T, SyncError>) -> (WayOut, Vec<String>) {
    match got {
        Err(SyncError::Rewritten {
            branch, bases, way, ..
        }) if branch == "main" => (*way, bases),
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

fn send(sb: &Sandbox, col: &Path) -> Result<Pushed, SyncError> {
    push(col, None, &CancelFlag::new(), &sb.options())
}

fn reason<T: std::fmt::Debug>(got: Result<T, SyncError>) -> String {
    match got {
        Err(SyncError::Rejected { reason, .. }) => reason,
        other => panic!("expected Rejected, got {other:?}"),
    }
}

/// Push from `col` to a second server that is one commit behind, and still fetch from the first.
fn mirror(sb: &Sandbox, col: &Path) -> PathBuf {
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

fn publish(sb: &Sandbox, col: &Path) -> Result<Pushed, SyncError> {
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
                 it. Nothing was sent. To take them out and keep your own commits, run this in the \
                 collection's folder: git rebase --onto ";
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
    let url = format!("file://{}", sb.path().join("origin.git").display());
    sb.git(sb.path(), &["clone", "-q", "--depth", "1", &url, "cut"]);
    let cut = sb.path().join("cut");
    local_commit(&sb, &cut, "cut.txt");
    send(&sb, &cut).unwrap();

    hand(&sb, &col).unwrap();
    sb.git(&col, &["switch", "-q", "-c", "topic"]);
    local_commit(&sb, &col, "topic.txt");
    publish(&sb, &col).unwrap();
    local_commit(&sb, &col, "more.txt");
    send(&sb, &col).unwrap();
}
