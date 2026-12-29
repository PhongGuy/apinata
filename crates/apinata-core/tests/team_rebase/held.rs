//! An automatic commit waits while git waits for the person.

use super::half_done::{snapshot, text};
use super::*;
use crate::git_sync::unborn;

use std::collections::BTreeMap;

use apinata_core::{CommitError, CommitOutcome, commit, commit_all, stage};

const ONE: &str = "a.txt has a conflict from git that is not resolved yet, so nothing is sent to \
                   your team. Resolve it, then stage it in Changes or run git add. Sync goes on \
                   by itself.";

const NO_BRANCH: &str = "No branch is checked out here, as in the middle of a rebase, so nothing \
                         is sent to your team. Finish the rebase or switch to a branch. Sync goes \
                         on by itself.";

/// A clone on `main`, where `a.txt` was edited after `side` left; `theirs` is what `side` made of
/// it, `None` for a delete.
fn split(sb: &Sandbox, theirs: Option<&str>) -> PathBuf {
    let col = base_with(sb, &[]);
    sb.git(&col, &["switch", "-q", "-c", "side"]);
    edit(sb, &col, &[("a.txt", theirs)]);
    sb.git(&col, &["switch", "-q", "main"]);
    edit(sb, &col, &[("a.txt", Some("main\n"))]);
    col
}

/// All that an automatic commit could change: HEAD, the index, git's own ignore rules, the files.
fn state(sb: &Sandbox, col: &Path) -> (String, String, String, BTreeMap<PathBuf, String>) {
    let rules = fs::read_to_string(col.join(".git/info/exclude")).unwrap_or_default();
    let index = sb.git(col, &["ls-files", "-s"]);
    (rev(sb, col, "HEAD"), index, rules, snapshot(col))
}

fn told(got: Result<Option<CommitOutcome>, CommitError>) -> String {
    match got {
        Err(CommitError::Held(text)) => text,
        other => panic!("expected Held, got {other:?}"),
    }
}

struct Stop {
    name: &'static str,
    theirs: Option<&'static str>,
    run: fn(&Sandbox, &Path),
}

fn stop(name: &'static str, theirs: Option<&'static str>, run: fn(&Sandbox, &Path)) -> Stop {
    Stop { name, theirs, run }
}

fn merge(sb: &Sandbox, col: &Path) {
    sb.git_fails(col, &["merge", "-q", "side"]);
}

fn rebase(sb: &Sandbox, col: &Path) {
    sb.git_fails(col, &["rebase", "-q", "side"]);
}

fn stash_pop(sb: &Sandbox, col: &Path) {
    write(col, "a.txt", "stashed\n");
    sb.git(col, &["stash", "push", "-q"]);
    edit(sb, col, &[("a.txt", Some("later\n"))]);
    sb.git_fails(col, &["stash", "pop", "-q"]);
}

#[test]
fn an_unresolved_conflict_is_never_committed() {
    let side = Some("side\n");
    let stops = [
        stop("merge", side, merge),
        stop("delete against edit", None, merge),
        stop("squash merge", side, |sb, col| {
            sb.git_fails(col, &["merge", "-q", "--squash", "side"]);
        }),
        stop("cherry-pick", side, |sb, col| {
            sb.git_fails(col, &["cherry-pick", "side"]);
        }),
        stop("stash pop", side, stash_pop),
        stop("rebase", side, rebase),
    ];
    for Stop { name, theirs, run } in stops {
        let sb = Sandbox::new();
        let col = split(&sb, theirs);
        run(&sb, &col);
        write(&col, "own.txt", "mine\n");
        // A new `.env` would make a commit write an ignore rule.
        write(&col, ".env", "TOKEN=x\n");
        for edited in [false, true] {
            if edited {
                write(&col, "a.txt", "resolved, but not added\n");
            }
            let before = state(&sb, &col);
            let got = commit_all(&col, "m", &sb.options());
            assert_eq!(told(got), ONE, "{name}, edited: {edited}");
            assert_eq!(state(&sb, &col), before, "{name}, edited: {edited}");
        }
    }
}

#[test]
fn a_conflict_outside_the_collection_holds_too() {
    let sb = Sandbox::new();
    let col = split(&sb, Some("side\n"));
    edit(&sb, &col, &[("api/r.yml", Some("r\n"))]);
    merge(&sb, &col);
    write(&col, "api/own.yml", "mine\n");
    let before = state(&sb, &col);
    let got = commit_all(&col.join("api"), "m", &sb.options());
    assert_eq!(told(got), ONE);
    assert_eq!(state(&sb, &col), before);
}

#[test]
fn a_resolved_merge_is_committed_with_both_parents() {
    let sb = Sandbox::new();
    let col = split(&sb, Some("side\n"));
    let parents = [rev(&sb, &col, "main"), rev(&sb, &col, "side")];
    merge(&sb, &col);
    write(&col, "a.txt", "both\n");
    told(commit_all(&col, "m", &sb.options()));
    sb.git(&col, &["add", "a.txt"]);
    commit_all(&col, "m", &sb.options()).unwrap().unwrap();
    assert_eq!(
        [rev(&sb, &col, "HEAD^1"), rev(&sb, &col, "HEAD^2")],
        parents
    );
    assert_eq!(text(&col, "a.txt"), "both\n");
    assert!(clean(&sb, &col));
}

#[test]
fn a_rebase_stopped_without_a_conflict_is_not_committed() {
    let stops = [
        stop("resolved and added", Some("side\n"), |sb, col| {
            rebase(sb, col);
            write(col, "a.txt", "resolved\n");
            sb.git(col, &["add", "a.txt"]);
        }),
        stop("stopped by a step", Some("side\n"), |sb, col| {
            sb.git_fails(col, &["rebase", "-q", "--exec", "exit 1", "HEAD~1"]);
        }),
        stop("a commit checked out by hand", Some("side\n"), |sb, col| {
            sb.git(col, &["switch", "-q", "--detach"]);
        }),
    ];
    for Stop { name, theirs, run } in stops {
        let sb = Sandbox::new();
        let col = split(&sb, theirs);
        run(&sb, &col);
        write(&col, "own.txt", "mine\n");
        write(&col, ".env", "TOKEN=x\n");
        let before = state(&sb, &col);
        let got = commit_all(&col, "m", &sb.options());
        assert_eq!(told(got), NO_BRANCH, "{name}");
        assert_eq!(state(&sb, &col), before, "{name}");
    }
}

#[test]
fn a_commit_by_hand_works_without_a_branch() {
    let sb = Sandbox::new();
    let col = split(&sb, Some("side\n"));
    sb.git(&col, &["switch", "-q", "--detach"]);
    write(&col, "own.txt", "mine\n");
    stage(&col, &["own.txt"], &sb.options()).unwrap();
    commit(&col, "by hand", &sb.options()).unwrap();
    let names = sb.git(&col, &["show", "--name-only", "--format=", "HEAD"]);
    assert_eq!(names, "own.txt\n");
    assert_eq!(sb.git(&col, &["branch", "--show-current"]), "");
}

#[test]
fn a_new_repository_is_not_held() {
    let sb = Sandbox::new();
    let col = unborn(&sb);
    write(&col, "a.txt", "a\n");
    assert!(commit_all(&col, "m", &sb.options()).unwrap().is_some());
}
