//! A team whose history was replaced: the last commits dropped, one taken out, or a new start.
#![cfg_attr(not(unix), allow(dead_code, unused_imports))]

use crate::git_support::{Sandbox, write};
use crate::git_sync::{clean, local_commit, rev};
use crate::team_rebase::{base_with, teammate};

use std::path::{Path, PathBuf};

use apinata_core::{CancelFlag, Pulled, SyncError, WayOut, pull};

pub const KINDS: [&str; 3] = ["last", "purged", "root"];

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
