//! The fast-forward step: autostash off, the post-fetch lock check, and `Partial`.
use crate::git_branch::cloned;
use crate::git_support::Sandbox;
#[cfg(unix)]
use crate::git_support::real_git;
use crate::git_sync::{advance, clean, logged, rev, wrapped};

use std::fs;

use apinata_core::{CancelFlag, SyncError, pull};
#[cfg(unix)]
use apinata_core::{GitOptions, pull_reporting};

#[test]
fn merge_auto_stash_in_config_is_turned_off() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    sb.git(&root, &["config", "merge.autoStash", "true"]);
    let tip = advance(&sb, "c.txt");
    let (opts, log) = wrapped(&sb, "wrap", "merge", ":", ":");
    assert_eq!(pull(&root, &CancelFlag::new(), &opts).unwrap().to, tip);
    let text = logged(&log);
    let merges: Vec<&str> = text.lines().filter(|l| l.contains(" merge ")).collect();
    assert_eq!(merges.len(), 1, "{merges:?}");
    assert!(
        merges[0].contains("--ff-only") && merges[0].contains("--no-autostash"),
        "{merges:?}"
    );
    assert!(sb.git(&root, &["stash", "list"]).is_empty());
}

#[test]
fn a_file_created_in_the_way_during_the_fetch_is_dirty_and_stays() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    let head = rev(&sb, &root, "HEAD");
    advance(&sb, "c.txt");
    let after = format!("printf 'mine\\n' > '{}'", root.join("c.txt").display());
    let (opts, log) = wrapped(&sb, "wrap", "fetch", ":", &after);
    let r = pull(&root, &CancelFlag::new(), &opts);
    assert!(matches!(&r, Err(SyncError::Dirty)), "{r:?}");
    assert!(
        !logged(&log).contains(" merge "),
        "refused before the merge"
    );
    assert_eq!(fs::read_to_string(root.join("c.txt")).unwrap(), "mine\n");
    assert_eq!(rev(&sb, &root, "HEAD"), head);
    sb.git(&root, &["diff", "--cached", "--quiet"]);
}

#[test]
fn a_lock_taken_during_the_fetch_is_busy_and_kept() {
    for name in ["index.lock", "HEAD.lock", "refs/heads/main.lock"] {
        let sb = Sandbox::new();
        let root = cloned(&sb);
        let head = rev(&sb, &root, "HEAD");
        advance(&sb, "c.txt");
        let held = root.join(".git").join(name);
        let after = format!(": > '{}'", held.display());
        let (opts, log) = wrapped(&sb, "wrap", "fetch", ":", &after);
        match pull(&root, &CancelFlag::new(), &opts) {
            Err(SyncError::Busy { lock }) => {
                assert_eq!(
                    lock.canonicalize().unwrap(),
                    held.canonicalize().unwrap(),
                    "{name}"
                )
            }
            other => panic!("{name}: expected Busy, got {other:?}"),
        }
        assert!(held.exists(), "{name} was deleted");
        // Refused before the merge runs, not by the merge itself failing on the lock.
        assert!(!logged(&log).contains(" merge "), "{name}");
        assert_eq!(rev(&sb, &root, "HEAD"), head, "{name}");
        assert!(!root.join("c.txt").exists(), "{name}");
    }
}

#[test]
fn a_branch_lock_taken_as_the_merge_starts_is_partial_and_reset_merge_recovers() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    let head = rev(&sb, &root, "HEAD");
    advance(&sb, "c.txt");
    let held = root.join(".git/refs/heads/main.lock");
    let before = format!(": > '{}'", held.display());
    let (opts, _) = wrapped(&sb, "wrap", "merge", &before, ":");
    match pull(&root, &CancelFlag::new(), &opts) {
        Err(SyncError::Partial { upstream, .. }) => assert_eq!(upstream, "origin/main"),
        other => panic!("expected Partial, got {other:?}"),
    }
    assert_eq!(rev(&sb, &root, "HEAD"), head);
    assert!(root.join("c.txt").is_file());
    assert!(held.exists());
    fs::remove_file(&held).unwrap();
    sb.git(&root, &["reset", "--merge", "HEAD"]);
    assert!(clean(&sb, &root));
    assert!(!root.join("c.txt").exists());
}

/// Options whose git first runs another one with `args`, between both looks at HEAD.
#[cfg(unix)]
fn beside(sb: &Sandbox, args: &str) -> GitOptions {
    let other = format!("'{}' {args}", real_git().display());
    wrapped(sb, "beside", "commit-tree", &other, "").0
}

#[cfg(unix)]
#[test]
fn a_pull_that_another_program_finished_first_is_up_to_date() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    let tip = advance(&sb, "c.txt");
    let opts = beside(&sb, "merge -q --ff-only origin/main");
    let mut calls = 0;
    let done = pull_reporting(&root, &CancelFlag::new(), &opts, &mut || calls += 1).unwrap();
    assert_eq!((&done.from, &done.to), (&tip, &tip));
    assert_eq!((done.ahead, calls), (0, 1));
    assert!(clean(&sb, &root));
}

#[cfg(unix)]
#[test]
fn a_commit_made_during_a_pull_is_counted() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    advance(&sb, "c.txt");
    let opts = beside(&sb, "commit -q --allow-empty -m other");
    let got = pull(&root, &CancelFlag::new(), &opts);
    let counted = matches!(
        &got,
        Err(SyncError::Diverged {
            ahead: 1,
            behind: 1,
            ..
        })
    );
    assert!(counted, "{got:?}");
}

#[cfg(unix)]
#[test]
fn a_switch_during_a_pull_asks_for_another_try() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    let head = rev(&sb, &root, "HEAD");
    sb.git(&root, &["branch", "other"]);
    advance(&sb, "c.txt");
    let got = pull(&root, &CancelFlag::new(), &beside(&sb, "switch -q other"));
    let told = "Another program switched or moved the branch meanwhile, so this pull changed \
                nothing. Try again in a moment.";
    assert!(
        matches!(&got, Err(SyncError::Failed { stderr }) if stderr == told),
        "{got:?}"
    );
    assert_eq!(rev(&sb, &root, "main"), head);
    assert!(clean(&sb, &root));
}

#[cfg(unix)]
#[test]
fn an_edit_made_during_a_pull_is_dirty_and_stays() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    let head = rev(&sb, &root, "HEAD");
    advance(&sb, "c.txt");
    let edit = "echo mine > c.txt";
    let (opts, _) = wrapped(&sb, "beside", "commit-tree", edit, "");
    let got = pull(&root, &CancelFlag::new(), &opts);
    assert!(matches!(got, Err(SyncError::Dirty)), "{got:?}");
    assert_eq!(fs::read_to_string(root.join("c.txt")).unwrap(), "mine\n");
    assert_eq!(rev(&sb, &root, "HEAD"), head);
}
