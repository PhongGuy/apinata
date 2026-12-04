//! `apinata git init` on sandbox collections: a plain collection becomes a repository with
//! `.env` ignored, and one already inside a repository is refused untouched.

use crate::cli_git_clone::cli;
use crate::common::ROOT;
use crate::git_support::{Sandbox, write};

use std::fs;
use std::path::PathBuf;

use predicates::str::contains;

/// A collection `col` in the sandbox, outside any repository.
fn plain(sb: &Sandbox) -> PathBuf {
    let root = sb.path().join("col");
    write(&root, "opencollection.yml", ROOT);
    root
}

#[test]
fn init_makes_the_working_collection_a_repository() {
    let sb = Sandbox::new();
    let root = plain(&sb);
    cli(&sb, &root)
        .args(["git", "init"])
        .assert()
        .code(0)
        .stdout(contains("Initialised a git repository in"))
        .stdout(contains("Added .env to .gitignore"));
    assert!(root.join(".git").is_dir());
    assert_eq!(
        fs::read_to_string(root.join(".gitignore")).unwrap(),
        ".env\n"
    );
    assert_eq!(
        sb.git(&root, &["symbolic-ref", "HEAD"]).trim(),
        "refs/heads/main"
    );
}

#[test]
fn init_takes_the_collection_as_an_argument() {
    let sb = Sandbox::new();
    let root = plain(&sb);
    cli(&sb, sb.path())
        .args(["git", "init"])
        .arg(&root)
        .assert()
        .code(0);
    assert!(root.join(".git").is_dir());
}

#[test]
fn init_inside_a_repository_is_refused_and_writes_nothing() {
    let sb = Sandbox::new();
    let repo = sb.repo("r");
    let root = repo.join("col");
    write(&root, "opencollection.yml", ROOT);
    cli(&sb, &root)
        .args(["git", "init"])
        .assert()
        .code(3)
        .stderr(contains("already inside a git repository"));
    assert!(!root.join(".gitignore").exists());
    assert!(!root.join(".git").exists());
}

#[test]
fn init_with_a_git_of_its_own_is_refused() {
    let sb = Sandbox::new();
    let root = plain(&sb);
    fs::create_dir(root.join(".git")).unwrap();
    cli(&sb, &root)
        .args(["git", "init"])
        .assert()
        .code(3)
        .stderr(contains("already has a .git"));
    assert!(!root.join(".gitignore").exists());
}
