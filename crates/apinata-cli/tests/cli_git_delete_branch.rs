//! `apinata git delete-branch` on a clone of a sandbox origin.
#![cfg_attr(not(unix), allow(dead_code, unused_imports))]

use crate::cli_git_clone::{cli, cloned, err_text, out_text};
use crate::cli_git_sync::local_commit;
use crate::git_support::Sandbox;

use std::path::Path;

fn tip(sb: &Sandbox, repo: &Path, name: &str) -> String {
    sb.git(repo, &["rev-parse", name]).trim().to_owned()
}

fn has_branch(sb: &Sandbox, repo: &Path, name: &str) -> bool {
    !sb.git(repo, &["branch", "--list", name]).trim().is_empty()
}

#[test]
fn a_merged_branch_is_deleted_and_its_tip_printed() {
    let sb = Sandbox::new();
    let col = cloned(&sb);
    sb.git(&col, &["branch", "topic"]);
    let was = tip(&sb, &col, "topic");
    let out = cli(&sb, sb.path())
        .args(["git", "delete-branch", "topic", "--collection"])
        .arg(&col)
        .assert()
        .code(0);
    assert_eq!(
        out_text(&out),
        format!("Deleted branch topic (was {})\n", &was[..7])
    );
    assert!(!has_branch(&sb, &col, "topic"));
}

#[test]
fn an_unmerged_branch_needs_force() {
    let sb = Sandbox::new();
    let col = cloned(&sb);
    sb.git(&col, &["switch", "-q", "-c", "topic"]);
    local_commit(&sb, &col, "t.txt");
    sb.git(&col, &["switch", "-q", "main"]);
    let out = cli(&sb, &col)
        .args(["git", "delete-branch", "topic"])
        .assert()
        .code(1);
    let err = err_text(&out);
    assert!(err.contains("--force"), "{err}");
    assert!(has_branch(&sb, &col, "topic"));
    cli(&sb, &col)
        .args(["git", "delete-branch", "topic", "--force"])
        .assert()
        .code(0);
    assert!(!has_branch(&sb, &col, "topic"));
}

#[test]
fn the_current_or_a_missing_branch_is_refused() {
    let sb = Sandbox::new();
    let col = cloned(&sb);
    for name in ["main", "nope"] {
        let out = cli(&sb, &col)
            .args(["git", "delete-branch", name])
            .assert()
            .code(1);
        assert!(err_text(&out).starts_with("error: "), "{name}");
    }
    assert!(has_branch(&sb, &col, "main"));
}
