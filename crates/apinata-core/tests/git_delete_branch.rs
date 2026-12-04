//! Deleting a local branch, refusing the ones that must stay, and putting one back.

use crate::git_branch::cloned;
use crate::git_support;

use std::fs;
use std::path::Path;

use apinata_core::{DeleteError, delete_branch, restore_branch};
use git_support::{Sandbox, write};

fn tip(sb: &Sandbox, root: &Path, name: &str) -> String {
    sb.git(root, &["rev-parse", name]).trim().to_owned()
}

fn exists(sb: &Sandbox, root: &Path, name: &str) -> bool {
    let full = format!("refs/heads/{name}");
    sb.git(root, &["for-each-ref", "--format=%(refname)", &full])
        .lines()
        .any(|l| l == full)
}

/// Make `topic` with one commit of its own, then go back to `main`.
fn unmerged_topic(sb: &Sandbox, root: &Path) -> String {
    sb.git(root, &["switch", "-q", "-c", "topic"]);
    write(root, "t.txt", "t\n");
    sb.commit_all(root, "topic");
    sb.git(root, &["switch", "-q", "main"]);
    tip(sb, root, "topic")
}

#[test]
fn a_merged_branch_is_deleted_and_reports_its_tip() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    sb.git(&root, &["branch", "topic"]);
    let was = tip(&sb, &root, "topic");
    let done = delete_branch(&root, "topic", None, &sb.options()).unwrap();
    assert_eq!(done.branch, "topic");
    assert_eq!(done.tip, was);
    assert_eq!(done.upstream, None);
    assert!(!exists(&sb, &root, "topic"));
}

#[test]
fn the_current_branch_is_refused() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    let r = delete_branch(&root, "main", None, &sb.options());
    assert!(matches!(r, Err(DeleteError::Current)), "{r:?}");
    assert!(exists(&sb, &root, "main"));
}

#[test]
fn a_bad_or_missing_name_is_refused() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    for name in ["", "-D", "--force", "nope"] {
        let r = delete_branch(&root, name, None, &sb.options());
        assert!(
            matches!(r, Err(DeleteError::Failed { .. })),
            "{name}: {r:?}"
        );
    }
    assert!(exists(&sb, &root, "main"));
}

#[test]
fn a_branch_checked_out_in_another_worktree_is_refused() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    let other = sb.path().join("other");
    sb.git(
        &root,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "side",
            other.to_str().unwrap(),
        ],
    );
    match delete_branch(&root, "side", None, &sb.options()) {
        Err(DeleteError::Worktree { path }) => {
            assert_eq!(path.canonicalize().unwrap(), other.canonicalize().unwrap())
        }
        other => panic!("expected Worktree, got {other:?}"),
    }
    assert!(exists(&sb, &root, "side"));
}

#[test]
fn a_held_ref_lock_is_busy_and_keeps_the_branch() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    sb.git(&root, &["branch", "topic"]);
    let held = root.join(".git/refs/heads/topic.lock");
    fs::write(&held, "").unwrap();
    match delete_branch(&root, "topic", None, &sb.options()) {
        Err(DeleteError::Busy { lock }) => {
            assert_eq!(lock.canonicalize().unwrap(), held.canonicalize().unwrap())
        }
        other => panic!("expected Busy, got {other:?}"),
    }
    assert!(held.exists());
    fs::remove_file(&held).unwrap();
    assert!(exists(&sb, &root, "topic"));
}

#[test]
fn an_unmerged_branch_is_refused_then_deleted_when_forced_at_that_tip() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    let was = unmerged_topic(&sb, &root);
    match delete_branch(&root, "topic", None, &sb.options()) {
        Err(DeleteError::NotMerged { tip }) => assert_eq!(tip, was),
        other => panic!("expected NotMerged, got {other:?}"),
    }
    assert!(exists(&sb, &root, "topic"));
    let done = delete_branch(&root, "topic", Some(&was), &sb.options()).unwrap();
    assert_eq!(done.tip, was);
    assert!(!exists(&sb, &root, "topic"));
}

#[test]
fn a_branch_that_moved_after_the_warning_is_not_forced() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    let seen = unmerged_topic(&sb, &root);
    sb.git(&root, &["switch", "-q", "topic"]);
    write(&root, "t2.txt", "t2\n");
    sb.commit_all(&root, "more");
    sb.git(&root, &["switch", "-q", "main"]);
    let now = tip(&sb, &root, "topic");
    match delete_branch(&root, "topic", Some(&seen), &sb.options()) {
        Err(DeleteError::NotMerged { tip }) => assert_eq!(tip, now),
        other => panic!("expected NotMerged, got {other:?}"),
    }
    assert_eq!(tip(&sb, &root, "topic"), now);
}

#[test]
fn on_a_detached_head_any_branch_can_go() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    sb.git(&root, &["switch", "-q", "--detach"]);
    delete_branch(&root, "main", None, &sb.options()).unwrap();
    assert!(!exists(&sb, &root, "main"));
}

#[test]
fn restore_puts_the_branch_back_with_its_upstream() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    sb.git(
        &root,
        &["branch", "-q", "--track", "feature", "origin/feature"],
    );
    let was = tip(&sb, &root, "feature");
    let done = delete_branch(&root, "feature", None, &sb.options()).unwrap();
    assert_eq!(done.upstream.as_deref(), Some("origin/feature"));
    assert!(!exists(&sb, &root, "feature"));
    restore_branch(&root, &done, &sb.options()).unwrap();
    assert_eq!(tip(&sb, &root, "feature"), was);
    assert_eq!(
        sb.git(&root, &["rev-parse", "--abbrev-ref", "feature@{upstream}"])
            .trim(),
        "origin/feature"
    );
}

#[test]
fn restore_refuses_a_name_taken_meanwhile() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    let was = unmerged_topic(&sb, &root);
    let done = delete_branch(&root, "topic", Some(&was), &sb.options()).unwrap();
    sb.git(&root, &["branch", "topic"]);
    let r = restore_branch(&root, &done, &sb.options());
    assert!(matches!(r, Err(DeleteError::Failed { .. })), "{r:?}");
    assert_ne!(tip(&sb, &root, "topic"), was);
}
